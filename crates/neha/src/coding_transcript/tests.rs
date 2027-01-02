use super::*;

fn at(text: &str) -> Timestamp {
    text.parse().expect("a timestamp")
}

const AGY_FIXTURE: &str = concat!(
    "{\"type\":\"USER_INPUT\",\"conversation_id\":\"agy-synthetic-1\",",
    "\"workspace\":\"/workspace/demo\",\"created_at\":\"2026-12-30T12:00:00Z\",",
    "\"step\":208,\"content\":\"<USER_REQUEST>\\n请检查渲染管线中未展开的命令表达式。\\n</USER_REQUEST>\"}\n",
    "{\"type\":\"PLANNER_RESPONSE\",\"conversation_id\":\"agy-synthetic-1\",",
    "\"status\":\"RUNNING\",\"created_at\":\"2026-12-30T12:00:01Z\",",
    "\"content\":\"<thinking>检查调用链</thinking>\"}\n",
    "{\"type\":\"PLANNER_RESPONSE\",\"conversation_id\":\"agy-synthetic-1\",",
    "\"status\":\"DONE\",\"created_at\":\"2026-12-30T12:00:05Z\",",
    "\"content\":\"<thinking>整理结论</thinking>已定位问题并完成修复。\"}\n",
);

const CLAUDE_FIXTURE: &str = concat!(
    "{\"type\":\"user\",\"sessionId\":\"claude-synthetic-1\",\"cwd\":\"/workspace/demo\",",
    "\"timestamp\":\"2026-12-30T12:00:00Z\",\"isMeta\":true,",
    "\"message\":{\"role\":\"user\",\"content\":\"<command-name>/help</command-name>\"}}\n",
    "{\"type\":\"user\",\"sessionId\":\"claude-synthetic-1\",",
    "\"timestamp\":\"2026-12-30T12:00:01Z\",",
    "\"message\":{\"role\":\"user\",\"content\":[{\"type\":\"text\",",
    "\"text\":\"<command-message>compact</command-message>\"}]}}\n",
    "{\"type\":\"user\",\"sessionId\":\"claude-synthetic-1\",",
    "\"timestamp\":\"2026-12-30T12:00:02Z\",",
    "\"message\":{\"role\":\"user\",\"content\":[{\"type\":\"text\",",
    "\"text\":\"Fix the streaming parser.\"}]}}\n",
    "{\"type\":\"assistant\",\"sessionId\":\"claude-synthetic-1\",",
    "\"timestamp\":\"2026-12-30T12:00:03Z\",",
    "\"message\":{\"content\":[{\"type\":\"text\",\"text\":\"I will read the parser.\"},",
    "{\"type\":\"tool_use\",\"id\":\"toolu_1\",\"name\":\"Read\"}]}}\n",
    "{\"type\":\"assistant\",\"sessionId\":\"claude-synthetic-1\",",
    "\"timestamp\":\"2026-12-30T12:00:04Z\",",
    "\"message\":{\"content\":[{\"type\":\"text\",\"text\":\"Parser fixed.\"}]}}\n",
    "{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,",
    "\"result\":\"Parser fixed.\",\"timestamp\":\"2026-12-30T12:00:05Z\"}\n",
);

const CODEX_FIXTURE: &str = concat!(
    "{\"type\":\"session_meta\",\"timestamp\":\"2026-12-30T11:59:59Z\",",
    "\"payload\":{\"id\":\"codex-synthetic-1\",\"cwd\":\"/workspace/demo\",",
    "\"originator\":\"codex_cli_rs\"}}\n",
    "{\"type\":\"response_item\",\"timestamp\":\"2026-12-30T12:00:00Z\",",
    "\"payload\":{\"type\":\"message\",\"role\":\"user\",\"content\":[",
    "{\"type\":\"input_text\",\"text\":\"# AGENTS.md instructions\\nDo not leak this.\"}]}}\n",
    "{\"type\":\"response_item\",\"timestamp\":\"2026-12-30T12:00:01Z\",",
    "\"payload\":{\"type\":\"message\",\"role\":\"user\",\"content\":[",
    "{\"type\":\"input_text\",\"text\":\"<environment_context>\\n<shell>sh</shell>\\n</environment_context>\"}]}}\n",
    "{\"type\":\"event_msg\",\"timestamp\":\"2026-12-30T12:00:02Z\",",
    "\"payload\":{\"type\":\"task_started\"}}\n",
    "{\"type\":\"response_item\",\"timestamp\":\"2026-12-30T12:00:02Z\",",
    "\"payload\":{\"type\":\"message\",\"role\":\"user\",\"content\":[",
    "{\"type\":\"input_text\",\"text\":\"Refactor the transcript reader.\"}]}}\n",
    "{\"type\":\"response_item\",\"timestamp\":\"2026-12-30T12:00:03Z\",",
    "\"payload\":{\"type\":\"function_call\",\"name\":\"read_file\",\"arguments\":\"{}\"}}\n",
    "{\"type\":\"response_item\",\"timestamp\":\"2026-12-30T12:00:04Z\",",
    "\"payload\":{\"type\":\"message\",\"role\":\"assistant\",\"content\":[",
    "{\"type\":\"output_text\",\"text\":\"Refactor complete.\"}]}}\n",
    "{\"type\":\"event_msg\",\"timestamp\":\"2026-12-30T12:00:05Z\",",
    "\"payload\":{\"type\":\"task_complete\",\"last_agent_message\":\"Refactor complete.\"}}\n",
);

