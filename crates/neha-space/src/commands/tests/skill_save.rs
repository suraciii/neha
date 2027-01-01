//! Conversation-saved Skill tests: quiet saves, confirmation Cards, events,
//! dismissal, undo, and every refusal that guards them.

use std::time::Duration;

use super::super::*;
use super::test_support::*;

use crate::commands::skill_save as shared;
use crate::error::ApiError;
use crate::identity::Session;
use neha::record::{
    ActionStatus, SKILL_SAVE_CARD_KIND, SkillSaveCardReference, SkillSaveCardState, SkillSaveReason,
};
use neha::role::Role;
use neha::surface::{
    CommandCall, SkillDraftConfirm, SkillDraftDismiss, SkillDraftShow, SkillSaveUndo,
};
use neha_computer::{ActionResult, ActionStatus as ComputerStatus, ToolOutput};
use neha_loop::Recorder as _;
use neha_loop::tools::{SkillSaveCall, SkillSaveScript};
use neha_record::state::ActionView;

/// How long an assertion waits for the Skill library lock to be observed free.
///
/// A lock that must already be released gets generous headroom so a loaded CI
/// runner cannot fail a correct implementation; a lock that must still be held
/// keeps a short window.
const LOCK_RELEASED_WAIT: Duration = Duration::from_secs(1);

/// The short window used to prove the Skill library lock is still held.
const LOCK_BLOCKED_WAIT: Duration = Duration::from_millis(50);

fn session() -> Session {
    Session {
        id: Id::new(),
        kind: "web".to_owned(),
        name: String::new(),
        created_at: 0,
        last_seen: 0,
        credential_source: None,
        channel_kind: None,
    }
}

struct Fixture {
    space: TestSpace,
    owner: Account,
    bot: Id,
    chat: Id,
    run: Id,
    primary: Id,
    primary_chat: Id,
    primary_run: Id,
}

async fn open_fixture(admin: bool) -> Fixture {
    let space = TestSpace::open().await;
    let owner_id = Id::new();
    let computer = Id::new();
    let primary = Id::new();
    let primary_chat = Id::new();
    let primary_run = Id::new();
    let primary_message = Id::new();
    let primary_command = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let run = Id::new();
    let message = Id::new();
    let command = Id::new();
    space
        .record(
            Id::new(),
            "skill-save-fixture",
            vec![
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(owner_id),
                    json!({"display_name": "Ada", "is_admin": admin}),
                ),
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(owner_id),
                    json!({
                        "computer": computer,
                        "owner": owner_id,
                        "kind": "hosted",
                        "sharing": "shared",
                        "workspace": "/tmp/workspace",
                    }),
                ),
                EventDraft::new(
                    EventKind::BotCreated,
                    Author::User(owner_id),
                    json!({
                        "bot": primary,
                        "owner": owner_id,
                        "name": "Neha",
                        "computer": computer,
                        "chat": primary_chat,
                    }),
                ),
                EventDraft::new(
                    EventKind::ChatCreated,
                    Author::User(owner_id),
                    json!({"chat": primary_chat, "owner": owner_id, "bot": primary}),
                ),
                EventDraft::new(
                    EventKind::BotCreated,
                    Author::User(owner_id),
                    json!({
                        "bot": bot,
                        "owner": owner_id,
                        "name": "Scout",
                        "computer": computer,
                        "chat": chat,
                    }),
                ),
                EventDraft::new(
                    EventKind::ChatCreated,
                    Author::User(owner_id),
                    json!({"chat": chat, "owner": owner_id, "bot": bot}),
                ),
                EventDraft::new(
                    EventKind::UserPrimaryBotSet,
                    Author::User(owner_id),
                    json!({"user": owner_id, "bot": primary}),
                ),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner_id),
                    json!({
                        "message": primary_message,
                        "chat": primary_chat,
                        "text": "save a routine",
                    }),
                ),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(primary),
                    json!({
                        "run": primary_run,
                        "chat": primary_chat,
                        "bot": primary,
                        "command": primary_command,
                        "message": primary_message,
                    }),
                )
                .acting(owner_id),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(primary),
                    json!({
                        "run": primary_run,
                        "chat": primary_chat,
                        "bot": primary,
                        "command": primary_command,
                        "message": primary_message,
                    }),
                )
                .acting(owner_id),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner_id),
                    json!({"message": message, "chat": chat, "text": "save a routine"}),
                ),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({
                        "run": run,
                        "chat": chat,
                        "bot": bot,
                        "command": command,
                        "message": message,
                    }),
                )
                .acting(owner_id),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({
                        "run": run,
                        "chat": chat,
                        "bot": bot,
                        "command": command,
                        "message": message,
                    }),
                )
                .acting(owner_id),
            ],
            json!({}),
        )
        .await;
    Fixture {
        space,
        owner: Account {
            id: owner_id,
            display_name: "Ada".to_owned(),
            is_admin: admin,
            role: if admin { Role::Owner } else { Role::Member },
        },
        bot,
        chat,
        run,
        primary,
        primary_chat,
        primary_run,
    }
}

impl Fixture {
    async fn run_tool(&self, call: SkillSaveCall) -> (ActionResult, Vec<Event>) {
        self.run_tool_with(call, false).await
    }

    async fn run_tool_with(
        &self,
        call: SkillSaveCall,
        instructions_only: bool,
    ) -> (ActionResult, Vec<Event>) {
        let before = self.space.plane.store.last_seq().await.unwrap();
        let mut runtime = vault_runtime(
            &self.space,
            (self.owner.id, self.bot, self.chat, self.run),
            self.space.home.root(),
        );
        runtime.instructions_only = instructions_only;
        let log = run_log_for(&self.space, (self.owner.id, self.bot, self.chat, self.run));
        let action = Id::new();
        let result = runtime.skill_save(&log, action, call).await;
        self.append_staged(&log, action, before, result).await
    }

    async fn run_primary_tool(&self, call: SkillSaveCall) -> (ActionResult, Vec<Event>) {
        let before = self.space.plane.store.last_seq().await.unwrap();
        let runtime = vault_runtime(
            &self.space,
            (
                self.owner.id,
                self.primary,
                self.primary_chat,
                self.primary_run,
            ),
            self.space.home.root(),
        );
        let log = run_log_for(
            &self.space,
            (
                self.owner.id,
                self.primary,
                self.primary_chat,
                self.primary_run,
            ),
        );
        let action = Id::new();
        let result = runtime.skill_save(&log, action, call).await;
        self.append_staged(&log, action, before, result).await
    }

    /// Plays the recorder's half of one `skill_save`: takes the staged Card
    /// and the library lock it retained, appends the staged drafts under that
    /// lock, and returns the events the record committed.
    async fn append_staged(
        &self,
        log: &neha_bot::run::RunLog<'_>,
        action: Id,
        before: neha::seq::Seq,
        result: ActionResult,
    ) -> (ActionResult, Vec<Event>) {
        let drafts = log
            .cards
            .lock()
            .unwrap()
            .remove(&action)
            .unwrap_or_default();
        let locks = log.take_card_locks(action);
        if drafts.is_empty() {
            assert!(
                locks.is_empty(),
                "a refused save leaves no library lock staged"
            );
            return (result, Vec::new());
        }
        assert_eq!(
            locks.len(),
            1,
            "a saved Card holds the library lock until the action append"
        );
        log.append(drafts)
            .await
            .expect("the staged Skill events append with the action");
        drop(locks);
        let after = self.space.plane.store.last_seq().await.unwrap();
        let events = if after == before {
            Vec::new()
        } else {
            self.space
                .plane
                .store
                .reader()
                .events_from(before, 100)
                .await
                .unwrap()
                .events
        };
        (result, events)
    }

    async fn command(
        &self,
        caller: &Account,
        command_id: Id,
        command: CommandCall,
    ) -> Result<Outcome, ApiError> {
        execute(
            &self.space.context(),
            caller,
            &session(),
            command_id,
            command,
        )
        .await
    }

    async fn apply(&self, events: Vec<EventDraft>) {
        self.space
            .record(Id::new(), "apply-skill-save", events, json!({}))
            .await;
    }

    async fn latest_card(&self, draft: &str) -> Option<SkillSaveCardReference> {
        shared::latest_card_by_draft(&self.space.plane.store, self.chat, draft)
            .await
            .unwrap()
    }

