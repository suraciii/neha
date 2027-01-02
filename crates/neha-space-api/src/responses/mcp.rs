use neha::id::Id;
use neha::surface::{McpOAuthClientSource, McpOAuthClientView};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// One MCP server as `mcp_list` answers it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct McpServer {
    /// The server.
    pub server: Id,
    /// Its name.
    pub name: String,
    /// How the Space reaches it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub transport: Option<neha::record::McpTransport>,
    /// Where an HTTP server answers.
    pub url: Option<String>,
    /// The executable a stdio server launches.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub command: Option<String>,
    /// A stdio server's arguments.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub args: Option<Vec<String>>,
    /// A stdio server's environment.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub env: Option<std::collections::BTreeMap<String, String>>,
    /// A stdio server's working directory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub cwd: Option<String>,
    /// Whether the working directory hangs from the package's data directory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub data_cwd: Option<bool>,
    /// The scope the server belongs to.
    pub scope: neha::record::McpScope,
    /// The User who owns it, when its scope is one User's.
    pub user: Option<Id>,
    /// The account that connected it.
    pub by: Id,
    /// That account's display name.
    pub by_name: String,
    /// The package that brought it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub plugin: Option<Id>,
    /// Whether a call by the reader would connect.
    pub connected: bool,
    /// What a call by the reader would find for a credential.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub credential: Option<McpCredentialKind>,
    /// Why a call by the reader would not connect.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub reason: Option<McpConnectionReason>,
    /// The OAuth client this server would sign in with, when one is
    /// configured for it; the secret is never part of it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub oauth_client: Option<McpOAuthClientView>,
    /// The underlying Space or Deployment client, when one is configured,
    /// regardless of the caller's personal override.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub space_oauth_client: Option<McpOAuthClientView>,
    /// Whether this server still holds a retired Space-shared credential in the
    /// Vault. Only an Admin sees it, and only when the legacy slot is present.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub legacy_space_credential: bool,
}

/// What a call by one reader would find for an MCP credential.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
#[serde(rename_all = "kebab-case")]
pub enum McpCredentialKind {
    /// Nothing is stored.
    None,
    /// Only the Space's credential.
    Space,
    /// Only the reader's own credential.
    User,
    /// Both the Space's and the reader's.
    SpaceAndUser,
}

/// Why a call by one reader would not reach an MCP server.
///
/// The Space reduces HTTP failures to these codes, but a broken stdio package
/// can carry its own explanation sentence on the wire. The typed client keeps
/// the closed set by reading an explanation as [`Self::Failed`]; browser
/// selectors must still guard against the raw sentence an older or mismatched
/// Space can send at runtime.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, TS)]
#[ts(export_to = "commands.ts")]
#[serde(rename_all = "snake_case")]
pub enum McpConnectionReason {
    /// The server needs a credential.
    AuthRequired,
    /// The server did not answer.
    Unreachable,
    /// The server, or its launch, failed.
    Failed,
}

impl<'de> Deserialize<'de> for McpConnectionReason {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        Ok(match text.as_str() {
            "auth_required" => Self::AuthRequired,
            "unreachable" => Self::Unreachable,
            _ => Self::Failed,
        })
    }
}

/// One tool an MCP server declares.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct McpTool {
    /// The tool's name.
    pub name: String,
    /// What it does.
    pub description: Option<String>,
}

/// The tools one MCP server declares.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct McpToolsResult {
    /// The server.
    pub server: Id,
    /// Whether a call by the reader would connect.
    pub connected: bool,
    /// The tools it declares.
    pub tools: Vec<McpTool>,
    /// Why a call would not connect, when it would not.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub reason: Option<String>,
    /// Whether the answer dropped tools.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub truncated: Option<bool>,
}

/// What became of one MCP browser sign-in.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct McpSignInStatusResult {
    /// The sign-in.
    pub sign_in: Id,
    /// Its state.
    pub state: McpSignInState,
    /// The server it finishes at, when it names one.
    pub server: Option<Id>,
    /// Whether a call by this account would reach the server now.
    pub connected: bool,
    /// Why it failed, when it did.
    pub reason: Option<String>,
}

