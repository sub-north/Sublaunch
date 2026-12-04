//! One Windows job per Play. The runner joins before its first instruction,
//! so a restart helper and the game it starts belong to the same session.
use std::{
    io, mem,
    os::windows::{
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
        process::CommandExt,
    },
    path::{Path, PathBuf},
    process::{Child, Command},
    ptr,
};
use windows_sys::Win32::{
    Foundation::{ERROR_MORE_DATA, HANDLE, HWND, INVALID_HANDLE_VALUE},
    System::{Diagnostics::ToolHelp::*, JobObjects::*, Threading::*, IO::*},
    UI::WindowsAndMessaging::*,
};

fn owned(handle: HANDLE) -> io::Result<OwnedHandle> {
    if handle.is_null() || handle == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
}
fn checked(result: i32) -> io::Result<()> {
    if result == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

pub(crate) struct PlaySession {
    job: OwnedHandle,
    events: OwnedHandle,
    image: PathBuf,
}

impl PlaySession {
    pub fn spawn(command: &mut Command) -> io::Result<(Self, Child)> {
        let job = owned(unsafe { CreateJobObjectW(ptr::null(), ptr::null()) })?;
        let events =
            owned(unsafe { CreateIoCompletionPort(INVALID_HANDLE_VALUE, ptr::null_mut(), 0, 1) })?;
        let port = JOBOBJECT_ASSOCIATE_COMPLETION_PORT {
            CompletionKey: ptr::null_mut(),
            CompletionPort: events.as_raw_handle(),
        };
        checked(unsafe {
            SetInformationJobObject(
                job.as_raw_handle(),
                JobObjectAssociateCompletionPortInformation,
                (&port as *const JOBOBJECT_ASSOCIATE_COMPLETION_PORT).cast(),
                mem::size_of_val(&port) as u32,
            )
        })?;
        let mut child = command
            .creation_flags(CREATE_NO_WINDOW | CREATE_SUSPENDED)
            .spawn()?;
        // No child code has run, so this process has exactly one initial thread.
        let attached = (|| {
            checked(unsafe {
                AssignProcessToJobObject(job.as_raw_handle(), child.as_raw_handle())
            })?;
            let image = image_path(child.as_raw_handle())?;
            let threads = owned(unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) })?;
            let mut entry: THREADENTRY32 = unsafe { mem::zeroed() };
            entry.dwSize = mem::size_of_val(&entry) as u32;
            checked(unsafe { Thread32First(threads.as_raw_handle(), &mut entry) })?;
            while entry.th32OwnerProcessID != child.id() {
                checked(unsafe { Thread32Next(threads.as_raw_handle(), &mut entry) })?;
            }
            let thread =
                owned(unsafe { OpenThread(THREAD_SUSPEND_RESUME, 0, entry.th32ThreadID) })?;
            if unsafe { ResumeThread(thread.as_raw_handle()) } == u32::MAX {
                return Err(io::Error::last_os_error());
            }
            Ok(Self { job, events, image })
        })();
        match attached {
            Ok(session) => Ok((session, child)),
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                Err(error)
            }
        }
    }

    // Notifications wake the observer immediately. The kernel's membership list
    // is authoritative even if a completion packet was dropped.
    pub fn wait_event(&self) {
        let (mut message, mut key, mut pid) = (0, 0, ptr::null_mut());
        unsafe {
            GetQueuedCompletionStatus(
                self.events.as_raw_handle(),
                &mut message,
                &mut key,
                &mut pid,
                500,
            );
        }
    }

    pub fn members(&self) -> io::Result<Vec<u32>> {
        let mut buffer = vec![0usize; 32];
        loop {
            let result = unsafe {
                QueryInformationJobObject(
                    self.job.as_raw_handle(),
                    JobObjectBasicProcessIdList,
                    buffer.as_mut_ptr().cast(),
                    (buffer.len() * mem::size_of::<usize>()) as u32,
                    ptr::null_mut(),
                )
            };
            if result != 0 {
                let header = unsafe { &*buffer.as_ptr().cast::<JOBOBJECT_BASIC_PROCESS_ID_LIST>() };
                let count = header.NumberOfProcessIdsInList as usize;
                let offset = mem::offset_of!(JOBOBJECT_BASIC_PROCESS_ID_LIST, ProcessIdList)
                    / mem::size_of::<usize>();
                return Ok(buffer[offset..offset + count]
                    .iter()
                    .map(|&pid| pid as u32)
                    .collect());
            }
            let error = io::Error::last_os_error();
            if error.raw_os_error() != Some(ERROR_MORE_DATA as i32) {
                return Err(error);
            }
            buffer.resize(buffer.len() * 2, 0);
        }
    }

    pub fn is_game(&self, pid: u32) -> bool {
        let Ok(process) = owned(unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) })
        else {
            return false;
        };
        let mut member = 0;
        unsafe {
            IsProcessInJob(
                process.as_raw_handle(),
                self.job.as_raw_handle(),
                &mut member,
            );
        }
        member != 0 && image_path(process.as_raw_handle()).is_ok_and(|path| path == self.image)
    }

    // WM_CLOSE leaves the game in control of its shutdown and cache flush.
    pub fn request_close(&self) -> bool {
        let mut request = (self, false);
        unsafe extern "system" fn close(hwnd: HWND, data: isize) -> i32 {
            let (session, sent) = unsafe { &mut *(data as *mut (&PlaySession, bool)) };
            let mut pid = 0;
            unsafe {
                GetWindowThreadProcessId(hwnd, &mut pid);
            }
            if session.is_game(pid) {
                *sent |= unsafe { PostMessageW(hwnd, WM_CLOSE, 0, 0) } != 0;
            }
            1
        }
        unsafe {
            EnumWindows(Some(close), &mut request as *mut _ as isize);
        }
        request.1
    }

    pub fn force_stop(&self) -> io::Result<()> {
        checked(unsafe { TerminateJobObject(self.job.as_raw_handle(), 1) })
    }
}

fn image_path(process: HANDLE) -> io::Result<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    let mut wide = vec![0u16; 32768];
    let mut len = wide.len() as u32;
    checked(unsafe { QueryFullProcessImageNameW(process, 0, wide.as_mut_ptr(), &mut len) })?;
    Ok(Path::new(&std::ffi::OsString::from_wide(&wide[..len as usize])).to_owned())
}
