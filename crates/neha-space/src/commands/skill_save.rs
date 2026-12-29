//! Conversation-saved Skills: drafts, undo snapshots, Cards, and commands.
//!
//! The `skill_save` tool stages a draft and a Card; this module owns what a
//! draft and its undo snapshot hold, how both are validated, the Cards that
//! report each state, and the commands that confirm, dismiss, show, or undo a
//! save. It also holds the shared target and save planning both the tool path
//! and the commands run.

use std::collections::BTreeMap;

use neha::id::Id;
use neha::record::{
    Author, CardData, EventDraft, EventKind, MAX_SKILL_BODY_BYTES,
    MAX_SKILL_SAVE_DESCRIPTION_CHARS, MAX_SKILL_SAVE_STEP_CHARS, MAX_SKILL_SAVE_SUMMARY_STEPS,
    MAX_SKILL_SAVE_TITLE_CHARS, SKILL_SAVE_CARD_KIND, SkillAdded, SkillFile, SkillLibrary,
    SkillSaveCardReference, SkillSaveCardState, SkillSaveReason, SkillScript,
};
use neha::seq::Seq;
use neha::surface::{SkillAddScript, SkillDraftConfirm, SkillDraftDismiss, SkillSaveUndo};
use neha::template::{TemplateSecretSeverity, scan_secret_text};
use neha_blob::blobs::Blobs;
use neha_record::conversation::drafts::MessageDraft;
use neha_record::state::{ScriptSafetyRecord, SkillView, State, skills as skill_lifecycle};
use neha_record_sql::store::ProjectedStore;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::error::ApiError;
use crate::identity::Account;
use neha_space_api::responses::{
    SkillDraftConfirmResult, SkillDraftDismissResult, SkillDraftScriptView, SkillDraftView,
    SkillSaveUndoResult,
};

use super::skill::{store_scripts, validate_scripts};
use super::{
    Outcome, SkillEnv, append, ensure_result_size, json_error, recorded_outcome, replay_owned,
    store_error,
};

/// The one version of the draft and snapshot blob documents.
const BLOB_VERSION: u32 = 1;

/// The most bytes one serialized draft blob may hold.
///
/// The fields themselves are bounded (a 64 KiB body, at most 16 scripts of
/// 64 KiB each); JSON escapes control characters, so the serialized form may
/// be several times the raw text. The bound only refuses a blob that could
/// not have come from a validated draft.
const MAX_DRAFT_BYTES: usize = 8 * 1024 * 1024;

/// The most bytes one serialized snapshot blob may hold; a snapshot keeps the
/// saved and, after an update, the previous contents.
const MAX_SNAPSHOT_BYTES: usize = 16 * 1024 * 1024;

/// The Messages one scan page reads, the same page size the Bot template
/// draft lookup uses.
const MESSAGES_PER_PAGE: usize = 200;

/// The one sentence a refused `skill_save` call reads.
pub(crate) const GATE_REFUSAL: &str = "a Skill can only be saved by a Bot's owner in their 1:1 \
                                     Chat on an attended Run";

/// One script a draft, a snapshot, or a save plan carries.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SkillScriptInput {
    /// The script's file name within the Skill, one path component.
    pub name: String,
    /// The script's text.
    pub content: String,
}

/// How a save call supplies its confirmation-step preview.
pub(crate) enum SkillSummaryInput {
    /// Derive three to five steps from the body.
    Missing,
    /// The caller named steps, which must be three to five.
    Given(Vec<String>),
    /// The steps a stored draft already carries; zero to five.
    Resolved(Vec<String>),
}

/// One Skill save after every field check and credential scan.
#[derive(Clone, Debug)]
pub(crate) struct ValidatedSkill {
    pub(crate) name: String,
    pub(crate) title: String,
    pub(crate) description: String,
    pub(crate) body: String,
    pub(crate) summary_steps: Vec<String>,
    pub(crate) scripts: Vec<SkillScriptInput>,
}

/// The draft blob a pending or quiet `skill_save` leaves in the File store.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SkillSaveDraft {
    /// The one version of the draft document.
    pub version: u32,
    /// The Bot whose owner asked for the save.
    pub bot: Id,
    /// The Chat the Card appears in.
    pub chat: Id,
    /// The User the Bot acted for.
    pub acting: Id,
    /// The Run that staged the draft; absent for a command.
    pub run: Option<Id>,
    /// Whether the Skill belongs to the Bot or to the Space.
    pub scope: SkillLibrary,
    /// The valid Skill name.
    pub name: String,
    /// The title the Card shows; a confirmation may replace it.
    pub title: String,
    /// The one-line purpose the Card shows; a confirmation may replace it.
    pub description: String,
    /// The full procedure the save would store.
    pub body: String,
    /// The bounded steps the Card previews.
    #[serde(default)]
    pub summary_steps: Vec<String>,
    /// The scripts the save would store.
    #[serde(default)]
    pub scripts: Vec<SkillScriptInput>,
    /// Why the Card asked for confirmation; empty for a quiet save.
    pub reasons: Vec<SkillSaveReason>,
}

/// The undo snapshot blob a saved `skill_save` Card names.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SkillSaveSnapshot {
    /// The one version of the snapshot document.
    pub version: u32,
    /// The Skill the save created or updated.
    pub skill: Id,
    /// The library that holds the Skill.
    pub library: SkillLibrary,
    /// The Bot's library, when it is a Bot's.
    pub bot: Option<Id>,
    /// The Skill's name.
    pub name: String,
    /// The User the Bot acted for.
    pub acting: Id,
    /// The Chat the Card appeared in.
    pub chat: Id,
    /// The digest of the draft the save confirmed.
    pub draft: String,
    /// Whether the save created the Skill rather than updating one.
    pub created: bool,
    /// The title the save recorded.
    pub title: String,
    /// The description the save recorded.
    pub description: String,
    /// The contents the save wrote.
    pub saved: SkillSnapshotContent,
    /// The contents the save replaced, on an update; absent on a creation.
    #[serde(default)]
    pub previous: Option<SkillSnapshotContent>,
}

/// One version of a Skill's document and script records, kept by a snapshot.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SkillSnapshotContent {
    /// What the Skill did and when to use it.
    pub description: String,
    /// The body of its `SKILL.md`, without frontmatter.
    pub body: String,
    /// The scripts it carried, by digest and safety metadata.
    pub scripts: Vec<SkillScript>,
}

