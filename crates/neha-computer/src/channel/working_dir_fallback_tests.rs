use serde_json::json;

use super::{
    AccessFrame, AppControlDriver, CHANNEL_VERSION, ChannelMode, ComputerMcpServerConfig,
    DeviceFrame, HelloRejectReason, HostFrame, McpContentBlock, McpServerInfo, McpServerState,
    McpToolInfo, PlatformOs, UpdateStage, WireAction, WirePicture,
};

#[test]
fn an_action_working_dir_fallback_defaults_off_and_round_trips() {
    let old: HostFrame = serde_json::from_value(serde_json::json!({
        "type": "action",
        "id": 1,
        "bot": "bot-1",
        "action": { "kind": "shell", "command": "pwd" },
        "working_dir": "/tmp/project",
    }))
    .unwrap();
    let HostFrame::Action {
        working_dir_fallback,
        ..
    } = &old
    else {
        panic!("an action frame decodes as an action");
    };
    assert!(!working_dir_fallback, "an old Space sends no fallback flag");

    let frame = HostFrame::Action {
        id: 2,
        bot: "bot-1".to_owned(),
        bot_folder: None,
        ensure_shared: false,
        action: WireAction::Shell {
            command: "pwd".to_owned(),
        },
        working_dir: Some("/tmp/project".to_owned()),
        working_dir_fallback: true,
        access: AccessFrame::default(),
        env: Vec::new(),
        secret_files: Vec::new(),
        traceparent: None,
        screen_generation: None,

        workspace: None,
    };
    let text = serde_json::to_string(&frame).unwrap();
    assert!(text.contains("\"working_dir_fallback\":true"), "{text}");
    assert_eq!(serde_json::from_str::<HostFrame>(&text).unwrap(), frame);
}

#[test]
fn read_and_write_working_dir_fallbacks_default_off_and_round_trip() {
    let old_read: HostFrame = serde_json::from_value(serde_json::json!({
        "type": "read",
        "id": 1,
        "bot": "bot-1",
        "path": "notes.txt",
        "working_dir": "/tmp/project",
    }))
    .unwrap();
    let HostFrame::Read {
        working_dir_fallback,
        ..
    } = &old_read
    else {
        panic!("a read frame decodes as a read");
    };
    assert!(!working_dir_fallback, "an old Space sends no fallback flag");

    let read = HostFrame::Read {
        id: 2,
        bot: "bot-1".to_owned(),
        bot_folder: None,
        path: "notes.txt".to_owned(),
        working_dir: Some("/tmp/project".to_owned()),
        working_dir_fallback: true,
        access: AccessFrame::default(),

        workspace: None,
    };
    let text = serde_json::to_string(&read).unwrap();
    assert!(text.contains("\"working_dir_fallback\":true"), "{text}");
    assert_eq!(serde_json::from_str::<HostFrame>(&text).unwrap(), read);

    let old_write: HostFrame = serde_json::from_value(serde_json::json!({
        "type": "write",
        "id": 3,
        "bot": "bot-1",
        "path": "notes.txt",
        "bytes": "",
    }))
    .unwrap();
    let HostFrame::Write {
        working_dir,
        working_dir_fallback,
        ..
    } = &old_write
    else {
        panic!("a write frame decodes as a write");
    };
    assert!(working_dir.is_none(), "an old Space sends no working dir");
    assert!(!working_dir_fallback, "an old Space sends no fallback flag");

    let write = HostFrame::Write {
        id: 4,
        bot: "bot-1".to_owned(),
        bot_folder: None,
        path: "notes.txt".to_owned(),
        bytes: String::new(),
        working_dir: Some("/tmp/project".to_owned()),
        working_dir_fallback: true,
        access: AccessFrame::default(),

        workspace: None,
    };
    let text = serde_json::to_string(&write).unwrap();
    assert!(text.contains("\"working_dir\":\"/tmp/project\""), "{text}");
    assert!(text.contains("\"working_dir_fallback\":true"), "{text}");
    assert_eq!(serde_json::from_str::<HostFrame>(&text).unwrap(), write);

    // A new Space with no fallback omits the flag, matching old readers.
    let plain = HostFrame::Read {
        id: 5,
        bot: "bot-1".to_owned(),
        bot_folder: None,
        path: "notes.txt".to_owned(),
        working_dir: None,
        working_dir_fallback: false,
        access: AccessFrame::default(),

        workspace: None,
    };
    let text = serde_json::to_string(&plain).unwrap();
    assert!(!text.contains("working_dir_fallback"), "{text}");
    assert!(!text.contains("working_dir"), "{text}");
}

