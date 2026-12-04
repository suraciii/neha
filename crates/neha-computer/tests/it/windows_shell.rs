//! Native Windows behaviour that the Unix fence tests cannot cover.

use neha_computer::{Action, ActionStatus, ComputerRuntime, LocalRuntime};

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
async fn the_managed_runtime_refuses_grants_cwd_and_full_access() {
    let folder = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let outside = outside.path().to_str().unwrap().to_owned();

    let granted = LocalRuntime::machine_with_hidden(folder.path(), Vec::new()).unwrap();
    assert!(
        granted
            .with_machine_access(false, &[outside.clone()], None)
            .is_err()
    );

    let cwd = LocalRuntime::machine_with_hidden(folder.path(), Vec::new()).unwrap();
    assert!(cwd.with_machine_access(false, &[], Some(&outside)).is_err());

    let full = LocalRuntime::machine_with_hidden(folder.path(), Vec::new()).unwrap();
    assert!(full.with_machine_access(true, &[], None).is_err());
}

#[tokio::test]
async fn managed_file_tools_refuse_a_hard_link_from_outside() {
    let folder = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let secret = outside.path().join("secret.txt");
    std::fs::write(&secret, "outside").unwrap();
    std::fs::hard_link(&secret, folder.path().join("borrowed.txt")).unwrap();

    let runtime = LocalRuntime::machine_with_hidden(folder.path(), Vec::new()).unwrap();
    let read = runtime
        .execute(Action::ReadFile {
            path: "borrowed.txt".to_owned(),
        })
        .await;
    assert_ne!(read.status, ActionStatus::Succeeded, "{read:?}");

    let write = runtime
        .execute(Action::WriteFile {
            path: "borrowed.txt".to_owned(),
            content: "changed".to_owned(),
        })
        .await;
    assert_ne!(write.status, ActionStatus::Succeeded, "{write:?}");
    assert_eq!(std::fs::read_to_string(&secret).unwrap(), "outside");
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
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert!(runtime.cancel_in_flight(), "the shell should be in flight");
    let result = tokio::time::timeout(Duration::from_secs(5), running)
        .await
        .expect("the cancelled shell must settle")
        .unwrap();
    assert_ne!(result.status, ActionStatus::Succeeded, "{result:?}");
}