/// What one save writes, resolved from the current projection.
pub(crate) struct SkillTarget {
    /// The existing Skill's identifier, or a fresh one for a creation.
    pub(crate) skill: Id,
    /// The library that holds the Skill.
    pub(crate) library: SkillLibrary,
    /// The Bot's library, when it is a Bot's.
    pub(crate) bot: Option<Id>,
    /// Whether the save replaces an existing Skill.
    pub(crate) updated: bool,
    /// Whether the save also enables a newly created Skill for the Bot.
    pub(crate) enable_bot: bool,
    /// The contents the save replaces, on an update.
    pub(crate) previous: Option<SkillSnapshotContent>,
    /// The existing scripts whose safety metadata is preserved.
    pub(crate) existing_scripts: Vec<SkillScript>,
    /// The immutable safety history the existing Skill carries.
    pub(crate) history: BTreeMap<String, ScriptSafetyRecord>,
    /// The reference files the Skill keeps.
    pub(crate) references: Vec<SkillFile>,
    /// The asset files the Skill keeps.
    pub(crate) assets: Vec<SkillFile>,
    /// The package that brought the Skill, when one did.
    pub(crate) plugin: Option<Id>,
}

/// One resolved save: the snapshot, its digest, and the events that write it.
pub(crate) struct SkillSavePlan {
    pub(crate) skill: Id,
    pub(crate) library: SkillLibrary,
    pub(crate) updated: bool,
    pub(crate) title: String,
    pub(crate) description: String,
    pub(crate) snapshot: SkillSaveSnapshot,
    pub(crate) snapshot_digest: String,
    pub(crate) skill_event: EventDraft,
    pub(crate) enable_event: Option<EventDraft>,
}

/// Validates every field of one save, scans it for hard-blocked credentials,
/// and returns the normalized document a save plan uses.
pub(crate) fn validate_skill_fields(
    instructions_only: bool,
    name: &str,
    title: &str,
    description: &str,
    body: &str,
    summary: SkillSummaryInput,
    scripts: Vec<SkillScriptInput>,
) -> Result<ValidatedSkill, ApiError> {
    if !SkillAdded::valid_name(name) || name.contains("--") {
        return Err(ApiError::invalid_argument(
            "a Skill name is 1 to 64 lowercase letters, digits, or single inner hyphens",
        ));
    }
    let title = normalize_text(title, MAX_SKILL_SAVE_TITLE_CHARS, "a Skill title")?;
    let description = normalize_text(
        description,
        MAX_SKILL_SAVE_DESCRIPTION_CHARS,
        "a Skill description",
    )?;
    let body = body.replace("\r\n", "\n");
    if body.trim().is_empty() {
        return Err(ApiError::invalid_argument("a Skill body is empty"));
    }
    if body.len() > MAX_SKILL_BODY_BYTES {
        return Err(ApiError::invalid_argument(format!(
            "a Skill body is at most {MAX_SKILL_BODY_BYTES} bytes"
        )));
    }
    // The document the Space would store must parse back to the exact fields:
    // the renderer normalizes the description and line endings, so a field
    // that survives this check is one `SKILL.md` can hold.
    let document = crate::skills::render_document(name, &description, &body);
    let parsed = crate::skills::parse(&document).map_err(|_| {
        ApiError::invalid_argument("the Skill document could not be built from its fields")
    })?;
    if parsed.name != name || parsed.description != description || parsed.body != body {
        return Err(ApiError::invalid_argument(
            "the Skill document could not be built from its fields",
        ));
    }
    if instructions_only && !scripts.is_empty() {
        return Err(ApiError::invalid_argument(
            "this Space treats skills as instructions only, so a Skill cannot carry scripts",
        ));
    }
    let named = validate_scripts(
        scripts
            .iter()
            .map(|script| SkillAddScript {
                name: script.name.clone(),
                content: script.content.clone(),
            })
            .collect(),
    )?;
    let scripts = named
        .into_iter()
        .map(|script| SkillScriptInput {
            name: script.name,
            content: script.content,
        })
        .collect::<Vec<_>>();
    let summary_steps = match summary {
        SkillSummaryInput::Missing => derive_summary_steps(&body),
        SkillSummaryInput::Given(steps) => {
            if !(3..=MAX_SKILL_SAVE_SUMMARY_STEPS).contains(&steps.len()) {
                return Err(ApiError::invalid_argument(format!(
                    "a Skill carries 3 to {MAX_SKILL_SAVE_SUMMARY_STEPS} summary steps when it names them"
                )));
            }
            normalize_steps(steps, true)?
        }
        SkillSummaryInput::Resolved(steps) => normalize_steps(steps, false)?,
    };
    scan_hard_blocks(name, &title, &description, &body, &summary_steps, &scripts)?;
    Ok(ValidatedSkill {
        name: name.to_owned(),
        title,
        description,
        body,
        summary_steps,
        scripts,
    })
}

/// Checks a stored draft's fields, reasons, and credential scan.
pub(crate) fn validate_draft(draft: &SkillSaveDraft) -> Result<(), ApiError> {
    if draft.version != BLOB_VERSION {
        return Err(ApiError::invalid_argument(
            "the Skill draft has an unknown version",
        ));
    }
    validate_skill_fields(
        false,
        &draft.name,
        &draft.title,
        &draft.description,
        &draft.body,
        SkillSummaryInput::Resolved(draft.summary_steps.clone()),
        draft.scripts.clone(),
    )?;
    validate_draft_reasons(draft.scope, &draft.scripts, &draft.reasons)
}

/// Checks that a draft names exactly the confirmation reasons its shape implies.
fn validate_draft_reasons(
    scope: SkillLibrary,
    scripts: &[SkillScriptInput],
    reasons: &[SkillSaveReason],
) -> Result<(), ApiError> {
    for (index, reason) in reasons.iter().enumerate() {
        if reasons[..index].contains(reason) {
            return Err(ApiError::invalid_argument(
                "a Skill draft's reasons do not repeat",
            ));
        }
    }
    let names_scripts = reasons.contains(&SkillSaveReason::Scripts);
    if names_scripts != !scripts.is_empty() {
        return Err(ApiError::invalid_argument(
            "a Skill draft names the scripts reason exactly when it carries scripts",
        ));
    }
    let names_space = reasons.contains(&SkillSaveReason::Space);
    if names_space != (scope == SkillLibrary::Space) {
        return Err(ApiError::invalid_argument(
            "a Skill draft names the space reason exactly for the Space's library",
        ));
    }
    Ok(())
}

