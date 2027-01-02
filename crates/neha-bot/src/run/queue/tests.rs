use super::{computer_ready, resumable_can_start};
use neha_record::state::RunStatus;

/// A Bot boundary whose live Computers a test connects explicitly.
pub(super) struct FakeLinks {
    online: std::sync::Mutex<std::collections::HashSet<neha::id::Id>>,
    resetting: std::sync::Mutex<std::collections::HashSet<neha::id::Id>>,
    changes: Option<tokio::sync::broadcast::Sender<neha::id::Id>>,
}

impl FakeLinks {
    pub(super) fn new() -> Self {
        Self {
            online: std::sync::Mutex::new(std::collections::HashSet::new()),
            resetting: std::sync::Mutex::new(std::collections::HashSet::new()),
            changes: Some(tokio::sync::broadcast::channel(16).0),
        }
    }

    pub(super) fn silent() -> Self {
        Self {
            online: std::sync::Mutex::new(std::collections::HashSet::new()),
            resetting: std::sync::Mutex::new(std::collections::HashSet::new()),
            changes: None,
        }
    }

    pub(super) fn connect(&self, computer: neha::id::Id) {
        self.online.lock().unwrap().insert(computer);
        if let Some(changes) = &self.changes {
            let _ = changes.send(computer);
        }
    }

    pub(super) fn send_noise(&self, count: usize) {
        if let Some(changes) = &self.changes {
            for _ in 0..count {
                let _ = changes.send(neha::id::Id::new());
            }
        }
    }

    pub(super) fn set_resetting(&self, computer: neha::id::Id, resetting: bool) {
        let mut set = self.resetting.lock().unwrap();
        if resetting {
            set.insert(computer);
        } else {
            set.remove(&computer);
        }
    }
}

impl crate::ports::BotLinksPort for FakeLinks {
    fn online(&self, computer: neha::id::Id) -> bool {
        self.online.lock().unwrap().contains(&computer)
    }

    fn online_changes(&self) -> Option<tokio::sync::broadcast::Receiver<neha::id::Id>> {
        self.changes.as_ref().map(|changes| changes.subscribe())
    }

    fn path_style(&self, _computer: neha::id::Id) -> neha::folder::PathStyle {
        neha::folder::PathStyle::Posix
    }

    fn hosted_workers(&self) -> bool {
        false
    }

    fn channel_version(&self, _computer: neha::id::Id) -> Option<u32> {
        None
    }

    fn access_capabilities(&self, _computer: neha::id::Id) -> crate::ports::BotComputerAccess {
        Default::default()
    }

    fn read_isolation(
        &self,
        _computer: neha::id::Id,
    ) -> Option<neha::computer::ReadIsolationReport> {
        None
    }

    fn lock_revocations(
        &self,
    ) -> futures_util::future::BoxFuture<'_, neha_record::locks::LockGuard<'_>> {
        Box::pin(async { std::future::pending().await })
    }

    fn notify_background_changed(&self, _computer: neha::id::Id, _acting: Option<neha::id::Id>) {}

    fn stop_background_scope(
        &self,
        _computer: neha::id::Id,
        _bot: &str,
        _owner_key: Option<&str>,
        _session: Option<&str>,
    ) {
    }

    fn origin(&self, _computer: neha::id::Id) -> Option<String> {
        None
    }

    fn public_host(&self) -> Option<String> {
        None
    }

    fn offers_screen(&self, _computer: neha::id::Id, _kind: &str) -> bool {
        false
    }

    fn offers_apps(
        &self,
        _state: &neha_record::state::State,
        _computer: &neha_record::state::ComputerView,
        _acting: neha::id::Id,
    ) -> bool {
        false
    }

    fn supports_local_control(&self, _computer: neha::id::Id) -> bool {
        false
    }

    fn computer_resetting(&self, computer: neha::id::Id) -> bool {
        self.resetting.lock().unwrap().contains(&computer)
    }
}

fn private_chat(bot: &neha_record::state::BotView) -> neha_record::state::ChatView {
    serde_json::from_value(serde_json::json!({
        "id": bot.chat,
        "owner": bot.owner,
        "bot": bot.id,
    }))
    .unwrap()
}

fn run_view() -> neha_record::state::RunView {
    let mut run: neha_record::state::RunView = serde_json::from_value(serde_json::json!({
        "id": neha::id::Id::new(),
        "chat": neha::id::Id::new(),
        "bot": neha::id::Id::new(),
        "acting": neha::id::Id::new(),
        "command": neha::id::Id::new(),
        "message": neha::id::Id::new(),
        "seq": "1",
        "status": "running",
        "reply": null,
        "usage": null,
        "error": null,
        "approval": null,
        "vault_request": null,
        "question": null,
        "cwd": null,
        "cwd_writable": false,
        "once_grant": null,
        "steps": [],
        "actions": [],
        "plan": [],
    }))
    .unwrap();
    run.settles_command = true;
    run.started = Some(neha::seq::Seq::from_i64(2).unwrap());
    run.started_at = Some(neha::time::Timestamp::UNIX_EPOCH);
    run
}

fn delivery_child(
    chat: neha::id::Id,
    bot: neha::id::Id,
    acting: neha::id::Id,
    status: RunStatus,
    seq: &str,
) -> neha_record::state::RunView {
    serde_json::from_value(serde_json::json!({
        "id": neha::id::Id::new(),
        "chat": chat,
        "bot": bot,
        "acting": acting,
        "command": neha::id::Id::new(),
        "message": neha::id::Id::new(),
        "seq": seq,
        "status": status,
        "reply": null,
        "usage": null,
        "error": null,
        "approval": null,
        "vault_request": null,
        "question": null,
        "cwd": null,
        "cwd_writable": false,
        "once_grant": null,
        "steps": [],
        "actions": [],
        "plan": [],
        "subagent": neha::id::Id::new(),
    }))
    .unwrap()
}

#[test]
fn an_earlier_cancelled_child_does_not_claim_its_scope_from_a_later_success() {
    let (chat, bot, acting, thread) = (
        neha::id::Id::new(),
        neha::id::Id::new(),
        neha::id::Id::new(),
        neha::id::Id::new(),
    );
    let cancelled = delivery_child(chat, bot, acting, RunStatus::Cancelled, "1");
    let succeeded = delivery_child(chat, bot, acting, RunStatus::Succeeded, "2");
    let woken =
        super::waking_deliveries([(cancelled, Some(thread)), (succeeded.clone(), Some(thread))]);
    assert_eq!(
        woken.iter().map(|run| run.id).collect::<Vec<_>>(),
        [succeeded.id],
        "a stopped child must not take the one wake its scope has"
    );
}

#[test]
fn a_cancelled_child_alone_never_wakes() {
    let (chat, bot, acting, thread) = (
        neha::id::Id::new(),
        neha::id::Id::new(),
        neha::id::Id::new(),
        neha::id::Id::new(),
    );
    let cancelled = delivery_child(chat, bot, acting, RunStatus::Cancelled, "1");
    assert!(super::waking_deliveries([(cancelled, Some(thread))]).is_empty());
}

#[test]
fn a_tracked_reset_keeps_queued_work_off_the_computer() {
    let computer = neha::id::Id::new();
    let bot = neha::id::Id::new();
    let mut state = neha_record::state::State::default();
    state.computers.insert(
        computer,
        serde_json::from_value(serde_json::json!({
            "id": computer,
            "owner": bot,
            "kind": "hosted",
            "online": false,
            "workspace": "workspaces/test",
            "name": "Test",
            "sharing": "exclusive",
            "space": false,
        }))
        .unwrap(),
    );
    state.bots.insert(
        bot,
        serde_json::from_value(serde_json::json!({
            "id": bot,
            "owner": bot,
            "name": "Test",
            "computer": computer,
            "chat": bot,
        }))
        .unwrap(),
    );
    let links = FakeLinks::new();
    let computer = state.bots[&bot].computer;
    links.set_resetting(computer, true);
    assert!(!computer_ready(&state, &links, computer));
    links.set_resetting(computer, false);
    assert!(computer_ready(&state, &links, computer));
}

