//! Unified SQLite + PostgreSQL storage for Deployment plugin directory
//! settings and Deployment OAuth clients.

use neha::id::Id;
use neha::record::OAuthTokenAuthMethod;
use neha_sql::db::{DbTx, LockKey, is_unique_violation};
use serde::{Deserialize, Serialize};

use super::rows::{
    mcp_oauth_client_from_row, plugin_settings_from_row, snapshot_mcp_oauth_client_from_row,
};
use super::{HostError, HostStore};

/// One Operator-approved plugin index in the Deployment plugin directory.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct HostPluginIndex {
    /// The index base URL.
    pub base: String,
    /// The optional display label.
    #[serde(default)]
    pub label: Option<String>,
    /// Whether the Operator marks this index as an official MCP plugin directory.
    #[serde(default)]
    pub trusted: bool,
}

/// The Deployment plugin directory and OAuth client policy.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct HostPluginSettings {
    /// Whether the stored settings override the deployment config.
    pub configured: bool,
    /// Whether the built-in official index is enabled.
    pub builtin_index: bool,
    /// Built-in package names the Operator hid.
    pub hidden_builtins: Vec<String>,
    /// Operator-approved plugin indexes.
    pub indexes: Vec<HostPluginIndex>,
    /// Allowed external plugin source prefixes.
    pub sources: Vec<String>,
    /// The optional public MCP directory kind.
    pub public_directory_kind: Option<String>,
    /// The optional public MCP directory URL.
    pub public_directory_url: Option<String>,
    /// Whether a Space may add a custom MCP URL.
    pub allow_custom_mcp_urls: bool,
    /// Whether stored OAuth clients override the deployment config.
    pub oauth_clients_configured: bool,
    /// When the settings were last written, in Unix microseconds.
    pub updated_at: i64,
}

impl Default for HostPluginSettings {
    fn default() -> Self {
        Self {
            configured: false,
            builtin_index: true,
            hidden_builtins: Vec::new(),
            indexes: Vec::new(),
            sources: Vec::new(),
            public_directory_kind: None,
            public_directory_url: None,
            allow_custom_mcp_urls: true,
            oauth_clients_configured: false,
            updated_at: 0,
        }
    }
}

/// One Deployment-level preconfigured MCP OAuth client.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct HostMcpOAuthClientRecord {
    /// The client identifier.
    pub id: Id,
    /// The normalized target MCP server URL.
    pub url: String,
    /// The optional Console display label.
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

fn auth_method_name(method: OAuthTokenAuthMethod) -> &'static str {
    match method {
        OAuthTokenAuthMethod::None => "none",
        OAuthTokenAuthMethod::ClientSecretBasic => "client_secret_basic",
        OAuthTokenAuthMethod::ClientSecretPost => "client_secret_post",
    }
}

fn oauth_client_write_error(error: sqlx::Error) -> HostError {
    if is_unique_violation(&error) {
        HostError::OAuthClientUrlTaken
    } else {
        HostError::Database(error)
    }
}

impl HostStore {
    /// Starts one serialized Deployment plugin write transaction.
    ///
    /// PostgreSQL acquires the transaction-scoped `LockKey::HostPlugins`
    /// advisory lock so concurrent Pods serialize their plugin settings and
    /// OAuth client mutations; SQLite already serializes writers through
    /// `BEGIN IMMEDIATE`.
    pub(crate) async fn plugin_write_tx(&self) -> Result<DbTx, HostError> {
        let mut tx = self.begin_write().await?;
        {
            let mut exec = tx.exec();
            exec.lock(LockKey::HostPlugins).await?;
        }
        Ok(tx)
    }

    /// Returns the stored Deployment plugin settings, or `None` when absent.
    pub(crate) async fn plugin_settings(&self) -> Result<Option<HostPluginSettings>, HostError> {
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let mut q = exec.sql();
        q.push(
            "SELECT configured, builtin_index, hidden_builtins_json, indexes_json, \
                    sources_json, public_directory_kind, public_directory_url, \
                    allow_custom_mcp_urls, oauth_clients_configured, updated_at \
             FROM host_plugin_settings WHERE config_key = 'default'",
        );
        let row = exec.fetch_optional(q).await?;
        row.as_ref().map(plugin_settings_from_row).transpose()
    }

