//! Shared fixtures and helpers for command-family tests.

pub(super) use super::super::fixtures::*;
use super::super::*;
pub(super) use crate::config::PluginsConfig;
pub(super) use neha::error::ErrorCode;
pub(super) use neha::id::Id;
pub(super) use neha::memory::{MemoryKind, MemoryScope, MemorySourceKind};
pub(super) use neha::record::{
    Author, Event, EventDraft, EventKind, KIND_VERSION, MemoryAdded, SkillLibrary,
};
pub(super) use neha::seq::Seq;
pub(super) use neha::time::Timestamp;
pub(super) use neha::vault::{MAX_ENTRIES as MAX_VAULT_ENTRIES, VaultBots, VaultKind};
pub(super) use neha_loop::Recorder;
pub(super) use neha_record::state::{AccessView, ModelView, ProviderView, VaultView};
pub(super) use neha_record_sql::store::AppendRequest;
pub(super) use serde_json::{Value, json};
pub(super) use std::collections::HashMap;
pub(super) use std::sync::Mutex;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

pub(super) fn event(
    kind: EventKind,
    author: Author,
    acting: Option<Id>,
    data: serde_json::Value,
    seq: i64,
) -> Event {
    Event {
        seq: Seq::from_i64(seq).unwrap(),
        kind,
        version: KIND_VERSION,
        at: Timestamp::from_microseconds(0).unwrap(),
        author,
        acting,
        command: Some(Id::new()),
        data,
    }
}

/// Applies a run whose first step completed and whose second step may
/// have been recorded before the Space stopped.
#[allow(clippy::type_complexity)]
pub(super) fn recovering_state(
    first_calls: serde_json::Value,
    first_actions: &[(Id, &str, serde_json::Value)],
    second: Option<(serde_json::Value, Vec<(Id, &str, serde_json::Value, bool)>)>,
) -> (neha_record::state::ReplayState, neha_record::state::RunView) {
    let user = Id::new();
    let bot = Id::new();
    let computer = Id::new();
    let chat = Id::new();
    let message = Id::new();
    let run = Id::new();
    let command = Id::new();
    let bot_author = Author::Bot(bot);
    let first_call_count = first_calls.as_array().map_or(0, Vec::len);
    let mut events = vec![
        event(
            EventKind::UserJoined,
            Author::User(user),
            None,
            json!({"display_name": "Ada", "is_admin": true}),
            1,
        ),
        event(
            EventKind::ComputerCreated,
            Author::User(user),
            None,
            json!({"computer": computer, "owner": user, "kind": "hosted", "workspace": "/tmp/workspace"}),
            2,
        ),
        event(
            EventKind::BotCreated,
            Author::User(user),
            None,
            json!({"bot": bot, "owner": user, "name": "Scout", "computer": computer, "chat": chat}),
            3,
        ),
        event(
            EventKind::ChatCreated,
            Author::User(user),
            None,
            json!({"chat": chat, "owner": user, "bot": bot}),
            4,
        ),
        event(
            EventKind::MessageAdded,
            Author::User(user),
            Some(user),
            json!({"message": message, "chat": chat, "text": "go", "run": run}),
            5,
        ),
        event(
            EventKind::RunQueued,
            bot_author,
            Some(user),
            json!({"run": run, "chat": chat, "bot": bot, "command": command, "message": message}),
            6,
        ),
        event(
            EventKind::RunStarted,
            bot_author,
            Some(user),
            json!({"run": run, "chat": chat, "bot": bot, "command": command, "message": message}),
            7,
        ),
        event(
            EventKind::RunReply,
            bot_author,
            Some(user),
            json!({"run": run, "step": 1, "content": "first", "calls": first_calls.clone(), "usage": null}),
            8,
        ),
    ];
    let mut seq = 9;
    for (action, tool, arguments) in first_actions {
        events.push(event(
            EventKind::ActionStarted,
            bot_author,
            Some(user),
            json!({"run": run, "step": 1, "action": action, "tool": tool, "arguments": arguments}),
            seq,
        ));
        seq += 1;
        events.push(event(
            EventKind::ActionFinished,
            bot_author,
            Some(user),
            json!({"run": run, "step": 1, "action": action, "tool": tool, "status": "succeeded", "output": "ok"}),
            seq,
        ));
        seq += 1;
    }
    events.push(event(
        EventKind::RunStep,
        bot_author,
        Some(user),
        json!({"run": run, "step": 1, "tool_calls": first_call_count}),
        seq,
    ));
    seq += 1;
    if let Some((second_calls, second_actions)) = second {
        let refused: Vec<bool> = second_calls
            .as_array()
            .map(|calls| {
                calls
                    .iter()
                    .map(|call| !call["refused"].is_null())
                    .collect()
            })
            .unwrap_or_default();
        events.push(event(
            EventKind::RunReply,
            bot_author,
            Some(user),
            json!({"run": run, "step": 2, "content": "second", "calls": second_calls, "usage": null}),
            seq,
        ));
        seq += 1;
        for (index, (action, tool, arguments, finished)) in second_actions.into_iter().enumerate() {
            events.push(event(
                EventKind::ActionStarted,
                bot_author,
                Some(user),
                json!({"run": run, "step": 2, "action": action, "tool": tool, "arguments": arguments}),
                seq,
            ));
            seq += 1;
            if finished {
                // A refused call never ran; the loop recorded the refusal
                // as its failed action so the Model could read it.
                let (status, output) = if refused.get(index).copied().unwrap_or(false) {
                    ("failed", "the tool is not offered")
                } else {
                    ("succeeded", "ok")
                };
                events.push(event(
                    EventKind::ActionFinished,
                    bot_author,
                    Some(user),
                    json!({"run": run, "step": 2, "action": action, "tool": tool, "status": status, "output": output}),
                    seq,
                ));
                seq += 1;
            }
        }
    }
    let mut state = neha_record::state::ReplayState::default();
    for event in &events {
        state.apply(event).expect("the fabricated record applies");
    }
    let run = state.runs.get(&run).expect("the run").clone();
    (state, run)
}