#[test]
fn computer_mcp_frames_carry_only_their_declared_fields() {
    let list = HostFrame::McpList {
        id: 41,
        server: "chrome-devtools".to_owned(),
        refresh: false,
    };
    let json = serde_json::to_value(&list).unwrap();
    assert_eq!(
        json,
        json!({ "type": "mcp_list", "id": 41, "server": "chrome-devtools" })
    );
    assert_eq!(serde_json::from_value::<HostFrame>(json).unwrap(), list);

    let live_list = HostFrame::McpList {
        id: 42,
        server: "chrome-devtools".to_owned(),
        refresh: true,
    };
    let live_json = serde_json::to_value(&live_list).unwrap();
    assert_eq!(
        live_json,
        json!({ "type": "mcp_list", "id": 42, "server": "chrome-devtools", "refresh": true })
    );
    assert_eq!(
        serde_json::from_value::<HostFrame>(live_json).unwrap(),
        live_list
    );

    let call = HostFrame::McpCall {
        id: 42,
        bot: "bot-1".to_owned(),
        server: "playwright".to_owned(),
        tool: "browser_navigate".to_owned(),
        arguments: json!({ "url": "https://example.com" }),
    };
    let json = serde_json::to_value(&call).unwrap();
    assert_eq!(
        json,
        json!({
            "type": "mcp_call",
            "id": 42,
            "bot": "bot-1",
            "server": "playwright",
            "tool": "browser_navigate",
            "arguments": { "url": "https://example.com" },
        })
    );
    // The wire shape itself has no place for a Space credential: a frame
    // cannot carry an env, credential, or secret field.
    let keys: Vec<&str> = json
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    for field in [
        "env",
        "secret",
        "secrets",
        "credential",
        "token",
        "headers",
        "url",
    ] {
        assert!(
            !keys.contains(&field),
            "a Computer MCP frame has no {field}"
        );
    }
    assert_eq!(serde_json::from_value::<HostFrame>(json).unwrap(), call);
    assert_eq!(list.request_id(), Some(41));
    assert_eq!(call.request_id(), Some(42));
}

