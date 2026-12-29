use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::id::Id;
use crate::record::BotAccess;

use super::ThinkingLevel;

/// The parameters of `automation_create`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(deny_unknown_fields)]
pub struct AutomationCreate {
    /// The Bot that performs the Automation.
    pub bot: Id,
    /// The Chat or Group its results return to; absent uses or opens the
    /// caller's direct Chat with the Bot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub conversation: Option<Id>,
    /// Its short display name.
    pub name: String,
    /// Its schedule or Watcher.
    pub trigger: crate::record::AutomationTrigger,
    /// The instruction a normal run receives.
    pub prompt: String,
    /// The IANA time zone for schedule evaluation; absent defaults to `UTC`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub time_zone: Option<String>,
}

/// The parameters of `automation_webhook_secret_generate`.
///
/// The response carries the plaintext secret exactly once; no Record event,
/// command result snapshot, or Bot context ever stores it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(deny_unknown_fields)]
pub struct AutomationWebhookSecretGenerate {
    /// The Webhook Automation whose access secret to issue.
    pub work: Id,
    /// Whether to replace an existing secret. An initial issue omits this.
    #[serde(default)]
    pub rotate: bool,
}

/// The parameters of `automation_webhook_test`.
///
/// The caller supplies the external payload to replay through the same
/// admission, untrusted-source, and rate-limit path as a real delivery.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(deny_unknown_fields)]
pub struct AutomationWebhookTest {
    /// The Webhook Automation to test.
    pub work: Id,
    /// The sample payload text, at most 64 KiB.
    pub payload: String,
    /// `application/json` or `text/plain`; absent means `text/plain`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub content_type: Option<String>,
}

/// The parameters of `automation_fire`.
///
/// It starts a Webhook Automation from an authenticated local Session, so a
/// pure Local Space has a first-class trigger without an external URL.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(deny_unknown_fields)]
pub struct AutomationFire {
    /// The Webhook Automation to fire.
    pub work: Id,
    /// The payload text, at most 64 KiB; absent sends a pure signal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub payload: Option<String>,
    /// `application/json` or `text/plain`; absent means `text/plain`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub content_type: Option<String>,
    /// A caller-chosen deduplication key of at most 128 printable ASCII
    /// characters; a repeat within 24 hours returns the first firing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub idempotency_key: Option<String>,
}

/// The parameters of `bot_create`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct BotCreate {
    /// The Bot's name.
    pub name: String,
    /// Where the Bot works.
    ///
    /// An absent value means the owner's Space Computer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub computer: Option<BotComputer>,
    /// The Bot's thinking level; absent uses the Space's default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking: Option<ThinkingLevel>,
    /// The Bot's Model; absent uses the Space's default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<Id>,
    /// The picture the User chose, if any.
    ///
    /// An absent picture gets a persisted default from the Space (currently
    /// the gummy d20 engine). A picture set here is validated and kept with the
    /// Bot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub picture: Option<BotPicture>,
    /// The lasting instructions its owner gives it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instructions: Option<String>,
    /// A one-line description of what it does.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// A Bot's picture: selects one built-in avatar engine and its parameters.
///
/// Each variant names one avatar series on the wire under `"engine"`. Adding a
/// new built-in engine is a new variant here, which keeps server validation,
/// generated wire types, and the client engine registry exhaustively aligned.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(tag = "engine", rename_all = "snake_case")]
pub enum BotPicture {
    /// Neha's official vermilion brand die: the default identity for a new Primary Bot.
    Vermilion,
    /// Neha's gummy d20 engine: one of six translucent gummy materials.
    Gummy {
        /// Which gummy material.
        material: GummyMaterial,
    },
    /// The Grok Bot silhouette engine: a body shape, a gaze direction, and a coat colour.
    Grokbot {
        /// One of the eight flat silhouettes.
        shape: GrokbotShape,
        /// Which way the Bot looks.
        gaze: GrokbotGaze,
        /// The coat colour.
        colour: BotPictureColour,
    },
    /// Neha Cats Series A: one of eight silhouette cats paired with a coat colour.
    CatEars {
        /// Which silhouette cat (A1 through A8).
        cat: CatEarsId,
        /// The coat colour.
        colour: BotPictureColour,
    },
    /// Neha Cats Series B: one of eight bespoke multi-colour illustrated cats.
    CatCoats {
        /// Which illustrated cat (B1 through B8).
        cat: CatCoatsId,
    },
    /// Neha Pixel Guild: one of sixteen 32×32 pixel companions in outfit variant A or B.
    PixelGuild {
        /// Which of the sixteen Guild companions (C1 through C16).
        companion: PixelGuildCompanion,
        /// Which of the two outfits (`a` or `b`).
        variant: PixelGuildVariant,
    },
}