/// The request a run makes, as the memory prompt and the tools read it.
pub(super) fn pending(state: &State, bot: Id, chat: Id, acting: Id) -> PendingRun {
    let bot = state.bots[&bot].clone();
    let chat = state.chats[&chat].clone();
    PendingRun {
        subagent: None,
        input: None,
        locale: None,
        run: Id::new(),
        chat: neha_record::state::ConversationView::Chat(chat),
        thread_id: None,
        bot: bot.clone(),
        computer: bot.computer,
        acting,
        message: Id::new(),
        command: Id::new(),
        allow_silent: false,
        origin: neha::record::RunOrigin::User,
        origin_attended: true,
        quiet: false,
        automation_command: None,
        cwd: None,
        cwd_configured: false,
        access: AccessView {
            read_grants: Vec::new(),
            full_access: false,
            grants: Vec::new(),
            cwd_writable: false,
            computers: Vec::new(),
        },
        once_grant: None,
        once_read_grant: None,
        model: ModelView {
            id: Id::new(),
            provider: Id::new(),
            name: "model".to_owned(),
            context_limit: 1000,
            max_output: 100,
            reads_images: false,
            thinks: false,
            tools: true,
            thinking: None,
            thinking_levels: Vec::new(),
            source: None,
            overrides: None,
            display_name: None,
            status: None,
            release_date: None,
            speech: None,
            metadata_unavailable: None,
            field_sources: None,
            pricing: None,
            scope: neha::usage::ProviderScope::Space,
            is_default: false,
            realtime: None,
        },
        provider: ProviderView {
            id: Id::new(),
            protocol: "chat_completions".to_owned(),
            base_url: "http://127.0.0.1:9/v1".to_owned(),
            vendor: None,
            metadata_vendor: None,
            discovery_mode: None,
            owner: None,
            scope: neha::usage::ProviderScope::Space,
            name: None,
            enabled: None,
        },
        api_key: "key".to_owned(),
        thinking: None,

        web_search: Default::default(),
        allowed_origins: Vec::new(),
    }
}

