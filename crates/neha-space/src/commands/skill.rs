//! The Skill commands: library documents, their scripts, and Bot enablement.
//!
//! A Skill belongs to the Space or one Bot. Its scripts live in Blobs while
//! the record keeps their digests, and removing a Skill clears every Bot's
//! enabled reference. The command handlers own those rules; Run context
//! loading reads the resulting projection.

use neha::id::Id;
use neha::record::{
    Author, EventDraft, EventKind, MAX_SKILL_BODY_BYTES, SkillLibrary, SkillScript,
    valid_script_name,
};
use neha::surface::{SkillAdd, SkillAddScript, SkillUpdate};
use serde_json::{Value, json};

use crate::error::ApiError;
use crate::identity::Account;
use neha_record::state::State;
use neha_space_api::responses::{
    BotSkillResult, SkillAddResult, SkillDetail, SkillDetailScript, SkillRemoveResult,
    SkillUpdateSummary,
};

use super::{
    MAX_COMMAND_RESULT_BYTES, Outcome, SkillEnv, append, ensure_result_size, json_error,
    recorded_outcome, replay_owned, store_error,
};

/// The largest script a skill carries.
pub(super) const MAX_SKILL_SCRIPT_BYTES: usize = 64 * 1024;
/// The most scripts a skill carries.
pub(super) const MAX_SKILL_SCRIPTS: usize = 16;

/// Adds a skill to the Space's library or to a Bot's.
///
/// The Space parses the `SKILL.md` itself, so the Agent Skills rules hold
/// whatever client sent the document; the scripts go to the File store and
/// only their digests enter the record.
pub(super) async fn skill_add(
    context: &SkillEnv<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    arguments: SkillAdd,
) -> Result<Outcome, ApiError> {
    if let Some(outcome) =
        replay_owned(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    // One change to a library at a time: the checks below and the append must
    // not interleave with another client's. A retry of this same command may
    // have finished while this one waited, so ask again under the lock.
    let _library = context.core.locks.library().await;
    if let Some(outcome) =
        replay_owned(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    if arguments.library == SkillLibrary::Space && arguments.bot.is_some() {
        return Err(ApiError::invalid_argument(
            "a skill in the Space's library belongs to no Bot",
        ));
    }
    if arguments.library == SkillLibrary::Bot && arguments.bot.is_none() {
        return Err(ApiError::invalid_argument(
            "a skill in a Bot's library names its Bot",
        ));
    }
    let document = crate::skills::parse(&arguments.document)
        .map_err(|error| ApiError::invalid_argument(error.to_string()))?;
    // Every check that can refuse the skill comes before the first byte is
    // stored, so a refused add leaves no orphan in the File store.
    let named = validate_scripts(arguments.scripts)?;
    let (allowed, taken) = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let allowed = state.skill_library_allowed(arguments.library, arguments.bot, account.id)
            && (arguments.library == SkillLibrary::Bot || account.is_admin);
        let taken = state.skills.iter().any(|view| {
            view.library == arguments.library
                && view.bot == arguments.bot
                && view.name == document.name
        });
        (allowed, taken)
    };
    if !allowed {
        return Err(ApiError::forbidden(
            "only the Admin adds to the Space's library, and a Bot's owner to that Bot's",
        ));
    }
    if taken {
        return Err(ApiError::invalid_argument(
            "the library already holds a skill under this name; remove it first",
        ));
    }
    let scripts = store_scripts(context.files.blobs, named).await?;
    let skill = Id::new();
    let result = serde_json::to_value(SkillAddResult {
        skill,
        library: arguments.library,
        bot: arguments.bot,
        name: document.name.clone(),
        description: document.description.clone(),
        scripts: scripts.iter().map(|script| script.name.clone()).collect(),
    })
    .map_err(json_error)?;
    let draft = EventDraft::new(
        EventKind::SkillAdded,
        Author::User(account.id),
        json!({
            "skill": skill,
            "library": arguments.library,
            "bot": arguments.bot,
            "name": document.name,
            "description": document.description,
            "body": document.body,
            "scripts": scripts,
        }),
    );
    let appended = append(
        context.core.store,
        account.id,
        command_id,
        fingerprint,
        vec![draft],
        Some(result.clone()),
        None,
    )
    .await?;
    if appended.existing {
        return recorded_outcome(context.core.store, command_id).await;
    }
    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: Vec::new(),
        events: appended.events,
    })
}