    async fn join_member(&self, name: &str) -> Account {
        let id = Id::new();
        self.space
            .record(
                Id::new(),
                "join-member",
                vec![EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(id),
                    json!({"display_name": name, "is_admin": false}),
                )],
                json!({}),
            )
            .await;
        Account {
            id,
            display_name: name.to_owned(),
            is_admin: false,
            role: Role::Member,
        }
    }

    async fn push_action(&self, tool: &str, arguments: Value) {
        let mut state = self.space.plane.state.write().unwrap();
        state
            .runs
            .get_mut(&self.run)
            .unwrap()
            .actions
            .push(ActionView {
                id: Id::new(),
                step: 1,
                tool: tool.to_owned(),
                arguments,
                server: None,
                computer: Some(Id::new()),
                skill: None,
                script: None,
                script_sha256: None,
                finished: true,
                status: ActionStatus::Succeeded,
                output: "untrusted text".to_owned(),
                shell: None,
                truncated: false,
                omitted_bytes: 0,
                error: None,
                image: None,
                refused_reason: None,
                refused_computer: None,
            });
    }

    #[allow(clippy::too_many_arguments)]
    async fn seed_skill(
        &self,
        library: SkillLibrary,
        bot: Option<Id>,
        plugin: Option<Id>,
        name: &str,
        description: &str,
        body: &str,
        scripts: &[(&str, &str)],
    ) -> Id {
        let mut script_json = Vec::new();
        for (file, content) in scripts {
            let sha256 = self
                .space
                .plane
                .blobs
                .put_slice(content.as_bytes())
                .await
                .unwrap();
            script_json.push(json!({"name": file, "sha256": sha256}));
        }
        let skill = Id::new();
        let mut data = json!({
            "skill": skill,
            "library": library,
            "name": name,
            "description": description,
            "body": body,
            "scripts": script_json,
        });
        if let Some(bot) = bot {
            data["bot"] = json!(bot);
        }
        if let Some(plugin) = plugin {
            data["plugin"] = json!(plugin);
        }
        self.space
            .record(
                Id::new(),
                "seed-skill",
                vec![EventDraft::new(
                    EventKind::SkillAdded,
                    Author::User(self.owner.id),
                    data,
                )],
                json!({}),
            )
            .await;
        skill
    }

    async fn enable(&self, bot: Id, skill: Id) {
        self.space
            .record(
                Id::new(),
                "enable-skill",
                vec![EventDraft::new(
                    EventKind::BotSkillEnabled,
                    Author::User(self.owner.id),
                    json!({"bot": bot, "skill": skill}),
                )],
                json!({}),
            )
            .await;
    }
}

fn call(
    name: &str,
    title: &str,
    description: &str,
    body: &str,
    scope: SkillLibrary,
    scripts: &[(&str, &str)],
) -> SkillSaveCall {
    SkillSaveCall {
        name: name.to_owned(),
        title: title.to_owned(),
        description: description.to_owned(),
        body: body.to_owned(),
        summary_steps: None,
        scope,
        scripts: scripts
            .iter()
            .map(|(name, content)| SkillSaveScript {
                name: (*name).to_owned(),
                content: (*content).to_owned(),
            })
            .collect(),
    }
}

/// The body every save test uses: its first five lines become the Card's
/// summary, and the last line stays out of the Card.
fn long_body() -> String {
    "1. Open the folder.\n2. Sort the photos.\n3. Save the list.\n4. Copy the list.\n5. Share the list.\n\nBODY-ONLY-MARKER\n".to_owned()
}

fn succeeded(result: ActionResult) -> Value {
    assert_eq!(
        result.status,
        ComputerStatus::Succeeded,
        "the call failed: {:?}",
        result.error
    );
    serde_json::from_str(&result.output.text).expect("skill_save answers JSON")
}

fn failed(result: ActionResult) -> String {
    assert_eq!(result.status, ComputerStatus::Failed);
    result.error.unwrap_or_default()
}

/// The `skill_save` Cards the MessageAdded events carry.
fn card_references(events: &[Event]) -> Vec<SkillSaveCardReference> {
    events
        .iter()
        .filter(|event| event.kind == EventKind::MessageAdded)
        .filter_map(|event| {
            let input = event.data.get("card")?.get("input")?;
            SkillSaveCardReference::from_json_value(input).ok()
        })
        .collect()
}

fn card_input(event: &Event) -> &Value {
    event
        .data
        .get("card")
        .and_then(|card| card.get("input"))
        .expect("the Message carries a Card input")
}

#[tokio::test]
async fn quiet_save_creates_and_enables_and_undo_removes_it() {
    let fixture = open_fixture(true).await;
    let body = long_body();
    let (result, events) = fixture
        .run_tool(call(
            "sort-photos",
            "Sort photos",
            "Sorts a folder of photos into dated folders.",
            &body,
            SkillLibrary::Bot,
            &[],
        ))
        .await;
    let output = succeeded(result);
    assert_eq!(output["saved"], json!(true));
    assert_eq!(output["updated"], json!(false));
    assert_eq!(output["scope"], json!("bot"));
    assert_eq!(output["title"], json!("Sort photos"));
    let skill: Id = serde_json::from_value(output["skill"].clone()).unwrap();

    // One append holds the Skill, its enablement, and the quiet Card.
    let kinds: Vec<EventKind> = events.iter().map(|draft| draft.kind).collect();
    assert_eq!(
        kinds,
        [
            EventKind::SkillAdded,
            EventKind::BotSkillEnabled,
            EventKind::MessageAdded
        ]
    );
    assert_eq!(events[0].author, Author::User(fixture.owner.id));
    assert!(
        events[0].acting.is_none(),
        "a Skill event is the User's, never a Bot's acting write"
    );
    assert_eq!(events[0].data["name"], json!("sort-photos"));
    assert_eq!(events[0].data["library"], json!("bot"));
    assert_eq!(events[0].data["bot"], json!(fixture.bot));

    // The Card carries the bounded summary and names no body or script text.
    let saved = card_references(&events).remove(0);
    assert_eq!(saved.state, SkillSaveCardState::Saved);
    assert_eq!(saved.skill, Some(skill));
    assert_eq!(saved.draft.len(), 64);
    assert_eq!(saved.snapshot.as_ref().map(String::len), Some(64));
    assert!(!saved.updated);
    assert_eq!(saved.script_names, Vec::<String>::new());
    assert_eq!(
        saved.summary_steps,
        [
            "Open the folder.",
            "Sort the photos.",
            "Save the list.",
            "Copy the list.",
            "Share the list."
        ]
    );
    let card_json = card_input(&events[2]).to_string();
    assert!(
        !card_json.contains("BODY-ONLY-MARKER"),
        "a Card never carries the Skill body: {card_json}"
    );
    let card = events[2].data["card"].clone();
    assert_eq!(card["kind"], json!(SKILL_SAVE_CARD_KIND));
    assert_eq!(events[2].data["run"], json!(fixture.run));

    {
        let state = fixture.space.plane.state.read().unwrap();
        let view = state.skill(skill).expect("the Skill was recorded");
        assert_eq!(
            view.description,
            "Sorts a folder of photos into dated folders."
        );
        assert_eq!(view.body, body);
        assert!(state.bots[&fixture.bot].skills.contains(&skill));
    }

    // Undo removes the created Skill and its enablement and appends the
    // Undone Card in the same command.
    let snapshot = saved.snapshot.clone().unwrap();
    let undo_id = Id::new();
    let undo = fixture
        .command(
            &fixture.owner,
            undo_id,
            CommandCall::SkillSaveUndo(SkillSaveUndo {
                snapshot: snapshot.clone(),
            }),
        )
        .await
        .expect("undo answers");
    assert_eq!(undo.result["skill"], json!(skill));
    assert_eq!(undo.result["name"], json!("sort-photos"));
    assert_eq!(undo.result["removed"], json!(true));
    let kinds: Vec<EventKind> = undo.events.iter().map(|event| event.kind).collect();
    assert_eq!(kinds, [EventKind::SkillRemoved, EventKind::MessageAdded]);
    {
        let state = fixture.space.plane.state.read().unwrap();
        assert!(state.skill(skill).is_none());
        assert!(!state.bots[&fixture.bot].skills.contains(&skill));
    }
    let undone = fixture.latest_card(&saved.draft).await.unwrap();
    assert_eq!(undone.state, SkillSaveCardState::Undone);
    assert_eq!(undone.skill, Some(skill));
    assert_eq!(undone.snapshot, None);
    assert_eq!(undone.title, "Sort photos");
    assert_eq!(undone.summary_steps, saved.summary_steps);

    // The same command replays its recorded answer and appends nothing.
    let cursor = fixture.space.plane.store.last_seq().await.unwrap();
    let replay = fixture
        .command(
            &fixture.owner,
            undo_id,
            CommandCall::SkillSaveUndo(SkillSaveUndo { snapshot }),
        )
        .await
        .unwrap();
    assert_eq!(replay.result, undo.result);
    assert!(replay.events.is_empty());
    assert_eq!(fixture.space.plane.store.last_seq().await.unwrap(), cursor);

    // A second undo with a new command id finds the Skill gone.
    let again = refused(
        fixture
            .command(
                &fixture.owner,
                Id::new(),
                CommandCall::SkillSaveUndo(SkillSaveUndo {
                    snapshot: saved.snapshot.unwrap(),
                }),
            )
            .await,
    );
    assert_eq!(again.code(), ErrorCode::Conflict);
}