/// Builds the redacting runtime the fixture run's actions go through.
pub(super) fn vault_runtime<'a>(
    space: &'a TestSpace,
    (owner, bot, chat, run): (Id, Id, Id, Id),
    workspace: &std::path::Path,
) -> super::super::RedactingRuntime<'a> {
    let (access, computer, bot_name) = {
        let state = space.plane.state.read().unwrap();
        let request = pending(&state, bot, chat, owner);
        (
            request.access,
            state.bots[&bot].computer,
            request.bot.name.clone(),
        )
    };
    let log = super::super::RunLog {
        plane: space.deps().plane.as_ref(),
        deps: space.deps(),
        bot,
        acting: owner,
        run,
        chat,
        cwd: None,
        access,
        cards: std::sync::Arc::new(Mutex::new(HashMap::new())),
        card_locks: std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
        attempted: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        parts: super::super::PromptParts {
            bot_name,
            bot,
            chat,
            run,
            acting: owner,
            skills: String::new(),
            unavailable_mcps: Vec::new(),
            prerequisite_evidence: std::collections::HashMap::new(),
            capabilities: neha_bot::run::PromptCapabilities::default(),
            runtime: space.plane.bot_runtime.clone(),
        },
        history_cursors: Vec::new(),
    };
    static GROUPS: std::sync::OnceLock<super::super::GroupLocks> = std::sync::OnceLock::new();
    let groups = GROUPS.get_or_init(super::super::GroupLocks::default);
    super::super::RedactingRuntime {
        search_model: None,
        inner: std::sync::Arc::new(super::super::RunRuntime::Managed(
            neha_computer::LocalRuntime::new(workspace).unwrap(),
        )),
        secret: None,
        system_env: Vec::new(),
        computer,
        state: &space.plane.state,
        store: space.plane.store.backend(),
        blobs: &space.plane.blobs,
        bot,
        run,
        instructions_only: false,
        acting: owner,
        secrets: Some(&space.plane.secrets),
        groups,
        locks: space.plane.locks.as_ref(),
        deps: None,
        log: Some(log),
        mcp: super::super::McpCatalog::default(),
        screens: &space.plane.screens,
        standing_aside: Mutex::new(None),
        granted: Mutex::new(std::collections::HashMap::new()),
        last: Mutex::new(None),
        mcp_picture: Mutex::new(None),
        mcp_file_reservations: Mutex::new(Vec::new()),
        plane: None,
    }
}

/// Opens a Space with one owner, one Bot, one Chat, and one started run.
pub(super) async fn vault_recorder_space() -> (TestSpace, Id, Id, Id, Id) {
    let space = TestSpace::open().await;
    let owner = Id::new();
    let bot = Id::new();
    let computer = Id::new();
    let chat = Id::new();
    let run = Id::new();
    space
        .record(
            Id::new(),
            "vault-recorder",
            vec![
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(owner),
                    json!({"display_name": "Ada", "is_admin": true}),
                ),
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(owner),
                    json!({
                        "computer": computer,
                        "owner": owner,
                        "kind": "hosted",
                        "workspace": "/tmp/workspace",
                    }),
                ),
                EventDraft::new(
                    EventKind::BotCreated,
                    Author::User(owner),
                    json!({
                        "bot": bot,
                        "owner": owner,
                        "name": "Scout",
                        "computer": computer,
                        "chat": chat,
                    }),
                ),
                EventDraft::new(
                    EventKind::ChatCreated,
                    Author::User(owner),
                    json!({"chat": chat, "owner": owner, "bot": bot}),
                ),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({
                        "run": run,
                        "chat": chat,
                        "bot": bot,
                        "command": Id::new(),
                        "message": Id::new(),
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({
                        "run": run,
                        "chat": chat,
                        "bot": bot,
                        "command": Id::new(),
                        "message": Id::new(),
                    }),
                )
                .acting(owner),
            ],
            json!({}),
        )
        .await;
    (space, owner, bot, chat, run)
}

/// Records one plan write the projection accepts, and the reply whose call
/// asked for the list it writes.
#[allow(clippy::too_many_arguments)]
pub(super) fn push_plan(
    state: &mut State,
    bot: Id,
    run: Id,
    acting: Id,
    step: u32,
    call: &str,
    entries: Value,
    seq: i64,
) {
    state
        .apply(&event(
            EventKind::RunReply,
            Author::Bot(bot),
            Some(acting),
            json!({
                "run": run,
                "step": step,
                "content": null,
                "calls": [{
                    "call": call,
                    "tool": "plan",
                    "arguments": {"entries": entries.clone()},
                    "refused": null,
                }],
                "usage": null,
            }),
            seq,
        ))
        .unwrap();
    state
        .apply(&event(
            EventKind::RunPlanned,
            Author::Bot(bot),
            Some(acting),
            json!({"run": run, "step": step, "call": call, "entries": entries}),
            seq + 1,
        ))
        .unwrap();
}

