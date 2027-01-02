//! The `skill_save` tool: its gate and the save it performs.
//!
//! `skill_save` runs inside the Space on the acting owner's behalf, only in
//! the Bot's own 1:1 Chat on a human-initiated attended Run. The offer check
//! reads Hot state only; the execution check re-derives every condition so a
//! Run whose origin or Chat changed cannot reach the tool.
//!
//! A pure-instruction Bot Skill in an untainted Run saves quietly and enables
//! itself in the same append as its Card. A Skill with scripts, a Run that
//! read untrusted content, or a Space-wide Skill stages a draft and a pending
//! Card instead; the owner confirms it through `skill_draft_confirm`.

use neha::id::Id;
use neha::record::{EventDraft, RunOrigin, SkillLibrary, SkillSaveReason};
use neha_computer::{ActionResult, ToolOutput};
use neha_loop::tools::SkillSaveCall;
use neha_record::state::StateAccess as _;
use neha_record::state::{State, StateRef};
use serde_json::json;

use crate::commands::skill_save::{
    self, GATE_REFUSAL, SkillSaveDraft, SkillScriptInput, SkillSummaryInput,
};

use super::RedactingRuntime;

/// Why one Run may not use `skill_save`, or `None` when it may.
///
/// The checks are the whole whitelist gate in one place: the Bot owned by the
/// acting User, in that User's own 1:1 Chat with it, on a human-initiated
/// attended Run that is no Subagent and no quiet check. A Primary Bot is
/// allowed. Taint is not part of the gate: a tainted Run reaches the tool and
/// its save is routed to the owner's confirmation Card.
pub(crate) fn skill_save_gate_refusal(
    state: &State,
    bot: Id,
    acting: Id,
    chat: Id,
    run: Option<Id>,
) -> Option<&'static str> {
    let Some(run) = run.and_then(|run| state.runs.get(&run)) else {
        return Some(GATE_REFUSAL);
    };
    if run.bot != bot || run.acting != acting || run.chat != chat {
        return Some(GATE_REFUSAL);
    }
    if run.origin != RunOrigin::User || run.subagent.is_some() || run.quiet || !run.origin_attended
    {
        return Some(GATE_REFUSAL);
    }
    let Some(bot_view) = state.bots.get(&bot) else {
        return Some(GATE_REFUSAL);
    };
    if bot_view.owner != acting {
        return Some(GATE_REFUSAL);
    }
    let Some(chat_view) = state.chats.get(&chat) else {
        return Some(GATE_REFUSAL);
    };
    if chat_view.bot != bot || chat_view.owner != acting || state.is_threaded_container(chat) {
        return Some(GATE_REFUSAL);
    }
    None
}

/// Returns whether `skill_save` may be offered to this Run.
///
/// Offer reads Hot state only and fails closed when it is locked.
pub(crate) fn skill_save_tools_open(
    state: StateRef<'_>,
    bot: Id,
    acting: Id,
    chat: Option<Id>,
    run: Option<Id>,
) -> bool {
    let (Some(chat), Some(run)) = (chat, run) else {
        return false;
    };
    let Ok(state) = state.read() else {
        return false;
    };
    skill_save_gate_refusal(&state, bot, acting, chat, Some(run)).is_none()
}

