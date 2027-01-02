use serde_json::json;

use super::{
    AppControlDriver, CHANNEL_VERSION, ControlEvent, DeviceFrame, HostFrame, PlatformOs,
    ProcessReadView, ProcessSignal, SyncedProcessSession, UpdateStage, WatchReason, WireAction,
    WirePicture,
};
use crate::action::{Action, ActionStatus, ToolOutput};
use neha::computer::{DesktopPowerState, DocumentOperation, WindowPreview};
use neha::record::ScreenGeometry;

fn output() -> ToolOutput {
    ToolOutput::full("done")
}

#[test]
fn a_process_reply_omits_an_absent_conversation_and_round_trips_a_present_one() {
    let reply = neha::computer::ProcessReply {
        session: "session-1".to_owned(),
        stdout: neha::computer::Chunk::default(),
        stderr: neha::computer::Chunk::default(),
        exited: false,
        exit_code: None,
        signal: None,
        pty: false,
        screen: None,
        conversation: None,
        written: 0,
        note: None,
        watch_id: None,
    };
    let value = serde_json::to_value(&reply).unwrap();
    assert!(value.get("conversation").is_none());
    assert_eq!(
        serde_json::from_value::<neha::computer::ProcessReply>(value).unwrap(),
        reply
    );

    let at: neha::time::Timestamp = "2026-12-30T12:00:00Z".parse().unwrap();
    let conversation = neha::coding_conversation::CodingConversationTurn {
        agent_session_id: Some("session-1".to_owned()),
        prompt: Some("fix it".to_owned()),
        replies: vec!["done".to_owned()],
        reply_times: vec![Some(at)],
        live_replies_unavailable: true,
        status: neha::coding_conversation::CodingTurnStatus::Running,
        error: None,
        truncated: false,
        ..Default::default()
    };
    let reply = neha::computer::ProcessReply {
        conversation: Some(conversation),
        ..reply
    };
    let value = serde_json::to_value(&reply).unwrap();
    assert_eq!(value["conversation"]["agent_session_id"], "session-1");
    assert_eq!(
        value["conversation"]["reply_times"],
        serde_json::json!([at])
    );
    assert_eq!(value["conversation"]["live_replies_unavailable"], true);
    assert_eq!(
        serde_json::from_value::<neha::computer::ProcessReply>(value).unwrap(),
        reply
    );
}

#[test]
fn coding_transcript_slice_request_and_reply_round_trip() {
    let started_at: neha::time::Timestamp = "2026-12-30T12:00:00Z".parse().unwrap();
    let ended_at: neha::time::Timestamp = "2026-12-30T12:01:00Z".parse().unwrap();
    let request = HostFrame::CodingTranscriptSlice {
        id: 51,
        bot: "bot-1".to_owned(),
        bot_folder: Some("Scout".to_owned()),
        workspace: Some("/home/me/.neha/local".to_owned()),
        tool: neha::coding_conversation::CodingAgentKind::Claude,
        agent_session_id: "claude-session-1".to_owned(),
        started_at,
        ended_at,
    };
    assert_eq!(request.request_id(), Some(51));
    let value = serde_json::to_value(&request).unwrap();
    assert_eq!(value["type"], "coding_transcript_slice");
    assert_eq!(value["tool"], "claude");
    assert_eq!(value["started_at"], "2026-12-30T12:00:00Z");
    assert_eq!(serde_json::from_value::<HostFrame>(value).unwrap(), request);

    let minimal = json!({
        "type": "coding_transcript_slice",
        "id": 52,
        "bot": "bot-1",
        "tool": "agy",
        "agent_session_id": "agy-session-1",
        "started_at": "2026-12-30T12:00:00Z",
        "ended_at": "2026-12-30T12:01:00Z",
    });
    match serde_json::from_value::<HostFrame>(minimal).unwrap() {
        HostFrame::CodingTranscriptSlice {
            id,
            bot_folder,
            workspace,
            tool,
            ..
        } => {
            assert_eq!(id, 52);
            assert_eq!(bot_folder, None);
            assert_eq!(workspace, None);
            assert_eq!(tool, neha::coding_conversation::CodingAgentKind::Agy);
        }
        other => panic!("expected a coding transcript frame, got {other:?}"),
    }

    let reply = neha::coding_transcript::CodingTranscriptSlice {
        agent_session_id: "claude-session-1".to_owned(),
        readable: true,
        prompt: Some("Fix the parser.".to_owned()),
        replies: vec!["Parser fixed.".to_owned()],
        reply_times: vec![Some(started_at)],
        entered_session: true,
        no_turn_recorded: false,
        status: Some(neha::coding_conversation::CodingTurnStatus::Completed),
        error: None,
        truncated: false,
    };
    let wire = serde_json::to_string(&reply).unwrap();
    assert_eq!(
        serde_json::from_str::<neha::coding_transcript::CodingTranscriptSlice>(&wire).unwrap(),
        reply
    );
    let absent = serde_json::json!({
        "agent_session_id": "claude-session-1",
        "readable": false,
    });
    let decoded: neha::coding_transcript::CodingTranscriptSlice =
        serde_json::from_value(absent).unwrap();
    assert!(!decoded.readable);
    assert!(!decoded.entered_session);
    assert!(!decoded.no_turn_recorded);
    assert!(decoded.prompt.is_none());
    assert!(decoded.reply_times.is_empty());
}

#[test]
fn a_document_action_and_multi_picture_result_round_trip() {
    let action = WireAction::Document {
        operation: DocumentOperation::Render {
            input: "report.docx".to_owned(),
            pages: Some(vec![1, 3]),
            sheet: None,
            range: None,
            dpi: Some(144),
        },
    };
    let value = serde_json::to_value(&action).unwrap();
    assert_eq!(value["kind"], "document");
    assert_eq!(serde_json::from_value::<WireAction>(value).unwrap(), action);

    let picture = WirePicture {
        media_type: "image/jpeg".to_owned(),
        bytes: "AAEC/w".to_owned(),
        width: 1280,
        height: 800,
        display_width: 1280,
        display_height: 800,
    };
    let frame = DeviceFrame::DocumentResult {
        id: 3,
        status: ActionStatus::Succeeded,
        output: ToolOutput::full(
            "Rendered 2 image(s) of report.docx (3 total) at 144 DPI using libreoffice.",
        ),
        pictures: vec![picture.clone(), picture],
    };
    let value = serde_json::to_value(&frame).unwrap();
    assert_eq!(value["type"], "document_result");
    assert_eq!(value["pictures"].as_array().unwrap().len(), 2);
    assert_eq!(serde_json::from_value::<DeviceFrame>(value).unwrap(), frame);
}

#[test]
fn workspace_frames_round_trip_and_name_their_request() {
    let request = HostFrame::SetWorkspace {
        id: 31,
        workspace: "/home/me/.neha/local".to_owned(),
    };
    assert_eq!(request.request_id(), Some(31));
    let wire = serde_json::to_value(&request).unwrap();
    assert_eq!(
        wire,
        json!({ "type": "set_workspace", "id": 31, "workspace": "/home/me/.neha/local" })
    );
    assert_eq!(serde_json::from_value::<HostFrame>(wire).unwrap(), request);

    let updated = DeviceFrame::WorkspaceUpdated {
        id: 31,
        workspace: Some("/home/me/.neha/local".to_owned()),
        error: None,
    };
    let wire = serde_json::to_value(&updated).unwrap();
    assert_eq!(
        wire,
        json!({ "type": "workspace_updated", "id": 31, "workspace": "/home/me/.neha/local" })
    );
    assert_eq!(
        serde_json::from_value::<DeviceFrame>(wire).unwrap(),
        updated
    );

    let refused = DeviceFrame::WorkspaceUpdated {
        id: 31,
        workspace: None,
        error: Some("the working directory cannot be a root directory".to_owned()),
    };
    let wire = serde_json::to_value(&refused).unwrap();
    assert_eq!(
        wire,
        json!({
            "type": "workspace_updated",
            "id": 31,
            "error": "the working directory cannot be a root directory",
        })
    );
    assert_eq!(
        serde_json::from_value::<DeviceFrame>(wire).unwrap(),
        refused
    );
}

