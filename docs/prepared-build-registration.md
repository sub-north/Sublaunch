# Register a prepared build in personal Sublaunch

Use PowerShell 7 from the Sublaunch repository. The command only registers a prepared
local runtime. It never downloads or executes the runtime, starts a game, runs
shader warm-up, or edits original installation files.

```powershell
./scripts/Register-SublaunchBuild.ps1 -PrintLayout -Id 'my-build' -LaunchMode native-play
```

Stage your own runtime executable and its sidecar files in the reported `run`
folder. For native Play, optionally stage copied saves in `data`, a copied cache
in `cache`, and native runtime settings in `localAppData`. Use separate copies,
not symlinks. Verify the runtime supports your profile and obtain its checksum
with `Get-FileHash -Algorithm SHA256`.

Prepare an explicit JSON manifest. Example, using placeholders for the values
returned above:

```json
{
  "id": "my-build",
  "name": "My local build",
  "launchMode": "native-play",
  "runtimePath": "C:\\absolute\\Sublaunch\\repos\\git-layout-from-PrintLayout\\run\\victory.exe",
  "sha256": "<64 hex characters from Get-FileHash>",
  "playArgs": ["--res", "ultrawide", "--dlss", "quality", "--framegen", "2"],
  "summary": "Local, isolated build."
}
```

`native-play` retains the explicitly supplied CLI instead of adding graphics
flags inherited from other cards. The launcher can still run one built-in
warm-up before Play. `run` uses the original launcher path; omit `playArgs`.

```powershell
./scripts/Register-SublaunchBuild.ps1 -ManifestFile .\my-build.json -DryRun
# Close personal Sublaunch before applying. Leave original VILauncher alone.
./scripts/Register-SublaunchBuild.ps1 -ManifestFile .\my-build.json -Select
```

Open Sublaunch, pick the card, and press **Play**. The same ID and mode update
their own card, and re-running identical input is a no-op. The command writes a
backup the first time it changes settings and prints its path. Keep manifests
with machine-specific paths out of Git. A validation or activation error
leaves existing settings as-is.
