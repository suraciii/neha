//! The Skill commands: library documents, their scripts, and Bot enablement.
//!
//! A Skill belongs to the Space or one Bot. Its scripts live in Blobs while
//! the record keeps their digests, and removing a Skill clears every Bot's
//! enabled reference. The command handlers own those rules; Run context
//! loading reads the resulting projection.

use neha::id::Id;
use neha::record::{Author, EventDraft, EventKind, SkillLibrary, SkillScript, valid_script_name};
use neha::surface::SkillAdd;
use serde_json::{Value, json};

use crate::identity::Account;
use crate::server::ApiError;
use crate::state::State;

use super::{
    CommandContext, Outcome, append, json_error, recorded_outcome, replay_owned, store_error,
};

/// The largest script a skill carries.
const MAX_SKILL_SCRIPT_BYTES: usize = 64 * 1024;
/// The most scripts a skill carries.
const MAX_SKILL_SCRIPTS: usize = 16;

/// Adds a skill to the Space's library or to a Bot's.
///
/// The Space parses the `SKILL.md` itself, so the Agent Skills rules hold
/// whatever client sent the document; the scripts go to the File store and
/// only their digests enter the record.
pub(super) async fn skill_add(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    arguments: SkillAdd,
) -> Result<Outcome, ApiError> {
    if let Some(outcome) = replay_owned(context.store, command_id, &fingerprint, account).await? {
        return Ok(outcome);
    }
    // One change to a library at a time: the checks below and the append must
    // not interleave with another client's. A retry of this same command may
    // have finished while this one waited, so ask again under the lock.
    let _library = context.library.lock().await;
    if let Some(outcome) = replay_owned(context.store, command_id, &fingerprint, account).await? {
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
    if arguments.scripts.len() > MAX_SKILL_SCRIPTS {
        return Err(ApiError::invalid_argument(format!(
            "a skill carries at most {MAX_SKILL_SCRIPTS} scripts"
        )));
    }
    // Every check that can refuse the skill comes before the first byte is
    // stored, so a refused add leaves no orphan in the File store.
    let mut named = Vec::with_capacity(arguments.scripts.len());
    let mut seen = std::collections::HashSet::new();
    for script in arguments.scripts {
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
        named.push(script);
    }
    let (allowed, taken) = {
        let state = context
            .state
            .lock()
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
    let mut scripts = Vec::with_capacity(named.len());
    for script in named {
        let sha256 = context.blobs.put(script.content.as_bytes()).await?;
        scripts.push(SkillScript {
            name: script.name,
            sha256,
        });
    }
    let skill = Id::new();
    let result = json!({
        "skill": skill,
        "library": arguments.library,
        "bot": arguments.bot,
        "name": document.name,
        "description": document.description,
        "scripts": scripts.iter().map(|script| script.name.as_str()).collect::<Vec<_>>(),
    });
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
        context.store,
        context.state,
        command_id,
        fingerprint,
        vec![draft],
        Some(result.clone()),
        None,
    )
    .await?;
    if appended.existing {
        return recorded_outcome(context.store, command_id).await;
    }
    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: Vec::new(),
        events: appended.events,
    })
}

/// Lists the skills the caller may see: one owned Bot's enabled skills, or
/// the Space's library and the libraries of the caller's Bots.
pub(super) fn skills_list(state: &State, user: Id, bot: Option<Id>) -> Result<Value, ApiError> {
    let listed: Vec<&crate::state::SkillView> = match bot {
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
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    skill: Id,
) -> Result<Outcome, ApiError> {
    if let Some(outcome) = replay_owned(context.store, command_id, &fingerprint, account).await? {
        return Ok(outcome);
    }
    let _library = context.library.lock().await;
    if let Some(outcome) = replay_owned(context.store, command_id, &fingerprint, account).await? {
        return Ok(outcome);
    }
    let view = {
        let state = context
            .state
            .lock()
            .map_err(|_| ApiError::internal("state lock"))?;
        let view = state
            .skill(skill)
            .cloned()
            .ok_or_else(|| ApiError::not_found("no such skill"))?;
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
        view
    };
    let result = json!({ "skill": skill, "name": view.name });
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
    let appended = append(
        context.store,
        context.state,
        command_id,
        fingerprint,
        vec![draft],
        Some(result.clone()),
        None,
    )
    .await?;
    if appended.existing {
        return recorded_outcome(context.store, command_id).await;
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
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    bot: Id,
    skill: Id,
    enabled: bool,
) -> Result<Outcome, ApiError> {
    if let Some(outcome) = replay_owned(context.store, command_id, &fingerprint, account).await? {
        return Ok(outcome);
    }
    let _library = context.library.lock().await;
    if let Some(outcome) = replay_owned(context.store, command_id, &fingerprint, account).await? {
        return Ok(outcome);
    }
    let (skill_view, unchanged) = {
        let state = context
            .state
            .lock()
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
    let result = json!({
        "bot": bot,
        "skill": skill,
        "name": skill_view.name,
        "enabled": enabled,
    });
    if unchanged {
        // The Bot already stands as asked; the answer is recorded so a retry
        // cannot turn into a second change.
        context
            .store
            .record_command_result(command_id, &fingerprint, result.clone())
            .await
            .map_err(store_error)?;
        if let Some(outcome) =
            replay_owned(context.store, command_id, &fingerprint, account).await?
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
        context.store,
        context.state,
        command_id,
        fingerprint,
        vec![draft],
        Some(result.clone()),
        None,
    )
    .await?;
    if appended.existing {
        return recorded_outcome(context.store, command_id).await;
    }
    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: Vec::new(),
        events: appended.events,
    })
}