#[test]
fn background_limit_frames_round_trip_and_old_greetings_omit_the_limit() {
    let request = HostFrame::SetMaxBackgroundProcesses { id: 51, limit: 25 };
    assert_eq!(request.request_id(), Some(51));
    let wire = serde_json::to_value(&request).unwrap();
    assert_eq!(
        wire,
        json!({ "type": "set_max_background_processes", "id": 51, "limit": 25 })
    );
    assert_eq!(serde_json::from_value::<HostFrame>(wire).unwrap(), request);

    let updated = DeviceFrame::MaxBackgroundProcessesUpdated {
        id: 51,
        limit: Some(25),
        error: None,
    };
    let wire = serde_json::to_value(&updated).unwrap();
    assert_eq!(
        wire,
        json!({ "type": "max_background_processes_updated", "id": 51, "limit": 25 })
    );
    assert_eq!(
        serde_json::from_value::<DeviceFrame>(wire).unwrap(),
        updated
    );

    let refused = DeviceFrame::MaxBackgroundProcessesUpdated {
        id: 51,
        limit: None,
        error: Some("this Computer's background process limit is pinned".to_owned()),
    };
    let wire = serde_json::to_value(&refused).unwrap();
    assert_eq!(
        wire,
        json!({
            "type": "max_background_processes_updated",
            "id": 51,
            "error": "this Computer's background process limit is pinned",
        })
    );
    assert_eq!(
        serde_json::from_value::<DeviceFrame>(wire).unwrap(),
        refused
    );

    let greeting = DeviceFrame::Hello {
        version: CHANNEL_VERSION,
        min_version: None,
        computer: "computer-1".to_owned(),
        workspace: "/home/me/.neha/workspace".to_owned(),
        sandbox: false,
        supports_grants: Some(true),
        supports_full_access: Some(true),
        supports_cwd: Some(true),
        path_style: None,
        supports_screen: Some(true),
        supports_local_viewing: false,
        supports_local_control: false,
        supports_app_control: false,
        supports_text_input: false,
        supports_horizontal_wheel: true,
        supports_app_scroll_target: true,
        os: Some(PlatformOs::Linux),
        permissions: vec![],
        read_isolation: None,
        origin: None,
        connection: None,
        app_control_driver: Some(AppControlDriver::None),
        mcp_servers: vec![],
        mcp_error: None,
        office_python: None,
        app_version: None,
        build_id: None,
        target_triple: None,
        update_capability: None,
        capabilities: vec![neha::computer::MAX_BACKGROUND_PROCESSES_CAPABILITY.to_owned()],
        max_background_processes: Some(25),
        max_background_processes_pinned: Some(false),
        desktop_auto_install: Some(true),
        desktop_power: Some(DesktopPowerState {
            keep_awake: true,
            prevent_auto_lock: false,
        }),
    };
    let wire = serde_json::to_value(&greeting).unwrap();
    assert_eq!(wire["max_background_processes"], 25);
    assert_eq!(wire["max_background_processes_pinned"], false);
    assert_eq!(wire["desktop_auto_install"], true);
    assert_eq!(wire["desktop_power"]["keep_awake"], true);
    assert_eq!(wire["desktop_power"]["prevent_auto_lock"], false);
    assert_eq!(
        serde_json::from_value::<DeviceFrame>(wire).unwrap(),
        greeting
    );
    for value in [true, false] {
        let mut other = greeting.clone();
        if let DeviceFrame::Hello {
            desktop_auto_install,
            ..
        } = &mut other
        {
            *desktop_auto_install = Some(value);
        }
        let wire = serde_json::to_value(&other).unwrap();
        assert_eq!(wire["desktop_auto_install"], value);
        assert_eq!(serde_json::from_value::<DeviceFrame>(wire).unwrap(), other);
    }

    let mut absent = greeting.clone();
    if let DeviceFrame::Hello {
        max_background_processes,
        max_background_processes_pinned,
        desktop_auto_install,
        desktop_power,
        ..
    } = &mut absent
    {
        *max_background_processes = None;
        *max_background_processes_pinned = None;
        *desktop_auto_install = None;
        *desktop_power = None;
    }
    let wire = serde_json::to_value(&absent).unwrap();
    assert!(wire.get("max_background_processes").is_none(), "{wire}");
    assert!(
        wire.get("max_background_processes_pinned").is_none(),
        "{wire}"
    );
    assert!(wire.get("desktop_auto_install").is_none(), "{wire}");
    assert!(wire.get("desktop_power").is_none(), "{wire}");

    // A greeting from an older daemon omits these fields and still decodes.
    let old: DeviceFrame = serde_json::from_value(json!({
        "type": "hello",
        "version": 30,
        "computer": "computer-1",
        "workspace": "/home/me/.neha/workspace",
        "sandbox": false,
        "permissions": [],
    }))
    .unwrap();
    let DeviceFrame::Hello {
        max_background_processes,
        max_background_processes_pinned,
        desktop_auto_install,
        desktop_power,
        ..
    } = old
    else {
        panic!("an old greeting decodes as a Hello");
    };
    assert_eq!(max_background_processes, None);
    assert_eq!(max_background_processes_pinned, None);
    assert_eq!(desktop_auto_install, None);
    assert_eq!(desktop_power, None);
}

#[test]
fn a_version_twenty_five_frame_carries_the_bot_folder_and_shared_request() {
    let action = HostFrame::Action {
        id: 41,
        bot: "bot-1".to_owned(),
        bot_folder: Some("英语备课".to_owned()),
        ensure_shared: true,
        action: WireAction::Shell {
            command: "pwd".to_owned(),
        },
        working_dir: None,
        working_dir_fallback: false,
        access: super::AccessFrame::default(),
        env: Vec::new(),
        secret_files: Vec::new(),
        traceparent: None,
        screen_generation: None,
        workspace: Some("/home/me/.neha/local".to_owned()),
    };
    let wire = serde_json::to_value(&action).unwrap();
    assert_eq!(wire["bot_folder"], "英语备课");
    assert_eq!(wire["ensure_shared"], true);
    assert_eq!(wire["workspace"], "/home/me/.neha/local");
    assert_eq!(serde_json::from_value::<HostFrame>(wire).unwrap(), action);

    let read = HostFrame::Read {
        id: 42,
        bot: "bot-1".to_owned(),
        bot_folder: Some("Neha".to_owned()),
        path: "notes.txt".to_owned(),
        working_dir: None,
        working_dir_fallback: false,
        access: super::AccessFrame::default(),

        workspace: None,
    };
    let wire = serde_json::to_value(&read).unwrap();
    assert_eq!(wire["bot_folder"], "Neha");
    assert!(
        wire.get("ensure_shared").is_none(),
        "a Read carries no ensure_shared: {wire}"
    );
    assert!(
        wire.get("workspace").is_none(),
        "an absent Workspace is omitted: {wire}"
    );
    assert_eq!(serde_json::from_value::<HostFrame>(wire).unwrap(), read);

    let write = HostFrame::Write {
        id: 43,
        bot: "bot-1".to_owned(),
        bot_folder: Some("Neha".to_owned()),
        path: "notes.txt".to_owned(),
        bytes: "aGVsbG8".to_owned(),
        working_dir: None,
        working_dir_fallback: false,
        access: super::AccessFrame::default(),

        workspace: None,
    };
    let wire = serde_json::to_value(&write).unwrap();
    assert_eq!(wire["bot_folder"], "Neha");
    assert_eq!(serde_json::from_value::<HostFrame>(wire).unwrap(), write);

    let start = HostFrame::ProcessStart {
        id: 44,
        bot: "bot-1".to_owned(),
        bot_folder: Some("Neha".to_owned()),
        ensure_shared: true,
        run: "run-1".to_owned(),
        command: "pwd".to_owned(),
        pty: false,
        working_dir: None,
        working_dir_fallback: false,
        cwd: None,
        access: super::AccessFrame::default(),
        env: Vec::new(),
        secret_files: Vec::new(),
        wait_ms: 0,
        background: false,
        owner_key: None,
        label: None,
        notify_on_exit: false,
        watch_idle_secs: None,
        watch_max_secs: None,
        max_ttl_secs: None,
        unwatched_idle_ttl_secs: None,
        workspace: Some("/home/me/.neha/local".to_owned()),
    };
    let wire = serde_json::to_value(&start).unwrap();
    assert_eq!(wire["bot_folder"], "Neha");
    assert_eq!(wire["ensure_shared"], true);
    assert_eq!(wire["workspace"], "/home/me/.neha/local");
    assert_eq!(serde_json::from_value::<HostFrame>(wire).unwrap(), start);

    // A version 24 Space omits both optional fields; the daemon reads the
    // defaults and keeps the Bot identifier as its folder.
    let old: HostFrame = serde_json::from_value(json!({
        "type": "action",
        "id": 45,
        "bot": "01890a5d-ac96-774b-bcce-b302099a8057",
        "action": { "kind": "shell", "command": "pwd" },
    }))
    .unwrap();
    let HostFrame::Action {
        bot_folder,
        ensure_shared,
        workspace,
        ..
    } = old
    else {
        panic!("an old action frame decodes as an action");
    };
    assert!(bot_folder.is_none());
    assert!(!ensure_shared);
    assert!(workspace.is_none());
}

