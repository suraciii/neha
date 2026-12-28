//! The Bot template commands: exporting a Bot as a `.neha-bot` file and
//! previewing an uploaded template before import.
//!
//! Export is owner-only and reads the same whitelist the curation tools read:
//! the Bot's own fields, owner-scope Rule guidelines, its enabled custom
//! Skills with their stored text, and the enabled plugins whose servers the
//! Bot uses. A template that carries a hard-blocked credential is refused by
//! field path; soft warnings travel with the answer for the owner to review.

use neha::id::Id;
use neha::memory::{MemoryKind, MemoryScope};
use neha::record::{BOT_TEMPLATE_CARD_KIND, BotTemplateCardMode, BotTemplateCardReference};
use neha::seq::Seq;
use neha::surface::{BotTemplateExport, BotTemplatePreview};
use neha::template::{
    BOT_TEMPLATE_FORMAT, BOT_TEMPLATE_VERSION, BotTemplate, BotTemplatePlugin,
    BotTemplateReference, BotTemplateSkill, BotTemplateSkillScript, BotTemplateSummary,
    MAX_TEMPLATE_PLUGIN_REASON_CHARS, MAX_TEMPLATE_SKILL_FILE_BYTES, TemplateSecretHit,
    TemplateSecretScan, TemplateSecretSeverity, mask_template_credentials, parse_bot_template,
    scan_template_secrets, template_file_name,
};

use crate::commands::responses::{
    BotTemplateExportResult, BotTemplatePluginState, BotTemplatePluginStatus,
    BotTemplatePreviewResult,
};
use crate::error::ApiError;
use crate::identity::Account;

use super::bot_template_fetch::{TemplateFetchError, fetch_template_url};
use super::{CommandContext, Outcome, json_error, store_error};

/// Exports one owned Bot as a `.neha-bot` template file.
///
/// Without `--raw` and without a named file, the answer uses the newest Draft
/// card the Bot staged in its owner's 1:1 Chat. A named file is re-validated
/// and re-scanned before its canonical bytes are stored and returned, so a
/// hand-edited template cannot slip a credential past the scan.
pub(super) async fn bot_template_export(
    context: &CommandContext<'_>,
    account: &Account,
    _command_id: Id,
    _fingerprint: String,
    arguments: BotTemplateExport,
) -> Result<Outcome, ApiError> {
    {
        let state = context
            .state()
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let Some(bot) = state.owned_bot(arguments.bot, account.id) else {
            return Err(ApiError::not_found("no such Bot"));
        };
        // The built-in Primary Bot manages the Space and never shares itself
        // as a template, even through the CLI `--raw` fallback.
        if state.primary_bot(bot.owner) == Some(arguments.bot)
            || state.manages_space(arguments.bot, account.id)
        {
            return Err(ApiError::forbidden(
                "the Primary Bot cannot be shared as a template",
            ));
        }
    }
    if arguments.raw && arguments.file.is_some() {
        return Err(ApiError::invalid_argument(
            "a template export takes either a raw snapshot or a template file, not both",
        ));
    }
    if arguments.raw {
        return export_raw(context, account, arguments.bot).await;
    }
    if let Some(file) = arguments.file {
        return export_file(context, &file).await;
    }
    export_draft(context, account, arguments.bot).await
}

