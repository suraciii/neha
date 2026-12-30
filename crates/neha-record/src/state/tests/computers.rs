//! Computer update replay tests.

use super::*;
use crate::state::access::StateCollections as _;
use neha::record::{ScreenGeometry, SshAuthKind, SshComputerConfig};

/// Records one Hosted Computer size update at the event version that carries it.
fn geometry_update(owner: Id, computer: Id, seq: i64) -> Event {
    let mut update = event(
        EventKind::ComputerUpdated,
        Author::User(owner),
        serde_json::json!({
            "computer": computer,
            "sharing": "shared",
            "screen_geometry": "hd",
        }),
        seq,
    );
    update.version = 2;
    update
}

#[test]
fn an_exclusive_update_with_two_bots_is_refused_on_replay() {
    let owner = Id::new();
    let (computer, first, second) = (Id::new(), Id::new(), Id::new());
    let mut state = State::default();
    bot_chat(&mut state, owner, first, Id::new(), computer);
    // The old Hosted Computer starts exclusive; make it shared before a
    // second Bot can join, then try to take sharing back.
    state
        .apply(&event(
            EventKind::ComputerUpdated,
            Author::User(owner),
            serde_json::json!({"computer": computer, "sharing": "shared"}),
            4,
        ))
        .unwrap();
    state
        .apply(&event(
            EventKind::BotCreated,
            Author::User(owner),
            serde_json::json!({
                "bot": second,
                "owner": owner,
                "name": "Other",
                "computer": computer,
                "chat": Id::new(),
            }),
            5,
        ))
        .unwrap();
    let error = state
        .apply(&event(
            EventKind::ComputerUpdated,
            Author::User(owner),
            serde_json::json!({"computer": computer, "sharing": "exclusive"}),
            6,
        ))
        .unwrap_err();
    assert_eq!(error, "an exclusive Computer cannot hold more than one Bot");
}

/// The connection settings one replayed SSH Computer records.
fn ssh_settings(read_only: bool) -> SshComputerConfig {
    SshComputerConfig {
        host: "build.example.com".to_owned(),
        port: 2222,
        username: "ada".to_owned(),
        host_key_fingerprint: "SHA256:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA".to_owned(),
        auth_kind: SshAuthKind::PrivateKey,
        read_only,
    }
}

#[test]
fn an_exclusive_ssh_computer_counts_home_and_granted_bots() {
    let owner = Id::new();
    let ssh = Id::new();
    let local = Id::new();
    let home_bot = Id::new();
    let granted_bot = Id::new();
    let mut state = State::default();
    state
        .apply(&event(
            EventKind::ComputerCreated,
            Author::User(owner),
            serde_json::json!({
                "computer": ssh,
                "owner": owner,
                "kind": "ssh",
                "workspace": "/srv/build",
                "name": "Build Box",
                "sharing": "shared",
                "ssh": ssh_settings(false),
            }),
            1,
        ))
        .unwrap();
    state
        .apply(&event(
            EventKind::ComputerCreated,
            Author::User(owner),
            serde_json::json!({
                "computer": local,
                "owner": owner,
                "kind": "local",
                "workspace": "/tmp/local",
                "name": "Laptop",
                "sharing": "shared",
            }),
            2,
        ))
        .unwrap();
    for (bot, computer, seq) in [(home_bot, ssh, 3), (granted_bot, local, 4)] {
        state
            .apply(&event(
                EventKind::BotCreated,
                Author::User(owner),
                serde_json::json!({
                    "bot": bot,
                    "owner": owner,
                    "name": "Worker",
                    "computer": computer,
                    "chat": Id::new(),
                }),
                seq,
            ))
            .unwrap();
    }
    state
        .apply(&event(
            EventKind::ComputerGrantAdded,
            Author::User(owner),
            serde_json::json!({"computer": ssh, "bot": granted_bot}),
            5,
        ))
        .unwrap();

    let error = state
        .apply(&event(
            EventKind::ComputerUpdated,
            Author::User(owner),
            serde_json::json!({"computer": ssh, "sharing": "exclusive"}),
            6,
        ))
        .unwrap_err();
    assert_eq!(error, "an exclusive Computer cannot hold more than one Bot");
}