#[test]
fn control_text_redacts_its_plaintext_in_debug() {
    let text = "correct-horse-battery-staple";
    let event = ControlEvent::Text {
        text: text.to_owned(),
    };
    let debug = format!("{event:?}");
    assert!(!debug.contains("correct-horse"), "{debug}");
    assert!(!debug.contains("battery"), "{debug}");
    assert!(debug.contains("Text"), "{debug}");
    assert!(debug.contains("len"), "{debug}");
    let frame = HostFrame::Control {
        session: "session-1".to_owned(),
        bot: "bot-1".to_owned(),
        event,
    };
    let debug = format!("{frame:?}");
    assert!(!debug.contains("correct-horse"), "{debug}");
}

#[test]
#[allow(unsafe_code)]
fn dropped_control_text_zeroizes_its_plaintext() {
    let mut text = String::from("vault-secret-text");
    let pointer = text.as_ptr();
    let capacity = text.capacity();
    super::zeroize_text(&mut text);
    assert!(text.is_empty());
    // The allocation is still owned by `text`; zeroize cleared its length
    // and every byte up to its capacity.
    let bytes = unsafe { std::slice::from_raw_parts(pointer, capacity) };
    assert!(
        bytes.iter().all(|byte| *byte == 0),
        "the plaintext bytes are cleared: {bytes:?}"
    );

    // The wire spelling and equality are unchanged by the Drop guard.
    let event = ControlEvent::Text {
        text: "你好".to_owned(),
    };
    let json = serde_json::to_value(&event).unwrap();
    assert_eq!(json, json!({ "kind": "text", "text": "你好" }));
    assert_eq!(serde_json::from_value::<ControlEvent>(json).unwrap(), event);
    let moved = event;
    assert!(matches!(moved, ControlEvent::Text { .. }));
}

#[test]
fn text_and_two_axis_wheel_round_trip_as_their_pinned_json() {
    let text = ControlEvent::Text {
        text: "你好, world 👋".to_owned(),
    };
    let json = json!({ "kind": "text", "text": "你好, world 👋" });
    assert_eq!(serde_json::to_value(&text).unwrap(), json);
    assert_eq!(serde_json::from_value::<ControlEvent>(json).unwrap(), text);

    // A single-axis wheel keeps its old spelling: no `dx` field.
    let vertical = ControlEvent::Wheel { delta: -3, dx: 0 };
    let json = json!({ "kind": "wheel", "delta": -3 });
    assert_eq!(serde_json::to_value(&vertical).unwrap(), json);
    assert_eq!(
        serde_json::from_value::<ControlEvent>(json).unwrap(),
        vertical
    );

    let horizontal = ControlEvent::Wheel { delta: 0, dx: 2 };
    let json = json!({ "kind": "wheel", "delta": 0, "dx": 2 });
    assert_eq!(serde_json::to_value(&horizontal).unwrap(), json);
    assert_eq!(
        serde_json::from_value::<ControlEvent>(json).unwrap(),
        horizontal
    );
    // Both axes default to zero when an older sender omits them.
    assert_eq!(
        serde_json::from_value::<ControlEvent>(json!({ "kind": "wheel", "dx": 2 })).unwrap(),
        ControlEvent::Wheel { delta: 0, dx: 2 }
    );
    assert_eq!(
        serde_json::from_value::<ControlEvent>(json!({ "kind": "wheel" })).unwrap(),
        ControlEvent::Wheel { delta: 0, dx: 0 }
    );
}

#[test]
fn secret_screen_commands_redact_their_text_in_debug() {
    let hosted = crate::ScreenCommand::TypeSecret {
        text: "super-secret-password".into(),
    };
    let local = crate::ScreenCommand::AppTypeSecret {
        target: "w1:r2".to_owned(),
        text: "another-secret-otp".into(),
        authorized_app_id: None,
    };
    assert!(!format!("{hosted:?}").contains("super-secret-password"));
    assert!(!format!("{local:?}").contains("another-secret-otp"));
    assert!(hosted.is_input());
    assert!(!hosted.is_app());
    assert!(local.is_input());
    assert!(local.is_app());
}

#[test]
fn a_horizontal_scroll_axis_is_optional_on_the_wire() {
    let vertical: crate::ScreenCommand = serde_json::from_value(json!({
        "kind": "pointer",
        "pointer": {"kind": "scroll", "x": 3, "y": 4, "delta": -2}
    }))
    .expect("an old vertical scroll still decodes");
    assert_eq!(
        vertical,
        crate::ScreenCommand::Pointer {
            pointer: crate::Pointer::Scroll {
                x: 3,
                y: 4,
                delta: -2,
                dx: 0
            }
        }
    );
    let wire = serde_json::to_value(&vertical).expect("a vertical scroll serializes");
    assert!(
        wire["pointer"].get("dx").is_none(),
        "an old peer sees its exact wire shape: {wire}"
    );
    let horizontal = crate::ScreenCommand::Pointer {
        pointer: crate::Pointer::Scroll {
            x: 3,
            y: 4,
            delta: 0,
            dx: 3,
        },
    };
    assert!(horizontal.has_horizontal_scroll());
    assert!(!vertical.has_horizontal_scroll());
    let wire = serde_json::to_value(&horizontal).expect("a horizontal scroll serializes");
    assert_eq!(wire["pointer"]["dx"], 3);
    let parsed: crate::ScreenCommand =
        serde_json::from_value(wire).expect("a horizontal scroll decodes");
    assert_eq!(parsed, horizontal);
}

#[test]
fn browser_commands_redact_secret_text_and_report_their_kind() {
    use neha::computer::{BrowserAction, ScreenCommand};

    let secret = ScreenCommand::BrowserAct {
        action: BrowserAction::FillSecret {
            target: "@e2".to_owned(),
            text: "top-secret-value".into(),
            allow_http: false,
            expected_origin: None,
        },
    };
    let debug = format!("{secret:?}");
    assert!(!debug.contains("top-secret-value"), "{debug}");
    assert!(debug.contains("FillSecret"), "{debug}");
    let wire = serde_json::to_value(&secret).expect("a secret fill serializes");
    assert!(
        wire["action"].get("allow_http").is_none()
            && wire["action"].get("expected_origin").is_none(),
        "an HTTPS fill keeps the N-1 wire shape: {wire}"
    );
    let legacy: ScreenCommand = serde_json::from_value(serde_json::json!({
        "kind": "browser_act",
        "action": {
            "kind": "fill_secret",
            "target": "@e2",
            "text": "top-secret-value"
        }
    }))
    .expect("a legacy frame decodes");
    let ScreenCommand::BrowserAct {
        action: BrowserAction::FillSecret { allow_http, .. },
    } = legacy
    else {
        panic!("the legacy frame stayed a browser secret fill");
    };
    assert!(!allow_http, "a legacy frame stays fail-closed on HTTP");
    assert!(secret.is_browser());
    assert!(secret.is_input());
    assert!(!secret.has_horizontal_scroll());
    assert!(
        ScreenCommand::BrowserSnapshot { query: None }.is_browser()
            && !ScreenCommand::BrowserSnapshot { query: None }.is_input()
    );
    assert!(
        ScreenCommand::BrowserNavigate {
            url: "https://example.com".to_owned()
        }
        .is_input()
    );
}

