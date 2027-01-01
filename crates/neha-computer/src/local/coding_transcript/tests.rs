use super::*;
use neha::coding_transcript::{MAX_TRANSCRIPT_TURN_BYTES, merge_stream_and_transcript};
use std::time::UNIX_EPOCH;

fn managed_runtime() -> (tempfile::TempDir, LocalRuntime) {
    let directory = tempfile::tempdir().expect("a temporary directory");
    let runtime = LocalRuntime::new(directory.path()).expect("a managed runtime");
    (directory, runtime)
}

fn at(text: &str) -> Timestamp {
    text.parse().expect("a timestamp")
}

fn agy_path(root: &Path, id: &str) -> PathBuf {
    root.join(".gemini")
        .join("antigravity-cli")
        .join("brain")
        .join(id)
        .join(".system_generated")
        .join("logs")
        .join("transcript.jsonl")
}

fn agy_full_path(root: &Path, id: &str) -> PathBuf {
    root.join(".gemini")
        .join("antigravity-cli")
        .join("brain")
        .join(id)
        .join(".system_generated")
        .join("logs")
        .join("transcript_full.jsonl")
}

fn write_agy_file(root: &Path, id: &str, content: &str) {
    let path = agy_path(root, id);
    std::fs::create_dir_all(path.parent().expect("a parent")).expect("a directory");
    std::fs::write(&path, content).expect("a transcript");
}

fn agy_turn(start: &str, end: &str, prompt: &str, reply: &str) -> String {
    format!(
        "{{\"type\":\"USER_INPUT\",\"conversation_id\":\"agy-resume-1\",\"created_at\":\"{start}\",\"content\":\"<USER_REQUEST>{prompt}</USER_REQUEST>\"}}\n\
         {{\"type\":\"PLANNER_RESPONSE\",\"conversation_id\":\"agy-resume-1\",\"status\":\"DONE\",\"created_at\":\"{end}\",\"content\":\"{reply}\"}}\n"
    )
}

fn private_history() -> String {
    let mut content = String::new();
    for index in 0..10 {
        content.push_str(&agy_turn(
            &format!("2026-12-30T10:{index:02}:00Z"),
            &format!("2026-12-30T10:{index:02}:30Z"),
            &format!("PRIVATE_OLD_TURN_{index}"),
            &format!("PRIVATE_OLD_REPLY_{index}"),
        ));
    }
    content
}

fn compress_frame(text: &str) -> Vec<u8> {
    ruzstd::encoding::compress_to_vec(
        text.as_bytes(),
        ruzstd::encoding::CompressionLevel::Uncompressed,
    )
}

#[tokio::test]
async fn resume_watermark_reads_only_bytes_after_the_spawn_offset() {
    let (_directory, runtime) = managed_runtime();
    let root = runtime.workspace().to_path_buf();
    let old = private_history();
    write_agy_file(&root, "agy-resume-1", &old);
    let path = agy_path(&root, "agy-resume-1");
    let activities = TranscriptActivityRegistry::new();
    let tracker = runtime
        .prepare_transcript(
            "agy --resume agy-resume-1 -p \"task\"",
            None,
            &[],
            Arc::clone(&activities),
            "proc-1",
        )
        .await
        .expect("a coding agent tracker");
    {
        let state = tracker.state.lock().unwrap();
        assert_eq!(state.offset, old.len() as u64);
        assert!(state.bound_path.is_some());
    }
    let stream = CodingConversationTurn::default();
    let empty = tracker.observe(&stream, true).await;
    let slice = empty.slice.expect("a readable empty increment");
    assert_eq!(slice.prompt, None);
    assert!(slice.replies.is_empty());
    assert_eq!(slice.session_id.as_deref(), Some("agy-resume-1"));

    let mut updated = old.clone();
    updated.push_str(&agy_turn(
        "2026-12-30T12:00:00Z",
        "2026-12-30T12:00:05Z",
        "Fresh transcript prompt.",
        "Fresh transcript reply.",
    ));
    std::fs::write(&path, updated).expect("the appended transcript");
    let observed = tracker.observe(&stream, true).await;
    let slice = observed.slice.expect("a readable increment");
    assert_eq!(slice.prompt.as_deref(), Some("Fresh transcript prompt."));
    assert_eq!(slice.replies, vec!["Fresh transcript reply.".to_owned()]);
    assert_eq!(slice.reply_times, vec![Some(at("2026-12-30T12:00:05Z"))]);
    let rendered = format!("{slice:?}");
    assert!(!rendered.contains("PRIVATE_OLD"));
    tracker.mark_ended();
}

#[tokio::test]
async fn empty_increment_sets_no_turn_recorded_only_when_transcript_is_readable() {
    let (_directory, runtime) = managed_runtime();
    let root = runtime.workspace().to_path_buf();
    write_agy_file(&root, "agy-empty-1", &private_history());
    let activities = TranscriptActivityRegistry::new();
    let tracker = runtime
        .prepare_transcript(
            "agy --resume agy-empty-1 -p \"$(cat $WS/task.txt)\"",
            None,
            &[],
            Arc::clone(&activities),
            "proc-empty",
        )
        .await
        .expect("a coding agent tracker");
    let observed = tracker
        .observe(&CodingConversationTurn::default(), false)
        .await;
    assert!(observed.slice.is_some());
    let stream = CodingConversationTurn {
        status: neha::coding_conversation::CodingTurnStatus::Completed,
        ..CodingConversationTurn::default()
    };
    let turn = merge_stream_and_transcript(
        CodingAgentKind::Agy,
        "agy --resume agy-empty-1 -p \"$(cat $WS/task.txt)\"",
        "",
        false,
        &stream,
        observed.slice.as_ref(),
    );
    assert!(turn.no_turn_recorded);
    assert_eq!(turn.prompt, None);
    assert_eq!(turn.prompt_source.as_deref(), Some("task.txt"));

    let missing = runtime
        .prepare_transcript(
            "agy --resume agy-missing-1 -p \"task\"",
            None,
            &[],
            Arc::clone(&activities),
            "proc-missing",
        )
        .await
        .expect("a coding agent tracker");
    let observed = missing
        .observe(&CodingConversationTurn::default(), false)
        .await;
    assert!(observed.slice.is_none());
    let turn = merge_stream_and_transcript(
        CodingAgentKind::Agy,
        "agy --resume agy-missing-1 -p \"task\"",
        "",
        false,
        &stream,
        observed.slice.as_ref(),
    );
    assert!(!turn.no_turn_recorded);
}

#[tokio::test]
async fn symlink_transcripts_and_credential_paths_are_refused() {
    let (_directory, runtime) = managed_runtime();
    let root = runtime.workspace().to_path_buf();
    let external = tempfile::tempdir().expect("an external directory");
    let secret_path = external.path().join("secret.jsonl");
    std::fs::write(
        &secret_path,
        agy_turn(
            "2026-12-30T12:00:00Z",
            "2026-12-30T12:00:05Z",
            "SYMLINK_SECRET_PROMPT",
            "SYMLINK_SECRET_REPLY",
        ),
    )
    .expect("a secret transcript");
    let linked = agy_path(&root, "agy-symlink-1");
    std::fs::create_dir_all(linked.parent().expect("a parent")).expect("a directory");
    #[cfg(unix)]
    std::os::unix::fs::symlink(&secret_path, &linked).expect("a symlink");
    #[cfg(not(unix))]
    {
        // On non-Unix keep the test harmless: a regular file still cannot
        // reach the credential list.
        std::fs::write(&linked, b"").expect("a placeholder");
    }
    let activities = TranscriptActivityRegistry::new();
    let tracker = runtime
        .prepare_transcript(
            "agy --resume agy-symlink-1 -p \"task\"",
            None,
            &[],
            Arc::clone(&activities),
            "proc-symlink",
        )
        .await
        .expect("a coding agent tracker");
    let observed = tracker
        .observe(&CodingConversationTurn::default(), false)
        .await;
    #[cfg(unix)]
    {
        assert!(observed.slice.is_none());
        assert!(!format!("{observed:?}").contains("SYMLINK_SECRET"));
    }

    let context = runtime
        .transcript_context(CodingAgentKind::Agy, None, &[])
        .expect("a transcript context");
    for name in NEVER_READ {
        let path = root.join(name);
        std::fs::write(&path, "SECRET").expect("a decoy file");
        assert!(
            ensure_safe_session_file(&context, CodingAgentKind::Agy, &path).is_err(),
            "{name} must never open"
        );
    }
    assert!(
        ensure_safe_session_file(
            &context,
            CodingAgentKind::Agy,
            &root.join("..").join("outside.jsonl")
        )
        .is_err()
    );
    assert!(!is_safe_session_id("../escape"));
    let refused = read_historical_slice(
        &runtime,
        CodingAgentKind::Agy,
        "../escape",
        at("2026-12-30T12:00:00Z"),
        at("2026-12-30T12:01:00Z"),
    )
    .await
    .expect_err("a path traversal id is refused");
    assert!(refused.contains("safe session identifier"), "{refused}");
    #[cfg(unix)]
    {
        let refused = read_historical_slice(
            &runtime,
            CodingAgentKind::Agy,
            "agy-symlink-1",
            at("2026-12-30T12:00:00Z"),
            at("2026-12-30T12:01:00Z"),
        )
        .await
        .expect_err("a symlink transcript is refused");
        assert!(refused.contains("symlink"), "{refused}");
    }
}

