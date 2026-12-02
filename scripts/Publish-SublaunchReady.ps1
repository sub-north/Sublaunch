#Requires -Version 7.0
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Source,
    [Parameter(Mandatory)][ValidatePattern('^[a-z0-9][a-z0-9-]{0,63}$')][string]$Id,
    [Parameter(Mandatory)][ValidatePattern('^[a-fA-F0-9]{40}$')][string]$Commit,
    [switch]$Initialize,
    [switch]$DryRun,
    [string]$FeedRoot = (Join-Path $HOME 'AppData/Local/Sublaunch/feeds')
)
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$Commit = $Commit.ToLowerInvariant()
$ready = 'refs/heads/ready'
$zero = '0' * 40

function LocalPath([string]$Path) {
    $resolved = [IO.Path]::GetFullPath($Path, (Get-Location).ProviderPath)
    if ($resolved -notmatch '^[A-Za-z]:\\' -or $resolved.Substring(2).Contains(':')) {
        throw "Expected a Windows local-drive path: $Path"
    }
    $drive = [IO.DriveInfo]::new([IO.Path]::GetPathRoot($resolved))
    if ($drive.DriveType -ne [IO.DriveType]::Fixed) { throw "Expected a fixed local drive: $resolved" }
    for ($part = $resolved; $part; $part = [IO.Path]::GetDirectoryName($part)) {
        $item = Get-Item -LiteralPath $part -Force -ErrorAction SilentlyContinue
        if ($item -and (!$item.PSIsContainer -or ($item.Attributes -band [IO.FileAttributes]::ReparsePoint))) {
            throw "Not a plain directory: $part"
        }
    }
    $resolved
}

function Git([string]$At, [string[]]$Command, [int[]]$Allowed = @(0)) {
    $lines = & $gitPath --no-replace-objects -c core.longpaths=true -c core.hooksPath=NUL -c protocol.allow=never -c protocol.file.allow=always -C $At @Command
    $code = $LASTEXITCODE
    if ($code -notin $Allowed) { throw "git $($Command[0]) failed ($code) in $At" }
    [pscustomobject]@{ Code = $code; Text = ($lines -join "`n").Trim() }
}

