//! Bot template sharing: the `.neha-bot` v1 document, strict validation, and
//! deterministic secret scanning.
//!
//! A `.neha-bot` file is one UTF-8 JSON document written by
//! [`BotTemplate`]'s canonical serialization. It carries a curated, static
//! recipe for a new Bot: its name, description, optional picture and
//! instructions, owner-scope guidelines, starter prompts, custom skills with
//! their text bodies, references and scripts, recommended plugin references,
//! and setup notes. It never carries credentials, Vault values, chat history,
//! Files, Pages, Computer settings, or memory outside the owner-scope
//! guidelines.
//!
//! Validation is fail-closed and reuses the record's own bounds wherever one
//! exists. [`scan_template_secrets`] classifies text fields into high-confidence
//! credentials that block sharing (`HardBlock`) and likely personal details
//! that a person reviews (`SoftWarning`). The scan is deterministic manual
//! scanning over `redact`'s credential rules; it never writes its matches
//! anywhere but the returned result.

use std::collections::HashSet;
use std::ops::Range;

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;
use ts_rs::TS;

use crate::file::is_sha256;
use crate::record::{
    MAX_DESCRIPTION_CHARS, MAX_INSTRUCTIONS_BYTES, MAX_SKILL_BODY_BYTES, SkillAdded,
    valid_script_name, valid_skill_file_path,
};
use crate::surface::BotPicture;

/// The format tag every `.neha-bot` document carries.
pub const BOT_TEMPLATE_FORMAT: &str = "neha-bot-template";

/// The template format version this build writes and reads.
pub const BOT_TEMPLATE_VERSION: u32 = 1;

/// The media type of a `.neha-bot` document.
pub const BOT_TEMPLATE_MEDIA_TYPE: &str = "application/vnd.neha.bot-template+json";

/// The file suffix of a `.neha-bot` document.
pub const BOT_TEMPLATE_FILE_SUFFIX: &str = ".neha-bot";

/// The largest `.neha-bot` document a Space accepts, in bytes.
pub const MAX_BOT_TEMPLATE_BYTES: usize = 2 * 1024 * 1024;

/// The longest template name, in characters.
pub const MAX_TEMPLATE_NAME_CHARS: usize = 120;

/// The most owner guidelines a template carries.
pub const MAX_TEMPLATE_GUIDELINES: usize = 50;

/// The most characters all guidelines together may hold.
pub const MAX_TEMPLATE_GUIDELINES_CHARS: usize = 4_000;

/// The most starter prompts a template carries.
pub const MAX_TEMPLATE_STARTER_PROMPTS: usize = 3;

/// The longest starter prompt, in characters.
pub const MAX_TEMPLATE_STARTER_PROMPT_CHARS: usize = 160;

/// The most skills a template carries.
pub const MAX_TEMPLATE_SKILLS: usize = 16;

/// The largest serialized size one skill may take, in bytes.
pub const MAX_TEMPLATE_SKILL_TOTAL_BYTES: usize = 256 * 1024;

/// The most references one skill carries.
pub const MAX_TEMPLATE_SKILL_REFERENCES: usize = 16;

/// The most scripts one skill carries.
pub const MAX_TEMPLATE_SKILL_SCRIPTS: usize = 16;

/// The largest one skill body, reference content, or script content, in bytes.
pub const MAX_TEMPLATE_SKILL_FILE_BYTES: usize = 64 * 1024;

/// The most recommended plugins a template carries.
pub const MAX_TEMPLATE_PLUGINS: usize = 16;

/// The longest plugin reason, in characters.
pub const MAX_TEMPLATE_PLUGIN_REASON_CHARS: usize = 200;

/// The longest plugin identifier or name, in characters.
const MAX_TEMPLATE_PLUGIN_TEXT_CHARS: usize = 120;

/// The most setup notes a template carries.
pub const MAX_TEMPLATE_SETUP_NOTES: usize = 8;

/// The longest setup note, in characters.
pub const MAX_TEMPLATE_SETUP_NOTE_CHARS: usize = 200;

/// The longest skill description, in characters, matching a recorded skill.
const MAX_TEMPLATE_SKILL_DESCRIPTION_CHARS: usize = 1024;

/// Builds one safe `.neha-bot` file name from a template name.
///
/// ASCII letters, digits, `-`, and `_` stay; each run of other characters
/// folds to one `-`. An empty stem becomes `bot-template`, and the whole name
/// stays within 120 characters including the suffix. The result is one safe
/// ASCII token for a `Content-Disposition` filename and never carries quotes,
/// separators, or control characters.
#[must_use]
pub fn template_file_name(name: &str) -> String {
    const MAX_FILE_NAME_CHARS: usize = 120;
    let mut stem = String::new();
    for character in name.trim().chars() {
        if character.is_ascii_alphanumeric() || character == '-' || character == '_' {
            stem.push(character);
        } else if !stem.is_empty() && !stem.ends_with('-') {
            stem.push('-');
        }
    }
    let trimmed = stem.trim_matches('-');
    let mut stem = if trimmed.is_empty() {
        "bot-template".to_owned()
    } else {
        trimmed.to_owned()
    };
    let max_stem = MAX_FILE_NAME_CHARS.saturating_sub(BOT_TEMPLATE_FILE_SUFFIX.len());
    if stem.len() > max_stem {
        stem.truncate(max_stem);
        let trimmed = stem.trim_end_matches('-');
        stem = if trimmed.is_empty() {
            "bot-template".to_owned()
        } else {
            trimmed.to_owned()
        };
    }
    format!("{stem}{BOT_TEMPLATE_FILE_SUFFIX}")
}

/// The longest snippet a scan hit carries, in characters.
const MAX_SNIPPET_CHARS: usize = 80;

/// The context a soft warning snippet may show on each side of its match.
const SOFT_SNIPPET_CONTEXT_CHARS: usize = 16;

/// The context a hard-block snippet may show on each side of its match.
const HARD_SNIPPET_CONTEXT_CHARS: usize = (MAX_SNIPPET_CHARS - "[redacted]".len()) / 2;

/// A Bot template does not fit the `.neha-bot` contract.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum TemplateError {
    /// The document, a field, or a bound does not fit the contract.
    #[error("invalid Bot template: {0}")]
    Invalid(String),
}

impl TemplateError {
    /// Builds an invalid-template error with a readable explanation.
    fn invalid(message: impl Into<String>) -> Self {
        // A schema error may echo an unknown field name or a refused value
        // (for example a `format` string). Mask every credential-shaped span
        // before the message reaches a tool result, CLI, or Run record.
        Self::Invalid(mask_template_credentials(&message.into()))
    }
}

impl From<TemplateError> for crate::record::EventDataError {
    fn from(error: TemplateError) -> Self {
        Self::Data(error.to_string())
    }
}

/// A curated, static Bot recipe shared as a `.neha-bot` file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "template.ts")]
#[serde(deny_unknown_fields)]
pub struct BotTemplate {
    /// The format tag; must be [`BOT_TEMPLATE_FORMAT`].
    pub format: String,
    /// The format version; must be [`BOT_TEMPLATE_VERSION`].
    pub version: u32,
    /// The name the new Bot starts with.
    pub name: String,
    /// The one-line description the new Bot starts with; may be empty.
    pub description: String,
    /// The picture the new Bot starts with, when the template names one.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_template_picture"
    )]
    pub picture: Option<BotPicture>,
    /// The lasting instructions the new Bot starts with.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_template_instructions"
    )]
    pub instructions: Option<String>,
    /// The owner-scope guidelines written into the new Bot's memory.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub guidelines: Vec<String>,
    /// The starter prompts shown on the new Bot's empty Chat.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub starter_prompts: Vec<String>,
    /// The custom skills the new Bot receives.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skills: Vec<BotTemplateSkill>,
    /// The official plugins the template recommends.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub recommended_plugins: Vec<BotTemplatePlugin>,
    /// Hints for the person importing the template.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub setup_notes: Vec<String>,
}

/// One custom skill a template carries.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "template.ts")]
#[serde(deny_unknown_fields)]
pub struct BotTemplateSkill {
    /// The skill's Agent Skills name.
    pub name: String,
    /// What the skill does and when to use it.
    pub description: String,
    /// The skill's `SKILL.md` body without frontmatter.
    pub body: String,
    /// The plain-text reference documents the skill carries.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub references: Vec<BotTemplateReference>,
    /// The script files the skill carries.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scripts: Vec<BotTemplateSkillScript>,
}

/// One reference document inside a template skill.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "template.ts")]
#[serde(deny_unknown_fields)]
pub struct BotTemplateReference {
    /// The skill-relative path of the reference.
    pub name: String,
    /// The reference's UTF-8 text.
    pub content: String,
}

/// One script file inside a template skill.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "template.ts")]
#[serde(deny_unknown_fields)]
pub struct BotTemplateSkillScript {
    /// The script's file name, one path component with a Windows-legal suffix.
    pub name: String,
    /// The script's UTF-8 text.
    pub content: String,
}

/// One official plugin a template recommends.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "template.ts")]
#[serde(deny_unknown_fields)]
pub struct BotTemplatePlugin {
    /// The official plugin identifier.
    pub plugin_id: String,
    /// The plugin's display name.
    pub name: String,
    /// Why the Bot benefits from the plugin; may be empty.
    pub reason: String,
}

/// How severe one template secret scan hit is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "template.ts")]
#[serde(rename_all = "snake_case")]
pub enum TemplateSecretSeverity {
    /// A high-confidence credential that must be removed before sharing.
    HardBlock,
    /// A likely personal detail a person should review and may keep.
    SoftWarning,
}

/// What kind of secret or personal detail a scan hit names.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "template.ts")]
#[serde(rename_all = "snake_case")]
pub enum TemplateSecretRule {
    /// A high-confidence vendor API key.
    ApiKey,
    /// A PEM private-key block.
    PrivateKey,
    /// An `Authorization`, Bearer, or Basic credential.
    CredentialToken,
    /// A URI carrying an inline user password.
    InlineCredentialUrl,
    /// A standalone JSON Web Token.
    Jwt,
    /// An email address.
    Email,
    /// A phone number.
    Phone,
    /// A local user's home-directory absolute path.
    HomePath,
    /// A private IPv4 address.
    PrivateIp,
}

/// One secret or personal-detail hit from scanning a template field.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "template.ts")]
pub struct TemplateSecretHit {
    /// The dotted, indexed path of the field that matched, such as
    /// `skills[1].scripts[0].content`.
    pub path: String,
    /// Whether the hit blocks sharing or asks for review.
    pub severity: TemplateSecretSeverity,
    /// What kind of secret or personal detail matched.
    pub rule: TemplateSecretRule,
    /// A bounded display excerpt; a hard-block hit replaces its credential with
    /// `[redacted]`.
    pub snippet: String,
}

/// Every hit found scanning one template.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "template.ts")]
pub struct TemplateSecretScan {
    /// Hits in field order and then text order.
    pub hits: Vec<TemplateSecretHit>,
}

impl TemplateSecretScan {
    /// Returns whether any hit blocks sharing.
    #[must_use]
    pub fn hard_blocked(&self) -> bool {
        self.hard_count() > 0
    }

    /// Returns how many hits block sharing.
    #[must_use]
    pub fn hard_count(&self) -> usize {
        self.hits
            .iter()
            .filter(|hit| hit.severity == TemplateSecretSeverity::HardBlock)
            .count()
    }

    /// Returns how many hits ask for a person's review.
    #[must_use]
    pub fn soft_count(&self) -> usize {
        self.hits
            .iter()
            .filter(|hit| hit.severity == TemplateSecretSeverity::SoftWarning)
            .count()
    }
}

/// The bounded counts and identity a template card and preview show.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "template.ts")]
#[serde(deny_unknown_fields)]
pub struct BotTemplateSummary {
    /// The template's name.
    pub name: String,
    /// The template's one-line description.
    pub description: String,
    /// The template's picture, when it names one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub picture: Option<BotPicture>,
    /// How many guidelines the template carries.
    pub guidelines: u32,
    /// How many starter prompts the template carries.
    pub starter_prompts: u32,
    /// How many skills the template carries.
    pub skills: u32,
    /// How many scripts all the template's skills carry.
    pub skill_scripts: u32,
    /// How many recommended plugins the template carries.
    pub plugins: u32,
    /// How many setup notes the template carries.
    pub setup_notes: u32,
    /// How many soft warnings the scan reported.
    pub soft_warnings: u32,
}

impl BotTemplateSummary {
    /// Summarizes `template` with the counts `scan` reported.
    #[must_use]
    pub fn of(template: &BotTemplate, scan: &TemplateSecretScan) -> Self {
        let skill_scripts: usize = template
            .skills
            .iter()
            .map(|skill| skill.scripts.len())
            .sum();
        Self {
            name: bounded_masked(&template.name, MAX_TEMPLATE_NAME_CHARS),
            description: bounded_masked(&template.description, MAX_DESCRIPTION_CHARS),
            picture: template.picture,
            guidelines: count_u32(template.guidelines.len()),
            starter_prompts: count_u32(template.starter_prompts.len()),
            skills: count_u32(template.skills.len()),
            skill_scripts: count_u32(skill_scripts),
            plugins: count_u32(template.recommended_plugins.len()),
            setup_notes: count_u32(template.setup_notes.len()),
            soft_warnings: count_u32(scan.soft_count()),
        }
    }

    /// Summarizes `template` with the counts `scan` reported.
    ///
    /// This is the name the contract also mentions for [`Self::of`].
    #[must_use]
    pub fn from_template(template: &BotTemplate, scan: &TemplateSecretScan) -> Self {
        Self::of(template, scan)
    }

