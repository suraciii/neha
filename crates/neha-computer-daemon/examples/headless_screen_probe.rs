//! Headless screen probe that `eng/test_headless_watch.py` runs on CI.
//!
//! Accepts the same `computer probe-screen` and `computer capture-screen`
//! arguments as the `neha` CLI and calls the same `LocalScreen` helpers without
//! building the full CLI binary.

use std::process::ExitCode;

use neha_computer_daemon::screen_backend::LocalScreen;

fn main() -> ExitCode {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let command: Vec<&str> = arguments.iter().map(String::as_str).collect();
    let result = match command.as_slice() {
        ["computer", "probe-screen"] => {
            let screen = LocalScreen::from_environment();
            screen
                .probe()
                .map(|()| println!("{}", screen.control_available()))
        }
        ["computer", "capture-screen"] => {
            LocalScreen::from_environment().capture_requested_pictures()
        }
        _ => {
            eprintln!("usage: headless_screen_probe computer <probe-screen|capture-screen>");
            return ExitCode::from(2);
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("Error: {error}");
            ExitCode::FAILURE
        }
    }
}