#[test]
fn a_resumable_target_gate_reads_the_actual_approval_target() {
    let home = neha::id::Id::new();
    let granted = neha::id::Id::new();
    let owner = neha::id::Id::new();
    let bot_id = neha::id::Id::new();
    let mut state = neha_record::state::State::default();
    state.computers.insert(
        home,
        serde_json::from_value(serde_json::json!({
            "id": home, "owner": owner, "kind": "hosted", "online": true,
            "workspace": "workspaces/home", "name": "Home",
            "sharing": "exclusive", "space": false,
        }))
        .unwrap(),
    );
    state.computers.insert(
        granted,
        serde_json::from_value(serde_json::json!({
            "id": granted, "owner": owner, "kind": "local", "online": false,
            "workspace": "workspaces/granted", "name": "Laptop",
            "sharing": "exclusive", "space": false,
        }))
        .unwrap(),
    );
    state.bots.insert(
        bot_id,
        serde_json::from_value(serde_json::json!({
            "id": bot_id, "owner": owner, "name": "Scout",
            "computer": home, "chat": neha::id::Id::new(),
        }))
        .unwrap(),
    );
    let mut run = run_view();
    run.bot = bot_id;
    run.acting = owner;
    let chat = private_chat(&state.bots[&bot_id]);
    run.chat = chat.id;
    state.chats.insert(chat.id, chat);
    run.computer = Some(home);
    run.status = RunStatus::Running;
    run.origin_attended = true;
    state.attended_runs.insert(run.id);
    let approval = neha::id::Id::new();
    run.approval = Some(approval);
    state.runs.insert(run.id, run.clone());
    let approval_view = neha_record::state::ApprovalView {
        approval,
        run: run.id,
        bot: bot_id,
        computer: granted,
        transfer_from: None,
        chat: run.chat,
        thread: None,
        subagent_title: None,
        acting: owner,
        action: neha::id::Id::new(),
        index: 0,
        step: 1,
        call: "c1".to_owned(),
        tool: "shell".to_owned(),
        arguments: serde_json::json!({"command": "pwd"}),
        summary: "run".to_owned(),
        reason: neha::record::ApprovalReason::Rule,
        ambiguous: false,
        rule: None,
        lasting_scope: None,
        lasting_scope_display: None,
        server: None,
        skill: None,
        script: None,
        script_sha256: None,
        grant_folder: None,
        read_grant_folder: None,
        cwd: None,
        path_style: None,
        ssh_settings: None,
        transfer_from_settings: None,
        ssh_host_key_fingerprint: None,
        mcp_url_plan: None,
        cautions: Vec::new(),
        decided: Some(true),
        expires_at: None,
        review_reason: None,
        review_context: None,
        review_unavailable: false,
        review_failed: false,
        http_fill_origin: None,
        app: None,
        outgoing_draft: None,
        decided_outgoing_draft: None,
        expired: false,
        handoff: false,
        seq: neha::seq::Seq::from_i64(2).unwrap(),
    };
    let links = FakeLinks::new();
    assert!(
        !resumable_can_start(&state, &links, &run, Some(&approval_view)),
        "a granted Local target is offline even though Home is online"
    );
    for skip in [
        neha_record::state::ApprovalView {
            decided: Some(false),
            ..approval_view.clone()
        },
        neha_record::state::ApprovalView {
            expired: true,
            ..approval_view.clone()
        },
        neha_record::state::ApprovalView {
            handoff: true,
            ..approval_view.clone()
        },
        neha_record::state::ApprovalView {
            server: Some(neha::id::Id::new()),
            ..approval_view.clone()
        },
    ] {
        assert!(
            resumable_can_start(&state, &links, &run, Some(&skip)),
            "a skipped card or an MCP call never waits for a Computer"
        );
    }
}

#[test]
fn a_mixed_question_then_approval_waits_for_an_offline_local_computer() {
    let computer = neha::id::Id::new();
    let owner = neha::id::Id::new();
    let bot_id = neha::id::Id::new();
    let mut state = neha_record::state::State::default();
    state.computers.insert(
        computer,
        serde_json::from_value(serde_json::json!({
            "id": computer, "owner": owner, "kind": "local", "online": false,
            "workspace": "workspaces/local", "name": "Laptop",
            "sharing": "exclusive", "space": false,
        }))
        .unwrap(),
    );
    state.bots.insert(
        bot_id,
        serde_json::from_value(serde_json::json!({
            "id": bot_id, "owner": owner, "name": "Scout",
            "computer": computer, "chat": neha::id::Id::new(),
        }))
        .unwrap(),
    );
    let mut run = run_view();
    run.bot = bot_id;
    run.acting = owner;
    run.computer = Some(computer);
    run.status = RunStatus::Running;
    state.runs.insert(run.id, run.clone());

    let question = neha::id::Id::new();
    state.questions.insert(
        question,
        neha_record::state::QuestionView {
            question,
            message: neha::id::Id::new(),
            run: run.id,
            chat: run.chat,
            bot: bot_id,
            acting: owner,
            step: 1,
            index: 0,
            call: "c0".to_owned(),
            input: neha::record::QuestionInput {
                text: "Continue?".to_owned(),
                options: None,
                multi: None,
                fields: None,
                detail: None,
            },
            decision: Some(neha::record::QuestionDecision::Answered {
                text: "Yes".to_owned(),
                option: None,
                options: None,
                answers: None,
            }),
            answer: None,
            expired: false,
            closed: false,
            expires_at: None,
            seq: neha::seq::Seq::from_i64(2).unwrap(),
        },
    );
    let approval_view = neha_record::state::ApprovalView {
        approval: neha::id::Id::new(),
        run: run.id,
        bot: bot_id,
        computer,
        transfer_from: None,
        chat: run.chat,
        thread: None,
        subagent_title: None,
        acting: owner,
        action: neha::id::Id::new(),
        index: 1,
        step: 1,
        call: "c1".to_owned(),
        tool: "shell".to_owned(),
        arguments: serde_json::json!({"command": "run-once"}),
        summary: "run".to_owned(),
        reason: neha::record::ApprovalReason::Rule,
        ambiguous: false,
        rule: None,
        lasting_scope: None,
        lasting_scope_display: None,
        server: None,
        skill: None,
        script: None,
        script_sha256: None,
        grant_folder: None,
        read_grant_folder: None,
        cwd: None,
        path_style: None,
        ssh_settings: None,
        transfer_from_settings: None,
        ssh_host_key_fingerprint: None,
        mcp_url_plan: None,
        cautions: Vec::new(),
        decided: Some(true),
        expires_at: None,
        review_reason: None,
        review_context: None,
        review_unavailable: false,
        review_failed: false,
        http_fill_origin: None,
        app: None,
        outgoing_draft: None,
        decided_outgoing_draft: None,
        expired: false,
        handoff: false,
        seq: neha::seq::Seq::from_i64(3).unwrap(),
    };

    let links = FakeLinks::new();
    assert!(
        !resumable_can_start(&state, &links, &run, Some(&approval_view)),
        "an approved shell call after an answered Question still waits for its offline Local Computer"
    );

    links.connect(computer);
    assert!(
        resumable_can_start(&state, &links, &run, Some(&approval_view)),
        "once the Local Computer is online the mixed step may resume"
    );
}

