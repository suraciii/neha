//! Tests for the daemon-level background sessions, the rendered terminal
//! screen, the one-shot watch, and the offline event queue.

use std::num::NonZeroU16;
use std::sync::Arc;
use std::time::Duration;

use super::{
    Cursors, MAX_OFFLINE_EVENTS, MAX_READ_BYTES, Owner, ProcessManager, Session, SessionEvent,
    SessionOwner, StartRequest, WatchRequest, WatchUpdate, render_screen,
};
use crate::channel::ProcessReadView as View;
use crate::channel::WatchReason;

/// One temporary workspace and its managed runtime.
fn workspace() -> (tempfile::TempDir, super::super::LocalRuntime) {
    let directory = tempfile::tempdir().expect("a temporary directory");
    let runtime = super::super::LocalRuntime::new(directory.path()).expect("a managed runtime");
    (directory, runtime)
}

/// A Run-bound request with the defaults every legacy test used.
fn request<'a>(bot: &'a str, run: &'a str, command: &'a str) -> StartRequest<'a> {
    StartRequest {
        bot,
        run,
        command,
        cwd: None,
        pty: false,
        wait: Duration::ZERO,
        env: &[],
        secret_files: &[],
        background: false,
        owner_key: None,
        label: None,
        notify_on_exit: false,
        watch: None,
        max_ttl: None,
        unwatched_idle_ttl: None,
    }
}

/// A background request for one owner.
fn background<'a>(
    bot: &'a str,
    run: &'a str,
    owner_key: &'a str,
    command: &'a str,
) -> StartRequest<'a> {
    StartRequest {
        background: true,
        owner_key: Some(owner_key),
        notify_on_exit: true,
        ..request(bot, run, command)
    }
}

/// One session's internals, reached the way the manager reaches them.
fn internals<'a>(manager: &ProcessManager, owner: SessionOwner<'a>, session: &str) -> Arc<Session> {
    manager
        .session(owner, session)
        .expect("the session is registered")
}

#[tokio::test]
async fn a_background_process_survives_the_channel_and_a_run_bound_one_does_not() {
    let (_directory, runtime) = workspace();
    let manager = ProcessManager::new();
    let run = Owner {
        bot: "bot-1",
        run: "run-1",
    };
    let background = manager
        .start_now(
            &runtime,
            background("bot-1", "run-1", "owner-1", "sleep 30"),
        )
        .await
        .expect("the background session starts");
    manager
        .start_now(&runtime, request("bot-1", "run-1", "sleep 30"))
        .await
        .expect("the Run-bound session starts");

    // This is what one channel's end does: it ends the Run-bound sessions
    // and leaves the manager running for the next connection.
    assert_eq!(manager.stop_run_bound_and_wait().await, 0);
    assert!(
        manager.list(run).await.sessions.is_empty(),
        "a Run-bound session dies with the channel that started it"
    );
    let surviving = manager.background_processes();
    assert_eq!(surviving.len(), 1, "the background session stays");
    assert_eq!(surviving[0].session, background.session);
    assert_eq!(surviving[0].owner_key.as_deref(), Some("owner-1"));

    let owner = SessionOwner::Background {
        bot: "bot-1",
        owner_key: "owner-1",
    };
    let synced = manager.sync_sessions();
    assert_eq!(synced.len(), 1);
    assert_eq!(synced[0].owner_key, "owner-1");
    assert!(synced[0].running);
    assert_eq!(
        manager
            .read(
                owner,
                &background.session,
                Cursors::default(),
                Duration::ZERO,
                false,
                View::Stream,
                None,
            )
            .await
            .expect("the surviving session is still reachable")
            .session,
        background.session
    );
    // Neither identity reaches the other's session.
    assert!(
        manager
            .read(
                SessionOwner::Background {
                    bot: "bot-1",
                    owner_key: "owner-2",
                },
                &background.session,
                Cursors::default(),
                Duration::ZERO,
                false,
                View::Stream,
                None,
            )
            .await
            .is_err()
    );
    let stopped = manager
        .stop(owner, &background.session, Cursors::default())
        .await
        .expect("the background session stops");
    assert!(
        !stopped.stderr.text.contains("[neha] terminated "),
        "stopping a foreground managed session must not emit an orphan-exit notice: {}",
        stopped.stderr.text
    );
    assert_eq!(manager.shutdown_and_wait().await, 0);
}