#[tokio::test]
async fn a_symlinked_agent_session_root_is_never_scanned_or_read() {
    let (_directory, runtime) = managed_runtime();
    let root = runtime.workspace().to_path_buf();
    let external = tempfile::tempdir().expect("an external directory");
    let outside_transcript = external
        .path()
        .join(".gemini")
        .join("antigravity-cli")
        .join("brain")
        .join("agy-root-sym")
        .join(".system_generated")
        .join("logs")
        .join("transcript.jsonl");
    std::fs::create_dir_all(outside_transcript.parent().expect("a parent"))
        .expect("the external tree");
    std::fs::write(
        &outside_transcript,
        agy_turn(
            "2026-12-30T12:00:00Z",
            "2026-12-30T12:00:05Z",
            "ROOT_SYMLINK_SECRET_PROMPT",
            "ROOT_SYMLINK_SECRET_REPLY",
        ),
    )
    .expect("an external transcript");
    #[cfg(unix)]
    std::os::unix::fs::symlink(external.path().join(".gemini"), root.join(".gemini"))
        .expect("a symlinked agent root");
    let activities = TranscriptActivityRegistry::new();
    let tracker = runtime
        .prepare_transcript(
            "agy --resume agy-root-sym -p \"task\"",
            None,
            &[],
            Arc::clone(&activities),
            "proc-root-sym",
        )
        .await
        .expect("a tracker");
    let observed = tracker
        .observe(&CodingConversationTurn::default(), false)
        .await;
    #[cfg(unix)]
    assert!(observed.slice.is_none());
    assert!(!format!("{observed:?}").contains("ROOT_SYMLINK_SECRET"));
}

#[tokio::test]
async fn fresh_session_binds_only_one_new_matching_file() {
    let (_directory, runtime) = managed_runtime();
    let root = runtime.workspace().to_path_buf();
    write_agy_file(&root, "old-private", &private_history());
    let activities = TranscriptActivityRegistry::new();
    let tracker = runtime
        .prepare_transcript(
            "agy -p \"fresh task\"",
            None,
            &[],
            Arc::clone(&activities),
            "proc-fresh",
        )
        .await
        .expect("a fresh tracker");
    tokio::time::sleep(Duration::from_millis(20)).await;
    let history = format!(
        "{}\n",
        serde_json::json!({
            "conversationId": "new-session-1",
            "workspace": root.to_string_lossy(),
        })
    );
    let history_path = root
        .join(".gemini")
        .join("antigravity-cli")
        .join("history.jsonl");
    std::fs::create_dir_all(history_path.parent().expect("a parent")).expect("a directory");
    std::fs::write(&history_path, history).expect("history");
    write_agy_file(
        &root,
        "new-session-1",
        &agy_turn(
            "2026-12-30T12:00:00Z",
            "2026-12-30T12:00:05Z",
            "Fresh transcript prompt.",
            "Fresh transcript reply.",
        )
        .replace("agy-resume-1", "new-session-1"),
    );
    let observed = tracker
        .observe(&CodingConversationTurn::default(), true)
        .await;
    let slice = observed.slice.expect("the unique new session binds");
    assert_eq!(slice.session_id.as_deref(), Some("new-session-1"));
    assert_eq!(slice.prompt.as_deref(), Some("Fresh transcript prompt."));
    assert_eq!(slice.replies, vec!["Fresh transcript reply.".to_owned()]);
    assert!(!format!("{slice:?}").contains("PRIVATE_OLD"));
}

#[tokio::test]
async fn fresh_session_never_binds_two_candidates_even_after_one_disappears() {
    let (_directory, runtime) = managed_runtime();
    let root = runtime.workspace().to_path_buf();
    let activities = TranscriptActivityRegistry::new();
    let tracker = runtime
        .prepare_transcript(
            "agy -p \"fresh task\"",
            None,
            &[],
            Arc::clone(&activities),
            "proc-ambiguous",
        )
        .await
        .expect("a fresh tracker");
    tokio::time::sleep(Duration::from_millis(20)).await;
    for id in ["ambig-a", "ambig-b"] {
        write_agy_file(
            &root,
            id,
            &agy_turn(
                "2026-12-30T12:00:00Z",
                "2026-12-30T12:00:05Z",
                "Prompt",
                "Reply",
            ),
        );
    }
    let observed = tracker
        .observe(&CodingConversationTurn::default(), true)
        .await;
    assert!(observed.slice.is_none());
    std::fs::remove_file(agy_path(&root, "ambig-b")).expect("remove the second candidate");
    let observed = tracker
        .observe(&CodingConversationTurn::default(), true)
        .await;
    assert!(
        observed.slice.is_none(),
        "an ambiguous baseline never binds later"
    );
    assert!(tracker.state.lock().unwrap().ambiguous);
}

#[tokio::test]
async fn fresh_session_refuses_a_cwd_mismatch_and_a_concurrent_fresh_process() {
    let (_directory, runtime) = managed_runtime();
    let root = runtime.workspace().to_path_buf();
    let activities = TranscriptActivityRegistry::new();
    let cwd_tracker = runtime
        .prepare_transcript(
            "agy -p \"fresh task\"",
            None,
            &[],
            Arc::clone(&activities),
            "proc-cwd",
        )
        .await
        .expect("a fresh tracker");
    tokio::time::sleep(Duration::from_millis(20)).await;
    let history_path = root
        .join(".gemini")
        .join("antigravity-cli")
        .join("history.jsonl");
    std::fs::create_dir_all(history_path.parent().expect("a parent")).expect("a directory");
    std::fs::write(
        &history_path,
        format!(
            "{}\n",
            serde_json::json!({
                "conversationId": "wrong-cwd",
                "workspace": "/somewhere/else",
            })
        ),
    )
    .expect("history");
    write_agy_file(
        &root,
        "wrong-cwd",
        &agy_turn(
            "2026-12-30T12:00:00Z",
            "2026-12-30T12:00:05Z",
            "Wrong cwd prompt",
            "Wrong cwd reply",
        ),
    );
    let observed = cwd_tracker
        .observe(&CodingConversationTurn::default(), true)
        .await;
    assert!(observed.slice.is_none());

    let (_concurrent_dir, concurrent) = managed_runtime();
    let concurrent_root = concurrent.workspace().to_path_buf();
    let activities2 = TranscriptActivityRegistry::new();
    let tracker = concurrent
        .prepare_transcript(
            "agy -p \"fresh task\"",
            None,
            &[],
            Arc::clone(&activities2),
            "proc-main",
        )
        .await
        .expect("a fresh tracker");
    tokio::time::sleep(Duration::from_millis(20)).await;
    let cwd_agent = tracker.context.cwd_agent.clone();
    let other_active = activities2.register("proc-other", CodingAgentKind::Agy, cwd_agent, true);
    let history_path = concurrent_root
        .join(".gemini")
        .join("antigravity-cli")
        .join("history.jsonl");
    std::fs::create_dir_all(history_path.parent().expect("a parent")).expect("a directory");
    std::fs::write(
        &history_path,
        format!(
            "{}\n",
            serde_json::json!({
                "conversationId": "blocked-by-peer",
                "workspace": concurrent_root.to_string_lossy(),
            })
        ),
    )
    .expect("history");
    write_agy_file(
        &concurrent_root,
        "blocked-by-peer",
        &agy_turn(
            "2026-12-30T12:00:00Z",
            "2026-12-30T12:00:05Z",
            "Blocked prompt",
            "Blocked reply",
        ),
    );
    let observed = tracker
        .observe(&CodingConversationTurn::default(), true)
        .await;
    assert!(
        observed.slice.is_none(),
        "a concurrent fresh process blocks binding"
    );
    other_active.store(false, Ordering::SeqCst);
    let observed = tracker
        .observe(&CodingConversationTurn::default(), true)
        .await;
    assert!(
        observed.slice.is_some(),
        "the unique file binds once the peer ends"
    );
}