#[tokio::test]
async fn quiet_update_keeps_enablement_and_undo_restores_the_previous_document() {
    let fixture = open_fixture(true).await;
    let (result, _) = fixture
        .run_tool(call(
            "sort-photos",
            "Sort photos",
            "First purpose.",
            "first body",
            SkillLibrary::Bot,
            &[],
        ))
        .await;
    let output = succeeded(result);
    assert_eq!(output["updated"], json!(false));

    let (result, events) = fixture
        .run_tool(call(
            "sort-photos",
            "Sort photos",
            "Second purpose.",
            "second body",
            SkillLibrary::Bot,
            &[],
        ))
        .await;
    let output = succeeded(result);
    assert_eq!(output["saved"], json!(true));
    assert_eq!(output["updated"], json!(true));
    // An update keeps the recorded enablement instead of re-enabling.
    let kinds: Vec<EventKind> = events.iter().map(|draft| draft.kind).collect();
    assert_eq!(kinds, [EventKind::SkillUpdated, EventKind::MessageAdded]);
    let saved = card_references(&events).remove(0);
    assert_eq!(saved.state, SkillSaveCardState::Saved);
    assert!(saved.updated);
    let snapshot = saved.snapshot.clone().unwrap();
    let skill = saved.skill.unwrap();
    {
        let state = fixture.space.plane.state.read().unwrap();
        let view = state.skill(skill).unwrap();
        assert_eq!(view.description, "Second purpose.");
        assert_eq!(view.body, "second body");
        assert!(state.bots[&fixture.bot].skills.contains(&skill));
    }

    // The snapshot carries both the saved and the previous contents.
    let stored = shared::read_snapshot(&fixture.space.plane.blobs, &snapshot)
        .await
        .unwrap();
    assert!(!stored.created);
    assert_eq!(stored.saved.description, "Second purpose.");
    assert_eq!(stored.saved.body, "second body");
    let previous = stored
        .previous
        .as_ref()
        .expect("the update keeps the old version");
    assert_eq!(previous.description, "First purpose.");
    assert_eq!(previous.body, "first body");

    let undo = fixture
        .command(
            &fixture.owner,
            Id::new(),
            CommandCall::SkillSaveUndo(SkillSaveUndo { snapshot }),
        )
        .await
        .expect("undo answered");
    assert_eq!(undo.result["removed"], json!(false));
    let kinds: Vec<EventKind> = undo.events.iter().map(|event| event.kind).collect();
    assert_eq!(kinds, [EventKind::SkillUpdated, EventKind::MessageAdded]);
    {
        let state = fixture.space.plane.state.read().unwrap();
        let view = state.skill(skill).unwrap();
        assert_eq!(view.description, "First purpose.");
        assert_eq!(view.body, "first body");
        assert!(state.bots[&fixture.bot].skills.contains(&skill));
    }
}

#[tokio::test]
async fn scripts_ask_for_confirmation_and_confirm_saves_and_enables() {
    let fixture = open_fixture(true).await;
    let body = long_body();
    let (result, events) = fixture
        .run_tool(call(
            "run-check",
            "Run check",
            "Checks the folder with a script.",
            &body,
            SkillLibrary::Bot,
            &[("check.sh", "PRINT-SCRIPT-MARKER")],
        ))
        .await;
    let output = succeeded(result);
    assert_eq!(output["awaiting_approval"], json!(true));
    assert_eq!(output["title"], json!("Run check"));
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].kind, EventKind::MessageAdded);
    let pending = card_references(&events).remove(0);
    assert_eq!(pending.state, SkillSaveCardState::Pending);
    assert_eq!(pending.draft, output["draft"].as_str().unwrap());
    assert_eq!(pending.script_names, vec!["check.sh".to_owned()]);
    assert_eq!(pending.reasons, vec![SkillSaveReason::Scripts]);
    assert!(!pending.updated);
    assert_eq!(pending.skill, None);
    let card_json = card_input(&events[0]).to_string();
    assert!(!card_json.contains("BODY-ONLY-MARKER"), "{card_json}");
    assert!(!card_json.contains("PRINT-SCRIPT-MARKER"), "{card_json}");
    assert_eq!(events[0].data["run"], json!(fixture.run));
    // Nothing is saved and no Skill exists before the owner confirms.
    {
        let state = fixture.space.plane.state.read().unwrap();
        assert!(state.skills.iter().all(|skill| skill.name != "run-check"));
    }

    let draft = pending.draft.clone();
    let before = fixture
        .command(
            &fixture.owner,
            Id::new(),
            CommandCall::SkillDraftShow(SkillDraftShow {
                draft: draft.clone(),
            }),
        )
        .await
        .expect("show answers before the save");
    assert_eq!(before.result["updated"], json!(false));
    let confirm_id = Id::new();
    let confirmed = fixture
        .command(
            &fixture.owner,
            confirm_id,
            CommandCall::SkillDraftConfirm(SkillDraftConfirm {
                draft: draft.clone(),
                title: None,
                description: None,
            }),
        )
        .await
        .expect("confirm answers");
    assert_eq!(confirmed.result["updated"], json!(false));
    assert_eq!(confirmed.result["title"], json!("Run check"));
    assert_eq!(confirmed.result["library"], json!("bot"));
    let skill: Id = serde_json::from_value(confirmed.result["skill"].clone()).unwrap();
    let kinds: Vec<EventKind> = confirmed.events.iter().map(|event| event.kind).collect();
    assert_eq!(
        kinds,
        [
            EventKind::SkillAdded,
            EventKind::BotSkillEnabled,
            EventKind::MessageAdded
        ]
    );
    let saved = fixture.latest_card(&draft).await.unwrap();
    assert_eq!(saved.state, SkillSaveCardState::Saved);
    assert_eq!(saved.draft, draft, "the saved Card keeps the draft digest");
    assert_eq!(saved.skill, Some(skill));
    assert!(!saved.updated);
    assert_eq!(saved.reasons, vec![SkillSaveReason::Scripts]);
    assert!(saved.snapshot.is_some());
    {
        let state = fixture.space.plane.state.read().unwrap();
        let view = state.skill(skill).unwrap();
        assert_eq!(view.description, "Checks the folder with a script.");
        assert_eq!(view.body, body);
        assert_eq!(view.scripts.len(), 1);
        assert_eq!(view.scripts[0].name, "check.sh");
        assert_eq!(
            view.scripts[0].sha256,
            neha::blob::digest(b"PRINT-SCRIPT-MARKER")
        );
        assert!(state.bots[&fixture.bot].skills.contains(&skill));
    }

    // The draft can still be viewed in full, including the script source, and
    // carries the current `updated` flag for the target.
    let shown = fixture
        .command(
            &fixture.owner,
            Id::new(),
            CommandCall::SkillDraftShow(SkillDraftShow {
                draft: draft.clone(),
            }),
        )
        .await
        .expect("show answers");
    assert_eq!(shown.result["draft"], json!(draft));
    assert_eq!(shown.result["body"], json!(body));
    assert_eq!(shown.result["summary_steps"].as_array().unwrap().len(), 5);
    assert_eq!(shown.result["scripts"][0]["name"], json!("check.sh"));
    assert_eq!(
        shown.result["scripts"][0]["content"],
        json!("PRINT-SCRIPT-MARKER")
    );
    assert_eq!(shown.result["reasons"], json!(["scripts"]));
    assert_eq!(
        shown.result["updated"],
        json!(true),
        "the Skill exists now, so a save would update it"
    );

    // A replay writes nothing; a fresh confirmation finds the draft settled.
    let cursor = fixture.space.plane.store.last_seq().await.unwrap();
    let replay = fixture
        .command(
            &fixture.owner,
            confirm_id,
            CommandCall::SkillDraftConfirm(SkillDraftConfirm {
                draft: draft.clone(),
                title: None,
                description: None,
            }),
        )
        .await
        .unwrap();
    assert_eq!(replay.result, confirmed.result);
    assert!(replay.events.is_empty());
    assert_eq!(fixture.space.plane.store.last_seq().await.unwrap(), cursor);
    let conflict = refused(
        fixture
            .command(
                &fixture.owner,
                Id::new(),
                CommandCall::SkillDraftConfirm(SkillDraftConfirm {
                    draft: draft.clone(),
                    title: None,
                    description: None,
                }),
            )
            .await,
    );
    assert_eq!(conflict.code(), ErrorCode::Conflict);

    // A later quiet save of the same name updates the Skill, keeps it enabled,
    // and remembers the script version so undo can restore it.
    let (result, events) = fixture
        .run_tool(call(
            "run-check",
            "Run check",
            "Checks without a script now.",
            "plain second body",
            SkillLibrary::Bot,
            &[],
        ))
        .await;
    let output = succeeded(result);
    assert_eq!(output["updated"], json!(true));
    assert_eq!(
        events.iter().map(|draft| draft.kind).collect::<Vec<_>>(),
        [EventKind::SkillUpdated, EventKind::MessageAdded]
    );
    let updated_card = card_references(&events).remove(0);
    let update_draft = updated_card.draft.clone();
    let update_snapshot = updated_card.snapshot.clone().unwrap();
    {
        let state = fixture.space.plane.state.read().unwrap();
        let view = state.skill(skill).unwrap();
        assert_eq!(view.description, "Checks without a script now.");
        assert!(view.scripts.is_empty());
        assert!(state.bots[&fixture.bot].skills.contains(&skill));
    }

    let undo = fixture
        .command(
            &fixture.owner,
            Id::new(),
            CommandCall::SkillSaveUndo(SkillSaveUndo {
                snapshot: update_snapshot,
            }),
        )
        .await
        .expect("undo answers");
    assert_eq!(undo.result["removed"], json!(false));
    let kinds: Vec<EventKind> = undo.events.iter().map(|event| event.kind).collect();
    assert_eq!(kinds, [EventKind::SkillUpdated, EventKind::MessageAdded]);
    let sha256 = {
        let state = fixture.space.plane.state.read().unwrap();
        let view = state.skill(skill).unwrap();
        assert_eq!(view.description, "Checks the folder with a script.");
        assert_eq!(view.scripts.len(), 1);
        assert_eq!(view.scripts[0].name, "check.sh");
        assert!(state.bots[&fixture.bot].skills.contains(&skill));
        view.scripts[0].sha256.clone()
    };
    let script = fixture.space.plane.blobs.get(&sha256).await.unwrap();
    assert_eq!(script.as_slice(), b"PRINT-SCRIPT-MARKER");
    let undone = fixture.latest_card(&update_draft).await.unwrap();
    assert_eq!(undone.state, SkillSaveCardState::Undone);
}

