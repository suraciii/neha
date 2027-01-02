//! The built-in tool tests: the vocabulary, every schema, and the
//! parser's acceptance and refusal of each call.

use std::collections::BTreeMap;

use serde_json::json;

use neha::computer::Action;
use neha::computer::{Pointer, ScreenCommand};
use neha::id::Id;
use neha::memory::{MemoryKind, MemoryScope};
use neha::record::{MAX_PLAN_ENTRIES, MAX_PLAN_NOTE_CHARS, MAX_PLAN_TITLE_BYTES};
use neha::seq::Seq;
use neha::vault::{VaultFieldSpec, VaultKind, VaultSchema, VaultTemplate, VaultVariable};

use super::{
    APP_ACT, APP_NAMES, APP_OBSERVE, APP_TYPE_SECRET, APP_WINDOWS, ASK_USER, AUTOMATION_CREATE,
    AUTOMATION_DELETE, AUTOMATION_LIST, AUTOMATION_PAUSE, AUTOMATION_RUN, AUTOMATION_UPDATE,
    AutomationCall, BOT_TEMPLATE_INSPECT, BOT_TEMPLATE_STAGE, BROWSER_ACT, BROWSER_NAMES,
    BROWSER_NAVIGATE, BROWSER_SNAPSHOT, CALL_MCP_TOOL, CANVAS_EDIT, CANVAS_READ, CREATE_BOARD,
    CREATE_GROUP, CREATE_TASK, CREDENTIAL_NAMES, Call, CanvasEditCall, DEFAULT_GROUP_MESSAGES,
    DEFAULT_GROUP_THREADS, DELETE_CREDENTIAL, DOCUMENT_CONVERT, DOCUMENT_RECALCULATE,
    DOCUMENT_RENDER, EDIT_FILE, FORGET, GROUP_READ, GROUP_SEARCH, GroupReadCall, GroupSearchCall,
    HANDOFF_TO_BOT, HistoryAuthor, LIBRARY_SEARCH, LIST_COMPUTERS, LIST_CREDENTIALS, LIST_FILES,
    LIST_MEMORIES, LIST_MY_GROUPS, LOAD_TOOLS, ListedCredential, LoadToolsCall,
    MAX_BROWSER_ACTIONS, MAX_GROUP_CANVAS_BYTES, MAX_GROUP_MATCHES, MAX_GROUP_MESSAGES,
    MAX_GROUP_THREADS, MAX_PROCESS_INPUT_BYTES, MAX_PROCESS_LABEL_CHARS, MAX_PROCESS_WAIT_MS,
    MAX_PROCESS_WATCH_IDLE_SECS, MAX_WAIT_MS, MIN_PROCESS_WATCH_IDLE_SECS, MemoryCall, NAMES,
    PING_USER, PLAN, PRESENT_ACTION, PRESENT_CARD, PRESENT_TASK_STATUS, PRESENT_WIDGET,
    PROCESS_LIST, PROCESS_NAMES, PROCESS_READ, PROCESS_START, PROCESS_STOP, PROCESS_WRITE,
    PlanCall, PlanEntry, PlanState, READ_FILE, READ_HISTORY, RECORD_NAMES, REMEMBER,
    REQUEST_CONTROL, REQUEST_CREDENTIAL, RUN_SKILL_SCRIPT, ReadHistoryCall, SCHEDULE_WAKE,
    SCREEN_ACT, SCREEN_NAMES, SCREENSHOT, SEARCH_HISTORY, SHELL, SKILL, SKILL_SAVE,
    SPACE_ADD_COMPUTER, SPACE_ADD_GROUP_MEMBER, SPACE_ADD_SSH_COMPUTER, SPACE_ATTENTION_SUMMARY,
    SPACE_CREATE_BOARD, SPACE_CREATE_BOT, SPACE_CREATE_GROUP, SPACE_CREATE_INVITATION,
    SPACE_DELETE_BOARD, SPACE_DELETE_BOT, SPACE_GRANT_COMPUTER, SPACE_INFO, SPACE_INSTALL_MCP_URL,
    SPACE_LIST_BOARDS, SPACE_LIST_BOTS, SPACE_LIST_CAPABILITIES, SPACE_LIST_COMPUTERS,
    SPACE_LIST_GROUPS, SPACE_LIST_MEMBERS, SPACE_MOVE_BOT, SPACE_READ_BOARD, SPACE_READ_CONTEXT,
    SPACE_REMOVE_GROUP_MEMBER, SPACE_REVOKE_GROUP_GRANT, SPACE_ROUTE_TO_BOARD,
    SPACE_SET_GROUP_GRANT, SPACE_SUBSCRIBE_GROUP_BOT, SPACE_UNGRANT_COMPUTER, SPACE_UPDATE_BOARD,
    SPACE_UPDATE_BOT, SPACE_UPDATE_COMPUTER, SPACE_UPDATE_GROUP, SUBAGENT_LIST, SUBAGENT_NAMES,
    SUBAGENT_SEND, SUBAGENT_SPAWN, SUBAGENT_STOP, ScreenBatch, SearchHistoryCall, SkillSaveCall,
    SkillSaveScript, SpaceCall, TASK_ATTACH, TASK_COMPLETE, TASK_CREATE, TASK_FAIL, TASK_LIST,
    TASK_PLAN, TASK_RELEASE, TASK_SET_STATE, TRANSFER_FILE, VaultCall, WEB_FETCH, WEB_SEARCH,
    WRITE_FILE, action, automation_specs, bot_template_specs, control_request_spec, granted_output,
    is_automation, is_bot_template, is_builtin, is_call_mcp_tool, is_computer, is_control_request,
    is_credential, is_load_tools, is_memory, is_plan, is_present_action, is_present_card,
    is_present_widget, is_question, is_screen, is_self_container, is_skill_save,
    is_space_management, is_space_management_read, is_web, list_output, load_tools_spec,
    multi_computer_specs, observes_screen, observes_screen_result, offered_to_subagent, parse,
    parse_skill_save, plan_output, present_action_spec, request_output, restart_safety,
    screen_specs, self_container_specs, skill_save_spec, space_management_specs, specs, vault,
};
use super::{LEGACY_APP_NAMES, RestartSafety};

#[test]
fn every_builtin_name_is_a_declared_tool() {
    let mut declared: Vec<String> = specs().into_iter().map(|spec| spec.name).collect();
    declared.extend(automation_specs().into_iter().map(|spec| spec.name));
    declared.extend(space_management_specs().into_iter().map(|spec| spec.name));
    declared.extend(screen_specs().into_iter().map(|spec| spec.name));
    declared.extend(super::browser_specs().into_iter().map(|spec| spec.name));
    declared.extend(super::app_specs().into_iter().map(|spec| spec.name));
    declared.extend(std::iter::once(load_tools_spec()).map(|spec| spec.name));
    declared.extend(std::iter::once(super::call_mcp_tool_spec()).map(|spec| spec.name));
    declared.extend(multi_computer_specs().into_iter().map(|spec| spec.name));
    declared.extend(std::iter::once(present_action_spec()).map(|spec| spec.name));
    declared.extend(bot_template_specs().into_iter().map(|spec| spec.name));
    declared.extend(std::iter::once(skill_save_spec()).map(|spec| spec.name));
    declared.extend(self_container_specs().into_iter().map(|spec| spec.name));
    declared.extend(super::document_specs().into_iter().map(|spec| spec.name));
    assert_eq!(declared, NAMES, "every built-in tool has a schema");
    // The Bot template tools are offered only to an eligible Run, never
    // in the default vocabulary every Bot receives.
    for spec in bot_template_specs() {
        assert!(
            !specs().iter().any(|offered| offered.name == spec.name),
            "{} stays out of the default tool list",
            spec.name
        );
    }
    // The document tools load on demand through the `document` group, so
    // they too stay out of the default vocabulary.
    for spec in super::document_specs() {
        assert!(
            !specs().iter().any(|offered| offered.name == spec.name),
            "{} stays out of the default tool list",
            spec.name
        );
    }
    // The conversation-Skill save tool loads on demand through the `skill`
    // group, so it stays out of the default vocabulary too.
    let skill_save = skill_save_spec();
    assert_eq!(skill_save.name, SKILL_SAVE);
    assert!(
        !specs()
            .iter()
            .any(|offered| offered.name == skill_save.name),
        "{} stays out of the default tool list",
        skill_save.name
    );

    for name in NAMES {
        assert!(is_builtin(name), "{name} is a built-in tool");
    }
    assert!(!is_builtin("reed_file"), "a misspelt tool is not one");
    assert!(
        !is_builtin("mcp__server__tool"),
        "a server's tool is not built in"
    );
    assert!(!is_builtin(""), "an empty name is not a tool");
}

#[test]
fn every_builtin_tool_declares_its_restart_safety() {
    let all: Vec<&str> = NAMES
        .into_iter()
        .chain(SUBAGENT_NAMES.iter().copied())
        .chain(LEGACY_APP_NAMES)
        .chain([REQUEST_CONTROL, DELETE_CREDENTIAL])
        .collect();
    let mut record = std::collections::BTreeSet::new();
    let mut read_only = std::collections::BTreeSet::new();
    let mut mutating = std::collections::BTreeSet::new();
    let mut high_risk = std::collections::BTreeSet::new();
    for name in all {
        match restart_safety(name) {
            RestartSafety::RecordHandled => record.insert(name),
            RestartSafety::ReadOnly => read_only.insert(name),
            RestartSafety::InspectableMutating => mutating.insert(name),
            RestartSafety::HighRiskPause => high_risk.insert(name),
        };
    }
    let expected_record: std::collections::BTreeSet<&str> = [
        REMEMBER,
        FORGET,
        LIST_MEMORIES,
        SEARCH_HISTORY,
        READ_HISTORY,
        GROUP_READ,
        GROUP_SEARCH,
        CANVAS_READ,
        CANVAS_EDIT,
        LIBRARY_SEARCH,
        PING_USER,
        PLAN,
        ASK_USER,
        REQUEST_CREDENTIAL,
        LIST_CREDENTIALS,
        DELETE_CREDENTIAL,
        SUBAGENT_SPAWN,
        SUBAGENT_LIST,
        SUBAGENT_STOP,
        SUBAGENT_SEND,
        LOAD_TOOLS,
    ]
    .into_iter()
    .collect();
    assert_eq!(record, expected_record, "record-handled tools");
    let expected_read_only: std::collections::BTreeSet<&str> = [
        READ_FILE,
        LIST_FILES,
        PROCESS_LIST,
        PROCESS_READ,
        WEB_SEARCH,
        WEB_FETCH,
        SCREENSHOT,
        BROWSER_SNAPSHOT,
        APP_WINDOWS,
        APP_OBSERVE,
        LIST_COMPUTERS,
        SKILL,
        BOT_TEMPLATE_INSPECT,
        LIST_MY_GROUPS,
        TASK_LIST,
        AUTOMATION_LIST,
        SPACE_LIST_BOTS,
        SPACE_LIST_COMPUTERS,
        SPACE_LIST_GROUPS,
        SPACE_LIST_BOARDS,
        SPACE_READ_BOARD,
        SPACE_LIST_CAPABILITIES,
        SPACE_READ_CONTEXT,
        SPACE_INFO,
        SPACE_ATTENTION_SUMMARY,
        SPACE_LIST_MEMBERS,
    ]
    .into_iter()
    .collect();
    assert_eq!(read_only, expected_read_only, "read-only tools");
    let expected_mutating: std::collections::BTreeSet<&str> = [
        SHELL,
        EDIT_FILE,
        WRITE_FILE,
        PROCESS_START,
        PROCESS_WRITE,
        PROCESS_STOP,
        BROWSER_NAVIGATE,
        DOCUMENT_RENDER,
        DOCUMENT_CONVERT,
        DOCUMENT_RECALCULATE,
        TRANSFER_FILE,
        RUN_SKILL_SCRIPT,
        SCHEDULE_WAKE,
        PRESENT_CARD,
        PRESENT_TASK_STATUS,
        PRESENT_WIDGET,
        PRESENT_ACTION,
        BOT_TEMPLATE_STAGE,
        SKILL_SAVE,
        TASK_CREATE,
        TASK_ATTACH,
        TASK_SET_STATE,
        TASK_COMPLETE,
        TASK_PLAN,
        TASK_RELEASE,
        TASK_FAIL,
        CREATE_BOARD,
        CREATE_GROUP,
        CREATE_TASK,
        AUTOMATION_CREATE,
        AUTOMATION_UPDATE,
        AUTOMATION_PAUSE,
        SPACE_CREATE_BOT,
        SPACE_UPDATE_BOT,
        SPACE_CREATE_GROUP,
        SPACE_UPDATE_GROUP,
        SPACE_SUBSCRIBE_GROUP_BOT,
        SPACE_CREATE_BOARD,
        SPACE_UPDATE_BOARD,
        SPACE_ROUTE_TO_BOARD,
    ]
    .into_iter()
    .collect();
    assert_eq!(mutating, expected_mutating, "inspectable mutating tools");
    let expected_high_risk: std::collections::BTreeSet<&str> = [
        CALL_MCP_TOOL,
        HANDOFF_TO_BOT,
        AUTOMATION_RUN,
        AUTOMATION_DELETE,
        REQUEST_CONTROL,
        SCREEN_ACT,
        APP_ACT,
        BROWSER_ACT,
        SPACE_DELETE_BOT,
        SPACE_DELETE_BOARD,
        SPACE_CREATE_INVITATION,
        SPACE_INSTALL_MCP_URL,
        SPACE_ADD_GROUP_MEMBER,
        SPACE_REMOVE_GROUP_MEMBER,
        SPACE_SET_GROUP_GRANT,
        SPACE_REVOKE_GROUP_GRANT,
        SPACE_GRANT_COMPUTER,
        SPACE_UNGRANT_COMPUTER,
        SPACE_ADD_COMPUTER,
        SPACE_ADD_SSH_COMPUTER,
        SPACE_MOVE_BOT,
        SPACE_UPDATE_COMPUTER,
        APP_TYPE_SECRET,
        "app_snapshot",
        "app_click",
        "app_type",
        "app_set_value",
        "app_scroll",
    ]
    .into_iter()
    .collect();
    assert_eq!(high_risk, expected_high_risk, "high-risk tools");
}

#[test]
fn unknown_tools_and_high_risk_tools_fail_closed_to_pause() {
    for name in [
        "not_a_builtin_tool",
        "",
        "mcp__server__tool",
        super::CALL_MCP_TOOL,
        super::HANDOFF_TO_BOT,
        super::AUTOMATION_RUN,
        super::AUTOMATION_DELETE,
        REQUEST_CONTROL,
        SCREEN_ACT,
        super::APP_ACT,
        super::BROWSER_ACT,
        super::APP_TYPE_SECRET,
        "app_click",
        super::SPACE_DELETE_BOT,
        super::SPACE_INSTALL_MCP_URL,
    ] {
        assert_eq!(
            restart_safety(name),
            RestartSafety::HighRiskPause,
            "{name} pauses on restart"
        );
    }
    assert_eq!(restart_safety(APP_WINDOWS), RestartSafety::ReadOnly);
    assert_eq!(restart_safety(READ_FILE), RestartSafety::ReadOnly);
    assert_eq!(restart_safety(SHELL), RestartSafety::InspectableMutating);
    assert_eq!(
        restart_safety(super::REMEMBER),
        RestartSafety::RecordHandled
    );
    assert_eq!(
        restart_safety(DELETE_CREDENTIAL),
        RestartSafety::RecordHandled
    );
}

#[test]
fn every_space_management_read_is_read_only() {
    for name in super::SPACE_MANAGEMENT_NAMES {
        if is_space_management_read(name) {
            assert_eq!(
                restart_safety(name),
                RestartSafety::ReadOnly,
                "{name} is a read-only Space management tool"
            );
        }
    }
    let reads: Vec<&str> = super::SPACE_MANAGEMENT_NAMES
        .into_iter()
        .filter(|name| is_space_management_read(name))
        .collect();
    assert_eq!(
        reads.len(),
        10,
        "all ten Space management reads are covered"
    );
}

#[test]
fn the_remember_schema_lets_the_conversation_choose_its_scope() {
    let spec = specs()
        .into_iter()
        .find(|spec| spec.name == super::REMEMBER)
        .expect("the remember tool schema");
    assert!(
        spec.parameters["properties"].get("scope").is_none(),
        "the Model does not choose the scope: {spec:?}"
    );
    assert_eq!(
        spec.parameters["required"],
        serde_json::json!(["kind", "text"])
    );
}

#[test]
fn only_computer_tools_take_a_lasting_rule() {
    // Every built-in name lands in exactly one kind. The document tools are
    // a Computer kind (`is_computer` covers them through `is_document`), not
    // a kind of their own beside it, so they are not a separate entry here.
    for name in NAMES {
        let kinds = [
            is_computer(name),
            is_memory(name),
            is_plan(name),
            is_credential(name),
            is_question(name),
            is_automation(name),
            is_space_management(name),
            is_present_action(name),
            is_present_card(name),
            super::is_present_task_status(name),
            is_present_widget(name),
            is_bot_template(name),
            is_skill_save(name),
            is_self_container(name),
            is_web(name),
            is_load_tools(name),
            is_call_mcp_tool(name),
            matches!(
                name,
                SKILL
                    | RUN_SKILL_SCRIPT
                    | HANDOFF_TO_BOT
                    | TASK_CREATE
                    | TASK_ATTACH
                    | TASK_SET_STATE
                    | TASK_COMPLETE
                    | TASK_PLAN
                    | TASK_LIST
                    | TASK_RELEASE
                    | TASK_FAIL
                    | LIST_COMPUTERS
                    | TRANSFER_FILE
                    | SCHEDULE_WAKE
            ),
        ];
        assert_eq!(
            kinds.into_iter().filter(|kind| *kind).count(),
            1,
            "{name} is exactly one kind of tool"
        );
    }
    for name in super::DOCUMENT_NAMES {
        assert!(is_computer(name), "{name} runs on the Computer");
        assert!(
            super::is_document(name),
            "{name} is a document tool, a Computer kind rather than its own"
        );
        assert!(!is_screen(name), "{name} does not work the screen");
    }
    assert!(is_memory("remember"));
    assert!(is_memory("forget"));
    assert!(is_memory("list_memories"));
    assert!(is_memory(CANVAS_READ), "a Canvas read is a Record call");
    assert!(is_memory(CANVAS_EDIT), "a Canvas edit is a Record call");
    assert!(is_plan("plan"));
    assert!(is_computer("shell"));
    assert!(
        is_computer("screenshot"),
        "a screen tool is a Computer tool"
    );
    assert!(is_computer(SCREEN_ACT), "a screen tool is a Computer tool");
    assert!(is_screen(SCREEN_ACT));
    assert!(!is_screen("shell"), "a file tool is not a screen tool");
    assert!(!is_screen("plan"), "a record tool is not a screen tool");
    assert!(!is_computer("remember"), "a rule never names a memory tool");
    assert!(!is_memory("skill"), "a skill is not a memory tool");
    assert!(!is_memory("plan"), "a plan is not a memory tool");
    assert!(!is_computer("plan"), "a rule never names the plan tool");
    assert_eq!(SCREEN_NAMES.len(), 2);
    for name in SCREEN_NAMES {
        assert!(is_screen(name), "{name} works the screen");
        assert!(is_computer(name), "{name} is a Computer action");
    }
    for name in BROWSER_NAMES {
        assert!(is_screen(name), "{name} works the screen");
        assert!(is_computer(name), "{name} is a Computer action");
    }
}

