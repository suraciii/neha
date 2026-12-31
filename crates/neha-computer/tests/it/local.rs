//! The in-process runtime's integration tests: real files, real processes, real
//! native shells, and sandboxes where the environment provides them.

use std::time::Duration;

use neha::file::MAX_TRANSFER_BYTES;
use neha_computer::test_support::{
    LocalRuntime, MAX_SCRIPT_ARGUMENT_BYTES, MAX_SCRIPT_ARGUMENTS, MAX_SCRIPT_NAME_BYTES,
    MAX_WRITE_BYTES, RuntimeError, file_runtime, file_runtime_without_hidden, find_bwrap,
    probe_hosted, read_file_bounded, request_access, validate_hosted_mounts,
};
use neha_computer::{Action, ActionStatus, ByteError, ComputerRuntime};

/// Builds a native machine runtime for the file tools without a sandbox.
fn file_machine_runtime(root: &std::path::Path) -> LocalRuntime {
    std::fs::create_dir_all(root).unwrap();
    file_runtime_without_hidden(root)
}

/// A temporary directory outside `/tmp`, which a Hosted sandbox replaces with
/// a fresh tmpfs. A Hosted shell test writes "outside" there.
fn outside_tempdir() -> tempfile::TempDir {
    tempfile::Builder::new()
        .prefix("neha-outside-")
        .tempdir_in("/var/tmp")
        .expect("the Hosted test needs a writable /var/tmp outside /tmp")
}

/// The 12 nested directories a deep-tree test builds.
fn deep_tree(root: &std::path::Path) -> std::path::PathBuf {
    let mut directory = root.to_path_buf();
    for level in 0..12 {
        directory.push(format!("level-{level}"));
    }
    std::fs::create_dir_all(&directory).unwrap();
    directory
}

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
            offset: None,
            limit: None,
        })
        .await;
    let listed = runtime
        .execute(Action::ListFiles {
            path: ".".to_owned(),
        })
        .await;

    assert_eq!(written.status, ActionStatus::Succeeded);
    assert_eq!(
        read.output.text,
        "1: hello neha\n\n(End of file - total 1 lines)"
    );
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
                offset: None,
                limit: None,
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

        // Strict-schema Models/gateways may still supply default line-window
        // arguments when reading an image; ignore them and return the picture.
        let with_window = runtime
            .execute(Action::ReadFile {
                path: name.to_owned(),
                offset: Some(1),
                limit: Some(1),
            })
            .await;
        assert_eq!(
            with_window.status,
            ActionStatus::Succeeded,
            "{with_window:?}"
        );
        assert!(
            runtime.take_picture().is_some(),
            "offset/limit on an image read must still deliver the picture"
        );
    }

    std::fs::write(runtime.workspace().join("note.txt"), "plain text").unwrap();
    let text = runtime
        .execute(Action::ReadFile {
            path: "note.txt".to_owned(),
            offset: None,
            limit: None,
        })
        .await;
    assert_eq!(
        text.output.text,
        "1: plain text\n\n(End of file - total 1 lines)"
    );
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
            offset: None,
            limit: None,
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
            offset: None,
            limit: None,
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
                offset: None,
                limit: None,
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
            offset: None,
            limit: None,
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
async fn appends_to_a_file_and_refuses_symlinks_and_hidden_roots() {
    let (directory, runtime) = runtime();

    let first = runtime
        .execute(Action::AppendFile {
            path: "slides/build.py".to_owned(),
            content: "part-1\n".to_owned(),
        })
        .await;
    assert_eq!(first.status, ActionStatus::Succeeded, "{first:?}");
    let second = runtime
        .execute(Action::AppendFile {
            path: "slides/build.py".to_owned(),
            content: "part-2\n".to_owned(),
        })
        .await;
    assert_eq!(second.status, ActionStatus::Succeeded, "{second:?}");
    assert_eq!(
        std::fs::read_to_string(runtime.workspace().join("slides/build.py")).unwrap(),
        "part-1\npart-2\n"
    );

    #[cfg(unix)]
    {
        let outside = directory.path().join("outside-append.txt");
        std::os::unix::fs::symlink(&outside, runtime.workspace().join("append-escape")).unwrap();
        let dangling = runtime
            .execute(Action::AppendFile {
                path: "append-escape".to_owned(),
                content: "pwned".to_owned(),
            })
            .await;
        assert_eq!(dangling.status, ActionStatus::Failed, "{dangling:?}");
        assert!(dangling.output.text.contains("symlink"), "{dangling:?}");
        assert!(!outside.exists(), "append followed a dangling symlink");

        let root = directory.path().join("bot-machine");
        let hidden = directory.path().join("hidden-secret");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&hidden).unwrap();
        let hidden_file = hidden.join("credential.json");
        let machine = file_runtime(&root, &hidden);
        let denied = machine
            .execute(Action::AppendFile {
                path: hidden_file.to_string_lossy().into_owned(),
                content: "secret".to_owned(),
            })
            .await;
        assert_eq!(denied.status, ActionStatus::Failed, "{denied:?}");
        assert!(
            denied
                .output
                .text
                .contains("the path is hidden from this Computer"),
            "{denied:?}"
        );
        assert!(
            !hidden_file.exists(),
            "append created a file in a hidden root"
        );
    }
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
        ("at-limit.bin", MAX_TRANSFER_BYTES),
        ("over.bin", MAX_TRANSFER_BYTES + 1),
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
        .write_bytes("over.bin", vec![0; MAX_TRANSFER_BYTES as usize + 1])
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("larger than"), "{error}");
    assert_eq!(
        std::fs::metadata(runtime.workspace().join("over.bin"))
            .unwrap()
            .len(),
        MAX_TRANSFER_BYTES + 1,
        "a refused write leaves the file alone"
    );

    let at_limit = vec![0_u8; MAX_TRANSFER_BYTES as usize];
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
    let mut env = crate::test_env::EnvGuard::lock_async().await;
    env.set("NEHA_PROVIDER_KEY", "sk-must-not-leak");
    let result = runtime
        .execute(Action::Shell {
            command: "printenv NEHA_PROVIDER_KEY || true; echo done".to_owned(),
        })
        .await;
    drop(env);

    assert!(!result.output.text.contains("sk-must-not-leak"));
    assert!(result.output.text.contains("done"));
}

