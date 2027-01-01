//! Structured Card inputs: invitation, action, and Bot template Cards.
//!
//! Each kind carries a single strict JSON object in [`CardData::input`]. An
//! invitation Card names Host metadata and a landing target but never a token
//! or URL; an action Card names one typed navigation target, a short label,
//! and an optional description; a Bot template Card names the digest and
//! summary of one stored `.neha-bot` file and never carries the file's texts
//! or a credential. Unknown fields are refused so a credential can never be
//! smuggled into any Card.

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{Map, Value};
use ts_rs::TS;

use crate::file::is_sha256;
use crate::id::Id;
use crate::record::{
    EventDataError, MAX_TASK_TITLE_CHARS, McpServerAdded, SkillAdded, SkillLibrary, TaskState,
    valid_script_name, validate_task_title,
};
use crate::template::{BotTemplateSummary, validate_template_file_reference};

/// The kind of Card that anchors a tracked Task (in a Group or Board) inside a
/// Chat or Group Message stream so the User can open its Thread directly.
///
/// Historical records used `"task"` for a retired pre-Thread Task Card shape
/// with no `input` object; `"task_ref"` keeps those historical records
/// replaying as unknown-kind placeholders while giving live cross-conversation
/// Task references a strict validated schema.
pub const TASK_CARD_KIND: &str = "task_ref";

/// The kind of Card that shows one Space invitation.
pub const INVITATION_CARD_KIND: &str = "invitation";

/// The kind of Card that shows one navigation-only action bar.
pub const ACTION_CARD_KIND: &str = "action";

/// The kind of Card that offers one Bot template for download or import.
pub const BOT_TEMPLATE_CARD_KIND: &str = "bot_template";

/// The kind of Card that offers one conversation-saved Skill for confirmation
/// or reports a save, update, dismissal, replacement, or undo.
pub const SKILL_SAVE_CARD_KIND: &str = "skill_save";

/// The longest title a `skill_save` Card carries, in characters.
pub const MAX_SKILL_SAVE_TITLE_CHARS: usize = 80;

/// The longest description a `skill_save` Card carries, in characters.
pub const MAX_SKILL_SAVE_DESCRIPTION_CHARS: usize = 1024;

/// The most summary steps a `skill_save` Card carries.
pub const MAX_SKILL_SAVE_SUMMARY_STEPS: usize = 5;

/// The longest one summary step a `skill_save` Card carries, in characters.
pub const MAX_SKILL_SAVE_STEP_CHARS: usize = 120;

/// The most scripts a `skill_save` Card names.
pub const MAX_SKILL_SAVE_SCRIPT_NAMES: usize = 16;

/// The longest landing title an invitation Card carries, in characters.
pub const MAX_LANDING_TITLE_CHARS: usize = 120;

/// The longest label an invitation Card carries, in characters.
pub const MAX_INVITATION_LABEL_CHARS: usize = 64;

/// The longest label an action Card carries, in characters.
pub const MAX_ACTION_LABEL_CHARS: usize = 40;

/// The longest description an action Card carries, in characters.
pub const MAX_ACTION_DESCRIPTION_CHARS: usize = 100;

/// The longest plugin name an action target carries, in characters.
pub const MAX_ACTION_PLUGIN_CHARS: usize = 80;

/// The input of an `invitation` Card.
///
/// It names the invitation, who made it, its lifetime and uses, and the
/// landing target when one exists. It never carries the invitation token or
/// URL: those stay in the Control Plane and reach a person through the copy
/// action or a direct channel message.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "Value")]
pub struct InvitationCardReference {
    /// The invitation identifier.
    pub invitation_id: Id,
    /// The acting User who created the invitation.
    pub created_by: Id,
    /// The maximum number of Accounts the invitation admits.
    pub max_uses: u32,
    /// When the invitation stops being valid, in Unix microseconds.
    pub expires_at: i64,
    /// The landing target's kind (`board`, `group`, or `bot`), when it names one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub landing_kind: Option<String>,
    /// The Board, Group, or Bot the invitation lands its recipient on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub landing_id: Option<Id>,
    /// The readable title of the landing target.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub landing_title: Option<String>,
    /// The optional note naming the invitation's intended recipient.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

impl InvitationCardReference {
    /// Parses the strict JSON input of an invitation Card.
    pub fn from_json_value(value: &Value) -> Result<Self, EventDataError> {
        Self::try_from(value.clone())
    }

    /// Checks the values an invitation Card carries.
    pub fn validate(&self) -> Result<(), EventDataError> {
        match (&self.landing_kind, self.landing_id) {
            (None, None) => {
                if self.landing_title.is_some() {
                    return Err(EventDataError::Data(
                        "an invitation Card names a landing title only with a landing target"
                            .to_owned(),
                    ));
                }
            }
            (Some(kind), Some(_)) => {
                if !matches!(kind.as_str(), "board" | "group" | "bot") {
                    return Err(EventDataError::Data(
                        "an invitation Card's landing kind is board, group, or bot".to_owned(),
                    ));
                }
                if let Some(title) = &self.landing_title {
                    check_card_text(title, MAX_LANDING_TITLE_CHARS, "a landing title")?;
                }
            }
            _ => {
                return Err(EventDataError::Data(
                    "an invitation Card's landing kind and id appear together".to_owned(),
                ));
            }
        }
        if let Some(label) = &self.label {
            check_card_text(label, MAX_INVITATION_LABEL_CHARS, "an invitation label")?;
        }
        Ok(())
    }
}

impl TryFrom<Value> for InvitationCardReference {
    type Error = EventDataError;

    fn try_from(value: Value) -> Result<Self, Self::Error> {
        reject_card_nulls(&value, "an invitation Card input")?;
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Raw {
            invitation_id: Id,
            created_by: Id,
            max_uses: u32,
            expires_at: i64,
            #[serde(default)]
            landing_kind: Option<String>,
            #[serde(default)]
            landing_id: Option<Id>,
            #[serde(default)]
            landing_title: Option<String>,
            #[serde(default)]
            label: Option<String>,
        }
        let raw: Raw = serde_json::from_value(value).map_err(|_| {
            EventDataError::Data(
                "an invitation Card's input names only its invitation fields".to_owned(),
            )
        })?;
        let reference = Self {
            invitation_id: raw.invitation_id,
            created_by: raw.created_by,
            max_uses: raw.max_uses,
            expires_at: raw.expires_at,
            landing_kind: raw.landing_kind,
            landing_id: raw.landing_id,
            landing_title: raw.landing_title,
            label: raw.label,
        };
        reference.validate()?;
        Ok(reference)
    }
}

/// How a `bot_template` Card's template is meant to be used.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(rename_all = "snake_case")]
pub enum BotTemplateCardMode {
    /// A draft the owner curated in a Chat and may still adjust.
    Draft,
    /// A template file another person sent for this owner to import.
    Import,
}

/// The input of a `bot_template` Card.
///
/// The Card names the digest and summary of one stored `.neha-bot` file. It
/// never carries the file bodies, a token, a URL, or a credential: the client
/// reads the bytes through the template file download, and the Space checks
/// them again on export and import.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, TS)]
#[ts(export_to = "record.ts")]
pub struct BotTemplateCardReference {
    /// Whether the Card is a creator's draft or an incoming import.
    pub mode: BotTemplateCardMode,
    /// The bounded identity and counts the Card displays.
    pub summary: BotTemplateSummary,
    /// The lowercase hex SHA-256 of the canonical `.neha-bot` bytes.
    pub file: String,
    /// The canonical `.neha-bot` size in bytes.
    pub size: u64,
    /// How many of the Bot's personal notes were left out of the template.
    #[serde(default)]
    pub excluded_notes: u32,
    /// How many installed plugins were left out of the template.
    #[serde(default)]
    pub excluded_plugins: u32,
}

impl BotTemplateCardReference {
    /// Parses the strict JSON input of a `bot_template` Card.
    pub fn from_json_value(value: &Value) -> Result<Self, EventDataError> {
        reject_card_nulls(value, "a Bot template Card input")?;
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Raw {
            mode: BotTemplateCardMode,
            summary: BotTemplateSummary,
            file: String,
            size: u64,
            #[serde(default)]
            excluded_notes: u32,
            #[serde(default)]
            excluded_plugins: u32,
        }
        let raw: Raw = serde_json::from_value(value.clone()).map_err(|error| {
            EventDataError::Data(format!(
                "a Bot template Card's input names only its template fields: {error}"
            ))
        })?;
        let reference = Self {
            mode: raw.mode,
            summary: raw.summary,
            file: raw.file,
            size: raw.size,
            excluded_notes: raw.excluded_notes,
            excluded_plugins: raw.excluded_plugins,
        };
        reference.validate()?;
        Ok(reference)
    }

    /// Checks the file digest, byte size, and summary the Card carries.
    pub fn validate(&self) -> Result<(), EventDataError> {
        self.summary.validate()?;
        validate_template_file_reference(&self.file, self.size)?;
        Ok(())
    }
}

impl<'de> Deserialize<'de> for BotTemplateCardReference {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        Self::from_json_value(&value).map_err(serde::de::Error::custom)
    }
}

/// The lifecycle state a `skill_save` Card shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(rename_all = "snake_case")]
pub enum SkillSaveCardState {
    /// The Bot staged a draft and waits for the owner to confirm it.
    Pending,
    /// The owner confirmed the draft and the Skill was saved or updated.
    Saved,
    /// The owner dismissed the draft.
    Dismissed,
    /// A later draft in the same Chat replaced this one.
    Replaced,
    /// The owner undid an earlier save.
    Undone,
}

/// Why a staged `skill_save` Card asked the owner to confirm.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(rename_all = "snake_case")]
pub enum SkillSaveReason {
    /// The Skill carries scripts that can run on the owner's Computer.
    Scripts,
    /// The Run read content from outside the Conversation.
    ExternalContent,
    /// The Skill is saved to the Space's shared library.
    Space,
}