/// Validates a script list before any of its bytes enter the File store.
pub(super) fn validate_scripts(
    scripts: Vec<SkillAddScript>,
) -> Result<Vec<SkillAddScript>, ApiError> {
    if scripts.len() > MAX_SKILL_SCRIPTS {
        return Err(ApiError::invalid_argument(format!(
            "a skill carries at most {MAX_SKILL_SCRIPTS} scripts"
        )));
    }
    let mut seen = std::collections::HashSet::new();
    for script in &scripts {
        if !valid_script_name(&script.name) {
            return Err(ApiError::invalid_argument(
                "a script name is one path component of letters, digits, dots, or hyphens",
            ));
        }
        if script.content.len() > MAX_SKILL_SCRIPT_BYTES {
            return Err(ApiError::invalid_argument(format!(
                "a script is at most {MAX_SKILL_SCRIPT_BYTES} bytes"
            )));
        }
        if !seen.insert(script.name.clone()) {
            return Err(ApiError::invalid_argument(
                "a skill carries one script under each name",
            ));
        }
    }

    Ok(scripts)
}

/// Stores validated scripts and returns the digests the record keeps.
pub(super) async fn store_scripts(
    blobs: &neha_blob::blobs::Blobs,
    scripts: Vec<SkillAddScript>,
) -> Result<Vec<SkillScript>, ApiError> {
    let mut stored = Vec::with_capacity(scripts.len());
    for script in scripts {
        let sha256 = blobs.put_slice(script.content.as_bytes()).await?;
        stored.push(SkillScript {
            name: script.name,
            sha256,
            external_read: false,
            always_ask: false,
            read_only: false,
            outgoing_draft: None,
        });
    }

    Ok(stored)
}

/// Reads one skill blob only when it is bounded and has its recorded digest.
async fn read_skill_text(
    context: &SkillEnv<'_>,
    sha256: &str,
    maximum: usize,
) -> Result<String, ApiError> {
    let bytes = context.files.blobs.get(sha256).await?;
    if bytes.len() > maximum || neha::blob::digest(&bytes) != sha256 {
        return Err(ApiError::internal(
            "the skill's stored bytes are not the ones the Space recorded",
        ));
    }
    String::from_utf8(bytes).map_err(|_| ApiError::internal("the skill's stored text is not UTF-8"))
}