/// The state of one MCP browser sign-in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
#[serde(rename_all = "snake_case")]
pub enum McpSignInState {
    /// The flow waits for the browser.
    Pending,
    /// The credential was stored.
    Finished,
    /// The flow failed or expired.
    Failed,
}

/// The sign-in a `mcp_sign_in_start` opened.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct McpSignInStartResult {
    /// The sign-in.
    pub sign_in: Id,
    /// The address the User signs in at.
    pub url: String,
}

/// The answer of one MCP Connect Tool call.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
#[serde(untagged)]
pub enum McpAppCallResult {
    /// The server answered.
    Ok {
        /// Always `ok`.
        status: McpAppOkStatus,
        /// The server's answer, after redaction.
        #[ts(type = "unknown")]
        result: serde_json::Value,
    },
    /// The tool is destructive, so the reader must confirm it first.
    ConfirmationRequired {
        /// Always `confirmation_required`.
        status: McpAppConfirmationStatus,
        /// The tool.
        tool: String,
        /// What the tool does.
        description: String,
    },
    /// The server needs a sign-in first.
    AuthRequired {
        /// Always `auth_required`.
        status: McpAppAuthStatus,
        /// The server.
        server: String,
    },
}

/// One `ui://` resource's text content.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct McpResourceContent {
    /// The resource's address.
    pub uri: String,
    /// Its media type, when the server named one.
    #[serde(rename = "mimeType", default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub mime_type: Option<String>,
    /// Its text.
    pub text: String,
}

/// The `ok` status of an MCP app answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
#[serde(rename_all = "snake_case")]
pub enum McpAppOkStatus {
    /// The call or read succeeded.
    Ok,
}

/// The status of an MCP app answer that needs confirmation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
#[serde(rename_all = "snake_case")]
pub enum McpAppConfirmationStatus {
    /// The tool must be confirmed before it runs.
    ConfirmationRequired,
}

/// The status of an MCP app answer that needs a sign-in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
#[serde(rename_all = "snake_case")]
pub enum McpAppAuthStatus {
    /// The server needs a sign-in.
    AuthRequired,
}

/// The contents one `mcp_app_resource` read returned.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct McpAppResourceContents {
    /// The contents the server returned.
    pub contents: Vec<McpResourceContent>,
}

/// The answer of one MCP App resource read.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
#[serde(untagged)]
pub enum McpAppResourceResult {
    /// The resource's text.
    Ok {
        /// Always `ok`.
        status: McpAppOkStatus,
        /// The resource contents.
        result: McpAppResourceContents,
    },
    /// The server needs a sign-in first.
    AuthRequired {
        /// Always `auth_required`.
        status: McpAppAuthStatus,
        /// The server.
        server: String,
    },
}

/// The server a `mcp_add` registered, or the probe it ran.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
#[serde(untagged)]
pub enum McpAddResult {
    /// A server was registered or connected.
    Server {
        /// The server.
        server: Id,
        /// Its name.
        name: String,
        /// Its address; null for a historical stdio server.
        #[serde(default)]
        url: Option<String>,
        /// Its scope.
        scope: neha::record::McpScope,
        /// The User whose credential it holds, when it holds one.
        user: Option<Id>,
        /// The account that connected it.
        by: Id,
        /// Whether a call by the account would connect.
        connected: bool,
        /// Why a call would not connect.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        reason: Option<String>,
        /// Whether the server advertises an OAuth sign-in, when discovery
        /// could tell; absent leaves the ordinary connect hint.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        oauth: Option<bool>,
    },
    /// A read-only probe answered whether the address connects.
    Probe {
        /// Whether the address connects.
        connected: bool,
        /// Why it does not.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        reason: Option<String>,
        /// Whether the address advertises an OAuth sign-in, when discovery
        /// could tell; absent leaves the ordinary connect hint.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        oauth: Option<bool>,
    },
}