/// The input of a `skill_save` Card.
///
/// The Card carries only the bounded summary a person confirms or reviews:
/// never the Skill body, script sources, a credential, or any other text that
/// does not fit a Card. A draft and its undo snapshot live in the Blob store
/// and are named by their lowercase hex SHA-256 digests.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, TS)]
#[ts(export_to = "record.ts")]
pub struct SkillSaveCardReference {
    /// The state of the draft or save this Card reports.
    pub state: SkillSaveCardState,
    /// The lowercase hex SHA-256 of the draft blob.
    pub draft: String,
    /// The valid Skill name; kept for the record and commands, never shown as
    /// a form field to the owner.
    pub name: String,
    /// The title the owner reads, 1 to 80 characters.
    pub title: String,
    /// The one-line purpose the owner reads, 1 to 1024 characters.
    pub description: String,
    /// Up to five bounded steps for the confirmation preview.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub summary_steps: Vec<String>,
    /// Whether the Skill belongs to this Bot or to the Space.
    pub scope: SkillLibrary,
    /// The script file names the Skill carries; never their contents.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub script_names: Vec<String>,
    /// Why the Card asked for confirmation; empty after a quiet save.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reasons: Vec<SkillSaveReason>,
    /// The Skill this Card saved or undid, when one exists.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skill: Option<Id>,
    /// Whether the save replaced an existing Skill's document.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub updated: bool,
    /// The lowercase hex SHA-256 of the undo snapshot blob; present on a save.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot: Option<String>,
}

impl SkillSaveCardReference {
    /// Parses the strict JSON input of a `skill_save` Card.
    pub fn from_json_value(value: &Value) -> Result<Self, EventDataError> {
        reject_card_nulls(value, "a Skill save Card input")?;
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Raw {
            state: SkillSaveCardState,
            draft: String,
            name: String,
            title: String,
            description: String,
            #[serde(default)]
            summary_steps: Vec<String>,
            scope: SkillLibrary,
            #[serde(default)]
            script_names: Vec<String>,
            #[serde(default)]
            reasons: Vec<SkillSaveReason>,
            #[serde(default)]
            skill: Option<Id>,
            #[serde(default)]
            updated: bool,
            #[serde(default)]
            snapshot: Option<String>,
        }
        let raw: Raw = serde_json::from_value(value.clone()).map_err(|_| {
            EventDataError::Data(
                "a Skill save Card's input names only its Skill save fields".to_owned(),
            )
        })?;
        let reference = Self {
            state: raw.state,
            draft: raw.draft,
            name: raw.name,
            title: raw.title,
            description: raw.description,
            summary_steps: raw.summary_steps,
            scope: raw.scope,
            script_names: raw.script_names,
            reasons: raw.reasons,
            skill: raw.skill,
            updated: raw.updated,
            snapshot: raw.snapshot,
        };
        reference.validate()?;
        Ok(reference)
    }

    /// Checks the summary, digests, bounds, and state rules a Card carries.
    pub fn validate(&self) -> Result<(), EventDataError> {
        if !is_sha256(&self.draft) {
            return Err(EventDataError::Data(
                "a Skill save Card's draft is a lowercase hex SHA-256 digest".to_owned(),
            ));
        }
        if let Some(snapshot) = &self.snapshot
            && !is_sha256(snapshot)
        {
            return Err(EventDataError::Data(
                "a Skill save Card's snapshot is a lowercase hex SHA-256 digest".to_owned(),
            ));
        }
        if !SkillAdded::valid_name(&self.name) || self.name.contains("--") {
            return Err(EventDataError::Data(
                "a Skill save Card's name is a valid Skill name".to_owned(),
            ));
        }
        check_card_text(&self.title, MAX_SKILL_SAVE_TITLE_CHARS, "a Skill title")?;
        check_card_text(
            &self.description,
            MAX_SKILL_SAVE_DESCRIPTION_CHARS,
            "a Skill description",
        )?;
        if self.summary_steps.len() > MAX_SKILL_SAVE_SUMMARY_STEPS {
            return Err(EventDataError::Data(format!(
                "a Skill save Card carries at most {MAX_SKILL_SAVE_SUMMARY_STEPS} summary steps"
            )));
        }
        for step in &self.summary_steps {
            check_card_text(step, MAX_SKILL_SAVE_STEP_CHARS, "a Skill summary step")?;
        }
        if self.script_names.len() > MAX_SKILL_SAVE_SCRIPT_NAMES {
            return Err(EventDataError::Data(format!(
                "a Skill save Card names at most {MAX_SKILL_SAVE_SCRIPT_NAMES} scripts"
            )));
        }
        let mut seen_scripts = std::collections::HashSet::with_capacity(self.script_names.len());
        for script in &self.script_names {
            if !valid_script_name(script) {
                return Err(EventDataError::Data(
                    "a Skill save Card's script name is one path component of letters, digits, dots, or hyphens"
                        .to_owned(),
                ));
            }
            if !seen_scripts.insert(script) {
                return Err(EventDataError::Data(
                    "a Skill save Card names one script under each name".to_owned(),
                ));
            }
        }
        let mut seen_reasons: Vec<SkillSaveReason> = Vec::with_capacity(self.reasons.len());
        for reason in &self.reasons {
            if seen_reasons.contains(reason) {
                return Err(EventDataError::Data(
                    "a Skill save Card's reasons do not repeat".to_owned(),
                ));
            }
            seen_reasons.push(*reason);
        }
        match self.state {
            SkillSaveCardState::Pending => {
                if self.skill.is_some() {
                    return Err(EventDataError::Data(
                        "a pending Skill save Card names no saved Skill".to_owned(),
                    ));
                }
                if self.snapshot.is_some() {
                    return Err(EventDataError::Data(
                        "a pending Skill save Card carries no undo snapshot".to_owned(),
                    ));
                }
                if self.reasons.is_empty() {
                    return Err(EventDataError::Data(
                        "a pending Skill save Card names why it asks".to_owned(),
                    ));
                }
                if !self.script_names.is_empty()
                    && !self.reasons.contains(&SkillSaveReason::Scripts)
                {
                    return Err(EventDataError::Data(
                        "a pending Skill save Card with scripts names the scripts reason"
                            .to_owned(),
                    ));
                }
                if self.scope == SkillLibrary::Space
                    && !self.reasons.contains(&SkillSaveReason::Space)
                {
                    return Err(EventDataError::Data(
                        "a pending Skill save Card for the Space names the space reason".to_owned(),
                    ));
                }
            }
            SkillSaveCardState::Saved => {
                if self.skill.is_none() {
                    return Err(EventDataError::Data(
                        "a saved Skill save Card names the saved Skill".to_owned(),
                    ));
                }
                if self.snapshot.is_none() {
                    return Err(EventDataError::Data(
                        "a saved Skill save Card names its undo snapshot".to_owned(),
                    ));
                }
            }
            SkillSaveCardState::Undone => {
                if self.skill.is_none() {
                    return Err(EventDataError::Data(
                        "an undone Skill save Card names the Skill it undid".to_owned(),
                    ));
                }
                if self.snapshot.is_some() {
                    return Err(EventDataError::Data(
                        "an undone Skill save Card carries no undo snapshot".to_owned(),
                    ));
                }
            }
            SkillSaveCardState::Replaced | SkillSaveCardState::Dismissed => {
                if self.skill.is_some() {
                    return Err(EventDataError::Data(
                        "a closed Skill save Card names no saved Skill".to_owned(),
                    ));
                }
                if self.snapshot.is_some() {
                    return Err(EventDataError::Data(
                        "a closed Skill save Card carries no undo snapshot".to_owned(),
                    ));
                }
                if self.updated {
                    return Err(EventDataError::Data(
                        "a closed Skill save Card reports no update".to_owned(),
                    ));
                }
            }
        }
        Ok(())
    }
}

impl TryFrom<Value> for SkillSaveCardReference {
    type Error = EventDataError;

    fn try_from(value: Value) -> Result<Self, Self::Error> {
        Self::from_json_value(&value)
    }
}

impl<'de> Deserialize<'de> for SkillSaveCardReference {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        Self::from_json_value(&value).map_err(serde::de::Error::custom)
    }
}

/// The section a `settings` action target opens.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingsSection {
    /// Appearance, sending, and other preferences.
    Preferences,
    /// Models and Providers.
    Models,
    /// Personal and Space Computers.
    Computers,
    /// Message channels such as WeChat.
    Channels,
    /// Approval mode, rules, and review model.
    Approvals,
    /// The acting User's usage.
    Usage,
    /// The Vault.
    Vault,
    /// Account and security.
    Account,
    /// Retired Space administration section.
    ///
    /// It stays decodable so a historical action Card replays; the app
    /// redirects it to Members or Preferences, and `present_action` offers
    /// it no longer.
    General,
    /// Space members.
    Members,
    /// Experimental features.
    Labs,
}

impl SettingsSection {
    /// Returns the wire name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Preferences => "preferences",
            Self::Models => "models",
            Self::Computers => "computers",
            Self::Channels => "channels",
            Self::Approvals => "approvals",
            Self::Usage => "usage",
            Self::Vault => "vault",
            Self::Account => "account",
            Self::General => "general",
            Self::Members => "members",
            Self::Labs => "labs",
        }
    }

    /// Reads one wire name.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "preferences" => Some(Self::Preferences),
            "models" => Some(Self::Models),
            "computers" => Some(Self::Computers),
            "channels" => Some(Self::Channels),
            "approvals" => Some(Self::Approvals),
            "usage" => Some(Self::Usage),
            "vault" => Some(Self::Vault),
            "account" => Some(Self::Account),
            "general" => Some(Self::General),
            "members" => Some(Self::Members),
            "labs" => Some(Self::Labs),
            _ => None,
        }
    }
}

/// The tab a `plugins` action target opens.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PluginsTab {
    /// Discover installable packages.
    Discover,
    /// Installed packages.
    Added,
}

impl PluginsTab {
    /// Returns the wire name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Discover => "discover",
            Self::Added => "added",
        }
    }

    /// Reads one wire name.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "discover" => Some(Self::Discover),
            "added" => Some(Self::Added),
            _ => None,
        }
    }
}

/// How a Board action opens its Board.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BoardOpen {
    /// Opens the Board view.
    View,
    /// Opens the Board settings sheet for sharing.
    Share,
}

impl BoardOpen {
    /// Returns the wire name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::View => "view",
            Self::Share => "share",
        }
    }

    /// Reads one wire name.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "view" => Some(Self::View),
            "share" => Some(Self::Share),
            _ => None,
        }
    }
}