#[test]
fn an_ssh_computer_replays_its_settings_and_accepts_an_update() {
    let owner = Id::new();
    let computer = Id::new();
    let mut state = State::default();
    state
        .apply(&event(
            EventKind::ComputerCreated,
            Author::User(owner),
            serde_json::json!({
                "computer": computer,
                "owner": owner,
                "kind": "ssh",
                "workspace": "/srv",
                "name": "Build",
                "sharing": "shared",
                "ssh": ssh_settings(false),
            }),
            1,
        ))
        .unwrap();
    {
        let view = &state.computers[&computer];
        assert_eq!(view.kind, "ssh");
        assert_eq!(view.working_dir, "/srv");
        assert_eq!(view.ssh.as_ref(), Some(&ssh_settings(false)));
        // An SSH Computer runs on a host with no fence, from a Posix path, and
        // serves no granted folders or full access.
        assert_eq!(view.sandboxed, Some(false));
        assert_eq!(view.path_style, neha::folder::PathStyle::Posix);
        assert!(!view.supports_grants);
        assert!(!view.supports_full_access);
        assert!(view.supports_cwd);
    }

    // An update applies the optional settings and the default directory.
    state
        .apply(&event(
            EventKind::ComputerUpdated,
            Author::User(owner),
            serde_json::json!({
                "computer": computer,
                "sharing": "shared",
                "ssh": ssh_settings(true),
                "workspace": "/work",
            }),
            2,
        ))
        .unwrap();
    assert_eq!(
        state.computers[&computer].ssh.as_ref(),
        Some(&ssh_settings(true))
    );
    assert_eq!(state.computers[&computer].working_dir, "/work");

    state
        .apply(&event(
            EventKind::ComputerRenamed,
            Author::User(owner),
            serde_json::json!({"computer": computer, "name": "Build Fence"}),
            3,
        ))
        .unwrap();
    assert_eq!(state.computers[&computer].name, "Build Fence");

    // An SSH creation without its settings fails closed.
    let error = state
        .apply(&event(
            EventKind::ComputerCreated,
            Author::User(owner),
            serde_json::json!({
                "computer": Id::new(),
                "owner": owner,
                "kind": "ssh",
                "workspace": "/srv",
            }),
            4,
        ))
        .unwrap_err();
    assert_eq!(error, "an SSH Computer records its connection settings");

    // A Local Computer refuses a settings update but can be renamed.
    let local = Id::new();
    state
        .apply(&event(
            EventKind::ComputerCreated,
            Author::User(owner),
            serde_json::json!({
                "computer": local,
                "owner": owner,
                "kind": "local",
                "workspace": "/tmp/workspace",
            }),
            5,
        ))
        .unwrap();
    let error = state
        .apply(&event(
            EventKind::ComputerUpdated,
            Author::User(owner),
            serde_json::json!({"computer": local, "sharing": "exclusive"}),
            7,
        ))
        .unwrap_err();
    assert_eq!(error, "a Local Computer's sharing cannot change");
    state
        .apply(&event(
            EventKind::ComputerRenamed,
            Author::User(owner),
            serde_json::json!({"computer": local, "name": "Renamed"}),
            7,
        ))
        .unwrap();
    assert_eq!(state.computers[&local].name, "Renamed");
}

#[test]
fn a_space_computer_cannot_be_renamed() {
    let owner = Id::new();
    let space = Id::new();
    let mut state = State::default();
    state
        .apply(&event(
            EventKind::ComputerCreated,
            Author::User(owner),
            serde_json::json!({
                "computer": space,
                "owner": owner,
                "kind": "hosted",
                "workspace": "",
                "name": "This computer",
                "space": true,
            }),
            1,
        ))
        .unwrap();
    let error = state
        .apply(&event(
            EventKind::ComputerRenamed,
            Author::User(owner),
            serde_json::json!({"computer": space, "name": "Renamed"}),
            2,
        ))
        .unwrap_err();
    assert_eq!(error, "the Space Computer cannot be renamed");
    assert_eq!(state.computers[&space].name, "This computer");

    // A Local Space's own machine is the owner's computer, not the Space
    // Computer, so it is renamed like any other Local Computer.
    let local = Id::new();
    state
        .apply(&event(
            EventKind::ComputerCreated,
            Author::User(owner),
            serde_json::json!({
                "computer": local,
                "owner": owner,
                "kind": "local",
                "workspace": "",
                "name": "This computer",
                "space": true,
            }),
            3,
        ))
        .unwrap();
    state
        .apply(&event(
            EventKind::ComputerRenamed,
            Author::User(owner),
            serde_json::json!({"computer": local, "name": "Ada's Laptop"}),
            4,
        ))
        .unwrap();
    assert_eq!(state.computers[&local].name, "Ada's Laptop");

    // A Computer whose recorded kind this version does not know is never
    // renamed even if one reaches the projection.
    let unknown = Id::new();
    state
        .apply(&event(
            EventKind::ComputerCreated,
            Author::User(owner),
            serde_json::json!({
                "computer": unknown,
                "owner": owner,
                "kind": "local",
                "workspace": "",
                "name": "Unknown",
            }),
            5,
        ))
        .unwrap();
    state
        .computers
        .get_mut(&unknown)
        .expect("the created Computer")
        .kind = "unknown".to_owned();
    let error = state
        .apply(&event(
            EventKind::ComputerRenamed,
            Author::User(owner),
            serde_json::json!({"computer": unknown, "name": "Renamed"}),
            6,
        ))
        .unwrap_err();
    assert_eq!(error, "only a Hosted, Local, or SSH Computer is renamed");
    assert_eq!(state.computers[&unknown].name, "Unknown");
}

#[test]
fn a_local_execution_policy_comes_from_its_owner_and_reads_back() {
    let owner = Id::new();
    let local = Id::new();
    let mut state = State::default();
    state
        .apply(&event(
            EventKind::ComputerCreated,
            Author::User(owner),
            serde_json::json!({
                "computer": local,
                "owner": owner,
                "kind": "local",
                "workspace": "/tmp/laptop",
            }),
            1,
        ))
        .unwrap();
    // A record written before the policy existed reads as AskFirst until the
    // owner's consent covers the machine.
    let view = state.computers.get(&local).unwrap();
    assert_eq!(view.execution_policy, None);
    assert_eq!(
        state.effective_local_execution_policy(view),
        neha::record::LocalExecutionPolicy::AskFirst
    );

    state
        .apply(&event(
            EventKind::LocalExecutionPolicySet,
            Author::User(owner),
            serde_json::json!({"computer": local, "policy": "ask_every"}),
            2,
        ))
        .unwrap();
    let view = state.computers.get(&local).unwrap();
    assert_eq!(
        view.execution_policy,
        Some(neha::record::LocalExecutionPolicy::AskEvery)
    );
    assert_eq!(
        state.effective_local_execution_policy(view),
        neha::record::LocalExecutionPolicy::AskEvery
    );
}