const PI_FIXTURE: &str = concat!(
    "{\"type\":\"session\",\"id\":\"pi-synthetic-1\",\"cwd\":\"/workspace/demo\",",
    "\"timestamp\":\"2026-12-30T11:59:59Z\"}\n",
    "{\"type\":\"message\",\"timestamp\":\"2026-12-30T12:00:00Z\",",
    "\"message\":{\"role\":\"user\",\"timestamp\":\"2026-12-30T12:00:00Z\",",
    "\"content\":[{\"type\":\"text\",\"text\":\"Inspect the paste handler.\"}]}}\n",
    "{\"type\":\"message\",\"timestamp\":\"2026-12-30T12:00:01Z\",",
    "\"message\":{\"role\":\"assistant\",\"timestamp\":\"2026-12-30T12:00:01Z\",",
    "\"content\":[{\"type\":\"text\",\"text\":\"Reading the handler.\"},",
    "{\"type\":\"toolCall\",\"name\":\"read_file\"}],\"stopReason\":\"toolUse\"}}\n",
    "{\"type\":\"message\",\"timestamp\":\"2026-12-30T12:00:02Z\",",
    "\"message\":{\"role\":\"assistant\",\"timestamp\":\"2026-12-30T12:00:02Z\",",
    "\"content\":[{\"type\":\"text\",\"text\":\"Handler fixed.\"}],",
    "\"stopReason\":\"stop\"}}\n",
);

const DSH_FIXTURE: &str = concat!(
    "{\"type\":\"session\",\"sessionId\":\"dsh-synthetic-1\",\"cwd\":\"/workspace/demo\",",
    "\"time\":\"2026-12-30T11:59:59Z\"}\n",
    "{\"type\":\"turn/start\",\"data\":{\"turn\":1},\"time\":\"2026-12-30T12:00:00Z\"}\n",
    "{\"type\":\"user/message\",\"data\":{\"source\":{\"kind\":\"user\"},\"content\":[",
    "{\"type\":\"text\",\"text\":\"Explain the zstd frame reader.\"}]},",
    "\"time\":\"2026-12-30T12:00:00Z\"}\n",
    "{\"type\":\"tool/call\",\"data\":{\"tool\":\"read_file\"},\"time\":\"2026-12-30T12:00:01Z\"}\n",
    "{\"type\":\"assistant/message\",\"data\":{\"turn\":1,\"message\":{\"content\":[",
    "{\"type\":\"text\",\"text\":\"It decodes each appended frame.\"}]}},",
    "\"time\":\"2026-12-30T12:00:02Z\"}\n",
    "{\"type\":\"turn/end\",\"data\":{\"turn\":1,\"reason\":{\"kind\":\"completed\"}},",
    "\"time\":\"2026-12-30T12:00:03Z\"}\n",
);

const DSH_PROJCACHE: &str = concat!(
    "{\"record\":{\"identity\":{\"cwd\":\"/workspace/demo\"},",
    "\"rows\":{\"sessionStats\":{\"val\":{\"openStep\":\"step-2\",\"turns\":2}},",
    "\"sessionListMetadata\":{\"val\":{\"lastPromptAt\":1767000000000}},",
    "\"title\":{\"val\":\"Synthetic demo\"}}}}\n"
);

const OPENCODE_FIXTURE: &str = concat!(
    "{\"session\":{\"id\":\"ses_synthetic_1\",\"cwd\":\"/workspace/demo\",",
    "\"title\":\"Synthetic demo\"},\"messages\":[",
    "{\"info\":{\"role\":\"user\",\"time\":{\"created\":\"2026-12-30T12:00:00Z\"}},",
    "\"parts\":[{\"type\":\"text\",\"text\":\"Summarize the retry logic.\"}]},",
    "{\"info\":{\"role\":\"assistant\",\"time\":{\"created\":\"2026-12-30T12:00:01Z\"}},",
    "\"parts\":[{\"type\":\"tool\",\"tool\":\"bash\"},",
    "{\"type\":\"text\",\"text\":\"It retries once after a timeout.\"}]}]}\n"
);

