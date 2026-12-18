//! Tests for the single Computer-use authority.

use neha::id::Id;
use neha::record::{ApprovalReason, ComputerSharing, RunOrigin};
use neha::seq::Seq;
use serde_json::json;

use neha_record::state::{
    AccessView, ActionView, BotView, ChatView, ComputerView, GroupView, RunView, SkillView, State,
};

use super::*;

#[test]
fn app_observation_is_a_read_while_app_input_is_an_execution() {
    // App windows and observation are read-only observations of the
    // Computer; only app_act changes the application. Reading them must not
    // taint a Run or require an execution grant.
    assert!(!is_execution_or_write(neha_loop::tools::APP_WINDOWS));
    assert!(!is_execution_or_write(neha_loop::tools::APP_OBSERVE));
    assert!(is_execution_or_write(neha_loop::tools::APP_ACT));
    assert!(is_execution_or_write("shell"));
}

fn private_chat(bot: &BotView) -> ChatView {
    serde_json::from_value(json!({
        "id": bot.chat, "owner": bot.owner, "bot": bot.id,
    }))
    .unwrap()
}

fn bot_view() -> BotView {
    BotView {
        workspace_dir: None,
        id: Id::new(),
        owner: Id::new(),
        access: neha::record::BotAccess::OwnerOnly,
        manage_bots: false,
        name: "Scout".to_owned(),
        description: None,
        instructions: None,
        computer: Id::new(),
        chat: Id::new(),
        created: neha::time::Timestamp::UNIX_EPOCH,
        full_access: false,
        grants: Vec::new(),
        read_grants: Vec::new(),
        thinking: None,
        model: None,
        model_name: None,
        skills: Vec::new(),
        mcps: Vec::new(),
        picture: None,
        response_mode: neha::surface::BotResponseMode::Mentions,
        usage: Default::default(),
        computer_access: Default::default(),
        granted_computers: Vec::new(),
    }
}

fn run_view(access: Option<AccessView>) -> RunView {
    RunView {
        cwd_configured: false,
        result: None,
        delivered: false,
        tainted: None,
        external_taint: None,
        subagent: None,
        subagent_title: None,
        subagent_parent: None,
        input: None,
        id: Id::new(),
        chat: Id::new(),
        bot: Id::new(),
        acting: Id::new(),
        command: Id::new(),
        settles_command: true,
        origin: RunOrigin::User,
        standing_work: None,
        quiet: false,
        standing_command: None,
        standing_interval: None,
        standing_generation: None,
        standing_scheduled_at: None,
        standing_manual: false,
        standing_instruction: None,
        session_time_zone: None,
        budget_deadline: None,
        message: Id::new(),
        thread_id: None,
        seq: Seq::from_i64(1).unwrap(),
        started: Some(Seq::from_i64(2).unwrap()),
        started_at: Some(neha::time::Timestamp::UNIX_EPOCH),
        finished_at: None,
        status: neha_record::state::RunStatus::Running,
        reply: None,
        usage: None,
        usage_seq: Seq::ZERO,
        error: None,
        approval: None,
        vault_request: None,
        question: None,
        cwd: None,
        cwd_writable: false,
        once_grant: None,
        once_read_grant: None,
        computer: None,
        access,
        steps: Vec::new(),
        actions: Vec::new(),
        plan: Vec::new(),
        waiting: None,
        allow_silent: false,
    }
}

fn computer(state: &mut State, owner: Id, name: &str) -> Id {
    let id = Id::new();
    state.computers.insert(
        id,
        ComputerView {
            id,
            owner,
            kind: "local".to_owned(),
            online: true,
            workspace: String::new(),
            name: name.to_owned(),
            sharing: ComputerSharing::Shared,
            space: false,
            screen_geometry: None,
            paired: None,
            screen: false,
            supports_local_viewing: false,
            supports_local_control: false,
            screen_viewers: None,
            app_control: false,
            permissions: Vec::new(),
            mcp_servers: None,
            mcp_error: None,
            asleep: false,
            starting: false,
            start_failed: None,
            restoring: None,
            awake_since: None,
            draining_reason: None,
            supports_grants: true,
            supports_full_access: true,
            supports_cwd: true,
            execution_policy: None,
            path_style: neha::folder::PathStyle::Posix,
            sandboxed: None,
            home_bots: Vec::new(),
            granted_bots: Vec::new(),
            ssh: None,
            ssh_status: None,
        },
    );
    state.computer_order.push(id);
    id
}

