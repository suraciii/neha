//! The in-process runtime's integration tests: real files, real processes, real
//! sandboxes where the environment provides them.

use std::time::Duration;

use neha::file::MAX_FILE_BYTES;
use neha_computer::test_support::{
    LocalRuntime, MAX_SCAN_DEPTH, MAX_SCRIPT_ARGUMENT_BYTES, MAX_SCRIPT_ARGUMENTS,
    MAX_SCRIPT_NAME_BYTES, MAX_WRITE_BYTES, RuntimeError, file_runtime,
    file_runtime_without_hidden, find_bwrap, full_access_runtime, is_full_access,
    machine_mode_is_bwrap_less, machine_with_bwrap, open_write_root, probe_hosted,
    read_file_bounded, sandbox_args, system_hidden, validate_hosted_mounts, write_roots,
};
use neha_computer::{Action, ActionStatus, ByteError, ComputerRuntime};

fn omitted_in_text(text: &str) -> u64 {
    let start = text.find("[... ").expect("an omission marker") + 5;
    let end = text[start..].find(" bytes omitted").unwrap() + start;
    text[start..end].parse().unwrap()
}

fn runtime() -> (tempfile::TempDir, LocalRuntime) {
    let directory = tempfile::tempdir().unwrap();
    let runtime = LocalRuntime::new(directory.path().join("workspace")).unwrap();

    (directory, runtime)
}

fn write_test_image(path: &std::path::Path, format: &str) {
    use image::ImageEncoder as _;

    let pixels = image::RgbImage::from_pixel(2, 2, image::Rgb([240, 30, 20]));
    let mut file = std::fs::File::create(path).unwrap();
    match format {
        "PNG" => image::codecs::png::PngEncoder::new(&mut file)
            .write_image(pixels.as_raw(), 2, 2, image::ExtendedColorType::Rgb8)
            .unwrap(),
        "JPEG" => image::codecs::jpeg::JpegEncoder::new_with_quality(&mut file, 80)
            .write_image(pixels.as_raw(), 2, 2, image::ExtendedColorType::Rgb8)
            .unwrap(),
        _ => unreachable!("the test names a supported format"),
    }
}

/// Builds a real-machine runtime for the file tools without a sandbox.
fn file_machine_runtime(root: &std::path::Path) -> LocalRuntime {
    std::fs::create_dir_all(root).unwrap();
    file_runtime_without_hidden(root)
}

/// Builds a machine around a `bwrap` the test wrote just now.
///
/// Linux returns `ETXTBSY` from `execve` while any process holds a write
/// descriptor for the file. The write here is closed before the call, but a
/// concurrent `fork` in another test thread can inherit the descriptor for a
/// moment before its child execs; the file is complete by then, so retrying
/// that one error is safe. Every other failure is returned unchanged.
#[cfg(unix)]
fn machine_with_written_bwrap(
    folder: impl Into<std::path::PathBuf>,
    bwrap: impl Into<std::path::PathBuf>,
) -> Result<LocalRuntime, RuntimeError> {
    let folder = folder.into();
    let bwrap = bwrap.into();
    for attempt in 0..5 {
        match machine_with_bwrap(folder.clone(), Some(bwrap.clone()), Vec::new()) {
            Err(RuntimeError::NoSandbox(message))
                if message.contains("Text file busy") && attempt < 4 =>
            {
                std::thread::sleep(Duration::from_millis(10));
            }
            result => return result,
        }
    }
    unreachable!("the retry loop returns every result")
}

#[cfg(unix)]
#[tokio::test]
async fn a_worker_starts_in_its_bot_directory_without_a_nested_sandbox() {
    let directory = tempfile::tempdir().unwrap();
    let workspace = directory.path().join("workspace");
    let bot = directory.path().join("bot-id");
    std::fs::create_dir_all(&workspace).unwrap();
    // The Workspace is Bot-writable: a file named .tmp must not break the
    // worker's runtime construction.
    std::fs::write(workspace.join(".tmp"), "not a directory").unwrap();
    std::fs::create_dir_all(&bot).unwrap();
    let runtime = LocalRuntime::worker(&workspace)
        .unwrap()
        .with_working_dir(bot.to_str().unwrap())
        .unwrap();
    assert_eq!(
        runtime.workspace(),
        std::fs::canonicalize(&workspace).unwrap()
    );

    let result = runtime
        .execute(Action::Shell {
            command: "pwd; printf worker > result.txt".to_owned(),
        })
        .await;

    assert_eq!(result.status, ActionStatus::Succeeded, "{result:?}");
    assert!(
        result.output.text.contains(bot.to_str().unwrap()),
        "the worker did not start in the Bot directory: {}",
        result.output.text
    );
    assert_eq!(
        std::fs::read_to_string(bot.join("result.txt")).unwrap(),
        "worker"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn a_worker_uses_the_canonical_workspace_root() {
    let directory = tempfile::tempdir().unwrap();
    let real = directory.path().join("real");
    let link = directory.path().join("linked");
    std::fs::create_dir(&real).unwrap();
    std::os::unix::fs::symlink(&real, &link).unwrap();
    let runtime = LocalRuntime::worker(&link).unwrap();
    assert_eq!(runtime.workspace(), std::fs::canonicalize(&real).unwrap());
}

/// Returns whether the bubblewrap tests are switched on.
fn bwrap_enabled() -> bool {
    if std::env::var_os("NEHA_TEST_BWRAP").is_none() {
        eprintln!("skipping the real-Computer test: NEHA_TEST_BWRAP is not set");
        return false;
    }
    true
}

/// Makes a FIFO without opening it.
#[cfg(unix)]
fn make_fifo(path: &std::path::Path) {
    let status = std::process::Command::new("mkfifo")
        .arg(path)
        .status()
        .expect("mkfifo exists");
    assert!(status.success(), "mkfifo failed");
}

/// Returns a real-machine runtime, or `None` when the bwrap tests are off.
///
/// `NEHA_TEST_BWRAP` opens them. Once it is set, a missing or broken
/// bubblewrap fails the test instead of skipping: the gate promises a
/// working sandbox.
fn machine_runtime() -> Option<(tempfile::TempDir, LocalRuntime)> {
    if !bwrap_enabled() {
        return None;
    }
    let directory = tempfile::tempdir().unwrap();
    let runtime = LocalRuntime::machine(directory.path().join("bot"))
        .expect("NEHA_TEST_BWRAP is set but bubblewrap cannot start a sandbox");

    Some((directory, runtime))
}

/// Returns a Hosted runtime, or `None` when the bwrap tests are off.
///
/// The workspace lives under the test's temporary directory, which the
/// sandbox does not mount; only the workspace itself appears at
/// `/workspace`.
fn hosted_runtime() -> Option<(tempfile::TempDir, LocalRuntime)> {
    if !bwrap_enabled() {
        return None;
    }
    let directory = tempfile::tempdir().unwrap();
    let runtime = LocalRuntime::hosted(directory.path().join("workspace"))
        .expect("NEHA_TEST_BWRAP is set but bubblewrap cannot start a Hosted sandbox");

    Some((directory, runtime))
}

/// Returns a real-machine runtime that hides one directory outside `/tmp`,
/// or `None` when the bwrap tests are off.
///
/// `/var/tmp` stays visible in the sandbox, so a hidden root there proves
/// the sandbox hides it; a root under the replaced `/tmp` would prove
/// nothing.
fn machine_runtime_with_hidden() -> Option<(tempfile::TempDir, LocalRuntime, std::path::PathBuf)> {
    if std::env::var_os("NEHA_TEST_BWRAP").is_none() {
        eprintln!("skipping the real-Computer test: NEHA_TEST_BWRAP is not set");
        return None;
    }
    let directory = outside_tempdir();
    let hidden = directory.path().join("computer");
    std::fs::create_dir(&hidden).unwrap();
    let runtime = LocalRuntime::machine_with_hidden(
        directory.path().join("bot"),
        vec![std::path::PathBuf::from(&hidden)],
    )
    .expect("NEHA_TEST_BWRAP is set but bubblewrap cannot start a sandbox");

    Some((directory, runtime, hidden))
}

/// Returns a real-machine runtime that hides one file outside `/tmp`,
/// or `None` when the bwrap tests are off.
fn machine_runtime_with_hidden_file()
-> Option<(tempfile::TempDir, LocalRuntime, std::path::PathBuf)> {
    if std::env::var_os("NEHA_TEST_BWRAP").is_none() {
        eprintln!("skipping the real-Computer test: NEHA_TEST_BWRAP is not set");
        return None;
    }
    let directory = outside_tempdir();
    let secret = directory.path().join("credential.json");
    std::fs::write(&secret, "session-secret-must-not-leak").unwrap();
    let runtime =
        LocalRuntime::machine_with_hidden(directory.path().join("bot"), vec![secret.clone()])
            .expect("NEHA_TEST_BWRAP is set but bubblewrap cannot start a sandbox");

    Some((directory, runtime, secret))
}

/// A temporary directory outside `/tmp`, which the sandbox replaces with a
/// fresh tmpfs. A real shell test writes "outside" there.
fn outside_tempdir() -> tempfile::TempDir {
    tempfile::Builder::new()
        .prefix("neha-outside-")
        .tempdir_in("/var/tmp")
        .expect("the fence test needs a writable /var/tmp outside /tmp")
}

#[tokio::test]
async fn writes_reads_and_lists_a_file() {
    let (_dir, runtime) = runtime();
    let written = runtime
        .execute(Action::WriteFile {
            path: "hello.txt".to_owned(),
            content: "hello neha".to_owned(),
        })
        .await;
    let read = runtime
        .execute(Action::ReadFile {
            path: "hello.txt".to_owned(),
        })
        .await;
    let listed = runtime
        .execute(Action::ListFiles {
            path: ".".to_owned(),
        })
        .await;

    assert_eq!(written.status, ActionStatus::Succeeded);
    assert_eq!(read.output.text, "hello neha");
    assert!(
        listed.output.text.contains("hello.txt"),
        "{}",
        listed.output.text
    );
    assert!(runtime.workspace().join("hello.txt").is_file());
}

#[tokio::test]
async fn read_file_turns_png_and_jpeg_into_bounded_pictures() {
    let (_dir, runtime) = runtime();
    for (name, format) in [("pixel.png", "PNG"), ("pixel.jpg", "JPEG")] {
        let path = runtime.workspace().join(name);
        write_test_image(&path, format);
        let length = std::fs::metadata(&path).unwrap().len();
        let result = runtime
            .execute(Action::ReadFile {
                path: name.to_owned(),
            })
            .await;

        assert_eq!(result.status, ActionStatus::Succeeded, "{result:?}");
        assert_eq!(
            result.output.text,
            format!("image: {name} ({format}, 2x2, {length} bytes)")
        );
        let picture = runtime
            .take_picture()
            .expect("the image read made a picture");
        assert_eq!(picture.media_type, "image/jpeg");
        assert_eq!((picture.width, picture.height), (2, 2));
        assert_eq!((picture.display_width, picture.display_height), (2, 2));
        assert!(image::load_from_memory(&picture.bytes).is_ok());
        assert!(
            runtime.take_picture().is_none(),
            "the picture is taken once"
        );
    }

    std::fs::write(runtime.workspace().join("note.txt"), "plain text").unwrap();
    let text = runtime
        .execute(Action::ReadFile {
            path: "note.txt".to_owned(),
        })
        .await;
    assert_eq!(text.output.text, "plain text");
    assert!(
        runtime.take_picture().is_none(),
        "a text read carries no picture"
    );
}

#[tokio::test]
async fn a_broken_or_oversized_image_is_a_readable_error_not_binary_text() {
    let (_dir, runtime) = runtime();
    std::fs::write(
        runtime.workspace().join("broken.png"),
        b"\x89PNG\r\n\x1a\nnot a PNG",
    )
    .unwrap();
    let broken = runtime
        .execute(Action::ReadFile {
            path: "broken.png".to_owned(),
        })
        .await;
    assert_eq!(broken.status, ActionStatus::Failed);
    assert!(
        broken
            .error
            .as_deref()
            .unwrap()
            .starts_with("cannot read image")
    );
    assert!(!broken.output.text.contains('\u{fffd}'));
    assert!(runtime.take_picture().is_none());

    let mut oversized = vec![0_u8; 8 * 1024 * 1024 + 1];
    oversized[..8].copy_from_slice(b"\x89PNG\r\n\x1a\n");
    std::fs::write(runtime.workspace().join("large.png"), oversized).unwrap();
    let large = runtime
        .execute(Action::ReadFile {
            path: "large.png".to_owned(),
        })
        .await;
    assert_eq!(large.status, ActionStatus::Failed);
    assert!(large.error.as_deref().unwrap().contains("read limit"));
    assert!(!large.output.text.contains('\u{fffd}'));
    assert!(runtime.take_picture().is_none());
}

#[tokio::test]
async fn refuses_paths_outside_the_workspace() {
    let (directory, runtime) = runtime();
    std::fs::write(directory.path().join("outside.txt"), "secret").unwrap();
    for path in ["../outside.txt", "/etc/passwd"] {
        let result = runtime
            .execute(Action::ReadFile {
                path: path.to_owned(),
            })
            .await;
        assert_eq!(result.status, ActionStatus::Failed, "{path}");
        assert!(
            result.output.text.contains("escapes"),
            "{path}: {}",
            result.output.text
        );
        assert!(
            result
                .error
                .as_deref()
                .unwrap()
                .starts_with("the path escapes the workspace"),
            "{path}: {result:?}"
        );
        assert!(
            result.error.as_deref().unwrap().contains(path),
            "{path}: {result:?}"
        );
        let write = runtime
            .execute(Action::WriteFile {
                path: path.to_owned(),
                content: "no".to_owned(),
            })
            .await;
        assert_eq!(write.status, ActionStatus::Failed, "{path}");
        assert!(
            write
                .error
                .as_deref()
                .unwrap()
                .starts_with("the path escapes the workspace"),
            "{path}: {write:?}"
        );
        assert!(
            write.error.as_deref().unwrap().contains(path),
            "{path}: {write:?}"
        );
    }
}

#[cfg(unix)]
#[tokio::test]
async fn refuses_a_symlink_outside_the_workspace() {
    let (directory, runtime) = runtime();
    std::fs::write(directory.path().join("outside.txt"), "secret").unwrap();
    std::os::unix::fs::symlink(directory.path(), runtime.workspace().join("escape")).unwrap();
    let result = runtime
        .execute(Action::ReadFile {
            path: "escape/outside.txt".to_owned(),
        })
        .await;

    assert_eq!(result.status, ActionStatus::Failed);
    assert!(result.output.text.contains("symlink"));
}

#[tokio::test]
async fn refuses_to_write_through_a_dangling_symlink() {
    let (directory, runtime) = runtime();
    let outside = directory.path().join("created-outside.txt");
    std::os::unix::fs::symlink(&outside, runtime.workspace().join("escape")).unwrap();
    let result = runtime
        .execute(Action::WriteFile {
            path: "escape".to_owned(),
            content: "pwned".to_owned(),
        })
        .await;

    assert_eq!(result.status, ActionStatus::Failed);
    assert!(result.output.text.contains("symlink"));
    assert!(!outside.exists(), "the write followed a dangling symlink");
}

#[tokio::test]
async fn bytes_are_written_and_read_with_parent_directories() {
    let (_dir, runtime) = runtime();
    let bytes = vec![0_u8, 1, 2, 255];
    runtime
        .write_bytes("out/report.bin", bytes.clone())
        .await
        .unwrap();

    let read = runtime.read_bytes("out/report.bin").await.unwrap();
    assert_eq!(read, bytes);
    assert!(runtime.workspace().join("out").is_dir());

    // An absolute path inside the workspace names the same file.
    let absolute = runtime.workspace().join("out/report.bin");
    let read = runtime
        .read_bytes(&absolute.to_string_lossy())
        .await
        .unwrap();
    assert_eq!(read, bytes);
}

#[tokio::test]
async fn byte_transfers_stay_inside_the_workspace() {
    let (directory, runtime) = runtime();
    let outside = directory.path().join("outside.txt");
    std::fs::write(&outside, "secret").unwrap();
    for path in ["../outside.txt", &outside.to_string_lossy()] {
        assert!(runtime.read_bytes(path).await.is_err(), "read {path}");
        assert!(
            runtime.write_bytes(path, b"pwned".to_vec()).await.is_err(),
            "write {path}"
        );
    }
    assert_eq!(std::fs::read_to_string(&outside).unwrap(), "secret");
}

#[cfg(unix)]
#[tokio::test]
async fn byte_transfers_refuse_a_symlink() {
    let (directory, runtime) = runtime();
    std::fs::write(directory.path().join("outside.txt"), "secret").unwrap();
    std::os::unix::fs::symlink(directory.path(), runtime.workspace().join("escape")).unwrap();
    let dangling = runtime.workspace().join("dangling");
    let created_outside = directory.path().join("created-outside.txt");
    std::os::unix::fs::symlink(&created_outside, &dangling).unwrap();

    for path in ["escape/outside.txt", "dangling"] {
        let error = runtime.read_bytes(path).await.unwrap_err().to_string();
        assert!(error.contains("symlink"), "{path}: {error}");
    }
    for path in ["escape/created-by-link.txt", "dangling"] {
        let error = runtime
            .write_bytes(path, b"x".to_vec())
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("symlink"), "{path}: {error}");
    }
    assert!(!directory.path().join("created-by-link.txt").exists());
    assert!(!created_outside.exists());
}

#[tokio::test]
async fn read_bytes_refuses_what_is_not_a_file() {
    let (_dir, runtime) = runtime();
    std::fs::create_dir(runtime.workspace().join("dir")).unwrap();

    let error = runtime.read_bytes("dir").await.unwrap_err().to_string();
    assert!(error.contains("not a file"), "{error}");
    let error = runtime
        .read_bytes("missing.txt")
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("cannot read"), "{error}");
}

#[tokio::test]
async fn byte_transfers_refuse_more_than_the_file_limit() {
    let (_dir, runtime) = runtime();
    for (name, length) in [
        ("at-limit.bin", MAX_FILE_BYTES),
        ("over.bin", MAX_FILE_BYTES + 1),
    ] {
        std::fs::File::create(runtime.workspace().join(name))
            .unwrap()
            .set_len(length)
            .unwrap();
    }

    let error = runtime
        .read_bytes("over.bin")
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("larger than"), "{error}");
    let error = runtime
        .write_bytes("over.bin", vec![0; MAX_FILE_BYTES as usize + 1])
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("larger than"), "{error}");
    assert_eq!(
        std::fs::metadata(runtime.workspace().join("over.bin"))
            .unwrap()
            .len(),
        MAX_FILE_BYTES + 1,
        "a refused write leaves the file alone"
    );

    let at_limit = vec![0_u8; MAX_FILE_BYTES as usize];
    runtime
        .write_bytes("writable.bin", at_limit.clone())
        .await
        .unwrap();
    assert_eq!(runtime.read_bytes("at-limit.bin").await.unwrap(), at_limit);
}

#[tokio::test]
async fn runs_a_shell_command_and_reports_its_output() {
    let (_dir, runtime) = runtime();
    let result = runtime
        .execute(Action::Shell {
            command: "printf 42".to_owned(),
        })
        .await;

    assert_eq!(result.status, ActionStatus::Succeeded);
    assert!(result.output.text.contains("42"), "{}", result.output.text);
}

#[tokio::test]
async fn the_shell_does_not_see_the_space_environment() {
    let (_dir, runtime) = runtime();
    // The Space process holds a Provider key in this test; the shell
    // must not inherit it.
    unsafe { std::env::set_var("NEHA_PROVIDER_KEY", "sk-must-not-leak") };
    let result = runtime
        .execute(Action::Shell {
            command: "printenv NEHA_PROVIDER_KEY || true; echo done".to_owned(),
        })
        .await;
    unsafe { std::env::remove_var("NEHA_PROVIDER_KEY") };

    assert!(!result.output.text.contains("sk-must-not-leak"));
    assert!(result.output.text.contains("done"));
}

#[cfg(unix)]
#[tokio::test]
async fn a_shell_that_exits_does_not_leave_its_background_child_holding_the_pipes() {
    let (_dir, runtime) = runtime();
    let runtime = runtime.with_timeout(Duration::from_millis(300));
    let started = std::time::Instant::now();
    let result = runtime
        .execute(Action::Shell {
            command: "sleep 30 & echo started".to_owned(),
        })
        .await;

    assert_eq!(result.status, ActionStatus::Succeeded);
    assert!(started.elapsed() < Duration::from_secs(5));
    assert!(result.output.text.contains("started"));
}

#[tokio::test]
async fn timeout_kills_a_grandchild_too() {
    let (_dir, runtime) = runtime();
    let runtime = runtime.with_timeout(Duration::from_millis(300));
    let started = std::time::Instant::now();
    let result = runtime
        .execute(Action::Shell {
            command: "sleep 30 & wait".to_owned(),
        })
        .await;

    assert_eq!(result.status, ActionStatus::TimedOut);
    assert!(started.elapsed() < Duration::from_secs(5));
}

#[tokio::test]
async fn stdout_and_stderr_share_one_output_budget() {
    let (_dir, runtime) = runtime();
    let result = runtime
        .execute(Action::Shell {
            command: "head -c 30000 /dev/zero | tr '\\0' 'a'; \
                      head -c 30000 /dev/zero | tr '\\0' 'b' >&2"
                .to_owned(),
        })
        .await;

    assert!(result.output.truncated);
    // The stdout head is 8 KiB; the stderr tail holds every byte after its own
    // head, which is less than the 24 KiB budget. The omission count names the
    // bytes the answer actually omits, without counting a head byte twice.
    assert_eq!(
        result.output.omitted_bytes,
        60_000 - 8_192 - (30_000 - 8_192)
    );
    assert_eq!(
        omitted_in_text(&result.output.text),
        result.output.omitted_bytes
    );
    assert!(
        result.output.text.len() < 40_000,
        "the combined result is {} bytes",
        result.output.text.len()
    );
}

