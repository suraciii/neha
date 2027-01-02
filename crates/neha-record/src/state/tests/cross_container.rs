use super::*;

use crate::state::{
    ARCHIVED_CONTAINER_WRITE_REFUSAL, AutomationView, BoardView, BotView, CONTAINER_CLOSED_REFUSAL,
    CONTAINER_WRITE_REFUSAL, CROSS_CONTAINER_GROUP_GUIDANCE, CROSS_CONTAINER_WRITE_GROUP_GUIDANCE,
    ChatView, GroupView, NO_SUCH_READABLE_CONTAINER, POST_ROLE_REQUIRED_REFUSAL, RunView,
    SHARED_CROSS_CONTAINER_REFUSAL, SOLO_CROSS_CONTAINER_REFUSAL, State, WritableTarget,
    can_post_target, cross_container_read_allowed, cross_container_write_allowed,
    has_readable_container, resolve_readable_target_container, resolve_writable_target_container,
};
use neha::record::{
    AutomationSchedule, AutomationTrigger, AutomationWatch, AutomationWebhook, BotAccess,
    GroupMemberRef, RunOrigin,
};
use serde_json::json;

fn bot_view(id: Id, owner: Id, access: BotAccess) -> BotView {
    serde_json::from_value(json!({
        "id": id,
        "owner": owner,
        "name": "Dev",
        "access": access,
        "computer": Id::new(),
        "chat": Id::new(),
    }))
    .unwrap()
}

fn chat_view(id: Id, owner: Id, bot: Id) -> ChatView {
    serde_json::from_value(json!({"id": id, "owner": owner, "bot": bot})).unwrap()
}

fn grant(principal: GroupMemberRef, role: &str) -> serde_json::Value {
    json!({"member": principal, "role": role})
}

fn group_view(id: Id, owner: Id, members: Vec<serde_json::Value>, archived: bool) -> GroupView {
    serde_json::from_value(json!({
        "id": id,
        "owner": owner,
        "name": "Team",
        "members": members,
        "archived": archived,
    }))
    .unwrap()
}

fn board_view(id: Id, owner: Id, members: Vec<serde_json::Value>, archived: bool) -> BoardView {
    serde_json::from_value(json!({
        "board": id,
        "owner": owner,
        "name": "Board",
        "claimants": [],
        "tags": [],
        "created": Timestamp::UNIX_EPOCH,
        "standalone": true,
        "members": members,
        "archived": archived,
    }))
    .unwrap()
}