/// Builds a Space holding the named Computers, one Bot on `home`, and the
/// Grants given, for the resumable-transfer readiness tests.
fn transfer_gate_state(
    computers: &[(neha::id::Id, &str, &str, bool)],
    home: neha::id::Id,
    grants: &[neha::id::Id],
) -> (
    neha_record::state::State,
    neha_record::state::RunView,
    neha::id::Id,
    neha::id::Id,
) {
    let owner = neha::id::Id::new();
    let bot_id = neha::id::Id::new();
    let mut state = neha_record::state::State::default();
    for (id, kind, name, online) in computers {
        state.computers.insert(
            *id,
            serde_json::from_value(serde_json::json!({
                "id": id, "owner": owner, "kind": kind, "online": online,
                "workspace": "/srv/work", "name": name,
                "sharing": "shared", "space": false,
            }))
            .unwrap(),
        );
        state.computer_order.push(*id);
    }
    state.bots.insert(
        bot_id,
        serde_json::from_value(serde_json::json!({
            "id": bot_id, "owner": owner, "name": "Scout",
            "computer": home, "chat": neha::id::Id::new(),
        }))
        .unwrap(),
    );
    for computer in grants {
        state.computer_grants.insert((*computer, bot_id));
    }
    let mut run = run_view();
    run.bot = bot_id;
    run.acting = owner;
    let chat = private_chat(&state.bots[&bot_id]);
    run.chat = chat.id;
    state.chats.insert(chat.id, chat);
    run.computer = Some(home);
    run.status = RunStatus::Running;
    run.origin_attended = true;
    state.attended_runs.insert(run.id);
    let approval = neha::id::Id::new();
    run.approval = Some(approval);
    state.runs.insert(run.id, run.clone());
    (state, run, approval, bot_id)
}

/// The transfer card one resumable Run waits on.
fn transfer_card(
    approval: neha::id::Id,
    run: &neha_record::state::RunView,
    bot: neha::id::Id,
    destination: neha::id::Id,
    source: Option<neha::id::Id>,
    named_source: &str,
) -> neha_record::state::ApprovalView {
    neha_record::state::ApprovalView {
        approval,
        run: run.id,
        bot,
        computer: destination,
        transfer_from: source,
        chat: run.chat,
        thread: None,
        subagent_title: None,
        acting: run.acting,
        action: neha::id::Id::new(),
        index: 0,
        step: 1,
        call: "c1".to_owned(),
        tool: neha_loop::tools::TRANSFER_FILE.to_owned(),
        arguments: serde_json::json!({
            "from_computer": named_source,
            "from_path": "/srv/work/report.txt",
            "to_computer": "Beta",
            "to_path": "/srv/work/report.txt",
        }),
        summary: "copy".to_owned(),
        reason: neha::record::ApprovalReason::CrossComputerPivot,
        ambiguous: false,
        rule: None,
        lasting_scope: None,
        lasting_scope_display: None,
        server: None,
        skill: None,
        script: None,
        script_sha256: None,
        grant_folder: None,
        read_grant_folder: None,
        cwd: None,
        path_style: None,
        ssh_settings: None,
        transfer_from_settings: None,
        ssh_host_key_fingerprint: None,
        mcp_url_plan: None,
        cautions: Vec::new(),
        // The User answered the card; the Run is waiting for its Machine.
        decided: Some(true),
        expires_at: None,
        review_reason: None,
        review_context: None,
        review_unavailable: false,
        review_failed: false,
        http_fill_origin: None,
        app: None,
        outgoing_draft: None,
        decided_outgoing_draft: None,
        expired: false,
        handoff: false,
        seq: neha::seq::Seq::from_i64(2).unwrap(),
    }
}

#[test]
fn a_resumable_transfer_waits_for_both_recorded_computers() {
    let remote = neha::id::Id::new();
    let beta = neha::id::Id::new();
    let laptop = neha::id::Id::new();
    let (state, run, approval, bot) = transfer_gate_state(
        &[
            (remote, "ssh", "Remote", true),
            (beta, "ssh", "Beta", true),
            (laptop, "local", "Laptop", false),
        ],
        remote,
        &[beta],
    );
    // The source is renamed away, so the name the card was planned with
    // no longer resolves. The destination is offline, and the Run must
    // still wait for it rather than resume into a dead channel.
    let card = transfer_card(
        approval,
        &run,
        bot,
        laptop,
        Some(remote),
        "Remote (old name)",
    );
    let links = FakeLinks::new();
    assert!(
        !resumable_can_start(&state, &links, &run, Some(&card)),
        "an offline destination waits even when the source name is gone"
    );

    // A card written before the source was recorded keeps the legacy
    // answer: an unresolvable name is left to the resume path.
    let card = transfer_card(approval, &run, bot, beta, None, "Remote (old name)");
    assert!(
        resumable_can_start(&state, &links, &run, Some(&card)),
        "a legacy card leaves an unknown source to the resume path"
    );

    // A source the record no longer names is answered there too.
    let card = transfer_card(
        approval,
        &run,
        bot,
        beta,
        Some(neha::id::Id::new()),
        "Remote",
    );
    assert!(
        resumable_can_start(&state, &links, &run, Some(&card)),
        "a vanished source is answered, not waited for"
    );
}

#[test]
fn a_resumable_transfer_waits_on_the_recorded_source_not_the_name() {
    let remote = neha::id::Id::new();
    let beta = neha::id::Id::new();
    let laptop = neha::id::Id::new();
    let (state, run, approval, bot) = transfer_gate_state(
        &[
            // The SSH source was renamed; the old name now belongs to a
            // granted Local Computer that is offline.
            (remote, "ssh", "Alpha Box", true),
            (beta, "ssh", "Beta", true),
            (laptop, "local", "Alpha", false),
        ],
        remote,
        &[beta, laptop],
    );
    // The name really does resolve to the offline Local now.
    let named = crate::computer_access::resolve_named_computer(
        &state,
        &run,
        state.bots.get(&bot).unwrap(),
        Some("Alpha"),
    );
    assert_eq!(
        named.ok(),
        Some(laptop),
        "the fixture makes the name point at another Computer"
    );

    let card = transfer_card(approval, &run, bot, beta, Some(remote), "Alpha");
    let links = FakeLinks::new();
    assert!(
        resumable_can_start(&state, &links, &run, Some(&card)),
        "an offline Computer that took the old name must not stall the copy"
    );
}

#[test]
fn a_revoked_transfer_source_does_not_hold_the_queue() {
    let remote = neha::id::Id::new();
    let beta = neha::id::Id::new();
    let laptop = neha::id::Id::new();
    let (mut state, run, approval, bot) = transfer_gate_state(
        &[
            (remote, "ssh", "Remote", true),
            (beta, "ssh", "Beta", true),
            (laptop, "local", "Laptop", false),
        ],
        remote,
        &[beta, laptop],
    );
    let card = transfer_card(approval, &run, bot, beta, Some(laptop), "Laptop");
    let links = FakeLinks::new();
    assert!(
        !resumable_can_start(&state, &links, &run, Some(&card)),
        "a granted Local source waits for its channel"
    );

    // The Grant goes while the Local is offline. The Run must resume so the
    // answer can say the source is out of reach, not wait for a channel
    // that will never come back.
    state.computer_grants.remove(&(laptop, bot));
    assert!(
        resumable_can_start(&state, &links, &run, Some(&card)),
        "a revoked source is answered by the resume path"
    );
}