impl BotPicture {
    /// Checks engine-specific invariants that the wire types alone cannot
    /// express.
    pub fn validate(&self) -> Result<(), &'static str> {
        match *self {
            Self::Vermilion
            | Self::Gummy { .. }
            | Self::Grokbot { .. }
            | Self::CatEars { .. }
            | Self::CatCoats { .. }
            | Self::PixelGuild { .. } => Ok(()),
        }
    }

    /// Decodes a persisted Bot picture value from historical events, snapshots,
    /// or SQL projection columns.
    ///
    /// Historical `"engine": "dice"` records are deterministically migrated to
    /// [`BotPicture::Gummy`] based on their legacy `"colour"` (ignoring
    /// `"value"`), so replay and SQL hydration always agree and never turn a
    /// `BotUpdated { picture: Dice }` into a no-op `None`. Wire command inputs
    /// (`BotCreate` / `BotUpdate`) do not use this decoder and continue to
    /// reject `"dice"` strictly.
    pub fn from_persisted_value(value: serde_json::Value) -> Result<Self, String> {
        if let Some(object) = value.as_object()
            && object.get("engine").and_then(serde_json::Value::as_str) == Some("dice")
        {
            let material = match object.get("colour").and_then(serde_json::Value::as_str) {
                Some("red" | "magenta") => GummyMaterial::Raspberry,
                Some("cyan" | "blue") => GummyMaterial::SeaSalt,
                Some("violet" | "black" | "gray") => GummyMaterial::Galaxy,
                Some("green") => GummyMaterial::Lime,
                Some("yellow" | "brown") => GummyMaterial::Amber,
                Some("orange") => GummyMaterial::Peach,
                _ => GummyMaterial::Raspberry,
            };
            return Ok(Self::Gummy { material });
        }
        let picture: Self = serde_json::from_value(value).map_err(|error| error.to_string())?;
        picture.validate().map_err(str::to_owned)?;
        Ok(picture)
    }

    /// Decodes a persisted Bot picture JSON string using
    /// [`Self::from_persisted_value`].
    pub fn from_persisted_json(text: &str) -> Result<Self, String> {
        let value: serde_json::Value =
            serde_json::from_str(text).map_err(|error| error.to_string())?;
        Self::from_persisted_value(value)
    }

    /// Serde `deserialize_with` adapter for persisted `Option<BotPicture>`
    /// fields in Record events and projected views.
    pub fn deserialize_persisted_option<'de, D>(deserializer: D) -> Result<Option<Self>, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let value = Option::<serde_json::Value>::deserialize(deserializer)?;
        value
            .map(Self::from_persisted_value)
            .transpose()
            .map_err(serde::de::Error::custom)
    }
}

/// The six translucent materials of Neha's gummy d20 engine (`gummy`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(rename_all = "snake_case")]
pub enum GummyMaterial {
    Raspberry,
    SeaSalt,
    Galaxy,
    Lime,
    Amber,
    Peach,
}

impl GummyMaterial {
    /// All six materials in catalogue order.
    pub const ALL: [Self; 6] = [
        Self::Raspberry,
        Self::SeaSalt,
        Self::Galaxy,
        Self::Lime,
        Self::Amber,
        Self::Peach,
    ];
}

/// The sixteen companions of the Neha Pixel Guild engine (`pixel_guild`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(rename_all = "lowercase")]
pub enum PixelGuildCompanion {
    Die,
    Cat,
    Kingfisher,
    Mage,
    Botanist,
    Tinker,
    Ghost,
    Rabbit,
    Crafter,
    Bear,
    Owl,
    Dragon,
    Penguin,
    Jelly,
    Fox,
    Shroom,
}

impl PixelGuildCompanion {
    /// All sixteen companions in catalogue order (C1 through C16).
    pub const ALL: [Self; 16] = [
        Self::Die,
        Self::Cat,
        Self::Kingfisher,
        Self::Mage,
        Self::Botanist,
        Self::Tinker,
        Self::Ghost,
        Self::Rabbit,
        Self::Crafter,
        Self::Bear,
        Self::Owl,
        Self::Dragon,
        Self::Penguin,
        Self::Jelly,
        Self::Fox,
        Self::Shroom,
    ];
}

/// The two outfit variants of each Pixel Guild companion.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(rename_all = "lowercase")]
pub enum PixelGuildVariant {
    A,
    B,
}

impl PixelGuildVariant {
    /// Both variants in catalogue order.
    pub const ALL: [Self; 2] = [Self::A, Self::B];
}

/// The eight silhouette cats of Neha Cats Series A (`cat_ears`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(rename_all = "lowercase")]
pub enum CatEarsId {
    Listen,
    Side,
    Grin,
    Wink,
    Perch,
    Hello,
    Nap,
    Wonder,
}