#[tokio::test]
async fn dsh_reads_only_new_zstd_frames_and_uses_the_projection_cache() {
    let (_directory, runtime) = managed_runtime();
    let root = runtime.workspace().to_path_buf();
    let dsh_root = root.join(".dsh");
    let path = dsh_root
        .join("sessions")
        .join("demo-project")
        .join("session-dsh-1")
        .join("session.v4.jsonl.zstd");
    std::fs::create_dir_all(path.parent().expect("a parent")).expect("a directory");
    let old = concat!(
        "{\"type\":\"session\",\"sessionId\":\"dsh-1\",\"cwd\":\"/workspace/demo\"}\n",
        "{\"type\":\"user/message\",\"data\":{\"source\":{\"kind\":\"user\"},\"content\":[{\"type\":\"text\",\"text\":\"PRIVATE_OLD_TURN\"}]}}\n",
        "{\"type\":\"assistant/message\",\"data\":{\"message\":{\"content\":[{\"type\":\"text\",\"text\":\"PRIVATE_OLD_REPLY\"}]}}}\n",
    );
    let old_frame = compress_frame(old);
    std::fs::write(&path, &old_frame).expect("the old frame");
    let projcache_path = dsh_root
        .join("storages")
        .join("session_projcache")
        .join("sessions")
        .join("dsh-1.json");
    std::fs::create_dir_all(projcache_path.parent().expect("a parent")).expect("a directory");
    std::fs::write(
        &projcache_path,
        "{\"record\":{\"identity\":{\"cwd\":\"/workspace/demo\"},\"rows\":{\"sessionStats\":{\"val\":{\"openStep\":\"step-2\"}}}}}\n",
    )
    .expect("a projection cache");
    let activities = TranscriptActivityRegistry::new();
    let tracker = runtime
        .prepare_transcript(
            "dsh --profile headless --session-id dsh-1 --json \"task\"",
            None,
            &[],
            Arc::clone(&activities),
            "proc-dsh",
        )
        .await
        .expect("a dsh tracker");
    let new = concat!(
        "{\"type\":\"turn/start\",\"data\":{\"turn\":2},\"time\":\"2026-12-30T12:00:00Z\"}\n",
        "{\"type\":\"user/message\",\"data\":{\"source\":{\"kind\":\"user\"},\"content\":[{\"type\":\"text\",\"text\":\"Fresh dsh prompt.\"}]},\"time\":\"2026-12-30T12:00:00Z\"}\n",
        "{\"type\":\"assistant/message\",\"data\":{\"message\":{\"content\":[{\"type\":\"text\",\"text\":\"Fresh dsh reply.\"}]}},\"time\":\"2026-12-30T12:00:02Z\"}\n",
        "{\"type\":\"turn/end\",\"data\":{\"turn\":2,\"reason\":{\"kind\":\"completed\"}},\"time\":\"2026-12-30T12:00:03Z\"}\n",
    );
    let mut appended = old_frame.clone();
    appended.extend_from_slice(&compress_frame(new));
    std::fs::write(&path, appended).expect("the appended log");
    let observed = tracker
        .observe(&CodingConversationTurn::default(), true)
        .await;
    let slice = observed.slice.expect("a readable dsh slice");
    assert_eq!(slice.prompt.as_deref(), Some("Fresh dsh prompt."));
    assert_eq!(slice.replies, vec!["Fresh dsh reply.".to_owned()]);
    assert_eq!(
        slice.status,
        Some(neha::coding_conversation::CodingTurnStatus::Completed)
    );
    assert_eq!(slice.reply_times, vec![Some(at("2026-12-30T12:00:02Z"))]);
    assert!(!format!("{slice:?}").contains("PRIVATE_OLD"));
}

#[tokio::test]
async fn dsh_historical_slice_finds_an_unprefixed_directory_for_a_prefixed_id() {
    let (_directory, runtime) = managed_runtime();
    let root = runtime.workspace().to_path_buf();
    let path = root
        .join(".dsh")
        .join("sessions")
        .join("demo-project")
        .join("dsh-2")
        .join("session.v4.jsonl.zstd");
    std::fs::create_dir_all(path.parent().expect("a parent")).expect("a directory");
    let frame = concat!(
        "{\"type\":\"session\",\"sessionId\":\"session-dsh-2\",\"cwd\":\"/workspace/demo\"}\n",
        "{\"type\":\"turn/start\",\"data\":{\"turn\":2},\"time\":\"2026-12-30T12:00:00Z\"}\n",
        "{\"type\":\"user/message\",\"data\":{\"source\":{\"kind\":\"user\"},\"content\":[{\"type\":\"text\",\"text\":\"Normalized prompt.\"}]},\"time\":\"2026-12-30T12:00:00Z\"}\n",
        "{\"type\":\"assistant/message\",\"data\":{\"message\":{\"content\":[{\"type\":\"text\",\"text\":\"Normalized reply.\"}]}},\"time\":\"2026-12-30T12:00:02Z\"}\n",
        "{\"type\":\"turn/end\",\"data\":{\"turn\":2,\"reason\":{\"kind\":\"completed\"}},\"time\":\"2026-12-30T12:00:03Z\"}\n",
    );
    std::fs::write(&path, compress_frame(frame)).expect("the transcript");
    let slice = read_historical_slice(
        &runtime,
        CodingAgentKind::Dsh,
        "session-dsh-2",
        at("2026-12-30T11:59:55Z"),
        at("2026-12-30T12:00:10Z"),
    )
    .await
    .expect("a historical dsh slice");
    assert!(slice.readable);
    assert_eq!(slice.prompt.as_deref(), Some("Normalized prompt."));
    assert_eq!(slice.replies, vec!["Normalized reply.".to_owned()]);
    assert_eq!(
        slice.status,
        Some(neha::coding_conversation::CodingTurnStatus::Completed)
    );
}

#[tokio::test]
async fn historical_slice_returns_only_events_inside_the_window() {
    let (_directory, runtime) = managed_runtime();
    let root = runtime.workspace().to_path_buf();
    let mut content = private_history();
    content.push_str(&agy_turn(
        "2026-12-30T12:00:00Z",
        "2026-12-30T12:00:05Z",
        "Historical prompt.",
        "Historical reply.",
    ));
    write_agy_file(&root, "agy-resume-1", &content);
    let slice = read_historical_slice(
        &runtime,
        CodingAgentKind::Agy,
        "agy-resume-1",
        at("2026-12-30T12:00:00Z"),
        at("2026-12-30T12:01:00Z"),
    )
    .await
    .expect("a historical slice");
    assert!(slice.readable);
    assert_eq!(slice.prompt.as_deref(), Some("Historical prompt."));
    assert_eq!(slice.replies, vec!["Historical reply.".to_owned()]);
    assert!(!slice.no_turn_recorded);
    assert!(!format!("{slice:?}").contains("PRIVATE_OLD"));

    let prompt_only = read_historical_slice(
        &runtime,
        CodingAgentKind::Agy,
        "agy-resume-1",
        at("2026-12-30T12:00:00Z"),
        at("2026-12-30T12:00:00Z"),
    )
    .await
    .expect("a prompt-only window");
    assert_eq!(prompt_only.prompt.as_deref(), Some("Historical prompt."));
    assert!(prompt_only.replies.is_empty());
    assert!(prompt_only.entered_session);

    let missing = read_historical_slice(
        &runtime,
        CodingAgentKind::Agy,
        "never-recorded",
        at("2026-12-30T12:00:00Z"),
        at("2026-12-30T12:01:00Z"),
    )
    .await
    .expect("a missing transcript answers unreadable");
    assert!(!missing.readable);
    assert!(!missing.no_turn_recorded);

    let reversed = read_historical_slice(
        &runtime,
        CodingAgentKind::Agy,
        "agy-resume-1",
        at("2026-12-30T12:01:00Z"),
        at("2026-12-30T12:00:00Z"),
    )
    .await
    .expect_err("a reversed window is refused");
    assert!(reversed.contains("started_at"), "{reversed}");
}