# Do not permit inherited Git overrides to point writes at some other repository.
if (Get-ChildItem Env:GIT_* | Where-Object Name -Match '^GIT_(DIR|WORK_TREE|COMMON_DIR|INDEX_FILE|OBJECT_DIRECTORY|ALTERNATE_OBJECT_DIRECTORIES|NAMESPACE|REPLACE_REF_BASE|CONFIG.*)$') {
    throw 'Clear inherited Git repository/config overrides before publishing.'
}
$gitPath = (Get-Command git -CommandType Application | Select-Object -First 1).Source
$sourcePath = LocalPath $Source
$root = LocalPath $FeedRoot
if ((Split-Path $root -Leaf) -ne 'feeds' -or (Split-Path (Split-Path $root -Parent) -Leaf) -ne 'Sublaunch') {
    throw 'Feed root must be a local Sublaunch/feeds directory.'
}
$feed = LocalPath (Join-Path $root "$Id.git")
if (!(Test-Path -LiteralPath $sourcePath -PathType Container) -or
    (Git $sourcePath @('rev-parse','--show-toplevel')).Text.Replace('/','\').TrimEnd('\') -ne $sourcePath.TrimEnd('\')) {
    throw 'Source must be the root of a Git working checkout.'
}
if ((Git $sourcePath @('cat-file','-t',$Commit)).Text -ne 'commit') { throw 'The exact object must be a commit.' }
$exists = Test-Path -LiteralPath $feed
$old = $zero
if ($exists) {
    # Reject a working repo, nested discovery, alternate object stores, and symbolic ready refs.
    foreach ($dir in @('objects','refs','refs/heads','objects/info','objects/pack','logs')) {
        $null = LocalPath (Join-Path $feed $dir)
    }
    foreach ($file in @('config','HEAD','packed-refs','refs/heads/ready','objects/info/alternates','objects/info/http-alternates','commondir','logs/refs/heads/ready')) {
        $item = Get-Item -LiteralPath (Join-Path $feed $file) -Force -ErrorAction SilentlyContinue
        if ($item -and (($item.Attributes -band [IO.FileAttributes]::ReparsePoint) -or $item.PSIsContainer)) { throw "Unsafe feed metadata: $file" }
    }
    foreach ($file in @('objects/info/alternates','objects/info/http-alternates','commondir')) {
        if (Test-Path -LiteralPath (Join-Path $feed $file)) { throw "Unsupported feed metadata: $file" }
    }
    if ((Git $feed @('rev-parse','--is-bare-repository')).Text -ne 'true' -or
        (Git $feed @('rev-parse','--absolute-git-dir')).Text.Replace('/','\').TrimEnd('\') -ne $feed.TrimEnd('\')) {
        throw "Not the expected standalone bare feed: $feed"
    }
    if ((Git $feed @('symbolic-ref','-q',$ready) @(0,1)).Code -eq 0) { throw 'The ready ref must not be symbolic.' }
    $current = Git $feed @('rev-parse','--verify','--quiet',$ready) @(0,1)
    if ($current.Code -eq 0) { $old = $current.Text }
} elseif (!$Initialize) {
    throw "Feed does not exist: $feed. Use -Initialize to create it explicitly."
}

if ($old -eq $Commit) {
    [pscustomobject]@{ status = 'unchanged'; id = $Id; commit = $Commit; feed = $feed }
    return
}
if ($old -ne $zero -and (Git $sourcePath @('merge-base','--is-ancestor',$old,$Commit) @(0,1)).Code -ne 0) {
    throw "Non-fast-forward: $old is not an ancestor of $Commit. No refs changed."
}
if ($DryRun) {
    [pscustomobject]@{ status = 'dry-run'; id = $Id; previous = $old; commit = $Commit; feed = $feed; initialize = !$exists }
    return
}
if (!$exists) {
    $null = New-Item -ItemType Directory -Path $root -Force
    # Refuse races rather than initializing or overwriting somebody else's directory.
    $null = New-Item -ItemType Directory -Path $feed
    $null = Git $feed @('init','--bare','--object-format=sha1','--initial-branch=ready','--template=')
}
# Pack only the selected commit and its reachable objects, excluding published history.
# A local object transfer avoids Git's shell transport and does not copy refs or config.
$staging = Join-Path $root ('.ready-pack-' + [guid]::NewGuid().ToString('N'))
$null = New-Item -ItemType Directory -Path $staging
try {
    $revisions = @($Commit)
    if ($old -ne $zero) { $revisions += "^$old" }
    $prefix = Join-Path $staging 'pack'
    $start = [Diagnostics.ProcessStartInfo]::new($gitPath)
    $start.UseShellExecute = $false
    $start.CreateNoWindow = $true
    $start.RedirectStandardInput = $true
    $start.RedirectStandardOutput = $true
    $start.StandardInputEncoding = [Text.UTF8Encoding]::new($false)
    foreach ($arg in @('--no-replace-objects','-c','core.longpaths=true','-C',$sourcePath,'pack-objects','--revs',$prefix)) {
        $start.ArgumentList.Add($arg)
    }
    $proc = [Diagnostics.Process]::Start($start)
    try {
        $proc.StandardInput.Write(($revisions -join "`n") + "`n")
        $proc.StandardInput.Close()
        $packId = $proc.StandardOutput.ReadToEnd().Trim()
        $proc.WaitForExit()
        if ($proc.ExitCode -ne 0 -or $packId -notmatch '^[0-9a-f]{40}$') { throw 'Could not prepare the exact commit object pack.' }
    } finally { $proc.Dispose() }
    $destination = Join-Path $feed 'objects/pack'
    foreach ($ext in @('pack','idx')) {
        $name = "pack-$packId.$ext"
        $from = Join-Path $staging $name
        $to = Join-Path $destination $name
        try { [IO.File]::Move($from,$to) } catch [IO.IOException] {
            if (!(Test-Path -LiteralPath $to -PathType Leaf) -or
                (Get-Item -LiteralPath $to -Force).Attributes -band [IO.FileAttributes]::ReparsePoint -or
                (Get-FileHash -LiteralPath $from).Hash -ne (Get-FileHash -LiteralPath $to).Hash) { throw }
        }
    }
} finally {
    Get-ChildItem -LiteralPath $staging -File -Force | Remove-Item -Force
    Remove-Item -LiteralPath $staging
}
$null = Git $feed @('cat-file','-e',"$Commit^{commit}")
$null = Git $feed @('update-ref','--no-deref',$ready,$Commit,$old)
if ((Git $feed @('rev-parse','--verify',$ready)).Text -ne $Commit) { throw 'The ready ref changed during verification.' }
[pscustomobject]@{ status = 'published-local'; id = $Id; previous = $old; commit = $Commit; feed = $feed }