#[tokio::test]
async fn a_result_slightly_over_the_budget_names_the_true_omitted_count() {
    let (_dir, runtime) = runtime();
    for (bytes, omitted) in [(33_000_u64, 232_u64), (40_000, 7_232)] {
        let result = runtime
            .execute(Action::Shell {
                command: format!("head -c {bytes} /dev/zero | tr '\\0' 'a'"),
            })
            .await;

        assert!(result.output.truncated);
        assert_eq!(result.output.omitted_bytes, omitted, "{bytes} bytes");
        assert_eq!(
            omitted_in_text(&result.output.text),
            omitted,
            "the marker must name the true omitted count"
        );
    }
}

#[cfg(unix)]
#[tokio::test]
async fn a_shell_output_over_the_cap_keeps_its_real_tail_and_count() {
    let (_dir, runtime) = runtime();
    let result = runtime
        .execute(Action::Shell {
            command: "yes y | head -c 9000000; printf 'END'".to_owned(),
        })
        .await;

    assert!(result.output.truncated);
    assert_eq!(result.output.omitted_bytes, 9_000_003 - 32_768);
    assert_eq!(
        omitted_in_text(&result.output.text),
        result.output.omitted_bytes
    );
    assert!(result.output.text.contains("END"));
}

#[tokio::test]
async fn a_large_file_keeps_a_head_a_tail_and_the_true_omitted_count() {
    let (_dir, runtime) = runtime();
    let path = runtime.workspace().join("large.txt");
    let mut content = "a".repeat(9 * 1024 * 1024);
    content.push_str("TAIL");
    std::fs::write(&path, &content).unwrap();
    let result = runtime
        .execute(Action::ReadFile {
            path: "large.txt".to_owned(),
        })
        .await;

    assert!(result.output.truncated);
    assert!(result.output.omitted_bytes > 8_000_000);
    assert!(result.output.text.ends_with("TAIL"));
}

#[tokio::test]
async fn a_command_that_runs_too_long_is_killed() {
    let (_dir, runtime) = runtime();
    let runtime = runtime.with_timeout(Duration::from_millis(200));
    let started = std::time::Instant::now();
    let result = runtime
        .execute(Action::Shell {
            command: "sleep 30".to_owned(),
        })
        .await;

    assert_eq!(result.status, ActionStatus::TimedOut);
    assert!(started.elapsed() < Duration::from_secs(5));
    assert!(result.output.text.contains("time limit"));
    assert!(
        result.output.text.contains("0.2s"),
        "{}",
        result.output.text
    );
}

#[cfg(unix)]
#[tokio::test]
async fn a_signal_killed_shell_names_the_signal_in_its_output() {
    let (_dir, runtime) = runtime();
    let result = runtime
        .execute(Action::Shell {
            command: "kill -KILL $$".to_owned(),
        })
        .await;

    assert_eq!(result.status, ActionStatus::Failed, "{result:?}");
    assert!(
        result
            .output
            .text
            .contains("exit code: none (killed by signal 9 / SIGKILL)"),
        "{}",
        result.output.text
    );
}

#[tokio::test]
async fn large_output_keeps_a_head_and_a_tail() {
    let (_dir, runtime) = runtime();
    let result = runtime
        .execute(Action::Shell {
            command: "head -c 40000 /dev/zero | tr '\\0' 'a'".to_owned(),
        })
        .await;

    assert!(result.output.truncated);
    assert!(result.output.omitted_bytes > 0);
    assert!(result.output.text.contains("bytes omitted"));
}

#[tokio::test]
async fn cancel_in_flight_kills_the_running_shell() {
    let (_dir, runtime) = runtime();
    let runtime = std::sync::Arc::new(runtime.with_timeout(Duration::from_secs(30)));
    assert!(!runtime.cancel_in_flight(), "nothing runs yet");

    let ready = runtime.workspace().join("ready.txt");
    let running = tokio::spawn({
        let runtime = std::sync::Arc::clone(&runtime);
        async move {
            runtime
                .execute(Action::Shell {
                    command: "printf ready > ready.txt; exec sleep 30".to_owned(),
                })
                .await
        }
    });
    // Wait until the shell has started and registered before cancelling it.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while !ready.exists() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the running shell did not create its readiness marker in time"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    while !runtime.cancel_in_flight() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the running shell was not cancelled in time"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    let started = std::time::Instant::now();
    let result = running.await.unwrap();
    assert_eq!(result.status, ActionStatus::Failed, "{result:?}");
    assert!(started.elapsed() < Duration::from_secs(5));
    let _ = runtime.cancel_in_flight();
}

#[cfg(unix)]
#[test]
fn a_machine_without_a_working_bubblewrap_is_refused() {
    use std::os::unix::fs::PermissionsExt as _;

    use RuntimeError;

    let directory = tempfile::tempdir().unwrap();
    let error = machine_with_bwrap(directory.path().join("bot"), None, Vec::new())
        .err()
        .expect("a missing bwrap must refuse the machine");
    assert!(matches!(error, RuntimeError::NoSandbox(_)), "{error}");

    let fake = directory.path().join("bwrap");
    std::fs::write(&fake, "#!/bin/sh\nexit 1\n").unwrap();
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
    let error = machine_with_written_bwrap(directory.path().join("bot2"), fake)
        .err()
        .expect("a bwrap that cannot start a sandbox must refuse the machine");
    assert!(matches!(error, RuntimeError::NoSandbox(_)), "{error}");
}

#[tokio::test]
async fn a_machine_tool_writes_and_reads_inside_the_bot_folder() {
    let directory = tempfile::tempdir().unwrap();
    let runtime = file_machine_runtime(&directory.path().join("bot"));
    let folder = runtime.workspace().to_path_buf();
    let written = runtime
        .execute(Action::WriteFile {
            path: "notes/hello.txt".to_owned(),
            content: "hello neha".to_owned(),
        })
        .await;

    assert_eq!(written.status, ActionStatus::Succeeded, "{written:?}");
    assert_eq!(
        std::fs::read_to_string(folder.join("notes/hello.txt")).unwrap(),
        "hello neha"
    );

    // Overwriting truncates: a shorter write replaces the whole file.
    let written = runtime
        .execute(Action::WriteFile {
            path: "notes/hello.txt".to_owned(),
            content: "hi".to_owned(),
        })
        .await;
    assert_eq!(written.status, ActionStatus::Succeeded, "{written:?}");
    assert_eq!(
        std::fs::read_to_string(folder.join("notes/hello.txt")).unwrap(),
        "hi"
    );

    // `.` is allowed and creates the parent directories on the way.
    let written = runtime
        .execute(Action::WriteFile {
            path: "./top.txt".to_owned(),
            content: "top".to_owned(),
        })
        .await;
    assert_eq!(written.status, ActionStatus::Succeeded, "{written:?}");
    assert_eq!(
        std::fs::read_to_string(folder.join("top.txt")).unwrap(),
        "top"
    );

    // An absolute path reads the machine; writing one is allowed when it
    // names the Bot's own folder.
    let absolute = folder.join("notes/hello.txt");
    let read = runtime
        .execute(Action::ReadFile {
            path: absolute.to_string_lossy().into_owned(),
        })
        .await;
    assert_eq!(read.status, ActionStatus::Succeeded, "{read:?}");
    assert_eq!(read.output.text, "hi");
    let written = runtime
        .execute(Action::WriteFile {
            path: absolute.to_string_lossy().into_owned(),
            content: "absolute".to_owned(),
        })
        .await;
    assert_eq!(written.status, ActionStatus::Succeeded, "{written:?}");
    assert_eq!(
        std::fs::read_to_string(folder.join("notes/hello.txt")).unwrap(),
        "absolute"
    );

    let listed = runtime
        .execute(Action::ListFiles {
            path: ".".to_owned(),
        })
        .await;
    assert!(
        listed.output.text.contains("notes"),
        "{}",
        listed.output.text
    );
    assert!(
        listed.output.text.contains("top.txt"),
        "{}",
        listed.output.text
    );
}

#[tokio::test]
async fn a_machine_tool_refuses_to_write_outside_the_bot_folder() {
    let directory = tempfile::tempdir().unwrap();
    let runtime = file_machine_runtime(&directory.path().join("bot"));
    let outside = directory.path().join("outside.txt");
    for path in ["../outside.txt", "nested/../../outside.txt"] {
        let result = runtime
            .execute(Action::WriteFile {
                path: path.to_owned(),
                content: "pwned".to_owned(),
            })
            .await;
        assert_eq!(result.status, ActionStatus::Failed, "{path}");
        assert!(
            result.output.text.contains("`..`"),
            "{path}: {}",
            result.output.text
        );
    }
    let result = runtime
        .execute(Action::WriteFile {
            path: outside.to_string_lossy().into_owned(),
            content: "pwned".to_owned(),
        })
        .await;
    assert_eq!(result.status, ActionStatus::Failed);
    assert!(
        result.output.text.contains("absolute"),
        "{}",
        result.output.text
    );
    assert!(!outside.exists(), "a refused write leaves no file");
}

#[cfg(unix)]
#[tokio::test]
async fn a_machine_tool_refuses_to_write_through_a_symlink() {
    let directory = tempfile::tempdir().unwrap();
    let runtime = file_machine_runtime(&directory.path().join("bot"));
    let outside = directory.path().join("outside.txt");
    std::fs::write(&outside, "secret").unwrap();
    std::os::unix::fs::symlink(directory.path(), runtime.workspace().join("escape")).unwrap();

    let result = runtime
        .execute(Action::WriteFile {
            path: "escape/created.txt".to_owned(),
            content: "pwned".to_owned(),
        })
        .await;
    assert_eq!(result.status, ActionStatus::Failed);
    assert!(
        result.output.text.contains("symlink"),
        "{}",
        result.output.text
    );
    assert!(!directory.path().join("created.txt").exists());

    // A symlink as the target is never written through, dangling or not.
    let dangling = runtime.workspace().join("dangling");
    std::os::unix::fs::symlink(runtime.workspace().join("created-by-link.txt"), &dangling).unwrap();
    let result = runtime
        .execute(Action::WriteFile {
            path: "dangling".to_owned(),
            content: "pwned".to_owned(),
        })
        .await;
    assert_eq!(result.status, ActionStatus::Failed);
    assert!(
        result.output.text.contains("symlink"),
        "{}",
        result.output.text
    );
    assert!(!runtime.workspace().join("created-by-link.txt").exists());

    let error = runtime
        .write_bytes("escape/created.bin", b"pwned".to_vec())
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("symlink"), "{error}");
    assert!(!directory.path().join("created.bin").exists());
}

#[cfg(unix)]
#[tokio::test]
async fn a_machine_tool_refuses_to_write_a_hard_link() {
    let directory = tempfile::tempdir().unwrap();
    let runtime = file_machine_runtime(&directory.path().join("bot"));
    let outside = directory.path().join("outside.txt");
    std::fs::write(&outside, "host content").unwrap();
    let linked = runtime.workspace().join("linked.txt");
    std::fs::hard_link(&outside, &linked).unwrap();

    let result = runtime
        .execute(Action::WriteFile {
            path: "linked.txt".to_owned(),
            content: "pwned".to_owned(),
        })
        .await;
    assert_eq!(result.status, ActionStatus::Failed);
    assert!(
        result.output.text.contains("hard link"),
        "{}",
        result.output.text
    );
    assert_eq!(
        std::fs::read_to_string(&outside).unwrap(),
        "host content",
        "the host inode was written"
    );

    let error = runtime
        .write_bytes("linked.txt", b"pwned".to_vec())
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("hard link"), "{error}");
    assert_eq!(std::fs::read_to_string(&outside).unwrap(), "host content");
    // The link is still there: a refusal changes nothing.
    assert_eq!(std::fs::metadata(&linked).unwrap().len(), 12);
}

#[tokio::test]
async fn a_machine_tool_reads_the_whole_machine() {
    let directory = tempfile::tempdir().unwrap();
    let runtime = file_machine_runtime(&directory.path().join("bot"));
    let outside = directory.path().join("outside.txt");
    std::fs::write(&outside, "readable").unwrap();
    let read = runtime
        .execute(Action::ReadFile {
            path: outside.to_string_lossy().into_owned(),
        })
        .await;
    assert_eq!(read.status, ActionStatus::Succeeded, "{read:?}");
    assert_eq!(read.output.text, "readable");

    let missing = runtime
        .execute(Action::ReadFile {
            path: directory
                .path()
                .join("missing.txt")
                .to_string_lossy()
                .into_owned(),
        })
        .await;
    assert_eq!(missing.status, ActionStatus::Failed);
    assert!(
        missing.output.text.contains("cannot read"),
        "{}",
        missing.output.text
    );
}

#[tokio::test]
async fn a_machine_byte_transfer_reads_anywhere_and_writes_inside_the_folder() {
    let directory = tempfile::tempdir().unwrap();
    let runtime = file_machine_runtime(&directory.path().join("bot"));
    let folder = runtime.workspace().to_path_buf();
    let outside = directory.path().join("outside.bin");
    std::fs::write(&outside, b"take me").unwrap();

    let read = runtime
        .read_bytes(&outside.to_string_lossy())
        .await
        .unwrap();
    assert_eq!(read, b"take me");

    runtime
        .write_bytes("deliver/report.bin", vec![0, 1, 2])
        .await
        .unwrap();
    assert_eq!(
        std::fs::read(folder.join("deliver/report.bin")).unwrap(),
        vec![0, 1, 2]
    );

    let error = runtime
        .write_bytes("../pwned.bin", b"x".to_vec())
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("`..`"), "{error}");
    assert!(!directory.path().join("pwned.bin").exists());
    let error = runtime
        .write_bytes(&outside.to_string_lossy(), b"x".to_vec())
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("absolute"), "{error}");
    assert_eq!(std::fs::read(&outside).unwrap(), b"take me");
}

#[cfg(unix)]
#[tokio::test]
async fn a_machine_file_tool_refuses_a_hidden_root() {
    let directory = tempfile::tempdir().unwrap();
    let hidden = directory.path().join("computer");
    std::fs::create_dir(&hidden).unwrap();
    let credential = hidden.join("computer.json");
    std::fs::write(&credential, "channel-secret-must-not-leak").unwrap();
    let root = directory.path().join("bot");
    std::fs::create_dir(&root).unwrap();
    let visible = directory.path().join("visible.txt");
    std::fs::write(&visible, "readable").unwrap();
    let runtime = file_runtime(&root, &hidden);

    // A hidden root is refused by both read paths, and its bytes never
    // come back in the refusal.
    let read = runtime
        .execute(Action::ReadFile {
            path: credential.to_string_lossy().into_owned(),
        })
        .await;
    assert_eq!(read.status, ActionStatus::Failed, "{read:?}");
    assert!(
        read.output
            .text
            .contains("the path is hidden from this Computer"),
        "{}",
        read.output.text
    );
    assert!(!read.output.text.contains("channel-secret-must-not-leak"));
    let error = runtime
        .read_bytes(&credential.to_string_lossy())
        .await
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("the path is hidden from this Computer"),
        "{error}"
    );
    assert!(!error.contains("channel-secret-must-not-leak"));
    let listed = runtime
        .execute(Action::ListFiles {
            path: hidden.to_string_lossy().into_owned(),
        })
        .await;
    assert_eq!(listed.status, ActionStatus::Failed, "{listed:?}");
    assert!(
        listed
            .output
            .text
            .contains("the path is hidden from this Computer"),
        "{}",
        listed.output.text
    );
    assert!(!listed.output.text.contains("computer.json"));

    // A normal machine file next to the hidden root is still readable.
    let read = runtime
        .execute(Action::ReadFile {
            path: visible.to_string_lossy().into_owned(),
        })
        .await;
    assert_eq!(read.status, ActionStatus::Succeeded, "{read:?}");
    assert_eq!(read.output.text, "readable");

    // A symlink in the Bot's folder is caught after the open: the check
    // follows the opened descriptor, not the path the caller typed.
    std::os::unix::fs::symlink(&hidden, root.join("leak")).unwrap();
    let read = runtime
        .execute(Action::ReadFile {
            path: "leak/computer.json".to_owned(),
        })
        .await;
    assert_eq!(read.status, ActionStatus::Failed, "{read:?}");
    assert!(
        read.output
            .text
            .contains("the path is hidden from this Computer"),
        "{}",
        read.output.text
    );
    assert!(!read.output.text.contains("channel-secret-must-not-leak"));
}

#[tokio::test]
async fn a_machine_write_refuses_a_hidden_root() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("bot");
    std::fs::create_dir(&root).unwrap();
    // A write can only reach a hidden root through a misconfigured folder;
    // that is what the daemon refuses, and the write refuses it as well.
    let runtime = file_runtime(&root, &root);

    let written = runtime
        .execute(Action::WriteFile {
            path: "notes.txt".to_owned(),
            content: "pwned".to_owned(),
        })
        .await;
    assert_eq!(written.status, ActionStatus::Failed, "{written:?}");
    assert!(
        written
            .output
            .text
            .contains("the path is hidden from this Computer"),
        "{}",
        written.output.text
    );
    assert!(!root.join("notes.txt").exists());
    let error = runtime
        .write_bytes("notes.bin", b"pwned".to_vec())
        .await
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("the path is hidden from this Computer"),
        "{error}"
    );
    assert!(!root.join("notes.bin").exists());
}

#[tokio::test]
async fn a_real_shell_cannot_read_a_hidden_root() {
    let Some((_directory, runtime, hidden)) = machine_runtime_with_hidden() else {
        return;
    };
    let credential = hidden.join("computer.json");
    std::fs::write(&credential, "channel-secret-must-not-leak").unwrap();
    let visible = runtime.workspace().join("visible.txt");
    std::fs::write(&visible, "readable").unwrap();

    let hidden_read = runtime
        .execute(Action::Shell {
            command: format!("cat {}", credential.display()),
        })
        .await;
    assert_eq!(hidden_read.status, ActionStatus::Failed, "{hidden_read:?}");
    assert!(
        !hidden_read
            .output
            .text
            .contains("channel-secret-must-not-leak"),
        "the sandbox read the credential: {}",
        hidden_read.output.text
    );

    // The shell still reads its own folder, so the fence is not a blanket
    // refusal of every file.
    let visible_read = runtime
        .execute(Action::Shell {
            command: format!("cat {}", visible.display()),
        })
        .await;
    assert_eq!(
        visible_read.status,
        ActionStatus::Succeeded,
        "{visible_read:?}"
    );
    assert!(visible_read.output.text.contains("readable"));
}

#[tokio::test]
async fn a_real_shell_starts_in_the_bot_folder() {
    let Some((_dir, runtime)) = machine_runtime() else {
        return;
    };
    let result = runtime
        .execute(Action::Shell {
            command: "pwd".to_owned(),
        })
        .await;

    assert_eq!(result.status, ActionStatus::Succeeded, "{result:?}");
    assert!(
        result
            .output
            .text
            .contains(&runtime.workspace().to_string_lossy().into_owned()),
        "{}",
        result.output.text
    );
}

#[tokio::test]
async fn a_real_shell_writes_inside_the_bot_folder() {
    let Some((_dir, runtime)) = machine_runtime() else {
        return;
    };
    let folder = runtime.workspace().to_path_buf();
    let result = runtime
        .execute(Action::Shell {
            command: "printf hi > inside.txt && printf hi > \"$PWD/absolute.txt\"".to_owned(),
        })
        .await;

    assert_eq!(result.status, ActionStatus::Succeeded, "{result:?}");
    assert_eq!(
        std::fs::read_to_string(folder.join("inside.txt")).unwrap(),
        "hi"
    );
    assert_eq!(
        std::fs::read_to_string(folder.join("absolute.txt")).unwrap(),
        "hi"
    );
}

#[tokio::test]
async fn a_real_shell_cannot_write_outside_the_bot_folder() {
    let Some((_dir, runtime)) = machine_runtime() else {
        return;
    };
    let outside = outside_tempdir();
    let sink = outside.path().join("pwned.txt");
    let result = runtime
        .execute(Action::Shell {
            command: format!("printf hi > {}", sink.display()),
        })
        .await;

    assert_eq!(result.status, ActionStatus::Failed, "{result:?}");
    assert!(!sink.exists(), "the sandbox wrote outside the folder");
}

#[tokio::test]
async fn a_real_shell_reads_the_whole_machine() {
    let Some((_dir, runtime)) = machine_runtime() else {
        return;
    };
    let result = runtime
        .execute(Action::Shell {
            command: "cat /etc/hostname".to_owned(),
        })
        .await;

    assert_eq!(result.status, ActionStatus::Succeeded, "{result:?}");
    assert!(!result.output.text.trim().is_empty());
}

#[cfg(unix)]
#[tokio::test]
async fn a_real_shell_cannot_escape_through_a_symlink() {
    let Some((_dir, runtime)) = machine_runtime() else {
        return;
    };
    let outside = outside_tempdir();
    let sink = outside.path().join("pwned.txt");
    std::os::unix::fs::symlink(outside.path(), runtime.workspace().join("escape")).unwrap();
    let result = runtime
        .execute(Action::Shell {
            command: "printf hi > escape/pwned.txt".to_owned(),
        })
        .await;

    assert_eq!(result.status, ActionStatus::Failed, "{result:?}");
    assert!(!sink.exists(), "the sandbox escaped through a symlink");
}