#[test]
fn six_agent_golden_fixtures_reduce_prompt_replies_times_and_entry() {
    let agy = parse_agy_transcript(AGY_FIXTURE, None);
    assert_eq!(agy.session_id.as_deref(), Some("agy-synthetic-1"));
    assert_eq!(agy.cwd.as_deref(), Some("/workspace/demo"));
    assert_eq!(
        agy.prompt.as_deref(),
        Some("请检查渲染管线中未展开的命令表达式。")
    );
    assert_eq!(agy.replies, vec!["已定位问题并完成修复。".to_owned()]);
    assert_eq!(agy.reply_times, vec![Some(at("2026-12-30T12:00:05Z"))]);
    assert_eq!(agy.status, Some(CodingTurnStatus::Completed));
    assert!(agy.entered_session);
    let agy_running = parse_agy_transcript(
        &AGY_FIXTURE.lines().take(2).collect::<Vec<_>>().join("\n"),
        None,
    );
    assert!(agy_running.replies.is_empty());
    assert!(agy_running.reply_times.is_empty());
    assert_eq!(agy_running.status, None);

    let claude = parse_claude_transcript(CLAUDE_FIXTURE, None);
    assert_eq!(claude.session_id.as_deref(), Some("claude-synthetic-1"));
    assert_eq!(claude.cwd.as_deref(), Some("/workspace/demo"));
    assert_eq!(claude.prompt.as_deref(), Some("Fix the streaming parser."));
    assert_eq!(
        claude.replies,
        vec![
            "I will read the parser.".to_owned(),
            "Parser fixed.".to_owned()
        ]
    );
    assert_eq!(
        claude.reply_times,
        vec![
            Some(at("2026-12-30T12:00:03Z")),
            Some(at("2026-12-30T12:00:04Z"))
        ]
    );
    assert_eq!(claude.status, Some(CodingTurnStatus::Completed));
    assert!(claude.entered_session);

    let codex = parse_codex_transcript(CODEX_FIXTURE, None);
    assert_eq!(codex.session_id.as_deref(), Some("codex-synthetic-1"));
    assert_eq!(codex.cwd.as_deref(), Some("/workspace/demo"));
    assert_eq!(
        codex.prompt.as_deref(),
        Some("Refactor the transcript reader.")
    );
    assert_eq!(codex.replies, vec!["Refactor complete.".to_owned()]);
    assert_eq!(codex.reply_times, vec![Some(at("2026-12-30T12:00:04Z"))]);
    assert_eq!(codex.status, Some(CodingTurnStatus::Completed));
    assert!(codex.entered_session);

    let pi = parse_pi_transcript(PI_FIXTURE, None);
    assert_eq!(pi.session_id.as_deref(), Some("pi-synthetic-1"));
    assert_eq!(pi.cwd.as_deref(), Some("/workspace/demo"));
    assert_eq!(pi.prompt.as_deref(), Some("Inspect the paste handler."));
    assert_eq!(
        pi.replies,
        vec![
            "Reading the handler.".to_owned(),
            "Handler fixed.".to_owned()
        ]
    );
    assert_eq!(
        pi.reply_times,
        vec![
            Some(at("2026-12-30T12:00:01Z")),
            Some(at("2026-12-30T12:00:02Z"))
        ]
    );
    assert_eq!(pi.status, Some(CodingTurnStatus::Completed));
    assert!(pi.entered_session);

    let dsh = parse_dsh_transcript(DSH_FIXTURE, Some(DSH_PROJCACHE), None);
    assert_eq!(dsh.session_id.as_deref(), Some("dsh-synthetic-1"));
    assert_eq!(dsh.cwd.as_deref(), Some("/workspace/demo"));
    assert_eq!(
        dsh.prompt.as_deref(),
        Some("Explain the zstd frame reader.")
    );
    assert_eq!(
        dsh.replies,
        vec!["It decodes each appended frame.".to_owned()]
    );
    assert_eq!(dsh.reply_times, vec![Some(at("2026-12-30T12:00:02Z"))]);
    assert_eq!(dsh.status, Some(CodingTurnStatus::Completed));
    assert!(dsh.entered_session);

    let opencode = parse_opencode_export(OPENCODE_FIXTURE, None).expect("a known export shape");
    assert_eq!(opencode.session_id.as_deref(), Some("ses_synthetic_1"));
    assert_eq!(opencode.cwd.as_deref(), Some("/workspace/demo"));
    assert_eq!(
        opencode.prompt.as_deref(),
        Some("Summarize the retry logic.")
    );
    assert_eq!(
        opencode.replies,
        vec!["It retries once after a timeout.".to_owned()]
    );
    assert_eq!(opencode.reply_times, vec![Some(at("2026-12-30T12:00:01Z"))]);
    assert!(opencode.entered_session);
}

#[test]
fn transcript_metadata_and_agy_history_and_dsh_projcache_reduce() {
    assert_eq!(
        parse_transcript_metadata(CodingAgentKind::Agy, AGY_FIXTURE),
        TranscriptMetadata {
            session_id: Some("agy-synthetic-1".to_owned()),
            cwd: Some("/workspace/demo".to_owned()),
        }
    );
    assert_eq!(
        parse_transcript_metadata(CodingAgentKind::Claude, CLAUDE_FIXTURE)
            .session_id
            .as_deref(),
        Some("claude-synthetic-1")
    );
    assert_eq!(
        parse_transcript_metadata(CodingAgentKind::Codex, CODEX_FIXTURE)
            .cwd
            .as_deref(),
        Some("/workspace/demo")
    );
    assert_eq!(
        parse_transcript_metadata(CodingAgentKind::Pi, PI_FIXTURE)
            .session_id
            .as_deref(),
        Some("pi-synthetic-1")
    );
    assert_eq!(
        parse_transcript_metadata(CodingAgentKind::Dsh, DSH_FIXTURE)
            .session_id
            .as_deref(),
        Some("dsh-synthetic-1")
    );
    let history = concat!(
        "{\"conversationId\":\"old-session\",\"workspace\":\"/workspace/old\"}\n",
        "{\"conversationId\":\"new-session\",\"workspace\":\"/workspace/new\"}\n",
        "{\"display\":\"follow up\",\"workspace\":\"/workspace/new\"}\n"
    );
    assert_eq!(
        parse_agy_history_cwd(history, "new-session").as_deref(),
        Some("/workspace/new")
    );
    assert_eq!(parse_agy_history_cwd(history, "missing"), None);
    let projection = parse_dsh_projcache(DSH_PROJCACHE);
    assert_eq!(projection.cwd.as_deref(), Some("/workspace/demo"));
    assert!(projection.open_turn);
    assert_eq!(projection.title.as_deref(), Some("Synthetic demo"));
    assert!(projection.last_prompt_at.is_some());
    let live = parse_dsh_transcript(
        "{\"type\":\"turn/start\",\"data\":{\"turn\":1},\"time\":\"2026-12-30T12:00:00Z\"}",
        Some(DSH_PROJCACHE),
        None,
    );
    assert_eq!(live.cwd.as_deref(), Some("/workspace/demo"));
    assert!(live.replies.is_empty());
    assert!(live.reply_times.is_empty());
    assert_eq!(live.status, None);
}

