# Neha email plugin: send, delete, and move mail through himalaya v3 on Windows.
#
# This script never prints the Vault password; himalaya reads HIMALAYA_PASSWORD
# through the password command written into himalaya.toml.

$ErrorActionPreference = 'Stop'
$script:Utf8 = New-Object System.Text.UTF8Encoding($false)
$script:ConfigPath = ''
$script:HimalayaPath = ''

function Fail {
    param([string]$Message, [int]$Code = 2)
    [Console]::Error.WriteLine("mail-send.ps1: $Message")
    exit $Code
}

function Write-Utf8 {
    param([string]$Text)
    [Console]::Out.Write($Text)
}

function Write-Err {
    param([string]$Text)
    if (-not [string]::IsNullOrEmpty($Text)) {
        [Console]::Error.Write($Text)
    }
}

function Get-ByteLength {
    param([string]$Value)
    return $script:Utf8.GetByteCount($Value)
}

function Test-SingleLine {
    param([string]$Value)
    foreach ($ch in $Value.ToCharArray()) {
        $c = [int]$ch
        if ($c -lt 0x20 -or $c -eq 0x7F) {
            return $false
        }
    }
    return $true
}

function Test-Multiline {
    param([string]$Value)
    foreach ($ch in $Value.ToCharArray()) {
        $c = [int]$ch
        if ($c -lt 0x20 -and $c -ne 0x09 -and $c -ne 0x0A -and $c -ne 0x0D) {
            return $false
        }
        if ($c -eq 0x7F) {
            return $false
        }
    }
    return $true
}

function Test-HasNonspace {
    param([string]$Value)
    if ([string]::IsNullOrEmpty($Value)) {
        return $false
    }
    return ($Value -match '\S')
}

function Test-ValidEmail {
    param([string]$Value)
    if ([string]::IsNullOrEmpty($Value)) { return $false }
    if ((Get-ByteLength $Value) -gt 254) { return $false }
    if (-not (Test-SingleLine $Value)) { return $false }
    foreach ($ch in $Value.ToCharArray()) {
        if ([char]::IsWhiteSpace($ch) -or [char]::IsControl($ch)) { return $false }
    }
    $first = $Value.IndexOf('@')
    if ($first -lt 1 -or $first -ne $Value.LastIndexOf('@')) { return $false }
    $local = $Value.Substring(0, $first)
    $domain = $Value.Substring($first + 1)
    if ($local.Length -eq 0 -or $domain.Length -eq 0) { return $false }
    if (-not $domain.Contains('.')) { return $false }
    if ($domain.StartsWith('.') -or $domain.EndsWith('.') -or $domain.Contains('..')) { return $false }
    return $true
}

function Normalize-EmailList {
    param([string]$Value)
    if ([string]::IsNullOrEmpty($Value)) { return $null }
    $cleaned = New-Object System.Collections.Generic.List[string]
    foreach ($raw in $Value.Split(',')) {
        $part = $raw.Trim([char]32)
        if (-not (Test-ValidEmail $part)) { return $null }
        [void]$cleaned.Add($part)
    }
    $joined = [string]::Join(',', $cleaned.ToArray())
    if ((Get-ByteLength $joined) -gt 254) { return $null }
    return $joined
}

function Test-ValidMailbox {
    param([string]$Value)
    if ([string]::IsNullOrEmpty($Value)) { return $false }
    if ((Get-ByteLength $Value) -gt 256) { return $false }
    if (-not (Test-SingleLine $Value)) { return $false }
    return (Test-HasNonspace $Value)
}

function Test-ValidMessageId {
    param([string]$Value)
    if ([string]::IsNullOrEmpty($Value)) { return $false }
    if ((Get-ByteLength $Value) -gt 200) { return $false }
    if (-not (Test-SingleLine $Value)) { return $false }
    if ($Value.StartsWith('-')) { return $false }
    foreach ($ch in $Value.ToCharArray()) {
        if ([char]::IsWhiteSpace($ch) -or [char]::IsControl($ch)) { return $false }
    }
    return $true
}