pub(super) fn vault_recorder<'a>(
    space: &'a TestSpace,
    model: &'a dyn neha_bot::ports::BotModelPort,
    (owner, bot, chat, run): (Id, Id, Id, Id),
    calls: Vec<LoopCall>,
) -> super::super::RunRecorder<'a, 'a> {
    recorder_with(
        space,
        model,
        space.deps(),
        (owner, bot, chat, run),
        calls,
        None,
    )
}

/// Builds the Run recorder for an approval test that also holds a Vault-aware
/// reasoning scrubber and possibly its own review timeout.
#[allow(clippy::too_many_arguments)]
pub(super) fn review_recorder<'a>(
    space: &'a TestSpace,
    model: &'a dyn neha_bot::ports::BotModelPort,
    deps: &'a neha_bot::run::RunDeps,
    (owner, bot, chat, run): (Id, Id, Id, Id),
    calls: Vec<LoopCall>,
    reasoning_redactor: &'a dyn neha_bot::run::ReasoningRedactor,
) -> super::super::RunRecorder<'a, 'a> {
    recorder_with(
        space,
        model,
        deps,
        (owner, bot, chat, run),
        calls,
        Some(reasoning_redactor),
    )
}

fn recorder_with<'a>(
    space: &'a TestSpace,
    model: &'a dyn neha_bot::ports::BotModelPort,
    deps: &'a neha_bot::run::RunDeps,
    (owner, bot, chat, run): (Id, Id, Id, Id),
    calls: Vec<LoopCall>,
    reasoning_redactor: Option<&'a dyn neha_bot::run::ReasoningRedactor>,
) -> super::super::RunRecorder<'a, 'a> {
    let request = {
        let state = space.plane.state.read().unwrap();
        pending(&state, bot, chat, owner)
    };
    let log = super::super::RunLog {
        plane: deps.plane.as_ref(),
        deps,
        bot,
        acting: owner,
        run,
        chat,
        cwd: None,
        access: request.access.clone(),
        cards: std::sync::Arc::new(Mutex::new(HashMap::new())),
        card_locks: std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
        attempted: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        parts: super::super::PromptParts {
            bot_name: request.bot.name.clone(),
            bot,
            chat,
            run,
            acting: owner,
            skills: String::new(),
            unavailable_mcps: Vec::new(),
            prerequisite_evidence: std::collections::HashMap::new(),
            capabilities: neha_bot::run::PromptCapabilities::default(),
            runtime: space.plane.bot_runtime.clone(),
        },
        history_cursors: Vec::new(),
    };
    let mut call_index = neha_bot::run::CallIndex::default();
    call_index.remember(1, &calls);
    super::super::RunRecorder {
        log,
        model_name: request.model.name.clone(),
        thinking_level: request.thinking,
        reasoning_redactor,
        call_index,
        mcp: McpCatalog::default(),
        identities: HashMap::new(),
        created_bots: Default::default(),
        pending_control_request: None,
        recorded_control_request_wait: false,
        meter: None,
        compactor: super::super::Compactor::new(
            model,
            &request,
            neha_bot::run::provider_protocol(&request.provider).unwrap(),
        ),
        trusted_mcp: neha_bot::run::TrustedMcp::default(),
        tainted: false,
        external_taint: false,
        instruction: neha_bot::run::InstructionState::default(),
        web_search: None,
        visible_text_seen: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        steer_preempt_debounce: neha_bot::run::journal::DEFAULT_STEER_PREEMPT_DEBOUNCE,
        task_reminder: Default::default(),
    }
}

/// A Session authority that proves no delegated Membership.
///
/// The local fixture has no Control Plane subject, so the real check resolves
/// none and refuses the caller. Tests use this authority to exercise that
/// refusal without a hosting deployment.
pub(super) struct InactiveMemberAuthority;