#[tokio::test]
async fn space_scope_needs_admin_and_does_not_enable_the_bot() {
    let fixture = open_fixture(true).await;
    let (result, events) = fixture
        .run_tool(call(
            "weekly-report",
            "Weekly report",
            "Writes the weekly report.",
            "Collect the docs and summarize.",
            SkillLibrary::Space,
            &[],
        ))
        .await;
    let output = succeeded(result);
    assert_eq!(output["awaiting_approval"], json!(true));
    let pending = card_references(&events).remove(0);
    assert_eq!(pending.scope, SkillLibrary::Space);
    assert_eq!(pending.reasons, vec![SkillSaveReason::Space]);

    let draft = pending.draft.clone();
    let confirmed = fixture
        .command(
            &fixture.owner,
            Id::new(),
            CommandCall::SkillDraftConfirm(SkillDraftConfirm {
                draft,
                title: None,
                description: None,
            }),
        )
        .await
        .expect("confirm answers");
    assert_eq!(confirmed.result["library"], json!("space"));
    let skill: Id = serde_json::from_value(confirmed.result["skill"].clone()).unwrap();
    let kinds: Vec<EventKind> = confirmed.events.iter().map(|event| event.kind).collect();
    assert_eq!(kinds, [EventKind::SkillAdded, EventKind::MessageAdded]);
    let state = fixture.space.plane.state.read().unwrap();
    let view = state.skill(skill).unwrap();
    assert_eq!(view.library, SkillLibrary::Space);
    assert_eq!(view.bot, None);
    assert!(!state.bots[&fixture.bot].skills.contains(&skill));
}

#[tokio::test]
async fn a_non_admin_cannot_save_to_the_space_library() {
    let fixture = open_fixture(false).await;
    let before = fixture.space.plane.store.last_seq().await.unwrap();
    let (result, events) = fixture
        .run_tool(call(
            "weekly-report",
            "Weekly report",
            "Writes the weekly report.",
            "Collect the docs.",
            SkillLibrary::Space,
            &[],
        ))
        .await;
    let error = failed(result);
    assert!(error.contains("Admin"), "{error}");
    assert!(events.is_empty(), "a refused save stages no Card");
    assert_eq!(fixture.space.plane.store.last_seq().await.unwrap(), before);
}

#[tokio::test]
async fn untrusted_content_turns_a_quiet_save_into_a_confirmation_card() {
    // An external read taints the Run's external level.
    let fixture = open_fixture(true).await;
    fixture
        .push_action("browser_navigate", json!({"url": "https://example.com"}))
        .await;
    let (result, events) = fixture
        .run_tool(call(
            "read-page",
            "Read page",
            "Reads a page and remembers its steps.",
            "Read the page.",
            SkillLibrary::Bot,
            &[],
        ))
        .await;
    let output = succeeded(result);
    assert_eq!(output["awaiting_approval"], json!(true));
    let pending = card_references(&events).remove(0);
    assert_eq!(pending.state, SkillSaveCardState::Pending);
    assert_eq!(pending.reasons, vec![SkillSaveReason::ExternalContent]);
    let confirmed = fixture
        .command(
            &fixture.owner,
            Id::new(),
            CommandCall::SkillDraftConfirm(SkillDraftConfirm {
                draft: pending.draft,
                title: None,
                description: None,
            }),
        )
        .await
        .expect("confirm answers");
    assert_eq!(confirmed.result["updated"], json!(false));

    // An own-Computer read is untrusted text too and is confirmed, not saved
    // quietly.
    let fixture = open_fixture(true).await;
    fixture
        .push_action("read_file", json!({"path": "notes.txt"}))
        .await;
    let (result, events) = fixture
        .run_tool(call(
            "tidy-notes",
            "Tidy notes",
            "Tidies the notes file.",
            "Tidy the notes.",
            SkillLibrary::Bot,
            &[],
        ))
        .await;
    let output = succeeded(result);
    assert_eq!(output["awaiting_approval"], json!(true));
    let pending = card_references(&events).remove(0);
    assert_eq!(pending.reasons, vec![SkillSaveReason::ExternalContent]);

    // When Hot taint cannot decide, the record is read. A hosted transfer
    // source resolves clean and saves quietly; an unknown source is external.
    let fixture = open_fixture(true).await;
    fixture
        .push_action("transfer_file", json!({"from_path": "a", "to_path": "b"}))
        .await;
    let (result, events) = fixture
        .run_tool(call(
            "hosted-transfer",
            "Hosted transfer",
            "Moves a hosted file.",
            "Move the file.",
            SkillLibrary::Bot,
            &[],
        ))
        .await;
    let output = succeeded(result);
    assert_eq!(output["saved"], json!(true), "{output}");
    assert_eq!(events.len(), 3);

    let fixture = open_fixture(true).await;
    fixture
        .push_action(
            "transfer_file",
            json!({
                "from_path": "a",
                "to_path": "b",
                "from_computer": Id::new().to_string(),
            }),
        )
        .await;
    let (result, events) = fixture
        .run_tool(call(
            "remote-transfer",
            "Remote transfer",
            "Moves a remote file.",
            "Move the remote file.",
            SkillLibrary::Bot,
            &[],
        ))
        .await;
    let output = succeeded(result);
    assert_eq!(output["awaiting_approval"], json!(true));
    let pending = card_references(&events).remove(0);
    assert_eq!(pending.reasons, vec![SkillSaveReason::ExternalContent]);
}

#[tokio::test]
async fn hard_blocked_credentials_are_refused_without_echoing_or_staging() {
    let fixture = open_fixture(true).await;
    let secret = "ghp_0123456789abcdefghijklmnopqrstuvwxyz";
    let before = fixture.space.plane.store.last_seq().await.unwrap();
    let (result, events) = fixture
        .run_tool(call(
            "call-api",
            "Call API",
            "Calls the API.",
            &format!("Call the API with {secret}."),
            SkillLibrary::Bot,
            &[],
        ))
        .await;
    let error = failed(result);
    assert!(
        error.contains("body"),
        "the refusal names the field: {error}"
    );
    assert!(
        !error.contains(secret),
        "the refusal never echoes it: {error}"
    );
    assert!(events.is_empty());
    assert_eq!(fixture.space.plane.store.last_seq().await.unwrap(), before);

    // A script's source is scanned under its own path and never echoed.
    let (result, events) = fixture
        .run_tool(call(
            "call-api",
            "Call API",
            "Calls the API.",
            "Run the script.",
            SkillLibrary::Bot,
            &[(
                "call.sh",
                &format!("curl -H 'Authorization: Bearer {secret}'"),
            )],
        ))
        .await;
    let error = failed(result);
    assert!(
        error.contains("scripts[0].content"),
        "the refusal names the script field by index: {error}"
    );
    assert!(
        !error.contains("call.sh"),
        "the refusal never echoes the script file name: {error}"
    );
    assert!(!error.contains(secret), "{error}");
    assert!(events.is_empty());

    // A title override is scanned at confirmation and leaves the draft pending.
    let (result, _) = fixture
        .run_tool(call(
            "safe-skill",
            "Safe Skill",
            "Does a safe thing.",
            "Do the safe thing.",
            SkillLibrary::Bot,
            &[("safe.sh", "echo safe")],
        ))
        .await;
    let output = succeeded(result);
    let draft = output["draft"].as_str().unwrap().to_owned();
    let error = refused(
        fixture
            .command(
                &fixture.owner,
                Id::new(),
                CommandCall::SkillDraftConfirm(SkillDraftConfirm {
                    draft: draft.clone(),
                    title: Some(format!("Use {secret}")),
                    description: None,
                }),
            )
            .await,
    );
    assert_eq!(error.code(), ErrorCode::InvalidArgument);
    assert!(error.to_string().contains("title"), "{error}");
    assert!(!error.to_string().contains(secret), "{error}");
    assert_eq!(
        fixture.latest_card(&draft).await.unwrap().state,
        SkillSaveCardState::Pending
    );
    assert!(
        fixture
            .space
            .plane
            .state
            .read()
            .unwrap()
            .skills
            .iter()
            .all(|skill| skill.name != "safe-skill")
    );
}