#[test]
fn another_user_cannot_set_a_local_execution_policy() {
    let owner = Id::new();
    let other = Id::new();
    let local = Id::new();
    let mut state = State::default();
    state
        .apply(&event(
            EventKind::ComputerCreated,
            Author::User(owner),
            serde_json::json!({
                "computer": local,
                "owner": owner,
                "kind": "local",
                "workspace": "/tmp/laptop",
            }),
            1,
        ))
        .unwrap();
    let error = state
        .apply(&event(
            EventKind::LocalExecutionPolicySet,
            Author::User(other),
            serde_json::json!({"computer": local, "policy": "allow"}),
            2,
        ))
        .unwrap_err();
    assert_eq!(error, "a Computer's execution policy comes from its owner");
    assert_eq!(state.computers.get(&local).unwrap().execution_policy, None);
}

#[test]
fn only_a_local_or_ssh_computer_records_an_execution_policy() {
    let owner = Id::new();
    let hosted = Id::new();
    let mut state = State::default();
    state
        .apply(&event(
            EventKind::ComputerCreated,
            Author::User(owner),
            serde_json::json!({
                "computer": hosted,
                "owner": owner,
                "kind": "hosted",
                "workspace": "workspaces/hosted",
            }),
            1,
        ))
        .unwrap();
    let error = state
        .apply(&event(
            EventKind::LocalExecutionPolicySet,
            Author::User(owner),
            serde_json::json!({"computer": hosted, "policy": "allow"}),
            2,
        ))
        .unwrap_err();
    assert_eq!(
        error,
        "only a Local or SSH Computer has an execution policy"
    );
}

#[test]
fn an_ssh_computer_asks_every_time_until_its_owner_allows_it() {
    let owner = Id::new();
    let ssh = Id::new();
    let mut state = State::default();
    state
        .apply(&event(
            EventKind::ComputerCreated,
            Author::User(owner),
            serde_json::json!({
                "computer": ssh,
                "owner": owner,
                "kind": "ssh",
                "workspace": "/srv/build",
                "name": "Build Box",
                "sharing": "shared",
                "ssh": ssh_settings(false),
            }),
            1,
        ))
        .unwrap();
    // Unlike a Local Computer, an SSH host has no first-use question: an
    // unset policy asks every time.
    let view = state.computers.get(&ssh).unwrap();
    assert_eq!(view.execution_policy, None);
    assert_eq!(
        state.effective_local_execution_policy(view),
        neha::record::LocalExecutionPolicy::AskEvery
    );

    state
        .apply(&event(
            EventKind::LocalExecutionPolicySet,
            Author::User(owner),
            serde_json::json!({"computer": ssh, "policy": "allow"}),
            2,
        ))
        .unwrap();
    let view = state.computers.get(&ssh).unwrap();
    assert_eq!(
        view.execution_policy,
        Some(neha::record::LocalExecutionPolicy::Allow)
    );
    assert_eq!(
        state.effective_local_execution_policy(view),
        neha::record::LocalExecutionPolicy::Allow
    );

    state
        .apply(&event(
            EventKind::LocalExecutionPolicySet,
            Author::User(owner),
            serde_json::json!({"computer": ssh, "policy": "ask_every"}),
            3,
        ))
        .unwrap();
    let view = state.computers.get(&ssh).unwrap();
    assert_eq!(
        view.execution_policy,
        Some(neha::record::LocalExecutionPolicy::AskEvery)
    );
    assert_eq!(
        state.effective_local_execution_policy(view),
        neha::record::LocalExecutionPolicy::AskEvery
    );
}

#[test]
fn an_ssh_computer_refuses_ask_once_and_the_removed_paused_policy() {
    let owner = Id::new();
    let ssh = Id::new();
    let mut state = State::default();
    state
        .apply(&event(
            EventKind::ComputerCreated,
            Author::User(owner),
            serde_json::json!({
                "computer": ssh,
                "owner": owner,
                "kind": "ssh",
                "workspace": "/srv/build",
                "name": "Build Box",
                "sharing": "shared",
                "ssh": ssh_settings(false),
            }),
            1,
        ))
        .unwrap();

    let error = state
        .apply(&event(
            EventKind::LocalExecutionPolicySet,
            Author::User(owner),
            serde_json::json!({"computer": ssh, "policy": "ask_first"}),
            2,
        ))
        .unwrap_err();
    assert_eq!(
        error,
        "an SSH Computer cannot use ask_first; use allow or ask_every"
    );
    assert_eq!(state.computers.get(&ssh).unwrap().execution_policy, None);

    let error = state
        .apply(&event(
            EventKind::LocalExecutionPolicySet,
            Author::User(owner),
            serde_json::json!({"computer": ssh, "policy": "disabled"}),
            3,
        ))
        .unwrap_err();
    assert_eq!(
        error,
        "an SSH Computer cannot use the removed Paused execution policy; use allow or ask_every"
    );
    assert_eq!(state.computers.get(&ssh).unwrap().execution_policy, None);

    // A refused change never disturbs the choice already recorded.
    state
        .apply(&event(
            EventKind::LocalExecutionPolicySet,
            Author::User(owner),
            serde_json::json!({"computer": ssh, "policy": "allow"}),
            4,
        ))
        .unwrap();
    let error = state
        .apply(&event(
            EventKind::LocalExecutionPolicySet,
            Author::User(owner),
            serde_json::json!({"computer": ssh, "policy": "ask_first"}),
            5,
        ))
        .unwrap_err();
    assert_eq!(
        error,
        "an SSH Computer cannot use ask_first; use allow or ask_every"
    );
    assert_eq!(
        state.computers.get(&ssh).unwrap().execution_policy,
        Some(neha::record::LocalExecutionPolicy::Allow)
    );
}