/// How a Group action opens its Group.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GroupOpen {
    /// Opens the Group chat.
    View,
    /// Opens the Group members overlay.
    Members,
}

impl GroupOpen {
    /// Returns the wire name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::View => "view",
            Self::Members => "members",
        }
    }

    /// Reads one wire name.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "view" => Some(Self::View),
            "members" => Some(Self::Members),
            _ => None,
        }
    }
}

/// The typed navigation target of an action Card.
///
/// Every variant is a closed route into the application. A target never
/// submits a write: the Plugins manual-add target carries a validated remote
/// MCP address for the app to preview, never an arbitrary destination to open.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ActionTarget {
    /// Opens one Settings section, optionally starting the add-Computer flow.
    Settings {
        /// The section to open.
        section: SettingsSection,
        /// Whether the Computers add dialog opens directly.
        add: bool,
        /// The Computer whose detail view opens; only valid when opening the
        /// Computers section without the add dialog.
        computer_id: Option<Id>,
    },
    /// Opens the Local Desktop remote-access settings.
    RemoteAccess,
    /// Opens a Plugins tab.
    PluginsTab {
        /// The tab to open.
        tab: PluginsTab,
    },
    /// Opens one plugin in the Library.
    Plugin {
        /// The installed plugin name or id, or a built-in package name.
        plugin: String,
    },
    /// Opens the Plugins manual-add flow for one remote MCP address.
    PluginAddUrl {
        /// The remote Streamable HTTP MCP address to preview and add.
        add_url: String,
        /// An optional plugin name to use instead of the discovered one.
        name: Option<String>,
    },
    /// Opens Automations.
    Automations,
    /// Opens one Board, optionally its share sheet.
    Board {
        /// The Board identifier.
        board_id: Id,
        /// The Board surface to open.
        open: BoardOpen,
    },
    /// Opens one Group, optionally its members overlay.
    Group {
        /// The Group identifier.
        group_id: Id,
        /// The Group surface to open.
        open: GroupOpen,
    },
}

impl ActionTarget {
    /// Checks the values a target carries.
    pub fn validate(&self) -> Result<(), EventDataError> {
        match self {
            Self::Settings {
                section,
                add,
                computer_id,
            } => {
                if *add && *section != SettingsSection::Computers {
                    return Err(EventDataError::Data(
                        "an action target sets add only for the computers section".to_owned(),
                    ));
                }
                if computer_id.is_some() && (*section != SettingsSection::Computers || *add) {
                    return Err(EventDataError::Data(
                        "an action target sets computer_id only for the computers section without add"
                            .to_owned(),
                    ));
                }
                Ok(())
            }
            Self::Plugin { plugin } => check_plugin_name(plugin, "plugin"),
            Self::PluginAddUrl { add_url, name } => {
                if !McpServerAdded::valid_conversation_url(add_url) {
                    return Err(EventDataError::Data(
                        "an action target's add_url must be an https URL (or loopback http) of at most 512 bytes without query, fragment, or credentials"
                            .to_owned(),
                    ));
                }
                if let Some(name) = name {
                    check_plugin_name(name, "name")?;
                }
                Ok(())
            }
            Self::RemoteAccess | Self::PluginsTab { .. } | Self::Automations => Ok(()),
            Self::Board { .. } | Self::Group { .. } => Ok(()),
        }
    }

    /// Returns the canonical JSON object of this target.
    #[must_use]
    pub fn to_value(&self) -> Value {
        let mut object = Map::new();
        match self {
            Self::Settings {
                section,
                add,
                computer_id,
            } => {
                object.insert("kind".to_owned(), Value::String("settings".to_owned()));
                object.insert(
                    "section".to_owned(),
                    Value::String(section.as_str().to_owned()),
                );
                if *add {
                    object.insert("add".to_owned(), Value::Bool(true));
                }
                if let Some(computer_id) = computer_id {
                    object.insert(
                        "computer_id".to_owned(),
                        Value::String(computer_id.to_string()),
                    );
                }
            }
            Self::RemoteAccess => {
                object.insert("kind".to_owned(), Value::String("remote_access".to_owned()));
            }
            Self::PluginsTab { tab } => {
                object.insert("kind".to_owned(), Value::String("plugins".to_owned()));
                object.insert("tab".to_owned(), Value::String(tab.as_str().to_owned()));
            }
            Self::Plugin { plugin } => {
                object.insert("kind".to_owned(), Value::String("plugins".to_owned()));
                object.insert("plugin".to_owned(), Value::String(plugin.clone()));
            }
            Self::PluginAddUrl { add_url, name } => {
                object.insert("kind".to_owned(), Value::String("plugins".to_owned()));
                object.insert("add_url".to_owned(), Value::String(add_url.clone()));
                if let Some(name) = name {
                    object.insert("name".to_owned(), Value::String(name.clone()));
                }
            }
            Self::Automations => {
                object.insert("kind".to_owned(), Value::String("automations".to_owned()));
            }
            Self::Board { board_id, open } => {
                object.insert("kind".to_owned(), Value::String("board".to_owned()));
                object.insert("board_id".to_owned(), Value::String(board_id.to_string()));
                if *open != BoardOpen::View {
                    object.insert("open".to_owned(), Value::String(open.as_str().to_owned()));
                }
            }
            Self::Group { group_id, open } => {
                object.insert("kind".to_owned(), Value::String("group".to_owned()));
                object.insert("group_id".to_owned(), Value::String(group_id.to_string()));
                if *open != GroupOpen::View {
                    object.insert("open".to_owned(), Value::String(open.as_str().to_owned()));
                }
            }
        }
        Value::Object(object)
    }

    /// Reads one strict target object from JSON.
    pub fn from_value(value: &Value) -> Result<Self, String> {
        if contains_null(value) {
            return Err("an action target cannot contain null fields".to_owned());
        }
        let Some(object) = value.as_object() else {
            return Err("an action target must be a JSON object".to_owned());
        };
        let kind = match object.get("kind") {
            Some(Value::String(kind)) => kind.as_str(),
            _ => return Err("an action target names its kind".to_owned()),
        };
        let mut rest = object.clone();
        rest.remove("kind");
        let rest = Value::Object(rest);
        let target = match kind {
            "settings" => {
                #[derive(Deserialize)]
                #[serde(deny_unknown_fields)]
                struct Raw {
                    section: String,
                    #[serde(default)]
                    add: Option<bool>,
                    #[serde(default)]
                    computer_id: Option<Id>,
                }
                let raw: Raw = serde_json::from_value(rest).map_err(|error| error.to_string())?;
                let section = SettingsSection::parse(&raw.section)
                    .ok_or_else(|| "an action target names a known settings section".to_owned())?;
                let add = match raw.add {
                    None => false,
                    Some(true) if section == SettingsSection::Computers => true,
                    Some(_) => {
                        return Err(
                            "an action target sets add only as true for the computers section"
                                .to_owned(),
                        );
                    }
                };
                Self::Settings {
                    section,
                    add,
                    computer_id: raw.computer_id,
                }
            }
            "remote_access" => {
                #[derive(Deserialize)]
                #[serde(deny_unknown_fields)]
                struct Raw {}
                let _: Raw = serde_json::from_value(rest).map_err(|error| error.to_string())?;
                Self::RemoteAccess
            }
            "plugins" => {
                #[derive(Deserialize)]
                #[serde(deny_unknown_fields)]
                struct Raw {
                    #[serde(default)]
                    tab: Option<String>,
                    #[serde(default)]
                    plugin: Option<String>,
                    #[serde(default)]
                    add_url: Option<String>,
                    #[serde(default)]
                    name: Option<String>,
                }
                let raw: Raw = serde_json::from_value(rest).map_err(|error| error.to_string())?;
                match (raw.tab, raw.plugin, raw.add_url, raw.name) {
                    (Some(tab), None, None, None) => {
                        let tab = PluginsTab::parse(&tab).ok_or_else(|| {
                            "an action target's plugins tab is discover or added".to_owned()
                        })?;
                        Self::PluginsTab { tab }
                    }
                    (None, Some(plugin), None, None) => Self::Plugin { plugin },
                    (None, None, Some(add_url), name) => Self::PluginAddUrl { add_url, name },
                    _ => {
                        return Err(
                            "an action target names exactly one of plugins tab, plugin, \
                                    or add_url; name belongs only to add_url"
                                .to_owned(),
                        );
                    }
                }
            }
            "automations" => {
                #[derive(Deserialize)]
                #[serde(deny_unknown_fields)]
                struct Raw {}
                let _: Raw = serde_json::from_value(rest).map_err(|error| error.to_string())?;
                Self::Automations
            }
            "board" => {
                #[derive(Deserialize)]
                #[serde(deny_unknown_fields)]
                struct Raw {
                    board_id: Id,
                    #[serde(default)]
                    open: Option<String>,
                }
                let raw: Raw = serde_json::from_value(rest).map_err(|error| error.to_string())?;
                let open = match raw.open.as_deref() {
                    None => BoardOpen::View,
                    Some(value) => BoardOpen::parse(value).ok_or_else(|| {
                        "an action target's Board open is view or share".to_owned()
                    })?,
                };
                Self::Board {
                    board_id: raw.board_id,
                    open,
                }
            }
            "group" => {
                #[derive(Deserialize)]
                #[serde(deny_unknown_fields)]
                struct Raw {
                    group_id: Id,
                    #[serde(default)]
                    open: Option<String>,
                }
                let raw: Raw = serde_json::from_value(rest).map_err(|error| error.to_string())?;
                let open = match raw.open.as_deref() {
                    None => GroupOpen::View,
                    Some(value) => GroupOpen::parse(value).ok_or_else(|| {
                        "an action target's Group open is view or members".to_owned()
                    })?,
                };
                Self::Group {
                    group_id: raw.group_id,
                    open,
                }
            }
            _ => return Err("an action target names a known kind".to_owned()),
        };
        target.validate().map_err(|error| error.to_string())?;
        Ok(target)
    }

