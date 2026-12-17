//! Wire shapes for Deployment plugin catalog settings and official MCP OAuth
//! clients.

use std::fmt;

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// One external plugin index the Operator configured for this Deployment.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct AdminPluginIndex {
    /// The index URL.
    pub base: String,
    /// An optional human-readable label.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// Whether the Operator vouches for this index as an official MCP plugin
    /// catalog.
    pub trusted: bool,
}

/// One built-in plugin the Console lets the Operator show or hide.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct AdminPluginBuiltinView {
    /// The plugin name.
    pub name: String,
    /// The short description built-in discovery shows.
    pub description: String,
    /// The plugin category.
    pub category: String,
    /// Whether this Deployment hides the plugin from discovery.
    pub hidden: bool,
}

/// Deployment plugin catalog settings as the Console edits them.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct AdminPluginSettings {
    /// Whether built-in discovery includes the built-in plugin catalog.
    pub builtin_index: bool,
    /// Names of built-in plugins hidden from discovery.
    pub hidden_builtins: Vec<String>,
    /// External indexes the Deployment may browse.
    pub indexes: Vec<AdminPluginIndex>,
    /// Allowed external repository or catalog prefixes.
    pub sources: Vec<String>,
    /// Which public catalog is enabled: `integrations_sh`, `mcp_registry`, or
    /// none when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub public_directory_kind: Option<String>,
    /// The public catalog URL, when configured.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub public_directory_url: Option<String>,
    /// Whether Spaces may install from custom MCP URLs.
    pub allow_custom_mcp_urls: bool,
}

/// The effective plugin settings plus where they come from and the built-in
/// plugins available to toggle.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct AdminPluginSettingsView {
    /// `"console"` when the Console overrides the deployment config, or
    /// `"config"` when the start-up configuration is in effect.
    pub source: String,
    /// The settings the Deployment currently enforces.
    pub effective: AdminPluginSettings,
    /// Every built-in plugin the Console can show or hide.
    pub builtins: Vec<AdminPluginBuiltinView>,
}

/// Public Operator-facing view of a Deployment MCP OAuth client (never exposes
/// the client secret).
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct AdminMcpOAuthClientView {
    /// The OAuth client's identifier.
    pub id: String,
    /// The MCP server URL the client is registered for.
    pub url: String,
    /// An optional human-readable label.
    pub label: Option<String>,
    /// The OAuth client id.
    pub client_id: String,
    /// Whether a client secret is stored for this client.
    pub has_secret: bool,
    /// The token endpoint authentication method: `"none"`,
    /// `"client_secret_basic"`, or `"client_secret_post"`.
    pub auth_method: String,
    /// The OAuth scopes the client requests, when set.
    pub scopes: Option<String>,
    /// Whether to send the protected resource indicator on authorization and
    /// token requests.
    pub send_resource: bool,
    /// `"console"` when the Console manages this client, or `"config"` when it
    /// comes from the deployment config.
    pub source: String,
    /// When the client was created, in Unix microseconds.
    pub created_at: i64,
    /// When the client was last updated, in Unix microseconds.
    pub updated_at: i64,
}

/// Request payload for creating or updating one Deployment MCP OAuth client.
#[derive(Clone, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct AdminMcpOAuthClientInput {
    /// The MCP server URL the client is registered for.
    pub url: String,
    /// An optional human-readable label.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// The OAuth client id.
    pub client_id: String,
    /// Write-only secret; absent/empty keeps an existing secret on update.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_secret: Option<String>,
    /// The token endpoint authentication method: `"none"`,
    /// `"client_secret_basic"`, or `"client_secret_post"`.
    pub auth_method: String,
    /// The OAuth scopes the client requests, when set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scopes: Option<String>,
    /// Whether to send the protected resource indicator on authorization and
    /// token requests.
    pub send_resource: bool,
}

impl fmt::Debug for AdminMcpOAuthClientInput {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        // The secret is write-only. A printable form that reaches a log or an
        // error names only whether one was supplied, never the value.
        formatter
            .debug_struct("AdminMcpOAuthClientInput")
            .field("url", &self.url)
            .field("label", &self.label)
            .field("client_id", &self.client_id)
            .field(
                "client_secret",
                &self.client_secret.as_ref().map(|_| "[redacted]"),
            )
            .field("auth_method", &self.auth_method)
            .field("scopes", &self.scopes)
            .field("send_resource", &self.send_resource)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oauth_client_input_debug_redacts_the_client_secret() {
        let input = AdminMcpOAuthClientInput {
            url: "https://mcp.example.com/mcp".to_owned(),
            label: Some("Example".to_owned()),
            client_id: "client-123".to_owned(),
            client_secret: Some("super-secret-value".to_owned()),
            auth_method: "client_secret_basic".to_owned(),
            scopes: Some("read".to_owned()),
            send_resource: true,
        };
        let debug = format!("{input:?}");
        assert!(
            !debug.contains("super-secret-value"),
            "the client secret reached Debug: {debug}"
        );
        assert!(debug.contains("[redacted]"), "{debug}");
        assert!(debug.contains("client-123"), "{debug}");
        assert!(debug.contains("https://mcp.example.com/mcp"), "{debug}");

        let mut public = input;
        public.client_secret = None;
        let debug = format!("{public:?}");
        assert!(
            debug.contains("client_secret: None"),
            "a public client states that it carries no secret: {debug}"
        );
        assert!(!debug.contains("redacted"), "{debug}");
    }
}