    /// Checks the summary's text, picture, and counts fit the template bounds.
    pub fn validate(&self) -> Result<(), TemplateError> {
        validate_template_name(&self.name)?;
        validate_template_description(&self.description)?;
        if let Some(picture) = &self.picture {
            validate_template_picture(picture)?;
        }
        check_summary_count(self.guidelines, MAX_TEMPLATE_GUIDELINES, "guidelines")?;
        check_summary_count(
            self.starter_prompts,
            MAX_TEMPLATE_STARTER_PROMPTS,
            "starter prompts",
        )?;
        check_summary_count(self.skills, MAX_TEMPLATE_SKILLS, "skills")?;
        check_summary_count(
            self.skill_scripts,
            MAX_TEMPLATE_SKILLS * MAX_TEMPLATE_SKILL_SCRIPTS,
            "skill scripts",
        )?;
        check_summary_count(self.plugins, MAX_TEMPLATE_PLUGINS, "plugins")?;
        check_summary_count(self.setup_notes, MAX_TEMPLATE_SETUP_NOTES, "setup notes")?;
        Ok(())
    }
}

/// Masks credentials in a summary text and keeps it inside its template bound.
fn bounded_masked(text: &str, max_chars: usize) -> String {
    let masked = mask_template_credentials(text);
    if masked.chars().count() > max_chars {
        masked.chars().take(max_chars).collect()
    } else {
        masked
    }
}

/// Converts a bounded count to `u32`, saturating for an unvalidated input.
fn count_u32(count: usize) -> u32 {
    u32::try_from(count).unwrap_or(u32::MAX)
}

/// Checks one summary count against its template bound.
fn check_summary_count(count: u32, max: usize, what: &str) -> Result<(), TemplateError> {
    if usize::try_from(count).is_ok_and(|count| count > max) {
        return Err(TemplateError::invalid(format!(
            "a Bot template summary names at most {max} {what}"
        )));
    }
    Ok(())
}

impl BotTemplate {
    /// Checks every bound and invariant a template must satisfy.
    pub fn validate(&self) -> Result<(), TemplateError> {
        if self.format != BOT_TEMPLATE_FORMAT {
            return Err(TemplateError::invalid(format!(
                "a Bot template's format must be {BOT_TEMPLATE_FORMAT:?}, not {:?}",
                self.format
            )));
        }
        if self.version != BOT_TEMPLATE_VERSION {
            return Err(unsupported_version(u64::from(self.version)));
        }
        validate_template_name(&self.name)?;
        validate_template_description(&self.description)?;
        if let Some(picture) = &self.picture {
            validate_template_picture(picture)?;
        }
        if let Some(instructions) = &self.instructions
            && instructions.len() > MAX_INSTRUCTIONS_BYTES
        {
            return Err(TemplateError::invalid(format!(
                "a Bot template's instructions hold at most {MAX_INSTRUCTIONS_BYTES} bytes"
            )));
        }
        validate_guidelines(&self.guidelines)?;
        validate_starter_prompts(&self.starter_prompts)?;
        validate_skills(&self.skills)?;
        validate_recommended_plugins(&self.recommended_plugins)?;
        validate_setup_notes(&self.setup_notes)?;
        let bytes = serde_json::to_vec(self).map_err(|error| {
            TemplateError::invalid(format!("a Bot template cannot be serialized: {error}"))
        })?;
        if bytes.len() > MAX_BOT_TEMPLATE_BYTES {
            return Err(TemplateError::invalid(format!(
                "a Bot template holds at most {} KiB",
                MAX_BOT_TEMPLATE_BYTES / 1024
            )));
        }
        Ok(())
    }

    /// Serializes the template into its canonical `.neha-bot` bytes.
    ///
    /// The template is validated first, and an empty optional collection is
    /// omitted so equal templates always produce equal bytes.
    pub fn to_canonical_bytes(&self) -> Result<Vec<u8>, TemplateError> {
        self.validate()?;
        serde_json::to_vec(self).map_err(|error| {
            TemplateError::invalid(format!("a Bot template cannot be serialized: {error}"))
        })
    }

    /// Summarizes the template's identity and counts without a scan.
    ///
    /// `soft_warnings` is zero; callers that scanned use
    /// [`BotTemplateSummary::of`] instead.
    #[must_use]
    pub fn summary(&self) -> BotTemplateSummary {
        BotTemplateSummary::of(self, &TemplateSecretScan::default())
    }

    /// Parses one template from its JSON value.
    pub fn from_json_value(value: &Value) -> Result<Self, TemplateError> {
        parse_bot_template_value(value.clone())
    }
}

/// Rejects an explicit null for one optional text field.
fn deserialize_template_instructions<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
where
    D: Deserializer<'de>,
{
    match Option::<String>::deserialize(deserializer)? {
        Some(text) => Ok(Some(text)),
        None => Err(serde::de::Error::custom(
            "a Bot template carries no explicit null fields; omit the field instead",
        )),
    }
}

/// Parses the optional picture tolerantly: an unknown engine reads as absent,
/// while a known engine with invalid values is refused.
fn deserialize_template_picture<'de, D>(deserializer: D) -> Result<Option<BotPicture>, D::Error>
where
    D: Deserializer<'de>,
{
    let value = Value::deserialize(deserializer)?;
    if value.is_null() {
        return Err(serde::de::Error::custom(
            "a Bot template carries no explicit null fields; omit the field instead",
        ));
    }
    let Some(object) = value.as_object() else {
        return Err(serde::de::Error::custom(
            "a Bot template's picture must be an object naming its engine",
        ));
    };
    let Some(engine) = object.get("engine").and_then(Value::as_str) else {
        return Err(serde::de::Error::custom(
            "a Bot template's picture must name its engine",
        ));
    };
    // A future Neha may add an avatar engine this build does not know: the
    // template still imports with the generated default picture.
    const KNOWN_ENGINES: [&str; 7] = [
        "vermilion",
        "gummy",
        "dice",
        "grokbot",
        "cat_ears",
        "cat_coats",
        "pixel_guild",
    ];
    if !KNOWN_ENGINES.contains(&engine) {
        return Ok(None);
    }
    let picture: BotPicture = serde_json::from_value(value).map_err(serde::de::Error::custom)?;
    picture.validate().map_err(serde::de::Error::custom)?;
    Ok(Some(picture))
}

/// Parses a `.neha-bot` document from its raw bytes.
///
/// The bounds are enforced before parsing: at most [`MAX_BOT_TEMPLATE_BYTES`]
/// bytes, valid UTF-8, and exactly one JSON value with no trailing text. A
/// newer format version is refused with a message asking to update Neha.
pub fn parse_bot_template(bytes: &[u8]) -> Result<BotTemplate, TemplateError> {
    if bytes.len() > MAX_BOT_TEMPLATE_BYTES {
        return Err(TemplateError::invalid(format!(
            "a Bot template holds at most {} KiB",
            MAX_BOT_TEMPLATE_BYTES / 1024
        )));
    }
    let text = std::str::from_utf8(bytes)
        .map_err(|_| TemplateError::invalid("a Bot template must be UTF-8 JSON"))?;
    let value: Value = serde_json::from_str(text).map_err(|error| {
        TemplateError::invalid(format!(
            "a Bot template must be one JSON document with no trailing text: {error}"
        ))
    })?;
    parse_bot_template_value(value)
}

/// Parses one template from an already decoded JSON value.
///
/// The format and version are checked before the strict field schema, so a
/// future version always reports that Neha needs updating instead of an
/// unknown field.
pub fn parse_bot_template_value(value: Value) -> Result<BotTemplate, TemplateError> {
    let Some(object) = value.as_object() else {
        return Err(TemplateError::invalid(
            "a Bot template must be a JSON object",
        ));
    };
    match object.get("format").and_then(Value::as_str) {
        Some(BOT_TEMPLATE_FORMAT) => {}
        Some(other) => {
            return Err(TemplateError::invalid(format!(
                "a Bot template's format must be {BOT_TEMPLATE_FORMAT:?}, not {other:?}"
            )));
        }
        None => {
            return Err(TemplateError::invalid(format!(
                "a Bot template's format must be {BOT_TEMPLATE_FORMAT:?}"
            )));
        }
    }
    let Some(version) = object.get("version").and_then(Value::as_u64) else {
        return Err(TemplateError::invalid(
            "a Bot template states its version as a non-negative integer",
        ));
    };
    if version != u64::from(BOT_TEMPLATE_VERSION) {
        return Err(unsupported_version(version));
    }
    let template: BotTemplate = serde_json::from_value(value).map_err(|error| {
        TemplateError::invalid(format!("a Bot template does not fit its schema: {error}"))
    })?;
    template.validate()?;
    Ok(template)
}

/// Parses one template from a borrowed JSON value.
pub fn from_json_value(value: &Value) -> Result<BotTemplate, TemplateError> {
    parse_bot_template_value(value.clone())
}

/// Builds the error a template in another version returns.
fn unsupported_version(version: u64) -> TemplateError {
    TemplateError::invalid(format!(
        "this Bot template is version {version}, but this Neha reads version \
         {BOT_TEMPLATE_VERSION}; update Neha to import it"
    ))
}

/// Checks a template name: trimmed non-empty, bounded, no control characters.
fn validate_template_name(name: &str) -> Result<(), TemplateError> {
    if name.trim().is_empty() {
        return Err(TemplateError::invalid("a Bot template needs a name"));
    }
    if name.chars().any(char::is_control) {
        return Err(TemplateError::invalid(
            "a Bot template's name cannot carry control characters",
        ));
    }
    if name.trim().chars().count() > MAX_TEMPLATE_NAME_CHARS {
        return Err(TemplateError::invalid(format!(
            "a Bot template's name holds at most {MAX_TEMPLATE_NAME_CHARS} characters"
        )));
    }
    Ok(())
}

/// Checks a template description: bounded and one line; may be empty.
fn validate_template_description(description: &str) -> Result<(), TemplateError> {
    if description.chars().any(is_description_control) {
        return Err(TemplateError::invalid(
            "a Bot template's description is one line without control characters",
        ));
    }
    if description.chars().count() > MAX_DESCRIPTION_CHARS {
        return Err(TemplateError::invalid(format!(
            "a Bot template's description holds at most {MAX_DESCRIPTION_CHARS} characters"
        )));
    }
    Ok(())
}

/// Whether a character cannot appear in a one-line description.
fn is_description_control(character: char) -> bool {
    character.is_control() || matches!(character, '\u{2028}' | '\u{2029}')
}

/// Checks one picture's engine-specific values.
fn validate_template_picture(picture: &BotPicture) -> Result<(), TemplateError> {
    picture.validate().map_err(|message| {
        TemplateError::invalid(format!("a Bot template's picture is invalid: {message}"))
    })
}

/// Checks owner guidelines: count, per-entry text, and total characters.
///
/// Guidelines are long-form rules, so newlines and tabs remain; every other
/// control character is refused and blank entries are dropped by the curator.
fn validate_guidelines(guidelines: &[String]) -> Result<(), TemplateError> {
    if guidelines.len() > MAX_TEMPLATE_GUIDELINES {
        return Err(TemplateError::invalid(format!(
            "a Bot template holds at most {MAX_TEMPLATE_GUIDELINES} guidelines"
        )));
    }
    let mut total = 0usize;
    for guideline in guidelines {
        let trimmed = guideline.trim();
        if trimmed.is_empty() {
            return Err(TemplateError::invalid(
                "a Bot template's guidelines cannot be empty",
            ));
        }
        if guideline
            .chars()
            .any(|character| character.is_control() && !matches!(character, '\n' | '\t'))
        {
            return Err(TemplateError::invalid(
                "a Bot template's guidelines carry only newline and tab as control characters",
            ));
        }
        total += trimmed.chars().count();
    }
    if total > MAX_TEMPLATE_GUIDELINES_CHARS {
        return Err(TemplateError::invalid(format!(
            "a Bot template's guidelines hold at most {MAX_TEMPLATE_GUIDELINES_CHARS} characters"
        )));
    }
    Ok(())
}

/// Checks starter prompts: count, per-entry text, and uniqueness.
///
/// A Bot creation reuses this check so a template's starter prompts and a
/// recorded Bot's starter prompts share one authority.
pub fn validate_starter_prompts(prompts: &[String]) -> Result<(), TemplateError> {
    if prompts.len() > MAX_TEMPLATE_STARTER_PROMPTS {
        return Err(TemplateError::invalid(format!(
            "a Bot template holds at most {MAX_TEMPLATE_STARTER_PROMPTS} starter prompts"
        )));
    }
    let mut seen = HashSet::new();
    for prompt in prompts {
        let trimmed = prompt.trim();
        if trimmed.is_empty() {
            return Err(TemplateError::invalid(
                "a Bot template's starter prompts cannot be empty",
            ));
        }
        if prompt.chars().any(char::is_control) {
            return Err(TemplateError::invalid(
                "a Bot template's starter prompts cannot carry control characters",
            ));
        }
        if trimmed.chars().count() > MAX_TEMPLATE_STARTER_PROMPT_CHARS {
            return Err(TemplateError::invalid(format!(
                "a Bot template's starter prompt holds at most {MAX_TEMPLATE_STARTER_PROMPT_CHARS} characters"
            )));
        }
        if !seen.insert(trimmed) {
            return Err(TemplateError::invalid(
                "a Bot template's starter prompts do not repeat",
            ));
        }
    }
    Ok(())
}