#[tokio::test]
async fn huge_transcript_reduces_to_a_bounded_turn() {
    let (_directory, runtime) = managed_runtime();
    let root = runtime.workspace().to_path_buf();
    let activities = TranscriptActivityRegistry::new();
    let tracker = runtime
        .prepare_transcript(
            "agy --resume agy-huge-1 -p \"task\"",
            None,
            &[],
            Arc::clone(&activities),
            "proc-huge",
        )
        .await
        .expect("a tracker");
    let huge_prompt = "P".repeat(20_000);
    let huge_reply = "回".repeat(20_000);
    write_agy_file(
        &root,
        "agy-huge-1",
        &agy_turn(
            "2026-12-30T12:00:00Z",
            "2026-12-30T12:00:05Z",
            &huge_prompt,
            &huge_reply,
        )
        .replace("agy-resume-1", "agy-huge-1"),
    );
    let observed = tracker
        .observe(&CodingConversationTurn::default(), false)
        .await;
    let slice = observed.slice.expect("a readable huge slice");
    let stream = CodingConversationTurn {
        status: neha::coding_conversation::CodingTurnStatus::Completed,
        ..CodingConversationTurn::default()
    };
    let turn = merge_stream_and_transcript(
        CodingAgentKind::Agy,
        "agy --resume agy-huge-1 -p \"task\"",
        "",
        false,
        &stream,
        Some(&slice),
    );
    assert!(
        serde_json::to_string(&turn).expect("serialized turn").len() <= MAX_TRANSCRIPT_TURN_BYTES
    );
    assert!(turn.truncated);
}

#[test]
fn decompressor_reads_concatenated_frames_and_ignores_a_partial_tail() {
    let first = compress_frame("{\"type\":\"session\",\"sessionId\":\"dsh-1\"}\n");
    let second = compress_frame("{\"type\":\"turn/start\"}\n");
    let mut bytes = first;
    bytes.extend_from_slice(&second[..second.len().min(4)]);
    let (text, frames, truncated) = decompress_zstd_frames(&bytes, 1024 * 1024);
    assert_eq!(frames, 1);
    assert!(text.contains("dsh-1"));
    assert!(!truncated);
}

#[test]
fn hosted_worker_and_local_homes_resolve_to_each_sandbox_not_the_daemon_home() {
    let (_directory, mut runtime) = managed_runtime();
    let root = runtime.workspace().to_path_buf();
    let bot_dir = root.join("bot-a");
    std::fs::create_dir_all(&bot_dir).expect("bot folder");
    runtime = runtime
        .with_working_dir(&bot_dir.to_string_lossy())
        .expect("a working directory");
    runtime.hosted = Some(PathBuf::from("/nonexistent/bwrap"));
    let hosted = runtime
        .transcript_context(CodingAgentKind::Agy, None, &[])
        .expect("a hosted context");
    assert_eq!(hosted.home, canonical_if_real_dir(&bot_dir));
    assert_eq!(hosted.cwd_agent, "/workspace/bot-a");
    let with_env = runtime
        .transcript_context(
            CodingAgentKind::Agy,
            None,
            &[
                ("HOME".to_owned(), "/workspace/bot-b".to_owned()),
                ("DSH_HOME".to_owned(), "/workspace/dsh".to_owned()),
                ("CODEX_HOME".to_owned(), ".codex-custom".to_owned()),
            ],
        )
        .expect("a hosted context with env");
    assert_eq!(with_env.home, canonical_if_real_dir(&root.join("bot-b")));
    assert_eq!(with_env.dsh_home, canonical_if_real_dir(&root.join("dsh")));
    assert_eq!(
        with_env.codex_home,
        canonical_if_real_dir(&bot_dir.join(".codex-custom"))
    );
    assert!(
        runtime
            .transcript_context(
                CodingAgentKind::Agy,
                None,
                &[("DSH_HOME".to_owned(), "/etc/dsh".to_owned())],
            )
            .is_none(),
        "a hosted path outside /workspace is refused"
    );

    let worker_root = tempfile::tempdir().expect("a worker workspace");
    let worker_workspace = worker_root.path().join("workspace");
    let worker_bot = worker_workspace.join("bot-w");
    std::fs::create_dir_all(&worker_bot).expect("a worker bot folder");
    let worker = LocalRuntime::worker(&worker_workspace)
        .expect("a worker runtime")
        .with_working_dir(&worker_bot.to_string_lossy())
        .expect("a worker working directory");
    let context = worker
        .transcript_context(CodingAgentKind::Agy, None, &[])
        .expect("a worker context");
    assert_eq!(context.home, canonical_if_real_dir(&worker_bot));
    assert_eq!(
        context.cwd_agent,
        normalize_cwd(&canonical_if_real_dir(&worker_bot).to_string_lossy()).unwrap()
    );
}

#[cfg(unix)]
#[test]
fn local_machine_home_uses_the_os_home_and_command_env_overrides() {
    let fixture = tempfile::tempdir().expect("a temporary directory");
    let folder = fixture.path().join("bot-machine");
    let runtime = LocalRuntime::machine(&folder).expect("a machine runtime");
    let os_home = std::env::var_os("HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| canonical_if_real_dir(&folder));
    let context = runtime
        .transcript_context(CodingAgentKind::Agy, None, &[])
        .expect("a machine context");
    assert_eq!(context.home, canonical_if_real_dir(&os_home));

    let custom_dsh = fixture.path().join("custom-dsh");
    let custom_codex = fixture.path().join("custom-codex");
    std::fs::create_dir_all(&custom_dsh).expect("a dsh home");
    std::fs::create_dir_all(&custom_codex).expect("a codex home");
    let context = runtime
        .transcript_context(
            CodingAgentKind::Agy,
            None,
            &[
                (
                    "DSH_HOME".to_owned(),
                    custom_dsh.to_string_lossy().into_owned(),
                ),
                (
                    "CODEX_HOME".to_owned(),
                    custom_codex.to_string_lossy().into_owned(),
                ),
            ],
        )
        .expect("a machine context with env overrides");
    assert_eq!(context.dsh_home, canonical_if_real_dir(&custom_dsh));
    assert_eq!(context.codex_home, canonical_if_real_dir(&custom_codex));
    assert_eq!(context.home, canonical_if_real_dir(&os_home));
}

#[cfg(unix)]
#[tokio::test]
async fn opencode_cli_export_is_bounded_and_parsed() {
    use std::os::unix::fs::PermissionsExt as _;

    let fixture = tempfile::tempdir().expect("a script directory");
    let script = fixture.path().join("opencode-fake");
    let (_directory, runtime) = managed_runtime();
    let context = runtime
        .transcript_context(CodingAgentKind::Opencode, None, &[])
        .expect("an opencode context");
    std::fs::write(
        &script,
        concat!(
            "#!/bin/sh\n",
            "if [ \"$1\" = session ] && [ \"$2\" = export ] && [ \"$3\" = --standalone ] && [ \"$4\" = --sanitize ] && [ \"$5\" = ses_fake_1 ]; then\n",
            "  printf '{\"session\":{\"id\":\"ses_fake_1\",\"cwd\":\"/workspace/demo\"},\"messages\":[{\"info\":{\"role\":\"user\",\"time\":{\"created\":\"2026-12-30T12:00:00Z\"}},\"parts\":[{\"type\":\"text\",\"text\":\"%s\"}]},{\"info\":{\"role\":\"assistant\",\"time\":{\"created\":\"2026-12-30T12:00:01Z\"}},\"parts\":[{\"type\":\"text\",\"text\":\"Fake CLI reply\"}]}]}' \"$HOME\"\n",
            "  exit 0\n",
            "fi\n",
            "exit 2\n",
        ),
    )
    .expect("the fake CLI is written");
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755))
        .expect("the fake CLI is executable");
    let program = script.to_string_lossy();
    let stdout = run_opencode_command(&program, "ses_fake_1", Some(&context))
        .await
        .expect("the fake CLI answers");
    let slice = parse_opencode_export(&stdout, None).expect("a known export shape");
    let expected_home = canonical_if_real_dir(&context.home).display().to_string();
    assert_eq!(slice.prompt.as_deref(), Some(expected_home.as_str()));
    assert_eq!(slice.replies, vec!["Fake CLI reply".to_owned()]);
    assert!(
        run_opencode_command(&program, "other-session", Some(&context))
            .await
            .is_err()
    );
}

