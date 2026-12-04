# Sublaunch

[Build status](https://github.com/sub-north/Sublaunch/actions/workflows/build.yml) · [Releases](https://github.com/sub-north/Sublaunch/releases) · [GPL-3.0-or-later](LICENSE)

Sublaunch is a launcher and development workbench for community game projects on Windows, macOS, and Linux. Add a Git checkout, a local source folder, or a prebuilt ZIP. Projects that need game files use a copy you supply. See the [legal notice](LEGAL.md).

![Sublaunch Home showing the selected build, Play, Library, Import, Settings and Profiles](assets/screenshots/home.png)

## What this branch adds

- **Play and Profiles.** Home shows the selected project and build number. Pick a saved launch profile, then press Play. On Windows, Sublaunch follows the game process across runner restarts and offers Force stop if a normal close stalls.
- **Library.** Search your builds, open a project card and switch between Overview, Graphics, Launch options, Notes, Activity and Saves. Overview records build and playtest history.
- **Local warm-up.** A compatible runner can prepare shaders and GPU pipelines before Play. Sublaunch displays the runner’s progress and can pass it the path to a table supplied by the player.
- **Settings.** Manage storage, controllers, graphics and Git providers from Home. Screenshot mode hides personal details when sharing the interface.

![Sublaunch Settings showing appearance, language and screenshot mode](assets/screenshots/settings.png)

Both screenshots show this branch running with browser demo data.

**Fresh installs.** Supply your own project and any local inputs it requires. For a runner that supports pipeline recording, add `VICTORY_PIPELINE_BOOK=1` to the project’s launch switches and play. The runner records shaders as it encounters pipelines, so cache coverage depends on what you play. The standalone catalogue generator below reproduces the verified archive batch before first play. The launcher source download excludes game assets, captured shaders, pipeline catalogues, BCPack table data and the Build 6 runner executable.

For an installed native Play profile with a compatible runner, Play checks the project's pipeline cache, generates the verified catalogue from the selected game folder when needed, and waits for warm-up. Home shows progress and offers Stop. A failed or cancelled preparation stops the launch. The launcher does this in Rust using the local archive.

### Generate the verified catalogue locally

Use Python 3.8 or later with the `blake3` package and a local copy of the helper sources. The helper directory must contain `shader_carve.py`, `shader_library.py`, `shader_carve_accel.py`, `replace_retry.py`, `report_paths.py`, and `fspx_unpack.py`.

```text
python scripts/build-verified-catalogue.py path/to/shaders.rpf path/to/new-output --tools path/to/helper-sources
```

Use a new output directory. The script reads the archive and writes `cache/pipelines/known-pipelines.bin`, `cache/pipelines/known-shaders.bin`, and `catalogue.csv`. It is specific to the tested archive layout and batch of 23,957 recipes and 14,927 shaders. Loading the generated files in a compatible runner and compiling pipelines are still awaiting verification.

## Public and Testing

- **Public** holds the GitHub baseline. Open the installed Public card’s **…** menu and choose **Start Testing**. Sublaunch copies its exact installed executable and creates an independent checkout at the installed commit.
- **Testing** is where you edit, commit, build, and playtest. Overview records builds and runs automatically. Compare the expected executable path and SHA-256 with the executable that actually ran before accepting playtest results.
- To publish from Testing, link the destination repository and branch in **Settings → Git Providers**. GitHub authentication uses your Git credential helper. Review the selected change before choosing **Publish**. From the Public feed, **Remove from Public** reverses a selected published change and keeps its history visible.
- **Copy build** can park a pinned executable in a separate category for comparison. The editable Testing checkout comes from **Start Testing**.

## Where it came from

Sublaunch builds on [VILauncher](https://github.com/dazacode/vilauncher) by the VIPortLive team, which began as a fork of [Mandyhub](https://github.com/TheGameOnAddict/mandyhub-sinkfinger) by Zettrox. It adds a personal library, separate Public and Testing builds, and build and playtest history.

- Its project library is not limited to VIctory builds. Any Rust project with a Git URL, any prebuilt ZIP, and any build already on your PC can be added and managed the same way.
- It checks a project's own notes and reports for known problems, and can fix and verify many of them (see [Features](#features)).
- It has a one-level rollback for updates, a disk-space manager, a problem-report button that opens a GitHub issue, and an optional AI-agent interface for developers.

## License and third-party projects

**You can fork it, and we want you to.** The code is GPL-3.0-or-later. You may use, study, change and redistribute it, including as a base for your own launcher or to contribute back. The license requires that any copy or modified version you distribute:

- stays under GPL-3.0-or-later and comes with its source code,
- keeps the copyright and license notices and credits Mandyhub and VILauncher's authors,
- marks clearly what you changed.

**You can't take it closed-source.** A modified version you distribute must be released under the same license. That is the rule the GPL sets, not a courtesy we are asking for.

**Third-party projects.** Read the source and release notes for projects you choose to run.

**Rockstar and GTA.** Supply game files from your own copy. Rockstar Games and Take-Two Interactive have no affiliation with this project. Their names and marks belong to them.

## What's new

See the [changelog](CHANGELOG.md) for source changes and [Sublaunch releases](https://github.com/sub-north/Sublaunch/releases) for available downloads.

## Download

Check [Sublaunch releases](https://github.com/sub-north/Sublaunch/releases) for these packages, or [build from source](#build-from-source):

- **Windows:** `VILauncher.exe` (portable) or the installer.
- **macOS:** the universal `.dmg` for Apple silicon and Intel. Drag the app to Applications. See [macOS notes](docs/MACOS.md) for Gatekeeper and download verification.
- **Linux:** the AppImage or the `.deb`.

On Windows and macOS the launcher checks for its own updates at start and replaces itself (the portable exe, or the whole app on macOS) after verifying the download's SHA-256 digest. On Linux, update from Releases.

Prebuilt builds in the list are Windows programs. On macOS and Linux you can install them, but running one needs a compatibility runner; Rust projects build and run natively.

### Antivirus flags

A signed release verifies with `Get-AuthenticodeSignature` (signer: VIPortLive team) and a SHA-256 digest on the release page; while a release is unsigned, compare its SHA-256 instead. Machine-learning engines such as Trapmine still flag fresh builds now and then. Why, and how to report it: [docs/FALSE-POSITIVES.md](docs/FALSE-POSITIVES.md).

### Linux

The launcher runs natively on Linux. Use the **AppImage** (`VILauncher_<version>_amd64.AppImage`) or the **.deb** from the same release page:

```sh
chmod +x VILauncher_*_amd64.AppImage
./VILauncher_*_amd64.AppImage
```

- The `VILauncher.exe` file is the Windows build. Under Proton it needs Microsoft's WebView2 runtime, which Proton does not provide. Install it into the Proton prefix you run it in, with Protontricks (`protontricks <appid> webview2`) or Winetricks (`WINEPREFIX=<prefix> winetricks webview2`). Prefer the AppImage or .deb.
- If the window stays white, the launcher turns off WebKit's DMA-BUF renderer at startup. To try the other setting, start it with `WEBKIT_DISABLE_DMABUF_RENDERER=0`.
- The games are Windows programs. The launcher can build and start them on Linux, but whether a particular game runs depends on the game and on Proton.

## Features

- **Library.** Projects from VIPortLive, your own Git repos, and prebuilt ZIPs. Each shows its reported frame rate, the graphics cards it was made for, and whether it is verified. Projects VIPortLive has taken down are hidden by default; you can show them, and they open VIPortLive's page. A copy you already installed stays listed and can still be played; its repo is not checked for updates.
- **Fit warnings.** The launcher reads your graphics card, memory and processor, and compares them with what each build's author reported. A build that doesn't fit shows a warning; this is usage the author saw, not a minimum. You can set your own RAM and video memory under *Advanced: by PC spec*. There is no "recommended" list: these projects are too new for their reports to rank them.
- **Filter and sort.** Sort by name, frame rate, stars or recent commits; filter by tier and graphics card.
- **Tool setup.** Finds Git, Rust and the build tools Rust links with, and installs missing ones: with winget on Windows (the C++ build tools), with Apple's installer and rustup on macOS (Xcode Command Line Tools). The system asks for permission.
- **Install, update, play.** Downloaded and built once, then kept. Updates save any uncommitted edits as a patch file, keep the previous build for one-step rollback, and show a warning first.
- **Known-problem fixes.** Before Play, and from the Activity tab, the launcher checks the project's own notes and build for known problems and fixes what it can. Agility SDK files are fetched from Microsoft's NuGet package and checked against pinned SHA-256 hashes; missing files are searched for; tools are installed; caches are cleared; graphics settings are lowered after out-of-memory or lost-device crashes. Every result is read back.
- **Report a problem.** After a failed job, one click opens a GitHub issue with the log filled in. Names and folders are removed first. Nothing is sent until you press Submit on GitHub.
- **Storage.** Choose **Scan disk usage** in Settings to see space used by sources, builds, previous builds, shader caches, and saves. The scan runs in the background.
- **Saves.** Continue a save, start fresh, copy from another build, or start from a named checkpoint. Import or export save ZIPs.
- **Launch presets and graphics.** Named argument and environment presets per project, and per-project graphics overrides.
- **Shader warm-up.** Builds the shader cache before the first launch where a project supports it.
- **Activity log.** Full Git and Cargo output, copyable and exportable. Each job's log is also kept on disk.
- **AI-agent access (off by default).** Lets an AI agent read logs and, after you confirm, apply a patch and run the project's build. See [Agent tools](#agent-tools).
- **Screenshot mode.** Hides names, paths, notes and logs for sharing pictures.
- **Languages.** English, French, 繁體中文 and 简体中文: the system's language by default, or your choice under *Settings → Appearance → Language*. Project names and notes, and build logs, stay as written. See [docs/I18N.md](docs/I18N.md) to add or improve a language.

## Requirements

- Windows 10 or 11, 64-bit, with WebView2 (it ships with Windows; the installer fetches it if missing)
- or macOS 13 or later, Apple silicon or Intel
- or a 64-bit Linux desktop with WebKitGTK 4.1
- Your own copy of any game a project needs
- To build Rust projects: Git, Rust and the build tools: the C++ build tools on Windows, Xcode Command Line Tools on macOS, a C compiler on Linux (VILauncher can install them on Windows and macOS)

## Data folders

| Path | Holds |
| --- | --- |
| `%LOCALAPPDATA%\Sublaunch` (Windows), `~/Library/Application Support/Sublaunch` (macOS), `~/.local/share/Sublaunch` (Linux) | Repos, builds, shader caches, saves and profiles (`data`), previous builds, patches, logs. The install folder can be changed in Settings. |
| `%APPDATA%\Sublaunch\settings.json` (Windows); `settings.json` in the folder above on macOS and Linux | Settings |

Saves live in `data` and are never touched by an update, a rollback or a cache clear.

## Build from source

Needs Node.js 22, pnpm 10 and Rust stable. The UI also runs in a plain browser with a mock backend during development.

```powershell
pnpm install
pnpm tauri dev     # run with hot reload
pnpm tauri build   # build distributable bundles
```

For a standalone Windows release executable with the UI bundled inside:

```powershell
pnpm build
cargo build --release --manifest-path src-tauri/Cargo.toml --locked --features tauri/custom-protocol
```

Output:

- Windows: `src-tauri\target\release\VILauncher.exe`. The bundler writes the installer under `src-tauri\target\release\bundle\nsis\`.
- macOS: the app and disk image in the bundler’s `macos/` and `dmg/` folders. See [building on a Mac](docs/MACOS.md#building-on-a-mac).
- Linux: `src-tauri/target/release/bundle/appimage/` and `bundle/deb/`

### Check the build like CI

```powershell
pnpm ci:check                                  # install, typecheck, translations, vite build, cargo test
node scripts/ci.mjs --only typecheck,test      # run a subset
node scripts/ci.mjs --tauri --keep-going       # also build the installer, run every step
node scripts/ci.mjs --json                     # also write .ci/last-run.json
```

Each step prints PASS or FAIL with its timing; a failing step shows the last 40 lines of its output. The exit code is 0 only when every step that ran passed. CI runs the same checks on every push and pull request; a `v*` tag publishes a release.

## Agent tools

`scripts/vilauncher-agent.mjs` (run with `pnpm agent <command>`) lets an AI agent look at the launcher's projects and builds, read the logs, run the launcher's own Fix and verify, and turn an agent's fix into a patch you review first. Read-only commands always work. Anything that changes files needs the **AI agent access** setting turned on in the launcher, and `--yes` on the command. Run `pnpm agent help` for the list and the safety rules.

Work in the Testing checkout and record the commit, executable, and result in a short handoff. Sublaunch records builds and playtests started through the app. Add any agent-written summary to the Testing feed in the app.

Optional: the REA MCP server (`npx rea-agents@6.10.1 mcp`, MIT, from [morluto/rea](https://github.com/morluto/rea)) gives an agent reverse-engineering tools. Its native analysis needs Hopper, Ghidra, IDA or Kuna installed by you. Only point it at builds you are allowed to analyse. VILauncher does not bundle REA.

## Contributing

Contributions are welcome. Read [CONTRIBUTING.md](CONTRIBUTING.md) before you open a pull request. In short: open an issue for anything large, run `pnpm ci:check`, and keep the change focused.

Use [Sublaunch issues](https://github.com/sub-north/Sublaunch/issues) for launcher problems and contact the project’s authors about its game or code.

## Project layout

| Path | Contents |
| --- | --- |
| `src/` | React UI (TypeScript, Tailwind CSS) |
| `src/dev/mock.ts` | Mock backend for the browser |
| `src-tauri/` | Rust launcher (Tauri 2): project list, Git and Cargo jobs, saves, presets, updates, diagnostics |
| `src-tauri/src/brand.rs` | Names, links, folders and project list sources |
| `src-tauri/src/platform/` | What differs between Windows, macOS and Linux |
| `scripts/` | CI checks (`ci.mjs`) and the agent tool (`vilauncher-agent.mjs`) |

## Legal notice

Sublaunch is a project manager. Supply your own copy of any game a project requires. You are responsible for what you install, build, and run and for having the right to use the files you supply. The software comes with no warranty.

The full text is in [LEGAL.md](LEGAL.md). The app shows it on first start and asks you to agree before the library opens.

## Credits

- Forked from [Mandyhub](https://github.com/TheGameOnAddict/mandyhub-sinkfinger) by Zettrox, and the Mandyhub contributors
- Launcher redesign by ellion369
- macOS port by Dolo22
- Linux support by karrot0
- Save picker, checkpoints, presets and build tracking by TheGameOnAddict
- VIctory by Marvisak and contributors
- Project list and tracker from PortWatch, via VIPortLive
- Fonts: Inter and Schibsted Grotesk (SIL Open Font License), Yellowtail (Apache License 2.0), via Fontsource

## License

GPL-3.0-or-later. See [LICENSE](LICENSE). Third-party components keep their own licenses.


### Checking dependency licenses

After installing the locked frontend dependencies, run `python3 scripts/check-licenses.py` with pnpm and Cargo on your path. It checks the launcher’s license declarations and lists the licenses declared by installed production frontend packages and the locked Rust dependency graph across platforms. Missing declarations require review.

The bundled fonts carry their own terms. Lucide’s license file also includes the MIT notice for icons derived from Feather. For binary distribution, review the components included in each installer and retain their applicable license texts and notices. The metadata check covers the launcher source workflow. Third-party runners and player-supplied files require their own permissions.