impl crate::server::SessionAuthority for InactiveMemberAuthority {
    fn session_cookie_name(&self, _space_id: &str) -> String {
        "neha_inactive_session".to_owned()
    }

    fn resolve_token<'a>(
        &'a self,
        _space_id: &'a str,
        _token: &'a str,
    ) -> crate::server::BoxFuture<'a, Result<Option<crate::server::DelegatedIdentity>, String>>
    {
        Box::pin(async { Ok(None) })
    }

    fn exchange_handoff<'a>(
        &'a self,
        _space_id: &'a str,
        _code: &'a str,
    ) -> crate::server::BoxFuture<'a, Result<Option<crate::server::DelegatedSignIn>, String>> {
        Box::pin(async { Ok(None) })
    }

    fn live_sessions<'a>(
        &'a self,
        _space_id: &'a str,
        _subject: &'a str,
    ) -> crate::server::BoxFuture<'a, Result<Vec<Id>, String>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn all_live_sessions<'a>(
        &'a self,
        _space_id: &'a str,
    ) -> crate::server::BoxFuture<'a, Result<Vec<Id>, String>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn space_session_active<'a>(
        &'a self,
        _space_id: &'a str,
        _subject: &'a str,
        _host_session_id: Id,
        _source: crate::server::DelegatedCredentialSource,
    ) -> crate::server::BoxFuture<'a, Result<bool, String>> {
        Box::pin(async { Ok(false) })
    }

    fn member_active<'a>(
        &'a self,
        _space_id: &'a str,
        _subject: &'a str,
    ) -> crate::server::BoxFuture<'a, Result<bool, String>> {
        Box::pin(async { Ok(false) })
    }

    fn touch_session<'a>(
        &'a self,
        _session: Id,
    ) -> crate::server::BoxFuture<'a, Result<(), String>> {
        Box::pin(async { Ok(()) })
    }

    fn root_origin<'a>(
        &'a self,
        _space_id: &'a str,
    ) -> crate::server::BoxFuture<'a, Result<Option<String>, String>> {
        Box::pin(async { Ok(None) })
    }

    fn space_name<'a>(
        &'a self,
        _space_id: &'a str,
    ) -> crate::server::BoxFuture<'a, Result<Option<String>, String>> {
        Box::pin(async { Ok(None) })
    }

    fn revoke_session<'a>(
        &'a self,
        _session: Id,
    ) -> crate::server::BoxFuture<'a, Result<(), String>> {
        Box::pin(async { Ok(()) })
    }

    fn revoke_space_session<'a>(
        &'a self,
        _space_id: &'a str,
        _host_session_id: Id,
    ) -> crate::server::BoxFuture<'a, Result<(), String>> {
        Box::pin(async { Ok(()) })
    }

    fn revoke_all<'a>(
        &'a self,
        _subject: &'a str,
        _caller: Id,
    ) -> crate::server::BoxFuture<'a, Result<Option<Vec<Id>>, String>> {
        Box::pin(async { Ok(None) })
    }
}

/// Returns a context whose authority refuses the acting Member.
pub(super) fn inactive_member_context<'a>(space: &'a TestSpace) -> CommandContext<'a> {
    space
        .context_builder()
        .authority(&InactiveMemberAuthority)
        .build()
}

/// Builds the Run log a management or presentation handler reads.
pub(super) fn run_log_for<'a>(
    space: &'a TestSpace,
    (owner, bot, chat, run): (Id, Id, Id, Id),
) -> neha_bot::run::RunLog<'a> {
    let pending = {
        let state = space.plane.state.read().unwrap();
        pending(&state, bot, chat, owner)
    };
    let deps = space.deps();
    neha_bot::run::RunLog {
        plane: deps.plane.as_ref(),
        deps,
        bot,
        acting: owner,
        run,
        chat,
        cwd: None,
        access: pending.access,
        cards: std::sync::Arc::new(Mutex::new(HashMap::new())),
        card_locks: std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
        attempted: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        parts: neha_bot::run::PromptParts {
            bot_name: pending.bot.name.clone(),
            bot,
            chat,
            run,
            acting: owner,
            skills: String::new(),
            unavailable_mcps: Vec::new(),
            prerequisite_evidence: HashMap::new(),
            capabilities: neha_bot::run::PromptCapabilities::default(),
            runtime: space.plane.bot_runtime.clone(),
        },
        history_cursors: Vec::new(),
    }
}