/// Checks a stored snapshot's digests, bounds, and contents.
pub(crate) fn validate_snapshot(snapshot: &SkillSaveSnapshot) -> Result<(), ApiError> {
    if snapshot.version != BLOB_VERSION {
        return Err(ApiError::internal(
            "the Skill save snapshot has an unknown version",
        ));
    }
    if !neha::file::is_sha256(&snapshot.draft) {
        return Err(ApiError::internal("the Skill save snapshot names no draft"));
    }
    if snapshot.created != snapshot.previous.is_none() {
        return Err(ApiError::internal(
            "the Skill save snapshot disagrees with its previous contents",
        ));
    }
    match (snapshot.library, snapshot.bot) {
        (SkillLibrary::Bot, Some(_)) | (SkillLibrary::Space, None) => {}
        _ => {
            return Err(ApiError::internal(
                "the Skill save snapshot names the wrong library",
            ));
        }
    }
    if !SkillAdded::valid_name(&snapshot.name) || snapshot.name.contains("--") {
        return Err(ApiError::internal(
            "the Skill save snapshot names an invalid Skill",
        ));
    }
    let title = snapshot.title.trim();
    if title.is_empty()
        || title.chars().count() > MAX_SKILL_SAVE_TITLE_CHARS
        || snapshot.title.chars().any(char::is_control)
    {
        return Err(ApiError::internal(
            "the Skill save snapshot names an invalid title",
        ));
    }
    validate_snapshot_content(snapshot, &snapshot.saved)?;
    if let Some(previous) = &snapshot.previous {
        validate_snapshot_content(snapshot, previous)?;
    }
    if snapshot.description != snapshot.saved.description {
        return Err(ApiError::internal(
            "the Skill save snapshot disagrees with its saved description",
        ));
    }
    Ok(())
}

/// Checks one saved or previous content block against the Skill event rules.
fn validate_snapshot_content(
    snapshot: &SkillSaveSnapshot,
    content: &SkillSnapshotContent,
) -> Result<(), ApiError> {
    SkillAdded {
        skill: snapshot.skill,
        library: snapshot.library,
        bot: snapshot.bot,
        name: snapshot.name.clone(),
        description: content.description.clone(),
        body: content.body.clone(),
        scripts: content.scripts.clone(),
        references: Vec::new(),
        assets: Vec::new(),
        plugin: None,
    }
    .validate()
    .map_err(|error| ApiError::internal(error.to_string()))
}

/// Stores one validated draft under its digest.
pub(crate) async fn store_draft(blobs: &Blobs, draft: &SkillSaveDraft) -> Result<String, ApiError> {
    let bytes = serde_json::to_vec(draft).map_err(json_error)?;
    if bytes.len() > MAX_DRAFT_BYTES {
        return Err(ApiError::invalid_argument(
            "the Skill draft is too large to store",
        ));
    }
    Ok(blobs.put_slice(&bytes).await?)
}

/// Stores one validated snapshot under its digest.
pub(crate) async fn store_snapshot(
    blobs: &Blobs,
    snapshot: &SkillSaveSnapshot,
) -> Result<String, ApiError> {
    let bytes = serde_json::to_vec(snapshot).map_err(json_error)?;
    if bytes.len() > MAX_SNAPSHOT_BYTES {
        return Err(ApiError::internal(
            "the Skill save snapshot is too large to store",
        ));
    }
    Ok(blobs.put_slice(&bytes).await?)
}

/// Reads one stored draft and checks its digest and bytes.
pub(crate) async fn read_draft(blobs: &Blobs, digest: &str) -> Result<SkillSaveDraft, ApiError> {
    let bytes = read_blob(
        blobs,
        digest,
        MAX_DRAFT_BYTES,
        "no such Skill draft",
        "Skill draft",
    )
    .await?;
    serde_json::from_slice(&bytes)
        .map_err(|_| ApiError::internal("the stored Skill draft is not valid"))
}

/// Reads one stored snapshot and checks its digest and bytes.
pub(crate) async fn read_snapshot(
    blobs: &Blobs,
    digest: &str,
) -> Result<SkillSaveSnapshot, ApiError> {
    let bytes = read_blob(
        blobs,
        digest,
        MAX_SNAPSHOT_BYTES,
        "no such Skill save snapshot",
        "Skill save snapshot",
    )
    .await?;
    serde_json::from_slice(&bytes)
        .map_err(|_| ApiError::internal("the stored Skill save snapshot is not valid"))
}

/// Reads one content-addressed blob, bounded and checked against its digest.
async fn read_blob(
    blobs: &Blobs,
    digest: &str,
    maximum: usize,
    missing: &'static str,
    what: &'static str,
) -> Result<Vec<u8>, ApiError> {
    if !neha::file::is_sha256(digest) {
        return Err(ApiError::not_found(missing));
    }
    let bytes = match blobs.get(digest).await {
        Ok(bytes) => bytes,
        Err(error) if error.is_missing() => return Err(ApiError::not_found(missing)),
        Err(error) => return Err(error.into()),
    };
    if bytes.len() > maximum || neha::blob::digest(&bytes) != digest {
        return Err(ApiError::internal(format!(
            "the stored {what} does not match its record"
        )));
    }
    Ok(bytes)
}