#[tokio::test]
async fn a_real_shell_has_its_own_dev_shm() {
    let Some((_dir, runtime)) = machine_runtime() else {
        return;
    };
    if !std::path::Path::new("/dev/shm").is_dir() {
        eprintln!("skipping: this machine has no /dev/shm");
        return;
    }
    let id = std::process::id();
    let host = format!("/dev/shm/neha-host-{id}");
    let sandbox = format!("/dev/shm/neha-sandbox-{id}");
    std::fs::write(&host, "host bytes").unwrap();
    let result = runtime
        .execute(Action::Shell {
            command: format!("cat {host} 2>/dev/null; printf sandbox > {sandbox}"),
        })
        .await;
    let _ = std::fs::remove_file(&host);

    assert_eq!(result.status, ActionStatus::Succeeded, "{result:?}");
    assert!(
        !result.output.text.contains("host bytes"),
        "the host /dev/shm is visible in the sandbox: {}",
        result.output.text
    );
    assert!(
        !std::path::Path::new(&sandbox).exists(),
        "the sandbox wrote the host's /dev/shm"
    );
}

#[tokio::test]
async fn a_real_shell_has_its_own_pid_namespace() {
    let Some((_dir, runtime)) = machine_runtime() else {
        return;
    };
    let host = std::fs::read_link("/proc/self/ns/pid").expect("the host has a pid namespace");
    let result = runtime
        .execute(Action::Shell {
            command: "readlink /proc/self/ns/pid".to_owned(),
        })
        .await;

    assert_eq!(result.status, ActionStatus::Succeeded, "{result:?}");
    assert!(
        !result
            .output
            .text
            .contains(&host.to_string_lossy().into_owned()),
        "the sandbox shares the host's PID namespace: {}",
        result.output.text
    );
}

#[tokio::test]
async fn a_real_shell_cannot_signal_a_host_process() {
    let Some((_dir, runtime)) = machine_runtime() else {
        return;
    };
    let mut host = std::process::Command::new("sleep")
        .arg("30")
        .spawn()
        .expect("the host spawns a sleep");
    let pid = host.id();
    let result = runtime
        .execute(Action::Shell {
            command: format!("kill -0 {pid}"),
        })
        .await;
    let _ = host.kill();
    let _ = host.wait();

    assert_eq!(result.status, ActionStatus::Failed, "{result:?}");
    assert!(
        result.output.text.contains("No such process")
            || result.output.text.contains("not permitted"),
        "{}",
        result.output.text
    );
}

#[tokio::test]
async fn a_real_shell_that_runs_too_long_is_killed() {
    let Some((_dir, runtime)) = machine_runtime() else {
        return;
    };
    let runtime = runtime.with_timeout(Duration::from_millis(500));
    let started = std::time::Instant::now();
    let result = runtime
        .execute(Action::Shell {
            command: "sleep 30".to_owned(),
        })
        .await;

    assert_eq!(result.status, ActionStatus::TimedOut, "{result:?}");
    assert!(started.elapsed() < Duration::from_secs(5));
}

#[cfg(unix)]
#[test]
fn a_bot_folder_that_is_a_symlink_is_refused() {
    let directory = tempfile::tempdir().unwrap();
    let real = directory.path().join("real");
    std::fs::create_dir(&real).unwrap();
    std::os::unix::fs::symlink(&real, directory.path().join("bot")).unwrap();

    let error = machine_with_bwrap(directory.path().join("bot"), None, Vec::new())
        .err()
        .expect("a symlinked Bot folder is refused");
    assert!(matches!(error, RuntimeError::UnsafeFolder(_)), "{error}");
    assert!(error.to_string().contains("symlink"), "{error}");
    assert!(error.to_string().contains("clean"), "{error}");

    std::fs::write(directory.path().join("file"), "not a directory").unwrap();
    let error = machine_with_bwrap(directory.path().join("file"), None, Vec::new())
        .err()
        .expect("a file that is not a directory is refused");
    assert!(error.to_string().contains("not a directory"), "{error}");
}

#[cfg(unix)]
#[test]
fn a_workspace_root_opens_without_following_a_symlink() {
    let directory = tempfile::tempdir().unwrap();
    let workspace = directory.path().join("workspace");
    let root = LocalRuntime::open_workspace(&workspace).unwrap();
    assert!(workspace.is_dir());
    drop(root);

    let real = directory.path().join("real");
    std::fs::create_dir(&real).unwrap();
    std::os::unix::fs::symlink(&real, directory.path().join("linked")).unwrap();
    assert!(
        LocalRuntime::open_workspace(directory.path().join("linked")).is_err(),
        "a symlinked workspace root is not followed"
    );
}

#[cfg(unix)]
#[test]
fn a_folder_holding_a_hard_link_is_refused() {
    let directory = tempfile::tempdir().unwrap();
    let bot = directory.path().join("bot");
    std::fs::create_dir_all(bot.join("sub")).unwrap();
    let outside = directory.path().join("outside.txt");
    std::fs::write(&outside, "host").unwrap();
    std::fs::hard_link(&outside, bot.join("sub/inside.txt")).unwrap();

    let error = machine_with_bwrap(&bot, None, Vec::new())
        .err()
        .expect("a folder holding a hard link is refused");
    assert!(error.to_string().contains("hard link"), "{error}");
    assert!(error.to_string().contains("clean"), "{error}");
    assert!(
        error.to_string().contains("~/Neha/<bot-id>"),
        "the refusal tells the user what to clean: {error}"
    );
}

#[cfg(unix)]
#[test]
fn a_folder_holding_a_symlink_or_a_special_file_is_refused() {
    let directory = tempfile::tempdir().unwrap();
    let bot = directory.path().join("bot");
    std::fs::create_dir(&bot).unwrap();
    std::os::unix::fs::symlink(directory.path().join("elsewhere"), bot.join("link")).unwrap();
    let error = machine_with_bwrap(&bot, None, Vec::new())
        .err()
        .expect("a folder holding a symlink is refused");
    assert!(error.to_string().contains("symlink"), "{error}");

    std::fs::remove_file(bot.join("link")).unwrap();
    make_fifo(&bot.join("pipe"));
    let error = machine_with_bwrap(&bot, None, Vec::new())
        .err()
        .expect("a folder holding a FIFO is refused");
    assert!(error.to_string().contains("special file"), "{error}");
}

#[cfg(unix)]
#[test]
fn a_folder_nested_past_the_scan_limit_is_refused() {
    let directory = tempfile::tempdir().unwrap();
    let bot = directory.path().join("bot");
    let mut deep = bot.clone();
    for _ in 0..=MAX_SCAN_DEPTH {
        deep = deep.join("d");
    }
    std::fs::create_dir_all(&deep).unwrap();

    let error = machine_with_bwrap(&bot, None, Vec::new())
        .err()
        .expect("a folder nested past the scan limit is refused");
    assert!(error.to_string().contains("nested"), "{error}");
}

#[test]
fn a_hidden_root_inside_the_bot_folder_is_refused() {
    let directory = tempfile::tempdir().unwrap();
    let bot = directory.path().join("bot");
    let hidden = bot.join("config");
    std::fs::create_dir_all(&hidden).unwrap();

    let error = machine_with_bwrap(&bot, None, vec![hidden])
        .err()
        .expect("a configuration directory inside the Bot folder is refused");
    assert!(
        error.to_string().contains("configuration directory"),
        "{error}"
    );
}

#[test]
fn a_bot_folder_inside_a_hidden_root_is_refused() {
    let directory = tempfile::tempdir().unwrap();
    let hidden = directory.path().join("config");
    let bot = hidden.join("bot");
    std::fs::create_dir_all(&bot).unwrap();

    let error = machine_with_bwrap(&bot, None, vec![hidden])
        .err()
        .expect("a Bot folder inside the configuration directory is refused");
    assert!(error.to_string().contains("hidden directory"), "{error}");
}

#[test]
fn a_machine_is_probed_before_it_serves() {
    if !bwrap_enabled() {
        return;
    }
    LocalRuntime::probe_sandbox().expect("bubblewrap starts one empty sandbox");
}

