//! A native menu restart redirects output away from the launcher's pipes.
//! Its own log name includes the PID. Only follow logs for our replacement.
use super::Job;
use std::{
    fs::{self, File},
    io::{BufRead, BufReader},
    path::PathBuf,
    process::Command,
    sync::{Arc, Mutex},
    time::SystemTime,
};

pub(super) struct Logs {
    folder: Option<PathBuf>,
    started: SystemTime,
    pid: Option<u32>,
    reader: Option<BufReader<File>>,
    partial: Vec<u8>,
}

impl Logs {
    pub(super) fn new(command: &Command) -> Self {
        let env = |name: &str| match command.get_envs().find(|(key, _)| *key == name) {
            Some((_, value)) => value.map(PathBuf::from),
            None => std::env::var_os(name).map(PathBuf::from),
        };
        let folder = env("VICTORY_HOME").or_else(|| env("LOCALAPPDATA").map(|p| p.join("victory")));
        Self {
            folder: folder.map(|p| p.join("logs")),
            started: SystemTime::now(),
            pid: None,
            reader: None,
            partial: Vec::new(),
        }
    }

    pub(super) fn follow(&mut self, pid: u32) {
        self.pid = Some(pid);
        self.reader = None;
        self.partial.clear();
    }

    pub(super) fn read(&mut self, job: &Arc<Mutex<Job>>) {
        let (Some(pid), Some(folder)) = (self.pid, &self.folder) else {
            return;
        };
        if self.reader.is_none() {
            let suffix = format!("-{pid}.log");
            let Ok(entries) = fs::read_dir(folder) else {
                return;
            };
            self.reader = entries.flatten().find_map(|entry| {
                let name = entry.file_name();
                let name = name.to_string_lossy();
                if !name.starts_with("victory-nvidia-play-") || !name.ends_with(&suffix) {
                    return None;
                }
                if entry.metadata().ok()?.created().ok()? < self.started {
                    return None;
                }
                File::open(entry.path()).ok().map(BufReader::new)
            });
        }
        let Some(file) = &mut self.reader else { return };
        // Keep a short read across notifications until the writer finishes its line.
        while let Ok(n) = file.read_until(b'\n', &mut self.partial) {
            if n == 0 {
                break;
            }
            if self.partial.ends_with(b"\n") {
                let line = String::from_utf8_lossy(&self.partial);
                if line.contains(" fps, ") {
                    if let Some(session) = &job.lock().unwrap().session {
                        session.observe(&line);
                    }
                }
                self.partial.clear();
            }
        }
    }
}