#[tokio::test]
async fn a_secret_shaped_script_name_is_refused_without_echoing_it() {
    let fixture = open_fixture(true).await;
    // A script name is a legal file name and can still look like a credential.
    let secret = "ghp_0123456789abcdefghijklmnopqrstuvwxyz";
    let before = fixture.space.plane.store.last_seq().await.unwrap();
    let (result, events) = fixture
        .run_tool(call(
            "call-api",
            "Call API",
            "Calls the API.",
            "Run the script.",
            SkillLibrary::Bot,
            &[(secret, "echo ok")],
        ))
        .await;
    let error = failed(result);
    assert!(
        error.contains("scripts[0].name"),
        "the refusal names the script name field by index: {error}"
    );
    assert!(
        !error.contains(secret) && !error.contains("ghp_"),
        "the refusal never echoes the script name: {error}"
    );
    assert!(
        !error.contains("scripts[0].content"),
        "the refusal names only the field whose text matched: {error}"
    );
    assert!(events.is_empty());
    assert_eq!(fixture.space.plane.store.last_seq().await.unwrap(), before);
    let state = fixture.space.plane.state.read().unwrap();
    assert!(state.skills.iter().all(|skill| skill.name != "call-api"));
}

#[tokio::test]
async fn instructions_only_refuses_a_skill_with_scripts() {
    let fixture = open_fixture(true).await;
    let (result, events) = fixture
        .run_tool_with(
            call(
                "run-check",
                "Run check",
                "Runs a check.",
                "Run the check.",
                SkillLibrary::Bot,
                &[("check.sh", "echo check")],
            ),
            true,
        )
        .await;
    let error = failed(result);
    assert!(error.contains("instructions only"), "{error}");
    assert!(events.is_empty());
}

#[tokio::test]
async fn a_save_is_staged_with_the_library_lock_until_the_recorder_appends() {
    let fixture = open_fixture(true).await;
    let mut runtime = vault_runtime(
        &fixture.space,
        (fixture.owner.id, fixture.bot, fixture.chat, fixture.run),
        fixture.space.home.root(),
    );
    runtime.instructions_only = false;
    let log = run_log_for(
        &fixture.space,
        (fixture.owner.id, fixture.bot, fixture.chat, fixture.run),
    );
    let locks = fixture.space.plane.locks.as_ref();

    // 1. A script draft is staged in memory under the library lock. Nothing
    //    is recorded yet, and a concurrent confirmation waits for the lock.
    let before = fixture.space.plane.store.last_seq().await.unwrap();
    let pending_action = Id::new();
    let result = runtime
        .skill_save(
            &log,
            pending_action,
            call(
                "run-check",
                "Run check",
                "First version.",
                "First body.",
                SkillLibrary::Bot,
                &[("check.sh", "echo first")],
            ),
        )
        .await;
    let output = succeeded(result);
    let pending_draft = output["draft"].as_str().unwrap().to_owned();
    assert_eq!(
        fixture.space.plane.store.last_seq().await.unwrap(),
        before,
        "the tool stages its events; only the recorder's append commits them"
    );
    assert!(fixture.latest_card(&pending_draft).await.is_none());
    assert!(
        tokio::time::timeout(LOCK_BLOCKED_WAIT, locks.library())
            .await
            .is_err(),
        "the staged Card retains the library lock"
    );
    let blocked = tokio::time::timeout(
        LOCK_BLOCKED_WAIT,
        fixture.command(
            &fixture.owner,
            Id::new(),
            CommandCall::SkillDraftConfirm(SkillDraftConfirm {
                draft: pending_draft.clone(),
                title: None,
                description: None,
            }),
        ),
    )
    .await;
    assert!(
        blocked.is_err(),
        "a confirmation cannot settle the draft while the recorder holds its save"
    );

    // 2. The recorder takes the staged Card and lock and appends them.
    let staged = log
        .cards
        .lock()
        .unwrap()
        .remove(&pending_action)
        .unwrap_or_default();
    let held = log.take_card_locks(pending_action);
    assert_eq!(staged.len(), 1);
    assert_eq!(held.len(), 1);
    log.append(staged)
        .await
        .expect("the staged pending Card appends with the action result");
    drop(held);
    assert_eq!(
        fixture.latest_card(&pending_draft).await.unwrap().state,
        SkillSaveCardState::Pending
    );
    assert!(
        tokio::time::timeout(LOCK_RELEASED_WAIT, locks.library())
            .await
            .is_ok(),
        "dropping the recorder's guard releases the library lock"
    );

    // 3. A quiet save of the same name stages the replaced Card, the new
    //    Skill, its enablement, and the saved Card under one lock; the old
    //    pending Card stays pending in the record until that single append
    //    commits.
    let before_update = fixture.space.plane.store.last_seq().await.unwrap();
    let update_action = Id::new();
    let result = runtime
        .skill_save(
            &log,
            update_action,
            call(
                "run-check",
                "Run check",
                "Second version.",
                "Second body.",
                SkillLibrary::Bot,
                &[],
            ),
        )
        .await;
    let output = succeeded(result);
    assert_eq!(output["saved"], json!(true));
    assert_eq!(output["updated"], json!(false));
    let skill: Id = serde_json::from_value(output["skill"].clone()).unwrap();
    assert_eq!(
        fixture.space.plane.store.last_seq().await.unwrap(),
        before_update,
        "nothing is written before the recorder's append"
    );
    assert_eq!(
        fixture.latest_card(&pending_draft).await.unwrap().state,
        SkillSaveCardState::Pending
    );
    assert!(
        tokio::time::timeout(LOCK_BLOCKED_WAIT, locks.library())
            .await
            .is_err(),
        "the staged save holds the library lock"
    );
    let staged = log
        .cards
        .lock()
        .unwrap()
        .remove(&update_action)
        .unwrap_or_default();
    let kinds: Vec<EventKind> = staged.iter().map(|draft| draft.kind).collect();
    assert_eq!(
        kinds,
        [
            EventKind::MessageAdded,
            EventKind::SkillAdded,
            EventKind::BotSkillEnabled,
            EventKind::MessageAdded
        ]
    );
    let held = log.take_card_locks(update_action);
    assert_eq!(held.len(), 1);
    log.append(staged)
        .await
        .expect("the staged save appends with the action result");
    drop(held);
    let events = fixture
        .space
        .plane
        .store
        .reader()
        .events_from(before_update, 100)
        .await
        .unwrap()
        .events;
    let cards = card_references(&events);
    assert_eq!(cards.len(), 2);
    assert_eq!(cards[0].state, SkillSaveCardState::Replaced);
    assert_eq!(cards[0].draft, pending_draft);
    assert_eq!(cards[1].state, SkillSaveCardState::Saved);
    assert_eq!(
        fixture.latest_card(&pending_draft).await.unwrap().state,
        SkillSaveCardState::Replaced
    );
    assert_eq!(
        fixture.latest_card(&cards[1].draft).await.unwrap().state,
        SkillSaveCardState::Saved
    );
    {
        let state = fixture.space.plane.state.read().unwrap();
        assert_eq!(
            state
                .skills
                .iter()
                .filter(|view| view.name == "run-check")
                .count(),
            1
        );
        assert_eq!(state.skill(skill).unwrap().description, "Second version.");
        assert!(state.bots[&fixture.bot].skills.contains(&skill));
    }

    // A confirmation that lands after the append finds the old draft replaced
    // and the saved draft closed: neither can write a duplicate Skill.
    for draft in [pending_draft, cards[1].draft.clone()] {
        let error = refused(
            fixture
                .command(
                    &fixture.owner,
                    Id::new(),
                    CommandCall::SkillDraftConfirm(SkillDraftConfirm {
                        draft,
                        title: None,
                        description: None,
                    }),
                )
                .await,
        );
        assert_eq!(error.code(), ErrorCode::Conflict);
    }
    let state = fixture.space.plane.state.read().unwrap();
    assert_eq!(
        state
            .skills
            .iter()
            .filter(|view| view.name == "run-check")
            .count(),
        1
    );
    assert_eq!(state.skill(skill).unwrap().description, "Second version.");
}

