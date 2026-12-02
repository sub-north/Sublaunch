#requires -Version 7.0
[CmdletBinding(DefaultParameterSetName='Register')]
param(
    [Parameter(Mandatory,ParameterSetName='Register')][string]$ManifestFile,
    [Parameter(ParameterSetName='Register')][switch]$DryRun,
    [Parameter(ParameterSetName='Register')][switch]$Select,
    [Parameter(Mandatory,ParameterSetName='Layout')][switch]$PrintLayout,
    [Parameter(Mandatory,ParameterSetName='Layout')][string]$Id,
    [Parameter(ParameterSetName='Layout')][ValidateSet('native-play','native-build','run')][string]$LaunchMode = 'native-play',
    [string]$WorkspaceRoot = (Join-Path $HOME 'AppData\Local\Sublaunch'),
    [Parameter(ParameterSetName='Register')][string]$SettingsPath = (Join-Path $HOME 'AppData\Roaming\Sublaunch\settings.json')
)
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

function Get-Layout([string]$BuildId,[string]$Mode) {
    if ($BuildId -cnotmatch '^[a-z0-9][a-z0-9-]{0,62}$') { throw 'id must be 1–63 lowercase letters, numbers or dashes.' }
    if ($Mode -cnotin @('native-play','native-build','run')) { throw 'launchMode must be native-play, native-build or run.' }
    $key = if ($Mode -eq 'native-play' -and $BuildId -eq 'srt-a936706') { 'local://srt-a936706' }
           elseif ($Mode -eq 'native-play') { "local://native-play/$BuildId" }
           elseif ($Mode -eq 'native-build') { "local://build-feed/$BuildId" }
           else { "local://run/$BuildId" }
    $hex = [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData([Text.Encoding]::UTF8.GetBytes($key)))
    $slug = 'git-' + $hex.Substring(0,32).ToLowerInvariant()
    $workspace = [IO.Path]::GetFullPath($WorkspaceRoot)
    if ((Split-Path -Leaf $workspace) -ne 'Sublaunch') { throw 'Workspace root must be a dedicated Sublaunch folder.' }
    $data = Join-Path $workspace "data\$slug"
    [ordered]@{
        repo = $key
        run = if ($Mode -eq 'native-build') { Join-Path $workspace "target\$slug\release" } else { Join-Path $workspace "repos\$slug\run" }
        checkout = if ($Mode -eq 'native-build') { Join-Path $workspace "repos\$slug" } else { $null }
        feed = if ($Mode -eq 'native-build') { Join-Path $HOME "AppData\Local\Sublaunch\feeds\$BuildId.git" } else { $null }
        data = $data
        cache = Join-Path $workspace "cache\$slug"
        localAppData = Join-Path $data 'localappdata'
    }
}

function Assert-Unlinked([string]$Path,[string]$Root) {
    # Lexically constrained paths alone do not protect against junctions.
    $p = [IO.Path]::GetFullPath($Path)
    $base = [IO.Path]::GetFullPath($Root)
    if ($p -ne $base -and !$p.StartsWith($base + [IO.Path]::DirectorySeparatorChar,[StringComparison]::OrdinalIgnoreCase)) {
        throw "Path is outside the expected directory: $p"
    }
    while ($p) {
        if (Test-Path -LiteralPath $p) {
            $item = Get-Item -LiteralPath $p -Force
            if ($item.Attributes -band [IO.FileAttributes]::ReparsePoint) {
                throw "Linked path is not accepted: $p"
            }
        }
        $parent = [IO.Path]::GetDirectoryName($p)
        if (!$parent -or $parent -eq $p) { break }
        $p = $parent
    }
}

function Get-PlayArgs($Manifest) {
    $a = @()
    if ($Manifest.Contains('playArgs')) {
        if ($Manifest['playArgs'] -isnot [System.Collections.IList]) { throw 'playArgs must be a JSON array.' }
        $a = @($Manifest['playArgs'])
    }
    if ($Manifest['launchMode'] -eq 'run') {
        if ($a.Count) { throw 'run mode uses the standard launcher defaults; remove playArgs.' }
        return
    }
    if (!$a.Count -or $a.Count -gt 256) { throw 'native-play requires 1–256 explicit argument tokens.' }
    for ($i=0; $i -lt $a.Count; $i++) {
        $flag = $a[$i]
        if ($flag -isnot [string]) { throw 'playArgs tokens must be strings.' }
        if ($flag -cin @('--series-s','--no-framegen-ready')) { continue }
        if (++$i -ge $a.Count) { throw "Missing value for $flag" }
        $v = $a[$i]
        if ($v -isnot [string]) { throw 'playArgs values must be strings.' }
        switch -CaseSensitive ($flag) {
            '--res' { if ($v -cnotin @('1440','1080to1440','4k','wide','ultrawide')) { throw "Unsupported resolution: $v" } }
            '--dlss' { if ($v -cnotin @('off','quality','balanced','performance','ultra-performance','dlaa')) { throw "Unsupported DLSS mode: $v" } }
            '--framegen' { if ($v -cnotmatch '^[2-6]$') { throw 'Frame generation must be a number from 2 to 6.' } }
            '--fps' { if ($v -cnotmatch '^[1-9][0-9]{0,3}$') { throw 'FPS must be a positive integer below 10000.' } }
            { $_ -cin @('--set','--default') } {
                if ($v -cnotmatch '^(VICTORY_[A-Z0-9_]+)=[A-Za-z0-9_,.+:-]*$') { throw "Invalid explicit VICTORY switch: $v" }
                $key = $Matches[1]
                if ($key -cmatch '_(DIR|FILE|HOME|PATH|EXE|ARGS|PLAY|LOG|URL|SOURCE|DEST)(_|$)' -or $key -ceq 'VICTORY_GAME') {
                    throw "Path and command switches are not allowed: $key"
                }
            }
            default { throw "Unsupported native Play option: $flag" }
        }
    }
    $a
}