    /// Returns the stored Deployment plugin settings and every stored OAuth
    /// client from one statement, so concurrent writers cannot produce a
    /// mixed point-in-time snapshot.
    pub(crate) async fn plugin_snapshot(
        &self,
    ) -> Result<(Option<HostPluginSettings>, Vec<HostMcpOAuthClientRecord>), HostError> {
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let mut q = exec.sql();
        q.push(
            "SELECT s.configured, s.builtin_index, s.hidden_builtins_json, s.indexes_json, \
                    s.sources_json, s.public_directory_kind, s.public_directory_url, \
                    s.allow_custom_mcp_urls, s.oauth_clients_configured, s.updated_at, \
                    c.id AS oauth_id, c.url AS oauth_url, c.label AS oauth_label, \
                    c.client_id AS oauth_client_id, \
                    c.sealed_client_secret AS oauth_sealed_client_secret, \
                    c.auth_method AS oauth_auth_method, c.scopes AS oauth_scopes, \
                    c.send_resource AS oauth_send_resource, \
                    c.created_at AS oauth_created_at, c.updated_at AS oauth_updated_at \
             FROM host_plugin_settings s \
             LEFT JOIN host_mcp_oauth_clients c ON TRUE \
             WHERE s.config_key = 'default' \
             ORDER BY c.created_at ASC, c.id ASC",
        );
        let rows = exec.fetch_all(q).await?;
        let Some(first) = rows.first() else {
            return Ok((None, Vec::new()));
        };
        let settings = plugin_settings_from_row(first)?;
        let mut clients = Vec::new();
        for row in &rows {
            if let Some(client) = snapshot_mcp_oauth_client_from_row(row)? {
                clients.push(client);
            }
        }
        Ok((Some(settings), clients))
    }

    /// Returns the stored Deployment plugin settings inside `tx`.
    pub(crate) async fn plugin_settings_in(
        &self,
        tx: &mut DbTx,
    ) -> Result<Option<HostPluginSettings>, HostError> {
        let mut exec = tx.exec();
        let mut q = exec.sql();
        q.push(
            "SELECT configured, builtin_index, hidden_builtins_json, indexes_json, \
                    sources_json, public_directory_kind, public_directory_url, \
                    allow_custom_mcp_urls, oauth_clients_configured, updated_at \
             FROM host_plugin_settings WHERE config_key = 'default'",
        );
        let row = exec.fetch_optional(q).await?;
        row.as_ref().map(plugin_settings_from_row).transpose()
    }

    /// Saves only the plugin fields of the Deployment settings row, leaving any
    /// independent OAuth client override untouched.
    ///
    /// The `INSERT` path sets `oauth_clients_configured` to false; the
    /// `ON CONFLICT` path omits that column so a concurrent or earlier OAuth
    /// override survives a plugin settings write.
    pub(crate) async fn save_plugin_fields_in(
        &self,
        tx: &mut DbTx,
        settings: &HostPluginSettings,
    ) -> Result<(), HostError> {
        let hidden_builtins_json = serde_json::to_string(&settings.hidden_builtins)
            .map_err(|error| HostError::Invalid(error.to_string()))?;
        let indexes_json = serde_json::to_string(&settings.indexes)
            .map_err(|error| HostError::Invalid(error.to_string()))?;
        let sources_json = serde_json::to_string(&settings.sources)
            .map_err(|error| HostError::Invalid(error.to_string()))?;
        let mut exec = tx.exec();
        let mut q = exec.sql();
        q.insert_unscoped("host_plugin_settings")
            .col("config_key", "default")
            .col_flag("configured", settings.configured)
            .col_flag("builtin_index", settings.builtin_index)
            .col("hidden_builtins_json", hidden_builtins_json)
            .col("indexes_json", indexes_json)
            .col("sources_json", sources_json)
            .col(
                "public_directory_kind",
                settings.public_directory_kind.as_deref(),
            )
            .col(
                "public_directory_url",
                settings.public_directory_url.as_deref(),
            )
            .col_flag("allow_custom_mcp_urls", settings.allow_custom_mcp_urls)
            .col_flag("oauth_clients_configured", false)
            .col("updated_at", settings.updated_at)
            .finish()
            .on_conflict(&["config_key"])
            .push(
                " DO UPDATE SET \
                    configured = EXCLUDED.configured, \
                    builtin_index = EXCLUDED.builtin_index, \
                    hidden_builtins_json = EXCLUDED.hidden_builtins_json, \
                    indexes_json = EXCLUDED.indexes_json, \
                    sources_json = EXCLUDED.sources_json, \
                    public_directory_kind = EXCLUDED.public_directory_kind, \
                    public_directory_url = EXCLUDED.public_directory_url, \
                    allow_custom_mcp_urls = EXCLUDED.allow_custom_mcp_urls, \
                    updated_at = EXCLUDED.updated_at",
            );
        exec.execute(q).await?;
        Ok(())
    }