#[test]
fn every_host_frame_round_trips_as_its_pinned_json() {
    let cases = [
        (
            HostFrame::Welcome {
                mode: None,
                space_version: None,
                space_build_id: None,
                space_channel_version: None,
                min_channel_version: None,
                negotiated_channel_version: None,
                capabilities: Vec::new(),
            },
            json!({"type": "welcome"}),
        ),
        (
            HostFrame::QueryPermissions,
            json!({"type": "query_permissions"}),
        ),
        (
            HostFrame::Cancel { id: 19 },
            json!({"type": "cancel", "id": 19}),
        ),
        (
            HostFrame::Action {
                working_dir_fallback: false,
                id: 7,
                bot: "bot-1".to_owned(),
                bot_folder: None,
                ensure_shared: false,
                action: WireAction::Shell {
                    command: "pwd".to_owned(),
                },
                working_dir: None,
                access: super::AccessFrame::default(),
                env: Vec::new(),
                secret_files: Vec::new(),
                traceparent: None,
                screen_generation: None,

                workspace: None,
            },
            json!({
                "type": "action",
                "id": 7,
                "bot": "bot-1",
                "action": { "kind": "shell", "command": "pwd" },
            }),
        ),
        (
            // Version 13: a multi-line credential travels as a file the
            // Computer writes 0600 for the action.
            HostFrame::Action {
                working_dir_fallback: false,
                id: 17,
                bot: "bot-1".to_owned(),
                bot_folder: None,
                ensure_shared: false,
                action: WireAction::Shell {
                    command: "cat \"$SSH_KEY_FILE\"".to_owned(),
                },
                working_dir: None,
                access: super::AccessFrame::default(),
                env: Vec::new(),
                secret_files: vec![(
                    "SSH_KEY_FILE".to_owned(),
                    "-----BEGIN OPENSSH PRIVATE KEY-----\n".to_owned(),
                )],
                traceparent: None,
                screen_generation: None,

                workspace: None,
            },
            json!({
                "type": "action",
                "id": 17,
                "bot": "bot-1",
                "action": { "kind": "shell", "command": "cat \"$SSH_KEY_FILE\"" },
                "secret_files": [["SSH_KEY_FILE", "-----BEGIN OPENSSH PRIVATE KEY-----\n"]],
            }),
        ),
        (
            HostFrame::Action {
                working_dir_fallback: false,
                id: 8,
                bot: "bot-1".to_owned(),
                bot_folder: None,
                ensure_shared: false,
                action: WireAction::ReadFile {
                    path: "notes.txt".to_owned(),
                    offset: None,
                    limit: None,
                },
                working_dir: None,
                access: super::AccessFrame::default(),
                env: Vec::new(),
                secret_files: Vec::new(),
                traceparent: None,
                screen_generation: None,

                workspace: None,
            },
            json!({
                "type": "action",
                "id": 8,
                "bot": "bot-1",
                "action": { "kind": "read_file", "path": "notes.txt" },
            }),
        ),
        (
            HostFrame::Action {
                working_dir_fallback: false,
                id: 9,
                bot: "bot-1".to_owned(),
                bot_folder: None,
                ensure_shared: false,
                action: WireAction::WriteFile {
                    path: "notes.txt".to_owned(),
                    content: "hello".to_owned(),
                },
                working_dir: None,
                access: super::AccessFrame::default(),
                env: Vec::new(),
                secret_files: Vec::new(),
                traceparent: None,
                screen_generation: None,

                workspace: None,
            },
            json!({
                "type": "action",
                "id": 9,
                "bot": "bot-1",
                "action": { "kind": "write_file", "path": "notes.txt", "content": "hello" },
            }),
        ),
        (
            HostFrame::Action {
                working_dir_fallback: false,
                id: 10,
                bot: "bot-1".to_owned(),
                bot_folder: None,
                ensure_shared: false,
                action: WireAction::ListFiles {
                    path: ".".to_owned(),
                },
                working_dir: None,
                access: super::AccessFrame::default(),
                env: Vec::new(),
                secret_files: Vec::new(),
                traceparent: None,
                screen_generation: None,

                workspace: None,
            },
            json!({
                "type": "action",
                "id": 10,
                "bot": "bot-1",
                "action": { "kind": "list_files", "path": "." },
            }),
        ),
        (
            HostFrame::Action {
                working_dir_fallback: false,
                id: 15,
                bot: "bot-1".to_owned(),
                bot_folder: None,
                ensure_shared: false,
                action: WireAction::RunScript {
                    name: "summarize.sh".to_owned(),
                    content: "#!/bin/sh\n".to_owned(),
                    arguments: vec!["one".to_owned(), "two words".to_owned()],
                },
                working_dir: None,
                access: super::AccessFrame::default(),
                env: Vec::new(),
                secret_files: Vec::new(),
                traceparent: None,
                screen_generation: None,

                workspace: None,
            },
            json!({
                "type": "action",
                "id": 15,
                "bot": "bot-1",
                "action": {
                    "kind": "run_script",
                    "name": "summarize.sh",
                    "content": "#!/bin/sh\n",
                    "arguments": ["one", "two words"],
                },
            }),
        ),
        (
            // A screen-input action names the generation its reply was
            // decided from, so the Computer can refuse a stale one.
            HostFrame::Action {
                working_dir_fallback: false,
                id: 16,
                bot: "bot-1".to_owned(),
                bot_folder: None,
                ensure_shared: false,
                action: WireAction::Screen {
                    command: crate::ScreenCommand::Pointer {
                        pointer: crate::Pointer::Click {
                            x: 10,
                            y: 20,
                            button: 1,
                            count: 1,
                        },
                    },
                },
                working_dir: None,
                access: super::AccessFrame::default(),
                env: Vec::new(),
                secret_files: Vec::new(),
                traceparent: None,
                screen_generation: Some(3),

                workspace: None,
            },
            json!({
                "type": "action",
                "id": 16,
                "bot": "bot-1",
                "action": {
                    "kind": "screen",
                    "command": {
                        "kind": "pointer",
                        "pointer": {
                            "kind": "click",
                            "x": 10,
                            "y": 20,
                            "button": 1,
                            "count": 1,
                        },
                    },
                },
                "screen_generation": 3,
            }),
        ),
        (
            HostFrame::Read {
                id: 11,
                bot: "bot-1".to_owned(),
                bot_folder: None,
                path: "/home/me/report.pdf".to_owned(),
                working_dir: None,
                working_dir_fallback: false,
                access: super::AccessFrame::default(),

                workspace: None,
            },
            json!({
                "type": "read",
                "id": 11,
                "bot": "bot-1",
                "path": "/home/me/report.pdf",
            }),
        ),
        (
            HostFrame::Read {
                id: 13,
                bot: "bot-1".to_owned(),
                bot_folder: None,
                path: "/home/me/.config/neha/session".to_owned(),
                working_dir: None,
                working_dir_fallback: false,
                access: super::AccessFrame {
                    current_grants: None,
                    current_read_grants: None,
                    full_access: true,
                    write_roots: Vec::new(),
                    read_roots: Vec::new(),
                },

                workspace: None,
            },
            json!({
                "type": "read",
                "id": 13,
                "bot": "bot-1",
                "path": "/home/me/.config/neha/session",
                "access": { "full_access": true, "write_roots": [], "read_roots": [] },
            }),
        ),
        (
            HostFrame::Write {
                id: 12,
                bot: "bot-1".to_owned(),
                bot_folder: None,
                path: "out/report.bin".to_owned(),
                bytes: "aGVsbG8".to_owned(),
                working_dir: None,
                working_dir_fallback: false,
                access: super::AccessFrame::default(),

                workspace: None,
            },
            json!({
                "type": "write",
                "id": 12,
                "bot": "bot-1",
                "path": "out/report.bin",
                "bytes": "aGVsbG8",
            }),
        ),
        (
            HostFrame::Write {
                id: 14,
                bot: "bot-1".to_owned(),
                bot_folder: None,
                path: "out/report.bin".to_owned(),
                bytes: "aGVsbG8".to_owned(),
                working_dir: None,
                working_dir_fallback: false,
                access: super::AccessFrame {
                    current_grants: None,
                    current_read_grants: None,
                    full_access: false,
                    write_roots: vec!["/data/shared".to_owned()],
                    read_roots: Vec::new(),
                },

                workspace: None,
            },
            json!({
                "type": "write",
                "id": 14,
                "bot": "bot-1",
                "path": "out/report.bin",
                "bytes": "aGVsbG8",
                "access": { "full_access": false, "write_roots": ["/data/shared"], "read_roots": [] },
            }),
        ),
        (
            HostFrame::ScreenOpen {
                session: "session-1".to_owned(),
                bot: "bot-1".to_owned(),
            },
            json!({ "type": "screen_open", "session": "session-1", "bot": "bot-1" }),
        ),
        (
            HostFrame::ScreenClose {
                session: "session-1".to_owned(),
            },
            json!({ "type": "screen_close", "session": "session-1" }),
        ),
        (
            HostFrame::ScreenGeometry {
                geometry: ScreenGeometry::Standard,
            },
            json!({ "type": "screen_geometry", "geometry": "standard" }),
        ),
        (
            HostFrame::ScreenGeometry {
                geometry: ScreenGeometry::Hd,
            },
            json!({ "type": "screen_geometry", "geometry": "hd" }),
        ),
        (
            HostFrame::SetScreenGeometry {
                id: 21,
                geometry: ScreenGeometry::Hd,
            },
            json!({ "type": "set_screen_geometry", "id": 21, "geometry": "hd" }),
        ),
        (
            HostFrame::ControlMode {
                session: "session-1".to_owned(),
                bot: "bot-1".to_owned(),
                controlled: true,
                held: true,
                generation: 0,
            },
            json!({
                "type": "control_mode",
                "session": "session-1",
                "bot": "bot-1",
                "controlled": true,
                "held": true,
                "generation": 0,
            }),
        ),
        (
            HostFrame::ControlMode {
                session: "session-1".to_owned(),
                bot: "bot-1".to_owned(),
                controlled: false,
                held: true,
                generation: 0,
            },
            json!({
                "type": "control_mode",
                "session": "session-1",
                "bot": "bot-1",
                "controlled": false,
                "held": true,
                "generation": 0,
            }),
        ),
        (
            // A frame written before the lease field decodes as not held.
            serde_json::from_value::<HostFrame>(json!({
                "type": "control_mode",
                "session": "session-1",
                "bot": "bot-1",
                "controlled": false,
            }))
            .unwrap(),
            json!({
                "type": "control_mode",
                "session": "session-1",
                "bot": "bot-1",
                "controlled": false,
                "held": false,
                "generation": 0,
            }),
        ),
        (
            HostFrame::ControlMode {
                session: "session-1".to_owned(),
                bot: "bot-1".to_owned(),
                controlled: false,
                held: false,
                generation: 0,
            },
            json!({
                "type": "control_mode",
                "session": "session-1",
                "bot": "bot-1",
                "controlled": false,
                "held": false,
                "generation": 0,
            }),
        ),
        (
            HostFrame::Control {
                session: "session-1".to_owned(),
                bot: "bot-1".to_owned(),
                event: ControlEvent::Pointer { x: 100, y: 50 },
            },
            json!({
                "type": "control",
                "session": "session-1",
                "bot": "bot-1",
                "event": { "kind": "pointer", "x": 100, "y": 50 },
            }),
        ),
        (
            HostFrame::Control {
                session: "session-1".to_owned(),
                bot: "bot-1".to_owned(),
                event: ControlEvent::Button {
                    button: 1,
                    pressed: true,
                },
            },
            json!({
                "type": "control",
                "session": "session-1",
                "bot": "bot-1",
                "event": { "kind": "button", "button": 1, "pressed": true },
            }),
        ),
        (
            HostFrame::Control {
                session: "session-1".to_owned(),
                bot: "bot-1".to_owned(),
                event: ControlEvent::Wheel { delta: -3, dx: 0 },
            },
            json!({
                "type": "control",
                "session": "session-1",
                "bot": "bot-1",
                "event": { "kind": "wheel", "delta": -3 },
            }),
        ),
        (
            HostFrame::Control {
                session: "session-1".to_owned(),
                bot: "bot-1".to_owned(),
                event: ControlEvent::Wheel { delta: 1, dx: -2 },
            },
            json!({
                "type": "control",
                "session": "session-1",
                "bot": "bot-1",
                "event": { "kind": "wheel", "delta": 1, "dx": -2 },
            }),
        ),
        (
            HostFrame::Control {
                session: "session-1".to_owned(),
                bot: "bot-1".to_owned(),
                event: ControlEvent::Text {
                    text: "你好, world 👋".to_owned(),
                },
            },
            json!({
                "type": "control",
                "session": "session-1",
                "bot": "bot-1",
                "event": { "kind": "text", "text": "你好, world 👋" },
            }),
        ),
        (
            HostFrame::Control {
                session: "session-1".to_owned(),
                bot: "bot-1".to_owned(),
                event: ControlEvent::Key {
                    keysym: 0x48,
                    pressed: true,
                },
            },
            json!({
                "type": "control",
                "session": "session-1",
                "bot": "bot-1",
                "event": { "kind": "key", "keysym": 72, "pressed": true },
            }),
        ),
        (
            HostFrame::Action {
                working_dir_fallback: false,
                id: 21,
                bot: "bot-1".to_owned(),
                bot_folder: None,
                ensure_shared: false,
                action: WireAction::Screen {
                    command: crate::ScreenCommand::Pointer {
                        pointer: crate::Pointer::Click {
                            x: 100,
                            y: 50,
                            button: 1,
                            count: 1,
                        },
                    },
                },
                working_dir: None,
                access: super::AccessFrame::default(),
                env: Vec::new(),
                secret_files: Vec::new(),
                traceparent: None,
                screen_generation: None,

                workspace: None,
            },
            json!({
                "type": "action",
                "id": 21,
                "bot": "bot-1",
                "action": {
                    "kind": "screen",
                    "command": {
                        "kind": "pointer",
                        "pointer": { "kind": "click", "x": 100, "y": 50, "button": 1, "count": 1 },
                    },
                },
            }),
        ),
        (
            HostFrame::ProcessStart {
                working_dir_fallback: false,
                id: 31,
                bot: "bot-1".to_owned(),
                bot_folder: None,
                ensure_shared: false,
                run: "run-1".to_owned(),
                command: "npm run dev".to_owned(),
                pty: true,
                working_dir: Some("/data/app".to_owned()),
                cwd: Some("worktrees/feat".to_owned()),
                access: super::AccessFrame::default(),
                env: vec![("TERM".to_owned(), "xterm-256color".to_owned())],
                secret_files: Vec::new(),
                wait_ms: 250,
                background: false,
                owner_key: None,
                label: None,
                notify_on_exit: false,
                watch_idle_secs: None,
                watch_max_secs: None,
                max_ttl_secs: None,
                unwatched_idle_ttl_secs: None,

                workspace: None,
            },
            json!({
                "type": "process_start",
                "id": 31,
                "bot": "bot-1",
                "run": "run-1",
                "command": "npm run dev",
                "pty": true,
                "working_dir": "/data/app",
                "cwd": "worktrees/feat",
                "env": [["TERM", "xterm-256color"]],
                "wait_ms": 250,
            }),
        ),
        (
            // Version 18: a background session that outlives its Run,
            // carries a label and an ownership key, and arms a watch.
            HostFrame::ProcessStart {
                working_dir_fallback: false,
                id: 37,
                bot: "bot-1".to_owned(),
                bot_folder: None,
                ensure_shared: false,
                run: "run-1".to_owned(),
                command: "codex exec build the app".to_owned(),
                pty: true,
                working_dir: None,
                cwd: None,
                access: super::AccessFrame::default(),
                env: Vec::new(),
                secret_files: Vec::new(),
                wait_ms: 0,
                background: true,
                owner_key: Some("owner-1".to_owned()),
                label: Some("Codex build".to_owned()),
                notify_on_exit: true,
                watch_idle_secs: Some(30),
                watch_max_secs: Some(600),
                max_ttl_secs: Some(7200),
                unwatched_idle_ttl_secs: Some(1800),

                workspace: None,
            },
            json!({
                "type": "process_start",
                "id": 37,
                "bot": "bot-1",
                "run": "run-1",
                "command": "codex exec build the app",
                "pty": true,
                "wait_ms": 0,
                "background": true,
                "owner_key": "owner-1",
                "label": "Codex build",
                "notify_on_exit": true,
                "watch_idle_secs": 30,
                "watch_max_secs": 600,
                "max_ttl_secs": 7200,
                "unwatched_idle_ttl_secs": 1800,
            }),
        ),
        (
            HostFrame::ProcessRead {
                id: 32,
                bot: "bot-1".to_owned(),
                run: "run-1".to_owned(),
                session: "session-1".to_owned(),
                stdout_cursor: 40,
                stderr_cursor: 0,
                wait_ms: 1000,
                wait_for_exit: true,
                owner_key: None,
                view: ProcessReadView::Stream,
                watch_idle_secs: None,
                watch_max_secs: None,
            },
            json!({
                "type": "process_read",
                "id": 32,
                "bot": "bot-1",
                "run": "run-1",
                "session": "session-1",
                "stdout_cursor": 40,
                "wait_ms": 1000,
                "wait_for_exit": true,
            }),
        ),
        (
            HostFrame::ProcessPeek {
                id: 33,
                bot: "bot-1".to_owned(),
                session: "session-1".to_owned(),
                owner_key: "owner-1".to_owned(),
                view: ProcessReadView::Screen,
            },
            json!({
                "type": "process_peek",
                "id": 33,
                "bot": "bot-1",
                "session": "session-1",
                "owner_key": "owner-1",
                "view": "screen",
            }),
        ),
        (
            HostFrame::ProcessPeek {
                id: 39,
                bot: "bot-1".to_owned(),
                session: "session-1".to_owned(),
                owner_key: "owner-1".to_owned(),
                view: ProcessReadView::Conversation,
            },
            json!({
                "type": "process_peek",
                "id": 39,
                "bot": "bot-1",
                "session": "session-1",
                "owner_key": "owner-1",
                "view": "conversation",
            }),
        ),
        (
            // Version 18: a rendered screen read names the owner and
            // re-arms a watch instead of naming cursors.
            HostFrame::ProcessRead {
                id: 38,
                bot: "bot-1".to_owned(),
                run: "run-1".to_owned(),
                session: "session-1".to_owned(),
                stdout_cursor: 0,
                stderr_cursor: 0,
                wait_ms: 0,
                wait_for_exit: false,
                owner_key: Some("owner-1".to_owned()),
                view: ProcessReadView::Screen,
                watch_idle_secs: Some(20),
                watch_max_secs: None,
            },
            json!({
                "type": "process_read",
                "id": 38,
                "bot": "bot-1",
                "run": "run-1",
                "session": "session-1",
                "wait_ms": 0,
                "owner_key": "owner-1",
                "view": "screen",
                "watch_idle_secs": 20,
            }),
        ),
        (
            HostFrame::ProcessRead {
                id: 40,
                bot: "bot-1".to_owned(),
                run: "run-1".to_owned(),
                session: "session-1".to_owned(),
                stdout_cursor: 0,
                stderr_cursor: 0,
                wait_ms: 0,
                wait_for_exit: false,
                owner_key: Some("owner-1".to_owned()),
                view: ProcessReadView::Stream,
                watch_idle_secs: Some(60),
                watch_max_secs: Some(1_800),
            },
            json!({
                "type": "process_read",
                "id": 40,
                "bot": "bot-1",
                "run": "run-1",
                "session": "session-1",
                "wait_ms": 0,
                "owner_key": "owner-1",
                "watch_idle_secs": 60,
                "watch_max_secs": 1800,
            }),
        ),
        (
            HostFrame::ProcessWrite {
                id: 41,
                bot: "bot-1".to_owned(),
                run: "run-1".to_owned(),
                session: "session-1".to_owned(),
                input: Some("continue\n".to_owned()),
                signal: None,
                owner_key: Some("owner-1".to_owned()),
                watch_idle_secs: Some(60),
                watch_max_secs: Some(1_800),
            },
            json!({
                "type": "process_write",
                "id": 41,
                "bot": "bot-1",
                "run": "run-1",
                "session": "session-1",
                "input": "continue\n",
                "owner_key": "owner-1",
                "watch_idle_secs": 60,
                "watch_max_secs": 1800,
            }),
        ),
        (
            HostFrame::ProcessWrite {
                id: 33,
                bot: "bot-1".to_owned(),
                run: "run-1".to_owned(),
                session: "session-1".to_owned(),
                input: Some("yes\n".to_owned()),
                signal: None,
                owner_key: None,
                watch_idle_secs: None,
                watch_max_secs: None,
            },
            json!({
                "type": "process_write",
                "id": 33,
                "bot": "bot-1",
                "run": "run-1",
                "session": "session-1",
                "input": "yes\n",
            }),
        ),
        (
            HostFrame::ProcessWrite {
                id: 34,
                bot: "bot-1".to_owned(),
                run: "run-1".to_owned(),
                session: "session-1".to_owned(),
                input: None,
                signal: Some(ProcessSignal::Interrupt),
                owner_key: None,
                watch_idle_secs: None,
                watch_max_secs: None,
            },
            json!({
                "type": "process_write",
                "id": 34,
                "bot": "bot-1",
                "run": "run-1",
                "session": "session-1",
                "signal": "interrupt",
            }),
        ),
        (
            HostFrame::ProcessStop {
                id: 35,
                bot: "bot-1".to_owned(),
                run: "run-1".to_owned(),
                session: "session-1".to_owned(),
                stdout_cursor: 40,
                stderr_cursor: 0,
                owner_key: None,
            },
            json!({
                "type": "process_stop",
                "id": 35,
                "bot": "bot-1",
                "run": "run-1",
                "session": "session-1",
                "stdout_cursor": 40,
                "stderr_cursor": 0,
            }),
        ),
        (
            HostFrame::ProcessList {
                id: 36,
                bot: "bot-1".to_owned(),
                run: "run-1".to_owned(),
                owner_key: None,
                include_all_background: false,
            },
            json!({
                "type": "process_list",
                "id": 36,
                "bot": "bot-1",
                "run": "run-1",
            }),
        ),
        (
            HostFrame::ProcessStopScope {
                bot: "bot-1".to_owned(),
                owner_key: Some("owner-1".to_owned()),
                session: None,
            },
            json!({
                "type": "process_stop_scope",
                "bot": "bot-1",
                "owner_key": "owner-1",
            }),
        ),
        (
            HostFrame::ProcessStopRun {
                bot: "bot-1".to_owned(),
                run: "run-1".to_owned(),
            },
            json!({ "type": "process_stop_run", "bot": "bot-1", "run": "run-1" }),
        ),
        // Version 29: an update names its request with a string id and
        // omits every optional field it does not carry.
        (
            HostFrame::ApplyUpdate {
                request_id: "update-1".to_owned(),
                target_version: "2027.1.1".to_owned(),
                target_build_id: None,
                manifest_path: "/api/computer/update/manifest".to_owned(),
                expected_sha256: None,
                desktop_feed_ticket: None,
                install_when_ready: false,
            },
            json!({
                "type": "apply_update",
                "request_id": "update-1",
                "target_version": "2027.1.1",
                "manifest_path": "/api/computer/update/manifest",
            }),
        ),
        (
            HostFrame::ApplyUpdate {
                request_id: "update-2".to_owned(),
                target_version: "2027.1.1".to_owned(),
                target_build_id: Some("def456".to_owned()),
                manifest_path: "/api/computer/update/manifest".to_owned(),
                expected_sha256: Some("ab".repeat(32)),
                desktop_feed_ticket: Some("ticket-1".to_owned()),
                install_when_ready: false,
            },
            json!({
                "type": "apply_update",
                "request_id": "update-2",
                "target_version": "2027.1.1",
                "target_build_id": "def456",
                "manifest_path": "/api/computer/update/manifest",
                "expected_sha256": "ab".repeat(32),
                "desktop_feed_ticket": "ticket-1",
            }),
        ),
        (HostFrame::Ping, json!({ "type": "ping" })),
    ];

    for (frame, expected) in cases {
        assert_eq!(serde_json::to_value(&frame).unwrap(), expected);
        assert_eq!(
            serde_json::from_value::<HostFrame>(expected.clone()).unwrap(),
            frame
        );
    }
}