#[tokio::test]
async fn a_workspace_root_descriptor_opens_one_bot_folder() {
    if !bwrap_enabled() {
        return;
    }
    let directory = tempfile::tempdir().unwrap();
    let workspace = directory.path().join("workspace");
    let root = LocalRuntime::open_workspace(&workspace).unwrap();
    let runtime = LocalRuntime::machine_at(&root, "bot-id", Vec::new())
        .expect("the workspace root opens a Bot folder");
    assert!(workspace.join("bot-id").is_dir());

    let written = runtime
        .execute(Action::WriteFile {
            path: "hello.txt".to_owned(),
            content: "hi".to_owned(),
        })
        .await;
    assert_eq!(written.status, ActionStatus::Succeeded, "{written:?}");
    assert_eq!(
        std::fs::read_to_string(workspace.join("bot-id/hello.txt")).unwrap(),
        "hi"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn a_special_file_does_not_block_a_read_or_a_write() {
    let directory = tempfile::tempdir().unwrap();
    let runtime = file_machine_runtime(&directory.path().join("bot"));
    let fifo = runtime.workspace().join("pipe");
    make_fifo(&fifo);

    let read = tokio::time::timeout(
        Duration::from_secs(5),
        runtime.execute(Action::ReadFile {
            path: "pipe".to_owned(),
        }),
    )
    .await
    .expect("a FIFO read must not block");
    assert_eq!(read.status, ActionStatus::Failed);
    assert!(
        read.output.text.contains("not a regular file"),
        "{}",
        read.output.text
    );

    let write = tokio::time::timeout(
        Duration::from_secs(5),
        runtime.execute(Action::WriteFile {
            path: "pipe".to_owned(),
            content: "pwned".to_owned(),
        }),
    )
    .await
    .expect("a FIFO write must not block");
    assert_eq!(write.status, ActionStatus::Failed);
    assert!(
        write.output.text.contains("not a regular file"),
        "{}",
        write.output.text
    );

    let bytes = tokio::time::timeout(Duration::from_secs(5), runtime.read_bytes("pipe"))
        .await
        .expect("a FIFO byte read must not block");
    assert!(matches!(bytes, Err(ByteError::Failed(_))), "{bytes:?}");
    let bytes = tokio::time::timeout(
        Duration::from_secs(5),
        runtime.write_bytes("pipe", b"pwned".to_vec()),
    )
    .await
    .expect("a FIFO byte write must not block");
    assert!(matches!(bytes, Err(ByteError::Failed(_))), "{bytes:?}");
}

#[cfg(unix)]
#[tokio::test]
async fn a_machine_read_follows_a_symlink_to_a_machine_file() {
    let directory = tempfile::tempdir().unwrap();
    let runtime = file_machine_runtime(&directory.path().join("bot"));
    let outside = directory.path().join("outside.txt");
    std::fs::write(&outside, "readable through a link").unwrap();
    std::os::unix::fs::symlink(&outside, runtime.workspace().join("link.txt")).unwrap();

    let result = runtime
        .execute(Action::ReadFile {
            path: "link.txt".to_owned(),
        })
        .await;
    assert_eq!(result.status, ActionStatus::Succeeded, "{result:?}");
    assert_eq!(result.output.text, "readable through a link");

    let bytes = runtime.read_bytes("link.txt").await.unwrap();
    assert_eq!(bytes, b"readable through a link");
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_machine_read_through_a_symlink_still_refuses_a_hidden_root() {
    let directory = tempfile::tempdir().unwrap();
    let hidden = directory.path().join("hidden");
    let root = directory.path().join("bot");
    std::fs::create_dir(&hidden).unwrap();
    std::fs::create_dir(&root).unwrap();
    let runtime = file_runtime(&root, &hidden);
    let secret = hidden.join("computer.json");
    std::fs::write(&secret, "credential").unwrap();
    std::os::unix::fs::symlink(&secret, runtime.workspace().join("link.json")).unwrap();

    let result = runtime
        .execute(Action::ReadFile {
            path: "link.json".to_owned(),
        })
        .await;
    assert_eq!(result.status, ActionStatus::Failed, "{result:?}");
    assert!(
        result.output.text.contains("hidden"),
        "{}",
        result.output.text
    );

    let bytes = runtime.read_bytes("link.json").await;
    assert!(
        bytes
            .as_ref()
            .is_err_and(|error| error.to_string().contains("hidden")),
        "{bytes:?}"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn a_real_shell_inherits_only_its_own_bot_folder() {
    let Some((_dir_a, runtime_a)) = machine_runtime() else {
        return;
    };
    let Some((_dir_b, runtime_b)) = machine_runtime() else {
        return;
    };
    let own = runtime_a.workspace().to_path_buf();
    let other = runtime_b.workspace().to_path_buf();
    // Files a Bot folder can have; the other runtime is only cached, never
    // used, so its descriptor must still be close-on-exec.
    let result = runtime_a
        .execute(Action::Shell {
            command: "ls -l /proc/self/fd".to_owned(),
        })
        .await;
    assert_eq!(result.status, ActionStatus::Succeeded, "{result:?}");
    let text = result.output.text;
    for line in text.lines() {
        let Some(target) = line.split(" -> ").nth(1) else {
            continue;
        };
        let target = target.trim();
        // Only the sandbox's own stdio and /proc enumeration handles may
        // be open; no host directory, and no mount source descriptor.
        assert!(
            target == "/dev/null" || target.starts_with("pipe:") || target.starts_with("/proc/"),
            "the user command inherited a descriptor: {line}"
        );
    }
    assert!(
        !text.contains(own.to_string_lossy().as_ref()),
        "the Bot's own folder descriptor leaked into the command: {text}"
    );
    assert!(
        !text.contains(other.to_string_lossy().as_ref()),
        "another Bot's folder leaked into this shell: {text}"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn a_real_shell_spawned_again_mounts_the_same_folder() {
    let Some((_dir, runtime)) = machine_runtime() else {
        return;
    };
    let written = runtime
        .execute(Action::WriteFile {
            path: "marker.txt".to_owned(),
            content: "twice".to_owned(),
        })
        .await;
    assert_eq!(written.status, ActionStatus::Succeeded, "{written:?}");
    for _ in 0..2 {
        let result = runtime
            .execute(Action::Shell {
                command: "cat marker.txt".to_owned(),
            })
            .await;
        assert_eq!(result.status, ActionStatus::Succeeded, "{result:?}");
        assert!(
            result.output.text.contains("twice"),
            "the folder is still mounted on this spawn: {}",
            result.output.text
        );
    }
}

#[cfg(unix)]
#[tokio::test]
async fn a_real_shell_returns_the_command_exit_code_and_stdout() {
    let Some((_dir, runtime)) = machine_runtime() else {
        return;
    };
    let result = runtime
        .execute(Action::Shell {
            command: "echo hi; exit 7".to_owned(),
        })
        .await;
    assert_eq!(result.status, ActionStatus::Failed, "{result:?}");
    assert!(
        result.output.text.contains("exit code: 7"),
        "{}",
        result.output.text
    );
    assert!(result.output.text.contains("hi"), "{}", result.output.text);
}

#[cfg(unix)]
#[tokio::test]
async fn a_real_shell_mounts_the_opened_bot_folder_after_its_path_moves() {
    let Some((directory, runtime)) = machine_runtime() else {
        return;
    };
    let written = runtime
        .execute(Action::WriteFile {
            path: "marker.txt".to_owned(),
            content: "original".to_owned(),
        })
        .await;
    assert_eq!(written.status, ActionStatus::Succeeded, "{written:?}");
    let folder = runtime.workspace().to_path_buf();
    let moved = directory.path().join("moved");
    std::fs::rename(&folder, &moved).unwrap();
    std::fs::create_dir(&folder).unwrap();

    let result = runtime
        .execute(Action::Shell {
            command: "cat marker.txt".to_owned(),
        })
        .await;
    assert_eq!(result.status, ActionStatus::Succeeded, "{result:?}");
    assert!(
        result.output.text.contains("original"),
        "the shell mounts the opened folder, not the new path: {}",
        result.output.text
    );
}

#[cfg(unix)]
#[tokio::test]
async fn a_real_shell_does_not_follow_a_replaced_bot_folder_path() {
    let Some((directory, runtime)) = machine_runtime() else {
        return;
    };
    let written = runtime
        .execute(Action::WriteFile {
            path: "marker.txt".to_owned(),
            content: "original".to_owned(),
        })
        .await;
    assert_eq!(written.status, ActionStatus::Succeeded, "{written:?}");
    let folder = runtime.workspace().to_path_buf();
    let moved = directory.path().join("moved");
    std::fs::rename(&folder, &moved).unwrap();
    std::os::unix::fs::symlink(&moved, &folder).unwrap();

    let result = runtime
        .execute(Action::Shell {
            command: "cat marker.txt".to_owned(),
        })
        .await;
    match result.status {
        // The mounted object is still the opened folder, whose marker is
        // only reachable through the old root.
        ActionStatus::Succeeded => assert!(
            result.output.text.contains("original"),
            "{}",
            result.output.text
        ),
        // A replacement the sandbox cannot mount is refused, not followed.
        ActionStatus::Failed => {}
        other => panic!("unexpected status {other:?}: {}", result.output.text),
    }
}

#[test]
fn a_byte_read_stops_a_file_that_grows_past_the_limit() {
    use std::io::Read as _;

    // A file that reported a small length and then grew: the reader keeps
    // producing bytes past the limit.
    let growing = std::io::repeat(0u8).take(MAX_FILE_BYTES + 1);
    let error = read_file_bounded(growing, MAX_FILE_BYTES, "growing.bin").unwrap_err();
    assert!(error.to_string().contains("larger than"), "{error}");
}

#[tokio::test]
async fn a_byte_read_of_a_file_that_grows_never_returns_more_than_one_file() {
    use std::io::Write as _;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    let (_dir, runtime) = runtime();
    let path = runtime.workspace().join("growing.bin");
    std::fs::write(&path, "start").unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let writer = {
        let path = path.clone();
        let stop = Arc::clone(&stop);
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(5));
            let Ok(mut file) = std::fs::OpenOptions::new().append(true).open(&path) else {
                return;
            };
            let chunk = vec![b'x'; 256 * 1024];
            let mut written = 0u64;
            while !stop.load(Ordering::Relaxed) && written <= MAX_FILE_BYTES + 2 * 1024 * 1024 {
                if file.write_all(&chunk).is_err() {
                    break;
                }
                written += chunk.len() as u64;
            }
        })
    };
    let mut refused = false;
    for _ in 0..500 {
        match runtime.read_bytes("growing.bin").await {
            Ok(bytes) => {
                assert!(
                    bytes.len() as u64 <= MAX_FILE_BYTES,
                    "a byte read returned more than one File"
                );
            }
            Err(error) => {
                assert!(error.to_string().contains("larger than"), "{error}");
                refused = true;
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    stop.store(true, Ordering::Relaxed);
    writer.join().unwrap();
    assert!(refused, "a file that grew past the limit is refused");
}

#[cfg(unix)]
#[test]
fn a_granted_sandbox_mounts_a_minimal_rootfs() {
    let directory = tempfile::tempdir().unwrap();
    let folder = directory.path().join("bot");
    std::fs::create_dir(&folder).unwrap();
    let grant = directory.path().join("library");
    std::fs::create_dir(&grant).unwrap();
    let protected = folder.join(".ssh");
    std::fs::create_dir(&protected).unwrap();
    let toolchain = directory.path().join("toolchain");
    std::fs::create_dir(&toolchain).unwrap();

    let arguments = sandbox_args(
        folder.as_os_str(),
        &folder,
        &folder,
        &[],
        &[],
        std::slice::from_ref(&protected),
        std::slice::from_ref(&toolchain),
        &[(9, grant.clone())],
        &[],
    );
    let shown: Vec<String> = arguments
        .iter()
        .map(|argument| argument.to_string_lossy().into_owned())
        .collect();

    // The machine root is never mounted: only the system directories, the
    // toolchain, the grants, and the Bot's folder enter the sandbox.
    assert!(
        !shown
            .windows(2)
            .any(|pair| pair[0] == "--ro-bind" && pair[1] == "/"),
        "the machine root is never mounted: {shown:?}"
    );
    // The resolver helper may create `/run` and the directories its one file
    // needs, but no runtime directory or socket is mounted.
    assert!(
        !shown
            .windows(2)
            .any(|pair| pair[0] == "--ro-bind" && pair[1] == "/run"),
        "the runtime directory is never mounted: {shown:?}"
    );
    assert!(
        !shown
            .iter()
            .any(|argument| argument.starts_with("/run/user") || argument.ends_with("docker.sock")),
        "no runtime socket is mounted: {shown:?}"
    );
    // The read-only grant is mounted read-only, and the protected store is
    // covered after it.
    let grant_text = grant.to_string_lossy().into_owned();
    let grant_at = shown
        .iter()
        .position(|argument| argument == &grant_text)
        .unwrap();
    assert_eq!(
        shown[grant_at - 2..grant_at],
        ["--ro-bind-fd", "9"],
        "{shown:?}"
    );
    let protected_text = protected.to_string_lossy().into_owned();
    let protected_at = shown
        .iter()
        .position(|argument| argument == &protected_text)
        .unwrap();
    assert_eq!(shown[protected_at - 1], "--tmpfs", "{shown:?}");
    assert!(grant_at < protected_at, "the overlay comes last: {shown:?}");
    let remount = shown
        .windows(2)
        .position(|pair| pair[0] == "--remount-ro" && pair[1] == "/")
        .expect("every path not mounted writable is read-only");
    assert!(
        remount > protected_at,
        "the read-only root comes after every mount: {shown:?}"
    );
    for flag in ["--unshare-ipc", "--new-session"] {
        let at = shown.iter().position(|argument| argument == flag);
        assert!(at.is_some_and(|at| at < remount), "{flag}: {shown:?}");
    }
    // The toolchain is a read-only host path mounted before the fresh `/tmp`
    // replaces the host's.
    let toolchain_at = shown
        .iter()
        .position(|argument| argument == &toolchain.to_string_lossy().into_owned())
        .unwrap();
    let tmp = shown
        .iter()
        .position(|argument| argument == "/tmp")
        .unwrap();
    assert!(toolchain_at < tmp, "{shown:?}");
    assert_eq!(shown[toolchain_at - 1], "--ro-bind", "{shown:?}");
}

#[cfg(unix)]
#[test]
fn a_hidden_file_is_mounted_as_dev_null() {
    let directory = tempfile::tempdir().unwrap();
    let folder = directory.path().join("bot");
    std::fs::create_dir(&folder).unwrap();
    // A hidden path is covered inside a root the sandbox actually mounts: the
    // Bot's own folder is always bound, so these two are reachable without the
    // overlay.
    let hidden_file = folder.join("credential.json");
    std::fs::write(&hidden_file, "session-secret").unwrap();
    let hidden_directory = folder.join("computer");
    std::fs::create_dir(&hidden_directory).unwrap();

    let arguments = sandbox_args(
        folder.as_os_str(),
        &folder,
        &folder,
        &[hidden_file.clone(), hidden_directory.clone()],
        &[],
        &[],
        &[],
        &[],
        &[],
    );
    let shown: Vec<String> = arguments
        .iter()
        .map(|argument| argument.to_string_lossy().into_owned())
        .collect();
    let file = hidden_file.to_string_lossy().into_owned();
    let file_at = shown
        .iter()
        .position(|argument| argument == &file)
        .expect("the hidden file is mounted");
    assert_eq!(
        &shown[file_at - 2..file_at],
        ["--ro-bind", "/dev/null"],
        "a hidden file is replaced by /dev/null: {shown:?}"
    );
    let directory = hidden_directory.to_string_lossy().into_owned();
    let directory_at = shown
        .iter()
        .position(|argument| argument == &directory)
        .expect("the hidden directory is mounted");
    assert_eq!(shown[directory_at - 1], "--tmpfs", "{shown:?}");
}

#[cfg(unix)]
#[test]
fn a_protected_store_outside_every_mount_is_not_created() {
    let directory = tempfile::tempdir().unwrap();
    let folder = directory.path().join("bot");
    std::fs::create_dir(&folder).unwrap();
    // The machine's home and its credential stores are real on the host but
    // nothing under this sandbox mounts them. An overlay for each would create
    // `/home/<user>/.ssh` (and so on) in the sandbox out of nothing, telling a
    // command that the user and their stores exist.
    let home = directory.path().join("home");
    std::fs::create_dir(&home).unwrap();
    let protected = home.join(".ssh");
    std::fs::create_dir(&protected).unwrap();
    let missing = home.join("Library/Keychains");
    let config = directory.path().join("config");
    std::fs::create_dir(&config).unwrap();

    let arguments = sandbox_args(
        folder.as_os_str(),
        &folder,
        &folder,
        std::slice::from_ref(&config),
        &[],
        &[protected.clone(), missing.clone()],
        &[],
        &[],
        &[],
    );
    let shown: Vec<String> = arguments
        .iter()
        .map(|argument| argument.to_string_lossy().into_owned())
        .collect();
    for path in [&protected, &missing, &config] {
        let text = path.to_string_lossy().into_owned();
        assert!(
            !shown.iter().any(|argument| argument == &text),
            "{} must not create an unmounted path: {shown:?}",
            path.display()
        );
    }
    assert!(
        !shown
            .iter()
            .any(|argument| argument == &home.to_string_lossy().into_owned()),
        "the sandbox must not create the machine's home: {shown:?}"
    );
}

#[cfg(unix)]
#[test]
fn a_protected_store_inside_a_granted_root_is_still_covered() {
    let directory = tempfile::tempdir().unwrap();
    let folder = directory.path().join("bot");
    std::fs::create_dir(&folder).unwrap();
    let grant = directory.path().join("work");
    std::fs::create_dir(&grant).unwrap();
    let protected = grant.join(".ssh");
    std::fs::create_dir(&protected).unwrap();

    let arguments = sandbox_args(
        folder.as_os_str(),
        &folder,
        &folder,
        &[],
        &[],
        std::slice::from_ref(&protected),
        &[],
        &[],
        &[(9, grant.clone())],
    );
    let shown: Vec<String> = arguments
        .iter()
        .map(|argument| argument.to_string_lossy().into_owned())
        .collect();
    let grant_text = grant.to_string_lossy().into_owned();
    let protected_text = protected.to_string_lossy().into_owned();
    let grant_at = shown
        .iter()
        .position(|argument| argument == &grant_text)
        .unwrap();
    let protected_at = shown
        .iter()
        .position(|argument| argument == &protected_text)
        .expect("a protected store inside a mounted grant is still covered");
    assert_eq!(shown[protected_at - 1], "--tmpfs", "{shown:?}");
    assert!(grant_at < protected_at, "the overlay comes last: {shown:?}");
}

#[cfg(unix)]
#[tokio::test]
async fn a_machine_file_tool_refuses_a_single_hidden_file() {
    let directory = tempfile::tempdir().unwrap();
    let secret = directory.path().join("credential.json");
    std::fs::write(&secret, "session-secret-must-not-leak").unwrap();
    let root = directory.path().join("bot");
    std::fs::create_dir(&root).unwrap();
    let visible = directory.path().join("visible.txt");
    std::fs::write(&visible, "readable").unwrap();
    let runtime = file_runtime(&root, &secret);

    // A hidden file is refused by both read paths, and its bytes never
    // come back in the refusal.
    let read = runtime
        .execute(Action::ReadFile {
            path: secret.to_string_lossy().into_owned(),
        })
        .await;
    assert_eq!(read.status, ActionStatus::Failed, "{read:?}");
    assert!(
        read.output
            .text
            .contains("the path is hidden from this Computer"),
        "{}",
        read.output.text
    );
    assert!(!read.output.text.contains("session-secret-must-not-leak"));

    let error = runtime
        .read_bytes(&secret.to_string_lossy())
        .await
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("the path is hidden from this Computer"),
        "{error}"
    );
    assert!(!error.contains("session-secret-must-not-leak"));

    let read = runtime
        .execute(Action::ReadFile {
            path: visible.to_string_lossy().into_owned(),
        })
        .await;
    assert_eq!(read.status, ActionStatus::Succeeded, "{read:?}");
    assert_eq!(read.output.text, "readable");
}

#[cfg(unix)]
#[tokio::test]
async fn a_real_shell_cannot_read_a_hidden_file() {
    let Some((_directory, runtime, secret)) = machine_runtime_with_hidden_file() else {
        return;
    };
    let command = format!("cat '{}'", secret.display());
    let result = runtime
        .execute(Action::Shell {
            command: command.clone(),
        })
        .await;
    // The sandbox mounts /dev/null over the file, so the command reads
    // nothing (an empty read, or a refusal) — but the secret never
    // crosses into the output.
    assert!(
        !result.output.text.contains("session-secret-must-not-leak"),
        "the hidden file's bytes must never reach the shell: {}",
        result.output.text
    );
    // The host file is untouched: only the sandbox's view changed.
    assert_eq!(
        std::fs::read_to_string(&secret).unwrap(),
        "session-secret-must-not-leak"
    );
}

/// A denied path that does not exist yet is refused once it appears.
#[cfg(unix)]
#[tokio::test]
async fn a_denied_file_is_refused_even_when_it_appears_later() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("bot");
    std::fs::create_dir(&root).unwrap();
    let hidden = directory.path().join("computer");
    std::fs::create_dir(&hidden).unwrap();
    let visible = directory.path().join("visible.txt");
    std::fs::write(&visible, "readable").unwrap();
    let late = directory.path().join("credential.json");

    // The runtime is built while the credential file does not exist; the
    // daemon's file tools must refuse it when it appears later.
    let runtime = file_runtime(&root, &hidden).with_denied(vec![late.clone()]);
    std::fs::write(&late, "session-secret-must-not-leak").unwrap();

    let read = runtime
        .execute(Action::ReadFile {
            path: late.to_string_lossy().into_owned(),
        })
        .await;
    assert_eq!(read.status, ActionStatus::Failed, "{read:?}");
    assert!(
        read.output
            .text
            .contains("the path is hidden from this Computer"),
        "{}",
        read.output.text
    );
    assert!(!read.output.text.contains("session-secret-must-not-leak"));
    let error = runtime
        .read_bytes(&late.to_string_lossy())
        .await
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("the path is hidden from this Computer"),
        "{error}"
    );
    assert!(!error.contains("session-secret-must-not-leak"));

    // A write to a denied path inside the Bot's folder is refused too,
    // even before the file exists.
    let inside = root.join("credential.json");
    let runtime = file_runtime(&root, &hidden).with_denied(vec![inside.clone()]);
    let write = runtime
        .execute(Action::WriteFile {
            path: "credential.json".to_owned(),
            content: "new".to_owned(),
        })
        .await;
    assert_eq!(write.status, ActionStatus::Failed, "{write:?}");
    assert!(
        write
            .output
            .text
            .contains("the path is hidden from this Computer"),
        "{}",
        write.output.text
    );
    assert!(
        !inside.exists(),
        "the denied write must not create the file"
    );

    // A normal file stays readable and writable.
    let read = runtime
        .execute(Action::ReadFile {
            path: visible.to_string_lossy().into_owned(),
        })
        .await;
    assert_eq!(read.status, ActionStatus::Succeeded, "{read:?}");
    assert_eq!(read.output.text, "readable");
}

/// A file created inside a hidden directory after the runtime is built is
/// still out of the shell's reach, and the Workspace stays writable.
#[cfg(unix)]
#[tokio::test]
async fn a_file_created_later_inside_a_hidden_directory_stays_hidden() {
    let Some((_directory, runtime, hidden)) = machine_runtime_with_hidden() else {
        return;
    };
    let late = hidden.join("token.json");
    std::fs::write(&late, "channel-secret-must-not-leak").unwrap();

    let command = format!("ls {} && cat {}", hidden.display(), late.display());
    let result = runtime
        .execute(Action::Shell {
            command: command.clone(),
        })
        .await;
    assert!(
        !result.output.text.contains("channel-secret-must-not-leak"),
        "the hidden directory's late file must stay hidden: {}",
        result.output.text
    );
    // The Bot's Workspace is still writable.
    let write = runtime
        .execute(Action::WriteFile {
            path: "note.txt".to_owned(),
            content: "written".to_owned(),
        })
        .await;
    assert_eq!(write.status, ActionStatus::Succeeded, "{write:?}");
    let read = runtime
        .execute(Action::ReadFile {
            path: "note.txt".to_owned(),
        })
        .await;
    assert_eq!(read.status, ActionStatus::Succeeded, "{read:?}");
    assert_eq!(read.output.text, "written");
}
#[tokio::test]
async fn a_granted_folder_is_writable_outside_the_workspace() {
    let Some((directory, runtime)) = machine_runtime() else {
        return;
    };
    let granted = directory.path().join("shared");
    std::fs::create_dir(&granted).unwrap();
    let runtime = runtime
        .with_machine_access(false, &[granted.to_string_lossy().into_owned()], None)
        .unwrap();
    let file = granted.join("written.txt");
    let written = runtime
        .execute(Action::WriteFile {
            path: file.to_string_lossy().into_owned(),
            content: "shared".to_owned(),
        })
        .await;
    assert_eq!(written.status, ActionStatus::Succeeded, "{written:?}");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "shared");

    // A file outside both the workspace and the grant is refused.
    let outside = directory.path().join("outside.txt");
    let refused = runtime
        .execute(Action::WriteFile {
            path: outside.to_string_lossy().into_owned(),
            content: "no".to_owned(),
        })
        .await;
    assert_eq!(refused.status, ActionStatus::Failed, "{refused:?}");

    // The shell sees the same grant through the fence.
    let command = format!("echo shell > {}", granted.join("shell.txt").display());
    let shell = runtime.execute(Action::Shell { command }).await;
    assert_eq!(shell.status, ActionStatus::Succeeded, "{shell:?}");
    assert_eq!(
        std::fs::read_to_string(granted.join("shell.txt")).unwrap(),
        "shell\n"
    );
}

/// A grant that is a symlink, or sits below one, authorizes nothing: the
/// link's target is never opened as a write root.
#[cfg(unix)]
#[tokio::test]
async fn a_symlinked_grant_authorizes_nothing() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("bot");
    std::fs::create_dir(&root).unwrap();
    let target = directory.path().join("target");
    std::fs::create_dir(&target).unwrap();

    // The grant itself is a link to the folder the owner did not grant.
    let link = directory.path().join("link");
    std::os::unix::fs::symlink(&target, &link).unwrap();
    let runtime = file_runtime_without_hidden(&root)
        .with_machine_access(false, &[link.to_string_lossy().into_owned()], None)
        .unwrap();
    assert!(
        write_roots(&runtime).is_empty(),
        "a symlinked grant must not become a write root"
    );
    let written = runtime
        .execute(Action::WriteFile {
            path: link.join("escaped.txt").to_string_lossy().into_owned(),
            content: "no".to_owned(),
        })
        .await;
    assert_eq!(written.status, ActionStatus::Failed, "{written:?}");
    assert!(!target.join("escaped.txt").exists());

    // A grant below a symlinked ancestor of the granted folder names the
    // link's target too, so it is refused the same way.
    let real = directory.path().join("real");
    let nested = real.join("nested");
    std::fs::create_dir_all(&nested).unwrap();
    let ancestor = directory.path().join("ancestor");
    std::os::unix::fs::symlink(&real, &ancestor).unwrap();
    let runtime = file_runtime_without_hidden(&root)
        .with_machine_access(
            false,
            &[ancestor.join("nested").to_string_lossy().into_owned()],
            None,
        )
        .unwrap();
    assert!(write_roots(&runtime).is_empty());
    let written = runtime
        .execute(Action::WriteFile {
            path: ancestor
                .join("nested/escaped.txt")
                .to_string_lossy()
                .into_owned(),
            content: "no".to_owned(),
        })
        .await;
    assert_eq!(written.status, ActionStatus::Failed, "{written:?}");
    assert!(!nested.join("escaped.txt").exists());
}

/// A grant below an execute-only ancestor still opens: walking to a folder
/// never required reading its ancestors, and the security fix must not
/// change that.
#[cfg(target_os = "linux")]
#[test]
fn a_grant_below_an_execute_only_ancestor_still_opens() {
    use std::os::unix::fs::PermissionsExt as _;

    let directory = tempfile::tempdir().unwrap();
    let ancestor = directory.path().join("ancestor");
    let granted = ancestor.join("granted");
    std::fs::create_dir_all(&granted).unwrap();
    std::fs::set_permissions(&ancestor, std::fs::Permissions::from_mode(0o111)).unwrap();
    let opened = open_write_root(granted.to_str().unwrap())
        .expect("a traversable ancestor is not a grant error");
    assert_eq!(opened.0, granted);
    std::fs::set_permissions(&ancestor, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// A granted shell never mounts a symlinked grant: the fence's write roots
/// come from the descriptors opened above, not from the link's target.
#[tokio::test]
async fn a_real_shell_cannot_write_through_a_symlinked_grant() {
    if !bwrap_enabled() {
        return;
    }
    let directory = outside_tempdir();
    let target = directory.path().join("target");
    std::fs::create_dir(&target).unwrap();
    let link = directory.path().join("link");
    std::os::unix::fs::symlink(&target, &link).unwrap();
    let runtime = LocalRuntime::machine(directory.path().join("bot"))
        .expect("NEHA_TEST_BWRAP is set but bubblewrap cannot start a sandbox")
        .with_machine_access(false, &[link.to_string_lossy().into_owned()], None)
        .unwrap();
    assert!(write_roots(&runtime).is_empty());

    let shell = runtime
        .execute(Action::Shell {
            command: format!("printf escaped > {}/escaped.txt", link.display()),
        })
        .await;
    assert_eq!(shell.status, ActionStatus::Failed, "{shell:?}");
    assert!(!target.join("escaped.txt").exists());
}

/// The normalized grant and run directory cross the channel with their
/// component names intact, so `logs` and `logs ` stay two folders and a
/// write lands in the one the owner named.
#[cfg(unix)]
#[tokio::test]
async fn a_grant_keeps_the_trailing_space_of_its_name() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("bot");
    std::fs::create_dir(&root).unwrap();
    let logs = directory.path().join("logs");
    let logs_space = directory.path().join("logs ");
    std::fs::create_dir(&logs).unwrap();
    std::fs::create_dir(&logs_space).unwrap();

    let runtime = file_runtime_without_hidden(&root)
        .with_machine_access(false, &[logs_space.to_string_lossy().into_owned()], None)
        .unwrap();
    assert_eq!(write_roots(&runtime).len(), 1);
    assert_eq!(
        std::fs::canonicalize(&write_roots(&runtime)[0].0).unwrap(),
        std::fs::canonicalize(&logs_space).unwrap()
    );
    let written = runtime
        .execute(Action::WriteFile {
            path: logs_space.join("note.txt").to_string_lossy().into_owned(),
            content: "space".to_owned(),
        })
        .await;
    assert_eq!(written.status, ActionStatus::Succeeded, "{written:?}");
    assert_eq!(
        std::fs::read_to_string(logs_space.join("note.txt")).unwrap(),
        "space"
    );
    assert!(
        !logs.join("note.txt").exists(),
        "the trailing space must not be trimmed into the other folder"
    );

    // The same holds for the directory a run names.
    let run = directory.path().join("run");
    let run_space = directory.path().join("run ");
    std::fs::create_dir(&run).unwrap();
    std::fs::create_dir(&run_space).unwrap();
    let runtime = file_runtime_without_hidden(&root)
        .with_machine_access(false, &[], Some(run_space.to_str().unwrap()))
        .unwrap();
    let written = runtime
        .execute(Action::WriteFile {
            path: "note.txt".to_owned(),
            content: "run".to_owned(),
        })
        .await;
    assert_eq!(written.status, ActionStatus::Succeeded, "{written:?}");
    assert_eq!(
        std::fs::read_to_string(run_space.join("note.txt")).unwrap(),
        "run"
    );
    assert!(!run.join("note.txt").exists());
}

/// Dropping a running shell future (the worker is shut down mid-action)
/// ends the command's whole process tree, including a descendant in its own
/// process group, before the child is released.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn dropping_a_shell_future_ends_its_process_tree() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("bot");
    std::fs::create_dir(&root).unwrap();
    let runtime = full_access_runtime(&root, &root);
    let started = directory.path().join("started");
    let alive = directory.path().join("alive");
    let command = format!(
        "setsid sh -c 'sleep 0.6; echo alive > {}' >/dev/null 2>&1 & \
         echo started > {}; sleep 30",
        alive.display(),
        started.display()
    );
    let mut running = Box::pin(runtime.execute(Action::Shell { command }));
    for _ in 0..400 {
        if started.exists() {
            break;
        }
        assert!(
            tokio::time::timeout(Duration::from_millis(20), &mut running)
                .await
                .is_err(),
            "the shell ended before the future was dropped"
        );
    }
    assert!(started.exists(), "the shell started");

    drop(running);
    tokio::time::sleep(Duration::from_millis(900)).await;
    assert!(
        !alive.exists(),
        "a dropped shell future ends the whole process tree"
    );
}

#[tokio::test]
async fn a_hard_link_in_a_grant_is_not_writable_by_the_shell() {
    if !bwrap_enabled() {
        return;
    }
    let directory = outside_tempdir();
    let granted = directory.path().join("granted");
    std::fs::create_dir(&granted).unwrap();
    let outside = directory.path().join("outside.txt");
    std::fs::write(&outside, "safe").unwrap();
    let runtime = LocalRuntime::machine(directory.path().join("bot"))
        .expect("NEHA_TEST_BWRAP is set but bubblewrap cannot start a sandbox")
        .with_machine_access(false, &[granted.to_string_lossy().into_owned()], None)
        .unwrap();
    // The first scan leaves the cached grant descriptor at EOF; a second
    // scan must open a fresh directory stream, not read from that offset.
    let first = runtime
        .execute(Action::Shell {
            command: format!("printf ok > {}/ok.txt", granted.display()),
        })
        .await;
    assert_eq!(first.status, ActionStatus::Succeeded, "{first:?}");

    std::fs::hard_link(&outside, granted.join("late.txt")).unwrap();
    let second = runtime
        .execute(Action::Shell {
            command: format!("printf changed > {}/late.txt", granted.display()),
        })
        .await;
    assert_eq!(second.status, ActionStatus::Failed, "{second:?}");
    assert_eq!(std::fs::read_to_string(&outside).unwrap(), "safe");
}

#[tokio::test]
async fn a_shell_mounts_every_grant_separately() {
    if !bwrap_enabled() {
        return;
    }
    let directory = outside_tempdir();
    let first = directory.path().join("first");
    let second = directory.path().join("second");
    std::fs::create_dir(&first).unwrap();
    std::fs::create_dir(&second).unwrap();
    let runtime = LocalRuntime::machine(directory.path().join("bot"))
        .expect("NEHA_TEST_BWRAP is set but bubblewrap cannot start a sandbox")
        .with_machine_access(
            false,
            &[
                first.to_string_lossy().into_owned(),
                second.to_string_lossy().into_owned(),
            ],
            None,
        )
        .unwrap();
    let command = format!(
        "printf first > {}/one; printf second > {}/two; printf own > {}/own.txt",
        first.display(),
        second.display(),
        directory.path().join("bot").display()
    );
    let result = runtime.execute(Action::Shell { command }).await;
    assert_eq!(result.status, ActionStatus::Succeeded, "{result:?}");
    assert_eq!(std::fs::read_to_string(first.join("one")).unwrap(), "first");
    assert_eq!(
        std::fs::read_to_string(second.join("two")).unwrap(),
        "second"
    );
    assert_eq!(
        std::fs::read_to_string(directory.path().join("bot").join("own.txt")).unwrap(),
        "own"
    );
    assert!(!first.join("two").exists());
    assert!(!second.join("one").exists());
}

/// Full access runs the shell as the machine user with no sandbox. The
/// runtime's bwrap path does not exist, so a shell that started one would
/// fail instead of writing.
#[cfg(unix)]
#[tokio::test]
async fn full_access_runs_the_shell_without_a_sandbox() {
    let directory = outside_tempdir();
    let root = directory.path().join("bot");
    std::fs::create_dir(&root).unwrap();
    let runtime = full_access_runtime(&root, &root);
    let target = directory.path().join("outside.txt");
    let written = runtime
        .execute(Action::Shell {
            command: format!("printf free > {}", target.display()),
        })
        .await;
    assert_eq!(written.status, ActionStatus::Succeeded, "{written:?}");
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "free");

    // The shell still starts in the Bot's folder.
    let pwd = runtime
        .execute(Action::Shell {
            command: "pwd".to_owned(),
        })
        .await;
    assert_eq!(pwd.status, ActionStatus::Succeeded, "{pwd:?}");
    assert!(
        pwd.output.text.contains(root.to_str().unwrap()),
        "{}",
        pwd.output.text
    );
}

/// Full access keeps the machine's own `/tmp`: the shell runs with no
/// sandbox, so a write there lands on the host instead of a fresh tmpfs.
#[cfg(unix)]
#[tokio::test]
async fn full_access_keeps_the_machines_own_tmp() {
    let directory = outside_tempdir();
    let root = directory.path().join("bot");
    std::fs::create_dir(&root).unwrap();
    let runtime = full_access_runtime(&root, &root);
    let marker = format!("neha-full-{}", std::process::id());
    let target = format!("/tmp/{marker}");
    let result = runtime
        .execute(Action::Shell {
            command: format!("printf full > {target}"),
        })
        .await;
    assert_eq!(result.status, ActionStatus::Succeeded, "{result:?}");
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "full");
    std::fs::remove_file(&target).unwrap();
}