fn run_view(id: Id, chat: Id, bot: Id, acting: Id, origin: RunOrigin, attended: bool) -> RunView {
    let mut run: RunView = serde_json::from_value(json!({
        "id": id,
        "chat": chat,
        "bot": bot,
        "acting": acting,
        "command": Id::new(),
        "message": Id::new(),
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
    run.origin = origin;
    run.origin_attended = attended;
    run
}

fn automation(
    work: Id,
    bot: Id,
    conversation: Id,
    creator: Id,
    trigger: AutomationTrigger,
) -> AutomationView {
    AutomationView {
        work,
        bot,
        conversation,
        creator,
        name: "Check".to_owned(),
        trigger,
        prompt: "check".to_owned(),
        prompt_author: Some(creator),
        time_zone: "UTC".to_owned(),
        paused: false,
        done: false,
        next_due: None,
        failures: 0,
        seq: Seq::from_i64(1).unwrap(),
        trigger_generation: 0,
        last_failed_run: None,
        fingerprint: None,
        can_manage: None,
        workday_calendar_known: None,
        webhook_secret_configured: false,
        webhook_queued_count: 0,
    }
}

fn schedule() -> AutomationTrigger {
    AutomationTrigger::Schedule(AutomationSchedule {
        at: None,
        every_seconds: Some(300),
        daily: None,
        weekly: None,
        monthly: None,
        workdays: None,
    })
}

struct Space {
    state: State,
    owner: Id,
    bob: Id,
    bot: Id,
    chat: Id,
    group: Id,
    board: Id,
    archived: Id,
    bob_group: Id,
    owner_private: Id,
    run: RunView,
}

fn space() -> Space {
    let owner = Id::new();
    let bob = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let group = Id::new();
    let board = Id::new();
    let archived = Id::new();
    let bob_group = Id::new();
    let owner_private = Id::new();
    let mut state = State::default();
    state.bots.insert(
        bot,
        bot_view(bot, owner, BotAccess::Named { users: vec![bob] }),
    );
    let primary = Id::new();
    state
        .bots
        .insert(primary, bot_view(primary, owner, BotAccess::OwnerOnly));
    state.primary_bots.insert(owner, primary);
    state.chats.insert(chat, chat_view(chat, owner, bot));
    state.groups.insert(
        group,
        group_view(
            group,
            owner,
            vec![
                grant(GroupMemberRef::Bot { id: bot }, "read"),
                grant(GroupMemberRef::User { id: owner }, "manage"),
                grant(GroupMemberRef::User { id: bob }, "read"),
            ],
            false,
        ),
    );
    state.boards.insert(
        board,
        board_view(
            board,
            owner,
            vec![
                grant(GroupMemberRef::Bot { id: bot }, "read"),
                grant(GroupMemberRef::User { id: owner }, "manage"),
            ],
            false,
        ),
    );
    state.groups.insert(
        archived,
        group_view(
            archived,
            owner,
            vec![
                grant(GroupMemberRef::Bot { id: bot }, "read"),
                grant(GroupMemberRef::User { id: owner }, "read"),
            ],
            true,
        ),
    );
    state.groups.insert(
        bob_group,
        group_view(
            bob_group,
            owner,
            vec![
                grant(GroupMemberRef::Bot { id: bot }, "read"),
                grant(GroupMemberRef::User { id: bob }, "read"),
            ],
            false,
        ),
    );
    state.groups.insert(
        owner_private,
        group_view(
            owner_private,
            owner,
            vec![
                grant(GroupMemberRef::Bot { id: bot }, "post"),
                grant(GroupMemberRef::User { id: owner }, "manage"),
            ],
            false,
        ),
    );
    let run = run_view(Id::new(), chat, bot, owner, RunOrigin::User, true);
    Space {
        state,
        owner,
        bob,
        bot,
        chat,
        group,
        board,
        archived,
        bob_group,
        owner_private,
        run,
    }
}

#[test]
fn a_user_chat_allows_cross_container_read_only_for_its_attended_run() {
    let mut fixture = space();
    let state = &fixture.state;
    assert!(cross_container_read_allowed(
        state,
        fixture.bot,
        fixture.owner,
        fixture.chat,
        &fixture.run
    ));
    assert_eq!(
        resolve_readable_target_container(state, &fixture.run, None, false),
        Err(CROSS_CONTAINER_GROUP_GUIDANCE)
    );
    assert_eq!(
        resolve_readable_target_container(state, &fixture.run, None, true),
        Ok(fixture.chat)
    );
    for target in [fixture.group, fixture.board, fixture.archived] {
        assert_eq!(
            resolve_readable_target_container(state, &fixture.run, Some(target), false),
            Ok(target),
            "a readable Group, Board, or archived container resolves"
        );
    }
    assert_eq!(
        resolve_readable_target_container(state, &fixture.run, Some(fixture.owner_private), false),
        Ok(fixture.owner_private)
    );

    let mut unattended = fixture.run.clone();
    unattended.origin_attended = false;
    assert!(!cross_container_read_allowed(
        state,
        fixture.bot,
        fixture.owner,
        fixture.chat,
        &unattended
    ));
    let mut quiet = fixture.run.clone();
    quiet.quiet = true;
    assert!(!cross_container_read_allowed(
        state,
        fixture.bot,
        fixture.owner,
        fixture.chat,
        &quiet
    ));
    let mut subagent = fixture.run.clone();
    subagent.subagent = Some(Id::new());
    assert!(!cross_container_read_allowed(
        state,
        fixture.bot,
        fixture.owner,
        fixture.chat,
        &subagent
    ));
    assert!(!cross_container_read_allowed(
        state,
        fixture.bot,
        fixture.bob,
        fixture.chat,
        &fixture.run
    ));
    assert!(!cross_container_read_allowed(
        state,
        Id::new(),
        fixture.owner,
        fixture.chat,
        &fixture.run
    ));

    // A shared Bot in Bob's own Chat sees only Bob's intersection.
    let bob_chat = Id::new();
    fixture
        .state
        .chats
        .insert(bob_chat, chat_view(bob_chat, fixture.bob, fixture.bot));
    let bob_run = run_view(
        Id::new(),
        bob_chat,
        fixture.bot,
        fixture.bob,
        RunOrigin::User,
        true,
    );
    assert!(cross_container_read_allowed(
        &fixture.state,
        fixture.bot,
        fixture.bob,
        bob_chat,
        &bob_run
    ));
    assert_eq!(
        resolve_readable_target_container(&fixture.state, &bob_run, Some(fixture.bob_group), false),
        Ok(fixture.bob_group)
    );
    assert_eq!(
        resolve_readable_target_container(
            &fixture.state,
            &bob_run,
            Some(fixture.owner_private),
            false
        ),
        Err(NO_SUCH_READABLE_CONTAINER)
    );

    // A Bot sharing revoked closes Bob's Chat.
    fixture.state.bots.insert(
        fixture.bot,
        bot_view(fixture.bot, fixture.owner, BotAccess::OwnerOnly),
    );
    assert!(!cross_container_read_allowed(
        &fixture.state,
        fixture.bot,
        fixture.bob,
        bob_chat,
        &bob_run
    ));
}

#[test]
fn has_readable_container_covers_groups_boards_and_the_acting_users_read() {
    let owner = Id::new();
    let other = Id::new();
    let ordinary = Id::new();
    let primary = Id::new();
    let setup = || {
        let mut state = State::default();
        state
            .bots
            .insert(ordinary, bot_view(ordinary, owner, BotAccess::OwnerOnly));
        state
            .bots
            .insert(primary, bot_view(primary, owner, BotAccess::OwnerOnly));
        state.primary_bots.insert(owner, primary);
        state
    };

    let empty = State::default();
    assert!(!has_readable_container(&empty, ordinary, owner));
    assert!(!has_readable_container(&empty, primary, owner));

    // A readable Group alone enables the Group branch.
    let mut group_state = setup();
    let group = Id::new();
    group_state.groups.insert(
        group,
        group_view(
            group,
            owner,
            vec![
                grant(GroupMemberRef::Bot { id: ordinary }, "read"),
                grant(GroupMemberRef::User { id: owner }, "read"),
            ],
            false,
        ),
    );
    assert!(has_readable_container(&group_state, ordinary, owner));
    assert!(has_readable_container(&group_state, primary, owner));

    // An owner's Group not granted to the ordinary Bot is reachable by the
    // Primary Bot through Space management, but not by the ordinary Bot.
    let mut ungranted = setup();
    let group = Id::new();
    ungranted
        .groups
        .insert(group, group_view(group, owner, Vec::new(), false));
    assert!(!has_readable_container(&ungranted, ordinary, owner));
    assert!(has_readable_container(&ungranted, primary, owner));

    // A readable standalone Board enables the Board branch with no Group.
    let mut board_state = setup();
    let board = Id::new();
    board_state.boards.insert(
        board,
        board_view(
            board,
            owner,
            vec![grant(GroupMemberRef::Bot { id: ordinary }, "read")],
            false,
        ),
    );
    assert!(has_readable_container(&board_state, ordinary, owner));
    assert!(has_readable_container(&board_state, primary, owner));

    // Another User's private Group is unreadable by the acting User, so even
    // the Primary Bot does not see it.
    let mut private = setup();
    let group = Id::new();
    private
        .groups
        .insert(group, group_view(group, other, Vec::new(), false));
    assert!(!has_readable_container(&private, ordinary, owner));
    assert!(!has_readable_container(&private, primary, owner));
}

#[test]
fn an_owner_schedule_allows_cross_container_read_and_watchers_webhooks_process_events_do_not() {
    let mut fixture = space();
    let work = Id::new();
    fixture.state.automation.insert(
        work,
        automation(work, fixture.bot, fixture.chat, fixture.owner, schedule()),
    );
    let mut scheduled = run_view(
        Id::new(),
        fixture.chat,
        fixture.bot,
        fixture.owner,
        RunOrigin::Automation,
        false,
    );
    scheduled.origin_automation = Some(work);
    scheduled.external_taint = Some(false);
    assert!(cross_container_read_allowed(
        &fixture.state,
        fixture.bot,
        fixture.owner,
        fixture.chat,
        &scheduled
    ));
    assert_eq!(
        resolve_readable_target_container(&fixture.state, &scheduled, Some(fixture.group), false),
        Ok(fixture.group)
    );

    let mut tainted = scheduled.clone();
    tainted.external_taint = Some(true);
    assert!(!cross_container_read_allowed(
        &fixture.state,
        fixture.bot,
        fixture.owner,
        fixture.chat,
        &tainted
    ));
    let mut quiet = scheduled.clone();
    quiet.quiet = true;
    assert!(!cross_container_read_allowed(
        &fixture.state,
        fixture.bot,
        fixture.owner,
        fixture.chat,
        &quiet
    ));
    let mut process_event = scheduled.clone();
    process_event.origin = RunOrigin::ProcessEvent;
    assert!(!cross_container_read_allowed(
        &fixture.state,
        fixture.bot,
        fixture.owner,
        fixture.chat,
        &process_event
    ));

    for trigger in [
        AutomationTrigger::Watch(AutomationWatch {
            command: "true".to_owned(),
            every_seconds: 60,
        }),
        AutomationTrigger::Webhook(AutomationWebhook::default()),
    ] {
        let other_work = Id::new();
        fixture.state.automation.insert(
            other_work,
            automation(
                other_work,
                fixture.bot,
                fixture.chat,
                fixture.owner,
                trigger,
            ),
        );
        let mut other = scheduled.clone();
        other.origin_automation = Some(other_work);
        assert!(!cross_container_read_allowed(
            &fixture.state,
            fixture.bot,
            fixture.owner,
            fixture.chat,
            &other
        ));
        assert_eq!(
            resolve_readable_target_container(&fixture.state, &other, Some(fixture.group), false),
            Err(NO_SUCH_READABLE_CONTAINER)
        );
    }

    let mut edited = fixture.state.automation[&work].clone();
    edited.prompt_author = Some(fixture.bob);
    fixture.state.automation.insert(work, edited);
    assert!(!cross_container_read_allowed(
        &fixture.state,
        fixture.bot,
        fixture.owner,
        fixture.chat,
        &scheduled
    ));
}

#[test]
fn a_threaded_container_refuses_cross_container_reads_and_reports_why() {
    let mut fixture = space();
    let shared = fixture.group;
    let solo = Id::new();
    fixture.state.groups.insert(
        solo,
        group_view(
            solo,
            fixture.owner,
            vec![
                grant(GroupMemberRef::Bot { id: fixture.bot }, "post"),
                grant(GroupMemberRef::User { id: fixture.owner }, "manage"),
            ],
            false,
        ),
    );
    let shared_run = run_view(
        Id::new(),
        shared,
        fixture.bot,
        fixture.owner,
        RunOrigin::User,
        true,
    );
    assert_eq!(
        resolve_readable_target_container(&fixture.state, &shared_run, None, false),
        Ok(shared)
    );
    assert_eq!(
        resolve_readable_target_container(&fixture.state, &shared_run, Some(shared), false),
        Ok(shared)
    );
    assert_eq!(
        resolve_readable_target_container(&fixture.state, &shared_run, Some(solo), false),
        Err(SHARED_CROSS_CONTAINER_REFUSAL)
    );

    let solo_run = run_view(
        Id::new(),
        solo,
        fixture.bot,
        fixture.owner,
        RunOrigin::User,
        true,
    );
    assert_eq!(
        resolve_readable_target_container(&fixture.state, &solo_run, Some(shared), false),
        Err(SOLO_CROSS_CONTAINER_REFUSAL)
    );

    // Revoking the Bot's role closes even the current container.
    let mut revoked = fixture.state.groups[&solo].clone();
    revoked
        .members
        .retain(|member| member.member != GroupMemberRef::Bot { id: fixture.bot });
    fixture.state.groups.insert(solo, revoked);
    assert_eq!(
        resolve_readable_target_container(&fixture.state, &solo_run, None, false),
        Err(CONTAINER_CLOSED_REFUSAL)
    );
    assert_eq!(
        resolve_readable_target_container(&fixture.state, &solo_run, Some(solo), false),
        Err(CONTAINER_CLOSED_REFUSAL)
    );
}

#[test]
fn cross_container_targets_honor_the_read_intersection_primary_management_and_archives() {
    let mut fixture = space();
    let read_group = fixture.group;
    let run = fixture.run.clone();
    // The Bot's Read role is enough; the acting User's Grant is required too.
    assert_eq!(
        resolve_readable_target_container(&fixture.state, &run, Some(read_group), false),
        Ok(read_group)
    );
    // A target Group owned by another User without an acting-User Grant is
    // unreadable even when the Bot holds a role.
    let bob_group = Id::new();
    fixture.state.groups.insert(
        bob_group,
        group_view(
            bob_group,
            fixture.bob,
            vec![grant(GroupMemberRef::Bot { id: fixture.bot }, "read")],
            false,
        ),
    );
    assert_eq!(
        resolve_readable_target_container(&fixture.state, &run, Some(bob_group), false),
        Err(NO_SUCH_READABLE_CONTAINER)
    );
    fixture.state.groups.insert(
        read_group,
        group_view(
            read_group,
            fixture.owner,
            vec![
                grant(GroupMemberRef::Bot { id: fixture.bot }, "read"),
                grant(GroupMemberRef::User { id: fixture.owner }, "manage"),
            ],
            false,
        ),
    );
    let mut without_bot = fixture.state.groups[&read_group].clone();
    without_bot
        .members
        .retain(|member| member.member != GroupMemberRef::Bot { id: fixture.bot });
    fixture.state.groups.insert(read_group, without_bot);
    assert_eq!(
        resolve_readable_target_container(&fixture.state, &run, Some(read_group), false),
        Err(NO_SUCH_READABLE_CONTAINER)
    );
    fixture.state.groups.insert(
        read_group,
        group_view(
            read_group,
            fixture.owner,
            vec![
                grant(GroupMemberRef::Bot { id: fixture.bot }, "read"),
                grant(GroupMemberRef::User { id: fixture.owner }, "manage"),
            ],
            false,
        ),
    );
    // Archived containers stay readable.
    assert_eq!(
        resolve_readable_target_container(&fixture.state, &run, Some(fixture.archived), false),
        Ok(fixture.archived)
    );

    // A Primary Bot reaches a Group it is not a member of while the acting
    // User reads it.
    let primary = fixture.state.primary_bots[&fixture.owner];
    let primary_chat = Id::new();
    fixture.state.chats.insert(
        primary_chat,
        chat_view(primary_chat, fixture.owner, primary),
    );
    let primary_run = run_view(
        Id::new(),
        primary_chat,
        primary,
        fixture.owner,
        RunOrigin::User,
        true,
    );
    assert_eq!(
        resolve_readable_target_container(
            &fixture.state,
            &primary_run,
            Some(fixture.owner_private),
            false
        ),
        Ok(fixture.owner_private)
    );
    // A Subagent Run never crosses containers even when its parent could.
    let mut subagent = fixture.run.clone();
    subagent.subagent = Some(Id::new());
    assert_eq!(
        resolve_readable_target_container(&fixture.state, &subagent, Some(read_group), false),
        Err(NO_SUCH_READABLE_CONTAINER)
    );
    // A task listing of a Board with a Read role resolves as well.
    let board = fixture.board;
    assert_eq!(
        resolve_readable_target_container(&fixture.state, &run, Some(board), false),
        Ok(board)
    );
}

#[test]
fn a_closed_1to1_chat_refuses_its_own_library_read_as_closed() {
    let mut fixture = space();
    fixture.state.chats.remove(&fixture.chat);
    assert_eq!(
        resolve_readable_target_container(&fixture.state, &fixture.run, None, true),
        Err(CONTAINER_CLOSED_REFUSAL)
    );
}

#[test]
fn an_active_schedule_enforces_live_external_taint_and_fails_closed_on_cold_evidence() {
    let mut fixture = space();
    let work = Id::new();
    fixture.state.automation.insert(
        work,
        automation(work, fixture.bot, fixture.chat, fixture.owner, schedule()),
    );
    let mut scheduled = run_view(
        Id::new(),
        fixture.chat,
        fixture.bot,
        fixture.owner,
        RunOrigin::Automation,
        false,
    );
    scheduled.origin_automation = Some(work);
    scheduled.external_taint = None;

    let finished_action = |tool: &str, arguments: serde_json::Value| {
        let mut action: crate::state::ActionView = serde_json::from_value(json!({
            "id": Id::new(),
            "step": 1,
            "tool": tool,
            "arguments": arguments,
            "status": "succeeded",
            "output": "ok",
            "truncated": false,
            "omitted_bytes": 0,
        }))
        .unwrap();
        action.finished = true;
        action
    };

    // An active Schedule with a finished clean Space-internal read stays allowed.
    let mut clean = scheduled.clone();
    clean.actions.push(finished_action(
        "group_read",
        json!({"group": fixture.group}),
    ));
    assert!(cross_container_read_allowed(
        &fixture.state,
        fixture.bot,
        fixture.owner,
        fixture.chat,
        &clean
    ));
    assert_eq!(
        resolve_readable_target_container(&fixture.state, &clean, Some(fixture.group), false),
        Ok(fixture.group)
    );

    // A finished open-web read taints the active Schedule mid-run.
    let mut web_tainted = clean.clone();
    web_tainted.actions.push(finished_action(
        neha::tool::WEB_FETCH,
        json!({"url": "https://example.com"}),
    ));
    assert!(!cross_container_read_allowed(
        &fixture.state,
        fixture.bot,
        fixture.owner,
        fixture.chat,
        &web_tainted
    ));
    assert_eq!(
        resolve_readable_target_container(&fixture.state, &web_tainted, Some(fixture.group), false),
        Err(NO_SUCH_READABLE_CONTAINER)
    );

    // A succeeded Library Page read via space_read_context taints the active Schedule.
    let mut page_tainted = clean.clone();
    page_tainted.actions.push(finished_action(
        neha::tool::SPACE_READ_CONTEXT,
        json!({"page": Id::new()}),
    ));
    assert!(!cross_container_read_allowed(
        &fixture.state,
        fixture.bot,
        fixture.owner,
        fixture.chat,
        &page_tainted
    ));
    assert_eq!(
        resolve_readable_target_container(
            &fixture.state,
            &page_tainted,
            Some(fixture.group),
            false
        ),
        Err(NO_SUCH_READABLE_CONTAINER)
    );

    // An evicted consumed delivery leaves external taint cold (None) and fails closed.
    let evicted_child = Id::new();
    fixture.state.replies.insert(
        clean.id,
        vec![neha::record::RunReply {
            run: clean.id,
            step: 1,
            consumed_steers: Vec::new(),
            consumed_deliveries: vec![evicted_child],
            content: None,
            calls: Vec::new(),
            usage: None,
            decision: None,
            web_activities: Vec::new(),
        }],
    );
    assert!(!cross_container_read_allowed(
        &fixture.state,
        fixture.bot,
        fixture.owner,
        fixture.chat,
        &clean
    ));
    assert_eq!(
        resolve_readable_target_container(&fixture.state, &clean, Some(fixture.group), false),
        Err(NO_SUCH_READABLE_CONTAINER)
    );
}

#[test]
fn a_1to1_chat_writes_owner_containers_only_for_an_attended_owner_run() {
    let mut fixture = space();
    let state = &fixture.state;
    assert!(cross_container_write_allowed(
        state,
        fixture.bot,
        fixture.owner,
        fixture.chat,
        &fixture.run
    ));
    assert_eq!(
        resolve_writable_target_container(state, &fixture.run, None),
        Err(CROSS_CONTAINER_WRITE_GROUP_GUIDANCE)
    );
    assert_eq!(
        resolve_writable_target_container(state, &fixture.run, Some(fixture.owner_private)),
        Ok(WritableTarget {
            container: fixture.owner_private,
            cross_container: true,
            is_shared: false,
        })
    );
    // The shared Group gives the Bot only Read, so the write requires Post.
    assert_eq!(
        resolve_writable_target_container(state, &fixture.run, Some(fixture.group)),
        Err(POST_ROLE_REQUIRED_REFUSAL)
    );
    assert_eq!(
        resolve_writable_target_container(state, &fixture.run, Some(fixture.board)),
        Err(POST_ROLE_REQUIRED_REFUSAL)
    );
    assert_eq!(
        resolve_writable_target_container(state, &fixture.run, Some(fixture.archived)),
        Err(ARCHIVED_CONTAINER_WRITE_REFUSAL)
    );
    assert_eq!(
        resolve_writable_target_container(state, &fixture.run, Some(Id::new())),
        Err(NO_SUCH_READABLE_CONTAINER)
    );
    assert_eq!(
        resolve_writable_target_container(state, &fixture.run, Some(fixture.bob_group)),
        Err(POST_ROLE_REQUIRED_REFUSAL),
        "the Bot's Read role refuses the write even when the acting User may read"
    );
    let opaque = Id::new();
    fixture.state.groups.insert(
        opaque,
        group_view(
            opaque,
            fixture.bob,
            vec![grant(GroupMemberRef::Bot { id: fixture.bot }, "post")],
            false,
        ),
    );
    assert_eq!(
        resolve_writable_target_container(&fixture.state, &fixture.run, Some(opaque)),
        Err(NO_SUCH_READABLE_CONTAINER),
        "a Group the acting User cannot read stays opaque"
    );

    // A shared Group where the Bot posts still needs the acting User's Post.
    let read_only_user = Id::new();
    fixture.state.groups.insert(
        read_only_user,
        group_view(
            read_only_user,
            fixture.bob,
            vec![
                grant(GroupMemberRef::Bot { id: fixture.bot }, "post"),
                grant(GroupMemberRef::User { id: fixture.owner }, "read"),
            ],
            false,
        ),
    );
    assert_eq!(
        resolve_writable_target_container(&fixture.state, &fixture.run, Some(read_only_user)),
        Err(POST_ROLE_REQUIRED_REFUSAL)
    );

    // Post on both sides resolves a shared target with its shared flag.
    let writable_shared = Id::new();
    fixture.state.groups.insert(
        writable_shared,
        group_view(
            writable_shared,
            fixture.owner,
            vec![
                grant(GroupMemberRef::Bot { id: fixture.bot }, "post"),
                grant(GroupMemberRef::User { id: fixture.owner }, "manage"),
                grant(GroupMemberRef::User { id: fixture.bob }, "read"),
            ],
            false,
        ),
    );
    assert_eq!(
        resolve_writable_target_container(&fixture.state, &fixture.run, Some(writable_shared)),
        Ok(WritableTarget {
            container: writable_shared,
            cross_container: true,
            is_shared: true,
        })
    );
    let writable_board = Id::new();
    fixture.state.boards.insert(
        writable_board,
        board_view(
            writable_board,
            fixture.owner,
            vec![
                grant(GroupMemberRef::Bot { id: fixture.bot }, "post"),
                grant(GroupMemberRef::User { id: fixture.owner }, "manage"),
            ],
            false,
        ),
    );
    assert_eq!(
        resolve_writable_target_container(&fixture.state, &fixture.run, Some(writable_board)),
        Ok(WritableTarget {
            container: writable_board,
            cross_container: true,
            is_shared: false,
        })
    );
    assert!(can_post_target(
        &fixture.state,
        writable_shared,
        fixture.bot,
        fixture.owner
    ));
}

#[test]
fn cross_container_write_refuses_automation_wakes_subagents_unattended_and_shared_bot_use() {
    let mut fixture = space();
    let target = fixture.owner_private;
    for run in [
        {
            let mut unattended = fixture.run.clone();
            unattended.origin_attended = false;
            unattended
        },
        {
            let mut quiet = fixture.run.clone();
            quiet.quiet = true;
            quiet
        },
        {
            let mut subagent = fixture.run.clone();
            subagent.subagent = Some(Id::new());
            subagent
        },
        run_view(
            Id::new(),
            fixture.chat,
            fixture.bot,
            fixture.owner,
            RunOrigin::Automation,
            true,
        ),
        run_view(
            Id::new(),
            fixture.chat,
            fixture.bot,
            fixture.owner,
            RunOrigin::ProcessEvent,
            true,
        ),
        run_view(
            Id::new(),
            fixture.chat,
            fixture.bot,
            fixture.owner,
            RunOrigin::SubagentDelivery,
            true,
        ),
    ] {
        assert!(!cross_container_write_allowed(
            &fixture.state,
            fixture.bot,
            fixture.owner,
            fixture.chat,
            &run
        ));
        assert_eq!(
            resolve_writable_target_container(&fixture.state, &run, Some(target)),
            Err(NO_SUCH_READABLE_CONTAINER)
        );
    }

    // The shared Bot used by Bob in Bob's own 1:1 Chat may read Bob's
    // intersection but never writes another container.
    let bob_chat = Id::new();
    fixture
        .state
        .chats
        .insert(bob_chat, chat_view(bob_chat, fixture.bob, fixture.bot));
    let bob_run = run_view(
        Id::new(),
        bob_chat,
        fixture.bot,
        fixture.bob,
        RunOrigin::User,
        true,
    );
    assert!(cross_container_read_allowed(
        &fixture.state,
        fixture.bot,
        fixture.bob,
        bob_chat,
        &bob_run
    ));
    assert!(!cross_container_write_allowed(
        &fixture.state,
        fixture.bot,
        fixture.bob,
        bob_chat,
        &bob_run
    ));
    assert_eq!(
        resolve_writable_target_container(&fixture.state, &bob_run, Some(fixture.bob_group)),
        Err(NO_SUCH_READABLE_CONTAINER)
    );

    // The Primary Bot reaches the owner's containers it has not joined.
    let primary = fixture.state.primary_bots[&fixture.owner];
    let primary_chat = Id::new();
    fixture.state.chats.insert(
        primary_chat,
        chat_view(primary_chat, fixture.owner, primary),
    );
    let primary_run = run_view(
        Id::new(),
        primary_chat,
        primary,
        fixture.owner,
        RunOrigin::User,
        true,
    );
    assert!(cross_container_write_allowed(
        &fixture.state,
        primary,
        fixture.owner,
        primary_chat,
        &primary_run
    ));
    assert_eq!(
        resolve_writable_target_container(
            &fixture.state,
            &primary_run,
            Some(fixture.owner_private)
        ),
        Ok(WritableTarget {
            container: fixture.owner_private,
            cross_container: true,
            is_shared: false,
        })
    );
}

#[test]
fn threaded_writes_stay_in_their_own_container_and_refuse_crossing() {
    let mut fixture = space();
    let solo = Id::new();
    fixture.state.groups.insert(
        solo,
        group_view(
            solo,
            fixture.owner,
            vec![
                grant(GroupMemberRef::Bot { id: fixture.bot }, "post"),
                grant(GroupMemberRef::User { id: fixture.owner }, "manage"),
            ],
            false,
        ),
    );
    let shared = fixture.group;
    for member in &mut fixture.state.groups.get_mut(&shared).unwrap().members {
        if member.member == (GroupMemberRef::Bot { id: fixture.bot }) {
            member.role = neha::record::GroupRole::Post;
        }
    }
    let shared_run = run_view(
        Id::new(),
        shared,
        fixture.bot,
        fixture.owner,
        RunOrigin::User,
        true,
    );
    assert_eq!(
        resolve_writable_target_container(&fixture.state, &shared_run, None),
        Ok(WritableTarget {
            container: shared,
            cross_container: false,
            is_shared: true,
        })
    );
    assert_eq!(
        resolve_writable_target_container(&fixture.state, &shared_run, Some(shared)),
        Ok(WritableTarget {
            container: shared,
            cross_container: false,
            is_shared: true,
        })
    );
    assert_eq!(
        resolve_writable_target_container(&fixture.state, &shared_run, Some(solo)),
        Err(SHARED_CROSS_CONTAINER_REFUSAL)
    );

    let solo_run = run_view(
        Id::new(),
        solo,
        fixture.bot,
        fixture.owner,
        RunOrigin::User,
        true,
    );
    assert_eq!(
        resolve_writable_target_container(&fixture.state, &solo_run, Some(shared)),
        Err(SOLO_CROSS_CONTAINER_REFUSAL)
    );
    assert_eq!(
        resolve_writable_target_container(&fixture.state, &solo_run, None),
        Ok(WritableTarget {
            container: solo,
            cross_container: false,
            is_shared: false,
        })
    );

    // A Read-only Bot or an archived container refuses the current write.
    let mut read_only = fixture.state.groups[&shared].clone();
    for member in &mut read_only.members {
        if member.member == (GroupMemberRef::Bot { id: fixture.bot }) {
            member.role = neha::record::GroupRole::Read;
        }
    }
    fixture.state.groups.insert(shared, read_only);
    assert_eq!(
        resolve_writable_target_container(&fixture.state, &shared_run, None),
        Err(CONTAINER_WRITE_REFUSAL)
    );
    fixture.state.groups.insert(
        solo,
        group_view(
            solo,
            fixture.owner,
            vec![
                grant(GroupMemberRef::Bot { id: fixture.bot }, "post"),
                grant(GroupMemberRef::User { id: fixture.owner }, "manage"),
            ],
            true,
        ),
    );
    assert_eq!(
        resolve_writable_target_container(&fixture.state, &solo_run, Some(solo)),
        Err(CONTAINER_WRITE_REFUSAL)
    );
}