#[test]
fn every_device_frame_round_trips_as_its_pinned_json() {
    let cases = [
        (
            DeviceFrame::Hello {
                version: 4,
                min_version: None,
                computer: "computer-1".to_owned(),
                workspace: "/home/me/.neha/workspace".to_owned(),
                sandbox: true,
                supports_grants: Some(true),
                supports_full_access: Some(false),
                supports_cwd: None,
                path_style: None,
                supports_screen: Some(false),
                supports_local_viewing: false,
                supports_local_control: false,
                supports_app_control: false,
                supports_text_input: false,
                supports_horizontal_wheel: false,
                supports_app_scroll_target: false,
                os: None,
                permissions: vec![],
                read_isolation: None,
                origin: None,
                connection: None,
                app_control_driver: Some(AppControlDriver::None),
                mcp_servers: vec![],
                mcp_error: None,
                office_python: None,
                app_version: None,
                build_id: None,
                target_triple: None,
                update_capability: None,
                capabilities: Vec::new(),
                max_background_processes: None,
                max_background_processes_pinned: None,
                desktop_auto_install: None,
                desktop_power: None,
            },
            json!({
                "type": "hello",
                "version": 4,
                "computer": "computer-1",
                "workspace": "/home/me/.neha/workspace",
                "sandbox": true,
                "supports_grants": true,
                "supports_full_access": false,
                "supports_screen": false,
                "permissions": [],
                "app_control_driver": "none",
            }),
        ),
        (
            DeviceFrame::Result {
                id: 7,
                status: ActionStatus::Succeeded,
                output: output(),
                picture: None,
                ui_preview: None,
            },
            json!({
                "type": "result",
                "id": 7,
                "status": "succeeded",
                "output": { "text": "done", "truncated": false, "omitted_bytes": 0 },
            }),
        ),
        (
            DeviceFrame::Result {
                id: 11,
                status: ActionStatus::Succeeded,
                output: ToolOutput::full("screenshot 1280x800 (4 bytes)"),
                picture: Some(WirePicture {
                    media_type: "image/jpeg".to_owned(),
                    bytes: "AAEC/w".to_owned(),
                    width: 1280,
                    height: 800,
                    display_width: 1280,
                    display_height: 800,
                }),
                ui_preview: None,
            },
            json!({
                "type": "result",
                "id": 11,
                "status": "succeeded",
                "output": { "text": "screenshot 1280x800 (4 bytes)", "truncated": false, "omitted_bytes": 0 },
                "picture": {
                    "media_type": "image/jpeg",
                    "bytes": "AAEC/w",
                    "width": 1280,
                    "height": 800,
                    "display_width": 1280,
                    "display_height": 800,
                },
            }),
        ),
        (
            DeviceFrame::Bytes {
                id: 8,
                bytes: "AAEC/w".to_owned(),
            },
            json!({ "type": "bytes", "id": 8, "bytes": "AAEC/w" }),
        ),
        (
            DeviceFrame::Failed {
                id: 9,
                message: "the Computer went offline".to_owned(),
            },
            json!({
                "type": "failed",
                "id": 9,
                "message": "the Computer went offline",
            }),
        ),
        (
            DeviceFrame::ScreenFailed {
                session: "session-1".to_owned(),
                reason: "the screen did not start".to_owned(),
            },
            json!({
                "type": "screen_failed",
                "session": "session-1",
                "reason": "the screen did not start",
            }),
        ),
        (
            DeviceFrame::ControlRejected {
                session: "session-1".to_owned(),
                reason: "the display's keyboard map does not support this text".to_owned(),
            },
            json!({
                "type": "control_rejected",
                "session": "session-1",
                "reason": "the display's keyboard map does not support this text",
            }),
        ),
        (
            DeviceFrame::ScreenStopped {
                session: "session-1".to_owned(),
            },
            json!({ "type": "screen_stopped", "session": "session-1" }),
        ),
        (
            // A version 17 daemon's exit notice carries no owner; the
            // newer fields default to absent.
            DeviceFrame::ProcessEnded {
                bot: "bot-1".to_owned(),
                run: "run-1".to_owned(),
                session: "session-1".to_owned(),
                owner_key: None,
                exit_code: None,
                signal: None,
                stop_reason: None,
                snapshot: None,
            },
            json!({
                "type": "process_ended",
                "bot": "bot-1",
                "run": "run-1",
                "session": "session-1",
            }),
        ),
        (
            DeviceFrame::ProcessEnded {
                bot: "bot-1".to_owned(),
                run: "run-1".to_owned(),
                session: "session-1".to_owned(),
                owner_key: Some("owner-1".to_owned()),
                exit_code: Some(2),
                signal: None,
                stop_reason: Some("hosted_background_ttl".to_owned()),
                snapshot: Some("build failed\n".to_owned()),
            },
            json!({
                "type": "process_ended",
                "bot": "bot-1",
                "run": "run-1",
                "session": "session-1",
                "owner_key": "owner-1",
                "exit_code": 2,
                "stop_reason": "hosted_background_ttl",
                "snapshot": "build failed\n",
            }),
        ),
        (
            DeviceFrame::ProcessWatchFired {
                bot: "bot-1".to_owned(),
                owner_key: "owner-1".to_owned(),
                session: "session-1".to_owned(),
                watch_id: 3,
                reason: WatchReason::Idle,
                snapshot: "$ ".to_owned(),
            },
            json!({
                "type": "process_watch_fired",
                "bot": "bot-1",
                "owner_key": "owner-1",
                "session": "session-1",
                "watch_id": 3,
                "reason": "idle",
                "snapshot": "$ ",
            }),
        ),
        (
            DeviceFrame::ProcessSync {
                sessions: vec![SyncedProcessSession {
                    bot: "bot-1".to_owned(),
                    owner_key: "owner-1".to_owned(),
                    session: "session-1".to_owned(),
                    pty: true,
                    running: true,
                    exit_code: None,
                    has_pending_exit_event: false,
                    stdout_cursor: 40,
                    stderr_cursor: 0,
                }],
            },
            json!({
                "type": "process_sync",
                "sessions": [{
                    "bot": "bot-1",
                    "owner_key": "owner-1",
                    "session": "session-1",
                    "pty": true,
                    "running": true,
                    "stdout_cursor": 40,
                    "stderr_cursor": 0,
                }],
            }),
        ),
        // Version 29: an update progress frame names its request with a
        // string id and omits a percentage or detail it does not carry.
        (
            DeviceFrame::UpdateProgress {
                request_id: "update-1".to_owned(),
                stage: UpdateStage::WaitingForIdle,
                progress_pct: None,
                message: None,
            },
            json!({
                "type": "update_progress",
                "request_id": "update-1",
                "stage": "waiting_for_idle",
            }),
        ),
        (
            DeviceFrame::UpdateProgress {
                request_id: "update-1".to_owned(),
                stage: UpdateStage::Downloading,
                progress_pct: Some(42),
                message: None,
            },
            json!({
                "type": "update_progress",
                "request_id": "update-1",
                "stage": "downloading",
                "progress_pct": 42,
            }),
        ),
        (
            DeviceFrame::UpdateProgress {
                request_id: "update-1".to_owned(),
                stage: UpdateStage::Failed,
                progress_pct: None,
                message: Some("the artifact digest does not match".to_owned()),
            },
            json!({
                "type": "update_progress",
                "request_id": "update-1",
                "stage": "failed",
                "message": "the artifact digest does not match",
            }),
        ),
        (DeviceFrame::Pong, json!({ "type": "pong" })),
        (
            DeviceFrame::Permissions {
                permissions: vec![],
                desktop_power: None,
            },
            json!({"type":"permissions", "permissions":[]}),
        ),
        (
            DeviceFrame::ScreenGeometryApplied {
                id: 21,
                error: None,
            },
            json!({ "type": "screen_geometry_applied", "id": 21 }),
        ),
        (
            DeviceFrame::ScreenGeometryApplied {
                id: 22,
                error: Some("the screen could not be resized".to_owned()),
            },
            json!({
                "type": "screen_geometry_applied",
                "id": 22,
                "error": "the screen could not be resized",
            }),
        ),
    ];

    for (frame, expected) in cases {
        assert_eq!(serde_json::to_value(&frame).unwrap(), expected);
        assert_eq!(
            serde_json::from_value::<DeviceFrame>(expected.clone()).unwrap(),
            frame
        );
    }
}