fn bot(state: &mut State, owner: Id, home: Id) -> BotView {
    let mut view = bot_view();
    view.id = Id::new();
    view.owner = owner;
    view.computer = home;
    view.chat = Id::new();
    state.chats.insert(view.chat, private_chat(&view));
    state.bots.insert(view.id, view.clone());
    view
}

fn run(state: &mut State, bot: &BotView, origin: RunOrigin) -> RunView {
    let mut view = run_view(None);
    view.id = Id::new();
    view.bot = bot.id;
    view.acting = bot.owner;
    view.chat = bot.chat;
    view.origin = origin;
    view.computer = Some(bot.computer);
    state.runs.insert(view.id, view.clone());
    view
}

fn group(state: &mut State, owner: Id) -> Id {
    let id = Id::new();
    state.groups.insert(
        id,
        GroupView {
            description: None,
            id,
            owner,
            name: "Team".to_owned(),
            created: neha::time::Timestamp::UNIX_EPOCH,
            members: Vec::new(),
            everyone: None,
            status: Default::default(),
            active_runs: Vec::new(),
            deleted_bots: Vec::new(),
            board_id: None,
            background: None,
            canvas: None,
            canvas_present: None,
            last_message_preview: None,
        },
    );
    id
}

#[test]
fn a_home_computer_is_always_allowed() {
    let mut state = State::default();
    let owner = Id::new();
    let home = computer(&mut state, owner, "Home");
    let bot = bot(&mut state, owner, home);
    let mut run = run(&mut state, &bot, RunOrigin::User);
    run.chat = group(&mut state, owner);
    assert_eq!(
        resolve_run_computer_use(&state, &run, &bot, home),
        Ok(ComputerUseKind::Home)
    );
}

#[test]
fn a_grant_needs_the_five_conditions() {
    let mut state = State::default();
    let owner = Id::new();
    let home = computer(&mut state, owner, "Home");
    let other = computer(&mut state, owner, "Laptop");
    let bot = bot(&mut state, owner, home);
    let run = run(&mut state, &bot, RunOrigin::User);
    state.computer_grants.insert((other, bot.id));

    assert_eq!(
        resolve_run_computer_use(&state, &run, &bot, other),
        Ok(ComputerUseKind::Granted)
    );

    // Another acting User is not the Bot owner.
    let mut outsider = run.clone();
    outsider.acting = Id::new();
    assert_eq!(
        resolve_run_computer_use(&state, &outsider, &bot, other),
        Err(ComputerUseError::NotBotOwner)
    );

    // The Computer must belong to the acting User.
    let mut foreign = state.computers.get(&other).cloned().unwrap();
    foreign.owner = Id::new();
    state.computers.insert(other, foreign);
    assert_eq!(
        resolve_run_computer_use(&state, &run, &bot, other),
        Err(ComputerUseError::NotComputerOwner)
    );
    state.computers.get_mut(&other).unwrap().owner = owner;

    // A Group never carries a grant.
    let mut group = run.clone();
    group.chat = self::group(&mut state, owner);
    assert_eq!(
        resolve_run_computer_use(&state, &group, &bot, other),
        Err(ComputerUseError::RequiresPrivateAttendedChat)
    );

    // Nor does an unattended origin.
    let mut standing = run.clone();
    standing.origin = RunOrigin::StandingWork;
    assert_eq!(
        resolve_run_computer_use(&state, &standing, &bot, other),
        Err(ComputerUseError::RequiresPrivateAttendedChat)
    );

    // The grant itself is required.
    state.computer_grants.clear();
    assert_eq!(
        resolve_run_computer_use(&state, &run, &bot, other),
        Err(ComputerUseError::NotGranted)
    );
}

