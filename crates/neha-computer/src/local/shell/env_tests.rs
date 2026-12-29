//! The env tests, gathered: the `PATH` and session cwd rules, the Local
//! office interpreter, the Worker container environment, and the macOS
//! shell path.

use super::env::{SHELL_PATH, is_neha_env_key};
use super::{LocalRuntime, SessionWait, TERM_DEFAULT};

/// A macOS shell must find the programs the User's terminal finds.
#[cfg(all(test, target_os = "macos"))]
mod macos_tests {
    use super::SHELL_PATH;

    #[test]
    fn shell_path_searches_homebrew_and_the_local_prefix() {
        let directories: Vec<&str> = SHELL_PATH.split(':').collect();
        assert!(directories.contains(&"/opt/homebrew/bin"));
        assert!(directories.contains(&"/opt/homebrew/sbin"));
        assert!(directories.contains(&"/usr/local/bin"));
    }
}

/// The PATH a managed or Local shell searches, and the session cwd rules.
#[cfg(all(test, unix))]
mod path_tests {
    use std::ffi::OsStr;
    use std::os::unix::fs::{PermissionsExt as _, symlink};
    use std::path::{Path, PathBuf};

    use tokio::io::AsyncReadExt as _;

    use super::{LocalRuntime, SHELL_PATH, SessionWait};

    #[test]
    fn a_local_path_preserves_host_dirs_discovers_toolchain_bins_and_keeps_cli_dir_first() {
        let fixture = tempfile::tempdir().unwrap();
        let bot_dir = fixture.path().join("workspace/bot-1");
        let home = fixture.path().join("home");
        let cli_dir = fixture.path().join("neha-cli");
        let custom_host_bin = fixture.path().join("custom-host-bin");
        for dir in [
            &bot_dir,
            &cli_dir,
            &custom_host_bin,
            &home.join(".local/bin"),
            &home.join(".pi/agent/bin"),
            &home.join(".nvm/versions/node/v22.0.0/bin"),
            &home.join(".hermes/node/bin"),
            &home.join(".hermes/node/lib/node_modules/npm/bin"),
            &home.join(".neha/runtime/bin"),
            &home.join(".neha/runtime/office/bin"),
            &home.join(".neha/runtime/office/Scripts"),
        ] {
            std::fs::create_dir_all(dir).unwrap();
        }
        std::fs::write(home.join(".hermes/node/bin/node"), "#!/bin/sh\n").unwrap();
        std::fs::write(custom_host_bin.join("uv"), "#!/bin/sh\necho user-uv\n").unwrap();
        std::fs::write(
            home.join(".neha/runtime/bin/uv"),
            "#!/bin/sh\necho managed-uv\n",
        )
        .unwrap();
        symlink(
            home.join(".hermes/node/bin/node"),
            home.join(".local/bin/node"),
        )
        .unwrap();
        let home = std::fs::canonicalize(&home).unwrap();
        let cli_dir = std::fs::canonicalize(&cli_dir).unwrap();
        let custom_host_bin = std::fs::canonicalize(&custom_host_bin).unwrap();

        let mut runtime = LocalRuntime::machine(&bot_dir).unwrap();
        runtime.cli_dir = Some(cli_dir.clone());

        // Host PATH includes a custom directory outside toolchain roots, a
        // duplicate of `cli_dir`, and an empty component (which must not become
        // an implicit `.` in PATH).
        let inherited = format!(
            "{}::/usr/bin:{}",
            custom_host_bin.display(),
            cli_dir.display()
        );
        let built = runtime.unix_shell_path_for(OsStr::new(&inherited), Some(&home));
        let directories: Vec<PathBuf> = std::env::split_paths(&built).collect();

        assert_eq!(
            directories.first(),
            Some(&cli_dir),
            "cli_dir must be first: {directories:?}"
        );
        assert_eq!(
            directories.iter().filter(|dir| *dir == &cli_dir).count(),
            1,
            "cli_dir must not be duplicated: {directories:?}"
        );
        assert!(
            !directories.iter().any(|dir| dir.as_os_str().is_empty()),
            "empty PATH segments must be skipped: {directories:?}"
        );
        assert_eq!(
            directories.get(1),
            Some(&custom_host_bin),
            "host PATH directories must follow cli_dir in order: {directories:?}"
        );
        for fallback in std::env::split_paths(SHELL_PATH) {
            assert!(
                directories.contains(&fallback),
                "SHELL_PATH fallback {} missing: {directories:?}",
                fallback.display()
            );
        }
        for expected in [
            ".local/bin",
            ".pi/agent/bin",
            ".nvm/versions/node/v22.0.0/bin",
            ".hermes/node/bin",
        ] {
            assert!(
                directories.contains(&home.join(expected)),
                "{expected} missing from the Local PATH: {directories:?}"
            );
        }
        assert!(
            !directories.contains(&home.join(".hermes/node/lib/node_modules/npm/bin")),
            ".hermes internals must not join PATH: {directories:?}"
        );
        let runtime_bin = home.join(".neha/runtime/bin");
        let runtime_bin_index = directories
            .iter()
            .position(|dir| dir == &runtime_bin)
            .unwrap_or_else(|| panic!("the managed runtime bin joins PATH: {directories:?}"));
        let host_index = directories
            .iter()
            .position(|dir| dir == &custom_host_bin)
            .expect("the custom host bin");
        assert!(
            runtime_bin_index > host_index,
            "the managed runtime bin is appended after the inherited PATH, so the user's \
             own uv and python keep priority: {directories:?}"
        );
        for fallback in std::env::split_paths(SHELL_PATH) {
            let fallback_index = directories
                .iter()
                .position(|dir| dir == &fallback)
                .expect("a system default directory");
            assert!(
                runtime_bin_index > fallback_index,
                "the managed runtime bin stays after system defaults: {directories:?}"
            );
        }
        for excluded in [
            home.join(".neha/runtime/office/bin"),
            home.join(".neha/runtime/office/Scripts"),
        ] {
            assert!(
                !directories.contains(&excluded),
                "the isolated office environment must never join PATH: {directories:?}"
            );
        }
    }