#[cfg(unix)]
#[tokio::test]
async fn a_shell_that_exits_does_not_leave_its_background_child_holding_the_pipes() {
    let (_dir, runtime) = runtime();
    let runtime = runtime.with_timeout(Duration::from_secs(5));
    let started = std::time::Instant::now();
    let result = runtime
        .execute(Action::Shell {
            command: "sleep 30 & echo started".to_owned(),
        })
        .await;

    assert_eq!(result.status, ActionStatus::Succeeded);
    assert!(started.elapsed() < Duration::from_secs(10));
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
async fn a_large_file_streams_a_bounded_line_window_with_continuation() {
    let (_dir, runtime) = runtime();
    let path = runtime.workspace().join("large.txt");
    // 1) Giant single-line file (> 8 MiB, no newline) is truncated at 2000 chars without loading whole.
    let mut single_line = "a".repeat(9 * 1024 * 1024);
    single_line.push_str("TAIL");
    std::fs::write(&path, &single_line).unwrap();
    let result = runtime
        .execute(Action::ReadFile {
            path: "large.txt".to_owned(),
            offset: None,
            limit: None,
        })
        .await;
    assert_eq!(result.status, ActionStatus::Succeeded, "{result:?}");
    assert!(result.output.truncated);
    assert!(
        result
            .output
            .text
            .contains("(line truncated to 2000 chars)")
    );
    assert!(
        result
            .output
            .text
            .ends_with("(End of file - total 1 lines)")
    );

    // 2) Multi-line file exceeding the 32 KiB output budget stops at the byte cap and offers offset continuation.
    let multi_path = runtime.workspace().join("many.txt");
    let line = format!("{}\n", "x".repeat(200));
    std::fs::write(&multi_path, line.repeat(500)).unwrap();
    let page1 = runtime
        .execute(Action::ReadFile {
            path: "many.txt".to_owned(),
            offset: None,
            limit: None,
        })
        .await;
    assert_eq!(page1.status, ActionStatus::Succeeded, "{page1:?}");
    assert!(page1.output.truncated);
    assert!(
        page1
            .output
            .text
            .contains("(Output capped. Showing lines 1-"),
        "{}",
        page1.output.text
    );
    assert!(page1.output.text.contains("Use offset="));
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
            offset: None,
            limit: None,
        })
        .await;
    assert_eq!(read.status, ActionStatus::Succeeded, "{read:?}");
    assert_eq!(read.output.text, "1: hi\n\n(End of file - total 1 lines)");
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
async fn a_machine_tool_reads_the_whole_machine() {
    let directory = tempfile::tempdir().unwrap();
    let runtime = file_machine_runtime(&directory.path().join("bot"));
    let outside = directory.path().join("outside.txt");
    std::fs::write(&outside, "readable").unwrap();
    let read = runtime
        .execute(Action::ReadFile {
            path: outside.to_string_lossy().into_owned(),
            offset: None,
            limit: None,
        })
        .await;
    assert_eq!(read.status, ActionStatus::Succeeded, "{read:?}");
    assert_eq!(
        read.output.text,
        "1: readable\n\n(End of file - total 1 lines)"
    );

    let missing = runtime
        .execute(Action::ReadFile {
            path: directory
                .path()
                .join("missing.txt")
                .to_string_lossy()
                .into_owned(),
            offset: None,
            limit: None,
        })
        .await;
    assert_eq!(missing.status, ActionStatus::Failed);
    assert!(
        missing.output.text.contains("cannot read"),
        "{}",
        missing.output.text
    );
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
            offset: None,
            limit: None,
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
            offset: None,
            limit: None,
        })
        .await;
    assert_eq!(read.status, ActionStatus::Succeeded, "{read:?}");
    assert_eq!(
        read.output.text,
        "1: readable\n\n(End of file - total 1 lines)"
    );

    // A symlink in the Bot's folder is caught after the open: the check
    // follows the opened descriptor, not the path the caller typed.
    std::os::unix::fs::symlink(&hidden, root.join("leak")).unwrap();
    let read = runtime
        .execute(Action::ReadFile {
            path: "leak/computer.json".to_owned(),
            offset: None,
            limit: None,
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

    // A missing final component must not turn the hidden refusal into a
    // NotFound before the path through the symlink is resolved.
    let read = runtime
        .execute(Action::ReadFile {
            path: "leak/missing.db".to_owned(),
            offset: None,
            limit: None,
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

#[test]
fn a_hidden_root_inside_the_bot_folder_is_refused() {
    let directory = tempfile::tempdir().unwrap();
    let bot = directory.path().join("bot");
    let hidden = bot.join("config");
    std::fs::create_dir_all(&hidden).unwrap();

    let error = LocalRuntime::machine_with_hidden(&bot, vec![hidden])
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

    let error = LocalRuntime::machine_with_hidden(&bot, vec![hidden])
        .err()
        .expect("a Bot folder inside the configuration directory is refused");
    assert!(error.to_string().contains("hidden directory"), "{error}");
}

#[tokio::test]
async fn a_workspace_root_descriptor_opens_one_bot_folder() {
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
async fn a_desktop_session_ticket_in_the_configuration_directory_is_hidden() {
    // The Desktop session ticket lives beside local-computer.ticket in the
    // configuration directory the Computer hides from every Bot file tool.
    let directory = tempfile::tempdir().unwrap();
    let config = directory.path().join("config").join("neha");
    let ticket = config
        .join("spaces")
        .join("0123456789abcdef")
        .join("desktop-session.ticket");
    std::fs::create_dir_all(ticket.parent().unwrap()).unwrap();
    std::fs::write(
        &ticket,
        r#"{"ticket":"desktop-secret-must-not-leak","url":"http://neha.localhost"}"#,
    )
    .unwrap();
    let root = directory.path().join("bot");
    std::fs::create_dir(&root).unwrap();
    let runtime = file_runtime(&root, &config);

    let read = runtime
        .execute(Action::ReadFile {
            path: ticket.to_string_lossy().into_owned(),
            offset: None,
            limit: None,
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
    assert!(!read.output.text.contains("desktop-secret-must-not-leak"));
    let error = runtime
        .read_bytes(&ticket.to_string_lossy())
        .await
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("the path is hidden from this Computer"),
        "{error}"
    );
    let listed = runtime
        .execute(Action::ListFiles {
            path: ticket.parent().unwrap().to_string_lossy().into_owned(),
        })
        .await;
    assert_eq!(listed.status, ActionStatus::Failed, "{listed:?}");
    assert!(!listed.output.text.contains("desktop-session.ticket"));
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
            offset: None,
            limit: None,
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
            offset: None,
            limit: None,
        })
        .await;
    assert_eq!(result.status, ActionStatus::Succeeded, "{result:?}");
    assert_eq!(
        result.output.text,
        "1: readable through a link\n\n(End of file - total 1 lines)"
    );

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
            offset: None,
            limit: None,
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

#[test]
fn a_byte_read_stops_a_file_that_grows_past_the_limit() {
    use std::io::Read as _;

    // A file that reported a small length and then grew: the reader keeps
    // producing bytes past the limit.
    let growing = std::io::repeat(0u8).take(MAX_TRANSFER_BYTES + 1);
    let error = read_file_bounded(growing, MAX_TRANSFER_BYTES, "growing.bin").unwrap_err();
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
            let Ok(mut file) = std::fs::OpenOptions::new().append(true).open(&path) else {
                return;
            };
            let chunk = vec![b'x'; 256 * 1024];
            let mut written = 0u64;
            while !stop.load(Ordering::Relaxed) && written <= MAX_TRANSFER_BYTES + 2 * 1024 * 1024 {
                if file.write_all(&chunk).is_err() {
                    break;
                }
                written += chunk.len() as u64;
            }
        })
    };
    let mut refused = false;
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while std::time::Instant::now() < deadline {
        match runtime.read_bytes("growing.bin").await {
            Ok(bytes) => {
                assert!(
                    bytes.len() as u64 <= MAX_TRANSFER_BYTES,
                    "a byte read returned more than one transfer"
                );
            }
            Err(error) => {
                assert!(error.to_string().contains("larger than"), "{error}");
                refused = true;
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    stop.store(true, Ordering::Relaxed);
    writer.join().unwrap();
    if !refused {
        let error = runtime
            .read_bytes("growing.bin")
            .await
            .expect_err("a file that grew past the limit is refused");
        assert!(error.to_string().contains("larger than"), "{error}");
    }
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
            offset: None,
            limit: None,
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
            offset: None,
            limit: None,
        })
        .await;
    assert_eq!(read.status, ActionStatus::Succeeded, "{read:?}");
    assert_eq!(
        read.output.text,
        "1: readable\n\n(End of file - total 1 lines)"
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
            offset: None,
            limit: None,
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
            offset: None,
            limit: None,
        })
        .await;
    assert_eq!(read.status, ActionStatus::Succeeded, "{read:?}");
    assert_eq!(
        read.output.text,
        "1: readable\n\n(End of file - total 1 lines)"
    );
}

/// A Workspace nested under NEHA_HOME opens and uses its Bot's folder, while
/// the rest of NEHA_HOME stays denied for both file tools and working
/// directories. A Workspace outside NEHA_HOME is unaffected.
#[cfg(unix)]
#[tokio::test]
async fn a_workspace_under_neha_home_denies_everything_outside_its_bot_folder() {
    let directory = tempfile::tempdir().unwrap();
    let neha_home = directory.path().join("neha-home");
    let root = neha_home
        .join("computer-workspaces")
        .join("space")
        .join("bot");
    std::fs::create_dir_all(&root).unwrap();
    let outside_file = neha_home.join("credential.json");
    std::fs::write(&outside_file, "session-secret-must-not-leak").unwrap();
    let outside_dir = neha_home.join("space-data");
    std::fs::create_dir_all(&outside_dir).unwrap();
    // The daemon resolves NEHA_HOME before building its runtimes; the runtime
    // resolves its Bot folder. A symlinked spelling must still compare equal.
    let link = directory.path().join("neha-home-link");
    std::os::unix::fs::symlink(&neha_home, &link).unwrap();
    let denied = std::fs::canonicalize(&neha_home).unwrap();
    let runtime =
        file_runtime_without_hidden(&link.join("computer-workspaces").join("space").join("bot"))
            .with_denied(vec![denied]);

    // The Bot's own folder is usable.
    let write = runtime
        .execute(Action::WriteFile {
            path: "notes.txt".to_owned(),
            content: "ok".to_owned(),
        })
        .await;
    assert_eq!(write.status, ActionStatus::Succeeded, "{write:?}");
    let read = runtime
        .execute(Action::ReadFile {
            path: "notes.txt".to_owned(),
            offset: None,
            limit: None,
        })
        .await;
    assert_eq!(read.status, ActionStatus::Succeeded, "{read:?}");
    assert_eq!(read.output.text, "1: ok\n\n(End of file - total 1 lines)");

    // Everything else under NEHA_HOME is refused by reads and writes.
    let read = runtime
        .execute(Action::ReadFile {
            path: outside_file.to_string_lossy().into_owned(),
            offset: None,
            limit: None,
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
    let target = outside_dir.join("new.txt");
    let write = runtime
        .execute(Action::WriteFile {
            path: target.to_string_lossy().into_owned(),
            content: "no".to_owned(),
        })
        .await;
    assert_eq!(write.status, ActionStatus::Failed, "{write:?}");
    assert!(!target.exists(), "the denied write must not create a file");

    // A working directory under NEHA_HOME outside the Bot's folder is refused;
    // the Bot's folder itself is a valid run directory.
    let error = match request_access(
        &runtime,
        false,
        &[],
        &[],
        Some(&outside_dir.to_string_lossy()),
    ) {
        Ok(_) => panic!("a working directory under NEHA_HOME outside the Bot folder is refused"),
        Err(error) => error.to_string(),
    };
    assert!(error.contains("hidden or protected"), "{error}");
    request_access(&runtime, false, &[], &[], Some(&root.to_string_lossy())).unwrap();

    // A Workspace outside NEHA_HOME keeps its normal file access.
    let other_root = directory.path().join("elsewhere").join("bot");
    std::fs::create_dir_all(&other_root).unwrap();
    let other = file_runtime_without_hidden(&other_root).with_denied(vec![neha_home.clone()]);
    let write = other
        .execute(Action::WriteFile {
            path: "local.txt".to_owned(),
            content: "local".to_owned(),
        })
        .await;
    assert_eq!(write.status, ActionStatus::Succeeded, "{write:?}");
    let read = other
        .execute(Action::ReadFile {
            path: "local.txt".to_owned(),
            offset: None,
            limit: None,
        })
        .await;
    assert_eq!(read.status, ActionStatus::Succeeded, "{read:?}");
    assert_eq!(
        read.output.text,
        "1: local\n\n(End of file - total 1 lines)"
    );
    let visible = directory.path().join("visible.txt");
    std::fs::write(&visible, "visible").unwrap();
    let read = other
        .execute(Action::ReadFile {
            path: visible.to_string_lossy().into_owned(),
            offset: None,
            limit: None,
        })
        .await;
    assert_eq!(read.status, ActionStatus::Succeeded, "{read:?}");
    assert_eq!(
        read.output.text,
        "1: visible\n\n(End of file - total 1 lines)"
    );
    // NEHA_HOME stays denied even when the Workspace is not under it.
    let read = other
        .execute(Action::ReadFile {
            path: outside_file.to_string_lossy().into_owned(),
            offset: None,
            limit: None,
        })
        .await;
    assert_eq!(read.status, ActionStatus::Failed, "{read:?}");
    assert!(!read.output.text.contains("session-secret-must-not-leak"));
}

/// A Workspace that is itself a denied root gains no exemption: the Bot
/// folder carve-out only applies when the folder sits strictly below the denied
/// root, never when the folder is the denied root.
#[cfg(unix)]
#[tokio::test]
async fn a_workspace_that_is_the_denied_root_stays_denied() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("neha-home");
    std::fs::create_dir(&root).unwrap();
    let root = std::fs::canonicalize(&root).unwrap();
    std::fs::write(root.join("credential.json"), "session-secret").unwrap();
    let runtime = file_runtime_without_hidden(&root).with_denied(vec![root.clone()]);

    let write = runtime
        .execute(Action::WriteFile {
            path: "notes.txt".to_owned(),
            content: "no".to_owned(),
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
    assert!(!root.join("notes.txt").exists());

    let read = runtime
        .execute(Action::ReadFile {
            path: "credential.json".to_owned(),
            offset: None,
            limit: None,
        })
        .await;
    assert_eq!(read.status, ActionStatus::Failed, "{read:?}");
    assert!(!read.output.text.contains("session-secret"));
}

/// A file created inside the Computer's configuration after the runtime is
/// built is still refused by the file tools, and the Bot's folder stays
/// writable.
#[cfg(unix)]
#[tokio::test]
async fn a_file_created_later_inside_a_hidden_directory_stays_hidden() {
    let directory = tempfile::tempdir().unwrap();
    let hidden = directory.path().join("config");
    let root = directory.path().join("bot");
    std::fs::create_dir(&hidden).unwrap();
    std::fs::create_dir(&root).unwrap();
    let runtime = file_runtime(&root, &hidden);
    let late = hidden.join("token.json");
    std::fs::write(&late, "channel-secret-must-not-leak").unwrap();

    let read = runtime
        .execute(Action::ReadFile {
            path: late.to_string_lossy().into_owned(),
            offset: None,
            limit: None,
        })
        .await;
    assert_eq!(read.status, ActionStatus::Failed, "{read:?}");
    assert!(
        !read.output.text.contains("channel-secret-must-not-leak"),
        "the hidden directory's late file must stay hidden: {}",
        read.output.text
    );
    // The Bot's folder is still writable.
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
            offset: None,
            limit: None,
        })
        .await;
    assert_eq!(read.status, ActionStatus::Succeeded, "{read:?}");
    assert_eq!(
        read.output.text,
        "1: written\n\n(End of file - total 1 lines)"
    );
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
    let runtime = file_runtime_without_hidden(&root);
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

/// A full-access command ends the descendants it left behind in another
/// process group or below a second fork, not only the group the shell
/// started.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_full_access_shell_ends_a_background_process_in_its_own_session() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("bot");
    std::fs::create_dir(&root).unwrap();
    let runtime = file_runtime_without_hidden(&root);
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
    assert!(
        result.output.text.contains("[neha] terminated ")
            && result
                .output
                .text
                .contains("background process(es) left behind on exit")
            && result
                .output
                .text
                .contains("process_start(background: true)"),
        "killing leftover background children must surface an explicit notice: {}",
        result.output.text
    );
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
    let runtime = file_runtime_without_hidden(&root).with_timeout(Duration::from_millis(200));
    let marker = directory.path().join("alive");
    let command = format!(
        "setsid sh -c 'sleep 0.6; echo alive > {}' >/dev/null 2>&1 & sleep 30",
        marker.display()
    );

    let result = runtime.execute(Action::Shell { command }).await;
    assert_eq!(result.status, ActionStatus::TimedOut, "{result:?}");
    assert!(
        !result.output.text.contains("[neha] terminated "),
        "a timed-out shell already explains the timeout: {}",
        result.output.text
    );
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
    let runtime = std::sync::Arc::new(file_runtime_without_hidden(&root));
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
    assert!(
        !result.output.text.contains("[neha] terminated "),
        "a cancelled shell must not emit an orphan-exit notice: {}",
        result.output.text
    );
    tokio::time::sleep(Duration::from_millis(900)).await;
    assert!(
        !marker.exists(),
        "a cancelled full-access command ends its whole process tree"
    );
}

/// Clean shell exits stay quiet, while a non-wrapper Managed shell (and native
/// wrapper on Linux) surfaces an explicit notice when leftover background
/// children are killed on normal exit.
#[cfg(unix)]
#[tokio::test]
async fn shell_cleanup_notice_fires_only_when_leftover_children_are_reaped() {
    let (_directory, managed) = runtime();
    for command in ["echo ok", "yes | head -n 1"] {
        let clean = managed
            .execute(Action::Shell {
                command: command.to_owned(),
            })
            .await;
        assert_eq!(clean.status, ActionStatus::Succeeded, "{clean:?}");
        assert!(
            !clean.output.text.contains("[neha] terminated "),
            "clean exit `{command}` must not emit a cleanup notice: {}",
            clean.output.text
        );
    }

    let managed_orphan = managed
        .execute(Action::Shell {
            command: "sleep 30 >/dev/null 2>&1 & echo launched".to_owned(),
        })
        .await;
    assert_eq!(
        managed_orphan.status,
        ActionStatus::Succeeded,
        "{managed_orphan:?}"
    );
    assert!(
        managed_orphan.output.text.contains("launched"),
        "{}",
        managed_orphan.output.text
    );
    assert!(
        managed_orphan
            .output
            .text
            .contains("[neha] terminated background process(es) left behind on exit"),
        "non-wrapper Unix shell must report reaped process-group children: {}",
        managed_orphan.output.text
    );

    #[cfg(target_os = "linux")]
    {
        let native_dir = tempfile::tempdir().unwrap();
        let native_root = native_dir.path().join("bot");
        std::fs::create_dir(&native_root).unwrap();
        let native = file_runtime_without_hidden(&native_root);

        for command in ["echo ok", "yes | head -n 1"] {
            let clean = native
                .execute(Action::Shell {
                    command: command.to_owned(),
                })
                .await;
            assert_eq!(clean.status, ActionStatus::Succeeded, "{clean:?}");
            assert!(
                !clean.output.text.contains("[neha] terminated "),
                "clean native exit `{command}` must not emit a cleanup notice: {}",
                clean.output.text
            );
        }

        let native_orphan = native
            .execute(Action::Shell {
                command: "sleep 30 >/dev/null 2>&1 & echo launched".to_owned(),
            })
            .await;
        assert_eq!(
            native_orphan.status,
            ActionStatus::Succeeded,
            "{native_orphan:?}"
        );
        assert!(
            native_orphan.output.text.contains("launched"),
            "{}",
            native_orphan.output.text
        );
        assert!(
            native_orphan
                .output
                .text
                .contains("[neha] terminated 1 background process(es) left behind on exit"),
            "native wrapper must count and report the single orphan on stderr: {}",
            native_orphan.output.text
        );
        assert_eq!(
            native_orphan
                .output
                .text
                .matches("[neha] terminated ")
                .count(),
            1,
            "native wrapper and kill_group must never emit duplicate notices: {}",
            native_orphan.output.text
        );

        let nonzero = native
            .execute(Action::Shell {
                command: "sleep 30 >/dev/null 2>&1 & echo ok; exit 7".to_owned(),
            })
            .await;
        assert_eq!(nonzero.status, ActionStatus::Failed, "{nonzero:?}");
        let shell = nonzero
            .output
            .shell
            .as_ref()
            .expect("shell metadata present");
        assert_eq!(shell.exit_code, Some(7), "{nonzero:?}");
        assert_eq!(
            shell.stdout, "ok\n",
            "orphan cleanup notice must stay on stderr without polluting stdout"
        );
        assert!(
            nonzero
                .output
                .text
                .contains("[neha] terminated 1 background process(es) left behind on exit"),
            "non-zero exit must still report the reaped orphan: {}",
            nonzero.output.text
        );
    }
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
    assert!(
        matches!(&error, RuntimeError::Access(message) if message.contains("not a folder")),
        "{error}"
    );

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
            offset: None,
            limit: None,
        })
        .await;
    assert_eq!(read.status, ActionStatus::Succeeded, "{read:?}");
    assert_eq!(
        read.output.text,
        "1: hello hosted\n\n(End of file - total 1 lines)"
    );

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
            offset: None,
            limit: None,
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
                    content: "#!/bin/sh\nprintf '%s' \"$0\" > \"$1.tmp\" && mv \"$1.tmp\" \"$1\"\nsleep 30\n"
                        .to_owned(),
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
            content: "#!/bin/sh\nprintf ran > marker\npwd\nprintf '%s\\n' \"$0\"\nls -l \"$0\""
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
    let mounted = result
        .output
        .text
        .lines()
        .find(|line| line.contains("/tmp/neha-script/"))
        .expect("the sandbox mounts the script by path");
    assert!(
        mounted.contains("/tmp/neha-script/where."),
        "the sandbox mounts the script, not a Workspace path: {result:?}"
    );
    assert!(
        mounted.trim_end().ends_with(".sh"),
        "the private copy keeps the script's extension last: {result:?}"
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
                cwd: None,
                pty: true,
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
        .expect("the terminal session starts");
    assert!(started.pty, "the session runs on a terminal");
    manager
        .write(owner, &started.session, Some("hello\n"), None, None)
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
            .read(
                owner,
                &started.session,
                cursors,
                Duration::from_secs(5),
                false,
                neha_computer::channel::ProcessReadView::Stream,
                None,
            )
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
                cwd: None,
                pty: false,
                wait_ms: 1_000,
                background: false,
                label: None,
                notify_on_exit: false,
                watch_idle_secs: None,
                watch_max_secs: None,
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
                    stdout_cursor: Some(cursors.stdout),
                    stderr_cursor: Some(cursors.stderr),
                    wait_ms: 5_000,
                    wait_for_exit: false,
                    view: neha_computer::channel::ProcessReadView::Stream,
                    watch_idle_secs: None,
                    watch_max_secs: None,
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

#[cfg(unix)]
#[tokio::test]
async fn a_local_shell_runs_in_a_deep_tree_with_a_symlink_and_a_toolchain() {
    let directory = tempfile::tempdir().unwrap();
    let bot = directory.path().join("bot");
    std::fs::create_dir(&bot).unwrap();
    let deep = deep_tree(&bot);
    // A `.rustup`-shaped install tree and a symlinked repository both live in
    // the nested folder: a Local shell reaches them like the machine user does.
    let toolchain = deep.join(".rustup/toolchains/stable-x86_64-unknown-linux-gnu/bin");
    std::fs::create_dir_all(&toolchain).unwrap();
    std::fs::write(toolchain.join("cargo"), "#!/bin/sh\necho rustup-cargo\n").unwrap();
    let outside = directory.path().join("real-repo");
    std::fs::create_dir(&outside).unwrap();
    std::fs::write(outside.join("marker.txt"), "from the linked repo").unwrap();
    std::os::unix::fs::symlink(&outside, deep.join("repo")).unwrap();
    let packaged = deep.join("node_modules/example");
    std::fs::create_dir_all(&packaged).unwrap();
    std::fs::write(packaged.join("index.js"), "module.exports = 1;\n").unwrap();

    let runtime = LocalRuntime::machine(&bot).unwrap();
    let deep_text = deep.to_string_lossy().into_owned();
    let command = "pwd && git --version && cargo --version && cat repo/marker.txt \
                   && ls -d .rustup/toolchains/stable-x86_64-unknown-linux-gnu/bin \
                   && cat node_modules/example/index.js"
        .to_owned();
    let result = runtime
        .with_machine_access(false, &[], Some(&deep_text))
        .unwrap()
        .execute(Action::Shell { command })
        .await;

    assert_eq!(result.status, ActionStatus::Succeeded, "{result:?}");
    let text = &result.output.text;
    assert!(
        text.contains(&deep_text),
        "the shell did not start at depth: {text}"
    );
    assert!(text.contains("git version"), "git did not run: {text}");
    assert!(text.contains("cargo "), "cargo did not run: {text}");
    assert!(
        text.contains("from the linked repo"),
        "the symlinked repository was not readable: {text}"
    );
    assert!(
        text.contains("module.exports = 1;"),
        "node_modules was not readable: {text}"
    );
    assert!(
        !text.to_lowercase().contains("symlink") && !text.to_lowercase().contains("too deep"),
        "a native shell reported a fence refusal: {text}"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn a_local_file_tool_reads_and_writes_through_a_symlink_at_depth_twelve() {
    let directory = tempfile::tempdir().unwrap();
    let bot = directory.path().join("bot");
    std::fs::create_dir(&bot).unwrap();
    let deep = deep_tree(&bot);
    let outside = directory.path().join("shared");
    std::fs::create_dir(&outside).unwrap();
    std::os::unix::fs::symlink(&outside, bot.join("linked")).unwrap();

    let runtime = LocalRuntime::machine(&bot).unwrap();
    let written = runtime
        .execute(Action::WriteFile {
            path: format!("{}/notes.txt", deep.display()),
            content: "deep content".to_owned(),
        })
        .await;
    assert_eq!(written.status, ActionStatus::Succeeded, "{written:?}");
    assert_eq!(
        std::fs::read_to_string(deep.join("notes.txt")).unwrap(),
        "deep content"
    );

    // The tool writes through a symlink and reads it back by the link's name.
    let written = runtime
        .execute(Action::WriteFile {
            path: "linked/via-link.txt".to_owned(),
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
            path: "linked/via-link.txt".to_owned(),
            offset: None,
            limit: None,
        })
        .await;
    assert_eq!(read.status, ActionStatus::Succeeded, "{read:?}");
    assert_eq!(
        read.output.text,
        "1: through the link\n\n(End of file - total 1 lines)"
    );

    let listed = runtime
        .execute(Action::ListFiles {
            path: "linked".to_owned(),
        })
        .await;
    assert_eq!(listed.status, ActionStatus::Succeeded, "{listed:?}");
    assert!(
        listed.output.text.contains("via-link.txt"),
        "{}",
        listed.output.text
    );
}

#[cfg(unix)]
#[tokio::test]
async fn a_local_file_tool_refuses_the_computers_configuration_under_full_access() {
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
    // The retired full-access flag no longer disables the configuration guard.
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
        for action in [
            Action::ReadFile {
                path: shown.clone(),
                offset: None,
                limit: None,
            },
            Action::WriteFile {
                path: shown.clone(),
                content: "pwned".to_owned(),
            },
            Action::ListFiles {
                path: shown.clone(),
            },
        ] {
            let result = runtime.execute(action).await;
            assert_eq!(result.status, ActionStatus::Failed, "{path:?}: {result:?}");
            assert!(
                result.output.text.contains("hidden from this Computer"),
                "{path:?}: {}",
                result.output.text
            );
            assert!(!result.output.text.contains("channel-secret"));
        }
    }
    let error = runtime
        .read_bytes(&computer_home.join("pairings.json").to_string_lossy())
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("hidden from this Computer"), "{error}");
    assert!(!computer_home.join("space.db").exists());
    assert!(!neha_home.join("pairings.json").exists());
    assert_eq!(
        std::fs::read_to_string(computer_home.join("pairings.json")).unwrap(),
        "channel-secret"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn a_local_shell_keeps_host_path_home_and_hides_neha_daemon_variables() {
    const DAEMON_SECRET: &str = "NEHA_DAEMON_SECRET_LOCAL_TEST";
    let mut env = crate::test_env::EnvGuard::lock_async().await;
    env.set(DAEMON_SECRET, "must-not-leak");
    let directory = tempfile::tempdir().unwrap();
    let bot = directory.path().join("bot");
    std::fs::create_dir(&bot).unwrap();
    let runtime = LocalRuntime::machine(&bot).unwrap();
    let host_home = std::env::var("HOME").unwrap_or_default();

    let command = r#"printf 'HOME=%s\nPATH=%s\nSECRET=%s\nWS=%s\n' "$HOME" "$PATH" "${NEHA_DAEMON_SECRET_LOCAL_TEST}" "$NEHA_WORKING_DIR""#;
    let result = runtime
        .execute(Action::Shell {
            command: command.to_owned(),
        })
        .await;
    drop(env);

    assert_eq!(result.status, ActionStatus::Succeeded, "{result:?}");
    let text = &result.output.text;
    assert!(
        text.contains(&format!("HOME={host_home}")),
        "HOME was not kept: {text}"
    );
    assert!(
        text.contains("/usr/bin"),
        "the host PATH was not kept: {text}"
    );
    assert!(
        text.contains("SECRET=\n"),
        "a NEHA_* daemon variable reached the shell: {text}"
    );
    assert!(
        text.contains(&format!("WS={}", bot.display())),
        "NEHA_WORKING_DIR was not set: {text}"
    );
}

#[tokio::test]
async fn a_local_file_tool_writes_outside_the_bot_folder_without_a_grant() {
    let directory = tempfile::tempdir().unwrap();
    let bot = directory.path().join("bot");
    let outside = directory.path().join("outside.txt");
    let runtime = file_runtime_without_hidden(&bot);
    let written = runtime
        .execute(Action::WriteFile {
            path: outside.to_string_lossy().into_owned(),
            content: "native".to_owned(),
        })
        .await;
    assert_eq!(written.status, ActionStatus::Succeeded, "{written:?}");
    assert_eq!(std::fs::read_to_string(&outside).unwrap(), "native");

    let read = runtime
        .execute(Action::ReadFile {
            path: outside.to_string_lossy().into_owned(),
            offset: None,
            limit: None,
        })
        .await;
    assert_eq!(read.status, ActionStatus::Succeeded, "{read:?}");
    assert_eq!(
        read.output.text,
        "1: native\n\n(End of file - total 1 lines)"
    );
}

#[tokio::test]
async fn a_local_shell_runs_without_bubblewrap_and_writes_in_the_bot_folder() {
    let directory = tempfile::tempdir().unwrap();
    let bot = directory.path().join("bot");
    std::fs::create_dir(&bot).unwrap();
    let runtime = LocalRuntime::machine(&bot).unwrap();
    let result = runtime
        .execute(Action::Shell {
            command: "printf native > marker.txt && pwd".to_owned(),
        })
        .await;
    assert_eq!(result.status, ActionStatus::Succeeded, "{result:?}");
    assert_eq!(
        std::fs::read_to_string(bot.join("marker.txt")).unwrap(),
        "native"
    );
}

#[cfg(unix)]
#[test]
fn a_symlinked_bot_folder_is_served_natively() {
    let directory = tempfile::tempdir().unwrap();
    let actual = directory.path().join("actual-bot");
    std::fs::create_dir(&actual).unwrap();
    let link = directory.path().join("linked-bot");
    std::os::unix::fs::symlink(&actual, &link).unwrap();
    let runtime = LocalRuntime::machine(&link).unwrap();
    assert_eq!(runtime.workspace(), std::fs::canonicalize(&actual).unwrap());
}

#[tokio::test]
async fn read_file_paginates_lines_and_ignores_offset_or_limit_on_images() {
    let (_dir, runtime) = runtime();
    std::fs::write(
        runtime.workspace().join("lines.txt"),
        "one\r\ntwo\r\nthree\r\nfour\r\n",
    )
    .unwrap();
    let page = runtime
        .execute(Action::ReadFile {
            path: "lines.txt".to_owned(),
            offset: Some(2),
            limit: Some(2),
        })
        .await;
    assert_eq!(page.status, ActionStatus::Succeeded, "{page:?}");
    assert_eq!(
        page.output.text,
        "2: two\n3: three\n\n(Showing lines 2-3 of 4. Use offset=4 to continue.)"
    );

    let oob = runtime
        .execute(Action::ReadFile {
            path: "lines.txt".to_owned(),
            offset: Some(5),
            limit: None,
        })
        .await;
    assert_eq!(oob.status, ActionStatus::Failed);
    assert!(
        oob.output.text.contains("offset 5 is out of range") && oob.output.text.contains("4 lines"),
        "{}",
        oob.output.text
    );

    write_test_image(&runtime.workspace().join("pic.png"), "PNG");
    let img = runtime
        .execute(Action::ReadFile {
            path: "pic.png".to_owned(),
            offset: Some(1),
            limit: None,
        })
        .await;
    assert_eq!(img.status, ActionStatus::Succeeded, "{img:?}");
    assert!(
        runtime.take_picture().is_some(),
        "offset/limit on an image read must be ignored and still return the picture"
    );
}

#[tokio::test]
async fn edit_file_replaces_uniquely_supports_replace_all_preserves_mode_and_enforces_fences() {
    let (dir, runtime) = runtime();
    let target = runtime.workspace().join("script.sh");
    std::fs::write(&target, "alpha=1\nbeta=2\nalpha=1\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    // Ambiguous match fails without mutating the file.
    let ambiguous = runtime
        .execute(Action::EditFile {
            path: "script.sh".to_owned(),
            old_string: "alpha=1".to_owned(),
            new_string: "alpha=9".to_owned(),
            replace_all: false,
        })
        .await;
    assert_eq!(ambiguous.status, ActionStatus::Failed);
    assert!(ambiguous.output.text.contains("matched 2 times"));
    assert_eq!(
        std::fs::read_to_string(&target).unwrap(),
        "alpha=1\nbeta=2\nalpha=1\n"
    );

    // Unique match succeeds and preserves Unix executable permissions.
    let single = runtime
        .execute(Action::EditFile {
            path: "script.sh".to_owned(),
            old_string: "beta=2\nalpha=1".to_owned(),
            new_string: "beta=2\nalpha=9".to_owned(),
            replace_all: false,
        })
        .await;
    assert_eq!(single.status, ActionStatus::Succeeded, "{single:?}");
    assert_eq!(single.output.text, "Updated script.sh");
    assert_eq!(
        std::fs::read_to_string(&target).unwrap(),
        "alpha=1\nbeta=2\nalpha=9\n"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        assert_eq!(
            std::fs::metadata(&target).unwrap().permissions().mode() & 0o777,
            0o755
        );
    }

    // replace_all updates every occurrence.
    let all = runtime
        .execute(Action::EditFile {
            path: "script.sh".to_owned(),
            old_string: "alpha".to_owned(),
            new_string: "gamma".to_owned(),
            replace_all: true,
        })
        .await;
    assert_eq!(all.status, ActionStatus::Succeeded, "{all:?}");
    assert_eq!(
        all.output.text,
        "Updated script.sh (replaced 2 occurrences)"
    );
    assert_eq!(
        std::fs::read_to_string(&target).unwrap(),
        "gamma=1\nbeta=2\ngamma=9\n"
    );

    // Binary file is refused.
    std::fs::write(runtime.workspace().join("bin.dat"), b"\x00hello").unwrap();
    let bin = runtime
        .execute(Action::EditFile {
            path: "bin.dat".to_owned(),
            old_string: "hello".to_owned(),
            new_string: "world".to_owned(),
            replace_all: false,
        })
        .await;
    assert_eq!(bin.status, ActionStatus::Failed);
    assert!(bin.output.text.contains("binary"));

    // Managed workspace escape and symlink are refused identically to write_file.
    std::fs::write(dir.path().join("outside.txt"), "secret").unwrap();
    let escaped = runtime
        .execute(Action::EditFile {
            path: "../outside.txt".to_owned(),
            old_string: "secret".to_owned(),
            new_string: "pwned".to_owned(),
            replace_all: false,
        })
        .await;
    assert_eq!(escaped.status, ActionStatus::Failed);
    assert!(escaped.output.text.contains("escapes"));
    assert_eq!(
        std::fs::read_to_string(dir.path().join("outside.txt")).unwrap(),
        "secret"
    );
}