#[test]
fn opencode_window_excludes_messages_outside_the_turn() {
    let start = at("2026-12-30T12:00:00Z");
    let end = at("2026-12-30T12:00:00Z");
    let window = TranscriptWindow::bounded(start, end);
    let slice = parse_opencode_export(OPENCODE_FIXTURE, Some(&window)).expect("known export");
    assert_eq!(slice.prompt.as_deref(), Some("Summarize the retry logic."));
    assert!(slice.replies.is_empty());
    assert!(slice.reply_times.is_empty());
    assert!(slice.entered_session);
}

#[test]
fn codex_event_messages_are_a_fallback_when_response_items_carry_no_text() {
    let text = concat!(
        "{\"type\":\"event_msg\",\"timestamp\":\"2026-12-30T12:00:00Z\",",
        "\"payload\":{\"type\":\"user_message\",\"message\":\"Fallback codex prompt.\"}}\n",
        "{\"type\":\"event_msg\",\"timestamp\":\"2026-12-30T12:00:01Z\",",
        "\"payload\":{\"type\":\"agent_message\",\"message\":\"Fallback codex reply.\"}}\n",
        "{\"type\":\"event_msg\",\"timestamp\":\"2026-12-30T12:00:02Z\",",
        "\"payload\":{\"type\":\"task_complete\",\"last_agent_message\":\"Fallback codex reply.\"}}\n",
    );
    let slice = parse_codex_transcript(text, None);
    assert_eq!(slice.prompt.as_deref(), Some("Fallback codex prompt."));
    assert_eq!(slice.replies, vec!["Fallback codex reply.".to_owned()]);
    assert_eq!(slice.reply_times, vec![Some(at("2026-12-30T12:00:01Z"))]);
    assert_eq!(slice.status, Some(CodingTurnStatus::Completed));
}

#[test]
fn no_turn_recorded_is_omitted_when_false_and_round_trips_when_true() {
    let off = CodingConversationTurn::default();
    let value = serde_json::to_value(&off).unwrap();
    assert!(value.get("no_turn_recorded").is_none());
    let on = CodingConversationTurn {
        no_turn_recorded: true,
        ..CodingConversationTurn::default()
    };
    let json = serde_json::to_string(&on).unwrap();
    assert!(
        serde_json::from_str::<CodingConversationTurn>(&json)
            .unwrap()
            .no_turn_recorded
    );
}

#[test]
fn a_transcript_slice_never_exposes_bytes_before_its_watermark() {
    let mut full = String::new();
    for index in 0..10 {
        full.push_str(&format!(
            "{{\"type\":\"USER_INPUT\",\"conversation_id\":\"conv-1\",\"created_at\":\"2026-12-30T10:{index:02}:00Z\",\"content\":\"PRIVATE_OLD_TURN_{index}\"}}\n\
             {{\"type\":\"PLANNER_RESPONSE\",\"conversation_id\":\"conv-1\",\"status\":\"DONE\",\"created_at\":\"2026-12-30T10:{index:02}:30Z\",\"content\":\"PRIVATE_OLD_REPLY_{index}\"}}\n"
        ));
    }
    let watermark = full.len();
    full.push_str(
        "{\"type\":\"USER_INPUT\",\"conversation_id\":\"conv-1\",\"created_at\":\"2026-12-30T12:00:00Z\",\"content\":\"<USER_REQUEST>Current public turn.</USER_REQUEST>\"}\n\
         {\"type\":\"PLANNER_RESPONSE\",\"conversation_id\":\"conv-1\",\"status\":\"DONE\",\"created_at\":\"2026-12-30T12:00:05Z\",\"content\":\"Current public reply.\"}\n",
    );
    let slice = parse_agy_transcript(&full[watermark..], None);
    assert_eq!(slice.prompt.as_deref(), Some("Current public turn."));
    assert_eq!(slice.replies, vec!["Current public reply.".to_owned()]);
    assert_eq!(slice.reply_times, vec![Some(at("2026-12-30T12:00:05Z"))]);
    let rendered = format!("{slice:?}");
    assert!(!rendered.contains("PRIVATE_OLD"));
}

#[test]
fn an_empty_increment_yields_no_turn_recorded_only_when_transcript_is_readable() {
    let stream = CodingConversationTurn {
        agent_session_id: Some("conv-1".to_owned()),
        status: CodingTurnStatus::Completed,
        ..CodingConversationTurn::default()
    };
    let empty = TranscriptSlice::default();
    let turn = merge_stream_and_transcript(
        CodingAgentKind::Agy,
        "agy --resume conv-1 -p \"$(cat $WS/task.txt)\"",
        "",
        false,
        &stream,
        Some(&empty),
    );
    assert!(turn.no_turn_recorded);
    assert_eq!(turn.prompt, None);
    assert_eq!(turn.prompt_source.as_deref(), Some("task.txt"));
    assert!(turn.replies.is_empty());

    let unreadable = merge_stream_and_transcript(
        CodingAgentKind::Agy,
        "agy --resume conv-1 -p \"task\"",
        "",
        false,
        &stream,
        None,
    );
    assert!(!unreadable.no_turn_recorded);

    let replied = CodingConversationTurn {
        replies: vec!["streamed".to_owned()],
        ..stream.clone()
    };
    let fallback = merge_stream_and_transcript(
        CodingAgentKind::Agy,
        "agy --resume conv-1 -p \"task\"",
        "",
        false,
        &replied,
        None,
    );
    assert_eq!(fallback.replies, vec!["streamed".to_owned()]);
    assert!(!fallback.no_turn_recorded);
    let turn = merge_stream_and_transcript(
        CodingAgentKind::Agy,
        "agy --resume conv-1 -p \"task\"",
        "",
        false,
        &replied,
        Some(&empty),
    );
    assert!(!turn.no_turn_recorded);
    assert_eq!(turn.replies, vec!["streamed".to_owned()]);

    let truncated = TranscriptSlice {
        truncated: true,
        ..TranscriptSlice::default()
    };
    let turn = merge_stream_and_transcript(
        CodingAgentKind::Agy,
        "agy --resume conv-1 -p \"task\"",
        "",
        false,
        &stream,
        Some(&truncated),
    );
    assert!(!turn.no_turn_recorded);
    assert!(!CodingTranscriptSlice::from_slice("conv-1", &truncated).no_turn_recorded);
}