    #[tokio::test]
    async fn a_local_shell_and_process_start_find_the_cli_directory() {
        let fixture = tempfile::tempdir().unwrap();
        let bot_dir = fixture.path().join("workspace/bot-1");
        let cli_dir = fixture.path().join("neha-cli");
        for dir in [&bot_dir, &cli_dir] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let cli = cli_dir.join("neha-test-cli");
        std::fs::write(&cli, "#!/bin/sh\necho from-cli-dir\n").unwrap();
        std::fs::set_permissions(&cli, std::fs::Permissions::from_mode(0o755)).unwrap();
        let cli_dir = std::fs::canonicalize(&cli_dir).unwrap();

        let mut runtime = LocalRuntime::machine(&bot_dir).unwrap();
        runtime.cli_dir = Some(cli_dir);

        let shell_result = runtime.shell("neha-test-cli").await;
        assert_eq!(
            shell_result.status,
            crate::action::ActionStatus::Succeeded,
            "{shell_result:?}"
        );
        assert!(
            shell_result.output.text.contains("from-cli-dir"),
            "shell output missing the CLI directory: {}",
            shell_result.output.text
        );

        // `process_start` uses `spawn_session` -> `shell_command_with` ->
        // `configure_shell_command`, so it must see the exact same PATH.
        let mut session = runtime
            .spawn_session("neha-test-cli", None, false, &[], &[])
            .await
            .expect("a Local process session spawns");
        let mut stdout = String::new();
        if let Some(mut reader) = session.stdout.take() {
            reader.read_to_string(&mut stdout).await.unwrap();
        }
        let SessionWait::Child(mut child) = session.wait;
        let status = child.wait().await.unwrap();
        assert!(status.success(), "session failed ({status}): {stdout}");
        assert!(
            stdout.contains("from-cli-dir"),
            "process session output missing the CLI directory: {stdout}"
        );
    }