impl RedactingRuntime<'_> {
    /// Returns whether this Run may reach `skill_save` and whether it read
    /// untrusted content, or the one refusal a blocked call reads.
    ///
    /// The gate is re-checked against the current projection. Hot taint
    /// decides the common case; when Hot cannot (an evicted action or a
    /// transfer whose source needs its approval row), the record is read with
    /// the same fail-closed rule as Run completion. Either taint axis counts
    /// as untrusted content, and a taint that cannot be read fails closed.
    async fn skill_save_access(&self, log: &neha_bot::run::RunLog<'_>) -> Result<bool, String> {
        let (refusal, hot_taint, snapshot) = {
            let Ok(state) = self.state.read() else {
                return Err("the Space state is locked".to_owned());
            };
            if log.bot != self.bot || log.acting != self.acting || log.run != self.run {
                (Some(GATE_REFUSAL), None, None)
            } else {
                let refusal = skill_save_gate_refusal(
                    &state,
                    self.bot,
                    self.acting,
                    log.chat,
                    Some(self.run),
                );
                if refusal.is_some() {
                    (refusal, None, None)
                } else {
                    let hot = state
                        .runs
                        .get(&self.run)
                        .and_then(|run| neha_record::state::taint::known_run_taint(&state, run));
                    let snapshot = hot.is_none().then(|| State::clone(&state));
                    (None, hot, snapshot)
                }
            }
        };
        if let Some(reason) = refusal {
            return Err(reason.to_owned());
        }
        let taint = match hot_taint {
            Some(taint) => taint,
            None => {
                let Some(state) = snapshot else {
                    return Err(GATE_REFUSAL.to_owned());
                };
                neha_record::state::taint::run_taint_with(&self.store.reader(), &state, self.run)
                    .await
            }
        };
        Ok(taint.tainted || taint.external)
    }

    /// Serves `skill_save`: validate, scan, and either save quietly or stage a
    /// confirmation draft, staged with the library lock the recorder holds
    /// until the action's append commits the Skill and Cards atomically.
    pub(crate) async fn skill_save<'a>(
        &self,
        log: &neha_bot::run::RunLog<'a>,
        action: Id,
        call: SkillSaveCall,
    ) -> ActionResult {
        let externally_tainted = match self.skill_save_access(log).await {
            Ok(tainted) => tainted,
            Err(reason) => return ActionResult::failed(reason),
        };
        let scope = call.scope;
        let mut reasons = Vec::new();
        if !call.scripts.is_empty() {
            reasons.push(SkillSaveReason::Scripts);
        }
        if externally_tainted {
            reasons.push(SkillSaveReason::ExternalContent);
        }
        if scope == SkillLibrary::Space {
            reasons.push(SkillSaveReason::Space);
        }
        let scripts = call
            .scripts
            .iter()
            .map(|script| SkillScriptInput {
                name: script.name.clone(),
                content: script.content.clone(),
            })
            .collect::<Vec<_>>();
        // One library change at a time: the target checks, the replacement
        // decision, the Skill event, and the Cards are staged under the
        // library lock, and the recorder holds that guard until the action's
        // append commits them, so no command can settle the old draft or write
        // the same Skill between this call's checks and its events.
        let library = log.locks().library().await;
        let summary = match call.summary_steps {
            Some(steps) => SkillSummaryInput::Given(steps),
            None => SkillSummaryInput::Missing,
        };
        let validated = match skill_save::validate_skill_fields(
            self.instructions_only,
            &call.name,
            &call.title,
            &call.description,
            &call.body,
            summary,
            scripts,
        ) {
            Ok(validated) => validated,
            Err(error) => return ActionResult::failed(error.message().to_owned()),
        };
        let target = {
            let Ok(state) = self.state.read() else {
                return ActionResult::failed("the Space state is locked".to_owned());
            };
            match skill_save::target_for_save(&state, self.acting, self.bot, scope, &validated.name)
            {
                Ok(target) => target,
                Err(error) => return ActionResult::failed(error.message().to_owned()),
            }
        };
        let updated = target.updated;
        let draft = SkillSaveDraft {
            version: 1,
            bot: self.bot,
            chat: log.chat,
            acting: self.acting,
            run: Some(self.run),
            scope,
            name: validated.name.clone(),
            title: validated.title.clone(),
            description: validated.description.clone(),
            body: validated.body.clone(),
            summary_steps: validated.summary_steps.clone(),
            scripts: validated.scripts.clone(),
            reasons: reasons.clone(),
        };
        if let Err(error) = skill_save::validate_draft(&draft) {
            return ActionResult::failed(error.message().to_owned());
        }
        let draft_digest = match skill_save::store_draft(self.blobs, &draft).await {
            Ok(digest) => digest,
            Err(error) => return ActionResult::failed(error.message().to_owned()),
        };
        // An earlier pending draft for the same name is settled by this call,
        // whichever path it takes: its Card becomes `Replaced` in the same
        // append as the new Card so it can no longer be confirmed.
        let old_pending =
            match skill_save::latest_pending_by_name(log.store(), log.chat, &draft.name).await {
                Ok(Some(old)) if old.draft != draft_digest => Some(old),
                Ok(_) => None,
                Err(error) => return ActionResult::failed(error.message().to_owned()),
            };
        let mut drafts: Vec<EventDraft> = Vec::new();
        if let Some(old) = &old_pending {
            let replaced = match skill_save::replaced_card(old) {
                Ok(card) => card,
                Err(error) => return ActionResult::failed(error.message().to_owned()),
            };
            match skill_save::card_message_draft(
                log.bot,
                log.acting,
                log.chat,
                Some(log.run),
                &replaced,
            ) {
                Ok(card) => drafts.push(card),
                Err(error) => return ActionResult::failed(error.message().to_owned()),
            }
        }
        if reasons.is_empty() {
            // Quiet path: a bot-private, script-free Skill from an untainted
            // Run saves and enables itself without interrupting the owner.
            let plan = match skill_save::build_plan(
                self.blobs,
                target,
                validated,
                self.acting,
                log.chat,
                &draft_digest,
            )
            .await
            {
                Ok(plan) => plan,
                Err(error) => return ActionResult::failed(error.message().to_owned()),
            };
            let saved = match skill_save::saved_card(&draft, &draft_digest, &plan) {
                Ok(card) => card,
                Err(error) => return ActionResult::failed(error.message().to_owned()),
            };
            let saved_draft = match skill_save::card_message_draft(
                log.bot,
                log.acting,
                log.chat,
                Some(log.run),
                &saved,
            ) {
                Ok(card) => card,
                Err(error) => return ActionResult::failed(error.message().to_owned()),
            };
            drafts.push(plan.skill_event);
            if let Some(enable) = plan.enable_event {
                drafts.push(enable);
            }
            drafts.push(saved_draft);
            log.stage_card_with_lock(action, drafts, library);
            return ActionResult::succeeded(ToolOutput::full(
                json!({
                    "saved": true,
                    "name": plan.snapshot.name,
                    "title": plan.title,
                    "updated": plan.updated,
                    "skill": plan.skill,
                    "scope": plan.library,
                })
                .to_string(),
            ));
        }
        let pending = match skill_save::pending_card(&draft, &draft_digest, updated) {
            Ok(card) => card,
            Err(error) => return ActionResult::failed(error.message().to_owned()),
        };
        let pending_draft = match skill_save::card_message_draft(
            log.bot,
            log.acting,
            log.chat,
            Some(log.run),
            &pending,
        ) {
            Ok(card) => card,
            Err(error) => return ActionResult::failed(error.message().to_owned()),
        };
        drafts.push(pending_draft);
        log.stage_card_with_lock(action, drafts, library);
        ActionResult::succeeded(ToolOutput::full(
            json!({
                "awaiting_approval": true,
                "draft": draft_digest,
                "name": draft.name,
                "title": draft.title,
            })
            .to_string(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use neha::id::Id;
    use neha::record::{ActionStatus, Author, EventDraft, EventKind, RunOrigin};
    use neha_record::state::{ActionView, SharedState, State};
    use serde_json::json;

    use super::{skill_save_gate_refusal, skill_save_tools_open};
    use crate::commands::fixtures::TestSpace;

    struct Harness {
        space: TestSpace,
        owner: Id,
        bot: Id,
        chat: Id,
        run: Id,
        primary: Id,
        primary_chat: Id,
        primary_run: Id,
    }

    async fn harness() -> Harness {
        let space = TestSpace::open().await;
        let owner = Id::new();
        let computer = Id::new();
        let primary = Id::new();
        let primary_chat = Id::new();
        let primary_message = Id::new();
        let primary_run = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        let message = Id::new();
        let run = Id::new();
        space
            .record(
                Id::new(),
                "skill-save-gate",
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
                            "sharing": "shared",
                            "workspace": "/tmp/workspace",
                        }),
                    ),
                    EventDraft::new(
                        EventKind::BotCreated,
                        Author::User(owner),
                        json!({
                            "bot": primary,
                            "owner": owner,
                            "name": "Neha",
                            "computer": computer,
                            "chat": primary_chat,
                        }),
                    ),
                    EventDraft::new(
                        EventKind::ChatCreated,
                        Author::User(owner),
                        json!({"chat": primary_chat, "owner": owner, "bot": primary}),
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
                        EventKind::UserPrimaryBotSet,
                        Author::User(owner),
                        json!({"user": owner, "bot": primary}),
                    ),
                    EventDraft::new(
                        EventKind::MessageAdded,
                        Author::User(owner),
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
                            "command": Id::new(),
                            "message": primary_message,
                        }),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::RunStarted,
                        Author::Bot(primary),
                        json!({
                            "run": primary_run,
                            "chat": primary_chat,
                            "bot": primary,
                            "command": Id::new(),
                            "message": primary_message,
                        }),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::MessageAdded,
                        Author::User(owner),
                        json!({"message": message, "chat": chat, "text": "save a routine"}),
                    ),
                    EventDraft::new(
                        EventKind::RunQueued,
                        Author::Bot(bot),
                        json!({
                            "run": run,
                            "chat": chat,
                            "bot": bot,
                            "command": Id::new(),
                            "message": message,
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
                            "message": message,
                        }),
                    )
                    .acting(owner),
                ],
                json!({}),
            )
            .await;
        Harness {
            space,
            owner,
            bot,
            chat,
            run,
            primary,
            primary_chat,
            primary_run,
        }
    }

    #[tokio::test]
    async fn the_gate_allows_a_primary_or_specialist_bot_in_its_owners_chat() {
        let harness = harness().await;
        let state = harness.space.plane.state.read().unwrap();
        assert_eq!(
            skill_save_gate_refusal(
                &state,
                harness.bot,
                harness.owner,
                harness.chat,
                Some(harness.run)
            ),
            None
        );
        // Unlike the Bot template tools, `skill_save` allows the Primary Bot.
        assert_eq!(
            skill_save_gate_refusal(
                &state,
                harness.primary,
                harness.owner,
                harness.primary_chat,
                Some(harness.primary_run)
            ),
            None
        );
        let shared = SharedState::from_state(state.clone());
        assert!(skill_save_tools_open(
            &shared,
            harness.bot,
            harness.owner,
            Some(harness.chat),
            Some(harness.run)
        ));
        assert!(skill_save_tools_open(
            &shared,
            harness.primary,
            harness.owner,
            Some(harness.primary_chat),
            Some(harness.primary_run)
        ));
        // A missing Run, a missing Chat, or another Chat fails closed.
        assert!(!skill_save_tools_open(
            &shared,
            harness.bot,
            harness.owner,
            Some(harness.chat),
            None
        ));
        assert!(!skill_save_tools_open(
            &shared,
            harness.bot,
            harness.owner,
            None,
            Some(harness.run)
        ));
        assert!(!skill_save_tools_open(
            &shared,
            harness.bot,
            harness.owner,
            Some(harness.primary_chat),
            Some(harness.run)
        ));
        assert!(!skill_save_tools_open(
            &shared,
            harness.bot,
            harness.owner,
            Some(harness.chat),
            Some(harness.primary_run)
        ));
    }

    #[tokio::test]
    async fn the_gate_refuses_every_unwatched_scene() {
        let harness = harness().await;
        let refused = |mutate: &dyn Fn(&mut State)| {
            let state = harness.space.plane.state.read().unwrap();
            let mut copied = state.clone();
            mutate(&mut copied);
            skill_save_gate_refusal(
                &copied,
                harness.bot,
                harness.owner,
                harness.chat,
                Some(harness.run),
            )
            .is_some()
        };
        assert!(refused(&|state| {
            state.runs.get_mut(&harness.run).unwrap().subagent = Some(Id::new());
        }));
        assert!(refused(&|state| {
            state.runs.get_mut(&harness.run).unwrap().quiet = true;
        }));
        assert!(refused(&|state| {
            state.runs.get_mut(&harness.run).unwrap().origin = RunOrigin::Automation;
        }));
        assert!(refused(&|state| {
            state.runs.get_mut(&harness.run).unwrap().origin = RunOrigin::BoardTask;
        }));
        assert!(refused(&|state| {
            state.runs.get_mut(&harness.run).unwrap().origin = RunOrigin::ProcessEvent;
        }));
        assert!(refused(&|state| {
            state.runs.get_mut(&harness.run).unwrap().origin_attended = false;
        }));
        assert!(refused(&|state| {
            state.runs.get_mut(&harness.run).unwrap().acting = Id::new();
        }));
        assert!(refused(&|state| {
            state.bots.get_mut(&harness.bot).unwrap().owner = Id::new();
        }));
        assert!(refused(&|state| {
            state.chats.get_mut(&harness.chat).unwrap().owner = Id::new();
        }));
        assert!(refused(&|state| {
            state.chats.get_mut(&harness.chat).unwrap().bot = harness.primary;
        }));
        assert!(refused(&|state| {
            state.runs.remove(&harness.run);
        }));
        assert!(refused(&|state| {
            state.chats.remove(&harness.chat);
        }));
        {
            let state = harness.space.plane.state.read().unwrap();
            assert_eq!(
                skill_save_gate_refusal(
                    &state,
                    harness.bot,
                    harness.owner,
                    Id::new(),
                    Some(harness.run)
                ),
                Some(super::GATE_REFUSAL)
            );
            assert_eq!(
                skill_save_gate_refusal(&state, harness.bot, harness.owner, harness.chat, None),
                Some(super::GATE_REFUSAL)
            );
        }

        // A Group, whose Chat is not one of the owner's 1:1 Chats, fails.
        let group = Id::new();
        let group_message = Id::new();
        let group_run = Id::new();
        harness
            .space
            .record(
                Id::new(),
                "group-skill-save",
                vec![
                    EventDraft::new(
                        EventKind::GroupCreated,
                        Author::User(harness.owner),
                        json!({"group": group, "owner": harness.owner, "name": "Team"}),
                    ),
                    EventDraft::new(
                        EventKind::GroupMemberAdded,
                        Author::User(harness.owner),
                        json!({
                            "group": group,
                            "member": {"kind": "bot", "id": harness.bot},
                            "added_by": harness.owner,
                        }),
                    ),
                    EventDraft::new(
                        EventKind::MessageAdded,
                        Author::User(harness.owner),
                        json!({"message": group_message, "chat": group, "text": "save a routine"}),
                    ),
                    EventDraft::new(
                        EventKind::RunQueued,
                        Author::Bot(harness.bot),
                        json!({
                            "run": group_run,
                            "chat": group,
                            "bot": harness.bot,
                            "command": Id::new(),
                            "message": group_message,
                        }),
                    )
                    .acting(harness.owner),
                    EventDraft::new(
                        EventKind::RunStarted,
                        Author::Bot(harness.bot),
                        json!({
                            "run": group_run,
                            "chat": group,
                            "bot": harness.bot,
                            "command": Id::new(),
                            "message": group_message,
                        }),
                    )
                    .acting(harness.owner),
                ],
                json!({}),
            )
            .await;
        let state = harness.space.plane.state.read().unwrap();
        assert_eq!(
            skill_save_gate_refusal(&state, harness.bot, harness.owner, group, Some(group_run)),
            Some(super::GATE_REFUSAL)
        );
    }

    #[tokio::test]
    async fn taint_does_not_close_the_offer() {
        let harness = harness().await;
        {
            let mut state = harness.space.plane.state.write().unwrap();
            state
                .runs
                .get_mut(&harness.run)
                .unwrap()
                .actions
                .push(ActionView {
                    id: Id::new(),
                    step: 1,
                    tool: "browser_navigate".to_owned(),
                    arguments: json!({"url": "https://example.com"}),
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
        let state = harness.space.plane.state.read().unwrap();
        assert!(
            neha_record::state::taint::run_external_tainted_hot(&state, harness.run),
            "the fixture Run is externally tainted"
        );
        let shared = SharedState::from_state(state.clone());
        assert!(
            skill_save_tools_open(
                &shared,
                harness.bot,
                harness.owner,
                Some(harness.chat),
                Some(harness.run)
            ),
            "a tainted Run is still offered the tool; its save asks the owner"
        );
    }
}
