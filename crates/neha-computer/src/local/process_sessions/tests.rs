use super::super::LocalRuntime;
use super::{
    Cursors, DEFAULT_MAX_BACKGROUND_PER_COMPUTER, MAX_RETAINED_EXITED_BACKGROUND,
    MAX_RUN_SESSIONS_PER_BOT, Owner, ProcessListReply, ProcessManager, SessionOwner, StartRequest,
    wait_for_exit, wait_for_pid,
};
use crate::channel::{ProcessReadView, ProcessSignal};
use std::time::Duration;

/// Builds a managed runtime inside one temporary workspace.
fn workspace() -> (tempfile::TempDir, LocalRuntime) {
    let directory = tempfile::tempdir().expect("a temporary directory");
    let runtime = LocalRuntime::new(directory.path()).expect("a managed runtime");
    (directory, runtime)
}

#[tokio::test]
async fn a_cursor_reads_each_byte_once() {
    let (_directory, runtime) = workspace();
    let manager = ProcessManager::new();
    let owner = Owner {
        bot: "bot-1",
        run: "run-1",
    };
    let reply = manager
        .start_now(
            &runtime,
            StartRequest {
                bot: owner.bot,
                run: owner.run,
                command: "printf 'one'; sleep 0.2; printf 'two'",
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
        .expect("the session starts");
    let mut cursors = Cursors::default();
    let mut text = reply.stdout.text.clone();
    cursors.stdout = reply.stdout.next_cursor;
    for _ in 0..20 {
        let reply = manager
            .read(
                owner,
                &reply.session,
                cursors,
                Duration::from_secs(5),
                false,
                ProcessReadView::Stream,
                None,
            )
            .await
            .expect("the session reads");
        text.push_str(&reply.stdout.text);
        cursors.stdout = reply.stdout.next_cursor;
        if reply.exited {
            break;
        }
    }
    assert_eq!(text, "onetwo");
    assert!(manager.list(owner).await.sessions[0].exited);
}

#[tokio::test]
async fn a_plain_shell_session_has_no_coding_conversation() {
    let (_directory, runtime) = workspace();
    let manager = ProcessManager::new();
    let owner = Owner {
        bot: "bot-1",
        run: "run-1",
    };
    let started = manager
        .start_now(
            &runtime,
            StartRequest {
                bot: owner.bot,
                run: owner.run,
                command: "sh -c 'echo hi'",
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
        .expect("the session starts");
    let turn = manager
        .conversation(owner, &started.session)
        .await
        .expect("the session reads");
    assert!(turn.is_none(), "a shell session has no coding conversation");
    let refused = manager
        .peek(owner, &started.session, ProcessReadView::Conversation)
        .await
        .expect_err("a conversation peek refuses a non-coding session");
    assert_eq!(
        refused,
        "this session does not run a recognized coding agent"
    );
    let refused = manager
        .read(
            owner,
            &started.session,
            Cursors::default(),
            Duration::from_millis(0),
            false,
            ProcessReadView::Conversation,
            None,
        )
        .await
        .expect_err("a non-coding conversation read is refused");
    assert_eq!(
        refused,
        "this session does not run a recognized coding agent"
    );
    let refused = manager
        .read(
            owner,
            &started.session,
            Cursors::default(),
            Duration::from_millis(0),
            true,
            ProcessReadView::Conversation,
            None,
        )
        .await
        .expect_err("a conversation read does not wait for exit");
    assert!(refused.contains("does not wait for exit"), "{refused}");
    let missing = manager
        .conversation(owner, "session-missing")
        .await
        .expect_err("an unknown session is refused");
    assert!(
        missing.contains("this Computer has no session"),
        "{missing}"
    );
}

/// A session that drives a coding agent answers its reduced conversation, and
/// the instruction the Bot wrote before the agent's first output is its prompt.
#[cfg(unix)]
#[tokio::test]
async fn a_coding_agent_session_answers_its_conversation_with_the_written_prompt() {
    use std::os::unix::fs::PermissionsExt as _;

    let (directory, runtime) = workspace();
    // The recognition reads the program's own name, so a shim at
    // `<dir>/dsh` stands in for the real agent without touching the machine's
    // PATH: it streams one completed turn whose reply is the instruction it
    // read, so the captured prompt and the reply both come from one write.
    let program = directory.path().join("dsh");
    std::fs::write(
        &program,
        concat!(
            "#!/bin/sh\n",
            "read -r prompt\n",
            "printf '%s\\n' \"{\\\"type\\\":\\\"session\\\",\\\"sessionId\\\":\\\"session-e2e\\\"}\"\n",
            "printf '%s\\n' \"{\\\"type\\\":\\\"text\\\",\\\"text\\\":\\\"$prompt\\\"}\"\n",
            "printf '%s\\n' \"{\\\"type\\\":\\\"final\\\",\\\"sessionId\\\":\\\"session-e2e\\\",\\\"reason\\\":{\\\"kind\\\":\\\"completed\\\"}}\"\n",
        ),
    )
    .expect("the shim is written");
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755))
        .expect("the shim is executable");
    let manager = ProcessManager::new();
    let owner = Owner {
        bot: "bot-1",
        run: "run-1",
    };
    let command = format!("{} --profile headless --json", program.display());
    let started = manager
        .start_now(
            &runtime,
            StartRequest {
                bot: owner.bot,
                run: owner.run,
                command: &command,
                cwd: None,
                pty: false,
                wait: Duration::from_millis(0),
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
        .expect("the session starts");
    manager
        .write(
            owner,
            &started.session,
            Some("fix the paste preview\n"),
            None,
            None,
        )
        .await
        .expect("the instruction is written");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while !manager.list(owner).await.sessions[0].exited {
        assert!(tokio::time::Instant::now() < deadline, "the agent ends");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let turn = manager
        .conversation(owner, &started.session)
        .await
        .expect("the session reads")
        .expect("the session drives a coding agent");
    assert_eq!(turn.agent_session_id.as_deref(), Some("session-e2e"));
    assert_eq!(turn.prompt.as_deref(), Some("fix the paste preview"));
    assert_eq!(turn.replies, vec!["fix the paste preview".to_owned()]);
    assert_eq!(
        turn.status,
        neha::coding_conversation::CodingTurnStatus::Completed
    );
    assert!(turn.reply_times.is_empty());
    let read = manager
        .read(
            owner,
            &started.session,
            Cursors::default(),
            Duration::from_millis(0),
            false,
            ProcessReadView::Conversation,
            None,
        )
        .await
        .expect("a conversation read answers");
    assert_eq!(read.conversation.as_ref(), Some(&turn));
    let peeked = manager
        .peek(owner, &started.session, ProcessReadView::Conversation)
        .await
        .expect("a conversation peek answers");
    assert_eq!(peeked.conversation, Some(turn));
    assert!(peeked.screen.is_none());
    assert_eq!(peeked.stdout.text, "");
}

#[tokio::test]
async fn an_exit_wakes_a_waiting_read() {
    let (_directory, runtime) = workspace();
    let manager = ProcessManager::new();
    let owner = Owner {
        bot: "bot-1",
        run: "run-1",
    };
    let started = manager
        .start_now(
            &runtime,
            StartRequest {
                bot: owner.bot,
                run: owner.run,
                command: "sleep 0.1",
                cwd: None,
                pty: false,
                wait: Duration::from_millis(0),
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
        .expect("the session starts");
    let started_at = std::time::Instant::now();
    let reply = manager
        .read(
            owner,
            &started.session,
            Cursors::default(),
            Duration::from_secs(10),
            false,
            ProcessReadView::Stream,
            None,
        )
        .await
        .expect("the session reads");
    assert!(reply.exited, "the exit wakes the read");
    assert!(
        started_at.elapsed() < Duration::from_secs(5),
        "the read returns when the process ends, not when its wait expires"
    );
}

#[tokio::test]
async fn a_session_past_the_bot_limit_is_refused() {
    let (_directory, runtime) = workspace();
    let manager = ProcessManager::new();
    let owner = Owner {
        bot: "bot-1",
        run: "run-1",
    };
    let mut sessions = Vec::new();
    for _ in 0..MAX_RUN_SESSIONS_PER_BOT {
        let reply = manager
            .start_now(
                &runtime,
                StartRequest {
                    bot: owner.bot,
                    run: owner.run,
                    command: "sleep 30",
                    cwd: None,
                    pty: false,
                    wait: Duration::from_millis(0),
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
            .expect("the session starts");
        sessions.push(reply.session);
    }
    let refused = manager
        .start_now(
            &runtime,
            StartRequest {
                bot: owner.bot,
                run: owner.run,
                command: "sleep 30",
                cwd: None,
                pty: false,
                wait: Duration::from_millis(0),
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
        .await;
    assert!(refused.is_err(), "a session past the bot limit is refused");
    for session in sessions {
        let _ = manager.stop(owner, &session, Cursors::default()).await;
    }
}

/// A background request for one owner, with the optional label the privacy
/// assertions check never reaches another Bot's refusal.
fn background_request<'a>(
    bot: &'a str,
    run: &'a str,
    owner_key: &'a str,
    command: &'a str,
    label: Option<&'a str>,
) -> StartRequest<'a> {
    StartRequest {
        bot,
        run,
        command,
        cwd: None,
        pty: false,
        wait: Duration::ZERO,
        env: &[],
        secret_files: &[],
        background: true,
        owner_key: Some(owner_key),
        label,
        notify_on_exit: false,
        watch: None,
        max_ttl: None,
        unwatched_idle_ttl: None,
    }
}

/// Waits until the manager reports one background session ended.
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

#[tokio::test]
async fn a_computer_background_limit_spans_bots_without_leaking_other_bots() {
    let (_directory, runtime) = workspace();
    let manager = ProcessManager::new().with_max_background_per_computer(2);
    let first = manager
        .start_now(
            &runtime,
            background_request(
                "bot-alpha",
                "run-alpha",
                "owner-alpha",
                "sleep 30",
                Some("alpha-secret-label"),
            ),
        )
        .await
        .expect("the first Bot's background session starts");
    let _second = manager
        .start_now(
            &runtime,
            background_request(
                "bot-beta",
                "run-beta",
                "owner-beta",
                "sleep 30",
                Some("beta-secret-label"),
            ),
        )
        .await
        .expect("the second Bot's background session starts");

    let refused = manager
        .start_now(
            &runtime,
            background_request("bot-gamma", "run-gamma", "owner-gamma", "sleep 30", None),
        )
        .await
        .expect_err("a third background session crosses the Computer limit");
    assert!(
        refused.contains("This Computer already has 2/2 running background processes")
            && refused.contains("none in this conversation")
            && refused.contains("Starts are not queued")
            && refused.contains("Do not sleep")
            && refused.contains("schedule_wake")
            && refused.contains("Activity -> Background processes")
            && refused.contains("(or raise the limit in Settings -> Computers)")
            && !refused.contains("wait for one to finish")
            && !refused.contains("Activity -> Computer"),
        "{refused}"
    );
    for leaked in [
        "bot-alpha",
        "bot-beta",
        "owner-alpha",
        "owner-beta",
        "alpha-secret",
        "beta-secret",
        "sleep 30",
        first.session.as_str(),
    ] {
        assert!(
            !refused.contains(leaked),
            "the refusal leaks {leaked:?}: {refused}"
        );
    }

    let listed = manager
        .list_for("bot-alpha", "run-alpha", Some("owner-alpha"), false)
        .await;
    assert_eq!(listed.computer_background_limit, Some(2));
    assert_eq!(manager.shutdown_and_wait().await, 0);
}

#[tokio::test]
async fn an_exited_background_process_releases_its_slot_and_keeps_its_output_readable() {
    let (_directory, runtime) = workspace();
    let manager = ProcessManager::new().with_max_background_per_computer(1);
    let exited = manager
        .start_now(
            &runtime,
            background_request(
                "bot-alpha",
                "run-alpha",
                "owner-alpha",
                "printf 'alpha-exited-output'",
                Some("alpha-secret-label"),
            ),
        )
        .await
        .expect("the first Bot's background session starts");
    wait_for_background_exit(&manager, &exited.session).await;

    // The exited process released its running slot immediately: another Bot
    // starts at the same limit without waiting for the retention window.
    manager
        .start_now(
            &runtime,
            background_request(
                "bot-beta",
                "run-beta",
                "owner-beta",
                "sleep 30",
                Some("beta-secret-label"),
            ),
        )
        .await
        .expect("an exited background process releases its running slot");

    let refused = manager
        .start_now(
            &runtime,
            background_request("bot-gamma", "run-gamma", "owner-gamma", "sleep 30", None),
        )
        .await
        .expect_err("the running background process still holds the slot");
    assert_eq!(
        refused,
        "This Computer already has 1/1 running background processes (none in this conversation, so process_stop here cannot free one). Starts are not queued. Do not sleep, poll, or bypass with '&'/'nohup'/'setsid'; call schedule_wake to retry later, use another available Computer, or tell the User they can stop a process in Activity -> Background processes (or raise the limit in Settings -> Computers)."
    );

    // The exited session's output stays readable while it is retained.
    let owner = SessionOwner::Background {
        bot: "bot-alpha",
        owner_key: "owner-alpha",
    };
    let reply = manager
        .read(
            owner,
            &exited.session,
            Cursors::default(),
            Duration::ZERO,
            false,
            ProcessReadView::Stream,
            None,
        )
        .await
        .expect("the exited session's output stays readable");
    assert_eq!(reply.stdout.text, "alpha-exited-output");
    assert!(
        manager
            .background_processes()
            .iter()
            .any(|info| info.session == exited.session && info.exited),
        "the exited session stays listed for output reads"
    );
    assert_eq!(manager.shutdown_and_wait().await, 0);
}

#[tokio::test]
async fn the_computer_background_limit_never_blocks_a_run_bound_session() {
    let (_directory, runtime) = workspace();
    let manager = ProcessManager::new().with_max_background_per_computer(1);
    manager
        .start_now(
            &runtime,
            background_request("bot-1", "run-1", "owner-1", "sleep 30", None),
        )
        .await
        .expect("the background session starts");
    let refused = manager
        .start_now(
            &runtime,
            background_request("bot-2", "run-2", "owner-2", "sleep 30", None),
        )
        .await
        .expect_err("another background session crosses the Computer limit");
    assert!(
        refused.contains("This Computer already has 1/1 running background processes"),
        "{refused}"
    );

    manager
        .start_now(
            &runtime,
            StartRequest {
                bot: "bot-1",
                run: "run-1",
                command: "sleep 30",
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
            },
        )
        .await
        .expect("a Run-bound session is not blocked by the background cap");
    assert_eq!(manager.shutdown_and_wait().await, 0);
}

#[tokio::test]
async fn the_background_limit_changes_live_without_stopping_running_processes() {
    let (_directory, runtime) = workspace();
    let manager = ProcessManager::new().with_max_background_per_computer(1);
    assert_eq!(manager.max_background_per_computer(), 1);
    let first = manager
        .start_now(
            &runtime,
            background_request("bot-1", "run-1", "owner-1", "sleep 30", None),
        )
        .await
        .expect("the first background session starts");
    manager
        .start_now(
            &runtime,
            background_request("bot-2", "run-2", "owner-2", "sleep 30", None),
        )
        .await
        .expect_err("the second session crosses the initial limit");

    // Raising the limit admits a new start immediately.
    manager.set_max_background_per_computer(2);
    assert_eq!(manager.max_background_per_computer(), 2);
    let second = manager
        .start_now(
            &runtime,
            background_request("bot-2", "run-2", "owner-2", "sleep 30", None),
        )
        .await
        .expect("the raised limit admits the second session");

    // Lowering the limit below the running count never stops an existing
    // session; it only refuses the next start.
    manager.set_max_background_per_computer(1);
    let running: Vec<_> = manager
        .sync_sessions()
        .into_iter()
        .filter(|session| session.running)
        .map(|session| session.session)
        .collect();
    assert!(running.contains(&first.session), "{running:?}");
    assert!(running.contains(&second.session), "{running:?}");
    let refused = manager
        .start_now(
            &runtime,
            background_request("bot-3", "run-3", "owner-3", "sleep 30", None),
        )
        .await
        .expect_err("the lowered limit refuses the next session");
    assert!(
        refused.contains("This Computer already has 1/1 running background processes"),
        "{refused}"
    );
    let listed = manager
        .list_for("bot-1", "run-1", Some("owner-1"), false)
        .await;
    assert_eq!(listed.computer_background_limit, Some(1));
    assert_eq!(manager.shutdown_and_wait().await, 0);
}

#[tokio::test]
async fn exited_background_retention_evicts_the_oldest_beyond_the_lru_cap() {
    let (directory, runtime) = workspace();
    let manager = ProcessManager::new();

    // One old exit held between recording its exit and publishing its wake:
    // eviction must skip it while `exit_pending` is set.
    let pending = manager
        .start_now(
            &runtime,
            background_request(
                "bot-pending",
                "run-pending",
                "owner-pending",
                "while [ ! -f ready ]; do sleep 0.01; done; printf 'pending-output'",
                None,
            ),
        )
        .await
        .expect("the pending-exit session starts");
    let (reached, release) = manager.pause_exit_publish_for_test(&pending.session);
    let reached = reached.notified();
    tokio::pin!(reached);
    reached.as_mut().enable();
    std::fs::write(directory.path().join("ready"), b"go").expect("release the command");
    tokio::time::timeout(Duration::from_secs(10), reached)
        .await
        .expect("the exit pauses before publishing");

    // One committed start whose answer was never queued stays protected as
    // unanswered.
    let mut unanswered_ticket = manager
        .reserve_background_start("bot-unanswered", "run-unanswered", "owner-unanswered", None)
        .expect("the unanswered start reserves");
    let unanswered = manager
        .start(
            &mut unanswered_ticket,
            &runtime,
            background_request(
                "bot-unanswered",
                "run-unanswered",
                "owner-unanswered",
                "printf 'unanswered-output'",
                None,
            ),
        )
        .await
        .expect("the unanswered start commits");
    wait_for_background_exit(&manager, &unanswered.session).await;

    // Fill the evictable pool past its cap; the oldest ordinary exit yields.
    let mut exited = Vec::new();
    for index in 0..=MAX_RETAINED_EXITED_BACKGROUND {
        let started = manager
            .start_now(
                &runtime,
                background_request(
                    "bot-retained",
                    "run-retained",
                    "owner-retained",
                    "true",
                    None,
                ),
            )
            .await
            .unwrap_or_else(|error| panic!("retained session {index} starts: {error}"));
        wait_for_background_exit(&manager, &started.session).await;
        exited.push(started.session);
    }
    assert_eq!(exited.len(), MAX_RETAINED_EXITED_BACKGROUND + 1);

    manager.reclaim_expired_background();
    let listed: Vec<String> = manager
        .background_processes()
        .into_iter()
        .map(|info| info.session)
        .collect();
    assert!(
        !listed.contains(&exited[0]),
        "the oldest exited background session is evicted beyond the LRU cap"
    );
    assert!(
        listed.contains(&exited[1]) && listed.contains(exited.last().unwrap()),
        "the newest retained exits stay readable"
    );
    assert!(
        listed.contains(&pending.session),
        "a session with an unpublished exit event is never evicted"
    );
    assert!(
        listed.contains(&unanswered.session),
        "a committed start whose answer is still owed is never evicted"
    );
    assert_eq!(
        listed.len(),
        MAX_RETAINED_EXITED_BACKGROUND + 2,
        "the protected records do not count toward the evictable pool"
    );

    release.notify_one();
    drop(unanswered_ticket);
    assert_eq!(manager.shutdown_and_wait().await, 0);
}

#[tokio::test]
async fn process_list_reply_defaults_old_json_and_reports_the_computer_limit() {
    let old: ProcessListReply = serde_json::from_str(r#"{"sessions":[]}"#)
        .expect("a listing from an older Computer still decodes");
    assert!(old.sessions.is_empty());
    assert_eq!(old.computer_background_limit, None);
    let encoded = serde_json::to_string(&ProcessListReply::default()).unwrap();
    assert!(
        !encoded.contains("computer_background_limit"),
        "a listing without a limit omits the key: {encoded}"
    );

    let (_directory, _runtime) = workspace();
    let default_manager = ProcessManager::new();
    assert_eq!(
        default_manager
            .list(Owner {
                bot: "bot-1",
                run: "run-1",
            })
            .await
            .computer_background_limit,
        Some(DEFAULT_MAX_BACKGROUND_PER_COMPUTER)
    );

    let manager = ProcessManager::new().with_max_background_per_computer(7);
    let owner = Owner {
        bot: "bot-1",
        run: "run-1",
    };
    assert_eq!(manager.list(owner).await.computer_background_limit, Some(7));
    let clamped = ProcessManager::new().with_max_background_per_computer(0);
    assert_eq!(clamped.list(owner).await.computer_background_limit, Some(1));
    assert_eq!(clamped.shutdown_and_wait().await, 0);
    let listed = manager
        .list_for("bot-1", "run-1", Some("owner-1"), false)
        .await;
    assert_eq!(listed.computer_background_limit, Some(7));
    let encoded = serde_json::to_string(&listed).unwrap();
    assert!(
        encoded.contains(r#""computer_background_limit":7"#),
        "the current listing carries its Computer limit: {encoded}"
    );
    assert_eq!(manager.shutdown_and_wait().await, 0);
}

#[tokio::test]
async fn a_stop_kills_the_whole_process_tree() {
    let (_directory, runtime) = workspace();
    let manager = ProcessManager::new();
    let owner = Owner {
        bot: "bot-1",
        run: "run-1",
    };
    let marker = _directory.path().join("alive");
    let ready = _directory.path().join("ready");
    let reply = manager
        .start_now(
            &runtime,
            StartRequest {
                bot: owner.bot,
                run: owner.run,
                command: &format!(
                    // A double fork detaches the descendant from the
                    // session's direct child chain on every one of this
                    // crate's Unix platforms; `setsid(1)` is not portable.
                    "( sh -c 'echo ready > {}; sleep 0.6; echo alive > {}' >/dev/null 2>&1 & ); sleep 30",
                    ready.display(),
                    marker.display()
                ),
                cwd: None,
        pty: false,
                wait: Duration::from_millis(0),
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
        .expect("the session starts");
    // Wait until the descendant exists before stopping: the stop kills the
    // tree it can observe, and a process forked after that snapshot is the
    // kernel's race, not the session's.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while !ready.exists() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the session's descendant starts"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    manager
        .stop(owner, &reply.session, Cursors::default())
        .await
        .expect("the session stops");
    tokio::time::sleep(Duration::from_millis(900)).await;
    assert!(
        !marker.exists(),
        "a stopped session leaves no descendant alive, including one in its own session"
    );
}

#[tokio::test]
async fn an_eof_signal_closes_a_pipe_session_input() {
    let (_directory, runtime) = workspace();
    let manager = ProcessManager::new();
    let owner = Owner {
        bot: "bot-1",
        run: "run-1",
    };
    let reply = manager
        .start_now(
            &runtime,
            StartRequest {
                bot: owner.bot,
                run: owner.run,
                command: "cat",
                cwd: None,
                pty: false,
                wait: Duration::from_millis(0),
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
        .expect("the session starts");
    manager
        .write(owner, &reply.session, Some("hello\n"), None, None)
        .await
        .expect("the session receives input");
    manager
        .write(owner, &reply.session, None, Some(ProcessSignal::Eof), None)
        .await
        .expect("the session receives end-of-file");
    let mut cursors = Cursors::default();
    let mut text = String::new();
    for _ in 0..20 {
        let reply = manager
            .read(
                owner,
                &reply.session,
                cursors,
                Duration::from_secs(5),
                false,
                ProcessReadView::Stream,
                None,
            )
            .await
            .expect("the session reads");
        text.push_str(&reply.stdout.text);
        cursors.stdout = reply.stdout.next_cursor;
        if reply.exited {
            break;
        }
    }
    assert_eq!(text, "hello\n");
}

#[cfg(unix)]
#[test]
fn a_windows_pipe_interrupt_says_that_it_ended_the_session() {
    assert!(
        super::interrupt_note(true, false).is_some_and(|note| note.contains("process tree")),
        "the Model must hear that the interrupt ended the session"
    );
    assert!(
        super::interrupt_note(true, true).is_none(),
        "a terminal delivers Ctrl-C through its line discipline"
    );
    assert!(
        super::interrupt_note(false, false).is_none(),
        "a Unix pipe session's process group receives SIGINT"
    );
    assert!(
        super::signal_note(true, false, ProcessSignal::Eof).is_none(),
        "an end-of-file ends no tree, so its answer carries no termination note"
    );
    assert!(
        super::signal_note(true, false, ProcessSignal::Interrupt).is_some(),
        "only the interrupt announces the tree ending"
    );
}

/// Two managers never make the same session id: the Space keys its
/// records by id, so a reconnect's session must not overwrite a record
/// and a withheld window the previous connection left behind.
#[tokio::test]
async fn managers_with_different_scopes_never_share_an_id() {
    let (_directory, runtime) = workspace();
    let first = ProcessManager::with_scope("computer-a");
    let second = ProcessManager::with_scope("computer-b");
    let request = || StartRequest {
        bot: "bot-1",
        run: "run-1",
        command: "true",
        cwd: None,
        pty: false,
        wait: Duration::from_millis(0),
        env: &[],
        secret_files: &[],
        background: false,
        owner_key: None,
        label: None,
        notify_on_exit: false,
        watch: None,
        max_ttl: None,
        unwatched_idle_ttl: None,
    };
    let a = first
        .start_now(&runtime, request())
        .await
        .expect("the start");
    let b = second
        .start_now(&runtime, request())
        .await
        .expect("the start");
    assert!(a.session.starts_with("computer-a-"), "{a:?}");
    assert!(b.session.starts_with("computer-b-"), "{b:?}");
    assert_ne!(a.session, b.session, "two managers share an id");
}

/// A cancelled Run takes its session records with it: unread output,
/// private files, and slots must not outlive the Run whose Model will
/// never read them.
#[tokio::test]
async fn a_cancelled_run_leaves_no_session_records() {
    let (_directory, runtime) = workspace();
    let manager = ProcessManager::new();
    let owner = Owner {
        bot: "bot-1",
        run: "run-1",
    };
    let mut started = Vec::new();
    for _ in 0..3 {
        let reply = manager
            .start_now(
                &runtime,
                StartRequest {
                    bot: owner.bot,
                    run: owner.run,
                    command: "sleep 30",
                    cwd: None,
                    pty: false,
                    wait: Duration::from_millis(0),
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
            .expect("the session starts");
        started.push(reply.session);
    }
    assert_eq!(manager.list(owner).await.sessions.len(), 3);
    manager.cancel_run(owner);
    assert!(
        manager.list(owner).await.sessions.is_empty(),
        "a cancelled Run's records are removed at once"
    );
    assert!(
        manager.session(owner.into(), &started[0]).is_err(),
        "a removed session can no longer be named"
    );
}

/// A Cancel is part of the start's transaction, not only a branch its
/// task happens to poll first. Served while the start waits for its first
/// output, it reaches the start through the manager alone: the process is
/// killed, the commit refuses, and no record stays.
#[tokio::test]
async fn a_cancel_before_the_commit_rolls_the_start_back() {
    let (directory, runtime) = workspace();
    let manager = ProcessManager::new();
    let mut events = manager.attach_events();
    let owner = Owner {
        bot: "bot-1",
        run: "run-1",
    };
    let pid_file = directory.path().join("pid");
    let mut ticket = manager
        .reserve_start(owner.bot, owner.run, Some(9))
        .expect("the slot is reserved");
    let command = format!("echo $$ > '{}'; exec sleep 30", pid_file.display());
    let starting = manager.start(
        &mut ticket,
        &runtime,
        StartRequest {
            bot: owner.bot,
            run: owner.run,
            command: &command,
            cwd: None,
            pty: false,
            wait: Duration::from_secs(2),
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
    );
    tokio::pin!(starting);
    // The start runs until it waits for output; the reader serves the
    // Cancel for its request then.
    let cancel = async {
        let pid = wait_for_pid(&pid_file).await;
        manager.cancel_request(9);
        pid
    };
    let (started, pid) = tokio::join!(starting, cancel);
    let refused = started.expect_err("a cancelled start never commits");
    assert!(refused.contains("cancelled"), "{refused}");
    assert_eq!(
        manager.starts_in_flight(),
        0,
        "the refused start leaves no reserved record"
    );
    assert!(
        manager.list(owner).await.sessions.is_empty(),
        "no session is registered"
    );
    wait_for_exit(pid).await;
    // Join every supervisor before judging the event channel: waiting on
    // the PID alone leaves the finish task's publish racing this check.
    let _ = manager.shutdown_and_wait().await;
    assert!(
        events.try_recv().is_err(),
        "a cancelled start the Space never learned must emit no ghost exit"
    );
}

/// A Run end that cancels a start before its answer also discards the
/// uncommitted session: no ghost exit may reach the next connection.
#[tokio::test]
async fn a_run_end_cancels_an_uncommitted_start_without_a_ghost_exit() {
    let (directory, runtime) = workspace();
    let manager = ProcessManager::new();
    let mut events = manager.attach_events();
    let owner = Owner {
        bot: "bot-1",
        run: "run-1",
    };
    let pid_file = directory.path().join("pid");
    let mut ticket = manager
        .reserve_start(owner.bot, owner.run, Some(9))
        .expect("the slot is reserved");
    let command = format!("echo $$ > '{}'; exec sleep 30", pid_file.display());
    let starting = manager.start(
        &mut ticket,
        &runtime,
        StartRequest {
            bot: owner.bot,
            run: owner.run,
            command: &command,
            cwd: None,
            pty: false,
            wait: Duration::from_secs(2),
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
    );
    tokio::pin!(starting);
    let cancel = async {
        let pid = wait_for_pid(&pid_file).await;
        manager.cancel_run(owner);
        pid
    };
    let (started, pid) = tokio::join!(starting, cancel);
    assert!(started.is_err(), "a Run-cancelled start never commits");
    wait_for_exit(pid).await;
    let _ = manager.shutdown_and_wait().await;
    assert!(
        events.try_recv().is_err(),
        "a Run-cancelled uncommitted start emits no ghost exit"
    );
}

/// A Cancel served after the commit and before the answer is queued
/// refuses that answer and rolls the committed session back. The Space
/// never hears the session's id, so nothing could have stopped it later.
#[tokio::test]
async fn a_cancel_after_the_commit_refuses_the_answer() {
    let (directory, runtime) = workspace();
    let manager = ProcessManager::new();
    let owner = Owner {
        bot: "bot-1",
        run: "run-1",
    };
    let pid_file = directory.path().join("pid");
    let mut ticket = manager
        .reserve_start(owner.bot, owner.run, Some(9))
        .expect("the slot is reserved");
    let reply = manager
        .start(
            &mut ticket,
            &runtime,
            StartRequest {
                bot: owner.bot,
                run: owner.run,
                command: &format!(
                    "echo $$ > '{}'; echo ready; exec sleep 30",
                    pid_file.display()
                ),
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
        .expect("the start commits once its first output arrives");
    assert!(!reply.exited, "the committed session is running");
    let pid = wait_for_pid(&pid_file).await;
    assert_eq!(
        manager.list(owner).await.sessions.len(),
        1,
        "the committed session is registered"
    );
    // The reader serves the Cancel now: after the commit, before the
    // answer is queued.
    manager.cancel_request(9);
    let mut queued = false;
    assert!(
        !ticket.answer(false, || {
            queued = true;
            true
        }),
        "the answer of a cancelled start is refused"
    );
    assert!(!queued, "the Space never receives the session's id");
    assert!(
        manager.list(owner).await.sessions.is_empty(),
        "the committed session is rolled back"
    );
    assert_eq!(manager.starts_in_flight(), 0);
    wait_for_exit(pid).await;
}

/// Reclaiming a finished, fully read session happens before the concurrent
/// limit is judged, so eight finished sessions cannot block the next one.
#[tokio::test]
async fn finished_sessions_are_reclaimed_before_the_limit_is_judged() {
    let (_directory, runtime) = workspace();
    let manager = ProcessManager::new();
    let owner = Owner {
        bot: "bot-1",
        run: "run-1",
    };
    for _ in 0..MAX_RUN_SESSIONS_PER_BOT {
        manager
            .start_now(
                &runtime,
                StartRequest {
                    bot: owner.bot,
                    run: owner.run,
                    command: "true",
                    cwd: None,
                    pty: false,
                    wait: Duration::from_millis(0),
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
            .expect("the session starts");
    }
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let listed = manager.list(owner).await.sessions;
        if listed.len() == MAX_RUN_SESSIONS_PER_BOT && listed.iter().all(|info| info.exited) {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "every finished session records its exit"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let next = manager
        .start_now(
            &runtime,
            StartRequest {
                bot: owner.bot,
                run: owner.run,
                command: "true",
                cwd: None,
                pty: false,
                wait: Duration::from_millis(0),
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
        .await;
    assert!(
        next.is_ok(),
        "a finished session no longer holds a slot: {next:?}"
    );
}

/// The private files a session's command reads end with the command, even
/// while its record waits for a later read.
#[tokio::test]
async fn an_exited_session_releases_its_private_files() {
    let (_directory, runtime) = workspace();
    let manager = ProcessManager::new();
    let owner = Owner {
        bot: "bot-1",
        run: "run-1",
    };
    let reply = manager
        .start_now(
            &runtime,
            StartRequest {
                bot: owner.bot,
                run: owner.run,
                // The command lingers after printing, so the file is
                // observably present while it runs and gone after it ends.
                command: "printf '%s' \"$NEHA_TEST_SECRET\"; sleep 1",
                cwd: None,
                pty: false,
                wait: Duration::from_secs(5),
                env: &[],
                secret_files: &[("NEHA_TEST_SECRET".to_owned(), "delivered-value".to_owned())],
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
        .expect("the session starts");
    let path = reply.stdout.text.trim().to_owned();
    assert!(
        std::path::Path::new(&path).exists(),
        "the command reads its private file while it runs: {path:?}"
    );
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while !manager.list(owner).await.sessions[0].exited {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the session's command exits"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(
        !std::path::Path::new(&path).exists(),
        "the exit removes the private file: {path:?}"
    );
}

/// Two concurrent readers of one session are serialized: the same boundary
/// may be retried, and the next boundary read after it still succeeds.
#[tokio::test]
async fn concurrent_reads_of_one_session_keep_their_protocol_state() {
    let (_directory, runtime) = workspace();
    let manager = ProcessManager::new();
    let owner = Owner {
        bot: "bot-1",
        run: "run-1",
    };
    let started = manager
        .start_now(
            &runtime,
            StartRequest {
                bot: owner.bot,
                run: owner.run,
                command: "printf 'hello'; sleep 1",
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
        .expect("the session starts");
    let cursor = Cursors {
        stdout: started.stdout.next_cursor,
        stderr: 0,
    };
    let (left, right) = tokio::join!(
        manager.read(
            owner,
            &started.session,
            cursor,
            Duration::ZERO,
            false,
            ProcessReadView::Stream,
            None
        ),
        manager.read(
            owner,
            &started.session,
            cursor,
            Duration::ZERO,
            false,
            ProcessReadView::Stream,
            None
        ),
    );
    let left = left.expect("the first same-cursor read answers");
    let right = right.expect("the second same-cursor read answers");
    // Both answers name the same boundary; a following read from it is
    // still legal rather than permanently refused.
    let next = left.stdout.next_cursor.max(right.stdout.next_cursor);
    manager
        .read(
            owner,
            &started.session,
            Cursors {
                stdout: next,
                stderr: 0,
            },
            Duration::from_secs(1),
            false,
            ProcessReadView::Stream,
            None,
        )
        .await
        .expect("the answered boundary remains readable");
    let _ = manager
        .stop(
            owner,
            &started.session,
            Cursors {
                stdout: next,
                stderr: 0,
            },
        )
        .await;
}

/// A retry of the boundary the previous request named and the next read
/// may run concurrently; serialization keeps both legal.
#[tokio::test]
async fn a_retry_and_the_next_read_keep_their_boundaries() {
    let (_directory, runtime) = workspace();
    let manager = ProcessManager::new();
    let owner = Owner {
        bot: "bot-1",
        run: "run-1",
    };
    let started = manager
        .start_now(
            &runtime,
            StartRequest {
                bot: owner.bot,
                run: owner.run,
                command: "printf 'hello'; sleep 1",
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
        .expect("the session starts");
    let first = manager
        .read(
            owner,
            &started.session,
            Cursors {
                stdout: started.stdout.next_cursor,
                stderr: 0,
            },
            Duration::ZERO,
            false,
            ProcessReadView::Stream,
            None,
        )
        .await
        .expect("the first read answers");
    let retry = Cursors {
        stdout: started.stdout.next_cursor,
        stderr: 0,
    };
    let next = Cursors {
        stdout: first.stdout.next_cursor,
        stderr: 0,
    };
    let (left, right) = tokio::join!(
        manager.read(
            owner,
            &started.session,
            retry,
            Duration::ZERO,
            false,
            ProcessReadView::Stream,
            None
        ),
        manager.read(
            owner,
            &started.session,
            next,
            Duration::ZERO,
            false,
            ProcessReadView::Stream,
            None
        ),
    );
    left.expect("the retried boundary answers");
    let right = right.expect("the next boundary answers");
    manager
        .read(
            owner,
            &started.session,
            Cursors {
                stdout: right.stdout.next_cursor,
                stderr: 0,
            },
            Duration::ZERO,
            false,
            ProcessReadView::Stream,
            None,
        )
        .await
        .expect("the committed boundary remains readable");
    let _ = manager
        .stop(
            owner,
            &started.session,
            Cursors {
                stdout: right.stdout.next_cursor,
                stderr: 0,
            },
        )
        .await;
}

/// An interrupt sent after the leader was reaped must not signal a reused
/// process id. It answers that the session ended, and a live probe process
/// proves no stray signal path ran.
#[cfg(unix)]
#[tokio::test]
#[allow(unsafe_code)]
async fn an_interrupt_after_the_session_ended_sends_no_signal() {
    let (_directory, runtime) = workspace();
    let manager = ProcessManager::new();
    let owner = Owner {
        bot: "bot-1",
        run: "run-1",
    };
    let reply = manager
        .start_now(
            &runtime,
            StartRequest {
                bot: owner.bot,
                run: owner.run,
                command: "true",
                cwd: None,
                pty: false,
                wait: Duration::from_millis(0),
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
        .expect("the session starts");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while !manager.list(owner).await.sessions[0].exited {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the session's command exits"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let mut probe = std::process::Command::new("sleep")
        .arg("5")
        .spawn()
        .expect("a probe process starts");
    let probe_pid = probe.id();
    let interrupted = manager
        .write(
            owner,
            &reply.session,
            None,
            Some(ProcessSignal::Interrupt),
            None,
        )
        .await;
    let alive = {
        // SAFETY: the probe is this test's live child.
        (unsafe { libc::kill(probe_pid as i32, 0) }) == 0
    };
    let _ = probe.kill();
    let _ = probe.wait();
    let error = interrupted.expect_err("an ended session refuses the interrupt");
    assert!(error.contains("ended"), "{error}");
    assert!(alive, "the probe process was not signalled");
}

/// Windows has no terminal for a managed session: the request falls back
/// to pipes, the answer says so, and the session still reads what it is
/// written.
#[cfg(windows)]
#[tokio::test]
async fn a_terminal_request_runs_on_windows_conpty() {
    let (_directory, runtime) = workspace();
    let manager = ProcessManager::new();
    let owner = Owner {
        bot: "bot-1",
        run: "run-1",
    };
    let reply = manager
        .start_now(
            &runtime,
            StartRequest {
                bot: owner.bot,
                run: owner.run,
                command: "$line = [Console]::ReadLine(); Write-Output \"ECHO:$line\"",
                cwd: None,
                pty: true,
                wait: Duration::from_secs(2),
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
        .expect("the session starts on ConPTY");
    assert!(
        reply.pty,
        "the session has a ConPTY terminal: {:?}",
        reply.note
    );
    assert!(
        reply.note.is_none(),
        "unexpected fallback note: {:?}",
        reply.note
    );
    manager
        .write(owner, &reply.session, Some("xenon\r\n"), None, None)
        .await
        .expect("the session receives input");
    let mut cursors = Cursors::default();
    let mut text = reply.stdout.text.clone();
    for _ in 0..20 {
        let reply = manager
            .read(
                owner,
                &reply.session,
                cursors,
                Duration::from_secs(5),
                false,
                ProcessReadView::Stream,
                None,
            )
            .await
            .expect("the session reads");
        text.push_str(&reply.stdout.text);
        cursors.stdout = reply.stdout.next_cursor;
        if reply.exited {
            break;
        }
    }
    assert!(text.contains("ECHO:xenon"), "missing ConPTY echo: {text:?}");
}

/// A Windows leader that exits leaves its background child to the
/// session's Job: the exit closes the Job, and kill-on-close ends the
/// child. The child names itself first, so its end is observed rather than
/// assumed.
#[cfg(windows)]
#[tokio::test]
async fn an_ended_windows_session_ends_its_descendants() {
    let (directory, runtime) = workspace();
    let manager = ProcessManager::new();
    let owner = Owner {
        bot: "bot-1",
        run: "run-1",
    };
    let pid_file = directory.path().join("grandchild.pid");
    let helper = directory.path().join("grandchild.ps1");
    let quoted_pid = format!("'{}'", pid_file.display().to_string().replace('\'', "''"));
    std::fs::write(
        &helper,
        format!(
            "[IO.File]::WriteAllText({quoted_pid}, [string]$PID)\n\
             Start-Sleep -Seconds 60\n"
        ),
    )
    .expect("write grandchild helper");
    // `start "" /b` detaches the grandchild so the session's leader exits at
    // once after the grandchild records its PID, leaving only the closed Job
    // to end the descendant.
    let command = format!(
        "cmd.exe /d /c start \"\" /b pwsh.exe -NoLogo -NoProfile -File \"{}\"; \
         while (-not (Test-Path -LiteralPath {quoted_pid})) {{ Start-Sleep -Milliseconds 20 }}; \
         exit 0",
        helper.display()
    );
    let started = manager
        .start_now(
            &runtime,
            StartRequest {
                bot: owner.bot,
                run: owner.run,
                command: &command,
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
        .expect("the session starts");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while !manager.list(owner).await.sessions[0].exited {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the session's leader exits at once (stdout={:?}, stderr={:?})",
            started.stdout.text,
            started.stderr.text
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let pid = wait_for_pid(&pid_file).await;
    wait_for_exit(pid).await;
}

/// A Windows session's Job is closed when the wait observes the leader's
/// exit, so kill-on-close ends the descendants the wait cannot see.
#[cfg(windows)]
#[tokio::test]
async fn an_ended_windows_session_closes_its_job() {
    let (_directory, runtime) = workspace();
    let manager = ProcessManager::new();
    let owner = Owner {
        bot: "bot-1",
        run: "run-1",
    };
    let reply = manager
        .start_now(
            &runtime,
            StartRequest {
                bot: owner.bot,
                run: owner.run,
                command: "exit 0",
                cwd: None,
                pty: false,
                wait: Duration::from_millis(0),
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
        .expect("the session starts");
    let session = manager
        .session(owner.into(), &reply.session)
        .expect("the session is registered");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while !session.exited() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the session's command exits"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(
        session
            .job
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .is_none(),
        "the exit closed the session's job"
    );
}

/// An exit releases a session's permission to signal. Its leader has been
/// reaped, so its process id and the process group named after it can
/// belong to an unrelated process; a later stop, cancel, or drop must not
/// signal them.
#[tokio::test]
async fn an_ended_session_releases_its_permission_to_signal() {
    let (_directory, runtime) = workspace();
    let manager = ProcessManager::new();
    let owner = Owner {
        bot: "bot-1",
        run: "run-1",
    };
    let started = manager
        .start_now(
            &runtime,
            StartRequest {
                bot: owner.bot,
                run: owner.run,
                command: "sleep 0.2",
                cwd: None,
                pty: false,
                wait: Duration::from_millis(0),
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
        .expect("the session starts");
    let session = manager
        .session(owner.into(), &started.session)
        .expect("the session is in the registry");
    assert!(session.is_armed(), "a live session may signal its tree");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while !session.exited() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the session's leader exits"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(
        !session.is_armed(),
        "an ended session sends no signal for a reused process id"
    );
    let stopped = manager
        .stop(owner, &started.session, Cursors::default())
        .await;
    assert!(
        stopped.is_ok(),
        "the stop finds the ended session: {stopped:?}"
    );
}

/// A parent that exits at once leaves a background child that no 200 ms
/// sample ever saw, still in the leader's process group. The group is
/// ended with the leader, before the leader is reaped, so the child does
/// not outlive the session.
#[cfg(target_os = "macos")]
#[tokio::test]
async fn a_session_whose_leader_exits_at_once_ends_its_unobserved_group() {
    let (directory, runtime) = workspace();
    let manager = ProcessManager::new();
    let owner = Owner {
        bot: "bot-1",
        run: "run-1",
    };
    let pid_file = directory.path().join("pid");
    // The parent names the child before it exits, so the test never races
    // a group kill that is already doing its job: the child is in the
    // leader's process group, which is what the end sweeps.
    let command = format!("sleep 30 & echo $! > \"{}\"; exit 0", pid_file.display());
    manager
        .start_now(
            &runtime,
            StartRequest {
                bot: owner.bot,
                run: owner.run,
                // The parent exits before a sample can see the child it
                // leaves behind in its process group.
                command: &command,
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
        .expect("the session starts");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while !manager.list(owner).await.sessions[0].exited {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the session's leader exits at once"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    // The child names itself once it has started; the session's end has
    // already killed it by then.
    let pid = wait_for_pid(&pid_file).await;
    wait_for_exit(pid).await;
}

/// A signal path that cannot read its leader's identity neither signals
/// nor gives up: one unreadable answer leaves the session armed, sends
/// nothing, and the stop that follows still ends the process.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn an_unreadable_identity_keeps_the_session_armed() {
    let (directory, runtime) = workspace();
    let manager = ProcessManager::new();
    let owner = Owner {
        bot: "bot-1",
        run: "run-1",
    };
    let pid_file = directory.path().join("pid");
    let command = format!("echo $$ > '{}'; exec sleep 30", pid_file.display());
    let started = manager
        .start_now(
            &runtime,
            StartRequest {
                bot: owner.bot,
                run: owner.run,
                command: &command,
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
            },
        )
        .await
        .expect("the session starts");
    let pid = wait_for_pid(&pid_file).await;
    let session = manager
        .session(owner.into(), &started.session)
        .expect("the session is registered");
    assert!(session.is_armed());
    // The platform fails to answer the next identity query.
    let _fail_queries = manager.fail_next_identity_queries(1);
    session.kill();
    assert!(
        session.is_armed(),
        "a query that failed is not a process that ended"
    );
    assert!(
        super::process_alive(pid),
        "no signal went to a process the Computer could not vouch for"
    );
    // The next attempt reads the identity and ends the tree.
    let stopped = manager
        .stop(owner, &started.session, Cursors::default())
        .await
        .expect("the session stops");
    assert!(stopped.exited, "the stop ends the process");
    wait_for_exit(pid).await;
}

/// A kill the platform could not confirm is not lost. With nobody asking
/// again, the task that holds the leader retries it on its own, and the
/// tree ends once the platform answers.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_kill_that_could_not_be_confirmed_is_retried_by_the_supervisor() {
    let (directory, runtime) = workspace();
    let manager = ProcessManager::new();
    let owner = Owner {
        bot: "bot-1",
        run: "run-1",
    };
    let pid_file = directory.path().join("pid");
    let command = format!("echo $$ > '{}'; exec sleep 30", pid_file.display());
    let started = manager
        .start_now(
            &runtime,
            StartRequest {
                bot: owner.bot,
                run: owner.run,
                command: &command,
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
            },
        )
        .await
        .expect("the session starts");
    let pid = wait_for_pid(&pid_file).await;
    let session = manager
        .session(owner.into(), &started.session)
        .expect("the session is registered");
    // The platform fails the request that asks (`kill`) and the first query
    // the supervising task makes, so the delay before the kill is the
    // retry timer's rather than a query that happened to succeed.
    let _fail_queries = manager.fail_next_identity_queries(3);
    session.kill();
    assert!(session.is_armed(), "a failed query disarms nothing");
    assert!(super::process_alive(pid), "nothing was signalled");
    // Nobody asks again: the session's own task retries the kill.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while !manager.list(owner).await.sessions[0].exited {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the retried kill ends the leader"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    wait_for_exit(pid).await;
}

/// A session may only signal a leader it can name. When the platform
/// cannot read the identity at the spawn, the start is refused and the
/// child it made is ended through the handle, before it runs any command.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_start_whose_leader_cannot_be_identified_is_refused() {
    let (directory, runtime) = workspace();
    let manager = ProcessManager::new();
    let owner = Owner {
        bot: "bot-1",
        run: "run-1",
    };
    let pid_file = directory.path().join("pid");
    let command = format!("echo $$ > '{}'; exec sleep 30", pid_file.display());
    let _fail_queries = manager.fail_next_identity_queries(1);
    let refused = manager
        .start_now(
            &runtime,
            StartRequest {
                bot: owner.bot,
                run: owner.run,
                command: &command,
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
            },
        )
        .await;
    let error = refused.expect_err("a leader that cannot be named is refused");
    assert!(error.contains("identity"), "{error}");
    assert!(manager.list(owner).await.sessions.is_empty());
    assert_eq!(manager.starts_in_flight(), 0);
    // The start returns only after the leader is reaped and its group is
    // signalled again. The command may have run long enough to name
    // itself; whatever it named is gone.
    tokio::time::sleep(Duration::from_millis(200)).await;
    if let Ok(named) = std::fs::read_to_string(&pid_file)
        && let Ok(pid) = named.trim().parse::<u32>()
    {
        wait_for_exit(pid).await;
    }
}

/// A stop whose grace runs out keeps the record of a leader that may
/// still be running: the record is what lets a later stop, the Run's end,
/// or the channel's end reach it. The process here is simply one the
/// platform cannot be asked about for the whole grace.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_stop_that_times_out_keeps_the_record_of_a_live_leader() {
    let (directory, runtime) = workspace();
    let manager = ProcessManager::new();
    let owner = Owner {
        bot: "bot-1",
        run: "run-1",
    };
    let pid_file = directory.path().join("pid");
    let command = format!("echo $$ > '{}'; exec sleep 30", pid_file.display());
    let started = manager
        .start_now(
            &runtime,
            StartRequest {
                bot: owner.bot,
                run: owner.run,
                command: &command,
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
            },
        )
        .await
        .expect("the session starts");
    let pid = wait_for_pid(&pid_file).await;
    // More unreadable answers than the stop and the supervisor ask for
    // within the grace.
    let fail_queries = manager.fail_next_identity_queries(1_000);
    // Advance the stop grace deterministically under paused Tokio time once
    // the child pid is live so this test does not spend 2s sleeping on wall
    // clock.
    tokio::time::pause();
    let stopped = manager
        .stop(owner, &started.session, Cursors::default())
        .await
        .expect("the stop answers");
    tokio::time::resume();
    assert!(!stopped.exited, "no signal reached the leader");
    assert!(super::process_alive(pid));
    assert_eq!(
        manager.list(owner).await.sessions.len(),
        1,
        "a leader that may still be running keeps its record"
    );
    // Once the platform answers again, the next stop ends it and the
    // record goes.
    drop(fail_queries);
    let stopped = manager
        .stop(owner, &started.session, Cursors::default())
        .await
        .expect("the session stops");
    assert!(stopped.exited, "the stop ends the process");
    assert!(manager.list(owner).await.sessions.is_empty());
    wait_for_exit(pid).await;
}

/// A Worker session runs without bubblewrap, so a descendant that moves
/// to its own process group would outlive the session. The session's
/// leader is a subreaper wrapper: when the command ends, its exit trap
/// kills the orphans it adopted, so the leader's exit means the whole
/// tree ended.
#[cfg(target_os = "linux")]
#[tokio::test]
#[allow(unsafe_code)]
async fn a_worker_session_that_exits_ends_its_reparented_tree() {
    let directory = tempfile::tempdir().expect("a temporary directory");
    let runtime = LocalRuntime::worker(directory.path()).expect("a worker runtime");
    let manager = ProcessManager::new();
    let owner = Owner {
        bot: "bot-1",
        run: "run-1",
    };
    let pid_file = directory.path().join("child.pid");
    let command = format!(
        "( sh -c 'echo $$ > {}; exec sleep 300' & ); while [ ! -s {} ]; do :; done; echo done",
        pid_file.display(),
        pid_file.display()
    );
    manager
        .start_now(
            &runtime,
            StartRequest {
                bot: owner.bot,
                run: owner.run,
                command: &command,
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
        .expect("the session starts");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while !manager.list(owner).await.sessions[0].exited {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the session's leader exits"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let child: u32 = std::fs::read_to_string(&pid_file)
        .expect("the descendant named itself")
        .trim()
        .parse()
        .expect("a process id");
    let alive = std::path::Path::new(&format!("/proc/{child}")).exists();
    if alive {
        // SAFETY: the pid is the descendant this test started; it is
        // killed so a failure leaves no test process behind.
        unsafe { libc::kill(child as i32, libc::SIGKILL) };
    }
    assert!(
        !alive,
        "the leader's exit ended the reparented descendant {child}"
    );
}

/// A multi-byte character that falls on a page boundary of an ended
/// stream is carried to the next page, not replaced: the two halves of a
/// secret must still match when the text is joined.
#[cfg(unix)]
#[tokio::test]
async fn a_multibyte_character_across_a_page_boundary_survives_an_ended_stream() {
    let (_directory, runtime) = workspace();
    let manager = ProcessManager::new();
    let owner = Owner {
        bot: "bot-1",
        run: "run-1",
    };
    let started = manager
        .start_now(
            &runtime,
            StartRequest {
                bot: owner.bot,
                run: owner.run,
                // 16383 bytes put the three-byte middle character's first
                // byte at the 16 KiB page boundary.
                command: "dd if=/dev/zero bs=16383 count=1 2>/dev/null | tr '\\000' a; \
                          printf '\\344\\270\\255\\346\\226\\207'; \
                          dd if=/dev/zero bs=100 count=1 2>/dev/null | tr '\\000' b",
                cwd: None,
                pty: false,
                wait: Duration::from_millis(0),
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
        .expect("the session starts");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while !manager.list(owner).await.sessions[0].exited {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the process ends within the test's deadline"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let mut cursors = Cursors::default();
    let mut text = String::new();
    let mut first_page = None;
    let mut reads = 0;
    loop {
        reads += 1;
        assert!(reads < 6, "the pages reach their end");
        let reply = manager
            .read(
                owner,
                &started.session,
                cursors,
                Duration::ZERO,
                false,
                ProcessReadView::Stream,
                None,
            )
            .await
            .expect("the session reads");
        if first_page.is_none() {
            first_page = Some(reply.stdout.clone());
        }
        text.push_str(&reply.stdout.text);
        cursors.stdout = reply.stdout.next_cursor;
        if reply.stdout.at_end {
            break;
        }
    }
    let first = first_page.expect("a first page");
    assert_eq!(
        first.next_cursor, 16_383,
        "the incomplete character stays for the next page: {first:?}"
    );
    assert!(
        !first.at_end,
        "a closed stream with unread bytes is not at its end"
    );
    assert!(
        !first.text.contains('\u{fffd}'),
        "an incomplete character is not replaced mid-stream"
    );
    assert_eq!(
        text,
        format!("{}中文{}", "a".repeat(16_383), "b".repeat(100)),
        "every byte and character reaches the caller unchanged"
    );
}

/// The true end of a stream may flush an incomplete sequence, because no
/// later page can complete it.
#[cfg(unix)]
#[tokio::test]
async fn an_incomplete_sequence_at_the_true_end_is_replaced() {
    let (_directory, runtime) = workspace();
    let manager = ProcessManager::new();
    let owner = Owner {
        bot: "bot-1",
        run: "run-1",
    };
    let started = manager
        .start_now(
            &runtime,
            StartRequest {
                bot: owner.bot,
                run: owner.run,
                // The first two bytes of a three-byte character, and then
                // the process ends.
                command: "printf '\\344\\270'",
                cwd: None,
                pty: false,
                wait: Duration::from_millis(0),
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
        .expect("the session starts");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while !manager.list(owner).await.sessions[0].exited {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the process ends within the test's deadline"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let reply = manager
        .read(
            owner,
            &started.session,
            Cursors::default(),
            Duration::ZERO,
            false,
            ProcessReadView::Stream,
            None,
        )
        .await
        .expect("the session reads");
    assert!(reply.stdout.at_end, "the true end reports itself");
    assert_eq!(reply.stdout.text, "\u{fffd}");
    assert_eq!(reply.stdout.next_cursor, 2, "the bytes are not re-read");
}

/// A process that ended may still have pages of unread output. Only the
/// stream's end marker may tell a reader no more output can arrive, so a
/// process that wrote more than one page keeps answering them after its
/// exit without pretending each answer is the end.
#[cfg(unix)]
#[tokio::test]
async fn an_ended_process_answers_unread_pages_without_the_end_marker() {
    let (_directory, runtime) = workspace();
    let manager = ProcessManager::new();
    let owner = Owner {
        bot: "bot-1",
        run: "run-1",
    };
    let started = manager
        .start_now(
            &runtime,
            StartRequest {
                bot: owner.bot,
                run: owner.run,
                command: "dd if=/dev/zero bs=40960 count=1 2>/dev/null | tr '\\000' a",
                cwd: None,
                pty: false,
                wait: Duration::from_millis(0),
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
        .expect("the session starts");
    // Read only after the exit is recorded: the daemon then holds every
    // byte the process wrote, and no later byte can arrive.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while !manager.list(owner).await.sessions[0].exited {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the process ends within the test's deadline"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let mut cursors = Cursors::default();
    let mut text = String::new();
    let mut reads = 0;
    let mut ended_before_end = false;
    loop {
        reads += 1;
        assert!(reads < 6, "the pages reach their end");
        let reply = manager
            .read(
                owner,
                &started.session,
                cursors,
                Duration::ZERO,
                false,
                ProcessReadView::Stream,
                None,
            )
            .await
            .expect("the session reads");
        assert!(reply.exited, "the process already ended");
        ended_before_end |= reply.exited && !reply.stdout.at_end;
        text.push_str(&reply.stdout.text);
        cursors.stdout = reply.stdout.next_cursor;
        if reply.stdout.at_end {
            break;
        }
    }
    assert!(ended_before_end, "an ended process still owes output");
    assert_eq!(reads, 3, "three 16 KiB pages: two full, one partial");
    assert_eq!(text.len(), 40960, "every byte reaches the caller");
    assert!(
        text.bytes().all(|byte| byte == b'a'),
        "no page is duplicated or reordered"
    );
}

/// An invalid byte stops its page there: the bytes after it wait for the
/// next page, so that page is not the stream's end even though the
/// process already ended and the page took in every remaining byte.
#[cfg(unix)]
#[tokio::test]
async fn an_invalid_byte_does_not_mark_its_page_as_the_end() {
    let (_directory, runtime) = workspace();
    let manager = ProcessManager::new();
    let owner = Owner {
        bot: "bot-1",
        run: "run-1",
    };
    let started = manager
        .start_now(
            &runtime,
            StartRequest {
                bot: owner.bot,
                run: owner.run,
                // `x`, one byte that is no character, then `y`.
                command: "printf 'x\\377y'",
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
        .expect("the session starts");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while !manager.list(owner).await.sessions[0].exited {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the process ends within the test's deadline"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let mut cursors = Cursors::default();
    let mut pages = Vec::new();
    loop {
        assert!(pages.len() < 4, "the pages reach their end");
        let reply = manager
            .read(
                owner,
                &started.session,
                cursors,
                Duration::ZERO,
                false,
                ProcessReadView::Stream,
                None,
            )
            .await
            .expect("the session reads");
        cursors.stdout = reply.stdout.next_cursor;
        let ended = reply.stdout.at_end;
        pages.push(reply.stdout);
        if ended {
            break;
        }
    }
    assert_eq!(pages[0].text, "x\u{fffd}", "the invalid byte is replaced");
    assert_eq!(pages[0].next_cursor, 2, "`y` stays for the next page");
    assert!(
        !pages[0].at_end,
        "a page that stopped before the last byte is not the end"
    );
    assert_eq!(pages[1].text, "y");
    assert_eq!(pages[1].next_cursor, 3);
    assert!(
        pages[1].at_end,
        "the page that reaches the last byte is the end"
    );
}

/// A cursor past the stream's end names no byte this session produced; it
/// is refused instead of underflowing the retained slice.
#[tokio::test]
async fn a_cursor_beyond_the_stream_is_refused() {
    let (_directory, runtime) = workspace();
    let manager = ProcessManager::new();
    let owner = Owner {
        bot: "bot-1",
        run: "run-1",
    };
    let started = manager
        .start_now(
            &runtime,
            StartRequest {
                bot: owner.bot,
                run: owner.run,
                command: "printf hi",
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
        .expect("the session starts");
    let refused = manager
        .read(
            owner,
            &started.session,
            Cursors {
                stdout: 1_000,
                stderr: 0,
            },
            Duration::ZERO,
            false,
            ProcessReadView::Stream,
            None,
        )
        .await;
    assert!(
        refused
            .as_ref()
            .is_err_and(|error| error.contains("cursor")),
        "a cursor past the end is refused: {refused:?}"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn a_terminal_session_reads_input_and_stops_on_interrupt() {
    let (_directory, runtime) = workspace();
    let manager = ProcessManager::new();
    let owner = Owner {
        bot: "bot-1",
        run: "run-1",
    };
    let reply = manager
        .start_now(
            &runtime,
            StartRequest {
                bot: owner.bot,
                run: owner.run,
                // Block inside a shell builtin `read` instead of spawning
                // `sleep 30`: on `dash`, Ctrl-C arriving in the fork-before-exec
                // window for `sleep` is caught by dash's WCE handler and wiped
                // by execve, leaving `sleep 30` alive.
                command: "read line; echo got:$line; read hold",
                cwd: None,
                pty: true,
                wait: Duration::from_millis(50),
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
    assert!(reply.pty, "the session really runs on a terminal");
    manager
        .write(owner, &reply.session, Some("hello\n"), None, None)
        .await
        .expect("the session receives input");

    let mut cursors = Cursors {
        stdout: reply.stdout.next_cursor,
        stderr: reply.stderr.next_cursor,
    };
    let mut text = reply.stdout.text.clone();
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while !text.contains("got:hello") && std::time::Instant::now() < deadline {
        let reply = manager
            .read(
                owner,
                &reply.session,
                cursors,
                Duration::from_secs(5),
                false,
                ProcessReadView::Stream,
                None,
            )
            .await
            .expect("the session reads");
        text.push_str(&reply.stdout.text);
        text.push_str(&reply.stderr.text);
        cursors.stdout = reply.stdout.next_cursor;
        cursors.stderr = reply.stderr.next_cursor;
    }
    assert!(
        text.contains("got:hello"),
        "the terminal echoes the input: {text:?}"
    );
    manager
        .write(
            owner,
            &reply.session,
            None,
            Some(ProcessSignal::Interrupt),
            None,
        )
        .await
        .expect("the interrupt reaches the session");
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    let mut exited = false;
    while std::time::Instant::now() < deadline {
        let reply = manager
            .read(
                owner,
                &reply.session,
                cursors,
                Duration::from_secs(5),
                false,
                ProcessReadView::Stream,
                None,
            )
            .await
            .expect("the session reads");
        cursors.stdout = reply.stdout.next_cursor;
        cursors.stderr = reply.stderr.next_cursor;
        if reply.exited {
            exited = true;
            break;
        }
    }
    assert!(exited, "the interrupt ends the session");
    let _ = manager.stop(owner, &reply.session, cursors).await;
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn concurrent_stop_wakes_a_blocked_long_wait_read_immediately() {
    let dir = tempfile::tempdir().unwrap();
    let runtime = LocalRuntime::managed(dir.path().to_path_buf()).unwrap();
    let manager = std::sync::Arc::new(ProcessManager::new());
    let owner = Owner {
        bot: "bot-stop-wake",
        run: "run-stop-wake",
    };
    let started = manager
        .start_now(
            &runtime,
            StartRequest {
                bot: owner.bot,
                run: owner.run,
                command: "exec sleep 30",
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
            },
        )
        .await
        .expect("session starts");
    let cursors = Cursors {
        stdout: started.stdout.next_cursor,
        stderr: started.stderr.next_cursor,
    };
    let read_manager = std::sync::Arc::clone(&manager);
    let read_session = started.session.clone();
    let reader = tokio::spawn(async move {
        read_manager
            .read(
                Owner {
                    bot: "bot-stop-wake",
                    run: "run-stop-wake",
                },
                &read_session,
                cursors,
                Duration::from_secs(30),
                false,
                ProcessReadView::Stream,
                None,
            )
            .await
    });
    // Give the reader a moment to acquire `read_lock` and enter `wait_for_output`.
    tokio::time::sleep(Duration::from_millis(50)).await;
    let begin = std::time::Instant::now();
    let stopped = tokio::time::timeout(
        Duration::from_secs(5),
        manager.stop(owner, &started.session, cursors),
    )
    .await
    .expect("stop must not block behind a 30s read wait")
    .expect("stop succeeds");
    let read_reply = tokio::time::timeout(Duration::from_secs(5), reader)
        .await
        .expect("blocked read wakes promptly")
        .expect("reader task finishes")
        .expect("read succeeds");
    assert!(stopped.exited);
    assert!(read_reply.exited);
    assert!(
        begin.elapsed() < Duration::from_secs(5),
        "stop waited {:?}",
        begin.elapsed()
    );
}

#[cfg(unix)]
#[tokio::test]
async fn wait_for_exit_waits_past_intermediate_output_and_returns_on_exit() {
    let (_directory, runtime) = workspace();
    let manager = ProcessManager::new();
    let owner = Owner {
        bot: "bot-wfe",
        run: "run-wfe",
    };
    let started = manager
        .start_now(
            &runtime,
            StartRequest {
                bot: owner.bot,
                run: owner.run,
                command: "printf 'step1\\n'; sleep 0.15; printf 'step2\\n'; exit 7",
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
            },
        )
        .await
        .expect("session starts");
    let cursors = Cursors {
        stdout: started.stdout.next_cursor,
        stderr: started.stderr.next_cursor,
    };
    let begin = std::time::Instant::now();
    let reply = manager
        .read(
            owner,
            &started.session,
            cursors,
            Duration::from_secs(10),
            true,
            ProcessReadView::Stream,
            None,
        )
        .await
        .expect("wait_for_exit read succeeds");
    let combined = format!("{}{}", started.stdout.text, reply.stdout.text);
    assert!(reply.exited, "must wait until process exits: {reply:?}");
    assert_eq!(reply.exit_code, Some(7));
    assert!(combined.contains("step1"), "{combined:?}");
    assert!(combined.contains("step2"), "{combined:?}");
    assert!(
        begin.elapsed() < Duration::from_secs(5),
        "must return promptly on natural exit, waited {:?}",
        begin.elapsed()
    );
}

#[cfg(unix)]
#[tokio::test]
async fn wait_for_exit_returns_buffered_output_when_deadline_expires() {
    let (_directory, runtime) = workspace();
    let manager = ProcessManager::new();
    let owner = Owner {
        bot: "bot-wfe-timeout",
        run: "run-wfe-timeout",
    };
    let started = manager
        .start_now(
            &runtime,
            StartRequest {
                bot: owner.bot,
                run: owner.run,
                command: "printf 'still-working\\n'; exec sleep 30",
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
            },
        )
        .await
        .expect("session starts");
    let cursors = Cursors {
        stdout: started.stdout.next_cursor,
        stderr: started.stderr.next_cursor,
    };
    let reply = manager
        .read(
            owner,
            &started.session,
            cursors,
            Duration::from_millis(200),
            true,
            ProcessReadView::Stream,
            None,
        )
        .await
        .expect("wait_for_exit timeout returns reply");
    assert!(!reply.exited, "long process has not exited yet: {reply:?}");
    let combined = format!("{}{}", started.stdout.text, reply.stdout.text);
    assert!(combined.contains("still-working"), "{combined:?}");
    let _ = manager
        .stop(
            owner,
            &started.session,
            Cursors {
                stdout: reply.stdout.next_cursor,
                stderr: reply.stderr.next_cursor,
            },
        )
        .await;
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn concurrent_stop_wakes_wait_for_exit_read_immediately() {
    let dir = tempfile::tempdir().unwrap();
    let runtime = LocalRuntime::managed(dir.path().to_path_buf()).unwrap();
    let manager = std::sync::Arc::new(ProcessManager::new());
    let owner = Owner {
        bot: "bot-wfe-stop",
        run: "run-wfe-stop",
    };
    let started = manager
        .start_now(
            &runtime,
            StartRequest {
                bot: owner.bot,
                run: owner.run,
                command: "printf 'started\\n'; exec sleep 30",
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
            },
        )
        .await
        .expect("session starts");
    let cursors = Cursors {
        stdout: started.stdout.next_cursor,
        stderr: started.stderr.next_cursor,
    };
    let read_manager = std::sync::Arc::clone(&manager);
    let read_session = started.session.clone();
    let reader = tokio::spawn(async move {
        read_manager
            .read(
                Owner {
                    bot: "bot-wfe-stop",
                    run: "run-wfe-stop",
                },
                &read_session,
                cursors,
                Duration::from_secs(300),
                true,
                ProcessReadView::Stream,
                None,
            )
            .await
    });
    tokio::time::sleep(Duration::from_millis(50)).await;
    let begin = std::time::Instant::now();
    let stopped = tokio::time::timeout(
        Duration::from_secs(5),
        manager.stop(owner, &started.session, cursors),
    )
    .await
    .expect("stop must not block behind a 300s wait_for_exit read")
    .expect("stop succeeds");
    let read_reply = tokio::time::timeout(Duration::from_secs(5), reader)
        .await
        .expect("wait_for_exit read wakes promptly on stop")
        .expect("reader task finishes")
        .expect("read succeeds");
    assert!(stopped.exited);
    assert!(read_reply.exited);
    assert!(
        begin.elapsed() < Duration::from_secs(5),
        "stop waited {:?}",
        begin.elapsed()
    );
}

#[cfg(unix)]
#[tokio::test]
async fn invalid_cursor_fails_fast_without_waiting_for_exit() {
    let (_directory, runtime) = workspace();
    let manager = ProcessManager::new();
    let owner = Owner {
        bot: "bot-invalid-cursor",
        run: "run-invalid-cursor",
    };
    let started = manager
        .start_now(
            &runtime,
            StartRequest {
                bot: owner.bot,
                run: owner.run,
                command: "exec sleep 30",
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
            },
        )
        .await
        .expect("session starts");
    let invalid = Cursors {
        stdout: started.stdout.next_cursor + 42,
        stderr: 0,
    };
    let begin = std::time::Instant::now();
    let result = manager
        .read(
            owner,
            &started.session,
            invalid,
            Duration::from_secs(300),
            true,
            ProcessReadView::Stream,
            None,
        )
        .await;
    let error = result.expect_err("invalid cursor must be refused");
    assert!(error.contains("cursor"), "{error}");
    assert!(
        begin.elapsed() < Duration::from_secs(1),
        "invalid cursor waited {:?} instead of failing fast",
        begin.elapsed()
    );
    let _ = manager
        .stop(
            owner,
            &started.session,
            Cursors {
                stdout: started.stdout.next_cursor,
                stderr: started.stderr.next_cursor,
            },
        )
        .await;
}

#[cfg(unix)]
fn install_script(directory: &std::path::Path, name: &str, body: &str) -> std::path::PathBuf {
    use std::os::unix::fs::PermissionsExt as _;

    let path = directory.join(name);
    std::fs::write(&path, body).expect("the helper script is written");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))
        .expect("the helper script is executable");
    path
}

#[cfg(unix)]
fn write_agy_transcript(root: &std::path::Path, id: &str, body: &str) {
    let path = root
        .join(".gemini")
        .join("antigravity-cli")
        .join("brain")
        .join(id)
        .join(".system_generated")
        .join("logs")
        .join("transcript.jsonl");
    std::fs::create_dir_all(path.parent().expect("a parent")).expect("a transcript directory");
    std::fs::write(path, body).expect("a transcript file");
}

#[cfg(unix)]
#[tokio::test]
async fn a_resumed_agent_session_reads_the_transcript_increment_while_running_and_after_exit() {
    let (root, runtime) = workspace();
    let script_dir = tempfile::tempdir().expect("a script directory");
    let script = install_script(
        script_dir.path(),
        "agy",
        concat!(
            "#!/bin/sh\n",
            "dir=\"$HOME/.gemini/antigravity-cli/brain/agy-int-1/.system_generated/logs\"\n",
            "mkdir -p \"$dir\"\n",
            "printf '%s\\n' '{\"type\":\"USER_INPUT\",\"conversation_id\":\"agy-int-1\",\"created_at\":\"2026-12-30T12:00:00Z\",\"content\":\"<USER_REQUEST>Fresh running prompt.</USER_REQUEST>\"}' >> \"$dir/transcript.jsonl\"\n",
            "sleep 0.4\n",
            "printf '%s\\n' '{\"type\":\"PLANNER_RESPONSE\",\"conversation_id\":\"agy-int-1\",\"status\":\"DONE\",\"created_at\":\"2026-12-30T12:00:05Z\",\"content\":\"Fresh final reply.\"}' >> \"$dir/transcript.jsonl\"\n",
        ),
    );
    write_agy_transcript(
        runtime.workspace(),
        "agy-int-1",
        &(0..6)
            .map(|index| {
                format!(
                    "{{\"type\":\"USER_INPUT\",\"conversation_id\":\"agy-int-1\",\"created_at\":\"2026-12-30T10:0{index}:00Z\",\"content\":\"PRIVATE_OLD_{index}\"}}\n"
                )
            })
            .collect::<String>(),
    );
    let manager = ProcessManager::new();
    let owner = Owner {
        bot: "bot-1",
        run: "run-1",
    };
    let command = format!(
        "{} --resume agy-int-1 -p '$(cat $WS/task.txt)'",
        script.display()
    );
    let started = manager
        .start_now(
            &runtime,
            StartRequest {
                bot: owner.bot,
                run: owner.run,
                command: &command,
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
            },
        )
        .await
        .expect("the agent session starts");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    let running = loop {
        let turn = manager
            .conversation(owner, &started.session)
            .await
            .expect("the conversation reads")
            .expect("the session drives a coding agent");
        if turn.prompt.as_deref() == Some("Fresh running prompt.") {
            break turn;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the transcript prompt lands"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    };
    assert_eq!(
        running.status,
        neha::coding_conversation::CodingTurnStatus::Running
    );
    assert!(running.replies.is_empty());
    assert!(!running.live_replies_unavailable);
    assert!(!format!("{running:?}").contains("PRIVATE_OLD"));

    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while !manager.list(owner).await.sessions[0].exited {
        assert!(tokio::time::Instant::now() < deadline, "the agent ends");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let exited = manager
        .conversation(owner, &started.session)
        .await
        .expect("the conversation reads")
        .expect("the session drives a coding agent");
    assert_eq!(
        exited.status,
        neha::coding_conversation::CodingTurnStatus::Completed
    );
    assert_eq!(exited.replies, vec!["Fresh final reply.".to_owned()]);
    let reply_at: neha::time::Timestamp = "2026-12-30T12:00:05Z".parse().unwrap();
    assert_eq!(exited.reply_times, vec![Some(reply_at)]);
    assert_eq!(exited.agent_session_id.as_deref(), Some("agy-int-1"));
    assert!(!exited.live_replies_unavailable);
    assert!(!exited.no_turn_recorded);
    assert!(!format!("{exited:?}").contains("PRIVATE_OLD"));
    manager.shutdown_and_wait().await;
    drop(root);
}

#[cfg(unix)]
#[tokio::test]
async fn a_resumed_agent_that_writes_nothing_marks_no_turn_recorded() {
    let (_root, runtime) = workspace();
    let script_dir = tempfile::tempdir().expect("a script directory");
    let script = install_script(script_dir.path(), "agy", "#!/bin/sh\nexit 0\n");
    write_agy_transcript(
        runtime.workspace(),
        "agy-int-empty",
        "{\"type\":\"USER_INPUT\",\"conversation_id\":\"agy-int-empty\",\"created_at\":\"2026-12-30T10:00:00Z\",\"content\":\"OLD\"}\n",
    );
    let manager = ProcessManager::new();
    let owner = Owner {
        bot: "bot-1",
        run: "run-1",
    };
    let command = format!(
        "{} --resume agy-int-empty --dangerously-skip-permissions -p '$(cat $WS/task.txt)'",
        script.display()
    );
    let started = manager
        .start_now(
            &runtime,
            StartRequest {
                bot: owner.bot,
                run: owner.run,
                command: &command,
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
        .expect("the agent session starts");
    let turn = manager
        .conversation(owner, &started.session)
        .await
        .expect("the conversation reads")
        .expect("the session drives a coding agent");
    assert!(turn.no_turn_recorded);
    assert_eq!(turn.prompt, None);
    assert_eq!(turn.prompt_source.as_deref(), Some("task.txt"));
    assert!(turn.replies.is_empty());
    assert_eq!(turn.agent_session_id.as_deref(), Some("agy-int-empty"));
    assert_eq!(
        turn.status,
        neha::coding_conversation::CodingTurnStatus::Completed
    );
    manager.shutdown_and_wait().await;
}

#[cfg(unix)]
#[tokio::test]
async fn a_fresh_agent_session_binds_only_its_new_transcript_file() {
    let (_root, runtime) = workspace();
    let script_dir = tempfile::tempdir().expect("a script directory");
    let script = install_script(
        script_dir.path(),
        "agy",
        concat!(
            "#!/bin/sh\n",
            "base=\"$HOME/.gemini/antigravity-cli\"\n",
            "dir=\"$base/brain/agy-int-new/.system_generated/logs\"\n",
            "mkdir -p \"$dir\"\n",
            "printf '{\"conversationId\":\"agy-int-new\",\"workspace\":\"%s\"}\\n' \"$HOME\" > \"$base/history.jsonl\"\n",
            "printf '%s\\n' '{\"type\":\"USER_INPUT\",\"conversation_id\":\"agy-int-new\",\"created_at\":\"2026-12-30T12:00:00Z\",\"content\":\"<USER_REQUEST>Fresh transcript prompt.</USER_REQUEST>\"}' > \"$dir/transcript.jsonl\"\n",
            "printf '%s\\n' '{\"type\":\"PLANNER_RESPONSE\",\"conversation_id\":\"agy-int-new\",\"status\":\"DONE\",\"created_at\":\"2026-12-30T12:00:05Z\",\"content\":\"Fresh transcript reply.\"}' >> \"$dir/transcript.jsonl\"\n",
        ),
    );
    write_agy_transcript(
        runtime.workspace(),
        "old-private",
        "{\"type\":\"USER_INPUT\",\"conversation_id\":\"old-private\",\"created_at\":\"2026-12-30T10:00:00Z\",\"content\":\"PRIVATE_OLD_TURN\"}\n",
    );
    let manager = ProcessManager::new();
    let owner = Owner {
        bot: "bot-1",
        run: "run-1",
    };
    let command = format!("{} -p \"Fresh command prompt.\"", script.display());
    let started = manager
        .start_now(
            &runtime,
            StartRequest {
                bot: owner.bot,
                run: owner.run,
                command: &command,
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
        .expect("the fresh agent session starts");
    let turn = manager
        .conversation(owner, &started.session)
        .await
        .expect("the conversation reads")
        .expect("the session drives a coding agent");
    assert_eq!(turn.agent_session_id.as_deref(), Some("agy-int-new"));
    assert_eq!(turn.prompt.as_deref(), Some("Fresh transcript prompt."));
    assert_eq!(turn.replies, vec!["Fresh transcript reply.".to_owned()]);
    assert!(!turn.no_turn_recorded);
    assert!(!format!("{turn:?}").contains("PRIVATE_OLD"));
    manager.shutdown_and_wait().await;
}

#[cfg(unix)]
#[tokio::test]
async fn a_symlinked_transcript_is_never_read_by_a_session() {
    let (_root, runtime) = workspace();
    let script_dir = tempfile::tempdir().expect("a script directory");
    let script = install_script(script_dir.path(), "agy", "#!/bin/sh\nexit 0\n");
    let external = tempfile::tempdir().expect("an external directory");
    let target = external.path().join("secret.jsonl");
    std::fs::write(
        &target,
        "{\"type\":\"PLANNER_RESPONSE\",\"conversation_id\":\"agy-int-sym\",\"created_at\":\"2026-12-30T12:00:05Z\",\"content\":\"SYMLINK_SECRET_REPLY\"}\n",
    )
    .expect("a secret file");
    let link = runtime
        .workspace()
        .join(".gemini")
        .join("antigravity-cli")
        .join("brain")
        .join("agy-int-sym")
        .join(".system_generated")
        .join("logs")
        .join("transcript.jsonl");
    std::fs::create_dir_all(link.parent().expect("a parent")).expect("a directory");
    std::os::unix::fs::symlink(&target, &link).expect("a symlink");
    let manager = ProcessManager::new();
    let owner = Owner {
        bot: "bot-1",
        run: "run-1",
    };
    let command = format!(
        "{} --resume agy-int-sym -p \"Safe command prompt.\"",
        script.display()
    );
    let started = manager
        .start_now(
            &runtime,
            StartRequest {
                bot: owner.bot,
                run: owner.run,
                command: &command,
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
        .expect("the session starts");
    let turn = manager
        .conversation(owner, &started.session)
        .await
        .expect("the conversation reads")
        .expect("the session drives a coding agent");
    assert!(!format!("{turn:?}").contains("SYMLINK_SECRET"));
    assert!(!turn.no_turn_recorded);
    assert_eq!(turn.agent_session_id.as_deref(), Some("agy-int-sym"));
    manager.shutdown_and_wait().await;
}
