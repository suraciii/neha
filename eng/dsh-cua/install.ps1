# Installs the pinned DSH Computer Use native helper for the Local Computer on Windows x64.
[CmdletBinding()]
param([string]$ComputerHome = $env:NEHA_COMPUTER_HOME)

$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
if (!$ComputerHome) { $ComputerHome = Join-Path $env:LOCALAPPDATA 'Neha\computer' }
if (![IO.Path]::IsPathRooted($ComputerHome)) { throw 'ComputerHome must be an absolute path.' }

$version = '0.4.0-alpha.1'
$archive = "dsh-cua-windows-$version.tgz"
$defaultUrl = "https://registry.npmjs.org/@deepseek-ai/dsh-cua-windows/-/$archive"

$nativeArch = if ($env:PROCESSOR_ARCHITEW6432) { $env:PROCESSOR_ARCHITEW6432 } else { $env:PROCESSOR_ARCHITECTURE }
if ($nativeArch -ne 'AMD64') {
    throw "Unsupported architecture: $nativeArch (dsh-cua supports Windows x64 only)"
}

$url = $defaultUrl
if ($env:NEHA_DSH_CUA_MIRROR) {
    try { $mirror = [Uri]$env:NEHA_DSH_CUA_MIRROR } catch { throw 'NEHA_DSH_CUA_MIRROR must be an https:// URL.' }
    if (!$mirror.IsAbsoluteUri -or $mirror.Scheme -ne 'https') {
        throw 'NEHA_DSH_CUA_MIRROR must be an https:// URL.'
    }
    $url = $mirror.AbsoluteUri
}

$parent = Join-Path $ComputerHome 'dsh-cua'
$target = Join-Path $parent $version
$manifest = Join-Path $PSScriptRoot "checksums-v$version.txt"
if (!(Test-Path -LiteralPath $manifest -PathType Leaf)) {
    throw "Missing checksum manifest: $manifest"
}

$found = @()
foreach ($line in (Get-Content -LiteralPath $manifest)) {
    if ($line -cmatch '^([a-f0-9]{64})  (\S+)$') {
        if ($Matches[2] -ceq $archive) { $found += $Matches[1] }
    }
}
if ($found.Count -ne 1) { throw "Expected exactly one checksum for $archive" }
$expected = $found[0]

$windowsRoot = if ($env:SystemRoot) { $env:SystemRoot } else { 'C:\Windows' }
$tar = Join-Path (Join-Path $windowsRoot 'System32') 'tar.exe'
if (!(Test-Path -LiteralPath $tar -PathType Leaf)) { throw "tar.exe was not found at $tar" }