/// Previews one stored template file or public template link against what the
/// caller's Space holds.
///
/// The preview never refuses hard-blocked credentials: it reports them with
/// `hard_blocked` so the client can show where they are and disable import.
pub(super) async fn bot_template_preview(
    context: &CommandContext<'_>,
    account: &Account,
    _command_id: Id,
    _fingerprint: String,
    arguments: BotTemplatePreview,
) -> Result<Outcome, ApiError> {
    let source = template_source(arguments.file, arguments.url)?;
    let (template, file, size, canonical) = match source {
        TemplateSource::File(file) => {
            let (template, bytes) = read_template_file(context, &file).await?;
            (template, file, bytes.len() as u64, None)
        }
        TemplateSource::Url(url) => {
            let (template, canonical) = read_template_link(context, &url).await?;
            let digest = neha::blob::digest(&canonical);
            let size = canonical.len() as u64;
            (template, digest, size, Some(canonical))
        }
    };
    let scan = scan_template_secrets(&template);
    let summary = BotTemplateSummary::of(&template, &scan);
    let hard_blocked = scan.hard_blocked();
    // A URL preview stores only a clean template: a hard-blocked one still
    // reports its masked summary and scan hits, but its bytes never become
    // downloadable from this Space.
    if let Some(canonical) = canonical
        && !hard_blocked
    {
        context.blobs().put_bot_template(&file, &canonical).await?;
    }
    let plugins = {
        let state = context
            .state()
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        template
            .recommended_plugins
            .iter()
            .map(|plugin| {
                let installed = state
                    .plugins
                    .iter()
                    .find(|view| view.name == plugin.plugin_id);
                let plugin_state = match installed {
                    Some(view) if view.enabled => BotTemplatePluginState::Installed,
                    // An installed package that is switched off is known, but
                    // import only enables packages the Space already offers.
                    Some(_) => BotTemplatePluginState::Available,
                    None if neha::builtin_plugins::find(&plugin.plugin_id).is_some() => {
                        BotTemplatePluginState::Available
                    }
                    None => BotTemplatePluginState::Unknown,
                };
                let can_install = account.is_admin
                    && installed.is_none()
                    && matches!(&plugin_state, BotTemplatePluginState::Available);
                BotTemplatePluginStatus {
                    plugin_id: masked_plugin_text(&plugin.plugin_id, 120),
                    name: masked_plugin_text(&plugin.name, 120),
                    reason: masked_plugin_text(&plugin.reason, MAX_TEMPLATE_PLUGIN_REASON_CHARS),
                    state: plugin_state,
                    installed_plugin: installed.map(|view| view.plugin),
                    can_install,
                }
            })
            .collect::<Vec<_>>()
    };
    let result = BotTemplatePreviewResult {
        file,
        size,
        template: summary,
        plugins,
        can_install_plugins: account.is_admin,
        skills_instructions_only: context.config().skills.instructions_only,
        warnings: scan.hits,
        hard_blocked,
    };
    read_outcome(result)
}

/// One template input source a preview or import names.
pub(super) enum TemplateSource {
    /// A stored canonical template named by its digest.
    File(String),
    /// A public template link to fetch under the Space's outbound policy.
    Url(String),
}

/// Reads exactly one non-empty template source from the two optional fields.
///
/// A request naming both a file and a URL, neither, or a blank value is
/// refused before anything is read or fetched.
pub(super) fn template_source(
    file: Option<String>,
    url: Option<String>,
) -> Result<TemplateSource, ApiError> {
    let file = file
        .map(|file| file.trim().to_owned())
        .filter(|file| !file.is_empty());
    let url = url
        .map(|url| url.trim().to_owned())
        .filter(|url| !url.is_empty());
    match (file, url) {
        (Some(file), None) => Ok(TemplateSource::File(file)),
        (None, Some(url)) => Ok(TemplateSource::Url(url)),
        (Some(_), Some(_)) => Err(ApiError::invalid_argument(
            "a template request takes either a file or a URL, not both",
        )),
        (None, None) => Err(ApiError::invalid_argument(
            "a template request needs either a file or a URL",
        )),
    }
}

/// Fetches one public template link under the Space's outbound access policy.
///
/// A link answering 404 or 410 is gone; every other fetch refusal gets the one
/// sentence that tells the caller to download the file and upload it instead.
async fn fetch_template_link(context: &CommandContext<'_>, url: &str) -> Result<Vec<u8>, ApiError> {
    match fetch_template_url(&context.config().policy.security, url).await {
        Ok(bytes) => Ok(bytes),
        Err(TemplateFetchError::Unavailable) => Err(ApiError::not_found(
            "This template link is no longer available.",
        )),
        Err(TemplateFetchError::Unreachable) => Err(ApiError::invalid_argument(
            "This link cannot be fetched from this Space. Open it in a browser, download the .neha-bot file, and upload it here instead.",
        )),
    }
}

/// Fetches and validates one public template link into its template and
/// canonical bytes.
pub(super) async fn read_template_link(
    context: &CommandContext<'_>,
    url: &str,
) -> Result<(BotTemplate, Vec<u8>), ApiError> {
    let bytes = fetch_template_link(context, url).await?;
    let template = parse_bot_template(&bytes).map_err(template_invalid)?;
    let canonical = template.to_canonical_bytes().map_err(template_invalid)?;
    Ok((template, canonical))
}

/// Masks credentials in one template-derived plugin string and bounds it.
fn masked_plugin_text(text: &str, max_chars: usize) -> String {
    let masked = mask_template_credentials(text);
    if masked.chars().count() > max_chars {
        masked.chars().take(max_chars).collect()
    } else {
        masked
    }
}

