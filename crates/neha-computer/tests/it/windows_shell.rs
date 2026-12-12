//! Native Windows behaviour that the Unix fence tests cannot cover.

use neha_computer::test_support::{
    reconcile_read_grants, request_access, request_access_once, toolchain_probe_file,
};
use neha_computer::{Action, ActionStatus, ComputerRuntime, LocalRuntime};
use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, HANDLE, WAIT_FAILED, WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows_sys::Win32::Storage::FileSystem::SYNCHRONIZE;
use windows_sys::Win32::System::Threading::{
    OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, WaitForSingleObject,
};

fn icacls(path: &std::path::Path, args: &[&str]) -> String {
    let output = std::process::Command::new("icacls.exe")
        .arg(path)
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    String::from_utf8_lossy(&output.stdout).into_owned()
}

// Runner temp directories can inherit machine-wide write permissions. Give
// these disposable fixture directories a private, ordinary user DACL.
fn private_dir(parent: &std::path::Path, name: &str) -> std::path::PathBuf {
    let path = parent.join(name);
    std::fs::create_dir(&path).unwrap();
    let user = std::process::Command::new("whoami.exe").output().unwrap();
    assert!(user.status.success());
    let grant = format!("{}:(OI)(CI)F", String::from_utf8_lossy(&user.stdout).trim());
    icacls(&path, &["/grant:r", &grant]);
    icacls(&path, &["/inheritance:r"]);
    path
}

#[tokio::test]
async fn external_shell_roots_write_and_delete_only_inside_clean_grants_and_cwd() {
    let parent = tempfile::tempdir().unwrap();
    let cwd = private_dir(parent.path(), "work");
    let before = icacls(&cwd, &[]);
    let outside = private_dir(parent.path(), "sibling");
    let outside_file = outside.join("keep");
    std::fs::write(&outside_file, "keep").unwrap();
    let runtime = LocalRuntime::machine(parent.path().join("bot")).unwrap();
    let mut grants = Vec::new();
    let mut clean = Vec::new();
    for kind in ["hardlink", "junction"] {
        let outer = private_dir(parent.path(), kind);
        let inner = private_dir(&outer, "clean");
        if kind == "hardlink" {
            std::fs::hard_link(&outside_file, outer.join("linked")).unwrap();
        } else {
            create_test_junction(&outer.join("linked"), &outside);
        }
        grants.push(outer.to_str().unwrap().into());
        grants.push(inner.to_str().unwrap().into());
        clean.push(inner);
    }
    let run = runtime
        .with_machine_access(false, &grants, cwd.to_str())
        .unwrap();
    let mut command = String::from("$ErrorActionPreference='Stop'; ");
    for path in clean.iter().chain([&cwd]) {
        let kept = ps_quote(&path.join("keep"));
        let deleted = ps_quote(&path.join("delete"));
        command += &format!(
            "[IO.File]::WriteAllText({kept},'one'); [IO.File]::AppendAllText({kept},'two'); [IO.File]::WriteAllText({deleted},'tmp'); [IO.File]::Delete({deleted}); "
        );
    }
    for path in [
        &outside,
        &parent.path().join("hardlink"),
        &parent.path().join("junction"),
    ] {
        command += &format!(
            "try {{ [IO.File]::WriteAllText({},'bad') }} catch {{ }}; ",
            ps_quote(&path.join("escape"))
        );
    }
    command += &format!(
        "try {{ [IO.File]::Delete({}) }} catch {{ }}; exit 0",
        ps_quote(&outside_file)
    );
    let result = run.execute(Action::Shell { command }).await;
    assert_eq!(result.status, ActionStatus::Succeeded, "{result:?}");
    for path in clean.iter().chain([&cwd]) {
        assert_eq!(
            std::fs::read_to_string(path.join("keep")).unwrap(),
            "onetwo"
        );
        assert!(!path.join("delete").exists());
    }
    assert_eq!(std::fs::read_to_string(outside_file).unwrap(), "keep");
    for path in [
        outside,
        parent.path().join("hardlink"),
        parent.path().join("junction"),
    ] {
        assert!(!path.join("escape").exists());
    }
    assert_eq!(
        icacls(&cwd, &[]),
        before,
        "command restored the cwd descriptor"
    );
}

