# Installs the pinned native Windows CLI in the Local Computer's configuration directory.
[CmdletBinding()]
param([string]$ComputerHome = $env:NEHA_COMPUTER_HOME)

$ErrorActionPreference = 'Stop'
if (!$ComputerHome) { $ComputerHome = Join-Path $env:LOCALAPPDATA 'Neha\computer' }
if (![IO.Path]::IsPathRooted($ComputerHome)) { throw 'ComputerHome must be an absolute path.' }
$version = '1.4.0'
$parent = Join-Path $ComputerHome 'agent-desktop'
$target = Join-Path $parent $version
$nativeArch = if ($env:PROCESSOR_ARCHITEW6432) { $env:PROCESSOR_ARCHITEW6432 } else { $env:PROCESSOR_ARCHITECTURE }
$arch = switch ($nativeArch) {
    'AMD64' { 'x86_64' }
    'ARM64' { 'aarch64' }
    default { throw "Unsupported architecture: $nativeArch" }
}
$archive = "agent-desktop-v$version-$arch-pc-windows-msvc.tar.gz"
$manifest = Join-Path $PSScriptRoot "checksums-v$version.txt"
$entries = @(Get-Content -LiteralPath $manifest | Where-Object { ($_ -split '\s+')[1] -ceq $archive })
if ($entries.Count -ne 1 -or $entries[0] -cnotmatch '^([a-f0-9]{64})  \S+$') {
    throw "Invalid checksum manifest entry for $archive"
}
$expected = $Matches[1]

function Move-Installation([string]$From, [string]$To) {
    for ($i = 0; ; $i++) {
        try { [IO.Directory]::Move($From, $To); return }
        catch {
            if ($i -ge 5 -or $_.Exception.GetBaseException() -isnot [System.IO.IOException] -and
                $_.Exception.GetBaseException() -isnot [UnauthorizedAccessException]) { throw }
            Start-Sleep -Milliseconds (40 * [Math]::Pow(2, $i))
        }
    }
}

$exe = 'agent-desktop.exe'
$temp = Join-Path $parent ('.install-' + [guid]::NewGuid())
$unpack = Join-Path $temp 'unpack'
$stage = Join-Path $temp 'stage'
$backup = Join-Path $temp 'previous'
$restore = $false
try {
    [void][IO.Directory]::CreateDirectory($unpack)
    [void][IO.Directory]::CreateDirectory($stage)
    $tarball = Join-Path $temp $archive
    $url = "https://github.com/vercel-labs/agent-desktop/releases/download/v$version/$archive"
    Invoke-WebRequest -UseBasicParsing -Uri $url -OutFile $tarball -TimeoutSec 300
    if ((Get-FileHash -LiteralPath $tarball -Algorithm SHA256).Hash -ne $expected) {
        throw "Checksum mismatch for $archive"
    }
    & (Join-Path $env:SystemRoot 'System32\tar.exe') -xzf $tarball -C $unpack
    if ($LASTEXITCODE -ne 0) { throw "Could not extract $archive" }
    $member = Get-Item -LiteralPath (Join-Path $unpack $exe)
    if ($member.PSIsContainer -or ($member.Attributes -band [IO.FileAttributes]::ReparsePoint) -or $member.Length -ge 64MB) {
        throw "Invalid archive member $exe"
    }
    $installed = Join-Path $stage $exe
    [IO.File]::Copy($member.FullName, $installed)
    $hash = (Get-FileHash -LiteralPath $installed -Algorithm SHA256).Hash.ToLowerInvariant()
    [IO.File]::WriteAllText((Join-Path $stage 'SHA256SUMS'), "$hash  $exe`n", [Text.Encoding]::ASCII)
    if (Test-Path -LiteralPath $target) {
        Move-Installation $target $backup
        $restore = $true
    }
    Move-Installation $stage $target
    $restore = $false
} finally {
    # If rollback itself fails, the previous directory remains under $temp.
    if ($restore) { Move-Installation $backup $target }
    if (Test-Path -LiteralPath $temp) { Remove-Item -LiteralPath $temp -Recurse -Force }
}
Write-Output "Installed agent-desktop $version in $target"