function Assert-LauncherClosed {
    $exe = Join-Path (Split-Path -Parent $PSScriptRoot) 'src-tauri\target\release\VILauncher.exe'
    if (Get-Process -Name VILauncher,Sublaunch -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq $exe -or $_.MainWindowTitle -eq 'Sublaunch' }) {
        throw 'Close personal Sublaunch before writing its settings; leave original VILauncher alone.'
    }
    if (Test-Path -LiteralPath $exe -PathType Leaf) {
        try {
            $lock = [IO.File]::Open($exe,[IO.FileMode]::Open,[IO.FileAccess]::Write,[IO.FileShare]::ReadWrite -bor [IO.FileShare]::Delete)
            $lock.Dispose()
        } catch {
            throw 'Could not confirm the Sublaunch executable is unlocked. Close personal Sublaunch and retry.'
        }
    }
}

if ($PrintLayout) { Get-Layout $Id $LaunchMode | ConvertTo-Json -Depth 6; return }

$m = Get-Content -LiteralPath $ManifestFile -Raw | ConvertFrom-Json -AsHashtable
if ($m -isnot [System.Collections.IDictionary]) { throw 'Manifest must be a JSON object.' }
$allowed = @('id','name','launchMode','runtimePath','sha256','playArgs','summary','sourceCommit')
foreach ($key in $m.Keys) { if ($key -cnotin $allowed) { throw "Unknown manifest field: $key" } }
foreach ($key in @('id','name','launchMode','runtimePath','sha256')) {
    if (!$m.Contains($key) -or $m[$key] -isnot [string] -or [string]::IsNullOrWhiteSpace($m[$key])) {
        throw "Missing or invalid manifest field: $key"
    }
}
if ($m.name.Length -gt 120 -or $m.name -match '[\r\n\x00]') { throw 'name must be a single line, up to 120 characters.' }
if ($m.Contains('summary') -and ($m.summary -isnot [string] -or $m.summary.Length -gt 600)) { throw 'summary must be a string up to 600 characters.' }
if ($m.sha256 -notmatch '^[0-9a-fA-F]{64}$') { throw 'sha256 must be a 64-character SHA256 digest.' }
$layout = Get-Layout $m.id $m.launchMode
$native = @((Get-PlayArgs $m)) -join ' '
if (![IO.Path]::IsPathFullyQualified($m.runtimePath)) { throw 'runtimePath must be an absolute path.' }
$runtime = [IO.Path]::GetFullPath($m.runtimePath)
Assert-Unlinked $runtime $layout.run
if ([IO.Path]::GetDirectoryName($runtime) -ne $layout.run -or [IO.Path]::GetExtension($runtime) -ne '.exe') {
    throw 'runtimePath must be a Windows EXE directly under the build run folder. Use -PrintLayout first.'
}
Assert-Unlinked $layout.data $WorkspaceRoot
Assert-Unlinked $layout.cache $WorkspaceRoot
Assert-Unlinked $layout.localAppData $WorkspaceRoot
$fs = [IO.File]::OpenRead($runtime)
try {
    if ($fs.ReadByte() -ne 0x4d -or $fs.ReadByte() -ne 0x5a) { throw 'runtimePath must be a Windows PE executable.' }
    $fs.Position = 0x3c
    $r = [IO.BinaryReader]::new($fs)
    $offset = $r.ReadInt32()
    if ($offset -lt 0x40 -or $offset -gt ($fs.Length - 4)) { throw 'Invalid Windows PE header offset.' }
    $fs.Position = $offset
    if ($r.ReadUInt32() -ne 0x00004550) { throw 'Invalid Windows PE signature.' }
} finally { $fs.Dispose() }
if ((Get-FileHash -LiteralPath $runtime).Hash -ne $m.sha256) { throw 'Runtime SHA256 does not match the manifest.' }
$managed = $m.launchMode -ceq 'native-build'
if ($managed) {
    if (!$m.Contains('sourceCommit') -or $m.sourceCommit -cnotmatch '^[0-9a-f]{40}$') { throw 'native-build requires a full sourceCommit.' }
    Assert-Unlinked $layout.checkout $WorkspaceRoot
    Assert-Unlinked $layout.feed (Split-Path -Parent $layout.feed)
    $head = & git -C $layout.checkout rev-parse HEAD
    if ($LASTEXITCODE -or $head -cne $m.sourceCommit) { throw 'Managed checkout does not match the staged runtime commit.' }
    $origin = & git -C $layout.checkout remote get-url origin
    if ($LASTEXITCODE -or $origin -notmatch '^[A-Za-z]:[/\\]' -or
        [IO.Path]::GetFullPath($origin) -ine [IO.Path]::GetFullPath($layout.feed)) {
        throw 'Managed checkout must use its own local ready feed.'
    }
    $ready = & git --git-dir $layout.feed rev-parse refs/heads/ready
    if ($LASTEXITCODE -or $ready -cne $m.sourceCommit) { throw 'The ready feed does not match the first staged runtime commit.' }
    $stamp = Join-Path (Split-Path -Parent $layout.run) 'built-from.txt'
    Assert-Unlinked $stamp $WorkspaceRoot
    if (!(Test-Path -LiteralPath $stamp -PathType Leaf) -or ([IO.File]::ReadAllText($stamp).Trim() -cne $m.sourceCommit)) {
        throw 'The built-from stamp does not match the staged runtime.'
    }
} elseif ($m.Contains('sourceCommit')) { throw 'sourceCommit is only for native-build.' }

