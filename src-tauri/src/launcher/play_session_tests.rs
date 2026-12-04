use super::*;
use std::{
    fs,
    time::{Duration, Instant},
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const FIXTURE: &str = "launcher::play_session_tests::fixture";
fn fixture_command(role: &str, dir: &Path) -> Command {
    let mut c = Command::new(std::env::current_exe().unwrap());
    c.args(["--exact", FIXTURE])
        .env("SUBLAUNCH_TEST_ROLE", role)
        .env("SUBLAUNCH_TEST_DIR", dir)
        .env("VICTORY_HOME", dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    hide_window(&mut c);
    c
}

#[test]
fn fixture() {
    let Ok(role) = std::env::var("SUBLAUNCH_TEST_ROLE") else {
        return;
    };
    let dir = PathBuf::from(std::env::var_os("SUBLAUNCH_TEST_DIR").unwrap());
    if role == "first" {
        // A delayed restart with fresh pipes, as with the native runner's F1 restart.
        let mut bridge = Command::new("powershell.exe");
        bridge.args(["-NoProfile", "-NonInteractive", "-Command",
            "Start-Sleep -Milliseconds 300; & $env:SUBLAUNCH_TEST_EXE --exact $env:SUBLAUNCH_TEST_NAME; exit $LASTEXITCODE"])
            .env("SUBLAUNCH_TEST_ROLE", "replacement").env("SUBLAUNCH_TEST_EXE", std::env::current_exe().unwrap())
            .env("SUBLAUNCH_TEST_NAME", FIXTURE).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        hide_window(&mut bridge);
        bridge.spawn().unwrap();
        return;
    }
    let pid = std::process::id();
    let class: Vec<u16> = "STATIC\0".encode_utf16().collect();
    let hwnd = unsafe {
        CreateWindowExW(
            0,
            class.as_ptr(),
            class.as_ptr(),
            0,
            0,
            0,
            0,
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    assert!(!hwnd.is_null());
    fs::create_dir_all(dir.join("logs")).unwrap();
    fs::write(
        dir.join(format!("logs/victory-nvidia-play-test-{pid}.log")),
        "victory_gpu::host: 33 fps, 30.3 ms/frame\n",
    )
    .unwrap();
    fs::write(dir.join("ready"), pid.to_string()).unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    while Instant::now() < deadline {
        let mut msg: MSG = unsafe { std::mem::zeroed() };
        if unsafe { PeekMessageW(&mut msg, hwnd, WM_CLOSE, WM_CLOSE, PM_REMOVE) } != 0 {
            if role == "stuck" {
                fs::write(dir.join("close-request"), "received").unwrap();
                continue;
            }
            fs::write(dir.join("flushed"), "closed normally").unwrap();
            return;
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    panic!("fixture received no close");
}

#[test]
fn play_restart_stop_follows_replacement_and_leaves_no_process() {
    let dir = std::env::temp_dir().join(format!(
        "sublaunch-play-restart-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir(&dir).unwrap();
    let history = crate::play_stats::History::default();
    let project = test_project();
    let key = project_key(&project.repo);
    let job = Arc::new(Mutex::new(Job {
        running: true,
        stoppable: true,
        stage: "Playing".into(),
        history_settings: Some(serde_json::json!({})),
        play_stats: Some(history.clone()),
        ..Default::default()
    }));
    let worker_job = job.clone();
    let mut command = fixture_command("first", &dir);
    let worker = std::thread::spawn(move || {
        run_with(&worker_job, &Ctx::new(|| {}), &mut command, |pid| {
            record_play_spawn(&worker_job, &project, pid)
        })
    });
    let deadline = Instant::now() + Duration::from_secs(12);
    let (session, pid) = loop {
        let state = job.lock().unwrap();
        if let Some(pid) = state.pid {
            if state.followed_restart
                && fs::read_to_string(dir.join("ready")).ok() == Some(pid.to_string())
                && history
                    .profile(&key, true)
                    .is_some_and(|p| p.latest_fps == Some(33.0))
            {
                break (state.game_session.clone().unwrap(), pid);
            }
        }
        assert!(
            Instant::now() < deadline && !worker.is_finished(),
            "restart or replacement FPS missing: {:?}",
            state.log
        );
        drop(state);
        std::thread::sleep(Duration::from_millis(30));
    };
    assert!(session.members().unwrap().contains(&pid));
    App::stop_job(&job);
    worker.join().unwrap().unwrap();
    assert!(dir.join("flushed").is_file());
    assert!(session.members().unwrap().is_empty());
    assert_eq!(job.lock().unwrap().pid, None);
    assert!(!history.profile(&key, true).unwrap().playing);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_stuck_game_only_exits_after_explicit_force() {
    let dir = std::env::temp_dir().join(format!(
        "sublaunch-stuck-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir(&dir).unwrap();
    let (session, mut child) =
        crate::platform::play_session::PlaySession::spawn(&mut fixture_command("stuck", &dir))
            .unwrap();
    let session = Arc::new(session);
    let job = Arc::new(Mutex::new(Job {
        running: true,
        stoppable: true,
        history_settings: Some(serde_json::json!({})),
        game_session: Some(session.clone()),
        ..Default::default()
    }));
    let deadline = Instant::now() + Duration::from_secs(8);
    while !dir.join("ready").is_file() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(20));
    }
    App::stop_job(&job);
    assert!(!job.lock().unwrap().can_force_stop());
    let observer_job = job.clone();
    let observer_session = session.clone();
    let pid = child.id();
    let observer = std::thread::spawn(move || {
        follow_play(
            &observer_job,
            &Ctx::new(|| {}),
            &Command::new("fixture"),
            &observer_session,
            pid,
        )
    });
    while !job.lock().unwrap().can_force_stop() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(30));
    }
    assert!(dir.join("close-request").is_file());
    assert!(child.try_wait().unwrap().is_none());
    session.force_stop().unwrap();
    observer.join().unwrap();
    child.wait().unwrap();
    assert!(session.members().unwrap().is_empty());
    fs::remove_dir_all(dir).unwrap();
}