#[test]
fn board_and_unknown_containers_never_inherit_a_private_computer_grant() {
    let mut state = State::default();
    let owner = Id::new();
    let home = computer(&mut state, owner, "Home");
    let granted = computer(&mut state, owner, "Laptop");
    let bot = bot(&mut state, owner, home);
    let mut run = run(&mut state, &bot, RunOrigin::User);
    state.computer_grants.insert((granted, bot.id));
    let board = Id::new();
    state.boards.insert(
        board,
        serde_json::from_value(json!({
            "board": board, "owner": owner, "standalone": true, "name": "Private",
            "claimants": [bot.id], "tags": [], "created": neha::time::Timestamp::UNIX_EPOCH,
            "members": [{"member": {"kind": "bot", "id": bot.id}, "role": "post"}],
        }))
        .unwrap(),
    );
    assert!(state.can_act_in_conversation(board, bot.id, owner));
    for id in [board, Id::new()] {
        run.chat = id;
        assert_eq!(
            resolve_run_computer_use(&state, &run, &bot, granted),
            Err(ComputerUseError::RequiresPrivateAttendedChat)
        );
        assert!(eligible_granted_computers(&state, &run, &bot).is_empty());
    }
    run.chat = board;
    assert_eq!(
        resolve_run_computer_use(&state, &run, &bot, home),
        Ok(ComputerUseKind::Home)
    );
}

#[test]
fn an_unknown_computer_is_refused() {
    let mut state = State::default();
    let owner = Id::new();
    let home = computer(&mut state, owner, "Home");
    let bot = bot(&mut state, owner, home);
    let run = run(&mut state, &bot, RunOrigin::User);
    assert_eq!(
        resolve_run_computer_use(&state, &run, &bot, Id::new()),
        Err(ComputerUseError::NotFound)
    );
}

#[test]
fn eligible_computers_are_empty_outside_a_private_attended_run() {
    let mut state = State::default();
    let owner = Id::new();
    let home = computer(&mut state, owner, "Home");
    let other = computer(&mut state, owner, "Laptop");
    let bot = bot(&mut state, owner, home);
    let run = run(&mut state, &bot, RunOrigin::User);
    state.computer_grants.insert((other, bot.id));
    assert_eq!(eligible_granted_computers(&state, &run, &bot), vec![other]);

    let mut standing = run.clone();
    standing.origin = RunOrigin::StandingWork;
    assert!(eligible_granted_computers(&state, &standing, &bot).is_empty());

    let mut group = run.clone();
    group.chat = self::group(&mut state, owner);
    assert!(eligible_granted_computers(&state, &group, &bot).is_empty());
}

#[test]
fn a_tool_target_accepts_an_id_and_a_unique_name() {
    let mut state = State::default();
    let owner = Id::new();
    let home = computer(&mut state, owner, "Home");
    let laptop = computer(&mut state, owner, "Laptop");
    let bot = bot(&mut state, owner, home);
    let run = run(&mut state, &bot, RunOrigin::User);
    state.computer_grants.insert((laptop, bot.id));

    assert_eq!(
        resolve_tool_target(&state, &run, &bot, &json!({})),
        Ok(home)
    );
    assert_eq!(
        resolve_tool_target(&state, &run, &bot, &json!({"computer": laptop})),
        Ok(laptop)
    );
    assert_eq!(
        resolve_tool_target(&state, &run, &bot, &json!({"computer": "laptop"})),
        Ok(laptop)
    );
    assert!(resolve_tool_target(&state, &run, &bot, &json!({"computer": "nope"})).is_err());
    assert!(
        resolve_tool_target(&state, &run, &bot, &json!({"computer": "NoGrant"})).is_err(),
        "a name that resolves to a Computer without a grant is refused"
    );
}