#[tokio::test]
async fn the_real_recorder_commits_staged_saves_with_action_finished_and_releases_the_lock() {
    let fixture = open_fixture(true).await;
    let model = crate::commands::bot_ports::BareModelClient(
        neha_model_client::ModelClient::new(crate::config::SecurityPolicy::default()).unwrap(),
    );
    let mut recorder = super::test_support::vault_recorder(
        &fixture.space,
        &model,
        (fixture.owner.id, fixture.bot, fixture.chat, fixture.run),
        Vec::new(),
    );
    let locks = fixture.space.plane.locks.as_ref();
    let runtime = vault_runtime(
        &fixture.space,
        (fixture.owner.id, fixture.bot, fixture.chat, fixture.run),
        fixture.space.home.root(),
    );

    // A script draft: the runtime stages the pending Card under the library
    // lock, and only the real recorder's ActionFinished append commits it.
    let before = fixture.space.plane.store.last_seq().await.unwrap();
    let action = Id::new();
    recorder
        .action_started(
            1,
            action,
            "skill_save".to_owned(),
            json!({}),
            &neha_loop::Dispatched::default(),
            &[],
        )
        .await
        .unwrap();
    let result = runtime
        .skill_save(
            &recorder.log,
            action,
            call(
                "run-check",
                "Run check",
                "First version.",
                "First body.",
                SkillLibrary::Bot,
                &[("check.sh", "echo first")],
            ),
        )
        .await;
    let output = succeeded(result);
    let draft = output["draft"].as_str().unwrap().to_owned();
    assert_eq!(
        fixture.space.plane.store.last_seq().await.unwrap(),
        neha::seq::Seq::from_i64(before.as_i64() + 1).unwrap(),
        "only the ActionStarted event is recorded before the recorder appends"
    );
    assert!(fixture.latest_card(&draft).await.is_none());
    assert!(
        tokio::time::timeout(LOCK_BLOCKED_WAIT, locks.library())
            .await
            .is_err(),
        "the staged Card keeps the library lock until the recorder appends"
    );
    recorder
        .action_finished(
            1,
            action,
            "skill_save".to_owned(),
            ComputerStatus::Succeeded,
            ToolOutput::full(output.to_string()),
            None,
            None,
            &[],
        )
        .await
        .unwrap();
    let events = fixture
        .space
        .plane
        .store
        .reader()
        .events_from(before, 100)
        .await
        .unwrap()
        .events;
    assert_eq!(
        events.iter().map(|event| event.kind).collect::<Vec<_>>(),
        [
            EventKind::ActionStarted,
            EventKind::MessageAdded,
            EventKind::ActionFinished
        ],
        "the Card and the action result commit in one append"
    );
    assert_eq!(
        fixture.latest_card(&draft).await.unwrap().state,
        SkillSaveCardState::Pending
    );
    assert!(
        tokio::time::timeout(LOCK_RELEASED_WAIT, locks.library())
            .await
            .is_ok(),
        "the recorder releases the library lock after the append"
    );

    // A quiet save: the Skill events and the saved Card ride in the same
    // ActionFinished append, so a crash before it leaves no partial save.
    let before_quiet = fixture.space.plane.store.last_seq().await.unwrap();
    let quiet_action = Id::new();
    recorder
        .action_started(
            1,
            quiet_action,
            "skill_save".to_owned(),
            json!({}),
            &neha_loop::Dispatched::default(),
            &[],
        )
        .await
        .unwrap();
    let quiet = runtime
        .skill_save(
            &recorder.log,
            quiet_action,
            call(
                "release-notes",
                "Release notes",
                "Draft the release notes.",
                "List the changes and draft the notes.",
                SkillLibrary::Bot,
                &[],
            ),
        )
        .await;
    let quiet_output = succeeded(quiet);
    let quiet_skill: Id = serde_json::from_value(quiet_output["skill"].clone()).unwrap();
    assert_eq!(
        fixture.space.plane.store.last_seq().await.unwrap(),
        neha::seq::Seq::from_i64(before_quiet.as_i64() + 1).unwrap(),
        "the quiet save is staged, not recorded, before the recorder appends"
    );
    {
        let state = fixture.space.plane.state.read().unwrap();
        assert!(
            state.skill(quiet_skill).is_none(),
            "the Skill does not exist before the action append"
        );
    }
    assert!(
        tokio::time::timeout(LOCK_BLOCKED_WAIT, locks.library())
            .await
            .is_err(),
        "the staged quiet save keeps the library lock"
    );
    recorder
        .action_finished(
            1,
            quiet_action,
            "skill_save".to_owned(),
            ComputerStatus::Succeeded,
            ToolOutput::full(quiet_output.to_string()),
            None,
            None,
            &[],
        )
        .await
        .unwrap();
    let quiet_events = fixture
        .space
        .plane
        .store
        .reader()
        .events_from(before_quiet, 100)
        .await
        .unwrap()
        .events;
    assert_eq!(
        quiet_events
            .iter()
            .map(|event| event.kind)
            .collect::<Vec<_>>(),
        [
            EventKind::ActionStarted,
            EventKind::SkillAdded,
            EventKind::BotSkillEnabled,
            EventKind::MessageAdded,
            EventKind::ActionFinished
        ],
        "the Skill, its enablement, the Card and the result commit together"
    );
    {
        let state = fixture.space.plane.state.read().unwrap();
        assert!(state.skill(quiet_skill).is_some());
        assert!(state.bots[&fixture.bot].skills.contains(&quiet_skill));
    }
    assert!(
        tokio::time::timeout(LOCK_RELEASED_WAIT, locks.library())
            .await
            .is_ok(),
        "the quiet append releases the library lock"
    );
}

#[tokio::test]
async fn undo_refuses_to_restore_scripts_when_instructions_only_is_set() {
    let mut fixture = open_fixture(true).await;
    // Create a Skill with a script through the confirmation Card.
    let (result, events) = fixture
        .run_tool(call(
            "run-check",
            "Run check",
            "Runs a check.",
            "Run the check.",
            SkillLibrary::Bot,
            &[("check.sh", "echo check")],
        ))
        .await;
    let output = succeeded(result);
    let create_draft = output["draft"].as_str().unwrap().to_owned();
    assert_eq!(events.len(), 1);
    let confirmed = fixture
        .command(
            &fixture.owner,
            Id::new(),
            CommandCall::SkillDraftConfirm(SkillDraftConfirm {
                draft: create_draft,
                title: None,
                description: None,
            }),
        )
        .await
        .expect("confirm answers");
    let skill: Id = serde_json::from_value(confirmed.result["skill"].clone()).unwrap();

    // A quiet update replaces the script with a plain body.
    let (result, events) = fixture
        .run_tool(call(
            "run-check",
            "Run check",
            "Runs plainly.",
            "Plain body.",
            SkillLibrary::Bot,
            &[],
        ))
        .await;
    let output = succeeded(result);
    assert_eq!(output["updated"], json!(true));
    let updated_card = card_references(&events).remove(0);
    let update_draft = updated_card.draft.clone();
    let snapshot = updated_card.snapshot.clone().unwrap();
    {
        let state = fixture.space.plane.state.read().unwrap();
        let view = state.skill(skill).unwrap();
        assert_eq!(view.description, "Runs plainly.");
        assert!(view.scripts.is_empty());
    }

    // The Space now treats Skills as instructions only: restoring the version
    // that carried a script is refused and appends nothing.
    fixture
        .space
        .update_config(|config| config.skills.instructions_only = true);
    let cursor = fixture.space.plane.store.last_seq().await.unwrap();
    let error = refused(
        fixture
            .command(
                &fixture.owner,
                Id::new(),
                CommandCall::SkillSaveUndo(SkillSaveUndo { snapshot }),
            )
            .await,
    );
    assert_eq!(error.code(), ErrorCode::InvalidArgument);
    assert!(error.to_string().contains("instructions only"), "{error}");
    assert_eq!(
        fixture.space.plane.store.last_seq().await.unwrap(),
        cursor,
        "a refused undo appends no event"
    );
    {
        let state = fixture.space.plane.state.read().unwrap();
        let view = state.skill(skill).unwrap();
        assert_eq!(view.description, "Runs plainly.");
        assert_eq!(view.body, "Plain body.");
        assert!(view.scripts.is_empty());
        assert!(state.bots[&fixture.bot].skills.contains(&skill));
    }
    assert_eq!(
        fixture.latest_card(&update_draft).await.unwrap().state,
        SkillSaveCardState::Saved
    );
}