#[test]
fn merge_rules_prefer_transcript_prompt_and_follow_running_or_exited_replies() {
    let transcript = TranscriptSlice {
        session_id: Some("conv-1".to_owned()),
        prompt: Some("Transcript prompt".to_owned()),
        replies: vec!["Transcript reply".to_owned()],
        reply_times: vec![Some(at("2026-12-30T12:00:03Z"))],
        user_messages: 1,
        entered_session: true,
        ..TranscriptSlice::default()
    };
    let running_stream = CodingConversationTurn {
        prompt: Some("Stream prompt".to_owned()),
        replies: vec!["Streamed reply that is much longer than disk".to_owned()],
        status: CodingTurnStatus::Running,
        ..CodingConversationTurn::default()
    };
    let running = merge_stream_and_transcript(
        CodingAgentKind::Claude,
        "claude -p --output-format stream-json \"Stream prompt\"",
        "",
        true,
        &running_stream,
        Some(&transcript),
    );
    assert_eq!(running.prompt.as_deref(), Some("Transcript prompt"));
    assert_eq!(
        running.replies,
        vec!["Streamed reply that is much longer than disk".to_owned()]
    );
    assert!(running.reply_times.is_empty());

    let lagging_stream = CodingConversationTurn {
        replies: vec!["Short".to_owned()],
        status: CodingTurnStatus::Running,
        ..CodingConversationTurn::default()
    };
    let running = merge_stream_and_transcript(
        CodingAgentKind::Claude,
        "claude -p --output-format stream-json \"task\"",
        "",
        true,
        &lagging_stream,
        Some(&transcript),
    );
    assert_eq!(running.replies, vec!["Transcript reply".to_owned()]);
    assert_eq!(running.reply_times, vec![Some(at("2026-12-30T12:00:03Z"))]);

    let exited_stream = CodingConversationTurn {
        prompt: Some("Stream prompt".to_owned()),
        replies: vec!["Complete stream reply from stdout".to_owned()],
        status: CodingTurnStatus::Completed,
        ..CodingConversationTurn::default()
    };
    let exited = merge_stream_and_transcript(
        CodingAgentKind::Claude,
        "claude -p --output-format stream-json \"Stream prompt\"",
        "",
        false,
        &exited_stream,
        Some(&transcript),
    );
    assert_eq!(exited.replies, vec!["Transcript reply".to_owned()]);
    assert_eq!(exited.reply_times, vec![Some(at("2026-12-30T12:00:03Z"))]);
    assert_eq!(exited.agent_session_id.as_deref(), Some("conv-1"));
    assert!(!exited.no_turn_recorded);
}

#[test]
fn merge_uses_the_reply_times_of_whichever_side_wins_and_stays_deterministic() {
    let transcript = TranscriptSlice {
        prompt: Some("Transcript prompt".to_owned()),
        replies: vec!["Transcript reply".to_owned()],
        reply_times: vec![Some(at("2026-12-30T12:00:04Z"))],
        user_messages: 1,
        entered_session: true,
        ..TranscriptSlice::default()
    };
    let stream = CodingConversationTurn {
        replies: vec!["Stream reply from the retained ring".to_owned()],
        reply_times: vec![Some(at("2026-12-30T12:00:02Z"))],
        status: CodingTurnStatus::Running,
        ..CodingConversationTurn::default()
    };
    let first = merge_stream_and_transcript(
        CodingAgentKind::Agy,
        "agy --resume conv-1 -p \"task\" > /tmp/run.log 2>&1",
        "",
        true,
        &stream,
        Some(&transcript),
    );
    let second = merge_stream_and_transcript(
        CodingAgentKind::Agy,
        "agy --resume conv-1 -p \"task\" > /tmp/run.log 2>&1",
        "",
        true,
        &stream,
        Some(&transcript),
    );
    assert_eq!(first, second);
    assert_eq!(first.prompt.as_deref(), Some("Transcript prompt"));
    assert_eq!(
        first.replies,
        vec!["Stream reply from the retained ring".to_owned()]
    );
    assert_eq!(first.reply_times, vec![Some(at("2026-12-30T12:00:02Z"))]);
    assert!(!first.live_replies_unavailable);

    let silent_stream = CodingConversationTurn {
        status: CodingTurnStatus::Running,
        ..CodingConversationTurn::default()
    };
    let transcript_only = merge_stream_and_transcript(
        CodingAgentKind::Agy,
        "agy --resume conv-1 -p \"task\" > /tmp/run.log 2>&1",
        "",
        true,
        &silent_stream,
        Some(&transcript),
    );
    assert_eq!(transcript_only.replies, vec!["Transcript reply".to_owned()]);
    assert_eq!(
        transcript_only.reply_times,
        vec![Some(at("2026-12-30T12:00:04Z"))]
    );
    assert!(!transcript_only.live_replies_unavailable);

    let undated_transcript = TranscriptSlice {
        replies: vec!["Transcript reply".to_owned()],
        ..TranscriptSlice::default()
    };
    let undated = merge_stream_and_transcript(
        CodingAgentKind::Agy,
        "agy --resume conv-1 -p \"task\"",
        "",
        false,
        &silent_stream,
        Some(&undated_transcript),
    );
    assert_eq!(undated.replies, vec!["Transcript reply".to_owned()]);
    assert!(undated.reply_times.is_empty());
}