    /// Sets the OAuth client override flag inside `tx`, inserting a default
    /// settings row when none exists yet.
    ///
    /// An existing row keeps its plugin fields; only the flag and updated time
    /// change.
    pub(crate) async fn set_oauth_clients_configured_in(
        &self,
        tx: &mut DbTx,
        configured: bool,
        updated_at: i64,
    ) -> Result<(), HostError> {
        let updated = {
            let mut exec = tx.exec();
            let mut q = exec.sql();
            q.push("UPDATE host_plugin_settings SET oauth_clients_configured = ")
                .bind_flag(configured)
                .push(", updated_at = ")
                .bind(updated_at)
                .push(" WHERE config_key = 'default'");
            exec.execute(q).await?
        };
        if updated > 0 {
            return Ok(());
        }
        let mut exec = tx.exec();
        let mut q = exec.sql();
        q.insert_unscoped("host_plugin_settings")
            .col("config_key", "default")
            .col_flag("configured", false)
            .col_flag("builtin_index", true)
            .col("hidden_builtins_json", "[]")
            .col("indexes_json", "[]")
            .col("sources_json", "[]")
            .col("public_directory_kind", None::<&str>)
            .col("public_directory_url", None::<&str>)
            .col_flag("allow_custom_mcp_urls", true)
            .col_flag("oauth_clients_configured", configured)
            .col("updated_at", updated_at)
            .finish();
        exec.execute(q).await?;
        Ok(())
    }

    /// Returns every Deployment OAuth client, oldest first.
    #[cfg(test)]
    pub(crate) async fn list_mcp_oauth_clients(
        &self,
    ) -> Result<Vec<HostMcpOAuthClientRecord>, HostError> {
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let mut q = exec.sql();
        q.push(
            "SELECT id, url, label, client_id, sealed_client_secret, auth_method, \
                    scopes, send_resource, created_at, updated_at \
             FROM host_mcp_oauth_clients ORDER BY created_at ASC, id ASC",
        );
        let rows = exec.fetch_all(q).await?;
        rows.iter()
            .map(mcp_oauth_client_from_row)
            .collect::<Result<Vec<_>, HostError>>()
    }

    /// Returns every Deployment OAuth client inside `tx`, oldest first.
    pub(crate) async fn list_mcp_oauth_clients_in(
        &self,
        tx: &mut DbTx,
    ) -> Result<Vec<HostMcpOAuthClientRecord>, HostError> {
        let mut exec = tx.exec();
        let mut q = exec.sql();
        q.push(
            "SELECT id, url, label, client_id, sealed_client_secret, auth_method, \
                    scopes, send_resource, created_at, updated_at \
             FROM host_mcp_oauth_clients ORDER BY created_at ASC, id ASC",
        );
        let rows = exec.fetch_all(q).await?;
        rows.iter()
            .map(mcp_oauth_client_from_row)
            .collect::<Result<Vec<_>, HostError>>()
    }