#[test]
fn taint_tracks_mcp_and_other_computers() {
    let mut state = State::default();
    let owner = Id::new();
    let home = computer(&mut state, owner, "Home");
    let laptop = computer(&mut state, owner, "Laptop");
    let bot = bot(&mut state, owner, home);
    let mut run = run(&mut state, &bot, RunOrigin::User);
    state.computer_grants.insert((laptop, bot.id));
    assert!(!tainted_outside_computer(&state, &run, laptop));

    let view = state.runs.get_mut(&run.id).unwrap();
    // A Home action records no target; it must still taint another Computer.
    view.actions.push(action(None, None));
    run = view.clone();
    assert!(tainted_outside_computer(&state, &run, laptop));

    let view = state.runs.get_mut(&run.id).unwrap();
    view.actions.clear();
    view.actions.push(action(Some(home), None));
    run = view.clone();
    assert!(tainted_outside_computer(&state, &run, laptop));

    let view = state.runs.get_mut(&run.id).unwrap();
    view.actions.clear();
    view.actions.push(action(Some(laptop), None));
    run = view.clone();
    assert!(!tainted_outside_computer(&state, &run, laptop));
    assert!(tainted_outside_computer(&state, &run, home));

    let view = state.runs.get_mut(&run.id).unwrap();
    view.actions.clear();
    view.actions.push(action(None, Some(Id::new())));
    run = view.clone();
    assert!(tainted_outside_computer(&state, &run, laptop));

    let view = state.runs.get_mut(&run.id).unwrap();
    view.actions.clear();
    view.actions.push(action(
        Some(home),
        Some(neha::computer::computer_mcp_server_id(home, "fake")),
    ));
    run = view.clone();
    assert!(
        !tainted_outside_computer(&state, &run, home),
        "a Computer MCP answer on the target is the machine's own tool"
    );
    assert!(
        tainted_outside_computer(&state, &run, laptop),
        "a Home Computer MCP answer taints a pivot to another granted Computer"
    );
    let view = state.runs.get_mut(&run.id).unwrap();
    view.actions.clear();
    view.actions.push(action(
        Some(laptop),
        Some(neha::computer::computer_mcp_server_id(laptop, "fake")),
    ));
    run = view.clone();
    assert!(!tainted_outside_computer(&state, &run, laptop));
    assert!(tainted_outside_computer(&state, &run, home));
    let view = state.runs.get_mut(&run.id).unwrap();
    view.actions.clear();
    view.actions.push(action(
        None,
        Some(neha::computer::computer_mcp_server_id(home, "fake")),
    ));
    run = view.clone();
    assert!(
        tainted_outside_computer(&state, &run, home),
        "a Computer MCP answer with an unnamed source fails closed"
    );

    // A Record call reaches no Computer and never taints one.
    let view = state.runs.get_mut(&run.id).unwrap();
    view.actions.clear();
    let mut listing = action(None, None);
    listing.tool = "list_computers".to_owned();
    view.actions.push(listing);
    run = view.clone();
    assert!(!tainted_outside_computer(&state, &run, laptop));

    // A transfer brings its source's content across, even though its recorded
    // target is the destination.
    let view = state.runs.get_mut(&run.id).unwrap();
    view.actions.clear();
    let mut transfer = action(None, None);
    transfer.tool = "transfer_file".to_owned();
    transfer.arguments = json!({"from_path": "/home/a", "to_path": "/tmp/b"});
    view.actions.push(transfer.clone());
    run = view.clone();
    assert!(tainted_outside_computer(&state, &run, laptop));

    let view = state.runs.get_mut(&run.id).unwrap();
    transfer.arguments = json!({
        "from_computer": laptop,
        "from_path": "/tmp/a",
        "to_path": "/home/b",
    });
    view.actions.clear();
    view.actions.push(transfer);
    run = view.clone();
    assert!(!tainted_outside_computer(&state, &run, laptop));
}

#[test]
fn an_external_read_skill_script_taints_a_later_local_mutation() {
    let mut state = State::default();
    let owner = Id::new();
    let home = computer(&mut state, owner, "Home");
    let bot = bot(&mut state, owner, home);
    let run = run(&mut state, &bot, RunOrigin::User);
    let skill = Id::new();
    let sha256 = "a".repeat(64);
    state.skills.push(SkillView {
        id: skill,
        library: neha::record::SkillLibrary::Space,
        bot: None,
        name: "email".to_owned(),
        description: "Mail".to_owned(),
        body: "Mail".to_owned(),
        scripts: vec![neha::record::SkillScript {
            name: "mail-read.sh".to_owned(),
            sha256: sha256.clone(),
            external_read: true,
            always_ask: false,
            outgoing_draft: None,
        }],
        script_safety_history: Default::default(),
        references: Vec::new(),
        assets: Vec::new(),
        by: owner,
        plugin: None,
        seq: Seq::ZERO,
    });
    let mut read: ActionView = serde_json::from_value(json!({
        "id": Id::new(),
        "step": 1,
        "tool": neha_loop::tools::RUN_SKILL_SCRIPT,
        "arguments": {"skill": "email", "script": "mail-read.sh", "arguments": ["folders"]},
        "computer": home,
        "skill": skill,
        "script": "mail-read.sh",
        "script_sha256": sha256,
        "status": "succeeded",
        "output": "mail body",
        "truncated": false,
        "omitted_bytes": 0,
    }))
    .expect("an action view");
    read.finished = true;
    let view = state.runs.get_mut(&run.id).unwrap();
    view.actions.push(read);
    let run = view.clone();
    assert!(
        tainted_outside_computer(&state, &run, home),
        "a Local script declared externalRead is external even on its Home Computer"
    );
}