#[test]
fn live_replies_unavailable_follows_the_observability_truth_table() {
    let running_unstructured = CodingConversationTurn {
        status: CodingTurnStatus::Running,
        stream_structured: false,
        stream_unstructured: true,
        ..CodingConversationTurn::default()
    };
    let running_structured = CodingConversationTurn {
        status: CodingTurnStatus::Running,
        stream_structured: true,
        stream_unstructured: false,
        ..CodingConversationTurn::default()
    };
    let running_silent = CodingConversationTurn {
        status: CodingTurnStatus::Running,
        ..CodingConversationTurn::default()
    };
    let redirect = "agy --resume conv-1 -p \"task\" > /tmp/run.log 2>&1";
    let direct = "agy --resume conv-1 -p \"task\"";

    // Redirected output with no readable log.
    let redirected = merge_stream_and_transcript(
        CodingAgentKind::Agy,
        redirect,
        "",
        true,
        &running_silent,
        None,
    );
    assert!(redirected.live_replies_unavailable);

    // Unstructured bytes with no readable log.
    let unstructured = merge_stream_and_transcript(
        CodingAgentKind::Agy,
        direct,
        "",
        true,
        &running_unstructured,
        None,
    );
    assert!(unstructured.live_replies_unavailable);

    // Structured stream events prove live replies are observable.
    let structured = merge_stream_and_transcript(
        CodingAgentKind::Agy,
        redirect,
        "",
        true,
        &running_structured,
        None,
    );
    assert!(!structured.live_replies_unavailable);

    // A readable native transcript keeps the reply position blank.
    let readable = merge_stream_and_transcript(
        CodingAgentKind::Agy,
        redirect,
        "",
        true,
        &running_unstructured,
        Some(&TranscriptSlice::default()),
    );
    assert!(!readable.live_replies_unavailable);

    // An ended turn never carries the running-only fact.
    let ended = merge_stream_and_transcript(
        CodingAgentKind::Agy,
        redirect,
        "",
        false,
        &CodingConversationTurn {
            status: CodingTurnStatus::Completed,
            stream_structured: false,
            stream_unstructured: true,
            ..CodingConversationTurn::default()
        },
        None,
    );
    assert!(!ended.live_replies_unavailable);

    // No bytes and no redirect is not evidence of invisibility.
    let silent = merge_stream_and_transcript(
        CodingAgentKind::Agy,
        direct,
        "",
        true,
        &running_silent,
        None,
    );
    assert!(!silent.live_replies_unavailable);
}

#[test]
fn merge_rejects_shell_expression_prompts_and_falls_back_to_command_or_stdin() {
    let transcript = TranscriptSlice {
        prompt: Some("$(cat $WS/brief.txt)".to_owned()),
        user_messages: 1,
        entered_session: true,
        ..TranscriptSlice::default()
    };
    let stream = CodingConversationTurn {
        prompt: Some("$(cat $WS/brief.txt)".to_owned()),
        status: CodingTurnStatus::Completed,
        ..CodingConversationTurn::default()
    };
    let turn = merge_stream_and_transcript(
        CodingAgentKind::Agy,
        "agy --resume conv-1 --dangerously-skip-permissions -p \"$(cat $WS/brief.txt)\"",
        "",
        false,
        &stream,
        Some(&transcript),
    );
    assert_eq!(turn.prompt, None);
    assert_eq!(turn.prompt_source.as_deref(), Some("brief.txt"));

    let fallback = merge_stream_and_transcript(
        CodingAgentKind::Dsh,
        "cat /tmp/task.md | dsh --json",
        "stdin instruction",
        true,
        &CodingConversationTurn::default(),
        None,
    );
    assert_eq!(fallback.prompt.as_deref(), Some("stdin instruction"));
}

#[test]
fn merged_turns_stay_within_the_sixteen_kib_budget() {
    let huge_reply = "回".repeat(20_000);
    let transcript = TranscriptSlice {
        prompt: Some("P".repeat(8_000)),
        replies: vec![huge_reply.clone()],
        reply_times: vec![Some(at("2026-12-30T12:00:03Z"))],
        user_messages: 1,
        entered_session: true,
        truncated: false,
        ..TranscriptSlice::default()
    };
    let stream = CodingConversationTurn {
        prompt: Some("S".repeat(8_000)),
        replies: vec![huge_reply],
        status: CodingTurnStatus::Completed,
        ..CodingConversationTurn::default()
    };
    let turn = merge_stream_and_transcript(
        CodingAgentKind::Claude,
        "claude -p --output-format stream-json \"task\"",
        "",
        false,
        &stream,
        Some(&transcript),
    );
    assert!(serde_json::to_string(&turn).unwrap().len() <= MAX_TRANSCRIPT_TURN_BYTES);
    assert!(turn.truncated);
    assert_eq!(turn.replies.len(), 1);
    assert_eq!(turn.reply_times.len(), 1);
    assert_eq!(turn.reply_times[0], Some(at("2026-12-30T12:00:03Z")));
    let slice = CodingTranscriptSlice::from_slice("conv-1", &transcript);
    let json = serde_json::to_string(&slice).unwrap();
    let decoded: CodingTranscriptSlice = serde_json::from_str(&json).unwrap();
    assert_eq!(decoded, slice);
    assert_eq!(decoded.reply_times, vec![Some(at("2026-12-30T12:00:03Z"))]);
}

