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
fn diagnostics_are_initialized_before_the_command_line_is_parsed() {
    // A parse error must still come after the JSON line shape is installed:
    // the Supervisor process owns its diagnostics, so the container's first
    // stderr line names its service even when clap refuses the arguments.
    let output = run(command()
        .env("NEHA_LOG", "debug")
        .arg("--definitely-not-a-flag"));
    assert!(!output.status.success());
    assert_eq!(output.status.code(), Some(2));
    let text = stderr(&output);
    assert!(text.contains("\"service\":\"neha-supervisor\""), "{text}");
    assert!(text.contains("unexpected argument"), "{text}");
}

#[test]
fn a_bad_mode_or_missing_token_refuses_with_exit_two() {
    let output = run(command().args(["--mode", "nowhere", "--token", "secret"]));
    assert_eq!(output.status.code(), Some(2));
    assert!(
        stderr(&output).contains("supervisor:"),
        "{}",
        stderr(&output)
    );

    let output = run(command().args(["--mode", "standalone"]));
    assert_eq!(output.status.code(), Some(2));
    assert!(
        stderr(&output).contains("NEHA_SUPERVISOR_TOKEN is required"),
        "{}",
        stderr(&output)
    );
}
