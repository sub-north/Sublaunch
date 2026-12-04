//! Sublaunch by sub-north: a community launcher for VIctory-based
//! projects that run an Xbox Series game on PC. Forked from Mandyhub by
//! Zettrox. This is the window: a Tauri shell around the web UI in ../src,
//! with the launcher (src/launcher.rs) behind three commands.
//!
//! No game files are included or downloaded: the player supplies their own.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

// First, so its `msg!` and `msg_str!` are there for every module below.
#[macro_use]
mod i18n;
mod addons;
mod backgrounds;
mod brand;
mod build_activity;
mod build_history;
mod catalogue;
mod build_zip;
mod controller_keys;
mod diagnose;
mod fullscreen;
mod github_workbench;
mod job_log;
mod known_problems;
mod launcher;
mod notify;
mod patches;
mod platform;
mod play_stats;
mod previous;
mod report;
mod runner;
mod rust_project;
mod save_zip;
mod saves;
mod script_preset;
mod settings_store;
mod shader_cache;
mod storage;
mod streamline;
mod system;
mod tools;
mod updater;

pub(crate) use launcher::{default_workspace, hide_window};
use launcher::{Action, App};
use std::sync::Mutex;
use tauri::{Emitter, Manager};

struct Shared {
    app: Mutex<App>,
    testing_copy: tauri::async_runtime::Mutex<()>,
    /// The settings as last written, so unchanged ones are not written again.
    written: Mutex<String>,
}

impl Shared {
    fn persist(&self, app: &App) {
        settings_store::save(&app.saved, &mut self.written.lock().unwrap());
    }
}

#[tauri::command]
fn snapshot(state: tauri::State<'_, Shared>) -> launcher::Snapshot {
    let mut app = state.app.lock().unwrap();
    let snapshot = app.snapshot();
    state.persist(&app);
    snapshot
}

#[tauri::command]
fn act(
    action: Action,
    state: tauri::State<'_, Shared>,
    handle: tauri::AppHandle,
) -> Result<serde_json::Value, String> {
    let mut app = state.app.lock().unwrap();
    let outcome = app.act(action);
    state.persist(&app);
    // The launcher's messages are English; the window shows them in the player's language.
    match outcome.map_err(|error| i18n::localize(&error))? {
        launcher::Outcome::Value(value) => Ok(value),
        launcher::Outcome::Exit => {
            handle.exit(0);
            Ok(serde_json::Value::Null)
        }
    }
}

#[tauri::command]
async fn storage_scan(state: tauri::State<'_, Shared>) -> Result<storage::StorageView, String> {
    let scan = state.app.lock().unwrap().storage_scan_task();
    tauri::async_runtime::spawn_blocking(scan)
        .await
        .map_err(|error| error.to_string())
}

#[tauri::command]
fn log(from: usize, repo: Option<String>, state: tauri::State<'_, Shared>) -> launcher::LogView {
    state
        .app
        .lock()
        .unwrap()
        .project_log_from(repo.as_deref(), from)
}

#[tauri::command]
fn project_history(repo: String, state: tauri::State<'_, Shared>) -> Result<build_history::BuildHistory, String> {
    state.app.lock().unwrap().build_history(&repo)
}

#[tauri::command]
fn note_build(repo: String, build_id: u64, note: String, state: tauri::State<'_, Shared>) -> Result<(), String> {
    state.app.lock().unwrap().note_history(&repo, build_id, &note)
}

#[tauri::command]
async fn start_testing(repo: String, state: tauri::State<'_, Shared>, handle: tauri::AppHandle) -> Result<String, String> {
    let testing = start_testing_copy(&repo, &state).await?;
    let _ = handle.emit("launcher://changed", ());
    Ok(testing)
}

async fn start_testing_copy(public: &str, state: &Shared) -> Result<String, String> {
    let _guard = state.testing_copy.lock().await;
    let task = {
        let app = state.app.lock().unwrap();
        if let Some(testing) = app.existing_testing_copy(public) {
            return Ok(testing);
        }
        app.prepare_testing_copy(public)?
    };
    let (project, launch) = tauri::async_runtime::spawn_blocking(move || task.create())
        .await.map_err(|error| error.to_string())??;
    let mut app = state.app.lock().unwrap();
    let testing = app.register_testing_copy(public.to_owned(), project, launch);
    state.persist(&app);
    Ok(testing)
}