/// Checks template skills, their references, scripts, and total size.
fn validate_skills(skills: &[BotTemplateSkill]) -> Result<(), TemplateError> {
    if skills.len() > MAX_TEMPLATE_SKILLS {
        return Err(TemplateError::invalid(format!(
            "a Bot template holds at most {MAX_TEMPLATE_SKILLS} skills"
        )));
    }
    let mut names = HashSet::new();
    for skill in skills {
        if !SkillAdded::valid_name(&skill.name) {
            return Err(TemplateError::invalid(
                "a Bot template skill name is 1 to 64 lowercase letters, digits, or hyphens, \
                 and does not begin or end with a hyphen",
            ));
        }
        if !names.insert(skill.name.as_str()) {
            return Err(TemplateError::invalid(
                "a Bot template carries one skill under each name",
            ));
        }
        if skill.description.trim().is_empty()
            || skill.description.chars().count() > MAX_TEMPLATE_SKILL_DESCRIPTION_CHARS
        {
            return Err(TemplateError::invalid(format!(
                "a Bot template skill description has 1 to {MAX_TEMPLATE_SKILL_DESCRIPTION_CHARS} characters"
            )));
        }
        if skill.body.len() > MAX_SKILL_BODY_BYTES {
            return Err(TemplateError::invalid(format!(
                "a Bot template skill body is at most {MAX_SKILL_BODY_BYTES} bytes"
            )));
        }
        if skill.references.len() > MAX_TEMPLATE_SKILL_REFERENCES {
            return Err(TemplateError::invalid(format!(
                "a Bot template skill carries at most {MAX_TEMPLATE_SKILL_REFERENCES} references"
            )));
        }
        let mut reference_names = HashSet::new();
        for reference in &skill.references {
            if !valid_skill_file_path(&reference.name) {
                return Err(TemplateError::invalid(
                    "a Bot template skill reference name is a relative path inside its directory",
                ));
            }
            if !reference_names.insert(reference.name.as_str()) {
                return Err(TemplateError::invalid(
                    "a Bot template skill carries one reference under each name",
                ));
            }
            if reference.content.len() > MAX_TEMPLATE_SKILL_FILE_BYTES {
                return Err(TemplateError::invalid(format!(
                    "a Bot template skill reference holds at most {MAX_TEMPLATE_SKILL_FILE_BYTES} bytes"
                )));
            }
        }
        if skill.scripts.len() > MAX_TEMPLATE_SKILL_SCRIPTS {
            return Err(TemplateError::invalid(format!(
                "a Bot template skill carries at most {MAX_TEMPLATE_SKILL_SCRIPTS} scripts"
            )));
        }
        let mut script_names = HashSet::new();
        for script in &skill.scripts {
            if !valid_template_script_name(&script.name) {
                return Err(TemplateError::invalid(
                    "a Bot template skill script name is one path component ending in .ps1, \
                     .py, .js, .mjs, or .cjs",
                ));
            }
            if !script_names.insert(script.name.as_str()) {
                return Err(TemplateError::invalid(
                    "a Bot template skill carries one script under each name",
                ));
            }
            if script.content.len() > MAX_TEMPLATE_SKILL_FILE_BYTES {
                return Err(TemplateError::invalid(format!(
                    "a Bot template skill script holds at most {MAX_TEMPLATE_SKILL_FILE_BYTES} bytes"
                )));
            }
        }
        let bytes = serde_json::to_vec(skill).map_err(|error| {
            TemplateError::invalid(format!(
                "a Bot template skill cannot be serialized: {error}"
            ))
        })?;
        if bytes.len() > MAX_TEMPLATE_SKILL_TOTAL_BYTES {
            return Err(TemplateError::invalid(format!(
                "a Bot template skill holds at most {} KiB in total",
                MAX_TEMPLATE_SKILL_TOTAL_BYTES / 1024
            )));
        }
    }
    Ok(())
}

/// Whether a template skill script name is a record-valid script name with a
/// suffix a Windows Computer runs as a skill script.
///
/// The record's [`valid_script_name`] accepts any one safe path component; a
/// template goes further and accepts only the suffixes the Windows runner
/// executes (`.ps1`, `.py`, `.js`, `.mjs`, `.cjs`), so an imported template can
/// never drop a `.bat`, `.cmd`, `.exe`, or extensionless script.
fn valid_template_script_name(name: &str) -> bool {
    if !valid_script_name(name) {
        return false;
    }
    let Some((stem, extension)) = name.rsplit_once('.') else {
        return false;
    };
    !stem.is_empty()
        && ["ps1", "py", "js", "mjs", "cjs"]
            .iter()
            .any(|allowed| extension.eq_ignore_ascii_case(allowed))
}

/// Checks recommended plugins: count, unique identifiers, and bounded text.
fn validate_recommended_plugins(plugins: &[BotTemplatePlugin]) -> Result<(), TemplateError> {
    if plugins.len() > MAX_TEMPLATE_PLUGINS {
        return Err(TemplateError::invalid(format!(
            "a Bot template holds at most {MAX_TEMPLATE_PLUGINS} recommended plugins"
        )));
    }
    let mut ids = HashSet::new();
    for plugin in plugins {
        validate_plugin_text(&plugin.plugin_id, "plugin identifier", true)?;
        validate_plugin_text(&plugin.name, "plugin name", true)?;
        if plugin.reason.chars().count() > MAX_TEMPLATE_PLUGIN_REASON_CHARS {
            return Err(TemplateError::invalid(format!(
                "a Bot template's plugin reason holds at most {MAX_TEMPLATE_PLUGIN_REASON_CHARS} characters"
            )));
        }
        if plugin.reason.chars().any(char::is_control) {
            return Err(TemplateError::invalid(
                "a Bot template's plugin reason cannot carry control characters",
            ));
        }
        if !ids.insert(plugin.plugin_id.trim()) {
            return Err(TemplateError::invalid(
                "a Bot template recommends one plugin under each identifier",
            ));
        }
    }
    Ok(())
}

/// Checks one plugin text field: bounded, non-empty when required, printable.
fn validate_plugin_text(value: &str, what: &str, required: bool) -> Result<(), TemplateError> {
    let trimmed = value.trim();
    if required && trimmed.is_empty() {
        return Err(TemplateError::invalid(format!(
            "a Bot template's {what} cannot be empty"
        )));
    }
    if trimmed.chars().count() > MAX_TEMPLATE_PLUGIN_TEXT_CHARS {
        return Err(TemplateError::invalid(format!(
            "a Bot template's {what} holds at most {MAX_TEMPLATE_PLUGIN_TEXT_CHARS} characters"
        )));
    }
    if value.chars().any(char::is_control) {
        return Err(TemplateError::invalid(format!(
            "a Bot template's {what} cannot carry control characters"
        )));
    }
    Ok(())
}

/// Checks setup notes: count, per-entry text.
fn validate_setup_notes(notes: &[String]) -> Result<(), TemplateError> {
    if notes.len() > MAX_TEMPLATE_SETUP_NOTES {
        return Err(TemplateError::invalid(format!(
            "a Bot template holds at most {MAX_TEMPLATE_SETUP_NOTES} setup notes"
        )));
    }
    for note in notes {
        let trimmed = note.trim();
        if trimmed.is_empty() {
            return Err(TemplateError::invalid(
                "a Bot template's setup notes cannot be empty",
            ));
        }
        if note.chars().any(char::is_control) {
            return Err(TemplateError::invalid(
                "a Bot template's setup notes cannot carry control characters",
            ));
        }
        if trimmed.chars().count() > MAX_TEMPLATE_SETUP_NOTE_CHARS {
            return Err(TemplateError::invalid(format!(
                "a Bot template's setup note holds at most {MAX_TEMPLATE_SETUP_NOTE_CHARS} characters"
            )));
        }
    }
    Ok(())
}

/// Scans every text field of a template for credentials and personal details.
///
/// High-confidence credentials (API keys, private keys, authorization and
/// scheme credentials, inline-password URIs, and standalone JWTs) are
/// `HardBlock`; email addresses, phone numbers, local home paths, and private
/// IPv4 addresses are `SoftWarning`. Hits appear in field order and then in
/// text order, and a hard hit always wins over a soft hit on the same text.
#[must_use]
pub fn scan_template_secrets(template: &BotTemplate) -> TemplateSecretScan {
    let mut hits = Vec::new();
    scan_template_text("name", &template.name, &mut hits);
    scan_template_text("description", &template.description, &mut hits);
    if let Some(instructions) = &template.instructions {
        scan_template_text("instructions", instructions, &mut hits);
    }
    for (index, guideline) in template.guidelines.iter().enumerate() {
        scan_template_text(&format!("guidelines[{index}]"), guideline, &mut hits);
    }
    for (index, prompt) in template.starter_prompts.iter().enumerate() {
        scan_template_text(&format!("starter_prompts[{index}]"), prompt, &mut hits);
    }
    for (index, skill) in template.skills.iter().enumerate() {
        scan_template_text(&format!("skills[{index}].name"), &skill.name, &mut hits);
        scan_template_text(
            &format!("skills[{index}].description"),
            &skill.description,
            &mut hits,
        );
        scan_template_text(&format!("skills[{index}].body"), &skill.body, &mut hits);
        for (reference_index, reference) in skill.references.iter().enumerate() {
            scan_template_text(
                &format!("skills[{index}].references[{reference_index}].name"),
                &reference.name,
                &mut hits,
            );
            scan_template_text(
                &format!("skills[{index}].references[{reference_index}].content"),
                &reference.content,
                &mut hits,
            );
        }
        for (script_index, script) in skill.scripts.iter().enumerate() {
            scan_template_text(
                &format!("skills[{index}].scripts[{script_index}].name"),
                &script.name,
                &mut hits,
            );
            scan_template_text(
                &format!("skills[{index}].scripts[{script_index}].content"),
                &script.content,
                &mut hits,
            );
        }
    }
    for (index, plugin) in template.recommended_plugins.iter().enumerate() {
        scan_template_text(
            &format!("recommended_plugins[{index}].plugin_id"),
            &plugin.plugin_id,
            &mut hits,
        );
        scan_template_text(
            &format!("recommended_plugins[{index}].name"),
            &plugin.name,
            &mut hits,
        );
        scan_template_text(
            &format!("recommended_plugins[{index}].reason"),
            &plugin.reason,
            &mut hits,
        );
    }
    for (index, note) in template.setup_notes.iter().enumerate() {
        scan_template_text(&format!("setup_notes[{index}]"), note, &mut hits);
    }
    TemplateSecretScan { hits }
}

/// Scans one free-form text field for credentials and personal details.
///
/// This is the single scanning authority behind [`scan_template_secrets`]:
/// a template field, a Skill document field, or any other shared text uses the
/// same high-confidence `HardBlock` rules and `SoftWarning` heuristics. Hits
/// carry the path the caller supplied and a bounded snippet; a hard-block hit
/// replaces its credential with `[redacted]` and never returns the matched
/// secret itself.
#[must_use]
pub fn scan_secret_text(path: &str, text: &str) -> Vec<TemplateSecretHit> {
    let mut hits = Vec::new();
    scan_template_text(path, text, &mut hits);
    hits
}

/// Masks every high-confidence credential in one text with `[redacted]`.
///
/// This applies the same hard-block rules as [`scan_template_secrets`] to an
/// arbitrary string, so a recorded tool argument never keeps a credential the
/// template screen would refuse. Personal details a person reviews are left
/// alone: they are not secrets.
#[must_use]
pub fn mask_template_credentials(text: &str) -> String {
    if text.is_empty() {
        return String::new();
    }
    let mut spans: Vec<Range<usize>> = crate::redact::credential_spans(text);
    spans.extend(anthropic_key_spans(text));
    spans.extend(jwt_spans(text));
    spans.sort_by_key(|span| (span.start, std::cmp::Reverse(span.end)));

    let mut masked = String::with_capacity(text.len());
    let mut cursor = 0;
    for span in spans {
        if span.start < cursor || span.end > text.len() || span.start >= span.end {
            continue;
        }
        masked.push_str(&text[cursor..span.start]);
        masked.push_str(crate::redact::REDACTED);
        cursor = span.end;
    }
    masked.push_str(&text[cursor..]);
    masked
}

/// Masks high-confidence credentials in every string of a recorded JSON value.
///
/// The walk preserves the shape of the value so a reader still sees which
/// fields a call named; only credential spans change.
#[must_use]
pub fn scrub_template_arguments(value: &Value) -> Value {
    match value {
        Value::String(text) => Value::String(mask_template_credentials(text)),
        Value::Array(items) => Value::Array(items.iter().map(scrub_template_arguments).collect()),
        Value::Object(entries) => Value::Object(
            entries
                .iter()
                .map(|(key, value)| {
                    (
                        mask_template_credentials(key),
                        scrub_template_arguments(value),
                    )
                })
                .collect(),
        ),
        other => other.clone(),
    }
}