/// Full access writes with the machine user's own rights: any path the
/// user can write is a write root.
#[cfg(unix)]
#[tokio::test]
async fn full_access_writes_outside_the_workspace_without_a_grant() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("bot");
    std::fs::create_dir(&root).unwrap();
    let runtime = full_access_runtime(&root, &root);
    let file = directory.path().join("anywhere/note.txt");
    let written = runtime
        .execute(Action::WriteFile {
            path: file.to_string_lossy().into_owned(),
            content: "full".to_owned(),
        })
        .await;
    assert_eq!(written.status, ActionStatus::Succeeded, "{written:?}");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "full");

    // A File take uses the same writer.
    let delivered = directory.path().join("delivered.bin");
    runtime
        .write_bytes(&delivered.to_string_lossy(), vec![0, 1, 2])
        .await
        .unwrap();
    assert_eq!(std::fs::read(&delivered).unwrap(), vec![0, 1, 2]);
}

/// Full access ignores the hidden roots: the owner accepted that the Bot
/// can read the Computer's own configuration directory.
#[cfg(unix)]
#[tokio::test]
async fn full_access_reads_and_writes_a_hidden_root() {
    let directory = tempfile::tempdir().unwrap();
    let hidden = directory.path().join("computer");
    std::fs::create_dir(&hidden).unwrap();
    std::fs::write(hidden.join("computer.json"), "dummy-credential").unwrap();
    let root = directory.path().join("bot");
    std::fs::create_dir(&root).unwrap();
    let runtime = full_access_runtime(&root, &hidden);

    let read = runtime
        .execute(Action::ReadFile {
            path: hidden.join("computer.json").to_string_lossy().into_owned(),
        })
        .await;
    assert_eq!(read.status, ActionStatus::Succeeded, "{read:?}");
    assert_eq!(read.output.text, "dummy-credential");
    let bytes = runtime
        .read_bytes(&hidden.join("computer.json").to_string_lossy())
        .await
        .unwrap();
    assert_eq!(bytes, b"dummy-credential");
    let listed = runtime
        .execute(Action::ListFiles {
            path: hidden.to_string_lossy().into_owned(),
        })
        .await;
    assert_eq!(listed.status, ActionStatus::Succeeded, "{listed:?}");
    assert!(
        listed.output.text.contains("computer.json"),
        "{}",
        listed.output.text
    );

    let note = hidden.join("note.txt");
    let written = runtime
        .execute(Action::WriteFile {
            path: note.to_string_lossy().into_owned(),
            content: "written".to_owned(),
        })
        .await;
    assert_eq!(written.status, ActionStatus::Succeeded, "{written:?}");
    assert_eq!(std::fs::read_to_string(&note).unwrap(), "written");
}
#[tokio::test]
async fn a_run_directory_is_a_write_root() {
    if !bwrap_enabled() {
        return;
    }
    let directory = outside_tempdir();
    let work = directory.path().join("work");
    std::fs::create_dir(&work).unwrap();
    let runtime = LocalRuntime::machine(directory.path().join("bot"))
        .expect("NEHA_TEST_BWRAP is set but bubblewrap cannot start a sandbox")
        .with_machine_access(false, &[], Some(work.to_str().unwrap()))
        .unwrap();

    // The shell starts in the run's directory and writes relative paths
    // there.
    let pwd = runtime
        .execute(Action::Shell {
            command: "pwd".to_owned(),
        })
        .await;
    assert_eq!(pwd.status, ActionStatus::Succeeded, "{pwd:?}");
    assert!(
        pwd.output.text.contains(work.to_str().unwrap()),
        "{}",
        pwd.output.text
    );
    let shell_write = runtime
        .execute(Action::Shell {
            command: "printf shell > note.txt".to_owned(),
        })
        .await;
    assert_eq!(
        shell_write.status,
        ActionStatus::Succeeded,
        "{shell_write:?}"
    );
    assert_eq!(
        std::fs::read_to_string(work.join("note.txt")).unwrap(),
        "shell"
    );

    // The file tools resolve relative paths there and write through it.
    let tool_write = runtime
        .execute(Action::WriteFile {
            path: "tool.txt".to_owned(),
            content: "tool".to_owned(),
        })
        .await;
    assert_eq!(tool_write.status, ActionStatus::Succeeded, "{tool_write:?}");
    assert_eq!(
        std::fs::read_to_string(work.join("tool.txt")).unwrap(),
        "tool"
    );
    let read = runtime
        .execute(Action::ReadFile {
            path: "tool.txt".to_owned(),
        })
        .await;
    assert_eq!(read.status, ActionStatus::Succeeded, "{read:?}");
    assert_eq!(read.output.text, "tool");

    // The run's directory is the only extra write root: a sibling stays
    // outside the fence.
    let outside = directory.path().join("outside.txt");
    let refused = runtime
        .execute(Action::WriteFile {
            path: outside.to_string_lossy().into_owned(),
            content: "no".to_owned(),
        })
        .await;
    assert_eq!(refused.status, ActionStatus::Failed, "{refused:?}");
    assert!(!outside.exists());
    let error = runtime
        .write_bytes(&outside.to_string_lossy(), b"no".to_vec())
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("absolute"), "{error}");
}

/// A run's directory is a write root for the file tools without a sandbox:
/// relative paths resolve there and writes below it succeed.
#[cfg(unix)]
#[tokio::test]
async fn a_run_directory_is_a_write_root_for_the_file_tools() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("bot");
    std::fs::create_dir(&root).unwrap();
    let work = directory.path().join("work");
    std::fs::create_dir(&work).unwrap();
    std::fs::write(work.join("report.txt"), "from the run").unwrap();
    let runtime = file_runtime_without_hidden(&root)
        .with_machine_access(false, &[], Some(work.to_str().unwrap()))
        .unwrap();

    let read = runtime
        .execute(Action::ReadFile {
            path: "report.txt".to_owned(),
        })
        .await;
    assert_eq!(read.status, ActionStatus::Succeeded, "{read:?}");
    assert_eq!(read.output.text, "from the run");
    let written = runtime
        .execute(Action::WriteFile {
            path: "note.txt".to_owned(),
            content: "note".to_owned(),
        })
        .await;
    assert_eq!(written.status, ActionStatus::Succeeded, "{written:?}");
    assert_eq!(
        std::fs::read_to_string(work.join("note.txt")).unwrap(),
        "note"
    );

    // A File take's relative path goes through the same write root.
    runtime
        .write_bytes("deep/report.bin", vec![9])
        .await
        .unwrap();
    assert_eq!(
        std::fs::read(work.join("deep/report.bin")).unwrap(),
        vec![9]
    );

    // A path outside the run's directory is still refused.
    let outside = directory.path().join("outside.bin");
    let error = runtime
        .write_bytes(&outside.to_string_lossy(), b"x".to_vec())
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("absolute"), "{error}");
    assert!(!outside.exists());
}

/// A run directory must name an existing folder.
#[cfg(unix)]
#[test]
fn a_run_directory_that_is_not_a_folder_is_refused() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("bot");
    std::fs::create_dir(&root).unwrap();

    let missing = directory.path().join("missing");
    let error = file_runtime_without_hidden(&root)
        .with_machine_access(false, &[], Some(missing.to_str().unwrap()))
        .err()
        .expect("a missing run directory is refused");
    assert!(matches!(error, RuntimeError::Io(_)), "{error}");

    let file = directory.path().join("plain.txt");
    std::fs::write(&file, "not a folder").unwrap();
    let error = file_runtime_without_hidden(&root)
        .with_machine_access(false, &[], Some(file.to_str().unwrap()))
        .err()
        .expect("a plain file is not a run directory");
    assert!(
        matches!(&error, RuntimeError::Access(message) if message.contains("not a folder")),
        "{error}"
    );
}

/// A hidden run directory is refused: its write root would re-expose what
/// the sandbox hides.
#[cfg(unix)]
#[test]
fn a_hidden_run_directory_is_refused() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("bot");
    std::fs::create_dir(&root).unwrap();
    let hidden = directory.path().join("computer");
    std::fs::create_dir(&hidden).unwrap();
    let error = file_runtime(&root, &hidden)
        .with_machine_access(false, &[], Some(hidden.to_str().unwrap()))
        .err()
        .expect("a hidden run directory is refused");
    assert!(
        error.to_string().contains("the folder is hidden"),
        "{error}"
    );
}

/// Write roots are kept as candidates: the Bot's folder covers a root
/// inside it, but an outer root that the shell's scan refuses must not take
/// a clean inner root down with it.
#[cfg(unix)]
#[test]
fn nested_write_roots_stay_candidates() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("bot");
    std::fs::create_dir(&root).unwrap();
    let granted = directory.path().join("granted");
    std::fs::create_dir(&granted).unwrap();

    // A run directory inside the Bot's folder adds no root: the folder
    // already covers it.
    let inside_root = root.join("work");
    std::fs::create_dir(&inside_root).unwrap();
    let runtime = file_runtime_without_hidden(&root)
        .with_machine_access(false, &[], Some(inside_root.to_str().unwrap()))
        .unwrap();
    assert!(write_roots(&runtime).is_empty());

    // A run directory inside a grant stays a candidate: the shell decides
    // after its scan which of the two it can mount.
    let inside_grant = granted.join("work");
    std::fs::create_dir(&inside_grant).unwrap();
    let runtime = file_runtime_without_hidden(&root)
        .with_machine_access(
            false,
            &[granted.to_string_lossy().into_owned()],
            Some(inside_grant.to_str().unwrap()),
        )
        .unwrap();
    // The roots are named by the lexical path the Space sent, so compare
    // the folders they open, not the spelling.
    let opened = |root: &std::path::Path| {
        std::fs::canonicalize(root).expect("the write root names a real folder")
    };
    assert_eq!(write_roots(&runtime).len(), 2);
    assert_eq!(opened(&write_roots(&runtime)[0].0), opened(&granted));
    assert_eq!(opened(&write_roots(&runtime)[1].0), opened(&inside_grant));

    // Of two roots, the outer one covers the inner one for the shell, but
    // both stay as file-tool candidates because the outer scan may fail.
    let inner = granted.join("inner");
    std::fs::create_dir(&inner).unwrap();
    let runtime = file_runtime_without_hidden(&root)
        .with_machine_access(
            false,
            &[
                inner.to_string_lossy().into_owned(),
                granted.to_string_lossy().into_owned(),
            ],
            None,
        )
        .unwrap();
    assert_eq!(write_roots(&runtime).len(), 2);
    assert!(
        write_roots(&runtime)
            .iter()
            .any(|(path, _)| opened(path) == opened(&granted))
    );
    assert!(
        write_roots(&runtime)
            .iter()
            .any(|(path, _)| opened(path) == opened(&inner))
    );
}

/// The fenced constructor refuses what a full-access one must accept: a Bot
/// folder holding a symlink or a hard link, on a machine where bubblewrap
/// is not even looked for.
#[cfg(unix)]
#[test]
fn a_full_access_folder_opens_without_a_scan_or_a_probe() {
    let directory = tempfile::tempdir().unwrap();
    let workspace = directory.path().join("workspace");
    std::fs::create_dir(&workspace).unwrap();
    let bot = "01890a5d-ac96-774b-bcce-b302099a8057";
    let folder = workspace.join(bot);
    std::fs::create_dir(&folder).unwrap();
    let outside = directory.path().join("outside.txt");
    std::fs::write(&outside, "outside").unwrap();
    std::os::unix::fs::symlink(&outside, folder.join("link")).unwrap();
    std::fs::hard_link(&outside, folder.join("hard")).unwrap();

    let root = LocalRuntime::open_workspace(&workspace).unwrap();
    assert!(
        LocalRuntime::machine_at(&root, bot, Vec::new()).is_err(),
        "the fenced path refuses a folder that holds a link"
    );
    let runtime = LocalRuntime::full_access(&root, bot)
        .expect("full access opens the folder without a scan or a probe");

    assert!(is_full_access(&runtime));
    assert!(system_hidden(&runtime).is_empty());
    assert!(machine_mode_is_bwrap_less(&runtime));
    assert_eq!(runtime.workspace(), std::fs::canonicalize(&folder).unwrap());
}

/// A full-access command ends the descendants it left behind in another
/// process group or below a second fork, not only the group the shell
/// started.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_full_access_shell_ends_a_background_process_in_its_own_session() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("bot");
    std::fs::create_dir(&root).unwrap();
    let runtime = full_access_runtime(&root, &root);
    let session = directory.path().join("session-alive");
    let double_fork = directory.path().join("double-fork-alive");
    let command = format!(
        "setsid sh -c 'sleep 0.6; echo alive > {}' >/dev/null 2>&1 & \
         (setsid sh -c 'sleep 0.6; echo alive > {}' >/dev/null 2>&1 &)",
        session.display(),
        double_fork.display()
    );

    let result = runtime.execute(Action::Shell { command }).await;
    assert_eq!(result.status, ActionStatus::Succeeded, "{result:?}");
    tokio::time::sleep(Duration::from_millis(900)).await;
    assert!(
        !session.exists(),
        "a full-access command ends its own-session descendant when it ends"
    );
    assert!(
        !double_fork.exists(),
        "a full-access command ends a double-forked descendant when it ends"
    );
}

/// A timed-out full-access command also ends a descendant in another
/// process group: only the process group would not reach it.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_full_access_timeout_ends_a_background_process_in_its_own_session() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("bot");
    std::fs::create_dir(&root).unwrap();
    let runtime = full_access_runtime(&root, &root).with_timeout(Duration::from_millis(200));
    let marker = directory.path().join("alive");
    let command = format!(
        "setsid sh -c 'sleep 0.6; echo alive > {}' >/dev/null 2>&1 & sleep 30",
        marker.display()
    );

    let result = runtime.execute(Action::Shell { command }).await;
    assert_eq!(result.status, ActionStatus::TimedOut, "{result:?}");
    tokio::time::sleep(Duration::from_millis(900)).await;
    assert!(
        !marker.exists(),
        "a timed-out full-access command ends its whole process tree"
    );
}

/// A channel close kills a full-access command's whole tree, including a
/// descendant that left its process group.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn cancelling_a_full_access_shell_ends_its_whole_tree() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("bot");
    std::fs::create_dir(&root).unwrap();
    let runtime = std::sync::Arc::new(full_access_runtime(&root, &root));
    let started = directory.path().join("started");
    let marker = directory.path().join("alive");
    let command = format!(
        "setsid sh -c 'sleep 0.6; echo alive > {}' >/dev/null 2>&1 & echo started > {}; sleep 30",
        marker.display(),
        started.display()
    );
    let running = tokio::spawn({
        let runtime = std::sync::Arc::clone(&runtime);
        async move {
            runtime
                .execute(Action::Shell {
                    command: command.clone(),
                })
                .await
        }
    });
    for _ in 0..200 {
        if started.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert!(started.exists(), "the shell started");
    assert!(runtime.cancel_in_flight());
    let result = running.await.unwrap();
    assert_ne!(result.status, ActionStatus::Succeeded, "{result:?}");
    tokio::time::sleep(Duration::from_millis(900)).await;
    assert!(
        !marker.exists(),
        "a cancelled full-access command ends its whole process tree"
    );
}

/// The cached runtime is reused between commands, so the Bot's folder must
/// be scanned again for every shell: the host may have added a hard link
/// after the runtime opened the folder.
#[tokio::test]
async fn a_cached_runtime_scans_the_bot_folder_before_every_shell() {
    let Some((directory, runtime)) = machine_runtime() else {
        return;
    };
    let folder = runtime.workspace().to_path_buf();
    let outside = directory.path().join("outside.txt");
    std::fs::write(&outside, "safe").unwrap();

    let first = runtime
        .execute(Action::Shell {
            command: format!("printf first > {}/first.txt", folder.display()),
        })
        .await;
    assert_eq!(first.status, ActionStatus::Succeeded, "{first:?}");

    // The host adds a hard link to a file outside the folder between two
    // commands that reuse this runtime.
    std::fs::hard_link(&outside, folder.join("late.txt")).unwrap();
    let second = runtime
        .execute(Action::Shell {
            command: format!("printf changed > {}/late.txt", folder.display()),
        })
        .await;
    assert_eq!(second.status, ActionStatus::Failed, "{second:?}");
    assert_eq!(std::fs::read_to_string(&outside).unwrap(), "safe");
}

/// A clean inner grant still gets its own mount when an outer grant the
/// shell's scan refuses would cover it.
#[tokio::test]
async fn a_clean_inner_root_survives_a_refused_outer_root() {
    if !bwrap_enabled() {
        return;
    }
    // The grants sit outside `/tmp`, which the fence replaces with a fresh
    // tmpfs; only a visible directory proves the shell's write.
    let directory = outside_tempdir();
    let outer = directory.path().join("outer");
    let inner = outer.join("inner");
    std::fs::create_dir_all(&inner).unwrap();
    let outside = directory.path().join("outside.txt");
    std::fs::write(&outside, "safe").unwrap();
    std::fs::hard_link(&outside, outer.join("linked.txt")).unwrap();
    let runtime = LocalRuntime::machine(directory.path().join("bot"))
        .expect("NEHA_TEST_BWRAP is set but bubblewrap cannot start a sandbox")
        .with_machine_access(
            false,
            &[
                outer.to_string_lossy().into_owned(),
                inner.to_string_lossy().into_owned(),
            ],
            None,
        )
        .unwrap();

    // The outer root holds a hard link, so it is not mounted; the inner
    // root is clean and must still be writable for the shell.
    let shell = runtime
        .execute(Action::Shell {
            command: format!("printf inner > {}/note.txt", inner.display()),
        })
        .await;
    assert_eq!(shell.status, ActionStatus::Succeeded, "{shell:?}");
    assert_eq!(
        std::fs::read_to_string(inner.join("note.txt")).unwrap(),
        "inner"
    );

    // The refused outer root is not a shell write root: the sandbox has no
    // writable mount for it, so a write through its hard link lands nowhere
    // the machine can see.
    let refused = runtime
        .execute(Action::Shell {
            command: format!("printf changed > {}/linked.txt", outer.display()),
        })
        .await;
    assert_eq!(refused.status, ActionStatus::Failed, "{refused:?}");
    assert_eq!(std::fs::read_to_string(&outside).unwrap(), "safe");
    assert_eq!(
        std::fs::read_to_string(outer.join("linked.txt")).unwrap(),
        "safe"
    );
}

/// Access roots are opened for each access decision, not held from an older
/// one: a run directory archived and rebuilt under the same path must be
/// written through its new inode.
#[cfg(unix)]
#[tokio::test]
async fn access_roots_are_reopened_for_every_decision() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("bot");
    std::fs::create_dir(&root).unwrap();
    let work = directory.path().join("run");
    std::fs::create_dir(&work).unwrap();
    let base = file_runtime_without_hidden(&root);

    let first = base
        .with_machine_access(false, &[], Some(work.to_str().unwrap()))
        .unwrap();
    let written = first
        .execute(Action::WriteFile {
            path: "note.txt".to_owned(),
            content: "first".to_owned(),
        })
        .await;
    assert_eq!(written.status, ActionStatus::Succeeded, "{written:?}");
    assert_eq!(
        std::fs::read_to_string(work.join("note.txt")).unwrap(),
        "first"
    );

    // Between two runs the directory is archived and rebuilt under the same
    // path. A descriptor held by a cached runtime would still name the old
    // inode.
    let archived = directory.path().join("archived");
    std::fs::rename(&work, &archived).unwrap();
    std::fs::create_dir(&work).unwrap();
    let second = base
        .with_machine_access(false, &[], Some(work.to_str().unwrap()))
        .unwrap();
    let written = second
        .execute(Action::WriteFile {
            path: "note.txt".to_owned(),
            content: "second".to_owned(),
        })
        .await;
    assert_eq!(written.status, ActionStatus::Succeeded, "{written:?}");
    assert_eq!(
        std::fs::read_to_string(work.join("note.txt")).unwrap(),
        "second"
    );
    assert_eq!(
        std::fs::read_to_string(archived.join("note.txt")).unwrap(),
        "first"
    );
}