impl CatEarsId {
    /// All eight Series A cats in catalogue order (A1 through A8).
    pub const ALL: [Self; 8] = [
        Self::Listen,
        Self::Side,
        Self::Grin,
        Self::Wink,
        Self::Perch,
        Self::Hello,
        Self::Nap,
        Self::Wonder,
    ];
}

/// The eight illustrated cats of Neha Cats Series B (`cat_coats`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(rename_all = "lowercase")]
pub enum CatCoatsId {
    Calico,
    Tuxedo,
    Marmalade,
    Siamese,
    Silver,
    Peach,
    Butter,
    Snow,
}

impl CatCoatsId {
    /// All eight Series B cats in catalogue order (B1 through B8).
    pub const ALL: [Self; 8] = [
        Self::Calico,
        Self::Tuxedo,
        Self::Marmalade,
        Self::Siamese,
        Self::Silver,
        Self::Peach,
        Self::Butter,
        Self::Snow,
    ];
}

/// The eight silhouettes of the Grok Bot avatar engine.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(rename_all = "lowercase")]
pub enum GrokbotShape {
    Blob,
    Pebble,
    Squircle,
    Tablet,
    Wedge,
    Hex,
    Cloud,
    Teardrop,
}

impl GrokbotShape {
    /// All eight silhouettes in catalogue order.
    pub const ALL: [Self; 8] = [
        Self::Blob,
        Self::Pebble,
        Self::Squircle,
        Self::Tablet,
        Self::Wedge,
        Self::Hex,
        Self::Cloud,
        Self::Teardrop,
    ];
}

/// The gaze direction of the Grok Bot avatar engine.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(rename_all = "lowercase")]
pub enum GrokbotGaze {
    Up,
    Left,
}

impl GrokbotGaze {
    /// Both gaze directions in catalogue order.
    pub const ALL: [Self; 2] = [Self::Up, Self::Left];
}

/// The colours a Bot's picture may use.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(rename_all = "lowercase")]
pub enum BotPictureColour {
    Black,
    Blue,
    Brown,
    Cyan,
    Gray,
    Green,
    Magenta,
    Orange,
    Red,
    Violet,
    Yellow,
}

impl BotPictureColour {
    /// All eleven colours in catalogue order.
    pub const ALL: [Self; 11] = [
        Self::Black,
        Self::Blue,
        Self::Brown,
        Self::Cyan,
        Self::Gray,
        Self::Green,
        Self::Magenta,
        Self::Orange,
        Self::Red,
        Self::Violet,
        Self::Yellow,
    ];
}

/// The parameters of `bot_update`.
///
/// An update changes access one way: it replaces the grant list, or adds one
/// grant, or removes one grant, and may set full access alongside. The Space
/// applies a grant change to its current projection, so two owners' commands
/// that arrive together cannot lose one another's change. An update may also
/// rename the Bot; the Space records a rename as its own event.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct BotUpdate {
    /// The Bot to change.
    pub bot: Id,
    /// The Computer whose file access this update changes.
    ///
    /// Absent names the Bot's Home Computer. The Bot's owner may name a
    /// Computer the Bot has a Computer Grant for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub computer: Option<Id>,
    /// Its new name.
    ///
    /// The Space trims it and refuses an empty name; absent leaves the name
    /// unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// The Bot's new picture; absent leaves it unchanged. Only the owner changes
    /// it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub picture: Option<BotPicture>,
    /// Whether it may write outside its Workspace fence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub full_access: Option<bool>,
    /// The version of the owner's answer that allows full access.
    ///
    /// A request that turns full access on must carry the version this build
    /// states: a client written before the answer was versioned never sends
    /// it, so it cannot widen a Bot's access by asking for it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub full_access_consent: Option<u16>,
    /// The complete list of extra folders it may write.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grants: Option<Vec<String>>,
    /// The complete list of extra folders it may read but not write.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read_grants: Option<Vec<String>>,
    /// One folder to add to the grants the Bot has.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grant_add: Option<String>,
    /// One folder to take away from the grants the Bot has.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grant_remove: Option<String>,
    /// One folder to add to the read-only grants the Bot has.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read_grant_add: Option<String>,
    /// One folder to take away from the read-only grants the Bot has.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read_grant_remove: Option<String>,
    /// The Model the Bot uses; absent leaves it unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<Id>,
    /// The Bot's thinking level; absent leaves it unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking: Option<ThinkingLevel>,
    /// Whether it goes back to the Space's default Model.
    ///
    /// The Space refuses a reset together with a Model: a request either
    /// chooses one or restores the default.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub reset_model: bool,
    /// Whether it goes back to the Space's default thinking level.
    ///
    /// The Space refuses a reset together with a level.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub reset_thinking: bool,
    /// The Group response mode; absent leaves it unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response_mode: Option<BotResponseMode>,
    /// Its new instructions; absent leaves them unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instructions: Option<String>,
    /// Whether it goes back to having no instructions.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub clear_instructions: bool,
    /// Its new one-line description; absent leaves it unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Whether it goes back to having no description.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub clear_description: bool,
}