    #[tokio::test]
    async fn a_local_shell_preserves_host_terminal_env_strips_neha_vars_and_sets_workspace() {
        // Unique variable names: non-NEHA dev/proxy vars must survive, while
        // every `NEHA_*` (any ASCII case) from the daemon's environment must be
        // stripped and replaced only by `NEHA_WORKING_DIR` + `io.env`.
        const HOST_PROXY_VAR: &str = "HTTPS_PROXY_NEHA_LOCAL_TEST";
        const HOST_DEV_VAR: &str = "CARGO_REGISTRIES_NEHA_LOCAL_TEST";
        const STRIP_UPPER: &str = "NEHA_MASTER_KEY_LOCAL_TEST";
        const STRIP_LOWER: &str = "neha_provider_key_local_test";
        let mut env = crate::test_env::EnvGuard::lock_async().await;
        env.set(HOST_PROXY_VAR, "http://127.0.0.1:7890");
        env.set(HOST_DEV_VAR, "custom-registry");
        env.set(STRIP_UPPER, "daemon-master-secret");
        env.set(STRIP_LOWER, "daemon-lower-secret");
        let host_home = std::env::var("HOME").ok().filter(|value| !value.is_empty());

        let fixture = tempfile::tempdir().unwrap();
        let bot_dir = fixture.path().join("workspace/bot-1");
        std::fs::create_dir_all(&bot_dir).unwrap();
        let runtime = LocalRuntime::machine(&bot_dir).unwrap().with_env(vec![
            ("NEHA_BOT_TOKEN".to_owned(), "run-bot-token".to_owned()),
            ("CUSTOM_IO_VAR".to_owned(), "from-io-env".to_owned()),
            (
                "NEHA_WORKING_DIR".to_owned(),
                "/shadowed-caller-workspace".to_owned(),
            ),
        ]);

        let command = format!(
            "printf 'HOME=%s\\nWS=%s\\nPROXY=%s\\nDEV=%s\\nUPPER=%s\\nLOWER=%s\\nTOKEN=%s\\nIO=%s\\n' \
             \"$HOME\" \"$NEHA_WORKING_DIR\" \"${HOST_PROXY_VAR}\" \"${HOST_DEV_VAR}\" \
             \"${STRIP_UPPER}\" \"${STRIP_LOWER}\" \"$NEHA_BOT_TOKEN\" \"$CUSTOM_IO_VAR\""
        );
        let shell_result = runtime.shell(&command).await;
        // A Managed runtime still clears env and isolates HOME to its
        // workspace.
        let managed_dir = fixture.path().join("managed");
        let managed = LocalRuntime::new(&managed_dir).unwrap();
        let managed_result = managed.shell(&command).await;
        drop(env);

        assert_eq!(
            shell_result.status,
            crate::action::ActionStatus::Succeeded,
            "{shell_result:?}"
        );
        let out = &shell_result.output.shell.as_ref().unwrap().stdout;
        if let Some(expected_home) = &host_home {
            assert!(
                out.contains(&format!("HOME={expected_home}\n")),
                "a Local shell must preserve host HOME ({expected_home}): {out}"
            );
            assert_ne!(
                Path::new(expected_home),
                runtime.workspace(),
                "test fixture workspace must differ from host HOME"
            );
        }
        assert!(
            out.contains(&format!("WS={}\n", runtime.workspace().display())),
            "a Local shell must set NEHA_WORKING_DIR to the Bot folder: {out}"
        );
        assert!(
            out.contains("PROXY=http://127.0.0.1:7890\n"),
            "a Local shell must preserve host proxy var: {out}"
        );
        assert!(
            out.contains("DEV=custom-registry\n"),
            "a Local shell must preserve host dev var: {out}"
        );
        assert!(
            out.contains("UPPER=\n"),
            "a Local shell must strip NEHA_* host var: {out}"
        );
        assert!(
            out.contains("LOWER=\n"),
            "a Local shell must strip lowercase neha_* host var: {out}"
        );
        assert!(
            out.contains("TOKEN=run-bot-token\n"),
            "a Local shell must inject io.env NEHA_BOT_TOKEN: {out}"
        );
        assert!(
            out.contains("IO=from-io-env\n"),
            "a Local shell must inject io.env entries: {out}"
        );

        assert_eq!(
            managed_result.status,
            crate::action::ActionStatus::Succeeded,
            "{managed_result:?}"
        );
        let managed_out = &managed_result.output.shell.as_ref().unwrap().stdout;
        assert!(
            managed_out.contains(&format!("HOME={}\n", managed.workspace().display())),
            "managed runtime keeps HOME pinned to workspace: {managed_out}"
        );
        assert!(
            managed_out.contains("WS=\n") && managed_out.contains("PROXY=\n"),
            "managed runtime keeps cleared environment: {managed_out}"
        );

        // A Local terminal session preserves a non-empty inherited TERM, or
        // falls back to TERM_DEFAULT when absent/empty.
        let expected_term = std::env::var("TERM")
            .ok()
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| super::TERM_DEFAULT.to_owned());
        let manager = super::super::ProcessManager::new();
        let owner = super::super::ProcessOwner {
            bot: "bot-1",
            run: "run-term",
        };
        let started = manager
            .start_now(
                &runtime,
                super::super::ProcessStartRequest {
                    bot: owner.bot,
                    run: owner.run,
                    command: "printf 'TERM=%s\\n' \"$TERM\"",
                    cwd: None,
                    pty: true,
                    wait: std::time::Duration::ZERO,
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
            .expect("a Local PTY session spawns");
        let finished = manager
            .read(
                owner,
                &started.session,
                super::super::ProcessCursors {
                    stdout: started.stdout.next_cursor,
                    stderr: started.stderr.next_cursor,
                },
                std::time::Duration::from_secs(5),
                true,
                crate::channel::ProcessReadView::Stream,
                None,
            )
            .await
            .expect("a Local PTY session finishes");
        let pty_out = format!("{}{}", started.stdout.text, finished.stdout.text);
        assert!(finished.exited, "PTY session exited: {finished:?}");
        assert_eq!(finished.exit_code, Some(0), "{pty_out:?}");
        assert!(
            pty_out.contains(&format!("TERM={expected_term}")),
            "expected TERM={expected_term}, got: {pty_out:?}"
        );
    }

    #[tokio::test]
    async fn session_cwd_accepts_a_native_directory_and_managed_keeps_its_fence() {
        let fixture = tempfile::tempdir().unwrap();
        let base = fixture.path().canonicalize().unwrap();
        let bot_dir = base.join("workspace/bot-1");
        let sub_in_bot = bot_dir.join("sub");
        let outside = base.join("outside");
        let outside_sub = outside.join("nested");
        let hidden = base.join("hidden");
        for dir in [&sub_in_bot, &outside_sub, &hidden] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let regular_file = bot_dir.join("file.txt");
        std::fs::write(&regular_file, "x").unwrap();
        let symlink_to_outside = bot_dir.join("link-out");
        symlink(&outside, &symlink_to_outside).unwrap();

        // 1. A Local session accepts relative, absolute outside, and symlink
        // cwd; refuses empty, NUL, non-dir, and missing paths.
        let local = LocalRuntime::machine(&bot_dir).unwrap();
        assert_eq!(local.resolve_session_cwd(None).unwrap(), None);
        assert_eq!(
            local.resolve_session_cwd(Some("sub")).unwrap(),
            Some(bot_dir.join("sub"))
        );
        assert_eq!(
            local
                .resolve_session_cwd(Some(outside_sub.to_str().unwrap()))
                .unwrap(),
            Some(outside_sub.clone())
        );
        assert_eq!(
            local
                .resolve_session_cwd(Some(symlink_to_outside.to_str().unwrap()))
                .unwrap(),
            Some(symlink_to_outside.clone())
        );
        for bad in [
            "",
            "   ",
            "sub\0bad",
            regular_file.to_str().unwrap(),
            base.join("does-not-exist").to_str().unwrap(),
        ] {
            assert!(
                local.resolve_session_cwd(Some(bad)).is_err(),
                "a Local session should refuse {bad:?}"
            );
        }
        // A real spawn lands in the requested outside cwd.
        let mut session = local
            .spawn_session("pwd", Some(outside_sub.to_str().unwrap()), false, &[], &[])
            .await
            .expect("a Local session spawns in the requested cwd");
        let mut pwd = String::new();
        if let Some(mut reader) = session.stdout.take() {
            reader.read_to_string(&mut pwd).await.unwrap();
        }
        let SessionWait::Child(mut child) = session.wait;
        assert!(child.wait().await.unwrap().success());
        assert_eq!(
            std::fs::canonicalize(pwd.trim()).unwrap(),
            outside_sub,
            "the Local process ran in the requested cwd"
        );

        // 2. Managed mode accepts subdirectories inside root (keeping HOME
        // unchanged) and refuses paths outside root.
        let managed = LocalRuntime::new(&bot_dir).unwrap();
        assert_eq!(
            managed.resolve_session_cwd(Some("sub")).unwrap(),
            Some(sub_in_bot.clone())
        );
        assert!(
            managed
                .resolve_session_cwd(Some(outside.to_str().unwrap()))
                .is_err()
        );
        assert!(managed.resolve_session_cwd(Some("../..")).is_err());
        let mut managed_session = managed
            .spawn_session(
                "printf '%s|%s' \"$(pwd)\" \"$HOME\"",
                Some("sub"),
                false,
                &[],
                &[],
            )
            .await
            .expect("managed session spawns in workspace subdir");
        let mut managed_out = String::new();
        if let Some(mut reader) = managed_session.stdout.take() {
            reader.read_to_string(&mut managed_out).await.unwrap();
        }
        let SessionWait::Child(mut child) = managed_session.wait;
        assert!(child.wait().await.unwrap().success());
        assert_eq!(
            managed_out,
            format!("{}|{}", sub_in_bot.display(), bot_dir.display()),
            "managed cwd changes pwd without changing HOME"
        );
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn hosted_bwrap_process_start_cwd_maps_into_workspace_and_keeps_home() {
        if std::env::var_os("NEHA_TEST_BWRAP").is_none() {
            eprintln!("skipping hosted bwrap cwd test: NEHA_TEST_BWRAP is not set");
            return;
        }
        let fixture = tempfile::tempdir().unwrap();
        let ws = fixture.path().join("workspace");
        let sub = ws.join("repo/worktree");
        std::fs::create_dir_all(&sub).unwrap();
        let runtime = LocalRuntime::hosted(&ws).expect("hosted bwrap starts");

        for requested in ["repo/worktree", "/workspace/repo/worktree"] {
            let mut session = runtime
                .spawn_session(
                    "printf '%s|%s' \"$(pwd)\" \"$HOME\"",
                    Some(requested),
                    false,
                    &[],
                    &[],
                )
                .await
                .expect("hosted session spawns in workspace subdir");
            let mut out = String::new();
            if let Some(mut reader) = session.stdout.take() {
                reader.read_to_string(&mut out).await.unwrap();
            }
            let SessionWait::Child(mut child) = session.wait;
            assert!(child.wait().await.unwrap().success(), "{out}");
            assert_eq!(out, "/workspace/repo/worktree|/workspace");
        }
        let host_prefix = fixture.path().to_string_lossy().into_owned();
        for bad in [
            "/etc",
            "/workspace/../etc",
            "../outside",
            "/workspace/nonexistent",
        ] {
            let err = runtime
                .spawn_session("pwd", Some(bad), false, &[], &[])
                .await
                .err()
                .unwrap_or_else(|| panic!("hosted mode must refuse cwd {bad:?}"));
            let message = err.error.unwrap_or(err.output.text);
            assert!(
                !message.contains(&host_prefix),
                "hosted cwd error for {bad:?} leaked host path ({host_prefix}): {message}"
            );
        }
    }

    #[test]
    fn session_cwd_refusals_do_not_leak_host_paths() {
        let fixture = tempfile::tempdir().unwrap();
        let base = fixture.path().canonicalize().unwrap();
        let host_prefix = base.to_string_lossy().into_owned();
        let managed_root = base.join("managed-ws");
        let denied_dir = managed_root.join("denied-dir");
        let secret_outside = base.join("secret-canonical-target");
        for dir in [&denied_dir, &secret_outside] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let managed_symlink = managed_root.join("sym-escape");
        symlink(&secret_outside, &managed_symlink).unwrap();

        let err_msg = |res: Result<Option<PathBuf>, crate::action::ActionResult>| -> String {
            let err = res.expect_err("cwd must be refused");
            err.error.unwrap_or(err.output.text)
        };

        for runtime in [
            LocalRuntime::new(&managed_root)
                .unwrap()
                .with_denied(vec![denied_dir.clone()]),
            LocalRuntime::worker(&managed_root)
                .unwrap()
                .with_denied(vec![denied_dir.clone()]),
        ] {
            for rel in ["denied-dir", "denied-dir/missing"] {
                let msg = err_msg(runtime.resolve_session_cwd(Some(rel)));
                assert!(
                    msg.contains("hidden or protected"),
                    "denied path {rel:?} must be refused: {msg}"
                );
                assert!(!msg.contains(&host_prefix), "leaked host path: {msg}");
            }
            let sym_msg = err_msg(runtime.resolve_session_cwd(Some("sym-escape")));
            assert!(
                sym_msg.contains("symlink"),
                "symlink in workspace must be refused: {sym_msg}"
            );
            assert!(
                !sym_msg.contains("secret-canonical-target") && !sym_msg.contains(&host_prefix),
                "leaked target or host path: {sym_msg}"
            );
            let miss_msg = err_msg(runtime.resolve_session_cwd(Some("does-not-exist")));
            assert!(
                !miss_msg.contains(&host_prefix),
                "missing relative path leaked host path: {miss_msg}"
            );
        }

        // Hosted mode (without needing bwrap) maps /workspace/nonexistent,
        // refuses host self.root paths directly, and never leaks host paths.
        let mut hosted_like = LocalRuntime::new(&managed_root).unwrap();
        hosted_like.hosted = Some(PathBuf::from("/nonexistent/bwrap"));
        let host_root_str = managed_root.to_string_lossy().into_owned();
        for bad in [
            "/workspace/nonexistent",
            "/workspace/../etc",
            "/etc",
            "../outside",
            "/workspace/sym-escape",
        ] {
            let msg = err_msg(hosted_like.resolve_session_cwd(Some(bad)));
            assert!(
                !msg.contains(&host_prefix) && !msg.contains("secret-canonical-target"),
                "hosted error for {bad:?} leaked host/target path: {msg}"
            );
        }
        let host_root_msg = err_msg(hosted_like.resolve_session_cwd(Some(&host_root_str)));
        assert!(
            host_root_msg.contains("must stay inside this Hosted Computer's workspace"),
            "hosted mode must refuse raw host self.root path: {host_root_msg}"
        );
    }
}

/// A Local shell exports the verified managed office interpreter as
/// `NEHA_OFFICE_PYTHON`, and never lets a host, caller, or Vault value stand in
/// for it.
#[cfg(all(test, unix))]
mod machine_office_env_tests {
    use std::ffi::{OsStr, OsString};
    use std::os::unix::fs::PermissionsExt as _;
    use std::path::{Path, PathBuf};

    use tokio::process::Command;

    use super::LocalRuntime;

    fn executable(path: &Path) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn write_receipt(home: &Path, python_rel_path: &str) {
        let receipt = serde_json::json!({
            "schemaVersion": 1,
            "manifestDigest": "0123456789abcdef",
            "pythonRelPath": python_rel_path,
            "packages": [{ "name": "python-docx", "version": "1.1.2" }],
            "verifiedAt": "2026-12-19T00:00:00Z",
        });
        std::fs::write(
            home.join(".neha/runtime/office/runtime-receipt.json"),
            serde_json::to_string(&receipt).unwrap(),
        )
        .unwrap();
    }

    /// Builds the receipt layout `office_runtime.rs` accepts and returns the
    /// verified interpreter path.
    fn verified_office_runtime(home: &Path) -> PathBuf {
        let interpreter = home.join(".neha/runtime/office/bin/python");
        executable(&interpreter);
        write_receipt(home, "bin/python");
        let expected = std::path::absolute(&interpreter).unwrap();
        assert_eq!(
            crate::local::office_python(home),
            Some(expected.clone()),
            "the test fixture must be a valid managed office receipt"
        );
        expected
    }

    fn environment(
        runtime: &LocalRuntime,
        entries: &[(String, String)],
    ) -> Vec<(OsString, Option<OsString>)> {
        runtime
            .configure_shell_command(Command::new("/bin/sh"), entries)
            .as_std()
            .get_envs()
            .map(|(name, value)| (name.to_os_string(), value.map(OsStr::to_os_string)))
            .collect()
    }

    fn value_of<'a>(
        environment: &'a [(OsString, Option<OsString>)],
        name: &str,
    ) -> Option<&'a OsStr> {
        environment
            .iter()
            .find(|(key, _)| key.as_os_str() == OsStr::new(name))
            .and_then(|(_, value)| value.as_deref())
    }

