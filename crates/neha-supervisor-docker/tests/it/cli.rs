//! `neha-supervisor-docker` as a real process: help, logging, and refusals.

use std::process::Command;

/// The binary Cargo built for this integration test.
const BIN: &str = env!("CARGO_BIN_EXE_neha-supervisor-docker");

/// Builds the binary command with a clean environment, as a container starts it.
fn command() -> Command {
    let mut command = Command::new(BIN);
    command
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default());
    command
}

/// Runs the binary and returns its output.
fn run(command: &mut Command) -> std::process::Output {
    command.output().expect("the Supervisor binary did not run")
}

fn stdout(output: &std::process::Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &std::process::Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[test]
fn help_prints_the_supervisor_command_line_without_starting() {
    let output = run(command().arg("--help"));
    assert!(output.status.success(), "{}", stderr(&output));
    let text = stdout(&output);
    assert!(text.contains("neha-supervisor-docker"), "{text}");
    assert!(text.contains("--mode"), "{text}");
    assert!(!text.contains("listening on"), "{text}");
}

#[test]
fn the_command_line_is_parsed_before_diagnostics_are_initialized() {
    // clap owns `--help`, `--version`, and parse errors, so they answer before
    // a logging setting is read: a typo there cannot swallow help output.
    for flag in ["--help", "--version"] {
        let output = run(command().env("NEHA_LOG_FORMAT", "not-a-format").arg(flag));
        assert!(output.status.success(), "{flag}: {}", stderr(&output));
        assert!(
            !stdout(&output).is_empty() && !stderr(&output).contains("NEHA_LOG_FORMAT"),
            "{flag}: {}",
            stderr(&output)
        );
    }

    // A parse error is clap's, before the JSON line shape exists, so it does
    // not carry the Supervisor's service identity.
    let output = run(command()
        .env("NEHA_LOG_FORMAT", "json")
        .arg("--definitely-not-a-flag"));
    assert_eq!(output.status.code(), Some(2));
    let text = stderr(&output);
    assert!(text.contains("unexpected argument"), "{text}");
    assert!(!text.contains("\"service\":\"neha-supervisor\""), "{text}");
}

/// Reads the JSON diagnostic a refusal wrote, wherever the human line sits.
fn refusal_event(output: &std::process::Output) -> serde_json::Value {
    stderr(output)
        .lines()
        .filter(|line| line.starts_with('{'))
        .find_map(|line| serde_json::from_str(line).ok())
        .unwrap_or_else(|| panic!("no JSON diagnostic: {}", stderr(output)))
}

#[test]
fn a_bad_mode_or_missing_token_refuses_with_a_json_diagnostic_and_exit_two() {
    for (arguments, refusal) in [
        (
            &["--mode", "nowhere", "--token", "secret"][..],
            "supervisor: ",
        ),
        (
            &["--mode", "standalone"][..],
            "NEHA_SUPERVISOR_TOKEN is required",
        ),
    ] {
        let output = run(command().env("NEHA_LOG_FORMAT", "json").args(arguments));
        assert_eq!(output.status.code(), Some(2), "{arguments:?}");
        let text = stderr(&output);
        assert!(text.contains(refusal), "{arguments:?}: {text}");

        let event = refusal_event(&output);
        assert_eq!(event["service"], "neha-supervisor", "{arguments:?}");
        assert_eq!(event["event"], "supervisor.start.failed", "{arguments:?}");
        assert_eq!(event["level"], "ERROR", "{arguments:?}");
        assert_eq!(event["error_kind"], "configuration", "{arguments:?}");
    }
}

#[test]
fn invalid_worker_limit_settings_refuse_startup_with_a_clear_error() {
    for (variable, value) in [
        ("NEHA_MAX_ACTIVE_WORKERS", "0"),
        ("NEHA_MAX_ACTIVE_WORKERS", "lots"),
        ("NEHA_MAX_QUEUE_SIZE", "0"),
        ("NEHA_MAX_QUEUE_SIZE", "-1"),
    ] {
        let output = run(command()
            .env("NEHA_LOG_FORMAT", "json")
            .env(variable, value)
            .args(["--token", "secret"]));
        assert_eq!(output.status.code(), Some(2), "{variable}={value}");
        let text = stderr(&output);
        assert!(
            text.contains(&format!("{variable} must be a positive integer")),
            "{variable}={value}: {text}"
        );
        let event = refusal_event(&output);
        assert_eq!(event["service"], "neha-supervisor", "{variable}={value}");
        assert_eq!(
            event["event"], "supervisor.start.failed",
            "{variable}={value}"
        );
        assert_eq!(event["error_kind"], "configuration", "{variable}={value}");
    }
}