#[tokio::test]
async fn a_first_use_claim_serializes_its_lanes() {
    use std::sync::Arc;

    let queue = Arc::new(super::RunQueue::new());
    let key = (
        neha::id::Id::new(),
        neha::id::Id::new(),
        neha::id::Id::new(),
    );
    queue.claim_first_use(key, neha::id::Id::new()).await.keep();
    let waiting = Arc::clone(&queue);
    let second = tokio::spawn(async move {
        waiting
            .claim_first_use(key, neha::id::Id::new())
            .await
            .keep();
    });
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    assert!(
        !second.is_finished(),
        "a second lane waits for the decision"
    );
    queue.release_first_use(key);
    tokio::time::timeout(std::time::Duration::from_secs(1), second)
        .await
        .expect("the released claim wakes the second lane")
        .expect("the waiter does not panic");
}

#[tokio::test]
async fn a_terminal_run_releases_its_first_use_claim() {
    use std::sync::Arc;

    let queue = Arc::new(super::RunQueue::new());
    let run = neha::id::Id::new();
    let key = (
        neha::id::Id::new(),
        neha::id::Id::new(),
        neha::id::Id::new(),
    );
    queue.claim_first_use(key, run).await.keep();
    let waiting = Arc::clone(&queue);
    let second = tokio::spawn(async move {
        waiting
            .claim_first_use(key, neha::id::Id::new())
            .await
            .keep();
    });
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    assert!(!second.is_finished());
    queue.release_first_use_for_run(run);
    tokio::time::timeout(std::time::Duration::from_secs(1), second)
        .await
        .expect("a terminal Run releases its claim")
        .expect("the waiter does not panic");
}

#[tokio::test]
async fn draining_interrupts_a_blocked_first_use_claim() {
    use std::sync::Arc;
    use std::time::Duration;

    let queue = Arc::new(super::RunQueue::new());
    let key = (
        neha::id::Id::new(),
        neha::id::Id::new(),
        neha::id::Id::new(),
    );
    queue.claim_first_use(key, neha::id::Id::new()).await.keep();
    let waiting = Arc::clone(&queue);
    let second = tokio::spawn(async move {
        waiting
            .claim_first_use(key, neha::id::Id::new())
            .await
            .keep();
    });
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert!(!second.is_finished(), "the second lane waits");

    queue.begin_drain();

    tokio::time::timeout(Duration::from_secs(1), second)
        .await
        .expect("a drain wakes the blocked claim instead of holding the handoff")
        .expect("the waiter does not panic");
}

#[tokio::test]
async fn a_drain_refuses_new_work_and_waits_for_the_active_one() {
    use std::sync::Arc;
    use std::time::Duration;

    let clock = Arc::new(neha_record::clock::ManualClock::default());
    let queue = Arc::new(super::RunQueue::with_clock(
        Arc::clone(&clock) as Arc<dyn neha_record::clock::Clock>
    ));
    let work = queue.begin_work().expect("a clean queue admits work");
    queue.begin_drain();
    assert!(
        queue.begin_work().is_none(),
        "a draining Pod starts no new Run"
    );
    let waiting = Arc::clone(&queue);
    let waiter =
        tokio::spawn(async move { waiting.wait_for_drain(Duration::from_millis(20)).await });
    clock.wait_for_sleepers(1).await;
    clock.advance(Duration::from_millis(20));
    assert!(
        !waiter.await.expect("the drain waiter does not panic"),
        "an active Run keeps the drain from finishing"
    );
    drop(work);
    assert!(
        queue.wait_for_drain(Duration::from_secs(1)).await,
        "the last safe point completes the drain"
    );
}

#[tokio::test]
async fn an_idle_drain_reaches_its_safe_point_at_once() {
    use std::time::Duration;

    let queue = super::RunQueue::new();
    queue.begin_drain();
    assert!(queue.draining());
    assert!(queue.wait_for_drain(Duration::from_millis(1)).await);
}

#[tokio::test]
async fn a_drain_that_reaches_idle_as_its_budget_expires_still_finishes() {
    use std::sync::Arc;
    use std::time::Duration;

    let clock = Arc::new(neha_record::clock::ManualClock::default());
    let queue = Arc::new(super::RunQueue::with_clock(
        Arc::clone(&clock) as Arc<dyn neha_record::clock::Clock>
    ));
    *queue.active_work.lock().expect("drain accounting") = 1;
    queue.begin_drain();
    let waiting = Arc::clone(&queue);
    let waiter =
        tokio::spawn(async move { waiting.wait_for_drain(Duration::from_millis(20)).await });
    clock.wait_for_sleepers(1).await;
    assert!(!waiter.is_finished(), "the drain waits for the active Run");
    // The last worker reaches zero in the window between the decrement and
    // its wake-up, so the timeout expires with no notification.
    *queue.active_work.lock().expect("drain accounting") = 0;
    clock.advance(Duration::from_millis(20));
    assert!(
        waiter.await.expect("the drain waiter does not panic"),
        "an idle queue completes the drain even when the last worker did not notify"
    );
}

#[tokio::test]
async fn dropping_a_first_use_claim_releases_it() {
    use std::sync::Arc;

    let queue = Arc::new(super::RunQueue::new());
    let key = (
        neha::id::Id::new(),
        neha::id::Id::new(),
        neha::id::Id::new(),
    );
    let claim = queue.claim_first_use(key, neha::id::Id::new()).await;
    drop(claim);
    let waiting = Arc::clone(&queue);
    tokio::time::timeout(
        std::time::Duration::from_secs(1),
        waiting.claim_first_use(key, neha::id::Id::new()),
    )
    .await
    .expect("dropping an unkept claim releases the next lane")
    .keep();
}

fn delivery_view(
    run: neha::id::Id,
    subagent: Option<neha::id::Id>,
    status: RunStatus,
) -> neha_record::state::RunView {
    serde_json::from_value(serde_json::json!({
        "id": run,
        "chat": neha::id::Id::new(),
        "bot": neha::id::Id::new(),
        "acting": neha::id::Id::new(),
        "command": run,
        "message": neha::id::Id::new(),
        "seq": "1",
        "status": status,
        "reply": null,
        "usage": null,
        "error": null,
        "approval": null,
        "vault_request": null,
        "question": null,
        "cwd": null,
        "cwd_writable": false,
        "once_grant": null,
        "steps": [],
        "actions": [],
        "plan": [],
        "subagent": subagent,
    }))
    .unwrap()
}

#[test]
fn a_cancelled_queued_user_run_no_longer_suppresses_delivery() {
    let bot = neha::id::Id::new();
    let child = delivery_view(
        neha::id::Id::new(),
        Some(neha::id::Id::new()),
        RunStatus::Succeeded,
    );
    let mut user = delivery_view(neha::id::Id::new(), None, RunStatus::Queued);
    user.bot = bot;
    user.chat = child.chat;
    user.acting = child.acting;
    let mut state = neha_record::state::State::default();
    state.runs.insert(child.id, child.clone());
    state.runs.insert(user.id, user.clone());
    assert!(
        !super::delivery_needed(&state, bot, &child, &[user.id], &[]),
        "a queued User Run reads the child when it starts"
    );
    user.status = RunStatus::Cancelled;
    state.runs.insert(user.id, user.clone());
    assert!(
        super::delivery_needed(&state, bot, &child, &[user.id], &[]),
        "a cancelled queued Run must not suppress the fallback delivery"
    );
    let mut delivered = child.clone();
    delivered.delivered = true;
    assert!(!super::delivery_needed(&state, bot, &delivered, &[], &[]));
    let mut cancelled = child;
    cancelled.status = RunStatus::Cancelled;
    assert!(!super::delivery_needed(&state, bot, &cancelled, &[], &[]));
}
#[tokio::test]
async fn an_old_guard_does_not_release_a_new_claim() {
    let queue = super::RunQueue::new();
    let key = (
        neha::id::Id::new(),
        neha::id::Id::new(),
        neha::id::Id::new(),
    );
    let owner_a = neha::id::Id::new();
    let first = queue.claim_first_use(key, owner_a).await;
    queue.release_first_use_for_run(owner_a);
    let second = queue.claim_first_use(key, neha::id::Id::new()).await;
    drop(first);
    let third = tokio::time::timeout(
        std::time::Duration::from_millis(100),
        queue.claim_first_use(key, neha::id::Id::new()),
    )
    .await;
    assert!(
        third.is_err(),
        "dropping an old guard must not release the current claim"
    );
    drop(second);
    tokio::time::timeout(
        std::time::Duration::from_secs(1),
        queue.claim_first_use(key, neha::id::Id::new()),
    )
    .await
    .expect("dropping the current guard releases the next lane")
    .keep();
}

