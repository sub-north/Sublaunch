//! The launcher itself, without a window: the project list, installs,
//! builds, Play, saves, the settings and the background job. The window
//! (src/main.rs and the web UI in ../src) asks it for a snapshot and sends
//! it actions (src/commands.rs); it says when something changed through
//! [`Ctx`].
//!
//! No game files are included or downloaded: the player supplies their own.

use crate::notify::Ctx;
use crate::{
    brand, build_activity, build_zip, diagnose, fullscreen, job_log, patches, previous,
    rust_project, saves, script_preset, tools, updater,
};
use serde::{Deserialize, Serialize};
use std::io::{BufRead, BufReader};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Instant;

mod actions;
#[cfg(all(test, windows))]
mod parallel_install_tests;
mod presets;
mod reported;
mod testing_copy;
mod view;

pub(crate) use actions::{Action, Outcome};
pub(crate) use view::{LogView, Snapshot};

pub(crate) const EXE_NAME: &str = "game_scarlett_master.exe";
const SRT_PROFILE: &str = "local://srt-a936706";
const BUILD_FEED_PREFIX: &str = "local://build-feed/";
const SOURCE_PREFIX: &str = "local://source/";
const TESTING_PREFIX: &str = "local://testing/";

fn feed_id(repo: &str) -> Option<&str> {
    let id = repo.strip_prefix(BUILD_FEED_PREFIX)?;
    (id.as_bytes().first().is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        && id.len() <= 63
        && id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'))
    .then_some(id)
}

/// A Rust checkout already on this PC: `local://source/<id>`, where the id is the
/// first 16 bytes of the folder path's sha256 in lowercase hex.
fn source_id(repo: &str) -> Option<&str> {
    let id = repo.strip_prefix(SOURCE_PREFIX).or_else(|| repo.strip_prefix(TESTING_PREFIX))?;
    (id.len() == 32 && id.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)))
        .then_some(id)
}

fn uses_native_play(repo: &str) -> bool {
    repo == SRT_PROFILE
        || repo.starts_with("local://native-play/")
        || feed_id(repo).is_some()
        || repo.starts_with(SOURCE_PREFIX) && source_id(repo).is_some()
}
/// What a game folder must hold: the executable, its config and the main archives.
const REQUIRED: &[&str] = &[
    EXE_NAME,
    "MicrosoftGame.Config",
    "common.rpf",
    "data.rpf",
    "levels.rpf",
    "script.rpf",
    "shaders.rpf",
    "textures.rpf",
];

/// What VIPortLive's list says about a project beyond the play data: its id (its page is
/// viportlive.com/projects/<id>), whether it was taken down (and why), its tier and activity.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct Listing {
    pub id: Option<String>,
    pub nuked: Option<String>,
    pub tier: Option<String>,
    pub stars: Option<u64>,
    pub commits7d: Option<u64>,
}

/// A project the player can pick.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Project {
    #[serde(default)]
    pub listing: Listing,
    name: String,
    /// `owner/name` on GitHub.
    repo: String,
    branch: Option<String>,
    gpu: Vec<String>,
    fps: Option<f64>,
    render: Option<f64>,
    verified: bool,
    summary: String,
    custom: bool,
    /// A build already on this PC (not downloaded or built by the launcher).
    #[serde(default)]
    local_exe: Option<String>,
    #[serde(default)]
    archive_exe: Option<PathBuf>,
    /// What works, from the tracker.
    #[serde(default)]
    highlights: Vec<String>,
    /// What still stops it, from the tracker.
    #[serde(default)]
    blockers: Vec<String>,
}

impl Project {
    fn native_play(&self) -> bool {
        uses_native_play(&self.repo)
            && (self.local_exe.is_some()
                || feed_id(&self.repo).is_some()
                || source_id(&self.repo).is_some())
    }

    fn is_git(&self) -> bool {
        self.local_exe.is_none() && self.archive_exe.is_none()
    }

    /// A source tree imported from a ZIP: built in its folder, with no git remote.
    fn is_source_archive(&self) -> bool {
        self.repo.starts_with("archive://") && self.is_git()
    }

    /// The player's own checkout, built where it is: never cloned, moved or deleted.
    fn is_source_folder(&self) -> bool {
        source_id(&self.repo).is_some() && self.is_git()
    }

    fn archive_program(&self) -> Option<PathBuf> {
        self.archive_exe
            .as_ref()
            .map(|exe| repo_dir(&self.repo).join(exe))
    }

    fn runs_standalone(&self) -> bool {
        self.archive_exe
            .as_deref()
            .is_some_and(|exe| !build_zip::is_victory(exe))
            || rust_install(&self.repo).is_some()
    }

    fn web_url(&self) -> String {
        if self.repo.contains("://") {
            self.repo.clone()
        } else {
            format!("https://github.com/{}", self.repo)
        }
    }

    fn clone_url(&self) -> String {
        if let Some(id) = feed_id(&self.repo) {
            return brand::local_base()
                .join(brand::FOLDER)
                .join("feeds")
                .join(format!("{id}.git"))
                .display()
                .to_string();
        }
        if self.repo.contains("://") {
            self.repo.clone()
        } else {
            format!("https://github.com/{}.git", self.repo)
        }
    }
}

/// What is kept between runs.
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Saved {
    game_dir: String,
    /// "8 GB graphics card fix": smaller textures and a grey stand-in for missing ones.
    fix_8gb: bool,
    /// "Brighter shadows": a constant ambient light where ray tracing does not run.
    bright_shadows: bool,
    /// Whether the defaults above were set once.
    defaults_set: bool,
    /// The FSR upscaler DLL the player chose (Settings › Graphics), for the title's FidelityFX path.
    fsr_dll: Option<String>,
    bcpack_path: Option<String>,
    /// Windows builds on a Mac: the compatibility runner and MetalFX (runner.rs).
    mac_runner: crate::runner::Choice,
    /// Play in borderless fullscreen (off: a normal window). Off by default.
    fullscreen: bool,
    /// Default output resolution for projects without their own graphics settings.
    output: OutputResolution,
    /// Where projects are downloaded and built (empty: the default folder).
    install_dir: String,
    /// Where the shader and pipeline caches go, one folder per build (empty: `<install folder>\cache`).
    cache_dir: String,
    /// One saves folder every build plays from (empty: each build its own, `<install folder>\data\<build>`).
    saves_dir: String,
    /// Updates put off with "Later": (repo, the new version's commit).
    later: Vec<(String, String)>,
    /// The branch a git project is built from when the player chose one (repo, branch).
    /// Without one, the project's own branch from the feed is used.
    branches: Vec<(String, String)>,
    selected: Option<String>,
    custom: Vec<Project>,
    /// Installed projects as the list last had them, kept after VIPortLive drops or takes them down.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    kept: Vec<Project>,
    series_s: bool,
    render_scale: f32,
    extra_env: String,
    gpu_filter: usize,
    /// Show the projects VIPortLive took down. Off: hidden; on: listed, and they open VIPortLive's page.
    show_nuked: bool,
    /// The list's order: catalog, name, reported FPS, stars, recent commits, personal FPS.
    list_sort: usize,
    /// Which projects to list: 0 all, 1 tracked, 2 watchlist.
    list_tier: usize,
    /// The player's PC, where it differs from what the launcher found (advanced "By PC spec"): GB.
    spec_ram_gb: Option<f64>,
    spec_vram_gb: Option<f64>,
    /// Translate the shaders into the cache (`victory translate --cache`) before each Play.
    warm_before_play: bool,
    /// With the warm-up, also build the GPU pipelines (`--pipelines`; can take hours).
    warm_pipelines: bool,
    /// Extra arguments for `victory run`; the game's own go after `--`.
    launch_args: String,
    project_launch: std::collections::BTreeMap<String, ProjectLaunch>,
    pub(crate) github_workbench: Option<crate::github_workbench::Link>,
    #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    testing_copies: std::collections::BTreeMap<String, String>,
    launch_presets: Vec<LaunchPreset>,
    play_stats: crate::play_stats::History,
    include_exact_60_fps: bool,
    /// The version of the legal notice the player agreed to (0: not yet).
    notice_accepted: u32,
    /// Skip the warning shown before an update replaces a build (off: it is shown).
    skip_update_warning: bool,
    /// Let AI agents read logs and, when the player confirms each step, apply patches. Off by default.
    agent_access: bool,
    /// Keyboard keys drive the game's controller controls (controller_keys.rs). Off by default.
    controller_keys_on: bool,
    /// The key the player chose for a controller control, by control id; absent: the layer's own.
    controller_key_bindings: std::collections::BTreeMap<String, u16>,
    /// Ids of the responsibility warnings the player accepted ("import-repo", "agent-access", "agent-patch").
    acknowledged: Vec<String>,
    /// The window's language as a tag ("en", "zh-TW", "zh-CN"); none: the system's.
    pub(crate) language: Option<String>,
}

/// The legal notice's version: raised when its text changes in a way that needs a new yes.
pub(crate) const NOTICE_VERSION: u32 = 2;

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct LaunchPreset {
    name: String,
    args: String,
    switches: Option<String>,
    #[serde(default)]
    script_options: Option<script_preset::Options>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    projects: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    repo_script: Option<String>,
}

impl LaunchPreset {
    fn apply(&self, launch: &mut ProjectLaunch) {
        launch.args = Some(self.args.clone());
        if let Some(switches) = &self.switches {
            launch.switches = Some(switches.clone());
            launch.script_options = self.script_options;
        }
    }
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct ProjectLaunch {
    args: Option<String>,
    switches: Option<String>,
    script_options: Option<script_preset::Options>,
    selected_preset: Option<String>,
    preset_choice_confirmed: bool,
    /// Records a custom script accepted by an earlier build.
    confirmed_repo_script: Option<String>,
    graphics: Option<GraphicsSettings>,
    notes: String,
    /// Keep the game's own F1 settings for resolution, render scale and upscaler: the
    /// launcher then does not send those settings on each start (they would overwrite F1).
    #[serde(default)]
    keep_game_settings: bool,
    /// Add-ons turned on for this project, with what turning them off puts back (addons.rs).
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    addons: std::collections::BTreeMap<String, crate::addons::Applied>,
}

impl ProjectLaunch {
    fn has_confirmed_preset(&self) -> bool {
        self.preset_choice_confirmed
            || self.selected_preset.is_some()
            || self.confirmed_repo_script.is_some()
    }
}

#[derive(Clone, Copy, PartialEq, Serialize, Deserialize)]
pub(crate) struct GraphicsSettings {
    series_s: bool,
    render_scale: f32,
    fix_8gb: bool,
    bright_shadows: bool,
    fullscreen: bool,
    #[serde(default)]
    output: OutputResolution,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(crate) enum OutputResolution {
    #[default]
    Default,
    P720,
    P936,
    P1080,
    P1440,
    P2160,
}

impl OutputResolution {
    fn dimensions(self) -> Option<&'static str> {
        match self {
            Self::Default => None,
            Self::P720 => Some("1280x720"),
            Self::P936 => Some("1664x936"),
            Self::P1080 => Some("1920x1080"),
            Self::P1440 => Some("2560x1440"),
            Self::P2160 => Some("3840x2160"),
        }
    }
}

impl Saved {
    fn default_graphics(&self) -> GraphicsSettings {
        GraphicsSettings {
            series_s: self.series_s,
            render_scale: self.render_scale,
            fix_8gb: self.fix_8gb,
            bright_shadows: self.bright_shadows,
            fullscreen: self.fullscreen,
            output: self.output,
        }
    }

    fn set_default_graphics(&mut self, graphics: GraphicsSettings) {
        self.series_s = graphics.series_s;
        self.render_scale = graphics.render_scale;
        self.fix_8gb = graphics.fix_8gb;
        self.bright_shadows = graphics.bright_shadows;
        self.fullscreen = graphics.fullscreen;
        self.output = graphics.output;
    }

    fn graphics_for(&self, repo: &str) -> GraphicsSettings {
        self.project_launch
            .get(&project_key(repo))
            .and_then(|project| project.graphics)
            .unwrap_or_else(|| self.default_graphics())
    }