/// Reads and validates one stored template file, answering a missing file as
/// a plain not-found rather than a store failure.
pub(super) async fn read_template_file(
    context: &CommandContext<'_>,
    file: &str,
) -> Result<(BotTemplate, Vec<u8>), ApiError> {
    if !neha::file::is_sha256(file) {
        return Err(ApiError::not_found("no such template file"));
    }
    let bytes = match context.blobs().get_bot_template(file).await {
        Ok(Some(bytes)) => bytes,
        Ok(None) => return Err(ApiError::not_found("no such template file")),
        Err(error @ neha_blob::blobs::BlobsError::BotTemplateTooLarge) => {
            return Err(template_invalid(error));
        }
        Err(error) => return Err(error.into()),
    };
    if neha::blob::digest(&bytes) != file {
        return Err(ApiError::internal(
            "the stored template bytes do not match their digest",
        ));
    }
    let template = parse_bot_template(&bytes).map_err(template_invalid)?;
    Ok((template, bytes))
}

/// Scans one validated template and refuses a hard-blocked credential.
///
/// The refusal names each field path so the owner can remove the value; the
/// matched text never appears in the error.
pub(super) fn refuse_hard_blocks(template: &BotTemplate) -> Result<TemplateSecretScan, ApiError> {
    let scan = scan_template_secrets(template);
    if !scan.hard_blocked() {
        return Ok(scan);
    }
    let mut paths: Vec<&str> = Vec::new();
    for hit in &scan.hits {
        if hit.severity == TemplateSecretSeverity::HardBlock && !paths.contains(&hit.path.as_str())
        {
            paths.push(hit.path.as_str());
        }
    }
    let places = if paths.is_empty() {
        "a field".to_owned()
    } else {
        paths.join(", ")
    };
    Err(ApiError::invalid_argument(format!(
        "the template carries credentials at {places}"
    )))
}

/// Reports a template that carries a hard-blocked credential by path.
fn template_invalid(error: impl std::fmt::Display) -> ApiError {
    ApiError::invalid_argument(format!("the template is not valid: {error}"))
}

/// Builds the raw snapshot of one Bot's whitelisted state.
async fn export_raw(
    context: &CommandContext<'_>,
    account: &Account,
    bot_id: Id,
) -> Result<Outcome, ApiError> {
    let (bot, skills, plugin_names) = {
        let state = context
            .state()
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let bot = state
            .owned_bot(bot_id, account.id)
            .cloned()
            .ok_or_else(|| ApiError::not_found("no such Bot"))?;
        let skills = state
            .skills_of(bot_id)
            .into_iter()
            // A package's Skill is represented by its recommended plugin, not
            // by copying package text into the template.
            .filter(|skill| skill.plugin.is_none())
            .cloned()
            .collect::<Vec<_>>();
        let mut plugin_names = state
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
            .map(|plugin| plugin.name.clone())
            .collect::<Vec<_>>();
        plugin_names.sort();
        (bot, skills, plugin_names)
    };
    let guidelines = context
        .store()
        .reader()
        .bot_memories_where(
            bot_id,
            true,
            Some(MemoryKind::Rule),
            Some(MemoryScope::Owner),
        )
        .await
        .map_err(store_error)?
        .into_iter()
        .map(|memory| memory.text)
        .collect::<Vec<_>>();
    let mut template_skills = Vec::with_capacity(skills.len());
    for skill in &skills {
        let mut references = Vec::with_capacity(skill.references.len());
        for reference in &skill.references {
            references.push(BotTemplateReference {
                name: reference.name.clone(),
                content: read_stored_skill_text(context, &reference.sha256).await?,
            });
        }
        let mut scripts = Vec::with_capacity(skill.scripts.len());
        for script in &skill.scripts {
            scripts.push(BotTemplateSkillScript {
                name: script.name.clone(),
                content: read_stored_skill_text(context, &script.sha256).await?,
            });
        }
        template_skills.push(BotTemplateSkill {
            name: skill.name.clone(),
            description: skill.description.clone(),
            body: skill.body.clone(),
            references,
            scripts,
        });
    }
    let recommended_plugins = plugin_names
        .into_iter()
        .map(|plugin_name| BotTemplatePlugin {
            reason: plugin_reason(&plugin_name),
            plugin_id: plugin_name.clone(),
            name: plugin_name,
        })
        .collect::<Vec<_>>();
    let template = BotTemplate {
        format: BOT_TEMPLATE_FORMAT.to_owned(),
        version: BOT_TEMPLATE_VERSION,
        name: bot.name.clone(),
        description: bot.description.clone().unwrap_or_default(),
        picture: bot.picture,
        instructions: bot.instructions.clone(),
        guidelines,
        starter_prompts: Vec::new(),
        skills: template_skills,
        recommended_plugins,
        setup_notes: Vec::new(),
    };
    let scan = refuse_hard_blocks(&template)?;
    let bytes = template.to_canonical_bytes().map_err(template_invalid)?;
    let digest = neha::blob::digest(&bytes);
    context.blobs().put_bot_template(&digest, &bytes).await?;
    export_outcome(&template, digest, bytes.len() as u64, scan.hits)
}

