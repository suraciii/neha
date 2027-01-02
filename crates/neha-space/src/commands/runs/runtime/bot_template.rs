//! The Bot template curation tools: their gate, whitelist read, and draft Card.
//!
//! `bot_template_inspect` reads only the owner's own Bot fields, the active
//! owner-scope Guidelines, the enabled custom skills (with blob-backed
//! references and scripts), the enabled plugins, and counts of what stayed
//! out. It never reads notes, user or group memories, chat history, Files,
//! Pages, the working directory, Computer data, Vault entries, or Approval
//! rules.
//!
//! `bot_template_stage` validates the curated `BotTemplate` JSON, runs the
//! deterministic credential scan, stores the canonical `.neha-bot` bytes under
//! their digest, and stages a `bot_template` draft Card in the same append as
//! the tool result. A hard-blocked credential refuses the call with the paths
//! to rewrite; soft warnings are allowed and carried on the Card summary.
//!
//! Both tools are offered only to a non-Primary Bot in its owner's 1:1 Chat
//! on an attended, untainted Run. The offer check reads Hot state and fails
//! closed when taint cannot be decided; the execution check re-derives the
//! same conditions (including cold taint evidence when Hot cannot decide) so
//! a Run tainted mid-way cannot reach either tool.

use neha::id::Id;
use neha::memory::{MemoryKind, MemoryScope};
use neha::record::{
    BOT_TEMPLATE_CARD_KIND, BotTemplateCardMode, BotTemplateCardReference, CardData, RunOrigin,
};
use neha::template::{
    BotTemplateSummary, TemplateSecretSeverity, parse_bot_template_value, scan_template_secrets,
};
use neha_computer::{ActionResult, ToolOutput};
use neha_record::conversation::drafts::MessageDraft;
use neha_record::state::StateAccess as _;
use neha_record::state::{State, StateRef};
use serde_json::{Value, json};

use super::RedactingRuntime;

/// The one refusal every blocked Bot template call reads.
const GATE_REFUSAL: &str = "bot templates can only be prepared by a specialist Bot in its \
                            owner's 1:1 Chat on an attended, untainted Run";