    /// Inserts one Deployment OAuth client inside `tx`, refusing a duplicate
    /// URL.
    pub(crate) async fn insert_mcp_oauth_client_in(
        &self,
        tx: &mut DbTx,
        client: &HostMcpOAuthClientRecord,
    ) -> Result<(), HostError> {
        let mut exec = tx.exec();
        let mut q = exec.sql();
        q.insert_unscoped("host_mcp_oauth_clients")
            .col("id", client.id)
            .col("url", client.url.as_str())
            .col("label", client.label.as_deref())
            .col("client_id", client.client_id.as_str())
            .col(
                "sealed_client_secret",
                client.sealed_client_secret.as_deref(),
            )
            .col("auth_method", auth_method_name(client.auth_method))
            .col("scopes", client.scopes.as_deref())
            .col_flag("send_resource", client.send_resource)
            .col("created_at", client.created_at)
            .col("updated_at", client.updated_at)
            .finish();
        exec.execute(q).await.map_err(oauth_client_write_error)?;
        Ok(())
    }

    /// Updates one Deployment OAuth client inside `tx` by id, returning whether
    /// it existed.
    pub(crate) async fn update_mcp_oauth_client_in(
        &self,
        tx: &mut DbTx,
        client: &HostMcpOAuthClientRecord,
    ) -> Result<bool, HostError> {
        let mut exec = tx.exec();
        let mut q = exec.sql();
        q.push("UPDATE host_mcp_oauth_clients SET url = ")
            .bind(client.url.as_str())
            .push(", label = ")
            .bind(client.label.as_deref())
            .push(", client_id = ")
            .bind(client.client_id.as_str())
            .push(", sealed_client_secret = ")
            .bind(client.sealed_client_secret.as_deref())
            .push(", auth_method = ")
            .bind(auth_method_name(client.auth_method))
            .push(", scopes = ")
            .bind(client.scopes.as_deref())
            .push(", send_resource = ")
            .bind_flag(client.send_resource)
            .push(", updated_at = ")
            .bind(client.updated_at)
            .push(" WHERE id = ")
            .bind(client.id);
        let updated = exec.execute(q).await.map_err(oauth_client_write_error)?;
        Ok(updated > 0)
    }

    /// Removes one Deployment OAuth client inside `tx` by id, returning whether
    /// it existed.
    pub(crate) async fn delete_mcp_oauth_client_in(
        &self,
        tx: &mut DbTx,
        id: Id,
    ) -> Result<bool, HostError> {
        let mut exec = tx.exec();
        let mut q = exec.sql();
        q.push("DELETE FROM host_mcp_oauth_clients WHERE id = ")
            .bind(id);
        let deleted = exec.execute(q).await?;
        Ok(deleted > 0)
    }