/// Resolves what a save for one name writes, refusing every scene that may
/// not write it.
pub(crate) fn target_for_save(
    state: &State,
    acting: Id,
    bot: Id,
    scope: SkillLibrary,
    name: &str,
) -> Result<SkillTarget, ApiError> {
    let Some(user) = state.users.get(&acting) else {
        return Err(ApiError::forbidden(
            "this account is not a User of the Space",
        ));
    };
    if scope == SkillLibrary::Space && !user.is_admin() {
        return Err(ApiError::forbidden(
            "only the Space's Admin adds a skill to the Space's library",
        ));
    }
    if state.owned_bot(bot, acting).is_none() {
        return Err(ApiError::forbidden(
            "only the Bot's owner saves a skill for it",
        ));
    }
    let target_bot = (scope == SkillLibrary::Bot).then_some(bot);
    if let Some(existing) = state
        .skills
        .iter()
        .find(|view| view.library == scope && view.bot == target_bot && view.name == name)
    {
        if existing.plugin.is_some() {
            return Err(ApiError::forbidden(
                "a package's skill is changed by updating or removing its package",
            ));
        }
        return Ok(SkillTarget {
            skill: existing.id,
            library: existing.library,
            bot: existing.bot,
            updated: true,
            enable_bot: false,
            previous: Some(SkillSnapshotContent {
                description: existing.description.clone(),
                body: existing.body.clone(),
                scripts: existing.scripts.clone(),
            }),
            existing_scripts: existing.scripts.clone(),
            history: existing.script_safety_history.clone(),
            references: existing.references.clone(),
            assets: existing.assets.clone(),
            plugin: existing.plugin,
        });
    }
    // A Bot shows one Skill under each name: creating its own Skill named like
    // one it already enables would make its Skill list ambiguous.
    if scope == SkillLibrary::Bot && state.skills_of(bot).iter().any(|view| view.name == name) {
        return Err(ApiError::invalid_argument(
            "the Bot already has a skill under this name; choose another name",
        ));
    }
    Ok(SkillTarget {
        skill: Id::new(),
        library: scope,
        bot: target_bot,
        updated: false,
        enable_bot: scope == SkillLibrary::Bot,
        previous: None,
        existing_scripts: Vec::new(),
        history: BTreeMap::new(),
        references: Vec::new(),
        assets: Vec::new(),
        plugin: None,
    })
}

/// Stores the scripts and the undo snapshot and builds the events one save
/// writes. Every refusal happens before the snapshot is stored.
pub(crate) async fn build_plan(
    blobs: &Blobs,
    target: SkillTarget,
    validated: ValidatedSkill,
    acting: Id,
    chat: Id,
    draft_digest: &str,
) -> Result<SkillSavePlan, ApiError> {
    let inputs = validated
        .scripts
        .iter()
        .map(|script| SkillAddScript {
            name: script.name.clone(),
            content: script.content.clone(),
        })
        .collect::<Vec<_>>();
    let mut scripts = store_scripts(blobs, inputs).await?;
    if target.updated {
        neha::record::preserve_script_safety_metadata(&target.existing_scripts, &mut scripts);
        skill_lifecycle::apply_script_safety_history(&target.history, &mut scripts);
        let next_history_len = skill_lifecycle::script_safety_history_len_after(
            &target.history,
            &target.existing_scripts,
            &scripts,
        );
        if next_history_len > skill_lifecycle::MAX_SCRIPT_SAFETY_HISTORY_ENTRIES
            && next_history_len > target.history.len()
        {
            return Err(ApiError::invalid_argument(format!(
                "skill '{}' exceeds the maximum of {} protected script safety history entries",
                validated.name,
                skill_lifecycle::MAX_SCRIPT_SAFETY_HISTORY_ENTRIES
            )));
        }
    }
    let snapshot = SkillSaveSnapshot {
        version: BLOB_VERSION,
        skill: target.skill,
        library: target.library,
        bot: target.bot,
        name: validated.name.clone(),
        acting,
        chat,
        draft: draft_digest.to_owned(),
        created: !target.updated,
        title: validated.title.clone(),
        description: validated.description.clone(),
        saved: SkillSnapshotContent {
            description: validated.description.clone(),
            body: validated.body.clone(),
            scripts: scripts.clone(),
        },
        previous: target.previous.clone(),
    };
    validate_snapshot(&snapshot)?;
    let snapshot_digest = store_snapshot(blobs, &snapshot).await?;
    let skill_event = if target.updated {
        skill_updated_draft(
            &target,
            acting,
            &validated.name,
            &validated.description,
            &validated.body,
            &scripts,
        )
    } else {
        skill_added_draft(
            &target,
            acting,
            &validated.name,
            &validated.description,
            &validated.body,
            &scripts,
        )
    };
    let enable_event = match (target.enable_bot, target.bot) {
        (true, Some(bot)) => Some(bot_skill_enabled_draft(bot, target.skill, acting)),
        _ => None,
    };
    Ok(SkillSavePlan {
        skill: target.skill,
        library: target.library,
        updated: target.updated,
        title: validated.title,
        description: validated.description,
        snapshot,
        snapshot_digest,
        skill_event,
        enable_event,
    })
}

/// Builds the `SkillAdded` event a creation writes.
fn skill_added_draft(
    target: &SkillTarget,
    acting: Id,
    name: &str,
    description: &str,
    body: &str,
    scripts: &[SkillScript],
) -> EventDraft {
    let mut data = json!({
        "skill": target.skill,
        "library": target.library,
        "bot": target.bot,
        "name": name,
        "description": description,
        "body": body,
        "scripts": scripts,
    });
    // A version-1 `SkillAdded` cannot carry the supplementary keys at all.
    if !target.references.is_empty() {
        data["references"] = json!(&target.references);
    }
    if !target.assets.is_empty() {
        data["assets"] = json!(&target.assets);
    }
    if let Some(plugin) = target.plugin {
        data["plugin"] = json!(plugin);
    }
    let draft = EventDraft::new(EventKind::SkillAdded, Author::User(acting), data);
    if has_script_safety_metadata(scripts) {
        draft.at_version(3)
    } else {
        draft
    }
}

/// Builds the `SkillUpdated` event an update writes.
fn skill_updated_draft(
    target: &SkillTarget,
    acting: Id,
    name: &str,
    description: &str,
    body: &str,
    scripts: &[SkillScript],
) -> EventDraft {
    let data = json!({
        "skill": target.skill,
        "library": target.library,
        "bot": target.bot,
        "name": name,
        "description": description,
        "body": body,
        "scripts": scripts,
        "references": &target.references,
        "assets": &target.assets,
        "plugin": target.plugin,
    });
    let draft = EventDraft::new(EventKind::SkillUpdated, Author::User(acting), data);
    if has_script_safety_metadata(scripts) {
        draft.at_version(3)
    } else {
        draft
    }
}

/// Whether any script carries safety metadata that needs event version 3.
fn has_script_safety_metadata(scripts: &[SkillScript]) -> bool {
    scripts.iter().any(|script| {
        script.external_read
            || script.always_ask
            || script.read_only
            || script.outgoing_draft.is_some()
    })
}