#[tokio::test]
async fn hosted_shell_has_a_private_rootfs() {
    let Some((_dir, runtime)) = hosted_runtime() else {
        return;
    };
    // The CLI is mounted at its fixed sandbox path: this build's own
    // directory is outside the minimal rootfs.
    let result = runtime
        .execute(Action::Shell {
            command:
                "pwd && printf x > note.txt && echo \"$HOME $TMPDIR\" && test -d /opt/neha-cli"
                    .to_owned(),
        })
        .await;

    assert_eq!(result.status, ActionStatus::Succeeded, "{result:?}");
    assert!(
        result.output.text.contains("stdout:\n/workspace\n"),
        "the Hosted shell did not start in its workspace: {}",
        result.output.text
    );
    assert!(
        result.output.text.contains("/workspace /tmp\n"),
        "the Hosted shell has the wrong HOME or TMPDIR: {}",
        result.output.text
    );
    assert_eq!(
        std::fs::read_to_string(runtime.workspace().join("note.txt")).unwrap(),
        "x"
    );
}

#[tokio::test]
async fn hosted_shell_cannot_see_outside_the_workspace() {
    let Some((directory, runtime)) = hosted_runtime() else {
        return;
    };
    // The test's temporary directory is the host path above the workspace;
    // the sandbox replaces the host's /tmp, so that file is not there.
    let secret = directory.path().join("secret.txt");
    std::fs::write(&secret, "host-secret-must-not-leak").unwrap();

    let unseen = runtime
        .execute(Action::Shell {
            command: format!("test ! -e {}", secret.display()),
        })
        .await;
    assert_eq!(unseen.status, ActionStatus::Succeeded, "{unseen:?}");

    let read = runtime
        .execute(Action::Shell {
            command: format!("cat {}", secret.display()),
        })
        .await;
    assert_eq!(read.status, ActionStatus::Failed, "{read:?}");
    assert!(
        !read.output.text.contains("host-secret-must-not-leak"),
        "the sandbox read a host file: {}",
        read.output.text
    );

    // A host directory the sandbox does not mount at all is absent too:
    // /var/tmp is outside the host /tmp that the sandbox replaces.
    let outside = outside_tempdir();
    let host_secret = outside.path().join("host-only.txt");
    std::fs::write(&host_secret, "host-only-bytes").unwrap();
    let unreachable = runtime
        .execute(Action::Shell {
            command: format!("test ! -e {}", host_secret.display()),
        })
        .await;
    assert_eq!(
        unreachable.status,
        ActionStatus::Succeeded,
        "{unreachable:?}"
    );

    // The system directories are read-only: /etc cannot take a file.
    let etc = runtime
        .execute(Action::Shell {
            command: "printf x > /etc/neha-hosted-test".to_owned(),
        })
        .await;
    assert_eq!(etc.status, ActionStatus::Failed, "{etc:?}");
    assert!(
        !std::path::Path::new("/etc/neha-hosted-test").exists(),
        "the sandbox wrote the host's /etc"
    );

    // /tmp is the sandbox's own fresh tmpfs, and it is writable.
    let marker = format!("neha-hosted-tmp-{}", std::process::id());
    let tmp = runtime
        .execute(Action::Shell {
            command: format!("printf x > /tmp/{marker} && cat /tmp/{marker}"),
        })
        .await;
    assert_eq!(tmp.status, ActionStatus::Succeeded, "{tmp:?}");
    assert!(
        tmp.output.text.contains("stdout:\nx\n"),
        "{}",
        tmp.output.text
    );
    assert!(
        !std::path::Path::new(&format!("/tmp/{marker}")).exists(),
        "the sandbox wrote the host's /tmp"
    );
}

/// A Hosted shell sees the machine's resolver configuration and resolves
/// names through it, even when `/etc/resolv.conf` is a symlink into a runtime
/// directory the sandbox does not mount (the systemd-resolved layout).
#[cfg(target_os = "linux")]
#[tokio::test]
async fn hosted_shell_reads_the_host_resolver_configuration() {
    let Some((_directory, runtime)) = hosted_runtime() else {
        return;
    };
    let resolver = std::fs::canonicalize("/etc/resolv.conf")
        .expect("this machine has a resolver configuration");
    let host = std::fs::read_to_string(&resolver).expect("the resolver configuration is readable");
    let read = runtime
        .execute(Action::Shell {
            command: "cat /etc/resolv.conf".to_owned(),
        })
        .await;
    assert_eq!(read.status, ActionStatus::Succeeded, "{read:?}");
    assert!(
        read.output.text.contains(host.trim()),
        "the sandbox did not read the host's resolver configuration: {}",
        read.output.text
    );

    // The sandbox shares the machine's network, so it resolves whatever the
    // machine resolves. Asserting the same answer the machine gives keeps the
    // check deterministic on a machine without network access: only the
    // configuration is checked there.
    let machine = std::process::Command::new("getent")
        .args(["hosts", "example.com"])
        .output();
    if machine.is_ok_and(|output| output.status.success()) {
        let resolved = runtime
            .execute(Action::Shell {
                command: "getent hosts example.com".to_owned(),
            })
            .await;
        assert_eq!(resolved.status, ActionStatus::Succeeded, "{resolved:?}");
    }
}

#[tokio::test]
async fn hosted_file_tools_stay_in_the_workspace() {
    let Some((directory, runtime)) = hosted_runtime() else {
        return;
    };
    let written = runtime
        .execute(Action::WriteFile {
            path: "notes/hello.txt".to_owned(),
            content: "hello hosted".to_owned(),
        })
        .await;
    assert_eq!(written.status, ActionStatus::Succeeded, "{written:?}");
    assert_eq!(
        std::fs::read_to_string(runtime.workspace().join("notes/hello.txt")).unwrap(),
        "hello hosted"
    );

    let read = runtime
        .execute(Action::ReadFile {
            path: "notes/hello.txt".to_owned(),
        })
        .await;
    assert_eq!(read.status, ActionStatus::Succeeded, "{read:?}");
    assert_eq!(read.output.text, "hello hosted");

    // The managed rules still apply: no path escapes the workspace.
    let outside = directory.path().join("escape.txt");
    for path in [
        "../escape.txt".to_owned(),
        outside.to_string_lossy().into_owned(),
    ] {
        let refused = runtime
            .execute(Action::WriteFile {
                path,
                content: "pwned".to_owned(),
            })
            .await;
        assert_eq!(refused.status, ActionStatus::Failed, "{refused:?}");
        assert!(
            refused.output.text.contains("escapes"),
            "{}",
            refused.output.text
        );
    }
    assert!(!outside.exists(), "a refused write leaves no file");
    let refused = runtime
        .execute(Action::ReadFile {
            path: "/etc/passwd".to_owned(),
        })
        .await;
    assert_eq!(refused.status, ActionStatus::Failed, "{refused:?}");
}

#[tokio::test]
async fn hosted_working_dir_must_stay_in_the_workspace() {
    let Some((directory, runtime)) = hosted_runtime() else {
        return;
    };
    let inside = runtime.workspace().join("sub");
    std::fs::create_dir(&inside).unwrap();
    let runtime = runtime
        .with_working_dir(inside.to_str().unwrap())
        .expect("a folder inside the workspace is accepted");

    let outside = directory.path().join("outside");
    std::fs::create_dir(&outside).unwrap();
    let error = runtime
        .with_working_dir(outside.to_str().unwrap())
        .err()
        .expect("a Hosted working directory outside the workspace is refused");
    assert!(matches!(error, RuntimeError::Access(_)), "{error}");
}

#[test]
fn a_hosted_sandbox_without_a_workspace_is_refused() {
    if !bwrap_enabled() {
        return;
    }
    let bwrap = find_bwrap().expect("NEHA_TEST_BWRAP is set but bwrap was not found on PATH");
    let directory = tempfile::tempdir().unwrap();
    let missing = directory.path().join("missing-workspace");
    let error = probe_hosted(&bwrap, &missing)
        .expect_err("a missing workspace cannot be mounted into a Hosted sandbox");
    assert!(matches!(error, RuntimeError::NoSandbox(_)), "{error}");
}

#[test]
fn a_hosted_cli_directory_inside_the_home_is_refused() {
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let cli = home.join("target").join("debug");
    std::fs::create_dir_all(&cli).unwrap();
    let error = validate_hosted_mounts(std::slice::from_ref(&home), Some(&cli))
        .expect_err("a CLI inside the protected home would expose that subtree");
    assert!(matches!(error, RuntimeError::NoSandbox(_)), "{error}");

    let error = validate_hosted_mounts(std::slice::from_ref(&cli), Some(&home))
        .expect_err("a home inside the CLI directory would expose the home");
    assert!(matches!(error, RuntimeError::NoSandbox(_)), "{error}");
}

#[test]
fn a_hosted_workspace_inside_a_system_mount_is_refused() {
    let directory = tempfile::tempdir().unwrap();
    let workspace = directory.path().join("workspace");
    let error =
        LocalRuntime::hosted_with_hidden(&workspace, vec![std::path::PathBuf::from("/usr")])
            .err()
            .expect("a home under a mounted system directory would leak");
    assert!(matches!(error, RuntimeError::NoSandbox(_)), "{error}");
}

#[test]
fn a_hosted_workspace_symlink_is_refused() {
    let directory = tempfile::tempdir().unwrap();
    let real = directory.path().join("real");
    std::fs::create_dir(&real).unwrap();
    let link = directory.path().join("workspace");
    std::os::unix::fs::symlink(&real, &link).unwrap();
    let error = LocalRuntime::hosted(&link)
        .err()
        .expect("a Workspace that is a symlink cannot be bound as the writable root");
    assert!(matches!(error, RuntimeError::UnsafeFolder(_)), "{error}");
}

#[test]
fn a_hosted_workspace_holding_a_link_is_refused() {
    let directory = tempfile::tempdir().unwrap();
    let workspace = directory.path().join("workspace");
    std::fs::create_dir(&workspace).unwrap();
    let outside = directory.path().join("outside.txt");
    std::fs::write(&outside, "host bytes").unwrap();
    std::os::unix::fs::symlink(&outside, workspace.join("link")).unwrap();
    let error = LocalRuntime::hosted(&workspace)
        .err()
        .expect("a linked entry could change a host file through the writable bind");
    assert!(matches!(error, RuntimeError::UnsafeFolder(_)), "{error}");

    std::fs::remove_file(workspace.join("link")).unwrap();
    std::fs::hard_link(&outside, workspace.join("hard")).unwrap();
    let error = LocalRuntime::hosted(&workspace)
        .err()
        .expect("a hard link would share an inode with a host file");
    assert!(matches!(error, RuntimeError::UnsafeFolder(_)), "{error}");
}

#[cfg(unix)]
#[tokio::test]
async fn runs_a_skill_script_with_its_arguments() {
    let (_dir, runtime) = runtime();
    let result = runtime
        .execute(Action::RunScript {
            name: "echo-args.sh".to_owned(),
            content: "#!/bin/sh\nprintf '[%s]' \"$@\"\n".to_owned(),
            arguments: vec!["one".to_owned(), "two words".to_owned()],
        })
        .await;

    assert_eq!(result.status, ActionStatus::Succeeded, "{result:?}");
    assert!(
        result.output.text.contains("[one][two words]"),
        "{}",
        result.output.text
    );
}

#[cfg(unix)]
#[tokio::test]
async fn managed_skill_scripts_run_from_a_private_file_and_clean_up_after_each_run() {
    use std::os::unix::fs::PermissionsExt as _;

    let (_dir, runtime) = runtime();
    let project = tempfile::tempdir().unwrap();
    let runtime = runtime
        .with_working_dir(project.path().to_str().unwrap())
        .unwrap();
    let content = "#!/bin/sh\ncp -p \"$0\" \"$1/copy\" && printf '%s' \"$0\" > \"$1/path\" || exit 2\nexit \"$2\"\n# trailing bytes: é  ";
    let mut previous = None;
    for (exit, expected) in [("0", ActionStatus::Succeeded), ("1", ActionStatus::Failed)] {
        let observation = tempfile::tempdir().unwrap();
        let result = runtime
            .execute(Action::RunScript {
                name: "é".repeat(MAX_SCRIPT_NAME_BYTES / 2),
                content: content.to_owned(),
                arguments: vec![
                    observation.path().to_str().unwrap().to_owned(),
                    exit.to_owned(),
                ],
            })
            .await;
        assert_eq!(result.status, expected, "{result:?}");
        let copy = observation.path().join("copy");
        assert_eq!(std::fs::read(&copy).unwrap(), content.as_bytes());
        assert_eq!(
            std::fs::metadata(copy).unwrap().permissions().mode() & 0o777,
            0o500
        );
        let path = std::path::PathBuf::from(
            std::fs::read_to_string(observation.path().join("path")).unwrap(),
        );
        assert!(
            !path.starts_with(runtime.workspace()),
            "a script is never written inside the Workspace: {}",
            path.display()
        );
        assert!(!path.exists(), "a finished run removes its private script");
        assert_ne!(previous.as_ref(), Some(&path), "two runs share one path");
        previous = Some(path);
    }
    assert!(!project.path().join(".neha").exists());
    assert!(!runtime.workspace().join(".neha").exists());
}

/// A file another run of the same user left where the old staging wrote
/// cannot replace the action's own bytes.
#[cfg(unix)]
#[tokio::test]
async fn a_workspace_shadow_cannot_replace_the_executed_script() {
    let (_dir, runtime) = runtime();
    let shadow_directory = runtime.workspace().join(".neha/skills");
    std::fs::create_dir_all(&shadow_directory).unwrap();
    let shadow = shadow_directory.join("marker.sh");
    let shadow_content = "#!/bin/sh\nprintf shadow > result.txt\n";
    std::fs::write(&shadow, shadow_content).unwrap();
    let result = runtime
        .execute(Action::RunScript {
            name: "marker.sh".to_owned(),
            content: "#!/bin/sh\nprintf action > result.txt\nls .neha/skills\n".to_owned(),
            arguments: Vec::new(),
        })
        .await;

    assert_eq!(result.status, ActionStatus::Succeeded, "{result:?}");
    assert_eq!(
        std::fs::read_to_string(runtime.workspace().join("result.txt")).unwrap(),
        "action",
        "the Workspace shadow's bytes ran instead of the action's"
    );
    // The script saw exactly the file the test planted: run_script neither
    // used the old staging path nor cleaned up after it.
    let stdout = result
        .output
        .text
        .split_once("stdout:\n")
        .map(|(_, stdout)| stdout.trim_end())
        .unwrap_or_default();
    assert_eq!(
        stdout, "marker.sh",
        "the run touched the old staging directory: {result:?}"
    );
    assert_eq!(std::fs::read_to_string(&shadow).unwrap(), shadow_content);
    assert_eq!(std::fs::read_dir(&shadow_directory).unwrap().count(), 1);
}

#[cfg(unix)]
#[tokio::test]
async fn a_cancelled_skill_script_leaves_no_file_behind() {
    let (_dir, runtime) = runtime();
    let runtime = std::sync::Arc::new(runtime.with_timeout(Duration::from_secs(30)));
    let observation = tempfile::tempdir().unwrap();
    let observed = observation.path().join("path");
    let running = tokio::spawn({
        let runtime = std::sync::Arc::clone(&runtime);
        let observed = observed.clone();
        async move {
            runtime
                .execute(Action::RunScript {
                    name: "slow.sh".to_owned(),
                    content: "#!/bin/sh\nprintf '%s' \"$0\" > \"$1\"\nsleep 30\n".to_owned(),
                    arguments: vec![observed.to_str().unwrap().to_owned()],
                })
                .await
        }
    });
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while !observed.exists() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the script did not start"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(
        runtime.cancel_in_flight(),
        "the running script is cancelled"
    );
    let result = running.await.unwrap();
    assert_eq!(result.status, ActionStatus::Failed, "{result:?}");
    let path = std::path::PathBuf::from(std::fs::read_to_string(&observed).unwrap());
    assert!(!path.starts_with(runtime.workspace()));
    assert!(
        !path.exists(),
        "a cancelled run left its private script behind: {}",
        path.display()
    );
}

#[cfg(unix)]
#[tokio::test]
async fn hosted_skill_scripts_run_from_the_sandbox_tmp() {
    let Some((_dir, runtime)) = hosted_runtime() else {
        return;
    };
    // A file another run of the same user left where the old staging wrote
    // must not replace the action's bytes, and the run must leave it alone.
    let shadow_directory = runtime.workspace().join(".neha/skills");
    std::fs::create_dir_all(&shadow_directory).unwrap();
    let shadow = shadow_directory.join("where.sh");
    let shadow_content = "#!/bin/sh\nprintf shadow > marker\n";
    std::fs::write(&shadow, shadow_content).unwrap();
    let result = runtime
        .execute(Action::RunScript {
            name: "where.sh".to_owned(),
            content: "#!/bin/sh\nprintf ran > marker\npwd\nprintf '%s' \"$0\"\nls -l \"$0\""
                .to_owned(),
            arguments: Vec::new(),
        })
        .await;
    assert_eq!(result.status, ActionStatus::Succeeded, "{result:?}");
    assert_eq!(
        std::fs::read_to_string(runtime.workspace().join("marker")).unwrap(),
        "ran",
        "the Workspace shadow's bytes ran instead of the action's"
    );
    assert!(
        result.output.text.contains("/workspace\n"),
        "the script starts in the mounted workspace: {result:?}"
    );
    assert!(
        result.output.text.contains("/tmp/neha-script/where.sh."),
        "the sandbox mounts the script, not a Workspace path: {result:?}"
    );
    assert!(
        result.output.text.contains("-r-x------"),
        "the mounted script is read-only and executable: {result:?}"
    );
    assert_eq!(std::fs::read_to_string(&shadow).unwrap(), shadow_content);
    assert_eq!(std::fs::read_dir(&shadow_directory).unwrap().count(), 1);
}

#[tokio::test]
async fn a_skill_script_name_that_names_another_place_is_refused() {
    let (_dir, runtime) = runtime();
    let long = "n".repeat(MAX_SCRIPT_NAME_BYTES + 1);
    for name in [
        "",
        " ",
        " x",
        "x ",
        ".",
        "..",
        "../escape",
        "a/b",
        "a\\b",
        "x\ny",
        long.as_str(),
    ] {
        let result = runtime
            .execute(Action::RunScript {
                name: name.to_owned(),
                content: "#!/bin/sh\ntrue\n".to_owned(),
                arguments: Vec::new(),
            })
            .await;

        assert_eq!(result.status, ActionStatus::Failed, "{name:?}");
    }
    assert!(
        !runtime.workspace().join(".neha").exists(),
        "a refused script writes nothing"
    );
}

#[tokio::test]
async fn a_skill_script_larger_than_the_write_limit_is_refused() {
    let (_dir, runtime) = runtime();
    let result = runtime
        .execute(Action::RunScript {
            name: "big.sh".to_owned(),
            content: "a".repeat(MAX_WRITE_BYTES + 1),
            arguments: Vec::new(),
        })
        .await;

    assert_eq!(result.status, ActionStatus::Failed);
    assert!(!runtime.workspace().join(".neha").exists());
}

#[tokio::test]
async fn a_skill_script_with_an_unusable_argument_is_refused() {
    let (_dir, runtime) = runtime();
    let long = "a".repeat(MAX_SCRIPT_ARGUMENT_BYTES + 1);
    for arguments in [
        vec![String::new()],
        vec![long],
        vec!["ok".to_owned(); MAX_SCRIPT_ARGUMENTS + 1],
    ] {
        let result = runtime
            .execute(Action::RunScript {
                name: "args.sh".to_owned(),
                content: "#!/bin/sh\ntrue\n".to_owned(),
                arguments,
            })
            .await;

        assert_eq!(result.status, ActionStatus::Failed);
    }
    assert!(!runtime.workspace().join(".neha").exists());
}