function Find-Himalaya {
    $cmd = Get-Command himalaya.exe -ErrorAction SilentlyContinue |
        Where-Object { $_.CommandType -eq 'Application' } |
        Select-Object -First 1
    if ($null -eq $cmd) {
        $cmd = Get-Command himalaya -ErrorAction SilentlyContinue |
            Where-Object { $_.CommandType -eq 'Application' } |
            Select-Object -First 1
    }
    if ($null -ne $cmd) {
        return [string]$cmd.Source
    }
    $candidates = @()
    if (-not [string]::IsNullOrEmpty($env:USERPROFILE)) {
        $candidates += (Join-Path $env:USERPROFILE '.neha\.local\bin\himalaya.exe')
        $candidates += (Join-Path $env:USERPROFILE '.neha\.local\bin\himalaya')
    }
    if (-not [string]::IsNullOrEmpty($env:HOME)) {
        $candidates += (Join-Path $env:HOME '.neha/.local/bin/himalaya.exe')
        $candidates += (Join-Path $env:HOME '.neha/.local/bin/himalaya')
    }
    foreach ($candidate in $candidates) {
        if (Test-Path -LiteralPath $candidate -PathType Leaf) {
            return $candidate
        }
    }
    return $null
}

function Require-Setup {
    $script:ConfigPath = Join-Path (Get-Location).ProviderPath 'himalaya.toml'
    if (-not (Test-Path -LiteralPath $script:ConfigPath -PathType Leaf)) {
        Fail "himalaya.toml is missing in the current working directory; run 'mail-read init --email <address>' first"
    }
    $found = Find-Himalaya
    if ([string]::IsNullOrEmpty($found)) {
        Fail 'himalaya v3 was not found on PATH or in ~/.neha/.local/bin; Hosted Workers include it, and a Local Computer needs it installed'
    }
    $script:HimalayaPath = $found
}

function Quote-Arg {
    param([string]$Arg)
    if ($Arg.Length -gt 0 -and $Arg -notmatch '[\s"]') {
        return $Arg
    }
    $builder = New-Object System.Text.StringBuilder
    [void]$builder.Append([char]34)
    $backslashes = 0
    foreach ($ch in $Arg.ToCharArray()) {
        if ($ch -eq [char]92) {
            $backslashes += 1
        } elseif ($ch -eq [char]34) {
            [void]$builder.Append([char]92, 2 * $backslashes + 1)
            [void]$builder.Append([char]34)
            $backslashes = 0
        } else {
            if ($backslashes -gt 0) {
                [void]$builder.Append([char]92, $backslashes)
                $backslashes = 0
            }
            [void]$builder.Append($ch)
        }
    }
    if ($backslashes -gt 0) {
        [void]$builder.Append([char]92, 2 * $backslashes)
    }
    [void]$builder.Append([char]34)
    return $builder.ToString()
}

function Invoke-Himalaya {
    param([string[]]$HArgs)
    $psi = New-Object System.Diagnostics.ProcessStartInfo
    $psi.FileName = $script:HimalayaPath
    $quoted = New-Object System.Collections.Generic.List[string]
    foreach ($arg in $HArgs) {
        [void]$quoted.Add((Quote-Arg $arg))
    }
    $psi.Arguments = [string]::Join(' ', $quoted.ToArray())
    $psi.UseShellExecute = $false
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true
    $psi.RedirectStandardInput = $true
    $psi.CreateNoWindow = $true
    $psi.StandardOutputEncoding = $script:Utf8
    $psi.StandardErrorEncoding = $script:Utf8
    $psi.WorkingDirectory = (Get-Location).ProviderPath
    try {
        $proc = [System.Diagnostics.Process]::Start($psi)
    } catch {
        Fail ("cannot start himalaya: " + $_.Exception.Message)
    }
    $outTask = $proc.StandardOutput.ReadToEndAsync()
    $errTask = $proc.StandardError.ReadToEndAsync()
    $proc.StandardInput.Close()
    $proc.WaitForExit()
    $out = $outTask.Result
    $err = $errTask.Result
    $code = $proc.ExitCode
    $proc.Dispose()
    return New-Object psobject -Property @{ Out = $out; Err = $err; Code = $code }
}

function Invoke-HimalayaJson {
    param([string[]]$SubArgs)
    $all = @('--config', $script:ConfigPath, '--json', '--log-level', 'error')
    $all += $SubArgs
    $r = Invoke-Himalaya -HArgs $all
    Write-Utf8 $r.Out
    Write-Err $r.Err
    if ($r.Code -ne 0) {
        exit $r.Code
    }
}

