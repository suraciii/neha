use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use ts_rs::TS;
use zeroize::Zeroize;

use crate::id::Id;
use crate::record::SkillLibrary;
use crate::vault::{VaultBots, VaultKind, VaultSchema, VaultTemplate};

/// A Vault value a command carries.
///
/// The bytes are the User's secret, and a command is formatted for logs, panic
/// messages, and error traces, so [`Debug`] never prints them. The wire shape
/// stays the plain string: a Space reads the bytes through [`as_str`] and
/// consumes them through [`into_inner`]. The wrapper also clears its string
/// when dropped.
///
/// [`Debug`]: std::fmt::Debug
/// [`as_str`]: VaultSecret::as_str
/// [`into_inner`]: VaultSecret::into_inner
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct VaultSecret(String);

impl VaultSecret {
    /// Returns the value's bytes.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Returns the value, consuming the wrapper.
    #[must_use]
    pub fn into_inner(mut self) -> String {
        std::mem::take(&mut self.0)
    }
}

impl Drop for VaultSecret {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

impl From<String> for VaultSecret {
    fn from(value: String) -> Self {
        Self(value)
    }
}

impl std::fmt::Debug for VaultSecret {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("VaultSecret(..)")
    }
}

/// The parameters of `vault_set`.
///
/// The value is sealed in the Space's store and never recorded; the metadata is
/// what the record keeps and what the client presents.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(deny_unknown_fields)]
pub struct VaultSet {
    /// The kind of entry to save; only `secret` has an exit in this build.
    pub kind: VaultKind,
    /// The name a tool names.
    pub name: String,
    /// The text the User reads for it.
    pub label: String,
    /// When a Bot should use it; optional and defaults to empty.
    #[serde(default)]
    pub hint: String,
    /// The single value, which the Space seals and never records; absent for a
    /// schema-shaped entry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(type = "string | null")]
    pub value: Option<VaultSecret>,
    /// The built-in shape the entry takes; absent for a single value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub template: Option<VaultTemplate>,
    /// The fields a custom entry declares; absent for a built-in template.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schema: Option<Box<VaultSchema>>,
    /// The non-secret values, keyed by schema field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(type = "Record<string, unknown> | null")]
    pub values: Option<BTreeMap<String, serde_json::Value>>,
    /// The secret values, keyed by schema field; the Space seals them and never
    /// records them. An empty value clears an optional field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(type = "Record<string, string> | null")]
    pub secrets: Option<BTreeMap<String, VaultSecret>>,
    /// The Bots that may use it; absent shares it with every Bot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bots: Option<VaultBots>,
}

/// The parameters of `vault_submit_scoped`.
///
/// It is the newer answer shape: a schema-shaped field set, an existing entry,
/// or a one-off save. The older `vault_submit` keeps its single value so a
/// client and a Space on adjacent versions still speak a shape both know.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(deny_unknown_fields)]
pub struct VaultSubmission {
    /// The request.
    pub request: Id,
    /// The single value, when the request names only one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(type = "string | null")]
    pub value: Option<VaultSecret>,
    /// The secret fields, keyed by schema field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(type = "Record<string, string> | null")]
    pub secrets: Option<BTreeMap<String, VaultSecret>>,
    /// The non-secret values, keyed by schema field. A field the card leaves at
    /// its default may be absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(type = "Record<string, unknown> | null")]
    pub values: Option<BTreeMap<String, serde_json::Value>>,
    /// An entry the User already holds, instead of a new value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grant: Option<VaultGrant>,
    /// Whether a newly saved entry lives only for the request's run.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub ephemeral: bool,
}

/// The parameters of `vault_update`.
///
/// Only the named fields change; an absent field keeps the recorded value. The
/// Space refuses a request that names none of them, so the command either makes
/// a change or fails. The entry's kind and name never change.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(deny_unknown_fields)]
pub struct VaultUpdate {
    /// The entry to change.
    pub entry: Id,
    /// The new label; absent keeps the recorded one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// The new hint; absent keeps the recorded one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
    /// The Bots that may use it; absent keeps the recorded list.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bots: Option<VaultBots>,
    /// The non-secret values to change, keyed by schema field; absent keeps
    /// them, and a null value clears an optional one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(type = "Record<string, unknown> | null")]
    pub values: Option<BTreeMap<String, serde_json::Value>>,
    /// The Bots the caller last read; a write based on another list is
    /// refused.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_bots: Option<VaultBots>,
}

/// The entry a credential request is answered with when the User already holds
/// one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(deny_unknown_fields)]
pub struct VaultGrant {
    /// The entry to grant.
    pub entry: Id,
    /// Whether the grant outlives the Run that asked.
    #[serde(default)]
    pub persistent: bool,
}

/// The parameters of `mcp_add`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(deny_unknown_fields)]
pub struct McpAdd {
    /// The name the tool names and a User's commands use.
    pub name: String,
    /// The address the server speaks Streamable HTTP at.
    ///
    /// An empty address is refused: Space reaches every MCP server over
    /// Streamable HTTP and no longer launches a `stdio` server.
    #[serde(default)]
    pub url: String,
    /// Where the server belongs: the Space, or the User who adds it.
    pub scope: crate::record::McpScope,
    /// The credential, which the Space stores encrypted. Absent connects the
    /// server without one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credential: Option<String>,
    /// Probe the server without registering it or storing a credential.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub probe_only: bool,
}

/// Where one MCP server's OAuth client configuration came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(rename_all = "snake_case")]
pub enum McpOAuthClientSource {
    /// The Space Admin configured it.
    Space,
    /// A member configured it for their own sign-in on a Space server.
    User,
    /// The Deployment Operator configured it in `config.toml`.
    Deployment,
}