/// Builds the `BotSkillEnabled` event a created Bot Skill writes.
fn bot_skill_enabled_draft(bot: Id, skill: Id, acting: Id) -> EventDraft {
    EventDraft::new(
        EventKind::BotSkillEnabled,
        Author::User(acting),
        json!({"bot": bot, "skill": skill}),
    )
}

/// Builds the pending confirmation Card one staged draft shows.
pub(crate) fn pending_card(
    draft: &SkillSaveDraft,
    draft_digest: &str,
    updated: bool,
) -> Result<SkillSaveCardReference, ApiError> {
    let reference = SkillSaveCardReference {
        state: SkillSaveCardState::Pending,
        draft: draft_digest.to_owned(),
        name: draft.name.clone(),
        title: draft.title.clone(),
        description: draft.description.clone(),
        summary_steps: draft.summary_steps.clone(),
        scope: draft.scope,
        script_names: draft
            .scripts
            .iter()
            .map(|script| script.name.clone())
            .collect(),
        reasons: draft.reasons.clone(),
        skill: None,
        updated,
        snapshot: None,
    };
    reference
        .validate()
        .map_err(|error| ApiError::internal(error.to_string()))?;
    Ok(reference)
}

/// Builds the saved Card one completed save writes.
pub(crate) fn saved_card(
    draft: &SkillSaveDraft,
    draft_digest: &str,
    plan: &SkillSavePlan,
) -> Result<SkillSaveCardReference, ApiError> {
    let reference = SkillSaveCardReference {
        state: SkillSaveCardState::Saved,
        draft: draft_digest.to_owned(),
        name: plan.snapshot.name.clone(),
        title: plan.title.clone(),
        description: plan.description.clone(),
        summary_steps: draft.summary_steps.clone(),
        scope: plan.library,
        script_names: plan
            .snapshot
            .saved
            .scripts
            .iter()
            .map(|script| script.name.clone())
            .collect(),
        reasons: draft.reasons.clone(),
        skill: Some(plan.skill),
        updated: plan.updated,
        snapshot: Some(plan.snapshot_digest.clone()),
    };
    reference
        .validate()
        .map_err(|error| ApiError::internal(error.to_string()))?;
    Ok(reference)
}

/// Builds the closed Card that replaces or dismisses an earlier draft.
fn closed_card(
    draft: &SkillSaveDraft,
    draft_digest: &str,
    state: SkillSaveCardState,
) -> Result<SkillSaveCardReference, ApiError> {
    let reference = SkillSaveCardReference {
        state,
        draft: draft_digest.to_owned(),
        name: draft.name.clone(),
        title: draft.title.clone(),
        description: draft.description.clone(),
        summary_steps: draft.summary_steps.clone(),
        scope: draft.scope,
        script_names: draft
            .scripts
            .iter()
            .map(|script| script.name.clone())
            .collect(),
        reasons: draft.reasons.clone(),
        skill: None,
        updated: false,
        snapshot: None,
    };
    reference
        .validate()
        .map_err(|error| ApiError::internal(error.to_string()))?;
    Ok(reference)
}

/// Builds the Card that marks an earlier pending draft replaced by a newer one.
pub(crate) fn replaced_card(
    old: &SkillSaveCardReference,
) -> Result<SkillSaveCardReference, ApiError> {
    let reference = SkillSaveCardReference {
        state: SkillSaveCardState::Replaced,
        draft: old.draft.clone(),
        name: old.name.clone(),
        title: old.title.clone(),
        description: old.description.clone(),
        summary_steps: old.summary_steps.clone(),
        scope: old.scope,
        script_names: old.script_names.clone(),
        reasons: old.reasons.clone(),
        skill: None,
        updated: false,
        snapshot: None,
    };
    reference
        .validate()
        .map_err(|error| ApiError::internal(error.to_string()))?;
    Ok(reference)
}

/// Builds the Card that closes one dismissed draft.
pub(crate) fn dismissed_card(
    draft: &SkillSaveDraft,
    draft_digest: &str,
) -> Result<SkillSaveCardReference, ApiError> {
    closed_card(draft, draft_digest, SkillSaveCardState::Dismissed)
}

/// Builds the Card that reports one undone save.
pub(crate) fn undone_card(
    snapshot: &SkillSaveSnapshot,
    saved: Option<&SkillSaveCardReference>,
) -> Result<SkillSaveCardReference, ApiError> {
    let summary_steps = match saved {
        Some(saved) => saved.summary_steps.clone(),
        None => derive_summary_steps(&snapshot.saved.body),
    };
    let mut reasons = Vec::new();
    if !snapshot.saved.scripts.is_empty() {
        reasons.push(SkillSaveReason::Scripts);
    }
    if snapshot.library == SkillLibrary::Space {
        reasons.push(SkillSaveReason::Space);
    }
    let reference = SkillSaveCardReference {
        state: SkillSaveCardState::Undone,
        draft: snapshot.draft.clone(),
        name: snapshot.name.clone(),
        title: snapshot.title.clone(),
        description: snapshot.description.clone(),
        summary_steps,
        scope: snapshot.library,
        script_names: snapshot
            .saved
            .scripts
            .iter()
            .map(|script| script.name.clone())
            .collect(),
        reasons: saved.map_or(reasons, |saved| saved.reasons.clone()),
        skill: Some(snapshot.skill),
        updated: !snapshot.created,
        snapshot: None,
    };
    reference
        .validate()
        .map_err(|error| ApiError::internal(error.to_string()))?;
    Ok(reference)
}

/// Builds the Bot-authored MessageAdded draft one `skill_save` Card writes.
///
/// The Card text stays empty: the clients render the Card payload in the
/// reader's own language, so no language-specific prose enters the record.
pub(crate) fn card_message_draft(
    bot: Id,
    acting: Id,
    chat: Id,
    run: Option<Id>,
    reference: &SkillSaveCardReference,
) -> Result<EventDraft, ApiError> {
    let card = CardData {
        kind: SKILL_SAVE_CARD_KIND.to_owned(),
        file: None,
        input: Some(serde_json::to_value(reference).map_err(json_error)?),
        result: None,
        csp: None,
        server: None,
        permissions: None,
        question: None,
    };
    card.validate()
        .map_err(|error| ApiError::internal(error.to_string()))?;
    Ok(MessageDraft::bot_card(bot, acting, chat, Id::new(), String::new(), run, card).into_draft())
}