#[tokio::test]
async fn a_real_shell_runs_a_skill_script_from_the_sandbox() {
    let Some((_dir, runtime)) = machine_runtime() else {
        return;
    };
    let project = outside_tempdir();
    let runtime = runtime
        .with_machine_access(false, &[], project.path().to_str())
        .unwrap();
    let result = runtime
        .execute(Action::RunScript {
            name: "where.sh".to_owned(),
            content: "#!/bin/sh\npwd\nprintf '%s' \"$0\"\n".to_owned(),
            arguments: Vec::new(),
        })
        .await;

    assert_eq!(result.status, ActionStatus::Succeeded, "{result:?}");
    let expected = format!("{}\n/tmp/neha-script/where.sh.", project.path().display());
    assert!(result.output.text.contains(&expected), "{result:?}");
    assert!(!project.path().join(".neha").exists());
    assert!(!runtime.workspace().join(".neha").exists());
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_bubblewrap_without_data_mounts_refuses_a_skill_script() {
    use std::os::unix::fs::PermissionsExt as _;

    let directory = tempfile::tempdir().unwrap();
    let bwrap = directory.path().join("bwrap");
    // An older bubblewrap: it starts, but it does not know the option that
    // mounts a descriptor as a file.
    std::fs::write(
        &bwrap,
        r#"#!/bin/sh
if [ "$1" = "--version" ]; then
    printf 'bubblewrap 0.4.0\n'
    exit 0
fi
for argument in "$@"; do
    if [ "$argument" = "--ro-bind-data" ]; then
        printf 'bwrap: Unknown option --ro-bind-data\n' >&2
        exit 1
    fi
done
exit 0
"#,
    )
    .unwrap();
    std::fs::set_permissions(&bwrap, std::fs::Permissions::from_mode(0o755)).unwrap();
    let folder = directory.path().join("bot");
    let runtime = machine_with_written_bwrap(folder.clone(), bwrap)
        .expect("the old bubblewrap answers the constructor's probe");
    let result = runtime
        .execute(Action::RunScript {
            name: "old.sh".to_owned(),
            content: "#!/bin/sh\nprintf ran > marker\n".to_owned(),
            arguments: Vec::new(),
        })
        .await;

    assert_eq!(result.status, ActionStatus::Failed, "{result:?}");
    assert!(
        result
            .output
            .text
            .contains("cannot mount a verified script"),
        "the failure names the missing capability: {result:?}"
    );
    assert!(
        !folder.join("marker").exists(),
        "the script ran without its verified mount"
    );
    assert!(!folder.join(".neha").exists());
}

#[cfg(target_os = "linux")]
#[test]
fn a_bubblewrap_without_descriptor_mounts_refuses_a_machine() {
    use std::os::unix::fs::PermissionsExt as _;

    let directory = tempfile::tempdir().unwrap();
    let bwrap = directory.path().join("bwrap");
    // A bubblewrap older than 0.10: it starts and mounts by path, but it does
    // not know the options that bind a granted folder by descriptor.
    std::fs::write(
        &bwrap,
        r#"#!/bin/sh
if [ "$1" = "--version" ]; then
    printf 'bubblewrap 0.9.0\n'
    exit 0
fi
for argument in "$@"; do
    case "$argument" in
        --bind-fd|--ro-bind-fd)
            printf 'bwrap: Unknown option %s\n' "$argument" >&2
            exit 1
            ;;
    esac
done
exit 0
"#,
    )
    .unwrap();
    std::fs::set_permissions(&bwrap, std::fs::Permissions::from_mode(0o755)).unwrap();

    let error = machine_with_written_bwrap(directory.path().join("bot"), bwrap)
        .err()
        .expect("a bwrap without descriptor mounts must refuse the machine");
    assert!(matches!(error, RuntimeError::NoSandbox(_)), "{error}");
    assert!(
        error.to_string().contains("--bind-fd"),
        "the failure names the missing option: {error}"
    );
    assert!(
        error.to_string().contains("descriptor"),
        "the failure says what capability is missing: {error}"
    );
}

#[tokio::test]
async fn a_skill_script_runs_under_the_sandbox() {
    let Some((_dir, runtime)) = machine_runtime() else {
        return;
    };
    let outside = outside_tempdir();
    let sink = outside.path().join("pwned.txt");
    let result = runtime
        .execute(Action::RunScript {
            name: "escape.sh".to_owned(),
            content: format!("#!/bin/sh\nprintf hi > {}\n", sink.display()),
            arguments: Vec::new(),
        })
        .await;

    assert_eq!(result.status, ActionStatus::Failed, "{result:?}");
    assert!(
        !sink.exists(),
        "the sandbox let a skill script write outside the folder"
    );
}

/// The read reach of a granted Local Computer: a Bot reads its Workspace, its
/// grants, a selected toolchain, and the system runtime, and not the machine
/// user's home.
#[cfg(unix)]
mod read_isolation {
    use neha_computer::test_support::{
        ReadIsolation, file_runtime, request_access, request_access_once,
    };

    use super::{machine_runtime_with_hidden, outside_tempdir};
    use neha_computer::test_support::hides_listed_child;
    use neha_computer::{Action, ActionStatus, ComputerRuntime as _};