#[tokio::test]
async fn background_quotas_hold_per_owner_per_bot_and_in_total() {
    let (_directory, runtime) = workspace();
    let manager = ProcessManager::new();
    for index in 0..super::MAX_BACKGROUND_PER_OWNER_PER_BOT {
        manager
            .start_now(
                &runtime,
                background("bot-1", "run-1", "owner-1", "sleep 30"),
            )
            .await
            .unwrap_or_else(|error| panic!("owner session {index} starts: {error}"));
    }
    let refused = manager
        .start_now(
            &runtime,
            background("bot-1", "run-1", "owner-1", "sleep 30"),
        )
        .await
        .expect_err("a session past the per-owner bound is refused");
    assert!(refused.contains("conversation"), "{refused}");
    assert!(
        refused.contains("stop one with process_stop first"),
        "{refused}"
    );

    // Other members of the same shared Bot still have room. Split across two
    // owners so we can exercise both `in_conversation == 0` and `> 0` when the
    // Bot's background bound is reached.
    let remaining_bg = super::MAX_BACKGROUND_PER_BOT - super::MAX_BACKGROUND_PER_OWNER_PER_BOT;
    let owner2_count = 2.min(remaining_bg);
    for _ in 0..owner2_count {
        manager
            .start_now(
                &runtime,
                background("bot-1", "run-1", "owner-2", "sleep 30"),
            )
            .await
            .expect("owner-2's session starts");
    }
    for _ in owner2_count..remaining_bg {
        manager
            .start_now(
                &runtime,
                background("bot-1", "run-1", "owner-4", "sleep 30"),
            )
            .await
            .expect("owner-4's session starts");
    }
    let refused = manager
        .start_now(
            &runtime,
            background("bot-1", "run-1", "owner-3", "sleep 30"),
        )
        .await
        .expect_err("the Bot's background bound is refused");
    assert!(refused.contains("background sessions"), "{refused}");
    assert!(
        refused.contains("none in this conversation")
            && refused.contains("Activity -> Computer")
            && refused.contains("or call schedule_wake to retry later")
            && !refused.contains("stop one with process_stop first"),
        "a conversation with zero stoppable sessions must not be told to call process_stop first: {refused}"
    );
    let refused_owner2 = manager
        .start_now(
            &runtime,
            background("bot-1", "run-1", "owner-2", "sleep 30"),
        )
        .await
        .expect_err("owner-2 also hits the Bot's background bound");
    assert!(
        refused_owner2.contains(&format!("{owner2_count} in this conversation"))
            && refused_owner2.contains("stop one here with process_stop"),
        "a conversation with stoppable background sessions should be told how many it can stop here: {refused_owner2}"
    );

    // Two of the Bot's slots stay free for its Run-bound sessions.
    manager
        .start_now(&runtime, request("bot-1", "run-1", "sleep 30"))
        .await
        .expect("a Run-bound session still starts");
    manager
        .start_now(&runtime, request("bot-1", "run-2", "sleep 30"))
        .await
        .expect("the second Run-bound session still starts");
    let refused = manager
        .start_now(&runtime, request("bot-1", "run-3", "sleep 30"))
        .await
        .expect_err("the Bot's total bound is refused");
    assert!(
        refused.contains(&format!("{} sessions", super::MAX_SESSIONS_PER_BOT)),
        "{refused}"
    );
    assert!(
        refused.contains("none in this Run")
            && refused.contains("check process_list")
            && !refused.contains("process_stop here cannot free a slot"),
        "a Run-bound start while background sessions exist must not claim process_stop cannot free a slot: {refused}"
    );
    let refused_local = manager
        .start_now(&runtime, request("bot-1", "run-1", "sleep 30"))
        .await
        .expect_err("a Run with an existing session still hits the Bot's total bound");
    assert!(
        refused_local.contains("1 in this Run")
            && refused_local.contains("stop one here with process_stop"),
        "a Run with a local session should learn it can stop one here: {refused_local}"
    );
    assert_eq!(manager.shutdown_and_wait().await, 0);
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn managed_session_reports_orphan_on_natural_exit_and_stays_quiet_on_interrupt() {
    let (directory, runtime) = workspace();
    let manager = ProcessManager::new();
    let owner = SessionOwner::Background {
        bot: "bot-1",
        owner_key: "owner-1",
    };

    // Case 1: natural exit with a backgrounded child (`nohup ... &`) reaps the
    // orphan and surfaces the notice on stderr so the Bot sees why it died.
    let started = manager
        .start_now(
            &runtime,
            background(
                "bot-1",
                "run-1",
                "owner-1",
                "nohup sleep 30 >/dev/null 2>&1 & echo started",
            ),
        )
        .await
        .expect("background session starts");
    let mut cursors = Cursors {
        stdout: started.stdout.next_cursor,
        stderr: started.stderr.next_cursor,
    };
    let mut out = started.stdout.text.clone();
    let mut err = started.stderr.text.clone();
    let mut exited = started.exited;
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while !exited && std::time::Instant::now() < deadline {
        let reply = manager
            .read(
                owner,
                &started.session,
                cursors,
                Duration::from_secs(5),
                true,
                View::Stream,
                None,
            )
            .await
            .expect("read succeeds");
        out.push_str(&reply.stdout.text);
        err.push_str(&reply.stderr.text);
        cursors.stdout = reply.stdout.next_cursor;
        cursors.stderr = reply.stderr.next_cursor;
        exited = reply.exited;
    }
    assert!(exited, "natural-exit session should finish");
    assert!(out.contains("started"), "{out:?}");
    assert!(
        err.contains("[neha] terminated 1 background process(es) left behind on exit"),
        "managed session must report backgrounded orphan on natural exit: {err:?}"
    );

    // Case 2: interrupting a live session (`SIGINT` -> wrapper INT trap with
    // `neha_signaled=1`) still reaps an out-of-pgrp `setsid` orphan, preserves
    // exit code 130, and suppresses the orphan-exit warning.
    // Wait until the orphan publishes its PID atomically before emitting
    // `ready`, and `exec sleep 30` so `dash` has no fork-window between
    // `echo ready` and spawning `sleep` where `SIGINT` can be deferred.
    let pid_file = directory.path().join("interrupt-orphan.pid");
    let pid_tmp = directory.path().join("interrupt-orphan.pid.tmp");
    let command = format!(
        "setsid sh -c 'echo $$ > \"{tmp}\" && mv \"{tmp}\" \"{pid}\" && exec sleep 30' >/dev/null 2>&1 & \
         while [ ! -f \"{pid}\" ]; do sleep 0.01; done; \
         echo ready; exec sleep 30",
        tmp = pid_tmp.display(),
        pid = pid_file.display(),
    );
    let live = manager
        .start_now(&runtime, background("bot-1", "run-1", "owner-1", &command))
        .await
        .expect("live session starts");
    let mut cursors = Cursors {
        stdout: live.stdout.next_cursor,
        stderr: live.stderr.next_cursor,
    };
    let mut out = live.stdout.text.clone();
    let mut err = live.stderr.text.clone();
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while !out.contains("ready") && std::time::Instant::now() < deadline {
        let reply = manager
            .read(
                owner,
                &live.session,
                cursors,
                Duration::from_secs(5),
                false,
                View::Stream,
                None,
            )
            .await
            .expect("read ready");
        out.push_str(&reply.stdout.text);
        err.push_str(&reply.stderr.text);
        cursors.stdout = reply.stdout.next_cursor;
        cursors.stderr = reply.stderr.next_cursor;
    }
    assert!(out.contains("ready"), "session should emit ready: {out:?}");
    let orphan_pid: u32 = std::fs::read_to_string(&pid_file)
        .expect("orphan pid file should exist before ready")
        .trim()
        .parse()
        .expect("orphan pid should be numeric");
    manager
        .write(
            owner,
            &live.session,
            None,
            Some(neha::computer::ProcessSignal::Interrupt),
            None,
        )
        .await
        .expect("interrupt reaches session");
    let mut exit_code = None;
    let mut exited = false;
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while !exited && std::time::Instant::now() < deadline {
        let reply = manager
            .read(
                owner,
                &live.session,
                cursors,
                Duration::from_secs(5),
                true,
                View::Stream,
                None,
            )
            .await
            .expect("read after interrupt");
        err.push_str(&reply.stderr.text);
        cursors.stdout = reply.stdout.next_cursor;
        cursors.stderr = reply.stderr.next_cursor;
        exited = reply.exited;
        exit_code = reply.exit_code;
    }
    assert!(exited, "interrupted session should exit");
    assert_eq!(exit_code, Some(130), "INT trap must preserve exit code 130");
    assert!(
        !err.contains("[neha] terminated "),
        "interrupted session must not emit an orphan-exit notice: {err:?}"
    );
    let proc_entry = std::path::PathBuf::from(format!("/proc/{orphan_pid}"));
    let reap_deadline = std::time::Instant::now() + Duration::from_secs(2);
    while proc_entry.exists() && std::time::Instant::now() < reap_deadline {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(
        !proc_entry.exists(),
        "interrupted session must still reap its setsid orphan (pid {orphan_pid})"
    );
    assert_eq!(manager.shutdown_and_wait().await, 0);
}

/// One terminal screen parsed from bytes, with a small size for the wrap
/// cases.
fn screen(bytes: &[u8], rows: u16, cols: u16) -> super::ProcessScreen {
    let mut parser = vt100::Parser::new(
        NonZeroU16::new(rows).expect("a nonzero height"),
        NonZeroU16::new(cols).expect("a nonzero width"),
        0,
    );
    parser.process(bytes);
    render_screen(parser.screen())
}

#[test]
fn a_screen_joins_soft_wraps_and_trims_hard_line_ends() {
    let rendered = screen(b"abcdefghijklm", 4, 10);
    assert_eq!(
        rendered.content, "abcdefghijklm",
        "a soft wrap must not split a token"
    );
    assert_eq!((rendered.rows, rendered.columns), (4, 10));
    let indented = screen(b"  indented  \r\nnext\r\n\r\n", 8, 20);
    assert_eq!(indented.content, "  indented\nnext");
}

#[test]
fn a_screen_renders_redraws_and_spinners_without_escape_codes() {
    let rendered = screen(b"\x1b[2J\x1b[Hworking 1\x1b[2J\x1b[Hworking 2", 6, 40);
    assert_eq!(rendered.content, "working 2");
    let spinner = screen("\x1b[2K\rspin -".as_bytes(), 4, 20);
    assert_eq!(spinner.content, "spin -");
    assert!(!spinner.content.contains('\u{1b}'));
}

#[test]
fn one_cell_contributes_at_most_its_byte_bound() {
    let mut bytes = String::from("e");
    for _ in 0..200 {
        bytes.push('\u{0301}');
    }
    let rendered = screen(bytes.as_bytes(), 4, 20);
    assert!(
        rendered.content.len() <= super::MAX_CELL_BYTES,
        "one cell grew to {} bytes",
        rendered.content.len()
    );
    assert!(rendered.content.is_char_boundary(rendered.content.len()));
}

#[test]
fn a_screen_snapshot_is_hard_capped_at_a_read() {
    let mut bytes = String::new();
    for line in 0..5_000 {
        bytes.push_str(&format!("line {line}\n"));
    }
    let rendered = screen(bytes.as_bytes(), 40, 120);
    assert!(
        rendered.content.len() <= MAX_READ_BYTES,
        "{}",
        rendered.content.len()
    );
    assert!(rendered.content.is_char_boundary(rendered.content.len()));
}

#[test]
fn a_screen_hash_ignores_cursor_moves_and_the_window_title() {
    let plain = screen(b"hello", 6, 40);
    let cursor = screen(b"hello\x1b[5;5H", 6, 40);
    let title = screen(b"\x1b]0;a title\x07hello", 6, 40);
    assert_eq!(plain.content, cursor.content);
    assert_eq!(plain.content, title.content);
    assert_eq!(plain.hash, cursor.hash, "a cursor move is not activity");
    assert_eq!(plain.hash, title.hash, "a title change is not activity");
    assert_ne!(
        (plain.cursor_row, plain.cursor_col),
        (cursor.cursor_row, cursor.cursor_col),
        "the cursor position is reported separately"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn a_screen_read_moves_no_stream_cursor_and_a_pipe_session_refuses_one() {
    let (_directory, runtime) = workspace();
    let manager = ProcessManager::new();
    let owner = Owner {
        bot: "bot-1",
        run: "run-1",
    };
    let terminal = manager
        .start_now(
            &runtime,
            StartRequest {
                pty: true,
                wait: Duration::from_secs(5),
                ..request("bot-1", "run-1", "printf 'hello\\n'; sleep 5")
            },
        )
        .await
        .expect("the terminal session starts");
    let read = manager
        .read(
            owner,
            &terminal.session,
            Cursors::default(),
            Duration::ZERO,
            false,
            View::Screen,
            None,
        )
        .await
        .expect("the screen reads");
    let screen = read.screen.expect("a screen read answers a screen");
    assert!(screen.content.contains("hello"), "{}", screen.content);
    assert_eq!(
        read.stdout.text, "",
        "a screen read returns no stream bytes"
    );
    assert_eq!((read.stdout.cursor, read.stdout.next_cursor), (0, 0));
    // The stream boundary never moved: the same first read is still valid.
    let stream = manager
        .read(
            owner,
            &terminal.session,
            Cursors::default(),
            Duration::from_secs(5),
            false,
            View::Stream,
            None,
        )
        .await
        .expect("the stream still reads from the start");
    assert!(stream.stdout.text.contains("hello"));

    let pipe = manager
        .start_now(&runtime, request("bot-1", "run-1", "printf hi; sleep 5"))
        .await
        .expect("the pipe session starts");
    let refused = manager
        .read(
            owner,
            &pipe.session,
            Cursors::default(),
            Duration::ZERO,
            false,
            View::Screen,
            None,
        )
        .await
        .expect_err("a pipe session has no screen");
    assert!(refused.contains("stream"), "{refused}");
    assert_eq!(manager.shutdown_and_wait().await, 0);
}

#[tokio::test]
async fn a_watch_waits_for_activity_before_it_can_fire_idle() {
    let (_directory, runtime) = workspace();
    let manager = ProcessManager::new();
    let started = manager
        .start_now(
            &runtime,
            background("bot-1", "run-1", "owner-1", "sleep 30"),
        )
        .await
        .expect("the session starts");
    let session = internals(
        &manager,
        SessionOwner::Background {
            bot: "bot-1",
            owner_key: "owner-1",
        },
        &started.session,
    );
    let armed_at = tokio::time::Instant::now();
    session
        .arm_watch(Duration::from_secs(5), Duration::from_secs(60))
        .expect("the watch arms");
    // Nothing has changed since it armed, so idle cannot fire even long
    // after its idle window.
    assert!(
        session
            .service_watch(armed_at + Duration::from_secs(30))
            .is_none(),
        "a watch must not fire before the program did anything"
    );
    assert_eq!(manager.shutdown_and_wait().await, 0);
}

#[tokio::test]
async fn a_watch_extends_while_output_continues_and_fires_once() {
    let (directory, runtime) = workspace();
    let gate = directory.path().join("go");
    let command = format!(
        "printf 'one\\n'; while [ ! -f '{}' ]; do sleep 0.01; done; printf 'two\\n'; sleep 30",
        gate.display()
    );
    let manager = ProcessManager::new();
    let started = manager
        .start_now(&runtime, background("bot-1", "run-1", "owner-1", &command))
        .await
        .expect("the session starts");
    let owner = SessionOwner::Background {
        bot: "bot-1",
        owner_key: "owner-1",
    };
    // Wait until the initial baseline output is recorded before arming, so the
    // watch's baseline marker includes "one" and only the gated "two" counts as
    // post-arm activity.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let reply = manager
            .read(
                owner,
                &started.session,
                Cursors::default(),
                Duration::ZERO,
                false,
                View::Stream,
                None,
            )
            .await
            .expect("the session is readable");
        if reply.stdout.text.contains("one") {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the session never emitted its initial output: {:?}",
            reply.stdout.text
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let session = internals(&manager, owner, &started.session);
    session
        .arm_watch(Duration::from_secs(5), Duration::from_secs(60))
        .expect("the watch arms");
    // Release the session's later output only after the watch is armed, and
    // wait until the output is actually recorded before starting the idle clock.
    std::fs::write(&gate, b"go").expect("the output gate file");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let reply = manager
            .read(
                owner,
                &started.session,
                Cursors::default(),
                Duration::ZERO,
                false,
                View::Stream,
                None,
            )
            .await
            .expect("the session is readable");
        if reply.stdout.text.contains("two") {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the session never emitted its post-arm output: {:?}",
            reply.stdout.text
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    // Advance past the marker-debounce window so `service_watch` samples the
    // new output even if the supervisor checked immediately after `arm_watch`.
    let changed =
        tokio::time::Instant::now() + super::WATCH_MARKER_INTERVAL + Duration::from_millis(50);
    assert!(
        session.service_watch(changed).is_none(),
        "the change only starts the idle clock"
    );
    assert!(
        session
            .service_watch(changed + Duration::from_secs(4))
            .is_none(),
        "less than the idle window is not idle"
    );
    let fired = session
        .service_watch(changed + Duration::from_secs(6))
        .expect("the idle window fires the watch");
    assert_eq!(fired.reason, WatchReason::Idle);
    assert!(fired.watch_id > 0);
    assert!(!fired.snapshot.is_empty());
    assert!(
        session
            .service_watch(changed + Duration::from_secs(60))
            .is_none(),
        "a watch fires once and is spent"
    );
    assert!(
        !session
            .watch_armed
            .load(std::sync::atomic::Ordering::SeqCst)
    );
    assert_eq!(manager.shutdown_and_wait().await, 0);
}

#[tokio::test]
async fn a_watch_times_out_without_any_activity() {
    let (_directory, runtime) = workspace();
    let manager = ProcessManager::new();
    let started = manager
        .start_now(
            &runtime,
            background("bot-1", "run-1", "owner-1", "sleep 30"),
        )
        .await
        .expect("the session starts");
    let session = internals(
        &manager,
        SessionOwner::Background {
            bot: "bot-1",
            owner_key: "owner-1",
        },
        &started.session,
    );
    let armed_at = tokio::time::Instant::now();
    session
        .arm_watch(Duration::from_secs(5), Duration::from_secs(10))
        .expect("the watch arms");
    assert!(
        session
            .service_watch(armed_at + Duration::from_secs(9))
            .is_none()
    );
    let fired = session
        .service_watch(armed_at + Duration::from_secs(11))
        .expect("the maximum wait fires the watch");
    assert_eq!(fired.reason, WatchReason::Timeout);
    assert_eq!(manager.shutdown_and_wait().await, 0);
}

#[test]
fn a_pipe_marker_compares_both_stream_totals() {
    assert_ne!(
        super::WatchMarker::Streams(1, 2),
        super::WatchMarker::Streams(2, 1),
        "XOR would call these two different outputs the same marker"
    );
}

#[tokio::test]
async fn an_exit_wins_over_an_armed_watch() {
    let (_directory, runtime) = workspace();
    let manager = ProcessManager::new();
    let mut events = manager.attach_events();
    manager
        .start_now(
            &runtime,
            StartRequest {
                watch: Some(WatchRequest {
                    idle: Duration::from_secs(30),
                    max_wait: Duration::from_secs(60),
                }),
                ..background("bot-1", "run-1", "owner-1", "sleep 0.1")
            },
        )
        .await
        .expect("the session starts");
    let event = tokio::time::timeout(Duration::from_secs(10), events.recv())
        .await
        .expect("an event arrives")
        .expect("the channel stays open");
    let SessionEvent::Ended(ended) = event else {
        panic!("an exit must not also wake a watch");
    };
    assert_eq!(ended.exit_code, Some(0));
    assert_eq!(ended.owner_key.as_deref(), Some("owner-1"));
    assert_eq!(manager.shutdown_and_wait().await, 0);
}

#[tokio::test]
async fn a_quick_exit_inside_the_start_answer_is_not_sent_again() {
    let (_directory, runtime) = workspace();
    let manager = ProcessManager::new();
    let mut events = manager.attach_events();
    let started = manager
        .start_now(
            &runtime,
            StartRequest {
                wait: Duration::from_secs(5),
                ..background("bot-1", "run-1", "owner-1", "true")
            },
        )
        .await
        .expect("the session starts");
    assert!(started.exited, "the start's answer already says it ended");
    match tokio::time::timeout(Duration::from_millis(300), events.recv()).await {
        Ok(Some(SessionEvent::Ended(ended))) => {
            panic!("the start answer already delivered this exit: {ended:?}")
        }
        Ok(Some(SessionEvent::WatchFired(fired))) => panic!("unexpected watch: {fired:?}"),
        // Nothing arrives: the exit was already delivered by the start.
        Ok(None) | Err(_) => {}
    }
    assert_eq!(manager.shutdown_and_wait().await, 0);
}

#[tokio::test]
async fn a_natural_exit_publishes_one_event_with_its_code() {
    let (directory, runtime) = workspace();
    let gate = directory.path().join("go");
    let command = format!(
        "while [ ! -f '{}' ]; do sleep 0.01; done; exit 3",
        gate.display()
    );
    let manager = ProcessManager::new();
    let mut events = manager.attach_events();
    let started = manager
        .start_now(&runtime, background("bot-1", "run-1", "owner-1", &command))
        .await
        .expect("the session starts");
    assert!(
        !started.exited,
        "the session is still running when the start answers"
    );
    std::fs::write(&gate, b"go").expect("the exit gate file");
    let ended = loop {
        let event = tokio::time::timeout(Duration::from_secs(10), events.recv())
            .await
            .expect("an event arrives")
            .expect("the channel stays open");
        if let SessionEvent::Ended(ended) = event {
            break ended;
        }
    };
    assert_eq!(ended.session, started.session);
    assert_eq!(ended.exit_code, Some(3));
    assert_eq!(ended.stop_reason, None);
    assert_eq!(manager.shutdown_and_wait().await, 0);
}

#[tokio::test]
async fn the_offline_queue_is_bounded_and_replays_before_new_events() {
    let (_directory, _runtime) = workspace();
    let manager = ProcessManager::new();
    // No channel is attached: everything the manager publishes waits.
    for index in 0..(MAX_OFFLINE_EVENTS + 20) {
        manager
            .hub
            .publish(SessionEvent::WatchFired(super::WatchFired {
                bot: "bot-1".to_owned(),
                owner_key: "owner-1".to_owned(),
                session: format!("watch-{index}"),
                watch_id: index as u64,
                reason: WatchReason::Idle,
                snapshot: String::new(),
            }));
    }
    assert_eq!(
        manager.hub.inner.lock().unwrap().offline.len(),
        MAX_OFFLINE_EVENTS,
        "the offline queue is bounded"
    );
    // An exit is the stronger wake: it evicts a watch, not another exit.
    manager
        .hub
        .publish(SessionEvent::Ended(super::SessionEnded {
            bot: "bot-1".to_owned(),
            run: "run-1".to_owned(),
            session: "ended-1".to_owned(),
            owner_key: Some("owner-1".to_owned()),
            exit_code: Some(0),
            signal: None,
            stop_reason: None,
            snapshot: None,
        }));
    let mut events = manager.attach_events();
    let mut ended = 0;
    let mut received = 0;
    while let Ok(Some(event)) = tokio::time::timeout(Duration::from_millis(50), events.recv()).await
    {
        received += 1;
        if matches!(event, SessionEvent::Ended(_)) {
            ended += 1;
        }
    }
    assert_eq!(received, MAX_OFFLINE_EVENTS);
    assert_eq!(ended, 1, "the exit event survives the pressure");
    assert_eq!(manager.shutdown_and_wait().await, 0);
}

#[tokio::test]
async fn a_hosted_lifetime_limit_ends_the_session_with_its_reason() {
    let (_directory, runtime) = workspace();
    let manager = ProcessManager::new();
    let mut events = manager.attach_events();
    let started = manager
        .start_now(
            &runtime,
            StartRequest {
                max_ttl: Some(Duration::from_millis(80)),
                ..background("bot-1", "run-1", "owner-1", "sleep 30")
            },
        )
        .await
        .expect("the session starts");
    let ended = loop {
        let event = tokio::time::timeout(Duration::from_secs(10), events.recv())
            .await
            .expect("the exit event arrives")
            .expect("the channel stays open");
        if let SessionEvent::Ended(ended) = event {
            break ended;
        }
    };
    assert_eq!(ended.session, started.session);
    assert_eq!(ended.stop_reason.as_deref(), Some("hosted_background_ttl"));
    assert_eq!(manager.shutdown_and_wait().await, 0);
}

#[tokio::test]
async fn an_unwatched_hosted_session_ends_after_its_idle_limit() {
    let (_directory, runtime) = workspace();
    let manager = ProcessManager::new();
    let mut events = manager.attach_events();
    let started = manager
        .start_now(
            &runtime,
            StartRequest {
                unwatched_idle_ttl: Some(Duration::from_millis(80)),
                ..background("bot-1", "run-1", "owner-1", "sleep 30")
            },
        )
        .await
        .expect("the session starts");
    let ended = loop {
        let event = tokio::time::timeout(Duration::from_secs(10), events.recv())
            .await
            .expect("the exit event arrives")
            .expect("the channel stays open");
        if let SessionEvent::Ended(ended) = event {
            break ended;
        }
    };
    assert_eq!(ended.session, started.session);
    assert_eq!(
        ended.stop_reason.as_deref(),
        Some("hosted_background_unwatched_idle")
    );
    assert_eq!(manager.shutdown_and_wait().await, 0);
}

#[tokio::test]
async fn a_reconnect_keeps_the_boot_scope_and_its_background_processes() {
    let (_directory, runtime) = workspace();
    // One daemon process mints its manager once.
    let manager = ProcessManager::with_scope("computer-abc-boot");
    let first = manager
        .start_now(
            &runtime,
            background("bot-1", "run-1", "owner-1", "sleep 30"),
        )
        .await
        .expect("the first connection's background session starts");
    manager
        .start_now(&runtime, request("bot-1", "run-1", "sleep 30"))
        .await
        .expect("its Run-bound session starts");
    assert_eq!(manager.stop_run_bound_and_wait().await, 0);

    // The next connection uses the same manager, so its ids stay in the
    // same boot scope and the earlier background session is still there.
    let second = manager
        .start_now(
            &runtime,
            background("bot-1", "run-2", "owner-2", "sleep 30"),
        )
        .await
        .expect("the second connection's background session starts");
    assert!(first.session.starts_with("computer-abc-boot-"));
    assert!(second.session.starts_with("computer-abc-boot-"));
    let synced = manager.sync_sessions();
    assert_eq!(synced.len(), 2, "both connections' sessions are synced");
    assert_eq!(manager.shutdown_and_wait().await, 0);
}
/// The reply carries the generation the Space must record: its fired frame
/// names it, and the Space clears the durable watch only while that
/// generation is still the current one.
#[tokio::test]
async fn an_armed_watch_reports_its_generation_in_the_reply() {
    let (_directory, runtime) = workspace();
    let manager = ProcessManager::new();
    let started = manager
        .start_now(
            &runtime,
            background("bot-1", "run-1", "owner-1", "sleep 30"),
        )
        .await
        .expect("the session starts");
    let owner = SessionOwner::Background {
        bot: "bot-1",
        owner_key: "owner-1",
    };
    let armed = manager
        .write(
            owner,
            &started.session,
            Some("x"),
            None,
            Some(WatchUpdate::Arm(Duration::from_secs(5))),
        )
        .await
        .expect("the write arms a watch");
    let generation = armed.watch_id.expect("the reply names the generation");
    assert!(generation > 0);
    let disarmed = manager
        .write(
            owner,
            &started.session,
            Some("y"),
            None,
            Some(WatchUpdate::Disarm),
        )
        .await
        .expect("the write disarms");
    assert_eq!(disarmed.watch_id, None, "a disarm arms nothing");
    assert_eq!(manager.shutdown_and_wait().await, 0);
}
/// A person's inspect must never consume the Model's shared read cursor:
/// the Bot continues from the byte it stopped at, even after a stream peek.
#[tokio::test]
async fn a_peek_does_not_move_the_shared_read_cursor() {
    let (_directory, runtime) = workspace();
    let manager = ProcessManager::new();
    let started = manager
        .start_now(
            &runtime,
            background(
                "bot-1",
                "run-1",
                "owner-1",
                "printf 'one\\ntwo\\n'; sleep 30",
            ),
        )
        .await
        .expect("the session starts");
    let owner = SessionOwner::Background {
        bot: "bot-1",
        owner_key: "owner-1",
    };
    let first = manager
        .read(
            owner,
            &started.session,
            Cursors::default(),
            Duration::from_secs(5),
            false,
            View::Stream,
            None,
        )
        .await
        .expect("the Bot reads");
    let before = manager
        .sync_sessions()
        .into_iter()
        .find(|sync| sync.session == started.session)
        .expect("the session syncs")
        .stdout_cursor;
    let peeked = manager
        .peek(owner, &started.session, View::Stream)
        .await
        .expect("the inspect reads");
    assert!(!peeked.stdout.text.is_empty());
    let after = manager
        .sync_sessions()
        .into_iter()
        .find(|sync| sync.session == started.session)
        .expect("the session syncs")
        .stdout_cursor;
    assert_eq!(
        before, after,
        "an inspect never moves the cursor a reconnect sync reports"
    );
    let next = manager
        .read(
            owner,
            &started.session,
            Cursors {
                stdout: first.stdout.next_cursor,
                stderr: first.stderr.next_cursor,
            },
            Duration::ZERO,
            false,
            View::Stream,
            None,
        )
        .await;
    assert!(
        next.is_ok(),
        "the Bot continues from its own cursor after an inspect: {next:?}"
    );
    assert_eq!(manager.shutdown_and_wait().await, 0);
}

/// Waits until the manager records one background session as ended.
async fn wait_for_background_exit(manager: &ProcessManager, session: &str) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let exited = manager
            .background_processes()
            .iter()
            .any(|info| info.session == session && info.exited);
        if exited {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the background session {session} exits"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// Waits until the manager records one Run-bound session as ended.
async fn wait_for_run_bound_exit(manager: &ProcessManager, owner: Owner<'_>, session: &str) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let exited = manager
            .list(owner)
            .await
            .sessions
            .iter()
            .any(|info| info.session == session && info.exited);
        if exited {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the session {session} exits"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// A tail that starts inside a multi-byte character keeps every byte after
/// the split, instead of answering one replacement character and dropping
/// the rest of the window.
#[test]
fn a_tail_snapshot_skips_a_split_character_instead_of_dropping_the_rest() {
    // The window was cut after the lead byte of a three-byte character.
    assert_eq!(super::decode_tail_lossy(b"\xadhello"), "hello");
    // At most the three continuation bytes of one character are skipped.
    assert_eq!(super::decode_tail_lossy(b"\x80\x80\x80tail"), "tail");
    // A byte that can never be a character is replaced in place; the text
    // after it must survive.
    assert_eq!(super::decode_tail_lossy(b"a\xffb"), "a\u{FFFD}b");
    // Embedded NUL bytes are also replaced so process output stays PostgreSQL-safe.
    assert_eq!(super::decode_tail_lossy(b"a\x00b"), "a\u{FFFD}b");
    assert_eq!(
        super::decode(b"a\x00b", false),
        ("a\u{FFFD}b".to_owned(), 3)
    );
}

/// More than one read-window of Chinese output keeps its readable newest
/// bytes, and a peek answers the tail rather than the oldest page.
#[tokio::test]
async fn a_pipe_snapshot_and_peek_keep_the_newest_chinese_tail() {
    let (_directory, runtime) = workspace();
    let manager = ProcessManager::new();
    let started = manager
        .start_now(
            &runtime,
            StartRequest {
                wait: Duration::from_secs(10),
                ..background(
                    "bot-1",
                    "run-1",
                    "owner-1",
                    // 7000 two-character lines of 6 bytes each, with a
                    // one-byte prefix so the 16 KiB window starts inside a
                    // character.
                    "printf 'x'; i=0; while [ $i -lt 7000 ]; do printf '中文'; i=$((i+1)); done; printf 'END\\n'",
                )
            },
        )
        .await
        .expect("the session starts");
    wait_for_background_exit(&manager, &started.session).await;
    let owner = SessionOwner::Background {
        bot: "bot-1",
        owner_key: "owner-1",
    };
    // 1 byte + 7000 * 6 + 4 bytes.
    let total: u64 = 1 + 7000 * 6 + 4;
    let session = internals(&manager, owner, &started.session);
    let snapshot = session.snapshot_text();
    assert!(
        !snapshot.contains('\u{FFFD}'),
        "a split character replaced the whole tail: {:?}",
        snapshot.chars().take(20).collect::<String>()
    );
    assert!(snapshot.contains('中'), "the Chinese tail survived");
    assert!(snapshot.ends_with("END\n"), "the newest bytes are kept");

    let peeked = manager
        .peek(owner, &started.session, View::Stream)
        .await
        .expect("the inspect reads the tail");
    assert_eq!(peeked.stdout.next_cursor, total);
    assert_eq!(
        peeked.stdout.cursor,
        total - super::MAX_READ_BYTES as u64,
        "a peek shows the newest window, not the oldest retained page"
    );
    assert_eq!(
        peeked.stdout.lost_bytes, peeked.stdout.cursor,
        "the lost count names every byte before the shown window"
    );
    assert!(
        !peeked.stdout.text.contains('\u{FFFD}'),
        "peek tail decodes"
    );
    assert!(peeked.stdout.text.ends_with("END\n"));
    assert!(peeked.stdout.text.contains('中'));
    assert_eq!(manager.shutdown_and_wait().await, 0);
}

/// A process that writes to stdout and then fails on stderr keeps both in
/// its exit snapshot; stdout having any bytes must not drop the error.
#[tokio::test]
async fn an_exit_snapshot_keeps_stderr_next_to_stdout() {
    let (_directory, runtime) = workspace();
    let manager = ProcessManager::new();
    let mut events = manager.attach_events();
    manager
        .start_now(
            &runtime,
            background(
                "bot-1",
                "run-1",
                "owner-1",
                "printf 'Building...\\n'; printf 'fatal error: boom\\n' >&2; exit 2",
            ),
        )
        .await
        .expect("the session starts");
    let ended = loop {
        let event = tokio::time::timeout(Duration::from_secs(10), events.recv())
            .await
            .expect("the exit event arrives")
            .expect("the channel stays open");
        if let SessionEvent::Ended(ended) = event {
            break ended;
        }
    };
    assert_eq!(ended.exit_code, Some(2));
    let snapshot = ended.snapshot.expect("the exit carries the output");
    assert!(snapshot.contains("Building..."), "{snapshot}");
    assert!(snapshot.contains("fatal error: boom"), "{snapshot}");
    assert!(snapshot.contains("[stderr]"), "{snapshot}");
    assert_eq!(manager.shutdown_and_wait().await, 0);
}

/// Once a Hosted limit recorded its reason, the supervisor has nothing left
/// to schedule: the expired deadline it used to re-arm made every sleep
/// return at once and spun a core while the tree was reaped.
#[tokio::test]
async fn a_stopping_session_stops_driving_its_expired_limit() {
    tokio::time::pause();
    let (_directory, runtime) = workspace();
    let manager = ProcessManager::new();
    let started = manager
        .start_now(
            &runtime,
            StartRequest {
                max_ttl: Some(Duration::from_millis(100)),
                ..background("bot-1", "run-1", "owner-1", "sleep 30")
            },
        )
        .await
        .expect("the session starts");
    let session = internals(
        &manager,
        SessionOwner::Background {
            bot: "bot-1",
            owner_key: "owner-1",
        },
        &started.session,
    );
    // The paused clock reaches the limit; the supervisor records why the
    // session is ending and asks for the kill.
    tokio::time::advance(Duration::from_millis(150)).await;
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while session
        .stop_reason
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .is_none()
    {
        assert!(
            std::time::Instant::now() < deadline,
            "the TTL records its reason"
        );
        tokio::task::yield_now().await;
    }
    assert_eq!(
        session.next_timer_deadline(),
        None,
        "a session that already decided to end must not re-arm its expired limit"
    );
    assert_eq!(manager.shutdown_and_wait().await, 0);
}

/// A watch spent at the end of a long silence hands the session a fresh
/// unwatched-idle window instead of the limit counting the watch time
/// against it.
#[tokio::test]
async fn a_disarmed_watch_restarts_the_unwatched_idle_budget() {
    let (_directory, runtime) = workspace();
    let manager = ProcessManager::new();
    let started = manager
        .start_now(
            &runtime,
            StartRequest {
                unwatched_idle_ttl: Some(Duration::from_secs(30 * 60)),
                ..background("bot-1", "run-1", "owner-1", "sleep 30")
            },
        )
        .await
        .expect("the session starts");
    let session = internals(
        &manager,
        SessionOwner::Background {
            bot: "bot-1",
            owner_key: "owner-1",
        },
        &started.session,
    );
    let limits = session.limits.expect("a hosted session has limits");
    // The session has been silent for longer than its whole budget.
    session
        .state
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .last_output_at = Some(tokio::time::Instant::now() - Duration::from_secs(45 * 60));
    session
        .arm_watch(Duration::from_secs(5), Duration::from_secs(60))
        .expect("the watch arms");
    assert_eq!(
        session.unwatched_idle_deadline(limits),
        None,
        "an armed watch suspends the unwatched budget"
    );
    // The watch fires: its armed time is the last sign of life, so the
    // full response window starts now.
    let fired_at = tokio::time::Instant::now() + Duration::from_secs(61);
    let fired = session
        .service_watch(fired_at)
        .expect("the watch reaches its maximum wait");
    assert_eq!(fired.reason, WatchReason::Timeout);
    assert_eq!(
        session.unwatched_idle_deadline(limits),
        Some(fired_at + Duration::from_secs(30 * 60)),
        "the budget restarts at the watch's disarm"
    );
    // An explicit `watch_idle_secs: 0` with no armed watch is still a
    // sign of life: a reader who checked on the session restarts its
    // response window instead of inheriting the old silence.
    let explicit_disarm = tokio::time::Instant::now();
    session.spend_watch();
    let deadline = session
        .unwatched_idle_deadline(limits)
        .expect("the hosted budget still applies");
    assert!(
        deadline >= explicit_disarm + Duration::from_secs(30 * 60),
        "the explicit disarm starts a fresh window"
    );
    session.service_limits();
    assert!(
        session
            .stop_reason
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .is_none(),
        "a just-fired watch must not be read as a forgotten session"
    );
    assert_eq!(manager.shutdown_and_wait().await, 0);
}

/// A discarded start is already dead to the timer loop: even a watch it
/// armed must not keep `next_timer_deadline` returning a deadline while
/// the tree is reaped.
#[tokio::test]
async fn a_discarded_start_drives_no_timer() {
    let (_directory, runtime) = workspace();
    let manager = ProcessManager::new();
    let started = manager
        .start_now(
            &runtime,
            StartRequest {
                watch: Some(WatchRequest {
                    idle: Duration::from_secs(30),
                    max_wait: Duration::from_secs(60),
                }),
                ..background("bot-1", "run-1", "owner-1", "echo ready; sleep 30")
            },
        )
        .await
        .expect("the session starts");
    let session = internals(
        &manager,
        SessionOwner::Background {
            bot: "bot-1",
            owner_key: "owner-1",
        },
        &started.session,
    );
    assert!(
        session.next_timer_deadline().is_some(),
        "the armed watch is a real deadline before the discard"
    );
    session.discard();
    assert_eq!(
        session.next_timer_deadline(),
        None,
        "a discarded start must not keep the supervisor awake"
    );
    manager.cancel_request(1);
    session.kill();
    session.settle_start();
    assert_eq!(manager.shutdown_and_wait().await, 0);
}

/// A start that answers with the exit of an already-ended process arms no
/// watch and names none; the exit it answered already is the wake.
#[tokio::test]
async fn a_quick_exit_start_keeps_its_watch_out_of_the_answer() {
    let (_directory, runtime) = workspace();
    let manager = ProcessManager::new();
    let reply = manager
        .start_now(
            &runtime,
            StartRequest {
                wait: Duration::from_secs(5),
                watch: Some(WatchRequest {
                    idle: Duration::from_secs(10),
                    max_wait: Duration::from_secs(60),
                }),
                ..background("bot-1", "run-1", "owner-1", "true")
            },
        )
        .await
        .expect("a process that exits at once still starts");
    assert!(reply.exited, "the start's answer carries the exit");
    assert_eq!(
        reply.watch_id, None,
        "an ended session has no armed watch to name"
    );
    assert_eq!(manager.shutdown_and_wait().await, 0);
}

/// No session event may reach the Space before the start's own answer: the
/// Space cannot act on a session id it has not been told.
#[tokio::test]
async fn no_event_overtakes_the_start_answer() {
    let (directory, runtime) = workspace();
    let gate = directory.path().join("go");
    let command = format!(
        "printf 'bye\\n'; while [ ! -f '{}' ]; do sleep 0.01; done; exit 4",
        gate.display()
    );
    let manager = ProcessManager::new();
    let mut events = manager.attach_events();
    let mut ticket = manager
        .reserve_background_start("bot-1", "run-1", "owner-1", None)
        .expect("a background slot");
    let reply = manager
        .start(
            &mut ticket,
            &runtime,
            background("bot-1", "run-1", "owner-1", &command),
        )
        .await
        .expect("the start commits");
    assert!(!reply.exited, "the process is still running as it answers");
    std::fs::write(&gate, b"go").expect("the exit gate file");
    // The process ends while the start still owes its answer.
    wait_for_background_exit(&manager, &reply.session).await;
    assert!(
        tokio::time::timeout(Duration::from_millis(300), events.recv())
            .await
            .is_err(),
        "an exit event must wait for the start's answer"
    );
    assert!(ticket.answer(false, || true), "the answer is queued");
    let event = tokio::time::timeout(Duration::from_secs(10), events.recv())
        .await
        .expect("the held exit event arrives")
        .expect("the channel stays open");
    let SessionEvent::Ended(ended) = event else {
        panic!("the held event is the exit");
    };
    assert_eq!(ended.session, reply.session);
    assert_eq!(ended.exit_code, Some(4));
    assert!(
        ended.snapshot.is_some(),
        "the real snapshot follows the answer"
    );
    assert_eq!(manager.shutdown_and_wait().await, 0);
}

/// A reconnect sync promises the replayed exit it is about to deliver, so
/// the Space waits for the real snapshot instead of waking on an empty one.
#[tokio::test]
async fn a_sync_flags_the_exit_still_waiting_offline() {
    let (_directory, runtime) = workspace();
    let manager = ProcessManager::new();
    // Nothing is attached: the exit waits in the offline queue.
    let started = manager
        .start_now(
            &runtime,
            background("bot-1", "run-1", "owner-1", "sleep 0.1; exit 5"),
        )
        .await
        .expect("the session starts");
    wait_for_background_exit(&manager, &started.session).await;
    let synced = manager.sync_sessions();
    assert_eq!(synced.len(), 1);
    assert!(!synced[0].running);
    assert!(
        synced[0].has_pending_exit_event,
        "the replayed exit is announced"
    );
    // Attaching drains the queue: a later sync must not promise it again.
    let mut events = manager.attach_events();
    let _ = tokio::time::timeout(Duration::from_secs(10), events.recv())
        .await
        .expect("the offline exit replays");
    assert!(!manager.sync_sessions()[0].has_pending_exit_event);
    assert_eq!(manager.shutdown_and_wait().await, 0);
}

/// A Run-bound session ends with its Run and the channel: no next
/// connection can address it, so its exit must not fill the offline queue.
#[tokio::test]
async fn a_run_bound_exit_is_not_buffered_offline() {
    let (_directory, runtime) = workspace();
    let manager = ProcessManager::new();
    let owner = Owner {
        bot: "bot-1",
        run: "run-1",
    };
    let started = manager
        .start_now(&runtime, request("bot-1", "run-1", "sleep 0.1; exit 2"))
        .await
        .expect("the session starts");
    wait_for_run_bound_exit(&manager, owner, &started.session).await;
    assert!(
        manager.hub.inner.lock().unwrap().offline.is_empty(),
        "a Run-bound exit has no next connection to wake"
    );
    assert_eq!(manager.shutdown_and_wait().await, 0);
}

/// A start whose answer never reached the Space rolled its session back:
/// the next connection must not be woken for an id nobody can address.
#[tokio::test]
async fn a_rolled_back_background_start_is_not_buffered_offline() {
    let (_directory, runtime) = workspace();
    let manager = ProcessManager::new();
    let mut ticket = manager
        .reserve_background_start("bot-1", "run-1", "owner-1", None)
        .expect("a background slot");
    let reply = manager
        .start(
            &mut ticket,
            &runtime,
            background("bot-1", "run-1", "owner-1", "sleep 30"),
        )
        .await
        .expect("the start commits");
    assert!(!reply.exited, "the session is running");
    // Dropping an unanswered ticket is the rollback: the Space never
    // learns this session's id, so its exit is not a wake to replay.
    drop(ticket);
    assert_eq!(manager.shutdown_and_wait().await, 0);
    assert!(
        manager.hub.inner.lock().unwrap().offline.is_empty(),
        "a session no Space learned about is not a wake"
    );
}

/// A read the session refuses must leave the armed watch exactly as it
/// found it: validation failures have no side effects.
#[tokio::test]
async fn a_refused_read_arms_no_watch() {
    let (_directory, runtime) = workspace();
    let manager = ProcessManager::new();
    let started = manager
        .start_now(
            &runtime,
            background("bot-1", "run-1", "owner-1", "sleep 30"),
        )
        .await
        .expect("the session starts");
    let owner = SessionOwner::Background {
        bot: "bot-1",
        owner_key: "owner-1",
    };
    let refused = manager
        .read(
            owner,
            &started.session,
            Cursors {
                stdout: 9,
                stderr: 0,
            },
            Duration::ZERO,
            false,
            View::Stream,
            Some(WatchUpdate::Arm(Duration::from_secs(5))),
        )
        .await
        .expect_err("a cursor nobody answered is refused");
    assert!(refused.contains("cursor"), "{refused}");
    let session = internals(&manager, owner, &started.session);
    assert!(
        !session
            .watch_armed
            .load(std::sync::atomic::Ordering::SeqCst),
        "a refused read arms no watch"
    );
    // A screen read that waits for exit is refused before any side effect.
    assert!(
        manager
            .read(
                owner,
                &started.session,
                Cursors::default(),
                Duration::ZERO,
                true,
                View::Screen,
                Some(WatchUpdate::Arm(Duration::from_secs(5))),
            )
            .await
            .is_err()
    );
    assert!(
        !session
            .watch_armed
            .load(std::sync::atomic::Ordering::SeqCst),
        "a refused screen read arms no watch"
    );
    assert_eq!(manager.shutdown_and_wait().await, 0);
}

/// A write whose input was delivered must answer even if the process chose
/// that moment to exit and no watch can be armed any more.
#[tokio::test]
async fn a_write_answered_after_the_exit_still_succeeds() {
    let (_directory, runtime) = workspace();
    let manager = ProcessManager::new();
    let started = manager
        .start_now(
            &runtime,
            StartRequest {
                wait: Duration::from_secs(5),
                ..background("bot-1", "run-1", "owner-1", "true")
            },
        )
        .await
        .expect("the session starts");
    assert!(started.exited, "the process has already ended");
    let reply = manager
        .write(
            SessionOwner::Background {
                bot: "bot-1",
                owner_key: "owner-1",
            },
            &started.session,
            None,
            Some(crate::channel::ProcessSignal::Eof),
            Some(WatchUpdate::Arm(Duration::from_secs(5))),
        )
        .await
        .expect("a delivered write whose process ended still answers");
    assert!(reply.exited);
    assert_eq!(reply.watch_id, None, "an ended session cannot arm a watch");
    // The same holds for a read that reaches the ended session: it answers
    // the tail it read instead of failing on a watch it cannot arm.
    let read = manager
        .read(
            SessionOwner::Background {
                bot: "bot-1",
                owner_key: "owner-1",
            },
            &started.session,
            Cursors::default(),
            Duration::ZERO,
            false,
            View::Stream,
            Some(WatchUpdate::Arm(Duration::from_secs(5))),
        )
        .await
        .expect("a read that reaches an ended session still answers");
    assert!(read.exited);
    assert_eq!(read.watch_id, None);
    assert_eq!(manager.shutdown_and_wait().await, 0);
}

/// A silent armed watch waits for its own deadline instead of re-rendering
/// the screen every 100 ms; a new byte makes the marker stale again.
#[tokio::test]
async fn a_silent_watch_waits_for_its_deadline_instead_of_polling() {
    let (_directory, runtime) = workspace();
    let manager = ProcessManager::new();
    let started = manager
        .start_now(
            &runtime,
            StartRequest {
                watch: Some(WatchRequest {
                    idle: Duration::from_secs(30),
                    max_wait: Duration::from_secs(120),
                }),
                ..background("bot-1", "run-1", "owner-1", "sleep 30")
            },
        )
        .await
        .expect("the session starts");
    let session = internals(
        &manager,
        SessionOwner::Background {
            bot: "bot-1",
            owner_key: "owner-1",
        },
        &started.session,
    );
    let deadline = session
        .next_timer_deadline()
        .expect("the watch still has its maximum wait");
    assert!(
        deadline > tokio::time::Instant::now() + Duration::from_secs(100),
        "a silent watch waits for its own deadline, not a 100 ms render: {deadline:?}"
    );
    // A new byte marks the marker stale; one comparison clears it again.
    session.push(super::Stream::Stdout, b"tick");
    assert!(session.watch_dirty(), "a new byte makes the marker stale");
    let compared = tokio::time::Instant::now() + Duration::from_millis(200);
    assert!(
        session.service_watch(compared).is_none(),
        "one arrival is activity, not silence"
    );
    assert!(
        !session.watch_dirty(),
        "a compared marker is not rendered again"
    );
    assert_eq!(manager.shutdown_and_wait().await, 0);
}

/// Capacity pressure reclaims the requester's own retained exits, never
/// another owner's: a wake still inside its retention window must survive.
#[tokio::test]
async fn capacity_pressure_keeps_another_owners_retained_exit() {
    let (_directory, runtime) = workspace();
    let manager = ProcessManager::new();
    let mut running = Vec::new();
    for _ in 0..super::MAX_BACKGROUND_PER_OWNER_PER_BOT {
        running.push(
            manager
                .start_now(
                    &runtime,
                    background("bot-1", "run-1", "owner-1", "sleep 30"),
                )
                .await
                .expect("an owner's session starts"),
        );
    }
    let mut exited = Vec::new();
    for _ in 0..(super::MAX_BACKGROUND_PER_BOT - super::MAX_BACKGROUND_PER_OWNER_PER_BOT) {
        exited.push(
            manager
                .start_now(
                    &runtime,
                    background("bot-1", "run-1", "owner-2", "sleep 0.1"),
                )
                .await
                .expect("another owner's session starts"),
        );
    }
    for started in &exited {
        wait_for_background_exit(&manager, &started.session).await;
    }
    assert_eq!(running.len(), super::MAX_BACKGROUND_PER_OWNER_PER_BOT);
    // The Bot's background slots are full: one owner's live slots and another's retained exits.
    let refused = manager
        .start_now(
            &runtime,
            background("bot-1", "run-1", "owner-3", "sleep 30"),
        )
        .await
        .expect_err("an unrelated owner's retained exits keep the slots");
    assert!(refused.contains("background sessions"), "{refused}");
    // The owner whose own process exited may start again: its own retained
    // exit yields the slot, so its newest work is not blocked by its wake.
    manager
        .start_now(
            &runtime,
            background("bot-1", "run-1", "owner-2", "sleep 30"),
        )
        .await
        .expect("its own retained exit yields a slot");
    assert_eq!(manager.shutdown_and_wait().await, 0);
}
/// A reconnect that lands between recording an exit and publishing its
/// event must treat the exit as pending, not as a vanished session, or the
/// Space records an empty snapshot with the wake's deterministic id and
/// drops the real one.
#[tokio::test]
async fn a_sync_between_exit_and_publish_reports_a_pending_exit() {
    let (directory, runtime) = workspace();
    let manager = ProcessManager::new();
    let mut events = manager.attach_events();
    let started = manager
        .start_now(
            &runtime,
            background(
                "bot-1",
                "run-1",
                "owner-1",
                "printf 'exit snapshot\\n'; while [ ! -f ready ]; do sleep 0.01; done; exit 7",
            ),
        )
        .await
        .expect("the session starts");
    let (reached, release) = manager.pause_exit_publish_for_test(&started.session);
    let reached = reached.notified();
    tokio::pin!(reached);
    reached.as_mut().enable();
    std::fs::write(directory.path().join("ready"), b"go").expect("release the command");
    tokio::time::timeout(Duration::from_secs(10), reached)
        .await
        .expect("the exit paused before publishing");

    let sync = manager
        .sync_sessions()
        .into_iter()
        .find(|session| session.session == started.session)
        .expect("the session syncs");
    assert!(!sync.running, "the exit is recorded: {sync:?}");
    assert!(
        sync.has_pending_exit_event,
        "the recorded exit's event is not published yet: {sync:?}"
    );

    release.notify_one();
    let event = tokio::time::timeout(Duration::from_secs(10), events.recv())
        .await
        .expect("the exit event arrives")
        .expect("the event channel is open");
    let SessionEvent::Ended(ended) = event else {
        panic!("expected a ProcessEnded event, got {event:?}");
    };
    assert_eq!(ended.exit_code, Some(7));
    assert!(
        ended
            .snapshot
            .as_deref()
            .is_some_and(|snapshot| snapshot.contains("exit snapshot")),
        "the real snapshot, not an empty one, carries the exit: {ended:?}"
    );
    assert_eq!(manager.shutdown_and_wait().await, 0);
}

#[test]
fn watch_update_from_secs_with_max_clamps_to_adaptive_ceiling() {
    use super::{DEFAULT_WATCH_MAX_SECS, MAX_ADAPTIVE_WATCH_MAX_SECS, WatchUpdate};

    assert_eq!(
        WatchUpdate::from_secs_with_max(0, Some(3_600)),
        WatchUpdate::Disarm
    );
    assert_eq!(
        WatchUpdate::from_secs_with_max(30, None),
        WatchUpdate::Arm(Duration::from_secs(30))
    );
    assert_eq!(
        WatchUpdate::from_secs_with_max(30, Some(3_600)),
        WatchUpdate::ArmWithMax {
            idle: Duration::from_secs(30),
            max_wait: Duration::from_secs(MAX_ADAPTIVE_WATCH_MAX_SECS as u64),
        }
    );
    // Values clamp to [MIN_WATCH_MAX_SECS, MAX_ADAPTIVE_WATCH_MAX_SECS].
    assert_eq!(
        WatchUpdate::from_secs_with_max(30, Some(9_999)),
        WatchUpdate::ArmWithMax {
            idle: Duration::from_secs(30),
            max_wait: Duration::from_secs(MAX_ADAPTIVE_WATCH_MAX_SECS as u64),
        }
    );
    assert_eq!(
        WatchUpdate::from_secs_with_max(60, Some(1)),
        WatchUpdate::ArmWithMax {
            idle: Duration::from_secs(60),
            max_wait: Duration::from_secs(super::MIN_WATCH_MAX_SECS as u64),
        }
    );
    const {
        assert!(DEFAULT_WATCH_MAX_SECS < MAX_ADAPTIVE_WATCH_MAX_SECS);
    }
}