    /// Returns the canonical URL-action DSL of this target.
    #[must_use]
    pub fn dsl(&self) -> String {
        match self {
            Self::Settings {
                section: SettingsSection::Computers,
                add: true,
                ..
            } => "settings:computers:add".to_owned(),
            Self::Settings { section, .. } => format!("settings:{}", section.as_str()),
            Self::RemoteAccess => "remote_access".to_owned(),
            Self::PluginsTab { tab } => format!("plugins:{}", tab.as_str()),
            Self::Plugin { plugin } => format!("plugin:{plugin}"),
            Self::PluginAddUrl { .. } => "plugins:add_url".to_owned(),
            Self::Automations => "automations".to_owned(),
            Self::Board {
                board_id,
                open: BoardOpen::View,
            } => format!("board:{board_id}"),
            Self::Board {
                board_id,
                open: BoardOpen::Share,
            } => format!("board:{board_id}:share"),
            Self::Group {
                group_id,
                open: GroupOpen::View,
            } => format!("group:{group_id}"),
            Self::Group {
                group_id,
                open: GroupOpen::Members,
            } => format!("group:{group_id}:members"),
        }
    }
}

impl Serialize for ActionTarget {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        self.to_value().serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for ActionTarget {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = Value::deserialize(deserializer)?;
        Self::from_value(&value).map_err(serde::de::Error::custom)
    }
}

/// The input of an `action` Card.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "Value")]
pub struct ActionCardInput {
    /// The typed navigation target.
    pub target: ActionTarget,
    /// The short label the bar shows.
    pub label: String,
    /// An optional one-line description.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

impl ActionCardInput {
    /// Parses the strict JSON input of an action Card.
    pub fn from_json_value(value: &Value) -> Result<Self, EventDataError> {
        Self::try_from(value.clone())
    }

    /// Trims the free text fields into their stored form.
    #[must_use]
    pub fn normalized(mut self) -> Self {
        self.label = self.label.trim().to_owned();
        self.description = self
            .description
            .map(|description| description.trim().to_owned())
            .filter(|description| !description.is_empty());
        match &mut self.target {
            ActionTarget::Plugin { plugin } => *plugin = plugin.trim().to_owned(),
            ActionTarget::PluginAddUrl {
                name: Some(name), ..
            } => *name = name.trim().to_owned(),
            _ => {}
        }
        self
    }

    /// Checks the bounds an action Card carries.
    pub fn validate(&self) -> Result<(), EventDataError> {
        self.target.validate()?;
        check_card_text(&self.label, MAX_ACTION_LABEL_CHARS, "an action label").map_err(
            |_| {
                EventDataError::Data(format!(
                    "an action label must be 1 to {MAX_ACTION_LABEL_CHARS} characters without control characters"
                ))
            },
        )?;
        if let Some(description) = &self.description
            && (description.trim().chars().count() > MAX_ACTION_DESCRIPTION_CHARS
                || description.chars().any(char::is_control))
        {
            return Err(EventDataError::Data(format!(
                "an action description must be at most {MAX_ACTION_DESCRIPTION_CHARS} characters without control characters"
            )));
        }
        Ok(())
    }
}

impl TryFrom<Value> for ActionCardInput {
    type Error = EventDataError;

    fn try_from(value: Value) -> Result<Self, Self::Error> {
        reject_card_nulls(&value, "an action Card input")?;
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Raw {
            target: ActionTarget,
            label: String,
            #[serde(default)]
            description: Option<String>,
        }
        let raw: Raw = serde_json::from_value(value)
            .map_err(|error| EventDataError::Data(error.to_string()))?;
        let input = Self {
            target: raw.target,
            label: raw.label,
            description: raw.description,
        };
        input.validate()?;
        Ok(input)
    }
}

/// The input of a `task` Card.
///
/// Anchors a Task and its Thread inside a Chat or Group stream (for example,
/// when a Bot creates a Task in a Group from a 1:1 Chat) so a reader can jump
/// directly to that Task's Thread. Carries only metadata and never secrets.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "Value")]
pub struct TaskCardReference {
    /// The Task identifier.
    pub task: Id,
    /// The Group or Board owning the Task.
    pub group: Id,
    /// The Thread identifier bound 1:1 to this Task.
    pub thread: Id,
    /// The readable Task title shown on the Card.
    pub title: String,
    /// The Task's state when the Card was written (clients overlay live state).
    pub state: TaskState,
}

impl TaskCardReference {
    /// Parses the strict JSON input of a `task` Card.
    pub fn from_json_value(value: &Value) -> Result<Self, EventDataError> {
        Self::try_from(value.clone())
    }

    /// Checks the values a `task` Card carries.
    pub fn validate(&self) -> Result<(), EventDataError> {
        check_card_text(&self.title, MAX_TASK_TITLE_CHARS, "a task Card title")?;
        validate_task_title(Some(&self.title), false)
    }
}

impl TryFrom<Value> for TaskCardReference {
    type Error = EventDataError;

    fn try_from(value: Value) -> Result<Self, Self::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Raw {
            task: Id,
            group: Id,
            thread: Id,
            title: String,
            state: TaskState,
        }
        reject_card_nulls(&value, "a task Card")?;
        let raw: Raw = serde_json::from_value(value)
            .map_err(|error| EventDataError::Data(format!("invalid task Card: {error}")))?;
        let card = Self {
            task: raw.task,
            group: raw.group,
            thread: raw.thread,
            title: raw.title,
            state: raw.state,
        };
        card.validate()?;
        Ok(card)
    }
}

/// Whether a strict Card JSON value carries an explicit null anywhere.
fn contains_null(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::Array(items) => items.iter().any(contains_null),
        Value::Object(map) => map.values().any(contains_null),
        _ => false,
    }
}

/// Refuses explicit JSON null for any optional field in a strict Card input.
pub(crate) fn reject_card_nulls(value: &Value, what: &str) -> Result<(), EventDataError> {
    if contains_null(value) {
        return Err(EventDataError::Data(format!(
            "{what} cannot carry an explicit null field"
        )));
    }
    Ok(())
}

/// Checks a bounded non-blank card text without control characters.
fn check_card_text(value: &str, max_chars: usize, what: &str) -> Result<(), EventDataError> {
    let trimmed = value.trim();
    if trimmed.is_empty()
        || trimmed.chars().count() > max_chars
        || value.chars().any(char::is_control)
    {
        return Err(EventDataError::Data(format!(
            "{what} must be 1 to {max_chars} characters without control characters"
        )));
    }
    Ok(())
}

/// Checks one plugin target name: trimmed non-empty, bounded, printable.
///
/// Ordinary internal spaces are allowed, matching the client parser's
/// `readablePluginTarget`; control characters and zero-width or bidi format
/// characters are refused.
fn check_plugin_name(plugin: &str, what: &str) -> Result<(), EventDataError> {
    let trimmed = plugin.trim();
    if trimmed.is_empty()
        || trimmed.chars().count() > MAX_ACTION_PLUGIN_CHARS
        || trimmed.chars().any(is_unprintable_character)
    {
        return Err(EventDataError::Data(format!(
            "an action target's {what} must be 1 to {MAX_ACTION_PLUGIN_CHARS} printable characters"
        )));
    }
    Ok(())
}