/// Scans every text field of one save for hard-blocked credentials.
fn scan_hard_blocks(
    name: &str,
    title: &str,
    description: &str,
    body: &str,
    summary_steps: &[String],
    scripts: &[SkillScriptInput],
) -> Result<(), ApiError> {
    let mut paths: Vec<String> = Vec::new();
    for (path, text) in [
        ("name", name),
        ("title", title),
        ("description", description),
        ("body", body),
    ] {
        collect_hard_block(&mut paths, path, text);
    }
    for (index, step) in summary_steps.iter().enumerate() {
        collect_hard_block(&mut paths, &format!("summary_steps[{index}]"), step);
    }
    for (index, script) in scripts.iter().enumerate() {
        collect_hard_block(&mut paths, &format!("scripts[{index}].name"), &script.name);
        collect_hard_block(
            &mut paths,
            &format!("scripts[{index}].content"),
            &script.content,
        );
    }
    if paths.is_empty() {
        return Ok(());
    }
    Err(ApiError::invalid_argument(format!(
        "the Skill contains credentials that cannot be saved; rewrite the hard-blocked text at {} \
         as a Vault reference and save it again",
        paths.join(", ")
    )))
}

/// Adds one field's path when its text holds a hard-blocked credential.
fn collect_hard_block(paths: &mut Vec<String>, path: &str, text: &str) {
    if scan_secret_text(path, text)
        .iter()
        .any(|hit| hit.severity == TemplateSecretSeverity::HardBlock)
        && !paths.iter().any(|existing| existing == path)
    {
        paths.push(path.to_owned());
    }
}

/// Normalizes one bounded printable text field, trimming its ends.
fn normalize_text(value: &str, max_chars: usize, what: &str) -> Result<String, ApiError> {
    let trimmed = value.trim();
    if trimmed.is_empty()
        || trimmed.chars().count() > max_chars
        || trimmed.chars().any(char::is_control)
    {
        return Err(ApiError::invalid_argument(format!(
            "{what} must be 1 to {max_chars} characters without control characters"
        )));
    }
    Ok(trimmed.to_owned())
}

/// Validates and normalizes a list of summary steps.
fn normalize_steps(steps: Vec<String>, require_three: bool) -> Result<Vec<String>, ApiError> {
    if steps.len() > MAX_SKILL_SAVE_SUMMARY_STEPS || (require_three && steps.len() < 3) {
        return Err(ApiError::invalid_argument(if require_three {
            format!(
                "a Skill carries 3 to {MAX_SKILL_SAVE_SUMMARY_STEPS} summary steps when it names them"
            )
        } else {
            format!("a Skill carries at most {MAX_SKILL_SAVE_SUMMARY_STEPS} summary steps")
        }));
    }
    steps
        .iter()
        .map(|step| normalize_text(step, MAX_SKILL_SAVE_STEP_CHARS, "a Skill summary step"))
        .collect()
}

/// Derives up to five readable steps from a Skill body's first non-empty lines.
pub(crate) fn derive_summary_steps(body: &str) -> Vec<String> {
    let mut steps = Vec::new();
    for raw in body.lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        let line = strip_list_marker(line);
        let line: String = line
            .chars()
            .filter(|character| !character.is_control())
            .collect();
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let step: String = line.chars().take(MAX_SKILL_SAVE_STEP_CHARS).collect();
        let step = step.trim_end().to_owned();
        if step.is_empty() {
            continue;
        }
        steps.push(step);
        if steps.len() == MAX_SKILL_SAVE_SUMMARY_STEPS {
            break;
        }
    }
    steps
}

/// Removes one common Markdown list marker from a line.
fn strip_list_marker(line: &str) -> &str {
    for marker in ["- ", "* ", "+ ", "• "] {
        if let Some(rest) = line.strip_prefix(marker) {
            return rest;
        }
    }
    let digits = line
        .find(|character: char| !character.is_ascii_digit())
        .unwrap_or(line.len());
    if digits > 0 {
        let rest = &line[digits..];
        if let Some(rest) = rest.strip_prefix(". ").or_else(|| rest.strip_prefix(") ")) {
            return rest;
        }
    }
    line
}

/// Returns the newest `skill_save` Card for one draft digest, whatever its
/// state; the newest Card in message order for a draft is its current state.
pub(crate) async fn latest_card_by_draft(
    store: &ProjectedStore,
    chat: Id,
    draft: &str,
) -> Result<Option<SkillSaveCardReference>, ApiError> {
    scan_cards(store, chat, |reference, _seen| reference.draft == draft).await
}

/// Returns the newest `skill_save` Card whose draft starts with one 8-hex tag,
/// whatever its state.
pub(crate) async fn latest_card_by_tag(
    store: &ProjectedStore,
    chat: Id,
    tag: &str,
) -> Result<Option<SkillSaveCardReference>, ApiError> {
    if tag.len() != 8
        || !tag
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        return Ok(None);
    }
    scan_cards(store, chat, |reference, _seen| {
        reference.draft.starts_with(tag)
    })
    .await
}

/// Returns the newest live pending `skill_save` Card for one Skill name.
///
/// A pending Card whose draft already has a newer Card in any state is stale:
/// a confirmation, dismissal, replacement, or undo settled it. It is skipped
/// so a later save never replaces an already closed draft again.
pub(crate) async fn latest_pending_by_name(
    store: &ProjectedStore,
    chat: Id,
    name: &str,
) -> Result<Option<SkillSaveCardReference>, ApiError> {
    scan_cards(store, chat, |reference, seen| {
        if !seen.insert(reference.draft.clone()) {
            return false;
        }
        reference.state == SkillSaveCardState::Pending && reference.name == name
    })
    .await
}

/// Returns whether one draft's newest Card is still pending.
pub(crate) async fn latest_card_is_pending(
    store: &ProjectedStore,
    chat: Id,
    draft: &str,
) -> Result<bool, ApiError> {
    Ok(latest_card_by_draft(store, chat, draft)
        .await?
        .is_some_and(|reference| reference.state == SkillSaveCardState::Pending))
}