#[tokio::test]
async fn agy_deep_step_decoys_never_hide_sessions_or_exhaust_the_baseline() {
    let (_directory, runtime) = managed_runtime();
    let root = runtime.workspace().to_path_buf();
    let session_count = 32usize;
    for index in 0..session_count {
        let id = format!("sess-{index:02}");
        write_agy_file(
            &root,
            &id,
            &agy_turn(
                "2026-12-30T12:00:00Z",
                "2026-12-30T12:00:05Z",
                "Prompt",
                "Reply",
            )
            .replace("agy-resume-1", &id),
        );
        let steps = root
            .join(".gemini")
            .join("antigravity-cli")
            .join("brain")
            .join(&id)
            .join(".system_generated")
            .join("steps");
        for step in 0..10 {
            let step_dir = steps.join(step.to_string());
            std::fs::create_dir_all(&step_dir).expect("a decoy step directory");
            for part in 0..20 {
                let name = if part == 0 {
                    "output.txt".to_owned()
                } else {
                    format!("output-{part:02}.txt")
                };
                std::fs::write(
                    step_dir.join(name),
                    "{\"type\":\"USER_INPUT\",\"content\":\"DECOY\"}\n",
                )
                .expect("a decoy output");
            }
        }
    }
    let decoy_steps = root
        .join(".gemini")
        .join("antigravity-cli")
        .join("brain")
        .join("decoy-steps")
        .join(".system_generated")
        .join("steps")
        .join("1");
    std::fs::create_dir_all(&decoy_steps).expect("a decoy directory");
    std::fs::write(
        decoy_steps.join("output.txt"),
        "{\"type\":\"USER_INPUT\",\"content\":\"DECOY\"}\n",
    )
    .expect("a decoy file");

    let context = runtime
        .transcript_context(CodingAgentKind::Agy, None, &[])
        .expect("a transcript context");
    let scan = scan_session_files(CodingAgentKind::Agy, &context);
    assert!(
        scan.complete,
        "shallow AGY baseline must complete despite deep decoys"
    );
    assert_eq!(scan.files.len(), session_count);
    assert!(scan.files.iter().all(|path| {
        let rendered = path.to_string_lossy().replace('\\', "/");
        rendered.ends_with("/.system_generated/logs/transcript.jsonl")
            && !rendered.contains("/steps/")
    }));
    assert!(
        !scan
            .files
            .iter()
            .any(|path| path.to_string_lossy().contains("decoy-steps"))
    );
    match locate_transcript_file(CodingAgentKind::Agy, &context, "sess-31") {
        LocateOutcome::Found(path) => assert_eq!(path, agy_path(&root, "sess-31")),
        LocateOutcome::Missing => panic!("the late session did not locate directly"),
        LocateOutcome::Unsafe(_) => panic!("the late session located as unsafe"),
    }
    match locate_transcript_file(CodingAgentKind::Agy, &context, "decoy-steps") {
        LocateOutcome::Missing => {}
        LocateOutcome::Found(_) | LocateOutcome::Unsafe(_) => {
            panic!("a steps decoy was treated as a transcript");
        }
    }
}

#[tokio::test]
async fn agy_baseline_scan_completes_with_more_than_a_thousand_sessions() {
    let (_directory, runtime) = managed_runtime();
    let root = runtime.workspace().to_path_buf();
    let brain = root.join(".gemini").join("antigravity-cli").join("brain");
    for index in 0..1010 {
        let id = format!("scale-{index:04}");
        let logs = brain.join(&id).join(".system_generated").join("logs");
        std::fs::create_dir_all(&logs).expect("a session log directory");
        std::fs::write(
            logs.join("transcript.jsonl"),
            "{\"type\":\"USER_INPUT\",\"content\":\"old\"}\n",
        )
        .expect("a transcript");
    }
    let context = runtime
        .transcript_context(CodingAgentKind::Agy, None, &[])
        .expect("a transcript context");
    let scan = scan_session_files(CodingAgentKind::Agy, &context);
    assert!(scan.complete);
    assert_eq!(scan.files.len(), 1010);
    assert!(matches!(
        locate_transcript_file(CodingAgentKind::Agy, &context, "scale-1009"),
        LocateOutcome::Found(_)
    ));
}

#[tokio::test]
async fn agy_prefers_the_full_transcript_and_falls_back_without_markers() {
    let (_directory, runtime) = managed_runtime();
    let root = runtime.workspace().to_path_buf();
    let id = "agy-full-1";
    let prompt = format!("{}指令结尾标记", "请检查完整的长指令内容。".repeat(105));
    assert!(prompt.len() >= 3 * 1024);
    assert!(prompt.len() < 4 * 1024);
    let reply = format!("{}答复结尾标记", "这是完整的长答复内容。".repeat(260));
    assert!(reply.len() >= 4 * 1024);
    let full = format!(
        "{}\n{}\n",
        serde_json::json!({
            "type": "USER_INPUT",
            "conversation_id": id,
            "created_at": "2026-12-30T12:00:00Z",
            "content": format!("<USER_REQUEST>{prompt}</USER_REQUEST>"),
        }),
        serde_json::json!({
            "type": "PLANNER_RESPONSE",
            "conversation_id": id,
            "status": "DONE",
            "created_at": "2026-12-30T12:00:05Z",
            "content": reply,
        }),
    );
    let prompt_head: String = prompt.chars().take(100).collect();
    let prompt_tail: String = {
        let chars: Vec<char> = prompt.chars().collect();
        chars[chars.len() - 40..].iter().collect()
    };
    let reply_head: String = reply.chars().take(200).collect();
    let reply_tail: String = {
        let chars: Vec<char> = reply.chars().collect();
        chars[chars.len() - 80..].iter().collect()
    };
    let truncated = format!(
        "{}\n{}\n",
        serde_json::json!({
            "type": "USER_INPUT",
            "conversation_id": id,
            "created_at": "2026-12-30T12:00:00Z",
            "content": format!(
                "<USER_REQUEST>{prompt_head}\n<truncated 9999 bytes>\n{prompt_tail}</USER_REQUEST>"
            ),
        }),
        serde_json::json!({
            "type": "PLANNER_RESPONSE",
            "conversation_id": id,
            "status": "DONE",
            "created_at": "2026-12-30T12:00:05Z",
            "content": format!("{reply_head}\n<truncated 15000 bytes>\n{reply_tail}"),
        }),
    );
    let normal_path = agy_path(&root, id);
    let full_path = agy_full_path(&root, id);
    std::fs::create_dir_all(normal_path.parent().expect("a parent")).expect("a logs directory");
    std::fs::write(&normal_path, &truncated).expect("a truncated transcript");
    std::fs::write(&full_path, &full).expect("a full transcript");

    let context = runtime
        .transcript_context(CodingAgentKind::Agy, None, &[])
        .expect("a transcript context");
    let scan = scan_session_files(CodingAgentKind::Agy, &context);
    assert!(scan.complete);
    assert_eq!(
        scan.files.len(),
        1,
        "both files must resolve to one canonical candidate"
    );
    assert!(scan.files.contains(&full_path));
    let slice = runtime
        .coding_transcript_slice(
            CodingAgentKind::Agy,
            id,
            at("2026-12-30T12:00:00Z"),
            at("2026-12-30T12:01:00Z"),
        )
        .await
        .expect("a full historical slice");
    assert!(slice.readable);
    assert_eq!(slice.prompt.as_deref(), Some(prompt.as_str()));
    assert_eq!(slice.replies, vec![reply.clone()]);
    assert!(!slice.truncated);

    std::fs::remove_file(&full_path).expect("remove the full transcript");
    let scan = scan_session_files(CodingAgentKind::Agy, &context);
    assert!(scan.complete);
    assert_eq!(scan.files.len(), 1);
    assert!(scan.files.contains(&normal_path));
    let fallback = runtime
        .coding_transcript_slice(
            CodingAgentKind::Agy,
            id,
            at("2026-12-30T12:00:00Z"),
            at("2026-12-30T12:01:00Z"),
        )
        .await
        .expect("a fallback historical slice");
    assert!(fallback.readable);
    assert!(fallback.truncated);
    let prompt_text = fallback.prompt.as_deref().expect("a fallback prompt");
    let reply_text = fallback.replies.first().expect("a fallback reply");
    assert!(prompt_text.contains(&prompt_head), "{prompt_text}");
    assert!(prompt_text.contains(&prompt_tail), "{prompt_text}");
    assert!(!prompt_text.contains("<truncated"), "{prompt_text}");
    assert!(reply_text.contains(&reply_head), "{reply_text}");
    assert!(reply_text.contains(&reply_tail), "{reply_text}");
    assert!(!reply_text.contains("<truncated"), "{reply_text}");
}

