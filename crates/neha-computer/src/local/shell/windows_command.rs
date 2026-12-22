//! The pure Windows command planner.
//!
//! It is compiled on Windows and in Linux unit tests. Paths stay strings so
//! the tests exercise Windows drive-letter and separator rules rather than the
//! host platform's `Path` semantics.

use std::ffi::{OsStr, OsString};
#[cfg(windows)]
use std::path::Path;
#[cfg(windows)]
use tokio::process::Command;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;

#[cfg(windows)]
use super::script::TemporaryScript;
#[cfg(windows)]
use crate::action::ActionResult;

/// The safety limit for a complete Windows command line.
pub(super) const MAX_WINDOWS_COMMAND_LINE_UTF16: usize = 30_000;
/// The UTF-8 and plain-text rendering setup every pipe PowerShell command starts with.
pub(super) const POWERSHELL_UTF8_PREFIX: &str = "[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false); $OutputEncoding = [Text.UTF8Encoding]::new($false); if ($PSStyle) { $PSStyle.OutputRendering = 'PlainText' }; ";
/// The UTF-8 console encoding setup every ConPTY PowerShell session starts with.
///
/// Unlike pipe mode, ConPTY preserves ANSI/VT rendering (`$PSStyle` stays
/// untouched) and also sets `[Console]::InputEncoding` to UTF-8.
pub(super) const POWERSHELL_PTY_UTF8_PREFIX: &str = "[Console]::InputEncoding = [Text.UTF8Encoding]::new($false); [Console]::OutputEncoding = [Text.UTF8Encoding]::new($false); $OutputEncoding = [Text.UTF8Encoding]::new($false); ";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ShellProgram {
    Pwsh,
    WindowsPowerShell,
    Cmd,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum WindowsScriptKind {
    PowerShell,
    Python,
    JavaScript,
}

/// Classifies an allowed Windows skill script by file extension.
///
/// Only `.ps1`, `.py`, `.js`, `.mjs`, and `.cjs` are accepted; `.cmd`,
/// `.bat`, `.exe`, `.com`, `.vbs`, and extensionless files are refused.
pub(super) fn windows_script_kind(name: &str) -> Option<WindowsScriptKind> {
    let (stem, extension) = name.rsplit_once('.')?;
    if stem.is_empty() {
        return None;
    }
    if extension.eq_ignore_ascii_case("ps1") {
        Some(WindowsScriptKind::PowerShell)
    } else if extension.eq_ignore_ascii_case("py") {
        Some(WindowsScriptKind::Python)
    } else if extension.eq_ignore_ascii_case("js")
        || extension.eq_ignore_ascii_case("mjs")
        || extension.eq_ignore_ascii_case("cjs")
    {
        Some(WindowsScriptKind::JavaScript)
    } else {
        None
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct ShellEnvironment {
    pub(super) program_files: Option<String>,
    pub(super) program_w6432: Option<String>,
    pub(super) local_app_data: Option<String>,
    pub(super) path: Option<String>,
    pub(super) system_root: Option<String>,
    pub(super) comspec: Option<String>,
}

impl ShellEnvironment {
    #[cfg(windows)]
    pub(super) fn from_process() -> Self {
        Self {
            program_files: std::env::var("ProgramFiles").ok(),
            program_w6432: std::env::var("ProgramW6432").ok(),
            local_app_data: std::env::var("LOCALAPPDATA").ok(),
            path: std::env::var("PATH").ok(),
            system_root: std::env::var("SystemRoot").ok(),
            comspec: std::env::var("COMSPEC").ok(),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct ResolvedShell {
    pub(super) program: ShellProgram,
    pub(super) path: String,
}

/// Resolves the shell in trust order and only returns absolute local paths.
pub(super) fn resolve_shell(
    environment: &ShellEnvironment,
    is_file: &dyn Fn(&str) -> bool,
) -> Option<ResolvedShell> {
    if let Some(path) = environment
        .program_files
        .iter()
        .chain(environment.program_w6432.iter())
        .filter_map(|root| join_windows(root, &["PowerShell", "7", "pwsh.exe"]))
        .find(|path| is_file(path))
    {
        return Some(ResolvedShell {
            program: ShellProgram::Pwsh,
            path,
        });
    }
    if let Some(path) = environment.path.as_deref().and_then(|path| {
        path.split(';').find_map(|entry| {
            let entry = entry.trim();
            let entry = entry
                .strip_prefix('"')
                .and_then(|entry| entry.strip_suffix('"'))
                .unwrap_or(entry);
            if entry.is_empty() || !is_windows_absolute(entry) || is_windows_apps_path(entry) {
                return None;
            }
            join_windows(entry, &["pwsh.exe"]).filter(|path| is_file(path))
        })
    }) {
        return Some(ResolvedShell {
            program: ShellProgram::Pwsh,
            path,
        });
    }
    if let Some(path) = environment
        .system_root
        .as_deref()
        .and_then(|root| {
            join_windows(
                root,
                &["System32", "WindowsPowerShell", "v1.0", "powershell.exe"],
            )
        })
        .filter(|path| is_file(path))
    {
        return Some(ResolvedShell {
            program: ShellProgram::WindowsPowerShell,
            path,
        });
    }
    environment
        .system_root
        .as_deref()
        .and_then(|root| join_windows(root, &["System32", "cmd.exe"]))
        .filter(|path| is_file(path))
        .or_else(|| {
            environment
                .comspec
                .as_deref()
                .filter(|path| is_windows_absolute(path) && is_file(path))
                .map(str::to_owned)
        })
        .map(|path| ResolvedShell {
            program: ShellProgram::Cmd,
            path,
        })
}

fn join_windows(root: &str, parts: &[&str]) -> Option<String> {
    if !is_windows_absolute(root) {
        return None;
    }
    let mut path = root.trim_end_matches(['\\', '/']).to_owned();
    for part in parts {
        path.push('\\');
        path.push_str(part);
    }
    Some(path)
}

fn is_windows_absolute(path: &str) -> bool {
    let bytes = path.as_bytes();
    bytes.len() >= 3
        && bytes[0].is_ascii_alphanumeric()
        && bytes[1] == b':'
        && matches!(bytes[2], b'\\' | b'/')
}

fn is_windows_apps_path(path: &str) -> bool {
    path.split(['\\', '/'])
        .any(|component| component.eq_ignore_ascii_case("WindowsApps"))
}

fn has_exe_extension(path: &str) -> bool {
    path.rsplit_once('.')
        .is_some_and(|(stem, ext)| !stem.is_empty() && ext.eq_ignore_ascii_case("exe"))
}

/// Scans a semicolon-delimited Windows `PATH` for an absolute `.exe` file,
/// skipping relative entries and Microsoft Store `WindowsApps` stubs.
fn resolve_windows_exe_on_path(
    path_var: &str,
    names: &[&str],
    is_file: &dyn Fn(&str) -> bool,
) -> Option<String> {
    for entry in path_var.split(';') {
        let entry = entry.trim();
        let entry = entry
            .strip_prefix('"')
            .and_then(|entry| entry.strip_suffix('"'))
            .unwrap_or(entry);
        if entry.is_empty() || !is_windows_absolute(entry) || is_windows_apps_path(entry) {
            continue;
        }
        for name in names {
            if let Some(candidate) = join_windows(entry, &[name])
                && has_exe_extension(&candidate)
                && is_file(&candidate)
            {
                return Some(candidate);
            }
        }
    }
    None
}

/// Resolves an absolute Windows `python.exe` / `python3.exe` without `cmd.exe`.
///
/// Checks the verified Desktop-managed `office_python` first when supplied,
/// then scans `path_var` skipping Microsoft Store `WindowsApps` stubs.
pub(super) fn resolve_windows_python(
    office_python: Option<&str>,
    path_var: &str,
    is_file: &dyn Fn(&str) -> bool,
) -> Option<String> {
    if let Some(python) = office_python
        && is_windows_absolute(python)
        && has_exe_extension(python)
        && !is_windows_apps_path(python)
        && is_file(python)
    {
        return Some(python.to_owned());
    }
    resolve_windows_exe_on_path(path_var, &["python.exe", "python3.exe"], is_file)
}

/// Resolves an absolute Windows `node.exe` without `cmd.exe`.
///
/// Scans `path_var` skipping Microsoft Store `WindowsApps` stubs, then
/// falls back to the standard Node.js installation locations.
pub(super) fn resolve_windows_node(
    environment: &ShellEnvironment,
    path_var: &str,
    is_file: &dyn Fn(&str) -> bool,
) -> Option<String> {
    if let Some(found) = resolve_windows_exe_on_path(path_var, &["node.exe"], is_file) {
        return Some(found);
    }
    environment
        .program_files
        .iter()
        .chain(environment.program_w6432.iter())
        .filter_map(|root| join_windows(root, &["nodejs", "node.exe"]))
        .chain(
            environment
                .local_app_data
                .iter()
                .filter_map(|root| join_windows(root, &["Programs", "nodejs", "node.exe"])),
        )
        .find(|path| has_exe_extension(path) && !is_windows_apps_path(path) && is_file(path))
}

/// Wraps one command in the UTF-8/exit-code protocol used by PowerShell.
#[cfg(test)]
pub(super) fn powershell_script(command: &str) -> String {
    powershell_script_for_pty(command, false)
}

/// Wraps one command in the UTF-8/exit-code protocol used by PowerShell,
/// preserving VT rendering and setting UTF-8 console input when attached to
/// a ConPTY.
pub(super) fn powershell_script_for_pty(command: &str, pty: bool) -> String {
    let prefix = if pty {
        POWERSHELL_PTY_UTF8_PREFIX
    } else {
        POWERSHELL_UTF8_PREFIX
    };
    let encoded_command = STANDARD.encode(command.as_bytes());
    // A failed command with no native exit code has only one possible
    // result: 1. Return before Get-Command resolves the last command,
    // which can search PATH for a missing script.
    format!(
        "{prefix}$global:LASTEXITCODE = 0\n$nehaCommandText = [Text.Encoding]::UTF8.GetString([Convert]::FromBase64String('{encoded_command}'))\n$nehaTokens = $null; $nehaErrors = $null\n$nehaAst = [System.Management.Automation.Language.Parser]::ParseInput($nehaCommandText, [ref]$nehaTokens, [ref]$nehaErrors)\n$nehaLast = $nehaAst.EndBlock.Statements | Select-Object -Last 1\n{command}\n$nehaCommandSucceeded = $?\nif ($nehaCommandSucceeded) {{ exit 0 }}\nif ($global:LASTEXITCODE -eq 0) {{ exit 1 }}\n$nehaLastIsNative = $false\nif ($nehaLast -is [System.Management.Automation.Language.PipelineAst]) {{\n    $nehaLastCommand = $nehaLast.PipelineElements[-1]\n    if ($nehaLastCommand -is [System.Management.Automation.Language.CommandAst]) {{\n        $nehaName = $nehaLastCommand.GetCommandName()\n        if (-not $nehaName) {{\n            $nehaFirst = $nehaLastCommand.CommandElements[0]\n            if ($nehaFirst -is [System.Management.Automation.Language.VariableExpressionAst]) {{\n                $nehaName = $ExecutionContext.SessionState.PSVariable.GetValue($nehaFirst.VariablePath.UserPath)\n            }} elseif ($nehaFirst -is [System.Management.Automation.Language.StringConstantExpressionAst]) {{\n                $nehaName = $nehaFirst.Value\n            }} elseif ($nehaFirst -is [System.Management.Automation.Language.ExpandableStringExpressionAst]) {{\n                $nehaHasSubExpression = $false\n                foreach ($nehaNested in $nehaFirst.NestedExpressions) {{\n                    if ($nehaNested -is [System.Management.Automation.Language.SubExpressionAst]) {{ $nehaHasSubExpression = $true }}\n                }}\n                if (-not $nehaHasSubExpression) {{\n                    $nehaName = $ExecutionContext.InvokeCommand.ExpandString($nehaFirst.Value)\n                }}\n            }}\n        }}\n        if ($nehaName -is [string] -and $nehaName) {{\n            $nehaCommand = Get-Command -Name $nehaName -ErrorAction SilentlyContinue | Select-Object -First 1\n            if ($nehaCommand -is [System.Management.Automation.AliasInfo]) {{ $nehaCommand = $nehaCommand.ResolvedCommand }}\n            $nehaLastIsNative = $nehaCommand.CommandType -eq 'Application'\n        }}\n    }}\n}}\nif ($nehaLastIsNative -and $global:LASTEXITCODE -ne 0) {{ exit $global:LASTEXITCODE }}\nexit 1"
    )
}

/// Encodes a PowerShell script as the UTF-16LE Base64 `-EncodedCommand` wants.
pub(super) fn encode_powershell_command(script: &str) -> String {
    let mut bytes = Vec::with_capacity(script.encode_utf16().count() * 2);
    for unit in script.encode_utf16() {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    STANDARD.encode(bytes)
}

#[cfg(test)]
pub(super) fn powershell_encoded_argv(encoded: &str) -> Vec<String> {
    powershell_encoded_argv_for_pty(encoded, false)
}

pub(super) fn powershell_encoded_argv_for_pty(encoded: &str, pty: bool) -> Vec<String> {
    let mut argv = vec!["-NoLogo".to_owned(), "-NoProfile".to_owned()];
    if !pty {
        argv.push("-NonInteractive".to_owned());
    }
    argv.extend([
        "-ExecutionPolicy".to_owned(),
        "Bypass".to_owned(),
        "-EncodedCommand".to_owned(),
        encoded.to_owned(),
    ]);
    argv
}

#[cfg(test)]
pub(super) fn powershell_file_argv(path: &str) -> Vec<String> {
    powershell_file_argv_for_pty(path, false)
}

pub(super) fn powershell_file_argv_for_pty(path: &str, pty: bool) -> Vec<String> {
    let mut argv = vec!["-NoLogo".to_owned(), "-NoProfile".to_owned()];
    if !pty {
        argv.push("-NonInteractive".to_owned());
    }
    argv.extend([
        "-ExecutionPolicy".to_owned(),
        "Bypass".to_owned(),
        "-File".to_owned(),
        path.to_owned(),
    ]);
    argv
}

/// Adds the BOM PowerShell 5.1 needs to read generated UTF-8 files.
pub(super) fn powershell_file_bytes(script: &str) -> Vec<u8> {
    let mut bytes = vec![0xef, 0xbb, 0xbf];
    bytes.extend_from_slice(script.as_bytes());
    bytes
}

/// The fixed `-File` wrapper that keeps host argument binding away from
/// skill arguments such as a trailing `-label:`.
pub(super) const WINDOWS_SCRIPT_WRAPPER: &str = "[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false); $OutputEncoding = [Text.UTF8Encoding]::new($false); if ($PSStyle) { $PSStyle.OutputRendering = 'PlainText' };\n$nehaArgs = @(Get-Content -LiteralPath $env:NEHA_SCRIPT_ARGS -ErrorAction Stop | ForEach-Object { [Text.Encoding]::UTF8.GetString([Convert]::FromBase64String($_)) })\n& $env:NEHA_SCRIPT_PATH @nehaArgs\n$nehaSucceeded = $?\nif (-not $nehaSucceeded) {\n    if ($null -ne $LASTEXITCODE -and $LASTEXITCODE -ne 0) { exit $LASTEXITCODE }\n    exit 1\n}\nexit 0";

/// Writes one Base64(UTF-8) argument per line for the fixed wrapper.
pub(super) fn script_arguments_file(arguments: &[String]) -> Vec<u8> {
    let mut file = String::new();
    for argument in arguments {
        file.push_str(&STANDARD.encode(argument.as_bytes()));
        file.push('\n');
    }
    file.into_bytes()
}

pub(super) fn cmd_command(command: &str) -> String {
    format!("chcp 65001>nul & {command}")
}

/// Formats one Win32 `lpCommandLine` string for `CreateProcessW`.
pub(in super::super) fn build_windows_command_line(program: &str, arguments: &[String]) -> String {
    let mut line = String::new();
    // Windows always quotes argv[0], even when the path has no spaces.
    append_windows_argument(&mut line, program, true);
    for argument in arguments {
        line.push(' ');
        append_windows_argument(&mut line, argument, false);
    }
    line
}

/// The length of the final Windows command line, including its terminator.
pub(super) fn command_line_utf16_len(program: &str, arguments: &[String]) -> usize {
    build_windows_command_line(program, arguments)
        .encode_utf16()
        .count()
        + 1
}

fn os_str_to_utf16(value: &OsStr) -> Vec<u16> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt as _;
        value.encode_wide().collect()
    }
    #[cfg(not(windows))]
    {
        value.to_string_lossy().encode_utf16().collect()
    }
}

fn fold_windows_env_key(units: &[u16]) -> Vec<u16> {
    // Windows compares environment keys case-insensitively using Unicode
    // ordinal uppercasing; ASCII folding handles the common case and
    // `char::to_uppercase` handles non-ASCII BMP characters.
    let decoded = String::from_utf16_lossy(units);
    decoded.to_uppercase().encode_utf16().collect()
}

/// Builds a `CREATE_UNICODE_ENVIRONMENT` UTF-16 block sorted
/// case-insensitively by variable name, terminated by a double NUL.
pub(in super::super) fn build_windows_environment_block(
    host_vars: &[(OsString, OsString)],
    env_clear: bool,
    env_remove: &[OsString],
    overrides: &[(OsString, OsString)],
) -> Vec<u16> {
    use std::collections::BTreeMap;

    let mut map: BTreeMap<Vec<u16>, (Vec<u16>, Vec<u16>)> = BTreeMap::new();
    let insert_entry =
        |map: &mut BTreeMap<Vec<u16>, (Vec<u16>, Vec<u16>)>, key: &OsStr, value: &OsStr| {
            let key_wide = os_str_to_utf16(key);
            let value_wide = os_str_to_utf16(value);
            if key_wide.is_empty()
                || key_wide.contains(&0)
                || key_wide.contains(&(b'=' as u16))
                || value_wide.contains(&0)
            {
                return;
            }
            let sort_key = fold_windows_env_key(&key_wide);
            map.insert(sort_key, (key_wide, value_wide));
        };

    if !env_clear {
        for (key, value) in host_vars {
            insert_entry(&mut map, key, value);
        }
        for key in env_remove {
            let sort_key = fold_windows_env_key(&os_str_to_utf16(key));
            map.remove(&sort_key);
        }
    }
    for (key, value) in overrides {
        insert_entry(&mut map, key, value);
    }

    let mut block = Vec::new();
    if map.is_empty() {
        block.push(0);
        block.push(0);
        return block;
    }
    for (_, (key, value)) in map {
        block.extend_from_slice(&key);
        block.push(b'=' as u16);
        block.extend_from_slice(&value);
        block.push(0);
    }
    block.push(0);
    block
}

fn append_windows_argument(line: &mut String, argument: &str, force_quote: bool) {
    let quoted = force_quote
        || argument.is_empty()
        || argument
            .chars()
            .any(|character| matches!(character, ' ' | '\t' | '\r' | '\n' | '"'));
    if quoted {
        line.push('"');
    }
    let mut backslashes = 0;
    for character in argument.chars() {
        match character {
            '\\' => backslashes += 1,
            '"' => {
                line.push_str(&"\\".repeat(backslashes * 2 + 1));
                line.push('"');
                backslashes = 0;
            }
            _ => {
                line.push_str(&"\\".repeat(backslashes));
                line.push(character);
                backslashes = 0;
            }
        }
    }
    if quoted {
        line.push_str(&"\\".repeat(backslashes * 2));
        line.push('"');
    } else {
        line.push_str(&"\\".repeat(backslashes));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn environment() -> ShellEnvironment {
        ShellEnvironment {
            program_files: Some("C:\\Program Files".to_owned()),
            path: Some(
                "C:\\Users\\me\\AppData\\Local\\Microsoft\\WindowsApps;C:\\Tools".to_owned(),
            ),
            system_root: Some("C:\\Windows".to_owned()),
            comspec: Some("C:\\Windows\\System32\\cmd.exe".to_owned()),
            ..ShellEnvironment::default()
        }
    }

    #[test]
    fn resolution_prefers_the_program_files_pwsh_install() {
        let expected = "C:\\Program Files\\PowerShell\\7\\pwsh.exe";
        let resolved = resolve_shell(&environment(), &|path| {
            [
                expected,
                "C:\\Users\\me\\AppData\\Local\\Microsoft\\WindowsApps\\pwsh.exe",
                "C:\\Tools\\pwsh.exe",
            ]
            .contains(&path)
        })
        .unwrap();
        assert_eq!(resolved.program, ShellProgram::Pwsh);
        assert_eq!(resolved.path, expected);
    }

    #[test]
    fn resolution_skips_windowsapps_and_uses_an_absolute_path_entry() {
        let expected = "C:\\Tools\\pwsh.exe";
        let resolved = resolve_shell(&environment(), &|path| {
            [
                "C:\\Users\\me\\AppData\\Local\\Microsoft\\WindowsApps\\pwsh.exe",
                expected,
            ]
            .contains(&path)
        })
        .unwrap();
        assert_eq!(resolved.program, ShellProgram::Pwsh);
        assert_eq!(resolved.path, expected);
    }

    #[test]
    fn resolution_falls_back_to_windows_powershell_then_cmd() {
        let powershell = "C:\\Windows\\System32\\WindowsPowerShell\\v1.0\\powershell.exe";
        let resolved = resolve_shell(&environment(), &|path| path == powershell).unwrap();
        assert_eq!(resolved.program, ShellProgram::WindowsPowerShell);
        assert_eq!(resolved.path, powershell);

        let resolved = resolve_shell(&environment(), &|path| {
            path == "C:\\Windows\\System32\\cmd.exe"
        })
        .unwrap();
        assert_eq!(resolved.program, ShellProgram::Cmd);
        assert_eq!(resolved.path, "C:\\Windows\\System32\\cmd.exe");
    }

    #[test]
    fn resolution_ignores_relative_path_entries() {
        let mut environment = environment();
        environment.program_files = None;
        environment.path = Some("tools;C:\\Tools".to_owned());
        let resolved = resolve_shell(&environment, &|path| {
            path == "tools\\pwsh.exe"
                || path == "C:\\Windows\\System32\\WindowsPowerShell\\v1.0\\powershell.exe"
        })
        .unwrap();
        assert_eq!(resolved.program, ShellProgram::WindowsPowerShell);
    }

    #[test]
    fn resolution_tries_program_w6432_when_program_files_has_no_pwsh() {
        let mut environment = environment();
        environment.program_w6432 = Some("D:\\Native Program Files".to_owned());
        let expected = "D:\\Native Program Files\\PowerShell\\7\\pwsh.exe";
        let resolved = resolve_shell(&environment, &|path| path == expected).unwrap();
        assert_eq!(resolved.program, ShellProgram::Pwsh);
        assert_eq!(resolved.path, expected);
    }

    #[test]
    fn powershell_parses_the_last_command_and_keeps_exit_state() {
        let command = "#requires -Version 5.1\nparam([string]$name)";
        let script = powershell_script(command);
        assert!(script.starts_with(POWERSHELL_UTF8_PREFIX));
        assert!(script.contains("$global:LASTEXITCODE = 0"));
        assert!(script.contains(&format!(
            "FromBase64String('{}')",
            STANDARD.encode(command.as_bytes())
        )));
        assert!(script.contains("[System.Management.Automation.Language.Parser]::ParseInput"));
        assert!(script.contains("AliasInfo"));
        assert!(script.contains("ResolvedCommand"));
        assert!(script.contains("VariableExpressionAst"));
        assert!(script.contains("StringConstantExpressionAst"));
        assert!(script.contains("ExpandableStringExpressionAst"));
        assert!(script.contains("InvokeCommand.ExpandString"));
        assert!(script.contains("NestedExpressions"));
        assert!(script.contains("SubExpressionAst"));
        assert!(script.contains("PSVariable.GetValue"));
        assert!(script.contains("CommandType -eq 'Application'"));
        assert!(script.contains("if ($global:LASTEXITCODE -eq 0) { exit 1 }"));
        assert!(script.contains("if (-not $nehaName) {"));
        assert!(script.contains(command));
        assert!(script.contains("$nehaCommandSucceeded = $?"));
        assert!(!script.contains("& {"));
        assert!(!script.contains("catch"));
        assert!(script.contains("if ($nehaCommandSucceeded) { exit 0 }"));
        assert!(script.contains(
            "if ($nehaLastIsNative -and $global:LASTEXITCODE -ne 0) { exit $global:LASTEXITCODE }"
        ));
        assert!(script.ends_with("exit 1"));
    }

    #[test]
    fn encoded_command_is_base64_utf16le_and_checks_the_final_line_length() {
        let script = powershell_script("Write-Output '你好'");
        let encoded = encode_powershell_command(&script);
        let bytes = STANDARD.decode(&encoded).unwrap();
        let units: Vec<u16> = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| u16::from_le_bytes(*pair))
            .collect();
        assert_eq!(String::from_utf16(&units).unwrap(), script);

        let program = "C:\\pwsh.exe";
        let arguments = powershell_encoded_argv(&"a".repeat(10));
        assert_eq!(command_line_utf16_len(program, &arguments), 100);
        assert_eq!(
            command_line_utf16_len("C:\\💡.exe", &["x".to_owned()]),
            "C:\\💡.exe".encode_utf16().count() + 5
        );
    }

    #[test]
    fn a_long_encoded_command_uses_the_file_argv_instead() {
        let program = "C:\\Program Files\\PowerShell\\7\\pwsh.exe";
        let short = powershell_script("Write-Output ok");
        let short_arguments = powershell_encoded_argv(&encode_powershell_command(&short));
        assert!(
            command_line_utf16_len(program, &short_arguments) <= MAX_WINDOWS_COMMAND_LINE_UTF16
        );

        let long = powershell_script(&format!("Write-Output '{}'", "x".repeat(25_000)));
        let long_arguments = powershell_encoded_argv(&encode_powershell_command(&long));
        assert!(command_line_utf16_len(program, &long_arguments) > MAX_WINDOWS_COMMAND_LINE_UTF16);
        assert_eq!(
            powershell_file_argv("C:\\Temp\\neha-command.ps1"),
            [
                "-NoLogo",
                "-NoProfile",
                "-NonInteractive",
                "-ExecutionPolicy",
                "Bypass",
                "-File",
                "C:\\Temp\\neha-command.ps1",
            ]
        );
    }

    #[test]
    fn both_powershell_modes_bypass_execution_policy_only_for_the_process() {
        let encoded = powershell_encoded_argv("encoded");
        assert_eq!(
            &encoded[..6],
            [
                "-NoLogo",
                "-NoProfile",
                "-NonInteractive",
                "-ExecutionPolicy",
                "Bypass",
                "-EncodedCommand"
            ]
        );
        assert_eq!(encoded[6], "encoded");

        let file = powershell_file_argv("C:\\Temp\\command.ps1");
        assert_eq!(
            &file[..6],
            [
                "-NoLogo",
                "-NoProfile",
                "-NonInteractive",
                "-ExecutionPolicy",
                "Bypass",
                "-File"
            ]
        );
        assert_eq!(file[6], "C:\\Temp\\command.ps1");
    }

    #[test]
    fn script_wrapper_uses_runtime_exit_policy_and_base64_arguments() {
        assert!(WINDOWS_SCRIPT_WRAPPER.starts_with("[Console]::OutputEncoding"));
        assert!(
            WINDOWS_SCRIPT_WRAPPER
                .contains("Get-Content -LiteralPath $env:NEHA_SCRIPT_ARGS -ErrorAction Stop")
        );
        assert!(WINDOWS_SCRIPT_WRAPPER.contains("& $env:NEHA_SCRIPT_PATH @nehaArgs"));
        assert!(WINDOWS_SCRIPT_WRAPPER.contains("$nehaSucceeded = $?"));
        assert!(WINDOWS_SCRIPT_WRAPPER.contains(
            "if ($null -ne $LASTEXITCODE -and $LASTEXITCODE -ne 0) { exit $LASTEXITCODE }"
        ));
        assert!(
            WINDOWS_SCRIPT_WRAPPER
                .find("if (-not $nehaSucceeded)")
                .unwrap()
                < WINDOWS_SCRIPT_WRAPPER.find("exit 0").unwrap()
        );

        let arguments = vec![
            "O’Brien".to_owned(),
            "a\"b".to_owned(),
            "c'd".to_owned(),
            "2025-01-02T03:04:05Z".to_owned(),
            "中文参数".to_owned(),
            "two words".to_owned(),
            "first\nsecond".to_owned(),
            "-label:".to_owned(),
        ];
        let file = script_arguments_file(&arguments);
        let lines: Vec<&str> = std::str::from_utf8(&file).unwrap().lines().collect();
        assert_eq!(lines.len(), arguments.len());
        for (line, argument) in lines.into_iter().zip(&arguments) {
            let decoded = STANDARD.decode(line).unwrap();
            assert_eq!(String::from_utf8(decoded).unwrap(), *argument);
        }
    }

    #[test]
    fn generated_powershell_files_have_a_utf8_bom() {
        let bytes = powershell_file_bytes("Write-Output ok");
        assert_eq!(&bytes[..3], &[0xef, 0xbb, 0xbf]);
        assert_eq!(&bytes[3..], b"Write-Output ok");
    }

    #[test]
    fn cmd_fallback_switches_the_code_page_before_the_command() {
        assert_eq!(cmd_command("echo 你好"), "chcp 65001>nul & echo 你好");
    }

    #[test]
    fn pty_powershell_keeps_vt_rendering_and_drops_non_interactive() {
        let script = powershell_script_for_pty("Write-Output ok", true);
        assert!(script.starts_with(POWERSHELL_PTY_UTF8_PREFIX));
        assert!(script.contains("[Console]::InputEncoding"));
        assert!(script.contains("[Console]::OutputEncoding"));
        assert!(!script.contains("PlainText"));

        let encoded = powershell_encoded_argv_for_pty("abc", true);
        assert!(!encoded.iter().any(|arg| arg == "-NonInteractive"));
        assert_eq!(
            encoded,
            [
                "-NoLogo",
                "-NoProfile",
                "-ExecutionPolicy",
                "Bypass",
                "-EncodedCommand",
                "abc",
            ]
        );

        let file = powershell_file_argv_for_pty("C:\\Temp\\cmd.ps1", true);
        assert!(!file.iter().any(|arg| arg == "-NonInteractive"));
        assert_eq!(
            file,
            [
                "-NoLogo",
                "-NoProfile",
                "-ExecutionPolicy",
                "Bypass",
                "-File",
                "C:\\Temp\\cmd.ps1",
            ]
        );
    }

    #[test]
    fn windows_environment_block_sorts_deduplicates_and_terminates() {
        let decode = |block: &[u16]| -> Vec<String> {
            assert!(block.ends_with(&[0, 0]) || block == [0, 0]);
            let trimmed = &block[..block.len().saturating_sub(1)];
            trimmed
                .split(|unit| *unit == 0)
                .filter(|entry| !entry.is_empty())
                .map(String::from_utf16_lossy)
                .collect()
        };

        let host = vec![
            (OsString::from("path"), OsString::from("C:\\Windows")),
            (OsString::from("NEHA_SECRET"), OsString::from("hidden")),
            (OsString::from("Alpha"), OsString::from("1")),
        ];
        let block = build_windows_environment_block(
            &host,
            false,
            &[OsString::from("neha_secret")],
            &[
                (OsString::from("PATH"), OsString::from("C:\\Tools")),
                (OsString::from("TERM"), OsString::from("xterm-256color")),
            ],
        );
        assert_eq!(
            decode(&block),
            vec![
                "Alpha=1".to_owned(),
                "PATH=C:\\Tools".to_owned(),
                "TERM=xterm-256color".to_owned(),
            ]
        );

        let cleared = build_windows_environment_block(
            &host,
            true,
            &[],
            &[(OsString::from("HOME"), OsString::from("C:\\Work"))],
        );
        assert_eq!(decode(&cleared), vec!["HOME=C:\\Work".to_owned()]);

        let empty = build_windows_environment_block(&host, true, &[], &[]);
        assert_eq!(empty, vec![0, 0]);
    }

    #[test]
    fn windows_skill_script_allowlist_and_interpreter_resolution() {
        assert_eq!(
            windows_script_kind("run.ps1"),
            Some(WindowsScriptKind::PowerShell)
        );
        assert_eq!(
            windows_script_kind("RUN.PS1"),
            Some(WindowsScriptKind::PowerShell)
        );
        assert_eq!(
            windows_script_kind("tool.py"),
            Some(WindowsScriptKind::Python)
        );
        assert_eq!(
            windows_script_kind("tool.js"),
            Some(WindowsScriptKind::JavaScript)
        );
        assert_eq!(
            windows_script_kind("tool.mjs"),
            Some(WindowsScriptKind::JavaScript)
        );
        assert_eq!(
            windows_script_kind("tool.cjs"),
            Some(WindowsScriptKind::JavaScript)
        );
        for rejected in [
            "run.cmd", "run.bat", "tool.exe", "tool.com", "tool.vbs", "noext", ".ps1", ".py", ".js",
        ] {
            assert_eq!(
                windows_script_kind(rejected),
                None,
                "{rejected} must be rejected"
            );
        }

        let office = "C:\\Users\\me\\.neha\\runtime\\office\\Scripts\\python.exe";
        let store_stub = "C:\\Users\\me\\AppData\\Local\\Microsoft\\WindowsApps\\python.exe";
        let real_py = "C:\\Python312\\python.exe";
        let py_path =
            "relative\\bin;C:\\Users\\me\\AppData\\Local\\Microsoft\\WindowsApps;C:\\Python312";

        // Office Python wins when present and valid.
        assert_eq!(
            resolve_windows_python(Some(office), py_path, &|p| {
                [office, store_stub, real_py].contains(&p)
            }),
            Some(office.to_owned())
        );
        // Otherwise skip WindowsApps stub and relative entries, use real PATH python.exe.
        assert_eq!(
            resolve_windows_python(None, py_path, &|p| {
                [store_stub, real_py, "relative\\bin\\python.exe"].contains(&p)
            }),
            Some(real_py.to_owned())
        );
        // Store stub alone never resolves.
        assert_eq!(
            resolve_windows_python(None, py_path, &|p| p == store_stub),
            None
        );

        // Node resolution skips WindowsApps and falls back to standard install dirs.
        let mut env = environment();
        env.local_app_data = Some("C:\\Users\\me\\AppData\\Local".to_owned());
        let store_node = "C:\\Users\\me\\AppData\\Local\\Microsoft\\WindowsApps\\node.exe";
        let pf_node = "C:\\Program Files\\nodejs\\node.exe";
        let local_node = "C:\\Users\\me\\AppData\\Local\\Programs\\nodejs\\node.exe";
        assert_eq!(
            resolve_windows_node(
                &env,
                "C:\\Users\\me\\AppData\\Local\\Microsoft\\WindowsApps",
                &|p| [store_node, pf_node].contains(&p)
            ),
            Some(pf_node.to_owned())
        );
        assert_eq!(
            resolve_windows_node(&env, "", &|p| p == local_node),
            Some(local_node.to_owned())
        );
        // `.cmd` / `.bat` shims are never accepted as interpreters.
        assert_eq!(
            resolve_windows_node(&env, "C:\\Tools", &|p| p == "C:\\Tools\\node.cmd"),
            None
        );
    }
}

#[cfg(windows)]
pub(super) fn windows_shell_spec(
    command: &str,
    pty: bool,
) -> Result<(String, Vec<String>, Option<TemporaryScript>), ActionResult> {
    use self::{
        MAX_WINDOWS_COMMAND_LINE_UTF16, ShellEnvironment, ShellProgram, cmd_command,
        command_line_utf16_len, encode_powershell_command, powershell_encoded_argv_for_pty,
        powershell_file_argv_for_pty, powershell_file_bytes, powershell_script_for_pty,
        resolve_shell,
    };

    let environment = ShellEnvironment::from_process();
    let resolved = resolve_shell(&environment, &|path| Path::new(path).is_file())
        .ok_or_else(|| ActionResult::failed("cannot find an absolute Windows shell executable"))?;
    let mut temporary_script = None;
    let arguments = match resolved.program {
        ShellProgram::Pwsh | ShellProgram::WindowsPowerShell => {
            let script = powershell_script_for_pty(command, pty);
            let encoded = encode_powershell_command(&script);
            let encoded_args = powershell_encoded_argv_for_pty(&encoded, pty);
            if command_line_utf16_len(&resolved.path, &encoded_args)
                <= MAX_WINDOWS_COMMAND_LINE_UTF16
            {
                encoded_args
            } else {
                // PowerShell 5.1 reads a BOM-less UTF-8 `-File` as the local
                // ANSI code page. The marker is part of this generated file,
                // not of a skill script's verified bytes.
                let file =
                    TemporaryScript::create("neha-command.ps1", &powershell_file_bytes(&script))
                        .map_err(ActionResult::failed)?;
                let Some(path) = file.path().to_str() else {
                    return Err(ActionResult::failed(
                        "the temporary PowerShell path is not valid UTF-8",
                    ));
                };
                let path = path.to_owned();
                temporary_script = Some(file);
                powershell_file_argv_for_pty(&path, pty)
            }
        }
        ShellProgram::Cmd => vec![
            "/D".to_owned(),
            "/S".to_owned(),
            "/C".to_owned(),
            cmd_command(command),
        ],
    };
    Ok((resolved.path, arguments, temporary_script))
}

#[cfg(windows)]
pub(super) fn windows_shell(
    command: &str,
    root: &Path,
) -> Result<(Command, Option<TemporaryScript>), ActionResult> {
    let (program, arguments, temporary_script) = windows_shell_spec(command, false)?;
    let mut process = Command::new(&program);
    process.current_dir(root).args(arguments);
    Ok((process, temporary_script))
}

/// The `CreateProcess` flag that starts the child suspended.
#[cfg(windows)]
pub(super) const CREATE_SUSPENDED: u32 = 0x0000_0004;

/// The `CreateProcess` flag that puts the child in its own process group.
#[cfg(windows)]
pub(super) const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