/// The server an `mcp_connect` attached a credential to.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct McpConnectResult {
    /// The server.
    pub server: Id,
    /// Whether a call by the account would connect.
    pub connected: bool,
    /// The User whose credential it is.
    pub user: Id,
    /// The server's name, when the answer names it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub name: Option<String>,
    /// The server's address, when the answer names it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub url: Option<String>,
    /// The server's scope, when the answer names it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub scope: Option<neha::record::McpScope>,
    /// The account that connected it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub by: Option<Id>,
    /// What the attached credential is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub credential: Option<String>,
}

/// The server an `mcp_remove` removed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct McpRemoveResult {
    /// The server.
    pub server: Id,
    /// Its name.
    pub name: String,
    /// The User whose command it was.
    pub user: Id,
}

/// The server an `mcp_disconnect` disconnected.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct McpDisconnectResult {
    /// The server.
    pub server: Id,
    /// The User whose command it was.
    pub user: Id,
}

/// The server a Bot enabled or disabled.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct BotMcpResult {
    /// The Bot.
    pub bot: Id,
    /// The server.
    pub server: Id,
    /// The server's name.
    pub name: String,
}

/// The Bot identity a `bot_mcp_credential_set` or `bot_mcp_credential_clear`
/// configured or removed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct BotMcpCredentialResult {
    /// The Bot.
    pub bot: Id,
    /// The server.
    pub server: Id,
    /// The server's name.
    pub name: String,
    /// Whether the Bot now holds its own credential for the server.
    pub configured: bool,
}

/// The answer of one OAuth client change.
///
/// A set fills the public half in; a clear leaves it out and says so with
/// `cleared`. `user` names the command's owner so a retry replays only to
/// them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct McpOAuthClientResult {
    /// The server.
    pub server: Id,
    /// The configured client identifier; absent once the command cleared it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub client_id: Option<String>,
    /// Whether the Vault holds the configured client's secret.
    pub has_secret: bool,
    /// How the configured client authenticates at the token endpoint.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub auth_method: Option<neha::record::OAuthTokenAuthMethod>,
    /// Whether the configured client sends the RFC 8707 `resource`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub send_resource: Option<bool>,
    /// The scope the configured client asks for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub scopes: Option<String>,
    /// Where the configuration came from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub source: Option<McpOAuthClientSource>,
    /// Which client slot the command targeted.
    #[serde(default = "default_client_scope")]
    pub client_scope: neha::record::McpScope,
    /// Whether the command removed the configuration instead of setting one.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub cleared: bool,
    /// The User whose command it was.
    pub user: Id,
}

/// The default of [`McpOAuthClientResult::client_scope`]: an older recorded
/// answer configured the server-level client.
fn default_client_scope() -> neha::record::McpScope {
    neha::record::McpScope::Space
}

/// The OAuth client a server would sign in with, and the redirect URI an Admin
/// registers at its authorization server.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
pub struct McpOAuthInfoResult {
    /// The server.
    pub server: Id,
    /// The address the server answers at.
    pub url: String,
    /// The issuer its authorization metadata names.
    pub issuer: String,
    /// The redirect URI the authorization server must accept.
    pub redirect_uri: String,
    /// Whether the server registers clients dynamically.
    pub registration_supported: bool,
    /// Whether the authorization server accepts a Client ID Metadata Document
    /// as the client identifier.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub client_id_metadata_document_supported: bool,
    /// The scopes its authorization metadata advertises.
    pub scopes_supported: Vec<String>,
    /// The client a sign-in would use; absent when discovery must register one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub oauth_client: Option<McpOAuthClientView>,
    /// The underlying Space or Deployment client, when one is configured,
    /// regardless of the caller's personal override.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub space_oauth_client: Option<McpOAuthClientView>,
    /// Whether a sign-in can start now.
    pub sign_in_ready: bool,
    /// Why it cannot, when it cannot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub reason: Option<McpOAuthInfoReason>,
}

/// Why an MCP server's sign-in cannot start.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "commands.ts")]
#[serde(rename_all = "snake_case")]
pub enum McpOAuthInfoReason {
    /// The authorization server registers no clients, so an Admin must
    /// configure one for it.
    ClientRequired,
    /// The server's authorization metadata could not be read. The info command
    /// answers a failed read as an unavailable error; the value stays in the
    /// closed vocabulary so a client can show an older Space's reason.
    AuthUnavailable,
}