    #[test]
    fn a_machine_shell_exports_the_verified_office_python_without_touching_path() {
        let mut env = crate::test_env::EnvGuard::new();
        let fixture = tempfile::tempdir().unwrap();
        let home = fixture.path().join("home");
        let bot_dir = fixture.path().join("workspace/bot-1");
        std::fs::create_dir_all(&bot_dir).unwrap();
        // The managed runtime bin is existing PATH behavior; the isolated
        // office environment must never join it.
        std::fs::create_dir_all(home.join(".neha/runtime/bin")).unwrap();
        let expected = verified_office_runtime(&home);

        env.set("HOME", home.to_str().unwrap());
        env.remove("NEHA_OFFICE_RUNTIME");
        env.set("NEHA_OFFICE_PYTHON", "/host/forged/python");

        let runtime = LocalRuntime::machine(&bot_dir).unwrap();
        let caller = [
            (
                "NEHA_OFFICE_PYTHON".to_owned(),
                "/caller/forged/python".to_owned(),
            ),
            (
                "NEHA_WORKING_DIR".to_owned(),
                "/shadowed/workspace".to_owned(),
            ),
            ("NEHA_BOT_TOKEN".to_owned(), "run-bot-token".to_owned()),
            ("CUSTOM_IO_VAR".to_owned(), "from-io-env".to_owned()),
        ];
        let shell = environment(&runtime, &caller);

        assert_eq!(
            value_of(&shell, "NEHA_OFFICE_PYTHON"),
            Some(expected.as_os_str()),
            "the verified interpreter must override host and caller values"
        );
        assert_eq!(
            value_of(&shell, "NEHA_WORKING_DIR"),
            Some(runtime.workspace().as_os_str()),
            "NEHA_WORKING_DIR keeps its authoritative value"
        );
        assert_eq!(
            value_of(&shell, "NEHA_BOT_TOKEN"),
            Some(OsStr::new("run-bot-token")),
            "the run token still reaches the Local shell"
        );
        assert_eq!(
            value_of(&shell, "CUSTOM_IO_VAR"),
            Some(OsStr::new("from-io-env")),
            "request environment entries still reach the Local shell"
        );

        let path = value_of(&shell, "PATH").expect("the shell has a PATH");
        let directories: Vec<PathBuf> = std::env::split_paths(path).collect();
        for excluded in [
            home.join(".neha/runtime/office/bin"),
            home.join(".neha/runtime/office/Scripts"),
        ] {
            assert!(
                !directories.contains(&excluded),
                "the isolated office environment must never join PATH: {directories:?}"
            );
        }
        assert!(
            directories.contains(&home.join(".neha/runtime/bin")),
            "the managed runtime bin keeps its existing Local PATH behavior: {directories:?}"
        );
    }