#[test]
fn another_user_cannot_set_an_ssh_execution_policy() {
    let owner = Id::new();
    let other = Id::new();
    let ssh = Id::new();
    let mut state = State::default();
    state
        .apply(&event(
            EventKind::ComputerCreated,
            Author::User(owner),
            serde_json::json!({
                "computer": ssh,
                "owner": owner,
                "kind": "ssh",
                "workspace": "/srv/build",
                "name": "Build Box",
                "sharing": "shared",
                "ssh": ssh_settings(false),
            }),
            1,
        ))
        .unwrap();
    let error = state
        .apply(&event(
            EventKind::LocalExecutionPolicySet,
            Author::User(other),
            serde_json::json!({"computer": ssh, "policy": "allow"}),
            2,
        ))
        .unwrap_err();
    assert_eq!(error, "a Computer's execution policy comes from its owner");
    assert_eq!(state.computers.get(&ssh).unwrap().execution_policy, None);
}

#[test]
fn recorded_owner_consent_reads_as_allow_on_a_record_without_a_policy() {
    let owner = Id::new();
    let local = Id::new();
    let mut state = State::default();
    state
        .apply(&event(
            EventKind::ComputerCreated,
            Author::User(owner),
            serde_json::json!({
                "computer": local,
                "owner": owner,
                "kind": "local",
                "workspace": "/tmp/laptop",
            }),
            1,
        ))
        .unwrap();
    // Hydration and replay both rebuild this set from the recorded decision.
    state.insert_owner_computer_allowed((owner, local));
    let view = state.computers.get(&local).unwrap();
    assert_eq!(
        state.effective_local_execution_policy(view),
        neha::record::LocalExecutionPolicy::Allow
    );
}

#[test]
fn a_policy_change_forgets_the_consents_it_no_longer_covers() {
    let owner = Id::new();
    let local = Id::new();
    let bot = Id::new();
    let mut state = State::default();
    state
        .apply(&event(
            EventKind::ComputerCreated,
            Author::User(owner),
            serde_json::json!({
                "computer": local,
                "owner": owner,
                "kind": "local",
                "workspace": "/tmp/laptop",
            }),
            1,
        ))
        .unwrap();

    let set = |state: &mut State, policy: &str, seq: i64| {
        state
            .apply(&event(
                EventKind::LocalExecutionPolicySet,
                Author::User(owner),
                serde_json::json!({"computer": local, "policy": policy}),
                seq,
            ))
            .unwrap();
    };

    // AskEvery is still a machine that asks, so the all-my-Bots consent does
    // not survive it; that per-Bot first use is unrelated to the policy and
    // stays.
    state.insert_owner_computer_allowed((owner, local));
    state.insert_first_use_allowed((bot, owner, local));
    set(&mut state, "ask_every", 2);
    assert!(!state.owner_computer_allowed_contains(&(owner, local)));
    assert!(state.first_use_allowed.contains(&(bot, owner, local)));

    // AskFirst asks the next action, so the old first use is gone too.
    state.insert_owner_computer_allowed((owner, local));
    set(&mut state, "ask_first", 3);
    assert!(!state.owner_computer_allowed_contains(&(owner, local)));
    assert!(state.first_use_allowed.is_empty());

    // Allow keeps the owner's all-my-Bots consent and can restore it.
    state.insert_owner_computer_allowed((owner, local));
    set(&mut state, "allow", 4);
    assert!(state.owner_computer_allowed_contains(&(owner, local)));
}