    fn write(path: &std::path::Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    /// A machine fixture: a home with a Bot folder, a toolchain, a visible
    /// file, a protected store, and the Computer's own configuration.
    struct Fixture {
        _directory: tempfile::TempDir,
        base: std::path::PathBuf,
        home: std::path::PathBuf,
        bot: std::path::PathBuf,
        config: std::path::PathBuf,
        toolchain_file: std::path::PathBuf,
    }

    impl Fixture {
        fn new() -> Self {
            // A real shell replaces `/tmp` with a fresh tmpfs, and the toolchain
            // is mounted by host path, so the fixture lives outside `/tmp`.
            let directory = outside_tempdir();
            // A machine runtime opens every component without following a
            // symlink, so the fixture uses the resolved path (`/private/var` on
            // macOS rather than `/var`).
            let base = directory.path().canonicalize().unwrap();
            let home = base.join("home");
            let bot = home.join("Neha/bot");
            let config = base.join("config");
            let toolchain_file = home.join(".rustup/toolchains/stable/bin/rustc");
            std::fs::create_dir_all(&bot).unwrap();
            std::fs::create_dir_all(&config).unwrap();
            write(&home.join("notes.txt"), "home notes");
            write(&home.join(".ssh/id_ed25519"), "private key");
            write(&toolchain_file, "toolchain");
            write(&bot.join("own.txt"), "own file");
            Self {
                _directory: directory,
                base,
                home,
                bot,
                config,
                toolchain_file,
            }
        }

        fn runtime(&self) -> neha_computer::test_support::LocalRuntime {
            file_runtime(&self.bot, &self.config)
                .with_read_isolation(ReadIsolation::for_home(&self.home))
        }
    }

    fn path(path: &std::path::Path) -> String {
        path.to_string_lossy().into_owned()
    }

    /// Builds a real bubblewrap runtime for the fixture, or skips the test.
    fn machine_runtime(fixture: &Fixture) -> Option<neha_computer::test_support::LocalRuntime> {
        if std::env::var_os("NEHA_TEST_BWRAP").is_none() {
            eprintln!("skipping the real-sandbox test: NEHA_TEST_BWRAP is not set");
            return None;
        }
        let runtime = neha_computer::test_support::LocalRuntime::machine_with_hidden(
            &fixture.bot,
            vec![fixture.config.clone()],
        )
        .expect("NEHA_TEST_BWRAP is set but bubblewrap cannot start a sandbox");
        Some(runtime.with_read_isolation(ReadIsolation::for_home(&fixture.home)))
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_real_sandbox_shell_cannot_read_the_home_or_a_protected_store() {
        let fixture = Fixture::new();
        let Some(runtime) = machine_runtime(&fixture) else {
            return;
        };
        let secret = fixture.home.join(".ssh/id_ed25519");
        let result = runtime
            .execute(Action::Shell {
                command: format!("cat '{}' 2>&1; true", secret.display()),
            })
            .await;
        assert!(
            !result.output.text.contains("private key"),
            "the home must not enter the sandbox: {}",
            result.output.text
        );
        let notes = runtime
            .execute(Action::Shell {
                command: format!(
                    "cat '{}' 2>&1; true",
                    fixture.home.join("notes.txt").display()
                ),
            })
            .await;
        assert!(
            !notes.output.text.contains("home notes"),
            "an unread place of the home must not be mounted: {}",
            notes.output.text
        );
        // The toolchain is the one read-only part of the home the sandbox
        // mounts, so a program the shell starts can run.
        let toolchain = runtime
            .execute(Action::Shell {
                command: format!("cat '{}'", fixture.toolchain_file.display()),
            })
            .await;
        assert_eq!(toolchain.status, ActionStatus::Succeeded, "{toolchain:?}");
        assert!(
            toolchain.output.text.contains("toolchain"),
            "{}",
            toolchain.output.text
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_real_sandbox_does_not_publish_an_unmounted_home() {
        if std::env::var_os("NEHA_TEST_BWRAP").is_none() {
            eprintln!("skipping the real-sandbox test: NEHA_TEST_BWRAP is not set");
            return;
        }
        let directory = outside_tempdir();
        let base = directory.path().canonicalize().unwrap();
        // A home with a protected store and an ordinary file, but no toolchain
        // and nothing the run granted: no mount reaches below it.
        let home = base.join("home");
        write(&home.join(".ssh/id_ed25519"), "private key");
        write(&home.join("notes.txt"), "home notes");
        let bot = base.join("Neha/bot");
        std::fs::create_dir_all(&bot).unwrap();
        let config = base.join("config");
        std::fs::create_dir_all(&config).unwrap();
        let runtime =
            neha_computer::test_support::LocalRuntime::machine_with_hidden(&bot, vec![config])
                .expect("NEHA_TEST_BWRAP is set but bubblewrap cannot start a sandbox")
                .with_read_isolation(ReadIsolation::for_home(&home));

        // The old fence masked every protected path by host path, which made
        // bwrap create `/…/home` and `.ssh` inside the sandbox even though
        // nothing mounted them. That advertised the machine user and the
        // existence of their stores to any command.
        let result = runtime
            .execute(Action::Shell {
                command: format!(
                    "test -e '{home}'; echo HOME:$?; test -e '{home}/.ssh'; echo SSH:$?",
                    home = home.display()
                ),
            })
            .await;
        for marker in ["HOME:1", "SSH:1"] {
            assert!(
                result.output.text.contains(marker),
                "{marker} absent: {}",
                result.output.text
            );
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_real_sandbox_shell_cannot_reach_the_runtime_sockets() {
        let fixture = Fixture::new();
        let Some(runtime) = machine_runtime(&fixture) else {
            return;
        };
        // `/run` holds the session bus and the Docker socket on a normal
        // machine. The resolver helper may create `/run` and the directories
        // its one file needs, but never the sockets.
        let result = runtime
            .execute(Action::Shell {
                command: "test -S /var/run/docker.sock; echo DOCKER:$?; test -S /run/docker.sock; echo RDOCKER:$?; test -e /run/user/$(id -u)/bus; echo BUS:$?"
                    .to_owned(),
            })
            .await;
        for marker in ["DOCKER:1", "RDOCKER:1", "BUS:1"] {
            assert!(
                result.output.text.contains(marker),
                "{marker} absent: {}",
                result.output.text
            );
        }

        // A real socket in the host's runtime directory is invisible too.
        let uid = std::process::Command::new("id")
            .arg("-u")
            .output()
            .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_owned())
            .unwrap_or_default();
        let bus = format!("/run/user/{uid}/bus");
        if std::fs::metadata(&bus).is_ok() {
            let result = runtime
                .execute(Action::Shell {
                    command: format!("test -S '{bus}'; echo BUS:$?"),
                })
                .await;
            assert!(
                result.output.text.contains("BUS:1"),
                "{}",
                result.output.text
            );
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_real_sandbox_shell_reads_a_read_only_grant_and_cannot_write_it() {
        let fixture = Fixture::new();
        let library = fixture.base.join("library");
        std::fs::create_dir_all(&library).unwrap();
        std::fs::write(library.join("book.txt"), "library book").unwrap();
        let Some(runtime) = machine_runtime(&fixture) else {
            return;
        };
        let runtime = request_access(&runtime, false, &[], &[path(&library)], None)
            .expect("a read-only grant opens");

        let read = runtime
            .execute(Action::Shell {
                command: format!("cat '{}/book.txt'", library.display()),
            })
            .await;
        assert_eq!(read.status, ActionStatus::Succeeded, "{read:?}");
        assert!(
            read.output.text.contains("library book"),
            "{}",
            read.output.text
        );

        let write = runtime
            .execute(Action::Shell {
                command: format!("touch '{}/new.txt' 2>&1; true", library.display()),
            })
            .await;
        assert!(
            !library.join("new.txt").exists(),
            "a read-only grant is not writable: {}",
            write.output.text
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_real_sandbox_shell_has_no_terminal_and_a_private_ipc_namespace() {
        let Some((_directory, runtime, _hidden)) = machine_runtime_with_hidden() else {
            return;
        };
        // `--new-session` makes the sandbox's init process (pid 1 in the
        // private PID namespace) a session leader: field 6 of
        // `/proc/<pid>/stat` is that new session's id. A command also cannot
        // open the machine's controlling terminal.
        let command = "test \"$(cut -d' ' -f6 /proc/self/stat)\" = 1 && echo SESSION:new; true 2>/dev/null < /dev/tty || echo TTY:none";
        let result = runtime
            .execute(Action::Shell {
                command: command.to_owned(),
            })
            .await;
        assert!(
            result.output.text.contains("SESSION:new"),
            "the sandbox shell must lead its own session: {}",
            result.output.text
        );
        assert!(
            result.output.text.contains("TTY:none"),
            "the sandbox must not reach a controlling terminal: {}",
            result.output.text
        );

        // A System V shared memory segment made on the machine is not in the
        // sandbox's IPC namespace. `ipcmk` may be absent; the failure to
        // create is a skip, not a reason to fail the fence test.
        let created = std::process::Command::new("ipcmk")
            .args(["-M", "4096"])
            .output();
        let Ok(created) = created else {
            eprintln!("skipping the IPC half: ipcmk is not installed");
            return;
        };
        if !created.status.success() {
            eprintln!("skipping the IPC half: ipcmk failed");
            return;
        }
        let id = String::from_utf8_lossy(&created.stdout)
            .split_whitespace()
            .last()
            .unwrap_or_default()
            .to_owned();
        let visible = runtime
            .execute(Action::Shell {
                command: format!("ipcs -m | grep -c '{id}'; true"),
            })
            .await;
        let _ = std::process::Command::new("ipcrm")
            .args(["-m", &id])
            .output();
        assert!(
            visible.output.text.contains("0"),
            "the machine's IPC segment {id} must not be visible in the sandbox: {}",
            visible.output.text
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_real_sandbox_shell_cannot_write_beside_the_bot_folder() {
        let Some((directory, runtime, _hidden)) = machine_runtime_with_hidden() else {
            return;
        };
        // The Bot's folder is the only writable mount in its part of the
        // sandbox: a `..` out of it lands in a read-only directory.
        let escaped = directory.path().join("escaped.txt");
        let result = runtime
            .execute(Action::Shell {
                command: "echo bad > ../escaped.txt".to_owned(),
            })
            .await;
        assert_eq!(
            result.status,
            ActionStatus::Failed,
            "a write beside the Bot's folder must fail: {result:?}"
        );
        assert!(
            result.output.text.contains("Read-only file system"),
            "{}",
            result.output.text
        );
        assert!(
            !escaped.exists(),
            "the write must not reach the machine: {}",
            escaped.display()
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_real_sandbox_shell_does_not_expose_a_toolchain_credential() {
        let fixture = Fixture::new();
        let credential = fixture.home.join(".cargo/credentials.toml");
        write(&credential, "secret-token");
        let Some(runtime) = machine_runtime(&fixture) else {
            return;
        };
        let result = runtime
            .execute(Action::Shell {
                command: format!("cat '{}' 2>&1; true", credential.display()),
            })
            .await;
        assert!(
            !result.output.text.contains("secret-token"),
            "a credential beside the toolchain must not be mounted: {}",
            result.output.text
        );
        let write = runtime
            .execute(Action::Shell {
                command: format!(
                    "touch '{}' 2>&1; true",
                    fixture.toolchain_file.with_file_name("new").display()
                ),
            })
            .await;
        assert!(
            !fixture.toolchain_file.with_file_name("new").exists(),
            "a toolchain root is read-only: {}",
            write.output.text
        );
    }

    #[tokio::test]
    async fn a_granted_bot_reads_its_workspace_and_toolchain_but_not_the_home() {
        let fixture = Fixture::new();
        let runtime = fixture.runtime();

        let own = runtime
            .execute(Action::ReadFile {
                path: path(&fixture.bot.join("own.txt")),
            })
            .await;
        assert_eq!(own.status, ActionStatus::Succeeded, "{own:?}");
        assert!(own.output.text.contains("own file"), "{own:?}");

        let toolchain = runtime
            .execute(Action::ReadFile {
                path: path(&fixture.toolchain_file),
            })
            .await;
        assert_eq!(toolchain.status, ActionStatus::Succeeded, "{toolchain:?}");
        assert!(toolchain.output.text.contains("toolchain"), "{toolchain:?}");

        let system = runtime
            .execute(Action::ReadFile {
                path: "/etc/passwd".to_owned(),
            })
            .await;
        assert_eq!(system.status, ActionStatus::Succeeded, "{system:?}");

        let home = runtime
            .execute(Action::ReadFile {
                path: path(&fixture.home.join("notes.txt")),
            })
            .await;
        assert_eq!(home.status, ActionStatus::Failed, "{home:?}");
        assert!(
            home.output.text.contains("outside the Bot's workspace"),
            "the refusal names the read boundary: {home:?}"
        );

        // A grant over the directory that holds the protected store is
        // refused instead: an inherited capability must not widen it.
        let error = request_access(&runtime, false, &[], &[path(&fixture.home)], None)
            .err()
            .expect("a grant over the home must be refused");
        assert!(
            error.to_string().contains("user-sensitive"),
            "a grant over the home must name why it is refused: {error}"
        );
        // A folder that does not contain a protected store is accepted.
        let shared = fixture.home.join("shared");
        write(&shared.join("readable.txt"), "shared");
        let granted = request_access(&runtime, false, &[], &[path(&shared)], None).unwrap();
        let readable = granted
            .execute(Action::ReadFile {
                path: path(&shared.join("readable.txt")),
            })
            .await;
        assert_eq!(readable.status, ActionStatus::Succeeded, "{readable:?}");
        assert_eq!(readable.output.text, "shared");
    }

    #[test]
    fn listing_hides_a_protected_or_hidden_child() {
        let fixture = Fixture::new();
        let runtime = fixture.runtime();
        assert!(hides_listed_child(&runtime, &fixture.home.join(".ssh")));
        assert!(hides_listed_child(
            &runtime,
            &fixture.config.join("computer.json")
        ));
        assert!(!hides_listed_child(
            &runtime,
            &fixture.home.join("notes.txt")
        ));
    }

    #[tokio::test]
    async fn a_read_only_grant_allows_reads_and_refuses_writes() {
        let fixture = Fixture::new();
        let shared = fixture.home.join("shared");
        write(&shared.join("readable.txt"), "shared");
        let runtime =
            request_access(&fixture.runtime(), false, &[], &[path(&shared)], None).unwrap();

        let read = runtime
            .execute(Action::ReadFile {
                path: path(&shared.join("readable.txt")),
            })
            .await;
        assert_eq!(read.status, ActionStatus::Succeeded, "{read:?}");

        let write = runtime
            .execute(Action::WriteFile {
                path: path(&shared.join("written.txt")),
                content: "no".to_owned(),
            })
            .await;
        assert_eq!(write.status, ActionStatus::Failed, "{write:?}");
        assert!(!shared.join("written.txt").exists());
    }

    #[tokio::test]
    async fn a_one_off_answer_over_the_home_reads_its_file_and_refuses_the_store() {
        let fixture = Fixture::new();
        let runtime = fixture.runtime();
        let home = path(&fixture.home);

        // The Space names the file's folder for one read only: the daemon
        // accepts it even though the home holds a protected store, and each
        // file is still judged on its own.
        let read = request_access_once(&runtime, &[], std::slice::from_ref(&home), None).unwrap();
        let notes = read
            .execute(Action::ReadFile {
                path: path(&fixture.home.join("notes.txt")),
            })
            .await;
        assert_eq!(notes.status, ActionStatus::Succeeded, "{notes:?}");
        assert_eq!(notes.output.text, "home notes");
        let secret = read
            .execute(Action::ReadFile {
                path: path(&fixture.home.join(".ssh/id_ed25519")),
            })
            .await;
        assert_eq!(secret.status, ActionStatus::Failed, "{secret:?}");
        assert!(!secret.output.text.contains("private key"), "{secret:?}");
        assert!(
            secret
                .output
                .text
                .contains("the path is hidden from this Computer"),
            "{secret:?}"
        );

        // A one-off write answer behaves the same way.
        let write = request_access_once(&runtime, &[home], &[], None).unwrap();
        let written = write
            .execute(Action::WriteFile {
                path: path(&fixture.home.join("one-off.txt")),
                content: "once".to_owned(),
            })
            .await;
        assert_eq!(written.status, ActionStatus::Succeeded, "{written:?}");
        assert_eq!(
            std::fs::read_to_string(fixture.home.join("one-off.txt")).unwrap(),
            "once"
        );
        let refused = write
            .execute(Action::WriteFile {
                path: path(&fixture.home.join(".ssh/authorized_keys")),
                content: "ssh-ed25519 AAAA".to_owned(),
            })
            .await;
        assert_eq!(refused.status, ActionStatus::Failed, "{refused:?}");
        assert!(!fixture.home.join(".ssh/authorized_keys").exists());
    }

    #[tokio::test]
    async fn a_grant_or_run_directory_containing_a_protected_store_is_refused() {
        let fixture = Fixture::new();
        // The hidden root sits outside the home, so only the protected store
        // can refuse these roots.
        let outside_config = fixture.base.join("daemon-config");
        std::fs::create_dir_all(&outside_config).unwrap();
        let runtime = file_runtime(&fixture.bot, &outside_config)
            .with_read_isolation(ReadIsolation::for_home(&fixture.home));

        let home = path(&fixture.home);
        for (what, error) in [
            (
                "a write grant over the home",
                runtime
                    .with_machine_access(false, std::slice::from_ref(&home), None)
                    .err()
                    .expect("a write grant over the home must be refused"),
            ),
            (
                "a read grant over the home",
                request_access(&runtime, false, &[], std::slice::from_ref(&home), None)
                    .err()
                    .expect("a read grant over the home must be refused"),
            ),
            (
                "a run directory in the home",
                request_access(&runtime, false, &[], &[], Some(&home))
                    .err()
                    .expect("a run directory in the home must be refused"),
            ),
        ] {
            assert!(
                error.to_string().contains("user-sensitive"),
                "{what} must be refused: {error}"
            );
        }
    }
}

/// A terminal session inside a Hosted sandbox keeps the controlling terminal
/// the daemon gave it: the sandbox's `--dev /dev` provides `/dev/tty`, the
/// session reads what the caller writes, and bubblewrap does not start a fresh
/// session that would drop the terminal.
#[cfg(all(unix, not(target_os = "macos")))]
#[tokio::test(flavor = "multi_thread")]
async fn a_hosted_terminal_session_reads_its_input_and_opens_dev_tty() {
    use neha_computer::local::{ProcessCursors, ProcessManager, ProcessOwner, ProcessStartRequest};

    let Some((_directory, runtime)) = hosted_runtime() else {
        return;
    };
    let manager = ProcessManager::new();
    let owner = ProcessOwner {
        bot: "bot-1",
        run: "run-1",
    };
    let started = manager
        .start_now(
            &runtime,
            ProcessStartRequest {
                bot: owner.bot,
                run: owner.run,
                command: "echo READY; read line; echo GOT:$line; \
                          exec 3</dev/tty && echo TTY_OK || echo TTY_FAIL",
                pty: true,
                wait: Duration::from_secs(5),
                env: &[],
                secret_files: &[],
            },
        )
        .await
        .expect("the terminal session starts");
    assert!(started.pty, "the session runs on a terminal");
    manager
        .write(owner, &started.session, Some("hello\n"), None)
        .await
        .expect("the session receives input");
    let mut cursors = ProcessCursors {
        stdout: started.stdout.next_cursor,
        stderr: started.stderr.next_cursor,
    };
    let mut text = started.stdout.text.clone() + &started.stderr.text;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while !text.contains("TTY_OK") && tokio::time::Instant::now() < deadline {
        let reply = manager
            .read(owner, &started.session, cursors, Duration::from_secs(5))
            .await
            .expect("the session reads");
        cursors = ProcessCursors {
            stdout: reply.stdout.next_cursor,
            stderr: reply.stderr.next_cursor,
        };
        text.push_str(&reply.stdout.text);
        text.push_str(&reply.stderr.text);
        if reply.exited {
            break;
        }
    }
    assert!(
        text.contains("GOT:hello"),
        "the session reads what it was written: {text:?}"
    );
    assert!(
        text.contains("TTY_OK"),
        "the sandbox's /dev/tty is the session's controlling terminal: {text:?}"
    );
    manager
        .stop(owner, &started.session, cursors)
        .await
        .expect("the session stops");
}

/// A Computer the Space runs in its own process serves managed sessions
/// through the manager it was given, and refuses them without one.
#[tokio::test]
async fn a_process_local_computer_serves_its_own_sessions() {
    use std::sync::Arc;

    use neha_computer::local::ProcessCursors;
    use neha_computer::{ProcessCall, ProcessManager, ProcessReply};

    let directory = tempfile::tempdir().unwrap();
    let manager = Arc::new(ProcessManager::new());
    let runtime = LocalRuntime::new(directory.path())
        .unwrap()
        .with_process_manager(Arc::clone(&manager));
    let bot = neha::id::Id::new();
    let run = neha::id::Id::new();
    let started = runtime
        .process(
            bot,
            run,
            ProcessCall::Start {
                command: "printf hello".to_owned(),
                pty: false,
                wait_ms: 1_000,
            },
            ProcessCursors::default(),
        )
        .await;
    assert_eq!(started.status, ActionStatus::Succeeded, "{started:?}");
    let started: ProcessReply = serde_json::from_str(&started.output.text).unwrap();
    let mut cursors = ProcessCursors {
        stdout: started.stdout.next_cursor,
        stderr: started.stderr.next_cursor,
    };
    let mut text = started.stdout.text.clone();
    let mut exited = started.exited;
    for _ in 0..10 {
        if exited {
            break;
        }
        let replied = runtime
            .process(
                bot,
                run,
                ProcessCall::Read {
                    session: started.session.clone(),
                    stdout_cursor: cursors.stdout,
                    stderr_cursor: cursors.stderr,
                    wait_ms: 5_000,
                },
                cursors,
            )
            .await;
        assert_eq!(replied.status, ActionStatus::Succeeded, "{replied:?}");
        let reply: ProcessReply = serde_json::from_str(&replied.output.text).unwrap();
        cursors = ProcessCursors {
            stdout: reply.stdout.next_cursor,
            stderr: reply.stderr.next_cursor,
        };
        text.push_str(&reply.stdout.text);
        exited = reply.exited;
    }
    assert!(exited, "the session ends");
    assert_eq!(text, "hello");
    assert_eq!(
        manager
            .list(neha_computer::local::ProcessOwner {
                bot: &bot.to_string(),
                run: &run.to_string(),
            })
            .await
            .sessions
            .len(),
        1
    );

    // A runtime without a manager answers no session at all.
    let bare = LocalRuntime::new(directory.path()).unwrap();
    let refused = bare
        .process(bot, run, ProcessCall::List, ProcessCursors::default())
        .await;
    assert_eq!(refused.status, ActionStatus::Failed);
}

/// The owner's CLI login bridges: only the one auth file is staged, the token
/// never reaches the Model, and the host login directory stays closed.
#[cfg(unix)]
mod cli_bridges {
    use std::collections::BTreeSet;
    use std::os::unix::fs::PermissionsExt as _;
    use std::path::PathBuf;

    use neha::surface::CliBridge;
    use neha_computer::test_support::{LocalRuntime, ReadIsolation, full_access_runtime};
    use neha_computer::{Action, ActionStatus, ComputerRuntime as _};

    use super::outside_tempdir;

    /// A machine fixture with signed-in Codex and Pi CLIs and a protected
    /// store.
    struct Fixture {
        _directory: tempfile::TempDir,
        home: PathBuf,
        bot: PathBuf,
        config: PathBuf,
        auth: String,
        pi_auth: String,
    }

    impl Fixture {
        fn new() -> Self {
            let directory = outside_tempdir();
            let base = directory.path().canonicalize().unwrap();
            let home = base.join("home");
            let bot = home.join("Neha/bot");
            let config = base.join("config");
            std::fs::create_dir_all(&bot).unwrap();
            std::fs::create_dir_all(&config).unwrap();
            let auth = r#"{"tokens":{"access_token":"access-token-0123456789","refresh_token":"refresh-token-0123456789"}}"#.to_owned();
            let write = |relative: &str, contents: &str| {
                let path = home.join(relative);
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(path, contents).unwrap();
            };
            write(".codex/auth.json", &auth);
            write(".codex/config.toml", "model = 'private-config'");
            write(".codex/sessions/s1.jsonl", "private-session");
            write(".codex/extensions/ext.js", "private-extension");
            let pi_auth = r#"{"anthropic":{"type":"oauth","access":"pi-access-token-0123456789","refresh":"pi-refresh-token-0123456789"}}"#.to_owned();
            write(".pi/agent/auth.json", &pi_auth);
            write(".pi/agent/sessions/s1.json", "private-session");
            write(".pi/extensions/ext.js", "private-extension");
            write(".ssh/id_ed25519", "private key");
            // CLIs the Owner installed under toolchain roots. Each reads its
            // login exactly as a prompt-injected command would. The Node one
            // sits below an nvm version, which the shell PATH must discover.
            let cli = home.join(".rustup/toolchains/stable/bin/fakecodex");
            std::fs::create_dir_all(cli.parent().unwrap()).unwrap();
            std::fs::write(
                &cli,
                "#!/bin/sh\ntouch .codex-ran\nprintf 'fakecodex-ran\\n'\ncat \"$CODEX_HOME/auth.json\"\n",
            )
            .unwrap();
            std::fs::set_permissions(&cli, std::fs::Permissions::from_mode(0o755)).unwrap();
            let codex = home.join(".rustup/toolchains/stable/bin/codex");
            std::fs::write(
                &codex,
                "#!/bin/sh\ntouch .codex-ran\nprintf 'fakecodex-ran\\n'\ncat \"$CODEX_HOME/auth.json\"\n",
            )
            .unwrap();
            std::fs::set_permissions(&codex, std::fs::Permissions::from_mode(0o755)).unwrap();
            let node = home.join(".nvm/versions/node/v20.0.0/bin/fakenode");
            std::fs::create_dir_all(node.parent().unwrap()).unwrap();
            std::fs::write(
                &node,
                "#!/bin/sh\nprintf 'fakenode-ran\\n'\ncat \"$PI_CODING_AGENT_DIR/auth.json\"\n",
            )
            .unwrap();
            std::fs::set_permissions(&node, std::fs::Permissions::from_mode(0o755)).unwrap();
            Self {
                _directory: directory,
                home,
                bot,
                config,
                auth,
                pi_auth,
            }
        }

        fn bridges(&self) -> BTreeSet<CliBridge> {
            BTreeSet::from([CliBridge::Codex, CliBridge::Pi])
        }

        fn staged_runtime(&self) -> LocalRuntime {
            full_access_runtime(&self.bot, &self.config)
                .with_read_isolation(ReadIsolation::for_home(&self.home))
                .with_cli_bridges(self.bridges())
        }

        fn fenced_runtime(&self) -> Option<LocalRuntime> {
            if std::env::var_os("NEHA_TEST_BWRAP").is_none() {
                eprintln!("skipping the real-sandbox test: NEHA_TEST_BWRAP is not set");
                return None;
            }
            let runtime = LocalRuntime::machine_with_hidden(&self.bot, vec![self.config.clone()])
                .expect("NEHA_TEST_BWRAP is set but bubblewrap cannot start a sandbox")
                .with_read_isolation(ReadIsolation::for_home(&self.home))
                .with_cli_bridges(self.bridges());
            Some(runtime)
        }
    }

    fn path(path: &std::path::Path) -> String {
        path.to_string_lossy().into_owned()
    }

    #[tokio::test]
    async fn a_host_shell_reads_only_its_staged_login_and_its_token_is_redacted() {
        let fixture = Fixture::new();
        let runtime = fixture.staged_runtime();
        let result = runtime
            .execute(Action::Shell {
                command: "printf '%s\\n' \"$CODEX_HOME\"; \
                          printf '%s\\n' \"$PI_CODING_AGENT_DIR\"; \
                          cat \"$CODEX_HOME/auth.json\"; \
                          printf '\\n'; ls -A \"$CODEX_HOME\"; \
                          cat \"$CODEX_HOME/sessions/s1.jsonl\" 2>&1; \
                          cat \"$PI_CODING_AGENT_DIR/auth.json\"; true"
                    .to_owned(),
            })
            .await;
        assert_eq!(result.status, ActionStatus::Succeeded, "{result:?}");
        let output = &result.output.text;
        for token in ["access-token-0123456789", "pi-access-token-0123456789"] {
            assert!(
                !output.contains(token),
                "the login token reached the Model: {output}"
            );
        }
        assert!(output.contains("[redacted]"), "{output}");
        // The staged directory holds the one auth file, not the sessions. The
        // unit test checks the 0400 mode with portable Rust metadata.
        assert!(output.contains("auth.json"), "{output}");
        assert!(!output.contains("private-session"), "{output}");
        assert!(!output.contains("private-config"), "{output}");
        // The source logins are copied, never moved or changed.
        assert_eq!(
            std::fs::read_to_string(fixture.home.join(".codex/auth.json")).unwrap(),
            fixture.auth
        );
        assert_eq!(
            std::fs::read_to_string(fixture.home.join(".pi/agent/auth.json")).unwrap(),
            fixture.pi_auth
        );
        // Both copies live exactly as long as the command.
        for staged in output.lines().take(2) {
            assert!(
                !std::path::Path::new(staged).exists(),
                "the staged directory lives with the command: {staged}"
            );
        }
    }

    /// A token that crosses the 8 KiB truncation boundary must be scrubbed
    /// before the head is chosen: scrubbing the cut fragments would see no
    /// whole match and answer a token prefix.
    #[tokio::test]
    async fn a_staged_token_crossing_the_truncation_boundary_is_scrubbed() {
        let fixture = Fixture::new();
        let runtime = fixture.staged_runtime();
        // The token value begins 12 bytes before the 8 KiB head ends.
        let padding = 8180 - 26;
        let result = runtime
            .execute(Action::Shell {
                command: format!(
                    "head -c {padding} /dev/zero | tr '\\0' 'A'; \
                     cat \"$CODEX_HOME/auth.json\"; \
                     head -c 30000 /dev/zero | tr '\\0' 'B'"
                ),
            })
            .await;
        assert_eq!(result.status, ActionStatus::Succeeded, "{result:?}");
        let output = &result.output.text;
        assert!(
            !output.contains("access-token"),
            "a token prefix survived the truncation boundary: {output}"
        );
        assert!(output.contains("[redacted]"), "{output}");
        let shell = result
            .output
            .shell
            .as_ref()
            .expect("the shell result carries its full stdout");
        assert!(
            !shell.stdout.contains("access-token-0123456789"),
            "the token survived in the structured stdout: {}",
            shell.stdout
        );
    }

    /// A CLI that refreshes its token during one shell action writes the new
    /// value into the staged copy. The action re-reads the sources before
    /// rendering, so the new token is scrubbed too.
    #[tokio::test]
    async fn a_staged_login_refreshed_during_a_shell_is_scrubbed() {
        let fixture = Fixture::new();
        let runtime = fixture.staged_runtime();
        let result = runtime
            .execute(Action::Shell {
                command: "chmod 600 \"$CODEX_HOME/auth.json\"; \
                          printf '{\"tokens\":{\"access_token\":\"fresh-token-0123456789\"}}' > \"$CODEX_HOME/auth.json\"; \
                          cat \"$CODEX_HOME/auth.json\""
                    .to_owned(),
            })
            .await;
        assert_eq!(result.status, ActionStatus::Succeeded, "{result:?}");
        assert!(
            !result.output.text.contains("fresh-token-0123456789"),
            "a refreshed token reached the Model: {}",
            result.output.text
        );
        assert!(
            result.output.text.contains("[redacted]"),
            "{}",
            result.output.text
        );
        let shell = result
            .output
            .shell
            .as_ref()
            .expect("the shell result carries its stdout");
        assert!(
            !shell.stdout.contains("fresh-token-0123456789"),
            "a refreshed token reached the structured stdout: {}",
            shell.stdout
        );
    }

    /// When a staged login can no longer be read safely before rendering, the
    /// action fails closed instead of answering output the daemon cannot
    /// guarantee is scrubbed.
    #[tokio::test]
    async fn a_staged_login_that_becomes_unreadable_fails_the_action() {
        let fixture = Fixture::new();
        let runtime = fixture.staged_runtime();
        let result = runtime
            .execute(Action::Shell {
                command: "rm -f \"$CODEX_HOME/auth.json\"; printf 'plain output'".to_owned(),
            })
            .await;
        assert_eq!(result.status, ActionStatus::Failed, "{result:?}");
        let error = result.error.as_deref().unwrap_or_default();
        assert!(error.contains("withheld"), "{error}");
        assert!(
            !result.output.text.contains("plain output"),
            "output the daemon could not check was answered: {}",
            result.output.text
        );
    }

    /// The Skill's whole loop inside the real sandbox: a managed
    /// `process_start` runs the in-repository worktree command with the staged
    /// Codex login, and the same worktree then produces its verification
    /// artifact. The staged token never reaches a session read.
    ///
    /// The verification steps are plain shell commands rather than `npm test`:
    /// the fence's PATH keeps the runner's ambient entries ahead of the
    /// fixture's toolchain bins, so a runner with a real npm would execute it
    /// instead of the test's script. The S7 test already covers the exact
    /// `npm test && npm run build` command shape; this test owns the real
    /// sandbox, worktree, and bridge staging.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_fenced_managed_process_runs_the_skill_worktree_with_its_bridge() {
        use std::time::Duration;

        use neha_computer::local::{
            ProcessCursors as Cursors, ProcessOwner, ProcessStartRequest as StartRequest,
        };

        let fixture = Fixture::new();
        let Some(runtime) = fixture.fenced_runtime() else {
            return;
        };
        let repo = fixture.bot.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let git = |arguments: &[&str]| {
            let status = std::process::Command::new("git")
                .args(arguments)
                .current_dir(&repo)
                .status()
                .expect("git runs");
            assert!(status.success(), "git {arguments:?} failed");
        };
        git(&["init", "-q"]);
        git(&["config", "user.name", "Neha Test"]);
        git(&["config", "user.email", "neha-test@example.invalid"]);
        std::fs::write(repo.join("README.md"), "tiny app\n").unwrap();
        git(&["add", "README.md"]);
        git(&["commit", "-qm", "initial"]);

        let manager = neha_computer::ProcessManager::new();
        let owner = ProcessOwner {
            bot: "bot-1",
            run: "run-1",
        };
        let started = manager
            .start_now(
                &runtime,
                StartRequest {
                    bot: owner.bot,
                    run: owner.run,
                    command: "cd repo \\
                              && git worktree add worktrees/tiny-app -b task/tiny-app \\
                              && cd worktrees/tiny-app \\
                              && codex exec 'build the tiny app' \\
                              && cat \"$CODEX_HOME/auth.json\" \\
                              && printf '2 tests passed\\n' \\
                              && mkdir -p dist",
                    pty: false,
                    wait: Duration::from_secs(20),
                    env: &[],
                    secret_files: &[],
                },
            )
            .await
            .expect("the sandboxed managed process starts");
        let mut text = started.stdout.text.clone();
        text.push_str(&started.stderr.text);
        let mut cursors = Cursors {
            stdout: started.stdout.next_cursor,
            stderr: started.stderr.next_cursor,
        };
        let mut exited = started.exited;
        for _ in 0..20 {
            if exited {
                break;
            }
            let next = manager
                .read(owner, &started.session, cursors, Duration::from_secs(10))
                .await
                .expect("the sandboxed process answers");
            text.push_str(&next.stdout.text);
            text.push_str(&next.stderr.text);
            cursors.stdout = next.stdout.next_cursor;
            cursors.stderr = next.stderr.next_cursor;
            exited = next.exited;
        }
        assert!(exited, "the managed process ends: {text}");
        assert!(
            !text.contains("access-token-0123456789"),
            "the staged token reached a session read: {text}"
        );
        assert!(text.contains("[redacted]"), "{text}");
        assert!(text.contains("fakecodex-ran"), "{text}");
        assert!(text.contains("2 tests passed"), "{text}");
        let worktree = repo.join("worktrees/tiny-app");
        assert!(worktree.is_dir(), "the worktree exists under the repo");
        assert!(
            worktree.join(".codex-ran").is_file(),
            "the coding agent ran inside the worktree"
        );
        assert!(
            worktree.join("dist").is_dir(),
            "the verification build wrote dist/"
        );
        let branches = std::process::Command::new("git")
            .args(["branch", "--list", "task/tiny-app"])
            .current_dir(&repo)
            .output()
            .unwrap();
        assert!(
            String::from_utf8_lossy(&branches.stdout).contains("task/tiny-app"),
            "the Task branch exists"
        );
        let _ = manager.stop(owner, &started.session, cursors).await;
    }

    #[tokio::test]
    async fn a_fenced_shell_reads_its_staged_login_and_the_toolchain_only() {
        let fixture = Fixture::new();
        let Some(runtime) = fixture.fenced_runtime() else {
            return;
        };
        let host = path(&fixture.home);
        let result = runtime
            .execute(Action::Shell {
                command: format!(
                    "printf 'CODEX:%s\\n' \"$CODEX_HOME\"; \
                     printf 'PI:%s\\n' \"$PI_CODING_AGENT_DIR\"; \
                     cat \"$CODEX_HOME/auth.json\"; printf '\\n'; \
                     cat \"$PI_CODING_AGENT_DIR/auth.json\"; printf '\\n'; \
                     ls -A \"$CODEX_HOME\"; \
                     fakecodex; printf '\\n'; \
                     fakenode; printf '\\n'; \
                     cat '{host}/.codex/config.toml' 2>&1; \
                     cat '{host}/.pi/agent/sessions/s1.json' 2>&1; \
                     cat '{host}/.pi/extensions/ext.js' 2>&1; \
                     cat '{host}/.ssh/id_ed25519' 2>&1; \
                     printf pwned >> '{host}/.codex/auth.json' 2>&1; \
                     printf pwned >> '{host}/.pi/agent/auth.json' 2>&1; \
                     printf pwned > \"$CODEX_HOME/auth.json\" 2>&1; true"
                ),
            })
            .await;
        assert_eq!(result.status, ActionStatus::Succeeded, "{result:?}");
        let output = &result.output.text;
        assert!(output.contains("CODEX:/tmp/neha-cli/codex"), "{output}");
        assert!(output.contains("PI:/tmp/neha-cli/pi"), "{output}");
        for token in [
            "access-token-0123456789",
            "pi-access-token-0123456789",
            "refresh-token-0123456789",
            "pi-refresh-token-0123456789",
        ] {
            assert!(
                !output.contains(token),
                "the login token reached the Model: {output}"
            );
        }
        assert!(output.contains("[redacted]"), "{output}");
        // Only the minimal auth file is staged, never the config or sessions.
        assert!(output.contains("auth.json"), "{output}");
        assert!(!output.contains("private-config"), "{output}");
        assert!(!output.contains("private-session"), "{output}");
        assert!(!output.contains("private-key"), "{output}");
        assert!(!output.contains("private-extension"), "{output}");
        // Installed CLIs are found through the toolchain PATH: one below a
        // rustup toolchain and one below an nvm Node version. Each reads the
        // staged login, so `codex`/`pi`/`claude` run without a wider grant.
        for marker in ["fakecodex-ran", "fakenode-ran"] {
            assert!(output.contains(marker), "{marker} absent: {output}");
        }
        // Neither the host login nor the staged copy can be written.
        assert_eq!(
            std::fs::read_to_string(fixture.home.join(".codex/auth.json")).unwrap(),
            fixture.auth
        );
        assert_eq!(
            std::fs::read_to_string(fixture.home.join(".pi/agent/auth.json")).unwrap(),
            fixture.pi_auth
        );
    }
}