#[tokio::test]
async fn a_stale_owner_claim_is_replaced() {
    let queue = super::RunQueue::new();
    let state = neha_record::state::SharedState::new(
        neha_record::state::HotControlState::default(),
        std::sync::Arc::new(neha_record::state::FatalHandlers::default()),
    );
    let key = (
        neha::id::Id::new(),
        neha::id::Id::new(),
        neha::id::Id::new(),
    );
    let first = queue
        .claim_first_use_with_state(key, neha::id::Id::new(), &state)
        .await;
    let second = queue
        .claim_first_use_with_state(key, neha::id::Id::new(), &state)
        .await;
    drop(first);
    drop(second);
}
#[tokio::test]
async fn a_waiting_lane_recovers_when_its_owner_is_cancelled_without_release() {
    use std::sync::Arc;
    use std::time::Duration;

    let clock = Arc::new(neha_record::clock::ManualClock::default());
    let queue = Arc::new(super::RunQueue::with_clock(
        Arc::clone(&clock) as Arc<dyn neha_record::clock::Clock>
    ));
    let state = neha_record::state::SharedState::new(
        neha_record::state::HotControlState::default(),
        std::sync::Arc::new(neha_record::state::FatalHandlers::default()),
    );
    let owner_a = neha::id::Id::new();
    let owner_b = neha::id::Id::new();
    let key = (
        neha::id::Id::new(),
        neha::id::Id::new(),
        neha::id::Id::new(),
    );
    state
        .write()
        .unwrap()
        .runs
        .insert(owner_a, delivery_view(owner_a, None, RunStatus::Running));
    let first = queue.claim_first_use_with_state(key, owner_a, &state).await;
    let waiter = {
        let queue = Arc::clone(&queue);
        let state = state.clone();
        tokio::spawn(async move {
            queue
                .claim_first_use_with_state(key, owner_b, &state)
                .await
                .keep();
        })
    };
    clock.wait_for_sleepers(1).await;
    assert!(!waiter.is_finished(), "the waiter subscribes behind A");
    state
        .write()
        .unwrap()
        .runs
        .get_mut(&owner_a)
        .unwrap()
        .status = RunStatus::Cancelled;
    clock.advance(Duration::from_secs(1));
    tokio::time::timeout(Duration::from_secs(3), waiter)
        .await
        .expect("a cancelled owner wakes the waiting lane")
        .expect("the waiter does not panic");
    drop(first);
}

#[tokio::test]
async fn a_panicking_pump_clears_its_active_run_marker() {
    use std::sync::Arc;

    let queue = Arc::new(super::RunQueue::new());
    let bot = neha::id::Id::new();
    let chat = neha::id::Id::new();
    let run = neha::id::Id::new();
    let task_queue = Arc::clone(&queue);
    let pump = tokio::spawn(async move {
        let _active = task_queue.set_active_guarded(bot, super::Lane::Main(chat, None), run);
        panic!("the pump panics while its Run is active");
    });
    assert!(pump.await.unwrap_err().is_panic());
    assert_eq!(
        queue.active_run_marker_for_test(bot, chat, None),
        None,
        "the guard clears the marker when the pump unwinds"
    );
    assert_eq!(queue.active_run(bot, chat, None), None);
}

#[test]
fn an_old_active_guard_does_not_clear_a_later_runs_marker() {
    let queue = super::RunQueue::new();
    let bot = neha::id::Id::new();
    let chat = neha::id::Id::new();
    let first = neha::id::Id::new();
    let second = neha::id::Id::new();
    let guard = queue.set_active_guarded(bot, super::Lane::Main(chat, None), first);
    queue.set_active(bot, super::Lane::Main(chat, None), second);
    drop(guard);
    assert_eq!(
        queue.active_run_marker_for_test(bot, chat, None),
        Some(second)
    );
}