/// Shows one visible skill, including its scripts' verified text.
pub(super) async fn skill_detail(
    context: &SkillEnv<'_>,
    account: &Account,
    skill: Id,
    script: Option<String>,
) -> Result<Outcome, ApiError> {
    let view = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let view = state
            .skill(skill)
            .cloned()
            .ok_or_else(|| ApiError::not_found("no such skill"))?;
        let visible = view.library == SkillLibrary::Space
            || view
                .bot
                .is_some_and(|bot| state.owned_bot(bot, account.id).is_some());
        if !visible {
            return Err(ApiError::not_found("no such skill"));
        }
        view
    };
    let scripts: Vec<SkillDetailScript> = view
        .scripts
        .iter()
        .map(|script| SkillDetailScript {
            name: script.name.clone(),
            sha256: script.sha256.clone(),
            content: None,
        })
        .collect();
    let mut result = SkillDetail {
        skill: view.id,
        library: view.library,
        bot: view.bot,
        name: view.name,
        description: view.description,
        body: view.body,
        scripts,
        references: view.references,
        assets: view.assets,
        by: view.by,
        plugin: view.plugin,
        truncated: None,
    };
    if let Some(script) = script {
        let found = view
            .scripts
            .iter()
            .find(|candidate| candidate.name == script)
            .ok_or_else(|| ApiError::not_found("no such script"))?;
        let content = read_skill_text(context, &found.sha256, MAX_SKILL_SCRIPT_BYTES).await?;
        result.scripts = vec![SkillDetailScript {
            name: found.name.clone(),
            sha256: found.sha256.clone(),
            content: Some(content),
        }];
        result.truncated = Some(false);
        let outcome = Outcome::read(result)?;
        ensure_result_size(
            &outcome.result,
            "the skill's script is too large to show in one response",
        )?;
        return Ok(outcome);
    }
    let mut used_bytes = serde_json::to_vec(&result)
        .map_err(|_| ApiError::internal("bad command result"))?
        .len();
    let mut scripts = result.scripts;
    let content_budget = MAX_COMMAND_RESULT_BYTES.saturating_sub(64);
    let mut truncated = false;
    for (index, script) in view.scripts.iter().enumerate() {
        let content = read_skill_text(context, &script.sha256, MAX_SKILL_SCRIPT_BYTES).await?;
        let shown = SkillDetailScript {
            name: script.name.clone(),
            sha256: script.sha256.clone(),
            content: Some(content),
        };
        let extra = serde_json::to_vec(&shown)
            .map_err(|_| ApiError::internal("bad command result"))?
            .len()
            .saturating_sub(
                serde_json::to_vec(&scripts[index])
                    .map_err(|_| ApiError::internal("bad command result"))?
                    .len(),
            );
        if used_bytes + extra > content_budget {
            truncated = true;
            continue;
        }
        used_bytes += extra;
        scripts[index] = shown;
    }
    result.scripts = scripts;
    result.truncated = truncated.then_some(true);
    let outcome = Outcome::read(result)?;
    ensure_result_size(
        &outcome.result,
        "the skill is too large to show in one response",
    )?;
    Ok(outcome)
}

/// Updates a custom skill without changing its identity or library bindings.
pub(super) async fn skill_update(
    context: &SkillEnv<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    arguments: SkillUpdate,
) -> Result<Outcome, ApiError> {
    if let Some(outcome) =
        replay_owned(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    let _library = context.core.locks.library().await;
    if let Some(outcome) =
        replay_owned(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    let view = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let view = state
            .skill(arguments.skill)
            .cloned()
            .ok_or_else(|| ApiError::not_found("no such skill"))?;
        if view.plugin.is_some() {
            return Err(ApiError::forbidden(
                "a package's skill is changed by updating or removing its package",
            ));
        }
        let allowed = match view.library {
            SkillLibrary::Space => account.is_admin,
            SkillLibrary::Bot => view
                .bot
                .is_some_and(|bot| state.owned_bot(bot, account.id).is_some()),
        };
        if !allowed {
            return Err(ApiError::forbidden(
                "only the Admin changes the Space's library, and a Bot's owner changes that Bot's",
            ));
        }
        view
    };
    validate_description_and_body(&arguments.description, &arguments.body)?;
    // Every refusal precedes the first write. `None` keeps the recorded list,
    // `Some([])` clears it, and a non-empty list replaces it.
    let mut scripts = match arguments.scripts {
        Some(scripts) => store_scripts(context.files.blobs, validate_scripts(scripts)?).await?,
        None => view.scripts.clone(),
    };
    neha::record::preserve_script_safety_metadata(&view.scripts, &mut scripts);
    neha_record::state::skills::apply_script_safety_history(
        &view.script_safety_history,
        &mut scripts,
    );
    let next_history_len = neha_record::state::skills::script_safety_history_len_after(
        &view.script_safety_history,
        &view.scripts,
        &scripts,
    );
    if next_history_len > neha_record::state::skills::MAX_SCRIPT_SAFETY_HISTORY_ENTRIES
        && next_history_len > view.script_safety_history.len()
    {
        return Err(ApiError::invalid_argument(format!(
            "skill '{}' exceeds the maximum of {} protected script safety history entries",
            view.name,
            neha_record::state::skills::MAX_SCRIPT_SAFETY_HISTORY_ENTRIES
        )));
    }
    let safety_metadata = scripts.iter().any(|script| {
        script.external_read
            || script.always_ask
            || script.read_only
            || script.outgoing_draft.is_some()
    });
    let result = serde_json::to_value(SkillUpdateSummary {
        skill: view.id,
        name: view.name.clone(),
        description: arguments.description.clone(),
        scripts: scripts.iter().map(|script| script.name.clone()).collect(),
        user: account.id,
    })
    .map_err(json_error)?;
    let mut draft = EventDraft::new(
        EventKind::SkillUpdated,
        Author::User(account.id),
        json!({
            "skill": view.id,
            "library": view.library,
            "bot": view.bot,
            "name": view.name,
            "description": arguments.description,
            "body": arguments.body,
            "scripts": scripts,
            "references": view.references,
            "assets": view.assets,
            "plugin": view.plugin,
        }),
    );
    if safety_metadata {
        draft = draft.at_version(3);
    }
    let appended = append(
        context.core.store,
        account.id,
        command_id,
        fingerprint,
        vec![draft],
        Some(result.clone()),
        None,
    )
    .await?;
    if appended.existing {
        return recorded_outcome(context.core.store, command_id).await;
    }

    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: Vec::new(),
        events: appended.events,
    })
}