    fn launch_overrides(&self, repo: &str) -> (Vec<String>, String) {
        let project = self.project_launch.get(&project_key(repo));
        let args = project
            .and_then(|p| p.args.as_deref())
            .unwrap_or(&self.launch_args);
        let switches = project.and_then(|p| p.switches.as_deref());
        let mut extra = switches.map_or_else(|| self.extra_env.clone(), |_| String::new());
        if let Some(switches) = switches {
            extra.push('\n');
            extra.push_str(switches);
        }
        (split_args(args), extra)
    }
}

#[cfg(test)]
#[test]
fn default_graphics_round_trip_and_respect_project_overrides() {
    // Settings written by older versions have no output field.
    let mut saved: Saved = serde_json::from_str(r#"{"fullscreen":true}"#).unwrap();
    assert_eq!(saved.default_graphics().output, OutputResolution::Default);
    assert!(saved.default_graphics().fullscreen);
    let mut graphics = saved.default_graphics();
    graphics.series_s = true;
    graphics.render_scale = 0.75;
    graphics.fix_8gb = true;
    graphics.bright_shadows = true;
    graphics.fullscreen = false;

    let mut local = graphics;
    local.output = OutputResolution::P720;
    saved.project_launch.insert(
        "owner/custom".into(),
        ProjectLaunch {
            graphics: Some(local),
            ..ProjectLaunch::default()
        },
    );

    for output in [
        OutputResolution::P720,
        OutputResolution::P936,
        OutputResolution::P1080,
        OutputResolution::P1440,
        OutputResolution::P2160,
        OutputResolution::Default,
    ] {
        graphics.output = output;
        saved.set_default_graphics(graphics);
        assert!(saved.default_graphics() == graphics);
        let json = serde_json::to_string(&saved).unwrap();
        saved = serde_json::from_str(&json).unwrap();
        assert!(saved.default_graphics() == graphics);
        assert!(saved.graphics_for("owner/inherited") == graphics);
        assert!(saved.graphics_for("Owner/Custom") == local);
    }

    saved
        .project_launch
        .get_mut("owner/custom")
        .unwrap()
        .graphics = None;
    assert!(saved.graphics_for("owner/custom") == graphics);
}

#[cfg(test)]
#[test]
fn the_game_program_must_start_like_a_windows_program() {
    let root = std::env::temp_dir().join(format!("vl-game-magic-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    assert!(
        game_program_problem(&root).is_none(),
        "a missing file is not this check's"
    );
    std::fs::write(root.join(EXE_NAME), b"PKzip archive").unwrap();
    let problem = game_program_problem(&root).expect("a zip under the game's name");
    assert!(problem.contains("not a Windows program"));
    std::fs::write(root.join(EXE_NAME), b"MZ\x90\x00").unwrap();
    assert!(game_program_problem(&root).is_none());
    std::fs::remove_dir_all(root).unwrap();
}

#[cfg(test)]
#[test]
fn keeping_the_game_settings_leaves_the_render_variables_unset() {
    let root = std::env::temp_dir().join(format!("vl-keep-f1-{}", std::process::id()));
    let mut launch = test_launch(root.clone());
    launch.series_s = true;
    launch.output = OutputResolution::P1080;
    let project = test_project();
    let names = |launch: &Launch| {
        let mut c = Command::new("victory");
        victory_env(&mut c, &project, launch);
        c.get_envs()
            .map(|(key, _)| key.to_string_lossy().into_owned())
            .collect::<Vec<_>>()
    };
    assert!(names(&launch)
        .iter()
        .any(|key| key == "VICTORY_RENDER_SCALE"));
    launch.keep_game_settings = true;
    let kept = names(&launch);
    assert!(!kept.iter().any(|key| key == "VICTORY_RENDER_SCALE"
        || key == "VICTORY_OUTPUT"
        || key == "VICTORY_OWN_UPSCALER"));
}

#[cfg(test)]
#[test]
fn a_repo_with_no_rust_source_says_so() {
    // A repo that ships only ready-made programs has no Cargo.toml to build.
    let root = std::env::temp_dir().join(format!("vl-no-cargo-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("program.exe"), b"MZ").unwrap();
    let error = cargo_workspace(&root).unwrap_err();
    assert!(error.contains("no Rust source"), "{error}");
    std::fs::remove_dir_all(root).unwrap();
}

#[cfg(test)]
#[test]
fn a_chosen_branch_must_be_a_plain_git_branch_name() {
    for good in [
        "dev",
        "main",
        "feat/auto-vram",
        "release-1.2",
        "v2026.11.27",
    ] {
        assert!(valid_branch(good), "{good}");
    }
    for bad in [
        "", "-x", "a..b", "a//b", "/a", "a/", "a.lock", "a b", "a;rm", "a$b", "x.", "é",
    ] {
        assert!(!valid_branch(bad), "{bad}");
    }
}

#[cfg(test)]
#[test]
fn a_program_without_victory_symbols_is_not_a_victory_fork() {
    // RAZDA4A_XEN.exe exports D3D12SDKVersion and D3D12SDKPath and has a `run` command; a
    // program without them (or one that is not a program at all) is run as it always was.
    let root = std::env::temp_dir().join(format!("vl-fork-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let plain = root.join("game.exe");
    std::fs::write(&plain, b"MZ\x90\x00 no symbols").unwrap();
    assert!(!is_victory_fork(&plain));
    let symbols = root.join("fork.exe");
    std::fs::write(&symbols, b"MZ\x90\x00D3D12SDKVersion\0D3D12SDKPath\0").unwrap();
    assert!(!is_victory_fork(&symbols));
    std::fs::remove_dir_all(root).unwrap();
}

#[cfg(test)]
#[test]
fn project_launch_overrides_are_independent_and_can_be_empty() {
    let mut saved = Saved {
        launch_args: "--strict".into(),
        extra_env: "VICTORY_GLOBAL=1".into(),
        ..Saved::default()
    };
    saved.project_launch.insert(
        "owner/test".into(),
        ProjectLaunch {
            args: Some(String::new()),
            switches: None,
            ..ProjectLaunch::default()
        },
    );
    assert_eq!(
        saved.launch_overrides("Owner/Test"),
        (Vec::new(), "VICTORY_GLOBAL=1".into())
    );
    saved.project_launch.get_mut("owner/test").unwrap().switches = Some("VICTORY_LOCAL=1".into());
    assert_eq!(
        saved.launch_overrides("owner/test"),
        (Vec::new(), "\nVICTORY_LOCAL=1".into())
    );
    assert_eq!(
        saved.launch_overrides("owner/other"),
        (vec!["--strict".into()], "VICTORY_GLOBAL=1".into())
    );
    let mut graphics = saved.default_graphics();
    graphics.series_s = true;
    graphics.render_scale = 0.5;
    graphics.fix_8gb = true;
    graphics.fullscreen = true;
    saved.project_launch.get_mut("owner/test").unwrap().graphics = Some(graphics);
    assert!(saved.graphics_for("Owner/Test").fullscreen);
    assert!(!saved.graphics_for("owner/other").fullscreen);
}

/// Shared state of the background job (download, build, play).
#[derive(Default)]
pub(crate) struct Job {
    running: bool,
    play_stats: Option<crate::play_stats::History>,
    session: Option<crate::play_stats::Session>,
    history_settings: Option<serde_json::Value>,
    history_relaunch: bool,
    generation: u64,
    /// The project the job works on.
    repo: Option<String>,
    stage: String,
    warm_counts: Option<(u64, u64)>,
    warm_failed: bool,
    #[cfg(windows)]
    game_session: Option<Arc<crate::platform::play_session::PlaySession>>,
    #[cfg(windows)]
    stop_requested_at: Option<std::time::Instant>,
    followed_restart: bool,
    log: Vec<String>,
    omitted_log_lines: usize,
    imported_project: Option<Project>,
    removed_archive: Option<String>,
    import_error: Option<String>,
    failed: bool,
    /// The process running now, while the player may stop it (a warm-up).
    pid: Option<u32>,
    stoppable: bool,
    /// The player pressed Stop.
    stopped: bool,
    /// The program runs through a runner on a Mac (runner.rs), so Stop can end it in its bottle.
    through_runner: bool,
    /// The last job's output, for a finding that is fixed before the next Play.
    last_log: Vec<String>,
    /// A game folder the fixer found: the window moves the setting to it.
    fixed_game_dir: Option<String>,
    /// Settings a fixer lowered, applied to the saved project on the next look.
    adjusted_graphics: Option<(String, GraphicsSettings)>,
    /// Switches a repo's own docs recommend: merged into the saved project on the next look.
    adjusted_switches: Option<(String, Vec<(String, String)>)>,
}

/// How a project is started, read from the settings when its job starts.
/// The warm-up and Play share it, so the warm-up fills the cache Play reads.
#[derive(Clone)]
struct Launch {
    game_dir: PathBuf,
    /// The player's FSR upscaler DLL, if one is set (see [`set_streamline_switches`]).
    fsr_dll: Option<PathBuf>,
    bcpack_path: Option<PathBuf>,
    /// On a Mac through a runner with MetalFX on: the player's Streamline folder, for DLSS through MetalFX.
    metalfx: Option<PathBuf>,
    series_s: bool,
    scale: f32,
    output: OutputResolution,
    /// `VICTORY_*` lines: the player's switches and the graphics fixes.
    extra: String,
    use_script_defaults: bool,
    foxhound_preset: bool,
    keep_game_settings: bool,
    fullscreen: bool,
    warm_first: bool,
    pipelines: bool,
    args: Vec<String>,
    program_args: Vec<String>,
    /// The project's settings, so a fix can lower them and have them saved.
    graphics: GraphicsSettings,
    /// The first video card's maker, for the driver page.
    gpu_vendor: Option<&'static str>,
    /// What the PC is, for the advice conditions (known_problems.rs).
    hardware: crate::known_problems::Hardware,
}

/// How long the game files are trusted before they are looked at again.
const FILES_RECHECK: std::time::Duration = std::time::Duration::from_secs(3);

/// The game files `victory translate --cache` reads shaders from (those that exist are passed).
const WARM_FILES: &[&str] = &[
    "shaders.rpf",
    EXE_NAME,
    "XboxBvhBuilder.dll",
    "amd_fidelityfx_upscaler_xbox.dll",
];

/// Launch arguments as the player typed them: split at spaces, "double quotes" keeping one together.
fn split_args(s: &str) -> Vec<String> {
    let (mut out, mut cur, mut quoted, mut any) = (Vec::new(), String::new(), false, false);
    for ch in s.chars() {
        match ch {
            '"' => {
                quoted = !quoted;
                any = true;
            }
            c if c.is_whitespace() && !quoted => {
                if any {
                    out.push(std::mem::take(&mut cur));
                    any = false;
                }
            }
            c => {
                cur.push(c);
                any = true;
            }
        }
    }
    if any {
        out.push(cur);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::split_args;

    #[test]
    fn f1_menu_lines_are_the_switches_that_apply_at_the_next_play() {
        let text = "VICTORY_DLSS=1\nVICTORY_DLSS_MODE=quality\nnot a switch\nvictory_lower=1\nVICTORY_FRAMEGEN_X=2\n";
        assert_eq!(
            super::f1_menu_switches(text),
            vec![
                ("VICTORY_DLSS".to_string(), "1".to_string()),
                ("VICTORY_DLSS_MODE".to_string(), "quality".to_string()),
                ("VICTORY_FRAMEGEN_X".to_string(), "2".to_string()),
            ]
        );
    }

    #[test]
    fn rtx_generation_reads_the_card_name_as_neptune_does() {
        use super::rtx_generation;
        assert_eq!(rtx_generation("NVIDIA GeForce RTX 4060"), 40);
        assert_eq!(rtx_generation("NVIDIA GeForce RTX 5090"), 50);
        assert_eq!(rtx_generation("NVIDIA GeForce RTX 3050 Ti"), 30);
        assert_eq!(rtx_generation("NVIDIA GeForce GTX 1080"), 0);
        assert_eq!(rtx_generation("RTX 4060x"), 0);
        assert_eq!(rtx_generation("AMD Radeon RX 7900 XT"), 0);
    }

    #[test]
    fn streamline_switches_are_set_only_where_neptune_would_set_them() {
        use super::streamline_switches;
        let rtx40 = [(Some("nvidia"), "NVIDIA GeForce RTX 4060".to_string())];
        let menu = |text: &str| super::f1_menu_switches(text);
        let dir = std::env::temp_dir().join(format!("vl-streamline-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();

        // DLSS asked, NVIDIA's files not there: off, and the note names the missing file.
        let dlss = menu("VICTORY_DLSS=1\nVICTORY_DLSS_MODE=quality\n");
        let (env, notes) = streamline_switches(&dlss, "", &rtx40, true, true, false, &dir);
        assert!(env.is_empty());
        assert!(
            notes
                .iter()
                .any(|n| n.contains("sl.interposer.dll is not in")),
            "{notes:?}"
        );

        // With the files: DLSS on, with the menu's mode.
        let files = crate::streamline::needed(true, true);
        for file in &files {
            std::fs::write(dir.join(file), b"").unwrap();
        }
        crate::streamline::record_for_tests(&dir, &files);
        let (env, _) = streamline_switches(&dlss, "", &rtx40, true, true, false, &dir);
        assert!(env.contains(&("VICTORY_DLSS".to_string(), "1".to_string())));
        assert!(env.contains(&("VICTORY_DLSS_MODE".to_string(), "quality".to_string())));
        assert!(env.iter().any(|(name, _)| name == "VICTORY_STREAMLINE_DIR"));
        assert!(!env.iter().any(|(name, _)| name == "VICTORY_FRAMEGEN"));

        // Frame generation needs draw threads; without them it is off.
        let frames = menu("VICTORY_FRAMEGEN=1\nVICTORY_FRAMEGEN_X=3\n");
        let (env, notes) = streamline_switches(&frames, "", &rtx40, true, true, false, &dir);
        assert!(env.is_empty());
        assert!(
            notes.iter().any(|n| n.contains("Extra draw threads")),
            "{notes:?}"
        );

        // With draw threads, an RTX 40 card gets 2x (3x needs RTX 50).
        let (env, notes) =
            streamline_switches(&frames, "VICTORY_THIN=1", &rtx40, true, true, false, &dir);
        assert!(env.contains(&("VICTORY_FRAMEGEN".to_string(), "1".to_string())));
        assert!(env.contains(&("VICTORY_FRAMEGEN_X".to_string(), "2".to_string())));
        assert!(
            notes
                .iter()
                .any(|n| n.contains("more than 2x needs an RTX 50")),
            "{notes:?}"
        );

        // No NVIDIA card, or the player's own Launch options name the switches: nothing is set.
        let amd = [(Some("amd"), "AMD Radeon RX 7900 XT".to_string())];
        let (env, notes) = streamline_switches(&dlss, "", &amd, true, true, false, &dir);
        assert!(env.is_empty());
        assert!(
            notes.iter().any(|n| n.contains("no NVIDIA RTX card")),
            "{notes:?}"
        );
        let (env, _) =
            streamline_switches(&dlss, "VICTORY_DLSS=0", &rtx40, true, true, false, &dir);
        assert!(env.is_empty());

        // The menu's DLSS off and frame generation off: nothing to do, no note.
        let off = menu("VICTORY_DLSS=0\nVICTORY_FRAMEGEN=0\n");
        let (env, notes) = streamline_switches(&off, "", &rtx40, true, true, false, &dir);
        assert!(env.is_empty() && notes.is_empty());

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn dlss_runs_through_metalfx_on_a_mac_with_the_players_own_files() {
        use super::streamline_switches;
        let apple = [(Some("apple"), "Apple M5 (Unified Memory)".to_string())];
        let menu = |text: &str| super::f1_menu_switches(text);
        let dir = std::env::temp_dir().join(format!("vl-metalfx-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let dlss = menu("VICTORY_DLSS=1\nVICTORY_DLSS_MODE=balanced\nVICTORY_FRAMEGEN=1\n");

        // Without MetalFX, a Mac gets nothing (NVIDIA's files are checked on Windows only).
        let (env, notes) = streamline_switches(&dlss, "", &apple, false, true, false, &dir);
        assert!(env.is_empty());
        assert!(
            notes.iter().any(|n| n.contains("checked on Windows only")),
            "{notes:?}"
        );

        // With MetalFX but an empty folder: off, and the note names the missing file.
        let (env, notes) = streamline_switches(&dlss, "", &apple, false, true, true, &dir);
        assert!(env.is_empty());
        assert!(notes.iter().any(|n| n.contains("is not in")), "{notes:?}");

        // With the files there (no record needed): DLSS on with the menu's mode; frame generation off.
        for file in crate::streamline::needed(false, true) {
            std::fs::write(dir.join(file), b"").unwrap();
        }
        let (env, notes) = streamline_switches(&dlss, "", &apple, false, true, true, &dir);
        assert!(env.contains(&("VICTORY_DLSS".to_string(), "1".to_string())));
        assert!(env.contains(&("VICTORY_DLSS_MODE".to_string(), "balanced".to_string())));
        assert!(!env.iter().any(|(name, _)| name == "VICTORY_FRAMEGEN"));
        assert!(
            notes
                .iter()
                .any(|n| n.contains("frame generation does not run through MetalFX")),
            "{notes:?}"
        );
        assert!(
            notes
                .iter()
                .any(|n| n.contains("through MetalFX, with the Streamline files")),
            "{notes:?}"
        );

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn launch_arguments_split_at_spaces_and_keep_quotes_together() {
        assert_eq!(split_args(""), Vec::<String>::new());
        assert_eq!(split_args("  --strict   "), ["--strict"]);
        assert_eq!(
            split_args("--strict -- -windowed"),
            ["--strict", "--", "-windowed"]
        );
        assert_eq!(
            split_args(r#"-- -name "two words" """#),
            ["--", "-name", "two words", ""]
        );
    }
}

/// The project list as the background fetch leaves it: not yet, or the list or why not.
/// The drive search: not started, running, or its result.
type FindingSlot = Arc<Mutex<Option<Option<Result<String, String>>>>>;

pub(crate) struct App {
    pub(crate) saved: Saved,
    pub(crate) updater: updater::Updater,
    /// "Get NVIDIA's files": the background download and its last status.
    pub(crate) streamline: crate::streamline::Shared,
    pub(crate) job: Arc<Mutex<Job>>,
    builds: ProjectBuilds,
    next_generation: u64,
    files: Vec<(&'static str, bool)>,
    files_for: String,
    /// A new install folder waiting for "move the projects there?" (from, to).
    pub(crate) pending_move: Option<(PathBuf, PathBuf)>,
    /// The folder the files were checked in was empty.
    empty: bool,
    /// The game's drive is not connected (an external SSD that is unplugged).
    unplugged: bool,
    /// When the game files were last looked at.
    files_checked: Option<Instant>,
    /// The drive search: `None` idle, `Some(None)` searching, `Some(Some(r))` done.
    finding: FindingSlot,
    /// What is known about each project's install, by repo.
    repos: Arc<Mutex<std::collections::HashMap<String, RepoState>>>,
    /// When every installed project was last checked for updates.
    last_auto_check: Option<Instant>,
    /// Why the last drive search found no game.
    pub(crate) find_error: Option<String>,
    /// Says that something changed, so the window asks for a new snapshot.
    pub(crate) ctx: Ctx,
    /// Which projects are on disk, and when that was looked at.
    installed_cache: Mutex<std::collections::HashMap<String, (Instant, bool)>>,
    /// The memory each project's text reports, with a hash of that text: read again only when it changes.
    reported_cache: Mutex<std::collections::HashMap<String, (u64, reported::Reported)>>,
    /// The player's PC, once it was looked at (in the background at start).
    pub(crate) system: Arc<Mutex<Option<crate::system::SystemInfo>>>,
    /// The system's languages in order of preference, as the window reported them.
    pub(crate) system_languages: Vec<String>,
}

#[derive(Default)]
struct ProjectBuilds(std::collections::BTreeMap<String, Arc<Mutex<Job>>>);

impl ProjectBuilds {
    fn key(repo: &str) -> String {
        // Use the install folder identity, including Windows' case insensitivity.
        slug(repo).to_ascii_lowercase()
    }

    fn get(&self, repo: &str) -> Option<&Arc<Mutex<Job>>> {
        self.0.get(&Self::key(repo))
    }

    fn start(&mut self, repo: &str, generation: u64) -> Option<Arc<Mutex<Job>>> {
        if self
            .get(repo)
            .is_some_and(|job| job.lock().unwrap().running)
        {
            return None;
        }
        let job = Arc::new(Mutex::new(Job {
            running: true,
            generation,
            repo: Some(repo.to_owned()),
            ..Job::default()
        }));
        self.0.insert(Self::key(repo), job.clone());
        Some(job)
    }

    fn running(&self) -> usize {
        self.0
            .values()
            .filter(|job| job.lock().unwrap().running)
            .count()
    }
}

#[test]
fn parallel_builds_reserve_each_install_folder_and_keep_separate_logs() {
    let mut builds = ProjectBuilds::default();
    let first = builds.start("owner/example", 1).unwrap();
    let second = builds.start("owner/other", 2).unwrap();
    assert!(builds.start("Owner/EXAMPLE", 3).is_none());
    first.lock().unwrap().log.push("first".into());
    second.lock().unwrap().log.push("second".into());
    assert_eq!(builds.running(), 2);
    assert_eq!(
        builds.get("owner/example").unwrap().lock().unwrap().log,
        ["first"]
    );
    assert_eq!(
        builds.get("owner/other").unwrap().lock().unwrap().log,
        ["second"]
    );
    first.lock().unwrap().running = false;
    assert_eq!(builds.running(), 1);
    assert!(builds.start("owner/example", 3).is_some());
}

/// How often installed projects are checked for updates: every 15 minutes.
const AUTO_CHECK_SECS: f64 = 15.0 * 60.0;

/// A project's install on this PC and the newest version online.
#[derive(Clone, Default)]
pub(crate) struct RepoState {
    checking: bool,
    /// Built and ready to play.
    installed: bool,
    /// The commit the installed build was made from.
    built: Option<String>,
    /// The player's name for the installed build (`build-name.txt`), when it has one.
    build_name: Option<String>,
    installed_build_id: Option<u64>,
    /// The newest commit online (`None` while unknown or unreachable).
    remote: Option<String>,
    activity: Option<build_activity::BuildActivity>,
}

/// What the background job does.
#[derive(Clone, PartialEq)]
pub(crate) enum Kind {
    Install,
    Play(saves::LaunchSave),
    Uninstall,
    /// Shaders into the cache ahead of time, without playing.
    Warm,
    /// Known problems: fix and verify them without playing.
    Fix,
    /// The player's "Clear shader cache" (opt-in), through the same fix step as Fix.
    ClearCache,
    /// Swap the installed build with the previous one (previous.rs).
    Rollback,
}

/// Whether `name` is a branch a player may build: letters, digits and `._/-`, in git's
/// rules for branch names (no `..`, no empty parts, no leading `-`), checked before git sees it.
pub(crate) fn valid_branch(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 200
        && !name.starts_with(['-', '/'])
        && !name.ends_with(['/', '.'])
        && !name.ends_with(".lock")
        && !name.contains("..")
        && !name.contains("//")
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._/-".contains(&byte))
}

fn project_key(repo: &str) -> String {
    if repo.contains("://") {
        repo.to_owned()
    } else {
        repo.to_ascii_lowercase()
    }
}

fn slug(repo: &str) -> String {
    if repo.contains("://") {
        let hash = ring::digest::digest(&ring::digest::SHA256, repo.as_bytes());
        let hex: String = hash.as_ref()[..16]
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        return format!("git-{hex}");
    }
    repo.replace('/', "_")
}

#[derive(Serialize, Deserialize)]
struct RustInstall {
    executable: Option<PathBuf>,
}

const RUST_INSTALL_MARKER: &str = "mandyhub-rust.json";

fn rust_install_file(repo: &str) -> PathBuf {
    target_dir(repo).join(RUST_INSTALL_MARKER)
}

fn rust_install(repo: &str) -> Option<RustInstall> {
    serde_json::from_slice(&std::fs::read(rust_install_file(repo)).ok()?).ok()
}

fn project_installed(repo: &str) -> bool {
    match rust_install(repo) {
        Some(install) => install
            .executable
            .is_none_or(|exe| target_dir(repo).join(exe).is_file()),
        None => built_exe(repo).is_file(),
    }
}
fn repo_dir(repo: &str) -> PathBuf {
    repo_dir_in(&sources_root(), repo)
}

fn repo_dir_in(sources: &Path, repo: &str) -> PathBuf {
    if let Some(id) = source_id(repo) {
        if let Some(dir) = read_source(sources, id) {
            return dir;
        }
    }
    workspace().join("repos").join(slug(repo))
}

/// Where linked source folders are remembered: `%LOCALAPPDATA%\Sublaunch\sources`.
/// They stay with the launcher's own data even when the install folder moves.
fn sources_root() -> PathBuf {
    #[cfg(test)]
    if let Some(dir) = TEST_SOURCES_DIR.lock().unwrap().clone() {
        return dir;
    }
    brand::local_base().join(brand::FOLDER).join("sources")
}

#[cfg(test)]
static TEST_SOURCES_DIR: Mutex<Option<PathBuf>> = Mutex::new(None);

fn source_file(root: &Path, id: &str) -> PathBuf {
    root.join(format!("{id}.txt"))
}

/// The folder remembered for `id`: the first line of its file, when it has one.
fn read_source(root: &Path, id: &str) -> Option<PathBuf> {
    let text = std::fs::read_to_string(source_file(root, id)).ok()?;
    let path = text.lines().next()?.trim();
    (!path.is_empty()).then(|| PathBuf::from(path))
}

/// The id a folder gets: the first 16 bytes of the sha256 of its absolute path,
/// written with backslashes and lowercase, so the same folder always matches.
fn source_folder_id(dir: &Path) -> String {
    let absolute = std::path::absolute(dir).unwrap_or_else(|_| dir.to_path_buf());
    let normalized = absolute.to_string_lossy().replace('/', "\\").to_ascii_lowercase();
    let hash = ring::digest::digest(&ring::digest::SHA256, normalized.as_bytes());
    hash.as_ref()[..16]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// Remembers `dir` and answers the card's repo (`local://source/<id>`).
fn store_source(root: &Path, dir: &Path) -> Result<String, String> {
    let absolute = std::path::absolute(dir)
        .map_err(|error| format!("Could not read {}: {error}", dir.display()))?;
    std::fs::create_dir_all(root)
        .map_err(|error| format!("Could not make {}: {error}", root.display()))?;
    let id = source_folder_id(&absolute);
    std::fs::write(source_file(root, &id), format!("{}\n", absolute.display()))
        .map_err(|error| format!("Could not remember {}: {error}", absolute.display()))?;
    Ok(format!("{SOURCE_PREFIX}{id}"))
}

/// Whether `dir` is a source folder the player linked, so it is never deleted.
fn is_linked_source(dir: &Path) -> bool {
    let target = std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    let Ok(entries) = std::fs::read_dir(sources_root()) else {
        return false;
    };
    entries.flatten().any(|entry| {
        let path = entry.path();
        if path.extension().is_none_or(|ext| ext != "txt") {
            return false;
        }
        let Some(id) = path.file_stem().and_then(|name| name.to_str()) else {
            return false;
        };
        let Some(stored) = read_source(&sources_root(), id) else {
            return false;
        };
        std::fs::canonicalize(&stored).unwrap_or(stored) == target
    })
}
fn target_dir(repo: &str) -> PathBuf {
    workspace().join("target").join(slug(repo))
}
fn built_exe(repo: &str) -> PathBuf {
    let dir = repo_dir(repo);
    let workspace = cargo_workspace(&dir).unwrap_or_else(|_| dir.clone());
    let target = target_dir(repo);
    let executable = victory_program(&target.join(detect_build_profile(&workspace)));
    let previous = victory_program(&target.join("release"));
    if workspace != dir && !executable.is_file() && previous.is_file() {
        return previous;
    }
    executable
}

/// The program a victory build leaves in `dir`: the native name (`victory`),
/// else the `.exe` a Windows build made, else the native name for the error.
fn victory_program(dir: &Path) -> PathBuf {
    let native = dir.join(crate::platform::exe_name("victory"));
    if native.is_file() {
        return native;
    }
    #[cfg(not(windows))]
    {
        let windows = dir.join("victory.exe");
        if windows.is_file() {
            return windows;
        }
    }
    native
}

/// Most projects build at the root. Some wrap a Cargo workspace one level down.
fn cargo_workspace(repo: &Path) -> Result<PathBuf, String> {
    if repo.join("Cargo.toml").is_file() {
        return Ok(repo.to_owned());
    }
    let entries = std::fs::read_dir(repo)
        .map_err(|error| format!("Could not inspect {}: {error}", repo.display()))?;
    let mut nested = Vec::new();
    let mut victory = Vec::new();
    for entry in entries {
        let entry =
            entry.map_err(|error| format!("Could not inspect {}: {error}", repo.display()))?;
        let path = entry.path();
        if entry.file_type().is_ok_and(|kind| kind.is_dir()) && path.join("Cargo.toml").is_file() {
            if path.join("apps/victory/Cargo.toml").is_file() {
                victory.push(path.clone());
            }
            nested.push(path);
        }
    }
    let candidates = if victory.is_empty() {
        &nested
    } else {
        &victory
    };
    match candidates.as_slice() {
        [workspace] => Ok(workspace.clone()),
        [] => Err(format!(
            "No Cargo.toml found at {} or one folder down. The launcher builds Rust source only. This repo has no Rust source, so it cannot be built here: it may ship ready-made programs instead. Ask its maker for the source.",
            repo.display()
        )),
        _ => Err(format!("Multiple nested Cargo projects found in {}. Put a workspace manifest at the repository root.", repo.display())),
    }
}

#[cfg(test)]
#[test]
fn finds_a_unique_nested_victory_workspace_and_prefers_the_root() {
    let root = std::env::temp_dir().join(format!("vilauncher-workspace-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let nested = root.join("cool_fox");
    std::fs::create_dir_all(nested.join("apps/victory")).unwrap();
    std::fs::write(nested.join("Cargo.toml"), "[profile.diag]").unwrap();
    std::fs::write(nested.join("apps/victory/Cargo.toml"), "").unwrap();
    assert_eq!(cargo_workspace(&root).unwrap(), nested);
    assert_eq!(detect_build_profile(&nested), "release");
    let other = root.join("other");
    std::fs::create_dir_all(other.join("apps/victory")).unwrap();
    std::fs::write(other.join("Cargo.toml"), "").unwrap();
    std::fs::write(other.join("apps/victory/Cargo.toml"), "").unwrap();
    assert!(cargo_workspace(&root).is_err());
    std::fs::write(root.join("Cargo.toml"), "").unwrap();
    assert_eq!(cargo_workspace(&root).unwrap(), root);
    std::fs::remove_dir_all(root).unwrap();
}

fn documented_scarlet_script(root: &Path) -> Option<&'static str> {
    let readme = std::fs::read_to_string(root.join("README.md"))
        .ok()?
        .to_ascii_lowercase()
        .replace('/', "\\");
    if !readme
        .lines()
        .any(|line| line.trim() == "cargo build --release --bin victory")
    {
        return None;
    }
    ["scarlet-fps", "play-3070"].into_iter().find(|stem| {
        let argument = format!(".\\scripts\\{stem}.ps1");
        root.join("scripts").join(format!("{stem}.ps1")).is_file()
            && readme.lines().any(|line| {
                let mut words = line.split_whitespace();
                matches!(words.next(), Some("powershell" | "powershell.exe" | "pwsh"))
                    && words.any(|word| word.trim_matches(['"', '\'']) == argument)
            })
    })
}

/// Chooses the project's build profile, honoring a documented Scarlet release build.
fn detect_build_profile(repo_dir: &Path) -> &'static str {
    // Players get the plain release build. A project's `diag` profile is its development
    // build (slower, with diagnostics) and is not what a player should run by default.
    let _ = repo_dir;
    "release"
}

/// Reads VICTORY_* environment variables from a project's scripts/play.ps1.
fn detect_launch_env(repo_dir: &Path) -> Vec<(String, String)> {
    let script = repo_dir.join("scripts").join("play.ps1");
    let Ok(text) = std::fs::read_to_string(&script) else {
        return Vec::new();
    };
    let mut vars = Vec::new();
    // Parse PowerShell hashtable lines like: VICTORY_FOO = '1'; VICTORY_BAR = '2'
    // They appear inside $settings = @{ ... } and in conditional blocks.
    for line in text.lines() {
        let line = line.trim().trim_end_matches(';').trim();
        // Match lines containing VICTORY_ assignments with single-quoted values.
        for part in line.split(';') {
            let part = part.trim();
            if let Some((k, v)) = part.split_once('=') {
                let k = k.trim().trim_start_matches("$settings.");
                let v = v.trim().trim_matches('\'').trim_matches('"');
                if k.starts_with("VICTORY_") && !k.contains(' ') {
                    vars.push((k.to_string(), v.to_string()));
                }
            }
        }
    }
    vars
}
/// The commit an installed build was made from, written after a build.
fn built_file(repo: &str) -> PathBuf {
    target_dir(repo).join("built-from.txt")
}

/// The optional name a player gave an installed build (`build-name.txt`), one line;
/// a missing, unreadable or empty file is simply no name.
fn build_name(repo: &str) -> Option<String> {
    std::fs::read_to_string(target_dir(repo).join("build-name.txt"))
        .ok()
        .map(|name| name.trim().to_owned())
        .filter(|name| !name.is_empty())
}

fn feed_build_matches(head: Option<&str>, stamp: Option<&str>) -> bool {
    head.zip(stamp)
        .is_some_and(|(head, stamp)| !head.trim().is_empty() && head.trim() == stamp.trim())
}

/// The commit a linked folder is at after a build, `+dirty` when it has edits.
/// The edits are part of the build, so they are named rather than refused.
fn source_folder_stamp(job: &Arc<Mutex<Job>>, dir: &Path) -> Option<String> {
    let mut rev = tools::git();
    rev.args(["rev-parse", "HEAD"]).current_dir(dir);
    hide_window(&mut rev);
    let head = rev
        .output()
        .ok()
        .filter(|out| out.status.success())
        .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_owned())
        .filter(|head| !head.is_empty())?;
    let mut status = tools::git();
    status.args(["status", "--porcelain"]).current_dir(dir);
    hide_window(&mut status);
    let dirty = status
        .output()
        .ok()
        .filter(|out| out.status.success())
        .is_some_and(|out| !out.stdout.is_empty());
    if dirty {
        job.lock()
            .unwrap()
            .log
            .push("Warning: the build includes uncommitted changes.".into());
        Some(format!("{head}+dirty"))
    } else {
        Some(head)
    }
}

// Rollback swaps the binary and its stamp, not the checkout used by add-ons and Fix.
fn require_matching_feed_checkout(repo: &str) -> Result<(), String> {
    if feed_id(repo).is_none() {
        return Ok(());
    }
    let mut git = tools::git();
    git.args(["rev-parse", "HEAD"]).current_dir(repo_dir(repo));
    hide_window(&mut git);
    let head = git.output().ok().filter(|out| out.status.success());
    let stamp = std::fs::read_to_string(built_file(repo)).ok();
    let head = head.as_ref().and_then(|out| std::str::from_utf8(&out.stdout).ok());
    if !feed_build_matches(head, stamp.as_deref()) {
        return Err(msg_str!("The source does not match the installed build. Use Update & Build before changing add-ons or running Fix.").into());
    }
    Ok(())
}

/// The build an update replaced, kept for one restore (previous.rs). Not the saves.
fn previous_dir(repo: &str) -> PathBuf {
    workspace().join("previous").join(slug(repo))
}

/// The program the installed build runs: a Rust project's recorded exe, else victory.exe.
fn installed_exe(repo: &str) -> PathBuf {
    match rust_install(repo).and_then(|install| install.executable) {
        Some(exe) => target_dir(repo).join(exe),
        None => built_exe(repo),
    }
}

/// The newest commit of `p`'s branch online (`git ls-remote`, no download).
fn remote_head(p: &Project) -> Option<String> {
    let url = p.clone_url();
    let mut c = tools::git();
    c.args(["ls-remote", "--"]).arg(&url);
    match &p.branch {
        Some(b) => c.arg(format!("refs/heads/{b}")),
        None => c.arg("HEAD"),
    };
    hide_window(&mut c);
    let out = c.output().ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    text.split_whitespace()
        .next()
        .filter(|hash| {
            matches!(hash.len(), 40 | 64) && hash.bytes().all(|byte| byte.is_ascii_hexdigit())
        })
        .map(str::to_string)
}

fn repo_state(p: &Project) -> RepoState {
    let mut state = repo_install_state(p);
    if state.installed {
        state.installed_build_id = project_exe(p).ok().and_then(|exe| {
            let (program, _) = crate::platform::program_for(&exe);
            crate::build_history::installed_id(&project_state(&p.repo), &program, state.built.as_deref())
        });
    }
    state
}

fn repo_install_state(p: &Project) -> RepoState {
    if let Some(exe) = p.archive_program() {
        return RepoState {
            installed: crate::platform::is_program(&exe),
            activity: build_activity::BuildActivity::read(&target_dir(&p.repo)),
            ..RepoState::default()
        };
    }
    if let Some(exe) = &p.local_exe {
        return RepoState {
            installed: Path::new(exe).is_file(),
            built: Some("local".into()),
            ..RepoState::default()
        };
    }
    RepoState {
        checking: false,
        installed: project_installed(&p.repo),
        built: std::fs::read_to_string(built_file(&p.repo))
            .ok()
            .map(|s| s.trim().to_string()),
        build_name: build_name(&p.repo),
        installed_build_id: None,
        // A taken-down project is not fetched from its repo again: its copy stays as it is.
        // A folder on this PC has no remote to compare with.
        remote: if p.is_source_folder() || p.is_source_archive() || p.listing.nuked.is_some() {
            None
        } else {
            remote_head(p)
        },
        activity: build_activity::BuildActivity::read(&target_dir(&p.repo)),
    }
}

/// A folder from what the player typed or picked: quotes and spaces off, and
/// the folder of a file if a file was given (the game's exe, say).
fn normalize_dir(s: &str) -> PathBuf {
    let t = s.trim().trim_matches('"').trim();
    let p = PathBuf::from(t);
    if p.is_file() {
        p.parent().map(Path::to_path_buf).unwrap_or(p)
    } else {
        p
    }
}

/// The folder holding the game's exe: `dir` itself or a folder under it, at
/// most `depth` levels down.
fn find_game_in(dir: &Path, depth: u32) -> Option<PathBuf> {
    if dir.join(EXE_NAME).is_file() {
        return Some(dir.to_path_buf());
    }
    if depth == 0 {
        return None;
    }
    let entries = std::fs::read_dir(dir).ok()?;
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().to_lowercase();
        // Not worth walking into.
        let skip = [
            "windows",
            "program files",
            "program files (x86)",
            "programdata",
            "appdata",
            // macOS
            "library",
            "system",
            "private",
            "applications",
            "volumes",
        ];
        if name.starts_with('$') || name.starts_with('.') || skip.contains(&name.as_str()) {
            continue;
        }
        if e.file_type().map(|t| t.is_dir()).unwrap_or(false) {
            if let Some(found) = find_game_in(&e.path(), depth - 1) {
                return Some(found);
            }
        }
    }
    None
}

/// The part of a saved folder after its drive: `Games\Scarlett` for `E:\Games\Scarlett`.
fn folder_tail(saved: &Path) -> Option<PathBuf> {
    let tail: PathBuf = saved
        .components()
        .skip_while(|c| matches!(c, Component::Prefix(_) | Component::RootDir))
        .collect();
    (!tail.as_os_str().is_empty()).then_some(tail)
}

/// The same folder on another connected drive or volume that holds the game,
/// for when the drive letter or volume name changed (an external SSD that
/// came back as F: instead of E:, a volume that remounted under another name).
fn find_moved_game(saved: &Path) -> Option<PathBuf> {
    let tail = folder_tail(saved)?;
    crate::platform::moved_folder_candidates(saved, &tail)
        .into_iter()
        .find(|candidate| candidate.join(EXE_NAME).is_file())
}

fn drive_connected(dir: &Path) -> bool {
    crate::platform::drive_connected(dir)
}

/// Every drive's or volume's folders, three levels down, for the game's exe.
fn search_drives() -> Result<String, String> {
    for root in crate::platform::game_search_roots() {
        if let Some(found) = find_game_in(&root, 3) {
            return Ok(found.display().to_string());
        }
    }
    Err(msg_str!("The game was not found on any drive. Choose its folder with Browse.").into())
}

/// Where the launcher keeps repos it downloads: `%LOCALAPPDATA%\VILauncher` unless moved.
fn workspace() -> PathBuf {
    INSTALL_DIR
        .lock()
        .unwrap()
        .clone()
        .unwrap_or_else(default_workspace)
}

/// `%LOCALAPPDATA%\VILauncher`: where projects go unless the player chose
/// another folder (Settings: Install folder).
pub(crate) fn default_workspace() -> PathBuf {
    brand::local_base().join(brand::FOLDER)
}

/// The install folder the player chose, if any.
static INSTALL_DIR: Mutex<Option<PathBuf>> = Mutex::new(None);

fn set_install_dir(dir: &str) {
    let d = dir.trim();
    *INSTALL_DIR.lock().unwrap() = (!d.is_empty()).then(|| PathBuf::from(d));
}

/// The shader cache folder the player chose, if any (Settings: Shader cache folder).
static CACHE_DIR: Mutex<Option<PathBuf>> = Mutex::new(None);
/// The shared saves folder the player chose, if any (Settings: Saves folder).
static SAVES_DIR: Mutex<Option<PathBuf>> = Mutex::new(None);

fn set_cache_dir(dir: &str) {
    let d = dir.trim();
    *CACHE_DIR.lock().unwrap() = (!d.is_empty()).then(|| PathBuf::from(d));
}

fn set_saves_dir(dir: &str) {
    let d = dir.trim();
    *SAVES_DIR.lock().unwrap() = (!d.is_empty()).then(|| PathBuf::from(d));
}

/// Where every build's shader and pipeline cache lives: the chosen folder, else
/// `<workspace>\cache`. Each build has its own folder inside ([`project_cache`]).
fn cache_root() -> PathBuf {
    CACHE_DIR
        .lock()
        .unwrap()
        .clone()
        .unwrap_or_else(|| workspace().join("cache"))
}

/// The build's shader cache (`VICTORY_CACHE_DIR`).
fn project_cache(repo: &str) -> PathBuf {
    if uses_native_play(repo) {
        return workspace().join("cache").join(slug(repo));
    }
    cache_root().join(slug(repo))
}

/// The shared saves folder, when the player chose one.
fn shared_saves() -> Option<PathBuf> {
    SAVES_DIR.lock().unwrap().clone()
}

/// The folder every native card's saves live under: `%LOCALAPPDATA%\Sublaunch\saves`.
/// The game puts its title folder (`saves::title_id()`) inside it.
fn native_saves_root() -> PathBuf {
    native_saves_root_in(&brand::local_base())
}

fn native_saves_root_in(local: &Path) -> PathBuf {
    local.join(brand::FOLDER).join("saves")
}

/// The one save every native card plays: `<saves root>\<title id>`.
fn native_save_folder() -> PathBuf {
    native_saves_root().join(saves::title_id())
}

/// The folder a build plays from (`VICTORY_DATA_DIR`, its save profiles): for native
/// cards the one shared saves root, else the shared saves folder when one is set, else
/// the build's own `<workspace>\data\<build>`.
fn project_data(repo: &str) -> PathBuf {
    if uses_native_play(repo) {
        return native_saves_root();
    }
    shared_saves().unwrap_or_else(|| project_state(repo))
}

/// The launcher's own notes on a build (`last-run.txt`): always `<workspace>\data\<build>`,
/// so builds that share a saves folder still keep their own.
pub(crate) fn project_state(repo: &str) -> PathBuf {
    workspace().join("data").join(slug(repo))
}

impl App {
    pub(crate) fn storage_scan_task(&self) -> impl FnOnce() -> crate::storage::StorageView + Send + 'static {
        let workspace = workspace();
        let cache = cache_root();
        let projects = self.all_projects();
        move || {
            let slugs: Vec<_> = projects.iter().map(|project| slug(&project.repo)).collect();
            let mut view = crate::storage::scan(&workspace, &cache, &slugs);
            for (row, project) in view.projects.iter_mut().zip(projects) {
                row.repo = project.repo;
                row.label = project.name;
            }
            view.free_bytes = free_bytes(&workspace);
            view
        }
    }

    pub(crate) fn build_history(&self, repo: &str) -> Result<crate::build_history::BuildHistory, String> {
        let project = self.project(repo)?;
        crate::build_history::read(&project_state(&project.repo)).map_err(|error| error.to_string())
    }

    pub(crate) fn workbench_source(&self, repo: &str) -> Result<PathBuf, String> {
        let project = self.project(repo)?;
        if !project.is_git() || !repo_dir(repo).join(".git").exists() {
            return Err("Choose a Testing project with a local Git checkout.".into());
        }
        Ok(repo_dir(repo))
    }

    pub(crate) fn note_history(&self, repo: &str, build_id: u64, note: &str) -> Result<(), String> {
        let project = self.project(repo)?;
        crate::build_history::set_note(&project_state(&project.repo), build_id, note).map_err(|error| error.to_string())
    }
}

/// Says the first native Play already chose the shared save, so a later card never
/// replaces it.
const NATIVE_SAVES_MARKER: &str = ".native-saves-migrated";

/// The first time a native card plays: copies the card save with the largest total
/// bytes into the shared save folder, once, and only when the shared folder does not
/// exist yet. Progress grows a save, so the largest one is the one worth keeping; the
/// newest file breaks a tie. Copies only.
/// `name_for` names the card a save folder belongs to, for the log line.
fn migrate_native_saves(
    data: &Path,
    shared: &Path,
    marker: &Path,
    name_for: &dyn Fn(&str) -> Option<String>,
) -> std::io::Result<Option<String>> {
    if marker.is_file() {
        return Ok(None);
    }
    let mut copied = None;
    if !shared.is_dir() {
        let mut best: Option<(u64, std::time::SystemTime, PathBuf, String)> = None;
        for entry in std::fs::read_dir(data).into_iter().flatten().flatten() {
            let slug = entry.file_name().to_string_lossy().into_owned();
            let save = entry.path().join(saves::title_id());
            let Some(time) = saves::newest_file_time(&save) else {
                continue;
            };
            let bytes = saves::folder_size(&save);
            if best
                .as_ref()
                .is_none_or(|(best, best_time, _, _)| (bytes, time) > (*best, *best_time))
            {
                best = Some((bytes, time, save, slug));
            }
        }
        if let Some((_, _, source, slug)) = best {
            if let Err(error) = saves::copy_tree(&source, shared) {
                // Nothing was here before: leave no half copy for the next try.
                let _ = std::fs::remove_dir_all(shared);
                return Err(error);
            }
            let name = name_for(&slug).unwrap_or(slug);
            copied = Some(format!(
                "Saves: copied the largest save from {name} into {}.",
                shared.display()
            ));
        }
    }
    if let Some(parent) = marker.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(marker, "")?;
    Ok(copied)
}

/// The parts of an install folder that belong to projects.
const PROJECT_PARTS: &[&str] = &[
    "repos",
    "target",
    "cache",
    "data",
    "checkpoints",
    "deleted-saves",
];

/// Whether `dir` holds any installed project.
fn has_projects(dir: &Path) -> bool {
    std::fs::read_dir(dir.join("repos"))
        .map(|mut d| d.next().is_some())
        .unwrap_or(false)
}

/// Moves a folder: a rename on the same drive, else a copy and a delete.
fn move_dir(from: &Path, to: &Path, log: &dyn Fn(String)) -> std::io::Result<()> {
    if !from.exists() {
        return Ok(());
    }
    if let Some(parent) = to.parent() {
        std::fs::create_dir_all(parent)?;
    }
    if !to.exists() && std::fs::rename(from, to).is_ok() {
        return Ok(());
    }
    copy_dir(from, to, log)?;
    std::fs::remove_dir_all(from)
}

fn copy_dir(from: &Path, to: &Path, log: &dyn Fn(String)) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for e in std::fs::read_dir(from)? {
        let e = e?;
        let target = to.join(e.file_name());
        if e.file_type()?.is_dir() {
            copy_dir(&e.path(), &target, log)?;
        } else {
            std::fs::copy(e.path(), &target)?;
        }
    }
    log(format!("copied {}", from.display()));
    Ok(())
}

/// The launcher had other names before (Mandyhub, VI Launcher). On the first
/// start, the newest of their settings folders is copied, not moved, so the
/// old launcher keeps working beside this one. Projects are not copied: see
/// `legacy_workspace`.
pub(crate) fn migrate_old_folders() {
    let base = brand::roaming_base();
    let new = base.join(brand::FOLDER);
    if new.exists() {
        return;
    }
    if let Some(old) = brand::LEGACY_FOLDERS
        .iter()
        .map(|name| base.join(name))
        .find(|old| old.is_dir())
    {
        if copy_dir(&old, &new, &|_| {}).is_err() {
            let _ = std::fs::remove_dir_all(&new);
        }
    }
}

/// An install folder of the launcher's earlier names that holds projects:
/// used in place of a new, empty one, so nothing has to be built again.
fn legacy_workspace() -> Option<PathBuf> {
    let base = brand::local_base();
    brand::LEGACY_FOLDERS
        .iter()
        .map(|name| base.join(name))
        .find(|dir| has_projects(dir))
}

fn parse_git_repo(link: &str) -> Option<String> {
    let link = link.trim();
    let normalized;
    let link = if !link.contains("://")
        && link.split('/').next()?.contains('.')
        && !link.starts_with("github.com/")
    {
        normalized = format!("https://{link}");
        &normalized
    } else {
        link
    };
    if !link.contains("://") {
        return parse_repo(link);
    }
    let mut url = url::Url::parse(link).ok()?;
    if !matches!(url.scheme(), "https" | "http" | "ssh" | "git")
        || url.host_str().is_none()
        || (url.scheme() != "ssh" && !url.username().is_empty())
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return None;
    }
    let path = url.path().trim_end_matches('/').to_owned();
    if path.is_empty() {
        return None;
    }
    if url.host_str() == Some("github.com")
        && matches!(url.scheme(), "https" | "http")
        && url.port().is_none()
    {
        return parse_repo(url.as_str());
    }
    url.set_path(&path);
    Some(url.into())
}

#[cfg(test)]
#[test]
fn custom_git_links_preserve_non_github_paths_and_old_github_ids() {
    assert_eq!(
        parse_git_repo("https://github.com/Owner/Project.git").as_deref(),
        Some("Owner/Project")
    );
    assert_eq!(
        parse_git_repo("Owner/Project").as_deref(),
        Some("Owner/Project")
    );
    assert_eq!(
        parse_git_repo("gitlab.example.org/group/SubGroup/Project.git").as_deref(),
        Some("https://gitlab.example.org/group/SubGroup/Project.git")
    );
    assert_eq!(
        parse_git_repo("ssh://git@192.0.2.1:2222/group/project.git").as_deref(),
        Some("ssh://git@192.0.2.1:2222/group/project.git")
    );
    for invalid in [
        "file:///C:/",
        "ext::cmd/path",
        "https://user:password@git.example/repo",
        "https://git.example/",
    ] {
        assert!(parse_git_repo(invalid).is_none(), "{invalid}");
    }
}

fn parse_repo(link: &str) -> Option<String> {
    let s = link.trim().trim_end_matches('/').trim_end_matches(".git");
    let s = s
        .strip_prefix("https://github.com/")
        .or_else(|| s.strip_prefix("http://github.com/"))
        .or_else(|| s.strip_prefix("github.com/"))
        .unwrap_or(s);
    let mut parts = s.split('/');
    let (owner, name) = (parts.next()?, parts.next()?);
    let ok = |p: &str| {
        p.chars().any(|c| c.is_ascii_alphanumeric())
            && p.chars()
                .all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
    };
    (ok(owner) && ok(name)).then(|| format!("{owner}/{name}"))
}

/// Runs a spawned program without a console window opening (Windows).
pub(crate) fn hide_window(c: &mut Command) {
    crate::platform::configure_background_command(c);
}

impl App {
    fn import_build_zip(&mut self, ctx: &Ctx, input: PathBuf) {
        if self.builds.running() > 0 {
            return;
        }
        let name = input
            .file_stem()
            .and_then(|name| name.to_str())
            .unwrap_or("Imported build")
            .to_owned();
        let job = self.job.clone();
        let ctx = ctx.clone();
        {
            let mut state = job.lock().unwrap();
            if state.running {
                return;
            }
            *state = Job {
                running: true,
                stage: msg_str!("Extracting build ZIP").into(),
                ..Job::default()
            };
        }
        std::thread::spawn(move || {
            let result = (|| -> Result<Project, String> {
                use ring::rand::{SecureRandom, SystemRandom};
                let mut id = [0; 16];
                SystemRandom::new()
                    .fill(&mut id)
                    .map_err(|_| msg_str!("Could not create a build ID."))?;
                let hex: String = id.iter().map(|byte| format!("{byte:02x}")).collect();
                let repo = format!("archive://{hex}");
                std::fs::create_dir_all(workspace().join("repos"))
                    .map_err(|error| error.to_string())?;
                let folder = repo_dir(&repo);
                // A program is ready to play. A source tree is not built yet: Install builds it,
                // as it builds a linked repo, so nothing is recorded as built here.
                let executable = match build_zip::extract(&input, &folder)? {
                    build_zip::Extracted::Program(exe) => Some(exe),
                    build_zip::Extracted::Source => {
                        let is_victory = cargo_workspace(&folder).is_ok_and(|workspace| {
                            workspace.join("apps/victory/Cargo.toml").is_file()
                        });
                        if !is_victory {
                            let _ = std::fs::remove_dir_all(&folder);
                            return Err(msg_str!("The ZIP contains no program.").into());
                        }
                        job.lock().unwrap().log.push(
                            "Source imported. Press Install to build it (the first build takes several minutes)."
                                .into(),
                        );
                        None
                    }
                };
                if let Some(exe) = &executable {
                    let target = target_dir(&repo);
                    if let Err(error) = std::fs::create_dir_all(&target)
                        .and_then(|_| std::fs::write(built_file(&repo), "zip"))
                        .and_then(|_| build_activity::BuildActivity::record_build(&target, false))
                        .and_then(|_| {
                            let (program, _) = crate::platform::program_for(exe);
                            crate::build_history::record_build(&project_state(&repo), &program, "zip", None).map(|_| ())
                        })
                    {
                        job.lock()
                            .unwrap()
                            .log
                            .push(format!("Could not record the import date: {error}"));
                    }
                }
                Ok(Project {
                    name,
                    repo,
                    archive_exe: executable,
                    custom: true,
                    branch: None,
                    gpu: Vec::new(),
                    fps: None,
                    render: None,
                    verified: false,
                    summary: String::new(),
                    local_exe: None,
                    highlights: Vec::new(),
                    blockers: Vec::new(),
                    listing: Default::default(),
                })
            })();
            let mut state = job.lock().unwrap();
            state.running = false;
            match result {
                Ok(project) => {
                    state.stage = msg_str!("Build imported").into();
                    state.imported_project = Some(project);
                }
                Err(error) => {
                    state.stage = msg_str!("Build import failed").into();
                    state.failed = true;
                    state.log.push(format!("ERROR: {error}"));
                    state.import_error = Some(error);
                }
            }
            ctx.request_repaint();
        });
    }

    pub(crate) fn new(ctx: Ctx, mut saved: Saved) -> App {
        crate::controller_keys::configure(saved.controller_keys_on, &saved.controller_key_bindings);
        if saved.render_scale <= 0.0 {
            saved.render_scale = 0.5;
        }
        let mut app = App {
            saved,
            updater: updater::Updater::default(),
            streamline: Arc::new(Mutex::new(crate::streamline::Fetch::default())),
            job: Arc::new(Mutex::new(Job::default())),
            builds: ProjectBuilds::default(),
            next_generation: 0,
            files: Vec::new(),
            files_for: String::new(),
            pending_move: None,
            empty: false,
            unplugged: false,
            files_checked: None,
            finding: Arc::new(Mutex::new(None)),
            repos: Arc::new(Mutex::new(std::collections::HashMap::new())),
            last_auto_check: None,
            find_error: None,
            ctx: ctx.clone(),
            installed_cache: Mutex::new(std::collections::HashMap::new()),
            reported_cache: Mutex::new(std::collections::HashMap::new()),
            system: Arc::new(Mutex::new(None)),
            system_languages: Vec::new(),
        };
        app.apply_language();
        if !app.saved.defaults_set {
            app.saved.defaults_set = true;
            app.saved.fix_8gb = true;
            app.saved.bright_shadows = true;
            app.saved.series_s = true;
            app.saved.render_scale = 0.5;
        }
        if app.saved.install_dir.trim().is_empty() && !has_projects(&default_workspace()) {
            if let Some(old) = legacy_workspace() {
                app.saved.install_dir = old.display().to_string();
            }
        }
        set_install_dir(&app.saved.install_dir);
        set_cache_dir(&app.saved.cache_dir);
        set_saves_dir(&app.saved.saves_dir);
        app.updater.check(&ctx);
        let (system, system_ctx) = (app.system.clone(), ctx.clone());
        std::thread::spawn(move || {
            let info = crate::system::detect();
            *system.lock().unwrap() = Some(info);
            system_ctx.request_repaint();
        });
        let job = app.job.clone();
        std::thread::spawn(move || {
            let _ = tools::detect();
            job.lock().unwrap().stage = String::new();
            ctx.request_repaint();
        });
        app
    }

    fn check_files(&mut self) {
        // Looked at again every few seconds, so a drive pulled out while the launcher is open shows up.
        let fresh = self
            .files_checked
            .is_some_and(|at| at.elapsed() < FILES_RECHECK);
        let same = self.files_for == self.saved.game_dir && !self.files.is_empty();
        if same && fresh {
            return;
        }
        // Walking the folder tree only when the folder changed or Play asked; the drive-letter lookup is cheap.
        let walk = !same || self.files_checked.is_none();
        self.files_checked = Some(Instant::now());
        let chosen = !self.saved.game_dir.trim().is_empty();
        let mut dir = normalize_dir(&self.saved.game_dir);
        // The exe in a folder under the one given: that folder is the game's.
        // Or the same folder on another drive, when the drive letter changed.
        if chosen && !dir.join(EXE_NAME).is_file() {
            let below = if walk { find_game_in(&dir, 2) } else { None };
            if let Some(found) = below.or_else(|| find_moved_game(&dir)) {
                dir = found;
            }
        }
        let text = dir.display().to_string();
        if chosen && text != self.saved.game_dir {
            self.saved.game_dir = text;
        }
        self.unplugged = chosen && !drive_connected(&dir);
        self.empty = chosen
            && !self.unplugged
            && std::fs::read_dir(&dir)
                .map(|mut d| d.next().is_none())
                .unwrap_or(true);
        self.files = REQUIRED
            .iter()
            .map(|f| (*f, chosen && !self.unplugged && dir.join(f).is_file()))
            .collect();
        self.files_for = self.saved.game_dir.clone();
    }

    fn files_ok(&self) -> bool {
        !self.files.is_empty() && self.files.iter().all(|f| f.1)
    }

    fn all_projects(&self) -> Vec<Project> {
        let mut v = self.saved.custom.clone();
        // A branch the player chose replaces the feed's, for install, update and the version check.
        for p in v.iter_mut().filter(|p| p.is_git()) {
            if let Some(chosen) = self.chosen_branch(&p.repo) {
                p.branch = Some(chosen.to_owned());
            }
        }
        v
    }

    /// The branch the player chose for `repo`, if any.
    fn chosen_branch(&self, repo: &str) -> Option<&str> {
        if feed_id(repo).is_some() {
            return Some("ready");
        }
        self.saved
            .branches
            .iter()
            .find(|(saved, _)| project_key(saved) == project_key(repo))
            .map(|(_, branch)| branch.as_str())
    }

    /// Looks again at `p`'s install and the newest version online.
    fn check_repo(&self, ctx: &Ctx, p: &Project) {
        {
            let mut m = self.repos.lock().unwrap();
            let e = m.entry(p.repo.clone()).or_default();
            if e.checking {
                return;
            }
            e.checking = true;
        }
        let (repos, ctx, p) = (self.repos.clone(), ctx.clone(), p.clone());
        std::thread::spawn(move || {
            let st = repo_state(&p);
            repos.lock().unwrap().insert(p.repo.clone(), st);
            ctx.request_repaint();
        });
    }

    fn state_of(&self, repo: &str) -> Option<RepoState> {
        self.repos.lock().unwrap().get(repo).cloned()
    }

    /// A newer version online than the one installed, and not put off.
    fn update_for(&self, p: &Project) -> Option<String> {
        if !p.is_git() {
            return None;
        }
        // Not while this project is being installed or updated.
        if self
            .builds
            .get(&p.repo)
            .is_some_and(|job| job.lock().unwrap().running)
        {
            return None;
        }
        {
            let j = self.job.lock().unwrap();
            if j.running && j.repo.as_deref() == Some(p.repo.as_str()) {
                return None;
            }
        }
        let remote = self.state_of(&p.repo)?.remote?;
        // What is installed now, from disk: a check that started before the
        // last update finished must not bring the old version back.
        if !project_installed(&p.repo) {
            return None;
        }
        let built = std::fs::read_to_string(built_file(&p.repo))
            .ok()
            .map(|s| s.trim().to_string());
        let newer = built.as_deref() != Some(remote.as_str());
        let later = self
            .saved
            .later
            .iter()
            .any(|(r, c)| r == &p.repo && c == &remote);
        (newer && !later).then_some(remote)
    }

    /// Development only: whether the current job runs, and its stage.
    pub(crate) fn job_running(&self) -> (bool, String) {
        let job = self.job.lock().unwrap();
        (job.running || self.builds.running() > 0, job.stage.clone())
    }

    fn project_job(&self, repo: &str) -> Option<&Arc<Mutex<Job>>> {
        if let Some(build) = self.builds.get(repo) {
            return Some(build);
        }
        (self.job.lock().unwrap().repo.as_deref() == Some(repo)).then_some(&self.job)
    }

    fn start(&mut self, ctx: &Ctx, p: Project, kind: Kind) {
        if self.job.lock().unwrap().running {
            return;
        }
        self.next_generation += 1;
        let job = if kind == Kind::Install {
            let Some(job) = self.builds.start(&p.repo, self.next_generation) else {
                return;
            };
            job
        } else {
            if self.builds.running() > 0 {
                return;
            }
            self.builds.0.remove(&ProjectBuilds::key(&p.repo));
            self.job.clone()
        };
        {
            let mut j = job.lock().unwrap();
            let last: Vec<String> =
                if j.log.is_empty() || j.repo.as_deref() != Some(p.repo.as_str()) {
                    // After a restart, the last run's output is read from where the crash saved it.
                    std::fs::read_to_string(project_state(&p.repo).join("last-run.txt"))
                        .map(|text| text.lines().map(str::to_owned).collect())
                        .unwrap_or_default()
                } else {
                    j.log.iter().rev().take(800).rev().cloned().collect()
                };
            *j = Job {
                running: true,
                generation: self.next_generation,
                stage: msg_str!("Starting").into(),
                repo: Some(p.repo.clone()),
                play_stats: matches!(kind, Kind::Play(_)).then(|| self.saved.play_stats.clone()),
                last_log: last,
                ..Default::default()
            };
        }
        // The first native Play after the update brings the newest card's own save to the
        // shared folder, once; every later card keeps playing the one save it chose.
        if matches!(kind, Kind::Play(_)) && p.native_play() {
            let projects = self.all_projects();
            let name_for = |save_slug: &str| {
                projects
                    .iter()
                    .find(|project| slug(&project.repo) == save_slug)
                    .map(|project| project.name.clone())
            };
            match migrate_native_saves(
                &workspace().join("data"),
                &native_save_folder(),
                &native_saves_root().join(NATIVE_SAVES_MARKER),
                &name_for,
            ) {
                Ok(Some(line)) => job.lock().unwrap().log.push(line),
                Ok(None) => {}
                Err(error) => job.lock().unwrap().log.push(format!(
                    "Could not bring the saves into the shared folder: {error}"
                )),
            }
        }
        // An install over an installed project is an update.
        let updating = kind == Kind::Install && project_installed(&p.repo);
        let settings = self.saved.project_launch.get(&project_key(&p.repo));
        let (args, extra) = self.saved.launch_overrides(&p.repo);
        let graphics = self.saved.graphics_for(&p.repo);
        let gpu_vendor = self
            .system
            .lock()
            .unwrap()
            .as_ref()
            .and_then(|system| system.gpus.first())
            .map(|gpu| match gpu.vendor {
                crate::system::Vendor::Nvidia => "nvidia",
                crate::system::Vendor::Amd => "amd",
                crate::system::Vendor::Intel => "intel",
                _ => "other",
            });
        let mut launch = Launch {
            game_dir: PathBuf::from(&self.saved.game_dir),
            series_s: graphics.series_s,
            scale: graphics.render_scale,
            output: graphics.output,
            extra,
            use_script_defaults: settings.is_some_and(|settings| {
                settings.switches.is_some() && settings.script_options.is_some()
            }),
            foxhound_preset: settings.is_some_and(|settings| {
                settings.confirmed_repo_script.as_deref() == Some("play-foxhound")
            }),
            keep_game_settings: self
                .saved
                .project_launch
                .get(&project_key(&p.repo))
                .is_some_and(|launch| launch.keep_game_settings),
            fullscreen: graphics.fullscreen,
            warm_first: self.saved.warm_before_play,
            pipelines: self.saved.warm_pipelines,
            args,
            program_args: settings
                .and_then(|settings| settings.args.as_deref())
                .map(split_args)
                .unwrap_or_default(),
            graphics,
            gpu_vendor,
            hardware: self.hardware(),
            bcpack_path: self.saved.bcpack_path.as_ref().map(PathBuf::from),
            fsr_dll: self.saved.fsr_dll.as_ref().map(PathBuf::from),
            metalfx: {
                crate::runner::apply(&self.saved.mac_runner);
                crate::runner::metalfx_dir()
            },
        };
        let (ctx, repos) = (ctx.clone(), self.repos.clone());
        std::thread::spawn(move || {
            let r = match &kind {
                Kind::Install => install(&job, &ctx, &p, updating, &mut launch),
                Kind::Play(choice) => play(&job, &ctx, &p, &mut launch, choice),
                Kind::Uninstall => uninstall(&job, &ctx, &p),
                Kind::Warm => warm(&job, &ctx, &p, &launch, false),
                Kind::Fix => fix_known_problems(&job, &ctx, &p, &mut launch),
                Kind::ClearCache => clear_shader_cache_job(&job, &ctx, &p, &mut launch),
                Kind::Rollback => rollback(&job, &ctx, &p),
            };
            {
                let mut j = job.lock().unwrap();
                j.pid = None;
                j.stoppable = false;
                match r {
                    _ if j.stopped => j.stage = msg_str!("Stopped").into(),
                    Ok(()) => {
                        if kind == Kind::Uninstall && p.archive_exe.is_some() {
                            j.removed_archive = Some(p.repo.clone());
                        }
                        j.stage = match kind {
                            Kind::Install if updating => msg_str!("Updated: ready to play").into(),
                            Kind::Install => msg_str!("Installed: ready to play").into(),
                            Kind::Play(_) => {
                                if p.runs_standalone() {
                                    msg_str!("Program closed").into()
                                } else {
                                    msg_str!("Game closed").into()
                                }
                            }
                            Kind::Uninstall => msg_str!("Uninstalled").into(),
                            Kind::Warm => msg_str!("Shaders warmed up: ready to play").into(),
                            Kind::Fix => {
                                msg_str!("Checked: everything a known fix covers is in place")
                                    .into()
                            }
                            Kind::Rollback => {
                                msg_str!("Restored the previous build: ready to play").into()
                            }
                            Kind::ClearCache => msg_str!("Shader cache cleared").into(),
                        }
                    }
                    Err(e) => {
                        j.failed = true;
                        j.stage = match kind {
                            Kind::Install if updating => msg_str!(
                                "Update failed: the old version is still installed (see the log)"
                            )
                            .into(),
                            Kind::Install => msg_str!("Install failed (see the log)").into(),
                            Kind::Warm => msg_str!("Warm-up failed (see the log)").into(),
                            Kind::Fix => msg_str!("Fix and verify failed (see the log)").into(),
                            Kind::Rollback => msg_str!("Restore failed (see the log)").into(),
                            Kind::ClearCache => {
                                msg_str!("Clearing the shader cache failed (see the log)").into()
                            }
                            Kind::Play(_) if p.native_play() => e.clone(),
                            _ => msg_str!("Failed").into(),
                        };
                        j.log.push(format!("ERROR: {e}"));
                    }
                }
            }
            // The output stays on disk for `log <repo>` after the window closes (logs\<slug>.log).
            let (final_stage, output) = {
                let j = job.lock().unwrap();
                (j.stage.clone(), j.log.clone())
            };
            job_log::write(&workspace(), &slug(&p.repo), &final_stage, &output);
            if matches!(kind, Kind::Install | Kind::Uninstall | Kind::Rollback) {
                let st = repo_state(&p);
                repos.lock().unwrap().insert(p.repo.clone(), st);
            } else if matches!(kind, Kind::Play(_)) && p.local_exe.is_none() {
                if let Some(state) = repos.lock().unwrap().get_mut(&p.repo) {
                    state.activity = build_activity::BuildActivity::read(&target_dir(&p.repo));
                }
            }
            job.lock().unwrap().running = false;
            ctx.request_repaint();
        });
    }
}

fn stage(job: &Arc<Mutex<Job>>, ctx: &Ctx, s: &str) {
    let mut j = job.lock().unwrap();
    j.stage = s.to_string();
    j.log.push(format!("== {s}"));
    ctx.request_repaint();
}

/// Fetches a project's git submodules (when it has a `.gitmodules`), shallowly, so the
/// build finds their sources. A plain clone or fetch leaves them empty.
fn init_submodules(job: &Arc<Mutex<Job>>, ctx: &Ctx, dir: &std::path::Path) -> Result<(), String> {
    if !dir.join(".gitmodules").is_file() {
        return Ok(());
    }
    stage(job, ctx, "Downloading the project's submodules");
    run(
        job,
        ctx,
        tools::git()
            .args([
                "submodule",
                "update",
                "--init",
                "--recursive",
                "--depth",
                "1",
            ])
            .current_dir(dir),
    )
}

/// Puts the runtime's title-specific sidecars beside a new build: the BCPack
/// tables (textures decode wrong without them) and the Native Graphics field
/// and label maps (the in-game Graphics tab needs them). Each is taken from the
/// project folder, else from any build already on this PC.
fn stage_runtime_files(job: &Arc<Mutex<Job>>, repo: &Path, beside: &Path) {
    const FILES: [&str; 3] = [
        "bcpack-tables.bin",
        "native-graphics-fields.tsv",
        "native-graphics-labels.tsv",
    ];
    for name in FILES {
        let dest = beside.join(name);
        if dest.is_file() {
            continue;
        }
        let mut sources = vec![repo.join(name)];
        if let Ok(entries) = std::fs::read_dir(workspace().join("target")) {
            for entry in entries.flatten() {
                sources.push(entry.path().join("release").join(name));
            }
        }
        if let Some(source) = sources.into_iter().find(|source| source.is_file()) {
            if std::fs::copy(&source, &dest).is_ok() {
                job.lock().unwrap().log.push(format!(
                    "Copied {name} from {}.",
                    source.display()
                ));
                continue;
            }
        }
        job.lock().unwrap().log.push(format!(
            "{name} is not on this PC: put a copy beside the exe or in the project folder."
        ));
    }
}

/// Downloads `p` (or its newest version) and builds it, once; it stays
/// installed until the player updates it.
fn install(
    job: &Arc<Mutex<Job>>,
    ctx: &Ctx,
    p: &Project,
    updating: bool,
    l: &mut Launch,
) -> Result<(), String> {
    let ws = workspace();
    std::fs::create_dir_all(ws.join("repos"))
        .map_err(|e| format!("cannot make {}: {e}", ws.display()))?;
    // Where the build being replaced runs from, read before the download changes anything.
    let replaced = updating.then(|| installed_exe(&p.repo));
    let dir = repo_dir(&p.repo);
    let url = p.clone_url();
    if p.is_source_folder() {
        // The checkout is the player's own folder: build in place and leave everything alone.
        if !dir.is_dir() {
            return Err(format!(
                "your source folder {} is missing; add it again from the folder it is in",
                dir.display()
            ));
        }
        job.lock()
            .unwrap()
            .log
            .push(format!("Building in your folder: {}", dir.display()));
    } else if p.is_source_archive() {
        // The source tree is already in its folder (imported from a ZIP): nothing to download.
        if !dir.is_dir() {
            return Err("the imported source folder is missing; import the ZIP again".into());
        }
    } else if dir.join(".git").is_dir() {
        stage(job, ctx, msg_str!("Downloading the new version"));
        let refspec = p.branch.clone().unwrap_or_else(|| "HEAD".into());
        run(
            job,
            ctx,
            tools::git()
                .args(["fetch", "--depth", "1", "origin", &refspec])
                .current_dir(&dir),
        )?;
        // Uncommitted edits in the folder are saved as a patch before the reset discards them.
        let patches_dir = ws.join("patches");
        match patches::save(&dir, &patches_dir, &slug(&p.repo)) {
            Ok(None) => {}
            Ok(Some(saved)) => {
                job.lock().unwrap().log.push(format!(
                    "Your uncommitted changes were saved to {} before the update.",
                    saved.display()
                ));
                if let Err(error) = patches::rotate(&patches_dir, &slug(&p.repo), patches::KEEP) {
                    job.lock()
                        .unwrap()
                        .log
                        .push(format!("Could not remove old patch files: {error}"));
                }
            }
            Err(error) => {
                return Err(format!(
                    "The update stopped before the project folder was changed, because your uncommitted changes could not be saved to {}: {error}",
                    patches_dir.display()
                ));
            }
        }
        run(
            job,
            ctx,
            tools::git()
                .args(["reset", "--hard", "FETCH_HEAD"])
                .current_dir(&dir),
        )?;
        init_submodules(job, ctx, &dir)?;
    } else {
        stage(job, ctx, msg_str!("Downloading the project"));
        let mut c = tools::git();
        c.args(["clone", "--depth", "1"]);
        if let Some(b) = &p.branch {
            c.args(["--branch", b]);
        }
        c.arg("--").arg(&url).arg(&dir);
        run(job, ctx, &mut c)?;
        init_submodules(job, ctx, &dir)?;
    }
    stage(
        job,
        ctx,
        msg_str!("Building (the first time takes several minutes)"),
    );
    let target = target_dir(&p.repo);
    // An update keeps the build it replaces, so a failed build can be put back (previous.rs).
    let previous = previous_dir(&p.repo);
    if let Some(old) = &replaced {
        previous::keep_for_update(old, &built_file(&p.repo), &previous)?;
    }
    let source_before = source_folder_stamp(job, &dir).unwrap_or_else(|| "source".into());
    if let Err(error) = build_project(job, ctx, p, &dir, &target) {
        let stamp = &source_before;
        if let Err(history_error) = crate::build_history::record_failure(&project_state(&p.repo), &stamp, &error) {
            job.lock().unwrap().log.push(format!("Could not record the failed build: {history_error}"));
        }
        if replaced.is_some() {
            if let Err(restore) = previous::restore_failed(&previous) {
                job.lock()
                    .unwrap()
                    .log
                    .push(format!("Could not put the old version back: {restore}"));
            }
        }
        return Err(error);
    }
    // The runtime loads Microsoft's D3D12 Agility files from D3D12\ next to its exe. Put them
    // there now and check them, so the new build is playable as soon as it finishes.
    if let Ok(exe) = project_exe(p) {
        stage_runtime_files(job, &dir, exe.parent().unwrap_or(&target));
        let data = project_data(&p.repo);
        let cache = project_cache(&p.repo);
        let check = diagnose::Check {
            exe: &exe,
            game_dir: &l.game_dir,
            repo_dir: &repo_dir(&p.repo),
            data: &data,
            cache: &cache,
            last_log: &[],
            switches: &l.extra,
            installed: true,
            game_ok: game_files_ok(&l.game_dir),
            unplugged: !drive_connected(&l.game_dir),
            slow: false,
            free_bytes: None,
            gpu: l.gpu_vendor,
            hardware: Some(&l.hardware),
        };
        for finding in diagnose::preflight(&check) {
            if finding.heavy {
                continue;
            }
            match apply_finding(job, ctx, p, l, &exe, &finding) {
                Ok(Some(done)) => job
                    .lock()
                    .unwrap()
                    .log
                    .push(format!("Fixed after building: {done}")),
                Ok(None) => {}
                Err(error) => job.lock().unwrap().log.push(format!(
                    "Could not fix it after building: {error}. Play tries again before starting."
                )),
            }
            ctx.request_repaint();
        }
    }
    // Keep the install's existing update and rollback stamp separate from build provenance.
    let source_after = source_folder_stamp(job, &dir).unwrap_or_else(|| "source".into());
    let stamp = if p.is_source_archive() {
        "source"
    } else if p.is_source_folder() {
        &source_after
    } else {
        source_after.split('+').next().unwrap_or(&source_after)
    };
    let provenance = if source_before == source_after { source_before } else { format!("{source_before}+changed") };
    {
        let record = std::fs::write(built_file(&p.repo), stamp)
            .and_then(|_| build_activity::BuildActivity::record_build(&target, updating))
            .and_then(|_| {
                if let Ok(exe) = project_exe(p) {
                    let (program, _) = crate::platform::program_for(&exe);
                    let mut command = tools::git();
                    command.args(["log", "-1", "--format=%s"]).current_dir(&dir);
                    hide_window(&mut command);
                    let summary = command.output().ok().filter(|out| out.status.success()).map(|out| {
                        String::from_utf8_lossy(&out.stdout).trim().to_owned()
                    });
                    crate::build_history::record_build(&project_state(&p.repo), &program, &provenance, summary)?;
                }
                Ok(())
            });
        if let Err(error) = record {
            job.lock()
                .unwrap()
                .log
                .push(format!("Could not record the update: {error}"));
        }
    }
    Ok(())
}

fn build_project(
    job: &Arc<Mutex<Job>>,
    ctx: &Ctx,
    p: &Project,
    dir: &Path,
    target: &Path,
) -> Result<(), String> {
    let workspace = cargo_workspace(dir)?;
    let metadata = rust_project::metadata(&workspace)?;
    // A listed project is built by name only when its workspace has the `victory` program;
    // otherwise the whole workspace is built and its program found from Cargo's output.
    let victory = if p.custom {
        rust_project::is_victory(&workspace, &metadata)
    } else {
        rust_project::has_victory_program(&metadata)
    };
    if feed_id(&p.repo).is_some() && !victory {
        return Err("This ready build is not a supported Subsystem runtime.".into());
    }
    let profile = if victory {
        detect_build_profile(&workspace)
    } else {
        "release"
    };
    let has_lockfile = workspace.join("Cargo.lock").is_file();
    let mut cargo = tools::cargo();
    cargo.args(["build", "--profile", profile, "--target-dir"]);
    cargo.arg(target);
    if has_lockfile {
        cargo.arg("--locked");
    }
    cargo.current_dir(&workspace);
    if victory {
        cargo.args(["-p", "victory"]);
        if documented_scarlet_script(&workspace).is_some() {
            cargo.args(["--bin", "victory"]);
        }
        run(job, ctx, &mut cargo)?;
        let executable = victory_program(&target.join(profile));
        if !executable.is_file() {
            return Err(format!("the build made no {}", executable.display()));
        }
        let marker = rust_install_file(&p.repo);
        if marker.exists() {
            std::fs::remove_file(marker).map_err(|error| error.to_string())?;
        }
    } else {
        cargo.args(["--workspace", "--message-format=json-render-diagnostics"]);
        let artifacts = Arc::new(Mutex::new(Vec::new()));
        let captured = artifacts.clone();
        run_with_output(
            job,
            ctx,
            &mut cargo,
            |_| {},
            move |line| {
                let Ok(message) = serde_json::from_str::<serde_json::Value>(&line) else {
                    return Some(line);
                };
                if message["reason"] == "compiler-artifact" && message["executable"].is_string() {
                    captured.lock().unwrap().push(message);
                    return None;
                }
                message["message"]["rendered"].as_str().map(str::to_owned)
            },
        )?;
        let artifacts = artifacts.lock().unwrap();
        let executable = rust_project::select_executable(&metadata, &artifacts)
            .map(|exe| Path::new(exe).strip_prefix(target).map(Path::to_owned))
            .transpose()
            .map_err(|_| "Cargo reported an executable outside the install folder")?;
        let marker = rust_install_file(&p.repo);
        let temporary = marker.with_extension("tmp");
        let record =
            serde_json::to_vec(&RustInstall { executable }).map_err(|error| error.to_string())?;
        std::fs::write(&temporary, record)
            .and_then(|_| std::fs::rename(&temporary, &marker))
            .map_err(|error| format!("Could not record the installed Rust project: {error}"))?;
    }
    Ok(())
}

/// Deletes `p`'s download and build (and its shader cache); its saves stay.
/// Swaps the installed build with the previous one (the one before the last update).
fn rollback(job: &Arc<Mutex<Job>>, ctx: &Ctx, p: &Project) -> Result<(), String> {
    stage(job, ctx, msg_str!("Restoring the previous build"));
    previous::swap(&previous_dir(&p.repo), &built_file(&p.repo))
}

fn uninstall(job: &Arc<Mutex<Job>>, ctx: &Ctx, p: &Project) -> Result<(), String> {
    if p.local_exe.is_some() {
        return Err("this build was not installed by VILauncher".into());
    }
    // The checkout is the player's own folder: removing the card must not remove it.
    if p.is_source_folder() {
        return Err("this build runs from a folder you chose, so it stays where it is".into());
    }
    stage(job, ctx, msg_str!("Uninstalling"));
    for dir in [
        repo_dir(&p.repo),
        target_dir(&p.repo),
        project_cache(&p.repo),
    ] {
        if dir.exists() {
            job.lock()
                .unwrap()
                .log
                .push(format!("removing {}", dir.display()));
            ctx.request_repaint();
            remove_tree_forcibly(&dir, &|line| job.lock().unwrap().log.push(line))?;
        }
    }
    Ok(())
}

/// Deletes `dir` even when a program still runs from it or its files are read-only (git's objects are, on Windows).
/// Each try stops the programs running from `dir`, clears read-only flags and deletes; it retries before giving up.
fn remove_tree_forcibly(dir: &Path, log: &dyn Fn(String)) -> Result<(), String> {
    // The player's own checkout is never a launcher folder, whatever asks for it.
    if is_linked_source(dir) {
        return Err(format!(
            "refusing to delete {}: it is a source folder you added",
            dir.display()
        ));
    }
    let mut last = None;
    for attempt in 1..=10u64 {
        stop_programs_under(dir);
        clear_read_only(dir);
        match std::fs::remove_dir_all(dir) {
            Ok(()) => return Ok(()),
            Err(_) if !dir.exists() => return Ok(()),
            Err(error) => {
                log(format!("still busy ({attempt}/10): {error}"));
                last = Some(error);
                std::thread::sleep(std::time::Duration::from_millis(400 * attempt));
            }
        }
    }
    // Also the answer to Clear in Settings: Storage, so the window shows it translated.
    Err(msg!(
        "could not remove {path}: {error}",
        path = dir.display(),
        error = last.map(|e| e.to_string()).unwrap_or_default()
    ))
}

#[test]
fn uninstall_removes_read_only_files_too() {
    let root = std::env::temp_dir().join(format!("vilauncher-uninstall-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let objects = root.join("repo").join(".git").join("objects");
    std::fs::create_dir_all(&objects).unwrap();
    let file = objects.join("pack.idx");
    std::fs::write(&file, b"object").unwrap();
    let mut perm = std::fs::metadata(&file).unwrap().permissions();
    perm.set_readonly(true);
    std::fs::set_permissions(&file, perm).unwrap();

    remove_tree_forcibly(&root.join("repo"), &|_| {}).unwrap();
    assert!(!root.join("repo").exists());
    std::fs::remove_dir_all(root).ok();
}

#[cfg(test)]
fn test_project() -> Project {
    Project {
        listing: Listing::default(),
        name: "Test".into(),
        repo: "owner/test".into(),
        branch: None,
        gpu: Vec::new(),
        fps: None,
        render: None,
        verified: false,
        summary: String::new(),
        local_exe: None,
        archive_exe: None,
        custom: true,
        highlights: Vec::new(),
        blockers: Vec::new(),
    }
}

#[cfg(test)]
fn test_launch(dir: PathBuf) -> Launch {
    Launch {
        game_dir: dir,
        keep_game_settings: false,
        series_s: true,
        scale: 0.5,
        output: OutputResolution::Default,
        extra: String::new(),
        use_script_defaults: false,
        foxhound_preset: false,
        fullscreen: false,
        warm_first: false,
        pipelines: false,
        args: Vec::new(),
        program_args: Vec::new(),
        graphics: GraphicsSettings {
            series_s: true,
            render_scale: 0.5,
            fix_8gb: true,
            bright_shadows: true,
            fullscreen: false,
            output: OutputResolution::Default,
        },
        gpu_vendor: Some("nvidia"),
        hardware: Default::default(),
        fsr_dll: None,
        bcpack_path: None,
        metalfx: None,
    }
}

#[test]
fn the_game_folder_is_found_again_with_every_file() {
    let root = std::env::temp_dir().join(format!("vilauncher-find-game-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let real = root.join("real");
    std::fs::create_dir_all(&real).unwrap();
    for name in REQUIRED {
        std::fs::write(real.join(name), b"file").unwrap();
    }
    let mut launch = test_launch(root.clone());
    assert!(!game_files_ok(&launch.game_dir));
    fix_game_files(&mut launch, &|_| {}).unwrap();
    assert_eq!(launch.game_dir, real);
    assert!(game_files_ok(&launch.game_dir));
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn an_out_of_memory_fix_lowers_and_records_the_settings() {
    let job = Arc::new(Mutex::new(Job::default()));
    let p = test_project();
    let mut launch = test_launch(PathBuf::from("x"));
    launch.graphics.series_s = false;
    launch.graphics.fix_8gb = false;
    launch.graphics.render_scale = 0.75;
    launch.graphics.output = OutputResolution::P2160;
    launch.series_s = false;
    launch.scale = 0.75;
    launch.output = OutputResolution::P2160;

    fix_graphics(&job, &p, &mut launch, true).unwrap();
    assert_eq!(launch.graphics.render_scale, 0.25);
    assert!(launch.graphics.fix_8gb && launch.graphics.series_s);
    assert_eq!(launch.graphics.output, OutputResolution::P1080);
    let saved = job.lock().unwrap().adjusted_graphics.take();
    assert_eq!(saved.map(|(_, g)| g.render_scale), Some(0.25));
}

#[test]
fn a_repo_switch_replaces_a_players_value_and_keeps_other_lines() {
    let merged = merge_switches(
        "VICTORY_OTHER=1\nVICTORY_BVH_BUILDER=1\nVICTORY_LAST=2",
        &[("VICTORY_BVH_BUILDER".into(), "0".into())],
    );
    assert_eq!(
        merged,
        "VICTORY_OTHER=1\nVICTORY_BVH_BUILDER=0\nVICTORY_LAST=2"
    );
    assert!(merged.contains("VICTORY_OTHER=1"));
}

#[test]
fn a_broken_cache_is_deleted_and_checked() {
    let p = Project {
        repo: format!("test/broken-cache-{}", std::process::id()),
        ..test_project()
    };
    let dir = workspace().join("cache").join(slug(&p.repo));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("pipelines")).unwrap();
    std::fs::write(dir.join("pipelines").join("host-pipelines.bin"), b"bad").unwrap();
    let job = Arc::new(Mutex::new(Job::default()));

    let done = fix_cache(&p, &job).unwrap();
    assert!(done.contains("Deleted"));
    assert!(!dir.exists());
}

/// Clears the read-only flag on every file under `dir`, so it can be deleted.
/// Windows needs this for git's read-only objects; `set_readonly(false)` is only ever applied to our own folders.
#[allow(clippy::permissions_set_readonly_false)]
fn clear_read_only(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if let Ok(meta) = std::fs::symlink_metadata(&path) {
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_dir() {
                clear_read_only(&path);
            }
            let mut perm = meta.permissions();
            if perm.readonly() {
                perm.set_readonly(false);
                let _ = std::fs::set_permissions(&path, perm);
            }
        }
    }
    if let Ok(meta) = std::fs::metadata(dir) {
        let mut perm = meta.permissions();
        if perm.readonly() {
            perm.set_readonly(false);
            let _ = std::fs::set_permissions(dir, perm);
        }
    }
}

/// Ends every process whose program lives under `dir` (the game and the runner).
fn stop_programs_under(dir: &Path) {
    crate::platform::stop_programs_under(dir);
}

/// Checks a program can run here: a native or script file, with its execute
/// bit, not under quarantine. Fixes what it can and says what the player can
/// do when it cannot. A macOS `.app` bundle is handed back as it is.
fn runnable(path: PathBuf) -> Result<PathBuf, String> {
    let bundle = path.extension().is_some_and(|ext| ext == "app") && path.is_dir();
    if !bundle && !path.is_file() {
        return Err(format!(
            "{} is missing: install the build again.",
            path.display()
        ));
    }
    if !bundle {
        if crate::platform::binary_kind(&path) == crate::platform::Binary::Windows
            && cfg!(target_os = "macos")
            && crate::runner::current().is_none()
        {
            let program = path.display();
            return Err(msg!(
                "{program} is a Windows program. Choose a runner (CrossOver or Wine) in Settings under Windows builds on this Mac, or build the project from source on macOS."
            ));
        }
        crate::platform::make_executable(&path);
        if crate::platform::is_quarantined(&path) {
            crate::platform::clear_quarantine(&path);
            if crate::platform::is_quarantined(&path) {
                return Err(format!(
                    "macOS still holds {} in quarantine. Allow it in System Settings > Privacy & Security, or run: xattr -dr com.apple.quarantine \"{}\"",
                    path.display(),
                    path.display()
                ));
            }
        }
    }
    Ok(path)
}

/// The victory program `p` runs with: its build, or a build already on this PC.
fn project_exe(p: &Project) -> Result<PathBuf, String> {
    let exe = p
        .archive_program()
        .or_else(|| p.local_exe.as_ref().map(PathBuf::from))
        .unwrap_or_else(|| installed_exe(&p.repo));
    if crate::platform::is_program(&exe) {
        Ok(exe)
    } else {
        Err("this project is not installed yet: press Install".into())
    }
}

fn copy_runtime(executable: &Path, destination: &Path) -> std::io::Result<()> {
    let parent = executable.parent().ok_or_else(|| std::io::Error::other("The build has no directory."))?;
    let folder = destination.parent().ok_or_else(|| std::io::Error::other("The copy has no directory."))?;
    std::fs::copy(executable, destination)?;
    for item in std::fs::read_dir(parent)? {
        let item = item?;
        let path = item.path();
        if item.file_type()?.is_file()
            && (matches!(path.extension().and_then(|ext| ext.to_str()), Some("dll" | "so" | "dylib" | "tsv" | "ini"))
                || item.file_name() == "bcpack-tables.bin")
        {
            std::fs::copy(&path, folder.join(item.file_name()))?;
        }
    }
    let d3d12 = parent.join("D3D12");
    if d3d12.is_dir() {
        copy_dir(&d3d12, &folder.join("D3D12"), &|_| {})?;
    }
    Ok(())
}

fn copy_installed_build(project: &Project, name: &str) -> std::io::Result<Project> {
    let source = project_exe(project).map_err(std::io::Error::other)?;
    let (executable, _) = crate::platform::program_for(&source);
    if source != executable {
        return Err(std::io::Error::other("Copying an application bundle is unavailable."));
    }
    let expected = crate::build_history::fingerprint(&executable)?;
    let stamp_path = built_file(&project.repo);
    let stamp = std::fs::read_to_string(&stamp_path).unwrap_or_else(|_| "pinned".into());
    let history = crate::build_history::read(&project_state(&project.repo))?;
    if let Some(record) = history.builds.iter().rev().filter(|entry| entry.source == stamp.trim()).find_map(|entry| entry.executable.as_ref()) {
        if record != &expected {
            return Err(std::io::Error::other("The installed executable differs from the recorded build."));
        }
    }
    let file_name = executable.file_name().ok_or_else(|| std::io::Error::other("The build has no file name."))?;
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos();
    let prefix = if project.archive_exe.is_some() || project.runs_standalone() { "archive://" } else if project.native_play() { "local://native-play/" } else { "local://" };
    let repo = format!("{prefix}pinned-{}-{now}", &expected.sha256[..12]);
    let folder = repo_dir(&repo);
    std::fs::create_dir_all(folder.parent().expect("archive parent"))?;
    std::fs::create_dir(&folder)?;
    let copied = (|| {
        let destination = if let Some(relative) = &project.archive_exe {
            copy_dir(&repo_dir(&project.repo), &folder, &|_| {})?;
            folder.join(relative)
        } else {
            let copy = folder.join(file_name);
            copy_runtime(&executable, &copy)?;
            copy
        };
        if crate::build_history::fingerprint(&destination)?.sha256 != expected.sha256
            || std::fs::read_to_string(&stamp_path).unwrap_or_else(|_| "pinned".into()) != stamp
        {
            return Err(std::io::Error::other("The executable changed during the copy. Try again after the build finishes."));
        }
        let target = target_dir(&repo);
        std::fs::create_dir_all(&target)?;
        for file in ["switches.txt", "build-name.txt"] {
            let original = target_dir(&project.repo).join(file);
            if original.is_file() {
                std::fs::copy(original, target.join(file))?;
            }
        }
        std::fs::write(built_file(&repo), &stamp)?;
        build_activity::BuildActivity::record_build(&target, false)?;
        crate::build_history::record_build(&project_state(&repo), &destination, stamp.trim(), Some(name.into()))?;
        Ok(destination)
    })();
    let destination = match copied {
        Ok(destination) => destination,
        Err(error) => {
            let _ = std::fs::remove_dir_all(&folder);
            return Err(error);
        }
    };
    let mut pinned = project.clone();
    pinned.name = name.into();
    pinned.repo = repo;
    pinned.listing = Listing::default();
    pinned.branch = None;
    pinned.custom = true;
    pinned.verified = false;
    if project.archive_exe.is_some() || project.runs_standalone() {
        pinned.archive_exe = project.archive_exe.clone().or_else(|| Some(PathBuf::from(file_name)));
        pinned.local_exe = None;
    } else {
        pinned.archive_exe = None;
        pinned.local_exe = Some(destination.to_string_lossy().into_owned());
    }
    Ok(pinned)
}

/// The switches a build declares in `switches.txt` beside its `built-from.txt`:
/// `VICTORY_NAME=value` lines, with blank lines and `#` comments skipped. A missing
/// file declares none. An unreadable file or a malformed line is an error naming the
/// file and the line, so a staged build is never played with its switches silently off.
fn build_switches(repo: &str) -> Result<Vec<(String, String)>, String> {
    read_build_switches(&target_dir(repo).join("switches.txt"))
}

fn read_build_switches(path: &Path) -> Result<Vec<(String, String)>, String> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => {
            return Err(format!(
                "Could not read the build's switches in {}: {error}",
                path.display()
            ))
        }
    };
    let mut switches = Vec::new();
    for (index, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((name, value)) = line.split_once('=') else {
            return Err(format!(
                "{} line {} is not VICTORY_NAME=value: \"{line}\"",
                path.display(),
                index + 1
            ));
        };
        let name = name.trim();
        if name.is_empty() || !name.starts_with("VICTORY_") {
            return Err(format!(
                "{} line {} is not a VICTORY_* switch: \"{line}\"",
                path.display(),
                index + 1
            ));
        }
        switches.push((name.to_string(), value.trim().to_string()));
    }
    Ok(switches)
}

/// Whether the player's profile sets `name`, so the build's value must not.
fn profile_sets(profile: &[String], name: &str) -> bool {
    profile
        .iter()
        .any(|existing| existing.eq_ignore_ascii_case(name))
}

/// Adds the build's declared switches to a `victory play` command as its `--default`
/// values. Play keeps its own switches and clears every other `VICTORY_*` variable
/// before the title starts, so a switch carried only in the environment never reaches
/// the game. A profile name is skipped, and a saved F1 choice still wins over a default.
fn add_declared_switch_args(c: &mut Command, switches: &[(String, String)], profile: &[String]) {
    for (name, value) in switches {
        if profile_sets(profile, name) {
            continue;
        }
        c.arg("--default").arg(format!("{name}={value}"));
    }
}

/// Applies the build's declared switches after the profile's own. A name the profile
/// already set is skipped, so the profile deliberately wins over the build's file.
/// Returns the names applied, in file order, for the launch log.
fn apply_build_switches(
    c: &mut Command,
    switches: &[(String, String)],
    profile: &[String],
) -> Vec<String> {
    let mut applied: Vec<String> = Vec::new();
    for (name, value) in switches {
        if profile_sets(profile, name) {
            continue;
        }
        c.env(name, value);
        if !applied
            .iter()
            .any(|existing| existing.eq_ignore_ascii_case(name))
        {
            applied.push(name.clone());
        }
    }
    applied
}

/// The names the player's profile sets, so its values win over the build's file even
/// where the launcher leaves one to the F1 menu or passes it as an argument instead.
fn profile_switch_names(extra: &str) -> Vec<String> {
    extra
        .lines()
        .filter_map(|line| line.split_once('='))
        .map(|(name, _)| name.trim().to_string())
        .filter(|name| is_victory_switch(name))
        .collect()
}

/// Adds the switches a build declares to `c`, then writes one info line naming them to
/// the run's log. The profile's switches keep their values.
fn apply_declared_switches(
    job: &Arc<Mutex<Job>>,
    repo: &str,
    c: &mut Command,
    switches: &[(String, String)],
    profile: &[String],
) {
    if switches.is_empty() {
        return;
    }
    let applied = apply_build_switches(c, switches, profile);
    let file = target_dir(repo).join("switches.txt");
    let line = if applied.is_empty() {
        format!(
            "Build switches from {}: none applied (the profile sets every one).",
            file.display()
        )
    } else {
        format!(
            "Build switches from {}: {}.",
            file.display(),
            applied.join(", ")
        )
    };
    job.lock().unwrap().log.push(line);
}

#[cfg(test)]
#[test]
fn a_build_switches_file_is_read_and_a_malformed_line_stops_the_launch() {
    let root =
        std::env::temp_dir().join(format!("vilauncher-build-switches-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let file = root.join("switches.txt");
    // A missing file changes nothing.
    assert!(read_build_switches(&file).unwrap().is_empty());
    // Blank lines and comments are skipped; names and values are trimmed.
    std::fs::write(
        &file,
        "# staged build\n\n  VICTORY_A = 1  \nVICTORY_B=two words\n",
    )
    .unwrap();
    assert_eq!(
        read_build_switches(&file).unwrap(),
        vec![
            ("VICTORY_A".to_string(), "1".to_string()),
            ("VICTORY_B".to_string(), "two words".to_string()),
        ]
    );
    for bad in ["VICTORY_A", "=1", "FOO=1"] {
        std::fs::write(&file, format!("VICTORY_OK=1\n{bad}\n")).unwrap();
        let error = read_build_switches(&file).unwrap_err();
        assert!(error.contains("switches.txt"), "{error}");
        assert!(error.contains("line 2"), "{error}");
        assert!(error.contains(bad), "{error}");
    }
    // An unreadable file is an error, not a silent "no switches".
    std::fs::remove_file(&file).unwrap();
    std::fs::create_dir(&file).unwrap();
    let error = read_build_switches(&file).unwrap_err();
    assert!(error.contains("switches.txt"), "{error}");
    std::fs::remove_dir_all(root).unwrap();
}

#[cfg(test)]
#[test]
fn the_profile_wins_over_the_build_switches_file() {
    let mut c = Command::new("victory");
    c.env("VICTORY_PROFILE", "1").env("victory_lower", "1");
    let profile = profile_switch_names("VICTORY_PROFILE=1\nvictory_lower=1\n");
    let applied = apply_build_switches(
        &mut c,
        &[
            ("VICTORY_PROFILE".to_string(), "0".to_string()),
            ("VICTORY_LOWER".to_string(), "0".to_string()),
            ("VICTORY_BUILD".to_string(), "2".to_string()),
        ],
        &profile,
    );
    assert_eq!(applied, vec!["VICTORY_BUILD".to_string()]);
    let value = |name: &str| {
        c.get_envs()
            .find(|(key, _)| key.to_string_lossy().eq_ignore_ascii_case(name))
            .and_then(|(_, value)| value)
            .map(|value| value.to_string_lossy().into_owned())
    };
    assert_eq!(value("VICTORY_PROFILE").as_deref(), Some("1"));
    assert_eq!(value("VICTORY_LOWER").as_deref(), Some("1"));
    assert_eq!(value("VICTORY_BUILD").as_deref(), Some("2"));
}

#[cfg(test)]
#[test]
fn a_builds_declared_switch_reaches_native_play_on_its_own_command_line() {
    // `victory play` keeps only its own switches and clears every other VICTORY_*
    // variable before the title starts, so the build's switch must be an argument.
    let exe = PathBuf::from("isolated run").join("victory.exe");
    let mut p = test_project();
    p.repo = SRT_PROFILE.into();
    p.local_exe = Some(exe.to_string_lossy().into_owned());
    let mut l = test_launch(PathBuf::from("game files"));
    l.args = split_args("--set VICTORY_TEXTURE_COMPLETE_LEVELS=0");
    l.extra = "VICTORY_MAP_THREADS=8".into();
    let profile = profile_switch_names(&l.extra);
    let switches = [
        (
            "VICTORY_TEXTURE_COMPLETE_LEVELS".to_string(),
            "1".to_string(),
        ),
        ("VICTORY_MAP_THREADS".to_string(), "4".to_string()),
    ];
    let (play, _) = srt_play_command(&exe, &p, &l, &switches, &profile);
    let args: Vec<String> = play
        .get_args()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    assert!(
        args.windows(2)
            .any(|pair| pair[0] == "--default"
                && pair[1] == "VICTORY_TEXTURE_COMPLETE_LEVELS=1"),
        "{args:?}"
    );
    // The profile's own value still wins over the build's file.
    assert!(
        !args.iter().any(|arg| arg == "VICTORY_MAP_THREADS=4"),
        "{args:?}"
    );
}

/// The environment victory.exe runs with, the same for the warm-up and for
/// Play: the project's own env vars (from its scripts/play.ps1) first, then
/// the mode, its data and cache folders, and the player's switches.
fn victory_env(c: &mut Command, p: &Project, l: &Launch) {
    if p.native_play() {
        srt_env(c, p, l);
        // The shader command has no Play CLI, but must see the same explicit
        // shader switches. Play itself resolves the saved F1/default order.
        for pair in l.args.windows(2).filter(|p| p[0] == "--set") {
            if let Some((key, value)) = pair[1].split_once('=') {
                let key = key.trim();
                if is_victory_switch(key) && !f1_owned_switch(key) && !launcher_owned_folder(key) {
                    if value.is_empty() {
                        c.env_remove(key);
                    } else {
                        c.env(key, value);
                    }
                }
            }
        }
        return;
    }
    if let Some(program) = p.archive_program() {
        if let Some(directory) = program.parent() {
            c.current_dir(directory);
            if !l.use_script_defaults {
                for (key, value) in build_zip::launch_defaults(directory) {
                    c.env(key, value);
                }
                // A fork's own launch .bat (RAZDA4A XEN.bat) carries its tuned settings.
                for (key, value) in build_zip::batch_defaults(directory) {
                    c.env(key, value);
                }
            }
        }
    }
    // The game's folder is always named, so the runtime never has to guess it (the player's own VICTORY_ lines below still win).
    c.env("VICTORY_GAME_DIR", &l.game_dir);
    if !l.use_script_defaults {
        for (k, v) in detect_launch_env(&repo_dir(&p.repo)) {
            c.env(&k, &v);
        }
    }
    if !l.keep_game_settings {
        if l.series_s {
            c.env("VICTORY_OWN_UPSCALER", "1");
            c.env("VICTORY_RENDER_SCALE", format!("{:.2}", l.scale));
        }
        if let Some(size) = l.output.dimensions() {
            c.env("VICTORY_OUTPUT", size);
        }
    }
    let data = project_data(&p.repo);
    let _ = std::fs::create_dir_all(&data);
    c.env("VICTORY_DATA_DIR", &data);
    c.env("VICTORY_CACHE_DIR", project_cache(&p.repo));
    for line in l.extra.lines() {
        if let Some((k, v)) = line.split_once('=') {
            let k = k.trim();
            if k.starts_with("VICTORY_") {
                c.env(k, v.trim());
            }
        }
    }
}

/// The one F1 menu file every native card reads and writes:
/// `%LOCALAPPDATA%\Sublaunch\profile\victory-settings.txt`.
fn shared_menu_file() -> PathBuf {
    shared_menu_file_in(&brand::local_base())
}

fn shared_menu_file_in(local: &Path) -> PathBuf {
    local
        .join(brand::FOLDER)
        .join("profile")
        .join("victory-settings.txt")
}

/// A card's F1 file from before the shared profile: its own `VICTORY_HOME`.
fn card_menu_file(appdata: &Path) -> PathBuf {
    appdata.join("victory").join("victory-settings.txt")
}

/// The shared profile's folder, and a card's old F1 choices as the first profile.
/// Once the shared file exists the card's own file is never read again.
fn prepare_shared_menu_file(shared: &Path, old: &Path) {
    if let Some(dir) = shared.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if shared.exists() || !old.is_file() {
        return;
    }
    let _ = std::fs::copy(old, shared);
}

fn srt_env(c: &mut Command, p: &Project, l: &Launch) {
    let appdata = project_state(&p.repo).join("localappdata");
    if let Some(dir) = Path::new(c.get_program()).parent().map(Path::to_owned) {
        c.current_dir(dir);
    }
    let menu = shared_menu_file();
    // Tests never touch the player's own profile.
    #[cfg(not(test))]
    prepare_shared_menu_file(&menu, &card_menu_file(&appdata));
    // The Launch tab's switches, except the ones the F1 menu owns; the
    // launcher's own folders below stay put whatever those switches say.
    for line in l.extra.lines() {
        if let Some((key, value)) = line.split_once('=') {
            let key = key.trim();
            if is_victory_switch(key) && !f1_owned_switch(key) && !launcher_owned_folder(key) {
                c.env(key, value.trim());
            }
        }
    }
    c.env("LOCALAPPDATA", &appdata)
        .env("VICTORY_HOME", appdata.join("victory"))
        .env("VICTORY_MENU_FILE", menu)
        .env("VICTORY_GAME_DIR", &l.game_dir)
        .env("VICTORY_DATA_DIR", project_data(&p.repo))
        .env("VICTORY_CACHE_DIR", project_cache(&p.repo));
}

fn srt_play_command(
    exe: &Path,
    p: &Project,
    l: &Launch,
    switches: &[(String, String)],
    profile: &[String],
) -> (Command, Vec<String>) {
    let mut c = Command::new(exe);
    let (args, dropped) = without_f1_owned_args(l.args.clone());
    c.arg("play").arg(l.game_dir.join(EXE_NAME));
    add_declared_switch_args(&mut c, switches, profile);
    c.args(&args);
    srt_env(&mut c, p, l);
    (c, dropped)
}

#[cfg(test)]
#[test]
fn srt_play_and_warm_share_only_the_isolated_runtime_paths() {
    let game = PathBuf::from("game files");
    let exe = PathBuf::from("isolated run").join("victory.exe");
    let mut p = test_project();
    p.repo = SRT_PROFILE.into();
    p.local_exe = Some(exe.to_string_lossy().into_owned());
    let mut l = test_launch(game.clone());
    l.args = split_args("--set VICTORY_SHADER_VALIDATION_FIXES=1 --default VICTORY_HDR=1 --set VICTORY_RT_NATIVE= --res ultrawide --dlss quality --framegen 2");
    l.extra = "VICTORY_MAP_THREADS=8\nVICTORY_OUTPUT=1920x1080\nVICTORY_DATA_DIR=original-data".into();
    let (play, dropped) = srt_play_command(&exe, &p, &l, &[], &[]);
    let requested: Vec<_> = play.get_args().collect();
    assert_eq!(requested[0], "play");
    assert_eq!(requested[1], game.join(EXE_NAME).as_os_str());
    assert_eq!(
        requested[2..].iter().copied().collect::<Vec<_>>(),
        [
            std::ffi::OsStr::new("--set"),
            std::ffi::OsStr::new("VICTORY_SHADER_VALIDATION_FIXES=1"),
        ]
    );
    assert_eq!(dropped, ["VICTORY_HDR", "VICTORY_RT_NATIVE", "--res", "--dlss", "--framegen"]);
    let mut warm = Command::new(&exe);
    warm.arg("shaders");
    victory_env(&mut warm, &p, &l);
    let env = |c: &Command| c.get_envs().map(|(k,v)| (k.to_owned(), v.map(|s| s.to_owned()))).collect::<std::collections::BTreeMap<_,_>>();
    let play_env = env(&play);
    let warm_env = env(&warm);
    for key in ["LOCALAPPDATA", "VICTORY_MENU_FILE", "VICTORY_DATA_DIR", "VICTORY_CACHE_DIR"] {
        let key = std::ffi::OsStr::new(key);
        assert!(play_env[key].is_some());
        assert_eq!(play_env[key], warm_env[key]);
    }
    assert_eq!(warm_env[std::ffi::OsStr::new("VICTORY_SHADER_VALIDATION_FIXES")].as_deref(), Some(std::ffi::OsStr::new("1")));
    assert_eq!(warm_env.get(std::ffi::OsStr::new("VICTORY_RT_NATIVE")), None);
    // The Launch tab's switches apply on both commands; its data folder does not move the isolated one.
    for env in [&play_env, &warm_env] {
        assert_eq!(env[std::ffi::OsStr::new("VICTORY_MAP_THREADS")].as_deref(), Some(std::ffi::OsStr::new("8")));
        assert_eq!(env[std::ffi::OsStr::new("VICTORY_OUTPUT")].as_deref(), Some(std::ffi::OsStr::new("1920x1080")));
        assert_eq!(env[std::ffi::OsStr::new("VICTORY_DATA_DIR")].as_deref(), Some(project_data(&p.repo).as_os_str()));
    }
    assert!(!play_env.contains_key(std::ffi::OsStr::new("VICTORY_HDR")));
    assert!(!warm_env.contains_key(std::ffi::OsStr::new("VICTORY_HDR")));
    assert_eq!(
        play_env[std::ffi::OsStr::new("VICTORY_MENU_FILE")],
        Some(shared_menu_file().into_os_string())
    );
}

#[cfg(test)]
#[test]
fn srt_play_command_drops_f1_owned_switches_in_either_form() {
    let exe = PathBuf::from("isolated run").join("victory.exe");
    let mut p = test_project();
    p.repo = SRT_PROFILE.into();
    p.local_exe = Some(exe.to_string_lossy().into_owned());
    let mut l = test_launch(PathBuf::from("game files"));
    l.args = split_args(
        "--set VICTORY_HDR=1 --set \"VICTORY_HDR =1\" --set victory_hdr=1 \
         --set VICTORY_MENU_FILE=x --default VICTORY_HOME=y --default VICTORY_MENU_RES=wide \
         --set=VICTORY_HDR=1 --set VICTORY_DLSS=1 --set VICTORY_MAP_THREADS=8",
    );
    let (play, dropped) = srt_play_command(&exe, &p, &l, &[], &[]);
    let requested: Vec<_> = play
        .get_args()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    assert_eq!(
        requested,
        vec![
            "play".to_owned(),
            l.game_dir.join(EXE_NAME).to_string_lossy().into_owned(),
            "--set".to_owned(),
            "VICTORY_MAP_THREADS=8".to_owned(),
        ]
    );
    assert_eq!(
        dropped,
        [
            "VICTORY_HDR",
            "VICTORY_HDR",
            "victory_hdr",
            "VICTORY_MENU_FILE",
            "VICTORY_HOME",
            "VICTORY_MENU_RES",
            "VICTORY_HDR",
            "VICTORY_DLSS",
        ]
    );
}

#[cfg(test)]
#[test]
fn srt_play_applies_the_launch_switches_the_f1_menu_does_not_own() {
    let exe = PathBuf::from("isolated run").join("victory.exe");
    let mut p = test_project();
    p.repo = SRT_PROFILE.into();
    p.local_exe = Some(exe.to_string_lossy().into_owned());
    let mut l = test_launch(PathBuf::from("game files"));
    l.extra = "VICTORY_MAP_THREADS=8\nVICTORY_HDR=1".into();
    let env = |c: &Command| {
        c.get_envs()
            .map(|(k, v)| (k.to_owned(), v.map(|s| s.to_owned())))
            .collect::<std::collections::BTreeMap<_, _>>()
    };
    let (play, _) = srt_play_command(&exe, &p, &l, &[], &[]);
    let mut warm = Command::new(&exe);
    warm.arg("shaders");
    victory_env(&mut warm, &p, &l);
    for env in [env(&play), env(&warm)] {
        assert_eq!(
            env[std::ffi::OsStr::new("VICTORY_MAP_THREADS")].as_deref(),
            Some(std::ffi::OsStr::new("8"))
        );
        assert!(!env.contains_key(std::ffi::OsStr::new("VICTORY_HDR")));
    }
}

#[cfg(test)]
#[test]
fn every_native_card_shares_one_f1_profile_and_keeps_its_old_one_once() {
    let root = std::env::temp_dir().join(format!("vl-shared-f1-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let shared = shared_menu_file_in(&root.join("local"));
    assert_eq!(
        shared,
        root.join("local")
            .join("Sublaunch")
            .join("profile")
            .join("victory-settings.txt")
    );
    let old = card_menu_file(&root.join("card").join("localappdata"));
    std::fs::create_dir_all(old.parent().unwrap()).unwrap();
    std::fs::write(&old, "VICTORY_HDR=1\n").unwrap();
    prepare_shared_menu_file(&shared, &old);
    assert_eq!(std::fs::read_to_string(&shared).unwrap(), "VICTORY_HDR=1\n");
    // The shared file wins from then on: the card's own file is ignored.
    std::fs::write(&old, "VICTORY_HDR=0\n").unwrap();
    prepare_shared_menu_file(&shared, &old);
    assert_eq!(std::fs::read_to_string(&shared).unwrap(), "VICTORY_HDR=1\n");
    std::fs::remove_dir_all(root).ok();
}

#[test]
fn approved_feed_uses_separate_checkout_and_native_profile() {
    let mut p = test_project();
    p.repo = "local://build-feed/subsystem".into();
    p.branch = Some("ready".into());
    assert!(p.is_git());
    assert!(p.native_play());
    assert_eq!(feed_id(&p.repo), Some("subsystem"));
    assert!(std::path::Path::new(&p.clone_url()).ends_with("Sublaunch/feeds/subsystem.git"));
    assert_ne!(repo_dir(&p.repo), std::path::PathBuf::from(p.clone_url()));
    // Every native card plays the one shared save; each keeps its own cache.
    assert_eq!(project_data(&p.repo), project_data(SRT_PROFILE));
    assert_ne!(project_cache(&p.repo), project_cache(SRT_PROFILE));
    for id in ["", "/other", "../original", "bad\\path", "Uppercase", "-leading"] {
        assert!(feed_id(&format!("{BUILD_FEED_PREFIX}{id}")).is_none());
    }
}

#[test]
fn source_ids_are_32_lowercase_hex_characters() {
    let id = "0123456789abcdef0123456789abcdef";
    let repo = format!("{SOURCE_PREFIX}{id}");
    assert_eq!(source_id(&repo), Some(id));
    assert!(feed_id(&repo).is_none());
    for bad in [
        "".to_owned(),
        "0123456789abcdef".to_owned(),
        id.to_uppercase(),
        id[..31].to_owned(),
        format!("{id}0"),
        id.replace('a', "g"),
        "../0123456789abcdef0123456789abc".to_owned(),
    ] {
        assert!(
            source_id(&format!("{SOURCE_PREFIX}{bad}")).is_none(),
            "{bad}"
        );
    }
    assert!(source_id(&format!("archive://{id}")).is_none());
}

#[test]
fn a_source_card_resolves_to_its_own_folder_not_a_clone() {
    let root = std::env::temp_dir().join(format!(
        "vilauncher-source-resolution-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&root);
    let folder = root.join("Subsystem");
    std::fs::create_dir_all(&folder).unwrap();
    let sources = root.join("sources");
    let repo = store_source(&sources, &folder).unwrap();
    let id = source_folder_id(&folder);
    assert_eq!(id.len(), 32);
    assert_eq!(source_id(&repo), Some(id.as_str()));
    assert_eq!(repo_dir_in(&sources, &repo), folder);
    // The slug is made from the card's name, not from where the folder is.
    assert_ne!(repo_dir_in(&sources, &repo), workspace().join("repos").join(slug(&repo)));
    assert!(slug(&repo).starts_with("git-"));
    // The same folder spelled with other slashes or case still gets its card back.
    assert_eq!(
        id,
        source_folder_id(Path::new(&folder.display().to_string().replace('\\', "/")))
    );
    assert_eq!(
        id,
        source_folder_id(Path::new(&folder.display().to_string().to_uppercase()))
    );
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_source_folder_is_never_uninstalled() {
    let root = std::env::temp_dir().join(format!(
        "vilauncher-source-uninstall-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&root);
    let folder = root.join("checkout");
    std::fs::create_dir_all(&folder).unwrap();
    let marker = folder.join("Cargo.toml");
    std::fs::write(&marker, "[package]\nname = 'mine'\n").unwrap();
    let mut p = test_project();
    p.repo = format!("{SOURCE_PREFIX}{}", source_folder_id(&folder));
    let error = uninstall(
        &Arc::new(Mutex::new(Job::default())),
        &Ctx::new(|| {}),
        &p,
    )
    .unwrap_err();
    assert!(error.contains("a folder you chose"), "{error}");
    assert!(marker.is_file());
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn install_builds_a_linked_source_folder_where_it_is() {
    let root = std::env::temp_dir().join(format!(
        "vilauncher-source-install-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&root);
    let folder = root.join("checkout");
    // A .git folder is what would send an ordinary project to fetch; this one must not.
    std::fs::create_dir_all(folder.join(".git")).unwrap();
    let marker = folder.join("keep.txt");
    std::fs::write(&marker, "the player's own file").unwrap();
    let sources = root.join("sources");
    let repo = store_source(&sources, &folder).unwrap();
    *TEST_SOURCES_DIR.lock().unwrap() = Some(sources);
    let project = Project {
        repo,
        ..test_project()
    };
    let job = Arc::new(Mutex::new(Job::default()));
    let result = install(
        &job,
        &Ctx::new(|| {}),
        &project,
        false,
        &mut test_launch(root.join("no-game")),
    );
    *TEST_SOURCES_DIR.lock().unwrap() = None;
    let error = result.unwrap_err();
    let log = job.lock().unwrap().log.join("\n");
    // It fails on the missing Cargo.toml, after the download branch was skipped.
    assert!(error.contains("No Cargo.toml"), "{error}");
    assert!(!log.contains("Downloading"), "{log}");
    assert!(log.contains("Building in your folder"), "{log}");
    assert!(marker.is_file());
    assert!(folder.join(".git").is_dir());
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn feed_build_stamp_comparison_rejects_mismatch() {
    let a = "0123456789012345678901234567890123456789";
    let b = "abcdefabcdefabcdefabcdefabcdefabcdefabcd";
    assert!(feed_build_matches(Some(a), Some(&format!("{a}\r\n"))));
    assert!(!feed_build_matches(Some(a), Some(b)));
    assert!(!feed_build_matches(None, Some(a)));
    assert!(!feed_build_matches(Some(a), None));
    assert!(!feed_build_matches(Some(""), Some("")));
}

/// The F1 menu's file. The game writes it when a choice applies at the next Play; Neptune's own
/// launcher reads it the same way (`%LOCALAPPDATA%\ProjectNeptune\menu.txt`).
fn f1_menu_file() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        // On a Mac the game runs in a runner's bottle or prefix, and keeps the file there.
        .or_else(|| crate::runner::current().and_then(|runner| runner.local_app_data()))
        .map(|dir| dir.join("ProjectNeptune").join("menu.txt"))
}

fn f1_menu_text() -> Option<String> {
    std::fs::read_to_string(f1_menu_file()?).ok()
}

/// The `VICTORY_NAME=value` lines of the F1 menu's file, in order.
fn f1_menu_switches(text: &str) -> Vec<(String, String)> {
    text.lines()
        .filter_map(|line| {
            let (name, value) = line.trim().split_once('=')?;
            let valid = name.starts_with("VICTORY_")
                && name
                    .bytes()
                    .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_');
            valid.then(|| (name.to_string(), value.trim().to_string()))
        })
        .collect()
}

/// The RTX generation of a card's name (`NVIDIA GeForce RTX 4060` is 40); 0 when it names none.
fn rtx_generation(name: &str) -> u32 {
    let lower = name.to_ascii_lowercase();
    let Some(at) = lower.find("rtx") else {
        return 0;
    };
    if lower[..at]
        .chars()
        .last()
        .is_some_and(|c| c.is_ascii_alphanumeric())
    {
        return 0;
    }
    let rest = lower[at + 3..].trim_start();
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    if rest[digits.len()..]
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphanumeric())
    {
        return 0;
    }
    let b = digits.as_bytes();
    match b {
        [g @ b'2'..=b'9', b'0', b'5'..=b'9', b'0'] => u32::from(g - b'0') * 10,
        _ => 0,
    }
}

fn extra_sets(extra: &str, name: &str, value: &str) -> bool {
    extra.lines().any(|line| {
        line.split_once('=')
            .is_some_and(|(k, v)| k.trim() == name && v.trim() == value)
    })
}

/// The DLSS and frame-generation switches for one run, set the way Neptune's own launcher sets them:
/// the F1 menu's saved choice, only on NVIDIA RTX cards, with NVIDIA's files in `dir`. The player's own
/// Launch options that name these switches win (nothing is set then). Returns the switches and, for the
/// run's log, why any were left off.
fn streamline_switches(
    menu: &[(String, String)],
    extra: &str,
    gpus: &[(Option<&str>, String)],
    windows: bool,
    series_s: bool,
    metalfx: bool,
    dir: &Path,
) -> (Vec<(String, String)>, Vec<String>) {
    let mut notes = Vec::new();
    let names_own = ["VICTORY_STREAMLINE_DIR", "VICTORY_DLSS", "VICTORY_FRAMEGEN"]
        .iter()
        .any(|name| {
            extra
                .lines()
                .any(|line| line.split_once('=').is_some_and(|(k, _)| k.trim() == *name))
        });
    if names_own {
        return (Vec::new(), notes);
    }
    let value = |name: &str| {
        menu.iter()
            .rev()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    };
    let dlss = value("VICTORY_DLSS") == Some("1");
    let mut frames: u32 = if value("VICTORY_FRAMEGEN") == Some("1") {
        value("VICTORY_FRAMEGEN_X")
            .and_then(|x| x.trim().parse::<u32>().ok())
            .filter(|x| *x >= 2)
            .map_or(1, |x| (x - 1).min(5))
    } else {
        0
    };
    if !dlss && frames == 0 {
        return (Vec::new(), notes);
    }
    let gen = gpus
        .iter()
        .filter(|(vendor, _)| *vendor == Some("nvidia"))
        .map(|(_, name)| rtx_generation(name))
        .max()
        .unwrap_or(0);
    let mut why: Option<String> = None;
    if metalfx {
        // A Mac through a runner: its D3DMetal runs DLSS upscaling on MetalFX, on any Apple GPU.
        if frames > 0 {
            notes.push("frame generation does not run through MetalFX: off".into());
            frames = 0;
        }
        if !dlss {
            why = Some("nothing left to turn on".into());
        }
    } else if !windows {
        why = Some("NVIDIA's files are checked on Windows only".into());
    } else if gen < 20 {
        why = Some("no NVIDIA RTX card found".into());
    } else {
        if frames > 0 && gen < 40 {
            notes.push("frame generation needs an RTX 40 or 50 card: off".into());
            frames = 0;
        }
        if frames > 1 && gen < 50 {
            notes.push("more than 2x needs an RTX 50 card: 2x".into());
            frames = 1;
        }
        let draw_threads = extra_sets(extra, "VICTORY_THIN", "1")
            || extra_sets(extra, "VICTORY_ASYNC_SUBMIT", "1");
        if frames > 0 && !draw_threads {
            notes.push(
                "frame generation needs Extra draw threads (VICTORY_THIN=1 in Launch options): off"
                    .into(),
            );
            frames = 0;
        }
        if frames > 0 && !dlss && !series_s {
            notes.push("frame generation on Series X needs DLSS upscaling as well: off".into());
            frames = 0;
        }
        if frames == 0 && !dlss {
            why = Some("nothing left to turn on".into());
        }
    }
    if why.is_none() {
        let files = crate::streamline::needed(frames > 0, dlss);
        // The player's own folder on a Mac has no Windows signature check behind it: the files must be there.
        why = if metalfx {
            crate::streamline::present(dir, &files)
        } else {
            crate::streamline::missing(dir, &files)
        };
    }
    if let Some(why) = why {
        notes.push(format!("DLSS and frame generation off: {why}"));
        return (Vec::new(), notes);
    }
    let mut env = vec![(
        "VICTORY_STREAMLINE_DIR".to_string(),
        dir.display().to_string(),
    )];
    if frames > 0 {
        env.push(("VICTORY_FRAMEGEN".into(), "1".into()));
        env.push(("VICTORY_FRAMEGEN_FRAMES".into(), frames.to_string()));
        env.push(("VICTORY_FRAMEGEN_X".into(), (frames + 1).to_string()));
    }
    if dlss {
        env.push(("VICTORY_DLSS".into(), "1".into()));
        if let Some(mode) = value("VICTORY_DLSS_MODE") {
            env.push(("VICTORY_DLSS_MODE".into(), mode.to_string()));
        }
    }
    if metalfx {
        notes.push(format!(
            "DLSS upscaling through MetalFX, with the Streamline files in {}; the runner's DLSS setting must be on (in CrossOver: the bottle's DLSS)",
            dir.display()
        ));
        return (env, notes);
    }
    let frame_gen = if frames > 0 {
        format!("{}x", frames + 1)
    } else {
        "off".into()
    };
    notes.push(format!(
        "using NVIDIA's Streamline: DLSS upscaling {}, frame generation {frame_gen}, NVIDIA's files in {}",
        if dlss { "on" } else { "off" },
        dir.display()
    ));
    (env, notes)
}

/// Sets this run's Streamline switches on `c` from the F1 menu's file `menu` (see [`streamline_switches`]),
/// logs why any are off, and returns the names it set so the next start can clear them.
fn set_streamline_switches(
    c: &mut Command,
    job: &Arc<Mutex<Job>>,
    l: &Launch,
    menu: &str,
) -> Vec<String> {
    let dir = l
        .metalfx
        .clone()
        .unwrap_or_else(crate::streamline::default_dir);
    let (mut env, notes) = streamline_switches(
        &f1_menu_switches(menu),
        &l.extra,
        &l.hardware.gpus,
        l.hardware.windows,
        l.series_s,
        l.metalfx.is_some(),
        &dir,
    );
    // The FSR upscaler DLL (Settings › Graphics): only when DLSS upscaling is off, as in Neptune's launcher,
    // and not when the player's own Launch options name it. The runtime does not say when its DLL is
    // missing, so the launcher does.
    let dlss_on = env
        .iter()
        .any(|(name, value)| name == "VICTORY_DLSS" && value == "1")
        || extra_sets(&l.extra, "VICTORY_DLSS", "1");
    let names_fsr = l
        .extra
        .lines()
        .filter_map(|line| line.split_once('='))
        .any(|(k, _)| k.trim() == "VICTORY_FSR_DLL");
    let mut notes = notes;
    if let Some(path) = l.fsr_dll.as_ref() {
        if names_fsr {
            // The player's own line wins.
        } else if dlss_on {
            notes.push("the FSR upscaler DLL is not used while DLSS upscaling is on".into());
        } else if path.is_file() {
            env.push(("VICTORY_FSR_DLL".into(), path.display().to_string()));
        } else {
            notes.push(format!(
                "the upscaler DLL {} is not there: the title's FidelityFX upscaler has no file this run",
                path.display()
            ));
        }
    }
    let mut j = job.lock().unwrap();
    for note in notes {
        j.log.push(note);
    }
    drop(j);
    env.into_iter()
        .map(|(name, value)| {
            c.env(&name, value);
            name
        })
        .collect()
}

/// Runs the game. When the F1 menu saves a choice that applies at the next Play, the game is
/// closed (it saves first) and started again, so the player does not have to restart it.
/// At most a few restarts in one Play. Each start gets the menu's current Streamline switches.
fn run_until_f1_restart(
    job: &Arc<Mutex<Job>>,
    ctx: &Ctx,
    c: &mut Command,
    l: &Launch,
    spawned: impl Fn(u32),
) -> Result<(), String> {
    use std::sync::atomic::{AtomicBool, Ordering};
    const RESTARTS_AT_MOST: u32 = 3;
    let history = job.lock().unwrap().play_stats.clone();
    let mut restarts = 0;
    let mut set_here: Vec<String> = Vec::new();
    loop {
        if restarts > 0 { stage(job, ctx, msg_str!("Playing")); }
        let menu = f1_menu_text();
        let before = menu.clone();
        for name in set_here.drain(..) {
            c.env_remove(name);
        }
        set_here = set_streamline_switches(c, job, l, menu.as_deref().unwrap_or(""));
        let finished = Arc::new(AtomicBool::new(false));
        let changed = Arc::new(AtomicBool::new(false));
        let watcher = {
            let (job, finished, changed) = (job.clone(), finished.clone(), changed.clone());
            std::thread::spawn(move || {
                while !finished.load(Ordering::Relaxed) {
                    std::thread::sleep(std::time::Duration::from_millis(500));
                    let pid = job.lock().unwrap().pid;
                    if let Some(_pid) = pid {
                        if f1_menu_text() != before {
                            // Give the game time to finish writing the file, and check it still differs.
                            std::thread::sleep(std::time::Duration::from_millis(1500));
                            if finished.load(Ordering::Relaxed) || f1_menu_text() == before {
                                continue;
                            }
                            let state = job.lock().unwrap();
                            if state.stopped || state.followed_restart || state.pid != Some(_pid) { continue; }
                            drop(state);
                            changed.store(true, Ordering::Relaxed);
                            job.lock().unwrap().history_relaunch = true;
                            #[cfg(windows)]
                            if let Some(session) = &job.lock().unwrap().game_session {
                                session.request_close();
                            }
                            #[cfg(not(windows))]
                            crate::platform::stop_program(_pid);
                            break;
                        }
                    }
                }
            })
        };
        let result = run_with(job, ctx, c, &spawned);
        // The process has exited: no pid is left for the watcher to end.
        job.lock().unwrap().pid = None;
        finished.store(true, Ordering::Relaxed);
        let _ = watcher.join();
        let stopped = job.lock().unwrap().stopped;
        if !changed.load(Ordering::Relaxed) || job.lock().unwrap().followed_restart {
            return result;
        }
        // The launcher closed the game for the F1 menu: that is not a crash, so nothing is reported for it.
        if stopped || restarts >= RESTARTS_AT_MOST {
            return Ok(());
        }
        restarts += 1;
        job.lock().unwrap().play_stats = history.clone();
        stage(
            job,
            ctx,
            msg_str!("Restarting the game to apply the F1 menu's choice"),
        );
    }
}

fn victory_help(exe: &Path, subcommand: &str) -> Option<String> {
    let mut command = Command::new(exe);
    command.args([subcommand, "--help"]);
    crate::runner::adapt(&mut command);
    hide_window(&mut command);
    let output = command.output().ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).into_owned())
}

/// Whether a program is a VIctory fork under any name: it exports the Agility SDK symbols
/// and its `run` command answers `--help`. Only then is it started with `run`.
fn is_victory_fork(exe: &Path) -> bool {
    crate::diagnose::exe_names_agility(exe) && victory_help(exe, "run").is_some()
}

/// Some forks open their pipeline bookkeeping files even before the first game run.
fn prepare_pipeline_cache(command: &Command) -> Result<(), String> {
    let Some(cache) = command.get_envs().find_map(|(key, value)| {
        (key == "VICTORY_CACHE_DIR")
            .then_some(value)
            .flatten()
            .filter(|path| !path.is_empty())
    }) else {
        return Ok(());
    };
    let cache = Path::new(cache);
    let folder = command
        .get_current_dir()
        .unwrap_or(Path::new("."))
        .join(cache)
        .join("pipelines");
    std::fs::create_dir_all(&folder).map_err(|error| {
        format!(
            "Could not create the pipeline cache folder {}: {error}",
            folder.display()
        )
    })
}

#[cfg(test)]
#[test]
fn pipeline_warm_up_creates_the_configured_cache_on_first_use() {
    let root =
        std::env::temp_dir().join(format!("vilauncher-pipeline-cache-{}", std::process::id()));
    let mut command = Command::new("victory.exe");
    command
        .current_dir(&root)
        .env("VICTORY_CACHE_DIR", "custom cache");
    prepare_pipeline_cache(&command).unwrap();
    prepare_pipeline_cache(&command).unwrap();
    assert!(root.join("custom cache").join("pipelines").is_dir());
    std::fs::remove_dir(root.join("custom cache").join("pipelines")).unwrap();
    std::fs::remove_dir(root.join("custom cache")).unwrap();
    std::fs::remove_dir(root).unwrap();
}

#[cfg(all(test, windows))]
#[test]
fn a_moved_game_folder_keeps_its_path_under_the_drive() {
    assert_eq!(
        folder_tail(Path::new(r"E:\Games\Scarlett")),
        Some(PathBuf::from(r"Games\Scarlett"))
    );
    assert_eq!(folder_tail(Path::new(r"E:\")), None);
    assert!(drive_connected(Path::new(r"C:\")));
    assert!(drive_connected(Path::new("relative")));
    assert_eq!(
        drive_connected(Path::new(r"Z:\Games\Scarlett")),
        Path::new(r"Z:\").exists()
    );
}

/// Counts printed by the offline pipeline worker. A new book starts a new total.
fn warm_counts(line: &str) -> Option<(u64, u64)> {
    if line.contains(" pipelines known, ") {
        let (_, remaining) = line.rsplit_once("; ")?;
        let (total, _) = remaining.split_once(" to make, ")?;
        return Some((0, total.parse().ok()?));
    }
    let (counts, elapsed) = line.split_once(", ")?;
    elapsed.strip_suffix(" s")?.parse::<u64>().ok()?;
    let (done, total) = counts.split_once(" of ")?;
    let (done, total) = (done.parse().ok()?, total.parse().ok()?);
    (done <= total).then_some((done, total))
}

fn set_bcpack_path(command: &mut Command, launch: &Launch) {
    if let Some(path) = &launch.bcpack_path {
        // Native Play rebuilds VICTORY_* from its command line on every restart.
        if command.get_args().next().is_some_and(|arg| arg == "play") {
            let mut setting = std::ffi::OsString::from("VICTORY_BCPACK_TABLES=");
            setting.push(path);
            command.arg("--set").arg(setting);
        }
        command.env("VICTORY_BCPACK_TABLES", path);
    }
}

#[cfg(test)]
#[test]
fn native_play_with_invalid_catalogue_archive_never_starts_warm_or_play() {
    let root = tempfile::tempdir().unwrap();
    let executable = root.path().join(format!("test-runner{}", std::env::consts::EXE_SUFFIX));
    let source = root.path().join("runner.rs");
    std::fs::write(&source, r#"
        fn main() {
            if std::env::args().nth(2).as_deref() == Some("--help") {
                println!("--cache --pipelines");
            } else {
                std::fs::write(std::env::current_exe().unwrap().with_file_name("launched"), "").unwrap();
            }
        }
    "#).unwrap();
    assert!(Command::new("rustc").arg(source).arg("-o").arg(&executable).status().unwrap().success());
    std::fs::write(root.path().join("shaders.rpf"), b"invalid RPF fixture").unwrap();
    let mut project = test_project();
    project.repo = format!("local://native-play/{}", root.path().file_name().unwrap().to_string_lossy());
    project.local_exe = Some(executable.to_string_lossy().into_owned());
    let mut launch = test_launch(root.path().to_owned());
    launch.args.push("--test".into());
    let job = Arc::new(Mutex::new(Job { running: true, ..Default::default() }));
    let result = play(&job, &Ctx::new(|| {}), &project, &mut launch, &saves::LaunchSave::Continue);
    assert!(result.unwrap_err().contains("Could not prepare the pipeline catalogue"));
    assert!(!root.path().join("launched").exists());
}

#[test]
fn prewarm_counts_use_the_current_book_and_reject_unrelated_lines() {
    assert_eq!(warm_counts("23957 pipelines known, 17 made before (device, on GPU), 0 bad; 23940 to make, 2 processes"), Some((0, 23940)));
    assert_eq!(warm_counts("1000 of 23940, 96 s"), Some((1000, 23940)));
    assert_eq!(warm_counts("3 pipelines known, 3 made before (device, on GPU), 0 bad; 0 to make, 2 processes"), Some((0, 0)));
    assert_eq!(warm_counts("100 of 20, 4 s"), None);
    assert_eq!(warm_counts("1000 of 23957 in the library, 96 s"), None);
}

#[cfg(test)]
#[test]
fn prewarm_bcpack_setting_sets_only_an_explicit_local_path() {
    let mut launch = test_launch(PathBuf::new());
    let mut command = Command::new("victory");
    set_bcpack_path(&mut command, &launch);
    assert!(command.get_envs().next().is_none());
    let path = PathBuf::from("local tables").join("bcpack-tables.bin");
    launch.bcpack_path = Some(path.clone());
    set_bcpack_path(&mut command, &launch);
    assert_eq!(command.get_envs().find(|(key, _)| *key == "VICTORY_BCPACK_TABLES").unwrap().1, Some(path.as_os_str()));
}

/// Fills the same shader cache as Play, using the commands the installed fork exposes.
fn warm(job: &Arc<Mutex<Job>>, ctx: &Ctx, p: &Project, l: &Launch, prepare_catalogue: bool) -> Result<(), String> {
    let (exe, _) = crate::platform::program_for(&runnable(project_exe(p)?)?);
    let files: Vec<PathBuf> = WARM_FILES
        .iter()
        .map(|f| l.game_dir.join(f))
        .filter(|f| f.is_file())
        .collect();
    if files.is_empty() {
        return Err("the game files were not found: choose their folder in Settings".into());
    }
    let translate = victory_help(&exe, "translate");
    let supports_flag = |help: &str, flag: &str| help.split_whitespace().any(|word| word == flag);
    let translate_cache = translate
        .as_deref()
        .filter(|help| supports_flag(help, "--cache"));
    let mut commands = Vec::new();
    let pipelines = l.pipelines || prepare_catalogue;
    let mut shaders = Command::new(&exe);
    if let Some(help) = translate_cache {
        shaders.args(["translate", "--cache"]);
        if pipelines && supports_flag(help, "--pipelines") {
            shaders.arg("--pipelines");
        }
    } else if victory_help(&exe, "shaders").is_some() {
        shaders.arg("shaders");
    } else {
        return Err(
            "This build offers neither translate --cache nor shaders for shader warm-up.".into(),
        );
    }
    shaders.args(&files);
    commands.push(shaders);
    if pipelines && !translate_cache.is_some_and(|help| supports_flag(help, "--pipelines")) {
        if victory_help(&exe, "warm").is_some_and(|help| supports_flag(&help, "--used")) {
            let mut pipelines = Command::new(&exe);
            pipelines.args(["warm", "--used"]);
            commands.push(pipelines);
        } else if prepare_catalogue {
            return Err("This runner cannot warm pipelines. Select a compatible installed runner.".into());
        } else {
            job.lock().unwrap().log.push(
                "This build does not expose a supported pipeline warm-up. Warming shaders only."
                    .into(),
            );
        }
    }
    if prepare_catalogue {
        {
            let mut state = job.lock().unwrap();
            state.stoppable = true;
        }
        stage(job, ctx, "Generating pipeline catalogue");
        let output = project_cache(&p.repo).join("pipelines");
        let mut last_update = None;
        crate::catalogue::ensure(&l.game_dir.join("shaders.rpf"), &output, |done, total| {
            let mut state = job.lock().unwrap();
            if state.stopped {
                return Err("stopped".into());
            }
            let progress = (total > 0).then_some((done, total));
            if last_update.is_none_or(|time: std::time::Instant| time.elapsed().as_millis() >= 150) {
                state.warm_counts = progress;
                last_update = Some(std::time::Instant::now());
                ctx.request_repaint();
            }
            Ok(())
        })?;
        job.lock().unwrap().warm_counts = None;
    }
    stage(
        job,
        ctx,
        if pipelines {
            msg_str!("Warming up shaders and pipelines (this can take hours)")
        } else {
            msg_str!("Warming up shaders (the first time takes minutes)")
        },
    );
    for mut command in commands {
        victory_env(&mut command, p, l);
        set_bcpack_path(&mut command, l);
        if command.get_args().next().is_some_and(|arg| arg == "warm") {
            prepare_pipeline_cache(&command)?;
        }
        {
            let mut state = job.lock().unwrap();
            if state.stopped {
                return Err("stopped".into());
            }
            state.stoppable = true;
        }
        let progress_job = Arc::clone(job);
        let result = run_with_output(job, ctx, &mut command, |pid| {
            let mut state = job.lock().unwrap();
            state.pid = Some(pid);
            if state.stopped {
                crate::platform::stop_program(pid);
            }
        }, move |line| {
            if let Some(counts) = warm_counts(&line) {
                progress_job.lock().unwrap().warm_counts = Some(counts);
            }
            Some(line)
        });
        let stopped = {
            let mut j = job.lock().unwrap();
            j.stoppable = prepare_catalogue;
            j.pid = None;
            j.stopped
        };
        if stopped {
            return Err("stopped".into());
        }
        result?;
    }
    Ok(())
}

/// Every required game file is in `dir`.
/// The game's program must be a Windows program, which starts with "MZ". A damaged copy, or
/// another file under the game's name, does not; the game's loader then fails with
/// "malformed image". Returns the message for the player when it does not. A missing file
/// is left to the file check.
fn game_program_problem(dir: &Path) -> Option<String> {
    let path = dir.join(EXE_NAME);
    let mut magic = [0u8; 2];
    let read = std::fs::File::open(&path)
        .and_then(|mut file| std::io::Read::read_exact(&mut file, &mut magic));
    match read {
        Ok(()) if &magic == b"MZ" => None,
        Ok(()) => Some(format!(
            "The game's program {} is not a Windows program, so the game cannot load it. Copy the game files again from your own copy, then press Play.",
            path.display()
        )),
        Err(_) => None,
    }
}

fn game_files_ok(dir: &Path) -> bool {
    REQUIRED.iter().all(|name| dir.join(name).is_file())
}

/// Finds the game folder again: in the chosen folder, under it, on another drive under
/// the same path, else anywhere on the drives. Accepts only a folder with every file.
fn fix_game_files(l: &mut Launch, log: &dyn Fn(String)) -> Result<String, String> {
    let chosen = l.game_dir.clone();
    log(format!(
        "Searching for the game files from {} onwards.",
        chosen.display()
    ));
    let mut candidates = Vec::new();
    if chosen.is_dir() {
        candidates.extend(find_game_in(&chosen, 3));
    }
    candidates.extend(find_moved_game(&chosen));
    for root in crate::platform::game_search_roots() {
        candidates.extend(find_game_in(&root, 3));
    }
    for candidate in candidates {
        if game_files_ok(&candidate) {
            l.game_dir = candidate.clone();
            log(format!(
                "Every required file is in {}.",
                candidate.display()
            ));
            return Ok(format!(
                "Found the game in {} and checked every required file.",
                candidate.display()
            ));
        }
    }
    Err("No folder with every required game file was found. Choose it with Browse.".into())
}

/// Installs the missing build tools with the system's own installer and looks again.
fn install_missing_tools(job: &Arc<Mutex<Job>>, ctx: &Ctx) -> Result<(), String> {
    let have = tools::detect();
    if have.ready() {
        return Ok(());
    }
    if !tools::has_manager() {
        return Err(install_by_hand());
    }
    for step in tools::install_steps(&have) {
        let what = step.what;
        stage(job, ctx, &msg!("Installing {what} (this can take a while)"));
        if step.program == "winget" {
            install_with_winget(job, ctx, what, &step.args)?;
            continue;
        }
        let mut c = Command::new(step.program);
        c.args(&step.args);
        run(job, ctx, &mut c).map_err(|error| format!("{what}: {error}"))?;
        if step.opens_installer {
            // Apple's installer returns at once and asks the player in its own window;
            // wait for the tools to answer rather than for the command.
            stage(
                job,
                ctx,
                msg_str!("Waiting for the Command Line Tools installer"),
            );
            if !tools::wait_until_installed(what, 900) {
                return Err(msg!(
                    "the {what} installer was not finished (its window may still be open). Run Install missing tools again when it is."
                ));
            }
        }
    }
    // Rustup can be present while its stable toolchain is not, and then cargo never appears.
    if tools::detect().cargo.is_none() {
        if let Some(rustup) = tools::rustup() {
            stage(job, ctx, "Setting up the stable Rust toolchain");
            let mut c = Command::new(rustup);
            c.args(["default", "stable"]);
            run(job, ctx, &mut c).map_err(|error| format!("Rust: {error}"))?;
        }
    }
    Ok(())
}

/// One winget install. "Already installed" is not a failure (the look-again decides), and
/// a damaged package list is reset and the install tried once more.
fn install_with_winget(
    job: &Arc<Mutex<Job>>,
    ctx: &Ctx,
    what: &str,
    args: &[String],
) -> Result<(), String> {
    let mut c = Command::new("winget");
    c.args(args);
    match run(job, ctx, &mut c) {
        Ok(()) => Ok(()),
        Err(error) if tools::winget_already_installed(&error) => {
            job.lock()
                .unwrap()
                .log
                .push(format!("{what} is already installed; checking it."));
            Ok(())
        }
        Err(error) => {
            job.lock()
                .unwrap()
                .log
                .push(format!("{what}: winget failed ({error}); retrying once."));
            stage(
                job,
                ctx,
                "Resetting winget's package list, then trying again",
            );
            let mut reset = Command::new("winget");
            reset.args(["source", "reset", "--force"]);
            let _ = run(job, ctx, &mut reset);
            let mut again = Command::new("winget");
            again.args(args);
            match run(job, ctx, &mut again) {
                Ok(()) => Ok(()),
                Err(error) if tools::winget_already_installed(&error) => Ok(()),
                Err(error) => Err(format!(
                    "{what}: {error}. Install {what} by hand from {} and press Fix again.",
                    tools::manual_install_page(what)
                )),
            }
        }
    }
}

/// What to install by hand, on this system.
fn install_by_hand() -> String {
    #[cfg(windows)]
    {
        "winget (the Windows package manager) is not on this PC. Install them by hand: git-scm.com, rustup.rs and the Visual Studio Build Tools (Desktop development with C++).".into()
    }
    #[cfg(target_os = "macos")]
    {
        "Install them by hand: `xcode-select --install` in Terminal, then GitHub Desktop or Homebrew's git, then rustup from rustup.rs.".into()
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        "Install git, Rust and a C++ toolchain with the system's package manager.".into()
    }
}

fn fix_tools(job: &Arc<Mutex<Job>>, ctx: &Ctx) -> Result<String, String> {
    install_missing_tools(job, ctx)?;
    let have = tools::detect();
    if have.ready() {
        Ok(format!(
            "Git, Rust and the {} are installed and answer{}. The installed git is {}.",
            tools::BUILD_TOOLS,
            if cfg!(windows) { "" } else { " on this Mac" },
            tools::git_version().unwrap_or_else(|| "git".into())
        ))
    } else {
        let missing = have.missing();
        Err(format!(
            "these tools still do not answer: {}. {}",
            missing.join(", "),
            tools::by_hand_hint(&missing)
        ))
    }
}

fn fix_build(
    job: &Arc<Mutex<Job>>,
    ctx: &Ctx,
    p: &Project,
    l: &mut Launch,
) -> Result<String, String> {
    if project_exe(p).is_ok() {
        return Ok("The build and its program are still there.".into());
    }
    stage(job, ctx, msg_str!("Rebuilding the missing program"));
    install(job, ctx, p, project_installed(&p.repo), l)?;
    // The build just ran, so a missing program is not "not installed": the file is gone
    // (antivirus often removes a new victory.exe) or the build left it elsewhere.
    let expected = built_exe(&p.repo);
    let found = project_exe(p).map_err(|_| {
        format!(
            "The build finished, but its program is not at {}. Check whether antivirus removed it, then press Fix and verify again.",
            expected.display()
        )
    })?;
    let (exe, _) = crate::platform::program_for(&found);
    let mut c = Command::new(&exe);
    c.arg("--version");
    hide_window(&mut c);
    let answers = c.output().is_ok_and(|out| out.status.success());
    if !answers {
        return Err(format!(
            "{} was rebuilt but did not answer --version.",
            exe.display()
        ));
    }
    Ok(format!(
        "Rebuilt and checked that {} answers.",
        exe.display()
    ))
}

/// The opt-in "Clear shader cache": the one fix the player asked for, run through the
/// same step as Fix and verify (`apply_finding`), so its log and result read the same.
fn clear_shader_cache_job(
    job: &Arc<Mutex<Job>>,
    ctx: &Ctx,
    p: &Project,
    l: &mut Launch,
) -> Result<(), String> {
    stage(job, ctx, msg_str!("Clearing the shader cache"));
    // The fix does not need the program; a missing one is passed as an empty path.
    let exe = project_exe(p).unwrap_or_default();
    let finding = diagnose::Finding {
        title: "The player asked to clear the shader cache.".to_string(),
        detail: "Deletes what is inside the project's cache folder and checks that it is empty; the next Play fills it again.".to_string(),
        fix: Some(diagnose::FIX_CLEAR_SHADER_CACHE),
        heavy: false,
        data: None,
        advice: None,
    };
    apply_finding(job, ctx, p, l, &exe, &finding).map(|_| ())
}

/// Clears the project's shader cache folder (the one `VICTORY_CACHE_DIR` names) and checks it.
fn clear_shader_cache(p: &Project) -> Result<String, String> {
    let root = cache_root();
    let dir = project_cache(&p.repo);
    let bytes = crate::shader_cache::clear(&root, &dir)?;
    Ok(format!(
        "Cleared {:.1} MB from {} and checked it is empty; the next Play fills it again.",
        bytes as f64 / 1_000_000.0,
        dir.display()
    ))
}

fn fix_cache(p: &Project, job: &Arc<Mutex<Job>>) -> Result<String, String> {
    let dir = project_cache(&p.repo);
    if !dir.exists() {
        return Ok("The cache folder was already gone.".into());
    }
    remove_tree_forcibly(&dir, &|line| job.lock().unwrap().log.push(line))?;
    if dir.exists() && std::fs::read_dir(&dir).is_ok_and(|mut d| d.next().is_some()) {
        return Err(format!("{} is still not empty.", dir.display()));
    }
    Ok(format!(
        "Deleted {}; it is rebuilt on the next Play.",
        dir.display()
    ))
}

/// Clears macOS's quarantine flag from the build and checks it is gone.
fn fix_quarantine(exe: &Path) -> Result<String, String> {
    if !crate::platform::is_quarantined(exe) {
        return Ok(format!("{} is no longer in quarantine.", exe.display()));
    }
    crate::platform::clear_quarantine(exe);
    if crate::platform::is_quarantined(exe) {
        return Err(format!(
            "{} is still in quarantine. Allow it in System Settings > Privacy & Security, or run: xattr -dr com.apple.quarantine \"{}\"",
            exe.display(),
            exe.display()
        ));
    }
    Ok(format!(
        "Cleared the quarantine flag from {} and checked it.",
        exe.display()
    ))
}

/// Sets the execute bit on the build and checks the system sees it.
fn fix_exec_bit(exe: &Path) -> Result<String, String> {
    #[cfg(unix)]
    {
        crate::platform::make_executable(exe);
        use std::os::unix::fs::PermissionsExt;
        let mode = exe
            .metadata()
            .map_err(|error| error.to_string())?
            .permissions()
            .mode();
        if mode & 0o111 == 0 {
            return Err(format!(
                "{} still is not executable (mode {mode:o}).",
                exe.display()
            ));
        }
        Ok(format!(
            "Set the execute bit on {} and checked it.",
            exe.display()
        ))
    }
    #[cfg(not(unix))]
    {
        let _ = exe;
        Ok("The system has no execute bit.".into())
    }
}

/// Clears read-only flags and proves both folders can be written.
fn fix_permissions(p: &Project) -> Result<String, String> {
    let data = project_data(&p.repo);
    let cache = project_cache(&p.repo);
    clear_read_only(&data);
    clear_read_only(&cache);
    if !diagnose::writable(&data) {
        return Err(format!("{} is still not writable.", data.display()));
    }
    if !diagnose::writable(&cache) {
        return Err(format!("{} is still not writable.", cache.display()));
    }
    Ok(format!(
        "Cleared read-only flags and wrote a probe in {} and {}.",
        data.display(),
        cache.display()
    ))
}

fn free_bytes(dir: &Path) -> Option<u64> {
    crate::platform::free_bytes(dir)
}

fn fix_disk(p: &Project, job: &Arc<Mutex<Job>>) -> Result<String, String> {
    let ws = workspace();
    let before = free_bytes(&ws);
    let keep = slug(&p.repo);
    let mut freed = Vec::new();
    if let Ok(entries) = std::fs::read_dir(cache_root()) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if name == keep || name == "agility" || !entry.file_type().is_ok_and(|t| t.is_dir()) {
                continue;
            }
            remove_tree_forcibly(&entry.path(), &|line| job.lock().unwrap().log.push(line))?;
            freed.push(name);
        }
    }
    let Some(after) = free_bytes(&ws) else {
        return Ok(format!("Removed {} old shader cache(s).", freed.len()));
    };
    let minimum = 6 * 1024 * 1024 * 1024u64;
    if after < minimum && before.is_some_and(|before| after <= before) {
        return Err(format!(
            "the install drive still has only {:.1} GB free.",
            after as f64 / 1024.0 / 1024.0 / 1024.0
        ));
    }
    Ok(format!(
        "Removed {} old shader cache(s); the install drive now has {:.1} GB free.",
        freed.len(),
        after as f64 / 1024.0 / 1024.0 / 1024.0
    ))
}

/// Sets `K=V` lines in a switch block, replacing an existing value of the same name.
fn merge_switches(existing: &str, pairs: &[(String, String)]) -> String {
    let mut lines: Vec<String> = existing
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(str::to_string)
        .collect();
    for (name, value) in pairs {
        let wanted = format!("{name}={value}");
        let prefix = format!("{name}=");
        if let Some(line) = lines
            .iter_mut()
            .find(|line| line.trim_start().starts_with(&prefix))
        {
            *line = wanted;
        } else {
            lines.push(wanted);
        }
    }
    lines.join("\n")
}

/// Adds a switch the project's own docs recommend, then reads it back from the launch block.
fn fix_repo_switch(
    job: &Arc<Mutex<Job>>,
    p: &Project,
    l: &mut Launch,
    data: Option<&str>,
) -> Result<String, String> {
    let pairs: Vec<(String, String)> = data
        .unwrap_or("")
        .lines()
        .filter_map(|line| line.split_once('='))
        .map(|(name, value)| (name.to_string(), value.to_string()))
        .collect();
    if pairs.is_empty() {
        return Err("the repo's switch line could not be read.".into());
    }
    l.extra = merge_switches(&l.extra, &pairs);
    let mut added = Vec::new();
    for (name, value) in &pairs {
        let wanted = format!("{name}={value}");
        if !l.extra.lines().any(|line| line.trim() == wanted) {
            return Err(format!("{wanted} did not stay in the launch switches."));
        }
        added.push(wanted);
    }
    {
        let mut job = job.lock().unwrap();
        match &mut job.adjusted_switches {
            Some((repo, pending)) if repo == &p.repo => {
                for (name, value) in &pairs {
                    if let Some(slot) = pending.iter_mut().find(|(have, _)| have == name) {
                        slot.1 = value.clone();
                    } else {
                        pending.push((name.clone(), value.clone()));
                    }
                }
            }
            slot => *slot = Some((p.repo.clone(), pairs.clone())),
        }
    }
    Ok(format!(
        "Set {} from the project's own notes and read it back; saved for the next Play.",
        added.join(", ")
    ))
}

/// Lowers the settings a crash needs, then checks that the result is below the limits.
fn fix_graphics(
    job: &Arc<Mutex<Job>>,
    p: &Project,
    l: &mut Launch,
    memory: bool,
) -> Result<String, String> {
    let before = l.graphics;
    let mut g = before;
    if memory {
        g.render_scale = g.render_scale.min(0.25);
        if matches!(g.output, OutputResolution::P1440 | OutputResolution::P2160) {
            g.output = OutputResolution::P1080;
        }
    } else {
        g.render_scale = (g.render_scale - 0.15).max(0.25);
    }
    g.fix_8gb = true;
    g.series_s = true;
    if g == before {
        return Ok(format!(
            "The settings were already safe (render scale {:.2}).",
            g.render_scale
        ));
    }
    if g.render_scale > before.render_scale || !g.fix_8gb || !g.series_s {
        return Err("The lowered settings did not pass the check.".into());
    }
    l.graphics = g;
    l.series_s = g.series_s;
    l.scale = g.render_scale;
    l.output = g.output;
    job.lock().unwrap().adjusted_graphics = Some((p.repo.clone(), g));
    Ok(format!(
        "Render scale {:.2} -> {:.2}, Series S, texture fix on, output {:?}; saved for the next Play.",
        before.render_scale, g.render_scale, g.output
    ))
}

fn open_driver_page(vendor: Option<&str>) -> Result<String, String> {
    let url = match vendor {
        Some("nvidia") => "https://www.nvidia.com/Download/index.aspx",
        Some("amd") => "https://www.amd.com/en/support",
        Some("intel") => "https://www.intel.com/content/www/us/en/download-center/home.html",
        _ => "https://www.microsoft.com/en-us/windows/windows-update",
    };
    open_url(url)?;
    Ok(format!("Opened {url}; install what the maker offers."))
}

fn open_url(url: &str) -> Result<(), String> {
    crate::platform::open_url(url)
}

/// Runs one finding's fix with every check logged. `Ok(None)` is a finding with no automatic fix.
fn apply_finding(
    job: &Arc<Mutex<Job>>,
    ctx: &Ctx,
    p: &Project,
    l: &mut Launch,
    exe: &Path,
    finding: &diagnose::Finding,
) -> Result<Option<String>, String> {
    let Some(id) = finding.fix else {
        job.lock()
            .unwrap()
            .log
            .push(format!("Warning: {} {}", finding.title, finding.detail));
        return Ok(None);
    };
    job.lock().unwrap().log.push(format!(
        "Fix and verify: {} {}",
        finding.title, finding.detail
    ));
    ctx.request_repaint();
    let logger = |line: String| {
        job.lock().unwrap().log.push(line);
        ctx.request_repaint();
    };
    let done = match id {
        diagnose::FIX_AGILITY => diagnose::fix_logging(
            id,
            exe,
            &repo_dir(&p.repo),
            &workspace().join("cache").join("agility"),
            &logger,
        ),
        diagnose::FIX_GAME_FILES => fix_game_files(l, &logger),
        diagnose::FIX_TOOLS => fix_tools(job, ctx),
        diagnose::FIX_BUILD => fix_build(job, ctx, p, l),
        diagnose::FIX_CACHE => fix_cache(p, job),
        diagnose::FIX_CLEAR_SHADER_CACHE => clear_shader_cache(p),
        diagnose::FIX_PERMISSIONS => fix_permissions(p),
        diagnose::FIX_DISK => fix_disk(p, job),
        diagnose::FIX_GRAPHICS_MEMORY => fix_graphics(job, p, l, true),
        diagnose::FIX_GRAPHICS_DEVICE => fix_graphics(job, p, l, false),
        diagnose::FIX_DRIVER_PAGE => open_driver_page(l.gpu_vendor),
        diagnose::FIX_REPO_SWITCH => fix_repo_switch(job, p, l, finding.data.as_deref()),
        diagnose::FIX_QUARANTINE => fix_quarantine(exe),
        diagnose::FIX_EXEC_BIT => fix_exec_bit(exe),
        _ => Err(format!("There is no fix called {id}.")),
    }
    .map(Some)
    .map_err(|error| format!("{} {error}", finding.title));
    if let Err(error) = &done {
        job.lock()
            .unwrap()
            .log
            .push(format!("Could not fix: {error}"));
    }
    done
}

/// Checks `p` for every known problem, runs each fix that `all` allows and checks the result.
fn run_fixes(
    job: &Arc<Mutex<Job>>,
    ctx: &Ctx,
    p: &Project,
    l: &mut Launch,
    all: bool,
) -> Result<(), String> {
    let exe = project_exe(p)?;
    let ws = workspace();
    let data = project_data(&p.repo);
    let cache = project_cache(&p.repo);
    let last_log = job.lock().unwrap().last_log.clone();
    let check = diagnose::Check {
        exe: &exe,
        game_dir: &l.game_dir,
        repo_dir: &repo_dir(&p.repo),
        data: &data,
        cache: &cache,
        last_log: &last_log,
        switches: &l.extra,
        installed: true,
        game_ok: game_files_ok(&l.game_dir),
        unplugged: !drive_connected(&l.game_dir),
        slow: all,
        free_bytes: all.then(|| free_bytes(&ws)).flatten(),
        gpu: l.gpu_vendor,
        hardware: Some(&l.hardware),
    };
    let findings = diagnose::preflight(&check);
    if findings.is_empty() {
        job.lock()
            .unwrap()
            .log
            .push("No known problem was found.".to_string());
        return Ok(());
    }
    let mut tried = 0;
    let mut failures = Vec::new();
    for finding in &findings {
        if finding.heavy && !all {
            job.lock().unwrap().log.push(format!(
                "Left for Fix and verify (heavy): {}",
                finding.title
            ));
            continue;
        }
        // A standalone program can run without the game folder; the others cannot.
        if p.runs_standalone() && finding.fix == Some(diagnose::FIX_GAME_FILES) {
            continue;
        }
        tried += 1;
        match apply_finding(job, ctx, p, l, &exe, finding) {
            Ok(Some(done)) => job
                .lock()
                .unwrap()
                .log
                .push(format!("Fixed and checked: {done}")),
            Ok(None) => {}
            Err(error) => failures.push(error),
        }
        ctx.request_repaint();
    }
    if failures.is_empty() {
        job.lock().unwrap().log.push(format!(
            "Verified: {tried} problem(s) fixed or checked; every check passed."
        ));
        Ok(())
    } else {
        Err(failures.join(" | "))
    }
}

/// Full Fix and verify: rebuild first if the program is gone, then every other fix.
fn fix_known_problems(
    job: &Arc<Mutex<Job>>,
    ctx: &Ctx,
    p: &Project,
    l: &mut Launch,
) -> Result<(), String> {
    stage(job, ctx, msg_str!("Checking every known problem"));
    if project_exe(p).is_err() {
        let done = fix_build(job, ctx, p, l)?;
        job.lock()
            .unwrap()
            .log
            .push(format!("Fixed and checked: {done}"));
    }
    run_fixes(job, ctx, p, l, true)
}

fn nvidia_overlay_source(root: &Path) -> bool {
    [
        "Get-NVIDIA-DLSS.cmd",
        "scripts/play-foxhound.ps1",
        "apps/victory/src/play.rs",
    ]
    .iter()
    .all(|file| root.join(file).is_file())
}

fn native_nvidia_args(l: &Launch, help: &str) -> Option<Vec<String>> {
    let supports = |flag: &str| help.split_whitespace().any(|word| word == flag);
    if ![
        "--series-s",
        "--res",
        "--dlss",
        "--set",
        "--no-framegen-ready",
    ]
    .into_iter()
    .all(supports)
    {
        return None;
    }
    let (profile, _) = without_f1_owned_args(l.args.clone());
    let mut args = profile.iter();
    while let Some(arg) = args.next() {
        let (flag, inline) = arg
            .split_once('=')
            .map_or((arg.as_str(), false), |(flag, _)| (flag, true));
        if !supports(flag) {
            return None;
        }
        match flag {
            "--series-s" | "--no-framegen-ready" | "--preload" if !inline => (),
            "--res" | "--dlss" | "--framegen" | "--fg-type" | "--fps" | "--set" => {
                if !inline && args.next().is_none_or(|value| value.starts_with("--")) {
                    return None;
                }
            }
            _ => return None,
        }
    }
    let has = |flag: &str| profile.iter().any(|arg| arg.split('=').next() == Some(flag));
    let series_s = l.series_s || has("--series-s");
    let mut native = Vec::new();
    if l.series_s && !has("--series-s") {
        native.push("--series-s".into());
    }
    if !has("--res") {
        match l.output {
            OutputResolution::P1080 => native.extend(["--res".into(), "1080to1440".into()]),
            OutputResolution::P2160 => native.extend(["--res".into(), "4k".into()]),
            OutputResolution::P936 => return None,
            OutputResolution::P720 if !series_s => return None,
            _ => (),
        }
    }
    native.extend(profile.iter().cloned());
    Some(native)
}

/// The file the F1 menu of `victory play` saves its choices in: `victory-settings.txt` in
/// `VICTORY_HOME`, else in `%LOCALAPPDATA%\victory` (the runtime's own home).
fn victory_menu_file() -> Option<PathBuf> {
    // Tests never read the player's own file.
    if cfg!(test) {
        return None;
    }
    let home = std::env::var_os("VICTORY_HOME")
        .filter(|home| !home.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("LOCALAPPDATA").map(|dir| PathBuf::from(dir).join("victory"))
        })?;
    Some(home.join("victory-settings.txt"))
}

/// Drops from `switches` every one the F1 menu's file (`menu`) holds, with a value or
/// empty (empty: the player turned it off there).
fn without_f1_saved(switches: &mut std::collections::BTreeMap<&str, &str>, menu: &str) {
    for (name, _) in f1_menu_switches(menu) {
        switches.remove(name.as_str());
    }
}

#[test]
fn switches_saved_in_f1_are_left_to_the_menu() {
    let mut switches: std::collections::BTreeMap<&str, &str> = [
        ("VICTORY_RELAY", "2"),
        ("VICTORY_AMBIENT_SPECULAR", "1"),
        ("VICTORY_CARD_CPU_HEAP", "1"),
        ("VICTORY_FULLSCREEN", "1"),
    ]
    .into_iter()
    .collect();
    let menu = "# Saved by the F1 menu
VICTORY_RELAY=0
VICTORY_AMBIENT_SPECULAR=
VICTORY_FULLSCREEN=1
not a switch
";
    without_f1_saved(&mut switches, menu);
    assert_eq!(
        switches.into_iter().collect::<Vec<_>>(),
        vec![("VICTORY_CARD_CPU_HEAP", "1")]
    );
}

fn native_nvidia_command(
    exe: &Path,
    root: &Path,
    p: &Project,
    l: &Launch,
    args: &[String],
) -> Command {
    let baseline = if l.foxhound_preset {
        std::fs::read_to_string(root.join("scripts/play-foxhound.ps1"))
            .ok()
            .and_then(|script| script_preset::parse(&script).ok())
            .map(|(switches, _)| switches)
            .unwrap_or_default()
    } else {
        String::new()
    };
    let defaults: std::collections::BTreeMap<_, _> = baseline
        .lines()
        .filter_map(|line| line.split_once('='))
        .collect();
    let mut command = Command::new(exe);
    command
        .current_dir(root)
        .stdin(Stdio::null())
        .arg("play")
        .arg(l.game_dir.join(EXE_NAME));
    let mut switches = std::collections::BTreeMap::new();
    switches.insert("VICTORY_FULLSCREEN", if l.fullscreen { "1" } else { "0" });
    for (key, value) in l.extra.lines().filter_map(|line| line.split_once('=')) {
        let (key, value) = (key.trim(), value.trim());
        if key.starts_with("VICTORY_")
            && !matches!(
                key,
                "VICTORY_GAME_DIR" | "VICTORY_CACHE_DIR" | "VICTORY_DATA_DIR"
            )
            && !key.starts_with("VICTORY_MENU_")
        {
            if defaults.get(key).copied() == Some(value) {
                switches.remove(key);
            } else {
                switches.insert(key, value);
            }
        }
    }
    // `victory play` puts `--set` over what the F1 menu saved, so a switch the player
    // chose in F1 would be undone at every start: those are left to the menu.
    let saved = victory_menu_file()
        .and_then(|file| std::fs::read_to_string(file).ok())
        .unwrap_or_default();
    without_f1_saved(&mut switches, &saved);
    command
        .env("VICTORY_GAME_DIR", &l.game_dir)
        .env("VICTORY_DATA_DIR", project_data(&p.repo))
        .env("VICTORY_CACHE_DIR", project_cache(&p.repo));
    let streamline = root.join("nvidia-sdk/Streamline/bin/x64");
    if std::env::var_os("VICTORY_STREAMLINE_DIR").is_none()
        && streamline.join("sl.interposer.dll").is_file()
    {
        command.env("VICTORY_STREAMLINE_DIR", streamline);
    }
    for (key, value) in switches {
        command.arg("--set").arg(format!("{key}={value}"));
    }
    command.args(args);
    command
}

#[test]
fn native_nvidia_play_keeps_f1_defaults_and_passes_profile_overrides() {
    let root = std::env::temp_dir().join(format!("vilauncher-nvidia-play-{}", std::process::id()));
    std::fs::create_dir_all(root.join("scripts")).unwrap();
    let script = root.join("scripts/play-foxhound.ps1");
    std::fs::write(&script, "$settings = @{\nVICTORY_DLSS = 'quality'\n}").unwrap();
    let mut launch = test_launch(root.clone());
    launch.foxhound_preset = true;
    launch.extra = "VICTORY_DLSS=quality\nVICTORY_AMBIENT=0.6".into();
    let help = "--series-s --res --dlss --set --no-framegen-ready";
    let args = native_nvidia_args(&launch, help).unwrap();
    let command = native_nvidia_command(
        &root.join("victory.exe"),
        &root,
        &test_project(),
        &launch,
        &args,
    );
    let command_args: Vec<_> = command
        .get_args()
        .map(|arg| arg.to_string_lossy())
        .collect();
    assert_eq!(command_args[0], "play");
    assert!(command_args.iter().any(|arg| arg == "--series-s"));
    assert!(command_args.iter().any(|arg| arg == "VICTORY_AMBIENT=0.6"));
    assert!(!command_args
        .iter()
        .any(|arg| arg.starts_with("VICTORY_DLSS=")));
    // A card's own switches the F1 menu owns are left to the shared profile on this path too.
    launch.args = split_args(
        "--set VICTORY_HDR=1 --set VICTORY_MENU_FILE=x --set VICTORY_FULLSCREEN=0 --set VICTORY_AMBIENT=0.7 --set VICTORY_MAP_THREADS=8",
    );
    let args2 = native_nvidia_args(&launch, help).unwrap();
    let command2 = native_nvidia_command(
        &root.join("victory.exe"),
        &root,
        &test_project(),
        &launch,
        &args2,
    );
    let command_args2: Vec<_> = command2
        .get_args()
        .map(|arg| arg.to_string_lossy())
        .collect();
    assert!(!command_args2.iter().any(|arg| arg.starts_with("VICTORY_HDR=")));
    assert!(!command_args2.iter().any(|arg| arg.starts_with("VICTORY_MENU_FILE=")));
    assert!(!command_args2.iter().any(|arg| arg == "VICTORY_AMBIENT=0.7"));
    assert!(command_args2.iter().any(|arg| arg == "VICTORY_MAP_THREADS=8"));
    launch.args = vec!["--strict".into()];
    assert!(native_nvidia_args(&launch, help).is_none());
    assert!(native_nvidia_args(&launch, "").is_none());
    std::fs::remove_file(script).unwrap();
    std::fs::remove_dir(root.join("scripts")).unwrap();
    std::fs::remove_dir(root).unwrap();
}

/// Graphics switches the game's F1 menu owns. Its saved file, shared by every
/// card, is the only source: the launcher must not send them, with a value or
/// as a warm-run environment variable. The game trims the key it is given and
/// Windows ignores case in environment names, so `"VICTORY_HDR "` and
/// `victory_hdr` are the same switch here. Every `VICTORY_MENU_*` belongs to
/// the menu, so a row added there later is not silently overridden by an old
/// argument.
fn f1_owned_switch(key: &str) -> bool {
    let key = key.trim();
    // `VICTORY_MENU_GRAPHICS` turns the game's native Graphics tab on; it is a
    // feature switch, not a value the F1 menu owns, so it is not filtered.
    if key.eq_ignore_ascii_case("VICTORY_MENU_GRAPHICS") {
        return false;
    }
    if key
        .get(.."VICTORY_MENU_".len())
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("VICTORY_MENU_"))
    {
        return true;
    }
    [
        "VICTORY_HDR",
        "VICTORY_HDR_WHITE",
        "VICTORY_UI_LETTERBOX",
        "VICTORY_UE_LETTERBOX",
        "VICTORY_FULLSCREEN",
        "VICTORY_REFLEX",
        "VICTORY_DLSS",
        "VICTORY_DLSS_MODE",
        "VICTORY_DLSS_PRESET",
        "VICTORY_DLSS_RR",
        "VICTORY_FRAMEGEN",
        "VICTORY_FRAMEGEN_X",
        "VICTORY_FSR_FRAMEGEN",
        "VICTORY_AMBIENT",
        "VICTORY_AMBIENT_SPECULAR",
        "VICTORY_AMBIENT_AIR",
        "VICTORY_AMBIENT_ONCE",
        "VICTORY_AMBIENT_SHADE",
        "VICTORY_RT_NATIVE",
        "VICTORY_BVH_BUILDER",
        "VICTORY_ACTIVATE_RAYS",
        "VICTORY_RT_RESOLVE",
        "VICTORY_WATER_LIGHT",
        "VICTORY_HOME",
    ]
    .iter()
    .any(|owned| key.eq_ignore_ascii_case(owned))
}

/// A `VICTORY_*` switch, as the game reads it: Windows ignores case in
/// environment names, so the prefix does too.
fn is_victory_switch(key: &str) -> bool {
    key.get(.."VICTORY_".len())
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("VICTORY_"))
}

/// The folders the launcher sets itself on the native path: the player's
/// switches must not move them.
fn launcher_owned_folder(key: &str) -> bool {
    ["VICTORY_GAME_DIR", "VICTORY_DATA_DIR", "VICTORY_CACHE_DIR"]
        .iter()
        .any(|owned| key.eq_ignore_ascii_case(owned))
}

/// Graphics arguments the game's F1 menu owns. The launcher must not send them:
/// F1's saved file, shared by every card, is the only source.
fn without_f1_owned_args(args: Vec<String>) -> (Vec<String>, Vec<String>) {
    const FLAGS: &[&str] = &[
        "--series-s",
        "--res",
        "--dlss",
        "--framegen",
        "--fps",
        "--fg-type",
    ];
    let mut kept = Vec::with_capacity(args.len());
    let mut dropped = Vec::new();
    let mut iter = args.into_iter().peekable();
    while let Some(arg) = iter.next() {
        // The game's own arguments come after `--` and are not ours to read.
        if arg == "--" {
            kept.push(arg);
            kept.extend(iter);
            break;
        }
        let (flag, inline) = arg
            .split_once('=')
            .map_or((arg.as_str(), false), |(flag, _)| (flag, true));
        if FLAGS.contains(&flag) {
            dropped.push(flag.to_owned());
            if !inline && iter.peek().is_some_and(|value| !value.starts_with("--")) {
                iter.next();
            }
            continue;
        }
        if flag == "--set" || flag == "--default" {
            let value = if inline {
                arg.split_once('=').map(|(_, value)| value.to_owned())
            } else {
                iter.peek().cloned()
            };
            let owned = value
                .as_deref()
                .map(|value| value.split('=').next().unwrap_or(value).trim())
                .filter(|key| f1_owned_switch(key))
                .map(str::to_owned);
            if let Some(key) = owned {
                dropped.push(key);
                if !inline {
                    iter.next();
                }
                continue;
            }
        }
        kept.push(arg);
    }
    (kept, dropped)
}

#[test]
fn saved_graphics_arguments_are_left_to_the_shared_f1_menu() {
    let (kept, dropped) = without_f1_owned_args(split_args(
        "--series-s --res ultrawide --dlss=quality --framegen 2 --fps 60 --fg-type 3 \
         --default VICTORY_HDR --default VICTORY_UI_LETTERBOX=1 \
         --default VICTORY_GAME_DIR=x --set VICTORY_DLSS=1 \
         --set \"VICTORY_HDR =1\" --set victory_hdr=1 --set=VICTORY_HDR=1 \
         --default VICTORY_MENU_RES=wide --set VICTORY_MAP_THREADS=8 -- -windowed --res foo",
    ));
    assert_eq!(
        kept,
        [
            "--default",
            "VICTORY_GAME_DIR=x",
            "--set",
            "VICTORY_MAP_THREADS=8",
            "--",
            "-windowed",
            "--res",
            "foo",
        ]
    );
    assert_eq!(
        dropped,
        [
            "--series-s",
            "--res",
            "--dlss",
            "--framegen",
            "--fps",
            "--fg-type",
            "VICTORY_HDR",
            "VICTORY_UI_LETTERBOX",
            "VICTORY_DLSS",
            "VICTORY_HDR",
            "victory_hdr",
            "VICTORY_HDR",
            "VICTORY_MENU_RES",
        ]
    );
}

/// Starts the installed build of `p`, warming its shaders first when the player asked for that.
fn play(
    job: &Arc<Mutex<Job>>,
    ctx: &Ctx,
    p: &Project,
    l: &mut Launch,
    choice: &saves::LaunchSave,
) -> Result<(), String> {
    // A Victory fork shipped under another name (RAZDA4A_XEN.exe) is played the Victory way,
    // not run bare: it exports the Agility symbols and has a `run` command.
    let fork = p.archive_program().is_some_and(|exe| is_victory_fork(&exe));
    if p.runs_standalone() && !fork {
        let raw = if let Some(exe) = p.archive_program() {
            exe
        } else {
            let exe = rust_install(&p.repo)
                .and_then(|install| install.executable)
                .ok_or("This Rust workspace has no runnable binary.")?;
            target_dir(&p.repo).join(exe)
        };
        // A `.app` runs its own program; anything else is checked first.
        let (exe, dir) = crate::platform::program_for(&runnable(raw)?);
        let mut command = Command::new(exe);
        if let Some(dir) = dir {
            command.current_dir(dir);
        }
        command.args(&l.program_args);
        let declared = build_switches(&p.repo)?;
        apply_declared_switches(job, &p.repo, &mut command, &declared, &[]);
        stage(job, ctx, msg_str!("Checking known problems"));
        run_fixes(job, ctx, p, l, false)?;
        stage(job, ctx, msg_str!("Playing"));
        {
            let mut j = job.lock().unwrap();
            j.stoppable = true;
            j.last_log.clear();
            j.history_settings = Some(serde_json::json!({}));
        }
        let _ = std::fs::remove_file(project_state(&p.repo).join("last-run.txt"));
        let result = run_with(job, ctx, &mut command, |pid| record_play_spawn(job, p, pid));
        {
            let mut j = job.lock().unwrap();
            j.stoppable = false;
            j.pid = None;
        }
        return result;
    }
    let (exe, _) = crate::platform::program_for(&runnable(project_exe(p)?)?);
    let srt = p.native_play();
    if srt && l.args.is_empty() {
        return Err("This local build is missing its native Play profile.".into());
    }
    // A malformed build-declared switch stops the launch here, before any warm-up or game
    // process starts: the build must never be played with its switches silently off.
    let declared = build_switches(&p.repo)?;
    // Quick known problems are repaired and checked before the game starts; one that cannot
    // be repaired stops the launch here, rather than starting a game that will fail. Heavy ones
    // (a tool install, a rebuild) are left to Fix and verify.
    if !srt {
        stage(job, ctx, msg_str!("Checking known problems"));
        run_fixes(job, ctx, p, l, false)?;
    }
    if srt {
        warm(job, ctx, p, l, true)?;
    } else if l.warm_first {
        if let Err(e) = warm(job, ctx, p, l, false) {
            if job.lock().unwrap().stopped {
                return Err("stopped".into());
            }
            let mut state = job.lock().unwrap();
            state.warm_failed = true;
            state.log.push(format!("Warm-up failed: {e}. Starting the game anyway."));
        }
    }
    if job.lock().unwrap().stopped {
        return Err("stopped".into());
    }
    if let Some(problem) = game_program_problem(&l.game_dir) {
        return Err(problem);
    }
    stage(job, ctx, msg_str!("Playing"));
    let root = repo_dir(&p.repo);
    let root = cargo_workspace(&root).unwrap_or(root);
    let native = if p.local_exe.is_none() && p.archive_exe.is_none() && nvidia_overlay_source(&root)
    {
        victory_help(&exe, "play")
            .and_then(|help| native_nvidia_args(l, &help))
            .map(|args| native_nvidia_command(&exe, &root, p, l, &args))
    } else {
        None
    };
    let profile = profile_switch_names(&l.extra);
    let mut c = if srt {
        job.lock().unwrap().log.push("Using the local native Play profile.".into());
        let (command, dropped) = srt_play_command(&exe, p, l, &declared, &profile);
        if !dropped.is_empty() {
            job.lock().unwrap().log.push(format!(
                "Left {} graphics argument(s) to the game's F1 menu: {}.",
                dropped.len(),
                dropped.join(", ")
            ));
        }
        command
    } else if let Some(mut command) = native {
        job.lock()
            .unwrap()
            .log
            .push("Using native NVIDIA Play for saved F1 settings.".into());
        add_declared_switch_args(&mut command, &declared, &profile);
        command
    } else {
        let mut command = Command::new(&exe);
        command
            .arg("run")
            .arg(l.game_dir.join(EXE_NAME))
            .arg("--execute");
        let explicit_console = l
            .args
            .iter()
            .take_while(|arg| arg.as_str() != "--")
            .any(|arg| arg == "--console" || arg.starts_with("--console="));
        // A fork's own launch .bat runs it as Series S; the player's output choice still wins.
        let fork_series_s = fork && l.output == OutputResolution::Default;
        let series_s = l.series_s || fork_series_s;
        if !explicit_console && (series_s || l.output != OutputResolution::Default) {
            command.args(["--console", if series_s { "series-s" } else { "series-x" }]);
        }
        // The player's own: more `run` flags, and after `--` the game's.
        command.args(&l.args);
        victory_env(&mut command, p, l);
        command
    };
    apply_declared_switches(job, &p.repo, &mut c, &declared, &profile);
    set_bcpack_path(&mut c, l);
    let project_data = project_data(&p.repo);
    let data = saves::prepare(&project_data, choice)
        .map_err(|error| format!("Could not prepare saves: {error}"))?;
    if data != project_data {
        c.env("VICTORY_DATA_DIR", &data);
    }
    let fullscreen = l.fullscreen;
    {
        let mut j = job.lock().unwrap();
        j.stoppable = true;
        j.last_log.clear();
        let save = match choice {
            saves::LaunchSave::Continue => "continue",
            saves::LaunchSave::Fresh => "fresh",
            saves::LaunchSave::Copy(_) => "copy",
        };
        let checkpoint = match choice {
            saves::LaunchSave::Copy(source) => source.file_name().and_then(|name| name.to_str()),
            _ if data != project_data => data.file_name().and_then(|name| name.to_str()),
            _ => None,
        };
        j.history_settings = Some(serde_json::json!({ "graphics": l.graphics, "save": save,
            "checkpoint": checkpoint,
            "system_ram_gb": l.hardware.ram_gb, "graphics_cards": l.hardware.gpus.iter().map(|(_, name)| name).collect::<Vec<_>>() }));
    }
    let _ = std::fs::remove_file(project_state(&p.repo).join("last-run.txt"));
    let spawn = |pid| {
        record_play_spawn(job, p, pid);
        if fullscreen && !srt {
            fullscreen::keep_borderless(pid);
        }
    };
    // The native runtime owns its F1 file and graphics precedence. Do not
    // overlay launcher flags or watch another runtime's global F1 file.
    let result = if srt {
        run_with(job, ctx, &mut c, spawn)
    } else {
        run_until_f1_restart(job, ctx, &mut c, l, spawn)
    };
    // The player's Stop is not a crash: nothing is reported for it.
    let stopped = {
        let mut j = job.lock().unwrap();
        j.stoppable = false;
        j.pid = None;
        j.stopped
    };
    if result.is_err() && !stopped {
        report_known_problems(job, p);
    }
    result
}

/// After the game stopped badly, names the known problems in its last output lines and
/// keeps those lines for the next start, even across a launcher restart. Nothing is
/// restarted: a fix that can be repaired runs before the next Play.
fn report_known_problems(job: &Arc<Mutex<Job>>, p: &Project) {
    let mut j = job.lock().unwrap();
    let tail: Vec<String> = j.log.iter().rev().take(400).rev().cloned().collect();
    let data = project_state(&p.repo);
    let kept = std::fs::create_dir_all(&data)
        .and_then(|_| std::fs::write(data.join("last-run.txt"), tail.join("\n")));
    if let Err(error) = kept {
        j.log
            .push(format!("Could not keep the last output: {error}"));
    }
    for finding in diagnose::from_log(&tail) {
        let action = if finding.fix.is_some() {
            " It is repaired automatically before the next Play."
        } else {
            ""
        };
        j.log.push(format!(
            "Found in the game's output: {} {}{action}",
            finding.title, finding.detail
        ));
    }
}

/// Runs `c`, its output lines into the job's log.
fn run(job: &Arc<Mutex<Job>>, ctx: &Ctx, c: &mut Command) -> Result<(), String> {
    run_with(job, ctx, c, |_| {})
}

/// [`run`], telling `spawned` the process id once it started.
fn run_with(
    job: &Arc<Mutex<Job>>,
    ctx: &Ctx,
    c: &mut Command,
    spawned: impl FnOnce(u32),
) -> Result<(), String> {
    run_with_output(job, ctx, c, spawned, Some)
}

#[cfg(windows)]
fn follow_play(job: &Arc<Mutex<Job>>, ctx: &Ctx, command: &Command,
    session: &crate::platform::play_session::PlaySession, root: u32) {
    let mut previous = Some(root);
    let mut close_sent = None;
    let mut logs = replacement_logs::Logs::new(command);
    loop {
        match session.members() {
            Ok(members) => {
                if members.is_empty() { break; }
                let current = previous.filter(|pid| members.contains(pid))
                    .or_else(|| members.iter().rev().copied().find(|pid| session.is_game(*pid)));
                if current != previous {
                    logs.read(job);
                    let mut state = job.lock().unwrap();
                    state.pid = current;
                    if let Some(pid) = current.filter(|&pid| pid != root) {
                        state.followed_restart = true;
                        state.log.push(format!("Following restarted game (PID {pid})."));
                        logs.follow(pid);
                    }
                    previous = current;
                    close_sent = None;
                    ctx.request_repaint();
                }
                let stopped = job.lock().unwrap().stopped;
                if stopped && current.is_some() && close_sent != current && session.request_close() {
                    close_sent = current;
                }
                if stopped { ctx.request_repaint(); }
            }
            // A query failure does not prove exit. Retry on the next Windows event.
            Err(_) => {}
        }
        logs.read(job);
        session.wait_event();
    }
    logs.read(job);
}
#[cfg(windows)]
mod replacement_logs;
#[cfg(all(test, windows))]
mod play_session_tests;

fn record_play_spawn(job: &Arc<Mutex<Job>>, p: &Project, pid: u32) {
    let mut job = job.lock().unwrap();
    job.pid = Some(pid);
    // A Stop pressed while the program was starting found no pid to end: end it now.
    if job.stopped {
        #[cfg(windows)]
        if let Some(session) = &job.game_session { session.request_close(); }
        #[cfg(not(windows))]
        crate::platform::stop_program(pid);
    }
    job.session = job
        .play_stats
        .take()
        .map(|history| history.start(project_key(&p.repo)));
}

fn run_with_output(
    job: &Arc<Mutex<Job>>,
    ctx: &Ctx,
    c: &mut Command,
    spawned: impl FnOnce(u32),
    filter: impl Fn(String) -> Option<String> + Send + Sync + 'static,
) -> Result<(), String> {
    use crate::build_history::{self, RunOutcome};
    let tracked_play = {
        let j = job.lock().unwrap();
        j.repo.clone().zip(j.history_settings.clone())
    };
    let program = tracked_play.as_ref().map(|_| {
        let path = Path::new(c.get_program());
        if path.is_absolute() {
            path.to_owned()
        } else {
            c.get_current_dir().map_or_else(|| path.to_owned(), |dir| dir.join(path))
        }
    });
    let tracked_run = tracked_play.zip(program).and_then(|((repo, settings), program)| {
        let state = project_state(&repo);
        let expected = std::fs::read_to_string(built_file(&repo)).ok();
        match build_history::begin_run(&state, &program, expected.as_deref()) {
            Ok(mut identity) => {
                identity.settings = Some(settings);
                Some((repo, state, program, identity))
            }
            Err(error) => {
                job.lock().unwrap().log.push(format!("Could not verify the selected executable: {error}"));
                None
            }
        }
    });
    if let Some(runner) = crate::runner::adapt(c) {
        let mut j = job.lock().unwrap();
        j.through_runner = true;
        j.log.push(format!(
            "Starting the Windows program through {}.",
            runner.describe()
        ));
    }
    c.stdout(Stdio::piped()).stderr(Stdio::piped());
    hide_window(c);
    #[cfg(windows)]
    let mut session = None;
    let child = {
        let state = job.lock().unwrap();
        if state.stopped {
            return Err("stopped".into());
        }
        #[cfg(windows)]
        {
            if tracked_run.is_some() || state.history_settings.is_some() {
                crate::platform::play_session::PlaySession::spawn(c).map(|(tracking, child)| {
                    let tracking = Arc::new(tracking);
                    let mut state = state;
                    state.game_session = Some(tracking.clone());
                    session = Some(tracking);
                    child
                })
            } else {
                c.spawn()
            }
        }
        #[cfg(not(windows))]
        { c.spawn() }
    };
    let mut child = child.map_err(|e| format!("could not start {:?}: {e}", c.get_program()))?;
    spawned(child.id());
    let tracked_run = tracked_run.map(|(repo, state, program, mut identity)| {
        if !build_history::fingerprint(&program).is_ok_and(|image| image == identity.executable) {
            identity.build_id = None;
            job.lock().unwrap().log.push("The executable changed while launching. This playtest is unverified.".into());
        }
        if identity.build_id.is_none() && identity.expected_build_id.is_some() {
            job.lock().unwrap().log.push("Different build ran. This playtest is recorded separately.".into());
        } else if let Err(error) = build_activity::BuildActivity::record_run(&target_dir(&repo)) {
            job.lock().unwrap().log.push(format!("Could not record the launch: {error}"));
        }
        (state, identity)
    });
    let (out, err) = (child.stdout.take(), child.stderr.take());
    let filter = Arc::new(filter);
    let pipe = |r: Box<dyn std::io::Read + Send>, filter_stdout: bool| {
        let (job, ctx) = (job.clone(), ctx.clone());
        let filter = filter.clone();
        std::thread::spawn(move || {
            for bytes in BufReader::new(r).split(b'\n').map_while(Result::ok) {
                let line = String::from_utf8_lossy(bytes.strip_suffix(b"\r").unwrap_or(&bytes))
                    .into_owned();
                let Some(line) = (if filter_stdout {
                    filter(line)
                } else {
                    Some(line)
                }) else {
                    continue;
                };
                let mut j = job.lock().unwrap();
                if let Some(session) = &j.session {
                    session.observe(&line);
                }
                j.log.push(line);
                if j.log.len() > 4000 {
                    j.log.drain(..1000);
                    j.omitted_log_lines += 1000;
                }
                drop(j);
                ctx.request_repaint();
            }
        })
    };
    let a = out.map(|o| pipe(Box::new(o), true));
    let b = err.map(|e| pipe(Box::new(e), false));
    #[cfg(windows)]
    if let Some(session) = session {
        follow_play(job, ctx, c, &session, child.id());
        let mut state = job.lock().unwrap();
        state.game_session = None;
        state.pid = None;
    }
    let status = child.wait().map_err(|e| e.to_string());
    if let Some(session) = &job.lock().unwrap().session {
        session.stop_clock();
    }
    for t in [a, b].into_iter().flatten() {
        let _ = t.join();
    }
    let mut j = job.lock().unwrap();
    let (average_fps, average_frame_ms) = j.session.take().map_or((None, None), |session| {
        j.log.push(session.summary());
        session.renderer_averages()
    });
    let stopped = j.stopped;
    let relaunch = std::mem::take(&mut j.history_relaunch);
    drop(j);
    if let Some((state, identity)) = tracked_run {
        let outcome = if stopped {
            RunOutcome::Stopped
        } else if relaunch {
            RunOutcome::Restarted
        } else if status.as_ref().is_ok_and(|status| status.success()) {
            RunOutcome::Closed
        } else {
            RunOutcome::Failed
        };
        if let Err(error) = build_history::finish_run(&state, identity, outcome, average_fps, average_frame_ms) {
            job.lock().unwrap().log.push(format!("Could not save the playtest: {error}"));
        }
    }
    let status = status?;
    if status.success() {
        return Ok(());
    }
    // A build that fails because the project uses Windows-only libraries says so in the
    // log, where the player reads why it failed.
    let mut j = job.lock().unwrap();
    let recent: Vec<String> = j.log.iter().rev().take(400).cloned().collect();
    if let Some(hint) = windows_only_hint(&recent, cfg!(windows)) {
        j.log.push(hint.to_string());
    }
    drop(j);
    Err(format!("{:?} ended with {status}", c.get_program()))
}

/// The line the log gets when a build failed because the project's code uses a crate
/// that only builds for Windows (`windows_sys`): the games are Windows-only, so the
/// project cannot be built on this system. None on Windows, or when the log does not
/// show that error.
fn windows_only_hint(lines: &[String], windows: bool) -> Option<&'static str> {
    if windows {
        return None;
    }
    let names_windows_crate = lines.iter().any(|line| {
        line.contains("`windows_sys`")
            && (line.contains("cannot find") || line.contains("unresolved"))
    });
    names_windows_crate.then_some(
        "This project's code uses Windows-only libraries (windows_sys), so it cannot be built on this system. VIctory games are Windows-only: build and play them on Windows.",
    )
}

impl App {
    /// Installs what is missing with winget, then looks again.
    fn start_tools(&mut self, ctx: &Ctx) {
        if self.builds.running() > 0 {
            return;
        }
        let job = self.job.clone();
        {
            let mut j = job.lock().unwrap();
            if j.running {
                return;
            }
            *j = Job {
                running: true,
                stage: msg_str!("Installing tools (Windows will ask for permission)").into(),
                ..Default::default()
            };
        }
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let result = install_missing_tools(&job, &ctx);
            let now = tools::detect();
            let mut j = job.lock().unwrap();
            j.running = false;
            match result {
                Ok(()) if now.ready() => {
                    j.stage = msg_str!("Tools installed: ready to install projects").into()
                }
                Ok(()) => {
                    j.failed = true;
                    j.stage = msg!(
                        "Still missing: {tools}. A restart of Windows can help.",
                        tools = now.missing().join(", ")
                    );
                }
                Err(e) => {
                    j.failed = true;
                    j.stage = msg_str!("Tools not installed (see the log)").into();
                    j.log.push(format!("ERROR: {e}"));
                }
            }
            ctx.request_repaint();
        });
    }

    /// A new install folder: asks first if projects are installed in the old one.
    fn choose_install_dir(&mut self, new: PathBuf) {
        let old = workspace();
        if new == old {
            return;
        }
        if has_projects(&old) {
            self.pending_move = Some((old, new));
        } else {
            self.apply_install_dir(&new);
        }
    }

    fn apply_install_dir(&mut self, new: &Path) {
        self.saved.install_dir = if new == default_workspace() {
            String::new()
        } else {
            new.display().to_string()
        };
        set_install_dir(&self.saved.install_dir);
        // What is installed where is looked at again.
        self.repos.lock().unwrap().clear();
        self.last_auto_check = None;
    }

    /// Moves every installed project from `old` to `new`, then uses `new`.
    fn start_move(&mut self, ctx: &Ctx, old: PathBuf, new: PathBuf) {
        if self.builds.running() > 0 {
            return;
        }
        let job = self.job.clone();
        {
            let mut j = job.lock().unwrap();
            if j.running {
                return;
            }
            *j = Job {
                running: true,
                stage: msg_str!("Moving installed projects").into(),
                ..Default::default()
            };
        }
        let (ctx, repos) = (ctx.clone(), self.repos.clone());
        std::thread::spawn(move || {
            let log = |line: String| {
                job.lock().unwrap().log.push(line);
                ctx.request_repaint();
            };
            let mut result = Ok(());
            for part in PROJECT_PARTS {
                log(format!("moving {}", old.join(part).display()));
                if let Err(e) = move_dir(&old.join(part), &new.join(part), &log) {
                    result = Err(format!("could not move {}: {e}", old.join(part).display()));
                    break;
                }
            }
            let mut j = job.lock().unwrap();
            j.running = false;
            match result {
                Ok(()) => j.stage = msg_str!("Moved: projects are in the new folder").into(),
                Err(e) => {
                    j.failed = true;
                    j.stage = msg_str!("Failed").into();
                    j.log.push(format!("ERROR: {e}"));
                }
            }
            repos.lock().unwrap().clear();
            ctx.request_repaint();
        });
    }

    /// At start and every 15 minutes: every installed project is checked for
    /// a newer version online (no download; `git ls-remote`).
    pub(crate) fn auto_check(&mut self, ctx: &Ctx) {
        let due = match self.last_auto_check {
            None => true,
            Some(at) => at.elapsed().as_secs_f64() > AUTO_CHECK_SECS,
        };
        if !due {
            return;
        }
        self.last_auto_check = Some(Instant::now());
        for p in self.all_projects() {
            if p.is_git() && project_installed(&p.repo) {
                self.check_repo(ctx, &p);
            }
        }
    }
}

#[cfg(test)]
mod windows_only_hint_tests {
    use super::windows_only_hint;

    #[test]
    fn a_windows_only_crate_error_explains_the_failed_build_off_windows() {
        // The log from the Linux reports: the project uses windows_sys without a Windows guard.
        let lines = vec![
            "error[E0433]: cannot find module or crate `windows_sys` in this scope".to_string(),
            "error: could not compile `victory-loader` (lib) due to 8 previous errors".to_string(),
        ];
        assert!(windows_only_hint(&lines, false).is_some());
        // On Windows the same text is not a hint; the build fails for another reason.
        assert!(windows_only_hint(&lines, true).is_none());
        // An ordinary build failure gets no hint.
        let other = vec!["error[E0425]: cannot find function `host_resource`".to_string()];
        assert!(windows_only_hint(&other, false).is_none());
    }
}

#[cfg(test)]
mod shared_saves_tests {
    use super::*;
    use std::io::Write;

    fn temp(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("vl-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    fn write_save(dir: &Path, text: &str) {
        std::fs::create_dir_all(dir).unwrap();
        let mut file = std::fs::File::create(dir.join("slot.bin")).unwrap();
        file.write_all(text.as_bytes()).unwrap();
    }

    #[test]
    fn every_native_card_plays_from_one_shared_data_folder() {
        let local = PathBuf::from("local data");
        assert_eq!(
            native_saves_root_in(&local),
            local.join(brand::FOLDER).join("saves")
        );
        assert_eq!(saves::title_id(), "7952987A");
        assert_eq!(
            native_saves_root_in(&local).join(saves::title_id()),
            local.join(brand::FOLDER).join("saves").join("7952987A")
        );
        // A feed card and a linked source card name the same shared folder; other cards keep theirs.
        let feed = "local://build-feed/example";
        let source = format!("{SOURCE_PREFIX}0123456789abcdef0123456789abcdef");
        assert_eq!(project_data(feed), native_saves_root());
        assert_eq!(project_data(&source), native_saves_root());
        assert_ne!(project_data("owner/other"), native_saves_root());

        // What Play hands the game: the shared saves root, and this card's own cache.
        let mut p = test_project();
        p.repo = feed.into();
        let mut command = Command::new("victory.exe");
        victory_env(&mut command, &p, &test_launch(PathBuf::from("game files")));
        let env = |name: &str| {
            command
                .get_envs()
                .find(|(key, _)| *key == std::ffi::OsStr::new(name))
                .and_then(|(_, value)| value)
                .map(PathBuf::from)
        };
        assert_eq!(env("VICTORY_DATA_DIR"), Some(native_saves_root()));
        assert_eq!(env("VICTORY_CACHE_DIR"), Some(project_cache(&p.repo)));
    }

    #[test]
    fn the_first_native_play_copies_the_largest_save_once_and_keeps_marker() {
        let root = temp("saves-migration");
        let data = root.join("data");
        let shared = root.join("saves").join(saves::title_id());
        let marker = root.join("saves").join(NATIVE_SAVES_MARKER);
        // A fresh test save is written later but holds less than real progress.
        let old = data.join("git-old").join(saves::title_id());
        let progress = "progress ".repeat(20);
        write_save(&old, &progress);
        std::thread::sleep(std::time::Duration::from_millis(20));
        let newest = data.join("git-new").join(saves::title_id());
        write_save(&newest, "new save");
        let name_for = |save_slug: &str| {
            (save_slug == "git-old").then(|| "Old card".to_string())
        };

        let line = migrate_native_saves(&data, &shared, &marker, &name_for)
            .unwrap()
            .expect("a save is copied");
        assert!(line.contains("Old card"), "{line}");
        assert_eq!(std::fs::read_to_string(shared.join("slot.bin")).unwrap(), progress);
        assert!(marker.is_file());
        // Copy only: both card saves are still there.
        assert_eq!(std::fs::read_to_string(old.join("slot.bin")).unwrap(), progress);
        assert_eq!(std::fs::read_to_string(newest.join("slot.bin")).unwrap(), "new save");

        // A later, larger save does not replace the one the marker chose.
        std::thread::sleep(std::time::Duration::from_millis(20));
        let later = data.join("git-later").join(saves::title_id());
        write_save(&later, &"later progress ".repeat(40));
        assert!(migrate_native_saves(&data, &shared, &marker, &name_for)
            .unwrap()
            .is_none());
        assert_eq!(std::fs::read_to_string(shared.join("slot.bin")).unwrap(), progress);

        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn equally_large_saves_go_to_the_newest_file() {
        let root = temp("saves-migration-tie");
        let data = root.join("data");
        let shared = root.join("saves").join(saves::title_id());
        let marker = root.join("saves").join(NATIVE_SAVES_MARKER);
        let older = data.join("git-old").join(saves::title_id());
        write_save(&older, "old save!");
        std::thread::sleep(std::time::Duration::from_millis(20));
        let newer = data.join("git-new").join(saves::title_id());
        write_save(&newer, "new save!");

        let line = migrate_native_saves(&data, &shared, &marker, &|_| None)
            .unwrap()
            .expect("a save is copied");
        assert!(line.contains("git-new"), "{line}");
        assert_eq!(std::fs::read_to_string(shared.join("slot.bin")).unwrap(), "new save!");

        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn restoring_an_old_card_save_backs_up_the_shared_one_first() {
        let root = temp("saves-restore");
        let shared = root.join("saves").join(saves::title_id());
        let previous = root.join("saves").join("previous");
        let source = root.join("data").join("git-old").join(saves::title_id());
        write_save(&shared, "current");
        write_save(&source, "old");

        let backup = saves::restore(&shared, &previous, &source)
            .unwrap()
            .expect("the shared save is backed up");
        assert_eq!(std::fs::read_to_string(shared.join("slot.bin")).unwrap(), "old");
        assert_eq!(std::fs::read_to_string(backup.join("slot.bin")).unwrap(), "current");
        assert_eq!(std::fs::read_to_string(source.join("slot.bin")).unwrap(), "old");

        std::fs::remove_dir_all(root).unwrap();
    }
}