#[test]
fn computer_mcp_configuration_frames_round_trip_the_complete_server_table() {
    let servers = vec![ComputerMcpServerConfig {
        name: "chrome-devtools".to_owned(),
        command: "npx".to_owned(),
        args: vec!["-y".to_owned(), "chrome-devtools-mcp".to_owned()],
        env: std::collections::BTreeMap::from([(
            "API_TOKEN".to_owned(),
            "owner-local-value".to_owned(),
        )]),
        cwd: Some("/home/ada/work".to_owned()),
        idle_timeout_secs: Some(600),
        startup_timeout_secs: Some(30),
        call_timeout_secs: Some(120),
    }];
    let get = HostFrame::McpConfigGet { id: 43 };
    assert_eq!(get.request_id(), Some(43));
    let wire = serde_json::to_value(&get).unwrap();
    assert_eq!(wire, json!({ "type": "mcp_config_get", "id": 43 }));
    assert_eq!(serde_json::from_value::<HostFrame>(wire).unwrap(), get);

    let set = HostFrame::McpConfigSet {
        id: 44,
        servers: servers.clone(),
    };
    assert_eq!(set.request_id(), Some(44));
    let wire = serde_json::to_value(&set).unwrap();
    assert_eq!(wire["type"], "mcp_config_set");
    assert_eq!(wire["id"], 44);
    assert_eq!(wire["servers"][0]["name"], "chrome-devtools");
    assert_eq!(wire["servers"][0]["cwd"], "/home/ada/work");
    assert_eq!(wire["servers"][0]["idle_timeout_secs"], 600);
    assert_eq!(wire["servers"][0]["startup_timeout_secs"], 30);
    assert_eq!(wire["servers"][0]["call_timeout_secs"], 120);
    assert_eq!(serde_json::from_value::<HostFrame>(wire).unwrap(), set);

    let answer = DeviceFrame::McpConfig {
        id: 45,
        servers: servers.clone(),
        error: None,
    };
    let wire = serde_json::to_value(&answer).unwrap();
    assert_eq!(
        wire,
        json!({
            "type": "mcp_config",
            "id": 45,
            "servers": [{
                "name": "chrome-devtools",
                "command": "npx",
                "args": ["-y", "chrome-devtools-mcp"],
                "env": { "API_TOKEN": "owner-local-value" },
                "cwd": "/home/ada/work",
                "idle_timeout_secs": 600,
                "startup_timeout_secs": 30,
                "call_timeout_secs": 120,
            }],
        })
    );
    assert_eq!(serde_json::from_value::<DeviceFrame>(wire).unwrap(), answer);

    let refused = DeviceFrame::McpConfig {
        id: 46,
        servers: Vec::new(),
        error: Some("the Computer MCP server \"broken\" needs a command".to_owned()),
    };
    let wire = serde_json::to_value(&refused).unwrap();
    assert_eq!(
        wire,
        json!({
            "type": "mcp_config",
            "id": 46,
            "error": "the Computer MCP server \"broken\" needs a command",
        })
    );
    assert_eq!(
        serde_json::from_value::<DeviceFrame>(wire).unwrap(),
        refused
    );

    let inventory = DeviceFrame::McpInventoryUpdated {
        servers: vec![McpServerInfo {
            name: "chrome-devtools".to_owned(),
            state: McpServerState::Running,
            tool_count: Some(12),
        }],
        error: None,
    };
    let wire = serde_json::to_value(&inventory).unwrap();
    assert_eq!(
        wire,
        json!({
            "type": "mcp_inventory_updated",
            "servers": [{
                "name": "chrome-devtools",
                "state": "running",
                "tool_count": 12,
            }],
        })
    );
    assert_eq!(
        serde_json::from_value::<DeviceFrame>(wire).unwrap(),
        inventory
    );

    let remove = HostFrame::RemoveEmptyBotDir {
        workspace_dir: "bot-1".to_owned(),
    };
    assert_eq!(remove.request_id(), None);
    let wire = serde_json::to_value(&remove).unwrap();
    assert_eq!(
        wire,
        json!({ "type": "remove_empty_bot_dir", "workspace_dir": "bot-1" })
    );
    assert_eq!(serde_json::from_value::<HostFrame>(wire).unwrap(), remove);

    // An older peer's frame keeps its exact shape and decodes unchanged.
    let old = serde_json::from_value::<HostFrame>(json!({
        "type": "mcp_list",
        "id": 41,
        "server": "chrome-devtools",
    }))
    .unwrap();
    assert!(matches!(old, HostFrame::McpList { id: 41, .. }));
    // A response written before optional fields existed still decodes.
    let old_answer = serde_json::from_value::<DeviceFrame>(json!({
        "type": "mcp_config",
        "id": 47,
    }))
    .unwrap();
    assert_eq!(
        old_answer,
        DeviceFrame::McpConfig {
            id: 47,
            servers: Vec::new(),
            error: None,
        }
    );
}

#[test]
fn computer_mcp_configuration_debug_redacts_environment_values() {
    let config = ComputerMcpServerConfig {
        name: "s".to_owned(),
        command: "npx".to_owned(),
        args: Vec::new(),
        env: std::collections::BTreeMap::from([(
            "API_TOKEN".to_owned(),
            "owner-local-secret".to_owned(),
        )]),
        cwd: None,
        idle_timeout_secs: None,
        startup_timeout_secs: None,
        call_timeout_secs: None,
    };
    let debug = format!("{config:?}");
    assert!(!debug.contains("owner-local-secret"), "{debug}");
    assert!(debug.contains("1 entries redacted"), "{debug}");
}