#[tokio::test]
async fn fresh_stream_binding_refuses_an_incomplete_baseline_and_baseline_files() {
    let (_directory, runtime) = managed_runtime();
    let root = runtime.workspace().to_path_buf();
    let activities = TranscriptActivityRegistry::new();
    let tracker = runtime
        .prepare_transcript(
            "agy -p \"fresh task\"",
            None,
            &[],
            Arc::clone(&activities),
            "proc-incomplete",
        )
        .await
        .expect("a fresh tracker");
    {
        let mut state = tracker.state.lock().unwrap();
        state.baseline_complete = false;
        state.baseline = None;
    }
    tokio::time::sleep(Duration::from_millis(20)).await;
    write_agy_file(
        &root,
        "old-private-incomplete",
        &agy_turn(
            "2026-12-30T12:00:00Z",
            "2026-12-30T12:00:05Z",
            "PRIVATE_OLD_PROMPT",
            "PRIVATE_OLD_REPLY",
        )
        .replace("agy-resume-1", "old-private-incomplete"),
    );
    let stream = CodingConversationTurn {
        agent_session_id: Some("old-private-incomplete".to_owned()),
        ..CodingConversationTurn::default()
    };
    let observed = tracker.observe(&stream, true).await;
    assert!(observed.slice.is_none());
    assert!(!format!("{observed:?}").contains("PRIVATE_OLD"));
    {
        let state = tracker.state.lock().unwrap();
        assert!(state.session_id.is_none());
        assert!(state.bound_path.is_none());
    }

    let (_baseline_dir, runtime) = managed_runtime();
    let root = runtime.workspace().to_path_buf();
    write_agy_file(
        &root,
        "old-baseline",
        &private_history().replace("agy-resume-1", "old-baseline"),
    );
    let activities = TranscriptActivityRegistry::new();
    let tracker = runtime
        .prepare_transcript(
            "agy -p \"fresh task\"",
            None,
            &[],
            Arc::clone(&activities),
            "proc-baseline",
        )
        .await
        .expect("a fresh tracker");
    tokio::time::sleep(Duration::from_millis(20)).await;
    let path = agy_path(&root, "old-baseline");
    let mut updated = std::fs::read_to_string(&path).expect("the old transcript");
    updated.push_str(
        &agy_turn(
            "2026-12-30T12:00:00Z",
            "2026-12-30T12:00:05Z",
            "NEW_TURN_PROMPT",
            "NEW_TURN_REPLY",
        )
        .replace("agy-resume-1", "old-baseline"),
    );
    std::fs::write(&path, updated).expect("the updated old transcript");
    let stream = CodingConversationTurn {
        agent_session_id: Some("old-baseline".to_owned()),
        ..CodingConversationTurn::default()
    };
    let observed = tracker.observe(&stream, true).await;
    assert!(observed.slice.is_none());
    let rendered = format!("{observed:?}");
    assert!(!rendered.contains("PRIVATE_OLD"));
    assert!(!rendered.contains("NEW_TURN"));
    let state = tracker.state.lock().unwrap();
    assert!(state.session_id.is_none());
    assert!(state.bound_path.is_none());
}

#[tokio::test]
async fn fresh_stream_binding_binds_a_new_file_and_ignores_baseline_history() {
    let (_directory, runtime) = managed_runtime();
    let root = runtime.workspace().to_path_buf();
    write_agy_file(
        &root,
        "old-private",
        &private_history().replace("agy-resume-1", "old-private"),
    );
    let activities = TranscriptActivityRegistry::new();
    let tracker = runtime
        .prepare_transcript(
            "agy -p \"fresh task\"",
            None,
            &[],
            Arc::clone(&activities),
            "proc-new-stream",
        )
        .await
        .expect("a fresh tracker");
    tokio::time::sleep(Duration::from_millis(20)).await;
    write_agy_file(
        &root,
        "new-stream-session",
        &agy_turn(
            "2026-12-30T12:00:00Z",
            "2026-12-30T12:00:05Z",
            "Fresh transcript prompt.",
            "Fresh transcript reply.",
        )
        .replace("agy-resume-1", "new-stream-session"),
    );
    let stream = CodingConversationTurn {
        agent_session_id: Some("new-stream-session".to_owned()),
        ..CodingConversationTurn::default()
    };
    let observed = tracker.observe(&stream, true).await;
    let slice = observed.slice.expect("the new file binds");
    assert_eq!(slice.session_id.as_deref(), Some("new-stream-session"));
    assert_eq!(slice.prompt.as_deref(), Some("Fresh transcript prompt."));
    assert_eq!(slice.replies, vec!["Fresh transcript reply.".to_owned()]);
    assert!(!format!("{slice:?}").contains("PRIVATE_OLD"));
    let state = tracker.state.lock().unwrap();
    assert_eq!(state.offset, 0);
    assert_eq!(state.session_id.as_deref(), Some("new-stream-session"));
    assert_eq!(
        state.bound_path.as_deref(),
        Some(agy_path(&root, "new-stream-session").as_path())
    );
}

#[tokio::test]
async fn local_runtime_coding_transcript_slice_applies_the_window_and_refuses_symlinks() {
    let (_directory, runtime) = managed_runtime();
    let root = runtime.workspace().to_path_buf();
    let mut content = private_history().replace("agy-resume-1", "agy-public-1");
    content.push_str(
        &agy_turn(
            "2026-12-30T12:00:00Z",
            "2026-12-30T12:00:05Z",
            "Public prompt.",
            "Public reply.",
        )
        .replace("agy-resume-1", "agy-public-1"),
    );
    write_agy_file(&root, "agy-public-1", &content);
    let start: crate::Timestamp = at("2026-12-30T12:00:00Z");
    let end: crate::Timestamp = at("2026-12-30T12:01:00Z");
    let slice: crate::CodingTranscriptSlice = runtime
        .coding_transcript_slice(crate::CodingAgentKind::Agy, "agy-public-1", start, end)
        .await
        .expect("a public historical slice");
    assert!(slice.readable);
    assert_eq!(slice.prompt.as_deref(), Some("Public prompt."));
    assert_eq!(slice.replies, vec!["Public reply.".to_owned()]);
    assert!(!format!("{slice:?}").contains("PRIVATE_OLD"));

    #[cfg(unix)]
    {
        let external = tempfile::tempdir().expect("an external directory");
        let secret = external.path().join("secret.jsonl");
        std::fs::write(
            &secret,
            agy_turn(
                "2026-12-30T12:00:00Z",
                "2026-12-30T12:00:05Z",
                "SYMLINK_SECRET_PROMPT",
                "SYMLINK_SECRET_REPLY",
            ),
        )
        .expect("a secret transcript");
        let linked = agy_path(&root, "agy-public-symlink");
        std::fs::create_dir_all(linked.parent().expect("a parent")).expect("a directory");
        std::os::unix::fs::symlink(&secret, &linked).expect("a symlink");
        let refused = runtime
            .coding_transcript_slice(
                crate::CodingAgentKind::Agy,
                "agy-public-symlink",
                start,
                end,
            )
            .await
            .expect_err("a symlink transcript is refused");
        assert!(refused.contains("symlink"), "{refused}");
        assert!(!refused.contains("SYMLINK_SECRET"));
    }
}

#[tokio::test]
async fn dsh_projcache_cwd_requires_a_fresh_cache_and_respects_exit() {
    let (_directory, runtime) = managed_runtime();
    let root = runtime.workspace().to_path_buf();
    let dsh_root = root.join(".dsh");
    let path = dsh_root
        .join("sessions")
        .join("demo-project")
        .join("session-dsh-live-1")
        .join("session.v4.jsonl.zstd");
    std::fs::create_dir_all(path.parent().expect("a parent")).expect("a directory");
    std::fs::write(
        &path,
        compress_frame(
            "{\"type\":\"session\",\"sessionId\":\"dsh-live-1\",\"cwd\":\"/workspace/demo\"}\n",
        ),
    )
    .expect("the old frame");
    let projcache_path = dsh_root
        .join("storages")
        .join("session_projcache")
        .join("sessions")
        .join("dsh-live-1.json");
    std::fs::create_dir_all(projcache_path.parent().expect("a parent"))
        .expect("a projection directory");
    let open_projcache = "{\"record\":{\"identity\":{\"cwd\":\"/workspace/demo\"},\"rows\":{\"sessionStats\":{\"val\":{\"openStep\":\"step-2\"}}}}}\n";
    std::fs::write(&projcache_path, open_projcache).expect("a stale projection cache");
    std::fs::File::options()
        .write(true)
        .open(&projcache_path)
        .expect("the projection cache file")
        .set_modified(UNIX_EPOCH + Duration::from_secs(60))
        .expect("a stale modification time");
    let command = "dsh --session-id dsh-live-1 --json \"$(cat $WS/task.txt)\"";
    let activities = TranscriptActivityRegistry::new();
    let tracker = runtime
        .prepare_transcript(command, None, &[], Arc::clone(&activities), "proc-dsh-live")
        .await
        .expect("a dsh tracker");
    let stale = tracker
        .observe(&CodingConversationTurn::default(), true)
        .await;
    let stale_slice = stale.slice.expect("a readable incremental slice");
    assert_eq!(
        stale_slice.cwd, None,
        "a stale projection cache must not supply a directory"
    );

    tokio::time::sleep(Duration::from_millis(20)).await;
    std::fs::write(&projcache_path, open_projcache).expect("a fresh projection cache");
    let fresh = tracker
        .observe(&CodingConversationTurn::default(), true)
        .await;
    let fresh_slice = fresh.slice.expect("a fresh projection slice");
    assert_eq!(fresh_slice.cwd.as_deref(), Some("/workspace/demo"));
    assert!(fresh_slice.replies.is_empty());
    assert!(fresh_slice.reply_times.is_empty());
    assert_eq!(fresh_slice.status, None);

    let exited = tracker
        .observe(&CodingConversationTurn::default(), false)
        .await;
    let exited_slice = exited.slice.as_ref().expect("an exited empty slice");
    assert!(exited_slice.replies.is_empty());
    assert!(exited_slice.reply_times.is_empty());
    assert_eq!(exited_slice.prompt, None);
    let stream = CodingConversationTurn {
        status: neha::coding_conversation::CodingTurnStatus::Completed,
        ..CodingConversationTurn::default()
    };
    let merged = merge_stream_and_transcript(
        CodingAgentKind::Dsh,
        command,
        "",
        false,
        &stream,
        exited.slice.as_ref(),
    );
    assert!(merged.no_turn_recorded);
}