/// A managed Windows Computer runs a skill script and removes its staged file.
#[tokio::test]
async fn windows_runs_skill_scripts_and_cleans_them_up() {
    let directory = tempfile::tempdir().unwrap();
    let runtime = LocalRuntime::new(directory.path().join("workspace")).unwrap();
    let result = runtime
        .execute(Action::RunScript {
            name: "test.cmd".to_owned(),
            content: "@echo off\r\necho %~f0>script-path.txt\r\necho %1\r\nexit /b 0\r\n"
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

    for (command, code) in [("exit 0", 0), ("exit 1", 1), ("exit 42", 42)] {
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
            "{result:?}"
        );
        assert_eq!(
            result
                .output
                .shell
                .as_ref()
                .and_then(|shell| shell.exit_code),
            Some(code),
            "{result:?}"
        );
    }

    let cmdlet_failure = runtime
        .execute(Action::Shell {
            command: "Get-Item does-not-exist -ErrorAction SilentlyContinue".to_owned(),
        })
        .await;
    assert_eq!(
        cmdlet_failure.status,
        ActionStatus::Failed,
        "{cmdlet_failure:?}"
    );
    assert_eq!(
        cmdlet_failure
            .output
            .shell
            .as_ref()
            .and_then(|shell| shell.exit_code),
        Some(1),
        "{cmdlet_failure:?}"
    );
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
async fn timing_out_a_windows_shell_kills_its_grandchild() {
    let folder = tempfile::tempdir().unwrap();
    write_grandchild_helper(folder.path());
    let runtime = LocalRuntime::machine_with_hidden(folder.path(), Vec::new())
        .unwrap()
        .with_timeout(std::time::Duration::from_secs(5));
    let result = runtime
        .execute(Action::Shell {
            command: "cmd.exe /c grandchild.cmd".to_owned(),
        })
        .await;
    assert_eq!(result.status, ActionStatus::TimedOut, "{result:?}");
    let pid = wait_for_pid_file(&folder.path().join("grandchild.pid")).await;
    wait_for_process_exit(pid).await;
}

#[tokio::test]
async fn cancelling_a_windows_shell_kills_its_grandchild() {
    use std::sync::Arc;

    let folder = tempfile::tempdir().unwrap();
    write_grandchild_helper(folder.path());
    let runtime = Arc::new(LocalRuntime::machine_with_hidden(folder.path(), Vec::new()).unwrap());
    let running = {
        let runtime = Arc::clone(&runtime);
        tokio::spawn(async move {
            runtime
                .execute(Action::Shell {
                    command: "cmd.exe /c grandchild.cmd".to_owned(),
                })
                .await
        })
    };
    let pid = wait_for_pid_file(&folder.path().join("grandchild.pid")).await;
    assert!(runtime.cancel_in_flight(), "the shell should be in flight");
    let result = tokio::time::timeout(std::time::Duration::from_secs(5), running)
        .await
        .expect("the cancelled shell must settle")
        .unwrap();
    assert_ne!(result.status, ActionStatus::Succeeded, "{result:?}");
    wait_for_process_exit(pid).await;
}

#[tokio::test]
async fn dropping_a_windows_shell_future_kills_its_grandchild() {
    use std::sync::Arc;

    let folder = tempfile::tempdir().unwrap();
    write_grandchild_helper(folder.path());
    let runtime = Arc::new(LocalRuntime::machine_with_hidden(folder.path(), Vec::new()).unwrap());
    let running = tokio::spawn({
        let runtime = Arc::clone(&runtime);
        async move {
            runtime
                .execute(Action::Shell {
                    command: "cmd.exe /c grandchild.cmd".to_owned(),
                })
                .await
        }
    });
    let pid = wait_for_pid_file(&folder.path().join("grandchild.pid")).await;
    running.abort();
    let _ = running.await;
    wait_for_process_exit(pid).await;
}

#[tokio::test]
async fn a_failed_windows_skill_script_keeps_its_exit_code_and_cleans_up() {
    let directory = tempfile::tempdir().unwrap();
    let runtime = LocalRuntime::new(directory.path().join("workspace")).unwrap();
    let result = runtime
        .execute(Action::RunScript {
            name: "failure.cmd".to_owned(),
            content: "@echo off\r\necho %~f0>script-path.txt\r\nexit /b 42\r\n".to_owned(),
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
async fn cancelling_a_windows_skill_script_removes_its_staged_file() {
    use std::sync::Arc;

    let directory = tempfile::tempdir().unwrap();
    let runtime = Arc::new(LocalRuntime::new(directory.path().join("workspace")).unwrap());
    let running = {
        let runtime = Arc::clone(&runtime);
        tokio::spawn(async move {
            runtime
                .execute(Action::RunScript {
                    name: "slow.cmd".to_owned(),
                    content:
                        "@echo off\r\necho %~f0>script-path.txt\r\nping -n 30 127.0.0.1 >nul\r\n"
                            .to_owned(),
                    arguments: Vec::new(),
                })
                .await
        })
    };
    let staged = wait_for_script_path(runtime.workspace()).await;
    assert!(runtime.cancel_in_flight(), "the script should be in flight");
    let result = tokio::time::timeout(std::time::Duration::from_secs(5), running)
        .await
        .expect("the cancelled script must settle")
        .unwrap();
    assert_ne!(result.status, ActionStatus::Succeeded, "{result:?}");
    assert!(!staged.exists(), "the cancelled script must be removed");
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

fn write_grandchild_helper(folder: &std::path::Path) {
    std::fs::write(
        folder.join("grandchild.cmd"),
        "@echo off\r\npowershell.exe -NoLogo -NoProfile -Command \"$PID | Set-Content -LiteralPath 'grandchild.pid'; Start-Sleep -Seconds 60\"\r\n",
    )
    .unwrap();
}

async fn wait_for_script_path(folder: &std::path::Path) -> std::path::PathBuf {
    let path = folder.join("script-path.txt");
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    while tokio::time::Instant::now() < deadline {
        if let Ok(path) = std::fs::read_to_string(&path) {
            return std::path::PathBuf::from(path.trim());
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    panic!("the script did not record its staged path");
}

async fn wait_for_pid_file(path: &std::path::Path) -> u32 {
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    while tokio::time::Instant::now() < deadline {
        if let Ok(pid) = std::fs::read_to_string(path) {
            return pid.trim().parse().expect("the grandchild pid is a number");
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    panic!("the grandchild did not record its pid");
}

async fn wait_for_process_exit(pid: u32) {
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    while tokio::time::Instant::now() < deadline {
        if !process_is_running(pid) {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    panic!("process {pid} is still running after its shell ended");
}

fn process_is_running(pid: u32) -> bool {
    let output = std::process::Command::new("tasklist")
        .args(["/FO", "CSV", "/NH", "/FI", &format!("PID eq {pid}")])
        .output()
        .expect("tasklist is available on Windows");
    String::from_utf8_lossy(&output.stdout).lines().any(|line| {
        line.split(',')
            .next()
            .is_some_and(|field| field.trim_matches('"') == pid.to_string())
    })
}