function Cmd-Send {
    param([string[]]$Argv)
    if ($null -eq $Argv) { $Argv = @() }
    $to = ''
    $subject = ''
    $body = ''
    $replyTo = ''
    $folder = ''
    $i = 0
    while ($i -lt $Argv.Length) {
        $a = [string]$Argv[$i]
        switch ($a) {
            '--to' {
                if ($i + 1 -ge $Argv.Length) { Fail '--to needs a value' }
                $to = [string]$Argv[$i + 1]
                if ([string]::IsNullOrEmpty($to)) { Fail '--to must not be empty' }
                $i += 2
                break
            }
            '--subject' {
                if ($i + 1 -ge $Argv.Length) { Fail '--subject needs a value' }
                $subject = [string]$Argv[$i + 1]
                if ([string]::IsNullOrEmpty($subject)) { Fail '--subject must not be empty' }
                $i += 2
                break
            }
            '--body' {
                if ($i + 1 -ge $Argv.Length) { Fail '--body needs a value' }
                $body = [string]$Argv[$i + 1]
                if ([string]::IsNullOrEmpty($body)) { Fail '--body must not be empty' }
                $i += 2
                break
            }
            '--reply-to' {
                if ($i + 1 -ge $Argv.Length) { Fail '--reply-to needs a value' }
                $replyTo = [string]$Argv[$i + 1]
                if ([string]::IsNullOrEmpty($replyTo)) { Fail '--reply-to must not be empty' }
                $i += 2
                break
            }
            '--folder' {
                if ($i + 1 -ge $Argv.Length) { Fail '--folder needs a value' }
                $folder = [string]$Argv[$i + 1]
                if ([string]::IsNullOrEmpty($folder)) { Fail '--folder must not be empty' }
                $i += 2
                break
            }
            default { Fail 'unknown argument for send (expected --to, --subject, --body, --reply-to, --folder)' }
        }
    }
    if ([string]::IsNullOrEmpty($to)) { Fail 'send needs --to <address>' }
    $toClean = Normalize-EmailList $to
    if ($null -eq $toClean) { Fail 'send --to must be a comma-separated list of bare email addresses' }
    if (-not [string]::IsNullOrEmpty($subject)) {
        if (-not (Test-SingleLine $subject)) { Fail 'send --subject must be one line without control characters' }
        if ((Get-ByteLength $subject) -gt 998) { Fail 'send --subject is at most 998 bytes' }
    }
    if (-not [string]::IsNullOrEmpty($body)) {
        if (-not (Test-Multiline $body)) { Fail 'send --body contains a control character other than newline, carriage return, or tab' }
        if ((Get-ByteLength $body) -gt 16000) { Fail 'send --body is at most 16000 bytes' }
    }
    if (-not (Test-HasNonspace $subject) -and -not (Test-HasNonspace $body)) {
        Fail 'send needs a non-blank --subject or --body'
    }
    if (-not [string]::IsNullOrEmpty($replyTo)) {
        if (-not (Test-ValidMessageId $replyTo)) { Fail '--reply-to is not a valid message id' }
    }
    if (-not [string]::IsNullOrEmpty($folder)) {
        if ([string]::IsNullOrEmpty($replyTo)) { Fail '--folder is only valid together with --reply-to' }
        if (-not (Test-ValidMailbox $folder)) { Fail '--folder is not a valid mailbox name' }
    }

    $bodyFile = ''
    try {
        if (-not [string]::IsNullOrEmpty($body)) {
            $bodyFile = [System.IO.Path]::GetTempFileName()
            [System.IO.File]::WriteAllText($bodyFile, $body, $script:Utf8)
        }
        $hargs = @('--config', $script:ConfigPath, '--json', '--log-level', 'error')
        if (-not [string]::IsNullOrEmpty($replyTo)) {
            $hargs += @('message', 'reply', '--send', "--to=$toClean")
            if (-not [string]::IsNullOrEmpty($folder)) { $hargs += "--mailbox=$folder" }
            if (-not [string]::IsNullOrEmpty($subject)) { $hargs += "--subject=$subject" }
            if (-not [string]::IsNullOrEmpty($bodyFile)) { $hargs += "--body-file=$bodyFile" }
            $hargs += '--'
            $hargs += $replyTo
        } else {
            $hargs += @('message', 'compose', '--send', "--to=$toClean")
            if (-not [string]::IsNullOrEmpty($subject)) { $hargs += "--subject=$subject" }
            if (-not [string]::IsNullOrEmpty($bodyFile)) { $hargs += "--body-file=$bodyFile" }
        }
        $r = Invoke-Himalaya -HArgs $hargs
        Write-Utf8 $r.Out
        Write-Err $r.Err
        if ($r.Code -ne 0) {
            exit $r.Code
        }
    } finally {
        if (-not [string]::IsNullOrEmpty($bodyFile) -and (Test-Path -LiteralPath $bodyFile)) {
            Remove-Item -LiteralPath $bodyFile -Force -ErrorAction SilentlyContinue
        }
    }
}