$cfg = [IO.Path]::GetFullPath($SettingsPath)
$cfgDir = Split-Path -Parent $cfg
if ((Split-Path -Leaf $cfgDir) -ne 'Sublaunch' -or (Split-Path -Leaf $cfg) -ne 'settings.json') {
    throw 'Settings path must be Sublaunch\settings.json, never a different launcher.'
}
Assert-Unlinked $cfg $cfgDir
$bytes = [IO.File]::ReadAllBytes($cfg)
$old = [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($bytes))
$settings = [Text.Encoding]::UTF8.GetString($bytes).TrimStart([char]0xfeff) | ConvertFrom-Json -AsHashtable
if ($settings -isnot [System.Collections.IDictionary]) { throw 'Invalid Sublaunch settings file.' }
if ($settings.Contains('install_dir') -and $settings['install_dir'] -and [IO.Path]::GetFullPath($settings['install_dir']) -ne [IO.Path]::GetFullPath($WorkspaceRoot)) {
    throw 'WorkspaceRoot does not match the install folder set in Sublaunch.'
}
$before = $settings | ConvertTo-Json -Depth 100 -Compress
$custom = @()
if ($settings.Contains('custom')) { $custom = @($settings['custom']) }
$repo = $layout.repo
$rows = @($custom | Where-Object { $_['repo'] -eq $repo })
if ($rows.Count -gt 1) { throw 'Existing duplicate local build ID; no changes made.' }
if ($rows.Count) { $row = $rows[0] } else {
    $row = [ordered]@{ repo=$repo; branch=$null; gpu=@(); fps=$null; render=$null; verified=$false; highlights=@(); blockers=@() }
    $custom = @($row) + $custom
}
$row['name'] = $m.name
if ($m.Contains('summary')) { $row['summary'] = $m.summary }
elseif (!$row.Contains('summary')) { $row['summary'] = '' }
$row['custom'] = $true
$row['local_exe'] = if ($managed) { $null } else { $runtime }
$row['branch'] = if ($managed) { 'ready' } else { $null }
$row['archive_exe'] = $null
$settings['custom'] = $custom
if (!$settings.Contains('project_launch') -or !$settings['project_launch']) { $settings['project_launch'] = [ordered]@{} }
if (!$settings['project_launch'].Contains($repo)) { $settings['project_launch'][$repo] = [ordered]@{} }
$profile = $settings['project_launch'][$repo]
$profile['args'] = $native
$profile['preset_choice_confirmed'] = $true
if ($m.launchMode -cin @('native-play','native-build')) { $profile['keep_game_settings'] = $true }
if ($Select) { $settings['selected'] = $repo }
$changed = $before -cne ($settings | ConvertTo-Json -Depth 100 -Compress)
$result = [ordered]@{ mode=$m.launchMode; id=$repo; runtime=$runtime; data=$layout.data; cache=$layout.cache; select=[bool]$Select; changed=$changed; dryRun=[bool]$DryRun; backup=$null }
if ($DryRun -or !$changed) { $result | ConvertTo-Json -Depth 5; return }

$defaultCfg = Join-Path $HOME 'AppData\Roaming\Sublaunch\settings.json'
if ($cfg -eq $defaultCfg) { Assert-LauncherClosed }
if ((Get-FileHash -LiteralPath $cfg).Hash -ne $old) { throw 'Settings changed during validation; retry without overwriting.' }
$tag = [guid]::NewGuid().ToString('N')
$tmp = Join-Path $cfgDir "settings.$tag.tmp"
$backup = Join-Path $cfgDir "settings.$tag.backup.json"
[IO.File]::WriteAllText($tmp, ($settings | ConvertTo-Json -Depth 100))
[IO.File]::Replace($tmp,$cfg,$backup)
$result.backup = $backup
$result | ConvertTo-Json -Depth 5