/// Scans one text field and appends its hits in text order.
fn scan_template_text(path: &str, text: &str, hits: &mut Vec<TemplateSecretHit>) {
    if text.is_empty() {
        return;
    }
    let mut hard: Vec<(Range<usize>, TemplateSecretRule)> = Vec::new();
    for span in crate::redact::credential_spans(text) {
        let rule = classify_credential(text, &span);
        push_disjoint(&mut hard, span, rule);
    }
    for span in anthropic_key_spans(text) {
        push_disjoint(&mut hard, span, TemplateSecretRule::ApiKey);
    }
    for span in jwt_spans(text) {
        push_disjoint(&mut hard, span, TemplateSecretRule::Jwt);
    }
    hard.sort_by_key(|(span, _)| span.start);
    let hard_spans: Vec<Range<usize>> = hard.iter().map(|(span, _)| span.clone()).collect();

    let mut soft: Vec<(Range<usize>, TemplateSecretRule)> = Vec::new();
    soft.extend(
        email_spans(text)
            .into_iter()
            .map(|span| (span, TemplateSecretRule::Email)),
    );
    soft.extend(
        phone_spans(text)
            .into_iter()
            .map(|span| (span, TemplateSecretRule::Phone)),
    );
    soft.extend(
        home_path_spans(text)
            .into_iter()
            .map(|span| (span, TemplateSecretRule::HomePath)),
    );
    soft.extend(
        private_ip_spans(text)
            .into_iter()
            .map(|span| (span, TemplateSecretRule::PrivateIp)),
    );
    soft.sort_by(|left, right| {
        left.0
            .start
            .cmp(&right.0.start)
            .then_with(|| right.0.end.cmp(&left.0.end))
    });

    let mut soft_kept: Vec<(Range<usize>, TemplateSecretRule)> = Vec::new();
    for (span, rule) in soft {
        if hard.iter().any(|(kept, _)| overlaps(kept, &span)) {
            continue;
        }
        if soft_kept.iter().any(|(kept, _)| overlaps(kept, &span)) {
            continue;
        }
        soft_kept.push((span, rule));
    }

    let mut candidates: Vec<(Range<usize>, TemplateSecretSeverity, TemplateSecretRule)> =
        Vec::new();
    candidates.extend(
        hard.into_iter()
            .map(|(span, rule)| (span, TemplateSecretSeverity::HardBlock, rule)),
    );
    candidates.extend(
        soft_kept
            .into_iter()
            .map(|(span, rule)| (span, TemplateSecretSeverity::SoftWarning, rule)),
    );
    candidates.sort_by_key(|(span, _, _)| span.start);
    for (span, severity, rule) in candidates {
        let snippet = match severity {
            TemplateSecretSeverity::HardBlock => hard_snippet(text, &span, &hard_spans),
            TemplateSecretSeverity::SoftWarning => soft_snippet(text, &span, &hard_spans),
        };
        hits.push(TemplateSecretHit {
            path: path.to_owned(),
            severity,
            rule,
            snippet,
        });
    }
}

/// Adds a hard hit when it does not overlap an earlier one.
fn push_disjoint(
    hits: &mut Vec<(Range<usize>, TemplateSecretRule)>,
    span: Range<usize>,
    rule: TemplateSecretRule,
) {
    if hits.iter().any(|(kept, _)| overlaps(kept, &span)) {
        return;
    }
    hits.push((span, rule));
}

/// Whether two byte ranges share at least one byte.
fn overlaps(left: &Range<usize>, right: &Range<usize>) -> bool {
    left.start < right.end && right.start < left.end
}

/// Classifies one redact credential range as a template rule.
fn classify_credential(text: &str, span: &Range<usize>) -> TemplateSecretRule {
    let matched = &text[span.clone()];
    if matched.starts_with("-----BEGIN ") {
        return TemplateSecretRule::PrivateKey;
    }
    if text[..span.start].ends_with("://") {
        return TemplateSecretRule::InlineCredentialUrl;
    }
    if crate::redact::is_api_key(matched) {
        return TemplateSecretRule::ApiKey;
    }
    TemplateSecretRule::CredentialToken
}

/// The shortest Anthropic key body after `sk-ant-` that counts as a key.
const MIN_ANTHROPIC_KEY_BODY: usize = 8;

/// Finds Anthropic keys the generic `sk-` heuristic skips.
///
/// `redact` only treats an `sk-` token as a key when its body mixes case or
/// carries a digit, which keeps ordinary words such as `sk-learn` as prose. The
/// `sk-ant-` prefix is specific enough that any key-shaped body after it is a
/// credential, even in lowercase.
fn anthropic_key_spans(text: &str) -> Vec<Range<usize>> {
    const PREFIX: &str = "sk-ant-";
    let bytes = text.as_bytes();
    let mut spans = Vec::new();
    let mut at = 0;
    while let Some(offset) = text[at..].find(PREFIX) {
        let start = at + offset;
        at = start + PREFIX.len();
        if start > 0 && bytes[start - 1].is_ascii_alphanumeric() {
            continue;
        }
        let body_start = start + PREFIX.len();
        let mut body_end = body_start;
        while body_end < bytes.len()
            && (bytes[body_end].is_ascii_alphanumeric() || matches!(bytes[body_end], b'-' | b'_'))
        {
            body_end += 1;
        }
        if body_end - body_start >= MIN_ANTHROPIC_KEY_BODY {
            spans.push(start..body_end);
            at = body_end;
        }
    }
    spans
}

/// The shortest standalone JWT this scan recognizes, in characters.
const MIN_JWT_CHARS: usize = 32;

/// The shortest first JWT segment (`eyJ` plus enough base64url characters).
const MIN_JWT_HEADER_CHARS: usize = 8;

/// Whether one byte belongs to a JWT segment.
fn is_jwt_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_')
}

/// Returns the end of the base64url run that begins at `start`.
fn jwt_run_end(bytes: &[u8], start: usize) -> usize {
    let mut end = start;
    while end < bytes.len() && is_jwt_byte(bytes[end]) {
        end += 1;
    }
    end
}

/// Finds standalone three-segment JWT-shaped tokens.
///
/// A token starts with `eyJ`, has three non-empty base64url segments joined by
/// `.`, is at least [`MIN_JWT_CHARS`] characters long, and is bounded by
/// non-token characters. A token inside a longer base64url or dotted run is not
/// reported.
fn jwt_spans(text: &str) -> Vec<Range<usize>> {
    let bytes = text.as_bytes();
    let mut spans = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at] != b'e' || !text[at..].starts_with("eyJ") {
            at += 1;
            continue;
        }
        if at > 0 {
            let previous = bytes[at - 1];
            if is_jwt_byte(previous) || previous == b'.' {
                at += 1;
                continue;
            }
        }
        let header_end = jwt_run_end(bytes, at);
        if header_end - at < MIN_JWT_HEADER_CHARS {
            at = header_end.max(at + 1);
            continue;
        }
        if bytes.get(header_end) != Some(&b'.') {
            at = header_end;
            continue;
        }
        let payload_start = header_end + 1;
        let payload_end = jwt_run_end(bytes, payload_start);
        if payload_end == payload_start {
            at = payload_start.max(at + 1);
            continue;
        }
        if bytes.get(payload_end) != Some(&b'.') {
            at = payload_end;
            continue;
        }
        let signature_start = payload_end + 1;
        let signature_end = jwt_run_end(bytes, signature_start);
        if signature_end == signature_start {
            at = signature_start.max(at + 1);
            continue;
        }
        if signature_end - at < MIN_JWT_CHARS {
            at = signature_end;
            continue;
        }
        if bytes
            .get(signature_end)
            .is_some_and(|byte| is_jwt_byte(*byte) || *byte == b'.')
        {
            at = signature_end;
            continue;
        }
        spans.push(at..signature_end);
        at = signature_end;
    }
    spans
}

/// Whether one byte belongs to an email local part.
fn is_email_local_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'%' | b'+' | b'-')
}

/// Finds likely email addresses.
fn email_spans(text: &str) -> Vec<Range<usize>> {
    let bytes = text.as_bytes();
    let mut spans = Vec::new();
    for (at, byte) in bytes.iter().enumerate() {
        if *byte != b'@' {
            continue;
        }
        let Some(start) = email_local_start(bytes, at) else {
            continue;
        };
        let Some(end) = email_domain_end(bytes, at + 1) else {
            continue;
        };
        spans.push(start..end);
    }
    spans
}

/// Returns the start of an email local part ending at `at`, when it is valid.
fn email_local_start(bytes: &[u8], at: usize) -> Option<usize> {
    let mut start = at;
    while start > 0 && is_email_local_byte(bytes[start - 1]) {
        start -= 1;
    }
    let local = &bytes[start..at];
    if local.is_empty()
        || local[0] == b'.'
        || local[local.len() - 1] == b'.'
        || local.windows(2).any(|pair| pair == b"..")
        || !local.iter().any(u8::is_ascii_alphanumeric)
    {
        return None;
    }
    Some(start)
}

/// Returns the end of a dotted email domain beginning at `start`.
fn email_domain_end(bytes: &[u8], start: usize) -> Option<usize> {
    let mut cursor = start;
    let mut labels = 0usize;
    let mut last_label_start = start;
    loop {
        let label_start = cursor;
        let mut label_end = cursor;
        while label_end < bytes.len()
            && (bytes[label_end].is_ascii_alphanumeric() || bytes[label_end] == b'-')
        {
            label_end += 1;
        }
        if label_end == label_start
            || label_end - label_start > 63
            || bytes[label_start] == b'-'
            || bytes[label_end - 1] == b'-'
        {
            break;
        }
        labels += 1;
        last_label_start = label_start;
        cursor = label_end;
        if bytes.get(cursor) == Some(&b'.') {
            let next = cursor + 1;
            let continues =
                next < bytes.len() && (bytes[next].is_ascii_alphanumeric() || bytes[next] == b'-');
            if continues {
                cursor = next;
                continue;
            }
        }
        break;
    }
    if labels < 2 {
        return None;
    }
    let tld = &bytes[last_label_start..cursor];
    if tld.len() < 2 || !tld.iter().all(u8::is_ascii_alphabetic) {
        return None;
    }
    if bytes
        .get(cursor)
        .is_some_and(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
    {
        return None;
    }
    Some(cursor)
}

/// Finds Chinese mainland mobile numbers and international `+` phone numbers.
fn phone_spans(text: &str) -> Vec<Range<usize>> {
    let bytes = text.as_bytes();
    let mut spans = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at] == b'1'
            && (at == 0 || !bytes[at - 1].is_ascii_alphanumeric())
            && let Some(end) = mainland_mobile_end(bytes, at)
            && bytes
                .get(end)
                .is_none_or(|byte| !byte.is_ascii_alphanumeric())
        {
            spans.push(at..end);
            at = end;
            continue;
        }
        if bytes[at] == b'+'
            && (at == 0 || !bytes[at - 1].is_ascii_alphanumeric())
            && let Some(end) = international_phone_end(bytes, at)
            && bytes
                .get(end)
                .is_none_or(|byte| !byte.is_ascii_alphanumeric())
        {
            spans.push(at..end);
            at = end;
            continue;
        }
        at += 1;
    }
    spans
}

/// Returns the end of an 11-digit Chinese mainland mobile number at `at`.
fn mainland_mobile_end(bytes: &[u8], at: usize) -> Option<usize> {
    if bytes.len() < at + 11 || bytes[at] != b'1' || !(b'3'..=b'9').contains(&bytes[at + 1]) {
        return None;
    }
    if !bytes[at..at + 11].iter().all(u8::is_ascii_digit) {
        return None;
    }
    Some(at + 11)
}

/// Returns the end of an international phone number beginning with `+` at
/// `at`, when it holds 8 to 15 digits with ordinary separators.
fn international_phone_end(bytes: &[u8], at: usize) -> Option<usize> {
    let mut cursor = at + 1;
    let mut digits = 0usize;
    let mut last_digit_end = cursor;
    while cursor < bytes.len() {
        let byte = bytes[cursor];
        if byte.is_ascii_digit() {
            digits += 1;
            if digits > 15 {
                return None;
            }
            cursor += 1;
            last_digit_end = cursor;
        } else if matches!(byte, b' ' | b'-' | b'(' | b')') {
            if digits == 0 && byte != b' ' {
                return None;
            }
            cursor += 1;
        } else {
            break;
        }
    }
    (8..=15).contains(&digits).then_some(last_digit_end)
}

/// Whether a character can precede a local home path.
fn path_boundary_before(bytes: &[u8], at: usize) -> bool {
    at == 0 || {
        let previous = bytes[at - 1];
        !previous.is_ascii_alphanumeric() && !matches!(previous, b'.' | b'_' | b'-')
    }
}

/// Finds local home-directory paths for macOS, Linux, and Windows users.
fn home_path_spans(text: &str) -> Vec<Range<usize>> {
    let bytes = text.as_bytes();
    let mut spans = Vec::new();
    for (at, _) in text.char_indices() {
        if !path_boundary_before(bytes, at) {
            continue;
        }
        let unix = if text[at..].starts_with("/Users/") {
            Some("/Users/".len())
        } else if text[at..].starts_with("/home/") {
            Some("/home/".len())
        } else {
            None
        };
        if let Some(prefix) = unix {
            if let Some(end) = user_name_path_end(text, at + prefix) {
                spans.push(at..end);
            }
        } else if let Some(end) = windows_user_path_end(text, at) {
            spans.push(at..end);
        }
    }
    spans
}

/// Returns the end of one home path's user name, including its trailing
/// separator when present.
fn user_name_path_end(text: &str, start: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut end = start;
    while end < bytes.len() {
        let byte = bytes[end];
        if byte.is_ascii()
            && matches!(
                byte,
                b'/' | b'\\'
                    | b' '
                    | b'\t'
                    | b'\n'
                    | b'\r'
                    | b'"'
                    | b'\''
                    | b'`'
                    | b'<'
                    | b'>'
                    | b'|'
                    | b'?'
                    | b'*'
                    | b':'
                    | b';'
                    | b','
                    | b'('
                    | b')'
                    | b'['
                    | b']'
                    | b'{'
                    | b'}'
            )
        {
            break;
        }
        if byte < 0x20 || byte == 0x7f {
            break;
        }
        end += 1;
    }
    while end > start && !text.is_char_boundary(end) {
        end -= 1;
    }
    if end == start {
        return None;
    }
    if matches!(bytes.get(end), Some(b'/' | b'\\')) {
        end += 1;
    }
    Some(end)
}