#[tokio::test]
async fn a_package_skill_and_an_enabled_name_cannot_be_replaced() {
    let fixture = open_fixture(true).await;
    // A package's read-only Skill refuses an update, on the tool path and on
    // the command path alike.
    fixture
        .seed_skill(
            SkillLibrary::Bot,
            Some(fixture.bot),
            Some(Id::new()),
            "packaged",
            "Packaged skill.",
            "Packaged body.",
            &[],
        )
        .await;
    let (result, events) = fixture
        .run_tool(call(
            "packaged",
            "Packaged",
            "Tries to rewrite it.",
            "New body.",
            SkillLibrary::Bot,
            &[],
        ))
        .await;
    let error = failed(result);
    assert!(error.contains("package"), "{error}");
    assert!(events.is_empty());

    // The Bot already enables a Space Skill under this name: a new Bot Skill
    // may not take it.
    let fixture = open_fixture(true).await;
    let shared = fixture
        .seed_skill(
            SkillLibrary::Space,
            None,
            None,
            "shared-name",
            "Shared skill.",
            "Shared body.",
            &[],
        )
        .await;
    fixture.enable(fixture.bot, shared).await;
    let (result, events) = fixture
        .run_tool(call(
            "shared-name",
            "Shared name",
            "A conflicting Bot skill.",
            "New body.",
            SkillLibrary::Bot,
            &[],
        ))
        .await;
    let error = failed(result);
    assert!(error.contains("already has a skill"), "{error}");
    assert!(events.is_empty());
}

#[tokio::test]
async fn a_new_draft_replaces_an_older_pending_one_and_dismiss_is_final() {
    let fixture = open_fixture(true).await;
    let (result, _) = fixture
        .run_tool(call(
            "run-check",
            "Run check",
            "First version.",
            "First body.",
            SkillLibrary::Bot,
            &[("check.sh", "echo first")],
        ))
        .await;
    let first = succeeded(result);
    let first_draft = first["draft"].as_str().unwrap().to_owned();

    let (result, events) = fixture
        .run_tool(call(
            "run-check",
            "Run check",
            "Second version.",
            "Second body.",
            SkillLibrary::Bot,
            &[("check.sh", "echo second")],
        ))
        .await;
    let second = succeeded(result);
    let second_draft = second["draft"].as_str().unwrap().to_owned();
    assert_ne!(first_draft, second_draft);
    let cards = card_references(&events);
    assert_eq!(cards.len(), 2);
    assert_eq!(cards[0].state, SkillSaveCardState::Replaced);
    assert_eq!(cards[0].draft, first_draft);
    assert_eq!(cards[0].skill, None);
    assert!(!cards[0].updated);
    assert_eq!(cards[1].state, SkillSaveCardState::Pending);
    assert_eq!(cards[1].draft, second_draft);

    // The older draft's newest Card is Replaced, so it can no longer confirm.
    let replaced = fixture.latest_card(&first_draft).await.unwrap();
    assert_eq!(replaced.state, SkillSaveCardState::Replaced);
    let error = refused(
        fixture
            .command(
                &fixture.owner,
                Id::new(),
                CommandCall::SkillDraftConfirm(SkillDraftConfirm {
                    draft: first_draft.clone(),
                    title: None,
                    description: None,
                }),
            )
            .await,
    );
    assert_eq!(error.code(), ErrorCode::Conflict);
    assert!(
        fixture
            .space
            .plane
            .state
            .read()
            .unwrap()
            .skills
            .iter()
            .all(|skill| skill.name != "run-check")
    );
    assert_eq!(
        shared::latest_pending_by_name(&fixture.space.plane.store, fixture.chat, "run-check")
            .await
            .unwrap()
            .unwrap()
            .draft,
        second_draft
    );

    // A tag resolves to the newest Card with that draft prefix, in any state.
    let tag_first = &first_draft[..8];
    let tag_second = &second_draft[..8];
    let tagged_first =
        shared::latest_card_by_tag(&fixture.space.plane.store, fixture.chat, tag_first)
            .await
            .unwrap()
            .unwrap();
    assert_eq!(tagged_first.state, SkillSaveCardState::Replaced);
    let tagged_second =
        shared::latest_card_by_tag(&fixture.space.plane.store, fixture.chat, tag_second)
            .await
            .unwrap()
            .unwrap();
    assert_eq!(tagged_second.state, SkillSaveCardState::Pending);
    assert!(
        shared::latest_card_by_tag(&fixture.space.plane.store, fixture.chat, "not-a-tag")
            .await
            .unwrap()
            .is_none()
    );

    // Dismiss closes the newest draft and writes no Skill event.
    let dismiss_id = Id::new();
    let dismissed = fixture
        .command(
            &fixture.owner,
            dismiss_id,
            CommandCall::SkillDraftDismiss(SkillDraftDismiss {
                draft: second_draft.clone(),
            }),
        )
        .await
        .expect("dismiss answers");
    assert_eq!(dismissed.result["draft"], json!(second_draft));
    assert_eq!(dismissed.result["dismissed"], json!(true));
    let kinds: Vec<EventKind> = dismissed.events.iter().map(|event| event.kind).collect();
    assert_eq!(kinds, [EventKind::MessageAdded]);
    let closed = fixture.latest_card(&second_draft).await.unwrap();
    assert_eq!(closed.state, SkillSaveCardState::Dismissed);
    assert!(!closed.updated);
    assert_eq!(closed.reasons, vec![SkillSaveReason::Scripts]);

    // Replaying dismiss is idempotent; a fresh attempt conflicts.
    let replay = fixture
        .command(
            &fixture.owner,
            dismiss_id,
            CommandCall::SkillDraftDismiss(SkillDraftDismiss {
                draft: second_draft.clone(),
            }),
        )
        .await
        .unwrap();
    assert_eq!(replay.result, dismissed.result);
    assert!(replay.events.is_empty());
    let conflict = refused(
        fixture
            .command(
                &fixture.owner,
                Id::new(),
                CommandCall::SkillDraftDismiss(SkillDraftDismiss {
                    draft: second_draft.clone(),
                }),
            )
            .await,
    );
    assert_eq!(conflict.code(), ErrorCode::Conflict);
    let confirm = refused(
        fixture
            .command(
                &fixture.owner,
                Id::new(),
                CommandCall::SkillDraftConfirm(SkillDraftConfirm {
                    draft: second_draft,
                    title: None,
                    description: None,
                }),
            )
            .await,
    );
    assert_eq!(confirm.code(), ErrorCode::Conflict);
}

#[tokio::test]
async fn confirm_applies_trimmed_title_and_description_edits() {
    let fixture = open_fixture(true).await;
    let (result, events) = fixture
        .run_tool(call(
            "sort-photos",
            "Sort photos",
            "Original purpose.",
            long_body().as_str(),
            SkillLibrary::Bot,
            &[("sort.sh", "echo sort")],
        ))
        .await;
    let output = succeeded(result);
    assert_eq!(output["awaiting_approval"], json!(true));
    let pending = card_references(&events).remove(0);

    let confirmed = fixture
        .command(
            &fixture.owner,
            Id::new(),
            CommandCall::SkillDraftConfirm(SkillDraftConfirm {
                draft: pending.draft.clone(),
                title: Some("  Sorted photos  ".to_owned()),
                description: Some("  Edited purpose.  ".to_owned()),
            }),
        )
        .await
        .expect("confirm answers");
    assert_eq!(confirmed.result["title"], json!("Sorted photos"));
    let skill: Id = serde_json::from_value(confirmed.result["skill"].clone()).unwrap();
    let saved = fixture.latest_card(&pending.draft).await.unwrap();
    assert_eq!(saved.state, SkillSaveCardState::Saved);
    assert_eq!(saved.title, "Sorted photos");
    assert_eq!(saved.description, "Edited purpose.");
    assert!(!saved.updated);
    {
        let state = fixture.space.plane.state.read().unwrap();
        let view = state.skill(skill).unwrap();
        assert_eq!(view.description, "Edited purpose.");
    }
    // The draft blob keeps the original words for a later review.
    let shown = fixture
        .command(
            &fixture.owner,
            Id::new(),
            CommandCall::SkillDraftShow(SkillDraftShow {
                draft: pending.draft,
            }),
        )
        .await
        .unwrap();
    assert_eq!(shown.result["title"], json!("Sort photos"));
    assert_eq!(shown.result["description"], json!("Original purpose."));
}