#[test]
fn computer_mcp_answers_round_trip_text_and_a_bounded_picture() {
    let picture = WirePicture {
        media_type: "image/jpeg".to_owned(),
        bytes: "AAEC/w".to_owned(),
        width: 640,
        height: 480,
        display_width: 640,
        display_height: 480,
    };
    let tools = DeviceFrame::McpTools {
        id: 51,
        server: "chrome-devtools".to_owned(),
        tools: Some(vec![McpToolInfo {
            name: "take_screenshot".to_owned(),
            description: "Capture the page.".to_owned(),
            input_schema: json!({ "type": "object", "properties": {} }),
            read_only_hint: Some(true),
            destructive_hint: false,
        }]),
        error: None,
    };
    let json = serde_json::to_value(&tools).unwrap();
    assert_eq!(
        json,
        json!({
            "type": "mcp_tools",
            "id": 51,
            "server": "chrome-devtools",
            "tools": [{
                "name": "take_screenshot",
                "description": "Capture the page.",
                "input_schema": { "type": "object", "properties": {} },
                "read_only_hint": true,
            }],
        })
    );
    assert_eq!(serde_json::from_value::<DeviceFrame>(json).unwrap(), tools);

    let result = DeviceFrame::McpResult {
        id: 52,
        content: vec![
            McpContentBlock::Text {
                text: "captured".to_owned(),
            },
            McpContentBlock::Image {
                picture: picture.clone(),
            },
        ],
        is_error: false,
    };
    let json = serde_json::to_value(&result).unwrap();
    assert_eq!(
        json,
        json!({
            "type": "mcp_result",
            "id": 52,
            "content": [
                { "type": "text", "text": "captured" },
                { "type": "image", "picture": {
                    "media_type": "image/jpeg",
                    "bytes": "AAEC/w",
                    "width": 640,
                    "height": 480,
                    "display_width": 640,
                    "display_height": 480,
                }},
            ],
            "is_error": false,
        })
    );
    assert_eq!(serde_json::from_value::<DeviceFrame>(json).unwrap(), result);

    let failed = DeviceFrame::McpTools {
        id: 53,
        server: "broken".to_owned(),
        tools: None,
        error: Some("the MCP server did not answer in time".to_owned()),
    };
    let json = serde_json::to_value(&failed).unwrap();
    assert_eq!(
        json,
        json!({
            "type": "mcp_tools",
            "id": 53,
            "server": "broken",
            "error": "the MCP server did not answer in time",
        })
    );
}