#[tokio::test]
async fn concurrent_observations_are_serialized_and_read_the_same_increment() {
    let (_directory, runtime) = managed_runtime();
    let root = runtime.workspace().to_path_buf();
    let old = private_history().replace("agy-resume-1", "agy-concurrent-1");
    write_agy_file(&root, "agy-concurrent-1", &old);
    let activities = TranscriptActivityRegistry::new();
    let tracker = runtime
        .prepare_transcript(
            "agy --resume agy-concurrent-1 -p \"task\"",
            None,
            &[],
            Arc::clone(&activities),
            "proc-concurrent",
        )
        .await
        .expect("a tracker");
    let path = agy_path(&root, "agy-concurrent-1");
    let mut updated = old;
    updated.push_str(
        &agy_turn(
            "2026-12-30T12:00:00Z",
            "2026-12-30T12:00:05Z",
            "Concurrent prompt.",
            "Concurrent reply.",
        )
        .replace("agy-resume-1", "agy-concurrent-1"),
    );
    std::fs::write(&path, updated).expect("the appended transcript");
    let stream = CodingConversationTurn::default();
    let (first, second) = tokio::join!(
        tracker.observe(&stream, true),
        tracker.observe(&stream, true)
    );
    let first_slice = first.slice.expect("the first slice");
    let second_slice = second.slice.expect("the second slice");
    assert_eq!(first_slice.prompt.as_deref(), Some("Concurrent prompt."));
    assert_eq!(second_slice.prompt.as_deref(), Some("Concurrent prompt."));
    assert_eq!(first_slice.replies, second_slice.replies);
    assert!(!format!("{first_slice:?}").contains("PRIVATE_OLD"));
    assert!(!format!("{second_slice:?}").contains("PRIVATE_OLD"));
}

#[cfg(unix)]
#[tokio::test]
async fn symlinked_codex_dsh_and_intermediate_dirs_are_refused() {
    let (_directory, runtime) = managed_runtime();
    let root = runtime.workspace().to_path_buf();
    let external = tempfile::tempdir().expect("an external directory");

    // 1. Symlinked `.codex` pointing outside the workspace must not be canonicalized
    //    into a trusted root or scanned/read.
    let ext_codex = external.path().join("codex-outside");
    let ext_rollout = ext_codex
        .join("sessions")
        .join("2026")
        .join("12")
        .join("30")
        .join("rollout-2026-12-30T12-00-00-codex-sym-1.jsonl");
    std::fs::create_dir_all(ext_rollout.parent().expect("parent")).expect("dir");
    std::fs::write(
        &ext_rollout,
        "{\"type\":\"session_meta\",\"payload\":{\"id\":\"codex-sym-1\",\"cwd\":\"/outside\"}}\n",
    )
    .expect("rollout");
    std::os::unix::fs::symlink(&ext_codex, root.join(".codex")).expect("codex symlink");

    let codex_ctx = runtime
        .transcript_context(CodingAgentKind::Codex, None, &[])
        .expect("codex context");
    assert_eq!(codex_ctx.codex_home, root.join(".codex"));
    assert_eq!(
        codex_ctx.trust_root(CodingAgentKind::Codex),
        Some(root.as_path())
    );
    let scan = scan_session_files(CodingAgentKind::Codex, &codex_ctx);
    assert!(!scan.complete);
    assert!(scan.files.is_empty());
    let err = read_historical_slice(
        &runtime,
        CodingAgentKind::Codex,
        "codex-sym-1",
        at("2026-12-30T12:00:00Z"),
        at("2026-12-30T12:01:00Z"),
    )
    .await
    .expect_err("symlinked .codex must be refused");
    assert!(err.contains("symlink"), "{err}");

    // 2. Symlinked `.dsh` pointing outside the workspace must be refused.
    let ext_dsh = external.path().join("dsh-outside");
    let ext_dsh_file = ext_dsh
        .join("sessions")
        .join("proj")
        .join("dsh-sym-1")
        .join("session.v4.jsonl.zstd");
    std::fs::create_dir_all(ext_dsh_file.parent().expect("parent")).expect("dir");
    std::fs::write(&ext_dsh_file, compress_frame("{\"type\":\"session\"}\n")).expect("dsh file");
    std::os::unix::fs::symlink(&ext_dsh, root.join(".dsh")).expect("dsh symlink");

    let err = read_historical_slice(
        &runtime,
        CodingAgentKind::Dsh,
        "dsh-sym-1",
        at("2026-12-30T12:00:00Z"),
        at("2026-12-30T12:01:00Z"),
    )
    .await
    .expect_err("symlinked .dsh must be refused");
    assert!(err.contains("symlink"), "{err}");

    // 3. Symlinked intermediate HOME env override inside workspace must stay
    //    uncanonicalized and be refused on open.
    let ext_home = external.path().join("home-outside");
    write_agy_file(
        &ext_home,
        "agy-mid-sym",
        &agy_turn(
            "2026-12-30T12:00:00Z",
            "2026-12-30T12:00:05Z",
            "MID_SYM_PROMPT",
            "MID_SYM_REPLY",
        ),
    );
    let link_home = root.join("link-home");
    std::os::unix::fs::symlink(&ext_home, &link_home).expect("intermediate home symlink");
    let mid_ctx = runtime
        .transcript_context(
            CodingAgentKind::Agy,
            None,
            &[("HOME".to_owned(), link_home.to_string_lossy().into_owned())],
        )
        .expect("context");
    assert_eq!(mid_ctx.home, link_home);
    assert!(matches!(
        locate_transcript_file(CodingAgentKind::Agy, &mid_ctx, "agy-mid-sym"),
        LocateOutcome::Unsafe(reason) if reason.contains("symlink")
    ));
}

#[test]
fn worker_root_fence_and_hosted_dot_normalization_are_enforced() {
    let worker_dir = tempfile::tempdir().expect("worker tempdir");
    let worker_ws = worker_dir.path().join("workspace");
    let worker_bot = worker_ws.join("bot-w");
    std::fs::create_dir_all(&worker_bot).expect("worker bot");
    let worker = LocalRuntime::worker(&worker_ws)
        .expect("worker runtime")
        .with_working_dir(&worker_bot.to_string_lossy())
        .expect("worker cwd");

    for (key, value) in [
        ("HOME", "/etc"),
        ("DSH_HOME", "/tmp/outside-dsh"),
        ("CODEX_HOME", "../../outside-codex"),
    ] {
        assert!(
            worker
                .transcript_context(
                    CodingAgentKind::Codex,
                    None,
                    &[(key.to_owned(), value.to_owned())],
                )
                .is_none(),
            "Worker must refuse {key}={value} outside workspace root"
        );
    }

    let (_dir, mut hosted) = managed_runtime();
    let root = hosted.workspace().to_path_buf();
    let bot_dir = root.join("bot-a");
    std::fs::create_dir_all(&bot_dir).expect("bot dir");
    hosted = hosted
        .with_working_dir(&bot_dir.to_string_lossy())
        .expect("hosted cwd");
    hosted.hosted = Some(PathBuf::from("/nonexistent/bwrap"));

    let dot_ctx = hosted
        .transcript_context(
            CodingAgentKind::Codex,
            None,
            &[
                ("HOME".to_owned(), "/workspace/./bot-a".to_owned()),
                ("CODEX_HOME".to_owned(), "./.codex-custom".to_owned()),
            ],
        )
        .expect("hosted `.` paths inside /workspace are normalized");
    assert_eq!(dot_ctx.home, bot_dir);
    assert_eq!(dot_ctx.codex_home, bot_dir.join(".codex-custom"));
    assert!(
        hosted
            .transcript_context(
                CodingAgentKind::Codex,
                None,
                &[("HOME".to_owned(), "/workspace/../etc".to_owned())],
            )
            .is_none(),
        "hosted `..` path traversal must be refused"
    );
}