#[tauri::command]
async fn connect_workbench(
    testing: String,
    repository: String,
    branch: String,
    state: tauri::State<'_, Shared>,
    handle: tauri::AppHandle,
) -> Result<github_workbench::Link, String> {
    let repository = github_workbench::normalize_repository(&repository)
        .ok_or("Enter a GitHub repository and a public branch.")?;
    if !launcher::valid_branch(&branch) {
        return Err("Enter a GitHub repository and a public branch.".into());
    }
    let make_copy = testing.eq_ignore_ascii_case(&repository);
    if !make_copy { state.app.lock().unwrap().workbench_source(&testing)?; }
    let mut link = tauri::async_runtime::spawn_blocking(move || github_workbench::connect(testing, repository, branch))
        .await.map_err(|error| error.to_string())??;
    if make_copy { link.testing = start_testing_copy(&link.testing, &state).await?; }
    {
        let mut app = state.app.lock().unwrap();
        let public = match app.github_card(&link.repository) {
            Some(public) => public,
            None => {
                let launcher::Outcome::Value(public) = app.act(Action::AddRepoLink { link: format!("https://github.com/{}", link.repository) })? else {
                    return Err("Could not link the Public card.".into());
                };
                public.as_str().ok_or("Could not link the Public card.")?.to_owned()
            }
        };
        app.act(Action::SetProjectBranch { repo: public, value: Some(link.branch.clone()) })?;
        app.saved.github_workbench = Some(link.clone());
        state.persist(&app);
    }
    let _ = handle.emit("launcher://changed", ());
    Ok(link)
}

#[tauri::command]
fn disconnect_workbench(state: tauri::State<'_, Shared>, handle: tauri::AppHandle) {
    let mut app = state.app.lock().unwrap();
    app.saved.github_workbench = None;
    state.persist(&app);
    let _ = handle.emit("launcher://changed", ());
}

#[tauri::command]
async fn public_history(repo: String, state: tauri::State<'_, Shared>) -> Result<github_workbench::PublicFeed, String> {
    let link = state.app.lock().unwrap().saved.github_workbench.clone().ok_or("Connect a GitHub repository in Settings.")?;
    if !link.repository.eq_ignore_ascii_case(&repo) && link.testing != repo {
        return Err("This card is outside the linked workbench.".into());
    }
    tauri::async_runtime::spawn_blocking(move || github_workbench::feed(&link)).await.map_err(|error| error.to_string())?
}

#[tauri::command]
async fn preview_workbench_build(repo: String, build_id: u64, state: tauri::State<'_, Shared>) -> Result<String, String> {
    let (checkout, commit) = {
        let app = state.app.lock().unwrap();
        let build = app.build_history(&repo)?.builds.into_iter().find(|item| item.id == build_id && item.executable.is_some())
            .ok_or("Choose a successful Testing build.")?;
        (app.workbench_source(&repo)?, build.source)
    };
    tauri::async_runtime::spawn_blocking(move || github_workbench::preview(&checkout, &commit))
        .await.map_err(|error| error.to_string())?
}

#[tauri::command]
async fn publish_workbench_build(
    repo: String, build_id: u64, destination: String, branch: String, state: tauri::State<'_, Shared>,
) -> Result<String, String> {
    let (link, checkout, commit) = {
        let app = state.app.lock().unwrap();
        let link = app.saved.github_workbench.clone().ok_or("Connect a GitHub repository in Settings.")?;
        if link.testing != repo || link.repository != destination || link.branch != branch {
            return Err("The Testing card or its GitHub destination changed. Review it again.".into());
        }
        let build = app.build_history(&repo)?.builds.into_iter().find(|item| item.id == build_id)
            .ok_or("This build is no longer in Testing history.")?;
        if build.executable.is_none() {
            return Err("Choose a successful Testing build to publish.".into());
        }
        (link, app.workbench_source(&repo)?, build.source)
    };
    tauri::async_runtime::spawn_blocking(move || {
        let published = github_workbench::publish(&link, &checkout, &commit)?;
        build_history::record_publication(&launcher::project_state(&repo), build_id, build_history::Publication {
            repository: link.repository, branch: link.branch, commit: published.clone(), reverted_by: None,
        }).map_err(|error| format!("Published {published}, but could not update local history: {error}"))?;
        Ok(published)
    }).await.map_err(|error| error.to_string())?
}