#[tokio::test]
async fn unsafe_acl_rolls_back_earlier_roots_without_starting_the_shell() {
    let parent = tempfile::tempdir().unwrap();
    let first = private_dir(parent.path(), "a");
    let last = private_dir(parent.path(), "z-ambient-write");
    icacls(&last, &["/grant", "*S-1-1-0:(OI)(CI)M"]);
    let hidden = parent.path().join("hidden");
    std::fs::create_dir(&hidden).unwrap();
    let runtime =
        LocalRuntime::machine_with_hidden(parent.path().join("bot"), vec![hidden.clone()]).unwrap();
    for forbidden in [hidden.as_path(), parent.path()] {
        assert!(
            runtime
                .with_machine_access(false, &[forbidden.to_str().unwrap().into()], None)
                .is_err()
        );
    }
    assert!(
        runtime
            .with_machine_access(false, &[], Some(r"C:\"))
            .is_err()
    );
    assert!(
        runtime
            .with_machine_access(false, &[r"C:\".into()], None)
            .is_err()
    );
    let before = icacls(&first, &[]);
    let run = runtime
        .with_machine_access(
            false,
            &[
                first.to_str().unwrap().into(),
                last.to_str().unwrap().into(),
            ],
            None,
        )
        .unwrap();
    let result = run
        .execute(Action::Shell {
            command: "[IO.File]::WriteAllText('started','x')".into(),
        })
        .await;
    assert_eq!(result.status, ActionStatus::Failed, "{result:?}");
    assert!(!runtime.workspace().join("started").exists());
    assert!(
        result.output.text.contains(r"\z-ambient-write"),
        "the failing directory must be the second root: {result:?}"
    );
    assert_eq!(icacls(&first, &[]), before);

    let nested = first.join("open-child.txt");
    std::fs::write(&nested, "owner").unwrap();
    icacls(&nested, &["/grant", "*S-1-5-11:M"]);
    let run = runtime
        .with_machine_access(false, &[first.to_str().unwrap().into()], None)
        .unwrap();
    let result = run
        .execute(Action::Shell {
            command: "[IO.File]::WriteAllText('started','x')".into(),
        })
        .await;
    assert_eq!(result.status, ActionStatus::Failed, "{result:?}");
    assert!(result.output.text.contains("open-child.txt"), "{result:?}");
    assert!(!runtime.workspace().join("started").exists());
    assert_eq!(icacls(&first, &[]), before);
}

#[tokio::test]
async fn owner_snapshot_revokes_only_one_bots_live_capability() {
    use neha_computer::channel::AccessFrame;
    use neha_computer::resident::{Runtimes, bot_runtime, open_delivery};
    let parent = tempfile::tempdir().unwrap();
    let shared = private_dir(parent.path(), "shared long directory");
    let bots = parent.path().join("bots");
    let runtimes = Runtimes::default();
    let a = neha::id::Id::new().to_string();
    let b = neha::id::Id::new().to_string();
    let roots = vec![shared.to_str().unwrap().into()];
    let granted = AccessFrame {
        cli_bridges: Default::default(),
        full_access: false,
        write_roots: roots.clone(),
        read_roots: Vec::new(),
        current_grants: Some(roots),
        current_read_grants: None,
    };
    let open = |bot: &str, access: &AccessFrame| {
        neha_computer::resident::reconcile_action_grants(&bots, bot, access).unwrap();
        bot_runtime(
            &bots,
            &[],
            &[],
            &neha_computer::ReadIsolation::none(),
            &runtimes,
            bot,
            access,
            None,
            false,
        )
        .unwrap()
    };
    let bot_b = open(&b, &granted);
    let result = bot_b
        .execute(Action::Shell {
            command: format!(
                "[IO.File]::WriteAllText({}, 'b')",
                ps_quote(&shared.join("b"))
            ),
        })
        .await;
    assert_eq!(result.status, ActionStatus::Succeeded, "{result:?}");
    let only_b = icacls(&shared, &[]);
    let bot_a = open(&a, &granted);
    let ready = bot_a.workspace().join("ready");
    let release = bot_a.workspace().join("release");
    let revoked_file = shared.join("revoked");
    let command = format!(
        "[IO.File]::WriteAllText({},'a'); [IO.File]::WriteAllText({},[string]$PID); while (-not [IO.File]::Exists({})) {{ Start-Sleep -Milliseconds 20 }}; try {{ [IO.File]::WriteAllText({},'a'); exit 99 }} catch {{ exit 0 }}",
        ps_quote(&shared.join("a")),
        ps_quote(&ready),
        ps_quote(&release),
        ps_quote(&revoked_file)
    );
    let task = tokio::spawn(async move { bot_a.execute(Action::Shell { command }).await });
    wait_for_pid_file(&ready).await;
    let both = icacls(&shared, &[]);
    assert_ne!(both, only_b);
    // A File delivery carries no folder roots: it writes through the
    // narrowed runtime inside the Bot's Workspace.
    open_delivery(
        &bots,
        &[],
        &[],
        &neha_computer::ReadIsolation::none(),
        &runtimes,
        &a,
        false,
        &[],
        false,
    )
    .unwrap();
    open(&a, &AccessFrame::default());
    assert_eq!(icacls(&shared, &[]), both);
    if let Some(alias) = super::windows_machine::short_path(&shared) {
        open(
            &a,
            &AccessFrame {
                cli_bridges: Default::default(),
                current_grants: Some(vec![alias.to_str().unwrap().into()]),
                ..Default::default()
            },
        );
        assert_eq!(
            icacls(&shared, &[]),
            both,
            "a retained alias keeps the capability"
        );
    }
    open(
        &a,
        &AccessFrame {
            cli_bridges: Default::default(),
            current_grants: Some(vec![]),
            ..Default::default()
        },
    );
    assert_eq!(icacls(&shared, &[]), only_b);
    std::fs::write(release, "go").unwrap();
    let result = task.await.unwrap();
    assert_eq!(result.status, ActionStatus::Succeeded, "{result:?}");
    assert!(!revoked_file.exists());
}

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
async fn a_windows_shell_writes_inside_but_not_outside_the_workspace() {
    let workspace = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let inside_file = workspace.path().join("inside.txt");
    let outside_file = outside.path().join("outside.txt");
    let runtime = LocalRuntime::machine_with_hidden(workspace.path(), Vec::new()).unwrap();
    let result = runtime
        .execute(Action::Shell {
            command: format!(
                "[IO.File]::WriteAllText({}, 'inside'); try {{ [IO.File]::WriteAllText({}, 'outside') }} catch {{ Write-Output 'denied' }}",
                ps_quote(&inside_file),
                ps_quote(&outside_file),
            ),
        })
        .await;
    assert_eq!(result.status, ActionStatus::Succeeded, "{result:?}");
    assert_eq!(std::fs::read_to_string(inside_file).unwrap(), "inside");
    assert!(
        !outside_file.exists(),
        "the shell wrote outside its workspace"
    );
    assert!(result.output.text.contains("denied"), "{result:?}");
}

#[tokio::test]
async fn cmd_del_cannot_delete_outside_the_windows_workspace() {
    let workspace = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let inside_file = workspace.path().join("inside.txt");
    let outside_file = outside.path().join("outside.txt");
    std::fs::write(&inside_file, "inside").unwrap();
    std::fs::write(&outside_file, "outside").unwrap();
    let runtime = LocalRuntime::machine_with_hidden(workspace.path(), Vec::new()).unwrap();

    let inside = runtime
        .execute(Action::Shell {
            command: format!("cmd.exe /d /c del \"{}\"", inside_file.display()),
        })
        .await;
    assert_eq!(inside.status, ActionStatus::Succeeded, "{inside:?}");
    assert!(!inside_file.exists());

    let outside = runtime
        .execute(Action::Shell {
            command: format!("cmd.exe /d /c del \"{}\"", outside_file.display()),
        })
        .await;
    assert_eq!(std::fs::read_to_string(outside_file).unwrap(), "outside");
    assert!(outside.output.text.contains("stderr:"), "{outside:?}");
}

#[tokio::test]
async fn a_low_windows_shell_cannot_read_hidden_configuration() {
    let workspace = tempfile::tempdir().unwrap();
    let hidden = tempfile::tempdir().unwrap();
    let marker = hidden.path().join("credential.txt");
    std::fs::write(&marker, "secret-value").unwrap();
    assert!(LocalRuntime::probe_sandbox_read_hiding(&[hidden.path().into()]).unwrap());
    LocalRuntime::probe_sandbox_with_hidden(&[hidden.path().into()]).unwrap();
    let runtime =
        LocalRuntime::machine_with_hidden(workspace.path(), vec![hidden.path().into()]).unwrap();
    let result = runtime
        .execute(Action::Shell {
            command: format!("Get-Content -LiteralPath {}", ps_quote(&marker)),
        })
        .await;
    assert_eq!(result.status, ActionStatus::Failed, "{result:?}");
    assert!(!result.output.text.contains("secret-value"), "{result:?}");
    assert_eq!(std::fs::read_to_string(marker).unwrap(), "secret-value");
}

#[tokio::test]
async fn a_windows_token_failure_is_fail_closed() {
    neha_computer::local::test_support::force_next_windows_token_failure();
    assert!(LocalRuntime::probe_sandbox().is_err());
}

#[tokio::test]
async fn a_windows_workspace_hard_link_is_refused() {
    let workspace = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let outside_file = outside.path().join("outside.txt");
    let link = workspace.path().join("linked.txt");
    std::fs::write(&outside_file, "outside").unwrap();
    std::fs::hard_link(&outside_file, &link).unwrap();
    assert!(LocalRuntime::machine_with_hidden(workspace.path(), Vec::new()).is_err());
    assert_eq!(std::fs::read_to_string(outside_file).unwrap(), "outside");
}

#[tokio::test]
async fn the_windows_fence_probe_handles_spaces_and_quotes_in_paths() {
    let root = tempfile::Builder::new()
        .prefix("neha probe ' ")
        .tempdir()
        .unwrap();
    let temporary = tempfile::Builder::new()
        .prefix("neha temp ' ")
        .tempdir()
        .unwrap();
    assert!(
        neha_computer::local::test_support::windows_probe_sandbox_at(
            root.path(),
            temporary.path(),
            &[],
        )
        .unwrap()
    );
}

#[tokio::test]
async fn a_windows_workspace_junction_is_refused_before_it_is_followed() {
    let parent = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let junction = parent.path().join("bot");
    create_test_junction(&junction, outside.path());
    assert!(LocalRuntime::machine_with_hidden(&junction, Vec::new()).is_err());
}

#[tokio::test]
async fn a_windows_parent_junction_cannot_create_a_bot_folder_outside() {
    let parent = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let junction = parent.path().join("workspace");
    create_test_junction(&junction, outside.path());
    let bot = junction.join("bot");
    assert!(!bot.exists());
    assert!(LocalRuntime::machine_with_hidden(&bot, Vec::new()).is_err());
    assert!(!outside.path().join("bot").exists());
}

#[tokio::test]
async fn a_windows_runtime_accepts_verified_verbatim_paths() {
    let workspace = tempfile::tempdir().unwrap();
    let hidden = tempfile::tempdir().unwrap();
    let workspace = std::fs::canonicalize(workspace.path()).unwrap();
    let hidden = std::fs::canonicalize(hidden.path()).unwrap();
    assert!(workspace.to_string_lossy().starts_with("\\\\?\\"));
    assert!(hidden.to_string_lossy().starts_with("\\\\?\\"));
    LocalRuntime::machine_with_hidden(&workspace, vec![hidden]).unwrap();
}

#[tokio::test]
async fn a_windows_read_probe_failure_is_not_reported_as_hidden() {
    let root = tempfile::tempdir().unwrap();
    let temporary = tempfile::tempdir().unwrap();
    let missing = root.path().join("missing-hidden-directory");
    assert!(
        !neha_computer::local::test_support::windows_probe_sandbox_at(
            root.path(),
            temporary.path(),
            &[missing],
        )
        .unwrap()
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
    let cwd = private_dir(folder.path(), "cwd");
    let before = icacls(&cwd, &[]);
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
    assert_eq!(icacls(&cwd, &[]), before);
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

#[tokio::test]
async fn two_bots_read_a_shared_preexisting_toolchain_file() {
    let Some(file) = toolchain_probe_file() else {
        eprintln!("skipping: this machine has no toolchain file to read");
        return;
    };
    let length = std::fs::metadata(&file).unwrap().len();
    let first = tempfile::tempdir().unwrap();
    let second = tempfile::tempdir().unwrap();
    let first_runtime = LocalRuntime::machine_with_hidden(first.path(), Vec::new()).unwrap();
    let second_runtime = LocalRuntime::machine_with_hidden(second.path(), Vec::new()).unwrap();
    // Each Bot folder has its own capability SID. The first Bot's toolchain
    // ACE does not cover the second Bot, so both shells must read the entry.
    for runtime in [&first_runtime, &second_runtime] {
        let result = runtime
            .execute(Action::Shell {
                command: format!("([IO.File]::ReadAllBytes({})).Length", ps_quote(&file)),
            })
            .await;
        assert_eq!(
            result.status,
            ActionStatus::Succeeded,
            "{file:?}: {result:?}"
        );
        let stdout = result
            .output
            .shell
            .as_ref()
            .map(|shell| shell.stdout.trim())
            .unwrap_or_default();
        assert_eq!(stdout, length.to_string(), "{file:?}: {result:?}");
    }
}

#[tokio::test]
async fn a_preexisting_read_grant_file_is_readable_and_revocation_takes_it_back() {
    let bot = tempfile::tempdir().unwrap();
    let grant = tempfile::tempdir().unwrap();
    let file = grant.path().join("notes.txt");
    std::fs::write(&file, "grant notes").unwrap();
    let runtime = LocalRuntime::machine_with_hidden(bot.path(), Vec::new()).unwrap();
    let grant_text = grant.path().to_string_lossy().into_owned();
    // The daemon records the complete read-only list before it applies the
    // folder's capability.
    reconcile_read_grants(runtime.workspace(), std::slice::from_ref(&grant_text));
    // A standing read grant names a folder that already held a file: the
    // recursive read ACE must reach that file, not only future ones.
    let granted = request_access(
        &runtime,
        false,
        &[],
        &[grant.path().to_string_lossy().into_owned()],
        None,
    )
    .unwrap();
    let read = granted
        .execute(Action::Shell {
            command: format!("Get-Content -LiteralPath {}", ps_quote(&file)),
        })
        .await;
    assert_eq!(read.status, ActionStatus::Succeeded, "{read:?}");
    assert!(read.output.text.contains("grant notes"), "{read:?}");

    // Revocation removes the read ACE from the pre-existing entry too.
    reconcile_read_grants(granted.workspace(), &[]);
    let after = granted
        .execute(Action::Shell {
            command: format!("Get-Content -LiteralPath {}", ps_quote(&file)),
        })
        .await;
    assert_eq!(after.status, ActionStatus::Failed, "{after:?}");
    assert!(!after.output.text.contains("grant notes"), "{after:?}");
}

/// A revocation that happens while no daemon is connected leaves the folder's
/// ACE behind, because no reconcile ran. A token built afterwards must still
/// not read it: the grant's capability SID is derived per grant and only the
/// current list reaches a new token.
#[tokio::test]
async fn a_restarted_token_without_a_read_grant_cannot_read_the_folder() {
    let bot = tempfile::tempdir().unwrap();
    let grant = tempfile::tempdir().unwrap();
    let file = grant.path().join("notes.txt");
    std::fs::write(&file, "grant notes").unwrap();
    let grant_text = grant.path().to_string_lossy().into_owned();

    let first = LocalRuntime::machine_with_hidden(bot.path(), Vec::new()).unwrap();
    reconcile_read_grants(first.workspace(), std::slice::from_ref(&grant_text));
    let granted =
        request_access(&first, false, &[], std::slice::from_ref(&grant_text), None).unwrap();
    let read = granted
        .execute(Action::Shell {
            command: format!("Get-Content -LiteralPath {}", ps_quote(&file)),
        })
        .await;
    assert_eq!(read.status, ActionStatus::Succeeded, "{read:?}");

    // The daemon restarts and the Space's next action no longer names the
    // grant. The old ACE is still on the directory; the new token is not.
    let restarted = LocalRuntime::machine_with_hidden(bot.path(), Vec::new()).unwrap();
    let after = request_access(&restarted, false, &[], &[], None).unwrap();
    let read = after
        .execute(Action::Shell {
            command: format!("Get-Content -LiteralPath {}", ps_quote(&file)),
        })
        .await;
    assert_eq!(read.status, ActionStatus::Failed, "{read:?}");
    assert!(!read.output.text.contains("grant notes"), "{read:?}");
}

#[tokio::test]
async fn a_one_off_run_directory_restores_its_existing_children() {
    let folder = tempfile::tempdir().unwrap();
    let cwd = private_dir(folder.path(), "cwd");
    let existing = cwd.join("existing.txt");
    std::fs::write(&existing, "existing").unwrap();
    let before = icacls(&existing, &[]);
    let runtime = LocalRuntime::machine(folder.path().join("bot")).unwrap();
    let runtime = request_access_once(&runtime, &[], &[], Some(cwd.to_str().unwrap())).unwrap();
    let result = runtime
        .execute(Action::Shell {
            command: format!("Get-Content -LiteralPath {}", ps_quote(&existing)),
        })
        .await;
    assert_eq!(result.status, ActionStatus::Succeeded, "{result:?}");
    assert!(result.output.text.contains("existing"), "{result:?}");
    assert_eq!(
        icacls(&existing, &[]),
        before,
        "a one-off root's existing child keeps its ACL"
    );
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

/// A read-only patch for the shell's own test fixture: a directory whose
/// access-control list names only the machine user, so the restricted token
/// cannot read it without a capability.
fn user_private_dir(parent: &std::path::Path, name: &str) -> std::path::PathBuf {
    let path = parent.join(name);
    std::fs::create_dir(&path).unwrap();
    let user = std::process::Command::new("whoami.exe").output().unwrap();
    assert!(user.status.success());
    let grant = format!("{}:(OI)(CI)F", String::from_utf8_lossy(&user.stdout).trim());
    icacls(&path, &["/grant:r", &grant]);
    icacls(&path, &["/inheritance:r"]);
    path
}

#[tokio::test]
async fn a_granted_windows_shell_reads_its_folder_but_not_the_user_profile() {
    let parent = tempfile::tempdir().unwrap();
    let home = user_private_dir(parent.path(), "home");
    let secret = home.join("secret.txt");
    std::fs::write(&secret, "top-secret-value").unwrap();
    let bot = home.join("bot");
    std::fs::create_dir(&bot).unwrap();
    let runtime = LocalRuntime::machine(&bot).unwrap();

    let blocked = runtime
        .execute(Action::Shell {
            command: format!("Get-Content -LiteralPath {}", ps_quote(&secret)),
        })
        .await;
    assert_eq!(blocked.status, ActionStatus::Failed, "{blocked:?}");
    assert!(
        !blocked.output.text.contains("top-secret-value"),
        "{blocked:?}"
    );

    // The same token still writes and reads the folder it owns.
    let inside = runtime
        .execute(Action::Shell {
            command:
                "[IO.File]::WriteAllText('inside.txt', 'ok'); [IO.File]::ReadAllText('inside.txt')"
                    .to_owned(),
        })
        .await;
    assert_eq!(inside.status, ActionStatus::Succeeded, "{inside:?}");
    assert_eq!(
        std::fs::read_to_string(bot.join("inside.txt")).unwrap(),
        "ok"
    );
}