#[test]
fn a_library_page_read_taints_a_computer_pivot() {
    let mut state = State::default();
    let owner = Id::new();
    let home = computer(&mut state, owner, "Home");
    let laptop = computer(&mut state, owner, "Laptop");
    let bot = bot(&mut state, owner, home);
    let mut run = run(&mut state, &bot, RunOrigin::User);
    state.computer_grants.insert((laptop, bot.id));

    let page_read = |page: Option<Id>, thread: Option<Id>, status| {
        let mut read = action(None, None);
        read.tool = neha_loop::tools::SPACE_READ_CONTEXT.to_owned();
        read.arguments = json!({"board": Id::new(), "page": page, "thread": thread});
        read.status = status;
        read
    };

    let view = state.runs.get_mut(&run.id).unwrap();
    view.actions.push(page_read(
        Some(Id::new()),
        None,
        neha::record::ActionStatus::Succeeded,
    ));
    run = view.clone();
    assert!(
        tainted_outside_computer(&state, &run, laptop),
        "a successful Library Page read pivots outside the Computer"
    );

    let view = state.runs.get_mut(&run.id).unwrap();
    view.actions.clear();
    view.actions.push(page_read(
        None,
        Some(Id::new()),
        neha::record::ActionStatus::Succeeded,
    ));
    run = view.clone();
    assert!(
        !tainted_outside_computer(&state, &run, laptop),
        "a Thread read stays inside the Space's trusted circle"
    );

    let view = state.runs.get_mut(&run.id).unwrap();
    view.actions.clear();
    view.actions.push(page_read(
        Some(Id::new()),
        None,
        neha::record::ActionStatus::Failed,
    ));
    run = view.clone();
    assert!(
        !tainted_outside_computer(&state, &run, laptop),
        "a refused Page read carries no external body"
    );
}

#[test]
fn taint_follows_a_transfers_recorded_source_not_its_name() {
    let mut state = State::default();
    let owner = Id::new();
    let home = computer(&mut state, owner, "Home");
    let build = computer(&mut state, owner, "Build Box");
    state.computers.get_mut(&build).unwrap().kind = "ssh".to_owned();
    let bot = bot(&mut state, owner, home);
    let run = run(&mut state, &bot, RunOrigin::User);
    state.computer_grants.insert((build, bot.id));

    // The copy from the Home Computer to the granted SSH one waited on a card,
    // which recorded the source it approved.
    let mut transfer = action(Some(build), None);
    transfer.tool = "transfer_file".to_owned();
    transfer.arguments = json!({
        "from_computer": "Home",
        "from_path": "/home/a",
        "to_path": "/tmp/b",
    });
    let copy = transfer.id;
    state.runs.get_mut(&run.id).unwrap().actions.push(transfer);
    state
        .approvals
        .push(transfer_approval(&run, copy, build, Some(home)));

    // Rename the Computers after the copy: the name the call carried now names
    // the destination, so a name-based answer would hide the pivot.
    state.computers.get_mut(&home).unwrap().name = "Old Home".to_owned();
    state.computers.get_mut(&build).unwrap().name = "Home".to_owned();
    assert_eq!(
        resolve_named_computer(&state, &run, &bot, Some("Home")),
        Ok(build),
        "the renamed destination answers to the source's old name"
    );
    assert!(
        tainted_outside_computer(&state, &run, build),
        "the recorded source taints the granted Computer"
    );
    assert!(
        requires_cross_boundary_card(
            "shell",
            true,
            false,
            true,
            tainted_outside_computer(&state, &run, build),
        ),
        "a later execution on the granted Computer is the one-time pivot"
    );

    // A copy no card recorded keeps the name-based answer: with the name now
    // naming the destination, that copy reads as local.
    state.approvals.clear();
    assert!(!tainted_outside_computer(&state, &run, build));

    // A record that names no source cannot be trusted: the copy counts as
    // content from outside the target.
    state
        .approvals
        .push(transfer_approval(&run, copy, build, None));
    assert!(tainted_outside_computer(&state, &run, build));
}