/// Records a Primary Bot's owned Bot, private Chat, and started Run.
///
/// Returns the Run tuple and the extra Members' identifiers in order.
#[allow(clippy::too_many_arguments)]
pub(super) async fn primary_bot_fixture(
    space: &TestSpace,
    owner: Id,
    owner_name: &str,
    is_admin: bool,
    members: &[(&str, bool)],
) -> (Id, Id, Id, Id, Vec<Id>) {
    let bot = Id::new();
    let computer = Id::new();
    let chat = Id::new();
    let run = Id::new();
    let mut drafts = vec![EventDraft::new(
        EventKind::UserJoined,
        Author::User(owner),
        json!({"display_name": owner_name, "is_admin": is_admin}),
    )];
    let mut member_ids = Vec::new();
    for (name, admin) in members {
        let id = Id::new();
        member_ids.push(id);
        drafts.push(EventDraft::new(
            EventKind::UserJoined,
            Author::User(id),
            json!({"display_name": name, "is_admin": admin}),
        ));
    }
    drafts.extend([
        EventDraft::new(
            EventKind::ComputerCreated,
            Author::User(owner),
            json!({
                "computer": computer,
                "owner": owner,
                "kind": "hosted",
                "workspace": "/tmp/workspace",
            }),
        ),
        EventDraft::new(
            EventKind::BotCreated,
            Author::User(owner),
            json!({
                "bot": bot,
                "owner": owner,
                "name": "Scout",
                "computer": computer,
                "chat": chat,
            }),
        ),
        EventDraft::new(
            EventKind::ChatCreated,
            Author::User(owner),
            json!({"chat": chat, "owner": owner, "bot": bot}),
        ),
        EventDraft::new(
            EventKind::RunQueued,
            Author::Bot(bot),
            json!({
                "run": run,
                "chat": chat,
                "bot": bot,
                "command": Id::new(),
                "message": Id::new(),
            }),
        )
        .acting(owner),
        EventDraft::new(
            EventKind::RunStarted,
            Author::Bot(bot),
            json!({
                "run": run,
                "chat": chat,
                "bot": bot,
                "command": Id::new(),
                "message": Id::new(),
            }),
        )
        .acting(owner),
    ]);
    space
        .record(Id::new(), "primary-bot-fixture", drafts, json!({}))
        .await;
    space
        .plane
        .state
        .write()
        .unwrap()
        .prior_trace_taint_resolved
        .insert(run);
    (owner, bot, chat, run, member_ids)
}

