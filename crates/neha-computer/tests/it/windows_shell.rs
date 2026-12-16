//! Native Windows behaviour of a Local Computer: real PowerShell and `cmd`
//! shells, skill scripts, file tools, and process-tree cleanup.

use neha_computer::test_support::request_access;
use neha_computer::{Action, ActionStatus, ComputerRuntime, LocalRuntime};
use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, HANDLE, WAIT_FAILED, WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows_sys::Win32::Storage::FileSystem::SYNCHRONIZE;
use windows_sys::Win32::System::Threading::{
    OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, WaitForSingleObject,
};

#[tokio::test]
async fn the_managed_runtime_runs_powershell_and_keeps_files_in_the_folder() {
    let folder = tempfile::tempdir().unwrap();
    let runtime = LocalRuntime::machine_with_hidden(folder.path(), Vec::new()).unwrap();

    let shell = runtime
        .execute(Action::Shell {
            command: "Write-Output hello".to_owned(),
        })
        .await;
    assert_eq!(shell.status, ActionStatus::Succeeded, "{shell:?}");
    assert!(shell.output.text.contains("hello"), "{shell:?}");

    let write = runtime
        .execute(Action::WriteFile {
            path: "note.txt".to_owned(),
            content: "kept".to_owned(),
        })
        .await;
    assert_eq!(write.status, ActionStatus::Succeeded, "{write:?}");

    let read = runtime
        .execute(Action::ReadFile {
            path: "note.txt".to_owned(),
        })
        .await;
    assert_eq!(read.status, ActionStatus::Succeeded, "{read:?}");
    assert_eq!(read.output.text, "kept");
}

#[tokio::test]
async fn windows_shell_uses_the_common_environment_and_stdio_path() {
    const DAEMON_MARKER: &str = "NEHA_WINDOWS_DAEMON_MARKER";
    // SAFETY: this test changes one uniquely named environment variable and
    // removes it before returning; no other test reads or writes this name.
    unsafe { std::env::set_var(DAEMON_MARKER, "daemon-secret") };
    let folder = tempfile::tempdir().unwrap();
    let runtime = LocalRuntime::new(folder.path().join("workspace"))
        .unwrap()
        .with_env(vec![(
            "NEHA_WINDOWS_INJECTED".to_owned(),
            "visible".to_owned(),
        )]);
    let result = runtime
        .execute(Action::Shell {
            command: "Write-Output $env:NEHA_WINDOWS_INJECTED; if ($null -ne $env:NEHA_WINDOWS_DAEMON_MARKER) { Write-Output 'daemon-leak' } else { Write-Output 'daemon-hidden' }".to_owned(),
        })
        .await;
    unsafe { std::env::remove_var(DAEMON_MARKER) };
    assert_eq!(result.status, ActionStatus::Succeeded, "{result:?}");
    assert!(result.output.text.contains("visible"), "{result:?}");
    assert!(result.output.text.contains("daemon-hidden"), "{result:?}");
    assert!(!result.output.text.contains("daemon-leak"), "{result:?}");
    assert!(!result.output.text.contains("daemon-secret"), "{result:?}");
}