#[test]
fn granting_a_local_computer_settles_first_use_and_revoking_clears_it() {
    let owner = Id::new();
    let home = Id::new();
    let local = Id::new();
    let ssh = Id::new();
    let bot = Id::new();
    let mut state = State::default();

    for (computer, kind, workspace, seq) in [
        (home, "hosted", "/tmp/home", 1),
        (local, "local", "/tmp/pluto", 2),
    ] {
        state
            .apply(&event(
                EventKind::ComputerCreated,
                Author::User(owner),
                serde_json::json!({
                    "computer": computer,
                    "owner": owner,
                    "kind": kind,
                    "workspace": workspace,
                }),
                seq,
            ))
            .unwrap();
    }
    state
        .apply(&event(
            EventKind::ComputerCreated,
            Author::User(owner),
            serde_json::json!({
                "computer": ssh,
                "owner": owner,
                "kind": "ssh",
                "workspace": "/srv",
                "ssh": ssh_settings(false),
            }),
            3,
        ))
        .unwrap();
    state
        .apply(&event(
            EventKind::BotCreated,
            Author::User(owner),
            serde_json::json!({
                "bot": bot,
                "owner": owner,
                "name": "Neha Dev",
                "computer": home,
                "chat": Id::new(),
            }),
            4,
        ))
        .unwrap();

    // Historical / pairing v1 ComputerGrantAdded keeps v1 semantics (no automatic
    // first-use consent), preserving replay/hydration parity and pairing AskFirst.
    state
        .apply(&event(
            EventKind::ComputerGrantAdded,
            Author::User(owner),
            serde_json::json!({"computer": local, "bot": bot}),
            5,
        ))
        .unwrap();
    assert!(!state.first_use_allowed(bot, owner, local));

    // Revoke v1 and re-grant via explicit v2 owner grant: settles first-use consent.
    let mut revoke_v2 = event(
        EventKind::ComputerGrantRemoved,
        Author::User(owner),
        serde_json::json!({"computer": local, "bot": bot}),
        6,
    );
    revoke_v2.version = 2;
    state.apply(&revoke_v2).unwrap();

    let mut grant_v2 = event(
        EventKind::ComputerGrantAdded,
        Author::User(owner),
        serde_json::json!({"computer": local, "bot": bot}),
        7,
    );
    grant_v2.version = 2;
    state.apply(&grant_v2).unwrap();
    assert!(state.first_use_allowed(bot, owner, local));

    // Granting an SSH Computer at v2 never sets Local first-use consent.
    let mut ssh_grant_v2 = event(
        EventKind::ComputerGrantAdded,
        Author::User(owner),
        serde_json::json!({"computer": ssh, "bot": bot}),
        8,
    );
    ssh_grant_v2.version = 2;
    state.apply(&ssh_grant_v2).unwrap();
    assert!(!state.first_use_allowed(bot, owner, ssh));

    // Explicitly resetting the Local Computer to AskFirst still clears first-use consent.
    state
        .apply(&event(
            EventKind::LocalExecutionPolicySet,
            Author::User(owner),
            serde_json::json!({"computer": local, "policy": "ask_first"}),
            9,
        ))
        .unwrap();
    assert!(!state.first_use_allowed(bot, owner, local));

    // Re-granting after v2 revocation restores consent; v2 revocation clears it.
    let mut revoke2 = event(
        EventKind::ComputerGrantRemoved,
        Author::User(owner),
        serde_json::json!({"computer": local, "bot": bot}),
        10,
    );
    revoke2.version = 2;
    state.apply(&revoke2).unwrap();

    let mut grant2 = event(
        EventKind::ComputerGrantAdded,
        Author::User(owner),
        serde_json::json!({"computer": local, "bot": bot}),
        11,
    );
    grant2.version = 2;
    state.apply(&grant2).unwrap();
    assert!(state.first_use_allowed(bot, owner, local));

    let mut revoke3 = event(
        EventKind::ComputerGrantRemoved,
        Author::User(owner),
        serde_json::json!({"computer": local, "bot": bot}),
        12,
    );
    revoke3.version = 2;
    state.apply(&revoke3).unwrap();
    assert!(!state.first_use_allowed(bot, owner, local));
}

#[test]
fn a_legacy_paused_policy_record_loads_as_ask_every() {
    let owner = Id::new();
    let local = Id::new();
    let mut state = State::default();
    state
        .apply(&event(
            EventKind::ComputerCreated,
            Author::User(owner),
            serde_json::json!({
                "computer": local,
                "owner": owner,
                "kind": "local",
                "workspace": "/tmp/laptop",
            }),
            1,
        ))
        .unwrap();

    // A record written before Paused was removed still carries "disabled".
    state
        .apply(&event(
            EventKind::LocalExecutionPolicySet,
            Author::User(owner),
            serde_json::json!({"computer": local, "policy": "disabled"}),
            2,
        ))
        .unwrap();

    let view = state.computers.get(&local).unwrap();
    assert_eq!(
        view.execution_policy,
        Some(neha::record::LocalExecutionPolicy::AskEvery),
        "the stored view never exposes the retired Paused policy"
    );
    assert_eq!(
        state.effective_local_execution_policy(view),
        neha::record::LocalExecutionPolicy::AskEvery
    );
    assert_eq!(
        serde_json::to_value(view.execution_policy).unwrap(),
        serde_json::json!("ask_every")
    );
}

#[test]
fn a_local_computer_workspace_replays_without_changing_sharing() {
    let owner = Id::new();
    let local = Id::new();
    let hosted = Id::new();
    let mut state = State::default();
    state
        .apply(&event(
            EventKind::ComputerCreated,
            Author::User(owner),
            serde_json::json!({
                "computer": local,
                "owner": owner,
                "kind": "local",
                "workspace": "/tmp/laptop",
                "sharing": "shared",
            }),
            1,
        ))
        .unwrap();
    state
        .apply(&event(
            EventKind::ComputerCreated,
            Author::User(owner),
            serde_json::json!({
                "computer": hosted,
                "owner": owner,
                "kind": "hosted",
                "workspace": "workspaces/hosted",
                "sharing": "shared",
            }),
            2,
        ))
        .unwrap();

    state
        .apply(&event(
            EventKind::ComputerUpdated,
            Author::User(owner),
            serde_json::json!({
                "computer": local,
                "sharing": "shared",
                "workspace": "/home/ada/project",
            }),
            3,
        ))
        .unwrap();
    {
        let view = &state.computers[&local];
        assert_eq!(view.working_dir, "/home/ada/project");
        assert_eq!(view.sharing, ComputerSharing::Shared);
    }

    // An SSH Computer changes its default remote directory through the same
    // field.
    let ssh = Id::new();
    state
        .apply(&event(
            EventKind::ComputerCreated,
            Author::User(owner),
            serde_json::json!({
                "computer": ssh,
                "owner": owner,
                "kind": "ssh",
                "workspace": "/srv/build",
                "sharing": "shared",
                "ssh": ssh_settings(false),
            }),
            4,
        ))
        .unwrap();
    state
        .apply(&event(
            EventKind::ComputerUpdated,
            Author::User(owner),
            serde_json::json!({
                "computer": ssh,
                "sharing": "shared",
                "workspace": "/srv/other",
            }),
            5,
        ))
        .unwrap();
    assert_eq!(state.computers[&ssh].working_dir, "/srv/other");

    // Historical records carried `default_working_dir` and its clear flag at
    // version 1; both replay cleanly and are ignored now.
    let mut legacy = event(
        EventKind::ComputerUpdated,
        Author::User(owner),
        serde_json::json!({
            "computer": local,
            "sharing": "shared",
            "default_working_dir": "/home/ada/legacy",
        }),
        6,
    );
    legacy.version = 1;
    state.apply(&legacy).unwrap();
    state
        .apply(&event(
            EventKind::ComputerUpdated,
            Author::User(owner),
            serde_json::json!({
                "computer": local,
                "sharing": "shared",
                "clear_default_working_dir": true,
            }),
            7,
        ))
        .unwrap();
    assert_eq!(state.computers[&local].working_dir, "/home/ada/project");

    // A Hosted Computer does not apply a workspace update from the record.
    state
        .apply(&event(
            EventKind::ComputerUpdated,
            Author::User(owner),
            serde_json::json!({
                "computer": hosted,
                "sharing": "shared",
                "workspace": "/home/ada/hosted",
            }),
            8,
        ))
        .unwrap();
    assert_eq!(state.computers[&hosted].working_dir, "workspaces/hosted");

    // A Local Computer's sharing is fixed.
    let error = state
        .apply(&event(
            EventKind::ComputerUpdated,
            Author::User(owner),
            serde_json::json!({"computer": local, "sharing": "exclusive"}),
            9,
        ))
        .unwrap_err();
    assert_eq!(error, "a Local Computer's sharing cannot change");
    assert_eq!(state.computers[&local].sharing, ComputerSharing::Shared);
}