/// Returns the end of a `C:\Users\<name>\` or `c:/Users/<name>/` path at `at`.
fn windows_user_path_end(text: &str, at: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    if !matches!(bytes.get(at), Some(b'C' | b'c')) || bytes.get(at + 1) != Some(&b':') {
        return None;
    }
    if !matches!(bytes.get(at + 2), Some(b'\\' | b'/')) {
        return None;
    }
    let users_start = at + 3;
    if bytes.len() < users_start + 6 {
        return None;
    }
    if !bytes[users_start..users_start + 5].eq_ignore_ascii_case(b"Users") {
        return None;
    }
    if !matches!(bytes[users_start + 5], b'\\' | b'/') {
        return None;
    }
    user_name_path_end(text, users_start + 6)
}

/// Finds private IPv4 addresses (`10/8`, `192.168/16`, `172.16/12`).
fn private_ip_spans(text: &str) -> Vec<Range<usize>> {
    let bytes = text.as_bytes();
    let mut spans = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at].is_ascii_digit()
            && let Some(end) = private_ipv4_at(bytes, at)
        {
            spans.push(at..end);
            at = end;
            continue;
        }
        at += 1;
    }
    spans
}

/// Parses one private IPv4 address beginning at `at`.
fn private_ipv4_at(bytes: &[u8], at: usize) -> Option<usize> {
    if at > 0 && (bytes[at - 1].is_ascii_alphanumeric() || bytes[at - 1] == b'.') {
        return None;
    }
    let mut cursor = at;
    let mut octets = [0u16; 4];
    for (index, octet) in octets.iter_mut().enumerate() {
        let start = cursor;
        while cursor < bytes.len() && bytes[cursor].is_ascii_digit() && cursor - start < 3 {
            cursor += 1;
        }
        let length = cursor - start;
        if length == 0 || (length > 1 && bytes[start] == b'0') {
            return None;
        }
        let mut value = 0u16;
        for &digit in &bytes[start..cursor] {
            value = value * 10 + u16::from(digit - b'0');
        }
        if value > 255 {
            return None;
        }
        *octet = value;
        if index < 3 {
            if bytes.get(cursor) != Some(&b'.') {
                return None;
            }
            cursor += 1;
        }
    }
    if bytes
        .get(cursor)
        .is_some_and(|byte| byte.is_ascii_alphanumeric() || *byte == b'.')
    {
        return None;
    }
    let [first, second, _, _] = octets;
    let private = first == 10
        || (first == 192 && second == 168)
        || (first == 172 && (16..=31).contains(&second));
    private.then_some(cursor)
}

/// Returns the start byte index `max_chars` characters before `end`.
fn context_before(text: &str, end: usize, max_chars: usize) -> usize {
    let mut start = end;
    for (count, (index, _)) in text[..end].char_indices().rev().enumerate() {
        if count == max_chars {
            break;
        }
        start = index;
    }
    start
}

/// Returns the end byte index `max_chars` characters after `start`.
fn context_after(text: &str, start: usize, max_chars: usize) -> usize {
    let mut end = start;
    for (count, (index, character)) in text[start..].char_indices().enumerate() {
        if count == max_chars {
            break;
        }
        end = start + index + character.len_utf8();
    }
    end
}

/// Truncates `text` to its first `max_chars` characters.
fn truncate_chars(text: &str, max_chars: usize) -> &str {
    match text.char_indices().nth(max_chars) {
        Some((index, _)) => &text[..index],
        None => text,
    }
}

/// Replaces every control character and line separator with a space so one
/// snippet stays on one line.
fn sanitize_snippet(text: &str) -> String {
    text.chars()
        .map(|character| {
            if character.is_control() || matches!(character, '\u{2028}' | '\u{2029}') {
                ' '
            } else {
                character
            }
        })
        .collect()
}

/// Builds the display snippet of one hard-block hit: surrounding context with
/// every hard-blocked span in the window replaced by `[redacted]`.
fn hard_snippet(text: &str, span: &Range<usize>, hard: &[Range<usize>]) -> String {
    let before = context_before(text, span.start, HARD_SNIPPET_CONTEXT_CHARS);
    let after = context_after(text, span.end, HARD_SNIPPET_CONTEXT_CHARS);
    snippet_text(text, before, after, hard)
}

/// Builds the display snippet of one soft warning: the matched text with a
/// small amount of surrounding context, hiding any hard-blocked span that
/// falls inside that context.
fn soft_snippet(text: &str, span: &Range<usize>, hard: &[Range<usize>]) -> String {
    let matched = &text[span.clone()];
    let matched_chars = matched.chars().count();
    let (before, after) = if matched_chars >= MAX_SNIPPET_CHARS {
        (span.start, span.end)
    } else {
        let room = MAX_SNIPPET_CHARS - matched_chars;
        let side = (room / 2).min(SOFT_SNIPPET_CONTEXT_CHARS);
        (
            context_before(text, span.start, side),
            context_after(text, span.end, side),
        )
    };
    snippet_text(text, before, after, hard)
}

/// Builds one single-line snippet from `text[before..after]`, replacing every
/// hard-blocked span that overlaps the window with `[redacted]`.
fn snippet_text(text: &str, before: usize, after: usize, hard: &[Range<usize>]) -> String {
    const MARKER: &str = "[redacted]";
    let mut raw = String::new();
    let mut cursor = before;
    for span in hard {
        if span.end <= before || span.start >= after {
            continue;
        }
        let start = span.start.max(before);
        let end = span.end.min(after);
        if start < cursor {
            cursor = cursor.max(end);
            continue;
        }
        raw.push_str(&text[cursor..start]);
        raw.push_str(MARKER);
        cursor = end;
    }
    if cursor < after {
        raw.push_str(&text[cursor..after]);
    }
    truncate_chars(&sanitize_snippet(&raw), MAX_SNIPPET_CHARS).to_owned()
}