#[test]
fn a_result_preview_round_trips_and_an_older_result_defaults_to_none() {
    let preview = WindowPreview {
        window_id: "w1".to_owned(),
        app_name: "Notes".to_owned(),
        window_title: Some("Doc".to_owned()),
        picture: WirePicture {
            media_type: "image/jpeg".to_owned(),
            bytes: "AAEC/w".to_owned(),
            width: 640,
            height: 400,
            display_width: 1280,
            display_height: 800,
        },
    };
    let frame = DeviceFrame::Result {
        id: 7,
        status: ActionStatus::Succeeded,
        output: output(),
        picture: None,
        ui_preview: Some(preview),
    };
    let value = serde_json::to_value(&frame).unwrap();
    assert_eq!(value["ui_preview"]["window_id"], "w1");
    assert_eq!(serde_json::from_value::<DeviceFrame>(value).unwrap(), frame);

    let old = json!({
        "type": "result",
        "id": 7,
        "status": "succeeded",
        "output": { "text": "done", "truncated": false, "omitted_bytes": 0 },
    });
    assert_eq!(
        serde_json::from_value::<DeviceFrame>(old).unwrap(),
        DeviceFrame::Result {
            id: 7,
            status: ActionStatus::Succeeded,
            output: output(),
            picture: None,
            ui_preview: None,
        }
    );
}