/// Re-validates one named template file and stores its canonical bytes.
async fn export_file(context: &CommandContext<'_>, file: &str) -> Result<Outcome, ApiError> {
    let (template, _input) = read_template_file(context, file).await?;
    let scan = refuse_hard_blocks(&template)?;
    let bytes = template.to_canonical_bytes().map_err(template_invalid)?;
    let digest = neha::blob::digest(&bytes);
    context.blobs().put_bot_template(&digest, &bytes).await?;
    export_outcome(&template, digest, bytes.len() as u64, scan.hits)
}

/// Exports the newest template draft card staged in the owner's 1:1 Chat.
async fn export_draft(
    context: &CommandContext<'_>,
    account: &Account,
    bot_id: Id,
) -> Result<Outcome, ApiError> {
    let chat = {
        let state = context
            .state()
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        state.chat_with(bot_id, account.id).map(|chat| chat.id)
    };
    let reference = match chat {
        Some(chat) => latest_draft_reference(context, chat).await?,
        None => None,
    };
    let Some(reference) = reference else {
        return Err(no_template_draft());
    };
    // The draft bytes are read back and checked again: a template edited
    // after staging must pass the same validation and scan as any upload.
    let (template, bytes) = read_template_file(context, &reference.file).await?;
    let scan = refuse_hard_blocks(&template)?;
    export_outcome(&template, reference.file, bytes.len() as u64, scan.hits)
}

/// The refusal when a Bot has no template draft to export.
fn no_template_draft() -> ApiError {
    ApiError::not_found(
        "there is no template draft for this Bot; share it as a template first or export with --raw",
    )
}

/// Finds the newest `bot_template` Draft card in one Chat's messages.
///
/// The scan walks pages backward from the newest Message until it finds a
/// Draft card or reaches the start of the Chat. A malformed or Import card is
/// skipped; only a parsed Draft card answers.
async fn latest_draft_reference(
    context: &CommandContext<'_>,
    chat: Id,
) -> Result<Option<BotTemplateCardReference>, ApiError> {
    const MESSAGES_PER_PAGE: usize = 200;
    let mut before: Option<Seq> = None;
    loop {
        let page = context
            .store()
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
            if card.kind != BOT_TEMPLATE_CARD_KIND {
                continue;
            }
            let Some(input) = &card.input else {
                continue;
            };
            let Ok(reference) = BotTemplateCardReference::from_json_value(input) else {
                continue;
            };
            if matches!(&reference.mode, BotTemplateCardMode::Draft) {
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

/// Reads one stored Skill text, refusing a missing or altered blob.
async fn read_stored_skill_text(
    context: &CommandContext<'_>,
    sha256: &str,
) -> Result<String, ApiError> {
    let bytes = context
        .blobs()
        .get(sha256)
        .await
        .map_err(|_| ApiError::internal("the skill's stored bytes could not be read"))?;
    if bytes.len() > MAX_TEMPLATE_SKILL_FILE_BYTES || neha::blob::digest(&bytes) != sha256 {
        return Err(ApiError::internal(
            "the skill's stored bytes are not the ones the Space recorded",
        ));
    }
    String::from_utf8(bytes).map_err(|_| ApiError::internal("the skill's stored text is not UTF-8"))
}

/// Derives the display sentence a recommended plugin carries in a raw export.
fn plugin_reason(plugin_id: &str) -> String {
    neha::builtin_plugins::find(plugin_id)
        .map(|package| {
            package
                .description
                .chars()
                .take(MAX_TEMPLATE_PLUGIN_REASON_CHARS)
                .collect()
        })
        .unwrap_or_default()
}

/// Builds the export answer for one validated and scanned template.
fn export_outcome(
    template: &BotTemplate,
    file: String,
    size: u64,
    warnings: Vec<TemplateSecretHit>,
) -> Result<Outcome, ApiError> {
    let result = BotTemplateExportResult {
        file,
        file_name: template_file_name(&template.name),
        name: template.name.clone(),
        size,
        warnings,
    };
    read_outcome(result)
}

/// Wraps one command result as an answer that records no event.
fn read_outcome(result: impl serde::Serialize) -> Result<Outcome, ApiError> {
    Ok(Outcome {
        committed: None,
        result: serde_json::to_value(result).map_err(json_error)?,
        queued: Vec::new(),
        events: Vec::new(),
    })
}