    /// Removes every Deployment OAuth client inside `tx`.
    pub(crate) async fn delete_all_mcp_oauth_clients_in(
        &self,
        tx: &mut DbTx,
    ) -> Result<(), HostError> {
        let mut exec = tx.exec();
        let mut q = exec.sql();
        q.push("DELETE FROM host_mcp_oauth_clients");
        exec.execute(q).await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use neha::id::Id;
    use neha::record::OAuthTokenAuthMethod;
    use sqlx::Connection as _;
    use sqlx::SqliteConnection;
    use sqlx::sqlite::SqliteConnectOptions;

    use super::{HostMcpOAuthClientRecord, HostPluginIndex, HostPluginSettings};
    use crate::store::{DATABASE_FILE, HostError, HostStore};

    fn oauth_client(id: Id, url: &str, created_at: i64) -> HostMcpOAuthClientRecord {
        HostMcpOAuthClientRecord {
            id,
            url: url.to_owned(),
            label: Some("Client".to_owned()),
            client_id: "client-id".to_owned(),
            sealed_client_secret: Some(vec![3, 4, 5]),
            auth_method: OAuthTokenAuthMethod::ClientSecretBasic,
            scopes: Some("read".to_owned()),
            send_resource: true,
            created_at,
            updated_at: created_at,
        }
    }

    #[tokio::test]
    async fn plugin_settings_round_trip_preserves_oauth_flag_and_invalid_json() {
        let directory = tempfile::tempdir().unwrap();
        let store = HostStore::open(directory.path()).await.unwrap();
        assert_eq!(store.plugin_settings().await.unwrap(), None);
        assert_eq!(store.plugin_snapshot().await.unwrap(), (None, Vec::new()));

        let saved = HostPluginSettings {
            configured: true,
            builtin_index: false,
            hidden_builtins: vec!["maps".to_owned(), "pdf".to_owned()],
            indexes: vec![
                HostPluginIndex {
                    base: "https://plugins.example.com/index.json".to_owned(),
                    label: Some("Internal".to_owned()),
                    trusted: true,
                },
                HostPluginIndex {
                    base: "https://community.example.com/index.json".to_owned(),
                    label: None,
                    trusted: false,
                },
            ],
            sources: vec!["https://git.example.com/".to_owned()],
            public_directory_kind: Some("mcp_registry".to_owned()),
            public_directory_url: Some("https://registry.modelcontextprotocol.io".to_owned()),
            allow_custom_mcp_urls: false,
            oauth_clients_configured: true,
            updated_at: 1_700_000_000_000_000,
        };
        let mut tx = store.plugin_write_tx().await.unwrap();
        store.save_plugin_fields_in(&mut tx, &saved).await.unwrap();
        store
            .set_oauth_clients_configured_in(&mut tx, true, saved.updated_at)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        assert_eq!(store.plugin_settings().await.unwrap(), Some(saved.clone()));

        // A plugin settings save carries a stale false OAuth flag; the
        // column-specific upsert must keep the stored true flag.
        let mut updated = saved;
        updated.hidden_builtins.clear();
        updated.indexes.pop();
        updated.public_directory_kind = None;
        updated.public_directory_url = None;
        updated.allow_custom_mcp_urls = true;
        updated.updated_at += 1;
        updated.oauth_clients_configured = false;
        let mut tx = store.plugin_write_tx().await.unwrap();
        store
            .save_plugin_fields_in(&mut tx, &updated)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        assert_eq!(
            store.plugin_settings().await.unwrap().unwrap(),
            HostPluginSettings {
                oauth_clients_configured: true,
                ..updated.clone()
            }
        );

        // Toggling the OAuth flag leaves the plugin fields alone.
        let mut tx = store.plugin_write_tx().await.unwrap();
        store
            .set_oauth_clients_configured_in(&mut tx, false, updated.updated_at + 1)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        assert_eq!(
            store.plugin_settings().await.unwrap().unwrap(),
            HostPluginSettings {
                oauth_clients_configured: false,
                updated_at: updated.updated_at + 1,
                ..updated
            }
        );

        let mut raw = SqliteConnection::connect_with(
            &SqliteConnectOptions::new()
                .filename(directory.path().join("host").join(DATABASE_FILE))
                .busy_timeout(Duration::from_secs(5)),
        )
        .await
        .unwrap();
        sqlx::query("UPDATE host_plugin_settings SET indexes_json = 'not json'")
            .execute(&mut raw)
            .await
            .unwrap();
        raw.close().await.unwrap();
        assert!(matches!(
            store.plugin_settings().await,
            Err(HostError::Invalid(message)) if message.contains("indexes_json")
        ));
    }

    #[tokio::test]
    async fn plugin_snapshot_returns_ordered_clients_and_rolls_back() {
        let directory = tempfile::tempdir().unwrap();
        let store = HostStore::open(directory.path()).await.unwrap();
        let first = oauth_client(Id::new(), "https://mcp.first.example.com/mcp", 20);
        let second = oauth_client(Id::new(), "https://mcp.second.example.com/mcp", 10);

        // Clients without a settings row stay invisible to the snapshot.
        let mut tx = store.plugin_write_tx().await.unwrap();
        store
            .insert_mcp_oauth_client_in(&mut tx, &first)
            .await
            .unwrap();
        store
            .insert_mcp_oauth_client_in(&mut tx, &second)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        assert_eq!(store.plugin_snapshot().await.unwrap(), (None, Vec::new()));

        // Setting the flag on an absent row inserts a default settings row.
        let mut tx = store.plugin_write_tx().await.unwrap();
        store
            .set_oauth_clients_configured_in(&mut tx, true, 99)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let (row, clients) = store.plugin_snapshot().await.unwrap();
        assert_eq!(
            row,
            Some(HostPluginSettings {
                oauth_clients_configured: true,
                updated_at: 99,
                ..HostPluginSettings::default()
            })
        );
        assert_eq!(
            clients
                .iter()
                .map(|client| (client.id, client.created_at))
                .collect::<Vec<_>>(),
            vec![(second.id, 10), (first.id, 20)]
        );
        assert_eq!(clients[0].url, second.url);
        assert_eq!(clients[1].sealed_client_secret, first.sealed_client_secret);

        // A rolled-back transaction leaves neither settings nor clients.
        let mut tx = store.plugin_write_tx().await.unwrap();
        let rolled_back = HostPluginSettings {
            configured: true,
            hidden_builtins: vec!["linear".to_owned()],
            updated_at: 100,
            ..HostPluginSettings::default()
        };
        store
            .save_plugin_fields_in(&mut tx, &rolled_back)
            .await
            .unwrap();
        let third = oauth_client(Id::new(), "https://mcp.third.example.com/mcp", 30);
        store
            .insert_mcp_oauth_client_in(&mut tx, &third)
            .await
            .unwrap();
        tx.rollback().await.unwrap();
        let (row, clients) = store.plugin_snapshot().await.unwrap();
        let row = row.expect("the committed settings row");
        assert_eq!(row.updated_at, 99);
        assert!(!row.configured);
        assert_eq!(clients.len(), 2);
        assert!(clients.iter().all(|client| client.id != third.id));
    }

    #[tokio::test]
    async fn oauth_clients_enforce_unique_urls_and_crud() {
        let directory = tempfile::tempdir().unwrap();
        let store = HostStore::open(directory.path()).await.unwrap();
        assert!(store.list_mcp_oauth_clients().await.unwrap().is_empty());

        let first_id = Id::new();
        let second_id = Id::new();
        let mut first = HostMcpOAuthClientRecord {
            id: first_id,
            url: "https://mcp.slack.com/mcp".to_owned(),
            label: Some("Slack".to_owned()),
            client_id: "slack-client".to_owned(),
            sealed_client_secret: Some(vec![1, 2, 3, 4]),
            auth_method: OAuthTokenAuthMethod::ClientSecretBasic,
            scopes: Some("channels:read".to_owned()),
            send_resource: true,
            created_at: 20,
            updated_at: 20,
        };
        let second = HostMcpOAuthClientRecord {
            id: second_id,
            url: "https://mcp.example.com/mcp".to_owned(),
            label: None,
            client_id: "public-client".to_owned(),
            sealed_client_secret: None,
            auth_method: OAuthTokenAuthMethod::None,
            scopes: None,
            send_resource: false,
            created_at: 10,
            updated_at: 10,
        };
        let mut tx = store.plugin_write_tx().await.unwrap();
        store
            .insert_mcp_oauth_client_in(&mut tx, &first)
            .await
            .unwrap();
        store
            .insert_mcp_oauth_client_in(&mut tx, &second)
            .await
            .unwrap();
        tx.commit().await.unwrap();

        let listed = store.list_mcp_oauth_clients().await.unwrap();
        assert_eq!(listed.len(), 2);
        assert_eq!(listed[0].id, second_id);
        assert_eq!(listed[0].url, second.url);
        assert_eq!(listed[0].label, None);
        assert_eq!(listed[0].client_id, second.client_id);
        assert_eq!(listed[0].sealed_client_secret, None);
        assert_eq!(listed[0].auth_method, OAuthTokenAuthMethod::None);
        assert_eq!(listed[0].scopes, None);
        assert!(!listed[0].send_resource);
        assert_eq!(listed[0].created_at, 10);
        assert_eq!(listed[0].updated_at, 10);
        assert_eq!(listed[1].id, first_id);
        assert_eq!(listed[1].url, first.url);
        assert_eq!(listed[1].label.as_deref(), Some("Slack"));
        assert_eq!(listed[1].client_id, first.client_id);
        assert_eq!(
            listed[1].sealed_client_secret.as_deref(),
            Some([1_u8, 2, 3, 4].as_slice())
        );
        assert_eq!(
            listed[1].auth_method,
            OAuthTokenAuthMethod::ClientSecretBasic
        );
        assert_eq!(listed[1].scopes.as_deref(), Some("channels:read"));
        assert!(listed[1].send_resource);

        let duplicate = HostMcpOAuthClientRecord {
            id: Id::new(),
            ..first.clone()
        };
        let mut tx = store.plugin_write_tx().await.unwrap();
        let error = store
            .insert_mcp_oauth_client_in(&mut tx, &duplicate)
            .await
            .unwrap_err();
        tx.rollback().await.unwrap();
        assert_eq!(
            error.to_string(),
            "another Deployment OAuth client already names this URL"
        );
        assert!(matches!(error, HostError::OAuthClientUrlTaken));

        first.url = "https://mcp.slack.com/team/mcp".to_owned();
        first.label = None;
        first.client_id = "slack-client-2".to_owned();
        first.sealed_client_secret = None;
        first.auth_method = OAuthTokenAuthMethod::ClientSecretPost;
        first.scopes = None;
        first.send_resource = false;
        first.updated_at = 30;
        let mut tx = store.plugin_write_tx().await.unwrap();
        assert!(
            store
                .update_mcp_oauth_client_in(&mut tx, &first)
                .await
                .unwrap()
        );
        tx.commit().await.unwrap();
        let listed = store.list_mcp_oauth_clients().await.unwrap();
        let updated = listed.iter().find(|client| client.id == first_id).unwrap();
        assert_eq!(updated.url, first.url);
        assert_eq!(updated.label, None);
        assert_eq!(updated.client_id, first.client_id);
        assert_eq!(updated.sealed_client_secret, None);
        assert_eq!(updated.auth_method, OAuthTokenAuthMethod::ClientSecretPost);
        assert_eq!(updated.scopes, None);
        assert!(!updated.send_resource);
        assert_eq!(updated.created_at, 20);
        assert_eq!(updated.updated_at, 30);

        let mut conflicting = second.clone();
        conflicting.id = first_id;
        let mut tx = store.plugin_write_tx().await.unwrap();
        let error = store
            .update_mcp_oauth_client_in(&mut tx, &conflicting)
            .await
            .unwrap_err();
        tx.rollback().await.unwrap();
        assert!(matches!(error, HostError::OAuthClientUrlTaken));

        let missing = HostMcpOAuthClientRecord {
            id: Id::new(),
            ..first.clone()
        };
        let mut tx = store.plugin_write_tx().await.unwrap();
        assert!(
            !store
                .update_mcp_oauth_client_in(&mut tx, &missing)
                .await
                .unwrap()
        );
        tx.commit().await.unwrap();

        let mut tx = store.plugin_write_tx().await.unwrap();
        assert!(
            store
                .delete_mcp_oauth_client_in(&mut tx, first_id)
                .await
                .unwrap()
        );
        assert!(
            !store
                .delete_mcp_oauth_client_in(&mut tx, first_id)
                .await
                .unwrap()
        );
        tx.commit().await.unwrap();
        assert_eq!(store.list_mcp_oauth_clients().await.unwrap().len(), 1);
        let mut tx = store.plugin_write_tx().await.unwrap();
        store
            .delete_all_mcp_oauth_clients_in(&mut tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        assert!(store.list_mcp_oauth_clients().await.unwrap().is_empty());
    }
}