#[test]
fn a_screen_size_change_moves_every_screens_generation_on_replay() {
    let owner = Id::new();
    let (computer, other) = (Id::new(), Id::new());
    let (first, second) = (Id::new(), Id::new());
    let other_bot = Id::new();
    let user = Author::User(owner);
    let events = vec![
        event(
            EventKind::ComputerCreated,
            user,
            serde_json::json!({
                "computer": computer,
                "owner": owner,
                "kind": "hosted",
                "workspace": "/tmp/workspace",
                "name": "Resizable",
                "sharing": "shared",
            }),
            1,
        ),
        event(
            EventKind::ComputerCreated,
            user,
            serde_json::json!({
                "computer": other,
                "owner": owner,
                "kind": "hosted",
                "workspace": "/tmp/other",
                "name": "Other",
                "sharing": "shared",
            }),
            2,
        ),
        event(
            EventKind::BotCreated,
            user,
            serde_json::json!({
                "bot": first,
                "owner": owner,
                "name": "First",
                "computer": computer,
                "chat": Id::new(),
            }),
            3,
        ),
        event(
            EventKind::BotCreated,
            user,
            serde_json::json!({
                "bot": second,
                "owner": owner,
                "name": "Second",
                "computer": computer,
                "chat": Id::new(),
            }),
            4,
        ),
        event(
            EventKind::BotCreated,
            user,
            serde_json::json!({
                "bot": other_bot,
                "owner": owner,
                "name": "Other Bot",
                "computer": other,
                "chat": Id::new(),
            }),
            5,
        ),
        geometry_update(owner, computer, 6),
    ];
    let mut state = State::default();
    for recorded in &events {
        state.apply(recorded).unwrap();
    }
    assert_eq!(
        state.computers[&computer].screen_geometry,
        Some(ScreenGeometry::Hd)
    );
    assert_eq!(state.screen_generation(computer, first), 1);
    assert_eq!(state.screen_generation(computer, second), 1);
    assert_eq!(
        state.screen_generation(other, other_bot),
        0,
        "another Computer's screens keep their generation"
    );

    // A record without the field leaves the standard tier in place.
    let mut replayed = State::default();
    for recorded in &events[..5] {
        replayed.apply(recorded).unwrap();
    }
    assert_eq!(replayed.computers[&computer].screen_geometry, None);
    assert_eq!(replayed.screen_generation(computer, first), 0);

    // Replaying the whole record from the start gives the same generation.
    let mut replayed = State::default();
    for recorded in &events {
        replayed.apply(recorded).unwrap();
    }
    assert_eq!(
        replayed.computers[&computer].screen_geometry,
        Some(ScreenGeometry::Hd)
    );
    assert_eq!(replayed.screen_generation(computer, first), 1);
    assert_eq!(replayed.screen_generation(computer, second), 1);
}

#[test]
fn a_screen_size_change_is_refused_for_local_and_ssh_but_not_a_hosted_space_computer() {
    let owner = Id::new();
    let user = Author::User(owner);
    let mut state = State::default();
    let local = Id::new();
    let ssh = Id::new();
    let space = Id::new();
    state
        .apply(&event(
            EventKind::ComputerCreated,
            user,
            serde_json::json!({
                "computer": local,
                "owner": owner,
                "kind": "local",
                "workspace": "/tmp/local",
            }),
            1,
        ))
        .unwrap();
    state
        .apply(&event(
            EventKind::ComputerCreated,
            user,
            serde_json::json!({
                "computer": ssh,
                "owner": owner,
                "kind": "ssh",
                "workspace": "/srv",
                "sharing": "shared",
                "ssh": ssh_settings(false),
            }),
            2,
        ))
        .unwrap();
    state
        .apply(&event(
            EventKind::ComputerCreated,
            user,
            serde_json::json!({
                "computer": space,
                "owner": owner,
                "kind": "hosted",
                "workspace": "/tmp/workspace",
                "name": "Space Computer",
                "sharing": "shared",
                "space": true,
            }),
            3,
        ))
        .unwrap();
    for (computer, seq, expected) in [
        (local, 4, "only a Hosted Computer has a screen resolution"),
        (ssh, 5, "only a Hosted Computer has a screen resolution"),
    ] {
        let error = state
            .apply(&event(
                EventKind::ComputerUpdated,
                user,
                serde_json::json!({
                    "computer": computer,
                    "sharing": "shared",
                    "screen_geometry": "hd",
                }),
                seq,
            ))
            .unwrap_err();
        assert_eq!(error, expected);
    }
    // A worker-backed Space Computer has a screen, so the record accepts its
    // size; the command enforces that runtime capability before appending.
    state.apply(&geometry_update(owner, space, 6)).unwrap();
    assert_eq!(
        state.computers[&space].screen_geometry,
        Some(ScreenGeometry::Hd)
    );
}

