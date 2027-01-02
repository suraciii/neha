//! Tests for the single Computer-use authority.

use neha::id::Id;
use neha::record::{ComputerSharing, RunOrigin};
use neha::seq::Seq;
use serde_json::json;

use neha_record::state::{
    AccessView, ActionView, BotView, ChatView, ComputerView, GroupView, RunView, SkillView, State,
};

use super::*;

fn private_chat(bot: &BotView) -> ChatView {
    serde_json::from_value(json!({
        "id": bot.chat, "owner": bot.owner, "bot": bot.id,
    }))
    .unwrap()
}

fn bot_view() -> BotView {
    BotView {
        working_dir: None,
        id: Id::new(),
        owner: Id::new(),
        access: neha::record::BotAccess::OwnerOnly,
        manage_bots: false,
        name: "Scout".to_owned(),
        description: None,
        starter_prompts: Vec::new(),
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
        owner_memory_count: None,
        uses_personal_model: None,
        skills: Vec::new(),
        mcps: Vec::new(),
        mcp_bot_credentials: Vec::new(),
        picture: None,
        response_mode: neha::surface::BotResponseMode::Mentions,
        usage: Default::default(),
        computer_access: Default::default(),
        granted_computers: Vec::new(),
    }
}

fn run_view(access: Option<AccessView>) -> RunView {
    RunView {
        queued_at: None,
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
        origin_attended: false,
        origin_automation: None,
        automation: None,
        quiet: false,
        automation_command: None,
        automation_interval: None,
        automation_generation: None,
        automation_scheduled_at: None,
        automation_manual: false,
        automation_instruction: None,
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
        error_code: None,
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
        locale: None,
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
            working_dir: String::new(),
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
            queued: None,
            start_failed: None,
            restoring: None,
            awake_since: None,
            draining_reason: None,
            supports_grants: true,
            supports_full_access: true,
            supports_cwd: true,
            execution_policy: None,
            app_grants: Vec::new(),
            require_foreground_consent: None,
            update_policy: None,
            path_style: neha::folder::PathStyle::Posix,
            sandboxed: None,
            home_bots: Vec::new(),
            granted_bots: Vec::new(),
            ssh: None,
            ssh_status: None,
            update_status: None,
            update_target_version: None,
            update_target_build_id: None,
            update_capability: None,
            missing_capabilities: None,
            update_progress: None,
            max_background_processes: None,
            max_background_processes_pinned: None,
            desktop_auto_install: None,
            desktop_power: None,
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
    if origin == RunOrigin::User {
        view.origin_attended = true;
        state.attended_runs.insert(view.id);
    }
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
            archived: false,
            has_archived_tasks: None,
            background: None,
            canvas: None,
            canvas_present: None,
            last_message_preview: None,
        },
    );
    id
}

fn share_group(state: &mut State, group: Id, member: Id) {
    state
        .groups
        .get_mut(&group)
        .expect("the group")
        .members
        .push(
            serde_json::from_value(json!({
                "member": {"kind": "user", "id": member},
                "role": "post",
            }))
            .unwrap(),
        );
}

fn solo_board(state: &mut State, owner: Id, bot: &BotView) -> Id {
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
    board
}

fn share_board(state: &mut State, board: Id, member: Id) {
    state
        .boards
        .get_mut(&board)
        .expect("the board")
        .members
        .push(
            serde_json::from_value(json!({
                "member": {"kind": "user", "id": member},
                "role": "post",
            }))
            .unwrap(),
        );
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

    // A solo Group keeps the owner's private trust and carries the grant.
    let solo_group = self::group(&mut state, owner);
    let mut group = run.clone();
    group.chat = solo_group;
    assert_eq!(
        resolve_run_computer_use(&state, &group, &bot, other),
        Ok(ComputerUseKind::Granted)
    );
    // A second human makes the Group shared, so the grant stops applying.
    share_group(&mut state, solo_group, Id::new());
    assert_eq!(
        resolve_run_computer_use(&state, &group, &bot, other),
        Err(ComputerUseError::RequiresPrivateAttendedChat)
    );

    // Nor does an unattended origin.
    let mut standing = run.clone();
    standing.origin = RunOrigin::Automation;
    standing.origin_attended = false;
    assert_eq!(
        resolve_run_computer_use(&state, &standing, &bot, other),
        Err(ComputerUseError::RequiresPrivateAttendedChat)
    );
    for origin in [RunOrigin::Subagent, RunOrigin::Automation] {
        let mut refused = run.clone();
        refused.origin = origin;
        refused.origin_attended = false;
        assert_eq!(
            resolve_run_computer_use(&state, &refused, &bot, other),
            Err(ComputerUseError::RequiresPrivateAttendedChat),
            "unattended {origin:?} must not carry a Computer Grant"
        );
    }
    // An owner-watched Subagent in a solo container inherits a Granted Local
    // Computer only when that machine is already allowed for this Bot (Allow
    // policy or prior lasting first-use consent), and never an SSH Computer or
    // a shared container.
    let mut watched_subagent = run.clone();
    watched_subagent.origin = RunOrigin::Subagent;
    watched_subagent.origin_attended = true;
    // Still AskFirst without prior first-use consent -> refused.
    assert_eq!(
        resolve_run_computer_use(&state, &watched_subagent, &bot, other),
        Err(ComputerUseError::RequiresPrivateAttendedChat),
        "an unapproved AskFirst Granted Local Computer must not be inherited by a Subagent"
    );
    // Permanently allowed via first_use_allowed under AskFirst -> allowed!
    state.first_use_allowed.insert((bot.id, owner, other));
    assert_eq!(
        resolve_run_computer_use(&state, &watched_subagent, &bot, other),
        Ok(ComputerUseKind::Granted),
        "an owner-watched solo Subagent inherits a first-use-allowed Granted Local Computer"
    );
    // Tightening the machine to AskEvery refuses Subagent inheritance even when
    // a historical first_use_allowed record remains.
    state.computers.get_mut(&other).unwrap().execution_policy =
        Some(neha::record::LocalExecutionPolicy::AskEvery);
    assert_eq!(
        resolve_run_computer_use(&state, &watched_subagent, &bot, other),
        Err(ComputerUseError::RequiresPrivateAttendedChat),
        "a Granted Local Computer tightened to AskEvery must not be inherited by a Subagent via stale first_use_allowed"
    );
    // Permanently allowed via machine Allow policy -> allowed!
    state.first_use_allowed.remove(&(bot.id, owner, other));
    state.computers.get_mut(&other).unwrap().execution_policy =
        Some(neha::record::LocalExecutionPolicy::Allow);
    assert_eq!(
        resolve_run_computer_use(&state, &watched_subagent, &bot, other),
        Ok(ComputerUseKind::Granted),
        "an owner-watched solo Subagent inherits a Run-directly Granted Local Computer"
    );
    // Shared Group -> refused even with Allow policy.
    let mut shared_subagent = watched_subagent.clone();
    shared_subagent.chat = solo_group;
    assert_eq!(
        resolve_run_computer_use(&state, &shared_subagent, &bot, other),
        Err(ComputerUseError::RequiresPrivateAttendedChat),
        "a Subagent in a shared container must never inherit a Granted Local Computer"
    );
    // Granted SSH Computer -> refused even for an owner-watched solo Subagent.
    let ssh_computer = Id::new();
    let mut ssh_view = state.computers[&other].clone();
    ssh_view.id = ssh_computer;
    ssh_view.kind = "ssh".to_owned();
    state.computers.insert(ssh_computer, ssh_view);
    state.computer_grants.insert((ssh_computer, bot.id));
    assert_eq!(
        resolve_run_computer_use(&state, &watched_subagent, &bot, ssh_computer),
        Err(ComputerUseError::RequiresPrivateAttendedChat),
        "a Subagent must never inherit a Granted SSH Computer"
    );
    state.computer_grants.remove(&(ssh_computer, bot.id));
    state.computers.remove(&ssh_computer);
    state.computers.get_mut(&other).unwrap().execution_policy = None;
    for origin in [
        RunOrigin::BoardTask,
        RunOrigin::SubagentDelivery,
        RunOrigin::ProcessEvent,
    ] {
        let mut allowed = run.clone();
        allowed.origin = origin;
        allowed.origin_attended = true;
        assert_eq!(
            resolve_run_computer_use(&state, &allowed, &bot, other),
            Ok(ComputerUseKind::Granted),
            "watched {origin:?} in a solo owner Chat carries the grant"
        );
    }

    // The grant itself is required.
    state.computer_grants.clear();
    assert_eq!(
        resolve_run_computer_use(&state, &run, &bot, other),
        Err(ComputerUseError::NotGranted)
    );
}

