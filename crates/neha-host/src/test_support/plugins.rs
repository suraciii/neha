//! Deployment plugin settings storage helpers for cross-crate integration tests.

use neha::id::Id;
use neha::record::OAuthTokenAuthMethod;
use neha::time::Timestamp;
use neha_sql::db::DbTx;

use crate::store::{HostError, HostPluginSettings, HostStore};

/// One stored Deployment OAuth client as the test harness sees it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredOAuthClient {
    /// The stored client identifier.
    pub id: Id,
    /// The normalized target MCP server URL.
    pub url: String,
    /// The optional display label.
    pub label: Option<String>,
    /// The OAuth client identifier.
    pub client_id: String,
    /// The sealed client secret, when the client is confidential.
    pub sealed_client_secret: Option<Vec<u8>>,
    /// How the client authenticates at the token endpoint.
    pub auth_method: OAuthTokenAuthMethod,
    /// The optional requested scopes.
    pub scopes: Option<String>,
    /// Whether the authorization request names the MCP server resource.
    pub send_resource: bool,
    /// When the client was created, in Unix microseconds.
    pub created_at: i64,
    /// When the client was last updated, in Unix microseconds.
    pub updated_at: i64,
}

/// The stored Deployment plugin settings row as the test harness sees it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredPluginSettings {
    /// Whether the stored row overrides the deployment config.
    pub configured: bool,
    /// Whether the built-in official index is enabled.
    pub builtin_index: bool,
    /// Built-in package names the Operator hid.
    pub hidden_builtins: Vec<String>,
    /// Whether stored OAuth clients override the deployment config.
    pub oauth_clients_configured: bool,
    /// When the settings were last written, in Unix microseconds.
    pub updated_at: i64,
}

/// One point-in-time store snapshot for plugin integration tests.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredPluginSnapshot {
    /// The settings row, when one exists.
    pub settings: Option<StoredPluginSettings>,
    /// The stored OAuth client rows.
    pub oauth_clients: Vec<StoredOAuthClient>,
}

/// Reads the stored Deployment plugin settings and OAuth clients in one query.
///
/// # Errors
///
/// Returns a storage or decoding error.
pub async fn stored_plugin_snapshot(store: &HostStore) -> Result<StoredPluginSnapshot, HostError> {
    let (row, records) = store.plugin_snapshot().await?;
    Ok(StoredPluginSnapshot {
        settings: row.map(|row| StoredPluginSettings {
            configured: row.configured,
            builtin_index: row.builtin_index,
            hidden_builtins: row.hidden_builtins,
            oauth_clients_configured: row.oauth_clients_configured,
            updated_at: row.updated_at,
        }),
        oauth_clients: records
            .into_iter()
            .map(|record| StoredOAuthClient {
                id: record.id,
                url: record.url,
                label: record.label,
                client_id: record.client_id,
                sealed_client_secret: record.sealed_client_secret,
                auth_method: record.auth_method,
                scopes: record.scopes,
                send_resource: record.send_resource,
                created_at: record.created_at,
                updated_at: record.updated_at,
            })
            .collect(),
    })
}

/// The mutation a test holds open in a Deployment plugin write transaction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PluginWriteHoldOp {
    /// Delete every stored OAuth client and clear the OAuth override flag.
    OAuthReset,
    /// Store a plugin settings override with the default fields.
    SavePluginOverride,
}

/// An open Deployment plugin write transaction a test can commit explicitly.
pub struct PluginWriteHold {
    tx: Option<DbTx>,
}

impl PluginWriteHold {
    /// Commits the held write transaction.
    ///
    /// # Errors
    ///
    /// Returns the storage error when the commit fails.
    pub async fn commit(mut self) -> Result<(), HostError> {
        let tx = self.tx.take().expect("the held plugin write transaction");
        tx.commit().await.map_err(HostError::from)
    }
}

/// Opens the Deployment plugin write transaction and applies one mutation,
/// returning the uncommitted hold so a test can interleave another mutation.
///
/// # Errors
///
/// Returns a storage error while opening or mutating the transaction.
pub async fn hold_plugin_write(
    store: &HostStore,
    op: PluginWriteHoldOp,
) -> Result<PluginWriteHold, HostError> {
    let mut tx = store.plugin_write_tx().await?;
    let now = Timestamp::now().as_microseconds();
    match op {
        PluginWriteHoldOp::OAuthReset => {
            store.delete_all_mcp_oauth_clients_in(&mut tx).await?;
            store
                .set_oauth_clients_configured_in(&mut tx, false, now)
                .await?;
        }
        PluginWriteHoldOp::SavePluginOverride => {
            store
                .save_plugin_fields_in(
                    &mut tx,
                    &HostPluginSettings {
                        configured: true,
                        updated_at: now,
                        ..HostPluginSettings::default()
                    },
                )
                .await?;
        }
    }
    Ok(PluginWriteHold { tx: Some(tx) })
}