/// Checks the two document fields a skill update replaces.
pub(super) fn validate_description_and_body(description: &str, body: &str) -> Result<(), ApiError> {
    if description.trim().is_empty() || description.chars().count() > 1024 {
        return Err(ApiError::invalid_argument(
            "a skill description has 1 to 1024 characters",
        ));
    }
    if body.len() > MAX_SKILL_BODY_BYTES {
        return Err(ApiError::invalid_argument(format!(
            "a skill body is at most {MAX_SKILL_BODY_BYTES} bytes"
        )));
    }

    Ok(())
}

/// Lists the skills the caller may see: one owned Bot's enabled skills, or
/// the Space's library and the libraries of the caller's Bots.
pub(super) fn skills_list(state: &State, user: Id, bot: Option<Id>) -> Result<Value, ApiError> {
    let listed: Vec<&neha_record::state::SkillView> = match bot {
        Some(bot) => {
            if state.owned_bot(bot, user).is_none() {
                return Err(ApiError::not_found("no such Bot"));
            }
            state.skills_of(bot)
        }
        None => state
            .skills
            .iter()
            .filter(|skill| {
                skill.library == SkillLibrary::Space
                    || matches!(skill.bot, Some(owner) if state.owned_bot(owner, user).is_some())
            })
            .collect(),
    };
    serde_json::to_value(listed).map_err(json_error)
}

/// Removes a skill from its library and from every Bot that enabled it.
pub(super) async fn skill_remove(
    context: &SkillEnv<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    skill: Id,
) -> Result<Outcome, ApiError> {
    if let Some(outcome) =
        replay_owned(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    let _library = context.core.locks.library().await;
    if let Some(outcome) =
        replay_owned(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    // A removal deletes approval rules naming the skill in the same append, so
    // serialize with rule changes using the same `library` -> `approvals` order
    // as package and Bot deletion.
    let _decisions = context.core.locks.approvals().await;
    let (view, rule_drafts) = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let view = state
            .skill(skill)
            .cloned()
            .ok_or_else(|| ApiError::not_found("no such skill"))?;
        // A package's skill leaves with its package, which also removes the
        // rules and assets it brought; a direct removal would leave the
        // record disagreeing with the package.
        if view.plugin.is_some() {
            return Err(ApiError::forbidden(
                "a package's skill is removed by removing its package with plugin_remove",
            ));
        }
        let allowed = match view.library {
            SkillLibrary::Space => account.is_admin,
            SkillLibrary::Bot => state
                .owned_bot(view.bot.unwrap_or_default(), account.id)
                .is_some(),
        };
        if !allowed {
            return Err(ApiError::forbidden(
                "only the Admin removes from the Space's library, and a Bot's owner from that Bot's",
            ));
        }
        // A script rule names the skill it approves; once the skill is gone
        // the rule can never match, so it leaves in the same append.
        let rule_drafts = state
            .rules
            .iter()
            .filter(|rule| rule.skill == Some(skill))
            .map(|rule| {
                EventDraft::new(
                    EventKind::RuleRemoved,
                    Author::User(account.id),
                    json!({"rule": rule.rule, "bot": rule.bot, "user": account.id}),
                )
                .acting(account.id)
            })
            .collect::<Vec<_>>();
        (view, rule_drafts)
    };
    let result = serde_json::to_value(SkillRemoveResult {
        skill,
        name: view.name.clone(),
    })
    .map_err(json_error)?;
    let draft = EventDraft::new(
        EventKind::SkillRemoved,
        Author::User(account.id),
        json!({
            "skill": skill,
            // A Space skill's removal is every member's; a Bot's stays its
            // owner's.
            "library": view.library,
        }),
    );
    let mut drafts = Vec::with_capacity(1 + rule_drafts.len());
    drafts.extend(rule_drafts);
    drafts.push(draft);
    let appended = append(
        context.core.store,
        account.id,
        command_id,
        fingerprint,
        drafts,
        Some(result.clone()),
        None,
    )
    .await?;
    if appended.existing {
        return recorded_outcome(context.core.store, command_id).await;
    }
    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: Vec::new(),
        events: appended.events,
    })
}