/// Records a Local Computer's update policy at the event version that carries it.
fn policy_update(owner: Id, computer: Id, policy: &str, seq: i64) -> Event {
    let mut update = event(
        EventKind::ComputerUpdated,
        Author::User(owner),
        serde_json::json!({
            "computer": computer,
            "sharing": "shared",
            "update_policy": policy,
        }),
        seq,
    );
    update.version = 3;
    update
}

#[test]
fn an_update_policy_is_recorded_only_for_a_local_computer_by_its_owner() {
    let owner = Id::new();
    let user = Author::User(owner);
    let (local, ssh, hosted) = (Id::new(), Id::new(), Id::new());
    let mut state = State::default();
    for (computer, kind, seq) in [(local, "local", 1), (ssh, "ssh", 2), (hosted, "hosted", 3)] {
        let mut data = serde_json::json!({
            "computer": computer,
            "owner": owner,
            "kind": kind,
            "workspace": "/tmp",
            "sharing": "shared",
        });
        if kind == "ssh" {
            data["ssh"] = serde_json::to_value(ssh_settings(false)).unwrap();
        }
        state
            .apply(&event(EventKind::ComputerCreated, user, data, seq))
            .unwrap();
    }
    assert_eq!(
        state.computers[&local].update_policy, None,
        "a record written before the policy existed asks before every update"
    );

    state
        .apply(&policy_update(owner, local, "auto", 4))
        .unwrap();
    assert_eq!(
        state.computers[&local].update_policy,
        Some(neha::record::ComputerUpdatePolicy::Auto)
    );
    state.apply(&policy_update(owner, local, "ask", 5)).unwrap();
    assert_eq!(
        state.computers[&local].update_policy,
        Some(neha::record::ComputerUpdatePolicy::Ask)
    );

    // Only a Local Computer has an update policy, and only its owner sets it.
    for (computer, seq) in [(ssh, 6), (hosted, 7)] {
        let error = state
            .apply(&policy_update(owner, computer, "auto", seq))
            .unwrap_err();
        assert_eq!(error, "only a Local Computer has an update policy");
    }
    let error = state
        .apply(&policy_update(Id::new(), local, "auto", 8))
        .unwrap_err();
    assert_eq!(error, "a Computer update comes from its owner");

    // A version 2 record cannot carry the policy: an older reader would
    // refuse the event instead of silently keeping the machine on its old
    // policy.
    let stale = policy_update(owner, local, "auto", 9);
    assert!(
        EventKind::ComputerUpdated
            .check_version(2, &stale.data)
            .is_err()
    );
    assert!(
        EventKind::ComputerUpdated
            .check_version(3, &stale.data)
            .is_ok()
    );
}

/// Records one application-policy event at a chosen event time.
fn app_event(kind: EventKind, author: Author, data: serde_json::Value, seq: i64, at: i64) -> Event {
    let mut event = event(kind, author, data, seq);
    event.at = Timestamp::from_microseconds(at).unwrap();
    event
}