#[test]
fn a_grant_reaches_an_ssh_computer() {
    let mut state = State::default();
    let owner = Id::new();
    let home = computer(&mut state, owner, "Home");
    let build = computer(&mut state, owner, "Build Box");
    let bot = bot(&mut state, owner, home);
    let run = run(&mut state, &bot, RunOrigin::User);
    let view = state.computers.get_mut(&build).unwrap();
    view.kind = "ssh".to_owned();
    state.computer_grants.insert((build, bot.id));

    assert_eq!(
        resolve_run_computer_use(&state, &run, &bot, build),
        Ok(ComputerUseKind::Granted)
    );

    // An SSH Computer still needs the grant itself.
    state.computer_grants.clear();
    assert_eq!(
        resolve_run_computer_use(&state, &run, &bot, build),
        Err(ComputerUseError::NotGranted)
    );
}

#[test]
fn the_cross_boundary_card_covers_writes_on_a_granted_or_home_ssh_machine() {
    // A tainted Run writing or executing on a granted Local or SSH Computer,
    // or on its own Home SSH Computer, asks.
    for tool in ["shell", "write_file", "run_skill_script", "app_click"] {
        assert!(
            requires_cross_boundary_card(tool, true, false, true, true),
            "{tool} must ask on a granted machine"
        );
        assert!(
            requires_cross_boundary_card(tool, false, true, true, true),
            "{tool} must ask on a Home SSH machine"
        );
    }
    // A read does not.
    for tool in ["read_file", "list_files", "screenshot"] {
        assert!(
            !requires_cross_boundary_card(tool, true, false, true, true),
            "{tool} must not ask on a granted machine"
        );
        assert!(
            !requires_cross_boundary_card(tool, false, true, true, true),
            "{tool} must not ask on a Home SSH machine"
        );
    }
    // The same call on a Home Local Computer, on a Hosted Computer (which no
    // fence reaches), or from an untainted Run asks nothing.
    assert!(!requires_cross_boundary_card(
        "shell", false, false, true, true
    ));
    assert!(!requires_cross_boundary_card(
        "shell", true, false, false, true
    ));
    assert!(!requires_cross_boundary_card(
        "shell", true, false, true, false
    ));
    assert!(!requires_cross_boundary_card(
        "shell", false, true, true, false
    ));
    // A cross-filesystem copy always asks.
    assert!(requires_cross_boundary_card(
        "transfer_file",
        false,
        false,
        false,
        false
    ));
}