#[test]
fn a_greeting_reports_configured_mcp_servers_without_credentials() {
    let hello = DeviceFrame::Hello {
        version: CHANNEL_VERSION,
        min_version: None,
        computer: "computer-1".to_owned(),
        workspace: "/home/me/.neha/workspace".to_owned(),
        sandbox: false,
        supports_grants: Some(false),
        supports_full_access: Some(true),
        supports_cwd: Some(true),
        path_style: None,
        supports_screen: Some(true),
        supports_local_viewing: true,
        supports_local_control: true,
        supports_app_control: false,
        supports_text_input: true,
        supports_horizontal_wheel: true,
        supports_app_scroll_target: false,
        os: Some(PlatformOs::Linux),
        read_isolation: None,
        permissions: vec![],
        origin: None,
        connection: None,
        app_control_driver: Some(AppControlDriver::None),
        mcp_servers: vec![McpServerInfo {
            name: "chrome-devtools".to_owned(),
            state: McpServerState::Idle,
            tool_count: None,
        }],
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
    let text = serde_json::to_string(&hello).unwrap();
    assert!(text.contains("\"mcp_servers\""), "{text}");
    assert!(text.contains("\"state\":\"idle\""), "{text}");
    assert_eq!(serde_json::from_str::<DeviceFrame>(&text).unwrap(), hello);

    // A version 21 daemon's greeting has no field and still decodes.
    let old: DeviceFrame = serde_json::from_value(json!({
        "type": "hello",
        "version": 21,
        "computer": "computer-1",
        "workspace": "/home/me/.neha/workspace",
        "sandbox": false,
        "permissions": [],
    }))
    .unwrap();
    let DeviceFrame::Hello { mcp_servers, .. } = old else {
        panic!("an old greeting decodes as a Hello");
    };
    assert!(mcp_servers.is_empty());
}

#[test]
fn a_greeting_round_trips_a_managed_office_python_and_omits_it_when_absent() {
    let python = r"C:\Users\Ada\.neha\runtime\office\Scripts\python.exe".to_owned();
    let hello = DeviceFrame::Hello {
        version: CHANNEL_VERSION,
        min_version: None,
        computer: "computer-1".to_owned(),
        workspace: "/home/me/.neha/workspace".to_owned(),
        sandbox: false,
        supports_grants: Some(false),
        supports_full_access: Some(true),
        supports_cwd: Some(true),
        path_style: Some(neha::folder::PathStyle::Windows),
        supports_screen: Some(true),
        supports_local_viewing: true,
        supports_local_control: true,
        supports_app_control: false,
        supports_text_input: true,
        supports_horizontal_wheel: true,
        supports_app_scroll_target: true,
        os: Some(PlatformOs::Windows),
        read_isolation: None,
        permissions: vec![],
        origin: None,
        connection: None,
        app_control_driver: Some(AppControlDriver::None),
        mcp_servers: vec![],
        mcp_error: None,
        office_python: Some(python.clone()),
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
    assert_eq!(
        json["office_python"], python,
        "a reported managed Python travels in the greeting"
    );
    assert_eq!(serde_json::from_value::<DeviceFrame>(json).unwrap(), hello);

    let mut absent = hello.clone();
    if let DeviceFrame::Hello { office_python, .. } = &mut absent {
        *office_python = None;
    }
    let json = serde_json::to_value(&absent).unwrap();
    assert!(
        json.get("office_python").is_none(),
        "an absent managed Python is omitted from the greeting: {json}"
    );
    assert_eq!(serde_json::from_value::<DeviceFrame>(json).unwrap(), absent);

    // A greeting written before the field existed still decodes.
    let old: DeviceFrame = serde_json::from_value(json!({
        "type": "hello",
        "version": CHANNEL_VERSION,
        "computer": "computer-1",
        "workspace": "/home/me/.neha/workspace",
        "sandbox": false,
        "permissions": [],
    }))
    .unwrap();
    let DeviceFrame::Hello { office_python, .. } = old else {
        panic!("an old greeting decodes as a Hello");
    };
    assert_eq!(
        office_python, None,
        "an older greeting carries no managed office Python"
    );
}

#[test]
fn a_v27_welcome_stays_bare_and_v28_welcome_carries_space_metadata() {
    let legacy = HostFrame::Welcome {
        mode: None,
        space_version: None,
        space_build_id: None,
        space_channel_version: None,
        min_channel_version: None,
        negotiated_channel_version: None,
        capabilities: Vec::new(),
    };
    assert_eq!(
        serde_json::to_string(&legacy).expect("a legacy welcome serializes"),
        r#"{"type":"welcome"}"#,
        "a version 27 Computer must receive only the bare acknowledgement"
    );
    assert_eq!(
        serde_json::from_str::<HostFrame>(r#"{"type":"welcome"}"#).expect("old JSON decodes"),
        legacy
    );

    let full = HostFrame::Welcome {
        mode: Some(ChannelMode::Full),
        space_version: Some("2026.12.1".to_owned()),
        space_build_id: Some("abc123".to_owned()),
        space_channel_version: Some(28),
        min_channel_version: Some(27),
        negotiated_channel_version: None,
        capabilities: Vec::new(),
    };
    let expected = json!({
        "type": "welcome",
        "mode": "full",
        "space_version": "2026.12.1",
        "space_build_id": "abc123",
        "space_channel_version": 28,
        "min_channel_version": 27,
    });
    assert_eq!(serde_json::to_value(&full).unwrap(), expected);
    assert_eq!(serde_json::from_value::<HostFrame>(expected).unwrap(), full);
}

#[test]
fn the_permanent_maintenance_frames_decode_as_pinned_json() {
    let cases = [
        (
            HostFrame::Welcome {
                mode: Some(ChannelMode::UpdateOnly),
                space_version: Some("2026.12.1".to_owned()),
                space_build_id: Some("abc123".to_owned()),
                space_channel_version: Some(29),
                min_channel_version: Some(28),
                negotiated_channel_version: None,
                capabilities: Vec::new(),
            },
            json!({
                "type": "welcome",
                "mode": "update_only",
                "space_version": "2026.12.1",
                "space_build_id": "abc123",
                "space_channel_version": 29,
                "min_channel_version": 28,
            }),
        ),
        (HostFrame::Ping, json!({"type": "ping"})),
        (
            HostFrame::HelloRejected {
                reason: HelloRejectReason::VersionMismatch,
                space_version: "2026.12.1".to_owned(),
                space_channel_version: 28,
                min_channel_version: 27,
            },
            json!({
                "type": "hello_rejected",
                "reason": "version_mismatch",
                "space_version": "2026.12.1",
                "space_channel_version": 28,
                "min_channel_version": 27,
            }),
        ),
        (
            HostFrame::HelloRejected {
                reason: HelloRejectReason::SpaceOutdated,
                space_version: "2026.12.1".to_owned(),
                space_channel_version: 28,
                min_channel_version: 27,
            },
            json!({
                "type": "hello_rejected",
                "reason": "space_outdated",
                "space_version": "2026.12.1",
                "space_channel_version": 28,
                "min_channel_version": 27,
            }),
        ),
    ];
    for (frame, expected) in cases {
        assert_eq!(serde_json::to_value(&frame).unwrap(), expected);
        assert_eq!(
            serde_json::from_value::<HostFrame>(expected.clone()).unwrap(),
            frame
        );
    }
    let pong = serde_json::to_value(DeviceFrame::Pong).unwrap();
    assert_eq!(pong, json!({"type": "pong"}));
    assert_eq!(
        serde_json::from_value::<DeviceFrame>(pong).unwrap(),
        DeviceFrame::Pong
    );
    // A future update_only channel must stay decodable with today's reader.
    let update_only = json!({
        "type": "welcome",
        "mode": "update_only",
        "space_version": "2027.1.1",
        "space_build_id": "def456",
        "space_channel_version": 31,
        "min_channel_version": 28,
    });
    assert_eq!(
        serde_json::from_value::<HostFrame>(update_only).unwrap(),
        HostFrame::Welcome {
            mode: Some(ChannelMode::UpdateOnly),
            space_version: Some("2027.1.1".to_owned()),
            space_build_id: Some("def456".to_owned()),
            space_channel_version: Some(31),
            min_channel_version: Some(28),
            negotiated_channel_version: None,
            capabilities: Vec::new(),
        }
    );
}

#[test]
fn a_greeting_carries_update_metadata_only_when_declared() {
    let declared: DeviceFrame = serde_json::from_value(json!({
        "type": "hello",
        "version": CHANNEL_VERSION,
        "computer": "computer-1",
        "workspace": "/home/me/.neha/workspace",
        "sandbox": true,
        "app_version": "2026.12.1",
        "build_id": "abc123",
        "target_triple": "x86_64-unknown-linux-gnu",
        "update_capability": { "kind": "manual_only", "reason": "package_manager" },
    }))
    .expect("a greeting with update metadata decodes");
    let DeviceFrame::Hello {
        app_version,
        build_id,
        target_triple,
        update_capability,
        ..
    } = declared
    else {
        panic!("a greeting decodes as a Hello");
    };
    assert_eq!(app_version.as_deref(), Some("2026.12.1"));
    assert_eq!(build_id.as_deref(), Some("abc123"));
    assert_eq!(target_triple.as_deref(), Some("x86_64-unknown-linux-gnu"));
    assert_eq!(
        update_capability,
        Some(neha::computer::ComputerUpdateCapability::ManualOnly {
            reason: neha::computer::UpdateUnavailableReason::PackageManager,
        })
    );

    // A greeting written before these fields decodes them as absent, and
    // a bare greeting serializes without them.
    let old: DeviceFrame = serde_json::from_value(json!({
        "type": "hello",
        "version": 27,
        "computer": "computer-1",
        "workspace": "/home/me/.neha/workspace",
        "sandbox": false,
    }))
    .expect("an older greeting decodes");
    let DeviceFrame::Hello {
        app_version,
        build_id,
        target_triple,
        update_capability,
        ..
    } = old
    else {
        panic!("a greeting decodes as a Hello");
    };
    assert_eq!(
        (app_version, build_id, target_triple, update_capability),
        (None, None, None, None)
    );
}

/// The update frames must stay decodable for as long as the window keeps
/// versions 27 and 28 online: a v27 Computer still reads the bare welcome
/// it always did, a v28 Computer reads the maintenance metadata, and the
/// v29 frames are pinned in both their minimal and their full shape. A
/// field a future version adds is ignored rather than refused, so an older
/// reader keeps decoding; an unknown stage is refused so a reader never
/// misreports a stage it does not know.
#[test]
fn update_frames_stay_decodable_across_the_compatibility_window() {
    // Version 27: the greeting answer stays the bare unit variant.
    let v27_welcome = json!({"type": "welcome"});
    assert_eq!(
        serde_json::from_value::<HostFrame>(v27_welcome.clone()).unwrap(),
        HostFrame::Welcome {
            mode: None,
            space_version: None,
            space_build_id: None,
            space_channel_version: None,
            min_channel_version: None,
            negotiated_channel_version: None,
            capabilities: Vec::new(),
        }
    );
    assert_eq!(
        serde_json::to_value(serde_json::from_value::<HostFrame>(v27_welcome).unwrap()).unwrap(),
        json!({"type": "welcome"})
    );
    let v27_hello = json!({
        "type": "hello",
        "version": 27,
        "computer": "computer-1",
        "workspace": "/home/me/.neha/workspace",
        "sandbox": false,
    });
    assert!(serde_json::from_value::<DeviceFrame>(v27_hello).is_ok());

    // Version 28: the maintenance welcome and the structured refusal.
    let v28_welcome = json!({
        "type": "welcome",
        "mode": "update_only",
        "space_version": "2026.12.1",
        "space_build_id": "abc123",
        "space_channel_version": 28,
        "min_channel_version": 27,
    });
    assert_eq!(
        serde_json::from_value::<HostFrame>(v28_welcome.clone()).unwrap(),
        HostFrame::Welcome {
            mode: Some(ChannelMode::UpdateOnly),
            space_version: Some("2026.12.1".to_owned()),
            space_build_id: Some("abc123".to_owned()),
            space_channel_version: Some(28),
            min_channel_version: Some(27),
            negotiated_channel_version: None,
            capabilities: Vec::new(),
        }
    );
    assert_eq!(
        serde_json::to_value(&HostFrame::HelloRejected {
            reason: HelloRejectReason::VersionMismatch,
            space_version: "2026.12.1".to_owned(),
            space_channel_version: 28,
            min_channel_version: 27,
        })
        .unwrap(),
        json!({
            "type": "hello_rejected",
            "reason": "version_mismatch",
            "space_version": "2026.12.1",
            "space_channel_version": 28,
            "min_channel_version": 27,
        })
    );

    // Version 29: the update request, minimal and full.
    let apply_minimal = json!({
        "type": "apply_update",
        "request_id": "update-1",
        "target_version": "2027.1.1",
        "manifest_path": "/api/computer/update/manifest",
    });
    let apply_full = json!({
        "type": "apply_update",
        "request_id": "update-2",
        "target_version": "2027.1.1",
        "target_build_id": "def456",
        "manifest_path": "/api/computer/update/manifest",
        "expected_sha256": "abababababababababababababababababababababababababababababababab",
        "desktop_feed_ticket": "ticket-1",
    });
    for (wire, expected) in [
        (
            apply_minimal,
            HostFrame::ApplyUpdate {
                request_id: "update-1".to_owned(),
                target_version: "2027.1.1".to_owned(),
                target_build_id: None,
                manifest_path: "/api/computer/update/manifest".to_owned(),
                expected_sha256: None,
                desktop_feed_ticket: None,
                install_when_ready: false,
            },
        ),
        (
            apply_full,
            HostFrame::ApplyUpdate {
                request_id: "update-2".to_owned(),
                target_version: "2027.1.1".to_owned(),
                target_build_id: Some("def456".to_owned()),
                manifest_path: "/api/computer/update/manifest".to_owned(),
                expected_sha256: Some("ab".repeat(32)),
                desktop_feed_ticket: Some("ticket-1".to_owned()),
                install_when_ready: false,
            },
        ),
    ] {
        assert_eq!(
            serde_json::from_value::<HostFrame>(wire.clone()).unwrap(),
            expected
        );
        assert_eq!(serde_json::to_value(&expected).unwrap(), wire);
    }
    // A field a future version adds is ignored, never refused.
    let future_apply = json!({
        "type": "apply_update",
        "request_id": "update-3",
        "target_version": "2027.1.1",
        "manifest_path": "/api/computer/update/manifest",
        "sha512": "…",
    });
    assert_eq!(
        serde_json::from_value::<HostFrame>(future_apply)
            .unwrap()
            .update_request_id(),
        Some("update-3")
    );
    assert_eq!(
        serde_json::from_value::<HostFrame>(json!({"type": "ping"}))
            .unwrap()
            .update_request_id(),
        None
    );

    // Every stage keeps its snake_case spelling, and a progress frame
    // serializes back to exactly the bytes it decoded from.
    for (stage, spelling) in [
        (UpdateStage::Queued, "queued"),
        (UpdateStage::WaitingForIdle, "waiting_for_idle"),
        (UpdateStage::Downloading, "downloading"),
        (UpdateStage::Verifying, "verifying"),
        (UpdateStage::Installing, "installing"),
        (UpdateStage::Restarting, "restarting"),
        (UpdateStage::Succeeded, "succeeded"),
        (UpdateStage::RolledBack, "rolled_back"),
        (UpdateStage::Failed, "failed"),
    ] {
        let minimal = json!({"type": "update_progress", "request_id": "u", "stage": spelling});
        let frame = DeviceFrame::UpdateProgress {
            request_id: "u".to_owned(),
            stage,
            progress_pct: None,
            message: None,
        };
        assert_eq!(
            serde_json::from_value::<DeviceFrame>(minimal.clone()).unwrap(),
            frame
        );
        assert_eq!(serde_json::to_value(&frame).unwrap(), minimal);

        let full = json!({
            "type": "update_progress",
            "request_id": "u",
            "stage": spelling,
            "progress_pct": 7,
            "message": "detail",
            "future_field": true,
        });
        let frame = DeviceFrame::UpdateProgress {
            request_id: "u".to_owned(),
            stage,
            progress_pct: Some(7),
            message: Some("detail".to_owned()),
        };
        assert_eq!(serde_json::from_value::<DeviceFrame>(full).unwrap(), frame);
    }
    // An unknown stage is refused, so a reader never misreports one.
    assert!(
        serde_json::from_value::<DeviceFrame>(
            json!({"type": "update_progress", "request_id": "u", "stage": "teleporting"})
        )
        .is_err()
    );
    // A missing request id or stage is refused: neither has a default.
    assert!(
        serde_json::from_value::<DeviceFrame>(
            json!({"type": "update_progress", "stage": "queued"})
        )
        .is_err()
    );
    assert!(
        serde_json::from_value::<DeviceFrame>(
            json!({"type": "update_progress", "request_id": "u"})
        )
        .is_err()
    );
}

#[test]
fn apply_update_install_when_ready_defaults_false_and_is_omitted_when_false() {
    let old_wire = json!({
        "type": "apply_update",
        "request_id": "update-1",
        "target_version": "2027.1.1",
        "manifest_path": "/api/computer/update/manifest",
    });
    let decoded = serde_json::from_value::<HostFrame>(old_wire.clone()).unwrap();
    let HostFrame::ApplyUpdate {
        install_when_ready, ..
    } = &decoded
    else {
        panic!("expected ApplyUpdate");
    };
    assert!(!install_when_ready, "an absent flag defaults to false");
    assert_eq!(
        serde_json::to_value(&decoded).unwrap(),
        old_wire,
        "false omits the key so an older daemon sees the same wire bytes"
    );

    let enabled = HostFrame::ApplyUpdate {
        request_id: "update-2".to_owned(),
        target_version: "2027.1.1".to_owned(),
        target_build_id: None,
        manifest_path: "/api/computer/update/manifest".to_owned(),
        expected_sha256: None,
        desktop_feed_ticket: None,
        install_when_ready: true,
    };
    let wire = serde_json::to_value(&enabled).unwrap();
    assert_eq!(wire["install_when_ready"], true);
    assert_eq!(serde_json::from_value::<HostFrame>(wire).unwrap(), enabled);
}

#[test]
fn hello_and_welcome_round_trip_negotiation_range_and_capabilities() {
    let hello = json!({
        "type": "hello",
        "version": CHANNEL_VERSION + 1,
        "min_version": super::MIN_SPACE_CHANNEL_VERSION,
        "computer": "computer-1",
        "workspace": "/home/me/.neha/workspace",
        "sandbox": false,
        "capabilities": [
            super::REMOTE_UPDATE_CAPABILITY,
            "future_capability",
        ],
    });
    let decoded: DeviceFrame = serde_json::from_value(hello).unwrap();
    let DeviceFrame::Hello {
        version,
        min_version,
        capabilities,
        ..
    } = &decoded
    else {
        panic!("expected Hello");
    };
    assert_eq!(*version, CHANNEL_VERSION + 1);
    assert_eq!(*min_version, Some(super::MIN_SPACE_CHANNEL_VERSION));
    assert_eq!(
        capabilities,
        &vec![
            super::REMOTE_UPDATE_CAPABILITY.to_owned(),
            "future_capability".to_owned(),
        ]
    );
    let reencoded = serde_json::to_value(&decoded).unwrap();
    assert_eq!(reencoded["min_version"], super::MIN_SPACE_CHANNEL_VERSION);
    assert_eq!(
        reencoded["capabilities"],
        json!([super::REMOTE_UPDATE_CAPABILITY, "future_capability"])
    );

    let welcome = HostFrame::Welcome {
        mode: Some(ChannelMode::Full),
        space_version: Some("2026.12.1".to_owned()),
        space_build_id: None,
        space_channel_version: Some(CHANNEL_VERSION),
        min_channel_version: Some(super::MIN_CHANNEL_VERSION),
        negotiated_channel_version: Some(CHANNEL_VERSION),
        capabilities: super::ChannelCapabilities::space_advertised(),
    };
    let encoded = serde_json::to_value(&welcome).unwrap();
    assert_eq!(encoded["negotiated_channel_version"], CHANNEL_VERSION);
    assert_eq!(
        serde_json::from_value::<HostFrame>(encoded).unwrap(),
        welcome
    );
}