#[tokio::test]
async fn cancelling_a_long_shell_ends_it() {
    use std::sync::Arc;
    use std::time::Duration;

    let folder = tempfile::tempdir().unwrap();
    let runtime = Arc::new(LocalRuntime::machine_with_hidden(folder.path(), Vec::new()).unwrap());
    let running = {
        let runtime = Arc::clone(&runtime);
        tokio::spawn(async move {
            runtime
                .execute(Action::Shell {
                    command: "Start-Sleep -Seconds 30".to_owned(),
                })
                .await
        })
    };
    // Setup wait, not the behavior under test: a cold runner can take a
    // moment to start the fenced shell.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    let mut cancelled = false;
    while tokio::time::Instant::now() < deadline {
        if runtime.cancel_in_flight() {
            cancelled = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(cancelled, "the shell should be in flight");
    let result = tokio::time::timeout(Duration::from_secs(5), running)
        .await
        .expect("the cancelled shell must settle")
        .unwrap();
    assert_eq!(result.status, ActionStatus::Failed, "{result:?}");
}

/// A managed Windows Computer runs a skill script and removes its staged file.
#[tokio::test]
async fn windows_runs_skill_scripts_and_cleans_them_up() {
    let directory = tempfile::tempdir().unwrap();
    let runtime = LocalRuntime::new(directory.path().join("workspace")).unwrap();
    let result = runtime
        .execute(Action::RunScript {
            name: "test.ps1".to_owned(),
            content: "[IO.File]::WriteAllText('script-path.txt', $MyInvocation.MyCommand.Path)\nWrite-Output $args[0]\nexit 0\n"
                .to_owned(),
            arguments: vec!["script-ok".to_owned()],
        })
        .await;
    assert_eq!(result.status, ActionStatus::Succeeded, "{result:?}");
    assert!(result.output.text.contains("script-ok"), "{result:?}");
    let staged = wait_for_script_path(runtime.workspace()).await;
    assert!(!staged.exists(), "the staged script must be removed");
}

#[tokio::test]
async fn windows_refuses_non_powershell_skill_scripts() {
    let directory = tempfile::tempdir().unwrap();
    let runtime = LocalRuntime::new(directory.path().join("workspace")).unwrap();
    for name in ["test.cmd", "test.bat", "tool.exe"] {
        let result = runtime
            .execute(Action::RunScript {
                name: name.to_owned(),
                content: "echo no".to_owned(),
                arguments: Vec::new(),
            })
            .await;
        assert_eq!(result.status, ActionStatus::Failed, "{result:?}");
        assert_eq!(result.output.text, "a Windows skill script must be a .ps1");
    }
}

#[tokio::test]
async fn windows_skill_script_arguments_keep_their_exact_text() {
    let directory = tempfile::tempdir().unwrap();
    let runtime = LocalRuntime::new(directory.path().join("workspace")).unwrap();
    let arguments = vec![
        "O’Brien".to_owned(),
        "a\"b".to_owned(),
        "c'd".to_owned(),
        "two words".to_owned(),
        "中文参数".to_owned(),
        "2025-01-02T03:04:05Z".to_owned(),
        "first\nsecond".to_owned(),
        "-label:".to_owned(),
    ];
    let result = runtime
        .execute(Action::RunScript {
            name: "arguments.ps1".to_owned(),
            content: "[IO.File]::WriteAllText('argument-count.txt', [string]$args.Count)\nfor ($i = 0; $i -lt $args.Count; $i++) { [IO.File]::WriteAllText((\"argument-{0}.txt\" -f $i), [string]$args[$i]) }\n"
                .to_owned(),
            arguments: arguments.clone(),
    })
    .await;
    assert_eq!(result.status, ActionStatus::Succeeded, "{result:?}");
    let workspace = runtime.workspace();
    let count = std::fs::read_to_string(workspace.join("argument-count.txt")).unwrap();
    assert_eq!(count, arguments.len().to_string());
    for (index, argument) in arguments.iter().enumerate() {
        let actual =
            std::fs::read_to_string(workspace.join(format!("argument-{index}.txt"))).unwrap();
        assert_eq!(&actual, argument, "argument {index} changed");
    }
}

#[tokio::test]
async fn windows_outputs_utf8_and_preserves_exit_codes() {
    let folder = tempfile::tempdir().unwrap();
    let runtime = LocalRuntime::machine_with_hidden(folder.path(), Vec::new()).unwrap();

    let chinese = runtime
        .execute(Action::Shell {
            command: "Write-Output '你好，世界'".to_owned(),
        })
        .await;
    assert_eq!(chinese.status, ActionStatus::Succeeded, "{chinese:?}");
    assert!(chinese.output.text.contains("你好，世界"), "{chinese:?}");

    for (command, code) in [
        ("exit 0", 0),
        ("exit 1", 1),
        ("exit 42", 42),
        ("cmd.exe /c exit 42", 42),
        ("cmd.exe /c exit 42; Write-Output OK", 0),
        ("$exe = 'cmd.exe'; & $exe /d /c exit 42", 42),
        ("$exe = 'cmd.exe'; & \"$exe\" /d /c exit 42", 42),
        ("$exe = 'cmd.exe'; & $exe /d /c exit 0; Write-Output OK", 0),
        (
            "$action = 'Get-Item'; cmd.exe /d /c exit 42; & $action does-not-exist -EA SilentlyContinue",
            1,
        ),
        ("Get-Item does-not-exist -ErrorAction SilentlyContinue", 1),
        (
            "cmd.exe /c exit 0; Get-Item does-not-exist -ErrorAction SilentlyContinue",
            1,
        ),
        (
            "Get-Item does-not-exist -ErrorAction SilentlyContinue; cmd.exe /c exit 42",
            42,
        ),
        (
            "cmd.exe /c exit 42; Get-Item does-not-exist -ErrorAction SilentlyContinue",
            1,
        ),
        (
            "Set-Alias report.ps1 cmd.exe; & 'report.ps1' /d /c exit 42",
            42,
        ),
        // Path-qualified on purpose. A bare unknown command name makes
        // PowerShell analyze every module on PSModulePath, which on a cold
        // runner can outlast the shell's 30s limit (this case once failed as
        // TimedOut). The path is relative to this test's fresh workspace, so
        // no external file can satisfy it, and it still covers a failed
        // command that has no native exit code.
        ("& '.\\missing-neha-script.ps1'", 1),
    ] {
        let result = runtime
            .execute(Action::Shell {
                command: command.to_owned(),
            })
            .await;
        assert_eq!(
            result.status,
            if code == 0 {
                ActionStatus::Succeeded
            } else {
                ActionStatus::Failed
            },
            "{command:?} code={code}: {result:?}"
        );
        assert_eq!(
            result
                .output
                .shell
                .as_ref()
                .and_then(|shell| shell.exit_code),
            Some(code),
            "{command:?} code={code}: {result:?}"
        );
    }
}

#[tokio::test]
async fn an_expandable_environment_path_keeps_its_native_exit_code() {
    let Some(root) = std::env::var_os("SystemRoot") else {
        eprintln!("skipping expandable path: SystemRoot is not set");
        return;
    };
    if !std::path::PathBuf::from(root)
        .join("System32")
        .join("cmd.exe")
        .is_file()
    {
        eprintln!("skipping expandable path: System32 cmd.exe is not present");
        return;
    }
    let folder = tempfile::tempdir().unwrap();
    let runtime = LocalRuntime::machine_with_hidden(folder.path(), Vec::new()).unwrap();
    let result = runtime
        .execute(Action::Shell {
            command: "& \"$env:SystemRoot\\System32\\cmd.exe\" /d /c exit 42".to_owned(),
        })
        .await;
    assert_eq!(result.status, ActionStatus::Failed, "{result:?}");
    assert_eq!(
        result
            .output
            .shell
            .as_ref()
            .and_then(|shell| shell.exit_code),
        Some(42),
        "{result:?}"
    );
}

#[tokio::test]
async fn an_expandable_target_does_not_rerun_its_subexpression() {
    let folder = tempfile::tempdir().unwrap();
    let runtime = LocalRuntime::machine_with_hidden(folder.path(), Vec::new()).unwrap();
    let result = runtime
        .execute(Action::Shell {
            command: r#"function Resolve-Tool { [IO.File]::AppendAllText('calls.txt', "x`n"); 'cmd.exe' }; & "$(Resolve-Tool)" /d /c exit 42"#.to_owned(),
        })
        .await;
    assert_eq!(result.status, ActionStatus::Failed, "{result:?}");
    assert_eq!(
        result
            .output
            .shell
            .as_ref()
            .and_then(|shell| shell.exit_code),
        Some(1),
        "{result:?}"
    );
    let calls = std::fs::read_to_string(folder.path().join("calls.txt")).unwrap();
    assert_eq!(calls.lines().count(), 1, "the target ran exactly once");
}

#[tokio::test]
async fn a_long_windows_command_uses_the_temporary_ps1_path() {
    let folder = tempfile::tempdir().unwrap();
    let runtime = LocalRuntime::machine_with_hidden(folder.path(), Vec::new()).unwrap();
    let result = runtime
        .execute(Action::Shell {
            command: format!(
                "[IO.File]::WriteAllText('long-command-path.txt', $PSCommandPath); Write-Output ('{}'.Length)",
                "x".repeat(25_000)
            ),
        })
        .await;
    assert_eq!(result.status, ActionStatus::Succeeded, "{result:?}");
    assert!(result.output.text.contains("25000"), "{result:?}");
    let staged = std::fs::read_to_string(folder.path().join("long-command-path.txt")).unwrap();
    let staged = std::path::PathBuf::from(staged.trim());
    assert!(
        !staged.as_os_str().is_empty(),
        "the long command used -File"
    );
    assert!(
        !staged.exists(),
        "the generated PowerShell file must be removed"
    );
}

#[tokio::test]
async fn pwsh_is_preferred_when_it_is_installed() {
    let Some(_pwsh) = installed_pwsh() else {
        eprintln!("skipping pwsh preference: no non-WindowsApps pwsh.exe is installed");
        return;
    };
    let folder = tempfile::tempdir().unwrap();
    let runtime = LocalRuntime::machine_with_hidden(folder.path(), Vec::new()).unwrap();
    let result = runtime
        .execute(Action::Shell {
            command: "$PSVersionTable.PSVersion.Major".to_owned(),
        })
        .await;
    assert_eq!(result.status, ActionStatus::Succeeded, "{result:?}");
    let major = result
        .output
        .shell
        .as_ref()
        .and_then(|shell| shell.stdout.trim().parse::<u32>().ok())
        .expect("pwsh prints its major version");
    assert!(major >= 7, "expected pwsh, got {major}: {result:?}");
}

#[tokio::test]
async fn overlapping_windows_shells_do_not_replace_each_others_job() {
    let folder = tempfile::tempdir().unwrap();
    let runtime = LocalRuntime::machine_with_hidden(folder.path(), Vec::new()).unwrap();
    let (first, second) = tokio::join!(
        runtime.execute(Action::Shell {
            command: "Start-Sleep -Milliseconds 100; Write-Output first-shell".to_owned(),
        }),
        runtime.execute(Action::Shell {
            command: "Start-Sleep -Milliseconds 100; Write-Output second-shell".to_owned(),
        }),
    );
    assert_eq!(first.status, ActionStatus::Succeeded, "{first:?}");
    assert_eq!(second.status, ActionStatus::Succeeded, "{second:?}");
    assert!(first.output.text.contains("first-shell"), "{first:?}");
    assert!(second.output.text.contains("second-shell"), "{second:?}");
}

#[tokio::test]
async fn timing_out_a_windows_shell_kills_its_grandchild() {
    use std::sync::Arc;

    let folder = tempfile::tempdir().unwrap();
    let runtime = Arc::new(
        LocalRuntime::machine_with_hidden(folder.path(), Vec::new())
            .unwrap()
            .with_timeout(std::time::Duration::from_secs(5)),
    );
    write_grandchild_helper(folder.path(), &folder.path().join("grandchild.pid"));
    let helper = ps_quote(&folder.path().join("grandchild.ps1"));
    let running = {
        let runtime = Arc::clone(&runtime);
        tokio::spawn(async move {
            runtime
                .execute(Action::Shell {
                    command: format!(
                        "Start-Process -NoNewWindow -FilePath pwsh.exe -Wait -ArgumentList '-NoLogo','-NoProfile','-File',{helper}"
                    ),
                })
                .await
        })
    };
    let pid = wait_for_pid_file(&folder.path().join("grandchild.pid")).await;
    let process = ProcessHandle::open(pid);
    process.assert_running("the grandchild must start before timeout");
    let result = tokio::time::timeout(std::time::Duration::from_secs(8), running)
        .await
        .expect("the timed-out shell must settle")
        .unwrap();
    assert_eq!(result.status, ActionStatus::TimedOut, "{result:?}");
    process.wait_for_exit().await;
}

#[tokio::test]
async fn a_windows_shell_that_exits_normally_kills_the_grandchild_it_started() {
    use std::sync::Arc;

    let folder = tempfile::tempdir().unwrap();
    let runtime = Arc::new(LocalRuntime::machine_with_hidden(folder.path(), Vec::new()).unwrap());
    write_grandchild_helper(folder.path(), &folder.path().join("grandchild.pid"));
    let helper = folder.path().join("grandchild.ps1");
    let pid_file = ps_quote(&folder.path().join("grandchild.pid"));
    let release = ps_quote(&folder.path().join("grandchild.release"));
    let running = {
        let runtime = Arc::clone(&runtime);
        tokio::spawn(async move {
            runtime
                .execute(Action::Shell {
                    // `start` detaches the child, so it is alive when the
                    // shell exits and only the daemon's job can end it. The
                    // handshake files are absolute: the test must not depend
                    // on the shell's working directory.
                    command: format!(
                        "cmd.exe /d /c start \"\" /b pwsh.exe -NoLogo -NoProfile -File \"{}\"; while (-not (Test-Path -LiteralPath {pid_file})) {{ Start-Sleep -Milliseconds 20 }}; while (-not (Test-Path -LiteralPath {release})) {{ Start-Sleep -Milliseconds 20 }}",
                        helper.display()
                    ),
                })
                .await
        })
    };
    let pid = wait_for_pid_file(&folder.path().join("grandchild.pid")).await;
    let process = ProcessHandle::open(pid);
    process.assert_running("the grandchild must be alive before the parent exits");
    std::fs::write(folder.path().join("grandchild.release"), "").unwrap();
    let result = tokio::time::timeout(std::time::Duration::from_secs(8), running)
        .await
        .expect("the parent shell must settle")
        .unwrap();
    assert_eq!(result.status, ActionStatus::Succeeded, "{result:?}");
    process.wait_for_exit().await;
}

#[tokio::test]
async fn cancelling_a_windows_shell_kills_its_grandchild() {
    use std::sync::Arc;

    let folder = tempfile::tempdir().unwrap();
    let runtime = Arc::new(LocalRuntime::machine_with_hidden(folder.path(), Vec::new()).unwrap());
    write_grandchild_helper(folder.path(), &folder.path().join("grandchild.pid"));
    let helper = ps_quote(&folder.path().join("grandchild.ps1"));
    let running = {
        let runtime = Arc::clone(&runtime);
        tokio::spawn(async move {
            runtime
                .execute(Action::Shell {
                    command: format!(
                        "Start-Process -NoNewWindow -FilePath pwsh.exe -Wait -ArgumentList '-NoLogo','-NoProfile','-File',{helper}"
                    ),
                })
                .await
        })
    };
    let pid = wait_for_pid_file(&folder.path().join("grandchild.pid")).await;
    let process = ProcessHandle::open(pid);
    process.assert_running("the grandchild must be alive before cancellation");
    assert!(runtime.cancel_in_flight(), "the shell should be in flight");
    let result = tokio::time::timeout(std::time::Duration::from_secs(5), running)
        .await
        .expect("the cancelled shell must settle")
        .unwrap();
    assert_eq!(result.status, ActionStatus::Failed, "{result:?}");
    process.wait_for_exit().await;
}

#[tokio::test]
async fn dropping_a_windows_shell_future_kills_its_grandchild() {
    use std::sync::Arc;

    let folder = tempfile::tempdir().unwrap();
    let cwd = folder.path().join("cwd");
    std::fs::create_dir(&cwd).unwrap();
    let runtime = Arc::new(
        LocalRuntime::machine(folder.path().join("bot"))
            .unwrap()
            .with_machine_access(false, &[], cwd.to_str())
            .unwrap(),
    );
    let helper_dir = folder.path().join("bot");
    write_grandchild_helper(&helper_dir, &cwd.join("grandchild.pid"));
    let helper = ps_quote(&helper_dir.join("grandchild.ps1"));
    let running = tokio::spawn({
        let runtime = Arc::clone(&runtime);
        async move {
            runtime
                .execute(Action::Shell {
                    command: format!(
                        "Start-Process -NoNewWindow -FilePath pwsh.exe -Wait -ArgumentList '-NoLogo','-NoProfile','-File',{helper}"
                    ),
                })
                .await
        }
    });
    let pid = wait_for_pid_file(&cwd.join("grandchild.pid")).await;
    let process = ProcessHandle::open(pid);
    process.assert_running("the grandchild must be alive before drop");
    running.abort();
    let _ = running.await;
    process.wait_for_exit().await;
}

#[tokio::test]
async fn a_failed_windows_skill_script_keeps_its_exit_code_and_cleans_up() {
    let directory = tempfile::tempdir().unwrap();
    let runtime = LocalRuntime::new(directory.path().join("workspace")).unwrap();
    let result = runtime
        .execute(Action::RunScript {
            name: "failure.ps1".to_owned(),
            content: "[IO.File]::WriteAllText('script-path.txt', $MyInvocation.MyCommand.Path)\nexit 42\n".to_owned(),
            arguments: Vec::new(),
        })
        .await;
    assert_eq!(result.status, ActionStatus::Failed, "{result:?}");
    assert_eq!(
        result
            .output
            .shell
            .as_ref()
            .and_then(|shell| shell.exit_code),
        Some(42),
        "{result:?}"
    );
    let staged = wait_for_script_path(runtime.workspace()).await;
    assert!(!staged.exists(), "the failed script must be removed");
}

#[tokio::test]
async fn a_windows_skill_script_that_finishes_after_a_native_failure_succeeds() {
    let directory = tempfile::tempdir().unwrap();
    let runtime = LocalRuntime::new(directory.path().join("workspace")).unwrap();
    let result = runtime
        .execute(Action::RunScript {
            name: "native-then-success.ps1".to_owned(),
            content: "cmd.exe /d /c exit 42\nWrite-Output OK\n".to_owned(),
            arguments: Vec::new(),
        })
        .await;
    assert_eq!(result.status, ActionStatus::Succeeded, "{result:?}");
    assert_eq!(
        result
            .output
            .shell
            .as_ref()
            .and_then(|shell| shell.exit_code),
        Some(0),
        "{result:?}"
    );
    assert!(result.output.text.contains("OK"), "{result:?}");
}

#[tokio::test]
async fn a_windows_skill_script_with_a_conditional_exit_keeps_its_exit_code() {
    let directory = tempfile::tempdir().unwrap();
    let runtime = LocalRuntime::new(directory.path().join("workspace")).unwrap();
    let result = runtime
        .execute(Action::RunScript {
            name: "conditional-exit.ps1".to_owned(),
            content: "if ($true) { exit 42 }\nWrite-Output done\n".to_owned(),
            arguments: Vec::new(),
        })
        .await;
    assert_eq!(result.status, ActionStatus::Failed, "{result:?}");
    assert_eq!(
        result
            .output
            .shell
            .as_ref()
            .and_then(|shell| shell.exit_code),
        Some(42),
        "{result:?}"
    );
}

#[tokio::test]
async fn cancelling_a_windows_skill_script_removes_its_staged_file() {
    use std::sync::Arc;

    let directory = tempfile::tempdir().unwrap();
    let runtime = Arc::new(LocalRuntime::new(directory.path().join("workspace")).unwrap());
    let running = {
        let runtime = Arc::clone(&runtime);
        tokio::spawn(async move {
            runtime
                .execute(Action::RunScript {
                    name: "slow.ps1".to_owned(),
                    content: "[IO.File]::WriteAllText('script-path.txt', $MyInvocation.MyCommand.Path)\nStart-Sleep -Seconds 30\n"
                        .to_owned(),
                    arguments: Vec::new(),
                })
                .await
        })
    };
    let staged = wait_for_live_script_path(runtime.workspace()).await;
    assert!(runtime.cancel_in_flight(), "the script should be in flight");
    let result = tokio::time::timeout(std::time::Duration::from_secs(5), running)
        .await
        .expect("the cancelled script must settle")
        .unwrap();
    assert_eq!(result.status, ActionStatus::Failed, "{result:?}");
    assert!(!staged.exists(), "the cancelled script must be removed");
}

#[tokio::test]
async fn dropping_a_windows_skill_script_future_removes_its_staged_file() {
    use std::sync::Arc;

    let directory = tempfile::tempdir().unwrap();
    let runtime = Arc::new(LocalRuntime::new(directory.path().join("workspace")).unwrap());
    let running = {
        let runtime = Arc::clone(&runtime);
        tokio::spawn(async move {
            runtime
                .execute(Action::RunScript {
                    name: "dropped.ps1".to_owned(),
                    content: "[IO.File]::WriteAllText('script-path.txt', $MyInvocation.MyCommand.Path); Start-Sleep -Seconds 30\n"
                        .to_owned(),
                    arguments: Vec::new(),
                })
                .await
        })
    };
    let staged = wait_for_live_script_path(runtime.workspace()).await;
    running.abort();
    let _ = running.await;
    assert!(!staged.exists(), "the dropped script must be removed");
}

fn installed_pwsh() -> Option<std::path::PathBuf> {
    let mut candidates = Vec::new();
    for key in ["ProgramFiles", "ProgramW6432"] {
        if let Some(root) = std::env::var_os(key) {
            candidates.push(
                std::path::PathBuf::from(root)
                    .join("PowerShell")
                    .join("7")
                    .join("pwsh.exe"),
            );
        }
    }
    if let Some(path) = std::env::var_os("PATH") {
        candidates.extend(std::env::split_paths(&path).map(|entry| entry.join("pwsh.exe")));
    }
    candidates.into_iter().find(|path| {
        let is_windows_apps = path.components().any(|component| {
            component
                .as_os_str()
                .to_string_lossy()
                .eq_ignore_ascii_case("WindowsApps")
        });
        path.is_absolute() && !is_windows_apps && path.is_file()
    })
}

fn ps_quote(path: &std::path::Path) -> String {
    format!("'{}'", path.to_string_lossy().replace('\'', "''"))
}

/// Writes the grandchild script and names the pid file it records.
///
/// The helper is written **after** the runtime exists, inside a folder the
/// fence grants, so the child inherits the capability ACE and the
/// read-restricted token can read it. The pid path is absolute: a cwd-based
/// test keeps the helper in the Bot folder and records into the cwd.
fn write_grandchild_helper(helper_dir: &std::path::Path, pid_file: &std::path::Path) {
    let script = format!(
        "[IO.File]::WriteAllText({}, [string]$PID)\nStart-Sleep -Seconds 60\n",
        ps_quote(pid_file)
    );
    std::fs::write(helper_dir.join("grandchild.ps1"), script).unwrap();
}

fn create_test_junction(link: &std::path::Path, target: &std::path::Path) {
    let status = std::process::Command::new("cmd.exe")
        .args([
            std::ffi::OsStr::new("/d"),
            std::ffi::OsStr::new("/c"),
            std::ffi::OsStr::new("mklink"),
            std::ffi::OsStr::new("/J"),
            link.as_os_str(),
            target.as_os_str(),
        ])
        .status()
        .unwrap();
    assert!(status.success(), "the test junction was not created");
    assert!(link.exists(), "the test junction does not exist");
    use std::os::windows::fs::MetadataExt as _;

    let metadata = std::fs::symlink_metadata(link).unwrap();
    assert_ne!(metadata.file_attributes() & 0x400, 0);
}

async fn wait_for_script_path(folder: &std::path::Path) -> std::path::PathBuf {
    wait_for_script_path_matching(folder, false).await
}

async fn wait_for_live_script_path(folder: &std::path::Path) -> std::path::PathBuf {
    wait_for_script_path_matching(folder, true).await
}

async fn wait_for_script_path_matching(
    folder: &std::path::Path,
    require_exists: bool,
) -> std::path::PathBuf {
    let path = folder.join("script-path.txt");
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(15);
    while tokio::time::Instant::now() < deadline {
        if let Ok(path) = std::fs::read_to_string(&path) {
            let path = std::path::PathBuf::from(path.trim());
            if !path.as_os_str().is_empty() && (!require_exists || path.exists()) {
                return path;
            }
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    panic!("the script did not record its staged path");
}

async fn wait_for_pid_file(path: &std::path::Path) -> u32 {
    // Setup wait, not the behavior under test: a cold Windows runner can take
    // longer than 15s to start the nested cmd/PowerShell helper.
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(30);
    while tokio::time::Instant::now() < deadline {
        if let Ok(pid) = std::fs::read_to_string(path) {
            let pid = pid.trim();
            if !pid.is_empty() {
                return pid.parse().expect("the grandchild pid is a number");
            }
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    panic!("the grandchild did not record its pid");
}

struct ProcessHandle(usize);

impl ProcessHandle {
    fn open(pid: u32) -> Self {
        // SAFETY: `OpenProcess` only queries the child process; a non-null
        // handle is owned and closed by this value.
        let handle =
            unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | SYNCHRONIZE, 0, pid) };
        if handle.is_null() {
            // SAFETY: `GetLastError` only reads the current thread's error code.
            let error = unsafe { GetLastError() };
            panic!("cannot open process {pid}: {error}");
        }
        Self(handle as usize)
    }

    fn wait_status(&self) -> u32 {
        // SAFETY: the stored handle stays live until this value is dropped.
        unsafe { WaitForSingleObject(self.0 as HANDLE, 0) }
    }

    fn assert_running(&self, message: &str) {
        match self.wait_status() {
            WAIT_TIMEOUT => {}
            WAIT_OBJECT_0 => panic!("{message}: process already exited"),
            status => panic!("{message}: WaitForSingleObject returned {status}"),
        }
    }

    async fn wait_for_exit(&self) {
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
        while tokio::time::Instant::now() < deadline {
            match self.wait_status() {
                WAIT_OBJECT_0 => return,
                WAIT_TIMEOUT => {}
                WAIT_FAILED => {
                    // SAFETY: `GetLastError` only reads the current thread's error code.
                    let error = unsafe { GetLastError() };
                    panic!("WaitForSingleObject failed: {error}");
                }
                status => panic!("unexpected WaitForSingleObject result: {status}"),
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        panic!("the process is still running after its shell ended");
    }
}

impl Drop for ProcessHandle {
    fn drop(&mut self) {
        // SAFETY: this value owns the handle and does not use it afterwards.
        unsafe { CloseHandle(self.0 as HANDLE) };
    }
}

/// The 12 nested directories a Windows deep-tree test builds.
fn deep_tree(root: &std::path::Path) -> std::path::PathBuf {
    let mut directory = root.to_path_buf();
    for level in 0..12 {
        directory.push(format!("level-{level}"));
    }
    std::fs::create_dir_all(&directory).unwrap();
    directory
}

#[tokio::test]
async fn a_windows_local_shell_runs_in_a_deep_tree_with_a_junction_and_a_toolchain() {
    let directory = tempfile::tempdir().unwrap();
    let bot = directory.path().join("bot");
    std::fs::create_dir(&bot).unwrap();
    let deep = deep_tree(&bot);
    let toolchain = deep.join(".rustup/toolchains/stable-x86_64-pc-windows-msvc/bin");
    std::fs::create_dir_all(&toolchain).unwrap();
    let outside = directory.path().join("real-repo");
    std::fs::create_dir(&outside).unwrap();
    std::fs::write(outside.join("marker.txt"), "from the linked repo").unwrap();
    create_test_junction(&deep.join("repo"), &outside);

    let runtime = LocalRuntime::machine(&bot).unwrap();
    let deep_text = deep.to_string_lossy().into_owned();
    let command = format!(
        "$PWD.Path; git --version; cargo --version; Get-Content '{}'; Test-Path '{}'",
        outside.join("marker.txt").display(),
        toolchain.display()
    );
    let result = runtime
        .with_machine_access(false, &[], Some(&deep_text))
        .unwrap()
        .execute(Action::Shell { command })
        .await;

    assert_eq!(result.status, ActionStatus::Succeeded, "{result:?}");
    let text = &result.output.text;
    let depth = (0..12)
        .map(|level| format!("level-{level}"))
        .collect::<Vec<_>>()
        .join(std::path::MAIN_SEPARATOR_STR);
    assert!(
        text.contains(&depth),
        "the shell did not start at depth: {text}"
    );
    assert!(text.contains("git version"), "git did not run: {text}");
    assert!(text.contains("cargo "), "cargo did not run: {text}");
    assert!(
        text.contains("from the linked repo"),
        "the junction was not readable: {text}"
    );
    assert!(
        text.contains("True"),
        "the toolchain tree was not reachable: {text}"
    );
}

#[tokio::test]
async fn a_windows_local_file_tools_work_at_depth_twelve_and_through_a_junction() {
    let directory = tempfile::tempdir().unwrap();
    let bot = directory.path().join("bot");
    std::fs::create_dir(&bot).unwrap();
    let deep = deep_tree(&bot);
    let outside = directory.path().join("shared");
    std::fs::create_dir(&outside).unwrap();
    create_test_junction(&bot.join("linked"), &outside);

    let runtime = LocalRuntime::machine(&bot).unwrap();
    let written = runtime
        .execute(Action::WriteFile {
            path: format!("{}\\notes.txt", deep.display()),
            content: "deep content".to_owned(),
        })
        .await;
    assert_eq!(written.status, ActionStatus::Succeeded, "{written:?}");
    assert_eq!(
        std::fs::read_to_string(deep.join("notes.txt")).unwrap(),
        "deep content"
    );

    let written = runtime
        .execute(Action::WriteFile {
            path: "linked\\via-link.txt".to_owned(),
            content: "through the link".to_owned(),
        })
        .await;
    assert_eq!(written.status, ActionStatus::Succeeded, "{written:?}");
    assert_eq!(
        std::fs::read_to_string(outside.join("via-link.txt")).unwrap(),
        "through the link"
    );
    let read = runtime
        .execute(Action::ReadFile {
            path: "linked\\via-link.txt".to_owned(),
        })
        .await;
    assert_eq!(read.status, ActionStatus::Succeeded, "{read:?}");
    assert_eq!(read.output.text, "through the link");
}

#[tokio::test]
async fn a_windows_local_file_tools_refuse_the_computers_configuration_under_full_access() {
    let directory = tempfile::tempdir().unwrap();
    let bot = directory.path().join("bot");
    std::fs::create_dir(&bot).unwrap();
    let neha_home = directory.path().join("neha-home");
    let computer_home = directory.path().join("computer-home");
    std::fs::create_dir(&neha_home).unwrap();
    std::fs::create_dir(&computer_home).unwrap();
    std::fs::write(computer_home.join("pairings.json"), "channel-secret").unwrap();
    let runtime =
        LocalRuntime::machine_with_hidden(&bot, vec![neha_home.clone(), computer_home.clone()])
            .unwrap();
    let runtime = request_access(
        &runtime,
        true,
        &[neha_home.to_string_lossy().into_owned()],
        &[],
        None,
    )
    .unwrap();
    for path in [
        computer_home.join("pairings.json"),
        neha_home.join("space.db"),
    ] {
        let shown = path.to_string_lossy().into_owned();
        let read = runtime
            .execute(Action::ReadFile {
                path: shown.clone(),
            })
            .await;
        assert_eq!(read.status, ActionStatus::Failed, "{read:?}");
        assert!(
            read.output.text.contains("hidden from this Computer"),
            "{}",
            read.output.text
        );
        let write = runtime
            .execute(Action::WriteFile {
                path: shown.clone(),
                content: "pwned".to_owned(),
            })
            .await;
        assert_eq!(write.status, ActionStatus::Failed, "{write:?}");
    }
    assert_eq!(
        std::fs::read_to_string(computer_home.join("pairings.json")).unwrap(),
        "channel-secret"
    );
    assert!(!neha_home.join("space.db").exists());
}

#[tokio::test]
async fn a_windows_local_shell_writes_outside_the_bot_folder() {
    let directory = tempfile::tempdir().unwrap();
    let bot = directory.path().join("bot");
    std::fs::create_dir(&bot).unwrap();
    let outside = directory.path().join("outside.txt");
    let runtime = LocalRuntime::machine(&bot).unwrap();
    let result = runtime
        .execute(Action::Shell {
            command: format!(
                "Set-Content -LiteralPath '{}' -Value native",
                outside.display()
            ),
        })
        .await;
    assert_eq!(result.status, ActionStatus::Succeeded, "{result:?}");
    assert_eq!(std::fs::read_to_string(&outside).unwrap().trim(), "native");
}

#[tokio::test]
async fn windows_shell_and_process_start_decode_powershell_clixml_and_ansi_errors() {
    use std::time::Duration;

    use neha_computer::local::{ProcessCursors, ProcessManager, ProcessOwner, ProcessStartRequest};

    let directory = tempfile::tempdir().unwrap();
    let runtime = LocalRuntime::machine_with_hidden(directory.path(), Vec::new()).unwrap();

    // 1. Runtime error reproducing POSIX `2>/dev/null` redirection in PowerShell.
    let runtime_error = runtime
        .execute(Action::Shell {
            command: "Write-Output hi 2>/dev/null".to_owned(),
        })
        .await;
    assert_eq!(
        runtime_error.status,
        ActionStatus::Failed,
        "{runtime_error:?}"
    );
    let text = &runtime_error.output.text;
    assert!(
        !text.contains("#< CLIXML")
            && !text.contains("<Objs")
            && !text.contains("_x001B_")
            && !text.contains('\x1b'),
        "PowerShell runtime error must be decoded plain text: {text:?}"
    );
    assert!(
        text.contains("dev\\null") || text.contains("/dev/null"),
        "the decoded error keeps the diagnostic path: {text:?}"
    );

    // 2. Parse error (fails before `$PSStyle.OutputRendering = 'PlainText'` runs).
    let parse_error = runtime
        .execute(Action::Shell {
            command: "if [ -f foo ]; then echo hi; fi".to_owned(),
        })
        .await;
    assert_eq!(parse_error.status, ActionStatus::Failed, "{parse_error:?}");
    let parse_text = &parse_error.output.text;
    assert!(
        !parse_text.contains("#< CLIXML")
            && !parse_text.contains("<Objs")
            && !parse_text.contains("_x001B_")
            && !parse_text.contains('\x1b'),
        "PowerShell parse error must be decoded plain text: {parse_text:?}"
    );
    assert!(
        parse_text
            .split_once("stderr:\n")
            .is_some_and(|(_, body)| !body.trim().is_empty()),
        "the decoded parse error retains a non-empty stderr body: {parse_text:?}"
    );

    // 3. Plain native stderr passes through untouched.
    let native_err = runtime
        .execute(Action::Shell {
            command: "cmd.exe /d /c \"echo native-plain-err 1>&2 & exit 0\"".to_owned(),
        })
        .await;
    assert_eq!(native_err.status, ActionStatus::Succeeded, "{native_err:?}");
    assert!(
        native_err.output.text.contains("native-plain-err"),
        "native stderr stays intact: {}",
        native_err.output.text
    );

    // 4. `process_start` on Windows also decodes PowerShell CLIXML stderr.
    let manager = ProcessManager::new();
    let owner = ProcessOwner {
        bot: "bot-win",
        run: "run-win",
    };
    let started = manager
        .start_now(
            &runtime,
            ProcessStartRequest {
                bot: owner.bot,
                run: owner.run,
                command: "Write-Error 'session-boom'",
                cwd: None,
                pty: false,
                wait: Duration::from_secs(5),
                env: &[],
                secret_files: &[],
                background: false,
                owner_key: None,
                label: None,
                notify_on_exit: false,
                watch: None,
                max_ttl: None,
                unwatched_idle_ttl: None,
            },
        )
        .await
        .expect("Windows process_start succeeds");
    let mut stderr = started.stderr.text.clone();
    let mut cursors = ProcessCursors {
        stdout: started.stdout.next_cursor,
        stderr: started.stderr.next_cursor,
    };
    let mut done = started.exited && started.stderr.at_end;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    while !done && tokio::time::Instant::now() < deadline {
        let reply = manager
            .read(
                owner,
                &started.session,
                cursors,
                Duration::from_secs(10),
                true,
                neha_computer::channel::ProcessReadView::Stream,
                None,
            )
            .await
            .expect("process_read settles");
        stderr.push_str(&reply.stderr.text);
        cursors = ProcessCursors {
            stdout: reply.stdout.next_cursor,
            stderr: reply.stderr.next_cursor,
        };
        done = reply.exited && reply.stderr.at_end;
    }
    assert!(
        stderr.contains("session-boom"),
        "session stderr keeps the error message: {stderr:?}"
    );
    assert!(
        !stderr.contains("#< CLIXML")
            && !stderr.contains("<Objs")
            && !stderr.contains("_x001B_")
            && !stderr.contains('\x1b'),
        "session stderr must not leak CLIXML or ANSI: {stderr:?}"
    );
}