    #[test]
    fn a_machine_shell_drops_office_python_when_disabled_or_unverified() {
        let mut env = crate::test_env::EnvGuard::new();
        let fixture = tempfile::tempdir().unwrap();
        let bot_dir = fixture.path().join("workspace/bot-1");
        std::fs::create_dir_all(&bot_dir).unwrap();
        let runtime = LocalRuntime::machine(&bot_dir).unwrap();
        env.set("NEHA_OFFICE_PYTHON", "/host/forged/python");
        let caller = [(
            "NEHA_OFFICE_PYTHON".to_owned(),
            "/caller/forged/python".to_owned(),
        )];

        let disabled_home = fixture.path().join("disabled-home");
        verified_office_runtime(&disabled_home);
        env.set("HOME", disabled_home.to_str().unwrap());
        env.set("NEHA_OFFICE_RUNTIME", "0");
        assert_eq!(
            value_of(&environment(&runtime, &caller), "NEHA_OFFICE_PYTHON"),
            None,
            "NEHA_OFFICE_RUNTIME=0 must not export the interpreter or keep a forged value"
        );
        env.remove("NEHA_OFFICE_RUNTIME");

        let missing_home = fixture.path().join("missing-home");
        executable(&missing_home.join(".neha/runtime/office/bin/python"));
        env.set("HOME", missing_home.to_str().unwrap());
        assert_eq!(
            value_of(&environment(&runtime, &caller), "NEHA_OFFICE_PYTHON"),
            None,
            "a missing receipt must not export the interpreter"
        );

        let corrupt_home = fixture.path().join("corrupt-home");
        verified_office_runtime(&corrupt_home);
        std::fs::write(
            corrupt_home.join(".neha/runtime/office/runtime-receipt.json"),
            "not-json",
        )
        .unwrap();
        env.set("HOME", corrupt_home.to_str().unwrap());
        assert_eq!(
            value_of(&environment(&runtime, &caller), "NEHA_OFFICE_PYTHON"),
            None,
            "a corrupt receipt must not export the interpreter"
        );

        let escaping_home = fixture.path().join("escaping-home");
        executable(&escaping_home.join(".neha/runtime/outside/python"));
        std::fs::create_dir_all(escaping_home.join(".neha/runtime/office")).unwrap();
        write_receipt(&escaping_home, "../outside/python");
        env.set("HOME", escaping_home.to_str().unwrap());
        assert_eq!(
            value_of(&environment(&runtime, &caller), "NEHA_OFFICE_PYTHON"),
            None,
            "a receipt escaping its office root must not export the interpreter"
        );

        env.remove("HOME");
        assert_eq!(
            value_of(&environment(&runtime, &caller), "NEHA_OFFICE_PYTHON"),
            None,
            "an unknown machine home must not export the interpreter"
        );
    }
}