#[test]
fn a_solo_board_carries_a_computer_grant_until_shared_or_unknown() {
    let mut state = State::default();
    let owner = Id::new();
    let home = computer(&mut state, owner, "Home");
    let granted = computer(&mut state, owner, "Laptop");
    let bot = bot(&mut state, owner, home);
    let mut run = run(&mut state, &bot, RunOrigin::User);
    state.computer_grants.insert((granted, bot.id));
    let board = solo_board(&mut state, owner, &bot);
    assert!(state.can_act_in_conversation(board, bot.id, owner));
    run.chat = board;
    run.origin = RunOrigin::BoardTask;
    assert_eq!(
        resolve_run_computer_use(&state, &run, &bot, granted),
        Ok(ComputerUseKind::Granted)
    );
    assert_eq!(
        eligible_granted_computers(&state, &run, &bot),
        vec![granted]
    );
    share_board(&mut state, board, Id::new());
    assert_eq!(
        resolve_run_computer_use(&state, &run, &bot, granted),
        Err(ComputerUseError::RequiresPrivateAttendedChat)
    );
    assert!(eligible_granted_computers(&state, &run, &bot).is_empty());
    for origin in [RunOrigin::User, RunOrigin::SubagentDelivery] {
        run.origin = origin;
        assert_eq!(
            resolve_run_computer_use(&state, &run, &bot, granted),
            Err(ComputerUseError::RequiresPrivateAttendedChat)
        );
        assert!(eligible_granted_computers(&state, &run, &bot).is_empty());
    }
    // An unknown container never inherits a grant, even with an allowed
    // origin; the Home Computer itself stays available.
    run.chat = Id::new();
    run.origin = RunOrigin::User;
    assert_eq!(
        resolve_run_computer_use(&state, &run, &bot, granted),
        Err(ComputerUseError::RequiresPrivateAttendedChat)
    );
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
fn eligible_computers_follow_the_origin_and_solo_container_rules() {
    let mut state = State::default();
    let owner = Id::new();
    let home = computer(&mut state, owner, "Home");
    let other = computer(&mut state, owner, "Laptop");
    let bot = bot(&mut state, owner, home);
    let run = run(&mut state, &bot, RunOrigin::User);
    state.computer_grants.insert((other, bot.id));
    assert_eq!(eligible_granted_computers(&state, &run, &bot), vec![other]);

    for origin in [
        RunOrigin::BoardTask,
        RunOrigin::SubagentDelivery,
        RunOrigin::ProcessEvent,
    ] {
        let mut allowed = run.clone();
        allowed.origin = origin;
        allowed.origin_attended = true;
        assert_eq!(
            eligible_granted_computers(&state, &allowed, &bot),
            vec![other],
            "watched {origin:?} in a solo owner container"
        );
    }
    for origin in [RunOrigin::Subagent, RunOrigin::Automation] {
        let mut refused = run.clone();
        refused.origin = origin;
        refused.origin_attended = false;
        assert!(
            eligible_granted_computers(&state, &refused, &bot).is_empty(),
            "{origin:?} never sees granted Computers"
        );
    }

    let mut outsider = run.clone();
    outsider.acting = Id::new();
    assert!(eligible_granted_computers(&state, &outsider, &bot).is_empty());

    let mut group = run.clone();
    let solo_group = self::group(&mut state, owner);
    group.chat = solo_group;
    assert_eq!(
        eligible_granted_computers(&state, &group, &bot),
        vec![other]
    );
    share_group(&mut state, solo_group, Id::new());
    assert!(eligible_granted_computers(&state, &group, &bot).is_empty());
}

#[test]
fn computer_mcp_is_owner_watched_then_only_for_user_attended_board_and_delivery() {
    let mut state = State::default();
    let owner = Id::new();
    let home = computer(&mut state, owner, "Home");
    let bot = bot(&mut state, owner, home);
    let mut owner_run = run(&mut state, &bot, RunOrigin::User);

    // An attended owner User Run is watched; removing the live attendance
    // mark refuses it at once.
    state.attended_runs.insert(owner_run.id);
    assert!(owner_watched_for_computer_mcp(&state, &owner_run, owner));
    assert!(!owner_watched_for_computer_mcp(
        &state,
        &owner_run,
        Id::new()
    ));
    state.attended_runs.remove(&owner_run.id);
    assert!(!owner_watched_for_computer_mcp(&state, &owner_run, owner));

    // A solo Board Task is owner-watched without a live attendance mark,
    // including a Task the Bot split from a Run.
    let board = solo_board(&mut state, owner, &bot);
    owner_run.chat = board;
    owner_run.origin = RunOrigin::BoardTask;
    assert!(owner_watched_for_computer_mcp(&state, &owner_run, owner));
    // The Board sharing removes the trust at once.
    share_board(&mut state, board, Id::new());
    assert!(!owner_watched_for_computer_mcp(&state, &owner_run, owner));

    // A SubagentRun is always refused, even when its own origin is watched.
    owner_run.chat = bot.chat;
    owner_run.origin = RunOrigin::User;
    state.attended_runs.insert(owner_run.id);
    owner_run.subagent = Some(Id::new());
    assert!(!owner_watched_for_computer_mcp(&state, &owner_run, owner));
    owner_run.subagent = None;
    state.attended_runs.remove(&owner_run.id);

    // A delivery is watched only when its parent Run was attended.
    let parent = run(&mut state, &bot, RunOrigin::User);
    let mut delivery = owner_run.clone();
    delivery.id = Id::new();
    delivery.origin = RunOrigin::SubagentDelivery;
    delivery.origin_attended = false;
    delivery.subagent_parent = Some(parent.id);
    assert!(!owner_watched_for_computer_mcp(&state, &delivery, owner));
    state.attended_runs.insert(parent.id);
    delivery.origin_attended = true;
    assert!(owner_watched_for_computer_mcp(&state, &delivery, owner));

    // Other origins and shared containers never reach Computer MCP.
    for origin in [
        RunOrigin::Automation,
        RunOrigin::ProcessEvent,
        RunOrigin::Subagent,
    ] {
        let mut other = owner_run.clone();
        other.origin = origin;
        state.attended_runs.insert(other.id);
        assert!(
            !owner_watched_for_computer_mcp(&state, &other, owner),
            "{origin:?} must not use Computer MCP"
        );
    }
    let mut in_group = owner_run.clone();
    in_group.chat = self::group(&mut state, owner);
    state.attended_runs.insert(in_group.id);
    assert!(owner_watched_for_computer_mcp(&state, &in_group, owner));
    share_group(&mut state, in_group.chat, Id::new());
    assert!(!owner_watched_for_computer_mcp(&state, &in_group, owner));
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
fn hosted_home_app_tools_resolve_sole_granted_local_and_refuse_ambiguous_or_shared() {
    use neha_record::locks::{LockGuard, Rank};

    struct AppLinks {
        app_ready: std::collections::HashSet<Id>,
        revocations: std::sync::Arc<tokio::sync::Mutex<()>>,
    }
    impl crate::ports::BotLinksPort for AppLinks {
        fn online(&self, computer: Id) -> bool {
            self.app_ready.contains(&computer)
        }
        fn hosted_workers(&self) -> bool {
            true
        }
        fn path_style(&self, _computer: Id) -> neha::folder::PathStyle {
            neha::folder::PathStyle::Posix
        }
        fn declared_path_style(&self, _computer: Id) -> Option<neha::folder::PathStyle> {
            None
        }
        fn reported_workspace(&self, _computer: Id) -> Option<String> {
            None
        }
        fn run_workspace(&self, _run: Id, _computer: Id) -> Option<String> {
            None
        }
        fn channel_version(&self, computer: Id) -> Option<u32> {
            self.app_ready
                .contains(&computer)
                .then_some(neha::computer::COMPUTER_MCP_CHANNEL_VERSION)
        }
        fn computer_update_status(
            &self,
            _computer: Id,
        ) -> Option<neha::computer::ComputerUpdateStatus> {
            None
        }
        fn access_capabilities(&self, _computer: Id) -> crate::ports::BotComputerAccess {
            crate::ports::BotComputerAccess::default()
        }
        fn read_isolation(&self, _computer: Id) -> Option<neha::computer::ReadIsolationReport> {
            None
        }
        fn lock_revocations(&self) -> futures_util::future::BoxFuture<'_, LockGuard<'_>> {
            Box::pin(async move { LockGuard::single(&self.revocations, Rank::Revocations).await })
        }
        fn notify_background_changed(&self, _computer: Id, _acting: Option<Id>) {}
        fn stop_background_scope(
            &self,
            _computer: Id,
            _bot: &str,
            _owner_key: Option<&str>,
            _session: Option<&str>,
        ) {
        }
        fn origin(&self, _computer: Id) -> Option<String> {
            None
        }
        fn public_host(&self) -> Option<String> {
            None
        }
        fn offers_screen(&self, _computer: Id, kind: &str) -> bool {
            kind == "hosted"
        }
        fn offers_apps(&self, _state: &State, computer: &ComputerView, acting: Id) -> bool {
            computer.kind == "local"
                && computer.owner == acting
                && self.app_ready.contains(&computer.id)
        }
        fn supports_local_control(&self, _computer: Id) -> bool {
            false
        }
        fn computer_resetting(&self, _computer: Id) -> bool {
            false
        }
    }

    let mut state = State::default();
    let owner = Id::new();
    let hosted = computer(&mut state, owner, "Space Computer");
    state.computers.get_mut(&hosted).unwrap().kind = "hosted".to_owned();
    let win = computer(&mut state, owner, "szf-work");
    let mac = computer(&mut state, owner, "mac-studio");
    let bot = bot(&mut state, owner, hosted);
    let run = run(&mut state, &bot, RunOrigin::User);
    state.attended_runs.insert(run.id);
    state.computer_grants.insert((win, bot.id));

    let one_ready = AppLinks {
        app_ready: [win].into_iter().collect(),
        revocations: std::sync::Arc::new(tokio::sync::Mutex::new(())),
    };
    assert!(run_offers_app_tools(&state, &run, &bot, &one_ready));
    // Omitting `computer` on an app tool defaults to the sole ready granted Local Computer.
    assert_eq!(
        resolve_call_target(&state, &run, &bot, "app_windows", &json!({}), &one_ready),
        Ok(win)
    );
    // Non-app tools still default to the Hosted Home Computer.
    assert_eq!(
        resolve_call_target(
            &state,
            &run,
            &bot,
            "read_file",
            &json!({"path": "a.txt"}),
            &one_ready
        ),
        Ok(hosted)
    );

    // Unattended Runs (BoardTask, ProcessEvent, Automation, SubagentDelivery,
    // and unattended User Runs) never receive app tools or granted app
    // computers.
    for origin in [
        RunOrigin::BoardTask,
        RunOrigin::ProcessEvent,
        RunOrigin::Automation,
        RunOrigin::SubagentDelivery,
        RunOrigin::User,
    ] {
        let mut unattended = run.clone();
        unattended.id = Id::new();
        unattended.origin = origin;
        unattended.origin_attended = false;
        assert!(
            !run_allows_app_control(&state, &unattended),
            "unattended {origin:?} must not allow app control"
        );
        assert!(
            !run_offers_app_tools(&state, &unattended, &bot, &one_ready),
            "unattended {origin:?} must not be offered app tools"
        );
        assert!(
            eligible_granted_app_computers(&state, &unattended, &bot, &one_ready).is_empty(),
            "unattended {origin:?} must not list granted app computers"
        );
    }

    // Subagent never receives app tools even if the Local grant is ready.
    let mut subagent_run = run.clone();
    subagent_run.origin = RunOrigin::Subagent;
    subagent_run.subagent = Some(Id::new());
    subagent_run.origin_attended = true;
    state.first_use_allowed.insert((bot.id, owner, win));
    assert!(!run_offers_app_tools(
        &state,
        &subagent_run,
        &bot,
        &one_ready
    ));

    // Shared Group hides granted Local app tools.
    let mut group_run = run.clone();
    group_run.id = Id::new();
    group_run.chat = self::group(&mut state, owner);
    state.attended_runs.insert(group_run.id);
    assert!(run_offers_app_tools(&state, &group_run, &bot, &one_ready));
    share_group(&mut state, group_run.chat, Id::new());
    assert!(!run_offers_app_tools(&state, &group_run, &bot, &one_ready));

    // Two ready granted Local Computers require explicit `computer` name/ID.
    state.computer_grants.insert((mac, bot.id));
    let two_ready = AppLinks {
        app_ready: [win, mac].into_iter().collect(),
        revocations: std::sync::Arc::new(tokio::sync::Mutex::new(())),
    };
    let ambiguous = resolve_call_target(&state, &run, &bot, "app_observe", &json!({}), &two_ready)
        .expect_err("ambiguous default must fail");
    assert!(
        ambiguous.contains("szf-work") && ambiguous.contains("mac-studio"),
        "error names both candidates: {ambiguous}"
    );
    assert_eq!(
        resolve_call_target(
            &state,
            &run,
            &bot,
            "app_observe",
            &json!({"computer": "mac-studio"}),
            &two_ready
        ),
        Ok(mac)
    );

    // Revoking the grant removes app tools immediately.
    state.computer_grants.remove(&(win, bot.id));
    state.computer_grants.remove(&(mac, bot.id));
    assert!(!run_offers_app_tools(&state, &run, &bot, &two_ready));
}

#[test]
fn external_taint_tracks_ssh_mcp_web_and_transfer_sources() {
    let mut state = State::default();
    let owner = Id::new();
    let home = computer(&mut state, owner, "Home");
    let laptop = computer(&mut state, owner, "Laptop");
    let remote = computer(&mut state, owner, "Remote");
    state.computers.get_mut(&remote).unwrap().kind = "ssh".to_owned();
    let bot = bot(&mut state, owner, home);
    let mut run = run(&mut state, &bot, RunOrigin::User);
    state.computer_grants.insert((laptop, bot.id));
    assert!(!tainted_outside_computer(&state, &run));

    // A Home or granted Local Computer's own action is never external.
    run = only_action(&mut state, &run, action(None, None));
    assert!(!tainted_outside_computer(&state, &run));
    run = only_action(&mut state, &run, action(Some(home), None));
    assert!(!tainted_outside_computer(&state, &run));
    run = only_action(&mut state, &run, action(Some(laptop), None));
    assert!(!tainted_outside_computer(&state, &run));

    // A Space MCP answer is external; a Computer MCP answer follows its
    // source Computer's kind and fails closed when the source is unnamed.
    run = only_action(&mut state, &run, action(None, Some(Id::new())));
    assert!(tainted_outside_computer(&state, &run));
    run = only_action(
        &mut state,
        &run,
        action(
            None,
            Some(neha::computer::computer_mcp_server_id(home, "fake")),
        ),
    );
    assert!(tainted_outside_computer(&state, &run));
    run = only_action(
        &mut state,
        &run,
        action(
            Some(home),
            Some(neha::computer::computer_mcp_server_id(home, "fake")),
        ),
    );
    assert!(!tainted_outside_computer(&state, &run));
    run = only_action(
        &mut state,
        &run,
        action(
            Some(laptop),
            Some(neha::computer::computer_mcp_server_id(laptop, "fake")),
        ),
    );
    assert!(!tainted_outside_computer(&state, &run));
    run = only_action(
        &mut state,
        &run,
        action(
            Some(remote),
            Some(neha::computer::computer_mcp_server_id(remote, "fake")),
        ),
    );
    assert!(tainted_outside_computer(&state, &run));

    // An SSH shell read is external, and an open-web read is always external.
    run = only_action(&mut state, &run, action(Some(remote), None));
    assert!(tainted_outside_computer(&state, &run));
    let mut browser = action(None, None);
    browser.tool = "browser_snapshot".to_owned();
    run = only_action(&mut state, &run, browser);
    assert!(tainted_outside_computer(&state, &run));

    // A Record call reaches no Computer and never taints one.
    let mut listing = action(None, None);
    listing.tool = "list_computers".to_owned();
    run = only_action(&mut state, &run, listing);
    assert!(!tainted_outside_computer(&state, &run));

    // A transfer brings its source's content across: a Space-owned source is
    // not external, an SSH or unresolved source is.
    let mut transfer = action(None, None);
    transfer.tool = "transfer_file".to_owned();
    transfer.arguments = json!({"from_path": "/home/a", "to_path": "/tmp/b"});
    run = only_action(&mut state, &run, transfer.clone());
    assert!(!tainted_outside_computer(&state, &run));
    transfer.arguments = json!({
        "from_computer": laptop,
        "from_path": "/tmp/a",
        "to_path": "/home/b",
    });
    run = only_action(&mut state, &run, transfer.clone());
    assert!(!tainted_outside_computer(&state, &run));
    transfer.arguments = json!({
        "from_computer": remote,
        "from_path": "/tmp/a",
        "to_path": "/home/b",
    });
    run = only_action(&mut state, &run, transfer.clone());
    assert!(tainted_outside_computer(&state, &run));

    // A recorded approval source identity outranks a later name change.
    let copy = transfer.id;
    let mut approved = transfer.clone();
    approved.id = copy;
    approved.arguments = json!({
        "from_computer": "Home",
        "from_path": "/tmp/a",
        "to_path": "/home/b",
    });
    run = only_action(&mut state, &run, approved);
    let resolved = resolved_transfer(copy, Some(remote));
    assert!(tainted_outside_computer_with_cold(
        &state,
        &run,
        Some(&resolved)
    ));
    let resolved = resolved_transfer(copy, Some(home));
    assert!(!tainted_outside_computer_with_cold(
        &state,
        &run,
        Some(&resolved)
    ));
    let resolved = resolved_transfer(copy, None);
    assert!(tainted_outside_computer_with_cold(
        &state,
        &run,
        Some(&resolved)
    ));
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
            read_only: false,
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
        tainted_outside_computer(&state, &run),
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
        tainted_outside_computer(&state, &run),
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
        !tainted_outside_computer(&state, &run),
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
        !tainted_outside_computer(&state, &run),
        "a refused Page read carries no external body"
    );
}

#[test]
fn external_taint_follows_a_transfers_recorded_source_kind_not_its_name() {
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
    let mut run = state.runs[&run.id].clone();
    let resolved = resolved_transfer(copy, Some(home));

    // Rename the Computers after the copy: the name the call carried now names
    // the SSH destination, but the recorded Local source stays non-external.
    state.computers.get_mut(&home).unwrap().name = "Old Home".to_owned();
    state.computers.get_mut(&build).unwrap().name = "Home".to_owned();
    assert_eq!(
        resolve_named_computer(&state, &run, &bot, Some("Home")),
        Ok(build),
        "the renamed destination answers to the source's old name"
    );
    assert!(
        !tainted_outside_computer_with_cold(&state, &run, Some(&resolved)),
        "the recorded Local source is not external"
    );

    // Without that card the name now resolves to the SSH destination, so the
    // transfer source is external.
    assert!(tainted_outside_computer(&state, &run));

    // An approval that names an SSH source is external even with a Local name.
    state.runs.get_mut(&run.id).unwrap().actions[0].arguments = json!({
        "from_computer": "Old Home",
        "from_path": "/home/a",
        "to_path": "/tmp/b",
    });
    run = state.runs[&run.id].clone();
    let resolved = resolved_transfer(copy, Some(build));
    assert!(tainted_outside_computer_with_cold(
        &state,
        &run,
        Some(&resolved)
    ));

    // A card that recorded no source cannot be trusted: the copy fails closed
    // to external.
    let resolved = resolved_transfer(copy, None);
    assert!(tainted_outside_computer_with_cold(
        &state,
        &run,
        Some(&resolved)
    ));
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

fn automation_view(
    state: &mut State,
    bot: &BotView,
    conversation: Id,
    creator: Id,
    work: Id,
    trigger: serde_json::Value,
    prompt_author: Option<Id>,
) {
    let mut view: neha_record::state::AutomationView = serde_json::from_value(json!({
        "work": work,
        "bot": bot.id,
        "conversation": conversation,
        "creator": creator,
        "name": "pluto disk check",
        "trigger": trigger,
        "prompt": "Check pluto's disks.",
        "time_zone": "UTC",
        "paused": false,
        "done": false,
        "next_due": null,
        "failures": 0,
        "seq": "1",
    }))
    .expect("an Automation view");
    view.prompt_author = prompt_author;
    state.automation.insert(work, view);
}

fn automation_run(
    state: &mut State,
    bot: &BotView,
    work: Id,
    chat: Id,
    quiet: bool,
    external_taint: Option<bool>,
) -> RunView {
    let mut view = run(state, bot, RunOrigin::Automation);
    view.chat = chat;
    view.automation = Some(work);
    view.quiet = quiet;
    view.external_taint = external_taint;
    view.automation_scheduled_at = Some(neha::time::Timestamp::UNIX_EPOCH);
    state.runs.insert(view.id, view.clone());
    view
}

#[test]
fn an_owner_schedule_automation_reaches_a_granted_local_computer() {
    let mut state = State::default();
    let owner = Id::new();
    let home = computer(&mut state, owner, "Space Computer");
    state.computers.get_mut(&home).unwrap().kind = "hosted".to_owned();
    let pluto = computer(&mut state, owner, "pluto");
    let bot = bot(&mut state, owner, home);
    state.computer_grants.insert((pluto, bot.id));
    let work = Id::new();
    automation_view(
        &mut state,
        &bot,
        bot.chat,
        owner,
        work,
        json!({"kind": "schedule", "every_seconds": 3600}),
        Some(owner),
    );
    let run = automation_run(&mut state, &bot, work, bot.chat, false, None);

    assert_eq!(eligible_granted_computers(&state, &run, &bot), vec![pluto]);
    assert_eq!(
        resolve_run_computer_use(&state, &run, &bot, pluto),
        Ok(ComputerUseKind::Granted)
    );
    assert_eq!(
        resolve_named_computer(&state, &run, &bot, Some("pluto")),
        Ok(pluto)
    );
    assert_eq!(
        resolve_tool_target(&state, &run, &bot, &json!({"computer": "pluto"})),
        Ok(pluto)
    );
}

#[test]
fn unattended_automations_keep_grants_off_and_get_an_actionable_refusal() {
    struct Case {
        label: &'static str,
        trigger: serde_json::Value,
        quiet: bool,
        external_taint: Option<bool>,
        shared: bool,
        foreign_prompt_author: bool,
    }
    let cases = [
        Case {
            label: "Watcher",
            trigger: json!({"kind": "watch", "command": "df -h", "every_seconds": 300}),
            quiet: false,
            external_taint: None,
            shared: false,
            foreign_prompt_author: false,
        },
        Case {
            label: "quiet check",
            trigger: json!({"kind": "schedule", "every_seconds": 3600}),
            quiet: true,
            external_taint: None,
            shared: false,
            foreign_prompt_author: false,
        },
        Case {
            label: "Webhook",
            trigger: json!({"kind": "webhook", "auth_mode": "bearer"}),
            quiet: false,
            external_taint: Some(true),
            shared: false,
            foreign_prompt_author: false,
        },
        Case {
            label: "externally tainted Schedule",
            trigger: json!({"kind": "schedule", "every_seconds": 3600}),
            quiet: false,
            external_taint: Some(true),
            shared: false,
            foreign_prompt_author: false,
        },
        Case {
            label: "shared container Schedule",
            trigger: json!({"kind": "schedule", "every_seconds": 3600}),
            quiet: false,
            external_taint: None,
            shared: true,
            foreign_prompt_author: false,
        },
        Case {
            label: "Schedule whose prompt another User edited",
            trigger: json!({"kind": "schedule", "every_seconds": 3600}),
            quiet: false,
            external_taint: None,
            shared: false,
            foreign_prompt_author: true,
        },
    ];
    for case in cases {
        let Case {
            label,
            trigger,
            quiet,
            external_taint,
            shared,
            foreign_prompt_author,
        } = case;
        let mut state = State::default();
        let owner = Id::new();
        let home = computer(&mut state, owner, "Space Computer");
        state.computers.get_mut(&home).unwrap().kind = "hosted".to_owned();
        let pluto = computer(&mut state, owner, "pluto");
        let bot = bot(&mut state, owner, home);
        state.computer_grants.insert((pluto, bot.id));
        let conversation = if shared {
            let group = group(&mut state, owner);
            share_group(&mut state, group, Id::new());
            group
        } else {
            bot.chat
        };
        let work = Id::new();
        automation_view(
            &mut state,
            &bot,
            conversation,
            owner,
            work,
            trigger,
            Some(if foreign_prompt_author {
                Id::new()
            } else {
                owner
            }),
        );
        let run = automation_run(&mut state, &bot, work, conversation, quiet, external_taint);

        assert!(
            eligible_granted_computers(&state, &run, &bot).is_empty(),
            "{label} must not list granted Computers"
        );
        assert_eq!(
            resolve_run_computer_use(&state, &run, &bot, pluto),
            Err(ComputerUseError::RequiresPrivateAttendedChat),
            "{label} must not reach a granted Computer"
        );
        let by_name = resolve_named_computer(&state, &run, &bot, Some("pluto"))
            .expect_err("the unavailable name is refused");
        assert!(
            by_name.contains("pluto")
                && by_name.contains("Home Computer")
                && by_name.contains("Home")
                && by_name.contains("Do not substitute the Bot's Home Computer")
                && by_name.contains("clean Schedule")
                && by_name.contains("moving a dedicated Bot onto \"pluto\""),
            "{label} refusal must forbid substitution and name the target and next step: {by_name}"
        );
        assert!(
            !by_name.contains("there is no Computer named") && !by_name.contains("instead"),
            "{label} must not claim the existing Computer does not exist or offer it as a substitute: {by_name}"
        );
        let by_id = resolve_named_computer(&state, &run, &bot, Some(&pluto.to_string()))
            .expect_err("the unavailable ID is refused");
        assert!(
            by_id.contains("Do not substitute the Bot's Home Computer")
                && by_id.contains("clean Schedule")
                && by_id.contains("moving a dedicated Bot onto \"pluto\""),
            "{label} ID refusal must give the same actionable path: {by_id}"
        );
    }

    // A Run acting for someone other than the Bot's owner cannot use the grant.
    let mut state = State::default();
    let owner = Id::new();
    let home = computer(&mut state, owner, "Space Computer");
    state.computers.get_mut(&home).unwrap().kind = "hosted".to_owned();
    let pluto = computer(&mut state, owner, "pluto");
    let bot = bot(&mut state, owner, home);
    state.computer_grants.insert((pluto, bot.id));
    let work = Id::new();
    automation_view(
        &mut state,
        &bot,
        bot.chat,
        owner,
        work,
        json!({"kind": "schedule", "every_seconds": 3600}),
        Some(owner),
    );
    let mut run = automation_run(&mut state, &bot, work, bot.chat, false, None);
    run.acting = Id::new();
    let refusal = resolve_named_computer(&state, &run, &bot, Some("pluto"))
        .expect_err("a non-owner cannot use the Bot's grant");
    assert!(
        refusal.contains("there is no Computer named \"pluto\" available to this Run")
            && refusal.contains(
                "do not substitute the Bot's Home Computer \"Space Computer\" for it without asking the User"
            )
            && !refusal.contains("instead"),
        "{refusal}"
    );
}

#[test]
fn computer_refusals_forbid_substitution_and_give_the_real_reason_and_next_step() {
    // NotGranted: the owner's own Computer exists but the Bot has no grant.
    let mut state = State::default();
    let owner = Id::new();
    let home = computer(&mut state, owner, "Home");
    computer(&mut state, owner, "pluto");
    let home_bot = bot(&mut state, owner, home);
    let home_run = run(&mut state, &home_bot, RunOrigin::User);
    let refusal = resolve_named_computer(&state, &home_run, &home_bot, Some("pluto"))
        .expect_err("an ungranted Computer is refused");
    assert!(
        refusal.contains("this Bot has no grant for \"pluto\"")
            && refusal.contains("Do not substitute the Bot's Home Computer \"Home\" for \"pluto\"")
            && refusal
                .contains("tell the User to grant \"pluto\" to this Bot or move this Bot there")
            && !refusal.contains("instead"),
        "{refusal}"
    );

    // NotBotOwner: the acting User owns a Computer, but not the Bot.
    let other = Id::new();
    let foreign_home = computer(&mut state, other, "Other Home");
    let other_bot = bot(&mut state, owner, foreign_home);
    let acting = Id::new();
    computer(&mut state, acting, "acting-pluto");
    let mut acting_run = run(&mut state, &other_bot, RunOrigin::User);
    acting_run.acting = acting;
    let refusal = resolve_named_computer(&state, &acting_run, &other_bot, Some("acting-pluto"))
        .expect_err("a non-owner cannot use the Bot's grants");
    assert!(
        refusal.contains("only the Bot's owner may use its granted Computers")
            && refusal.contains("Do not substitute another Computer for \"acting-pluto\"")
            && refusal.contains(
                "use a Bot you own to act on a Computer you own, or ask the Bot's owner to run this from their own Chat"
            )
            && !refusal.contains("Other Home")
            && !refusal.contains("instead"),
        "{refusal}"
    );

    // NotComputerOwner: another User's Computer named by ID is not revealed
    // as theirs, but the refusal still forbids substitution.
    let stranger_pluto = computer(&mut state, Id::new(), "stranger-pluto");
    let refusal = resolve_named_computer(
        &state,
        &home_run,
        &home_bot,
        Some(&stranger_pluto.to_string()),
    )
    .expect_err("another User's Computer is refused");
    assert!(
        refusal.contains("the Computer belongs to someone else")
            && refusal.contains("Do not substitute the Bot's Home Computer \"Home\" for it")
            && refusal.contains("ask the User to pick a Computer they own")
            && !refusal.contains("instead"),
        "{refusal}"
    );

    // NotGrantable: a Hosted Computer cannot be granted.
    let hosted = computer(&mut state, owner, "Other Hosted");
    state.computers.get_mut(&hosted).unwrap().kind = "hosted".to_owned();
    let refusal = resolve_named_computer(&state, &home_run, &home_bot, Some("Other Hosted"))
        .expect_err("a Hosted Computer cannot be granted");
    assert!(
        refusal.contains("only a Local Computer or an SSH Computer can be granted")
            && refusal.contains(
                "Do not substitute the Bot's Home Computer \"Home\" for \"Other Hosted\""
            )
            && refusal.contains("tell the User that the Bot must move to it to act there")
            && !refusal.contains("instead"),
        "{refusal}"
    );

    // An unknown ID is treated the same as an unknown name: no substitution
    // without asking the User.
    let refusal =
        resolve_named_computer(&state, &home_run, &home_bot, Some(&Id::new().to_string()))
            .expect_err("an unknown ID is refused");
    assert!(
        refusal.contains("that Computer does not exist")
            && refusal.contains(
                "Do not substitute the Bot's Home Computer \"Home\" for it without asking the User"
            )
            && !refusal.contains("instead"),
        "{refusal}"
    );
}

#[test]
fn an_unknown_or_foreign_computer_name_still_claims_no_such_computer() {
    let mut state = State::default();
    let owner = Id::new();
    let home = computer(&mut state, owner, "Home");
    let bot = bot(&mut state, owner, home);
    let run = run(&mut state, &bot, RunOrigin::User);
    let _foreign = computer(&mut state, Id::new(), "secret-box");

    assert_eq!(
        resolve_named_computer(&state, &run, &bot, Some("ghost")).unwrap_err(),
        "there is no Computer named \"ghost\" available to this Run; do not substitute the Bot's Home Computer \"Home\" for it without asking the User"
    );
    assert_eq!(
        resolve_named_computer(&state, &run, &bot, Some("secret-box")).unwrap_err(),
        "there is no Computer named \"secret-box\" available to this Run; do not substitute the Bot's Home Computer \"Home\" for it without asking the User",
        "another User's Computer name is never confirmed"
    );
}

#[test]
fn a_non_owner_refusal_never_names_the_owners_local_home_computer() {
    let mut state = State::default();
    let owner = Id::new();
    let home = computer(&mut state, owner, "Owner Mac");
    let bot = bot(&mut state, owner, home);
    let acting = Id::new();
    let own = computer(&mut state, acting, "acting-pluto");
    state.bots.get_mut(&bot.id).unwrap().access = neha::record::BotAccess::Named {
        users: vec![acting],
    };
    let mut run = run(&mut state, &bot, RunOrigin::User);
    run.acting = acting;

    // Naming a Computer the acting User owns still refuses because the Bot
    // belongs to someone else, and hides the owner's local Home Computer.
    let refusal = resolve_named_computer(&state, &run, &bot, Some("acting-pluto"))
        .expect_err("a non-owner cannot use the Bot's Computers");
    assert!(
        refusal.contains("only the Bot's owner may use its granted Computers")
            && refusal.contains("Do not substitute another Computer for \"acting-pluto\"")
            && refusal.contains(
                "use a Bot you own to act on a Computer you own, or ask the Bot's owner to run this from their own Chat"
            )
            && !refusal.contains("Owner Mac")
            && !refusal.contains("instead"),
        "{refusal}"
    );

    // An unknown name takes the same no-substitution branch without revealing
    // the owner's local Home Computer.
    assert_eq!(
        resolve_named_computer(&state, &run, &bot, Some("ghost")).unwrap_err(),
        "there is no Computer named \"ghost\" available to this Run; do not substitute another Computer for it without asking the User"
    );

    // A Hosted Home is Space-level, so a non-owner refusal may still name it.
    state.computers.get_mut(&home).unwrap().kind = "hosted".to_owned();
    let refusal = resolve_named_computer(&state, &run, &bot, Some(&own.to_string()))
        .expect_err("a non-owner cannot use the Bot's Computers");
    assert!(
        refusal.contains(
            "Do not substitute the Bot's Home Computer \"Owner Mac\" for \"acting-pluto\""
        ),
        "{refusal}"
    );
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
            web_activities: Vec::new(),
        }],
    );
    assert!(
        !tainted_outside_computer(&state, &run),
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
        !tainted_outside_computer(&state, &run),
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
    assert!(tainted_outside_computer(&state, &run));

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
        tainted_outside_computer(&state, &run),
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
        !tainted_outside_computer(&state, &run),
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
        tainted_outside_computer(&state, &run),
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
    watcher.origin = RunOrigin::Automation;
    watcher.automation = Some(work);
    watcher.automation_scheduled_at = Some(at);
    watcher.command = neha_record::state::taint::watcher_trigger_command(work, at);
    state.runs.insert(watcher.id, watcher.clone());
    assert!(
        tainted_outside_computer(&state, &watcher),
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
        tainted_outside_computer(&state, &continuation),
        "a continuation whose earlier turn read outside is external history"
    );
    // An earlier turn that only read its own Computer is aggregate taint and
    // stays clean on the external level.
    state.runs.get_mut(&prior_id).unwrap().external_taint = Some(false);
    assert!(
        !tainted_outside_computer(&state, &continuation),
        "an own-Computer earlier turn is not external history"
    );
    // A legacy earlier turn without the external field fails closed.
    state.runs.get_mut(&prior_id).unwrap().external_taint = None;
    assert!(
        tainted_outside_computer(&state, &continuation),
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
    // The live Run start path resolves prior-trace inheritance before the
    // parent can spawn a Subagent.
    state.prior_trace_taint_resolved.insert(parent.id);
    let mut child = run(&mut state, &bot, RunOrigin::Subagent);
    child.subagent = Some(Id::new());
    child.subagent_parent = Some(parent.id);
    state.runs.insert(child.id, child.clone());
    state.computer_grants.insert((laptop, bot.id));

    assert!(
        !tainted_outside_computer(&state, &child),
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
        !tainted_outside_computer(&state, &child),
        "an own-read parent leaves the Subagent clean on Home"
    );

    // Once the parent reads from a Space MCP server, its Subagent inherits the
    // external taint instead of starting clean.
    state
        .runs
        .get_mut(&parent.id)
        .unwrap()
        .actions
        .push(action(None, Some(Id::new())));
    assert!(
        tainted_outside_computer(&state, &child),
        "a tainted parent propagates outside taint to its Subagent"
    );
    assert!(
        tainted_outside_computer(&state, &child),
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
        refused_reason: None,
        refused_computer: None,
    }
}

fn only_action(
    state: &mut State,
    run: &RunView,
    action: neha_record::state::ActionView,
) -> RunView {
    let view = state.runs.get_mut(&run.id).expect("the run");
    view.actions.clear();
    view.actions.push(action);
    view.clone()
}

fn resolved_transfer(action: Id, transfer_from: Option<Id>) -> ResolvedOutsideTaint {
    ResolvedOutsideTaint {
        transfer_approvals: std::collections::HashMap::from([(action, transfer_from)]),
        ..ResolvedOutsideTaint::default()
    }
}

#[test]
fn computer_mcp_refusal_names_low_versions_and_update_state_wording() {
    use std::sync::Arc;

    use futures_util::future::BoxFuture;
    use neha_record::locks::{LockGuard, Rank};

    use crate::ports::{BotComputerAccess, BotLinksPort};

    struct Links {
        online: bool,
        version: Option<u32>,
        status: Option<neha::computer::ComputerUpdateStatus>,
        revocations: Arc<tokio::sync::Mutex<()>>,
    }

    impl Links {
        fn new(
            online: bool,
            version: Option<u32>,
            status: Option<neha::computer::ComputerUpdateStatus>,
        ) -> Self {
            Self {
                online,
                version,
                status,
                revocations: Arc::new(tokio::sync::Mutex::new(())),
            }
        }
    }

    impl BotLinksPort for Links {
        fn online(&self, _computer: Id) -> bool {
            self.online
        }
        fn path_style(&self, _computer: Id) -> PathStyle {
            PathStyle::Posix
        }
        fn hosted_workers(&self) -> bool {
            false
        }
        fn channel_version(&self, _computer: Id) -> Option<u32> {
            self.version
        }
        fn computer_update_status(
            &self,
            _computer: Id,
        ) -> Option<neha::computer::ComputerUpdateStatus> {
            self.status
        }
        fn access_capabilities(&self, _computer: Id) -> BotComputerAccess {
            BotComputerAccess::default()
        }
        fn read_isolation(&self, _computer: Id) -> Option<neha::computer::ReadIsolationReport> {
            None
        }
        fn lock_revocations(&self) -> BoxFuture<'_, LockGuard<'_>> {
            Box::pin(async move { LockGuard::single(&self.revocations, Rank::Revocations).await })
        }
        fn notify_background_changed(&self, _computer: Id, _acting: Option<Id>) {}
        fn stop_background_scope(
            &self,
            _computer: Id,
            _bot: &str,
            _owner_key: Option<&str>,
            _session: Option<&str>,
        ) {
        }
        fn origin(&self, _computer: Id) -> Option<String> {
            None
        }
        fn public_host(&self) -> Option<String> {
            None
        }
        fn offers_screen(&self, _computer: Id, _kind: &str) -> bool {
            false
        }
        fn offers_apps(&self, _state: &State, _computer: &ComputerView, _acting: Id) -> bool {
            true
        }
        fn supports_local_control(&self, _computer: Id) -> bool {
            false
        }
        fn computer_resetting(&self, _computer: Id) -> bool {
            false
        }
    }

    let mut state = State::default();
    let owner = Id::new();
    let home = computer(&mut state, owner, "Desk Mac");
    let bot = bot(&mut state, owner, home);
    let run = run(&mut state, &bot, RunOrigin::User);
    state.attended_runs.insert(run.id);

    // A truly offline Computer keeps the plain offline wording.
    let offline = Links::new(false, None, None);
    assert_eq!(
        computer_mcp_refusal(&state, &run, &bot, owner, home, &offline).unwrap(),
        neha::computer::local_offline_refusal("Desk Mac")
    );

    // A refused handshake tells the truth: update required / Space outdated.
    for status in [
        neha::computer::ComputerUpdateStatus::UpdateRequired,
        neha::computer::ComputerUpdateStatus::SpaceOutdated,
    ] {
        let refused = Links::new(false, None, Some(status));
        assert_eq!(
            computer_mcp_refusal(&state, &run, &bot, owner, home, &refused).unwrap(),
            neha::computer::local_unavailable_refusal("Desk Mac", Some(status))
        );
    }

    // A view that already carries the state uses it when the link has none.
    state.computers.get_mut(&home).unwrap().update_status =
        Some(neha::computer::ComputerUpdateStatus::SpaceOutdated);
    assert_eq!(
        computer_mcp_refusal(&state, &run, &bot, owner, home, &offline).unwrap(),
        neha::computer::local_unavailable_refusal(
            "Desk Mac",
            Some(neha::computer::ComputerUpdateStatus::SpaceOutdated)
        )
    );
    state.computers.get_mut(&home).unwrap().update_status = None;

    // An online daemon below the Computer MCP version degrades only that
    // capability; at the minimum version it works.
    let old = Links::new(
        true,
        Some(neha::computer::COMPUTER_MCP_CHANNEL_VERSION - 1),
        None,
    );
    assert_eq!(
        computer_mcp_refusal(&state, &run, &bot, owner, home, &old).unwrap(),
        neha::computer::feature_unavailable_refusal(
            "Desk Mac",
            neha::computer::ComputerFeature::ComputerMcp
        )
    );
    let current = Links::new(
        true,
        Some(neha::computer::COMPUTER_MCP_CHANNEL_VERSION),
        None,
    );
    assert_eq!(
        computer_mcp_refusal(&state, &run, &bot, owner, home, &current),
        None
    );
    let gone = Links::new(true, None, None);
    assert_eq!(
        computer_mcp_refusal(&state, &run, &bot, owner, home, &gone).unwrap(),
        "the Computer's channel is not ready for local MCP tools"
    );
}

#[test]
fn granted_computer_rejects_unattended_wakes_handoffs_and_tainted_schedules() {
    let mut state = State::default();
    let owner = Id::new();
    let home = computer(&mut state, owner, "Home");
    let granted = computer(&mut state, owner, "Laptop");
    let bot = bot(&mut state, owner, home);
    state.computer_grants.insert((granted, bot.id));

    // Register an owner-authored Schedule Automation and a Watcher Automation.
    let schedule_work = Id::new();
    let mut schedule_view: neha_record::state::AutomationView = serde_json::from_value(json!({
        "work": schedule_work,
        "bot": bot.id,
        "conversation": bot.chat,
        "creator": owner,
        "name": "Nightly",
        "prompt": "Check repo",
        "trigger": { "kind": "schedule", "every_seconds": 3600 },
        "time_zone": "UTC",
        "paused": false,
        "done": false,
        "next_due": null,
        "failures": 0,
        "seq": "1",
    }))
    .unwrap();
    schedule_view.prompt_author = Some(owner);
    state.automation.insert(schedule_work, schedule_view);

    let watcher_work = Id::new();
    let mut watcher_view: neha_record::state::AutomationView = serde_json::from_value(json!({
        "work": watcher_work,
        "bot": bot.id,
        "conversation": bot.chat,
        "creator": owner,
        "name": "Disk watch",
        "prompt": "Check disk",
        "trigger": { "kind": "watch", "command": "df -h", "every_seconds": 900 },
        "time_zone": "UTC",
        "paused": false,
        "done": false,
        "next_due": null,
        "failures": 0,
        "seq": "2",
    }))
    .unwrap();
    watcher_view.prompt_author = Some(owner);
    state.automation.insert(watcher_work, watcher_view);

    // Unattended User (e.g. Bot handoff), SubagentDelivery, and ProcessEvent
    // runs must never reach granted Computers.
    let mut handoff_user = run(&mut state, &bot, RunOrigin::User);
    handoff_user.origin_attended = false;
    state.attended_runs.remove(&handoff_user.id);
    assert_eq!(
        resolve_run_computer_use(&state, &handoff_user, &bot, granted),
        Err(ComputerUseError::RequiresPrivateAttendedChat),
        "Bot-handoff User Run must not reach granted Computers"
    );

    for origin in [RunOrigin::SubagentDelivery, RunOrigin::ProcessEvent] {
        let mut unattended = run(&mut state, &bot, origin);
        unattended.origin_attended = false;
        assert_eq!(
            resolve_run_computer_use(&state, &unattended, &bot, granted),
            Err(ComputerUseError::RequiresPrivateAttendedChat),
            "unattended {origin:?} must not reach granted Computers"
        );
        unattended.origin_attended = true;
        assert_eq!(
            resolve_run_computer_use(&state, &unattended, &bot, granted),
            Ok(ComputerUseKind::Granted),
            "owner-watched {origin:?} may reach granted Computers"
        );
    }

    // Clean owner Schedule Automation, Schedule SubagentDelivery, and clean
    // Schedule ProcessEvent wake may reach granted Computers.
    let mut schedule_run = run(&mut state, &bot, RunOrigin::Automation);
    schedule_run.automation = Some(schedule_work);
    assert_eq!(
        resolve_run_computer_use(&state, &schedule_run, &bot, granted),
        Ok(ComputerUseKind::Granted),
        "clean OwnerSchedule Automation may reach granted Computers"
    );

    // Once an OwnerSchedule Automation picks up external taint mid-run (for
    // example reading a Space MCP server), it loses granted Computer access
    // immediately even before RunFinished records `external_taint`.
    schedule_run.actions.push(action(None, Some(Id::new())));
    assert_eq!(
        resolve_run_computer_use(&state, &schedule_run, &bot, granted),
        Err(ComputerUseError::RequiresPrivateAttendedChat),
        "mid-run externally tainted OwnerSchedule must lose granted Computer access"
    );

    let mut schedule_wake = run(&mut state, &bot, RunOrigin::ProcessEvent);
    schedule_wake.origin_automation = Some(schedule_work);
    schedule_wake.external_taint = Some(false);
    assert_eq!(
        resolve_run_computer_use(&state, &schedule_wake, &bot, granted),
        Ok(ComputerUseKind::Granted),
        "clean OwnerSchedule ProcessEvent wake may reach granted Computers"
    );
    schedule_wake.actions.push(action(None, Some(Id::new())));
    assert_eq!(
        resolve_run_computer_use(&state, &schedule_wake, &bot, granted),
        Err(ComputerUseError::RequiresPrivateAttendedChat),
        "mid-run externally tainted OwnerSchedule ProcessEvent must lose granted Computer access"
    );

    let mut watcher_run = run(&mut state, &bot, RunOrigin::Automation);
    watcher_run.automation = Some(watcher_work);
    assert_eq!(
        resolve_run_computer_use(&state, &watcher_run, &bot, granted),
        Err(ComputerUseError::RequiresPrivateAttendedChat),
        "Watcher Automation must never reach granted Computers"
    );
}