#[tokio::test]
async fn active_run_ignores_a_finished_pump() {
    let queue = super::RunQueue::new();
    let bot = neha::id::Id::new();
    let chat = neha::id::Id::new();
    let run = neha::id::Id::new();
    let (release, wait) = tokio::sync::oneshot::channel::<()>();
    let worker = tokio::spawn(async move {
        let _ = wait.await;
    });
    {
        let mut bots = queue.bots.lock().unwrap();
        let pump = bots
            .entry((bot, chat, None))
            .or_insert_with(super::Pump::new);
        pump.active_run = Some(run);
        pump.worker = Some((1, worker));
    }
    assert_eq!(queue.active_run(bot, chat, None), Some(run));
    release.send(()).unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(1), async {
        loop {
            let finished = queue
                .bots
                .lock()
                .unwrap()
                .get(&(bot, chat, None))
                .and_then(|pump| pump.worker.as_ref())
                .is_some_and(|(_, worker)| worker.is_finished());
            if finished {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the pump task finishes");
    assert_eq!(queue.active_run(bot, chat, None), None);
}

#[tokio::test]
async fn retry_wait_stops_on_the_stop_signal() {
    let clock = std::sync::Arc::new(neha_record::clock::ManualClock::default());
    let (stop_tx, mut stop) = tokio::sync::watch::channel(false);
    let wake = tokio::sync::Notify::new();
    let mut backoff = super::RetryBackoff::new(
        std::sync::Arc::clone(&clock) as std::sync::Arc<dyn neha_record::clock::Clock>,
        super::DEFAULT_RETRY_DELAYS,
    );
    let stopper = tokio::spawn(async move {
        tokio::task::yield_now().await;
        stop_tx.send_replace(true);
    });
    assert!(!backoff.wait(&mut stop, &wake).await);
    stopper.await.unwrap();
}

#[tokio::test]
async fn retry_wait_wakes_when_the_clock_advances() {
    let clock = std::sync::Arc::new(neha_record::clock::ManualClock::default());
    let (_stop_tx, mut stop) = tokio::sync::watch::channel(false);
    let wake = tokio::sync::Notify::new();
    let mut backoff = super::RetryBackoff::new(
        std::sync::Arc::clone(&clock) as std::sync::Arc<dyn neha_record::clock::Clock>,
        super::DEFAULT_RETRY_DELAYS,
    );
    let before = clock.registrations();
    let (retried, ()) = tokio::join!(backoff.wait(&mut stop, &wake), async {
        clock.wait_for_registrations(before + 1).await;
        clock.advance(super::DEFAULT_RETRY_DELAYS[0]);
    });
    assert!(retried);
}

#[tokio::test]
async fn a_failed_start_retry_releases_the_drain_gate_before_waiting() {
    let queue = super::RunQueue::new();
    let work = queue.begin_work().expect("a clean queue admits work");
    queue.begin_drain();
    let (stop_tx, stop_rx) = tokio::sync::watch::channel(false);
    let mut stop = stop_rx;
    let wake = tokio::sync::Notify::new();
    let mut backoff = queue.retry_backoff();
    // Use the longest retry delay so the gate release is observable
    // before the backoff ends.
    for _ in 0..super::DEFAULT_RETRY_DELAYS.len() {
        backoff.next_delay();
    }
    let waiting = super::wait_for_start_retry(&mut backoff, &mut stop, &wake, work);
    tokio::pin!(waiting);
    let release = async {
        assert!(
            queue
                .wait_for_drain(std::time::Duration::from_millis(100))
                .await,
            "a failed start holds no drain gate while it waits to retry"
        );
        stop_tx.send_replace(true);
    };
    let (retried, ()) = tokio::join!(waiting, release);
    assert!(
        !retried,
        "stop interrupts the retry wait after the gate is released"
    );
}

#[tokio::test]
async fn reseed_first_use_blocks_concurrent_lane_until_released_and_ignores_settled_cards() {
    use neha::id::Id;
    use neha_record::state::{RunStatus, RunView};

    let queue = std::sync::Arc::new(super::RunQueue::new());
    let bot = Id::new();
    let acting = Id::new();
    let live_computer = Id::new();
    let decided_computer = Id::new();
    let expired_computer = Id::new();
    let rule_computer = Id::new();
    let finished_computer = Id::new();

    let make_run = |id: Id, status: RunStatus, approval: Option<Id>| -> RunView {
        serde_json::from_value(serde_json::json!({
            "id": id,
            "chat": Id::new(),
            "bot": bot,
            "acting": acting,
            "command": id,
            "message": Id::new(),
            "seq": "1",
            "status": status,
            "reply": null,
            "usage": null,
            "error": null,
            "approval": approval,
            "vault_request": null,
            "question": null,
            "cwd": null,
            "cwd_writable": false,
            "once_grant": null,
            "steps": [],
            "actions": [],
            "plan": [],
            "subagent": null,
        }))
        .unwrap()
    };
    let make_approval = |approval: Id,
                         run: Id,
                         computer: Id,
                         reason: neha::record::ApprovalReason,
                         decided: Option<bool>,
                         expired: bool| {
        neha_record::state::ApprovalView {
            approval,
            run,
            chat: Id::new(),
            thread: None,
            subagent_title: None,
            bot,
            acting,
            computer,
            transfer_from: None,
            action: Id::new(),
            step: 1,
            index: 0,
            call: "call-1".to_owned(),
            tool: "run_shell".to_owned(),
            arguments: serde_json::json!({}),
            summary: "First use".to_owned(),
            reason,
            ambiguous: false,
            rule: None,
            lasting_scope: None,
            lasting_scope_display: None,
            server: None,
            skill: None,
            script: None,
            script_sha256: None,
            grant_folder: None,
            read_grant_folder: None,
            cwd: None,
            path_style: None,
            ssh_settings: None,
            transfer_from_settings: None,
            ssh_host_key_fingerprint: None,
            mcp_url_plan: None,
            cautions: Vec::new(),
            decided,
            expires_at: None,
            review_reason: None,
            review_context: None,
            review_unavailable: false,
            review_failed: false,
            http_fill_origin: None,
            app: None,
            outgoing_draft: None,
            decided_outgoing_draft: None,
            expired,
            handoff: false,
            seq: neha::seq::Seq::ZERO,
        }
    };

    let mut state = neha_record::state::State::default();
    let mut approvals = Vec::new();
    let live_run = Id::new();
    let live_approval = Id::new();
    state.runs.insert(
        live_run,
        make_run(live_run, RunStatus::Waiting, Some(live_approval)),
    );
    approvals.push(make_approval(
        live_approval,
        live_run,
        live_computer,
        neha::record::ApprovalReason::FirstUseLocal,
        None,
        false,
    ));

    // Decided, expired, non-FirstUseLocal, and terminal-run approvals must NOT seed claims.
    let decided_run = Id::new();
    let decided_approval = Id::new();
    state.runs.insert(
        decided_run,
        make_run(decided_run, RunStatus::Waiting, Some(decided_approval)),
    );
    approvals.push(make_approval(
        decided_approval,
        decided_run,
        decided_computer,
        neha::record::ApprovalReason::FirstUseLocal,
        Some(true),
        false,
    ));

    let expired_run = Id::new();
    let expired_approval = Id::new();
    state.runs.insert(
        expired_run,
        make_run(expired_run, RunStatus::Waiting, Some(expired_approval)),
    );
    approvals.push(make_approval(
        expired_approval,
        expired_run,
        expired_computer,
        neha::record::ApprovalReason::FirstUseLocal,
        None,
        true,
    ));

    let rule_run = Id::new();
    let rule_approval = Id::new();
    state.runs.insert(
        rule_run,
        make_run(rule_run, RunStatus::Waiting, Some(rule_approval)),
    );
    approvals.push(make_approval(
        rule_approval,
        rule_run,
        rule_computer,
        neha::record::ApprovalReason::Rule,
        None,
        false,
    ));

    let finished_run = Id::new();
    let finished_approval = Id::new();
    state.runs.insert(
        finished_run,
        make_run(finished_run, RunStatus::Succeeded, Some(finished_approval)),
    );
    approvals.push(make_approval(
        finished_approval,
        finished_run,
        finished_computer,
        neha::record::ApprovalReason::FirstUseLocal,
        None,
        false,
    ));

    queue.reseed_first_use(&state, &approvals);

    // Non-pending / non-FirstUseLocal keys acquire immediately.
    let shared = neha_record::state::SharedState::from_state(state);
    for computer in [
        decided_computer,
        expired_computer,
        rule_computer,
        finished_computer,
    ] {
        let claim = tokio::time::timeout(
            std::time::Duration::from_millis(100),
            queue.claim_first_use_with_state((bot, acting, computer), Id::new(), &shared),
        )
        .await
        .expect("non-live approvals must not block concurrent lanes");
        drop(claim);
    }

    // The live pending FirstUseLocal claim blocks a concurrent lane until released.
    let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
    let waiter = tokio::spawn({
        let queue = std::sync::Arc::clone(&queue);
        let shared = shared.clone();
        async move {
            let _ = entered_tx.send(());
            let _claim = queue
                .claim_first_use_with_state((bot, acting, live_computer), Id::new(), &shared)
                .await;
        }
    });
    entered_rx.await.unwrap();
    tokio::task::yield_now().await;
    assert!(
        !waiter.is_finished(),
        "a reseeded pending FirstUseLocal approval must block a second concurrent lane"
    );

    queue.release_first_use((bot, acting, live_computer));
    tokio::time::timeout(std::time::Duration::from_secs(2), waiter)
        .await
        .expect("releasing the reseeded FirstUseLocal approval wakes the concurrent lane")
        .unwrap();
}

#[tokio::test]
async fn retire_bot_reclaims_main_subagent_lanes_and_first_use_claims() {
    use neha::id::Id;

    let queue = std::sync::Arc::new(super::RunQueue::new());
    let bot = Id::new();
    let other_bot = Id::new();
    let subagent = Id::new();
    let acting = Id::new();
    let computer = Id::new();

    let chat = Id::new();
    {
        let mut bots = queue.bots.lock().unwrap();
        let mut pump = super::Pump::new();
        pump.worker = Some((1, tokio::spawn(std::future::pending::<()>())));
        bots.insert((bot, chat, None), pump);
        bots.insert((other_bot, Id::new(), None), super::Pump::new());
    }
    {
        let mut subagents = queue.subagents.lock().unwrap();
        let mut pump = super::Pump::new();
        pump.worker = Some((2, tokio::spawn(std::future::pending::<()>())));
        subagents.insert((bot, subagent), pump);
    }
    let claim = queue
        .claim_first_use((bot, acting, computer), Id::new())
        .await;
    claim.keep();

    let retired_subagent_run = Id::new();
    let surviving_subagent_run = Id::new();
    queue.note_provider_rate_limit("provider-a", 2);
    assert!(matches!(
        queue.try_begin_subagent_dispatch(bot, retired_subagent_run, "provider-a", "model-a", 2),
        super::DispatchAttempt::Proceed
    ));
    let super::DispatchAttempt::Wait { generation, until } = queue.try_begin_subagent_dispatch(
        other_bot,
        surviving_subagent_run,
        "provider-a",
        "model-a",
        2,
    ) else {
        panic!("other_bot must wait under the shrunk Provider quota");
    };
    let dispatch_waiter = tokio::spawn({
        let queue = std::sync::Arc::clone(&queue);
        async move {
            let mut stop = queue.stop_changes();
            let (_hold, mut cancel) = queue.hold_cancel(surviving_subagent_run);
            queue
                .wait_subagent_dispatch(&mut stop, &mut cancel, generation, until)
                .await
        }
    });

    let waiter = tokio::spawn({
        let queue = std::sync::Arc::clone(&queue);
        async move {
            let _next = queue
                .claim_first_use((bot, acting, computer), Id::new())
                .await;
        }
    });
    tokio::task::yield_now().await;
    assert!(!waiter.is_finished());
    assert!(!dispatch_waiter.is_finished());

    assert_eq!(queue.bot_lanes_for_test(), 2);
    assert_eq!(queue.subagents.lock().unwrap().len(), 1);
    queue.retire_bot(bot).await;
    assert_eq!(
        queue.bot_lanes_for_test(),
        1,
        "retire_bot must remove the deleted bot's main lane while keeping siblings"
    );
    assert_eq!(
        queue.subagents.lock().unwrap().len(),
        0,
        "retire_bot must remove the deleted bot's subagent lanes"
    );
    tokio::time::timeout(std::time::Duration::from_secs(2), waiter)
        .await
        .expect("retire_bot releases the deleted bot's first-use claims")
        .unwrap();
    let woke = tokio::time::timeout(std::time::Duration::from_secs(2), dispatch_waiter)
        .await
        .expect("retire_bot releases the deleted bot's subagent dispatch slot")
        .unwrap();
    assert!(woke);
    assert!(matches!(
        queue.try_begin_subagent_dispatch(
            other_bot,
            surviving_subagent_run,
            "provider-a",
            "model-a",
            2
        ),
        super::DispatchAttempt::Proceed
    ));
}

#[tokio::test]
async fn local_reconnect_grace_wakes_on_connect_without_holding_a_slot_or_gate() {
    use std::sync::Arc;
    use std::time::Duration;

    let clock = Arc::new(neha_record::clock::ManualClock::default());
    let queue = Arc::new(super::RunQueue::with_clock(
        Arc::clone(&clock) as Arc<dyn neha_record::clock::Clock>
    ));
    let links = Arc::new(FakeLinks::new());
    let computer = neha::id::Id::new();
    let bot = neha::id::Id::new();
    let waiter = tokio::spawn({
        let queue = Arc::clone(&queue);
        let links = Arc::clone(&links);
        async move {
            let run_id = neha::id::Id::new();
            let (_hold, mut cancel) = queue.hold_cancel(run_id);
            super::pump::wait_for_local_reconnect(
                &queue,
                links.as_ref(),
                computer,
                || false,
                &mut cancel,
            )
            .await;
        }
    });
    clock.wait_for_sleepers(1).await;
    assert!(
        !waiter.is_finished(),
        "the offline Local Computer holds the wait"
    );
    assert_eq!(
        *queue.active_work.lock().unwrap(),
        0,
        "the wait holds no work slot"
    );
    let work = queue
        .begin_work()
        .expect("a clean queue admits work during the wait");
    drop(work);
    let gate = tokio::time::timeout(Duration::from_millis(100), queue.gate(bot))
        .await
        .expect("the wait holds no Bot gate");
    drop(gate);

    links.connect(computer);
    tokio::time::timeout(Duration::from_secs(1), waiter)
        .await
        .expect("the online event wakes the wait immediately")
        .expect("the waiter does not panic");
    assert_eq!(
        clock.sleepers(),
        0,
        "the fired wake leaves no armed deadline behind"
    );
}

#[tokio::test]
async fn local_reconnect_grace_exits_on_drain_stop_and_cancel() {
    use std::sync::Arc;
    use std::time::Duration;

    for action in ["drain", "stop", "cancel"] {
        let clock = Arc::new(neha_record::clock::ManualClock::default());
        let queue = Arc::new(super::RunQueue::with_clock(
            Arc::clone(&clock) as Arc<dyn neha_record::clock::Clock>
        ));
        let links = Arc::new(FakeLinks::new());
        let computer = neha::id::Id::new();
        let run_id = neha::id::Id::new();
        let waiter = tokio::spawn({
            let queue = Arc::clone(&queue);
            let links = Arc::clone(&links);
            async move {
                let (_hold, mut cancel) = queue.hold_cancel(run_id);
                super::pump::wait_for_local_reconnect(
                    &queue,
                    links.as_ref(),
                    computer,
                    || false,
                    &mut cancel,
                )
                .await;
            }
        });
        clock.wait_for_sleepers(1).await;
        assert!(!waiter.is_finished());
        match action {
            "drain" => queue.begin_drain(),
            "stop" => queue.stop(),
            _ => queue.cancel_run(run_id),
        }
        tokio::time::timeout(Duration::from_secs(1), waiter)
            .await
            .expect("drain, stop, and cancel end the reconnect wait immediately")
            .expect("the waiter does not panic");
    }
}

#[tokio::test]
async fn local_reconnect_grace_ends_at_the_shared_startup_deadline() {
    use std::sync::Arc;
    use std::time::Duration;

    let clock = Arc::new(neha_record::clock::ManualClock::default());
    let queue = Arc::new(super::RunQueue::with_clock(
        Arc::clone(&clock) as Arc<dyn neha_record::clock::Clock>
    ));
    let links = Arc::new(FakeLinks::new());
    let computer = neha::id::Id::new();
    let waiter = tokio::spawn({
        let queue = Arc::clone(&queue);
        let links = Arc::clone(&links);
        async move {
            let run_id = neha::id::Id::new();
            let (_hold, mut cancel) = queue.hold_cancel(run_id);
            super::pump::wait_for_local_reconnect(
                &queue,
                links.as_ref(),
                computer,
                || false,
                &mut cancel,
            )
            .await;
        }
    });
    clock.wait_for_sleepers(1).await;
    assert!(!waiter.is_finished());
    clock.advance(Duration::from_secs(10));
    tokio::time::timeout(Duration::from_secs(1), waiter)
        .await
        .expect("the shared ten-second deadline releases the wait")
        .expect("the waiter does not panic");

    // A Run resuming after the deadline does not wait at all.
    let late = tokio::time::timeout(Duration::from_millis(100), async {
        let run_id = neha::id::Id::new();
        let (_hold, mut cancel) = queue.hold_cancel(run_id);
        super::pump::wait_for_local_reconnect(
            &queue,
            links.as_ref(),
            computer,
            || false,
            &mut cancel,
        )
        .await;
    })
    .await;
    assert!(
        late.is_ok(),
        "the grace does not wait past the startup deadline"
    );
}

#[tokio::test]
async fn local_reconnect_grace_skips_when_the_port_publishes_no_changes() {
    use std::sync::Arc;
    use std::time::Duration;

    let clock = Arc::new(neha_record::clock::ManualClock::default());
    let queue = Arc::new(super::RunQueue::with_clock(
        Arc::clone(&clock) as Arc<dyn neha_record::clock::Clock>
    ));
    let links = FakeLinks::silent();
    let computer = neha::id::Id::new();
    let run_id = neha::id::Id::new();
    let (_hold, mut cancel) = queue.hold_cancel(run_id);
    tokio::time::timeout(
        Duration::from_millis(100),
        super::pump::wait_for_local_reconnect(&queue, &links, computer, || false, &mut cancel),
    )
    .await
    .expect("a port with no change stream skips the wait instead of sleeping");
    assert_eq!(clock.sleepers(), 0);
}

#[tokio::test]
async fn local_reconnect_grace_wakes_on_a_lagged_broadcast() {
    use std::sync::Arc;
    use std::time::Duration;

    let clock = Arc::new(neha_record::clock::ManualClock::default());
    let queue = Arc::new(super::RunQueue::with_clock(
        Arc::clone(&clock) as Arc<dyn neha_record::clock::Clock>
    ));
    let links = Arc::new(FakeLinks::new());
    let computer = neha::id::Id::new();
    let waiter = tokio::spawn({
        let queue = Arc::clone(&queue);
        let links = Arc::clone(&links);
        async move {
            let run_id = neha::id::Id::new();
            let (_hold, mut cancel) = queue.hold_cancel(run_id);
            super::pump::wait_for_local_reconnect(
                &queue,
                links.as_ref(),
                computer,
                || false,
                &mut cancel,
            )
            .await;
        }
    });
    clock.wait_for_sleepers(1).await;
    // Connect first, then overflow the receiver's buffer so the online event
    // itself is displaced: the receiver observes Lagged and must re-check
    // `links.online(computer)` instead of waiting for the ten-second deadline.
    links.connect(computer);
    links.send_noise(20);
    tokio::time::timeout(Duration::from_secs(1), waiter)
        .await
        .expect("a lagged online broadcast wakes the wait")
        .expect("the waiter does not panic");
    assert_eq!(clock.sleepers(), 0);
}

#[test]
fn authorized_local_computer_is_a_reconnect_grace_target() {
    let owner = neha::id::Id::new();
    let home = neha::id::Id::new();
    let granted = neha::id::Id::new();
    let bot = neha::id::Id::new();
    let mut state = neha_record::state::State::default();
    state.computers.insert(
        home,
        serde_json::from_value(serde_json::json!({
            "id": home, "owner": owner, "kind": "hosted", "online": true,
            "workspace": "workspaces/home", "name": "Home",
            "sharing": "exclusive", "space": false,
        }))
        .unwrap(),
    );
    state.computers.insert(
        granted,
        serde_json::from_value(serde_json::json!({
            "id": granted, "owner": owner, "kind": "local", "online": false,
            "workspace": "workspaces/granted", "name": "Laptop",
            "sharing": "exclusive", "space": false,
        }))
        .unwrap(),
    );
    state.bots.insert(
        bot,
        serde_json::from_value(serde_json::json!({
            "id": bot, "owner": owner, "name": "Scout",
            "computer": home, "chat": neha::id::Id::new(),
        }))
        .unwrap(),
    );
    let mut run = run_view();
    run.bot = bot;
    run.computer = Some(home);
    run.actions = vec![neha_record::state::ActionView {
        id: neha::id::Id::new(),
        step: 1,
        tool: "shell".to_owned(),
        arguments: serde_json::json!({"command": "pwd"}),
        server: None,
        skill: None,
        script: None,
        script_sha256: None,
        computer: Some(granted),
        finished: true,
        status: neha::record::ActionStatus::Unknown,
        output: String::new(),
        shell: None,
        truncated: false,
        omitted_bytes: 0,
        error: Some(crate::run::RESTART_UNKNOWN_TIER2_MARKER.to_owned()),
        image: None,
        refused_reason: None,
        refused_computer: None,
    }];
    assert_eq!(
        super::pump::restart_grace_targets(&state, &run),
        vec![granted],
        "a restart-closed action on a granted Local Computer is the grace target"
    );
    state.computers.get_mut(&home).unwrap().kind = "local".to_owned();
    assert_eq!(
        super::pump::restart_grace_targets(&state, &run),
        vec![granted, home],
        "a granted Local target and a different Local Home share one deadline"
    );
    run.actions[0].finished = true;
    run.actions[0].error = None;
    run.actions[0].status = neha::record::ActionStatus::Succeeded;
    assert_eq!(
        super::pump::restart_grace_targets(&state, &run),
        vec![home],
        "a finished ordinary action does not redirect the grace target"
    );
}

#[test]
fn recovery_jitter_is_per_run_deduped_skips_quiet_and_can_be_nonzero() {
    use std::time::Duration;

    let queue = super::RunQueue::new();
    queue.set_recovery_jitter_for_test(Duration::from_millis(10));
    let quiet = {
        let mut run = run_view();
        run.quiet = true;
        run
    };
    assert_eq!(
        queue.next_recovery_jitter(&quiet),
        Duration::ZERO,
        "a quiet recovered Run never draws a stagger delay or the first slot"
    );
    let first = run_view();
    assert_eq!(
        queue.next_recovery_jitter(&first),
        Duration::ZERO,
        "the first non-quiet recovered Run resumes immediately"
    );
    assert_eq!(
        queue.next_recovery_jitter(&first),
        Duration::ZERO,
        "a parked or re-entered Run never draws a second delay"
    );
    let mut nonzero_run = None;
    for _ in 0..100 {
        let run = run_view();
        let jitter = queue.next_recovery_jitter(&run);
        assert!(jitter <= Duration::from_millis(10));
        if !jitter.is_zero() {
            nonzero_run = Some(run);
            break;
        }
    }
    let nonzero_run =
        nonzero_run.expect("later distinct recovered Runs can draw a non-zero stagger");
    assert_eq!(
        queue.next_recovery_jitter(&nonzero_run),
        Duration::ZERO,
        "a Run that drew a non-zero stagger never draws a second delay"
    );
    assert!(
        queue
            .startup_jitter_seen
            .lock()
            .unwrap()
            .contains(&nonzero_run.id)
    );
    queue.forget_recovery_jitter(nonzero_run.id);
    assert!(
        !queue
            .startup_jitter_seen
            .lock()
            .unwrap()
            .contains(&nonzero_run.id)
    );
    queue.set_recovery_jitter_for_test(Duration::ZERO);
    assert_eq!(
        queue.next_recovery_jitter(&run_view()),
        Duration::ZERO,
        "the test override can disable the stagger"
    );
}

#[test]
fn a_run_resumed_note_skips_startup_recovery_grace_and_jitter() {
    let mut state = neha_record::state::State::default();
    let mut run = run_view();
    run.status = RunStatus::Running;
    state.runs.insert(run.id, run.clone());
    assert!(!super::pump::needs_startup_recovery_wait(&state, &run));
    state.mark_recovered(run.id);
    assert!(
        !super::pump::needs_startup_recovery_wait(&state, &run),
        "a runtime recovery without the startup marker skips startup grace and jitter"
    );
    state
        .resume_notes
        .insert(run.id, "the User handed the screen back".to_owned());
    assert!(
        !super::pump::needs_startup_recovery_wait(&state, &run),
        "a runtime RunResumed note skips startup grace and jitter"
    );
    state.resume_notes.clear();
    state.clear_recovered(run.id);
    state.mark_startup_recovered(run.id);
    assert!(
        super::pump::needs_startup_recovery_wait(&state, &run),
        "only the startup-recovered marker requests the startup wait"
    );
    state.clear_recovered(run.id);
    assert!(
        !super::pump::needs_startup_recovery_wait(&state, &run),
        "clear_recovered also clears the startup marker"
    );
    state.mark_startup_recovered(run.id);
    state.mark_final_recovered(run.id);
    assert!(
        !super::pump::needs_startup_recovery_wait(&state, &run),
        "a final-recovered Run skips the startup wait"
    );
    assert!(
        !state.is_startup_recovered(run.id),
        "a final-recovered Run clears the startup marker"
    );
}