/// A Worker container's shell inherits the image's runtime variables, and
/// nothing else, from the Worker process. The only `NEHA_*` variable it may
/// carry is the office interpreter the image names or its fixed
/// `/usr/bin/python3`.
#[cfg(all(test, unix))]
mod container_shell_tests {
    use std::ffi::{OsStr, OsString};
    use std::path::{Path, PathBuf};

    use tokio::process::Command;

    use super::LocalRuntime;

    /// Every variable the Worker image sets for its tools
    /// (`deploy/space.Dockerfile`).
    const INHERITED: [(&str, &str); 13] = [
        ("LANG", "en_US.UTF-8"),
        ("LC_ALL", "de_DE.UTF-8"),
        ("UV_CACHE_DIR", "/workspace/.cache/uv"),
        ("UV_TOOL_DIR", "/workspace/.local/share/uv/tools"),
        ("UV_PYTHON_INSTALL_DIR", "/workspace/.local/share/uv/python"),
        ("UV_TOOL_BIN_DIR", "/workspace/.local/bin"),
        ("npm_config_cache", "/workspace/.cache/npm"),
        ("NPM_CONFIG_PREFIX", "/workspace/.local"),
        ("PNPM_HOME", "/workspace/.local"),
        ("npm_config_store_dir", "/workspace/.cache/pnpm"),
        ("pnpm_config_store_dir", "/workspace/.cache/pnpm"),
        ("MPLBACKEND", "Agg"),
        ("MPLCONFIGDIR", "/tmp/matplotlib"),
    ];
    /// The standard proxy variables the Supervisor injects when
    /// `NEHA_WORKER_EGRESS_PROXY` configures a Worker egress proxy.
    const PROXIES: [(&str, &str); 6] = [
        (
            "HTTP_PROXY",
            "http://neha-egress.neha-egress.svc.cluster.local:3128",
        ),
        (
            "HTTPS_PROXY",
            "http://neha-egress.neha-egress.svc.cluster.local:3128",
        ),
        (
            "http_proxy",
            "http://neha-egress.neha-egress.svc.cluster.local:3128",
        ),
        (
            "https_proxy",
            "http://neha-egress.neha-egress.svc.cluster.local:3128",
        ),
        (
            "NO_PROXY",
            "localhost,127.0.0.1,::1,neha-space.neha-system.svc.cluster.local",
        ),
        (
            "no_proxy",
            "localhost,127.0.0.1,::1,neha-space.neha-system.svc.cluster.local",
        ),
    ];
    /// A daemon configuration or credential that must never reach a shell.
    const SECRET: &str = "NEHA_MASTER_KEY_CONTAINER_SHELL_TEST";
    /// The same, spelled the way a lower-case environment would carry it.
    const LOWER_SECRET: &str = "neha_provider_key_container_shell_test";
    /// A process variable outside the allowlist.
    const HOST_ONLY: &str = "HTTPS_PROXY_CONTAINER_SHELL_TEST";
    /// The fixed interpreter a Worker image preinstalls for Office work.
    const FIXED_OFFICE_PYTHON: &str = "/usr/bin/python3";

    fn fixed_office_python_available() -> bool {
        std::path::Path::new(FIXED_OFFICE_PYTHON).is_file()
    }