#[test]
fn a_synced_session_names_a_buffered_exit_only_when_one_waits() {
    let synced = |has_pending_exit_event| SyncedProcessSession {
        bot: "bot-1".to_owned(),
        owner_key: "owner-1".to_owned(),
        session: "session-1".to_owned(),
        pty: false,
        running: false,
        exit_code: Some(5),
        has_pending_exit_event,
        stdout_cursor: 40,
        stderr_cursor: 0,
    };
    let announced = serde_json::to_value(synced(true)).unwrap();
    assert_eq!(announced["has_pending_exit_event"], true);
    assert_eq!(
        serde_json::from_value::<SyncedProcessSession>(announced).unwrap(),
        synced(true)
    );
    // A frame that omits the flag still reads as "no buffered exit", so
    // the Space falls back to its own reconciliation.
    let silent = serde_json::to_value(synced(false)).unwrap();
    assert!(silent.get("has_pending_exit_event").is_none());
    assert_eq!(
        serde_json::from_value::<SyncedProcessSession>(silent).unwrap(),
        synced(false)
    );
}

#[test]
fn a_frame_from_before_screen_generations_carries_none() {
    // A Space written before screen generations sends neither an action's
    // expected generation nor a control notice's; a newer Computer reads
    // action as unknown and the notice as generation zero.
    let action = serde_json::from_value::<HostFrame>(json!({
        "type": "action",
        "id": 3,
        "bot": "bot-1",
        "action": { "kind": "screen", "command": { "kind": "screenshot" } },
    }))
    .unwrap();
    assert!(matches!(
        action,
        HostFrame::Action {
            screen_generation: None,
            ..
        }
    ));
    let mode = serde_json::from_value::<HostFrame>(json!({
        "type": "control_mode",
        "session": "session-1",
        "bot": "bot-1",
        "controlled": false,
    }))
    .unwrap();
    assert!(matches!(mode, HostFrame::ControlMode { generation: 0, .. }));
}