#[test]
fn transcript_reply_count_is_bounded_and_keeps_the_newest_replies() {
    let mut text = String::new();
    for index in 0..100 {
        let minute = index / 60;
        let second = index % 60;
        text.push_str(&format!(
            "{{\"type\":\"PLANNER_RESPONSE\",\"status\":\"DONE\",\"created_at\":\"2026-12-30T12:{minute:02}:{second:02}Z\",\"content\":\"reply {index}\"}}\n"
        ));
    }
    let slice = parse_agy_transcript(&text, None);
    assert_eq!(slice.replies.len(), 64);
    assert_eq!(slice.replies.first().map(String::as_str), Some("reply 36"));
    assert_eq!(slice.replies.last().map(String::as_str), Some("reply 99"));
    assert_eq!(slice.reply_times.len(), 64);
    assert_eq!(
        slice.reply_times.first().copied().flatten(),
        Some(at("2026-12-30T12:00:36Z"))
    );
    assert_eq!(
        slice.reply_times.last().copied().flatten(),
        Some(at("2026-12-30T12:01:39Z"))
    );
    assert!(slice.truncated);
}

#[test]
fn agy_tool_call_steps_are_not_terminal_and_add_no_replies() {
    let mut text = String::new();
    text.push_str(
        "{\"type\":\"USER_INPUT\",\"conversation_id\":\"agy-tools-1\",\"created_at\":\"2026-12-30T12:00:00Z\",\"content\":\"<USER_REQUEST>Inspect the tools.</USER_REQUEST>\"}\n",
    );
    text.push_str(
        "{\"type\":\"PLANNER_RESPONSE\",\"conversation_id\":\"agy-tools-1\",\"status\":\"DONE\",\"created_at\":\"2026-12-30T12:00:01Z\",\"thinking\":\"plan\",\"tool_calls\":[{\"name\":\"read_file\",\"arguments\":\"{}\"}]}\n",
    );
    let interim = parse_agy_transcript(&text, None);
    assert_eq!(interim.prompt.as_deref(), Some("Inspect the tools."));
    assert_eq!(interim.status, None);
    assert!(interim.replies.is_empty());
    assert!(interim.reply_times.is_empty());

    text.push_str(
        "{\"type\":\"PLANNER_RESPONSE\",\"conversation_id\":\"agy-tools-1\",\"status\":\"DONE\",\"created_at\":\"2026-12-30T12:00:02Z\",\"tool_calls\":[{\"tool_name\":\"edit_file\"},{\"name\":\"run_command\"}]}\n",
    );
    let interim = parse_agy_transcript(&text, None);
    assert_eq!(interim.status, None);
    assert!(interim.replies.is_empty());
    assert!(interim.reply_times.is_empty());

    text.push_str(
        "{\"type\":\"PLANNER_RESPONSE\",\"conversation_id\":\"agy-tools-1\",\"status\":\"DONE\",\"created_at\":\"2026-12-30T12:00:05Z\",\"content\":\"All done.\"}\n",
    );
    let finished = parse_agy_transcript(&text, None);
    assert_eq!(finished.status, Some(CodingTurnStatus::Completed));
    assert_eq!(finished.replies, vec!["All done.".to_owned()]);
    assert_eq!(finished.reply_times, vec![Some(at("2026-12-30T12:00:05Z"))]);
}

#[test]
fn agy_truncated_fallback_markers_are_stripped_and_flagged() {
    let input = format!(
        "{}\n{}\n",
        serde_json::json!({
            "type": "USER_INPUT",
            "conversation_id": "agy-trunc-2",
            "created_at": "2026-12-30T12:00:00Z",
            "content": "<USER_REQUEST>Instruction head\n<truncated 1234 bytes>\ninstruction tail</USER_REQUEST>",
        }),
        serde_json::json!({
            "type": "PLANNER_RESPONSE",
            "conversation_id": "agy-trunc-2",
            "status": "DONE",
            "created_at": "2026-12-30T12:00:05Z",
            "content": "Reply head\n<truncated 2400 bytes>\nreply tail",
        }),
    );
    let slice = parse_agy_transcript(&input, None);
    assert_eq!(
        slice.prompt.as_deref(),
        Some("Instruction head\ninstruction tail")
    );
    assert_eq!(slice.replies, vec!["Reply head\nreply tail".to_owned()]);
    assert_eq!(slice.reply_times, vec![Some(at("2026-12-30T12:00:05Z"))]);
    assert!(slice.truncated);
    let rendered = format!("{slice:?}");
    assert!(!rendered.contains("<truncated"), "{rendered}");
}

#[test]
fn timestamp_numbers_accept_millis_micros_and_nanos() {
    let seconds = timestamp_from_number(1_700_000_000).expect("seconds");
    let millis = timestamp_from_number(1_700_000_000_000).expect("millis");
    let micros = timestamp_from_number(1_700_000_000_000_000).expect("micros");
    let nanos = timestamp_from_number(1_700_000_000_000_000_000).expect("nanos");
    assert_eq!(millis, seconds);
    assert_eq!(micros, seconds);
    assert_eq!(nanos, seconds);
    // The maximum nanosecond-scale value is still within jiff's range and
    // never overflows during unit conversion.
    assert!(timestamp_from_number(i64::MAX).is_some());
    assert!(timestamp_from_number(i64::MIN).is_none());
}