/// How a Bot answers unaddressed Group Messages.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(rename_all = "snake_case")]
pub enum BotResponseMode {
    /// Only an explicit Bot address or Bot request starts a Run.
    #[default]
    Mentions,
    /// Every unaddressed Group Message also starts a Run.
    All,
}

/// The parameters of `bot_sharing`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct BotSharing {
    /// The Bot to share.
    pub bot: Id,
    /// Who else may use it.
    pub access: BotAccess,
}

/// The parameters of `bot_template_export`.
///
/// The caller names the Bot whose template it exports. With `raw` the Space
/// builds the template from the Bot's current curated fields; with `file` it
/// exports the stored template with that digest; with neither it exports the
/// owner's newest `bot_template` Draft Card. `raw` and `file` cannot be
/// combined.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(deny_unknown_fields)]
pub struct BotTemplateExport {
    /// The Bot whose template is exported.
    pub bot: Id,
    /// Builds the template from the Bot's current curated fields.
    #[serde(default)]
    pub raw: bool,
    /// The digest of a stored template to export instead of the source draft.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
}

/// The parameters of `bot_template_preview`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(deny_unknown_fields)]
pub struct BotTemplatePreview {
    /// The digest of the stored `.neha-bot` template to preview.
    ///
    /// Exactly one of `file` or `url` must name a non-empty value; the
    /// command refuses both absent, both set, or an empty value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    /// The public template link to fetch before previewing.
    ///
    /// Exactly one of `file` or `url` must name a non-empty value; the
    /// command refuses both absent, both set, or an empty value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

/// The parameters of `bot_template_import`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(deny_unknown_fields)]
pub struct BotTemplateImport {
    /// The digest of the stored `.neha-bot` template to import.
    ///
    /// Exactly one of `file` or `url` must name a non-empty value; the
    /// command refuses both absent, both set, or an empty value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    /// The public template link to fetch before importing.
    ///
    /// Exactly one of `file` or `url` must name a non-empty value; the
    /// command refuses both absent, both set, or an empty value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// The name for the new Bot; absent uses the template's own name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// The Computer the new Bot works on; absent offers the default Computer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub computer: Option<Id>,
    /// The recommended plugin identifiers to enable for the new Bot.
    ///
    /// Absent enables every recommended plugin the Space already has
    /// installed. An explicit empty list enables none, so a person who
    /// unchecks every plugin keeps the Space from enabling any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugins: Option<Vec<String>>,
}

/// The parameters of `bot_template_publish`.
///
/// The caller names one owned Bot and the stored canonical template to serve
/// as its public snapshot. The link's URL is read back through
/// `bot_template_status`; the published command result never carries it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(deny_unknown_fields)]
pub struct BotTemplatePublish {
    /// The Bot whose public template link is published.
    pub bot: Id,
    /// The lowercase hex SHA-256 digest of the stored canonical template.
    pub file: String,
}

/// The parameters of `bot_template_status`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(deny_unknown_fields)]
pub struct BotTemplateStatus {
    /// The Bot whose public template link is read.
    pub bot: Id,
}

/// The parameters of `bot_template_revoke`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(deny_unknown_fields)]
pub struct BotTemplateRevoke {
    /// The Bot whose public template link is revoked.
    pub bot: Id,
}

/// The parameters of `bot_temp_chat_create`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(deny_unknown_fields)]
pub struct BotTempChatCreate {
    /// The Bot whose 24-hour temporary chat link is created.
    pub bot: Id,
}

/// The parameters of `bot_temp_chat_status`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(deny_unknown_fields)]
pub struct BotTempChatStatus {
    /// The Bot whose temporary chat link state is read.
    pub bot: Id,
}

/// The parameters of `bot_temp_chat_revoke`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(deny_unknown_fields)]
pub struct BotTempChatRevoke {
    /// The Bot whose temporary chat link is revoked.
    pub bot: Id,
}

/// The Computer a `bot_create` asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BotComputer {
    /// The owner's paired Local Computer.
    Local,
    /// A new exclusive Hosted Computer.
    Hosted,
    /// One Computer the caller already owns.
    Id(Id),
}

impl Serialize for BotComputer {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Local => serializer.serialize_str("local"),
            Self::Hosted => serializer.serialize_str("hosted"),
            Self::Id(id) => id.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for BotComputer {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = String::deserialize(deserializer)?;
        match value.as_str() {
            "local" => Ok(Self::Local),
            "hosted" => Ok(Self::Hosted),
            _ => value
                .parse::<Id>()
                .map(Self::Id)
                .map_err(serde::de::Error::custom),
        }
    }
}