function Cmd-Delete {
    param([string[]]$Argv)
    if ($null -eq $Argv) { $Argv = @() }
    $folder = ''
    $id = ''
    $i = 0
    while ($i -lt $Argv.Length) {
        $a = [string]$Argv[$i]
        switch ($a) {
            '--folder' {
                if ($i + 1 -ge $Argv.Length) { Fail '--folder needs a value' }
                $folder = [string]$Argv[$i + 1]
                if ([string]::IsNullOrEmpty($folder)) { Fail '--folder must not be empty' }
                $i += 2
                break
            }
            '--id' {
                if ($i + 1 -ge $Argv.Length) { Fail '--id needs a value' }
                $id = [string]$Argv[$i + 1]
                if ([string]::IsNullOrEmpty($id)) { Fail '--id must not be empty' }
                $i += 2
                break
            }
            default { Fail 'unknown argument for delete (expected --folder, --id)' }
        }
    }
    if ([string]::IsNullOrEmpty($folder)) { Fail 'delete needs --folder <mailbox>' }
    if ([string]::IsNullOrEmpty($id)) { Fail 'delete needs --id <message-id>' }
    if (-not (Test-ValidMailbox $folder)) { Fail '--folder is not a valid mailbox name' }
    if (-not (Test-ValidMessageId $id)) { Fail '--id is not a valid message id' }
    Invoke-HimalayaJson -SubArgs @('message', 'delete', "--mailbox=$folder", '--', $id)
}

function Cmd-Move {
    param([string[]]$Argv)
    if ($null -eq $Argv) { $Argv = @() }
    $from = ''
    $to = ''
    $id = ''
    $i = 0
    while ($i -lt $Argv.Length) {
        $a = [string]$Argv[$i]
        switch ($a) {
            '--from' {
                if ($i + 1 -ge $Argv.Length) { Fail '--from needs a value' }
                $from = [string]$Argv[$i + 1]
                if ([string]::IsNullOrEmpty($from)) { Fail '--from must not be empty' }
                $i += 2
                break
            }
            '--to' {
                if ($i + 1 -ge $Argv.Length) { Fail '--to needs a value' }
                $to = [string]$Argv[$i + 1]
                if ([string]::IsNullOrEmpty($to)) { Fail '--to must not be empty' }
                $i += 2
                break
            }
            '--id' {
                if ($i + 1 -ge $Argv.Length) { Fail '--id needs a value' }
                $id = [string]$Argv[$i + 1]
                if ([string]::IsNullOrEmpty($id)) { Fail '--id must not be empty' }
                $i += 2
                break
            }
            default { Fail 'unknown argument for move (expected --from, --to, --id)' }
        }
    }
    if ([string]::IsNullOrEmpty($from)) { Fail 'move needs --from <mailbox>' }
    if ([string]::IsNullOrEmpty($to)) { Fail 'move needs --to <mailbox>' }
    if ([string]::IsNullOrEmpty($id)) { Fail 'move needs --id <message-id>' }
    if (-not (Test-ValidMailbox $from)) { Fail '--from is not a valid mailbox name' }
    if (-not (Test-ValidMailbox $to)) { Fail '--to is not a valid mailbox name' }
    if (-not (Test-ValidMessageId $id)) { Fail '--id is not a valid message id' }
    Invoke-HimalayaJson -SubArgs @('message', 'move', "--from=$from", "--to=$to", '--', $id)
}

$all = @($args)
if ($all.Length -lt 1) {
    Fail 'missing command; expected send, delete, or move'
}
$command = [string]$all[0]
$rest = @()
if ($all.Length -gt 1) {
    $rest = $all[1..($all.Length - 1)]
}
switch ($command) {
    'send' {
        Require-Setup
        Cmd-Send -Argv $rest
        break
    }
    'delete' {
        Require-Setup
        Cmd-Delete -Argv $rest
        break
    }
    'move' {
        Require-Setup
        Cmd-Move -Argv $rest
        break
    }
    default {
        Fail 'unknown command; expected send, delete, or move'
    }
}