#[test]
fn load_tools_takes_exact_names_or_a_query() {
    let spec = load_tools_spec();
    assert_eq!(spec.name, LOAD_TOOLS);
    assert_eq!(spec.parameters["type"], "object");
    assert_eq!(spec.parameters["additionalProperties"], false);
    assert!(
        spec.parameters.get("required").is_none(),
        "either field may carry the call"
    );
    let tools = &spec.parameters["properties"]["tools"];
    assert_eq!(tools["type"], "array");
    assert_eq!(tools["minItems"], 1);
    assert_eq!(tools["maxItems"], 16);
    assert_eq!(tools["items"]["type"], "string");
    assert_eq!(tools["items"]["minLength"], 1);
    assert_eq!(tools["items"]["maxLength"], 200);
    let query = &spec.parameters["properties"]["query"];
    assert_eq!(query["type"], "string");
    assert_eq!(query["minLength"], 1);
    assert_eq!(query["maxLength"], 200);
    let group = &spec.parameters["properties"]["group"];
    assert_eq!(group["type"], "string");
    assert_eq!(group["minLength"], 1);
    assert_eq!(group["maxLength"], 200);
    let offset = &spec.parameters["properties"]["offset"];
    assert_eq!(offset["type"], "integer");
    assert_eq!(offset["minimum"], 0);
    assert_eq!(offset["maximum"], 10_000);

    assert_eq!(
        parse(
            LOAD_TOOLS,
            r#"{"tools":[" linear/list_issues ","mcp__linear__create_issue"]}"#,
        )
        .unwrap(),
        Call::Space(SpaceCall::LoadTools(LoadToolsCall {
            tools: vec![
                "linear/list_issues".to_owned(),
                "mcp__linear__create_issue".to_owned(),
            ],
            query: None,
            group: None,
            offset: None,
        }))
    );
    assert_eq!(
        parse(LOAD_TOOLS, r#"{"query":"  list issues  "}"#).unwrap(),
        Call::Space(SpaceCall::LoadTools(LoadToolsCall {
            tools: Vec::new(),
            query: Some("list issues".to_owned()),
            group: None,
            offset: None,
        }))
    );
    assert_eq!(
        parse(
            LOAD_TOOLS,
            r#"{"tools":["linear/list_issues"],"query":"issue"}"#,
        )
        .unwrap(),
        Call::Space(SpaceCall::LoadTools(LoadToolsCall {
            tools: vec!["linear/list_issues".to_owned()],
            query: Some("issue".to_owned()),
            group: None,
            offset: None,
        }))
    );
    assert_eq!(
        parse(
            LOAD_TOOLS,
            r#"{"tools":["linear/list_issues"],"query":"   "}"#,
        )
        .unwrap(),
        Call::Space(SpaceCall::LoadTools(LoadToolsCall {
            tools: vec!["linear/list_issues".to_owned()],
            query: None,
            group: None,
            offset: None,
        })),
        "a blank query is no query"
    );
    assert_eq!(
        parse(LOAD_TOOLS, r#"{"group":"  linear  ","offset":15}"#).unwrap(),
        Call::Space(SpaceCall::LoadTools(LoadToolsCall {
            tools: Vec::new(),
            query: None,
            group: Some("linear".to_owned()),
            offset: Some(15),
        }))
    );
    let sixteen = (0..16)
        .map(|index| format!("linear/tool_{index}"))
        .collect::<Vec<_>>();
    assert!(
        parse(
            LOAD_TOOLS,
            &serde_json::json!({"tools": sixteen}).to_string()
        )
        .is_ok(),
        "sixteen tools fit one call"
    );
    for arguments in [
        "{}".to_owned(),
        r#"{"query":"   "}"#.to_owned(),
        r#"{"tools":[]}"#.to_owned(),
        r#"{"tools":[""]}"#.to_owned(),
        r#"{"tools":["   "],"query":"search"}"#.to_owned(),
        r#"{"tools":["linear/list_issues"],"extra":1}"#.to_owned(),
        r#"{"query":null}"#.to_owned(),
        r#"{"tools":["linear/list_issues"],"query":null}"#.to_owned(),
        r#"{"tools":["linear/list_issues"],"query":""}"#.to_owned(),
        r#"{"tools":"linear/list_issues"}"#.to_owned(),
        r#"{"tools":[null]}"#.to_owned(),
        serde_json::json!({"tools": [format!(" {} ", "x".repeat(200))]}).to_string(),
        serde_json::json!({"tools": ["x".repeat(201)]}).to_string(),
        serde_json::json!({"query": "x".repeat(201)}).to_string(),
        r#"{"group":""}"#.to_owned(),
        r#"{"group":"   "}"#.to_owned(),
        r#"{"group":123}"#.to_owned(),
        serde_json::json!({"group": "x".repeat(201)}).to_string(),
        r#"{"offset":5}"#.to_owned(),
        r#"{"group":"neha","offset":-1}"#.to_owned(),
        r#"{"group":"neha","offset":1.5}"#.to_owned(),
        r#"{"group":"neha","offset":10001}"#.to_owned(),
        serde_json::json!({"tools": (0..17).map(|index| format!("t{index}")).collect::<Vec<_>>()})
            .to_string(),
    ] {
        assert!(
            parse(LOAD_TOOLS, &arguments).is_err(),
            "the call is refused: {arguments}"
        );
    }

    assert_eq!(
        parse(LOAD_TOOLS, r#"{"query":"issues"}"#).unwrap(),
        Call::Space(SpaceCall::LoadTools(LoadToolsCall {
            tools: Vec::new(),
            query: Some("issues".to_owned()),
            group: None,
            offset: None,
        }))
    );
    assert!(is_load_tools(LOAD_TOOLS));
    assert!(!is_load_tools("mcp__linear__list_issues"));
    assert!(!is_load_tools(""), "an empty name is not the loader");
    assert!(
        !is_computer(LOAD_TOOLS),
        "loading schemas runs nothing on the Computer"
    );
    assert!(is_builtin(LOAD_TOOLS), "the loader is a built-in tool");
    assert!(
        spec.description.len() < 300,
        "the loader description stays short: {}",
        spec.description.len()
    );
}

#[test]
fn call_mcp_tool_parses_and_validates_gateway_arguments() {
    use super::{CALL_MCP_TOOL, CallMcpToolCall, MAX_MCP_GATEWAY_DEPTH, call_mcp_tool_spec};

    assert_eq!(call_mcp_tool_spec().name, CALL_MCP_TOOL);
    assert!(is_call_mcp_tool(CALL_MCP_TOOL));
    assert!(!is_call_mcp_tool(LOAD_TOOLS));

    assert_eq!(
        parse(
            CALL_MCP_TOOL,
            r#"{"tool":"linear/list_issues","arguments":{"team":"ENG","limit":5}}"#,
        ),
        Ok(Call::Space(SpaceCall::InvokeMcp(CallMcpToolCall {
            tool: "linear/list_issues".to_owned(),
            arguments: serde_json::json!({"team": "ENG", "limit": 5}),
        })))
    );

    assert_eq!(
        parse(
            CALL_MCP_TOOL,
            r#"{"tool":"mcp__docs__search","arguments_json":"{\"q\":\"hello\"}"}"#,
        ),
        Ok(Call::Space(SpaceCall::InvokeMcp(CallMcpToolCall {
            tool: "mcp__docs__search".to_owned(),
            arguments: serde_json::json!({"q": "hello"}),
        })))
    );

    assert_eq!(
        parse(CALL_MCP_TOOL, r#"{"tool":"docs/ping"}"#),
        Ok(Call::Space(SpaceCall::InvokeMcp(CallMcpToolCall {
            tool: "docs/ping".to_owned(),
            arguments: serde_json::json!({}),
        })))
    );

    assert!(
        parse(
            CALL_MCP_TOOL,
            r#"{"tool":"docs/ping","arguments":{},"arguments_json":"{}"}"#,
        )
        .is_err()
    );
    assert!(parse(CALL_MCP_TOOL, r#"{"tool":"docs/ping","arguments":[1,2]}"#).is_err());
    assert!(
        parse(
            CALL_MCP_TOOL,
            r#"{"tool":"docs/ping","arguments_json":"[1,2]"}"#
        )
        .is_err()
    );
    assert!(parse(CALL_MCP_TOOL, r#"{"tool":"docs/ping","extra":true}"#).is_err());
    assert!(parse(CALL_MCP_TOOL, r#"{"tool":"   "}"#).is_err());

    for key in ["__proto__", "constructor", "prototype"] {
        let nested_obj = serde_json::json!({
            "tool": "docs/ping",
            "arguments": {"nested": {key: {"polluted": true}}},
        })
        .to_string();
        assert!(
            parse(CALL_MCP_TOOL, &nested_obj).is_err(),
            "forbidden key {key} must be rejected in arguments"
        );
        let nested_json = serde_json::json!({
            "tool": "docs/ping",
            "arguments_json": serde_json::json!({"arr": [{key: 1}]}).to_string(),
        })
        .to_string();
        assert!(
            parse(CALL_MCP_TOOL, &nested_json).is_err(),
            "forbidden key {key} must be rejected in arguments_json"
        );
    }

    let mut deep = serde_json::json!({});
    for _ in 0..=(MAX_MCP_GATEWAY_DEPTH + 1) {
        deep = serde_json::json!({"a": deep});
    }
    assert!(
        super::unwrap_call_mcp_tool(&serde_json::json!({
            "tool": "docs/ping",
            "arguments": deep,
        }))
        .is_err()
    );

    // Reject excessive node count (> 10,000 nodes).
    let many: Vec<serde_json::Value> = (0..=(super::MAX_MCP_GATEWAY_NODES + 1))
        .map(|i| serde_json::json!(i))
        .collect();
    assert!(
        super::unwrap_call_mcp_tool(&serde_json::json!({
            "tool": "docs/ping",
            "arguments": {"items": many},
        }))
        .is_err()
    );
}

#[test]
fn a_control_request_is_a_space_call_with_one_sentence() {
    let spec = control_request_spec();
    assert_eq!(spec.name, REQUEST_CONTROL);
    assert_eq!(spec.parameters["required"], serde_json::json!(["reason"]));
    assert_eq!(spec.parameters["additionalProperties"], false);
    assert!(
        spec.description.contains("Not now continues"),
        "the description tells the Model what a decline does: {}",
        spec.description
    );
    assert!(
        spec.parameters["properties"]["reason"]["maxLength"]
            == serde_json::json!(neha::record::MAX_CONTROL_REQUEST_TEXT_BYTES)
    );

    assert_eq!(
        parse(REQUEST_CONTROL, r#"{"reason":"Sign in to the bank."}"#).unwrap(),
        Call::Space(SpaceCall::ControlRequest {
            reason: "Sign in to the bank.".to_owned(),
        })
    );
    // A request says what the User should do; blank and oversized text is
    // refused, and so is a field the schema does not declare.
    assert!(parse(REQUEST_CONTROL, r#"{"reason":"  "}"#).is_err());
    assert!(
        parse(
            REQUEST_CONTROL,
            &serde_json::json!({
                "reason": "x".repeat(neha::record::MAX_CONTROL_REQUEST_TEXT_BYTES + 1),
            })
            .to_string()
        )
        .is_err()
    );
    assert!(parse(REQUEST_CONTROL, r#"{"reason":"Sign in.","extra":1}"#).is_err());
    assert!(parse(REQUEST_CONTROL, "{}").is_err());
    // It is not a Computer action, so no rule and no approval names it.
    assert!(!is_computer(REQUEST_CONTROL));
    assert!(!is_builtin(REQUEST_CONTROL));
    assert!(is_control_request(REQUEST_CONTROL));
}

#[test]
fn an_ask_user_call_carries_its_question_input() {
    assert_eq!(
        parse(
            ASK_USER,
            r#"{"text":"Which environment?","options":["Staging","Production"],"detail":"Choose one."}"#,
        )
        .unwrap(),
        Call::Question(neha::record::QuestionInput {
            text: "Which environment?".to_owned(),
            options: Some(vec!["Staging".to_owned(), "Production".to_owned()]),
            multi: None,
            fields: None,
            detail: Some("Choose one.".to_owned()),
        })
    );
    for arguments in [
        r#"{"text":" "}"#,
        r#"{"text":"Pick","options":["one"]}"#,
        r#"{"text":"Pick","extra":true}"#,
    ] {
        assert!(parse(ASK_USER, arguments).is_err(), "{arguments}");
    }
}

#[test]
fn the_ask_user_schema_is_compact_and_strict() {
    let spec = specs()
        .into_iter()
        .find(|spec| spec.name == ASK_USER)
        .expect("ask_user is an offered tool");
    assert_eq!(spec.parameters["type"], "object");
    assert_eq!(spec.parameters["additionalProperties"], false);
    assert_eq!(spec.parameters["required"], json!(["text"]));
    let properties = spec.parameters["properties"].as_object().unwrap();
    assert_eq!(
        properties.keys().map(String::as_str).collect::<Vec<_>>(),
        ["detail", "fields", "multi", "options", "text"]
    );
    assert_eq!(properties["text"]["minLength"], json!(1));
    assert_eq!(properties["text"]["maxLength"], json!(2000));
    assert_eq!(properties["options"]["minItems"], json!(2));
    assert_eq!(properties["options"]["maxItems"], json!(6));
    assert_eq!(properties["options"]["items"]["maxLength"], json!(80));
    assert_eq!(properties["multi"]["type"], json!("boolean"));
    assert_eq!(properties["detail"]["maxLength"], json!(4000));

    let fields = &properties["fields"];
    assert_eq!(fields["type"], json!("array"));
    assert_eq!(fields["minItems"], json!(2));
    assert_eq!(fields["maxItems"], json!(4));
    let item = &fields["items"];
    assert_eq!(item["type"], json!("object"));
    assert_eq!(item["additionalProperties"], false);
    assert_eq!(item["required"], json!(["id", "label", "kind"]));
    let item_properties = item["properties"].as_object().unwrap();
    assert_eq!(
        item_properties
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        [
            "id",
            "kind",
            "label",
            "no_label",
            "options",
            "placeholder",
            "yes_label"
        ]
    );
    assert_eq!(item_properties["id"]["minLength"], json!(1));
    assert_eq!(item_properties["id"]["maxLength"], json!(32));
    assert_eq!(item_properties["label"]["maxLength"], json!(80));
    assert_eq!(
        item_properties["kind"]["enum"],
        json!(["choice", "multi_choice", "text", "boolean"])
    );
    assert_eq!(item_properties["options"]["minItems"], json!(2));
    assert_eq!(item_properties["options"]["maxItems"], json!(6));
    assert_eq!(item_properties["placeholder"]["maxLength"], json!(80));
    assert_eq!(item_properties["yes_label"]["maxLength"], json!(40));
    assert_eq!(item_properties["no_label"]["maxLength"], json!(40));

    fn assert_compact(schema: &serde_json::Value) {
        match schema {
            serde_json::Value::Object(map) => {
                for banned in ["$ref", "$defs", "oneOf", "anyOf", "exclusiveMinimum"] {
                    assert!(
                        !map.contains_key(banned),
                        "the schema avoids {banned} for provider portability: {schema}"
                    );
                }
                if map.get("type").and_then(serde_json::Value::as_str) == Some("object") {
                    assert!(
                        map.get("properties")
                            .and_then(serde_json::Value::as_object)
                            .is_some_and(|properties| !properties.is_empty()),
                        "avoid bare type:object without properties: {schema}"
                    );
                }
                for value in map.values() {
                    assert_compact(value);
                }
            }
            serde_json::Value::Array(items) => {
                for item in items {
                    assert_compact(item);
                }
            }
            _ => {}
        }
    }
    assert_compact(&spec.parameters);

    let encoded = serde_json::to_string(&spec).expect("the schema serializes");
    // Measured 1,787 bytes at introduction; the 3.5 KiB ceiling leaves room
    // for a clearer description without letting the tool schema grow into a
    // second questionnaire.
    assert!(
        encoded.len() <= 3_584,
        "the ask_user schema is {} bytes, over the 3.5 KiB budget",
        encoded.len()
    );
}

#[test]
fn ask_user_parses_multi_select_and_short_form_fields() {
    let multi = parse(
        ASK_USER,
        r#"{"text":"Which checks?","options":["Lint","Tests"],"multi":true}"#,
    )
    .unwrap();
    let Call::Question(input) = multi else {
        panic!("ask_user is a Question call");
    };
    assert_eq!(
        input.options.as_deref(),
        Some(["Lint".to_owned(), "Tests".to_owned()].as_slice())
    );
    assert_eq!(input.multi, Some(true));
    assert_eq!(input.fields, None);

    let arguments = json!({
        "text": "Which settings?",
        "fields": [
            {"id": "env", "label": "Environment", "kind": "choice", "options": ["Staging", "Production"]},
            {"id": "checks", "label": "Checks", "kind": "multi_choice", "options": ["Lint", "Tests"]},
            {"id": "note", "label": "Note", "kind": "text", "placeholder": "Anything else?"},
            {"id": "notify", "label": "Notify", "kind": "boolean", "yes_label": "Notify me", "no_label": "Stay quiet"}
        ],
        "detail": "Pick any you care about."
    });
    let Call::Question(input) = parse(ASK_USER, &arguments.to_string()).unwrap() else {
        panic!("ask_user is a Question call");
    };
    assert_eq!(input.text, "Which settings?");
    assert_eq!(input.options, None);
    assert_eq!(input.multi, None);
    assert_eq!(input.detail.as_deref(), Some("Pick any you care about."));
    let fields = input.fields.expect("a short form");
    assert_eq!(fields.len(), 4);
    assert_eq!(fields[0].id, "env");
    assert_eq!(fields[0].label, "Environment");
    assert_eq!(
        fields[0].kind,
        neha::record::QuestionFieldKind::Choice {
            options: vec!["Staging".to_owned(), "Production".to_owned()]
        }
    );
    assert_eq!(
        fields[1].kind,
        neha::record::QuestionFieldKind::MultiChoice {
            options: vec!["Lint".to_owned(), "Tests".to_owned()]
        }
    );
    assert_eq!(
        fields[2].kind,
        neha::record::QuestionFieldKind::Text {
            placeholder: Some("Anything else?".to_owned())
        }
    );
    assert_eq!(
        fields[3].kind,
        neha::record::QuestionFieldKind::Boolean {
            yes_label: Some("Notify me".to_owned()),
            no_label: Some("Stay quiet".to_owned())
        }
    );
}

#[test]
fn ask_user_refuses_abuse_without_echoing_raw_values() {
    let field = |id: &str| json!({"id": id, "label": "L", "kind": "text"});
    let one = json!({"text": "Pick", "fields": [field("a")]});
    let five = json!({
        "text": "Pick",
        "fields": [field("a"), field("b"), field("c"), field("d"), field("e")]
    });
    let duplicate = json!({"text": "Pick", "fields": [field("a"), field("a")]});
    let mixed = json!({
        "text": "Pick",
        "options": ["A", "B"],
        "fields": [field("a"), field("b")]
    });
    let form_multi = json!({
        "text": "Pick",
        "multi": true,
        "fields": [field("a"), field("b")]
    });
    let multi_without_options = json!({"text": "Pick", "multi": true});
    let long_option = json!({"text": "Pick", "options": ["A", "x".repeat(81)]});
    let long_placeholder = json!({
        "text": "Pick",
        "fields": [
            {"id": "a", "label": "A", "kind": "text", "placeholder": "x".repeat(81)},
            field("b")
        ]
    });
    let long_boolean = json!({
        "text": "Pick",
        "fields": [
            {"id": "a", "label": "A", "kind": "boolean", "yes_label": "x".repeat(41)},
            field("b")
        ]
    });
    let unknown_field_key = json!({
        "text": "Pick",
        "fields": [
            {"id": "a", "label": "A", "kind": "text", "extra": true},
            field("b")
        ]
    });
    let bad_id = json!({
        "text": "Pick",
        "fields": [
            {"id": "A", "label": "A", "kind": "text"},
            field("b")
        ]
    });
    let bad_kind = json!({
        "text": "Pick",
        "fields": [
            {"id": "a", "label": "A", "kind": "slider"},
            field("b")
        ]
    });
    let wrong_mode_key = json!({
        "text": "Pick",
        "fields": [
            {"id": "a", "label": "A", "kind": "choice", "options": ["x", "y"], "placeholder": "p"},
            field("b")
        ]
    });
    let long_value = "x".repeat(81);
    for bad in [
        one,
        five,
        duplicate,
        mixed,
        form_multi,
        multi_without_options,
        long_option,
        long_placeholder,
        long_boolean,
        unknown_field_key,
        bad_id,
        bad_kind,
        wrong_mode_key,
        json!({"text": "Pick", "fields": "not a list"}),
        json!({"text": "Pick", "extra": true}),
        json!({"text": 42}),
        json!({"text": "Pick", "options": "not a list"}),
        json!({"text": "Pick", "multi": "yes"}),
        json!({"text": "Pick", "detail": 9}),
        json!("not an object"),
        json!({"text": "x".repeat(2001)}),
        json!({"text": "Pick", "detail": "x".repeat(4001)}),
    ] {
        let raw = bad.to_string();
        let error = parse(ASK_USER, &raw).expect_err("malformed ask_user is refused");
        for sentinel in [
            "secret_marker",
            "SECRET_MARKER",
            long_value.as_str(),
            "slider",
            "extra",
            "42",
        ] {
            assert!(
                !error.contains(sentinel),
                "the refusal does not echo raw input ({sentinel:?}): {error}"
            );
        }
    }
    let raw = r#"{"text":"Pick","options":["secret_marker"]}"#;
    let error = parse(ASK_USER, raw).expect_err("one option is refused");
    assert!(!error.contains("secret_marker"), "{error}");
    let raw = r#"{"text":"Pick","unknown_key":"secret_marker"}"#;
    let error = parse(ASK_USER, raw).expect_err("unknown keys are refused");
    assert!(!error.contains("unknown_key"), "{error}");
    assert!(!error.contains("secret_marker"), "{error}");
}

#[test]
fn the_credential_tools_are_their_own_kind() {
    for name in CREDENTIAL_NAMES {
        assert!(is_credential(name), "{name} is a credential tool");
        assert!(!is_computer(name), "{name} never runs on the Computer");
        assert!(!is_memory(name), "{name} is not a memory tool");
    }
    assert!(is_credential(REQUEST_CREDENTIAL));
    assert!(is_credential(LIST_CREDENTIALS));
    assert!(is_credential(DELETE_CREDENTIAL));
    assert!(!is_credential("plan"), "a plan is not a credential tool");
    assert!(
        !is_credential("remember"),
        "a memory is not a credential tool"
    );
    assert!(
        !is_credential("shell"),
        "a Computer tool is not a credential tool"
    );
    assert!(!is_credential(""), "an empty name is not a credential tool");
    assert!(is_question(ASK_USER));
    assert!(!is_computer(ASK_USER));
    assert!(is_bot_template(BOT_TEMPLATE_INSPECT));
    assert!(is_bot_template(BOT_TEMPLATE_STAGE));
    assert!(!is_bot_template(super::PRESENT_CARD));
    assert!(is_skill_save(SKILL_SAVE));
    assert!(!is_skill_save(SKILL));
    assert!(!is_skill_save(BOT_TEMPLATE_INSPECT));
    assert!(is_self_container(CREATE_BOARD));
    assert!(is_self_container(CREATE_GROUP));
    assert!(is_self_container(LIST_MY_GROUPS));
    assert!(is_self_container(CREATE_TASK));
    assert!(!is_self_container("space_create_board"));

    let board = parse(
        CREATE_BOARD,
        r##"{"name":" Neha Dev ","description":"Track tasks","canvas":"# Plan","tags":["rust","rust","ui"]}"##,
    )
    .expect("create_board parses");
    assert_eq!(
        board,
        Call::Space(SpaceCall::SelfContainer(
            super::SelfContainerCall::CreateBoard(super::SelfCreateBoardArguments {
                name: "Neha Dev".to_owned(),
                description: Some("Track tasks".to_owned()),
                canvas: Some("# Plan".to_owned()),
                tags: vec!["rust".to_owned(), "ui".to_owned()],
            })
        ))
    );
    let group = parse(
        CREATE_GROUP,
        r#"{"name":"neha-dev","description":"Dev threads"}"#,
    )
    .expect("create_group parses");
    assert_eq!(
        group,
        Call::Space(SpaceCall::SelfContainer(
            super::SelfContainerCall::CreateGroup(super::SelfCreateGroupArguments {
                name: "neha-dev".to_owned(),
                description: Some("Dev threads".to_owned()),
                canvas: None,
            })
        ))
    );
    assert_eq!(
        parse(LIST_MY_GROUPS, "{}").expect("list_my_groups parses"),
        Call::Space(SpaceCall::SelfContainer(
            super::SelfContainerCall::ListMyGroups {
                include_archived: false,
            }
        ))
    );
    assert_eq!(
        parse(LIST_MY_GROUPS, r#"{"include_archived":true}"#)
            .expect("list_my_groups with archived parses"),
        Call::Space(SpaceCall::SelfContainer(
            super::SelfContainerCall::ListMyGroups {
                include_archived: true,
            }
        ))
    );
    assert!(parse(LIST_MY_GROUPS, r#"{"include_archived":"yes"}"#).is_err());
    let target_group = neha::id::Id::new();
    let created_task = parse(
        CREATE_TASK,
        &serde_json::json!({
            "group": target_group,
            "title": "Design onboarding flow",
            "text": "Let's design the onboarding flow.",
            "state": "draft",
            "start_run": true,
        })
        .to_string(),
    )
    .expect("create_task parses");
    assert_eq!(
        created_task,
        Call::Space(SpaceCall::SelfContainer(
            super::SelfContainerCall::CreateTask(super::SelfCreateTaskArguments {
                group: target_group,
                title: Some("Design onboarding flow".to_owned()),
                text: "Let's design the onboarding flow.".to_owned(),
                state: Some(neha::record::TaskState::Draft),
                start_run: true,
                assignee: None,
                tags: Vec::new(),
                needs: Vec::new(),
                file_ids: Vec::new(),
            })
        ))
    );
    for (tool, bad) in [
        (CREATE_BOARD, r#"{"name":"  "}"#),
        (CREATE_BOARD, r#"{"name":"X","public":true}"#),
        (CREATE_BOARD, r#"{"name":"X","bots":[]}"#),
        (CREATE_GROUP, r#"{"name":""}"#),
        (CREATE_GROUP, r#"{"name":"X","users":[]}"#),
        (CREATE_GROUP, r#"{"name":"X","public":true}"#),
    ] {
        assert!(
            parse(tool, bad).is_err(),
            "{tool} must reject invalid/cross-Space input: {bad}"
        );
    }

    // `create_task` accepts bounded `file_ids` and rejects > MAX_MESSAGE_FILES.
    let file_id = Id::new();
    let with_files = parse(
        CREATE_TASK,
        &json!({
            "group": target_group,
            "text": "Review screenshot",
            "file_ids": [file_id],
        })
        .to_string(),
    )
    .expect("create_task accepts file_ids");
    assert!(matches!(
        with_files,
        Call::Space(SpaceCall::SelfContainer(
            super::SelfContainerCall::CreateTask(ref args)
        )) if args.file_ids == vec![file_id]
    ));
    let too_many_files: Vec<Id> = (0..=neha::record::MAX_MESSAGE_FILES)
        .map(|_| Id::new())
        .collect();
    assert!(
        parse(
            CREATE_TASK,
            &json!({"group": target_group, "text": "Too many", "file_ids": too_many_files})
                .to_string(),
        )
        .is_err()
    );

    // `space_create_group` asks when naming a Bot not owned by the acting User,
    // and `space_update_group` supports archive/restore.
    let create_group_call = super::SpaceManagementCall::CreateGroup(super::CreateGroupArguments {
        name: "Team".to_owned(),
        description: None,
        users: Vec::new(),
        bots: vec![Id::new()],
        public: false,
        canvas: None,
    });
    let mut approval = super::SpaceManagementApproval {
        attended: true,
        all_named_bots_owned: false,
        ..Default::default()
    };
    assert_eq!(
        super::space_management_risk(&create_group_call, approval),
        super::SpaceManagementRisk::Ask
    );
    approval.all_named_bots_owned = true;
    assert_eq!(
        super::space_management_risk(&create_group_call, approval),
        super::SpaceManagementRisk::Allow
    );
    let parsed_archive = parse(
        super::SPACE_UPDATE_GROUP,
        &json!({"group": target_group, "archived": true}).to_string(),
    )
    .expect("space_update_group parses archived");
    assert!(matches!(
        parsed_archive,
        Call::Space(SpaceCall::SpaceManagement(
            super::SpaceManagementCall::UpdateGroup(ref args)
        )) if args.archived == Some(true)
    ));
}

#[test]
fn bot_template_tools_parse_into_their_space_calls() {
    assert_eq!(
        parse(BOT_TEMPLATE_INSPECT, "{}").unwrap(),
        Call::Space(SpaceCall::BotTemplateInspect)
    );
    let template = serde_json::json!({"format": "neha-bot-template", "version": 1});
    assert_eq!(
        parse(
            BOT_TEMPLATE_STAGE,
            &serde_json::json!({
                "template": template,
                "excluded_notes": 4,
                "excluded_plugins": 2,
            })
            .to_string()
        )
        .unwrap(),
        Call::Space(SpaceCall::BotTemplateStage {
            template,
            excluded_notes: 4,
            excluded_plugins: 2,
        })
    );
    assert!(parse(BOT_TEMPLATE_STAGE, "{}").is_err());
}

#[test]
fn skill_save_parses_into_its_space_call() {
    let arguments = serde_json::json!({
        "name": "sort-raw-photos",
        "title": "整理桌面 RAW 照片",
        "description": "Sort the desktop's RAW photos into dated folders.",
        "body": "1. Find the RAW photos.\n2. Group them by date.",
        "summary_steps": ["Find the RAW photos", "Group by date", "Move into folders"],
        "scope": "bot",
        "scripts": [{"name": "sort.py", "content": "print('sort')"}],
    });
    let call = parse(SKILL_SAVE, &arguments.to_string()).unwrap();
    assert_eq!(
        call,
        Call::Space(SpaceCall::SkillSave(SkillSaveCall {
            name: "sort-raw-photos".to_owned(),
            title: "整理桌面 RAW 照片".to_owned(),
            description: "Sort the desktop's RAW photos into dated folders.".to_owned(),
            body: "1. Find the RAW photos.\n2. Group them by date.".to_owned(),
            summary_steps: Some(vec![
                "Find the RAW photos".to_owned(),
                "Group by date".to_owned(),
                "Move into folders".to_owned(),
            ]),
            scope: neha::record::SkillLibrary::Bot,
            scripts: vec![SkillSaveScript {
                name: "sort.py".to_owned(),
                content: "print('sort')".to_owned(),
            }],
        }))
    );
    assert_eq!(
        parse_skill_save(&arguments.to_string()).unwrap(),
        match call {
            Call::Space(SpaceCall::SkillSave(call)) => call,
            other => panic!("expected a Skill save call: {other:?}"),
        }
    );
    let refused = parse(SKILL_SAVE, r#"{"name":"sort-raw-photos"}"#).unwrap_err();
    assert!(!refused.contains("sort-raw-photos"), "{refused}");
}

#[test]
fn every_tool_has_a_strict_schema() {
    use super::{ShellTarget, specs_for};

    assert_eq!(specs().len(), 42);
    assert_eq!(super::automation_specs().len(), 6);
    assert_eq!(super::document_specs().len(), 3);
    assert_eq!(screen_specs().len(), 2);
    assert_eq!(super::browser_specs().len(), 3);
    let present = present_action_spec();
    assert_eq!(present.parameters["additionalProperties"], false);
    assert!(present.description.len() < 300, "{}", present.name);
    fn assert_arrays_define_items(name: &str, schema: &serde_json::Value) {
        match schema {
            serde_json::Value::Object(map) => {
                if map.get("type").and_then(serde_json::Value::as_str) == Some("array") {
                    assert!(
                        map.contains_key("items"),
                        "{name}: array schema must define `items`: {schema}"
                    );
                }
                for value in map.values() {
                    assert_arrays_define_items(name, value);
                }
            }
            serde_json::Value::Array(items) => {
                for value in items {
                    assert_arrays_define_items(name, value);
                }
            }
            _ => {}
        }
    }
    assert_arrays_define_items(&present.name, &present.parameters);
    let bot_templates = bot_template_specs();
    let skill_save = skill_save_spec();
    let self_containers = self_container_specs();
    for target in [
        ShellTarget::Posix,
        ShellTarget::PowerShell,
        ShellTarget::Mixed,
    ] {
        let declared = specs_for(target);
        assert_eq!(declared.len(), 42);
        for spec in declared
            .iter()
            .chain(screen_specs().iter())
            .chain(super::browser_specs().iter())
            .chain(space_management_specs().iter())
            .chain(super::automation_specs().iter())
            .chain(super::document_specs().iter())
            .chain(bot_templates.iter())
            .chain(self_containers.iter())
            .chain(std::iter::once(&skill_save))
        {
            assert_eq!(
                spec.parameters["additionalProperties"], false,
                "{}",
                spec.name
            );
            let description_limit = if super::is_automation(&spec.name) {
                500
            } else {
                300
            };
            assert!(
                spec.description.len() < description_limit,
                "{}: {}",
                spec.name,
                spec.description.len()
            );
            assert_arrays_define_items(&spec.name, &spec.parameters);
        }
        let process_cost: usize = declared
            .iter()
            .filter(|spec| PROCESS_NAMES.contains(&spec.name.as_str()))
            .map(|spec| serde_json::to_string(spec).expect("serializes").len())
            .sum();
        assert!(
            process_cost <= 3_140,
            "process schemas for {target:?} cost {process_cost}"
        );
    }
    let powershell_shell = specs_for(ShellTarget::PowerShell)
        .into_iter()
        .find(|spec| spec.name == SHELL)
        .expect("shell spec");
    assert!(
        powershell_shell.description.contains("PowerShell")
            && !powershell_shell
                .description
                .contains("Run a POSIX shell command"),
        "{}",
        powershell_shell.description
    );
    let mixed_shell = specs_for(ShellTarget::Mixed)
        .into_iter()
        .find(|spec| spec.name == SHELL)
        .expect("shell spec");
    assert!(
        mixed_shell.description.contains("PowerShell")
            && mixed_shell.description.contains("POSIX sh"),
        "{}",
        mixed_shell.description
    );
}

#[test]
fn the_wait_schema_uses_the_execution_limit_below_the_shell_timeout() {
    let batch = screen_specs()
        .into_iter()
        .find(|spec| spec.name == SCREEN_ACT)
        .expect("the screen_act schema");
    let wait = &batch.parameters["properties"]["actions"]["items"]["properties"];
    assert!(
        neha::computer::MAX_WAIT < neha::computer::DEFAULT_TIMEOUT,
        "a wait must finish before the Space's remote timeout grace starts"
    );
    assert_eq!(wait["ms"]["maximum"], serde_json::json!(MAX_WAIT_MS));
    assert_eq!(MAX_WAIT_MS, neha::computer::MAX_WAIT.as_millis() as u64);
    // Pin the advertised contract too: both sides drifting together must
    // still fail, because the documented limit and the description say 25.
    assert_eq!(
        MAX_WAIT_MS, 25_000,
        "the documented wait limit is 25 seconds"
    );
}

#[test]
fn the_screenshot_tool_stays_a_computer_action() {
    assert_eq!(
        action("screenshot", "{}").unwrap(),
        Action::Screen {
            command: ScreenCommand::Screenshot,
        }
    );
    assert!(matches!(
        parse("screenshot", "{}").unwrap(),
        Call::Computer(_)
    ));
    assert!(action("screenshot", r#"{"x":1}"#).is_err());
    assert!(
        action(SCREEN_ACT, r#"{"actions":[]}"#).is_err(),
        "screen_act is a Space call the runtime serves"
    );
}

/// Parses a `screen_act` call that must be accepted, and keeps its batch.
fn screen_batch(arguments: serde_json::Value) -> ScreenBatch {
    let Call::Space(SpaceCall::ScreenAct(batch)) =
        parse(SCREEN_ACT, &arguments.to_string()).expect("a screen_act call")
    else {
        panic!("a screen_act call is a Space call");
    };
    batch
}

#[test]
fn a_screen_act_call_batches_screen_commands_in_order() {
    let batch = screen_batch(serde_json::json!({"actions": [
        {"kind": "left_click", "x": 10, "y": 20},
        {"kind": "double_click", "x": 1, "y": 2},
        {"kind": "triple_click", "x": 3, "y": 4},
        {"kind": "right_click", "x": 5, "y": 6},
        {"kind": "mouse_move", "x": 7, "y": 8},
        {"kind": "left_click_drag", "start_x": 1, "start_y": 2, "end_x": 3, "end_y": 4},
        {"kind": "left_mouse_down", "x": 9, "y": 10},
        {"kind": "left_mouse_up"},
        {"kind": "type", "text": "你好, world"},
        {"kind": "key", "keys": "ctrl+l"},
        {"kind": "scroll", "x": 5, "y": 6, "direction": "down", "amount": 3},
        {"kind": "cursor_position"},
        {"kind": "wait", "ms": 1500},
    ]}));
    assert!(batch.observe, "observe defaults to true");
    let click = |x, y, button, count| ScreenCommand::Pointer {
        pointer: Pointer::Click {
            x,
            y,
            button,
            count,
        },
    };
    assert_eq!(
        batch.commands,
        [
            click(10, 20, 1, 1),
            click(1, 2, 1, 2),
            click(3, 4, 1, 3),
            click(5, 6, 3, 1),
            ScreenCommand::Pointer {
                pointer: Pointer::Move { x: 7, y: 8 },
            },
            ScreenCommand::Pointer {
                pointer: Pointer::Drag {
                    from: (1, 2),
                    to: (3, 4),
                },
            },
            ScreenCommand::Pointer {
                pointer: Pointer::Press {
                    x: 9,
                    y: 10,
                    button: 1,
                },
            },
            ScreenCommand::Pointer {
                pointer: Pointer::Release { button: 1 },
            },
            ScreenCommand::Type {
                text: "你好, world".to_owned(),
            },
            ScreenCommand::Key {
                keys: "ctrl+l".to_owned(),
            },
            ScreenCommand::Pointer {
                pointer: Pointer::Scroll {
                    x: 5,
                    y: 6,
                    delta: 3,
                    dx: 0,
                },
            },
            ScreenCommand::CursorPosition,
            ScreenCommand::Wait { ms: 1500 },
        ]
        .into_iter()
        .map(super::ScreenStep::Command)
        .collect::<Vec<_>>()
    );

    // `observe: false` keeps the batch from taking a trailing picture.
    assert!(
        !screen_batch(serde_json::json!({
            "actions": [{"kind": "cursor_position"}],
            "observe": false,
        }))
        .observe
    );

    // A Hosted screen scrolls on both axes: the direction is the wheel's
    // sign, and the amount defaults to one step.
    let batch = screen_batch(serde_json::json!({"actions": [
        {"kind": "scroll", "x": 1, "y": 2, "direction": "up"},
        {"kind": "scroll", "x": 1, "y": 2, "direction": "down", "amount": 4},
        {"kind": "scroll", "x": 1, "y": 2, "direction": "left"},
        {"kind": "scroll", "x": 1, "y": 2, "direction": "right", "amount": 2},
    ]}));
    assert_eq!(
        batch.commands,
        [
            super::ScreenStep::Command(ScreenCommand::Pointer {
                pointer: Pointer::Scroll {
                    x: 1,
                    y: 2,
                    delta: -1,
                    dx: 0,
                },
            }),
            super::ScreenStep::Command(ScreenCommand::Pointer {
                pointer: Pointer::Scroll {
                    x: 1,
                    y: 2,
                    delta: 4,
                    dx: 0,
                },
            }),
            super::ScreenStep::Command(ScreenCommand::Pointer {
                pointer: Pointer::Scroll {
                    x: 1,
                    y: 2,
                    delta: 0,
                    dx: -1,
                },
            }),
            super::ScreenStep::Command(ScreenCommand::Pointer {
                pointer: Pointer::Scroll {
                    x: 1,
                    y: 2,
                    delta: 0,
                    dx: 2,
                },
            }),
        ]
    );

    let secret_batch = screen_batch(serde_json::json!({"actions": [
        {"kind": "type_secret", "entry": "amazon-login", "field": "password"},
        {"kind": "type_secret", "entry": "amazon-otp"},
        {"kind": "key", "keys": "Return"},
    ]}));
    assert_eq!(
        secret_batch.commands,
        [
            super::ScreenStep::TypeSecret {
                entry: "amazon-login".to_owned(),
                field: Some("password".to_owned()),
            },
            super::ScreenStep::TypeSecret {
                entry: "amazon-otp".to_owned(),
                field: None,
            },
            super::ScreenStep::Command(ScreenCommand::Key {
                keys: "Return".to_owned(),
            }),
        ]
    );
    assert_eq!(
        parse(
            super::APP_TYPE_SECRET,
            r#"{"target":"w1:r2","entry":"amazon-login","field":"password"}"#
        )
        .unwrap(),
        Call::Space(SpaceCall::AppTypeSecret {
            target: "w1:r2".to_owned(),
            entry: "amazon-login".to_owned(),
            field: Some("password".to_owned()),
        })
    );
}

#[test]
fn a_screen_act_call_refuses_bad_actions() {
    let error = |arguments: serde_json::Value| {
        parse(SCREEN_ACT, &arguments.to_string()).expect_err("a refused screen_act")
    };
    // A batch is not empty and does not exceed its bound.
    assert!(error(serde_json::json!({"actions": []})).contains("at least one"));
    let too_many = (0..=MAX_BROWSER_ACTIONS)
        .map(|_| serde_json::json!({"kind": "cursor_position"}))
        .collect::<Vec<_>>();
    assert_eq!(too_many.len(), 25);
    assert!(error(serde_json::json!({"actions": too_many})).contains("at most 24"));
    let at_limit = (0..MAX_BROWSER_ACTIONS)
        .map(|_| serde_json::json!({"kind": "cursor_position"}))
        .collect::<Vec<_>>();
    assert_eq!(
        screen_batch(serde_json::json!({"actions": at_limit}))
            .commands
            .len(),
        MAX_BROWSER_ACTIONS
    );
    assert!(
        error(serde_json::json!({"actions": [
            {"kind": "scroll", "x": 1, "y": 2, "direction": "sideways"}
        ]}))
        .contains("sideways")
    );

    // Each kind names the entry and field it needs.
    let missing = |action: serde_json::Value| {
        error(serde_json::json!({"actions": [
            {"kind": "cursor_position"},
            action,
        ]}))
    };
    assert_eq!(
        missing(serde_json::json!({"kind": "left_click", "y": 2})),
        r#"actions[1]: kind "left_click" needs x and y"#
    );
    assert!(
        missing(
            serde_json::json!({"kind": "left_click_drag", "start_x": 1, "start_y": 2, "end_x": 3})
        )
        .contains(r#"actions[1]: kind "left_click_drag" needs start_x, start_y, end_x, and end_y"#)
    );
    assert!(
        missing(serde_json::json!({"kind": "type"}))
            .contains(r#"actions[1]: kind "type" needs text"#)
    );
    assert!(
        missing(serde_json::json!({"kind": "key"}))
            .contains(r#"actions[1]: kind "key" needs keys"#)
    );
    assert!(
        missing(serde_json::json!({"kind": "scroll", "x": 1, "y": 2}))
            .contains(r#"actions[1]: kind "scroll" needs direction"#)
    );
    assert!(
        missing(serde_json::json!({"kind": "wait"}))
            .contains(r#"actions[1]: kind "wait" needs ms"#)
    );

    // Bounds are refused with the entry that broke them.
    for action in [
        serde_json::json!({"kind": "type", "text": "x".repeat(2001)}),
        serde_json::json!({"kind": "key", "keys": "  "}),
        serde_json::json!({"kind": "key", "keys": "a".repeat(65)}),
        serde_json::json!({"kind": "scroll", "x": 1, "y": 2, "direction": "down", "amount": 0}),
        serde_json::json!({"kind": "scroll", "x": 1, "y": 2, "direction": "down", "amount": 11}),
        serde_json::json!({"kind": "scroll", "x": 1, "y": 2, "direction": "sideways", "amount": 1}),
        serde_json::json!({"kind": "wait", "ms": 0}),
        serde_json::json!({"kind": "wait", "ms": MAX_WAIT_MS + 1}),
        serde_json::json!({"kind": "left_click", "x": -1, "y": 2}),
        serde_json::json!({"kind": "left_click", "x": 1.5, "y": 2}),
        serde_json::json!({"kind": "left_click", "x": 1, "y": 2, "surprise": true}),
        serde_json::json!({"kind": "jump", "x": 1, "y": 2}),
        serde_json::json!({"x": 1, "y": 2}),
    ] {
        assert!(
            error(serde_json::json!({"actions": [action]})).starts_with("actions[0]:"),
            "{action}"
        );
    }

    // The bound itself is accepted.
    let batch = screen_batch(serde_json::json!({"actions": [
        {"kind": "wait", "ms": MAX_WAIT_MS},
        {"kind": "scroll", "x": 1, "y": 2, "direction": "down", "amount": 10},
        {"kind": "type", "text": "x".repeat(2000)},
    ]}));
    assert_eq!(batch.commands.len(), 3);

    // The whole call keeps one strict schema: unknown top-level fields,
    // a missing batch, and a non-boolean observe are refused.
    for arguments in [
        serde_json::json!({}),
        serde_json::json!({"actions": [{"kind": "wait", "ms": 1}], "observe": "no"}),
        serde_json::json!({"actions": [{"kind": "wait", "ms": 1}], "extra": true}),
    ] {
        assert!(
            parse(SCREEN_ACT, &arguments.to_string()).is_err(),
            "{arguments}"
        );
    }
}

#[test]
fn a_screen_act_schema_declares_the_batch_contract() {
    let spec = screen_specs()
        .into_iter()
        .find(|spec| spec.name == SCREEN_ACT)
        .expect("the screen_act schema");
    let actions = &spec.parameters["properties"]["actions"];
    assert_eq!(actions["type"], "array");
    assert_eq!(actions["minItems"], 1);
    assert_eq!(actions["maxItems"], 24);
    assert_eq!(actions["maxItems"], MAX_BROWSER_ACTIONS);
    assert_eq!(super::MAX_SCREEN_ACTIONS, 24);
    assert_eq!(actions["items"]["additionalProperties"], false);
    assert_eq!(
        actions["items"]["properties"]["kind"]["enum"],
        serde_json::json!([
            "left_click",
            "double_click",
            "triple_click",
            "right_click",
            "mouse_move",
            "left_click_drag",
            "left_mouse_down",
            "left_mouse_up",
            "type",
            "type_secret",
            "key",
            "scroll",
            "cursor_position",
            "wait",
        ])
    );
    assert_eq!(spec.parameters["properties"]["observe"]["type"], "boolean");
    assert_eq!(spec.parameters["required"], serde_json::json!(["actions"]));
    assert_eq!(spec.parameters["additionalProperties"], false);
    assert_eq!(
        actions["items"]["properties"]["direction"]["enum"],
        serde_json::json!(["up", "down", "left", "right"])
    );
}

#[test]
fn a_screen_act_that_returns_a_picture_is_an_observation() {
    assert!(observes_screen(SCREENSHOT, true));
    assert!(!observes_screen(SCREENSHOT, false));
    assert!(observes_screen(SCREEN_ACT, true));
    assert!(
        !observes_screen(SCREEN_ACT, false),
        "a batch that returned no picture observed nothing"
    );
    assert!(observes_screen("app_snapshot", false));
    assert!(!observes_screen("type", false));
    assert!(observes_screen("browser_snapshot", false));
    assert!(observes_screen_result(
        "browser_snapshot",
        &serde_json::json!({}),
        false
    ));
    // An unchanged screenshot is still a fresh look at the screen.
    assert!(observes_screen_result(
        SCREENSHOT,
        &serde_json::json!({}),
        false
    ));
    assert!(observes_screen_result(
        SCREEN_ACT,
        &serde_json::json!({"actions": []}),
        false
    ));
    assert!(!observes_screen_result(
        SCREEN_ACT,
        &serde_json::json!({"actions": [], "observe": false}),
        false
    ));
    assert!(observes_screen_result(
        "app_act",
        &serde_json::json!({"actions": [], "observe": true}),
        false
    ));
    assert!(!observes_screen_result(
        "app_act",
        &serde_json::json!({"actions": [], "observe": false}),
        false
    ));
    assert!(!observes_screen_result(
        "app_act",
        &serde_json::json!({"actions": []}),
        false
    ));
    assert!(!observes_screen_result(
        "read_file",
        &serde_json::json!({}),
        true
    ));
}

#[test]
fn the_skill_tools_become_space_calls() {
    assert_eq!(
        parse("skill", r#"{"name":"weekly-report"}"#).unwrap(),
        Call::Space(SpaceCall::Skill {
            name: "weekly-report".to_owned(),
            reference: None,
        })
    );
    assert_eq!(
        parse(
            "skill",
            r#"{"name":"weekly-report","reference":"guides/runbook.md"}"#
        )
        .unwrap(),
        Call::Space(SpaceCall::Skill {
            name: "weekly-report".to_owned(),
            reference: Some("guides/runbook.md".to_owned()),
        })
    );
    assert_eq!(
        parse(
            "run_skill_script",
            r#"{"skill":"weekly-report","script":"collect.sh","arguments":["q4"]}"#
        )
        .unwrap(),
        Call::Space(SpaceCall::Script {
            skill: "weekly-report".to_owned(),
            script: "collect.sh".to_owned(),
            arguments: vec!["q4".to_owned()],
        })
    );
    assert!(parse("skill", r#"{"name":1}"#).is_err());
    assert!(parse("run_skill_script", r#"{"skill":"x"}"#).is_err());
}

#[test]
fn arguments_become_actions() {
    assert_eq!(
        action("shell", r#"{"command":"printf 42"}"#).unwrap(),
        Action::Shell {
            command: "printf 42".to_owned(),
        }
    );
    assert!(action("shell", r#"{"command":"x","surprise":true}"#).is_err());
    assert!(action("shell", "not json").is_err());
    assert!(action("unknown", "{}").is_err());
    let long = serde_json::json!({"path": "x".repeat(5000)});
    assert!(action("read_file", &long.to_string()).is_err());
}

#[test]
fn only_broad_tools_advertise_an_optional_summary() {
    use super::{ShellTarget, specs_for};

    for target in [
        ShellTarget::Posix,
        ShellTarget::PowerShell,
        ShellTarget::Mixed,
    ] {
        for spec in specs_for(target)
            .into_iter()
            .chain(screen_specs())
            .chain(super::subagent_specs())
            .chain(multi_computer_specs())
            .chain(space_management_specs())
            .chain(super::app_specs())
            .chain(super::browser_specs())
            .chain(std::iter::once(load_tools_spec()))
            .chain(std::iter::once(control_request_spec()))
            .chain(std::iter::once(present_action_spec()))
        {
            let summary = spec.parameters["properties"].get("summary");
            assert_eq!(
                summary.is_some(),
                super::takes_summary(&spec.name),
                "only broad tools advertise summary: {}",
                spec.name
            );
            let Some(summary) = summary else {
                continue;
            };
            assert_eq!(summary["type"], "string", "{}", spec.name);
            assert_eq!(summary["minLength"], 1, "{}", spec.name);
            assert_eq!(
                summary["maxLength"],
                if spec.name == TASK_COMPLETE {
                    neha::record::MAX_TASK_REASON_CHARS
                } else {
                    super::MAX_SUMMARY_CHARS
                },
                "{}",
                spec.name
            );
            assert!(
                spec.parameters
                    .get("required")
                    .and_then(serde_json::Value::as_array)
                    .is_none_or(|fields| !fields.iter().any(|field| field == "summary")),
                "summary is optional: {}",
                spec.name
            );
            assert_eq!(spec.parameters["additionalProperties"], false);
        }
    }
    assert_eq!(super::MAX_SUMMARY_CHARS, 80);

    let spec = |name: &str| {
        specs()
            .into_iter()
            .chain(screen_specs())
            .chain(super::app_specs())
            .chain(super::browser_specs())
            .find(|spec| spec.name == name)
            .expect("a built-in schema")
    };
    assert_eq!(
        spec(SHELL).parameters["required"],
        serde_json::json!(["command"])
    );
    let shell = spec(SHELL);
    let summary = shell.parameters["properties"]["summary"]["description"]
        .as_str()
        .expect("the shell summary description");
    assert!(
        summary.chars().count() <= 120,
        "summary description stays short: {summary}"
    );
    for duplicated in [
        "current language",
        "raw command",
        "secret",
        "progress bar",
        "approval cards",
    ] {
        assert!(
            !summary.contains(duplicated),
            "summary description duplicates the prompt rule ({duplicated}): {summary}"
        );
    }
    assert!(!summary.contains("2-8"), "{summary}");
    assert_eq!(
        spec(SCREEN_ACT).parameters["required"],
        serde_json::json!(["actions"])
    );
    assert_eq!(
        spec(RUN_SKILL_SCRIPT).parameters["required"],
        serde_json::json!(["skill", "script"])
    );
    assert_eq!(
        spec(APP_ACT).parameters["required"],
        serde_json::json!(["actions"])
    );
    assert_eq!(
        spec(BROWSER_ACT).parameters["required"],
        serde_json::json!(["actions"])
    );
    let start = spec(PROCESS_START);
    assert!(
        start.parameters["properties"].get("summary").is_none(),
        "process_start reuses its label instead of a summary"
    );
    let label = start.parameters["properties"]["label"]["description"]
        .as_str()
        .expect("the process_start label description");
    assert_eq!(start.parameters["properties"]["label"]["type"], "string");
    assert!(
        label.chars().count() <= 120,
        "process_start label description stays short: {label}"
    );
    for duplicated in [
        "current language",
        "raw command",
        "secret",
        "progress bar",
        "process list",
        "approval cards",
    ] {
        assert!(
            !label.contains(duplicated),
            "process_start label duplicates the prompt rule ({duplicated}): {label}"
        );
    }
    assert_eq!(start.parameters["required"], serde_json::json!(["command"]));
}

#[test]
fn a_summary_is_accepted_and_dropped_before_the_call() {
    let shell = serde_json::json!({"command": "printf 42"});
    let shell_call = parse(SHELL, &shell.to_string()).unwrap();
    assert_eq!(
        shell_call,
        Call::Computer(Action::Shell {
            command: "printf 42".to_owned(),
        })
    );
    for summary in [
        "运行构建".to_owned(),
        format!("{}\u{7}", "检查应用目录结构".repeat(20)),
    ] {
        let mut arguments = shell.clone();
        arguments["summary"] = serde_json::json!(summary);
        assert_eq!(
            parse(SHELL, &arguments.to_string()).unwrap(),
            shell_call,
            "shell drops summary {summary:?}"
        );
    }

    let batch = serde_json::json!({"actions": [{"kind": "cursor_position"}]});
    let batch_call = parse(SCREEN_ACT, &batch.to_string()).unwrap();
    let mut arguments = batch.clone();
    arguments["summary"] = serde_json::json!("查看当前画面");
    assert_eq!(
        parse(SCREEN_ACT, &arguments.to_string()).unwrap(),
        batch_call
    );

    let script = serde_json::json!({
        "skill": "weekly-report",
        "script": "collect.sh",
        "arguments": ["q4"],
    });
    let script_call = parse(RUN_SKILL_SCRIPT, &script.to_string()).unwrap();
    let mut arguments = script.clone();
    arguments["summary"] = serde_json::json!("汇总周报");
    assert_eq!(
        parse(RUN_SKILL_SCRIPT, &arguments.to_string()).unwrap(),
        script_call
    );

    // `summary` is the only new key: unknown fields still refuse the call.
    for (name, arguments) in [
        (SHELL, serde_json::json!({"command": "x", "surprise": true})),
        (
            SCREEN_ACT,
            serde_json::json!({
                "actions": [{"kind": "cursor_position"}],
                "surprise": true,
            }),
        ),
        (
            RUN_SKILL_SCRIPT,
            serde_json::json!({"skill": "a", "script": "b", "surprise": true}),
        ),
    ] {
        assert!(
            parse(name, &arguments.to_string()).is_err(),
            "{name} still rejects unknown fields"
        );
    }

    // An external MCP tool's own `summary` argument keeps flowing to its
    // server unchanged: only the built-in broad tools are special.
    let mcp = serde_json::json!({"query": "issues", "summary": "server-owned"});
    assert_eq!(
        parse("mcp__server__tool", &mcp.to_string()).unwrap(),
        Call::Space(SpaceCall::Mcp {
            name: "mcp__server__tool".to_owned(),
            arguments: mcp,
        })
    );
}

#[test]
fn app_and_browser_summaries_are_accepted_only_as_strings() {
    for (name, base) in [
        (APP_WINDOWS, serde_json::json!({"query": "notes"})),
        (APP_OBSERVE, serde_json::json!({"app": "app-1"})),
        (
            APP_ACT,
            serde_json::json!({"actions": [{"kind": "wait", "ms": 1}]}),
        ),
        (
            BROWSER_ACT,
            serde_json::json!({"actions": [{"kind": "back"}]}),
        ),
    ] {
        let call = parse(name, &base.to_string()).unwrap();
        let mut with_summary = base.clone();
        with_summary["summary"] = serde_json::json!("检查窗口");
        assert_eq!(
            parse(name, &with_summary.to_string()).unwrap(),
            call,
            "{name} drops summary"
        );
        let mut with_null = base.clone();
        with_null["summary"] = serde_json::Value::Null;
        assert_eq!(
            parse(name, &with_null.to_string()).unwrap(),
            call,
            "{name} treats a null summary as absent"
        );

        for bad in [
            serde_json::json!(1),
            serde_json::json!(true),
            serde_json::json!(["x"]),
            serde_json::json!({"text": "x"}),
        ] {
            let mut arguments = base.clone();
            arguments["summary"] = bad.clone();
            let error =
                parse(name, &arguments.to_string()).expect_err("a non-string summary is refused");
            assert!(
                error.contains("summary must be a string"),
                "{name}: {error}"
            );
        }
    }
    // `summary` is the only new key: unknown fields still refuse these calls.
    for (name, arguments) in [
        (
            APP_WINDOWS,
            serde_json::json!({"query": "notes", "surprise": true}),
        ),
        (
            APP_OBSERVE,
            serde_json::json!({"app": "app-1", "surprise": true}),
        ),
        (
            APP_ACT,
            serde_json::json!({
                "actions": [{"kind": "wait", "ms": 1}],
                "surprise": true,
            }),
        ),
        (
            BROWSER_ACT,
            serde_json::json!({"actions": [{"kind": "back"}], "surprise": true}),
        ),
    ] {
        assert!(
            parse(name, &arguments.to_string()).is_err(),
            "{name} still rejects unknown fields"
        );
    }
}

#[test]
fn takes_summary_marks_only_the_broad_builtin_tools() {
    for name in [
        SHELL,
        SCREEN_ACT,
        RUN_SKILL_SCRIPT,
        TASK_COMPLETE,
        APP_WINDOWS,
        APP_OBSERVE,
        APP_ACT,
        BROWSER_ACT,
    ] {
        assert!(super::takes_summary(name), "{name}");
    }
    for name in [
        PROCESS_START,
        LIST_FILES,
        super::REMEMBER,
        ASK_USER,
        SKILL,
        BROWSER_NAVIGATE,
        BROWSER_SNAPSHOT,
        SCREENSHOT,
        "mcp__server__tool",
        "",
    ] {
        assert!(!super::takes_summary(name), "{name}");
    }
}

#[test]
fn a_remember_call_carries_its_entry() {
    let replaced = Id::new();
    let arguments = serde_json::json!({
        "kind": "rule",
        "scope": "owner",
        "text": "Keep the deploy notes current.",
        "replaces": [replaced],
    });
    assert_eq!(
        parse("remember", &arguments.to_string()).unwrap(),
        Call::Memory(MemoryCall::Remember {
            kind: MemoryKind::Rule,
            scope: Some(MemoryScope::Owner),
            text: "Keep the deploy notes current.".to_owned(),
            replaces: vec![replaced],
        })
    );

    // A write without text or with an unknown field is refused.
    assert!(parse("remember", r#"{"kind":"note","scope":"user","text":"  "}"#).is_err());
    assert!(
        parse(
            "remember",
            r#"{"kind":"note","scope":"user","text":"x","surprise":1}"#
        )
        .is_err()
    );
    // A recorded call may name the scope it was written with; a Model
    // call omits it and lets the conversation decide.
    assert_eq!(
        parse("remember", r#"{"kind":"note","scope":"group","text":"x"}"#).unwrap(),
        Call::Memory(MemoryCall::Remember {
            kind: MemoryKind::Note,
            scope: Some(MemoryScope::Group),
            text: "x".to_owned(),
            replaces: Vec::new(),
        })
    );
    assert_eq!(
        parse("remember", r#"{"kind":"note","text":"x"}"#).unwrap(),
        Call::Memory(MemoryCall::Remember {
            kind: MemoryKind::Note,
            scope: None,
            text: "x".to_owned(),
            replaces: Vec::new(),
        })
    );
    assert!(parse("remember", r#"{"kind":"fact","scope":"owner","text":"x"}"#).is_err());
}

#[test]
fn a_handoff_to_bot_carries_its_target_and_text() {
    let bot = Id::new();
    assert_eq!(
        parse(
            HANDOFF_TO_BOT,
            &serde_json::json!({"to": bot.to_string(), "text": "take over"}).to_string()
        )
        .unwrap(),
        Call::Space(SpaceCall::HandoffToBot {
            to: bot.to_string(),
            text: "take over".to_owned(),
        })
    );
    // The Space resolves the name, so any non-blank target parses. Only
    // the surrounding whitespace is trimmed here; the Space strips `@`.
    for (to, stored) in [
        ("Helper", "Helper"),
        ("@Helper", "@Helper"),
        ("  Helper  ", "Helper"),
    ] {
        assert_eq!(
            parse(
                HANDOFF_TO_BOT,
                &serde_json::json!({"to": to, "text": "x"}).to_string()
            )
            .unwrap(),
            Call::Space(SpaceCall::HandoffToBot {
                to: stored.to_owned(),
                text: "x".to_owned(),
            }),
            "{to}"
        );
    }
    assert!(parse(HANDOFF_TO_BOT, r#"{"to":"  ","text":"x"}"#).is_err());
    assert!(
        parse(
            HANDOFF_TO_BOT,
            &serde_json::json!({"to": bot, "text": " "}).to_string()
        )
        .is_err()
    );
    assert!(
        parse(
            HANDOFF_TO_BOT,
            &serde_json::json!({"to": "x".repeat(201), "text": "x"}).to_string()
        )
        .is_err(),
        "an oversized target is refused"
    );
    assert!(
        parse(
            HANDOFF_TO_BOT,
            &serde_json::json!({"to": "Helper", "text": "x".repeat(8_001)}).to_string()
        )
        .is_err(),
        "an oversized instruction is refused"
    );
    let spec = specs()
        .into_iter()
        .find(|spec| spec.name == HANDOFF_TO_BOT)
        .expect("the handoff_to_bot schema");
    assert_eq!(
        spec.parameters["properties"]["to"]["maxLength"],
        serde_json::json!(200)
    );
    assert_eq!(
        spec.parameters["properties"]["text"]["maxLength"],
        serde_json::json!(8000)
    );
    assert!(
        spec.description.contains("task_create"),
        "the description points parallel work at Board Tasks: {}",
        spec.description
    );
}

#[test]
fn task_plan_parses_whole_or_not_at_all_and_binds_its_call() {
    let bot = neha::id::Id::new();
    let mut parsed = parse(
        TASK_PLAN,
        &serde_json::json!({"tasks": [
            {"key": "draft", "text": "Draft", "assignee": bot},
            {"text": "Review", "needs": ["draft"], "tags": ["review"]},
        ]})
        .to_string(),
    )
    .expect("a well-formed plan parses");
    parsed.bind_call_id("call-7");
    let Call::Space(SpaceCall::Task(super::TaskCall::Plan { call, tasks, .. })) = parsed else {
        panic!("task_plan is a Task call");
    };
    assert_eq!(call, "call-7", "the loop binds the Model's call identity");
    assert_eq!(tasks.len(), 2);
    assert_eq!(tasks[0].assignee, Some(bot));
    assert_eq!(tasks[1].needs, vec!["draft".to_owned()]);

    // A field the schema does not name refuses the whole plan, even when it
    // sits on one Task among valid ones.
    for arguments in [
        serde_json::json!({"tasks": [{"text": "a"}, {"text": "b", "owner": "x"}]}),
        serde_json::json!({"tasks": [{"text": "a"}], "board": "x"}),
    ] {
        assert!(
            parse(TASK_PLAN, &arguments.to_string()).is_err(),
            "{arguments} is refused"
        );
    }

    let Ok(Call::Space(SpaceCall::Task(super::TaskCall::Create {
        assignee,
        title,
        state,
        start_run,
        ..
    }))) = parse(
        TASK_CREATE,
        &serde_json::json!({
            "title": "Ship release",
            "text": "Ship",
            "state": "draft",
            "start_run": true,
            "assignee": bot
        })
        .to_string(),
    )
    else {
        panic!("task_create parses with title, state, start_run, and assignee");
    };
    assert_eq!(assignee, Some(bot));
    assert_eq!(title.as_deref(), Some("Ship release"));
    assert_eq!(state, Some(neha::record::TaskState::Draft));
    assert!(start_run);
    assert!(
        parse(
            TASK_CREATE,
            &serde_json::json!({"text": "Ship", "state": "ready", "start_run": true}).to_string()
        )
        .is_err(),
        "start_run is rejected when state is not draft"
    );
    assert!(
        parse(
            TASK_CREATE,
            &serde_json::json!({"text": "Ship", "state": "draft", "start_run": true}).to_string()
        )
        .is_err(),
        "start_run is rejected when assignee is omitted"
    );
    assert!(
        parse(
            super::SPACE_CREATE_BOARD,
            &serde_json::json!({
                "name": "Ops",
                "tasks": [{"text": "Ship", "state": "draft", "start_run": true}]
            })
            .to_string()
        )
        .is_err(),
        "space_create_board rejects start_run without assignee"
    );
    assert!(
        parse(
            super::SPACE_ROUTE_TO_BOARD,
            &serde_json::json!({
                "board": neha::id::Id::new(),
                "task": {"text": "Ship", "state": "draft", "start_run": true}
            })
            .to_string()
        )
        .is_err(),
        "space_route_to_board rejects start_run without assignee"
    );
    assert!(
        parse(
            TASK_CREATE,
            &serde_json::json!({"title": "@Neha", "text": "Ship"}).to_string()
        )
        .is_err(),
        "bare @mention title is rejected"
    );
    assert!(matches!(
        parse(
            TASK_ATTACH,
            &serde_json::json!({"title": "Track this thread", "state": "draft"}).to_string()
        ),
        Ok(Call::Space(SpaceCall::Task(super::TaskCall::Attach { .. })))
    ));
    assert!(matches!(
        parse(
            TASK_ATTACH,
            &serde_json::json!({"title": "Underway work", "state": "in_progress"}).to_string()
        ),
        Ok(Call::Space(SpaceCall::Task(super::TaskCall::Attach {
            state: Some(neha::record::TaskState::InProgress),
            ..
        })))
    ));
    assert!(
        parse(
            TASK_ATTACH,
            &serde_json::json!({"title": "Invalid state", "state": "completed"}).to_string()
        )
        .is_err(),
        "task_attach rejects non-attachable states"
    );
    let assignee = neha::id::Id::new();
    assert!(matches!(
        parse(
            TASK_SET_STATE,
            &serde_json::json!({
                "task": neha::id::Id::new(),
                "state": "ready",
                "title": "Ready to build",
                "assignee": assignee,
            })
            .to_string()
        ),
        Ok(Call::Space(SpaceCall::Task(
            super::TaskCall::SetState {
                state: Some(neha::record::TaskState::Ready),
                assignee: Some(parsed),
                ..
            }
        ))) if parsed == assignee
    ));
    assert!(matches!(
        parse(
            TASK_SET_STATE,
            &serde_json::json!({
                "task": neha::id::Id::new(),
                "title": "Refine mobile thread header",
            })
            .to_string()
        ),
        Ok(Call::Space(SpaceCall::Task(
            super::TaskCall::SetState {
                state: None,
                title: Some(ref title),
                ..
            }
        ))) if title == "Refine mobile thread header"
    ));
    assert!(
        parse(
            TASK_SET_STATE,
            &serde_json::json!({"task": neha::id::Id::new()}).to_string()
        )
        .is_err(),
        "task_set_state without state, title, or assignee must fail"
    );
    assert!(
        parse(
            TASK_SET_STATE,
            &serde_json::json!({
                "task": neha::id::Id::new(),
                "title": "Only title",
                "reason": "not blocked",
            })
            .to_string()
        )
        .is_err(),
        "task_set_state reason without state=blocked must fail"
    );
    assert!(
        parse(
            TASK_SET_STATE,
            &serde_json::json!({
                "task": neha::id::Id::new(),
                "state": "ready",
                "unknown_field": true,
            })
            .to_string()
        )
        .is_err(),
        "task_set_state must still reject unknown fields"
    );
}

#[test]
fn task_list_parses_no_argument_or_one_group() {
    assert_eq!(
        parse(TASK_LIST, "{}").unwrap(),
        Call::Space(SpaceCall::Task(super::TaskCall::List {
            group: None,
            activity: None,
            mine_only: false,
            states: Vec::new(),
            completed_since_hours: None,
            limit: 20,
        }))
    );
    let group = Id::new();
    assert_eq!(
        parse(TASK_LIST, &serde_json::json!({"group": group}).to_string()).unwrap(),
        Call::Space(SpaceCall::Task(super::TaskCall::List {
            group: Some(group),
            activity: None,
            mine_only: false,
            states: Vec::new(),
            completed_since_hours: None,
            limit: 20,
        }))
    );
    assert_eq!(
        parse(
            TASK_LIST,
            &serde_json::json!({
                "activity": "idle",
                "mine_only": true,
            })
            .to_string(),
        )
        .unwrap(),
        Call::Space(SpaceCall::Task(super::TaskCall::List {
            group: None,
            activity: Some("idle".to_owned()),
            mine_only: true,
            states: Vec::new(),
            completed_since_hours: None,
            limit: 20,
        }))
    );
    assert!(parse(TASK_LIST, r#"{"unknown":true}"#).is_err());
    assert!(parse(TASK_LIST, r#"{"group":"not-an-id"}"#).is_err());
    assert!(parse(TASK_LIST, r#"{"activity":"stalled"}"#).is_err());
}

#[test]
fn task_list_validates_states_completed_window_limit_and_nulls() {
    let group = Id::new();
    assert_eq!(
        parse(
            TASK_LIST,
            &serde_json::json!({
                "group": group,
                "states": ["completed", "failed"],
                "completed_since_hours": 24,
                "limit": 50,
            })
            .to_string(),
        )
        .unwrap(),
        Call::Space(SpaceCall::Task(super::TaskCall::List {
            group: Some(group),
            activity: None,
            mine_only: false,
            states: vec![
                neha::record::TaskState::Completed,
                neha::record::TaskState::Failed,
            ],
            completed_since_hours: Some(24),
            limit: 50,
        }))
    );
    // The smallest limit and both inclusive upper bounds are valid calls.
    for valid in [
        r#"{"limit":1}"#,
        r#"{"limit":50}"#,
        r#"{"completed_since_hours":720}"#,
    ] {
        assert!(parse(TASK_LIST, valid).is_ok(), "{valid}");
    }
    for invalid in [
        r#"{"states":[]}"#,
        r#"{"states":[null]}"#,
        r#"{"states":["completed","completed"]}"#,
        r#"{"states":["stalled"]}"#,
        r#"{"states":["completed","completed","completed","completed","completed","completed","completed","completed","completed","completed"]}"#,
        r#"{"completed_since_hours":0}"#,
        r#"{"completed_since_hours":721}"#,
        r#"{"limit":0}"#,
        r#"{"limit":51}"#,
        r#"{"limit":null}"#,
        r#"{"states":null}"#,
        r#"{"completed_since_hours":null}"#,
        r#"{"group":null}"#,
        r#"{"unknown":true}"#,
    ] {
        assert!(parse(TASK_LIST, invalid).is_err(), "{invalid}");
    }
}

#[test]
fn cross_container_task_and_canvas_arguments_parse_and_stay_within_schema_budget() {
    let group = Id::new();
    let thread = Id::new();
    let task = Id::new();
    assert_eq!(
        parse(
            TASK_ATTACH,
            &serde_json::json!({
                "group": group,
                "thread": thread,
                "title": "Track alpha",
                "state": "draft",
            })
            .to_string(),
        )
        .unwrap(),
        Call::Space(SpaceCall::Task(super::TaskCall::Attach {
            group: Some(group),
            thread: Some(thread),
            title: Some("Track alpha".to_owned()),
            state: Some(neha::record::TaskState::Draft),
            tags: Vec::new(),
            needs: Vec::new(),
            assignee: None,
        }))
    );
    assert_eq!(
        parse(
            TASK_SET_STATE,
            &serde_json::json!({
                "group": group,
                "task": task,
                "state": "blocked",
                "reason": "waiting on API",
            })
            .to_string(),
        )
        .unwrap(),
        Call::Space(SpaceCall::Task(super::TaskCall::SetState {
            group: Some(group),
            task,
            state: Some(neha::record::TaskState::Blocked),
            title: None,
            assignee: None,
            reason: Some("waiting on API".to_owned()),
        }))
    );
    assert_eq!(
        parse(
            CANVAS_EDIT,
            &serde_json::json!({
                "group": group,
                "expected_revision": 3,
                "old_text": "old",
                "new_text": "new",
            })
            .to_string(),
        )
        .unwrap(),
        Call::Memory(MemoryCall::CanvasEdit(CanvasEditCall {
            group: Some(group),
            expected_revision: 3,
            old_text: Some("old".to_owned()),
            new_text: "new".to_owned(),
        }))
    );
    for spec in [
        super::task_attach_spec(),
        super::task_set_state_spec(),
        super::canvas_edit_spec(),
    ] {
        assert!(
            spec.description.len() < 300,
            "{}: {}",
            spec.name,
            spec.description.len()
        );
        assert_eq!(spec.parameters["additionalProperties"], false);
    }
    assert_eq!(
        super::task_attach_spec().parameters["properties"]["thread"]["format"],
        "uuid"
    );
    assert_eq!(
        super::task_set_state_spec().parameters["properties"]["group"]["format"],
        "uuid"
    );
    assert_eq!(
        super::canvas_edit_spec().parameters["properties"]["group"]["format"],
        "uuid"
    );
}

#[test]
fn the_renamed_tools_have_no_old_aliases() {
    assert_eq!(
        NAMES.len(),
        103,
        "the built-in vocabulary plus edit_file, space_list_members, space_create_invitation, \
         present_action, present_card, present_task_status, present_widget, library_search, ping_user, task_plan, task_attach, \
         task_set_state, bot_template_inspect, space_update_computer, bot_template_stage, \
         skill_save, create_board, create_group, list_my_groups, create_task, \
         space_install_mcp_url, call_mcp_tool, schedule_wake, and the three on-demand document tools leaves 103 built-in slots after \
         delete_credential is retired"
    );
    for name in super::SELF_CONTAINER_NAMES {
        assert!(is_builtin(name), "{name} is a built-in tool");
        assert!(is_self_container(name), "{name} is a self-container tool");
        assert!(
            !specs().iter().any(|spec| spec.name == name),
            "{name} is loaded on demand through the containers group"
        );
    }
    let declared: Vec<_> = specs().into_iter().chain(automation_specs()).collect();
    for name in super::DOCUMENT_NAMES {
        assert!(is_builtin(name), "{name} is a built-in tool");
        assert!(super::is_document(name), "{name} is a document tool");
        assert!(
            !specs().iter().any(|spec| spec.name == name),
            "{name} is loaded on demand, never offered by default"
        );
    }
    for name in [BOT_TEMPLATE_INSPECT, BOT_TEMPLATE_STAGE] {
        assert!(is_builtin(name), "{name} is a built-in tool");
        assert!(is_bot_template(name), "{name} is a Bot template tool");
        assert!(
            !specs().iter().any(|spec| spec.name == name),
            "{name} is offered only to an eligible Run"
        );
    }
    assert!(is_builtin(SKILL_SAVE), "{SKILL_SAVE} is a built-in tool");
    assert!(
        is_skill_save(SKILL_SAVE),
        "{SKILL_SAVE} is the Skill save tool"
    );
    assert!(
        !specs().iter().any(|spec| spec.name == SKILL_SAVE),
        "{SKILL_SAVE} is loaded on demand through the skill group"
    );
    for name in super::AUTOMATION_NAMES {
        assert!(
            declared.iter().any(|spec| spec.name == name),
            "{name} has a schema"
        );
        assert!(is_automation(name), "{name} is an Automation tool");
    }
    assert!(
        !specs().iter().any(|spec| is_automation(&spec.name)),
        "Automation tools are loaded on demand, never offered by default"
    );
    for name in CREDENTIAL_NAMES {
        assert!(
            declared.iter().any(|spec| spec.name == name),
            "{name} has a schema"
        );
    }
    // A pre-release name is not kept as an alias.
    for old in [
        "thread_reply",
        "standing_work_create",
        "standing_work_list",
        "standing_work_update",
        "standing_work_pause",
        "standing_work_remove",
        "standing_work_run",
        "request_takeover",
        "space_create_invite",
        "list_vault",
        "forget_credential",
    ] {
        assert!(!is_builtin(old), "{old} is no longer offered");
        assert!(
            !declared.iter().any(|spec| spec.name == old),
            "{old} has no schema"
        );
        assert!(parse(old, "{}").is_err(), "{old} does not parse");
    }
    let work = Id::new();
    assert_eq!(
        parse(AUTOMATION_LIST, "{}").unwrap(),
        Call::Space(SpaceCall::Automation(AutomationCall::List))
    );
    let named = serde_json::json!({"work": work}).to_string();
    for (name, call) in [
        (AUTOMATION_PAUSE, AutomationCall::Pause { work }),
        (AUTOMATION_DELETE, AutomationCall::Remove { work }),
        (AUTOMATION_RUN, AutomationCall::Run { work }),
    ] {
        assert_eq!(
            parse(name, &named).unwrap(),
            Call::Space(SpaceCall::Automation(call)),
            "{name}"
        );
    }
    let create = serde_json::json!({
        "name": "daily",
        "when": {"kind": "schedule", "every_seconds": 300},
        "prompt": "check",
    })
    .to_string();
    assert!(matches!(
        parse(AUTOMATION_CREATE, &create).unwrap(),
        Call::Space(SpaceCall::Automation(AutomationCall::Create { .. }))
    ));
    let update = serde_json::json!({"work": work, "name": "renamed"}).to_string();
    assert!(matches!(
        parse(AUTOMATION_UPDATE, &update).unwrap(),
        Call::Space(SpaceCall::Automation(AutomationCall::Update(_)))
    ));
    assert_eq!(
        parse(LIST_CREDENTIALS, "{}").unwrap(),
        Call::Vault(VaultCall::List)
    );
}

#[test]
fn automation_tools_state_when_to_use_them_and_how_to_finish() {
    let declared = automation_specs();
    assert_eq!(
        declared
            .iter()
            .map(|spec| spec.name.as_str())
            .collect::<Vec<_>>(),
        super::AUTOMATION_NAMES.as_slice(),
        "the group carries the six Automation tools in a stable order"
    );
    let find = |name: &str| {
        declared
            .iter()
            .find(|spec| spec.name == name)
            .unwrap_or_else(|| panic!("{name} has a schema"))
    };
    let create = find(AUTOMATION_CREATE);
    for phrase in [
        "Result has `message`",
        "confirm the schedule to the User from `message`",
        "keeping its date, time, weekday, and zone exact",
        "never computing them yourself",
        "do not test-run it or install dependencies",
        "unless explicitly asked to run now or check the environment",
        "space_paused: true",
        "paused until resumed",
    ] {
        assert!(
            create.description.contains(phrase),
            "automation_create states {phrase:?}: {}",
            create.description
        );
    }
    for name in [AUTOMATION_CREATE, AUTOMATION_UPDATE] {
        let prompt_desc = find(name).parameters["properties"]["prompt"]["description"]
            .as_str()
            .expect("prompt property carries authoring guidance");
        assert!(
            prompt_desc.contains("goal/intent") && prompt_desc.contains("NO_REPLY"),
            "{name} prompt guidance: {prompt_desc}"
        );
    }
    for name in [AUTOMATION_UPDATE, AUTOMATION_PAUSE, AUTOMATION_DELETE] {
        let description = &find(name).description;
        assert!(
            description.contains("Call only when the User explicitly asks this turn"),
            "{name} states its call boundary: {description}"
        );
    }
    let list = find(AUTOMATION_LIST);
    for phrase in [
        "next due time",
        "`next_due_text`",
        "exact local date, time, weekday, and zone",
        "never compute a weekday yourself",
        "space_paused: true",
    ] {
        assert!(
            list.description.contains(phrase),
            "automation_list states {phrase:?}: {}",
            list.description
        );
    }
    for name in [AUTOMATION_UPDATE, AUTOMATION_PAUSE] {
        let description = &find(name).description;
        assert!(
            description.contains("Result has `message`"),
            "{name} states the confirmation field: {description}"
        );
    }
    assert!(
        find(AUTOMATION_UPDATE)
            .description
            .contains("never computing them yourself")
    );
    assert!(
        find(AUTOMATION_RUN)
            .description
            .contains("Run an Automation once now")
    );
    assert!(
        !specs().iter().any(|spec| is_automation(&spec.name)),
        "the default offer never carries an Automation tool"
    );
}

#[test]
fn the_retired_delete_credential_tool_is_no_longer_offered() {
    assert!(
        !NAMES.contains(&DELETE_CREDENTIAL),
        "delete_credential is not a built-in tool anymore"
    );
    assert!(
        !specs().iter().any(|spec| spec.name == DELETE_CREDENTIAL),
        "delete_credential has no schema offered to the Model"
    );
    assert!(!is_builtin(DELETE_CREDENTIAL));
    assert!(!is_computer(DELETE_CREDENTIAL));
    // A Run in flight across the upgrade can still replay the call: the
    // Vault path recognizes it so the Space records a plain refusal.
    assert!(is_credential(DELETE_CREDENTIAL));
    assert_eq!(
        parse(DELETE_CREDENTIAL, r#"{"name":"site-api-key"}"#).unwrap(),
        Call::Vault(VaultCall::Delete {
            name: "site-api-key".to_owned(),
        })
    );
}

#[test]
fn a_forget_call_names_ids_or_text() {
    let memory = Id::new();
    let by_id = serde_json::json!({"ids": [memory]});
    assert_eq!(
        parse("forget", &by_id.to_string()).unwrap(),
        Call::Memory(MemoryCall::Forget {
            ids: vec![memory],
            text: None,
        })
    );

    let by_text = serde_json::json!({"text": "stale note"});
    assert_eq!(
        parse("forget", &by_text.to_string()).unwrap(),
        Call::Memory(MemoryCall::Forget {
            ids: Vec::new(),
            text: Some("stale note".to_owned()),
        })
    );

    assert!(parse("forget", "{}").is_err(), "a forget names its entries");
    assert!(parse("forget", r#"{"text":"  "}"#).is_err());
    assert!(parse("forget", r#"{"ids":[],"other":1}"#).is_err());
}

#[test]
fn a_list_call_takes_nothing() {
    assert_eq!(
        parse("list_memories", "{}").unwrap(),
        Call::Memory(MemoryCall::List)
    );
    assert!(parse("list_memories", r#"{"all":true}"#).is_err());
}

/// Parses a history search that must be accepted, and keeps its call.
fn search_history_call(arguments: serde_json::Value) -> SearchHistoryCall {
    let Call::Memory(MemoryCall::SearchHistory(call)) =
        parse(SEARCH_HISTORY, &arguments.to_string()).expect("a search history call")
    else {
        panic!("a search history call is a memory search");
    };

    call
}

/// Parses a history read that must be accepted, and keeps its call.
fn read_history_call(arguments: serde_json::Value) -> ReadHistoryCall {
    let Call::Memory(MemoryCall::ReadHistory(call)) =
        parse(READ_HISTORY, &arguments.to_string()).expect("a read history call")
    else {
        panic!("a read history call is a memory read");
    };

    call
}

#[test]
fn the_history_tools_are_declared_and_strict() {
    let declared = specs();
    for name in [SEARCH_HISTORY, READ_HISTORY] {
        let spec = declared
            .iter()
            .find(|spec| spec.name == name)
            .unwrap_or_else(|| panic!("{name} has a schema"));
        assert_eq!(
            spec.parameters["additionalProperties"], false,
            "{name} refuses a field it does not declare"
        );
        assert!(NAMES.contains(&name), "{name} is a built-in tool");
        assert!(RECORD_NAMES.contains(&name), "{name} runs as a Record call");
    }
    let read = declared
        .iter()
        .find(|spec| spec.name == READ_HISTORY)
        .expect("read_history has a schema");
    assert!(
        read.description
            .contains("A Card shows only its title in history; this returns its full text")
            && read.description.len() < 300,
        "read_history names its Card full-text read within 300 bytes (was {} bytes)",
        read.description.len()
    );
}

#[test]
fn the_group_tools_are_declared_and_run_as_record_calls() {
    let declared = specs();
    for name in [GROUP_READ, GROUP_SEARCH] {
        let spec = declared
            .iter()
            .find(|spec| spec.name == name)
            .unwrap_or_else(|| panic!("{name} has a schema"));
        assert_eq!(
            spec.parameters["additionalProperties"], false,
            "{name} refuses a field it does not declare"
        );
        assert!(NAMES.contains(&name), "{name} is a built-in tool");
        assert!(RECORD_NAMES.contains(&name), "{name} runs as a Record call");
        assert!(is_memory(name), "{name} is answered by the loop");
        assert!(!is_computer(name), "{name} never runs on the Computer");
    }
    assert_eq!(
        specs().iter().position(|spec| spec.name == GROUP_READ),
        specs()
            .iter()
            .position(|spec| spec.name == READ_HISTORY)
            .map(|at| at + 1),
        "the group tools follow read_history in the offered order"
    );
}

#[test]
fn a_group_read_call_defaults_and_bounds_its_pages() {
    assert_eq!(
        parse(GROUP_READ, "{}").unwrap(),
        Call::Memory(MemoryCall::GroupRead(GroupReadCall {
            group: None,
            thread: None,
            limit: DEFAULT_GROUP_THREADS,
            before: None,
        }))
    );
    let thread = Id::new();
    assert_eq!(
        parse(
            GROUP_READ,
            &serde_json::json!({"thread": thread, "before": 7}).to_string()
        )
        .unwrap(),
        Call::Memory(MemoryCall::GroupRead(GroupReadCall {
            group: None,
            thread: Some(thread),
            limit: DEFAULT_GROUP_MESSAGES,
            before: Seq::from_i64(7),
        }))
    );
    let target = Id::new();
    assert_eq!(
        parse(
            GROUP_READ,
            &serde_json::json!({"group": target, "limit": 5}).to_string()
        )
        .unwrap(),
        Call::Memory(MemoryCall::GroupRead(GroupReadCall {
            group: Some(target),
            thread: None,
            limit: 5,
            before: None,
        }))
    );
    let Call::Memory(MemoryCall::GroupRead(call)) = parse(
        GROUP_READ,
        &serde_json::json!({"limit": MAX_GROUP_THREADS}).to_string(),
    )
    .unwrap() else {
        panic!("a group read call is a Record call");
    };
    assert_eq!(call.limit, MAX_GROUP_THREADS);
    let Call::Memory(MemoryCall::GroupRead(call)) = parse(
        GROUP_READ,
        &serde_json::json!({"thread": thread, "limit": MAX_GROUP_MESSAGES}).to_string(),
    )
    .unwrap() else {
        panic!("a group read call is a Record call");
    };
    assert_eq!(call.limit, MAX_GROUP_MESSAGES);

    for arguments in [
        serde_json::json!({"limit": 0}),
        serde_json::json!({"limit": MAX_GROUP_THREADS + 1}),
        serde_json::json!({"thread": thread, "limit": MAX_GROUP_MESSAGES + 1}),
        serde_json::json!({"before": 0}),
        serde_json::json!({"thread": "not-an-id"}),
        serde_json::json!({"limit": 1, "unknown": true}),
    ] {
        assert!(
            parse(GROUP_READ, &arguments.to_string()).is_err(),
            "{arguments}"
        );
    }
}

#[test]
fn a_group_search_call_requires_a_bounded_query() {
    assert_eq!(
        parse(GROUP_SEARCH, r#"{"query":"  deploy   notes Deploy "}"#).unwrap(),
        Call::Memory(MemoryCall::GroupSearch(GroupSearchCall {
            group: None,
            terms: vec!["deploy".to_owned(), "notes".to_owned()],
            limit: 10,
        }))
    );
    let target = Id::new();
    assert_eq!(
        parse(
            GROUP_SEARCH,
            &serde_json::json!({"group": target, "query": "deploy"}).to_string()
        )
        .unwrap(),
        Call::Memory(MemoryCall::GroupSearch(GroupSearchCall {
            group: Some(target),
            terms: vec!["deploy".to_owned()],
            limit: 10,
        }))
    );
    let Call::Memory(MemoryCall::GroupSearch(call)) = parse(
        GROUP_SEARCH,
        &serde_json::json!({"query": "deploy", "limit": MAX_GROUP_MATCHES}).to_string(),
    )
    .unwrap() else {
        panic!("a group search call is a Record call");
    };
    assert_eq!(call.limit, MAX_GROUP_MATCHES);

    for arguments in [
        serde_json::json!({}),
        serde_json::json!({"query": "   "}),
        serde_json::json!({"query": "de\u{0}ploy"}),
        serde_json::json!({"query": "x".repeat(257)}),
        serde_json::json!({"query": "deploy", "limit": 0}),
        serde_json::json!({"query": "deploy", "limit": MAX_GROUP_MATCHES + 1}),
        serde_json::json!({"query": "deploy", "thread": Id::new()}),
    ] {
        assert!(
            parse(GROUP_SEARCH, &arguments.to_string()).is_err(),
            "{arguments}"
        );
    }
    let nine = (1..=9)
        .map(|index| format!("word{index}"))
        .collect::<Vec<_>>()
        .join(" ");
    assert!(
        parse(
            GROUP_SEARCH,
            &serde_json::json!({"query": nine}).to_string()
        )
        .is_err(),
        "a Group search looks for at most eight words"
    );
}

#[test]
fn the_canvas_tools_are_declared_and_run_as_record_calls() {
    let declared = specs();
    for name in [CANVAS_READ, CANVAS_EDIT] {
        let spec = declared
            .iter()
            .find(|spec| spec.name == name)
            .unwrap_or_else(|| panic!("{name} has a schema"));
        assert_eq!(
            spec.parameters["additionalProperties"], false,
            "{name} refuses a field it does not declare"
        );
        assert!(NAMES.contains(&name), "{name} is a built-in tool");
        assert!(RECORD_NAMES.contains(&name), "{name} runs as a Record call");
        assert!(is_memory(name), "{name} is answered by the loop");
        assert!(!is_computer(name), "{name} never runs on the Computer");
    }
    let edit = declared
        .iter()
        .find(|spec| spec.name == CANVAS_EDIT)
        .expect("the canvas edit schema");
    assert_eq!(
        edit.parameters["required"],
        serde_json::json!(["expected_revision", "new_text"])
    );
    assert_eq!(
        edit.parameters["properties"]["expected_revision"]["minimum"],
        0
    );
    assert_eq!(edit.parameters["properties"]["old_text"]["minLength"], 1);
    assert_eq!(
        specs().iter().position(|spec| spec.name == CANVAS_READ),
        specs()
            .iter()
            .position(|spec| spec.name == GROUP_SEARCH)
            .map(|at| at + 1),
        "the canvas tools follow the group tools in the offered order"
    );
}

#[test]
fn a_canvas_edit_carries_a_revision_and_refuses_unbounded_text() {
    assert_eq!(
        parse(CANVAS_READ, "{}").unwrap(),
        Call::Memory(MemoryCall::CanvasRead { group: None })
    );
    let target = Id::new();
    assert_eq!(
        parse(
            CANVAS_READ,
            &serde_json::json!({"group": target}).to_string()
        )
        .unwrap(),
        Call::Memory(MemoryCall::CanvasRead {
            group: Some(target),
        })
    );
    assert_eq!(
        parse(
            CANVAS_EDIT,
            r##"{"expected_revision":0,"new_text":"# Plan"}"##
        )
        .unwrap(),
        Call::Memory(MemoryCall::CanvasEdit(CanvasEditCall {
            group: None,
            expected_revision: 0,
            old_text: None,
            new_text: "# Plan".to_owned(),
        }))
    );
    assert_eq!(
        parse(
            CANVAS_EDIT,
            r#"{"expected_revision":12,"old_text":"old","new_text":"new"}"#,
        )
        .unwrap(),
        Call::Memory(MemoryCall::CanvasEdit(CanvasEditCall {
            group: None,
            expected_revision: 12,
            old_text: Some("old".to_owned()),
            new_text: "new".to_owned(),
        }))
    );

    for arguments in [
        r#"{}"#.to_owned(),
        r#"{"new_text":"x"}"#.to_owned(),
        r#"{"expected_revision":-1,"new_text":"x"}"#.to_owned(),
        r#"{"expected_revision":18446744073709551616,"new_text":"x"}"#.to_owned(),
        r#"{"expected_revision":0,"old_text":"","new_text":"x"}"#.to_owned(),
        r#"{"expected_revision":0,"old_text":7,"new_text":"x"}"#.to_owned(),
        r#"{"expected_revision":0,"new_text":"x","extra":1}"#.to_owned(),
        serde_json::json!({"expected_revision": 0, "new_text": "a\u{0}b"}).to_string(),
        serde_json::json!({
            "expected_revision": 0,
            "new_text": "x".repeat(MAX_GROUP_CANVAS_BYTES + 1),
        })
        .to_string(),
    ] {
        assert!(parse(CANVAS_EDIT, &arguments).is_err(), "{arguments}");
    }
    // An empty replacement clears the whole Canvas; only `old_text` may
    // not be empty, because it names one exact occurrence.
    assert_eq!(
        parse(CANVAS_EDIT, r#"{"expected_revision":4,"new_text":""}"#).unwrap(),
        Call::Memory(MemoryCall::CanvasEdit(CanvasEditCall {
            group: None,
            expected_revision: 4,
            old_text: None,
            new_text: String::new(),
        }))
    );
    assert!(
        parse(CANVAS_READ, r#"{"limit":1}"#).is_err(),
        "canvas_read takes only group"
    );
    assert!(parse(CANVAS_READ, r#"{"group":"not-an-id"}"#).is_err());
}

#[test]
fn a_search_history_call_splits_and_bounds_its_query() {
    // Every word must match, in the order the Model wrote them, and a
    // word that folds to one already named spends the same slot.
    assert_eq!(
        parse(SEARCH_HISTORY, r#"{"query":"  deploy   notes\tDeploy "}"#).unwrap(),
        Call::Memory(MemoryCall::SearchHistory(SearchHistoryCall {
            terms: vec!["deploy".to_owned(), "notes".to_owned()],
            thread: None,
            author: None,
            since: None,
            until: None,
            before_seq: None,
            limit: 10,
        }))
    );

    // An exact repeat is one term, kept where it first appeared.
    assert_eq!(
        search_history_call(serde_json::json!({"query": "deploy notes deploy"})).terms,
        vec!["deploy", "notes"]
    );

    // A whitespace-only query names no word, so it lists recent history.
    assert!(
        search_history_call(serde_json::json!({"query": "   "}))
            .terms
            .is_empty()
    );

    // Eight distinct words are the limit; a ninth is refused.
    let eight = (1..=8)
        .map(|index| format!("word{index}"))
        .collect::<Vec<_>>()
        .join(" ");
    let call = search_history_call(serde_json::json!({"query": eight}));
    assert_eq!(call.terms.len(), 8);

    // A case variant of a named word does not pass the limit.
    let eight_with_variant = format!("{eight} WORD1");
    assert_eq!(
        search_history_call(serde_json::json!({"query": eight_with_variant}))
            .terms
            .len(),
        8
    );

    let nine = (1..=9)
        .map(|index| format!("word{index}"))
        .collect::<Vec<_>>()
        .join(" ");
    assert!(
        parse(
            SEARCH_HISTORY,
            &serde_json::json!({"query": nine}).to_string()
        )
        .is_err(),
        "a search looks for at most eight words"
    );

    // The byte bound counts the whole query, not its words.
    let at_the_bound = "x".repeat(256);
    let call = search_history_call(serde_json::json!({"query": at_the_bound}));
    assert_eq!(call.terms[0].len(), 256);
    assert!(
        parse(
            SEARCH_HISTORY,
            &serde_json::json!({"query": "x".repeat(257)}).to_string()
        )
        .is_err(),
        "a search looks for at most 256 bytes"
    );
    assert!(
        parse(SEARCH_HISTORY, r#"{"query":"before\u0000after"}"#).is_err(),
        "a history search cannot contain NUL"
    );
}

#[test]
fn a_search_history_call_filters_its_results() {
    for (text, expected) in [("user", HistoryAuthor::User), ("bot", HistoryAuthor::Bot)] {
        assert_eq!(
            search_history_call(serde_json::json!({"author": text})).author,
            Some(expected)
        );
    }
    assert!(parse(SEARCH_HISTORY, r#"{"author":"owner"}"#).is_err());

    // A date names the whole UTC day: since takes its first microsecond,
    // until its last.
    let call =
        search_history_call(serde_json::json!({"since": "2025-12-01", "until": "2025-12-02"}));
    assert_eq!(
        call.since.map(|since| since.to_string()).as_deref(),
        Some("2025-12-01T00:00:00Z"),
        "a date starts at the day's first microsecond"
    );
    assert_eq!(
        call.until.map(|until| until.to_string()).as_deref(),
        Some("2025-12-02T23:59:59.999999Z"),
        "a date ends at the day's last microsecond"
    );

    // An RFC 3339 instant is exact, and its offset is normalized to UTC.
    let call = search_history_call(serde_json::json!({
        "since": "2025-12-01T08:30:00+08:00",
        "until": "2025-12-02T12:00:00Z",
    }));
    assert_eq!(
        call.since.map(|since| since.to_string()).as_deref(),
        Some("2025-12-01T00:30:00Z")
    );
    assert_eq!(
        call.until.map(|until| until.to_string()).as_deref(),
        Some("2025-12-02T12:00:00Z")
    );

    // A range that ends before it starts, and text that is neither an
    // instant nor a date, are refused.
    for arguments in [
        r#"{"since":"2025-12-02","until":"2025-12-01"}"#,
        r#"{"since":"yesterday"}"#,
        r#"{"until":"2025-13-01"}"#,
    ] {
        assert!(parse(SEARCH_HISTORY, arguments).is_err(), "{arguments}");
    }

    // A cursor below one is not in the record.
    assert_eq!(
        search_history_call(serde_json::json!({"before_seq": 42}))
            .before_seq
            .map(Seq::as_i64),
        Some(42)
    );
    for arguments in [
        r#"{"before_seq":0}"#,
        r#"{"before_seq":-1}"#,
        r#"{"query":"deploy","surprise":1}"#,
    ] {
        assert!(parse(SEARCH_HISTORY, arguments).is_err(), "{arguments}");
    }

    // A search returns 1 to 20 matches; ten when the call names no limit.
    for limit in [1, 20] {
        assert_eq!(
            search_history_call(serde_json::json!({"limit": limit})).limit,
            limit
        );
    }
    for arguments in [r#"{"limit":0}"#, r#"{"limit":21}"#] {
        assert!(parse(SEARCH_HISTORY, arguments).is_err(), "{arguments}");
    }
}

#[test]
fn a_read_history_call_reads_a_window() {
    assert_eq!(
        parse(READ_HISTORY, "{}").unwrap(),
        Call::Memory(MemoryCall::ReadHistory(ReadHistoryCall::Window {
            around_seq: None,
            after_seq: None,
            before_seq: None,
            thread: None,
            limit: 20,
        }))
    );

    let thread = Id::new();
    assert_eq!(
        parse(
            READ_HISTORY,
            &serde_json::json!({
                "around_seq": 42,
                "thread": thread.to_string(),
                "limit": 7,
            })
            .to_string()
        )
        .unwrap(),
        Call::Memory(MemoryCall::ReadHistory(ReadHistoryCall::Window {
            around_seq: Some(Seq::from_i64(42).unwrap()),
            after_seq: None,
            before_seq: None,
            thread: Some(thread),
            limit: 7,
        }))
    );

    // after_seq and before_seq together read a range; around_seq centers a
    // window and cannot be combined with either.
    assert_eq!(
        read_history_call(serde_json::json!({"after_seq": 5, "before_seq": 9})),
        ReadHistoryCall::Window {
            around_seq: None,
            after_seq: Some(Seq::from_i64(5).unwrap()),
            before_seq: Some(Seq::from_i64(9).unwrap()),
            thread: None,
            limit: 20,
        }
    );
    for arguments in [
        r#"{"around_seq":1,"after_seq":2}"#,
        r#"{"around_seq":1,"before_seq":2}"#,
        r#"{"after_seq":9,"before_seq":9}"#,
        r#"{"after_seq":10,"before_seq":9}"#,
        r#"{"around_seq":0}"#,
        r#"{"around_seq":-1}"#,
        r#"{"after_seq":0}"#,
        r#"{"after_seq":-1}"#,
        r#"{"before_seq":0}"#,
        r#"{"before_seq":-1}"#,
        r#"{"thread":"not-an-id"}"#,
        r#"{"around_seq":1,"surprise":1}"#,
    ] {
        assert!(parse(READ_HISTORY, arguments).is_err(), "{arguments}");
    }

    // A window returns 1 to 40 Messages; twenty when the call names no
    // limit.
    for limit in [1, 40] {
        assert_eq!(
            read_history_call(serde_json::json!({"limit": limit})),
            ReadHistoryCall::Window {
                around_seq: None,
                after_seq: None,
                before_seq: None,
                thread: None,
                limit,
            }
        );
    }
    for arguments in [r#"{"limit":0}"#, r#"{"limit":41}"#] {
        assert!(parse(READ_HISTORY, arguments).is_err(), "{arguments}");
    }
}

#[test]
fn a_read_history_call_reads_a_recorded_result() {
    assert_eq!(
        parse(READ_HISTORY, r#"{"call_id":"call-a"}"#).unwrap(),
        Call::Memory(MemoryCall::ReadHistory(ReadHistoryCall::Result {
            call: "call-a".to_owned(),
            offset: 0,
            limit: 16_384,
        }))
    );

    // The call id is trimmed, and offset skips bytes of the result.
    assert_eq!(
        read_history_call(serde_json::json!({
            "call_id": "  call-a  ",
            "offset": 120,
            "limit": 24_576,
        })),
        ReadHistoryCall::Result {
            call: "call-a".to_owned(),
            offset: 120,
            limit: 24_576,
        }
    );

    // A recorded result is read in pieces of 1 to 24576 bytes.
    for limit in [1, 24_576] {
        let call = read_history_call(serde_json::json!({"call_id": "call-a", "limit": limit}));
        assert_eq!(
            call,
            ReadHistoryCall::Result {
                call: "call-a".to_owned(),
                offset: 0,
                limit,
            }
        );
    }
    for arguments in [
        r#"{"call_id":"call-a","limit":0}"#,
        r#"{"call_id":"call-a","limit":24577}"#,
    ] {
        assert!(parse(READ_HISTORY, arguments).is_err(), "{arguments}");
    }

    // offset applies only to a recorded result.
    for arguments in [r#"{"offset":0}"#, r#"{"offset":5}"#] {
        assert!(parse(READ_HISTORY, arguments).is_err(), "{arguments}");
    }
    assert!(
        parse(READ_HISTORY, r#"{"call_id":"call-a","offset":0}"#).is_ok(),
        "offset reads from the start of a recorded result"
    );

    // A recorded result and a window of Messages are different reads.
    let thread = Id::new();
    for arguments in [
        serde_json::json!({"call_id": "call-a", "around_seq": 1}),
        serde_json::json!({"call_id": "call-a", "after_seq": 1}),
        serde_json::json!({"call_id": "call-a", "before_seq": 1}),
        serde_json::json!({"call_id": "call-a", "thread": thread.to_string()}),
    ] {
        assert!(
            parse(READ_HISTORY, &arguments.to_string()).is_err(),
            "{arguments}"
        );
    }

    // The call id is 1 to 256 bytes; the bound itself is accepted.
    let at_the_bound = "c".repeat(256);
    assert_eq!(
        read_history_call(serde_json::json!({"call_id": at_the_bound.clone()})),
        ReadHistoryCall::Result {
            call: at_the_bound,
            offset: 0,
            limit: 16_384,
        }
    );
    for arguments in [
        r#"{"call_id":""}"#,
        r#"{"call_id":"   "}"#,
        r#"{"call_id":"call-a","surprise":1}"#,
    ] {
        assert!(parse(READ_HISTORY, arguments).is_err(), "{arguments}");
    }
    assert!(
        parse(
            READ_HISTORY,
            &serde_json::json!({"call_id": "c".repeat(257)}).to_string()
        )
        .is_err(),
        "a call id is at most 256 bytes"
    );
    // Padding or NUL bytes in call_id are judged before trimming.
    assert!(
        parse(
            READ_HISTORY,
            &serde_json::json!({"call_id": format!(" {} ", "c".repeat(255))}).to_string()
        )
        .is_err(),
        "padding counts toward the call_id byte limit"
    );
    assert!(
        parse(
            READ_HISTORY,
            &serde_json::json!({"call_id": "call\0a"}).to_string()
        )
        .is_err(),
        "a call_id rejects NUL bytes"
    );
}

#[test]
fn a_plan_call_carries_the_whole_list() {
    let arguments = serde_json::json!({
        "entries": [
            {"title": "Read the receipts", "state": "done"},
            {"title": "  Buy the pass  ", "state": "doing"},
            {"title": "Email finance", "state": "pending"},
        ]
    });
    assert_eq!(
        parse("plan", &arguments.to_string()).unwrap(),
        Call::Plan(PlanCall {
            entries: vec![
                PlanEntry {
                    title: "Read the receipts".to_owned(),
                    state: PlanState::Done,
                    note: None,
                },
                PlanEntry {
                    title: "Buy the pass".to_owned(),
                    state: PlanState::Doing,
                    note: None,
                },
                PlanEntry {
                    title: "Email finance".to_owned(),
                    state: PlanState::Pending,
                    note: None,
                },
            ],
        })
    );

    // An empty list clears the plan.
    assert_eq!(
        parse("plan", r#"{"entries":[]}"#).unwrap(),
        Call::Plan(PlanCall {
            entries: Vec::new()
        })
    );

    // A bad state, a blank title, an unknown field, or no list is refused.
    assert!(parse("plan", r#"{"entries":[{"title":"x","state":"blocked"}]}"#).is_err());
    assert!(parse("plan", r#"{"entries":[{"title":"  ","state":"done"}]}"#).is_err());
    assert!(
        parse(
            "plan",
            r#"{"entries":[{"title":"x","state":"done","id":"y"}]}"#
        )
        .is_err()
    );
    assert!(parse("plan", r#"{}"#).is_err());
    assert!(parse("plan", r#"{"entries":[{"title":"x"}]}"#).is_err());
}

#[test]
fn a_plan_call_carries_optional_notes_and_stays_out_of_subagents() {
    let arguments = serde_json::json!({
        "entries": [
            {
                "title": "Ship the fix",
                "state": "done",
                "note": "  PR #42 merged; gates green  ",
            },
            {"title": "Watch the deploy", "state": "doing", "note": "   "},
        ]
    });
    let call = parse("plan", &arguments.to_string()).unwrap();
    let Call::Plan(call) = call else {
        panic!("a plan call is a plan");
    };
    assert_eq!(
        call.entries,
        vec![
            PlanEntry {
                title: "Ship the fix".to_owned(),
                state: PlanState::Done,
                note: Some("PR #42 merged; gates green".to_owned()),
            },
            PlanEntry {
                title: "Watch the deploy".to_owned(),
                state: PlanState::Doing,
                note: None,
            },
        ]
    );

    // The note keeps the record's one-line and character bounds.
    for note in [
        "line\nbreak".to_owned(),
        "tab\there".to_owned(),
        "x".repeat(MAX_PLAN_NOTE_CHARS + 1),
    ] {
        let bad = serde_json::json!({
            "entries": [{"title": "x", "state": "done", "note": note}]
        });
        assert!(parse("plan", &bad.to_string()).is_err());
    }
    let unicode = serde_json::json!({
        "entries": [{
            "title": "x",
            "state": "done",
            "note": "证".repeat(MAX_PLAN_NOTE_CHARS),
        }]
    });
    assert!(parse("plan", &unicode.to_string()).is_ok());

    // A Subagent never receives the plan tool.
    assert!(!offered_to_subagent(PLAN));
}

#[test]
fn a_plan_call_keeps_its_bounds() {
    let long_title = "x".repeat(MAX_PLAN_TITLE_BYTES + 1);
    let over = serde_json::json!({
        "entries": [{"title": long_title, "state": "pending"}]
    });
    assert!(parse("plan", &over.to_string()).is_err());

    let too_many = serde_json::json!({
        "entries": (0..MAX_PLAN_ENTRIES + 1)
            .map(|index| serde_json::json!({"title": format!("line {index}"), "state": "pending"}))
            .collect::<Vec<_>>()
    });
    assert!(parse("plan", &too_many.to_string()).is_err());

    let at_the_bounds = serde_json::json!({
        "entries": (0..MAX_PLAN_ENTRIES)
            .map(|_| serde_json::json!({
                "title": "x".repeat(MAX_PLAN_TITLE_BYTES),
                "state": "pending"
            }))
            .collect::<Vec<_>>()
    });
    let call = parse("plan", &at_the_bounds.to_string()).unwrap();
    let Call::Plan(call) = call else {
        panic!("a plan call is a plan");
    };
    assert_eq!(call.entries.len(), MAX_PLAN_ENTRIES);
    assert_eq!(call.entries[0].title.len(), MAX_PLAN_TITLE_BYTES);
}

#[test]
fn a_plan_title_is_judged_as_written() {
    // Trimming must not let a title larger than the bound through: the
    // record and the tool measure the text the Bot wrote.
    let limit = neha::record::MAX_PLAN_TITLE_BYTES;
    let over = format!("{} ", "x".repeat(limit));
    let arguments = serde_json::json!({
        "entries": [{"title": over, "state": "pending"}]
    });
    assert!(parse("plan", &arguments.to_string()).is_err());

    let at_the_bound = serde_json::json!({
        "entries": [{"title": "x".repeat(limit), "state": "pending"}]
    });
    assert!(parse("plan", &at_the_bound.to_string()).is_ok());
}

#[test]
fn a_plan_answer_counts_the_done_lines() {
    let entries = vec![
        PlanEntry {
            title: "a".to_owned(),
            state: PlanState::Done,
            note: None,
        },
        PlanEntry {
            title: "b".to_owned(),
            state: PlanState::Doing,
            note: None,
        },
        PlanEntry {
            title: "c".to_owned(),
            state: PlanState::Pending,
            note: None,
        },
    ];
    assert_eq!(plan_output(&entries), "Plan updated: 1 of 3 done.");
    assert_eq!(plan_output(&[]), "Plan cleared.");
}

#[test]
fn the_vault_tools_become_vault_calls() {
    let arguments = serde_json::json!({
        "label": "Deploy key",
        "purpose": "Push the release",
        "kind": "secret",
        "name": "site-api-key",
    });
    let request = VaultCall::Request {
        label: "Deploy key".to_owned(),
        purpose: "Push the release".to_owned(),
        kind: VaultKind::Secret,
        name: Some("site-api-key".to_owned()),
        replace: false,
        ephemeral_only: false,
        template: None,
        schema: None,
        defaults: None,
    };
    assert_eq!(
        parse(REQUEST_CREDENTIAL, &arguments.to_string()).unwrap(),
        Call::Vault(request.clone())
    );
    // The Space parses a recorded call again with the same rules.
    assert_eq!(
        vault(REQUEST_CREDENTIAL, &arguments.to_string()).unwrap(),
        request
    );

    let replace = serde_json::json!({
        "label": "Deploy key",
        "purpose": "Push the release",
        "kind": "secret",
        "name": "site-api-key",
        "replace": true,
    });
    assert_eq!(
        parse(REQUEST_CREDENTIAL, &replace.to_string()).unwrap(),
        Call::Vault(VaultCall::Request {
            label: "Deploy key".to_owned(),
            purpose: "Push the release".to_owned(),
            kind: VaultKind::Secret,
            name: Some("site-api-key".to_owned()),
            replace: true,
            ephemeral_only: false,
            template: None,
            schema: None,
            defaults: None,
        })
    );

    let otp = serde_json::json!({
        "label": "Amazon verification code",
        "purpose": "Finish signing in to Amazon",
        "ephemeral_only": true,
        "schema": {
            "type": "object",
            "fields": [
                {"key": "code", "type": "string", "title": "Code", "format": "one_time_code", "x-secret": true},
            ],
            "required": ["code"],
        },
    });
    assert!(matches!(
        parse(REQUEST_CREDENTIAL, &otp.to_string()).unwrap(),
        Call::Vault(VaultCall::Request {
            kind: VaultKind::Secret,
            name: None,
            ephemeral_only: true,
            ..
        })
    ));

    assert_eq!(
        parse(LIST_CREDENTIALS, "{}").unwrap(),
        Call::Vault(VaultCall::List)
    );
    assert_eq!(vault(LIST_CREDENTIALS, "{}").unwrap(), VaultCall::List);
    let forget = r#"{"name":"site-api-key"}"#;
    assert_eq!(
        parse(DELETE_CREDENTIAL, forget).unwrap(),
        Call::Vault(VaultCall::Delete {
            name: "site-api-key".to_owned(),
        })
    );
    assert_eq!(
        vault(DELETE_CREDENTIAL, forget).unwrap(),
        VaultCall::Delete {
            name: "site-api-key".to_owned(),
        }
    );
    assert!(
        vault("remember", "{}").is_err(),
        "a Vault parse names a Vault tool"
    );
}

#[test]
fn a_vault_request_carries_its_template_schema_and_defaults() {
    let ssh = serde_json::json!({
        "label": "Bastion",
        "purpose": "Reach the staging host",
        "kind": "secret",
        "name": "prod-bastion",
        "template": "ssh",
        "defaults": {"host": "10.0.1.5", "port": 22},
    });
    let expected = VaultCall::Request {
        label: "Bastion".to_owned(),
        purpose: "Reach the staging host".to_owned(),
        kind: VaultKind::Secret,
        name: Some("prod-bastion".to_owned()),
        replace: false,
        ephemeral_only: false,
        template: Some(VaultTemplate::Ssh),
        schema: None,
        defaults: Some(BTreeMap::from([
            ("host".to_owned(), serde_json::json!("10.0.1.5")),
            ("port".to_owned(), serde_json::json!(22)),
        ])),
    };
    assert_eq!(
        parse(REQUEST_CREDENTIAL, &ssh.to_string()).unwrap(),
        Call::Vault(expected.clone())
    );
    assert_eq!(
        vault(REQUEST_CREDENTIAL, &ssh.to_string()).unwrap(),
        expected
    );

    // A custom entry declares its own flat JSON Schema.
    let custom = serde_json::json!({
        "label": "Registry",
        "purpose": "Pull the release",
        "kind": "secret",
        "name": "registry",
        "template": "custom",
        "schema": {
            "type": "object",
            "fields": [
                {"key": "host", "type": "string", "title": "Host", "format": "uri"},
                {"key": "token", "type": "string", "title": "Token", "x-secret": true},
            ],
            "required": ["host", "token"],
        },
    });
    let schema = VaultSchema::new(
        vec![
            VaultFieldSpec {
                format: Some(neha::vault::VaultFieldFormat::Uri),
                ..VaultFieldSpec::text("host", "Host")
            },
            VaultFieldSpec::secret_text("token", "Token"),
        ],
        vec!["host".to_owned(), "token".to_owned()],
    );
    assert_eq!(
        vault(REQUEST_CREDENTIAL, &custom.to_string()).unwrap(),
        VaultCall::Request {
            label: "Registry".to_owned(),
            purpose: "Pull the release".to_owned(),
            kind: VaultKind::Secret,
            name: Some("registry".to_owned()),
            replace: false,
            ephemeral_only: false,
            template: Some(VaultTemplate::Custom),
            schema: Some(schema),
            defaults: None,
        }
    );

    // The loop keeps both when they travel together: refusing that pair is
    // the Space's business rule, not the parser's.
    let both = serde_json::json!({
        "label": "x",
        "purpose": "y",
        "kind": "secret",
        "name": "n",
        "template": "login",
        "schema": {
            "type": "object",
            "fields": [{"key": "value", "type": "string", "title": "Value", "x-secret": true}],
            "required": ["value"],
        },
    });
    assert!(matches!(
        parse(REQUEST_CREDENTIAL, &both.to_string()).unwrap(),
        Call::Vault(VaultCall::Request {
            template: Some(VaultTemplate::Login),
            schema: Some(_),
            ..
        })
    ));

    // A template the build does not know, a malformed schema, and a
    // defaults list are refusals the Space reads as an answer.
    for arguments in [
        r#"{"label":"x","purpose":"y","kind":"secret","name":"n","template":"password"}"#,
        r#"{"label":"x","purpose":"y","kind":"secret","name":"n","schema":{"type":"list"}}"#,
        r#"{"label":"x","purpose":"y","kind":"secret","name":"n","schema":{"type":"object","fields":[{"key":"v","type":"string","title":"V"}],"extra":true}}"#,
        r#"{"label":"x","purpose":"y","kind":"secret","name":"n","defaults":["host"]}"#,
    ] {
        assert!(parse(REQUEST_CREDENTIAL, arguments).is_err(), "{arguments}");
    }
}

#[test]
fn the_vault_request_schema_advertises_its_shapes() {
    let spec = specs()
        .into_iter()
        .find(|spec| spec.name == REQUEST_CREDENTIAL)
        .expect("a request_credential schema");
    let properties = &spec.parameters["properties"];
    assert_eq!(
        properties["template"]["enum"],
        serde_json::json!([
            "secret", "ssh", "login", "database", "contact", "card", "custom"
        ])
    );
    let field = &properties["schema"]["properties"]["fields"]["items"];
    assert_eq!(
        field["properties"]["x-secret"]["type"], "boolean",
        "a custom field declares whether its value is secret"
    );
    assert_eq!(
        field["required"],
        serde_json::json!(["key", "title", "type"]),
        "a custom field names its key"
    );
    assert_eq!(properties["defaults"]["type"], "object");
    assert!(
        properties["defaults"]["description"]
            .as_str()
            .is_some_and(|d| d.contains("non-secret")),
        "defaults schema documents non-secret pre-filling"
    );
    assert_eq!(properties["ephemeral_only"]["type"], "boolean");
    assert!(
        properties["ephemeral_only"]["description"]
            .as_str()
            .is_some_and(|d| d.contains("OTP") && d.contains("Never saved")),
        "ephemeral_only schema documents one-time codes"
    );
    assert_eq!(
        field["properties"]["format"]["enum"],
        serde_json::json!([
            "uri",
            "email",
            "multiline",
            "one_time_code",
            "card_number",
            "plain_secret"
        ])
    );
    assert!(
        field["properties"]["format"]["description"]
            .as_str()
            .is_some_and(|d| d.contains("one_time_code") && d.contains("plain_secret")),
        "format schema documents one_time_code and plain_secret"
    );
    assert!(
        field["properties"]["x-secret"]["description"]
            .as_str()
            .is_some_and(|d| d.contains("OTP")),
        "x-secret schema documents marking OTP/secret fields"
    );
    assert!(
        properties["template"]["description"]
            .as_str()
            .is_some_and(|d| d.contains("contact") && d.contains("phone")),
        "template schema steers plain contact details to the contact template"
    );
    assert!(
        field["properties"]["x-secret"]["description"]
            .as_str()
            .is_some_and(|d| d.contains("Leave false") && d.contains("government ID")),
        "x-secret schema separates ordinary readable details from secrets and IDs"
    );
    assert!(
        properties["defaults"]["description"]
            .as_str()
            .is_some_and(|d| d.contains("name") && d.contains("phone")),
        "defaults schema names ordinary readable prefill examples"
    );
    assert_eq!(
        spec.parameters["required"],
        serde_json::json!(["label", "purpose"]),
        "kind defaults to secret and name is optional for ephemeral_only requests"
    );
}

#[test]
fn ephemeral_only_and_blind_secret_typing_calls_parse_strictly() {
    let otp = serde_json::json!({
        "label": "Amazon verification code",
        "purpose": "Enter the 6-digit code sent to your phone.",
        "ephemeral_only": true,
        "schema": {
            "type": "object",
            "fields": [
                {
                    "key": "code",
                    "title": "Verification code",
                    "type": "string",
                    "format": "one_time_code",
                    "x-secret": true
                }
            ],
            "required": ["code"]
        }
    });
    assert!(matches!(
        parse(REQUEST_CREDENTIAL, &otp.to_string()).unwrap(),
        Call::Vault(VaultCall::Request {
            kind: VaultKind::Secret,
            name: None,
            ephemeral_only: true,
            schema: Some(_),
            ..
        })
    ));
    // Non-ephemeral requests still require `name`.
    assert!(
        parse(
            REQUEST_CREDENTIAL,
            r#"{"label":"API key","purpose":"Call API"}"#
        )
        .is_err()
    );
    // `screen_act` parses `type_secret` into a Space-resolved ScreenStep.
    let batch = parse(
        SCREEN_ACT,
        r#"{"actions":[{"kind":"left_click","x":120,"y":240},{"kind":"type_secret","entry":"amazon-login","field":"password"}]}"#,
    )
    .unwrap();
    assert!(matches!(
        batch,
        Call::Space(SpaceCall::ScreenAct(ScreenBatch { commands, .. }))
            if commands.len() == 2
                && matches!(
                    &commands[1],
                    super::ScreenStep::TypeSecret { entry, field }
                        if entry == "amazon-login" && field.as_deref() == Some("password")
                )
    ));
    // `app_type_secret` parses target, entry, and optional field.
    let app = parse(
        super::APP_TYPE_SECRET,
        r#"{"target":"e42","entry":"amazon-login","field":"password"}"#,
    )
    .unwrap();
    assert!(matches!(
        app,
        Call::Space(SpaceCall::AppTypeSecret { target, entry, field })
            if target == "e42" && entry == "amazon-login" && field.as_deref() == Some("password")
    ));
    // Reject missing or empty entry on secret typing tools.
    assert!(
        parse(
            SCREEN_ACT,
            r#"{"actions":[{"kind":"type_secret","entry":"  "}]}"#
        )
        .is_err()
    );
    assert!(parse(super::APP_TYPE_SECRET, r#"{"target":"e42","entry":""}"#).is_err());
}

#[test]
fn a_vault_call_keeps_its_schema() {
    // Every Vault tool refuses a field it does not declare, and a request
    // refuses an unknown kind. The Space reads the refusal as the answer.
    assert!(
        parse(
            REQUEST_CREDENTIAL,
            r#"{"label":"x","purpose":"y","kind":"password","name":"n"}"#
        )
        .is_err()
    );
    assert!(
        parse(
            REQUEST_CREDENTIAL,
            r#"{"label":"x","purpose":"y","kind":"secret"}"#
        )
        .is_err()
    );
    assert!(
        parse(
            REQUEST_CREDENTIAL,
            r#"{"label":"x","purpose":"y","kind":"secret","name":"n","surprise":1}"#
        )
        .is_err()
    );
    assert!(
        parse(
            REQUEST_CREDENTIAL,
            r#"{"label":"x","purpose":"y","kind":"secret","name":"n","replace":"yes"}"#
        )
        .is_err()
    );
    assert!(parse(LIST_CREDENTIALS, r#"{"name":"n"}"#).is_err());
    assert!(parse(LIST_CREDENTIALS, "not json").is_err());
    assert!(parse(DELETE_CREDENTIAL, "{}").is_err());
    assert!(parse(DELETE_CREDENTIAL, r#"{"name":1}"#).is_err());
}

#[test]
fn a_vault_answer_names_the_entries() {
    assert_eq!(
        request_output("site-api-key"),
        "Saved the Vault entry \"site-api-key\". Its value never enters this conversation."
    );
    assert_eq!(list_output(&[]), "The Vault holds no entry you may use.");

    // An entry with no template is the single-value secret entry, and its
    // name derives its variable.
    let legacy = ListedCredential {
        name: "site-api-key".to_owned(),
        label: "Deploy key".to_owned(),
        template: None,
        hint: "Push the release".to_owned(),
        values: BTreeMap::new(),
        variables: vec![VaultVariable {
            field: "value".to_owned(),
            variable: "SITE_API_KEY".to_owned(),
            file: false,
        }],
    };
    // The listing renders values by key and delivery by variable, whatever
    // order the Space collected them in.
    let ssh = ListedCredential {
        name: "prod-bastion".to_owned(),
        label: "Production bastion".to_owned(),
        template: Some(VaultTemplate::Ssh),
        hint: "Reach the staging host".to_owned(),
        values: BTreeMap::from([
            ("username".to_owned(), serde_json::json!("ubuntu")),
            ("host".to_owned(), serde_json::json!("10.0.1.5")),
            ("port".to_owned(), serde_json::json!(22)),
        ]),
        variables: vec![
            VaultVariable {
                field: "private_key".to_owned(),
                variable: "PROD_BASTION_PRIVATE_KEY_FILE".to_owned(),
                file: true,
            },
            VaultVariable {
                field: "passphrase".to_owned(),
                variable: "PROD_BASTION_PASSPHRASE".to_owned(),
                file: false,
            },
        ],
    };
    assert_eq!(
        list_output(&[legacy.clone(), ssh.clone()]),
        concat!(
            "The Vault holds these entries you may use:\n",
            "- site-api-key (secret): Deploy key — Push the release\n",
            "  env: SITE_API_KEY\n",
            "- prod-bastion (ssh): Production bastion — Reach the staging host\n",
            "  values: host=\"10.0.1.5\", port=22, username=\"ubuntu\"\n",
            "  env: PROD_BASTION_PASSPHRASE\n",
            "  file_env: PROD_BASTION_PRIVATE_KEY_FILE",
        )
    );
    // A label and a hint are each optional; a missing one leaves no
    // dangling separator.
    let entry = |label: &str, hint: &str| ListedCredential {
        name: "entry".to_owned(),
        label: label.to_owned(),
        hint: hint.to_owned(),
        ..ListedCredential::default()
    };
    let header = "The Vault holds these entries you may use:";
    assert_eq!(
        list_output(&[entry("Title", "Use it")]),
        format!("{header}\n- entry (secret): Title — Use it")
    );
    assert_eq!(
        list_output(&[entry("", "Use it")]),
        format!("{header}\n- entry (secret): Use it")
    );
    assert_eq!(
        list_output(&[entry("Title", "")]),
        format!("{header}\n- entry (secret): Title")
    );
    assert_eq!(
        list_output(&[entry("", "")]),
        format!("{header}\n- entry (secret)")
    );
    assert_eq!(
        granted_output(&legacy),
        concat!(
            "The Vault entry \"site-api-key\" is saved and authorized.\n",
            "env: SITE_API_KEY\n",
            "Its secret values never enter this conversation.",
        )
    );
    assert_eq!(
        granted_output(&ssh),
        concat!(
            "The Vault entry \"prod-bastion\" is saved and authorized.\n",
            "values: host=\"10.0.1.5\", port=22, username=\"ubuntu\"\n",
            "env: PROD_BASTION_PASSPHRASE\n",
            "file_env: PROD_BASTION_PRIVATE_KEY_FILE\n",
            "Its secret values never enter this conversation.",
        )
    );
}

#[test]
fn the_process_tools_are_offered_and_bounded() {
    let declared = specs();
    // Every Run pays for these five schemas in its prompt. Keep their
    // combined wire size small: the descriptions say what the Model needs
    // and leave the platform detail to the user docs.
    let costs: Vec<(&str, usize)> = declared
        .iter()
        .filter(|spec| PROCESS_NAMES.contains(&spec.name.as_str()))
        .map(|spec| {
            (
                spec.name.as_str(),
                serde_json::to_string(spec)
                    .expect("a schema serializes")
                    .len(),
            )
        })
        .collect();
    let cost: usize = costs.iter().map(|(_, size)| size).sum();
    assert!(
        cost <= 3_140,
        "the five process schemas cost {cost} characters: {costs:?}"
    );
    for name in PROCESS_NAMES {
        assert!(
            declared.iter().any(|spec| spec.name == *name),
            "{name} is offered"
        );
    }
    let start = parse(
        PROCESS_START,
        r#"{"command":"npm run dev","cwd":"worktrees/feat","pty":true}"#,
    )
    .unwrap();
    let Call::Process(neha::computer::ProcessCall::Start {
        cwd, pty, wait_ms, ..
    }) = start
    else {
        panic!("a start parses");
    };
    assert_eq!(cwd.as_deref(), Some("worktrees/feat"));
    assert!(pty, "the terminal flag reaches the call");
    assert_eq!(wait_ms, 1_000, "a start waits one second by default");
    assert!(
        parse(PROCESS_START, r#"{"command":"ls","cwd":"  "}"#).is_err(),
        "a blank cwd is refused"
    );
    // A wait over the cap is clamped, never refused for a legal call.
    let read = parse(
        PROCESS_READ,
        r#"{"session_id":"process-1","wait_ms":600000,"wait_for_exit":true}"#,
    )
    .unwrap();
    let Call::Process(neha::computer::ProcessCall::Read {
        stdout_cursor,
        stderr_cursor,
        wait_ms,
        wait_for_exit,
        ..
    }) = read
    else {
        panic!("a read parses");
    };
    assert_eq!(stdout_cursor, None);
    assert_eq!(stderr_cursor, None);
    assert_eq!(wait_ms, MAX_PROCESS_WAIT_MS);
    assert!(wait_for_exit);
    let explicit_read = parse(
        PROCESS_READ,
        r#"{"session_id":"process-1","stdout_cursor":42,"stderr_cursor":7}"#,
    )
    .unwrap();
    let Call::Process(neha::computer::ProcessCall::Read {
        stdout_cursor,
        stderr_cursor,
        ..
    }) = explicit_read
    else {
        panic!("an explicit cursor read parses");
    };
    assert_eq!(stdout_cursor, Some(42));
    assert_eq!(stderr_cursor, Some(7));
    // A write is text or one signal, exactly.
    assert!(
        parse(
            PROCESS_WRITE,
            r#"{"session_id":"process-1","input":"yes\n","signal":"interrupt"}"#
        )
        .is_err(),
        "a write cannot carry both"
    );
    assert!(
        parse(PROCESS_WRITE, r#"{"session_id":"process-1"}"#).is_err(),
        "a write needs text or a signal"
    );
    let signal = parse(
        PROCESS_WRITE,
        r#"{"session_id":"process-1","signal":"eof"}"#,
    );
    assert!(signal.is_ok(), "{signal:?}");
    // Bounds a refusal can name.
    let long = "x".repeat(MAX_PROCESS_INPUT_BYTES + 1);
    let oversized = parse(
        PROCESS_WRITE,
        &serde_json::json!({"session_id": "process-1", "input": long}).to_string(),
    );
    assert!(oversized.is_err(), "an oversized write is refused");
    assert!(
        parse(PROCESS_READ, r#"{"session_id":""}"#).is_err(),
        "a read needs a session"
    );
    let list = parse(PROCESS_LIST, "{}");
    assert!(matches!(
        list,
        Ok(Call::Process(neha::computer::ProcessCall::List))
    ));
    let stop = parse(PROCESS_STOP, r#"{"session_id":"process-1"}"#);
    assert!(stop.is_ok(), "{stop:?}");
    // The optional target Computer travels beside the call, not inside it.
    let targeted = parse(
        PROCESS_START,
        r#"{"computer":"cmp_1","command":"make","wait_ms":0}"#,
    );
    assert!(targeted.is_ok(), "{targeted:?}");
}

#[test]
fn a_background_start_carries_its_ownership_hints_and_watch() {
    let start = parse(
        PROCESS_START,
        r#"{"command":"codex exec build","pty":true,"background":true,"label":"Codex build","watch_idle_secs":30,"watch_max_secs":900}"#,
    )
    .unwrap();
    let Call::Process(neha::computer::ProcessCall::Start {
        background,
        label,
        notify_on_exit,
        watch_idle_secs,
        watch_max_secs,
        ..
    }) = start
    else {
        panic!("a background start parses");
    };
    assert!(background);
    assert_eq!(label.as_deref(), Some("Codex build"));
    assert!(
        notify_on_exit,
        "a background process notifies its Conversation by default"
    );
    assert_eq!(watch_idle_secs, Some(30));
    assert_eq!(watch_max_secs, Some(900));

    // Omitting `background` while passing a background-only hook promotes the
    // start to background rather than forcing a wasted retry.
    for arguments in [
        r#"{"command":"make","notify_on_exit":true}"#,
        r#"{"command":"make","watch_idle_secs":10}"#,
    ] {
        let Call::Process(neha::computer::ProcessCall::Start { background, .. }) =
            parse(PROCESS_START, arguments).expect("background hook infers background=true")
        else {
            panic!("expected process_start");
        };
        assert!(background, "inferred background for {arguments}");
    }

    // Explicit `background: false` with background-only hooks, or
    // `watch_max_secs` without `watch_idle_secs`, is still refused.
    for arguments in [
        r#"{"command":"make","background":false,"notify_on_exit":true}"#,
        r#"{"command":"make","background":false,"watch_idle_secs":10}"#,
        r#"{"command":"make","background":false,"watch_max_secs":600}"#,
        r#"{"command":"make","watch_max_secs":600}"#,
    ] {
        assert!(
            parse(PROCESS_START, arguments).is_err(),
            "a contradictory or incomplete start refuses background-only arguments: {arguments}"
        );
    }

    // A start's watch has no armed watch to disarm, so the schema's lower
    // bound is a refusal, not a clamp.
    for secs in [0, 1, 4, 301] {
        let arguments = serde_json::json!({
            "command": "make",
            "background": true,
            "watch_idle_secs": secs,
        })
        .to_string();
        assert!(
            parse(PROCESS_START, &arguments).is_err(),
            "a start refuses watch_idle_secs {secs}"
        );
    }
    for secs in [MIN_PROCESS_WATCH_IDLE_SECS, MAX_PROCESS_WATCH_IDLE_SECS] {
        let arguments = serde_json::json!({
            "command": "make",
            "background": true,
            "watch_idle_secs": secs,
        })
        .to_string();
        let start = parse(PROCESS_START, &arguments).expect("a legal window parses");
        let Call::Process(neha::computer::ProcessCall::Start {
            watch_idle_secs, ..
        }) = start
        else {
            panic!("a start parses");
        };
        assert_eq!(watch_idle_secs, Some(secs));
    }
    // An upper bound without a window would silently do nothing.
    assert!(
        parse(
            PROCESS_START,
            r#"{"command":"make","background":true,"watch_max_secs":600}"#
        )
        .is_err(),
        "watch_max_secs needs watch_idle_secs"
    );
}

#[test]
fn a_process_label_drops_control_and_bidi_text() {
    let start = parse(
        PROCESS_START,
        &serde_json::json!({
            "command": "sleep 1",
            "background": true,
            "label": "a\u{202e}b\u{0007}c",
        })
        .to_string(),
    )
    .unwrap();
    let Call::Process(neha::computer::ProcessCall::Start { label, .. }) = start else {
        panic!("a start parses");
    };
    assert_eq!(label.as_deref(), Some("abc"));
    // A label of only invisible characters is no label at all.
    let blank = parse(
        PROCESS_START,
        r#"{"command":"sleep 1","background":true,"label":"\u0007\u202e"}"#,
    )
    .unwrap();
    let Call::Process(neha::computer::ProcessCall::Start { label, .. }) = blank else {
        panic!("a start parses");
    };
    assert_eq!(label, None);
    // The bound is characters, and it truncates instead of refusing.
    let long = "é".repeat(MAX_PROCESS_LABEL_CHARS + 10);
    let start = parse(
        PROCESS_START,
        &serde_json::json!({"command": "sleep 1", "background": true, "label": long}).to_string(),
    )
    .unwrap();
    let Call::Process(neha::computer::ProcessCall::Start { label, .. }) = start else {
        panic!("a start parses");
    };
    assert_eq!(
        label.as_deref().map(|label| label.chars().count()),
        Some(MAX_PROCESS_LABEL_CHARS)
    );
}

#[test]
fn a_screen_read_names_no_cursor_and_returns_at_once_when_rearming() {
    let screen = parse(
        PROCESS_READ,
        r#"{"session_id":"process-1","view":"screen","watch_idle_secs":20}"#,
    )
    .unwrap();
    let Call::Process(neha::computer::ProcessCall::Read {
        view,
        wait_ms,
        watch_idle_secs,
        stdout_cursor,
        ..
    }) = screen
    else {
        panic!("a screen read parses");
    };
    assert_eq!(view, neha::computer::ProcessReadView::Screen);
    assert_eq!(stdout_cursor, None);
    assert_eq!(watch_idle_secs, Some(20));
    assert_eq!(wait_ms, 0, "arming a watch answers at once");
    assert!(
        parse(
            PROCESS_READ,
            r#"{"session_id":"process-1","view":"screen","stdout_cursor":10}"#
        )
        .is_err(),
        "a screen read cannot name a cursor"
    );
    assert!(
        parse(
            PROCESS_READ,
            r#"{"session_id":"process-1","view":"screen","wait_for_exit":true}"#
        )
        .is_err(),
        "a screen read cannot wait for exit"
    );
    assert!(
        parse(PROCESS_READ, r#"{"session_id":"process-1","view":"raw"}"#).is_err(),
        "the view is stream or screen"
    );
    // Zero disarms; it is not clamped up to the floor.
    let disarm = parse(
        PROCESS_READ,
        r#"{"session_id":"process-1","view":"screen","watch_idle_secs":0}"#,
    )
    .unwrap();
    let Call::Process(neha::computer::ProcessCall::Read {
        watch_idle_secs, ..
    }) = disarm
    else {
        panic!("a disarm parses");
    };
    assert_eq!(watch_idle_secs, Some(0));
}

#[test]
fn a_conversation_read_is_a_snapshot_and_keeps_stream_as_the_default_view() {
    let default = parse(PROCESS_READ, r#"{"session_id":"process-1"}"#).unwrap();
    let Call::Process(neha::computer::ProcessCall::Read { view, .. }) = default else {
        panic!("a read parses");
    };
    assert_eq!(
        view,
        neha::computer::ProcessReadView::Stream,
        "omitting view keeps the stream default"
    );

    let conversation = parse(
        PROCESS_READ,
        r#"{"session_id":"process-1","view":"conversation","watch_idle_secs":20}"#,
    )
    .unwrap();
    let Call::Process(neha::computer::ProcessCall::Read {
        view,
        wait_ms,
        watch_idle_secs,
        stdout_cursor,
        stderr_cursor,
        wait_for_exit,
        ..
    }) = conversation
    else {
        panic!("a conversation read parses");
    };
    assert_eq!(view, neha::computer::ProcessReadView::Conversation);
    assert_eq!(stdout_cursor, None);
    assert_eq!(stderr_cursor, None);
    assert!(!wait_for_exit);
    assert_eq!(watch_idle_secs, Some(20));
    assert_eq!(wait_ms, 0, "a conversation read answers at once");
    for arguments in [
        r#"{"session_id":"process-1","view":"conversation","stdout_cursor":10}"#,
        r#"{"session_id":"process-1","view":"conversation","stderr_cursor":1}"#,
        r#"{"session_id":"process-1","view":"conversation","wait_for_exit":true}"#,
    ] {
        assert!(
            parse(PROCESS_READ, arguments).is_err(),
            "a conversation read refuses cursors and wait_for_exit: {arguments}"
        );
    }

    let spec = specs()
        .into_iter()
        .find(|spec| spec.name == PROCESS_READ)
        .expect("process_read is offered");
    assert!(
        spec.parameters["properties"]["view"]["enum"]
            .as_array()
            .unwrap()
            .iter()
            .any(|view| view == "conversation"),
        "the schema offers the conversation view"
    );
}

#[test]
fn the_target_computer_is_not_part_of_the_action() {
    // The target travels beside the action for the Space's router; each
    // tool parses the arguments it always parsed.
    for (name, arguments) in [
        (SHELL, r#"{"computer":"cmp_1","command":"pwd"}"#),
        (READ_FILE, r#"{"computer":"cmp_1","path":"/tmp/a"}"#),
        (
            WRITE_FILE,
            r#"{"computer":"cmp_1","path":"/tmp/a","content":"x"}"#,
        ),
        (LIST_FILES, r#"{"computer":"cmp_1","path":"/tmp"}"#),
        (APP_NAMES[0], r#"{"computer":"cmp_1"}"#),
    ] {
        assert!(action(name, arguments).is_ok(), "{name}");
    }
    let script = parse(
        RUN_SKILL_SCRIPT,
        r#"{"computer":"cmp_1","skill":"s","script":"a.sh","arguments":[]}"#,
    );
    assert!(script.is_ok(), "{script:?}");
    // A tool that does not take a target keeps refusing the extra key.
    assert!(action(SCREENSHOT, r#"{"computer":"cmp_1"}"#).is_err());
    assert!(
        action(
            super::BROWSER_NAVIGATE,
            r#"{"computer":"cmp_1","url":"https://example.com"}"#
        )
        .is_err()
    );
    assert!(action(REQUEST_CONTROL, r#"{"computer":"cmp_1","reason":"x"}"#).is_err());
}

#[test]
fn built_in_tool_names_are_unique_snake_case_and_never_alias_mcp() {
    let mut all_names = std::collections::BTreeSet::new();
    for name in NAMES
        .iter()
        .copied()
        .chain(super::SUBAGENT_NAMES.iter().copied())
        .chain(std::iter::once(REQUEST_CONTROL))
    {
        assert!(
            all_names.insert(name),
            "duplicate built-in tool name: {name}"
        );
        assert!(!name.is_empty(), "empty built-in tool name");
        assert!(
            !name.starts_with("mcp_"),
            "built-in tool must not use mcp_ prefix: {name}"
        );
        assert!(
            name.bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
                && name.as_bytes()[0].is_ascii_lowercase(),
            "built-in tool must be lowercase snake_case: {name}"
        );
    }
    // Every sub-table and offered ToolSpec must belong to the registered set.
    for group in [
        super::SCREEN_NAMES.as_slice(),
        super::BROWSER_NAMES.as_slice(),
        super::APP_NAMES.as_slice(),
        super::PROCESS_NAMES,
        super::SUBAGENT_NAMES,
        super::SPACE_MANAGEMENT_NAMES.as_slice(),
        super::RECORD_NAMES.as_slice(),
        super::CREDENTIAL_NAMES.as_slice(),
        super::AUTOMATION_NAMES.as_slice(),
        super::DOCUMENT_NAMES.as_slice(),
        super::GROUP_NAMES.as_slice(),
        super::CANVAS_NAMES.as_slice(),
    ] {
        for name in group {
            assert!(
                all_names.contains(name),
                "tool missing from registered built-in set: {name}"
            );
        }
    }
    for spec in super::specs()
        .into_iter()
        .chain(super::screen_specs())
        .chain(super::browser_specs())
        .chain(super::app_specs())
        .chain(super::subagent_specs())
        .chain(super::multi_computer_specs())
        .chain(super::space_management_specs())
        .chain(super::automation_specs())
        .chain(super::document_specs())
        .chain(std::iter::once(super::load_tools_spec()))
        .chain(std::iter::once(super::control_request_spec()))
        .chain(std::iter::once(super::present_action_spec()))
        .chain(std::iter::once(super::skill_save_spec()))
    {
        assert!(
            all_names.contains(spec.name.as_str()),
            "offered ToolSpec missing from registered built-in set: {}",
            spec.name
        );
    }
}

#[test]
fn skill_and_transfer_file_normalize_empty_optional_identifiers() {
    for arguments in [
        r#"{"name":"coding"}"#,
        r#"{"name":" coding ","reference":""}"#,
        r#"{"name":"coding","reference":"   "}"#,
        r#"{"name":"coding","reference":null}"#,
    ] {
        assert_eq!(
            parse(SKILL, arguments).unwrap(),
            Call::Space(SpaceCall::Skill {
                name: "coding".to_owned(),
                reference: None,
            }),
            "empty or omitted reference loads the main skill body: {arguments}"
        );
    }
    assert_eq!(
        parse(SKILL, r#"{"name":"coding","reference":" dsh.md "}"#).unwrap(),
        Call::Space(SpaceCall::Skill {
            name: "coding".to_owned(),
            reference: Some("dsh.md".to_owned()),
        })
    );
    assert_eq!(
        parse(
            TRANSFER_FILE,
            r#"{"from_computer":"","from_path":"a.txt","to_computer":"  ","to_path":"b.txt"}"#,
        )
        .unwrap(),
        Call::Space(SpaceCall::TransferFile(super::TransferFileCall {
            from_computer: None,
            from_path: "a.txt".to_owned(),
            to_computer: None,
            to_path: "b.txt".to_owned(),
        }))
    );
}

#[test]
fn read_file_validates_offset_and_limit_bounds() {
    assert_eq!(
        action(READ_FILE, r#"{"path":"notes.txt"}"#).unwrap(),
        Action::ReadFile {
            path: "notes.txt".to_owned(),
            offset: None,
            limit: None,
        }
    );
    assert_eq!(
        action(READ_FILE, r#"{"path":"notes.txt","offset":1,"limit":2000}"#).unwrap(),
        Action::ReadFile {
            path: "notes.txt".to_owned(),
            offset: Some(1),
            limit: Some(2000),
        }
    );
    for invalid in [
        r#"{"path":"notes.txt","offset":0}"#,
        r#"{"path":"notes.txt","offset":-5}"#,
        r#"{"path":"notes.txt","limit":0}"#,
        r#"{"path":"notes.txt","limit":-1}"#,
        r#"{"path":"notes.txt","limit":2001}"#,
    ] {
        assert!(action(READ_FILE, invalid).is_err(), "{invalid}");
    }
}

#[test]
fn edit_file_parses_valid_calls_and_rejects_invalid_ones() {
    assert!(is_computer(super::EDIT_FILE));
    assert!(super::offers_computer_parameter(super::EDIT_FILE));
    assert_eq!(
        action(
            super::EDIT_FILE,
            r#"{"computer":"cmp_1","path":"a.rs","old_string":"foo","new_string":"bar"}"#,
        )
        .unwrap(),
        Action::EditFile {
            path: "a.rs".to_owned(),
            old_string: "foo".to_owned(),
            new_string: "bar".to_owned(),
            replace_all: false,
        }
    );
    assert_eq!(
        action(
            super::EDIT_FILE,
            r#"{"path":"a.rs","old_string":"foo","new_string":"","replace_all":true}"#,
        )
        .unwrap(),
        Action::EditFile {
            path: "a.rs".to_owned(),
            old_string: "foo".to_owned(),
            new_string: String::new(),
            replace_all: true,
        }
    );
    for invalid in [
        r#"{"path":"a.rs","old_string":"","new_string":"bar"}"#,
        r#"{"path":"a.rs","old_string":"same","new_string":"same"}"#,
        r#"{"path":"a.rs","old_string":"foo"}"#,
    ] {
        assert!(action(super::EDIT_FILE, invalid).is_err(), "{invalid}");
    }

    let mut tools = specs();
    super::strip_file_edit_window_tools(&mut tools);
    assert!(!tools.iter().any(|tool| tool.name == super::EDIT_FILE));
    let read = tools.iter().find(|tool| tool.name == READ_FILE).unwrap();
    let props = read.parameters["properties"].as_object().unwrap();
    assert!(!props.contains_key("offset"));
    assert!(!props.contains_key("limit"));
    let write = tools.iter().find(|tool| tool.name == WRITE_FILE).unwrap();
    assert!(!write.description.contains("edit_file"));
}

#[test]
fn app_tools_accept_and_strip_optional_computer_parameter() {
    for name in [super::APP_WINDOWS, super::APP_OBSERVE, super::APP_ACT] {
        assert!(
            super::offers_computer_parameter(name),
            "{name} takes optional computer"
        );
    }
    let mut specs = super::app_specs();
    for spec in &mut specs {
        super::with_computer_parameter(spec);
        assert!(
            spec.parameters["properties"]["computer"].is_object(),
            "{} schema carries computer",
            spec.name
        );
    }
    assert!(matches!(
        parse(super::APP_WINDOWS, r#"{"computer":"szf-work","query":"WeChat"}"#),
        Ok(Call::Computer(Action::Screen {
            command: ScreenCommand::AppWindows { query: Some(q) }
        })) if q == "WeChat"
    ));
    assert!(matches!(
        parse(
            super::APP_OBSERVE,
            r#"{"computer":"szf-work","app":"WeChat","screenshot":true}"#,
        ),
        Ok(Call::Computer(Action::Screen {
            command: ScreenCommand::AppObserve { app: Some(app), screenshot: true, .. }
        })) if app == "WeChat"
    ));
    assert!(matches!(
        parse(
            super::APP_ACT,
            r#"{"computer":"szf-work","app":"WeChat","actions":[{"kind":"activate"}]}"#,
        ),
        Ok(Call::Space(SpaceCall::AppAct(batch)))
            if batch.app.as_deref() == Some("WeChat") && batch.steps.len() == 1
    ));
}

#[test]
fn the_webhook_trigger_branch_appears_only_when_the_webhook_flag_is_on() {
    let off = automation_specs();
    let on = super::automation_specs_with(true);
    let schema = |specs: &[super::ToolSpec]| {
        let create = specs
            .iter()
            .find(|spec| spec.name == AUTOMATION_CREATE)
            .expect("the Automation create schema");
        let update = specs
            .iter()
            .find(|spec| spec.name == AUTOMATION_UPDATE)
            .expect("the Automation update schema");
        (
            create.parameters.to_string(),
            create.description.clone(),
            update.parameters.to_string(),
        )
    };
    let (create_off, description_off, update_off) = schema(&off);
    let (create_on, description_on, update_on) = schema(&on);
    assert!(!create_off.contains("\"webhook\""), "{create_off}");
    assert!(!update_off.contains("\"webhook\""), "{update_off}");
    assert!(create_on.contains("\"webhook\""), "{create_on}");
    assert!(update_on.contains("\"webhook\""), "{update_on}");
    assert!(create_on.contains("\"standard_webhooks\""), "{create_on}");
    assert!(!description_off.contains("Webhook"), "{description_off}");
    assert!(description_on.contains("ask for, accept, or return a secret"));
    assert!(description_on.contains("Settings → Automations"));

    let Call::Space(SpaceCall::Automation(AutomationCall::Create { when, .. })) = parse(
        AUTOMATION_CREATE,
        r#"{"name":"external event","prompt":"Summarize it.","when":{"kind":"webhook","auth_mode":"standard_webhooks"}}"#,
    )
    .expect("the webhook trigger parses")
    else {
        panic!("expected an Automation create call");
    };
    assert!(matches!(
        when,
        neha::record::AutomationTrigger::Webhook(neha::record::AutomationWebhook {
            auth_mode: neha::record::WebhookAuthMode::StandardWebhooks
        })
    ));
}

#[test]
fn task_fail_normalizes_and_bounds_reason() {
    let fail_spec = specs()
        .into_iter()
        .find(|spec| spec.name == TASK_FAIL)
        .expect("task_fail tool spec");
    assert_eq!(
        fail_spec.parameters["properties"]["reason"]["minLength"],
        serde_json::json!(1)
    );
    assert_eq!(
        fail_spec.parameters["properties"]["reason"]["maxLength"],
        serde_json::json!(neha::record::MAX_TASK_REASON_CHARS)
    );

    let task = Id::new();
    let trimmed = parse(
        TASK_FAIL,
        &serde_json::json!({"task": task, "reason": "  build timed out  "}).to_string(),
    )
    .expect("valid task_fail reason trims cleanly");
    assert_eq!(
        trimmed,
        Call::Space(SpaceCall::Task(super::TaskCall::Fail {
            task,
            reason: Some("build timed out".to_owned()),
        }))
    );

    let absent = parse(TASK_FAIL, &serde_json::json!({"task": task}).to_string())
        .expect("task_fail allows omitted reason");
    assert_eq!(
        absent,
        Call::Space(SpaceCall::Task(super::TaskCall::Fail {
            task,
            reason: None,
        }))
    );

    for invalid in [
        "   ".to_owned(),
        "line1\nline2".to_owned(),
        "x".repeat(neha::record::MAX_TASK_REASON_CHARS + 1),
    ] {
        assert!(
            parse(
                TASK_FAIL,
                &serde_json::json!({"task": task, "reason": invalid}).to_string(),
            )
            .is_err(),
            "task_fail must reject invalid reason {invalid:?}"
        );
    }
}