    fn expected_office_python() -> Option<&'static OsStr> {
        if fixed_office_python_available() {
            Some(OsStr::new(FIXED_OFFICE_PYTHON))
        } else {
            None
        }
    }

    fn environment(
        runtime: &LocalRuntime,
        entries: &[(String, String)],
    ) -> Vec<(OsString, Option<OsString>)> {
        runtime
            .configure_shell_command(Command::new("/bin/sh"), entries)
            .as_std()
            .get_envs()
            .map(|(name, value)| (name.to_os_string(), value.map(OsStr::to_os_string)))
            .collect()
    }

    fn value_of<'a>(
        environment: &'a [(OsString, Option<OsString>)],
        name: &str,
    ) -> Option<&'a OsStr> {
        environment
            .iter()
            .find(|(key, _)| key.as_os_str() == OsStr::new(name))
            .and_then(|(_, value)| value.as_deref())
    }

    #[test]
    fn container_shell_inherits_the_worker_environment_and_the_image_office_python() {
        let mut env = crate::test_env::EnvGuard::new();
        env.remove("NEHA_OFFICE_PYTHON");
        for (key, value) in INHERITED {
            env.set(key, value);
        }
        for (key, value) in PROXIES {
            env.set(key, value);
        }
        env.set(SECRET, "daemon-master-secret");
        env.set(LOWER_SECRET, "daemon-lower-secret");
        env.set(HOST_ONLY, "http://127.0.0.1:7890");
        let fixture = tempfile::tempdir().expect("a temporary workspace");
        let runtime = LocalRuntime::worker(fixture.path()).expect("a worker runtime");
        let shell = environment(&runtime, &[]);

        for (key, value) in INHERITED {
            assert_eq!(
                value_of(&shell, key),
                Some(OsStr::new(value)),
                "{key} must reach the container shell"
            );
        }
        for (key, value) in PROXIES {
            assert_eq!(
                value_of(&shell, key),
                Some(OsStr::new(value)),
                "{key} must reach the container shell"
            );
        }
        let path = value_of(&shell, "PATH").expect("the shell has a PATH");
        let directories: Vec<PathBuf> = std::env::split_paths(path).collect();
        assert!(
            directories.contains(&PathBuf::from("/workspace/.local/bin")),
            "installed CLIs must stay discoverable: {directories:?}"
        );
        assert_eq!(
            value_of(&shell, "NEHA_OFFICE_PYTHON"),
            expected_office_python(),
            "a Worker container shell exports the fixed office interpreter when the image names none"
        );
        for (key, _) in &shell {
            if key.as_os_str() == OsStr::new("NEHA_OFFICE_PYTHON") {
                continue;
            }
            assert!(
                !super::is_neha_env_key(key),
                "{key:?} leaked a daemon variable into the shell environment"
            );
        }
        assert_eq!(
            value_of(&shell, HOST_ONLY),
            None,
            "only the allowlist reaches the shell"
        );

        // A caller or Vault entry cannot name a different interpreter or
        // invent one when the image lacks the fixed file.
        let forged = [(
            "NEHA_OFFICE_PYTHON".to_owned(),
            "/caller/forged/python".to_owned(),
        )];
        let shell = environment(&runtime, &forged);
        assert_eq!(
            value_of(&shell, "NEHA_OFFICE_PYTHON"),
            expected_office_python(),
            "a caller or Vault entry cannot replace the image office interpreter"
        );

        // An image that names its own executable interpreter keeps it; a
        // caller entry still cannot replace it.
        let image_python = fixture.path().join("image-python");
        std::fs::write(&image_python, "").expect("an image interpreter file");
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(&image_python, std::fs::Permissions::from_mode(0o755))
                .expect("an executable image interpreter");
        }
        env.set("NEHA_OFFICE_PYTHON", image_python.to_str().unwrap());
        let shell = environment(&runtime, &[]);
        assert_eq!(
            value_of(&shell, "NEHA_OFFICE_PYTHON"),
            Some(image_python.as_os_str()),
            "the image's own NEHA_OFFICE_PYTHON wins when it names an executable file"
        );
        let shell = environment(&runtime, &forged);
        assert_eq!(
            value_of(&shell, "NEHA_OFFICE_PYTHON"),
            Some(image_python.as_os_str()),
            "a caller entry cannot replace the image-named interpreter"
        );
        // A missing image path falls back to the fixed interpreter.
        env.set("NEHA_OFFICE_PYTHON", "/missing/office/python");
        let shell = environment(&runtime, &[]);
        assert_eq!(
            value_of(&shell, "NEHA_OFFICE_PYTHON"),
            expected_office_python(),
            "a missing image interpreter falls back to the fixed one"
        );

        // The image always sets LANG, but a Worker started without it still
        // gets a UTF-8 locale instead of the daemon's C locale.
        for missing in [None, Some("")] {
            match missing {
                Some(value) => env.set("LANG", value),
                None => env.remove("LANG"),
            }
            let shell = environment(&runtime, &[]);
            assert_eq!(
                value_of(&shell, "LANG"),
                Some(OsStr::new("C.UTF-8")),
                "a missing or empty LANG must fall back to C.UTF-8"
            );
        }
    }

    #[test]
    fn a_non_container_workspace_shell_does_not_inherit_the_proxy_environment() {
        let mut env = crate::test_env::EnvGuard::new();
        for (key, value) in PROXIES {
            env.set(key, value);
        }
        env.set(SECRET, "daemon-master-secret");
        env.set(HOST_ONLY, "http://127.0.0.1:7890");
        let fixture = tempfile::tempdir().expect("a temporary workspace");
        let runtime = LocalRuntime::new(fixture.path()).expect("a workspace runtime");
        let forged = [(
            "NEHA_OFFICE_PYTHON".to_owned(),
            "/caller/forged/python".to_owned(),
        )];
        let shell = environment(&runtime, &forged);

        for (key, _) in PROXIES {
            assert_eq!(
                value_of(&shell, key),
                None,
                "a non-container Workspace must not inherit {key}"
            );
        }
        assert_eq!(
            value_of(&shell, HOST_ONLY),
            None,
            "a non-container Workspace inherits only its fixed environment"
        );
        assert_eq!(
            value_of(&shell, SECRET),
            None,
            "a non-container Workspace must not inherit daemon credentials"
        );
        assert_eq!(
            value_of(&shell, "NEHA_OFFICE_PYTHON"),
            None,
            "a non-container Managed shell removes a caller-provided office interpreter"
        );
        for (key, _) in &shell {
            if key.as_os_str() == OsStr::new("NEHA_OFFICE_PYTHON") {
                continue;
            }
            assert!(
                !super::is_neha_env_key(key),
                "{key:?} leaked a daemon variable into the shell environment"
            );
        }

        // A Hosted bubblewrap shell is also not a Worker container: the fixed
        // interpreter belongs only to the Worker image's container shell.
        let mut hosted_like =
            LocalRuntime::new(fixture.path().join("hosted-ws")).expect("a hosted-like runtime");
        hosted_like.hosted = Some(PathBuf::from("/nonexistent/bwrap"));
        let hosted_shell = environment(&hosted_like, &forged);
        assert_eq!(
            value_of(&hosted_shell, "NEHA_OFFICE_PYTHON"),
            None,
            "a Hosted bwrap shell must remove a caller-provided office interpreter"
        );
    }

    #[test]
    fn a_worker_shell_fills_missing_tool_directories_with_workspace_defaults() {
        const DEFAULTS: [(&str, &str); 5] = [
            ("UV_CACHE_DIR", "/workspace/.cache/uv"),
            ("UV_TOOL_DIR", "/workspace/.local/share/uv/tools"),
            ("NPM_CONFIG_PREFIX", "/workspace/.local"),
            ("PNPM_HOME", "/workspace/.local"),
            ("MPLCONFIGDIR", "/workspace/.cache/matplotlib"),
        ];
        let mut env = crate::test_env::EnvGuard::new();
        for (key, _) in DEFAULTS {
            env.remove(key);
        }
        let fixture = tempfile::tempdir().expect("a temporary workspace");
        let runtime = LocalRuntime::worker(fixture.path()).expect("a worker runtime");
        let shell = environment(&runtime, &[]);
        for (key, expected) in DEFAULTS {
            assert_eq!(
                value_of(&shell, key),
                Some(OsStr::new(expected)),
                "a Hosted Worker image without {key} must still write under the Workspace"
            );
        }

        // The image's explicit values win, and an empty value is not one.
        env.set("UV_CACHE_DIR", "/image/uv-cache");
        env.set("NPM_CONFIG_PREFIX", "/image/npm");
        env.set("PNPM_HOME", "");
        let shell = environment(&runtime, &[]);
        assert_eq!(
            value_of(&shell, "UV_CACHE_DIR"),
            Some(OsStr::new("/image/uv-cache"))
        );
        assert_eq!(
            value_of(&shell, "NPM_CONFIG_PREFIX"),
            Some(OsStr::new("/image/npm"))
        );
        assert_eq!(
            value_of(&shell, "PNPM_HOME"),
            Some(OsStr::new("/workspace/.local")),
            "an empty image value falls back to the Workspace default"
        );

        // A Local managed shell is not a container and receives no defaults.
        let local = LocalRuntime::new(fixture.path().join("managed")).expect("a managed runtime");
        let shell = environment(&local, &[]);
        for (key, _) in DEFAULTS {
            assert_eq!(
                value_of(&shell, key),
                None,
                "a Local shell must not acquire the Worker image's {key}"
            );
        }
    }

    #[test]
    fn a_worker_shell_searches_its_executable_directory_first() {
        let fixture = tempfile::tempdir().expect("a temporary workspace");
        let mut runtime = LocalRuntime::worker(fixture.path()).expect("a worker runtime");
        let exe_dir = std::env::current_exe()
            .expect("the running test executable")
            .parent()
            .expect("the test executable directory")
            .to_path_buf();
        assert_eq!(
            runtime.cli_dir.as_deref(),
            Some(exe_dir.as_path()),
            "a Worker's cli_dir is the running executable's directory"
        );
        runtime.cli_dir = Some(PathBuf::from("/opt/neha/bin"));
        let path = runtime.unix_shell_path_for(OsStr::new("/usr/bin:/bin"), None);
        let directories: Vec<PathBuf> = std::env::split_paths(&path).collect();
        assert_eq!(
            directories.first().map(PathBuf::as_path),
            Some(Path::new("/opt/neha/bin")),
            "an injected Worker's executable directory must win on PATH: {directories:?}"
        );
    }
}