#[tauri::command]
async fn remove_public_change(
    repo: String, commit: String, branch: String, expected_head: String, state: tauri::State<'_, Shared>,
) -> Result<String, String> {
    let link = state.app.lock().unwrap().saved.github_workbench.clone().ok_or("Connect a GitHub repository in Settings.")?;
    if !link.repository.eq_ignore_ascii_case(&repo) || link.branch != branch {
        return Err("The Public card or its GitHub branch changed. Review it again.".into());
    }
    tauri::async_runtime::spawn_blocking(move || {
        let reversal = github_workbench::revert(&link, &commit, &expected_head)?;
        build_history::record_reversal(&launcher::project_state(&link.testing), &link.repository, &link.branch, &commit, &reversal)
            .map_err(|error| format!("Reversed {commit}, but could not update local history: {error}"))?;
        Ok(reversal)
    }).await.map_err(|error| error.to_string())?
}

fn main() {
    // Before anything else: Finder and the Dock give an app a bare PATH, and an
    // AppImage's libraries must not reach the programs the launcher starts.
    platform::init_environment();
    // Fix and verify without a window, for the agent tool (scripts\vilauncher-agent.mjs fix):
    // `--fix <repo>` prints the job's log and a STAGE line. Debug and release builds alike.
    // It refuses (exit 1) unless AI agent access is on, and while another launcher window runs.
    if let Some(at) = std::env::args().position(|a| a == "--fix") {
        let Some(repo) = std::env::args().nth(at + 1) else {
            eprintln!("--fix needs a repo");
            return;
        };
        if let Err(reason) = fix_allowed() {
            eprintln!("refused: {reason}");
            std::process::exit(1);
        }
        let mut app = App::new(notify::Ctx::new(|| {}), settings_store::load());
        if let Err(error) = app.act(Action::Fix { repo }) {
            eprintln!("could not start the fix: {error}");
            return;
        }
        loop {
            let _ = app.snapshot();
            let (running, stage) = app.job_running();
            if !running {
                let _ = app.snapshot();
                settings_store::save(&app.saved, &mut String::new());
                println!("STAGE: {stage}");
                println!("{}", app.log_from(0).lines.join("\n"));
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(200));
        }
    }
    // Check without a window: the launcher's first snapshot, as JSON.
    if std::env::args().any(|a| a == "--dump-snapshot") {
        let mut app = App::new(notify::Ctx::new(|| {}), settings_store::load());
        for tries in 0..40 {
            std::thread::sleep(std::time::Duration::from_millis(250));
            let snapshot = serde_json::to_value(app.snapshot()).unwrap();
            // The list, and the PC's look unless it takes almost all the time.
            if snapshot["list"]["status"] != "loading"
                && (!snapshot["system"].is_null() || tries >= 36)
            {
                println!("{}", serde_json::to_string_pretty(&snapshot).unwrap());
                return;
            }
        }
        eprintln!("the project list did not arrive in 10 s");
        return;
    }
    launcher::migrate_old_folders();
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(tauri_plugin_window_state::Builder::default().build())
        .plugin(tauri_plugin_opener::init())
        .setup(|tauri_app| {
            // WKWebView has no edit shortcuts of its own: Cmd+C/V/X/A/Z and
            // Cmd+Q/H/W only work through a native menu with these items.
            #[cfg(target_os = "macos")]
            install_macos_menu(&tauri_app.handle().clone())?;
            let handle = tauri_app.handle().clone();
            let ctx = notify::Ctx::new(move || {
                let _ = handle.emit("launcher://changed", ());
            });
            let app = App::new(ctx, settings_store::load());
            tauri_app.manage(Shared {
                app: Mutex::new(app),
                testing_copy: tauri::async_runtime::Mutex::new(()),
                written: Mutex::new(String::new()),
            });
            if let Some(window) = tauri_app.get_webview_window("main") {
                glass(&window);
            }
            // The launcher looks for updates of installed projects on its own, every few minutes.
            let handle = tauri_app.handle().clone();
            std::thread::spawn(move || loop {
                std::thread::sleep(std::time::Duration::from_secs(60));
                let state = handle.state::<Shared>();
                let mut app = state.app.lock().unwrap();
                let ctx = app.ctx.clone();
                app.auto_check(&ctx);
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![snapshot, act, storage_scan, log, project_history, note_build,
            start_testing, connect_workbench, disconnect_workbench, public_history, preview_workbench_build, publish_workbench_build, remove_public_change])
        .run(tauri::generate_context!())
        .expect("Sublaunch could not start");
}

/// Why `--fix` may not run now, or `Ok` when it may: AI agent access must be on in
/// settings.json, and no other VILauncher.exe (the window) may be running.
fn fix_allowed() -> Result<(), String> {
    let text = std::fs::read_to_string(settings_store::file()).unwrap_or_default();
    let settings: serde_json::Value =
        serde_json::from_str(&text).unwrap_or(serde_json::Value::Null);
    if settings.get("agent_access") != Some(&serde_json::Value::Bool(true)) {
        return Err("AI agent access is off. Ask the player to turn on 'AI agent access' in Sublaunch Settings. Nothing was changed.".into());
    }
    if other_launcher_running()? {
        return Err(
            "Sublaunch is running. Close it first: Fix may need the files it holds.".into(),
        );
    }
    Ok(())
}

/// The macOS application menu: App (about, services, hide, quit), Edit
/// (undo, redo, cut, copy, paste, select all) and Window (minimise, zoom,
/// close). Without it, the standard keyboard shortcuts do nothing.
#[cfg(target_os = "macos")]
fn install_macos_menu(app: &tauri::AppHandle) -> tauri::Result<()> {
    use tauri::menu::{AboutMetadata, Menu, PredefinedMenuItem, Submenu};

    let name = brand::NAME;
    let app_menu = Submenu::with_items(
        app,
        name,
        true,
        &[
            &PredefinedMenuItem::about(
                app,
                Some(&format!("About {name}")),
                Some(AboutMetadata::default()),
            )?,
            &PredefinedMenuItem::separator(app)?,
            &PredefinedMenuItem::services(app, None)?,
            &PredefinedMenuItem::separator(app)?,
            &PredefinedMenuItem::hide(app, Some(&format!("Hide {name}")))?,
            &PredefinedMenuItem::hide_others(app, None)?,
            &PredefinedMenuItem::show_all(app, None)?,
            &PredefinedMenuItem::separator(app)?,
            &PredefinedMenuItem::quit(app, Some(&format!("Quit {name}")))?,
        ],
    )?;
    let edit = Submenu::with_items(
        app,
        "Edit",
        true,
        &[
            &PredefinedMenuItem::undo(app, None)?,
            &PredefinedMenuItem::redo(app, None)?,
            &PredefinedMenuItem::separator(app)?,
            &PredefinedMenuItem::cut(app, None)?,
            &PredefinedMenuItem::copy(app, None)?,
            &PredefinedMenuItem::paste(app, None)?,
            &PredefinedMenuItem::select_all(app, None)?,
        ],
    )?;
    let window = Submenu::with_items(
        app,
        "Window",
        true,
        &[
            &PredefinedMenuItem::minimize(app, None)?,
            &PredefinedMenuItem::maximize(app, Some("Zoom"))?,
            &PredefinedMenuItem::separator(app)?,
            &PredefinedMenuItem::close_window(app, None)?,
        ],
    )?;
    let menu = Menu::with_items(app, &[&app_menu, &edit, &window])?;
    app.set_menu(menu)?;
    Ok(())
}

/// Whether another launcher runs besides this process (tasklist on Windows, ps on macOS,
/// /proc on Linux).
/// A `--dump-snapshot` run is a check, not a window, so it never counts as one.
fn other_launcher_running() -> Result<bool, String> {
    if std::env::args().any(|a| a == "--dump-snapshot") {
        return Ok(false);
    }
    platform::other_launcher_running(std::process::id())
}

/// The system's own glass behind the window: Mica on Windows 11 (Acrylic on
/// Windows 10), the sidebar material on macOS. The UI keeps its own dark
/// ground where none is available.
fn glass(window: &tauri::WebviewWindow) {
    #[cfg(windows)]
    {
        if window_vibrancy::apply_mica(window, Some(true)).is_err() {
            let _ = window_vibrancy::apply_acrylic(window, Some((12, 10, 18, 200)));
        }
    }
    #[cfg(target_os = "macos")]
    {
        let _ = window_vibrancy::apply_vibrancy(
            window,
            window_vibrancy::NSVisualEffectMaterial::HudWindow,
            None,
            Some(12.0),
        );
    }
    let _ = window;
}