#[test]
fn an_application_grant_and_foreground_policy_are_recorded_by_the_local_owner() {
    let owner = Id::new();
    let local = Id::new();
    let mut state = State::default();
    state
        .apply(&event(
            EventKind::ComputerCreated,
            Author::User(owner),
            serde_json::json!({
                "computer": local,
                "owner": owner,
                "kind": "local",
                "workspace": "/tmp/laptop",
            }),
            1,
        ))
        .unwrap();
    let view = &state.computers[&local];
    assert!(view.app_grants.is_empty());
    assert_eq!(view.require_foreground_consent, None);
    // A record written before the application policy existed omits both
    // fields on the wire and reads as no grants and asking first.
    let encoded = serde_json::to_value(view).unwrap();
    assert!(encoded.get("app_grants").is_none());
    assert!(encoded.get("require_foreground_consent").is_none());

    let first = Timestamp::from_microseconds(1_700_000_000_000_000).unwrap();
    state
        .apply(&app_event(
            EventKind::ComputerAppGrantSet,
            Author::User(owner),
            serde_json::json!({
                "computer": local,
                "app_id": "com.example.notes",
                "app_name": "Notes",
                "allow_foreground": false,
            }),
            2,
            first.as_microseconds(),
        ))
        .unwrap();
    assert_eq!(
        state.computers[&local].app_grants,
        vec![crate::state::ComputerAppGrantView {
            app_id: "com.example.notes".to_owned(),
            app_name: "Notes".to_owned(),
            allow_foreground: false,
            granted_at: first,
        }]
    );

    // A later set replaces the grant's reach but keeps the time the owner
    // first allowed the application.
    let later = Timestamp::from_microseconds(first.as_microseconds() + 1_000_000).unwrap();
    state
        .apply(&app_event(
            EventKind::ComputerAppGrantSet,
            Author::User(owner),
            serde_json::json!({
                "computer": local,
                "app_id": "com.example.notes",
                "app_name": "Notes 2",
                "allow_foreground": true,
            }),
            3,
            later.as_microseconds(),
        ))
        .unwrap();
    state
        .apply(&app_event(
            EventKind::ComputerAppGrantSet,
            Author::User(owner),
            serde_json::json!({
                "computer": local,
                "app_id": "com.example.mail",
                "app_name": "Mail",
                "allow_foreground": false,
            }),
            4,
            later.as_microseconds(),
        ))
        .unwrap();
    let grants = &state.computers[&local].app_grants;
    assert_eq!(grants.len(), 2);
    assert_eq!(grants[0].app_name, "Notes 2");
    assert!(grants[0].allow_foreground);
    assert_eq!(grants[0].granted_at, first);
    assert_eq!(grants[1].app_id, "com.example.mail");

    // The foreground policy records the owner's explicit choice.
    state
        .apply(&event(
            EventKind::ComputerAppForegroundPolicySet,
            Author::User(owner),
            serde_json::json!({"computer": local, "require_foreground_consent": false}),
            5,
        ))
        .unwrap();
    assert_eq!(
        state.computers[&local].require_foreground_consent,
        Some(false)
    );
    let encoded = serde_json::to_value(&state.computers[&local]).unwrap();
    assert_eq!(
        encoded["require_foreground_consent"],
        serde_json::json!(false)
    );
    assert_eq!(
        encoded["app_grants"][0]["app_id"],
        serde_json::json!("com.example.notes")
    );

    // Revoking one application removes it; revoking it again changes nothing.
    state
        .apply(&event(
            EventKind::ComputerAppGrantRevoked,
            Author::User(owner),
            serde_json::json!({"computer": local, "app_id": "com.example.notes"}),
            6,
        ))
        .unwrap();
    assert_eq!(
        state.computers[&local]
            .app_grants
            .iter()
            .map(|grant| grant.app_id.as_str())
            .collect::<Vec<_>>(),
        vec!["com.example.mail"]
    );
    state
        .apply(&event(
            EventKind::ComputerAppGrantRevoked,
            Author::User(owner),
            serde_json::json!({"computer": local, "app_id": "com.example.notes"}),
            7,
        ))
        .unwrap();
    assert_eq!(state.computers[&local].app_grants.len(), 1);
}

#[test]
fn application_policy_events_come_from_the_local_owner_only() {
    let owner = Id::new();
    let other = Id::new();
    let local = Id::new();
    let hosted = Id::new();
    let mut state = State::default();
    for (computer, kind, seq) in [(local, "local", 1), (hosted, "hosted", 2)] {
        state
            .apply(&event(
                EventKind::ComputerCreated,
                Author::User(owner),
                serde_json::json!({
                    "computer": computer,
                    "owner": owner,
                    "kind": kind,
                    "workspace": "/tmp/laptop",
                }),
                seq,
            ))
            .unwrap();
    }
    let events = [
        (
            EventKind::ComputerAppGrantSet,
            serde_json::json!({
                "computer": local,
                "app_id": "com.example.notes",
                "app_name": "Notes",
                "allow_foreground": false,
            }),
        ),
        (
            EventKind::ComputerAppGrantRevoked,
            serde_json::json!({"computer": local, "app_id": "com.example.notes"}),
        ),
        (
            EventKind::ComputerAppForegroundPolicySet,
            serde_json::json!({"computer": local, "require_foreground_consent": false}),
        ),
    ];
    let mut seq = 3;
    for (kind, data) in &events {
        let error = state
            .apply(&event(*kind, Author::User(other), data.clone(), seq))
            .unwrap_err();
        assert!(
            error.ends_with("comes from its owner"),
            "unexpected error for {kind:?}: {error}"
        );
        seq += 1;
    }
    assert!(state.computers[&local].app_grants.is_empty());
    assert_eq!(state.computers[&local].require_foreground_consent, None);

    // Only a Local Computer records an application policy.
    for (kind, data) in &events {
        let mut hosted_data = data.clone();
        hosted_data["computer"] = serde_json::json!(hosted);
        let error = state
            .apply(&event(*kind, Author::User(owner), hosted_data, seq))
            .unwrap_err();
        assert!(
            error.contains("Local Computer"),
            "unexpected error for {kind:?}: {error}"
        );
        seq += 1;
    }
    assert!(state.computers[&hosted].app_grants.is_empty());
    assert_eq!(state.computers[&hosted].require_foreground_consent, None);

    // A policy event names an existing Computer.
    let error = state
        .apply(&event(
            EventKind::ComputerAppGrantSet,
            Author::User(owner),
            serde_json::json!({
                "computer": Id::new(),
                "app_id": "com.example.notes",
                "app_name": "Notes",
                "allow_foreground": false,
            }),
            seq,
        ))
        .unwrap_err();
    assert_eq!(error, "an application grant names an existing Computer");
}

#[test]
fn deleting_a_computer_forgets_its_run_application_consents() {
    let owner = Id::new();
    let local = Id::new();
    let run = Id::new();
    let mut state = State::default();
    state
        .apply(&event(
            EventKind::ComputerCreated,
            Author::User(owner),
            serde_json::json!({
                "computer": local,
                "owner": owner,
                "kind": "local",
                "workspace": "/tmp/laptop",
            }),
            1,
        ))
        .unwrap();
    state.insert_run_app_access((run, local, "com.example.notes".to_owned()));
    state.insert_run_app_foreground((run, local, "com.example.notes".to_owned()));
    state
        .apply(&event(
            EventKind::ComputerDeleted,
            Author::User(owner),
            serde_json::json!({"computer": local}),
            2,
        ))
        .unwrap();
    assert!(state.run_app_access.is_empty());
    assert!(state.run_app_foreground.is_empty());
}