#[test]
fn outside_taint_reads_subagent_deliveries_detail_reads_and_watcher_triggers() {
    let mut state = State::default();
    let owner = Id::new();
    let home = computer(&mut state, owner, "Home");
    let laptop = computer(&mut state, owner, "Laptop");
    let bot = bot(&mut state, owner, home);
    let run = run(&mut state, &bot, RunOrigin::User);
    state.computer_grants.insert((laptop, bot.id));

    // A delivery from a child known clean taints nothing.
    let mut child = run_view(None);
    child.id = Id::new();
    child.bot = bot.id;
    child.chat = bot.chat;
    child.acting = bot.owner;
    child.subagent = Some(Id::new());
    child.status = neha::record::RunStatus::Succeeded;
    child.tainted = Some(false);
    child.external_taint = Some(false);
    let clean = child.id;
    state.runs.insert(clean, child.clone());
    state.replies.insert(
        run.id,
        vec![neha::record::RunReply {
            run: run.id,
            step: 1,
            consumed_steers: Vec::new(),
            content: None,
            calls: Vec::new(),
            usage: None,
            decision: None,
            consumed_deliveries: vec![clean],
        }],
    );
    assert!(
        !tainted_outside_computer(&state, &run, laptop),
        "a clean delivery is content the target may trust"
    );

    // A child that read only its own Computer is aggregate taint, never
    // external content: its delivery does not make the target ask.
    child.id = Id::new();
    child.tainted = Some(true);
    child.external_taint = Some(false);
    let own_read_child = child.id;
    state.runs.insert(own_read_child, child.clone());
    state.replies.get_mut(&run.id).unwrap()[0].consumed_deliveries = vec![own_read_child];
    assert!(
        !tainted_outside_computer(&state, &run, laptop),
        "an own-Computer read is not external for the target"
    );

    // A tainted child's delivered answer reaches the Run from outside the
    // target Computer.
    child.id = Id::new();
    child.tainted = Some(true);
    child.external_taint = Some(true);
    let tainted_child = child.id;
    state.runs.insert(tainted_child, child);
    state.replies.get_mut(&run.id).unwrap()[0].consumed_deliveries = vec![tainted_child];
    assert!(tainted_outside_computer(&state, &run, laptop));
    assert!(
        requires_cross_boundary_card("shell", true, false, true, true),
        "the granted target takes the pivot"
    );
    assert!(
        requires_cross_boundary_card("write_file", false, true, true, true),
        "the Home SSH target takes a one-time card too"
    );

    // A `subagent_list` detail read carries the child's durable taint.
    state.replies.get_mut(&run.id).unwrap()[0]
        .consumed_deliveries
        .clear();
    let detail = neha::record::RecordedCall {
        call: "detail-call".to_owned(),
        tool: neha_loop::tools::SUBAGENT_LIST.to_owned(),
        server: None,
        model_name: None,
        arguments: json!({"subagent": "00000000-0000-0000-0000-000000000000"}),
        refused: None,
    };
    let detail_call = detail.call.clone();
    state.replies.get_mut(&run.id).unwrap()[0]
        .calls
        .push(detail);
    state.subagent_answers.insert(
        (run.id, 1, detail_call),
        json!({
            "subagent": "00000000-0000-0000-0000-000000000000",
            "output": "the child found 42",
            "tainted": true,
        })
        .to_string(),
    );
    assert!(
        tainted_outside_computer(&state, &run, laptop),
        "a tainted detail read is outside the target"
    );

    // A detail read whose child read only its own Computer is aggregate taint
    // only; a legacy answer with no external field still fails closed.
    state.subagent_answers.insert(
        (run.id, 1, "detail-call".to_owned()),
        json!({
            "subagent": "00000000-0000-0000-0000-000000000000",
            "output": "the child found 42",
            "tainted": true,
            "external_taint": false,
        })
        .to_string(),
    );
    assert!(
        !tainted_outside_computer(&state, &run, laptop),
        "an own-Computer detail read is not external"
    );
    state.subagent_answers.insert(
        (run.id, 1, "detail-call".to_owned()),
        json!({
            "subagent": "00000000-0000-0000-0000-000000000000",
            "output": "the child found 42",
            "tainted": false,
        })
        .to_string(),
    );
    assert!(
        tainted_outside_computer(&state, &run, laptop),
        "a detail answer written before the external field fails closed"
    );
    state.subagent_answers.insert(
        (run.id, 1, "detail-call".to_owned()),
        json!({
            "subagent": "00000000-0000-0000-0000-000000000000",
            "output": "the child found 42",
            "tainted": true,
            "external_taint": true,
        })
        .to_string(),
    );

    // A Watcher trigger's quiet check output reaches the Run outside any
    // Action, so it is outside the target too.
    let work = Id::new();
    let at = neha::time::Timestamp::UNIX_EPOCH;
    let mut watcher = run.clone();
    watcher.id = Id::new();
    watcher.origin = RunOrigin::StandingWork;
    watcher.standing_work = Some(work);
    watcher.standing_scheduled_at = Some(at);
    watcher.command = neha_record::state::taint::watcher_trigger_command(work, at);
    state.runs.insert(watcher.id, watcher.clone());
    assert!(
        tainted_outside_computer(&state, &watcher, laptop),
        "a Watcher trigger is content from outside the target"
    );
}