/// The public half of one MCP server's OAuth client.
///
/// The secret is never part of it: every member may read the identifier, the
/// scope, and whether a secret exists. The same type travels in the projection,
/// a command answer, and a `mcp_list` row so one value cannot disagree with
/// itself across those surfaces.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct McpOAuthClientView {
    /// The client identifier the authorization server issued.
    pub client_id: String,
    /// Whether the Vault holds this client's secret.
    pub has_secret: bool,
    /// How the client authenticates at the token endpoint.
    pub auth_method: crate::record::OAuthTokenAuthMethod,
    /// Whether the client sends the RFC 8707 `resource`.
    ///
    /// Absent in an answer from a reader that predates the switch, which kept
    /// the standard exchange.
    #[serde(default = "default_send_resource")]
    pub send_resource: bool,
    /// The scope the client asks for; absent asks for what discovery names.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub scopes: Option<String>,
    /// Where the configuration came from.
    pub source: McpOAuthClientSource,
    /// One identifier for the configuration write that set it.
    ///
    /// A browser sign-in that started under an earlier write compares this
    /// value before it commits a credential.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub generation: Option<Id>,
}

/// The default of [`McpOAuthClientView::send_resource`]: the RFC 8707
/// parameter travels unless a configuration turns it off.
const fn default_send_resource() -> bool {
    true
}

/// The parameters of `mcp_app_call`.
///
/// The Message names the Card that recorded the server and the tool; the
/// command surface never trusts a server the client names directly.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(deny_unknown_fields)]
pub struct McpAppCall {
    /// The Message whose `app` Card names the server and the tool.
    pub message: Id,
    /// The tool's original name, as the server declared it.
    pub tool: String,
    /// The tool's arguments.
    #[ts(type = "unknown")]
    pub arguments: serde_json::Value,
    /// Whether the reader confirmed a tool the server marks destructive.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub confirmed: bool,
}

/// The parameters of `mcp_app_resource`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(deny_unknown_fields)]
pub struct McpAppResource {
    /// The Message whose `app` Card names the server.
    pub message: Id,
    /// The `ui://` resource the app reads.
    pub uri: String,
}

/// The parameters of `mcp_sign_in_start`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(deny_unknown_fields)]
pub struct McpSignInStart {
    /// An existing server to attach a credential to; `None` registers
    /// `name`/`url` after the sign-in finishes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server: Option<Id>,
    /// The name a new server takes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// The address a new server speaks Streamable HTTP at.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// Where the server belongs when it is new.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<crate::record::McpScope>,
    /// The loopback redirect base a command line owns, when the flow should
    /// finish there rather than in the Space's browser callback.
    ///
    /// The Space appends the discovered issuer's key and `/callback` to this
    /// base, so the command line's receiver must accept any callback path. The
    /// base is plain HTTP on a loopback address with an explicit port, such as
    /// `http://127.0.0.1:4711`; any path the caller writes is ignored.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub redirect_uri: Option<String>,
}

/// The parameters of `mcp_disconnect`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(deny_unknown_fields)]
pub struct McpDisconnect {
    /// The server to disconnect.
    pub server: Id,
    /// Clear the retired Space-shared credential slot instead of the caller's
    /// personal credential. Only an Admin may clear a Space server's legacy
    /// shared credential.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub clear_legacy_space: bool,
}

/// The parameters of `skill_add`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(deny_unknown_fields)]
pub struct SkillAdd {
    /// The library that holds the skill.
    pub library: SkillLibrary,
    /// The Bot whose library holds it, when it is a Bot's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot: Option<Id>,
    /// The text of its `SKILL.md`, frontmatter included.
    pub document: String,
    /// The scripts it carries, each under its file name.
    #[serde(default)]
    pub scripts: Vec<SkillAddScript>,
}

/// A script a `skill_add` command carries.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(deny_unknown_fields)]
pub struct SkillAddScript {
    /// The script's file name within the skill, one path component.
    pub name: String,
    /// The script's bytes.
    pub content: String,
}

/// The parameters of `skill_update`.
///
/// The skill keeps its identity, name, library, Bot, package, references, and
/// assets. An absent script list keeps the recorded scripts; an empty list
/// removes them; a non-empty list replaces them.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(deny_unknown_fields)]
pub struct SkillUpdate {
    /// The custom skill to change.
    pub skill: Id,
    /// The description that replaces the recorded one.
    pub description: String,
    /// The body that replaces the recorded one, without frontmatter.
    pub body: String,
    /// The replacement scripts; absent keeps the recorded list.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scripts: Option<Vec<SkillAddScript>>,
}

/// The parameters of `skill_draft_confirm`.
///
/// Confirms one pending `skill_save` draft, optionally replacing the title or
/// description the Card showed. The Space re-validates and re-scans the final
/// fields before it writes the Skill.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(deny_unknown_fields)]
pub struct SkillDraftConfirm {
    /// The draft digest the pending Card names.
    pub draft: String,
    /// The title to save instead of the draft's; absent keeps the draft's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// The description to save instead of the draft's; absent keeps the
    /// draft's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// The parameters of `skill_draft_dismiss`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(deny_unknown_fields)]
pub struct SkillDraftDismiss {
    /// The draft digest the pending Card names.
    pub draft: String,
}

/// The parameters of `skill_draft_show`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(deny_unknown_fields)]
pub struct SkillDraftShow {
    /// The draft digest the pending Card names.
    pub draft: String,
}

/// The parameters of `skill_save_undo`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(deny_unknown_fields)]
pub struct SkillSaveUndo {
    /// The undo snapshot digest the saved Card names.
    pub snapshot: String,
}