#[tokio::test]
async fn a_draft_is_private_to_its_user_and_space_drafts_need_an_admin() {
    let fixture = open_fixture(true).await;
    let (result, _) = fixture
        .run_tool(call(
            "weekly-report",
            "Weekly report",
            "Writes the weekly report.",
            "Collect the docs.",
            SkillLibrary::Space,
            &[],
        ))
        .await;
    let output = succeeded(result);
    let draft = output["draft"].as_str().unwrap().to_owned();
    let other = fixture.join_member("Eve").await;

    // Another User cannot read, confirm, or dismiss it.
    for command in [
        CommandCall::SkillDraftShow(SkillDraftShow {
            draft: draft.clone(),
        }),
        CommandCall::SkillDraftConfirm(SkillDraftConfirm {
            draft: draft.clone(),
            title: None,
            description: None,
        }),
        CommandCall::SkillDraftDismiss(SkillDraftDismiss {
            draft: draft.clone(),
        }),
    ] {
        let error = refused(fixture.command(&other, Id::new(), command).await);
        assert_eq!(error.code(), ErrorCode::Forbidden, "{error}");
    }
    // The owner reads the whole draft.
    let shown = fixture
        .command(
            &fixture.owner,
            Id::new(),
            CommandCall::SkillDraftShow(SkillDraftShow {
                draft: draft.clone(),
            }),
        )
        .await
        .unwrap();
    assert_eq!(shown.result["title"], json!("Weekly report"));
    assert_eq!(shown.result["body"], json!("Collect the docs."));
    assert_eq!(shown.result["scope"], json!("space"));
    assert_eq!(shown.result["updated"], json!(false));

    // An unknown digest is simply not found.
    let missing = refused(
        fixture
            .command(
                &fixture.owner,
                Id::new(),
                CommandCall::SkillDraftShow(SkillDraftShow {
                    draft: "f".repeat(64),
                }),
            )
            .await,
    );
    assert_eq!(missing.code(), ErrorCode::NotFound);
    let malformed = refused(
        fixture
            .command(
                &fixture.owner,
                Id::new(),
                CommandCall::SkillDraftShow(SkillDraftShow {
                    draft: "not-a-digest".to_owned(),
                }),
            )
            .await,
    );
    assert_eq!(malformed.code(), ErrorCode::NotFound);

    // A stored draft blob that is not JSON is refused as an internal error.
    let garbage = fixture
        .space
        .plane
        .blobs
        .put_slice(b"not a Skill draft")
        .await
        .unwrap();
    let corrupt = refused(
        fixture
            .command(
                &fixture.owner,
                Id::new(),
                CommandCall::SkillDraftShow(SkillDraftShow { draft: garbage }),
            )
            .await,
    );
    assert_eq!(corrupt.code(), ErrorCode::Internal);
}

#[tokio::test]
async fn a_space_draft_created_by_an_admin_needs_admin_both_to_show_and_confirm() {
    // A member who owns a Bot and once held a Space draft (it was staged while
    // they were an Admin) cannot read or confirm it after a demotion.
    let fixture = open_fixture(false).await;
    let draft = shared::SkillSaveDraft {
        version: 1,
        bot: fixture.bot,
        chat: fixture.chat,
        acting: fixture.owner.id,
        run: None,
        scope: SkillLibrary::Space,
        name: "weekly-report".to_owned(),
        title: "Weekly report".to_owned(),
        description: "Writes the weekly report.".to_owned(),
        body: "Collect the docs.".to_owned(),
        summary_steps: vec![
            "Collect the docs.".to_owned(),
            "Summarize.".to_owned(),
            "Send.".to_owned(),
        ],
        scripts: Vec::new(),
        reasons: vec![SkillSaveReason::Space],
    };
    let digest = shared::store_draft(&fixture.space.plane.blobs, &draft)
        .await
        .unwrap();
    let card = shared::pending_card(&draft, &digest, false).unwrap();
    let message =
        shared::card_message_draft(fixture.bot, fixture.owner.id, fixture.chat, None, &card)
            .unwrap();
    fixture.apply(vec![message]).await;

    for command in [
        CommandCall::SkillDraftShow(SkillDraftShow {
            draft: digest.clone(),
        }),
        CommandCall::SkillDraftConfirm(SkillDraftConfirm {
            draft: digest.clone(),
            title: None,
            description: None,
        }),
        CommandCall::SkillDraftDismiss(SkillDraftDismiss {
            draft: digest.clone(),
        }),
    ] {
        let error = refused(fixture.command(&fixture.owner, Id::new(), command).await);
        assert_eq!(error.code(), ErrorCode::Forbidden, "{error}");
    }
    assert!(
        fixture
            .space
            .plane
            .state
            .read()
            .unwrap()
            .skills
            .iter()
            .all(|skill| skill.name != "weekly-report")
    );
}

#[tokio::test]
async fn undo_is_private_and_refuses_a_skill_changed_after_the_save() {
    let fixture = open_fixture(true).await;
    let (result, events) = fixture
        .run_tool(call(
            "sort-photos",
            "Sort photos",
            "Sorts photos.",
            "Sort the photos.",
            SkillLibrary::Bot,
            &[],
        ))
        .await;
    let output = succeeded(result);
    let skill: Id = serde_json::from_value(output["skill"].clone()).unwrap();
    let saved = card_references(&events).remove(0);
    let snapshot = saved.snapshot.clone().unwrap();

    let other = fixture.join_member("Eve").await;
    let refused_other = refused(
        fixture
            .command(
                &other,
                Id::new(),
                CommandCall::SkillSaveUndo(SkillSaveUndo {
                    snapshot: snapshot.clone(),
                }),
            )
            .await,
    );
    assert_eq!(refused_other.code(), ErrorCode::Forbidden);

    // The Skill changes after the save: the snapshot no longer matches.
    fixture
        .space
        .record(
            Id::new(),
            "change-skill",
            vec![EventDraft::new(
                EventKind::SkillUpdated,
                Author::User(fixture.owner.id),
                json!({
                    "skill": skill,
                    "library": "bot",
                    "bot": fixture.bot,
                    "name": "sort-photos",
                    "description": "Changed elsewhere.",
                    "body": "Changed body.",
                    "scripts": [],
                }),
            )],
            json!({}),
        )
        .await;
    let changed = refused(
        fixture
            .command(
                &fixture.owner,
                Id::new(),
                CommandCall::SkillSaveUndo(SkillSaveUndo { snapshot }),
            )
            .await,
    );
    assert_eq!(changed.code(), ErrorCode::Conflict);
    assert_eq!(
        fixture
            .space
            .plane
            .state
            .read()
            .unwrap()
            .skill(skill)
            .unwrap()
            .description,
        "Changed elsewhere."
    );

    // An unknown snapshot is not found.
    let missing = refused(
        fixture
            .command(
                &fixture.owner,
                Id::new(),
                CommandCall::SkillSaveUndo(SkillSaveUndo {
                    snapshot: "e".repeat(64),
                }),
            )
            .await,
    );
    assert_eq!(missing.code(), ErrorCode::NotFound);
}

#[tokio::test]
async fn the_primary_bot_can_save_a_skill_for_itself() {
    let fixture = open_fixture(true).await;
    let (result, _) = fixture
        .run_primary_tool(call(
            "daily-digest",
            "Daily digest",
            "Writes the daily digest.",
            "Collect the items and summarize.",
            SkillLibrary::Bot,
            &[],
        ))
        .await;
    let output = succeeded(result);
    assert_eq!(output["saved"], json!(true));
    let skill: Id = serde_json::from_value(output["skill"].clone()).unwrap();
    let state = fixture.space.plane.state.read().unwrap();
    let view = state.skill(skill).unwrap();
    assert_eq!(view.bot, Some(fixture.primary));
    assert!(state.bots[&fixture.primary].skills.contains(&skill));
}

#[tokio::test]
async fn execution_refuses_every_scene_the_gate_closes() {
    // A Subagent Run, a quiet check, an unattended Run, a Board Task origin,
    // and a Run acting for someone else all fail closed and stage no Card.
    let mutations: [fn(&mut neha_record::state::State, &Fixture); 6] = [
        |state, fixture| {
            state.runs.get_mut(&fixture.run).unwrap().subagent = Some(Id::new());
        },
        |state, fixture| {
            state.runs.get_mut(&fixture.run).unwrap().quiet = true;
        },
        |state, fixture| {
            state.runs.get_mut(&fixture.run).unwrap().origin_attended = false;
        },
        |state, fixture| {
            state.runs.get_mut(&fixture.run).unwrap().origin = neha::record::RunOrigin::BoardTask;
        },
        |state, fixture| {
            state.runs.get_mut(&fixture.run).unwrap().acting = Id::new();
        },
        |state, fixture| {
            state.bots.get_mut(&fixture.bot).unwrap().owner = Id::new();
        },
    ];
    for mutate in mutations {
        let fixture = open_fixture(true).await;
        {
            let mut state = fixture.space.plane.state.write().unwrap();
            mutate(&mut state, &fixture);
        }
        let (result, events) = fixture
            .run_tool(call(
                "sort-photos",
                "Sort photos",
                "Sorts photos.",
                "Sort the photos.",
                SkillLibrary::Bot,
                &[],
            ))
            .await;
        let error = failed(result);
        assert!(error.contains("owner"), "{error}");
        assert!(events.is_empty());
    }
}
