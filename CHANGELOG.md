# Changelog

The release notes for each tag are taken from the section for that version.

## Unreleased

### Added

- **Public and Testing:** Keep an installed GitHub baseline and create an independent Testing checkout with the same starting executable. Link a GitHub branch to publish selected changes from Testing and reverse individual published changes from Public.
- **Build and playtest history:** Overview records build and run results and checks the executable fingerprint before associating a playtest with a build.
- **Library categories:** Organize builds into editable categories and pin a copy for later comparison.

### Fixed
- **Settings responsiveness:** Scan disk usage on demand in the background.
- **Fix and verify after a rebuild:** when the build finishes but its program is missing, the launcher says where it expected it and suggests checking antivirus, instead of telling you to press Install.
- **Linux builds of Windows-only games:** a build that fails because the project uses Windows-only libraries now says so in the log, instead of only showing the compiler's error.

## 1.2.1

### Fixed
- **Linux AppImage:** the window no longer stays white or black on some distributions (CachyOS, Fedora and others). The AppImage now uses the system's WebKitGTK, as the .deb does, instead of bundling a copy that its helper processes could not match (#55, #60, #62).
- **Windows builds:** with Visual Studio installed, a build no longer fails with "linker `link.exe` not found". The launcher gives cargo the Visual Studio developer environment (#61).

## 1.2.0

### New
- **macOS:** the launcher runs natively on Apple silicon and Intel, as one universal app with a `.dmg` on each release. It finds the tools when started from Finder, installs Xcode Command Line Tools, Git (with Homebrew) and Rust, keeps its folders in Application Support, has the standard app menu (Cmd+C, Cmd+V, Cmd+Q), clears the quarantine flag on unpacked builds and offers Fix and verify when Gatekeeper still blocks one, and updates itself by replacing the whole app. See [docs/MACOS.md](docs/MACOS.md).
- **One place for what differs between systems:** opening links and folders, stopping programs, free space, finding the game on other drives and volumes, and the build tools now live in `src-tauri/src/platform/`, with Linux's code beside Windows' and macOS's.
- The agent tool (`pnpm agent`) finds the launcher's settings and builds on macOS and Linux.
- **Storage folders:** Settings can put the shader cache in another folder, and keep one saves folder shared by every build. Saves moved out of a build are kept under `deleted-saves`, never deleted.
- **Windows builds on a Mac, through Metal:** Settings › Windows builds on this Mac picks a compatibility runner, CrossOver (a bottle) or a Wine build such as Apple's Game Porting Toolkit (a prefix folder). Play, the shader warm-up and Stop then go through it, and its D3DMetal turns the builds' DirectX 12 into Metal. **DLSS through MetalFX** lets a game's DLSS upscaling run on Apple's MetalFX (CrossOver's per-bottle DLSS setting), with NVIDIA's Streamline files from the player's own folder. Frame generation stays off. See [docs/MACOS.md](docs/MACOS.md#windows-builds-and-metal).

### Thanks
- **@yasserxb**: the French translation.
- **@Dolo22**: the macOS port (Dolo22/vilauncher-for-MAC-OS).
- **@Sym3d**: the storage folders, the F1 menu switches that are left to the menu, and building a source ZIP whose only script is a git hook (Sym3d/vilauncher).

## 1.1.0

### New
- **Controller keys (keyboard as controller):** the 24 controls VIctory reads from the keyboard can each get another key, set in Settings. Off by default. A low-level keyboard hook sends the layer's own key only while `victory.exe` is in front. Windows only.
- **Add-ons:** optional features for forks, described by a JSON manifest. The memory stack ships as the first one. Turning one on puts its patches on a `vilauncher/<id>` branch of the project, and turning it off restores the branch and the player's own settings.
- **Linux downloads:** AppImage and .deb are attached to each release, and the launcher runs natively on Linux.
- **Clearer messages:** a repo with no Rust source says so; a game file that is not a Windows program is caught before Play; an unhandled game exception points at the extra switches; shader model 6.6 refusals point at the Agility SDK.

### Fixed
- Install and update fetch a project's git submodules (AnyXboxX's `third_party/tombox`).
- Winget's "already installed" result no longer stops the tool install, and a failed winget step is retried once after a source reset. A manual install page is named when it still fails.
- Listed projects whose programs are not called `victory` (AnyXboxX) install by workspace instead of `cargo build -p victory`.
- The shader cache is no longer deleted after every run (a benign log line was read as a failure).
- Agility SDK files are accepted when the project names both the package hash and the file hash.
- The default output resolution is kept when saved.
- On Linux, the AppImage's own libraries no longer leak into git and cargo, and the CPU and GPU are detected.
- The updater and the Source link point at `dazacode/vilauncher` again.

### Thanks
- **@karrot0**: running the launcher on Linux (#9).
- **@Louisreed**: the Agility hash fix (#11) and the shader cache fix (#15).
- **@arno721**: Traditional and Simplified Chinese (#18), and the updater link fix (#27).
- **@TheInfamous404**: the saved default output resolution (#18).
- **Estevan (PalmVI)**: the shout-out, and for sending players our way.
- **Reports and debugging:** @Enrico-Signore (Linux support, #1), @VertofChest (the Agility export check, #3), @berat-c (AnyXboxX submodules, #5), @106399353 and @pthrdc0re (winget, #6 and #8), @Anxwiety (the Agility hash, #12), @miaohaixiang1-netizen (listing request, #7), @WolfIsTough (AnyXboxX install, #22), and @MujoraCS (the malformed-image report).

### Known limits
- The games are still Windows-only; the Linux build runs the launcher.
- Controller keys need a real game session to confirm; the translation logic is tested, the live hook is not yet.
- Add-ons only apply where the patches fit the project's code; otherwise the launcher says so and changes nothing.