/// Walks one Chat's Messages from newest to oldest, calling `visit` for each
/// well-formed `skill_save` Card with the drafts already seen in newer Cards.
async fn scan_cards<F>(
    store: &ProjectedStore,
    chat: Id,
    mut visit: F,
) -> Result<Option<SkillSaveCardReference>, ApiError>
where
    F: FnMut(&SkillSaveCardReference, &mut std::collections::HashSet<String>) -> bool,
{
    let mut before: Option<Seq> = None;
    let mut seen = std::collections::HashSet::new();
    loop {
        let page = store
            .reader()
            .message_page(neha_record::store::read::MessagePageQuery {
                chat,
                thread: None,
                roots_only: false,
                after: None,
                before,
                message: None,
                limit: MESSAGES_PER_PAGE,
            })
            .await
            .map_err(store_error)?;
        for message in page.messages.iter().rev() {
            let Some(card) = &message.card else {
                continue;
            };
            if card.kind != SKILL_SAVE_CARD_KIND {
                continue;
            }
            let Some(input) = &card.input else {
                continue;
            };
            let Ok(reference) = SkillSaveCardReference::from_json_value(input) else {
                continue;
            };
            if visit(&reference, &mut seen) {
                return Ok(Some(reference));
            }
        }
        if !page.has_more {
            return Ok(None);
        }
        let Some(first) = page.messages.first() else {
            return Ok(None);
        };
        before = Some(first.seq);
    }
}

/// Whether the calling User may read or settle one draft.
fn ensure_draft_caller(state: &State, account: Id, draft: &SkillSaveDraft) -> Result<(), ApiError> {
    if draft.acting != account {
        return Err(ApiError::forbidden(
            "only the User who started this Skill draft may use it",
        ));
    }
    let Some(user) = state.users.get(&account) else {
        return Err(ApiError::forbidden(
            "this account is not a User of the Space",
        ));
    };
    if draft.scope == SkillLibrary::Space && !user.is_admin() {
        return Err(ApiError::forbidden(
            "only the Space's Admin adds a skill to the Space's library",
        ));
    }
    if state.owned_bot(draft.bot, account).is_none() {
        return Err(ApiError::forbidden(
            "only the Bot's owner may use its Skill draft",
        ));
    }
    let Some(chat) = state.chats.get(&draft.chat) else {
        return Err(ApiError::not_found("no such Chat"));
    };
    if chat.owner != draft.acting || chat.bot != draft.bot {
        return Err(ApiError::forbidden(
            "this Skill draft belongs to another Chat",
        ));
    }
    Ok(())
}

/// Returns the Skill a draft's save would replace, when one exists.
fn target_exists(state: &State, draft: &SkillSaveDraft) -> bool {
    let target_bot = (draft.scope == SkillLibrary::Bot).then_some(draft.bot);
    state.skills.iter().any(|view| {
        view.library == draft.scope && view.bot == target_bot && view.name == draft.name
    })
}

/// Reads one pending draft's full content for its owner to review.
pub(crate) async fn skill_draft_show(
    context: &SkillEnv<'_>,
    account: &Account,
    draft_digest: String,
) -> Result<Outcome, ApiError> {
    let draft = read_draft(context.files.blobs, &draft_digest).await?;
    validate_draft(&draft)?;
    let updated = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        ensure_draft_caller(&state, account.id, &draft)?;
        target_exists(&state, &draft)
    };
    let view = SkillDraftView {
        draft: draft_digest,
        name: draft.name.clone(),
        title: draft.title.clone(),
        description: draft.description.clone(),
        body: draft.body.clone(),
        summary_steps: draft.summary_steps.clone(),
        scope: draft.scope,
        scripts: draft
            .scripts
            .iter()
            .map(|script| SkillDraftScriptView {
                name: script.name.clone(),
                content: script.content.clone(),
            })
            .collect(),
        updated,
        reasons: draft.reasons.clone(),
    };
    let result = serde_json::to_value(view).map_err(json_error)?;
    ensure_result_size(
        &result,
        "the Skill draft is too large to show in one response",
    )?;
    Ok(Outcome {
        committed: None,
        result,
        queued: Vec::new(),
        events: Vec::new(),
    })
}

/// Confirms one pending draft, applying any edited title and description.
pub(crate) async fn skill_draft_confirm(
    context: &SkillEnv<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    arguments: SkillDraftConfirm,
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
    let draft = read_draft(context.files.blobs, &arguments.draft).await?;
    validate_draft(&draft)?;
    {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        ensure_draft_caller(&state, account.id, &draft)?;
    }
    if !latest_card_is_pending(context.core.store, draft.chat, &arguments.draft).await? {
        return Err(ApiError::conflict("the Skill draft is no longer pending"));
    }
    let title = arguments.title.as_deref().unwrap_or(&draft.title);
    let description = arguments
        .description
        .as_deref()
        .unwrap_or(&draft.description);
    let validated = validate_skill_fields(
        context.core.config.skills.instructions_only,
        &draft.name,
        title,
        description,
        &draft.body,
        SkillSummaryInput::Resolved(draft.summary_steps.clone()),
        draft.scripts.clone(),
    )?;
    let target = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        target_for_save(&state, account.id, draft.bot, draft.scope, &validated.name)?
    };
    let plan = build_plan(
        context.files.blobs,
        target,
        validated,
        account.id,
        draft.chat,
        &arguments.draft,
    )
    .await?;
    let saved = saved_card(&draft, &arguments.draft, &plan)?;
    let mut drafts = Vec::with_capacity(3);
    drafts.push(plan.skill_event);
    if let Some(enable) = plan.enable_event {
        drafts.push(enable);
    }
    drafts.push(card_message_draft(
        draft.bot, account.id, draft.chat, None, &saved,
    )?);
    let result = serde_json::to_value(SkillDraftConfirmResult {
        skill: plan.skill,
        name: plan.snapshot.name.clone(),
        title: plan.title.clone(),
        updated: plan.updated,
        library: plan.library,
    })
    .map_err(json_error)?;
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