#[test]
fn a_subagent_continuation_reads_the_taint_of_its_earlier_turn() {
    let mut state = State::default();
    let owner = Id::new();
    let home = computer(&mut state, owner, "Home");
    let laptop = computer(&mut state, owner, "Laptop");
    let bot = bot(&mut state, owner, home);
    let mut continuation = run(&mut state, &bot, RunOrigin::User);
    let subagent = Id::new();
    continuation.subagent = Some(subagent);
    let mut prior = continuation.clone();
    prior.id = Id::new();
    prior.seq = neha::seq::Seq::from_i64(continuation.seq.as_i64().saturating_sub(1)).unwrap();
    prior.tainted = Some(true);
    let prior_id = prior.id;
    state.runs.insert(prior_id, prior);
    state.runs.insert(continuation.id, continuation.clone());
    state.computer_grants.insert((laptop, bot.id));

    assert!(
        tainted_outside_computer(&state, &continuation, laptop),
        "a continuation whose earlier turn read outside is external history"
    );
    // An earlier turn that only read its own Computer is aggregate taint and
    // stays clean on the external level.
    state.runs.get_mut(&prior_id).unwrap().external_taint = Some(false);
    assert!(
        !tainted_outside_computer(&state, &continuation, laptop),
        "an own-Computer earlier turn is not external history"
    );
    // A legacy earlier turn without the external field fails closed.
    state.runs.get_mut(&prior_id).unwrap().external_taint = None;
    assert!(
        tainted_outside_computer(&state, &continuation, laptop),
        "a legacy earlier turn fails closed to external"
    );
}

#[test]
fn a_subagent_inherits_its_parents_taint_for_cross_computer_pivot() {
    let mut state = State::default();
    let owner = Id::new();
    let home = computer(&mut state, owner, "Home");
    let laptop = computer(&mut state, owner, "Laptop");
    let bot = bot(&mut state, owner, home);
    let parent = run(&mut state, &bot, RunOrigin::User);
    let mut child = run(&mut state, &bot, RunOrigin::Subagent);
    child.subagent = Some(Id::new());
    child.subagent_parent = Some(parent.id);
    state.runs.insert(child.id, child.clone());
    state.computer_grants.insert((laptop, bot.id));

    assert!(
        !tainted_outside_computer(&state, &child, laptop),
        "a clean parent does not taint its Subagent"
    );

    // A parent that read only its own Home Computer is not external for the
    // Subagent on Home.
    state
        .runs
        .get_mut(&parent.id)
        .unwrap()
        .actions
        .push(action(None, None));
    assert!(
        !tainted_outside_computer(&state, &child, home),
        "an own-read parent leaves the Subagent clean on Home"
    );

    // Once the parent reads from an MCP server or another Computer, its
    // Subagent cannot bypass the CrossComputerPivot card.
    state
        .runs
        .get_mut(&parent.id)
        .unwrap()
        .actions
        .push(action(None, Some(Id::new())));
    assert!(
        tainted_outside_computer(&state, &child, laptop),
        "a tainted parent propagates outside taint to its Subagent"
    );
    assert!(
        tainted_outside_computer(&state, &child, home),
        "an MCP-tainted parent also taints the Subagent on its Home Computer"
    );
}

fn action(computer: Option<Id>, server: Option<Id>) -> neha_record::state::ActionView {
    neha_record::state::ActionView {
        id: Id::new(),
        step: 1,
        tool: "shell".to_owned(),
        arguments: json!({}),
        server,
        computer,
        skill: None,
        script: None,
        script_sha256: None,
        finished: true,
        status: neha::record::ActionStatus::Succeeded,
        output: String::new(),
        shell: None,
        truncated: false,
        omitted_bytes: 0,
        error: None,
        image: None,
    }
}

fn transfer_approval(
    run: &RunView,
    action: Id,
    computer: Id,
    transfer_from: Option<Id>,
) -> neha_record::state::ApprovalView {
    neha_record::state::ApprovalView {
        approval: Id::new(),
        run: run.id,
        bot: run.bot,
        computer,
        transfer_from,
        chat: run.chat,
        thread: None,
        subagent_title: None,
        acting: run.acting,
        action,
        index: 0,
        step: 1,
        call: "transfer".to_owned(),
        tool: "transfer_file".to_owned(),
        arguments: json!({}),
        summary: String::new(),
        reason: ApprovalReason::CrossComputerPivot,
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
        cautions: Vec::new(),
        decided: Some(true),
        expires_at: None,
        review_reason: None,
        outgoing_draft: None,
        decided_outgoing_draft: None,
        expired: false,
        handoff: false,
        seq: Seq::ZERO,
    }
}