/// Starts another Run of the same Bot and Chat.
pub(super) async fn seed_run(space: &TestSpace, owner: Id, bot: Id, chat: Id) -> Id {
    let run = Id::new();
    space
        .record(
            Id::new(),
            "seed-run",
            vec![
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({
                        "run": run,
                        "chat": chat,
                        "bot": bot,
                        "command": Id::new(),
                        "message": Id::new(),
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({
                        "run": run,
                        "chat": chat,
                        "bot": bot,
                        "command": Id::new(),
                        "message": Id::new(),
                    }),
                )
                .acting(owner),
            ],
            json!({}),
        )
        .await;
    space
        .plane
        .state
        .write()
        .unwrap()
        .prior_trace_taint_resolved
        .insert(run);
    run
}

/// Records one standalone Board owned by `owner`, optionally granted to Users.
pub(super) async fn seed_board(
    space: &TestSpace,
    owner: Id,
    name: &str,
    grants: &[(Id, &str)],
) -> Id {
    let board = Id::new();
    let mut drafts = vec![EventDraft::new(
        EventKind::BoardCreated,
        Author::User(owner),
        json!({
            "board": board,
            "owner": owner,
            "name": name,
            "standalone": true,
            "claimants": [],
            "tags": [],
        }),
    )];
    for (user, role) in grants {
        drafts.push(EventDraft::new(
            EventKind::BoardGrantSet,
            Author::User(owner),
            json!({
                "board": board,
                "principal": {"kind": "user", "id": user},
                "role": role,
            }),
        ));
    }
    space
        .record(Id::new(), "seed-board", drafts, json!({}))
        .await;
    board
}

/// Records one Group owned by `owner`, optionally granted to Users.
pub(super) async fn seed_group(
    space: &TestSpace,
    owner: Id,
    name: &str,
    grants: &[(Id, &str)],
) -> Id {
    let group = Id::new();
    let mut drafts = vec![EventDraft::new(
        EventKind::GroupCreated,
        Author::User(owner),
        json!({"group": group, "owner": owner, "name": name}),
    )];
    for (user, role) in grants {
        drafts.push(EventDraft::new(
            EventKind::GroupGrantSet,
            Author::User(owner),
            json!({
                "group": group,
                "principal": {"kind": "user", "id": user},
                "role": role,
            }),
        ));
    }
    space
        .record(Id::new(), "seed-group", drafts, json!({}))
        .await;
    group
}

/// Admits loopback template fetches on one test Space.
pub(super) fn allow_loopback_template_fetch(space: &mut TestSpace) {
    space.update_config(|config| {
        config.policy.security = crate::config::SecurityPolicy {
            allow_private_endpoints: true,
            ..crate::config::SecurityPolicy::default()
        };
    });
}

/// Returns the file names of the Bot template objects stored in a test Space.
pub(super) fn stored_bot_templates(space: &TestSpace) -> Vec<String> {
    let directory = space.home.blobs_dir().join("bot-templates");
    let Ok(entries) = std::fs::read_dir(directory) else {
        return Vec::new();
    };
    let mut names = entries
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect::<Vec<_>>();
    names.sort();
    names
}

/// A loopback HTTP origin that mimics one public Bot template endpoint.
///
/// It answers the configured status and body only to a request carrying the
/// template `Accept` media type, records every requested path, and can close
/// connections without answering to exercise an unreachable link.
pub(super) struct FakeTemplateOrigin {
    pub(super) origin: String,
    requests: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    server: tokio::task::JoinHandle<()>,
}

impl Drop for FakeTemplateOrigin {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl FakeTemplateOrigin {
    pub(super) async fn start(
        reply: impl Fn(&str) -> Option<(u16, Vec<u8>)> + Send + 'static,
    ) -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let requests = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let recorded = std::sync::Arc::clone(&requests);
        let server = tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let mut request = Vec::new();
                let mut buffer = [0_u8; 1024];
                while !request.windows(4).any(|window| window == b"\r\n\r\n") {
                    let Ok(read) = socket.read(&mut buffer).await else {
                        break;
                    };
                    if read == 0 {
                        break;
                    }
                    request.extend_from_slice(&buffer[..read]);
                }
                let raw = String::from_utf8_lossy(&request);
                let first = raw.lines().next().unwrap_or("");
                let path = first.split_whitespace().nth(1).unwrap_or("/");
                let path = path.split('?').next().unwrap_or(path);
                recorded.lock().unwrap().push(path.to_owned());
                let accepts = raw
                    .to_ascii_lowercase()
                    .contains("accept: application/vnd.neha.bot-template+json");
                let answer = if accepts {
                    reply(path)
                } else {
                    Some((406, Vec::new()))
                };
                let Some((status, body)) = answer else {
                    drop(socket);
                    continue;
                };
                let reason = match status {
                    200 => "OK",
                    404 => "Not Found",
                    406 => "Not Acceptable",
                    410 => "Gone",
                    500 => "Internal Server Error",
                    _ => "Status",
                };
                let mut response = format!(
                    "HTTP/1.1 {status} {reason}\r\nContent-Type: application/vnd.neha.bot-template+json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                )
                .into_bytes();
                response.extend_from_slice(&body);
                let _ = socket.write_all(&response).await;
                let _ = socket.shutdown().await;
            }
        });
        Self {
            origin: format!("http://{address}"),
            requests,
            server,
        }
    }

    pub(super) async fn serving(body: Vec<u8>) -> Self {
        Self::start(move |_| Some((200, body.clone()))).await
    }

    pub(super) async fn status(status: u16) -> Self {
        Self::start(move |_| Some((status, Vec::new()))).await
    }

    pub(super) async fn closing() -> Self {
        Self::start(|_| None).await
    }

    pub(super) fn requests(&self) -> Vec<String> {
        self.requests.lock().unwrap().clone()
    }
}