/// Whether a character can reorder or hide the words around it.
pub(crate) fn is_unprintable_character(character: char) -> bool {
    character.is_control()
        || matches!(
            character,
            '\u{200B}'..='\u{200F}'
                | '\u{202A}'..='\u{202E}'
                | '\u{2060}'..='\u{206F}'
                | '\u{FEFF}'
                | '\u{061C}'
                | '\u{2028}'
                | '\u{2029}'
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::record::{
        CardData, EventData, EventKind, TASK_DETAIL_CARD_KIND, TASK_LIST_CARD_KIND,
    };

    fn make_card(kind: &str, input: Value) -> CardData {
        CardData {
            kind: kind.to_owned(),
            file: None,
            input: Some(input),
            result: None,
            csp: None,
            server: None,
            permissions: None,
            question: None,
        }
    }

    #[test]
    fn an_invitation_card_accepts_only_its_secret_free_fields() {
        let invitation = Id::new();
        let creator = Id::new();
        let board = Id::new();
        let ok = serde_json::json!({
            "invitation_id": invitation,
            "created_by": creator,
            "max_uses": 1,
            "expires_at": 1_800_000_000_000_000_i64,
            "landing_kind": "board",
            "landing_id": board,
            "landing_title": "Launch",
            "label": "For Li",
        });
        let card = make_card(INVITATION_CARD_KIND, ok.clone());
        assert!(card.validate().is_ok());
        let reference: InvitationCardReference =
            serde_json::from_value(card.input.clone().unwrap()).unwrap();
        assert_eq!(reference.invitation_id, invitation);
        assert!(reference.validate().is_ok());

        // A token or URL can never enter the Card.
        for field in ["url", "token", "secret"] {
            let mut tampered = ok.clone();
            tampered[field] = serde_json::json!("never");
            assert!(
                make_card(INVITATION_CARD_KIND, tampered)
                    .validate()
                    .is_err(),
                "{field} is not an invitation Card field"
            );
        }
        // The landing pair is all-or-nothing and names only board or group.
        let mut unpaired = ok.clone();
        unpaired["landing_id"] = Value::Null;
        assert!(
            make_card(INVITATION_CARD_KIND, unpaired)
                .validate()
                .is_err()
        );
        let mut half = ok.clone();
        half.as_object_mut().unwrap().remove("landing_kind");
        assert!(make_card(INVITATION_CARD_KIND, half).validate().is_err());
        let mut unknown_kind = ok.clone();
        unknown_kind["landing_kind"] = serde_json::json!("chat");
        assert!(
            make_card(INVITATION_CARD_KIND, unknown_kind)
                .validate()
                .is_err()
        );
        let mut title_without_target = ok.clone();
        title_without_target
            .as_object_mut()
            .unwrap()
            .remove("landing_kind");
        title_without_target
            .as_object_mut()
            .unwrap()
            .remove("landing_id");
        assert!(
            make_card(INVITATION_CARD_KIND, title_without_target)
                .validate()
                .is_err()
        );
        let mut long_label = ok.clone();
        long_label["label"] = serde_json::json!("a".repeat(MAX_INVITATION_LABEL_CHARS + 1));
        assert!(
            make_card(INVITATION_CARD_KIND, long_label)
                .validate()
                .is_err()
        );
        let mut long_title = ok.clone();
        long_title["landing_title"] = serde_json::json!("a".repeat(MAX_LANDING_TITLE_CHARS + 1));
        assert!(
            make_card(INVITATION_CARD_KIND, long_title)
                .validate()
                .is_err()
        );
        // Only input is allowed on the Card.
        let mut with_file = make_card(INVITATION_CARD_KIND, ok.clone());
        with_file.file = Some(Id::new());
        assert!(with_file.validate().is_err());
        let mut with_csp = make_card(INVITATION_CARD_KIND, ok.clone());
        with_csp.csp = Some("default-src 'none'".to_owned());
        assert!(with_csp.validate().is_err());
        // Explicit null never means omitted for an optional field.
        for field in ["landing_kind", "landing_id", "landing_title", "label"] {
            let mut with_null = ok.clone();
            with_null[field] = Value::Null;
            assert!(
                make_card(INVITATION_CARD_KIND, with_null.clone())
                    .validate()
                    .is_err(),
                "invitation {field}=null must be refused"
            );
            assert!(
                InvitationCardReference::from_json_value(&with_null).is_err(),
                "invitation {field}=null must be refused by the strict parser"
            );
        }
        // The landing-less form is valid too.
        let plain = serde_json::json!({
            "invitation_id": invitation,
            "created_by": creator,
            "max_uses": 1,
            "expires_at": 0,
        });
        assert!(make_card(INVITATION_CARD_KIND, plain).validate().is_ok());
    }

    #[test]
    fn an_action_card_accepts_only_the_typed_target_whitelist() {
        let board = Id::new();
        let group = Id::new();
        let accepted = [
            serde_json::json!({"kind":"settings","section":"preferences"}),
            serde_json::json!({"kind":"settings","section":"models"}),
            serde_json::json!({"kind":"settings","section":"computers","add":true}),
            serde_json::json!({"kind":"settings","section":"channels"}),
            serde_json::json!({"kind":"settings","section":"approvals"}),
            serde_json::json!({"kind":"settings","section":"usage"}),
            serde_json::json!({"kind":"settings","section":"vault"}),
            serde_json::json!({"kind":"settings","section":"account"}),
            serde_json::json!({"kind":"settings","section":"general"}),
            serde_json::json!({"kind":"settings","section":"members"}),
            serde_json::json!({"kind":"remote_access"}),
            serde_json::json!({"kind":"plugins","tab":"discover"}),
            serde_json::json!({"kind":"plugins","tab":"added"}),
            serde_json::json!({"kind":"plugins","plugin":"linear"}),
            serde_json::json!({"kind":"plugins","plugin":"my plugin"}),
            serde_json::json!({"kind":"plugins","add_url":"https://api.alphapilot.tech/mcp"}),
            serde_json::json!({"kind":"plugins","add_url":"https://api.alphapilot.tech/mcp","name":"AlphaPilot"}),
            serde_json::json!({"kind":"automations"}),
            serde_json::json!({"kind":"board","board_id": board}),
            serde_json::json!({"kind":"board","board_id": board, "open":"view"}),
            serde_json::json!({"kind":"board","board_id": board, "open":"share"}),
            serde_json::json!({"kind":"group","group_id": group}),
            serde_json::json!({"kind":"group","group_id": group, "open":"view"}),
            serde_json::json!({"kind":"group","group_id": group, "open":"members"}),
        ];
        for target in accepted {
            let input = serde_json::json!({"target": target, "label": "Open"});
            let parsed: ActionCardInput = serde_json::from_value(input.clone()).unwrap();
            assert!(parsed.validate().is_ok(), "{input}");
            assert!(make_card(ACTION_CARD_KIND, input).validate().is_ok());
        }
        let refused = [
            serde_json::json!({"kind":"settings","section":"billing"}),
            serde_json::json!({"kind":"settings","section":"models","add":true}),
            serde_json::json!({"kind":"settings","section":"computers","add":false}),
            serde_json::json!({"kind":"remote_access","url":"https://example.com"}),
            serde_json::json!({"kind":"plugins"}),
            serde_json::json!({"kind":"plugins","tab":"discover","plugin":"linear"}),
            serde_json::json!({"kind":"plugins","plugin":""}),
            serde_json::json!({"kind":"plugins","plugin":"has\nspace"}),
            serde_json::json!({"kind":"plugins","plugin":"has\u{200B}space"}),
            serde_json::json!({"kind":"plugins","plugin":"has\u{202E}space"}),
            serde_json::json!({"kind":"plugins","plugin":"a".repeat(MAX_ACTION_PLUGIN_CHARS + 1)}),
            serde_json::json!({"kind":"plugins","add_url":"https://api.alphapilot.tech/mcp","tab":"discover"}),
            serde_json::json!({"kind":"plugins","add_url":"https://api.alphapilot.tech/mcp","plugin":"linear"}),
            serde_json::json!({"kind":"plugins","name":"AlphaPilot"}),
            serde_json::json!({"kind":"plugins","tab":"discover","name":"AlphaPilot"}),
            serde_json::json!({"kind":"plugins","plugin":"linear","name":"AlphaPilot"}),
            serde_json::json!({"kind":"plugins","add_url":""}),
            serde_json::json!({"kind":"plugins","add_url":"http://api.alphapilot.tech/mcp"}),
            serde_json::json!({"kind":"plugins","add_url":"https://api.alphapilot.tech/mcp?key=1"}),
            serde_json::json!({"kind":"plugins","add_url":"https://api.alphapilot.tech/mcp#fragment"}),
            serde_json::json!({"kind":"plugins","add_url":"https://user:token@api.alphapilot.tech/mcp"}),
            serde_json::json!({"kind":"plugins","add_url":format!("https://example.com/{}", "a".repeat(513))}),
            serde_json::json!({"kind":"plugins","add_url":"https://api.alphapilot.tech/mcp","name":""}),
            serde_json::json!({"kind":"plugins","add_url":"https://api.alphapilot.tech/mcp","name":"has\nnewline"}),
            serde_json::json!({"kind":"plugins","add_url":"https://api.alphapilot.tech/mcp","name":"a".repeat(MAX_ACTION_PLUGIN_CHARS + 1)}),
            serde_json::json!({"kind":"automations","extra":true}),
            serde_json::json!({"kind":"board","board_id": board, "open":"share","url":"https://example.com"}),
            serde_json::json!({"kind":"board","board_id": "not-a-uuid"}),
            serde_json::json!({"kind":"group","group_id": group, "open":"share"}),
            serde_json::json!({"kind":"url","url":"https://example.com"}),
            serde_json::json!(["board", board]),
        ];
        for target in refused {
            let input = serde_json::json!({"target": target, "label": "Open"});
            assert!(
                serde_json::from_value::<ActionCardInput>(input.clone()).is_err(),
                "{input}"
            );
            assert!(
                make_card(ACTION_CARD_KIND, input.clone())
                    .validate()
                    .is_err(),
                "{input}"
            );
        }
        // Action input fields are strict, and the label/description bounds hold.
        for input in [
            serde_json::json!({"target":{"kind":"automations"},"label":"Open","url":"https://x"}),
            serde_json::json!({"target":{"kind":"automations"},"label":""}),
            serde_json::json!({"target":{"kind":"automations"},"label":"a".repeat(MAX_ACTION_LABEL_CHARS + 1)}),
            serde_json::json!({"target":{"kind":"automations"},"label":"Open","description":"a".repeat(MAX_ACTION_DESCRIPTION_CHARS + 1)}),
            serde_json::json!({"target":{"kind":"automations"},"label":"Open\nnext"}),
        ] {
            assert!(
                make_card(ACTION_CARD_KIND, input.clone())
                    .validate()
                    .is_err(),
                "{input}"
            );
        }
        assert!(
            make_card(
                ACTION_CARD_KIND,
                serde_json::json!({"target":{"kind":"automations"},"label":"Open"})
            )
            .validate()
            .is_ok()
        );
        // Explicit null is refused anywhere in the strict input, including
        // optional fields and nested target fields.
        for input in [
            serde_json::json!({"target":{"kind":"automations"},"label":"Open","description":null}),
            serde_json::json!({"target":null,"label":"Open"}),
            serde_json::json!({"target":{"kind":"settings","section":"computers","add":null},"label":"Open"}),
            serde_json::json!({"target":{"kind":"board","board_id":board,"open":null},"label":"Open"}),
            serde_json::json!({"target":{"kind":"group","group_id":group,"open":null},"label":"Open"}),
            serde_json::json!({"target":{"kind":"plugins","tab":null},"label":"Open"}),
            serde_json::json!({"target":{"kind":"plugins","plugin":null},"label":"Open"}),
            serde_json::json!({"target":{"kind":"plugins","tab":null,"plugin":"linear"},"label":"Open"}),
            serde_json::json!({"target":{"kind":"plugins","add_url":null},"label":"Open"}),
            serde_json::json!({"target":{"kind":"plugins","add_url":"https://api.alphapilot.tech/mcp","name":null},"label":"Open"}),
            serde_json::json!({"target":{"kind":"automations"},"label":null}),
        ] {
            assert!(ActionCardInput::from_json_value(&input).is_err(), "{input}");
            assert!(
                serde_json::from_value::<ActionCardInput>(input.clone()).is_err(),
                "{input}"
            );
            assert!(
                make_card(ACTION_CARD_KIND, input.clone())
                    .validate()
                    .is_err(),
                "{input}"
            );
        }
        assert!(
            ActionTarget::from_value(&serde_json::json!({
                "kind":"plugins","tab":null
            }))
            .is_err()
        );
        // The plugin rule matches the client parser: leading/trailing
        // whitespace trims, ordinary internal spaces stay, unprintable
        // characters are refused.
        let spaced = ActionCardInput::from_json_value(&serde_json::json!({
            "target":{"kind":"plugins","plugin":" my plugin "},
            "label":"Open",
        }))
        .unwrap()
        .normalized();
        assert_eq!(
            match spaced.target {
                ActionTarget::Plugin { plugin } => plugin,
                _ => panic!("a plugin target"),
            },
            "my plugin"
        );
        let named = ActionCardInput::from_json_value(&serde_json::json!({
            "target":{
                "kind":"plugins",
                "add_url":"https://api.alphapilot.tech/mcp",
                "name":" AlphaPilot ",
            },
            "label":"Open",
        }))
        .unwrap()
        .normalized();
        assert_eq!(
            named.target,
            ActionTarget::PluginAddUrl {
                add_url: "https://api.alphapilot.tech/mcp".to_owned(),
                name: Some("AlphaPilot".to_owned()),
            }
        );
        assert!(
            ActionCardInput::from_json_value(&serde_json::json!({
                "target":{"kind":"plugins","plugin":"my\u{061C}plugin"},
                "label":"Open",
            }))
            .is_err()
        );
    }

    #[test]
    fn a_card_target_round_trips_and_derives_its_action_dsl() {
        let board = Id::new();
        let group = Id::new();
        let cases = [
            (
                ActionTarget::Settings {
                    section: SettingsSection::Models,
                    add: false,
                    computer_id: None,
                },
                "settings:models",
            ),
            (
                ActionTarget::Settings {
                    section: SettingsSection::Computers,
                    add: true,
                    computer_id: None,
                },
                "settings:computers:add",
            ),
            (ActionTarget::RemoteAccess, "remote_access"),
            (
                ActionTarget::PluginsTab {
                    tab: PluginsTab::Discover,
                },
                "plugins:discover",
            ),
            (
                ActionTarget::Plugin {
                    plugin: "linear".to_owned(),
                },
                "plugin:linear",
            ),
            (
                ActionTarget::PluginAddUrl {
                    add_url: "https://api.alphapilot.tech/mcp".to_owned(),
                    name: None,
                },
                "plugins:add_url",
            ),
            (
                ActionTarget::PluginAddUrl {
                    add_url: "https://api.alphapilot.tech/mcp".to_owned(),
                    name: Some("AlphaPilot".to_owned()),
                },
                "plugins:add_url",
            ),
            (ActionTarget::Automations, "automations"),
            (
                ActionTarget::Board {
                    board_id: board,
                    open: BoardOpen::Share,
                },
                "board:<id>:share",
            ),
            (
                ActionTarget::Group {
                    group_id: group,
                    open: GroupOpen::Members,
                },
                "group:<id>:members",
            ),
        ];
        for (target, dsl) in cases {
            let json = serde_json::to_value(&target).unwrap();
            let back = ActionTarget::from_value(&json).unwrap();
            assert_eq!(back, target);
            let expected = dsl
                .replace("<id>", &board.to_string())
                .replace("<id>", &group.to_string());
            let actual = target.dsl();
            if dsl.contains("<id>") {
                if matches!(target, ActionTarget::Board { .. }) {
                    assert_eq!(actual, format!("board:{board}:share"));
                } else {
                    assert_eq!(actual, format!("group:{group}:members"));
                }
            } else {
                assert_eq!(actual, expected);
            }
        }
        let unnamed = ActionTarget::PluginAddUrl {
            add_url: "https://api.alphapilot.tech/mcp".to_owned(),
            name: None,
        };
        assert_eq!(
            serde_json::to_value(&unnamed).unwrap(),
            serde_json::json!({
                "kind": "plugins",
                "add_url": "https://api.alphapilot.tech/mcp",
            }),
            "an action target without a name omits the key"
        );
    }

    #[test]
    fn a_settings_target_names_one_computer_only_on_the_detail_route() {
        let computer = Id::new();
        let plain = ActionTarget::Settings {
            section: SettingsSection::Computers,
            add: false,
            computer_id: None,
        };
        let wire = serde_json::to_value(&plain).unwrap();
        assert_eq!(
            wire,
            serde_json::json!({"kind": "settings", "section": "computers"}),
            "a target without a Computer omits the key for older readers"
        );

        let target = ActionTarget::Settings {
            section: SettingsSection::Computers,
            add: false,
            computer_id: Some(computer),
        };
        let wire = serde_json::to_value(&target).unwrap();
        assert_eq!(
            wire,
            serde_json::json!({
                "kind": "settings",
                "section": "computers",
                "computer_id": computer.to_string(),
            })
        );
        assert_eq!(ActionTarget::from_value(&wire).unwrap(), target);
        assert_eq!(target.dsl(), "settings:computers");
        let input = ActionCardInput::from_json_value(&serde_json::json!({
            "target": wire,
            "label": "Open computer",
        }))
        .expect("an action Card may open one Computer's settings page");
        assert_eq!(input.target, target);

        // A Computer id is valid only for Computers without the add dialog.
        for (section, add) in [
            (SettingsSection::Models, false),
            (SettingsSection::Computers, true),
            (SettingsSection::Account, false),
        ] {
            let invalid = ActionTarget::Settings {
                section,
                add,
                computer_id: Some(computer),
            };
            assert!(
                invalid.validate().is_err(),
                "a computer id is refused for {section:?} add={add}"
            );
            let mut value = serde_json::json!({
                "kind": "settings",
                "section": section.as_str(),
                "computer_id": computer,
            });
            if add {
                value["add"] = serde_json::Value::Bool(true);
            }
            assert!(
                ActionTarget::from_value(&value).is_err(),
                "the JSON form is refused for {section:?} add={add}"
            );
        }
    }

    #[test]
    fn a_message_may_carry_an_action_or_invitation_card() {
        let message = Id::new();
        let chat = Id::new();
        let invitation = Id::new();
        let value = serde_json::json!({
            "message": message,
            "chat": chat,
            "text": "",
            "card": {
                "kind": "action",
                "input": {"target": {"kind": "settings", "section": "models"}, "label": "Open models"},
            },
        });
        let EventData::MessageAdded(data) = EventKind::MessageAdded.decode(&value).unwrap() else {
            panic!("expected a Message");
        };
        let card = data.card.expect("the Message carries its Card");
        assert_eq!(card.kind, ACTION_CARD_KIND);
        assert!(card.validate().is_ok());

        let value = serde_json::json!({
            "message": message,
            "chat": chat,
            "text": "",
            "card": {
                "kind": "invitation",
                "input": {
                    "invitation_id": invitation,
                    "created_by": Id::new(),
                    "max_uses": 1,
                    "expires_at": 1_800_000_000_000_000_i64,
                },
            },
        });
        let EventData::MessageAdded(data) = EventKind::MessageAdded.decode(&value).unwrap() else {
            panic!("expected a Message");
        };
        let card = data.card.expect("the Message carries its Card");
        assert_eq!(card.kind, INVITATION_CARD_KIND);
        assert!(card.validate().is_ok());
        // Unknown kinds stay opaque to a rolling upgrade.
        let unknown = serde_json::json!({
            "message": message,
            "chat": chat,
            "text": "",
            "card": {"kind": "future", "input": {"anything": true}},
        });
        let EventData::MessageAdded(data) = EventKind::MessageAdded.decode(&unknown).unwrap()
        else {
            panic!("expected a Message");
        };
        assert!(data.card.expect("the Card").validate().is_ok());
    }

    fn bot_template_summary_json() -> Value {
        serde_json::json!({
            "name": "Cart",
            "description": "A shopping assistant.",
            "guidelines": 1,
            "starter_prompts": 2,
            "skills": 1,
            "skill_scripts": 1,
            "plugins": 1,
            "setup_notes": 0,
            "soft_warnings": 0,
        })
    }

    fn bot_template_input() -> Value {
        serde_json::json!({
            "mode": "draft",
            "summary": bot_template_summary_json(),
            "file": "a".repeat(64),
            "size": 512,
            "excluded_notes": 3,
            "excluded_plugins": 4,
        })
    }

    #[test]
    fn a_bot_template_card_carries_only_its_digest_summary_and_counts() {
        let input = bot_template_input();
        let card = make_card(BOT_TEMPLATE_CARD_KIND, input.clone());
        assert!(card.validate().is_ok());
        let reference = BotTemplateCardReference::from_json_value(&input).unwrap();
        assert_eq!(reference.mode, BotTemplateCardMode::Draft);
        assert_eq!(reference.file, "a".repeat(64));
        assert_eq!(reference.size, 512);
        assert_eq!(reference.excluded_notes, 3);
        assert_eq!(reference.excluded_plugins, 4);
        assert_eq!(reference.summary.skills, 1);
        // Round-trips through strict serde, and the mode wire names are stable.
        let encoded = serde_json::to_value(&reference).unwrap();
        assert_eq!(
            BotTemplateCardReference::from_json_value(&encoded).unwrap(),
            reference
        );
        assert_eq!(
            serde_json::to_value(BotTemplateCardMode::Draft).unwrap(),
            serde_json::json!("draft")
        );
        assert_eq!(
            serde_json::to_value(BotTemplateCardMode::Import).unwrap(),
            serde_json::json!("import")
        );
        let mut import = input.clone();
        import["mode"] = serde_json::json!("import");
        assert_eq!(
            BotTemplateCardReference::from_json_value(&import)
                .unwrap()
                .mode,
            BotTemplateCardMode::Import
        );
        // The excluded counts default to zero when an older writer omitted them.
        let mut minimal = input.clone();
        minimal.as_object_mut().unwrap().remove("excluded_notes");
        minimal.as_object_mut().unwrap().remove("excluded_plugins");
        let reference = BotTemplateCardReference::from_json_value(&minimal).unwrap();
        assert_eq!(reference.excluded_notes, 0);
        assert_eq!(reference.excluded_plugins, 0);
        // The Card is accepted through a recorded Message too.
        let value = serde_json::json!({
            "message": Id::new(),
            "chat": Id::new(),
            "text": "",
            "card": {"kind": BOT_TEMPLATE_CARD_KIND, "input": input},
        });
        let EventData::MessageAdded(data) = EventKind::MessageAdded.decode(&value).unwrap() else {
            panic!("expected a Message");
        };
        assert!(data.card.expect("the Card").validate().is_ok());
    }

    #[test]
    fn a_bot_template_card_refuses_unknown_null_and_loose_fields() {
        // Unknown fields anywhere in the input, including inside the summary.
        for (path, value) in [
            ("token", serde_json::json!("never")),
            ("summary", serde_json::json!({"extra": true})),
        ] {
            let mut input = bot_template_input();
            if path == "token" {
                input["token"] = value;
            } else {
                input["summary"]["extra"] = value["extra"].clone();
            }
            assert!(BotTemplateCardReference::from_json_value(&input).is_err());
            assert!(make_card(BOT_TEMPLATE_CARD_KIND, input).validate().is_err());
        }
        // Explicit nulls are refused for optional and required fields alike.
        for field in ["excluded_notes", "excluded_plugins", "size", "file", "mode"] {
            let mut input = bot_template_input();
            input[field] = Value::Null;
            assert!(
                make_card(BOT_TEMPLATE_CARD_KIND, input.clone())
                    .validate()
                    .is_err(),
                "{field}=null must be refused"
            );
            assert!(BotTemplateCardReference::from_json_value(&input).is_err());
        }
        let mut picture_null = bot_template_input();
        picture_null["summary"]["picture"] = Value::Null;
        assert!(
            make_card(BOT_TEMPLATE_CARD_KIND, picture_null)
                .validate()
                .is_err()
        );
        // Only input is allowed on the Card.
        for mutate in [
            |card: &mut CardData| card.file = Some(Id::new()),
            |card: &mut CardData| card.result = Some(serde_json::json!({})),
            |card: &mut CardData| card.csp = Some("default-src 'none'".to_owned()),
            |card: &mut CardData| card.question = Some(Id::new()),
            |card: &mut CardData| card.server = Some(Id::new()),
            |card: &mut CardData| card.permissions = Some(vec!["clipboard_write".to_owned()]),
        ] {
            let mut card = make_card(BOT_TEMPLATE_CARD_KIND, bot_template_input());
            mutate(&mut card);
            assert!(card.validate().is_err());
        }
        let mut missing_input = make_card(BOT_TEMPLATE_CARD_KIND, bot_template_input());
        missing_input.input = None;
        assert!(missing_input.validate().is_err());
    }

    #[test]
    fn a_bot_template_card_checks_its_digest_size_summary_and_bounds() {
        // Digest must be 64 lowercase hex characters.
        for bad in ["A".repeat(64), "a".repeat(63), "g".repeat(64)] {
            let mut input = bot_template_input();
            input["file"] = serde_json::json!(bad);
            assert!(BotTemplateCardReference::from_json_value(&input).is_err());
        }
        // Size is at most 2 MiB.
        let mut input = bot_template_input();
        input["size"] = serde_json::json!(2 * 1024 * 1024);
        assert!(BotTemplateCardReference::from_json_value(&input).is_ok());
        input["size"] = serde_json::json!(2 * 1024 * 1024 + 1);
        assert!(BotTemplateCardReference::from_json_value(&input).is_err());
        // Unknown mode and wrong types are refused.
        for bad in [
            serde_json::json!({"mode":"archived"}),
            serde_json::json!({"size": -1}),
            serde_json::json!({"excluded_notes": 4_294_967_296_u64}),
            serde_json::json!({"summary": "not an object"}),
        ] {
            let mut input = bot_template_input();
            if let Some(object) = bad.as_object() {
                for (key, value) in object {
                    input[key] = value.clone();
                }
            }
            assert!(
                BotTemplateCardReference::from_json_value(&input).is_err(),
                "{bad}"
            );
        }
        // The summary must stay inside the template bounds.
        for (field, value) in [
            ("name", serde_json::json!("")),
            ("name", serde_json::json!("a".repeat(121))),
            ("description", serde_json::json!("a".repeat(281))),
            ("guidelines", serde_json::json!(51)),
            ("starter_prompts", serde_json::json!(4)),
            ("skills", serde_json::json!(17)),
            ("skill_scripts", serde_json::json!(257)),
            ("plugins", serde_json::json!(17)),
            ("setup_notes", serde_json::json!(9)),
            ("soft_warnings", serde_json::json!(u32::MAX)),
            (
                "picture",
                serde_json::json!({"engine":"gummy","material":"unknown"}),
            ),
        ] {
            let mut input = bot_template_input();
            input["summary"][field] = value;
            let result = BotTemplateCardReference::from_json_value(&input);
            if field == "soft_warnings" {
                assert!(result.is_ok(), "soft warning counts are scan results");
            } else {
                assert!(result.is_err(), "summary {field} must stay bounded");
            }
        }
    }

    fn skill_save_input() -> Value {
        serde_json::json!({
            "state": "pending",
            "draft": "a".repeat(64),
            "name": "sort-raw-photos",
            "title": "整理桌面 RAW 照片",
            "description": "Sort the desktop's RAW photos into dated folders.",
            "summary_steps": ["Find the RAW photos", "Group by date", "Move into folders"],
            "scope": "bot",
            "script_names": ["sort.py"],
            "reasons": ["scripts", "external_content"],
        })
    }

    #[test]
    fn a_skill_save_card_round_trips_every_state_with_its_summary_only() {
        let pending = skill_save_input();
        let card = make_card(SKILL_SAVE_CARD_KIND, pending.clone());
        assert!(card.validate().is_ok());
        let reference = SkillSaveCardReference::from_json_value(&pending).unwrap();
        assert_eq!(reference.state, SkillSaveCardState::Pending);
        assert_eq!(reference.draft, "a".repeat(64));
        assert_eq!(reference.name, "sort-raw-photos");
        assert_eq!(reference.scope, SkillLibrary::Bot);
        assert_eq!(reference.summary_steps.len(), 3);
        assert_eq!(reference.script_names, ["sort.py"]);
        assert_eq!(
            reference.reasons,
            [SkillSaveReason::Scripts, SkillSaveReason::ExternalContent]
        );
        assert_eq!(reference.skill, None);
        assert_eq!(reference.snapshot, None);
        assert!(!reference.updated);
        // Strict serde round-trips through the same whitelist.
        let encoded = serde_json::to_value(&reference).unwrap();
        assert_eq!(
            SkillSaveCardReference::from_json_value(&encoded).unwrap(),
            reference
        );
        assert_eq!(
            SkillSaveCardReference::try_from(encoded.clone()).unwrap(),
            reference
        );
        assert_eq!(
            serde_json::to_value(SkillSaveCardState::Pending).unwrap(),
            serde_json::json!("pending")
        );
        assert_eq!(
            serde_json::to_value(SkillSaveReason::ExternalContent).unwrap(),
            serde_json::json!("external_content")
        );
        // A Space draft names both its scope and its space reason.
        let mut space = pending.clone();
        space["scope"] = serde_json::json!("space");
        space["reasons"] = serde_json::json!(["space"]);
        space["script_names"] = serde_json::json!([]);
        assert!(SkillSaveCardReference::from_json_value(&space).is_ok());

        // A saved Card names its Skill and undo snapshot and may omit the
        // optional summary collections.
        let skill = Id::new();
        let saved = serde_json::json!({
            "state": "saved",
            "draft": "a".repeat(64),
            "name": "sort-raw-photos",
            "title": "整理桌面 RAW 照片",
            "description": "Sort the desktop's RAW photos into dated folders.",
            "scope": "bot",
            "skill": skill,
            "updated": true,
            "snapshot": "b".repeat(64),
        });
        let card = make_card(SKILL_SAVE_CARD_KIND, saved.clone());
        assert!(card.validate().is_ok());
        let reference = SkillSaveCardReference::from_json_value(&saved).unwrap();
        assert_eq!(reference.state, SkillSaveCardState::Saved);
        assert_eq!(reference.skill, Some(skill));
        assert_eq!(reference.snapshot, Some("b".repeat(64)));
        assert!(reference.updated);
        let encoded = serde_json::to_value(&reference).unwrap();
        assert!(encoded.get("summary_steps").is_none(), "empty is omitted");
        assert!(encoded.get("reasons").is_none(), "empty is omitted");
        assert_eq!(
            SkillSaveCardReference::from_json_value(&encoded).unwrap(),
            reference
        );

        // Undone names the Skill it undid and carries no snapshot.
        let undone = serde_json::json!({
            "state": "undone",
            "draft": "a".repeat(64),
            "name": "sort-raw-photos",
            "title": "整理桌面 RAW 照片",
            "description": "Sort the desktop's RAW photos into dated folders.",
            "scope": "bot",
            "skill": skill,
            "updated": true,
        });
        let reference = SkillSaveCardReference::from_json_value(&undone).unwrap();
        assert_eq!(reference.state, SkillSaveCardState::Undone);
        assert_eq!(reference.skill, Some(skill));
        assert_eq!(reference.snapshot, None);

        // Dismissed and Replaced are closed drafts: no Skill, snapshot, update.
        for state in ["dismissed", "replaced"] {
            let mut closed = pending.clone();
            closed["state"] = serde_json::json!(state);
            let reference = SkillSaveCardReference::from_json_value(&closed).unwrap();
            assert_eq!(reference.skill, None);
            assert_eq!(reference.snapshot, None);
            assert!(!reference.updated);
            assert!(make_card(SKILL_SAVE_CARD_KIND, closed).validate().is_ok());
        }

        // The Card is accepted through a recorded Message too.
        let value = serde_json::json!({
            "message": Id::new(),
            "chat": Id::new(),
            "text": "",
            "card": {"kind": SKILL_SAVE_CARD_KIND, "input": pending},
        });
        let EventData::MessageAdded(data) = EventKind::MessageAdded.decode(&value).unwrap() else {
            panic!("expected a Message");
        };
        assert!(data.card.expect("the Card").validate().is_ok());
    }

    #[test]
    fn a_skill_save_card_refuses_unknown_null_and_wrong_state_inputs() {
        for (key, value) in [
            ("token", serde_json::json!("never")),
            (
                "body",
                serde_json::json!("scripts are not part of the Card"),
            ),
            (
                "script_names",
                serde_json::json!([{"name": "a.py", "content": "x"}]),
            ),
        ] {
            let mut input = skill_save_input();
            input[key] = value;
            assert!(
                SkillSaveCardReference::from_json_value(&input).is_err(),
                "{key} is not a Skill save Card field"
            );
            assert!(make_card(SKILL_SAVE_CARD_KIND, input).validate().is_err());
        }
        // Explicit nulls are refused for optional and required fields alike.
        for field in [
            "state",
            "draft",
            "name",
            "title",
            "description",
            "summary_steps",
            "scope",
            "script_names",
            "reasons",
            "skill",
            "updated",
            "snapshot",
        ] {
            let mut input = skill_save_input();
            input[field] = Value::Null;
            assert!(card_refuses(&input), "{field}=null must be refused");
        }
        // Only input is allowed on the Card.
        for mutate in [
            |card: &mut CardData| card.file = Some(Id::new()),
            |card: &mut CardData| card.result = Some(serde_json::json!({})),
            |card: &mut CardData| card.csp = Some("default-src 'none'".to_owned()),
            |card: &mut CardData| card.question = Some(Id::new()),
            |card: &mut CardData| card.server = Some(Id::new()),
            |card: &mut CardData| card.permissions = Some(vec!["clipboard_write".to_owned()]),
        ] {
            let mut card = make_card(SKILL_SAVE_CARD_KIND, skill_save_input());
            mutate(&mut card);
            assert!(card.validate().is_err());
        }
        let mut missing_input = make_card(SKILL_SAVE_CARD_KIND, skill_save_input());
        missing_input.input = None;
        assert!(missing_input.validate().is_err());

        // Digests are 64 lowercase hex characters.
        for bad in [
            "A".repeat(64),
            "a".repeat(63),
            "g".repeat(64),
            String::new(),
        ] {
            let mut input = skill_save_input();
            input["draft"] = serde_json::json!(bad);
            assert!(card_refuses(&input), "draft {bad:?} is refused");
            let input = serde_json::json!({
                "state": "saved",
                "draft": "a".repeat(64),
                "name": "sort-raw-photos",
                "title": "Title",
                "description": "Description.",
                "scope": "bot",
                "skill": Id::new(),
                "snapshot": bad,
            });
            assert!(card_refuses(&input), "snapshot is refused");
        }
        // The names follow the Skill rules.
        for bad in [
            "".to_owned(),
            "-sort".to_owned(),
            "sort-".to_owned(),
            "sort--photos".to_owned(),
            "Sort".to_owned(),
            "sort_photos".to_owned(),
            "a".repeat(65),
        ] {
            let mut input = skill_save_input();
            input["name"] = serde_json::json!(bad);
            assert!(card_refuses(&input), "name {bad:?} is refused");
        }
        // Title bounds, blank values, and control characters.
        for bad in [
            serde_json::json!(" ".repeat(2)),
            serde_json::json!("a".repeat(MAX_SKILL_SAVE_TITLE_CHARS + 1)),
            serde_json::json!("two\nlines"),
        ] {
            let mut input = skill_save_input();
            input["title"] = bad.clone();
            assert!(card_refuses(&input), "title {bad:?} is refused");
        }
        // Description bounds, blank values, and control characters.
        for bad in [
            serde_json::json!(" ".repeat(2)),
            serde_json::json!("a".repeat(MAX_SKILL_SAVE_DESCRIPTION_CHARS + 1)),
            serde_json::json!("two\nlines"),
        ] {
            let mut input = skill_save_input();
            input["description"] = bad.clone();
            assert!(card_refuses(&input), "description {bad:?} is refused");
        }
        for bad in [
            serde_json::json!([]),
            serde_json::json!(["a", "b", "c", "d", "e", "f"]),
            serde_json::json!(["a", "b", " "]),
            serde_json::json!([
                "a",
                "b",
                "c",
                "d",
                "e",
                "x".repeat(MAX_SKILL_SAVE_STEP_CHARS + 1)
            ]),
            serde_json::json!(["a", "b", "two\nlines"]),
        ] {
            let mut input = skill_save_input();
            input["summary_steps"] = bad.clone();
            // An empty summary is allowed; the other shapes are not.
            if bad.as_array().is_some_and(Vec::is_empty) {
                assert!(SkillSaveCardReference::from_json_value(&input).is_ok());
            } else {
                assert!(card_refuses(&input), "steps {bad:?} are refused");
            }
        }
        // Script names are bounded, valid single file names, and unique.
        for bad in [
            serde_json::json!(["../escape.py"]),
            serde_json::json!(["dir/script.py"]),
            serde_json::json!(["a.py", "a.py"]),
            serde_json::json!(
                (0..17)
                    .map(|index| format!("s{index}.py"))
                    .collect::<Vec<_>>()
            ),
        ] {
            let mut input = skill_save_input();
            input["script_names"] = bad.clone();
            assert!(card_refuses(&input), "scripts {bad:?} are refused");
        }
        // Due to reasons and the state rules.
        let mut input = skill_save_input();
        input["reasons"] = serde_json::json!(["scripts", "scripts"]);
        assert!(card_refuses(&input));
        let mut input = skill_save_input();
        input["scope"] = serde_json::json!("personal");
        assert!(card_refuses(&input));
        let mut pending_skill = skill_save_input();
        pending_skill["skill"] = serde_json::json!(Id::new());
        assert!(card_refuses(&pending_skill));
        let mut pending_snapshot = skill_save_input();
        pending_snapshot["snapshot"] = serde_json::json!("b".repeat(64));
        assert!(card_refuses(&pending_snapshot));
        let mut pending_reasons = skill_save_input();
        pending_reasons["reasons"] = serde_json::json!([]);
        assert!(card_refuses(&pending_reasons));
        let mut pending_scripts = skill_save_input();
        pending_scripts["reasons"] = serde_json::json!(["external_content"]);
        assert!(card_refuses(&pending_scripts));
        let mut pending_space = skill_save_input();
        pending_space["scope"] = serde_json::json!("space");
        assert!(card_refuses(&pending_space));
        let saved = serde_json::json!({
            "state": "saved",
            "draft": "a".repeat(64),
            "name": "sort-raw-photos",
            "title": "Title",
            "description": "Description.",
            "scope": "bot",
            "skill": Id::new(),
            "snapshot": "b".repeat(64),
        });
        let mut saved_no_skill = saved.clone();
        saved_no_skill.as_object_mut().unwrap().remove("skill");
        assert!(card_refuses(&saved_no_skill));
        let mut saved_no_snapshot = saved.clone();
        saved_no_snapshot
            .as_object_mut()
            .unwrap()
            .remove("snapshot");
        assert!(card_refuses(&saved_no_snapshot));
        let mut undone = saved.clone();
        undone["state"] = serde_json::json!("undone");
        undone.as_object_mut().unwrap().remove("snapshot");
        assert!(component_accepts(&undone));
        let mut undone_snapshot = undone.clone();
        undone_snapshot["snapshot"] = serde_json::json!("b".repeat(64));
        assert!(card_refuses(&undone_snapshot));
        let mut undone_no_skill = undone.clone();
        undone_no_skill.as_object_mut().unwrap().remove("skill");
        assert!(card_refuses(&undone_no_skill));
        for state in ["dismissed", "replaced"] {
            let mut closed = skill_save_input();
            closed["state"] = serde_json::json!(state);
            closed["skill"] = serde_json::json!(Id::new());
            assert!(card_refuses(&closed));
            let mut closed = skill_save_input();
            closed["state"] = serde_json::json!(state);
            closed["snapshot"] = serde_json::json!("b".repeat(64));
            assert!(card_refuses(&closed));
            let mut closed = skill_save_input();
            closed["state"] = serde_json::json!(state);
            closed["updated"] = serde_json::json!(true);
            assert!(card_refuses(&closed));
        }
    }

    #[test]
    fn a_skill_save_card_accepts_its_exact_bounds() {
        let mut input = skill_save_input();
        input["title"] = serde_json::json!("t".repeat(MAX_SKILL_SAVE_TITLE_CHARS));
        input["description"] = serde_json::json!("d".repeat(MAX_SKILL_SAVE_DESCRIPTION_CHARS));
        input["summary_steps"] = serde_json::json!(
            (0..MAX_SKILL_SAVE_SUMMARY_STEPS)
                .map(|_| "s".repeat(MAX_SKILL_SAVE_STEP_CHARS))
                .collect::<Vec<_>>()
        );
        input["script_names"] = serde_json::json!(
            (0..MAX_SKILL_SAVE_SCRIPT_NAMES)
                .map(|index| format!("s{index}.py"))
                .collect::<Vec<_>>()
        );
        input["name"] = serde_json::json!("a".repeat(64));
        assert!(
            SkillSaveCardReference::from_json_value(&input).is_ok(),
            "{input}"
        );
        assert!(make_card(SKILL_SAVE_CARD_KIND, input).validate().is_ok());
    }

    fn card_refuses(input: &Value) -> bool {
        SkillSaveCardReference::from_json_value(input).is_err()
            && make_card(SKILL_SAVE_CARD_KIND, input.clone())
                .validate()
                .is_err()
    }

    fn component_accepts(input: &Value) -> bool {
        SkillSaveCardReference::from_json_value(input).is_ok()
            && make_card(SKILL_SAVE_CARD_KIND, input.clone())
                .validate()
                .is_ok()
    }

    #[test]
    fn task_status_cards_are_bare_cards_and_refuse_every_other_field() {
        let task = Id::new();
        let group = Id::new();
        let thread = Id::new();
        let task_ref = serde_json::json!({
            "task": task,
            "group": group,
            "thread": thread,
            "title": "Ship login",
            "state": "in_progress",
        });
        let task_list = serde_json::json!({
            "title": "Release train",
            "items": [
                {"kind": "task", "task": task, "group": group, "thread": thread,
                 "title": "Ship login", "state": "in_progress"},
                {"kind": "thread", "group": group, "thread": Id::new(),
                 "title": "Check docs"},
            ],
        });
        let task_detail = serde_json::json!({
            "task": task,
            "group": group,
            "thread": thread,
            "state": "completed",
            "completed": [{"text": "One"}, {"text": "Two"}],
        });
        for (kind, input) in [
            (TASK_CARD_KIND, task_ref),
            (TASK_LIST_CARD_KIND, task_list),
            (TASK_DETAIL_CARD_KIND, task_detail),
        ] {
            assert!(make_card(kind, input.clone()).validate().is_ok(), "{kind}");
            for field in ["file", "result", "csp", "question", "server", "permissions"] {
                let mut tampered = make_card(kind, input.clone());
                match field {
                    "file" => tampered.file = Some(Id::new()),
                    "result" => tampered.result = Some(serde_json::json!({})),
                    "csp" => tampered.csp = Some("default-src 'none'".to_owned()),
                    "question" => tampered.question = Some(Id::new()),
                    "server" => tampered.server = Some(Id::new()),
                    "permissions" => {
                        tampered.permissions = Some(vec!["clipboard-write".to_owned()])
                    }
                    _ => unreachable!(),
                }
                assert!(tampered.validate().is_err(), "{kind} must refuse {field}");
            }
            let mut missing = make_card(kind, input);
            missing.input = None;
            assert!(missing.validate().is_err(), "{kind} must carry its input");
        }
    }
}
