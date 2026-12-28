# Neha email plugin: read, search, and draft mail through himalaya v3 on Windows.
#
# This script never prints the Vault password; himalaya reads HIMALAYA_PASSWORD
# through the password command written into himalaya.toml.

$ErrorActionPreference = 'Stop'
$script:Utf8 = New-Object System.Text.UTF8Encoding($false)
$script:ConfigPath = ''
$script:HimalayaPath = ''

function Fail {
    param([string]$Message, [int]$Code = 2)
    [Console]::Error.WriteLine("mail-read.ps1: $Message")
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

function Test-ValidHost {
    param([string]$Value)
    if ([string]::IsNullOrEmpty($Value)) { return $false }
    if ((Get-ByteLength $Value) -gt 253) { return $false }
    if ($Value -notmatch '^[A-Za-z0-9.-]+$') { return $false }
    if ($Value.StartsWith('.') -or $Value.EndsWith('.') -or $Value.StartsWith('-') -or $Value.EndsWith('-')) { return $false }
    if ($Value.Contains('..')) { return $false }
    return $true
}

function Test-ValidPort {
    param([string]$Value)
    if ($Value -notmatch '^[1-9][0-9]{0,4}$') { return $false }
    $number = [int]$Value
    return ($number -ge 1 -and $number -le 65535)
}

function Test-ValidRelativeDir {
    param([string]$Value)
    if ([string]::IsNullOrEmpty($Value)) { return $false }
    if ((Get-ByteLength $Value) -gt 256) { return $false }
    if (-not (Test-SingleLine $Value)) { return $false }
    if ($Value.StartsWith('/') -or $Value.StartsWith('~')) { return $false }
    if ($Value -match '[\\:*?"<>|]') { return $false }
    if ($Value.EndsWith('/')) { return $false }
    foreach ($component in $Value.Split('/')) {
        if ($component -eq '' -or $component -eq '.' -or $component -eq '..') { return $false }
    }
    return $true
}

function Test-DirInsideCwd {
    param([string]$RelativeDir)
    $path = (Get-Location).ProviderPath
    foreach ($component in $RelativeDir.Split('/')) {
        $path = Join-Path -Path $path -ChildPath $component
        if (Test-Path -LiteralPath $path) {
            $item = Get-Item -LiteralPath $path -Force
            if (($item.Attributes -band [System.IO.FileAttributes]::ReparsePoint) -ne 0) { return $false }
            if (-not $item.PSIsContainer) { return $false }
        }
    }
    return $true
}

function Find-Himalaya {
    $cmd = $null
    if ($env:OS -eq 'Windows_NT' -or $IsWindows) {
        $cmd = Get-Command himalaya.exe -CommandType Application -ErrorAction SilentlyContinue |
            Select-Object -First 1
    }
    if ($null -eq $cmd) {
        $cmd = Get-Command himalaya -CommandType Application -ErrorAction SilentlyContinue |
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

function Cmd-Init {
    param([string[]]$Argv)
    if ($null -eq $Argv) { $Argv = @() }
    $email = ''
    $displayName = ''
    $imapHost = ''
    $imapPort = ''
    $smtpHost = ''
    $smtpPort = ''
    $imapIdFlag = 0
    $imapStarttlsFlag = 0
    $smtpStarttlsFlag = 0
    $i = 0
    while ($i -lt $Argv.Length) {
        $a = [string]$Argv[$i]
        switch ($a) {
            '--email' {
                if ($i + 1 -ge $Argv.Length) { Fail '--email needs a value' }
                $email = [string]$Argv[$i + 1]
                if ([string]::IsNullOrEmpty($email)) { Fail '--email must not be empty' }
                $i += 2
                break
            }
            '--display-name' {
                if ($i + 1 -ge $Argv.Length) { Fail '--display-name needs a value' }
                $displayName = [string]$Argv[$i + 1]
                if ([string]::IsNullOrEmpty($displayName)) { Fail '--display-name must not be empty' }
                $i += 2
                break
            }
            '--imap-host' {
                if ($i + 1 -ge $Argv.Length) { Fail '--imap-host needs a value' }
                $imapHost = [string]$Argv[$i + 1]
                if ([string]::IsNullOrEmpty($imapHost)) { Fail '--imap-host must not be empty' }
                $i += 2
                break
            }
            '--imap-port' {
                if ($i + 1 -ge $Argv.Length) { Fail '--imap-port needs a value' }
                $imapPort = [string]$Argv[$i + 1]
                if ([string]::IsNullOrEmpty($imapPort)) { Fail '--imap-port must not be empty' }
                $i += 2
                break
            }
            '--smtp-host' {
                if ($i + 1 -ge $Argv.Length) { Fail '--smtp-host needs a value' }
                $smtpHost = [string]$Argv[$i + 1]
                if ([string]::IsNullOrEmpty($smtpHost)) { Fail '--smtp-host must not be empty' }
                $i += 2
                break
            }
            '--smtp-port' {
                if ($i + 1 -ge $Argv.Length) { Fail '--smtp-port needs a value' }
                $smtpPort = [string]$Argv[$i + 1]
                if ([string]::IsNullOrEmpty($smtpPort)) { Fail '--smtp-port must not be empty' }
                $i += 2
                break
            }
            '--imap-id' {
                $imapIdFlag = 1
                $i += 1
                break
            }
            '--imap-starttls' {
                $imapStarttlsFlag = 1
                $i += 1
                break
            }
            '--smtp-starttls' {
                $smtpStarttlsFlag = 1
                $i += 1
                break
            }
            default {
                Fail 'unknown argument for init (expected --email, --display-name, --imap-host, --imap-port, --smtp-host, --smtp-port, --imap-id, --imap-starttls, --smtp-starttls)'
            }
        }
    }

    if ([string]::IsNullOrEmpty($email)) { Fail 'init needs --email <address>' }
    if (-not (Test-ValidEmail $email)) { Fail '--email must be one valid bare email address' }
    if ($email.Contains('"') -or $email.Contains('\')) { Fail '--email must not contain quotes or backslashes' }
    if (-not [string]::IsNullOrEmpty($displayName)) {
        if (-not (Test-SingleLine $displayName)) { Fail '--display-name must be one line without control characters' }
        if ((Get-ByteLength $displayName) -gt 128) { Fail '--display-name is at most 128 bytes' }
        if (-not (Test-HasNonspace $displayName)) { Fail '--display-name must not be blank' }
        if ($displayName.Contains('"') -or $displayName.Contains('\')) { Fail '--display-name must not contain quotes or backslashes' }
    }
    if (-not [string]::IsNullOrEmpty($imapHost)) {
        if (-not (Test-ValidHost $imapHost)) { Fail '--imap-host must be a DNS name or IPv4 address' }
    }
    if (-not [string]::IsNullOrEmpty($smtpHost)) {
        if (-not (Test-ValidHost $smtpHost)) { Fail '--smtp-host must be a DNS name or IPv4 address' }
    }
    if (-not [string]::IsNullOrEmpty($imapPort)) {
        if (-not (Test-ValidPort $imapPort)) { Fail '--imap-port must be an integer from 1 to 65535' }
    }
    if (-not [string]::IsNullOrEmpty($smtpPort)) {
        if (-not (Test-ValidPort $smtpPort)) { Fail '--smtp-port must be an integer from 1 to 65535' }
    }

    $at = $email.LastIndexOf('@')
    $domain = $email.Substring($at + 1).ToLowerInvariant()
    $dedImapHost = ''
    $dedImapPort = ''
    $dedSmtpHost = ''
    $dedSmtpPort = ''
    switch -Regex ($domain) {
        '^(qq\.com|foxmail\.com)$' {
            $dedImapHost = 'imap.qq.com'; $dedImapPort = 993
            $dedSmtpHost = 'smtp.qq.com'; $dedSmtpPort = 465
            break
        }
        '^163\.com$' {
            $dedImapHost = 'imap.163.com'; $dedImapPort = 993
            $dedSmtpHost = 'smtp.163.com'; $dedSmtpPort = 465
            break
        }
        '^126\.com$' {
            $dedImapHost = 'imap.126.com'; $dedImapPort = 993
            $dedSmtpHost = 'smtp.126.com'; $dedSmtpPort = 465
            break
        }
        '^yeah\.net$' {
            $dedImapHost = 'imap.yeah.net'; $dedImapPort = 993
            $dedSmtpHost = 'smtp.yeah.net'; $dedSmtpPort = 465
            break
        }
        '^(exmail\.qq\.com|.*\.exmail\.qq\.com)$' {
            $dedImapHost = 'imap.exmail.qq.com'; $dedImapPort = 993
            $dedSmtpHost = 'smtp.exmail.qq.com'; $dedSmtpPort = 465
            break
        }
        '^aliyun\.com$' {
            $dedImapHost = 'imap.aliyun.com'; $dedImapPort = 993
            $dedSmtpHost = 'smtp.aliyun.com'; $dedSmtpPort = 465
            break
        }
        '^(icloud\.com|me\.com|mac\.com)$' {
            $dedImapHost = 'imap.mail.me.com'; $dedImapPort = 993
            $dedSmtpHost = 'smtp.mail.me.com'; $dedSmtpPort = 587
            break
        }
        '^fastmail\.com$' {
            $dedImapHost = 'imap.fastmail.com'; $dedImapPort = 993
            $dedSmtpHost = 'smtp.fastmail.com'; $dedSmtpPort = 465
            break
        }
        '^zoho\.com$' {
            $dedImapHost = 'imap.zoho.com'; $dedImapPort = 993
            $dedSmtpHost = 'smtp.zoho.com'; $dedSmtpPort = 465
            break
        }
        '^(gmail\.com|googlemail\.com)$' {
            $dedImapHost = 'imap.gmail.com'; $dedImapPort = 993
            $dedSmtpHost = 'smtp.gmail.com'; $dedSmtpPort = 465
            break
        }
        '^(outlook\.com|hotmail\.com|live\.com|msn\.com)$' {
            $dedImapHost = 'outlook.office365.com'; $dedImapPort = 993
            $dedSmtpHost = 'smtp-mail.outlook.com'; $dedSmtpPort = 587
            break
        }
    }

    if ([string]::IsNullOrEmpty($imapHost) -and -not [string]::IsNullOrEmpty($dedImapHost)) {
        $imapHost = $dedImapHost
    }
    if ([string]::IsNullOrEmpty($smtpHost) -and -not [string]::IsNullOrEmpty($dedSmtpHost)) {
        $smtpHost = $dedSmtpHost
    }
    if ([string]::IsNullOrEmpty($imapHost) -or [string]::IsNullOrEmpty($smtpHost)) {
        Fail 'unknown mail domain; pass --imap-host and --smtp-host (and optionally --imap-port and --smtp-port) for a custom server'
    }
    if ([string]::IsNullOrEmpty($imapPort)) {
        $port = $dedImapPort
        if ([string]::IsNullOrEmpty($port) -or $imapHost -ne $dedImapHost) { $port = 993 }
        if ($imapStarttlsFlag -eq 1) { $port = 143 }
        $imapPort = [string]$port
    }
    if ([string]::IsNullOrEmpty($smtpPort)) {
        $port = $dedSmtpPort
        if ([string]::IsNullOrEmpty($port) -or $smtpHost -ne $dedSmtpHost) { $port = 465 }
        if ($smtpStarttlsFlag -eq 1) { $port = 587 }
        $smtpPort = [string]$port
    }
    if (-not (Test-ValidPort $imapPort)) { Fail '--imap-port must be an integer from 1 to 65535' }
    if (-not (Test-ValidPort $smtpPort)) { Fail '--smtp-port must be an integer from 1 to 65535' }

    $imapStarttls = 0
    if ($imapStarttlsFlag -eq 1 -or $imapPort -eq '143') { $imapStarttls = 1 }
    $smtpStarttls = 0
    if ($smtpStarttlsFlag -eq 1 -or $smtpPort -eq '587' -or $smtpPort -eq '25') { $smtpStarttls = 1 }
    if ($imapStarttls -eq 1) { $imapUrl = "imap://${imapHost}:${imapPort}" } else { $imapUrl = "imaps://${imapHost}:${imapPort}" }
    if ($smtpStarttls -eq 1) { $smtpUrl = "smtp://${smtpHost}:${smtpPort}" } else { $smtpUrl = "smtps://${smtpHost}:${smtpPort}" }

    $imapHostLc = $imapHost.ToLowerInvariant()
    $imapId = $imapIdFlag
    if ($imapId -eq 0 -and @('imap.qq.com', 'imap.163.com', 'imap.126.com', 'imap.yeah.net', 'imap.exmail.qq.com', 'imap.aliyun.com', 'imap.fastmail.com') -contains $imapHostLc) {
        $imapId = 1
    }
    $saslIrOff = 0
    if (@('imap.qq.com', 'imap.163.com', 'imap.126.com', 'imap.yeah.net', 'imap.exmail.qq.com', 'imap.aliyun.com') -contains $imapHostLc) {
        $saslIrOff = 1
    }
    $imapUser = $email
    if (@('icloud.com', 'me.com', 'mac.com') -contains $domain -or $imapHostLc -eq 'imap.mail.me.com') {
        $imapUser = $email.Substring(0, $at)
    }

    $lines = New-Object System.Collections.Generic.List[string]
    [void]$lines.Add('# himalaya v3 configuration generated by the Neha email plugin.')
    [void]$lines.Add('# It stores no password; himalaya reads HIMALAYA_PASSWORD from the Vault.')
    [void]$lines.Add('[accounts.default]')
    [void]$lines.Add('default = true')
    [void]$lines.Add("email = `"$email`"")
    if (-not [string]::IsNullOrEmpty($displayName)) {
        [void]$lines.Add("display-name = `"$displayName`"")
    }
    [void]$lines.Add('message.send.save-copy = false')
    [void]$lines.Add("imap.server = `"$imapUrl`"")
    [void]$lines.Add("imap.sasl.plain.username = `"$imapUser`"")
    [void]$lines.Add("imap.sasl.plain.password.command = 'powershell -NoProfile -NonInteractive -Command `"Write-Output `$env:HIMALAYA_PASSWORD`"'")
    if ($imapId -eq 1) { [void]$lines.Add('imap.id.auto = true') }
    if ($saslIrOff -eq 1) { [void]$lines.Add('imap.sasl-ir = false') }
    if ($imapStarttls -eq 1) { [void]$lines.Add('imap.starttls = true') }
    [void]$lines.Add("smtp.server = `"$smtpUrl`"")
    [void]$lines.Add("smtp.sasl.plain.username = `"$email`"")
    [void]$lines.Add("smtp.sasl.plain.password.command = 'powershell -NoProfile -NonInteractive -Command `"Write-Output `$env:HIMALAYA_PASSWORD`"'")
    if ($smtpStarttls -eq 1) { [void]$lines.Add('smtp.starttls = true') }

    $cwd = (Get-Location).ProviderPath
    $tomlPath = Join-Path $cwd 'himalaya.toml'
    $tmp = Join-Path $cwd ('.himalaya.toml.' + [Guid]::NewGuid().ToString('N') + '.tmp')
    try {
        [System.IO.File]::WriteAllText($tmp, (($lines.ToArray()) -join "`n") + "`n", $script:Utf8)
        Move-Item -LiteralPath $tmp -Destination $tomlPath -Force
    } catch {
        if (Test-Path -LiteralPath $tmp) { Remove-Item -LiteralPath $tmp -Force -ErrorAction SilentlyContinue }
        Fail ("cannot write himalaya.toml: " + $_.Exception.Message)
    }

    $text = New-Object System.Collections.Generic.List[string]
    [void]$text.Add("wrote himalaya.toml for $email")
    [void]$text.Add('account: default')
    if ($imapId -eq 1) {
        [void]$text.Add("imap: $imapUrl (IMAP ID on)")
    } else {
        [void]$text.Add("imap: $imapUrl")
    }
    [void]$text.Add("smtp: $smtpUrl")
    [void]$text.Add('password: HIMALAYA_PASSWORD from the Vault (never stored in the file)')
    if (@('outlook.com', 'hotmail.com', 'live.com', 'msn.com') -contains $domain) {
        [void]$text.Add('note: Microsoft accounts require OAuth2/XOAUTH2 for IMAP/SMTP; password login is usually refused.')
    } elseif (@('gmail.com', 'googlemail.com') -contains $domain) {
        [void]$text.Add('note: Gmail needs an app password from a 2-Step Verification account.')
    }
    [void]$text.Add('next: save the app password in Vault as himalaya-password and grant it to this Bot')
    Write-Utf8 (($text.ToArray()) -join "`n")
    Write-Utf8 "`n"
}

function Cmd-Folders {
    param([string[]]$Argv)
    if ($null -ne $Argv -and $Argv.Length -ne 0) { Fail 'folders takes no arguments' }
    Invoke-HimalayaJson -SubArgs @('mailbox', 'list')
}

function Cmd-List {
    param([string[]]$Argv)
    if ($null -eq $Argv) { $Argv = @() }
    $folder = ''
    $page = '1'
    $pageSize = '25'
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
            '--page' {
                if ($i + 1 -ge $Argv.Length) { Fail '--page needs a value' }
                $page = [string]$Argv[$i + 1]
                if ([string]::IsNullOrEmpty($page)) { Fail '--page must not be empty' }
                $i += 2
                break
            }
            '--page-size' {
                if ($i + 1 -ge $Argv.Length) { Fail '--page-size needs a value' }
                $pageSize = [string]$Argv[$i + 1]
                if ([string]::IsNullOrEmpty($pageSize)) { Fail '--page-size must not be empty' }
                $i += 2
                break
            }
            default { Fail 'unknown argument for list (expected --folder, --page, --page-size)' }
        }
    }
    if (-not [string]::IsNullOrEmpty($folder)) {
        if (-not (Test-ValidMailbox $folder)) { Fail '--folder is not a valid mailbox name' }
    }
    if ($page -notmatch '^[1-9][0-9]{0,3}$' -or [int]$page -gt 1000) { Fail '--page must be an integer from 1 to 1000' }
    if ($pageSize -notmatch '^[1-9][0-9]?$' -or [int]$pageSize -gt 50) { Fail '--page-size must be an integer from 1 to 50' }
    $hargs = @('envelope', 'list')
    if (-not [string]::IsNullOrEmpty($folder)) { $hargs += "--mailbox=$folder" }
    $hargs += "--page=$page"
    $hargs += "--page-size=$pageSize"
    Invoke-HimalayaJson -SubArgs $hargs
}

function Cmd-Search {
    param([string[]]$Argv)
    if ($null -eq $Argv -or $Argv.Length -lt 1) { Fail 'search needs a query as its first argument' }
    $query = [string]$Argv[0]
    $folder = ''
    $page = '1'
    $pageSize = '25'
    $i = 1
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
            '--page' {
                if ($i + 1 -ge $Argv.Length) { Fail '--page needs a value' }
                $page = [string]$Argv[$i + 1]
                if ([string]::IsNullOrEmpty($page)) { Fail '--page must not be empty' }
                $i += 2
                break
            }
            '--page-size' {
                if ($i + 1 -ge $Argv.Length) { Fail '--page-size needs a value' }
                $pageSize = [string]$Argv[$i + 1]
                if ([string]::IsNullOrEmpty($pageSize)) { Fail '--page-size must not be empty' }
                $i += 2
                break
            }
            default { Fail 'unknown argument for search (expected a quoted query first, then --folder, --page, --page-size)' }
        }
    }
    if ([string]::IsNullOrEmpty($query)) { Fail 'search query must not be empty' }
    if ((Get-ByteLength $query) -gt 1024) { Fail 'search query is at most 1024 bytes' }
    if (-not (Test-SingleLine $query)) { Fail 'search query must be one line without control characters' }
    if (-not [string]::IsNullOrEmpty($folder)) {
        if (-not (Test-ValidMailbox $folder)) { Fail '--folder is not a valid mailbox name' }
    }
    if ($page -notmatch '^[1-9][0-9]{0,3}$' -or [int]$page -gt 1000) { Fail '--page must be an integer from 1 to 1000' }
    if ($pageSize -notmatch '^[1-9][0-9]?$' -or [int]$pageSize -gt 50) { Fail '--page-size must be an integer from 1 to 50' }
    $hargs = @('envelope', 'search')
    if (-not [string]::IsNullOrEmpty($folder)) { $hargs += "--mailbox=$folder" }
    $hargs += "--page=$page"
    $hargs += "--page-size=$pageSize"
    $hargs += '--'
    $hargs += $query
    Invoke-HimalayaJson -SubArgs $hargs
}

function Cmd-Read {
    param([string[]]$Argv)
    if ($null -eq $Argv -or $Argv.Length -lt 1) { Fail 'read needs a message id' }
    $id = [string]$Argv[0]
    $folder = ''
    $i = 1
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
            default { Fail 'unknown argument for read (expected <id>, then --folder)' }
        }
    }
    if (-not (Test-ValidMessageId $id)) { Fail 'read needs a valid message id' }
    if (-not [string]::IsNullOrEmpty($folder)) {
        if (-not (Test-ValidMailbox $folder)) { Fail '--folder is not a valid mailbox name' }
    }
    $hargs = @('message', 'read')
    if (-not [string]::IsNullOrEmpty($folder)) { $hargs += "--mailbox=$folder" }
    $hargs += '--'
    $hargs += $id
    $all = @('--config', $script:ConfigPath, '--json', '--log-level', 'error')
    $all += $hargs
    $r = Invoke-Himalaya -HArgs $all
    if ($r.Code -ne 0) {
        Write-Utf8 $r.Out
        Write-Err $r.Err
        exit $r.Code
    }
    $bytes = $script:Utf8.GetBytes($r.Out)
    if ($bytes.Length -le 24000) {
        Write-Utf8 $r.Out
        Write-Err $r.Err
        return
    }
    $cut = 24000
    while ($cut -gt 0 -and (([int]$bytes[$cut] -band 0xC0) -eq 0x80)) {
        $cut -= 1
    }
    $head = [System.Text.Encoding]::UTF8.GetString($bytes, 0, $cut)
    Write-Utf8 ($head + "`n...[truncated by the email plugin: $($bytes.Length) bytes total]`n")
    Write-Err $r.Err
}

# Reads himalaya's JSON attachment list strictly and returns the top-level
# attachment ids, mirroring mail-read.sh. Fails closed on invalid JSON, a
# document without an `attachments` array, an entry that is not an object or
# lacks a string `id`, and an id that is empty or carries a control character:
# a download without ids would fetch every attachment, so nothing less than a
# well-formed list may name what to download.
function Get-AttachmentIds {
    param([string]$Json)
    $refused = 'cannot read the attachment list; refusing to download'
    if ([string]::IsNullOrEmpty($Json)) { Fail $refused }
    $listing = $null
    try {
        $listing = ConvertFrom-Json -InputObject $Json -ErrorAction Stop
    } catch {
        Fail $refused
    }
    if ($null -eq $listing -or -not ($listing -is [System.Management.Automation.PSCustomObject])) { Fail $refused }
    $attachments = $listing.PSObject.Properties['attachments']
    if ($null -eq $attachments -or $null -eq $attachments.Value -or -not ($attachments.Value -is [System.Array])) { Fail $refused }
    $ids = New-Object System.Collections.Generic.List[string]
    foreach ($attachment in $attachments.Value) {
        if ($null -eq $attachment -or -not ($attachment -is [System.Management.Automation.PSCustomObject])) { Fail $refused }
        $idProperty = $attachment.PSObject.Properties['id']
        if ($null -eq $idProperty) { Fail $refused }
        $id = $idProperty.Value
        if ($null -eq $id -or -not ($id -is [string]) -or $id.Length -eq 0 -or -not (Test-SingleLine $id)) { Fail $refused }
        [void]$ids.Add($id)
    }
    return $ids.ToArray()
}

function Cmd-Attachments {
    param([string[]]$Argv)
    if ($null -eq $Argv -or $Argv.Length -lt 1) { Fail 'attachments needs a message id' }
    $id = [string]$Argv[0]
    $dir = 'attachments'
    $inline = $false
    $i = 1
    while ($i -lt $Argv.Length) {
        $a = [string]$Argv[$i]
        switch ($a) {
            '--dir' {
                if ($i + 1 -ge $Argv.Length) { Fail '--dir needs a value' }
                $dir = [string]$Argv[$i + 1]
                if ([string]::IsNullOrEmpty($dir)) { Fail '--dir must not be empty' }
                $i += 2
                break
            }
            '--inline' {
                $inline = $true
                $i += 1
                break
            }
            default { Fail 'unknown argument for attachments (expected <id>, then --dir, --inline)' }
        }
    }
    if (-not (Test-ValidMessageId $id)) { Fail 'attachments needs a valid message id' }
    if (-not (Test-ValidRelativeDir $dir)) { Fail '--dir must be a relative directory inside the working directory, without . or .. components' }
    if (-not (Test-DirInsideCwd $dir)) { Fail '--dir must not pass through a symbolic link or a file' }
    $dirPath = Join-Path (Get-Location).ProviderPath $dir
    try {
        [void][System.IO.Directory]::CreateDirectory($dirPath)
    } catch {
        Fail ("cannot create the attachment directory: " + $_.Exception.Message)
    }
    $listArgs = @('--config', $script:ConfigPath, '--json', '--log-level', 'error', 'attachment', 'list')
    if ($inline) { $listArgs += '--inline' }
    $listArgs += '--'
    $listArgs += $id
    $listResult = Invoke-Himalaya -HArgs $listArgs
    if ($listResult.Code -ne 0) {
        Write-Utf8 $listResult.Out
        Write-Err $listResult.Err
        exit $listResult.Code
    }
    # List the parts first so one message cannot download an unbounded set of
    # files. A download without ids would fetch every attachment, so a listing
    # that cannot be read strictly is refused instead of skipped.
    $attachmentIds = @(Get-AttachmentIds -Json $listResult.Out)
    if ($attachmentIds.Count -gt 32) {
        Fail "message has $($attachmentIds.Count) attachments; download is capped at 32"
    }
    $hargs = @('--config', $script:ConfigPath, '--json', '--log-level', 'error', 'attachment', 'download', "--dir=./$dir")
    if ($inline) { $hargs += '--inline' }
    $hargs += '--'
    $hargs += $id
    foreach ($attachmentId in $attachmentIds) { $hargs += $attachmentId }
    $download = Invoke-Himalaya -HArgs $hargs
    Write-Utf8 $download.Out
    Write-Err $download.Err
    if ($download.Code -ne 0) {
        exit $download.Code
    }
}

function Cmd-Draft {
    param([string[]]$Argv)
    if ($null -eq $Argv) { $Argv = @() }
    $to = ''
    $subject = ''
    $body = ''
    $folder = 'drafts'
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
            '--folder' {
                if ($i + 1 -ge $Argv.Length) { Fail '--folder needs a value' }
                $folder = [string]$Argv[$i + 1]
                if ([string]::IsNullOrEmpty($folder)) { Fail '--folder must not be empty' }
                $i += 2
                break
            }
            default { Fail 'unknown argument for draft (expected --to, --subject, --body, --folder)' }
        }
    }
    if ([string]::IsNullOrEmpty($to)) { Fail 'draft needs --to <address>' }
    $toClean = Normalize-EmailList $to
    if ($null -eq $toClean) { Fail 'draft --to must be a comma-separated list of bare email addresses' }
    if (-not [string]::IsNullOrEmpty($subject)) {
        if (-not (Test-SingleLine $subject)) { Fail 'draft --subject must be one line without control characters' }
        if ((Get-ByteLength $subject) -gt 998) { Fail 'draft --subject is at most 998 bytes' }
    }
    if (-not [string]::IsNullOrEmpty($body)) {
        if (-not (Test-Multiline $body)) { Fail 'draft --body contains a control character other than newline, carriage return, or tab' }
        if ((Get-ByteLength $body) -gt 16000) { Fail 'draft --body is at most 16000 bytes' }
    }
    if (-not (Test-HasNonspace $subject) -and -not (Test-HasNonspace $body)) {
        Fail 'draft needs a non-blank --subject or --body'
    }
    if (-not (Test-ValidMailbox $folder)) { Fail '--folder is not a valid mailbox name' }

    $bodyFile = ''
    $rawFile = [System.IO.Path]::GetTempFileName()
    try {
        $compose = @('--config', $script:ConfigPath, '--log-level', 'error', 'message', 'compose', "--to=$toClean")
        if (-not [string]::IsNullOrEmpty($subject)) { $compose += "--subject=$subject" }
        if (-not [string]::IsNullOrEmpty($body)) {
            $bodyFile = [System.IO.Path]::GetTempFileName()
            [System.IO.File]::WriteAllText($bodyFile, $body, $script:Utf8)
            $compose += "--body-file=$bodyFile"
        }
        $r = Invoke-Himalaya -HArgs $compose
        Write-Err $r.Err
        if ($r.Code -ne 0) {
            Write-Utf8 $r.Out
            exit $r.Code
        }
        [System.IO.File]::WriteAllText($rawFile, $r.Out, $script:Utf8)
        $add = @('--config', $script:ConfigPath, '--json', '--log-level', 'error', 'message', 'add', "--mailbox=$folder", '--flag', 'draft', '--', $rawFile)
        $r2 = Invoke-Himalaya -HArgs $add
        Write-Utf8 $r2.Out
        Write-Err $r2.Err
        if ($r2.Code -ne 0) {
            exit $r2.Code
        }
    } finally {
        if (-not [string]::IsNullOrEmpty($bodyFile) -and (Test-Path -LiteralPath $bodyFile)) {
            Remove-Item -LiteralPath $bodyFile -Force -ErrorAction SilentlyContinue
        }
        if (Test-Path -LiteralPath $rawFile) {
            Remove-Item -LiteralPath $rawFile -Force -ErrorAction SilentlyContinue
        }
    }
}

$all = @($args)
if ($all.Length -lt 1) {
    Fail 'missing command; expected init, folders, list, search, read, attachments, or draft'
}
$command = [string]$all[0]
$rest = @()
if ($all.Length -gt 1) {
    $rest = $all[1..($all.Length - 1)]
}
switch ($command) {
    'init' {
        Cmd-Init -Argv $rest
        break
    }
    'folders' {
        Require-Setup
        Cmd-Folders -Argv $rest
        break
    }
    'list' {
        Require-Setup
        Cmd-List -Argv $rest
        break
    }
    'search' {
        Require-Setup
        Cmd-Search -Argv $rest
        break
    }
    'read' {
        Require-Setup
        Cmd-Read -Argv $rest
        break
    }
    'attachments' {
        Require-Setup
        Cmd-Attachments -Argv $rest
        break
    }
    'draft' {
        Require-Setup
        Cmd-Draft -Argv $rest
        break
    }
    default {
        Fail 'unknown command; expected init, folders, list, search, read, attachments, or draft'
    }
}