#[test]
fn merge_passes_through_transcript_failure_without_overriding_stopped_or_stream_error() {
    let failed = TranscriptSlice {
        status: Some(CodingTurnStatus::Failed),
        error: Some("agent tool failed".to_owned()),
        ..TranscriptSlice::default()
    };
    let completed_stream = CodingConversationTurn {
        status: CodingTurnStatus::Completed,
        ..CodingConversationTurn::default()
    };
    let turn = merge_stream_and_transcript(
        CodingAgentKind::Agy,
        "agy --resume conv-1 -p \"task\"",
        "",
        false,
        &completed_stream,
        Some(&failed),
    );
    assert_eq!(turn.status, CodingTurnStatus::Failed);
    assert_eq!(turn.error.as_deref(), Some("agent tool failed"));

    let stopped_stream = CodingConversationTurn {
        status: CodingTurnStatus::Stopped,
        ..CodingConversationTurn::default()
    };
    let stopped = merge_stream_and_transcript(
        CodingAgentKind::Agy,
        "agy --resume conv-1 -p \"task\"",
        "",
        false,
        &stopped_stream,
        Some(&failed),
    );
    assert_eq!(stopped.status, CodingTurnStatus::Stopped);
    assert_eq!(stopped.error, None);

    let stream_error = CodingConversationTurn {
        status: CodingTurnStatus::Completed,
        error: Some("stream already failed".to_owned()),
        ..CodingConversationTurn::default()
    };
    let kept = merge_stream_and_transcript(
        CodingAgentKind::Agy,
        "agy --resume conv-1 -p \"task\"",
        "",
        false,
        &stream_error,
        Some(&failed),
    );
    assert_eq!(kept.status, CodingTurnStatus::Completed);
    assert_eq!(kept.error.as_deref(), Some("stream already failed"));
}

#[test]
fn merge_clears_transient_stream_flags() {
    let stream = CodingConversationTurn {
        replies: vec!["streamed".to_owned()],
        status: CodingTurnStatus::Running,
        stream_structured: true,
        stream_unstructured: true,
        ..CodingConversationTurn::default()
    };
    let merged = merge_stream_and_transcript(
        CodingAgentKind::Agy,
        "agy --resume conv-1 -p \"task\"",
        "",
        true,
        &stream,
        None,
    );
    assert!(!merged.stream_structured);
    assert!(!merged.stream_unstructured);
    let decoded: CodingConversationTurn =
        serde_json::from_str(&serde_json::to_string(&merged).unwrap()).unwrap();
    assert_eq!(decoded, merged);
}

#[test]
fn fit_turn_budget_normalizes_mismatched_reply_times_even_under_budget() {
    let mut turn = CodingConversationTurn {
        replies: vec!["one".to_owned(), "two".to_owned()],
        reply_times: vec![Some(at("2026-12-30T12:00:03Z"))],
        status: CodingTurnStatus::Completed,
        ..CodingConversationTurn::default()
    };
    fit_turn_budget(&mut turn);
    assert!(!turn.truncated);
    assert_eq!(turn.replies.len(), 2);
    assert!(turn.reply_times.is_empty());
}

#[test]
fn fit_turn_budget_drops_oldest_replies_and_times_together() {
    let large = "x".repeat(9 * 1024);
    let larger = "z".repeat(9 * 1024);
    let mut turn = CodingConversationTurn {
        replies: vec!["oldest".to_owned(), large, larger, "newest".to_owned()],
        reply_times: vec![
            Some(at("2026-12-30T12:00:01Z")),
            Some(at("2026-12-30T12:00:02Z")),
            Some(at("2026-12-30T12:00:03Z")),
            Some(at("2026-12-30T12:00:04Z")),
        ],
        status: CodingTurnStatus::Completed,
        ..CodingConversationTurn::default()
    };
    fit_turn_budget(&mut turn);
    assert!(turn.truncated);
    assert_eq!(turn.replies.len(), turn.reply_times.len());
    assert_eq!(turn.replies.last().map(String::as_str), Some("newest"));
    assert_eq!(
        turn.reply_times.last().copied().flatten(),
        Some(at("2026-12-30T12:00:04Z"))
    );
}

#[test]
fn undated_transcript_replies_fold_reply_times_to_empty() {
    let text = "{\"type\":\"PLANNER_RESPONSE\",\"conversation_id\":\"agy-undated\",\"status\":\"DONE\",\"content\":\"Undated reply.\"}\n";
    let slice = parse_agy_transcript(text, None);
    assert_eq!(slice.replies, vec!["Undated reply.".to_owned()]);
    assert!(slice.reply_times.is_empty());
}

#[test]
fn more_than_sixty_four_undated_replies_finish_without_panicking() {
    let mut text = String::new();
    for index in 0..70 {
        text.push_str(&format!(
            "{{\"type\":\"PLANNER_RESPONSE\",\"conversation_id\":\"agy-many\",\"status\":\"DONE\",\"content\":\"Reply {index}.\"}}\n"
        ));
    }
    let slice = parse_agy_transcript(&text, None);
    assert_eq!(slice.replies.len(), 64);
    assert_eq!(slice.replies[0], "Reply 6.");
    assert_eq!(slice.replies[63], "Reply 69.");
    assert!(slice.reply_times.is_empty());
    assert!(slice.truncated);
}

#[test]
fn fit_turn_budget_folds_all_unknown_reply_times_even_under_budget() {
    let mut turn = CodingConversationTurn {
        replies: vec!["one".to_owned(), "two".to_owned()],
        reply_times: vec![None, None],
        status: CodingTurnStatus::Completed,
        ..CodingConversationTurn::default()
    };
    fit_turn_budget(&mut turn);
    assert!(!turn.truncated);
    assert_eq!(turn.replies, vec!["one".to_owned(), "two".to_owned()]);
    assert!(turn.reply_times.is_empty());
}