/// Why one Run may not use the Bot template tools, or `None` when it may.
///
/// The checks are the whitelist gate in one place: a non-Primary Bot owned by
/// the acting User, in that User's own 1:1 Chat with it, on a human-initiated
/// attended Run that is no Subagent and no quiet check. Taint is checked by
/// the caller, which owns the Hot and cold evidence.
pub(crate) fn gate_refusal(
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
    if bot_view.owner != acting
        || state.primary_bot(acting) == Some(bot)
        || state.manages_space(bot, acting)
    {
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

/// Returns whether the two Bot template tools may be offered to this Run.
///
/// Offer reads Hot state only and fails closed: a missing Hot taint evidence
/// counts as tainted, so a Run that may already have read untrusted text is
/// never offered the tools.
pub(crate) fn bot_template_tools_open(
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
    if gate_refusal(&state, bot, acting, chat, Some(run)).is_some() {
        return false;
    }
    !neha_record::state::taint::run_tainted_hot(&state, run)
        && !neha_record::state::taint::run_external_tainted_hot(&state, run)
}

/// One enabled custom skill's content, read from the record and blobs.
struct SkillSource {
    name: String,
    description: String,
    body: String,
    references: Vec<(String, String)>,
    scripts: Vec<(String, String)>,
}

impl RedactingRuntime<'_> {
    /// Returns the refusal for one Bot template tool call, or `None` when the
    /// call may proceed.
    ///
    /// Re-checks the offer gate and both taint levels at execution time. Hot
    /// state decides the common case; when it cannot (an evicted child or a
    /// transfer whose source needs its approval row), the record is read with
    /// the same fail-closed rule as Run completion.
    async fn bot_template_refusal(&self, log: &neha_bot::run::RunLog<'_>) -> Option<String> {
        let (refusal, hot_taint, snapshot) = {
            let Ok(state) = self.state.read() else {
                return Some("the Space state is locked".to_owned());
            };
            let refusal = if log.bot != self.bot || log.acting != self.acting || log.run != self.run
            {
                Some(GATE_REFUSAL)
            } else {
                gate_refusal(&state, self.bot, self.acting, log.chat, Some(self.run))
            };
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
        };
        if let Some(reason) = refusal {
            return Some(reason.to_owned());
        }
        let taint = match hot_taint {
            Some(taint) => taint,
            None => {
                let Some(state) = snapshot else {
                    return Some(GATE_REFUSAL.to_owned());
                };
                neha_record::state::taint::run_taint_with(&self.store.reader(), &state, self.run)
                    .await
            }
        };
        if taint.tainted || taint.external {
            return Some(GATE_REFUSAL.to_owned());
        }
        None
    }

    /// Serves `bot_template_inspect`: the whitelisted template source JSON.
    pub(super) async fn bot_template_inspect(
        &self,
        log: &neha_bot::run::RunLog<'_>,
    ) -> ActionResult {
        if let Some(reason) = self.bot_template_refusal(log).await {
            return ActionResult::failed(reason);
        }
        match self.template_source_json().await {
            Ok(value) => ActionResult::succeeded(ToolOutput::full(value.to_string())),
            Err(reason) => ActionResult::failed(reason),
        }
    }

    /// Serves `bot_template_stage`: validate, scan, store, and stage a draft.
    pub(super) async fn bot_template_stage(
        &self,
        log: &neha_bot::run::RunLog<'_>,
        action: Id,
        template: Value,
        excluded_notes: u32,
        excluded_plugins: u32,
    ) -> ActionResult {
        if let Some(reason) = self.bot_template_refusal(log).await {
            return ActionResult::failed(reason);
        }
        let template = match parse_bot_template_value(template) {
            Ok(template) => template,
            Err(error) => {
                return ActionResult::failed(format!("the Bot template is invalid: {error}"));
            }
        };
        let scan = scan_template_secrets(&template);
        if scan.hard_blocked() {
            let paths: Vec<&str> = scan
                .hits
                .iter()
                .filter(|hit| hit.severity == TemplateSecretSeverity::HardBlock)
                .map(|hit| hit.path.as_str())
                .collect();
            return ActionResult::failed(format!(
                "the Bot template contains credentials that cannot be shared; remove the \
                 hard-blocked text at {} and stage it again",
                paths.join(", ")
            ));
        }
        let bytes = match template.to_canonical_bytes() {
            Ok(bytes) => bytes,
            Err(error) => {
                return ActionResult::failed(format!("the Bot template is invalid: {error}"));
            }
        };
        let digest = neha::blob::digest(&bytes);
        if let Err(error) = self.blobs.put_bot_template(&digest, &bytes).await {
            return ActionResult::failed(format!(
                "the Bot template could not be stored for sharing: {error}"
            ));
        }
        let reference = BotTemplateCardReference {
            mode: BotTemplateCardMode::Draft,
            summary: BotTemplateSummary::of(&template, &scan),
            file: digest.clone(),
            size: bytes.len() as u64,
            excluded_notes,
            excluded_plugins,
        };
        if let Err(error) = reference.validate() {
            return ActionResult::failed(format!("the Bot template Card is invalid: {error}"));
        }
        let input = match serde_json::to_value(&reference) {
            Ok(input) => input,
            Err(error) => {
                return ActionResult::failed(format!(
                    "the Bot template Card could not be encoded: {error}"
                ));
            }
        };
        let card = CardData {
            kind: BOT_TEMPLATE_CARD_KIND.to_owned(),
            file: None,
            input: Some(input),
            result: None,
            csp: None,
            server: None,
            permissions: None,
            question: None,
        };
        if let Err(error) = card.validate() {
            return ActionResult::failed(format!("the Bot template Card is invalid: {error}"));
        }
        let draft = MessageDraft::bot_card(
            log.bot,
            log.acting,
            log.chat,
            Id::new(),
            String::new(),
            Some(log.run),
            card,
        )
        .into_draft();
        // The draft commits in the same append as this action's result; a
        // failure before the append leaves no Card, and an older draft Card
        // in the Chat is left untouched (the UI reads the replace order).
        log.stage_card(action, vec![draft]);
        ActionResult::succeeded(ToolOutput::full(
            json!({
                "staged": true,
                "name": template.name,
                "file": digest,
                "size": bytes.len(),
                "soft_warnings": scan.soft_count(),
            })
            .to_string(),
        ))
    }

    /// Builds the whitelisted source snapshot `bot_template_inspect` returns.
    async fn template_source_json(&self) -> Result<Value, String> {
        let (name, description, picture, instructions, skills, plugins, excluded_plugins) = {
            let state = self
                .state
                .read()
                .map_err(|_| "the Space state is locked".to_owned())?;
            let bot = state
                .bots
                .get(&self.bot)
                .ok_or_else(|| "the Bot is gone".to_owned())?;
            let skills: Vec<SkillSource> = state
                .skills_of(self.bot)
                .into_iter()
                .filter(|skill| skill.plugin.is_none())
                .map(|skill| SkillSource {
                    name: skill.name.clone(),
                    description: skill.description.clone(),
                    body: skill.body.clone(),
                    references: skill
                        .references
                        .iter()
                        .map(|file| (file.name.clone(), file.sha256.clone()))
                        .collect(),
                    scripts: skill
                        .scripts
                        .iter()
                        .map(|script| (script.name.clone(), script.sha256.clone()))
                        .collect(),
                })
                .collect();
            // An enabled plugin belongs to the Bot when it enabled one of the
            // package's servers or skills. Only the package identity and the
            // public name leave this read: no source, URL, or credential.
            let mut included: Vec<(Id, String)> = state
                .plugins
                .iter()
                .filter(|plugin| {
                    plugin.enabled
                        && (plugin
                            .servers
                            .iter()
                            .any(|server| bot.mcps.contains(server))
                            || plugin.skills.iter().any(|skill| bot.skills.contains(skill)))
                })
                .map(|plugin| (plugin.plugin, plugin.name.clone()))
                .collect();
            included.sort_by(|left, right| {
                left.1
                    .cmp(&right.1)
                    .then_with(|| left.0.as_uuid().cmp(right.0.as_uuid()))
            });
            let excluded_plugins =
                u32::try_from(state.plugins.len().saturating_sub(included.len()))
                    .unwrap_or(u32::MAX);
            (
                bot.name.clone(),
                bot.description.clone().unwrap_or_default(),
                bot.picture,
                bot.instructions.clone(),
                skills,
                included,
                excluded_plugins,
            )
        };

        let entries = self
            .store
            .reader()
            .bot_memories_where(
                self.bot,
                true,
                Some(MemoryKind::Rule),
                Some(MemoryScope::Owner),
            )
            .await
            .map_err(|_| "the Bot's memory could not be read".to_owned())?;
        let guidelines: Vec<String> = entries.into_iter().map(|entry| entry.text).collect();
        // Count the excluded Notes without reading their text; the store
        // returns only the number.
        let excluded_notes = self
            .store
            .reader()
            .bot_memory_count(self.bot, true, MemoryKind::Note)
            .await
            .map_err(|_| "the Bot's memory could not be read".to_owned())?;
        let excluded_notes = u32::try_from(excluded_notes).unwrap_or(u32::MAX);

        let mut skills_json = Vec::with_capacity(skills.len());
        for skill in skills {
            let mut references = Vec::with_capacity(skill.references.len());
            for (file, sha256) in &skill.references {
                let content = self
                    .skill_file_text(&skill.name, "reference", file, sha256)
                    .await?;
                references.push(json!({"name": file, "content": content}));
            }
            let mut scripts = Vec::with_capacity(skill.scripts.len());
            for (file, sha256) in &skill.scripts {
                let content = self
                    .skill_file_text(&skill.name, "script", file, sha256)
                    .await?;
                scripts.push(json!({"name": file, "content": content}));
            }
            skills_json.push(json!({
                "name": skill.name,
                "description": skill.description,
                "body": skill.body,
                "references": references,
                "scripts": scripts,
            }));
        }

        let plugins_json: Vec<Value> = plugins
            .into_iter()
            .map(|(plugin_id, name)| json!({"plugin_id": plugin_id, "name": name, "reason": ""}))
            .collect();
        Ok(json!({
            "name": name,
            "description": description,
            "picture": picture,
            "instructions": instructions,
            "guidelines": guidelines,
            "skills": skills_json,
            "plugins": plugins_json,
            "excluded_notes": excluded_notes,
            "excluded_plugins": excluded_plugins,
        }))
    }

    /// Reads one skill's blob-backed text and verifies its recorded digest.
    async fn skill_file_text(
        &self,
        skill: &str,
        kind: &str,
        name: &str,
        sha256: &str,
    ) -> Result<String, String> {
        let bytes = self.blobs.get(sha256).await.map_err(|_| {
            format!(
                "the skill {skill:?}'s {kind} {name:?} could not be read, so no template \
                 snapshot was returned"
            )
        })?;
        if neha::blob::digest(&bytes) != sha256 {
            return Err(format!(
                "the skill {skill:?}'s {kind} {name:?} does not match its recorded bytes, so \
                 no template snapshot was returned"
            ));
        }
        String::from_utf8(bytes).map_err(|_| {
            format!(
                "the skill {skill:?}'s {kind} {name:?} is not UTF-8 text, so no template \
                 snapshot was returned"
            )
        })
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::atomic::AtomicBool;
    use std::sync::{Arc, Mutex};

    use neha::id::Id;
    use neha::record::{ActionStatus, Author, EventDraft, EventKind};
    use neha_computer::ActionStatus as ComputerStatus;
    use neha_loop::tools::{BOT_TEMPLATE_INSPECT, BOT_TEMPLATE_STAGE, SpaceCall};
    use neha_record::state::ActionView;
    use serde_json::{Value, json};

    use super::*;
    use crate::commands::fixtures::TestSpace;
    use crate::commands::runs::{RedactingRuntime, RunRuntime};

    /// The staged Card drafts one Run's actions share.
    type StagedCards = Arc<Mutex<HashMap<Id, Vec<EventDraft>>>>;

    /// The secrets planted in data `bot_template_inspect` must never read.
    const NOTE_SECRET: &str = "NOTE-SECRET-4f1c";
    const GROUP_RULE_SECRET: &str = "GROUP-RULE-SECRET-92ab";
    const GROUP_NOTE_SECRET: &str = "GROUP-NOTE-SECRET-77de";
    const HISTORY_SECRET: &str = "HISTORY-SECRET-5c01";
    const SKILL_REFERENCE: &str = "# Playbook\nNever book a red-eye flight.";
    const SKILL_SCRIPT: &str = "print('trip-check')";
    const PLUGIN_SKILL_BODY: &str = "PLUGIN-SKILL-SECRET-1a2b";
    const HARD_BLOCK_SECRET: &str = "ghp_0123456789abcdefghijklmnopqrstuvwxyz";

    struct Harness {
        space: TestSpace,
        owner: Id,
        primary: Id,
        bot: Id,
        chat: Id,
        computer: Id,
        run: Id,
    }

    impl Harness {
        async fn new() -> Self {
            let space = TestSpace::open().await;
            let owner = Id::new();
            let primary = Id::new();
            let primary_chat = Id::new();
            let bot = Id::new();
            let chat = Id::new();
            let computer = Id::new();
            let message = Id::new();
            let run = Id::new();
            let command = Id::new();
            space
                .record(
                    Id::new(),
                    "bot-template-fixture",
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
                                "sharing": "shared",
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
                                "description": "Plans trips and compares options.",
                                "instructions": "Answer in the User's language.",
                                "picture": {"engine": "vermilion"},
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
                                "message": message,
                                "chat": chat,
                                "text": "Prepare a clean template of yourself.",
                            }),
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
                        .acting(owner),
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
            Self {
                space,
                owner,
                primary,
                bot,
                chat,
                computer,
                run,
            }
        }

        fn log(&self, cards: StagedCards) -> neha_bot::run::RunLog<'_> {
            let access = self
                .space
                .plane
                .state
                .read()
                .unwrap()
                .runs
                .get(&self.run)
                .and_then(|run| run.access.clone())
                .unwrap_or_default();
            neha_bot::run::RunLog {
                plane: self.space.deps().plane.as_ref(),
                deps: self.space.deps(),
                bot: self.bot,
                acting: self.owner,
                run: self.run,
                chat: self.chat,
                cwd: None,
                access,
                cards,
                card_locks: std::sync::Arc::new(std::sync::Mutex::new(
                    std::collections::HashMap::new(),
                )),
                attempted: Arc::new(AtomicBool::new(false)),
                parts: neha_bot::run::PromptParts {
                    bot_name: "Scout".to_owned(),
                    bot: self.bot,
                    chat: self.chat,
                    run: self.run,
                    acting: self.owner,
                    skills: String::new(),
                    unavailable_mcps: Vec::new(),
                    prerequisite_evidence: HashMap::new(),
                    capabilities: neha_bot::run::PromptCapabilities::default(),
                    runtime: self.space.plane.bot_runtime.clone(),
                },
                history_cursors: Vec::new(),
            }
        }

        fn runtime(&self, cards: StagedCards) -> RedactingRuntime<'_> {
            let inner = Arc::new(RunRuntime::Managed(
                neha_computer::LocalRuntime::new(self.space.home.root()).unwrap(),
            ));
            RedactingRuntime {
                inner,
                search_model: None,
                secret: None,
                system_env: Vec::new(),
                computer: self.computer,
                state: &self.space.plane.state,
                store: self.space.plane.store.backend(),
                blobs: &self.space.plane.blobs,
                bot: self.bot,
                run: self.run,
                instructions_only: false,
                acting: self.owner,
                secrets: Some(&self.space.plane.secrets),
                groups: self.space.plane.locks.groups(),
                locks: self.space.plane.locks.as_ref(),
                deps: Some(self.space.deps()),
                log: Some(self.log(cards)),
                mcp: neha_bot::run::McpCatalog::default(),
                screens: &self.space.plane.screens,
                standing_aside: Mutex::new(None),
                granted: Mutex::new(HashMap::new()),
                last: Mutex::new(None),
                mcp_picture: Mutex::new(None),
                mcp_file_reservations: Mutex::new(Vec::new()),
                plane: Some(&self.space.plane),
            }
        }

        async fn inspect(&self) -> ActionResult {
            let cards = Arc::new(Mutex::new(HashMap::new()));
            let runtime = self.runtime(Arc::clone(&cards));
            let log = self.log(cards);
            runtime.bot_template_inspect(&log).await
        }

        async fn inspect_text(&self) -> String {
            let result = self.inspect().await;
            assert_eq!(
                result.status,
                ComputerStatus::Succeeded,
                "inspect failed: {:?}",
                result.error
            );
            result.output.text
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
                    computer: Some(self.computer),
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

        fn offer_open(&self) -> bool {
            bot_template_tools_open(
                &self.space.plane.state,
                self.bot,
                self.owner,
                Some(self.chat),
                Some(self.run),
            )
        }
    }

    /// Records one Memory entry with the exact event shape the projection
    /// checks.
    #[allow(clippy::too_many_arguments)]
    async fn seed_memory(
        space: &TestSpace,
        bot: Id,
        acting: Id,
        author: Id,
        author_bot: bool,
        kind: &str,
        scope: &str,
        scope_id: Option<Id>,
        text: &str,
        source_kind: &str,
    ) {
        let mut data = json!({
            "memory": Id::new(),
            "bot": bot,
            "kind": kind,
            "scope": scope,
            "author": author,
            "author_bot": author_bot,
            "acting": acting,
            "source": Id::new(),
            "source_kind": source_kind,
            "text": text,
        });
        if let Some(scope_id) = scope_id {
            data["scope_id"] = json!(scope_id);
        }
        space
            .record(
                Id::new(),
                "seed-memory",
                vec![
                    EventDraft::new(EventKind::MemoryAdded, Author::Bot(bot), data).acting(acting),
                ],
                json!({}),
            )
            .await;
    }

    /// Stores one skill with optional blob-backed references and scripts and
    /// enables it for the Bot.
    #[allow(clippy::too_many_arguments)]
    async fn seed_skill(
        space: &TestSpace,
        by: Id,
        bot: Id,
        plugin: Option<Id>,
        name: &str,
        description: &str,
        body: &str,
        references: &[(&str, &str)],
        scripts: &[(&str, &str)],
    ) -> Id {
        let skill = Id::new();
        let mut reference_json = Vec::new();
        for (file, content) in references {
            let sha256 = space
                .plane
                .blobs
                .put(bytes::Bytes::from((*content).as_bytes().to_vec()))
                .await
                .unwrap();
            reference_json.push(json!({"name": file, "sha256": sha256}));
        }
        let mut script_json = Vec::new();
        for (file, content) in scripts {
            let sha256 = space
                .plane
                .blobs
                .put(bytes::Bytes::from((*content).as_bytes().to_vec()))
                .await
                .unwrap();
            script_json.push(json!({"name": file, "sha256": sha256}));
        }
        let mut data = json!({
            "skill": skill,
            "library": "space",
            "name": name,
            "description": description,
            "body": body,
            "scripts": script_json,
            "references": reference_json,
        });
        if let Some(plugin) = plugin {
            data["plugin"] = json!(plugin);
        }
        space
            .record(
                Id::new(),
                "seed-skill",
                vec![
                    EventDraft::new(EventKind::SkillAdded, Author::User(by), data).at_version(2),
                    EventDraft::new(
                        EventKind::BotSkillEnabled,
                        Author::User(by),
                        json!({"bot": bot, "skill": skill}),
                    ),
                ],
                json!({}),
            )
            .await;
        skill
    }

    /// Seeds the inclusive (owner guideline, custom skill, enabled plugin) and
    /// exclusive (note, group rule, plugin skill, history, Files) content.
    async fn seed_world(harness: &Harness) {
        let space = &harness.space;
        let owner = harness.owner;
        let bot = harness.bot;
        // Owner-scope Guideline: the only memory text inspect may return.
        seed_memory(
            space,
            bot,
            owner,
            owner,
            false,
            "rule",
            "owner",
            None,
            "Prefer trains to flights.",
            "command",
        )
        .await;
        // Owner-scope Note: excluded, counted.
        seed_memory(
            space,
            bot,
            owner,
            bot,
            true,
            "note",
            "owner",
            None,
            NOTE_SECRET,
            "run",
        )
        .await;
        // A Group rule and note: excluded, the note counted.
        let group = Id::new();
        space
            .record(
                Id::new(),
                "seed-group",
                vec![
                    EventDraft::new(
                        EventKind::GroupCreated,
                        Author::User(owner),
                        json!({"group": group, "owner": owner, "name": "Trip Club"}),
                    ),
                    EventDraft::new(
                        EventKind::GroupMemberAdded,
                        Author::User(owner),
                        json!({
                            "group": group,
                            "member": {"kind": "bot", "id": bot},
                            "added_by": owner,
                        }),
                    ),
                ],
                json!({}),
            )
            .await;
        seed_memory(
            space,
            bot,
            owner,
            owner,
            false,
            "rule",
            "group",
            Some(group),
            GROUP_RULE_SECRET,
            "message",
        )
        .await;
        seed_memory(
            space,
            bot,
            owner,
            bot,
            true,
            "note",
            "group",
            Some(group),
            GROUP_NOTE_SECRET,
            "run",
        )
        .await;
        // One enabled plugin the Bot enabled through its server, and one
        // installed plugin it did not enable.
        let (office, _digest, server) = space.install_package_with_server(owner, "office").await;
        space
            .record(
                Id::new(),
                "enable-plugin-server",
                vec![EventDraft::new(
                    EventKind::BotMcpEnabled,
                    Author::User(owner),
                    json!({"bot": bot, "server": server}),
                )],
                json!({}),
            )
            .await;
        let _unused = space.install_package(owner, "unused").await;
        let (disabled, _) = space.install_package(owner, "disabled-pkg").await;
        space
            .record(
                Id::new(),
                "disable-plugin",
                vec![EventDraft::new(
                    EventKind::PluginDisabled,
                    Author::User(owner),
                    json!({"plugin": disabled}),
                )],
                json!({}),
            )
            .await;
        // A custom skill with a reference and script.
        seed_skill(
            space,
            owner,
            bot,
            None,
            "trip-check",
            "Checks a trip plan before booking.",
            "Compare prices before booking.",
            &[("playbook.md", SKILL_REFERENCE)],
            &[("check.py", SKILL_SCRIPT)],
        )
        .await;
        // A plugin-owned skill is excluded from the custom skill snapshot.
        seed_skill(
            space,
            owner,
            bot,
            Some(office),
            "office-trips",
            "Office plugin helper.",
            PLUGIN_SKILL_BODY,
            &[],
            &[],
        )
        .await;
        // Chat history and a File never enter the snapshot.
        space
            .record(
                Id::new(),
                "seed-excluded",
                vec![
                    EventDraft::new(
                        EventKind::MessageAdded,
                        Author::User(owner),
                        json!({
                            "message": Id::new(),
                            "chat": harness.chat,
                            "text": HISTORY_SECRET,
                        }),
                    ),
                    EventDraft::new(
                        EventKind::FileAdded,
                        Author::User(owner),
                        json!({
                            "file": Id::new(),
                            "chat": harness.chat,
                            "name": "private.txt",
                            "media_type": "text/plain",
                            "size": 12,
                            "sha256": "a".repeat(64),
                        }),
                    ),
                ],
                json!({}),
            )
            .await;
    }

    fn stage_template(guidelines: Vec<&str>) -> Value {
        json!({
            "format": "neha-bot-template",
            "version": 1,
            "name": "Trip Scout",
            "description": "Plans trips and compares options.",
            "instructions": "Answer in the User's language.",
            "guidelines": guidelines,
            "starter_prompts": ["Plan a weekend in Kyoto."],
            "skills": [{
                "name": "trip-check",
                "description": "Checks a trip plan before booking.",
                "body": "Compare prices before booking.",
            }],
        })
    }

    #[tokio::test]
    async fn inspect_reads_the_whitelist_and_never_the_excluded_data() {
        let harness = Harness::new().await;
        seed_world(&harness).await;
        let text = harness.inspect_text().await;
        let value: Value = serde_json::from_str(&text).expect("inspect returns JSON");
        assert_eq!(value["name"], "Scout");
        assert_eq!(value["description"], "Plans trips and compares options.");
        assert_eq!(value["instructions"], "Answer in the User's language.");
        assert_eq!(value["picture"]["engine"], "vermilion");
        assert_eq!(value["guidelines"], json!(["Prefer trains to flights."]));
        assert_eq!(value["excluded_notes"], 2);
        assert_eq!(value["excluded_plugins"], 2);
        assert_eq!(
            value["skills"],
            json!([{
                "name": "trip-check",
                "description": "Checks a trip plan before booking.",
                "body": "Compare prices before booking.",
                "references": [{"name": "playbook.md", "content": SKILL_REFERENCE}],
                "scripts": [{"name": "check.py", "content": SKILL_SCRIPT}],
            }])
        );
        let plugins = value["plugins"].as_array().expect("plugin list");
        assert_eq!(plugins.len(), 1);
        assert_eq!(plugins[0]["name"], "office");
        for secret in [
            NOTE_SECRET,
            GROUP_RULE_SECRET,
            GROUP_NOTE_SECRET,
            HISTORY_SECRET,
            PLUGIN_SKILL_BODY,
        ] {
            assert!(
                !text.contains(secret),
                "inspect leaked excluded data {secret}: {text}"
            );
        }
        assert!(
            !text.contains("https://") && !text.contains("private.txt"),
            "inspect returns no plugin URL or File name: {text}"
        );
        // The filtered store read never returns another kind or scope; the
        // excluded counter comes from a text-free COUNT query.
        let reader = harness.space.plane.store.reader();
        let rules = reader
            .bot_memories_where(
                harness.bot,
                true,
                Some(MemoryKind::Rule),
                Some(MemoryScope::Owner),
            )
            .await
            .unwrap();
        assert_eq!(rules.len(), 1, "{rules:?}");
        assert!(
            rules
                .iter()
                .all(|entry| entry.kind == MemoryKind::Rule && entry.scope == MemoryScope::Owner)
        );
        assert_eq!(rules[0].text, "Prefer trains to flights.");
        let notes = reader
            .bot_memory_count(harness.bot, true, MemoryKind::Note)
            .await
            .unwrap();
        assert_eq!(notes, 2);
    }

    #[tokio::test]
    async fn inspect_fails_closed_when_a_skill_blob_cannot_be_read() {
        let harness = Harness::new().await;
        // A Skill referencing bytes that were never stored: the snapshot must
        // fail whole instead of returning a partial template source.
        seed_memory(
            &harness.space,
            harness.bot,
            harness.owner,
            harness.owner,
            false,
            "rule",
            "owner",
            None,
            "Prefer trains to flights.",
            "command",
        )
        .await;
        let skill = Id::new();
        harness
            .space
            .record(
                Id::new(),
                "seed-missing-blob",
                vec![
                    EventDraft::new(
                        EventKind::SkillAdded,
                        Author::User(harness.owner),
                        json!({
                            "skill": skill,
                            "library": "space",
                            "name": "broken-skill",
                            "description": "References a missing file.",
                            "body": "body",
                            "references": [{"name": "missing.md", "sha256": "b".repeat(64)}],
                        }),
                    )
                    .at_version(2),
                    EventDraft::new(
                        EventKind::BotSkillEnabled,
                        Author::User(harness.owner),
                        json!({"bot": harness.bot, "skill": skill}),
                    ),
                ],
                json!({}),
            )
            .await;
        let result = harness.inspect().await;
        assert_eq!(result.status, ComputerStatus::Failed);
        let error = result.error.unwrap_or_default();
        assert!(
            error.contains("missing.md") && error.contains("could not be read"),
            "a missing skill blob fails closed with a clear error: {error}"
        );
        assert!(
            !result.output.text.contains("Prefer trains"),
            "no partial snapshot text is returned: {}",
            result.output.text
        );
    }

    #[tokio::test]
    async fn stage_blocks_credentials_and_stages_a_clean_draft_card() {
        let harness = Harness::new().await;
        let cards = Arc::new(Mutex::new(HashMap::new()));
        let runtime = harness.runtime(Arc::clone(&cards));
        let log = harness.log(Arc::clone(&cards));

        // Hard-blocked credentials are refused with their paths and never
        // echoed or staged.
        let hard = stage_template(vec![
            "Prefer trains.",
            &format!("Use {HARD_BLOCK_SECRET} for the map API."),
        ]);
        let action = Id::new();
        let refused = runtime.bot_template_stage(&log, action, hard, 3, 1).await;
        assert_eq!(refused.status, ComputerStatus::Failed);
        let error = refused.error.unwrap_or_default();
        assert!(
            error.contains("guidelines[1]"),
            "the refusal names the hit path: {error}"
        );
        assert!(
            !error.contains(HARD_BLOCK_SECRET),
            "the refusal never echoes the credential: {error}"
        );
        assert!(
            cards.lock().unwrap().is_empty(),
            "a blocked template stages no Card"
        );

        // An invalid template is refused before any Card is staged.
        let action = Id::new();
        let invalid = json!({"format": "other", "version": 1, "name": "X", "description": ""});
        let refused = runtime
            .bot_template_stage(&log, action, invalid, 0, 0)
            .await;
        assert_eq!(refused.status, ComputerStatus::Failed);
        assert!(cards.lock().unwrap().is_empty());

        // A soft warning is allowed and surfaced on the Card summary.
        let action = Id::new();
        let soft = stage_template(vec!["Email ada@example.com when a price drops."]);
        let staged = runtime.bot_template_stage(&log, action, soft, 3, 1).await;
        assert_eq!(
            staged.status,
            ComputerStatus::Succeeded,
            "{:?}",
            staged.error
        );
        let staged_json: Value = serde_json::from_str(&staged.output.text).unwrap();
        assert_eq!(staged_json["staged"], true);
        assert_eq!(staged_json["name"], "Trip Scout");
        assert_eq!(staged_json["soft_warnings"], 1);
        let file = staged_json["file"].as_str().expect("digest string");
        assert_eq!(file.len(), 64);
        {
            let staged_cards = cards.lock().unwrap();
            let drafts = staged_cards.get(&action).expect("the action's Card draft");
            assert_eq!(drafts.len(), 1);
            let card = &drafts[0].data["card"];
            assert_eq!(card["kind"], neha::record::BOT_TEMPLATE_CARD_KIND);
            let input: BotTemplateCardReference = serde_json::from_value(card["input"].clone())
                .expect("the staged Card carries a typed template reference");
            assert_eq!(input.mode, BotTemplateCardMode::Draft);
            assert_eq!(input.file, file);
            assert_eq!(input.excluded_notes, 3);
            assert_eq!(input.excluded_plugins, 1);
            assert_eq!(input.summary.name, "Trip Scout");
            assert_eq!(input.summary.soft_warnings, 1);
            assert_eq!(input.summary.guidelines, 1);
            assert_eq!(input.summary.starter_prompts, 1);
            assert_eq!(input.summary.skills, 1);
        }
        // The canonical bytes are stored under their digest.
        let stored = harness
            .space
            .plane
            .blobs
            .get_bot_template(file)
            .await
            .unwrap()
            .expect("the canonical template bytes are stored");
        assert_eq!(neha::blob::digest(&stored), file);
        let parsed = neha::template::parse_bot_template(&stored).unwrap();
        assert_eq!(parsed.name, "Trip Scout");
        assert_eq!(staged_json["size"], stored.len());
    }

    #[tokio::test]
    async fn stage_validation_errors_never_echo_credentials() {
        let harness = Harness::new().await;
        let cards = Arc::new(Mutex::new(HashMap::new()));
        let runtime = harness.runtime(Arc::clone(&cards));
        let log = harness.log(Arc::clone(&cards));

        let mut unknown_field = serde_json::Map::new();
        unknown_field.insert("format".to_owned(), json!("neha-bot-template"));
        unknown_field.insert("version".to_owned(), json!(1));
        unknown_field.insert("name".to_owned(), json!("Trip Scout"));
        unknown_field.insert("description".to_owned(), json!(""));
        unknown_field.insert(HARD_BLOCK_SECRET.to_owned(), json!({"nested": true}));
        for invalid in [
            json!({
                "format": HARD_BLOCK_SECRET,
                "version": 1,
                "name": "Trip Scout",
                "description": "",
            }),
            Value::Object(unknown_field),
        ] {
            let refused = runtime
                .bot_template_stage(&log, Id::new(), invalid, 0, 0)
                .await;
            assert_eq!(refused.status, ComputerStatus::Failed);
            let error = refused.error.unwrap_or_default();
            assert!(
                !error.contains(HARD_BLOCK_SECRET),
                "a validation error never echoes the credential: {error}"
            );
            assert!(error.contains("[redacted]"), "{error}");
        }
        assert!(
            cards.lock().unwrap().is_empty(),
            "no invalid template stages a Card"
        );
    }

    #[tokio::test]
    async fn serve_on_dispatches_both_template_tools() {
        let harness = Harness::new().await;
        let cards = Arc::new(Mutex::new(HashMap::new()));
        let runtime = harness.runtime(Arc::clone(&cards));
        let inspect = neha_loop::run::Runtime::serve_on(
            &runtime,
            None,
            Id::new(),
            SpaceCall::BotTemplateInspect,
        )
        .await
        .unwrap();
        assert_eq!(inspect.status, ComputerStatus::Succeeded);
        let value: Value = serde_json::from_str(&inspect.output.text).unwrap();
        assert_eq!(value["name"], "Scout");

        let action = Id::new();
        let staged = neha_loop::run::Runtime::serve_on(
            &runtime,
            None,
            action,
            SpaceCall::BotTemplateStage {
                template: stage_template(vec!["Prefer trains."]),
                excluded_notes: 0,
                excluded_plugins: 0,
            },
        )
        .await
        .unwrap();
        assert_eq!(
            staged.status,
            ComputerStatus::Succeeded,
            "{:?}",
            staged.error
        );
        assert!(
            cards.lock().unwrap().contains_key(&action),
            "the staged Card waits for the action's result append"
        );
    }

    #[tokio::test]
    async fn the_gate_refuses_every_ineligible_scene() {
        let harness = Harness::new().await;
        // The base fixture is eligible: a non-Primary Bot in its owner's 1:1
        // Chat on a human-attended, untainted Run.
        assert!(harness.offer_open());
        {
            let state = harness.space.plane.state.read().unwrap();
            assert!(state.runs.get(&harness.run).unwrap().origin_attended);
            assert_eq!(
                gate_refusal(
                    &state,
                    harness.bot,
                    harness.owner,
                    harness.chat,
                    Some(harness.run)
                ),
                None
            );
            let shared = neha_record::state::SharedState::from_state(state.clone());
            assert!(bot_template_tools_open(
                &shared,
                harness.bot,
                harness.owner,
                Some(harness.chat),
                Some(harness.run)
            ));
            // A missing Run or Chat fails closed.
            assert!(!bot_template_tools_open(
                &shared,
                harness.bot,
                harness.owner,
                Some(harness.chat),
                None
            ));
            assert!(!bot_template_tools_open(
                &shared,
                harness.bot,
                harness.owner,
                None,
                Some(harness.run)
            ));
            assert!(!bot_template_tools_open(
                &shared,
                harness.bot,
                harness.owner,
                Some(Id::new()),
                Some(harness.run)
            ));
        }
        let inspect_ok = harness.inspect().await;
        assert_eq!(inspect_ok.status, ComputerStatus::Succeeded);

        // Every scene mutation keeps the same fixture and changes one reason.
        let refused = |mutate: &dyn Fn(&mut neha_record::state::State)| {
            let state = harness.space.plane.state.read().unwrap();
            let mut copied = state.clone();
            mutate(&mut copied);
            gate_refusal(
                &copied,
                harness.bot,
                harness.owner,
                harness.chat,
                Some(harness.run),
            )
            .is_some()
        };
        assert!(refused(&|state| {
            state.primary_bots.insert(harness.owner, harness.bot);
        }));
        assert!(refused(&|state| {
            state.runs.get_mut(&harness.run).unwrap().subagent = Some(Id::new());
        }));
        assert!(refused(&|state| {
            state.runs.get_mut(&harness.run).unwrap().origin = neha::record::RunOrigin::Automation;
        }));
        assert!(refused(&|state| {
            state.runs.get_mut(&harness.run).unwrap().origin = neha::record::RunOrigin::BoardTask;
        }));
        assert!(refused(&|state| {
            state.runs.get_mut(&harness.run).unwrap().origin =
                neha::record::RunOrigin::ProcessEvent;
        }));
        assert!(refused(&|state| {
            state.runs.get_mut(&harness.run).unwrap().quiet = true;
        }));
        assert!(refused(&|state| {
            state.runs.get_mut(&harness.run).unwrap().origin_attended = false;
        }));
        assert!(refused(&|state| {
            state.runs.get_mut(&harness.run).unwrap().acting = Id::new();
        }));
        assert!(refused(&|state| {
            state.runs.get_mut(&harness.run).unwrap().bot = harness.primary;
        }));
        // The Primary Bot refuses even by its own identity.
        let primary_chat = {
            let state = harness.space.plane.state.read().unwrap();
            state.bots.get(&harness.primary).unwrap().chat
        };
        let primary_message = Id::new();
        let primary_run = Id::new();
        harness
            .space
            .record(
                Id::new(),
                "primary-run",
                vec![
                    EventDraft::new(
                        EventKind::MessageAdded,
                        Author::User(harness.owner),
                        json!({
                            "message": primary_message,
                            "chat": primary_chat,
                            "text": "prepare a template",
                        }),
                    ),
                    EventDraft::new(
                        EventKind::RunQueued,
                        Author::Bot(harness.primary),
                        json!({
                            "run": primary_run,
                            "chat": primary_chat,
                            "bot": harness.primary,
                            "command": Id::new(),
                            "message": primary_message,
                        }),
                    )
                    .acting(harness.owner),
                ],
                json!({}),
            )
            .await;
        {
            let state = harness.space.plane.state.read().unwrap();
            assert!(
                state.runs.get(&primary_run).unwrap().origin_attended,
                "the Primary Bot's fixture Run is attended"
            );
            assert_eq!(
                gate_refusal(
                    &state,
                    harness.primary,
                    harness.owner,
                    primary_chat,
                    Some(primary_run)
                ),
                Some(GATE_REFUSAL)
            );
            let shared = neha_record::state::SharedState::from_state(state.clone());
            assert!(!bot_template_tools_open(
                &shared,
                harness.primary,
                harness.owner,
                Some(primary_chat),
                Some(primary_run)
            ));
        }
        // A member's own Chat with a shared Bot is not the owner's Chat.
        let member = Id::new();
        let member_chat = Id::new();
        let member_message = Id::new();
        let member_run = Id::new();
        harness
            .space
            .record(
                Id::new(),
                "member-fixture",
                vec![
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(member),
                        json!({"display_name": "Grace", "is_admin": false}),
                    ),
                    EventDraft::new(
                        EventKind::BotAccessChanged,
                        Author::User(harness.owner),
                        json!({
                            "bot": harness.primary,
                            "access": {"kind": "everyone"},
                        }),
                    ),
                    EventDraft::new(
                        EventKind::ChatCreated,
                        Author::User(member),
                        json!({"chat": member_chat, "owner": member, "bot": harness.primary}),
                    ),
                    EventDraft::new(
                        EventKind::MessageAdded,
                        Author::User(member),
                        json!({
                            "message": member_message,
                            "chat": member_chat,
                            "text": "prepare a template",
                        }),
                    ),
                    EventDraft::new(
                        EventKind::RunQueued,
                        Author::Bot(harness.primary),
                        json!({
                            "run": member_run,
                            "chat": member_chat,
                            "bot": harness.primary,
                            "command": Id::new(),
                            "message": member_message,
                        }),
                    )
                    .acting(member),
                ],
                json!({}),
            )
            .await;
        {
            let state = harness.space.plane.state.read().unwrap();
            assert_eq!(
                gate_refusal(
                    &state,
                    harness.primary,
                    member,
                    member_chat,
                    Some(member_run)
                ),
                Some(GATE_REFUSAL)
            );
        }
        // A Group is never the owner's 1:1 Chat.
        let group = Id::new();
        let group_message = Id::new();
        let group_run = Id::new();
        harness
            .space
            .record(
                Id::new(),
                "group-run-fixture",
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
                        json!({
                            "message": group_message,
                            "chat": group,
                            "text": "prepare a template",
                        }),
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
                ],
                json!({}),
            )
            .await;
        {
            let state = harness.space.plane.state.read().unwrap();
            assert_eq!(
                gate_refusal(&state, harness.bot, harness.owner, group, Some(group_run)),
                Some(GATE_REFUSAL)
            );
        }
    }

    #[tokio::test]
    async fn taint_closes_the_offer_and_execution_tools() {
        let harness = Harness::new().await;
        assert!(harness.offer_open());

        // An own-Computer read taints the Run internally.
        harness
            .push_action("read_file", json!({"path": "notes.txt"}))
            .await;
        let refused = harness.inspect().await;
        assert_eq!(refused.status, ComputerStatus::Failed);
        assert_eq!(refused.error.as_deref(), Some(GATE_REFUSAL));
        assert!(
            !harness.offer_open(),
            "a tainted Run is not offered the tools"
        );

        // Replace it with an open-web read: external taint also closes them.
        {
            let mut state = harness.space.plane.state.write().unwrap();
            state.runs.get_mut(&harness.run).unwrap().actions.clear();
        }
        assert!(harness.offer_open());
        harness
            .push_action("browser_navigate", json!({"url": "https://example.com"}))
            .await;
        let refused = harness.inspect().await;
        assert_eq!(refused.status, ComputerStatus::Failed);
        assert_eq!(refused.error.as_deref(), Some(GATE_REFUSAL));
        assert!(!harness.offer_open());

        // A stage call is refused by the same gate and stages nothing.
        {
            let mut state = harness.space.plane.state.write().unwrap();
            state.runs.get_mut(&harness.run).unwrap().actions.clear();
        }
        harness
            .push_action("browser_navigate", json!({"url": "https://example.com"}))
            .await;
        let cards = Arc::new(Mutex::new(HashMap::new()));
        let runtime = harness.runtime(Arc::clone(&cards));
        let log = harness.log(Arc::clone(&cards));
        let refused = runtime
            .bot_template_stage(
                &log,
                Id::new(),
                stage_template(vec!["Prefer trains."]),
                0,
                0,
            )
            .await;
        assert_eq!(refused.status, ComputerStatus::Failed);
        assert!(cards.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn hot_taint_evidence_that_needs_the_record_resolves_fail_closed() {
        let harness = Harness::new().await;
        // A transfer_file action makes Hot taint undecidable; the record
        // resolves a hosted source as clean and an unknown source as external.
        harness
            .push_action("transfer_file", json!({"from_path": "a", "to_path": "b"}))
            .await;
        {
            let state = harness.space.plane.state.read().unwrap();
            let run = state.runs.get(&harness.run).expect("the active run is hot");
            assert!(
                neha_record::state::taint::known_run_taint(&state, run).is_none(),
                "a transfer leaves Hot taint undecided"
            );
        }
        let hot_unknown = harness.inspect().await;
        assert_eq!(
            hot_unknown.status,
            ComputerStatus::Succeeded,
            "the hosted transfer source resolves clean from the record: {:?}",
            hot_unknown.error
        );
        // Offer remains fail-closed when Hot cannot decide.
        assert!(!harness.offer_open());

        {
            let mut state = harness.space.plane.state.write().unwrap();
            state.runs.get_mut(&harness.run).unwrap().actions.clear();
        }
        harness
            .push_action(
                "transfer_file",
                json!({"from_path": "a", "to_path": "b", "from_computer": Id::new().to_string()}),
            )
            .await;
        let external = harness.inspect().await;
        assert_eq!(external.status, ComputerStatus::Failed);
        assert_eq!(external.error.as_deref(), Some(GATE_REFUSAL));
    }

    async fn offered(harness: &Harness, bot: Id, chat: Id, run: Id) -> neha_bot::run::OfferedTools {
        let oauth = crate::oauth::OAuthClient::new();
        let deployment = Vec::new();
        crate::commands::runs::offered_tools(
            &harness.space.plane.state,
            harness.space.plane.store.backend(),
            crate::config::SecurityPolicy::default(),
            &oauth,
            &deployment,
            Some(&harness.space.plane.mcp_tools),
            &harness.space.plane.secrets,
            bot,
            harness.owner,
            false,
            false,
            neha_bot::run::ScreenOffer::NONE,
            Some(chat),
            Some(run),
            Some(harness.space.plane.links.as_ref()),
            None,
            // The template gate reads tool names only, so the fixture needs no
            // Model window.
            0,
            false,
        )
        .await
    }

    fn resident_template_tools(offered: &neha_bot::run::OfferedTools) -> bool {
        offered
            .tools
            .iter()
            .any(|tool| tool.name == BOT_TEMPLATE_INSPECT || tool.name == BOT_TEMPLATE_STAGE)
    }

    #[tokio::test]
    async fn offered_tools_add_the_template_tools_only_when_the_gate_holds() {
        let harness = Harness::new().await;
        let eligible = offered(&harness, harness.bot, harness.chat, harness.run).await;
        assert!(
            eligible.mcp.has_template_group(),
            "the eligible owner's 1:1 Run loads the template group on demand"
        );
        assert!(
            !resident_template_tools(&eligible),
            "the template tools never sit in the resident tool list"
        );
        assert_eq!(
            eligible.mcp.spec(BOT_TEMPLATE_INSPECT),
            Some(neha_loop::tools::bot_template_specs()[0].clone())
        );
        assert_eq!(
            eligible.mcp.spec(BOT_TEMPLATE_STAGE),
            Some(neha_loop::tools::bot_template_specs()[1].clone())
        );

        // Taint closes the offer.
        harness
            .push_action("browser_navigate", json!({"url": "https://example.com"}))
            .await;
        let tainted = offered(&harness, harness.bot, harness.chat, harness.run).await;
        assert!(!tainted.mcp.has_template_group());
        assert!(!resident_template_tools(&tainted));

        // The Primary Bot is never offered the tools.
        let primary_chat = {
            let state = harness.space.plane.state.read().unwrap();
            state.bots.get(&harness.primary).unwrap().chat
        };
        let primary_message = Id::new();
        let primary_run = Id::new();
        harness
            .space
            .record(
                Id::new(),
                "offer-primary-run",
                vec![
                    EventDraft::new(
                        EventKind::MessageAdded,
                        Author::User(harness.owner),
                        json!({
                            "message": primary_message,
                            "chat": primary_chat,
                            "text": "prepare a template",
                        }),
                    ),
                    EventDraft::new(
                        EventKind::RunQueued,
                        Author::Bot(harness.primary),
                        json!({
                            "run": primary_run,
                            "chat": primary_chat,
                            "bot": harness.primary,
                            "command": Id::new(),
                            "message": primary_message,
                        }),
                    )
                    .acting(harness.owner),
                ],
                json!({}),
            )
            .await;
        let primary_offer = offered(&harness, harness.primary, primary_chat, primary_run).await;
        assert!(!primary_offer.mcp.has_template_group());
        assert!(!resident_template_tools(&primary_offer));
    }
}