/// Dismisses one pending draft without writing any Skill event.
pub(crate) async fn skill_draft_dismiss(
    context: &SkillEnv<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    arguments: SkillDraftDismiss,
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
    let draft = read_draft(context.files.blobs, &arguments.draft).await?;
    validate_draft(&draft)?;
    {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        ensure_draft_caller(&state, account.id, &draft)?;
    }
    if !latest_card_is_pending(context.core.store, draft.chat, &arguments.draft).await? {
        return Err(ApiError::conflict("the Skill draft is no longer pending"));
    }
    let dismissed = dismissed_card(&draft, &arguments.draft)?;
    let card = card_message_draft(draft.bot, account.id, draft.chat, None, &dismissed)?;
    let result = serde_json::to_value(SkillDraftDismissResult {
        draft: arguments.draft,
        dismissed: true,
    })
    .map_err(json_error)?;
    let appended = append(
        context.core.store,
        account.id,
        command_id,
        fingerprint,
        vec![card],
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

/// Undoes one saved Skill from its snapshot: a creation is removed and an
/// update is restored to the previous contents.
pub(crate) async fn skill_save_undo(
    context: &SkillEnv<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    arguments: SkillSaveUndo,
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
    let snapshot = read_snapshot(context.files.blobs, &arguments.snapshot).await?;
    validate_snapshot(&snapshot)?;
    // Removing a created Skill also clears the rules that name it, which takes
    // the approvals lock in the same `library` -> `approvals` order as removal.
    let _decisions = if snapshot.created {
        Some(context.core.locks.approvals().await)
    } else {
        None
    };
    if snapshot.acting != account.id {
        return Err(ApiError::forbidden(
            "only the User who saved this Skill may undo it",
        ));
    }
    let (mut drafts, result, bot) = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let Some(user) = state.users.get(&account.id) else {
            return Err(ApiError::forbidden(
                "this account is not a User of the Space",
            ));
        };
        if snapshot.library == SkillLibrary::Space && !user.is_admin() {
            return Err(ApiError::forbidden(
                "only the Space's Admin changes the Space's library",
            ));
        }
        let Some(chat) = state.chats.get(&snapshot.chat) else {
            return Err(ApiError::conflict(
                "the Chat this Skill was saved in is gone",
            ));
        };
        if chat.owner != snapshot.acting {
            return Err(ApiError::forbidden(
                "only the User who saved this Skill may undo it",
            ));
        }
        let bot = chat.bot;
        if snapshot.bot.is_some_and(|snapshot_bot| snapshot_bot != bot) {
            return Err(ApiError::conflict(
                "the Skill save snapshot belongs to another Bot",
            ));
        }
        if snapshot.library == SkillLibrary::Bot && state.owned_bot(bot, account.id).is_none() {
            return Err(ApiError::forbidden(
                "only the Bot's owner may undo its Skill",
            ));
        }
        let Some(current) = state.skill(snapshot.skill).cloned() else {
            return Err(ApiError::conflict(
                "the Skill this snapshot saved is no longer there",
            ));
        };
        if current.library != snapshot.library
            || current.bot != snapshot.bot
            || current.name != snapshot.name
            || current.description != snapshot.saved.description
            || current.body != snapshot.saved.body
            || current.scripts != snapshot.saved.scripts
        {
            return Err(ApiError::conflict(
                "the Skill changed after this save, so it cannot be undone",
            ));
        }
        let mut drafts: Vec<EventDraft> = Vec::new();
        let result = if snapshot.created {
            if current.plugin.is_some() {
                return Err(ApiError::forbidden(
                    "a package's skill is removed by removing its package with plugin_remove",
                ));
            }
            for rule in state
                .rules
                .iter()
                .filter(|rule| rule.skill == Some(snapshot.skill))
            {
                drafts.push(
                    EventDraft::new(
                        EventKind::RuleRemoved,
                        Author::User(account.id),
                        json!({"rule": rule.rule, "bot": rule.bot, "user": account.id}),
                    )
                    .acting(account.id),
                );
            }
            drafts.push(EventDraft::new(
                EventKind::SkillRemoved,
                Author::User(account.id),
                json!({"skill": snapshot.skill, "library": snapshot.library}),
            ));
            SkillSaveUndoResult {
                skill: snapshot.skill,
                name: snapshot.name.clone(),
                removed: true,
            }
        } else {
            let previous = snapshot.previous.as_ref().ok_or_else(|| {
                ApiError::internal("the Skill save snapshot has no previous contents")
            })?;
            // Restoring a version with scripts is still saving scripts: a Space
            // that now treats Skills as instructions only must refuse it.
            if context.core.config.skills.instructions_only && !previous.scripts.is_empty() {
                return Err(ApiError::invalid_argument(
                    "this Space treats skills as instructions only, so a Skill cannot carry scripts",
                ));
            }
            let draft = restored_update_draft(&snapshot, &current, previous, account.id)?;
            drafts.push(draft);
            SkillSaveUndoResult {
                skill: snapshot.skill,
                name: snapshot.name.clone(),
                removed: false,
            }
        };
        (drafts, result, bot)
    };
    let saved = latest_card_by_draft(context.core.store, snapshot.chat, &snapshot.draft).await?;
    let saved = saved.filter(|reference| reference.state == SkillSaveCardState::Saved);
    let undone = undone_card(&snapshot, saved.as_ref())?;
    drafts.push(card_message_draft(
        bot,
        account.id,
        snapshot.chat,
        None,
        &undone,
    )?);
    let result = serde_json::to_value(result).map_err(json_error)?;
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

/// Builds the `SkillUpdated` event that restores the previous contents.
fn restored_update_draft(
    snapshot: &SkillSaveSnapshot,
    current: &SkillView,
    previous: &SkillSnapshotContent,
    acting: Id,
) -> Result<EventDraft, ApiError> {
    let mut restored = previous.scripts.clone();
    neha::record::preserve_script_safety_metadata(&current.scripts, &mut restored);
    skill_lifecycle::apply_script_safety_history(&current.script_safety_history, &mut restored);
    let next_history_len = skill_lifecycle::script_safety_history_len_after(
        &current.script_safety_history,
        &current.scripts,
        &restored,
    );
    if next_history_len > skill_lifecycle::MAX_SCRIPT_SAFETY_HISTORY_ENTRIES
        && next_history_len > current.script_safety_history.len()
    {
        return Err(ApiError::invalid_argument(format!(
            "skill '{}' exceeds the maximum of {} protected script safety history entries",
            snapshot.name,
            skill_lifecycle::MAX_SCRIPT_SAFETY_HISTORY_ENTRIES
        )));
    }
    let data = json!({
        "skill": current.id,
        "library": current.library,
        "bot": current.bot,
        "name": current.name,
        "description": previous.description,
        "body": previous.body,
        "scripts": &restored,
        "references": &current.references,
        "assets": &current.assets,
        "plugin": current.plugin,
    });
    let draft = EventDraft::new(EventKind::SkillUpdated, Author::User(acting), data);
    let draft = if has_script_safety_metadata(&restored) {
        draft.at_version(3)
    } else {
        draft
    };
    Ok(draft)
}