/// The probe reports only the tools a Hosted Worker image really provides.
#[cfg(all(test, unix, feature = "daemon"))]
mod worker_tool_probe_tests {
    use std::ffi::OsStr;
    use std::os::unix::fs::PermissionsExt as _;

    use super::super::env::{worker_tool_capabilities_in, worker_tool_search_path_for};

    #[test]
    fn the_worker_tool_probe_reports_only_the_image_tools_it_finds() {
        let search =
            worker_tool_search_path_for(OsStr::new("/workspace/.local/bin:.relative:/usr/bin"));
        assert!(
            search
                .iter()
                .all(|directory| directory.is_absolute() && !directory.starts_with("/workspace")),
            "only absolute system/business directories may report tools: {search:?}"
        );

        let fixture = tempfile::tempdir().expect("a temporary image");
        let empty = fixture.path().join("empty");
        std::fs::create_dir(&empty).expect("an empty image directory");
        assert!(
            worker_tool_capabilities_in(std::slice::from_ref(&empty), false).is_empty(),
            "an image with no tools reports none"
        );

        let image = fixture.path().join("image");
        std::fs::create_dir(&image).expect("an image directory");
        for program in ["Xvnc", "chromium", "soffice"] {
            let tool = image.join(program);
            std::fs::write(&tool, "").expect("a tool file");
            std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o755))
                .expect("an executable tool file");
        }
        assert_eq!(
            worker_tool_capabilities_in(std::slice::from_ref(&image), true),
            vec![
                neha::computer::WORKER_HAS_SCREEN_CAPABILITY,
                neha::computer::WORKER_HAS_BROWSER_CAPABILITY,
                neha::computer::WORKER_HAS_LIBREOFFICE_CAPABILITY,
                neha::computer::WORKER_HAS_OFFICE_PYTHON_CAPABILITY,
            ]
        );

        // A file without an execute bit is not an installed tool.
        let not_tools = fixture.path().join("not-tools");
        std::fs::create_dir(&not_tools).expect("a tool directory");
        std::fs::write(not_tools.join("chromium"), "").expect("a non-executable file");
        assert!(worker_tool_capabilities_in(std::slice::from_ref(&not_tools), false).is_empty());
    }
}