#[test]
fn a_frame_without_an_access_field_carries_the_default_access() {
    // An older Space sends no access; a newer Computer must read that as
    // the default access rather than refuse the frame.
    let read = serde_json::from_value::<HostFrame>(json!({
        "type": "read",
        "id": 1,
        "bot": "bot-1",
        "path": "notes.txt",
    }))
    .unwrap();
    assert!(matches!(
        read,
        HostFrame::Read {
            access: super::AccessFrame {
                current_grants: None,
                current_read_grants: None,
                full_access: false,
                ref write_roots,
                read_roots: _,
            },
            ..
        } if write_roots.is_empty()
    ));
    let write = serde_json::from_value::<HostFrame>(json!({
        "type": "write",
        "id": 2,
        "bot": "bot-1",
        "path": "notes.txt",
        "bytes": "aGVsbG8",
    }))
    .unwrap();
    assert!(matches!(
        write,
        HostFrame::Write {
            access: super::AccessFrame {
                current_grants: None,
                current_read_grants: None,
                full_access: false,
                ref write_roots,
                read_roots: _,
            },
            ..
        } if write_roots.is_empty()
    ));
}

#[test]
fn a_greeting_without_capabilities_leaves_them_to_the_sandbox() {
    // A daemon written before the capability fields sends neither; the
    // Space derives them from `sandbox` rather than reading a default.
    let hello = serde_json::from_value::<DeviceFrame>(json!({
        "type": "hello",
        "version": 2,
        "computer": "computer-1",
        "workspace": "/home/me/.neha/workspace",
        "sandbox": false,
    }))
    .unwrap();
    assert!(matches!(
        hello,
        DeviceFrame::Hello {
            supports_grants: None,
            supports_full_access: None,
            supports_cwd: None,
            path_style: None,
            supports_text_input: false,
            supports_horizontal_wheel: false,
            supports_app_scroll_target: false,
            os: None,
            ..
        }
    ));
}

#[test]
fn a_greeting_declares_text_input_horizontal_wheel_and_its_platform() {
    let hello = DeviceFrame::Hello {
        version: CHANNEL_VERSION,
        min_version: None,
        computer: "computer-1".to_owned(),
        workspace: "/home/me/.neha/workspace".to_owned(),
        sandbox: true,
        supports_grants: Some(true),
        supports_full_access: Some(false),
        supports_cwd: Some(true),
        path_style: None,
        supports_screen: Some(true),
        supports_local_viewing: true,
        supports_local_control: true,
        supports_app_control: true,
        supports_text_input: true,
        supports_horizontal_wheel: true,
        supports_app_scroll_target: true,
        os: Some(PlatformOs::Linux),
        read_isolation: None,
        permissions: vec![],
        origin: None,
        connection: None,
        app_control_driver: Some(AppControlDriver::None),
        mcp_servers: vec![],
        mcp_error: None,
        office_python: None,
        app_version: None,
        build_id: None,
        target_triple: None,
        update_capability: None,
        capabilities: Vec::new(),
        max_background_processes: None,
        max_background_processes_pinned: None,
        desktop_auto_install: None,
        desktop_power: None,
    };
    let json = serde_json::to_value(&hello).unwrap();
    assert_eq!(json["supports_text_input"], true);
    assert_eq!(json["supports_horizontal_wheel"], true);
    assert_eq!(json["supports_app_scroll_target"], true);
    assert_eq!(json["os"], "linux");
    assert_eq!(json["app_control_driver"], "none");
    assert_eq!(serde_json::from_value::<DeviceFrame>(json).unwrap(), hello);
    assert_eq!(serde_json::to_value(PlatformOs::Macos).unwrap(), "macos");
    assert_eq!(
        serde_json::to_value(PlatformOs::Windows).unwrap(),
        "windows"
    );
}

#[test]
fn a_frame_with_an_unknown_type_or_kind_is_refused() {
    assert!(serde_json::from_value::<HostFrame>(json!({ "type": "reboot" })).is_err());
    assert!(
        serde_json::from_value::<HostFrame>(json!({
            "type": "screen_geometry",
            "geometry": "ultrawide",
        }))
        .is_err(),
        "only the two allowlisted resolution tiers are accepted"
    );
    // A picture is not a frame of its own: it travels inside its result.
    assert!(
        serde_json::from_value::<DeviceFrame>(json!({
            "type": "picture",
            "id": 1,
            "media_type": "image/jpeg",
            "bytes": "AAEC/w",
            "width": 1,
            "height": 1,
            "display_width": 1,
            "display_height": 1,
        }))
        .is_err()
    );
    assert!(
        serde_json::from_value::<WireAction>(json!({ "kind": "delete_everything", "path": "x" }))
            .is_err()
    );
    assert!(
        serde_json::from_value::<ControlEvent>(json!({ "kind": "tap" })).is_err(),
        "a control event is one of the events a viewer sends"
    );
}

#[test]
fn wire_actions_convert_to_and_from_actions() {
    let actions = [
        Action::Shell {
            command: "pwd".to_owned(),
        },
        Action::ReadFile {
            path: "notes.txt".to_owned(),
            offset: None,
            limit: None,
        },
        Action::ReadFile {
            path: "notes.txt".to_owned(),
            offset: Some(10),
            limit: Some(50),
        },
        Action::WriteFile {
            path: "notes.txt".to_owned(),
            content: "hello".to_owned(),
        },
        Action::AppendFile {
            path: "notes.txt".to_owned(),
            content: " world".to_owned(),
        },
        Action::EditFile {
            path: "notes.txt".to_owned(),
            old_string: "hello".to_owned(),
            new_string: "hi".to_owned(),
            replace_all: false,
        },
        Action::EditFile {
            path: "notes.txt".to_owned(),
            old_string: "a".to_owned(),
            new_string: "b".to_owned(),
            replace_all: true,
        },
        Action::ListFiles {
            path: ".".to_owned(),
        },
        Action::RunScript {
            name: "summarize.sh".to_owned(),
            content: "#!/bin/sh\n".to_owned(),
            arguments: vec!["one".to_owned(), "two words".to_owned()],
        },
    ];

    for action in actions {
        let wire = WireAction::from(action.clone());
        assert_eq!(Action::from(wire), action);
    }
}

#[test]
fn read_file_window_and_edit_file_preserve_wire_compatibility() {
    // Omitted offset/limit keeps the exact legacy JSON shape for older daemons.
    let legacy_read = WireAction::ReadFile {
        path: "notes.txt".to_owned(),
        offset: None,
        limit: None,
    };
    let legacy_json = serde_json::to_value(&legacy_read).unwrap();
    assert_eq!(
        legacy_json,
        json!({"kind": "read_file", "path": "notes.txt"})
    );
    assert_eq!(
        serde_json::from_value::<WireAction>(legacy_json).unwrap(),
        legacy_read
    );

    // Present offset/limit round-trips cleanly.
    let windowed_read = WireAction::ReadFile {
        path: "notes.txt".to_owned(),
        offset: Some(15),
        limit: Some(100),
    };
    let windowed_json = serde_json::to_value(&windowed_read).unwrap();
    assert_eq!(
        windowed_json,
        json!({"kind": "read_file", "path": "notes.txt", "offset": 15, "limit": 100})
    );
    assert_eq!(
        serde_json::from_value::<WireAction>(windowed_json).unwrap(),
        windowed_read
    );

    // EditFile omits default `replace_all: false` and preserves `replace_all: true`.
    let single_edit = WireAction::EditFile {
        path: "notes.txt".to_owned(),
        old_string: "before".to_owned(),
        new_string: "after".to_owned(),
        replace_all: false,
    };
    let single_json = serde_json::to_value(&single_edit).unwrap();
    assert_eq!(
        single_json,
        json!({
            "kind": "edit_file",
            "path": "notes.txt",
            "old_string": "before",
            "new_string": "after"
        })
    );
    assert_eq!(
        serde_json::from_value::<WireAction>(single_json).unwrap(),
        single_edit
    );

    let all_edit = WireAction::EditFile {
        path: "notes.txt".to_owned(),
        old_string: "before".to_owned(),
        new_string: "".to_owned(),
        replace_all: true,
    };
    let all_json = serde_json::to_value(&all_edit).unwrap();
    assert_eq!(
        all_json,
        json!({
            "kind": "edit_file",
            "path": "notes.txt",
            "old_string": "before",
            "new_string": "",
            "replace_all": true
        })
    );
    assert_eq!(
        serde_json::from_value::<WireAction>(all_json).unwrap(),
        all_edit
    );
}