/// Checks that a card's template file digest and size are a stored template.
pub fn validate_template_file_reference(file: &str, size: u64) -> Result<(), TemplateError> {
    if !is_sha256(file) {
        return Err(TemplateError::invalid(
            "a Bot template file is named by its 64 lowercase hexadecimal SHA-256",
        ));
    }
    if size > MAX_BOT_TEMPLATE_BYTES as u64 {
        return Err(TemplateError::invalid(format!(
            "a Bot template file is at most {} KiB",
            MAX_BOT_TEMPLATE_BYTES / 1024
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::record::{EventDataError, SkillAdded};
    use crate::surface::{BotPictureColour, GummyMaterial};

    fn minimal() -> BotTemplate {
        BotTemplate {
            format: BOT_TEMPLATE_FORMAT.to_owned(),
            version: BOT_TEMPLATE_VERSION,
            name: "Cart".to_owned(),
            description: "A shopping assistant.".to_owned(),
            picture: None,
            instructions: None,
            guidelines: Vec::new(),
            starter_prompts: Vec::new(),
            skills: Vec::new(),
            recommended_plugins: Vec::new(),
            setup_notes: Vec::new(),
        }
    }

    fn with_description(text: &str) -> BotTemplate {
        BotTemplate {
            description: text.to_owned(),
            ..minimal()
        }
    }

    fn make_skill(name: &str) -> BotTemplateSkill {
        BotTemplateSkill {
            name: name.to_owned(),
            description: "Compare prices.".to_owned(),
            body: "# Price Check".to_owned(),
            references: Vec::new(),
            scripts: Vec::new(),
        }
    }

    fn make_plugin(id: &str) -> BotTemplatePlugin {
        BotTemplatePlugin {
            plugin_id: id.to_owned(),
            name: "Office".to_owned(),
            reason: "For spreadsheets.".to_owned(),
        }
    }

    #[test]
    fn a_minimal_template_validates_and_round_trips_canonically() {
        let template = minimal();
        assert!(template.validate().is_ok());
        let bytes = template.to_canonical_bytes().unwrap();
        let back = parse_bot_template(&bytes).unwrap();
        assert_eq!(back, template);
        assert_eq!(back.to_canonical_bytes().unwrap(), bytes);
        let text = String::from_utf8(bytes).unwrap();
        assert!(text.contains("\"format\":\"neha-bot-template\""));
        assert!(text.contains("\"version\":1"));
        assert!(
            !text.contains("guidelines"),
            "empty collections are omitted"
        );
        assert!(!text.contains("picture"), "absent fields are omitted");
        // The public parsers agree with serde and with each other.
        let value = serde_json::to_value(&template).unwrap();
        assert_eq!(parse_bot_template_value(value.clone()).unwrap(), template);
        assert_eq!(from_json_value(&value).unwrap(), template);
        assert_eq!(BotTemplate::from_json_value(&value).unwrap(), template);
        assert_eq!(
            serde_json::from_value::<BotTemplate>(value).unwrap(),
            template
        );
    }

    #[test]
    fn parsing_rejects_bad_envelopes_unknown_fields_and_explicit_nulls() {
        let base = serde_json::to_value(minimal()).unwrap();
        assert!(parse_bot_template(b"").is_err());
        assert!(parse_bot_template(b"not json").is_err());
        assert!(parse_bot_template(&[0xff, 0xfe]).is_err());
        assert!(parse_bot_template(&vec![b' '; MAX_BOT_TEMPLATE_BYTES + 1]).is_err());
        let trailing = format!("{} trailing", serde_json::to_string(&base).unwrap());
        let error = parse_bot_template(trailing.as_bytes()).unwrap_err();
        assert!(error.to_string().contains("trailing"), "{error}");
        assert!(parse_bot_template(b"[]").is_err());
        assert!(parse_bot_template_value(serde_json::json!("text")).is_err());

        // Unknown fields at the top and inside every nested object are refused.
        let mut unknown = base.clone();
        unknown["extra"] = serde_json::json!(true);
        assert!(parse_bot_template_value(unknown).is_err());
        let mut template = minimal();
        template.skills.push(make_skill("price-check"));
        let mut value = serde_json::to_value(&template).unwrap();
        value["skills"][0]["extra"] = serde_json::json!(true);
        assert!(parse_bot_template_value(value).is_err());
        let mut value = serde_json::to_value(&template).unwrap();
        value["skills"][0]["references"] =
            serde_json::json!([{"name":"platforms.md","content":"x","extra":1}]);
        assert!(parse_bot_template_value(value).is_err());

        // Explicit null is never an omitted optional field, including nested.
        for field in ["picture", "instructions"] {
            let mut nulled = base.clone();
            nulled[field] = Value::Null;
            let error = parse_bot_template_value(nulled).unwrap_err();
            assert!(error.to_string().contains("null"), "{field}: {error}");
        }
        let mut nulled = base.clone();
        nulled["guidelines"] = Value::Null;
        assert!(parse_bot_template_value(nulled).is_err());
        let mut value = serde_json::to_value(&template).unwrap();
        value["skills"][0]["references"] = Value::Null;
        assert!(parse_bot_template_value(value).is_err());
        let mut value = serde_json::to_value(&template).unwrap();
        value["skills"][0]["body"] = Value::Null;
        assert!(parse_bot_template_value(value).is_err());
        // Missing required fields are refused by the schema.
        let mut missing = base.clone();
        missing.as_object_mut().unwrap().remove("name");
        assert!(parse_bot_template_value(missing).is_err());
    }

    #[test]
    fn a_wrong_format_or_newer_version_is_reported_before_the_schema() {
        let mut wrong_format = serde_json::to_value(minimal()).unwrap();
        wrong_format["format"] = serde_json::json!("other-template");
        let error = parse_bot_template_value(wrong_format).unwrap_err();
        assert!(error.to_string().contains("neha-bot-template"), "{error}");
        let mut missing_format = serde_json::to_value(minimal()).unwrap();
        missing_format.as_object_mut().unwrap().remove("format");
        assert!(parse_bot_template_value(missing_format).is_err());

        for version in [0_u32, 2, 7] {
            let mut future = serde_json::to_value(minimal()).unwrap();
            future["version"] = serde_json::json!(version);
            // A newer document may also carry fields this build does not know;
            // it still reports the version instead of an unknown field.
            future["new_field"] = serde_json::json!(true);
            let error = parse_bot_template_value(future).unwrap_err();
            assert!(
                error.to_string().contains("update Neha"),
                "version {version}: {error}"
            );
            assert!(error.to_string().contains(&version.to_string()), "{error}");
        }
        let mut bad_version = serde_json::to_value(minimal()).unwrap();
        bad_version["version"] = serde_json::json!("1");
        assert!(parse_bot_template_value(bad_version).is_err());
        let mut negative = serde_json::to_value(minimal()).unwrap();
        negative["version"] = serde_json::json!(-1);
        assert!(parse_bot_template_value(negative).is_err());
        // A constructed template in another version also fails validate().
        let mut future = minimal();
        future.version = BOT_TEMPLATE_VERSION + 1;
        let error = future.validate().unwrap_err();
        assert!(error.to_string().contains("update Neha"), "{error}");
    }

    #[test]
    fn a_picture_tolerates_unknown_engines_and_refuses_invalid_known_ones() {
        let mut value = serde_json::to_value(minimal()).unwrap();
        value["picture"] = serde_json::json!({"engine":"vermilion"});
        let parsed = parse_bot_template_value(value).unwrap();
        assert_eq!(parsed.picture, Some(BotPicture::Vermilion));

        let mut value = serde_json::to_value(minimal()).unwrap();
        value["picture"] = serde_json::json!({"engine":"gummy","material":"lime"});
        let parsed = parse_bot_template_value(value).unwrap();
        assert_eq!(
            parsed.picture,
            Some(BotPicture::Gummy {
                material: GummyMaterial::Lime
            })
        );
        // A complete known engine round-trips.
        let mut value = serde_json::to_value(minimal()).unwrap();
        value["picture"] = serde_json::json!({"engine":"dice","colour":"red","value":7});
        let parsed = parse_bot_template_value(value).unwrap();
        assert_eq!(
            parsed.picture,
            Some(BotPicture::Dice {
                colour: BotPictureColour::Red,
                value: 7
            })
        );
        // An engine a newer Neha added is ignored, not refused.
        let mut value = serde_json::to_value(minimal()).unwrap();
        value["picture"] = serde_json::json!({"engine":"aurora","phase":3});
        let parsed = parse_bot_template_value(value).unwrap();
        assert_eq!(parsed.picture, None);
        // A known engine whose values are invalid is refused.
        for invalid in [
            serde_json::json!({"engine":"dice","colour":"red","value":21}),
            serde_json::json!({"engine":"dice","colour":"red","value":300}),
            serde_json::json!({"engine":"dice","colour":"red"}),
            serde_json::json!({"engine":"dice","colour":"plaid","value":7}),
            serde_json::json!({"engine":"gummy","material":"purple"}),
            serde_json::json!({"engine":"gummy"}),
            serde_json::json!({}),
            serde_json::json!({"engine":7}),
            serde_json::json!("gummy"),
            serde_json::json!(null),
        ] {
            let mut value = serde_json::to_value(minimal()).unwrap();
            value["picture"] = invalid.clone();
            assert!(
                parse_bot_template_value(value).is_err(),
                "picture {invalid} must be refused"
            );
        }
    }

    #[test]
    fn template_text_bounds_are_enforced() {
        // Name.
        let mut template = minimal();
        template.name = "  ".to_owned();
        assert!(template.validate().is_err());
        template.name = "a".repeat(MAX_TEMPLATE_NAME_CHARS);
        assert!(template.validate().is_ok());
        template.name = "a".repeat(MAX_TEMPLATE_NAME_CHARS + 1);
        assert!(template.validate().is_err());
        template.name = "Cart\n".to_owned();
        assert!(template.validate().is_err());

        // Description may be empty, one line, and bounded.
        let mut template = minimal();
        template.description.clear();
        assert!(template.validate().is_ok());
        template.description = "a".repeat(MAX_DESCRIPTION_CHARS);
        assert!(template.validate().is_ok());
        template.description = "a".repeat(MAX_DESCRIPTION_CHARS + 1);
        assert!(template.validate().is_err());
        template.description = "line\nbreak".to_owned();
        assert!(template.validate().is_err());
        template.description = "sep\u{2028}line".to_owned();
        assert!(template.validate().is_err());

        // Instructions are capped in bytes; empty text is allowed.
        let mut template = minimal();
        template.instructions = Some(String::new());
        assert!(template.validate().is_ok());
        template.instructions = Some("a".repeat(MAX_INSTRUCTIONS_BYTES));
        assert!(template.validate().is_ok());
        template.instructions = Some("a".repeat(MAX_INSTRUCTIONS_BYTES + 1));
        assert!(template.validate().is_err());
    }

    #[test]
    fn guideline_prompt_and_note_bounds_are_enforced() {
        // Guidelines: count, non-blank, multiline allowed, total characters.
        let mut template = minimal();
        template.guidelines = vec!["rule".to_owned(); MAX_TEMPLATE_GUIDELINES];
        assert!(template.validate().is_ok());
        template.guidelines.push("one more".to_owned());
        assert!(template.validate().is_err());

        let mut template = minimal();
        template.guidelines = vec!["  \n\t ".to_owned()];
        assert!(template.validate().is_err());
        template.guidelines = vec!["line one\nline two\tindented".to_owned()];
        assert!(template.validate().is_ok());
        template.guidelines = vec!["bell\u{0007}".to_owned()];
        assert!(template.validate().is_err());

        let mut template = minimal();
        let each = "a".repeat(MAX_TEMPLATE_GUIDELINES_CHARS / 2);
        template.guidelines = vec![each.clone(), each];
        assert!(template.validate().is_ok());
        template.guidelines = vec!["a".repeat(MAX_TEMPLATE_GUIDELINES_CHARS + 1)];
        assert!(template.validate().is_err());

        // Starter prompts: count, text, uniqueness.
        let mut template = minimal();
        template.starter_prompts = vec!["one".to_owned(), "two".to_owned(), "three".to_owned()];
        assert!(template.validate().is_ok());
        template.starter_prompts.push("four".to_owned());
        assert!(template.validate().is_err());

        let mut template = minimal();
        template.starter_prompts = vec!["x".repeat(MAX_TEMPLATE_STARTER_PROMPT_CHARS)];
        assert!(template.validate().is_ok());
        template.starter_prompts[0].push('x');
        assert!(template.validate().is_err());

        let mut template = minimal();
        template.starter_prompts = vec!["  ".to_owned()];
        assert!(template.validate().is_err());
        template.starter_prompts = vec!["two\nlines".to_owned()];
        assert!(template.validate().is_err());
        template.starter_prompts = vec!["same".to_owned(), " same ".to_owned()];
        assert!(template.validate().is_err());

        // Setup notes: count, text, controls.
        let mut template = minimal();
        template.setup_notes = vec!["note".to_owned(); MAX_TEMPLATE_SETUP_NOTES];
        assert!(template.validate().is_ok());
        template.setup_notes.push("more".to_owned());
        assert!(template.validate().is_err());
        template.setup_notes = vec![" ".to_owned()];
        assert!(template.validate().is_err());
        template.setup_notes = vec!["a".repeat(MAX_TEMPLATE_SETUP_NOTE_CHARS + 1)];
        assert!(template.validate().is_err());
        template.setup_notes = vec!["tab\there".to_owned()];
        assert!(template.validate().is_err());
    }

    #[test]
    fn skill_bounds_and_names_are_enforced() {
        // Skill count and unique valid names.
        let mut template = minimal();
        template.skills = (0..MAX_TEMPLATE_SKILLS)
            .map(|index| make_skill(&format!("skill-{index}")))
            .collect();
        assert!(template.validate().is_ok());
        template.skills.push(make_skill("seventeen"));
        assert!(template.validate().is_err());
        let mut template = minimal();
        template.skills = vec![make_skill("price-check"), make_skill("price-check")];
        assert!(template.validate().is_err());
        for bad in [
            "-lead",
            "trail-",
            "Upper",
            "has space",
            "has/slash",
            "a",
            "",
        ] {
            let mut template = minimal();
            template.skills = vec![make_skill(bad)];
            if bad == "a" {
                assert!(template.validate().is_ok(), "one letter is a valid name");
            } else {
                assert!(template.validate().is_err(), "skill name {bad:?}");
            }
        }

        // Description, body.
        let mut template = minimal();
        template.skills = vec![make_skill("price-check")];
        template.skills[0].description = " ".to_owned();
        assert!(template.validate().is_err());
        template.skills[0].description = "a".repeat(1024);
        template.skills[0].body = "a".repeat(MAX_SKILL_BODY_BYTES);
        assert!(template.validate().is_ok());
        template.skills[0].description.push('a');
        assert!(template.validate().is_err());
        template.skills[0].description = "ok".to_owned();
        template.skills[0].body.push('a');
        assert!(template.validate().is_err());

        // References: count, path shape, uniqueness, content bound.
        let mut entry = make_skill("price-check");
        entry.references = (0..MAX_TEMPLATE_SKILL_REFERENCES)
            .map(|index| BotTemplateReference {
                name: format!("docs/ref-{index}.md"),
                content: "text".to_owned(),
            })
            .collect();
        let mut template = minimal();
        template.skills = vec![entry];
        assert!(template.validate().is_ok());
        let mut too_many = template.clone();
        too_many.skills[0].references.push(BotTemplateReference {
            name: "extra.md".to_owned(),
            content: String::new(),
        });
        assert!(too_many.validate().is_err());
        let mut duplicate = template.clone();
        duplicate.skills[0].references[1].name = "docs/ref-0.md".to_owned();
        assert!(duplicate.validate().is_err());
        for bad in [
            "",
            "/abs.md",
            "../escape.md",
            "a/../b.md",
            "a//b.md",
            "trailing/",
        ] {
            let mut bad_ref = template.clone();
            bad_ref.skills[0].references[0].name = bad.to_owned();
            assert!(bad_ref.validate().is_err(), "reference path {bad:?}");
        }
        let mut big = template.clone();
        big.skills[0].references[0].content = "a".repeat(MAX_TEMPLATE_SKILL_FILE_BYTES + 1);
        assert!(big.validate().is_err());

        // Scripts: count, suffix rule, uniqueness, content bound.
        let mut entry = make_skill("price-check");
        entry.scripts = (0..MAX_TEMPLATE_SKILL_SCRIPTS)
            .map(|index| BotTemplateSkillScript {
                name: format!("tool-{index}.py"),
                content: "print(1)".to_owned(),
            })
            .collect();
        let mut template = minimal();
        template.skills = vec![entry];
        assert!(template.validate().is_ok());
        let mut too_many = template.clone();
        too_many.skills[0].scripts.push(BotTemplateSkillScript {
            name: "extra.js".to_owned(),
            content: String::new(),
        });
        assert!(too_many.validate().is_err());
        let mut duplicate = template.clone();
        duplicate.skills[0].scripts[1].name = "tool-0.py".to_owned();
        assert!(duplicate.validate().is_err());
        for allowed in [
            "run.ps1", "RUN.PS1", "tool.py", "tool.js", "tool.mjs", "tool.cjs",
        ] {
            let mut ok = template.clone();
            ok.skills[0].scripts[0].name = allowed.to_owned();
            assert!(ok.validate().is_ok(), "script {allowed} is allowed");
        }
        for bad in [
            "run.sh",
            "run.bat",
            "run.cmd",
            "run.exe",
            "run.com",
            "run.vbs",
            "run.scr",
            "run.pif",
            "run.msi",
            "noext",
            ".py",
            "dir/run.py",
            "run.py.txt",
            "bad name.py",
        ] {
            let mut bad_script = template.clone();
            bad_script.skills[0].scripts[0].name = bad.to_owned();
            assert!(bad_script.validate().is_err(), "script {bad:?}");
        }
        let mut big = template.clone();
        big.skills[0].scripts[0].content = "a".repeat(MAX_TEMPLATE_SKILL_FILE_BYTES + 1);
        assert!(big.validate().is_err());

        // Per-skill total serialized size bound.
        let mut template = minimal();
        let mut big_skill = make_skill("price-check");
        big_skill.body = "b".repeat(MAX_SKILL_BODY_BYTES);
        big_skill.references = (0..4)
            .map(|index| BotTemplateReference {
                name: format!("big-{index}.md"),
                content: "r".repeat(60 * 1024),
            })
            .collect();
        template.skills = vec![big_skill];
        assert!(
            template.validate().is_err(),
            "one skill over 256 KiB is refused"
        );
    }

    #[test]
    fn plugin_bounds_and_identifiers_are_enforced() {
        let mut template = minimal();
        template.recommended_plugins = (0..MAX_TEMPLATE_PLUGINS)
            .map(|index| make_plugin(&format!("plugin-{index}")))
            .collect();
        assert!(template.validate().is_ok());
        template.recommended_plugins.push(make_plugin("extra"));
        assert!(template.validate().is_err());

        let mut template = minimal();
        template.recommended_plugins = vec![make_plugin("office"), make_plugin("office")];
        assert!(template.validate().is_err());

        for (what, value) in [
            ("plugin_id", " ".to_owned()),
            ("plugin_id", "a".repeat(121)),
            ("plugin_id", "line\nbreak".to_owned()),
            ("name", " ".to_owned()),
            ("name", "a".repeat(121)),
            ("name", "ctrl\u{0007}".to_owned()),
            ("reason", "a".repeat(201)),
            ("reason", "ctrl\u{0007}".to_owned()),
        ] {
            let mut template = minimal();
            let mut entry = make_plugin("office");
            match what {
                "plugin_id" => entry.plugin_id = value,
                "name" => entry.name = value,
                _ => entry.reason = value,
            }
            template.recommended_plugins = vec![entry];
            assert!(template.validate().is_err(), "{what} must be refused");
        }
        let mut template = minimal();
        let mut entry = make_plugin("office");
        entry.reason.clear();
        template.recommended_plugins = vec![entry];
        assert!(template.validate().is_ok(), "an empty reason is allowed");
    }

    #[test]
    fn the_whole_template_never_exceeds_its_byte_cap() {
        let mut template = minimal();
        for index in 0..MAX_TEMPLATE_SKILLS {
            let mut entry = make_skill(&format!("skill-{index}"));
            entry.body = "b".repeat(MAX_SKILL_BODY_BYTES);
            entry.references = (0..3)
                .map(|reference| BotTemplateReference {
                    name: format!("big-{reference}.md"),
                    content: "r".repeat(60 * 1024),
                })
                .collect();
            template.skills.push(entry);
        }
        let error = template.validate().unwrap_err();
        assert!(
            error.to_string().contains("KiB"),
            "the whole-file cap reports: {error}"
        );
        assert!(parse_bot_template(&vec![b'a'; MAX_BOT_TEMPLATE_BYTES + 1]).is_err());
    }

    fn scan_one(text: &str) -> TemplateSecretScan {
        scan_template_secrets(&with_description(text))
    }

    #[test]
    fn hard_blocked_credentials_are_detected_and_redacted() {
        let cases: [(&str, TemplateSecretRule, &str); 17] = [
            (
                "sk-proj-Abc123defGHI456jkl",
                TemplateSecretRule::ApiKey,
                "sk-proj-Abc123defGHI456jkl",
            ),
            (
                "sk-ant-api03-AbCdEf1234567890xyz",
                TemplateSecretRule::ApiKey,
                "sk-ant-api03-AbCdEf1234567890xyz",
            ),
            (
                "sk-ant-alllowercasebodyvalue",
                TemplateSecretRule::ApiKey,
                "sk-ant-alllowercasebodyvalue",
            ),
            (
                "ghp_abcdefghijklmnopqrstuvwxyz0123456789",
                TemplateSecretRule::ApiKey,
                "ghp_abcdefghijklmnopqrstuvwxyz0123456789",
            ),
            (
                "gho_abcdefghijklmnopqrstuvwxyz0123456789",
                TemplateSecretRule::ApiKey,
                "gho_abcdefghijklmnopqrstuvwxyz0123456789",
            ),
            (
                "github_pat_11ABCDEFGHIJKLMNOPQRSTUVWXYZ",
                TemplateSecretRule::ApiKey,
                "github_pat_11ABCDEFGHIJKLMNOPQRSTUVWXYZ",
            ),
            (
                "AKIAIOSFODNN7EXAMPLE",
                TemplateSecretRule::ApiKey,
                "AKIAIOSFODNN7EXAMPLE",
            ),
            (
                "glpat-abcdefghijklmnopqrst",
                TemplateSecretRule::ApiKey,
                "glpat-abcdefghijklmnopqrst",
            ),
            (
                "xoxb-1234567890-abcdefghij",
                TemplateSecretRule::ApiKey,
                "xoxb-1234567890-abcdefghij",
            ),
            (
                "-----BEGIN RSA PRIVATE KEY-----\nMIIEowIBAAKCAQEA\n-----END RSA PRIVATE KEY-----",
                TemplateSecretRule::PrivateKey,
                "MIIEowIBAAKCAQEA",
            ),
            (
                "Authorization: Bearer abcdefghijklmnop",
                TemplateSecretRule::CredentialToken,
                "abcdefghijklmnop",
            ),
            (
                "curl -H 'Authorization: token1234'",
                TemplateSecretRule::CredentialToken,
                "token1234",
            ),
            (
                "Bearer abcdefghijklmnop",
                TemplateSecretRule::CredentialToken,
                "abcdefghijklmnop",
            ),
            (
                "https://alice:hunter2@example.com/repo.git",
                TemplateSecretRule::InlineCredentialUrl,
                "hunter2",
            ),
            (
                "postgres://user:pa55word@db.internal/app",
                TemplateSecretRule::InlineCredentialUrl,
                "pa55word",
            ),
            (
                "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.dozjgNryP4J3jVmNHl0w5N_XgL0n3I9PlFUP0THsR8U",
                TemplateSecretRule::Jwt,
                "eyJhbGciOiJIUzI1NiJ9",
            ),
            (
                "key AKIAIOSFODNN7EXAMPLE end",
                TemplateSecretRule::ApiKey,
                "AKIAIOSFODNN7EXAMPLE",
            ),
        ];
        for (text, rule, secret) in cases {
            let scan = scan_one(&format!("value {text} end"));
            assert!(scan.hard_blocked(), "{text}");
            assert_eq!(scan.soft_count(), 0, "{text}: {:?}", scan.hits);
            let hit = &scan.hits[0];
            assert_eq!(hit.rule, rule, "{text}");
            assert_eq!(hit.severity, TemplateSecretSeverity::HardBlock, "{text}");
            assert_eq!(hit.path, "description");
            assert!(
                hit.snippet.contains("[redacted]"),
                "{text}: {}",
                hit.snippet
            );
            assert!(
                !hit.snippet.contains(secret),
                "{text}: snippet leaked the credential: {}",
                hit.snippet
            );
            assert!(hit.snippet.chars().count() <= MAX_SNIPPET_CHARS, "{text}");
        }
    }

    #[test]
    fn the_shared_text_scan_reports_the_callers_path_and_redacts_the_secret() {
        let secret = "ghp_abcdefghijklmnopqrstuvwxyz0123456789";
        let hits = scan_secret_text("scripts[check.py].content", &format!("token: {secret}"));
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].path, "scripts[check.py].content");
        assert_eq!(hits[0].severity, TemplateSecretSeverity::HardBlock);
        assert_eq!(hits[0].rule, TemplateSecretRule::ApiKey);
        assert!(hits[0].snippet.contains("[redacted]"));
        assert!(!hits[0].snippet.contains(secret));

        let soft = scan_secret_text("description", "Mail ada@example.com.");
        assert_eq!(soft.len(), 1);
        assert_eq!(soft[0].path, "description");
        assert_eq!(soft[0].severity, TemplateSecretSeverity::SoftWarning);
        assert_eq!(soft[0].rule, TemplateSecretRule::Email);

        assert!(scan_secret_text("body", "A plain repeatable routine.").is_empty());
        assert!(scan_secret_text("body", "").is_empty());
    }

    #[test]
    fn soft_warnings_are_detected_and_never_block() {
        let cases: [(&str, TemplateSecretRule, &str); 12] = [
            (
                "write to alice@example.com today",
                TemplateSecretRule::Email,
                "alice@example.com",
            ),
            (
                "mail example@school.edu.",
                TemplateSecretRule::Email,
                "example@school.edu",
            ),
            (
                "call 13800138000 now",
                TemplateSecretRule::Phone,
                "13800138000",
            ),
            (
                "call +8613800138000 now",
                TemplateSecretRule::Phone,
                "+8613800138000",
            ),
            (
                "call +1 415 555 0100 now",
                TemplateSecretRule::Phone,
                "+1 415 555 0100",
            ),
            (
                "open /Users/alice/Documents/file.txt",
                TemplateSecretRule::HomePath,
                "/Users/alice/",
            ),
            (
                "read /home/bob/.config/x",
                TemplateSecretRule::HomePath,
                "/home/bob/",
            ),
            (
                r"see C:\Users\carol\Desktop\notes.txt",
                TemplateSecretRule::HomePath,
                r"C:\Users\carol\",
            ),
            (
                "see c:/Users/dave/file",
                TemplateSecretRule::HomePath,
                "c:/Users/dave/",
            ),
            (
                "host 10.0.0.1 up",
                TemplateSecretRule::PrivateIp,
                "10.0.0.1",
            ),
            (
                "host 192.168.1.20 up",
                TemplateSecretRule::PrivateIp,
                "192.168.1.20",
            ),
            (
                "host 172.31.255.254 up",
                TemplateSecretRule::PrivateIp,
                "172.31.255.254",
            ),
        ];
        for (text, rule, expected) in cases {
            let scan = scan_one(text);
            assert!(!scan.hard_blocked(), "{text}: {:?}", scan.hits);
            let hit = scan
                .hits
                .iter()
                .find(|hit| hit.rule == rule)
                .unwrap_or_else(|| panic!("{text} has no {rule:?} hit: {:?}", scan.hits));
            assert_eq!(hit.severity, TemplateSecretSeverity::SoftWarning, "{text}");
            assert_eq!(hit.path, "description");
            assert!(hit.snippet.contains(expected), "{text}: {}", hit.snippet);
            assert!(hit.snippet.chars().count() <= MAX_SNIPPET_CHARS, "{text}");
            assert!(
                !hit.snippet.chars().any(char::is_control),
                "{text}: {}",
                hit.snippet
            );
        }
        // 172.16 through 172.31 are private; the edges of 172.0/8 are not.
        assert_eq!(scan_one("host 172.16.0.1").soft_count(), 1);
        for public in [
            "host 172.15.0.1",
            "host 172.32.0.1",
            "host 8.8.8.8",
            "host 192.169.0.1",
            "host 11.0.0.1",
        ] {
            assert_eq!(scan_one(public).hits.len(), 0, "{public}");
        }
    }

    #[test]
    fn ordinary_prose_and_version_numbers_are_not_flagged() {
        let text = "The assistant explains sk-learn, keeps prices like $19.99 and 1,299, \
                    cites RFC 2026-12-22, runs version 10.2.3, reads https://example.com/docs, \
                    and notes Basic configuration. Contact our team on the web.";
        let template = BotTemplate {
            instructions: Some(text.to_owned()),
            guidelines: vec![text.to_owned()],
            starter_prompts: vec!["Compare three headphones under 500 yuan".to_owned()],
            setup_notes: vec!["Connect your own account after importing.".to_owned()],
            ..minimal()
        };
        assert!(template.validate().is_ok());
        let scan = scan_template_secrets(&template);
        assert_eq!(scan.hits, Vec::new(), "{:?}", scan.hits);
        assert_eq!(scan.soft_count(), 0);
        assert!(!scan.hard_blocked());

        // Boundaries of the soft patterns: malformed or public values pass.
        for benign in [
            "not an email @ here",
            "alice@localhost",
            "alice@example",
            "user@.com",
            "order 12345",
            "2026-12-22T08:00",
            "/Volumes/Users/alice/docs",
            "/usr/local/home/x",
            "https://example.com/home/page",
            "10.2.3",
            "192.168.1",
            "10.0.0.1.2",
            "example 10.0.0.256",
        ] {
            let scan = scan_one(benign);
            assert_eq!(scan.hits, Vec::new(), "{benign}: {:?}", scan.hits);
        }
    }

    #[test]
    fn hits_carry_nested_field_paths_in_field_order() {
        let mut template = minimal();
        template.guidelines = vec![
            "Use Chinese storefronts.".to_owned(),
            "Never print alice@example.com.".to_owned(),
        ];
        template.starter_prompts = vec!["Run the check for 13800138000".to_owned()];
        let mut first = make_skill("price-check");
        first.body = "Connect with https://alice:hunter2@example.com/x".to_owned();
        let mut second = make_skill("shipping");
        second.references = vec![BotTemplateReference {
            name: "platforms.md".to_owned(),
            content: "Server 10.0.0.1 mirrors the feed.".to_owned(),
        }];
        second.scripts = vec![BotTemplateSkillScript {
            name: "parse.py".to_owned(),
            content: "API = 'sk-proj-Abc123defGHI456jkl'".to_owned(),
        }];
        template.skills = vec![first, second];
        let mut office = make_plugin("office");
        office.reason = "Send reports to bob@example.com.".to_owned();
        template.recommended_plugins = vec![office];
        template.setup_notes = vec![
            "Works offline.".to_owned(),
            "Uses /home/carol/state.".to_owned(),
        ];
        assert!(template.validate().is_ok());

        let scan = scan_template_secrets(&template);
        let paths: Vec<&str> = scan.hits.iter().map(|hit| hit.path.as_str()).collect();
        assert_eq!(
            paths,
            [
                "guidelines[1]",
                "starter_prompts[0]",
                "skills[0].body",
                "skills[1].references[0].content",
                "skills[1].scripts[0].content",
                "recommended_plugins[0].reason",
                "setup_notes[1]",
            ]
        );
        assert_eq!(scan.hard_count(), 2);
        assert_eq!(scan.soft_count(), 5);
        assert!(scan.hard_blocked());

        // The summary counts fields and soft warnings, not hard hits.
        let summary = BotTemplateSummary::of(&template, &scan);
        assert_eq!(summary.name, "Cart");
        assert_eq!(summary.description, template.description);
        assert_eq!(summary.guidelines, 2);
        assert_eq!(summary.starter_prompts, 1);
        assert_eq!(summary.skills, 2);
        assert_eq!(summary.skill_scripts, 1);
        assert_eq!(summary.plugins, 1);
        assert_eq!(summary.setup_notes, 2);
        assert_eq!(summary.soft_warnings, 5);
        assert_eq!(BotTemplateSummary::from_template(&template, &scan), summary);
        assert!(summary.validate().is_ok());
        assert_eq!(template.summary().soft_warnings, 0);
    }

    #[test]
    fn hard_hits_win_over_overlapping_soft_hits_and_jwts_report_once() {
        // The Authorization value itself looks like an email: only the hard
        // credential is reported, never a duplicate soft warning.
        let scan = scan_one("Authorization: alice@example.com");
        assert_eq!(scan.hits.len(), 1, "{:?}", scan.hits);
        assert_eq!(scan.hits[0].rule, TemplateSecretRule::CredentialToken);
        assert_eq!(scan.hits[0].severity, TemplateSecretSeverity::HardBlock);

        // A JWT behind a Bearer prefix is one credential token, not two hits.
        let jwt = "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.dozjgNryP4J3jVmNHl0w5N_XgL0n3I9PlFUP0THsR8U";
        for text in [format!("Bearer {jwt}"), format!("Authorization: {jwt}")] {
            let scan = scan_one(&text);
            assert_eq!(scan.hits.len(), 1, "{text}: {:?}", scan.hits);
            assert_eq!(scan.hits[0].rule, TemplateSecretRule::CredentialToken);
        }
        // A JWT alone is a JWT; a short or two-segment lookalike passes.
        let scan = scan_one(jwt);
        assert_eq!(scan.hits.len(), 1);
        assert_eq!(scan.hits[0].rule, TemplateSecretRule::Jwt);
        for not_jwt in [
            "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0",
            "eyJhbGciOiJIUzI1NiJ9.short.sig",
            "eyJshort.eyJshort.eyJshort",
            "prefixeyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.sigend.sig",
        ] {
            let scan = scan_one(not_jwt);
            assert!(
                !scan
                    .hits
                    .iter()
                    .any(|hit| hit.rule == TemplateSecretRule::Jwt),
                "{not_jwt}: {:?}",
                scan.hits
            );
        }
    }

    #[test]
    fn snippets_stay_bounded_single_line_and_show_soft_context() {
        let long = "x".repeat(200);
        let text = format!(
            "{long}\nmail alice@example.com\t{leading}\n{trailing}",
            leading = long,
            trailing = long
        );
        let scan = scan_one(&text);
        assert_eq!(scan.hits.len(), 1, "{:?}", scan.hits);
        let hit = &scan.hits[0];
        assert!(hit.snippet.contains("alice@example.com"), "{}", hit.snippet);
        assert!(hit.snippet.chars().count() <= MAX_SNIPPET_CHARS);
        assert!(
            !hit.snippet.chars().any(char::is_control),
            "{}",
            hit.snippet
        );

        // A hard hit keeps its marker and drops the credential even in a long
        // multiline field.
        let key = "sk-proj-Abc123defGHI456jkl";
        let text = format!("{long}\n\n{key}\n\n{long}");
        let scan = scan_one(&text);
        assert_eq!(scan.hits.len(), 1);
        let hit = &scan.hits[0];
        assert!(hit.snippet.contains("[redacted]"), "{}", hit.snippet);
        assert!(!hit.snippet.contains(key), "{}", hit.snippet);
        assert!(hit.snippet.chars().count() <= MAX_SNIPPET_CHARS);
        assert!(
            !hit.snippet.chars().any(char::is_control),
            "{}",
            hit.snippet
        );

        // A credential with little surrounding text still names its field.
        let scan = scan_one(key);
        assert_eq!(scan.hits[0].snippet, "[redacted]");
    }

    #[test]
    fn summary_validation_rejects_out_of_bounds_counts_and_text() {
        let template = minimal();
        let scan = TemplateSecretScan::default();
        let summary = BotTemplateSummary::of(&template, &scan);
        assert!(summary.validate().is_ok());
        let mut bad = summary.clone();
        bad.name.clear();
        assert!(bad.validate().is_err());
        let mut bad = summary.clone();
        bad.description = "a".repeat(MAX_DESCRIPTION_CHARS + 1);
        assert!(bad.validate().is_err());
        let mut bad = summary.clone();
        bad.guidelines = u32::try_from(MAX_TEMPLATE_GUIDELINES + 1).unwrap();
        assert!(bad.validate().is_err());
        let mut bad = summary.clone();
        bad.starter_prompts = u32::try_from(MAX_TEMPLATE_STARTER_PROMPTS + 1).unwrap();
        assert!(bad.validate().is_err());
        let mut bad = summary.clone();
        bad.skills = u32::try_from(MAX_TEMPLATE_SKILLS + 1).unwrap();
        assert!(bad.validate().is_err());
        let mut bad = summary.clone();
        bad.skill_scripts =
            u32::try_from(MAX_TEMPLATE_SKILLS * MAX_TEMPLATE_SKILL_SCRIPTS + 1).unwrap();
        assert!(bad.validate().is_err());
        let mut bad = summary.clone();
        bad.plugins = u32::try_from(MAX_TEMPLATE_PLUGINS + 1).unwrap();
        assert!(bad.validate().is_err());
        let mut bad = summary.clone();
        bad.setup_notes = u32::try_from(MAX_TEMPLATE_SETUP_NOTES + 1).unwrap();
        assert!(bad.validate().is_err());
        // Soft warning counts are scan results, not template item counts.
        let mut many = summary;
        many.soft_warnings = u32::MAX;
        assert!(many.validate().is_ok());
        // A valid picture is checked by its engine rules.
        let mut bad = many.clone();
        bad.picture = Some(BotPicture::Dice {
            colour: BotPictureColour::Red,
            value: 21,
        });
        assert!(bad.validate().is_err());
    }

    #[test]
    fn file_references_require_a_lowercase_sha256_and_the_byte_cap() {
        let digest = "a".repeat(64);
        assert!(validate_template_file_reference(&digest, 0).is_ok());
        assert!(validate_template_file_reference(&digest, MAX_BOT_TEMPLATE_BYTES as u64).is_ok());
        assert!(
            validate_template_file_reference(&digest, MAX_BOT_TEMPLATE_BYTES as u64 + 1).is_err()
        );
        for bad in [
            "A".repeat(64),
            "a".repeat(63),
            "g".repeat(64),
            String::new(),
        ] {
            assert!(validate_template_file_reference(&bad, 10).is_err(), "{bad}");
        }
    }

    #[test]
    fn template_errors_convert_to_event_data_errors() {
        let error: EventDataError = TemplateError::invalid("bad").into();
        assert!(
            matches!(error, EventDataError::Data(message) if message == "invalid Bot template: bad"),
            "the template error keeps its explanation"
        );
        assert!(SkillAdded::valid_name("price-check"));
    }

    #[test]
    fn recorded_arguments_mask_only_hard_credentials_and_keep_their_shape() {
        let arguments = serde_json::json!({
            "template": {
                "name": "Cart",
                "instructions": "Use sk-live-ABCDEFGH12345678 for the API and mail me@example.com.",
                "setup_notes": ["Bearer eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.c2lnbmF0dXJl"],
            },
            "excluded_notes": 2,
        });
        let scrubbed = scrub_template_arguments(&arguments);
        let instructions = scrubbed["template"]["instructions"].as_str().unwrap();
        assert!(instructions.contains("[redacted]"), "{instructions}");
        assert!(
            !instructions.contains("sk-live-ABCDEFGH12345678"),
            "{instructions}"
        );
        assert!(instructions.contains("me@example.com"), "{instructions}");
        let note = scrubbed["template"]["setup_notes"][0].as_str().unwrap();
        assert!(!note.contains("eyJhbGci"), "{note}");
        assert!(note.contains("[redacted]"), "{note}");
        assert_eq!(scrubbed["template"]["name"], "Cart");
        assert_eq!(scrubbed["excluded_notes"], 2);
        let mut keyed = serde_json::Map::new();
        keyed.insert(
            "sk-live-ABCDEFGH12345678".to_owned(),
            serde_json::json!("plain"),
        );
        let scrubbed_keyed = scrub_template_arguments(&Value::Object(keyed));
        let (only_key, only_value) = scrubbed_keyed
            .as_object()
            .unwrap()
            .iter()
            .next()
            .expect("one scrubbed entry");
        assert!(!only_key.contains("sk-live-ABCDEFGH12345678"), "{only_key}");
        assert!(only_key.contains("[redacted]"), "{only_key}");
        assert_eq!(only_value, "plain");
        assert_eq!(
            mask_template_credentials("plain words and 192.168.1.4"),
            "plain words and 192.168.1.4"
        );
    }

    #[test]
    fn script_and_reference_names_are_scanned_for_credentials() {
        let mut template = minimal();
        template.skills = vec![BotTemplateSkill {
            name: "price-check".to_owned(),
            description: "Compare prices.".to_owned(),
            body: "# Price Check".to_owned(),
            references: vec![BotTemplateReference {
                name: "sk-ant-api03-abcdefgh12345678.md".to_owned(),
                content: "plain reference".to_owned(),
            }],
            scripts: vec![BotTemplateSkillScript {
                name: "sk-proj-Abc123defGHI456jkl.py".to_owned(),
                content: "print('plain')".to_owned(),
            }],
        }];
        template.validate().unwrap();
        let scan = scan_template_secrets(&template);
        for path in ["skills[0].references[0].name", "skills[0].scripts[0].name"] {
            let hit = scan
                .hits
                .iter()
                .find(|hit| hit.path == path)
                .unwrap_or_else(|| panic!("a credential in {path} is found: {:?}", scan.hits));
            assert_eq!(hit.severity, TemplateSecretSeverity::HardBlock);
            assert!(hit.snippet.contains("[redacted]"), "{}", hit.snippet);
        }
    }

    #[test]
    fn validation_errors_mask_credentials_from_values_and_field_names() {
        for input in [
            r#"{"format":"sk-live-ABCDEFGH12345678","version":1,"name":"X","description":""}"#,
            r#"{"format":"neha-bot-template","version":1,"name":"X","description":"","sk-live-ABCDEFGH12345678":1}"#,
        ] {
            let error = parse_bot_template(input.as_bytes())
                .unwrap_err()
                .to_string();
            assert!(!error.contains("sk-live-ABCDEFGH12345678"), "{error}");
            assert!(error.contains("[redacted]"), "{error}");
        }
    }

    #[test]
    fn adjacent_hard_credentials_never_echo_each_other_in_snippets() {
        const FIRST: &str = "sk-live-ABCDEFGH12345678";
        const SECOND: &str = "ghp_ABCDEFGHIJKLMNOPQRSTUVWXYZ012345";
        let template = with_description(&format!("Use {FIRST} and {SECOND} together."));
        let scan = scan_template_secrets(&template);
        let hard: Vec<&TemplateSecretHit> = scan
            .hits
            .iter()
            .filter(|hit| hit.severity == TemplateSecretSeverity::HardBlock)
            .collect();
        assert_eq!(hard.len(), 2, "{:?}", scan.hits);
        for hit in hard {
            assert!(hit.snippet.contains("[redacted]"), "{}", hit.snippet);
            assert!(!hit.snippet.contains(FIRST), "{}", hit.snippet);
            assert!(!hit.snippet.contains(SECOND), "{}", hit.snippet);
        }
    }

    #[test]
    fn soft_snippets_hide_nearby_hard_credentials_and_summaries_mask_them() {
        const SECRET: &str = "sk-live-ABCDEFGH12345678";
        let mut template = with_description(&format!("Mail ada@example.com {SECRET} today."));
        template.instructions = Some(format!("Key {SECRET} please."));
        let scan = scan_template_secrets(&template);
        let soft = scan
            .hits
            .iter()
            .find(|hit| hit.severity == TemplateSecretSeverity::SoftWarning)
            .expect("the email is a soft warning");
        assert!(!soft.snippet.contains(SECRET), "{}", soft.snippet);
        let summary = BotTemplateSummary::of(&template, &scan);
        assert!(
            !summary.description.contains(SECRET),
            "{}",
            summary.description
        );
        assert!(
            summary.description.contains("[redacted]"),
            "{}",
            summary.description
        );
        summary.validate().unwrap();
    }

    #[test]
    fn template_file_names_are_safe_ascii_and_bounded() {
        for (name, expected) in [
            ("Cart / Orders!", "Cart-Orders.neha-bot"),
            ("购物助手", "bot-template.neha-bot"),
            ("  ", "bot-template.neha-bot"),
            ("-Cart-", "Cart.neha-bot"),
            ("a\r\nb\"c;d\\e/f", "a-b-c-d-e-f.neha-bot"),
        ] {
            let file_name = template_file_name(name);
            assert_eq!(file_name, expected, "{name:?}");
            assert!(file_name.is_ascii(), "{file_name:?}");
            assert!(file_name.bytes().all(|byte| byte.is_ascii_alphanumeric()
                || byte == b'-'
                || byte == b'_'
                || byte == b'.'));
            assert!(
                file_name.ends_with(BOT_TEMPLATE_FILE_SUFFIX),
                "{file_name:?}"
            );
            assert!(file_name.chars().count() <= 120, "{file_name:?}");
        }

        let long = "a".repeat(200);
        let file_name = template_file_name(&long);
        assert_eq!(file_name.chars().count(), 120);
        assert!(file_name.ends_with(BOT_TEMPLATE_FILE_SUFFIX));

        // Truncating a folded separator never leaves a trailing hyphen or a
        // name that overflows the 120-character budget.
        let folded = format!("{}/tail", "a".repeat(110));
        let file_name = template_file_name(&folded);
        assert_eq!(
            file_name,
            format!("{}{BOT_TEMPLATE_FILE_SUFFIX}", "a".repeat(110))
        );
        assert!(file_name.chars().count() <= 120);
    }
}

#[cfg(test)]
mod proptests {
    use proptest::prelude::*;
    use proptest::test_runner::RngSeed;

    use super::{
        BOT_TEMPLATE_FORMAT, BOT_TEMPLATE_VERSION, BotTemplate, MAX_SNIPPET_CHARS,
        TemplateSecretSeverity, scan_template_secrets,
    };

    fn config() -> ProptestConfig {
        ProptestConfig {
            cases: 64,
            failure_persistence: None,
            rng_seed: RngSeed::Fixed(0x7465_6d70_6c61_7465),
            ..ProptestConfig::default()
        }
    }

    proptest! {
        #![proptest_config(config())]

        #[test]
        fn every_scan_snippet_stays_bounded_and_single_line(
            chars in prop::collection::vec(any::<char>(), 0..160),
        ) {
            let text: String = chars.into_iter().collect();
            let template = BotTemplate {
                format: BOT_TEMPLATE_FORMAT.to_owned(),
                version: BOT_TEMPLATE_VERSION,
                name: "Scan".to_owned(),
                description: text,
                picture: None,
                instructions: None,
                guidelines: Vec::new(),
                starter_prompts: Vec::new(),
                skills: Vec::new(),
                recommended_plugins: Vec::new(),
                setup_notes: Vec::new(),
            };
            let scan = scan_template_secrets(&template);
            for hit in &scan.hits {
                prop_assert!(hit.snippet.chars().count() <= MAX_SNIPPET_CHARS);
                prop_assert!(!hit.snippet.chars().any(char::is_control), "{:?}", hit.snippet);
                if hit.severity == TemplateSecretSeverity::HardBlock {
                    prop_assert!(hit.snippet.contains("[redacted]"), "{:?}", hit.snippet);
                }
                prop_assert_eq!(hit.path.as_str(), "description");
            }
            prop_assert_eq!(scan.hard_blocked(), scan.hard_count() > 0);
            prop_assert_eq!(scan.hits.len(), scan.hard_count() + scan.soft_count());
        }
    }
}