/// Lets a Bot use a skill, or stops it.
pub(super) async fn bot_skill(
    context: &SkillEnv<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    bot: Id,
    skill: Id,
    enabled: bool,
) -> Result<Outcome, ApiError> {
    if let Some(outcome) =
        replay_owned(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    let _library = context.core.locks.library().await;
    if let Some(outcome) =
        replay_owned(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    let (skill_view, unchanged) = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let view = state
            .owned_bot(bot, account.id)
            .ok_or_else(|| ApiError::not_found("no such Bot"))?;
        let already = view.skills.contains(&skill);
        if !enabled && !already {
            return Err(ApiError::invalid_argument(
                "the Bot does not use this skill",
            ));
        }
        let skill_view = state
            .skill(skill)
            .cloned()
            .ok_or_else(|| ApiError::not_found("no such skill"))?;
        if skill_view.library == SkillLibrary::Bot && skill_view.bot != Some(bot) {
            return Err(ApiError::forbidden(
                "a Bot enables only its own skills and the Space's",
            ));
        }
        if enabled
            && !already
            && state
                .skills_of(bot)
                .iter()
                .any(|other| other.name == skill_view.name)
        {
            return Err(ApiError::invalid_argument(
                "the Bot already has a skill under this name",
            ));
        }
        (skill_view, already == enabled)
    };
    let result = serde_json::to_value(BotSkillResult {
        bot,
        skill,
        name: skill_view.name.clone(),
        enabled,
    })
    .map_err(json_error)?;
    if unchanged {
        // The Bot already stands as asked; the answer is recorded so a retry
        // cannot turn into a second change.
        context
            .core
            .store
            .record_command_result(command_id, &fingerprint, account.id, result.clone())
            .await
            .map_err(store_error)?;
        if let Some(outcome) =
            replay_owned(context.core.store, command_id, &fingerprint, account).await?
        {
            return Ok(outcome);
        }
        return Ok(Outcome {
            committed: None,
            result,
            queued: Vec::new(),
            events: Vec::new(),
        });
    }
    let (kind, data) = if enabled {
        (
            EventKind::BotSkillEnabled,
            json!({ "bot": bot, "skill": skill }),
        )
    } else {
        (
            EventKind::BotSkillDisabled,
            json!({ "bot": bot, "skill": skill }),
        )
    };
    let draft = EventDraft::new(kind, Author::User(account.id), data);
    let appended = append(
        context.core.store,
        account.id,
        command_id,
        fingerprint,
        vec![draft],
        Some(result.clone()),
        None,
    )
    .await?;
    if appended.existing {
        return recorded_outcome(context.core.store, command_id).await;
    }
    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: Vec::new(),
        events: appended.events,
    })
}