#[cfg(unix)]
#[test]
fn machine_mode_refuses_hidden_trust_root_only_for_affected_agent_kind() {
    let fixture = tempfile::tempdir().expect("fixture");
    let bot_folder = fixture.path().join("bot");
    let hidden = fixture.path().join("neha-config");
    std::fs::create_dir_all(&hidden).expect("hidden dir");
    let runtime =
        LocalRuntime::machine_with_hidden(&bot_folder, vec![hidden.clone()]).expect("machine");

    let env = vec![("DSH_HOME".to_owned(), hidden.to_string_lossy().into_owned())];
    assert!(
        runtime
            .transcript_context(CodingAgentKind::Dsh, None, &env)
            .is_none(),
        "DSH_HOME inside a hidden root must be refused for Dsh"
    );
    assert!(
        runtime
            .transcript_context(CodingAgentKind::Agy, None, &env)
            .is_some(),
        "an unrelated hidden DSH_HOME must not break Agy"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn hosted_opencode_is_refused_and_isolated_opencode_clears_host_env() {
    use std::os::unix::fs::PermissionsExt as _;

    let fixture = tempfile::tempdir().expect("fixture");
    let sentinel = fixture.path().join("spawned.marker");
    let script = fixture.path().join("opencode-probe");
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\n\
             touch '{}'\n\
             printf '{{\"session\":{{\"id\":\"ses_env\",\"cwd\":\"/workspace\"}},\"messages\":[{{\"info\":{{\"role\":\"user\",\"time\":{{\"created\":\"2026-12-30T12:00:00Z\"}}}},\"parts\":[{{\"type\":\"text\",\"text\":\"CARGO=%s|TMP=%s|HOME=%s\"}}]}}]}}' \"${{CARGO_MANIFEST_DIR:-unset}}\" \"${{TMPDIR:-unset}}\" \"$HOME\"\n",
            sentinel.display()
        ),
    )
    .expect("write probe script");
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    let program = script.to_string_lossy().into_owned();

    // 1. Hosted runtime refuses to spawn any host `opencode` process.
    let (_hosted_dir, mut hosted) = managed_runtime();
    hosted.hosted = Some(PathBuf::from("/nonexistent/bwrap"));
    let hosted_ctx = hosted
        .transcript_context(CodingAgentKind::Opencode, None, &[])
        .expect("hosted opencode context");
    assert!(
        run_opencode_command(&program, "ses_env", Some(&hosted_ctx))
            .await
            .is_err()
    );
    assert!(
        !sentinel.exists(),
        "Hosted mode must never spawn the host opencode binary"
    );

    // 2. Managed runtime refuses to spawn if HOME passes through a symlink.
    let (_managed_dir, managed) = managed_runtime();
    let outside = tempfile::tempdir().expect("outside");
    let link_home = managed.workspace().join("sym-home");
    std::os::unix::fs::symlink(outside.path(), &link_home).expect("symlink home");
    let sym_ctx = managed
        .transcript_context(
            CodingAgentKind::Opencode,
            None,
            &[("HOME".to_owned(), link_home.to_string_lossy().into_owned())],
        )
        .expect("symlink home context");
    assert!(
        run_opencode_command(&program, "ses_env", Some(&sym_ctx))
            .await
            .is_err()
    );
    assert!(
        !sentinel.exists(),
        "symlinked HOME must be refused before spawning opencode"
    );

    // 3. Managed isolated_env calls env_clear() so ambient host vars (such as
    //    CARGO_MANIFEST_DIR) never leak into opencode.
    let managed_ctx = managed
        .transcript_context(CodingAgentKind::Opencode, None, &[])
        .expect("managed opencode context");
    let stdout = run_opencode_command(&program, "ses_env", Some(&managed_ctx))
        .await
        .expect("isolated opencode runs");
    assert!(sentinel.exists());
    let slice = parse_opencode_export(&stdout, None).expect("export parses");
    let expected = format!(
        "CARGO=unset|TMP={}|HOME={}",
        managed.workspace().join(".tmp").display(),
        managed.workspace().display()
    );
    assert_eq!(slice.prompt.as_deref(), Some(expected.as_str()));
}

#[cfg(unix)]
#[test]
fn open_file_below_root_rejects_symlinks_escapes_and_hard_links() {
    let dir = tempfile::tempdir().expect("root dir");
    let outside = tempfile::tempdir().expect("outside dir");
    let root = std::fs::canonicalize(dir.path()).expect("canonical root");
    let outside_root = std::fs::canonicalize(outside.path()).expect("canonical outside");

    // Normal file succeeds.
    let sub = root.join("sub");
    std::fs::create_dir_all(&sub).expect("sub dir");
    let file_path = sub.join("ok.jsonl");
    std::fs::write(&file_path, "hello").expect("write ok");
    let (_file, meta) =
        open_file_below_root(&root, &file_path, true).expect("normal file opens cleanly");
    assert_eq!(meta.len(), 5);

    // Escape outside root is refused.
    let outside_file = outside_root.join("secret.jsonl");
    std::fs::write(&outside_file, "secret").expect("write outside");
    assert!(matches!(
        open_file_below_root(&root, &outside_file, true),
        Err(OpenBelowError::Unsafe(_))
    ));

    // Symlinked root, intermediate dir, and leaf are all refused with "symlink".
    let sym_root = outside_root.join("sym-root");
    std::os::unix::fs::symlink(&root, &sym_root).expect("sym root");
    assert!(matches!(
        open_file_below_root(&sym_root, &sym_root.join("sub").join("ok.jsonl"), true),
        Err(OpenBelowError::Unsafe(msg)) if msg.contains("symlink")
    ));

    let sym_dir = root.join("sym-dir");
    std::os::unix::fs::symlink(&outside_root, &sym_dir).expect("sym dir");
    assert!(matches!(
        open_file_below_root(&root, &sym_dir.join("secret.jsonl"), true),
        Err(OpenBelowError::Unsafe(msg)) if msg.contains("symlink")
    ));

    let sym_leaf = sub.join("sym.jsonl");
    std::os::unix::fs::symlink(&outside_file, &sym_leaf).expect("sym leaf");
    assert!(matches!(
        open_file_below_root(&root, &sym_leaf, true),
        Err(OpenBelowError::Unsafe(msg)) if msg.contains("symlink")
    ));

    // Hard link is rejected when reject_hard_links = true, allowed when false.
    let hard_target = root.join("hard-a.jsonl");
    let hard_alias = sub.join("hard-b.jsonl");
    std::fs::write(&hard_target, "shared").expect("hard target");
    std::fs::hard_link(&hard_target, &hard_alias).expect("hard link");
    assert!(matches!(
        open_file_below_root(&root, &hard_alias, true),
        Err(OpenBelowError::Unsafe(msg)) if msg.contains("hard link")
    ));
    assert!(open_file_below_root(&root, &hard_alias, false).is_ok());

    // Missing file returns NotFound.
    assert!(matches!(
        open_file_below_root(&root, &sub.join("missing.jsonl"), true),
        Err(OpenBelowError::NotFound)
    ));
}

#[test]
fn codex_session_id_from_path_handles_multibyte_utf8_without_panicking() {
    let (_directory, runtime) = managed_runtime();
    let context = runtime
        .transcript_context(CodingAgentKind::Codex, None, &[])
        .expect("codex context");

    // 14 three-byte CJK chars (42 bytes) + "-sess1": `bytes.len() - 36` lands
    // inside a multibyte UTF-8 character and previously panicked.
    let utf8_path = context
        .codex_home
        .join("sessions")
        .join("2026")
        .join("12")
        .join("30")
        .join("rollout-会话名称会话名称会话名称会话-sess1.jsonl");
    assert_eq!(
        session_id_from_path(CodingAgentKind::Codex, &context, &utf8_path).as_deref(),
        Some("sess1")
    );

    // Valid UUID suffix after a multibyte prefix still extracts the full UUID.
    let uuid_path = context
        .codex_home
        .join("sessions")
        .join("2026")
        .join("12")
        .join("30")
        .join("rollout-中文-01234567-89ab-cdef-0123-456789abcdef.jsonl");
    assert_eq!(
        session_id_from_path(CodingAgentKind::Codex, &context, &uuid_path).as_deref(),
        Some("01234567-89ab-cdef-0123-456789abcdef")
    );
}