try {
    [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12
} catch {}

function Move-Installation([string]$From, [string]$To) {
    for ($i = 0; ; $i++) {
        try { [IO.Directory]::Move($From, $To); return }
        catch {
            $base = $_.Exception.GetBaseException()
            if ($i -ge 5 -or ($base -isnot [System.IO.IOException] -and $base -isnot [System.UnauthorizedAccessException])) { throw }
            Start-Sleep -Milliseconds ([int](40 * [Math]::Pow(2, $i)))
        }
    }
}

[void][IO.Directory]::CreateDirectory($parent)
$temp = Join-Path $parent ('.install-' + [guid]::NewGuid().ToString('N'))
$unpack = Join-Path $temp 'unpack'
$stage = Join-Path $temp 'stage'
$backup = Join-Path $temp 'previous'
$restore = $false
try {
    [void][IO.Directory]::CreateDirectory($unpack)
    [void][IO.Directory]::CreateDirectory($stage)
    $tarball = Join-Path $temp $archive

    Invoke-WebRequest -UseBasicParsing -Uri $url -OutFile $tarball -TimeoutSec 300
    if ((Get-FileHash -LiteralPath $tarball -Algorithm SHA256).Hash.ToLowerInvariant() -ne $expected) {
        throw "Checksum mismatch for $archive"
    }

    $members = @(& $tar -tzf $tarball)
    if ($LASTEXITCODE -ne 0) { throw "Could not list $archive" }
    $memberCount = 0
    foreach ($member in $members) {
        if ($member -isnot [string] -or $member.Length -eq 0) { continue }
        $memberCount += 1
        $name = $member.TrimEnd([char]'/')
        if (!$name -or $name.StartsWith('/') -or $name.Contains('\') -or $name -match '(^|/)\.\.?(/|$)') {
            throw "Archive contains an unsafe member: $member"
        }
    }
    if ($memberCount -eq 0) { throw "Archive is empty: $archive" }

    & $tar -xzf $tarball -C $unpack
    if ($LASTEXITCODE -ne 0) { throw "Could not extract $archive" }

    $sourceDir = Join-Path (Join-Path (Join-Path (Join-Path $unpack 'package') 'native') 'bin') 'win-x64'
    if (!(Test-Path -LiteralPath $sourceDir -PathType Container)) {
        throw 'Archive is missing package/native/bin/win-x64'
    }
    $sourceItem = Get-Item -LiteralPath $sourceDir
    if ($sourceItem.Attributes -band [IO.FileAttributes]::ReparsePoint) {
        throw 'Archive contains an unsupported link: package/native/bin/win-x64'
    }
    $sourcePrefix = $sourceDir.TrimEnd([char[]]('\', '/')) + [IO.Path]::DirectorySeparatorChar
    foreach ($item in @(Get-ChildItem -LiteralPath $sourceDir -Recurse -Force)) {
        if ($item.Attributes -band [IO.FileAttributes]::ReparsePoint) {
            throw "Archive contains an unsupported link: $($item.FullName)"
        }
        $relative = $item.FullName.Substring($sourcePrefix.Length).Replace('\', '/')
        $destination = Join-Path $stage $relative.Replace('/', [IO.Path]::DirectorySeparatorChar)
        if ($item.PSIsContainer) {
            [void][IO.Directory]::CreateDirectory($destination)
        } else {
            [IO.File]::Copy($item.FullName, $destination)
        }
    }

    $licenseSource = Join-Path (Join-Path $unpack 'package') 'LICENSE'
    if (!(Test-Path -LiteralPath $licenseSource -PathType Leaf) -or
        ((Get-Item -LiteralPath $licenseSource).Attributes -band [IO.FileAttributes]::ReparsePoint)) {
        throw 'Archive is missing package/LICENSE'
    }
    [IO.File]::Copy($licenseSource, (Join-Path $stage 'LICENSE'))

    foreach ($required in @('dsh-cua-windows.exe', 'dsh-cua-windows.exe.config', 'cua-helper.json', 'LICENSE')) {
        $item = Get-Item -LiteralPath (Join-Path $stage $required) -ErrorAction SilentlyContinue
        if ($null -eq $item -or $item.PSIsContainer -or ($item.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
            throw "Archive is missing $required"
        }
    }

    $stagePrefix = $stage.TrimEnd([char[]]('\', '/')) + [IO.Path]::DirectorySeparatorChar
    $relativePaths = New-Object 'System.Collections.Generic.List[string]'
    foreach ($file in @(Get-ChildItem -LiteralPath $stage -Recurse -Force -File)) {
        if ($file.Attributes -band [IO.FileAttributes]::ReparsePoint) {
            throw "Installed tree contains an unsupported link: $($file.FullName)"
        }
        $relativePaths.Add($file.FullName.Substring($stagePrefix.Length).Replace('\', '/'))
    }
    $sorted = $relativePaths.ToArray()
    [Array]::Sort($sorted, [System.StringComparer]::Ordinal)
    $lines = New-Object 'System.Collections.Generic.List[string]'
    foreach ($relative in $sorted) {
        $full = Join-Path $stage $relative.Replace('/', [IO.Path]::DirectorySeparatorChar)
        $hash = (Get-FileHash -LiteralPath $full -Algorithm SHA256).Hash.ToLowerInvariant()
        $lines.Add("$hash  $relative")
    }
    $receipt = ($lines -join "`n") + "`n"
    [IO.File]::WriteAllText((Join-Path $stage 'SHA256SUMS'), $receipt, [Text.Encoding]::ASCII)

    if (Test-Path -LiteralPath $target) {
        Move-Installation $target $backup
        $restore = $true
    }
    Move-Installation $stage $target
    $restore = $false
} finally {
    # If rollback itself fails, the previous directory remains under $temp.
    if ($restore) { Move-Installation $backup $target }
    if (Test-Path -LiteralPath $temp) {
        try {
            Remove-Item -LiteralPath $temp -Recurse -Force -ErrorAction Stop
        } catch {
            Write-Warning "Could not remove staging directory $temp`: $($_.Exception.Message)"
        }
    }
}
Write-Output "Installed dsh-cua $version (win-x64) in $target"
