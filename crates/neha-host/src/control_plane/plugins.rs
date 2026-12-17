//! Control Plane Deployment plugin directory settings and OAuth clients.
//!
//! These settings are Deployment-wide: an Operator manages them once for every
//! Space the Deployment hosts, and each Space reads the effective snapshot
//! through the Deployment plugin seam without reopening. The
//! OAuth client secrets never leave this layer in plaintext: they are sealed
//! with the Deployment key and one per-client associated-data binding before
//! they reach the store, and the public Console view only says whether a
//! secret exists.

use std::collections::HashSet;

use super::store::{HostMcpOAuthClientRecord, HostPluginIndex, HostPluginSettings};
use super::{ControlPlane, HostAccount, HostError, HostingError};
use neha::config::{
    MAX_OAUTH_CLIENTS, OAuthClientConfig, PluginsConfig, PublicDirectoryKind,
    normalize_oauth_client_url, validate_plugins_config,
};
use neha::id::Id;
use neha::record::OAuthTokenAuthMethod;
use neha::time::Timestamp;
use neha_host_api::{
    AdminMcpOAuthClientInput, AdminMcpOAuthClientView, AdminPluginBuiltinView, AdminPluginIndex,
    AdminPluginSettings, AdminPluginSettingsView,
};
use neha_sql::db::DbTx;

/// The associated-data prefix that binds a sealed OAuth client secret to its
/// Deployment client id.
const HOST_OAUTH_CLIENT_SECRET_AAD_PREFIX: &[u8] = b"neha/host-mcp-oauth-client-secret/v1\0";

/// The refusal message an Operator sees when a plugin or OAuth client is absent.
const NO_SUCH_OAUTH_CLIENT: &str = "no such Deployment OAuth client";

/// Where the effective Deployment plugin settings and OAuth clients come from.
///
/// Every field is `"console"` when the Console override is stored in the
/// Control Plane database, or `"config"` when the start-up configuration seed
/// applies.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PluginSources {
    /// The source of the plugin directory and discovery policy.
    pub plugins: &'static str,
    /// The source of the Deployment MCP OAuth clients.
    pub oauth_clients: &'static str,
}

impl PluginSources {
    /// Reads the source labels from one stored settings row.
    fn from_row(row: Option<&HostPluginSettings>) -> Self {
        Self {
            plugins: if row.is_some_and(|row| row.configured) {
                "console"
            } else {
                "config"
            },
            oauth_clients: if row.is_some_and(|row| row.oauth_clients_configured) {
                "console"
            } else {
                "config"
            },
        }
    }
}

/// Whether one Deployment may allow local directory prefixes in
/// `plugins.sources`.
///
/// A local path names a directory on the Space's machine, so only a Local
/// deployment that also allows stdio MCP servers may list one. A Hosted or
/// Cluster deployment would turn the source list into a way to probe its
/// container filesystem.
fn local_sources_allowed(
    allow_stdio_mcp: bool,
    deployment: neha::deployment::DeploymentMode,
) -> bool {
    allow_stdio_mcp && deployment == neha::deployment::DeploymentMode::Local
}

/// Checks the `plugins.sources` prefixes one Console save writes.
///
/// A prefix with a scheme is validated with the same rule a Space applies to
/// a repository source: HTTPS anywhere, or HTTP on a loopback address, with
/// no user information, query, or fragment. A prefix without `://` names a
/// local directory and is refused unless the deployment is Local and allows
/// stdio MCP servers.
fn validate_source_prefixes(
    sources: &[String],
    allow_stdio_mcp: bool,
    deployment: neha::deployment::DeploymentMode,
) -> Result<(), HostingError> {
    let local_allowed = local_sources_allowed(allow_stdio_mcp, deployment);
    for source in sources {
        if source.contains("://") {
            neha::config::parse_base(source).map_err(|reason| {
                HostingError::Message(format!("plugins.sources entry `{source}` {reason}"))
            })?;
        } else if !local_allowed {
            return Err(HostingError::Message(format!(
                "plugins.sources entry `{source}` is a local directory path; only a Local \
                 deployment with stdio MCP servers allowed may list one, so name a repository \
                 URL prefix instead"
            )));
        }
    }
    Ok(())
}

/// Binds one sealed OAuth client secret to its Deployment client id.
fn oauth_client_secret_aad(id: Id) -> Vec<u8> {
    let mut aad = HOST_OAUTH_CLIENT_SECRET_AAD_PREFIX.to_vec();
    aad.extend_from_slice(id.to_string().as_bytes());
    aad
}

/// Seals one Deployment OAuth client secret under the Deployment key.
///
/// # Errors
///
/// Returns a non-leaking message when the ciphertext cannot be produced.
pub(crate) fn seal_host_oauth_client_secret(
    key: &[u8; 32],
    id: Id,
    secret: &str,
) -> Result<Vec<u8>, String> {
    neha_crypto::crypto::seal(key, secret.as_bytes(), &oauth_client_secret_aad(id))
        .map_err(|_| "cannot seal the Deployment OAuth client secret".to_owned())
}

/// Opens one Deployment OAuth client secret under the Deployment key.
///
/// # Errors
///
/// Returns a non-leaking message when the ciphertext is corrupt, bound to
/// another client, or not UTF-8.
pub(crate) fn open_host_oauth_client_secret(
    key: &[u8; 32],
    id: Id,
    sealed: &[u8],
) -> Result<String, String> {
    let bytes = neha_crypto::crypto::open(key, sealed, &oauth_client_secret_aad(id))
        .map_err(|_| "cannot open the Deployment OAuth client secret".to_owned())?;
    String::from_utf8(bytes)
        .map_err(|_| "the Deployment OAuth client secret is not UTF-8".to_owned())
}

/// Returns the stored spelling of an OAuth client authentication method.
fn auth_method_str(method: OAuthTokenAuthMethod) -> &'static str {
    match method {
        OAuthTokenAuthMethod::None => "none",
        OAuthTokenAuthMethod::ClientSecretBasic => "client_secret_basic",
        OAuthTokenAuthMethod::ClientSecretPost => "client_secret_post",
    }
}

/// Parses the stored spelling of an OAuth client authentication method.
fn parse_auth_method(text: &str) -> Result<OAuthTokenAuthMethod, HostingError> {
    match text {
        "none" => Ok(OAuthTokenAuthMethod::None),
        "client_secret_basic" => Ok(OAuthTokenAuthMethod::ClientSecretBasic),
        "client_secret_post" => Ok(OAuthTokenAuthMethod::ClientSecretPost),
        other => Err(HostingError::Message(format!(
            "an OAuth client auth_method is `none`, `client_secret_basic`, or `client_secret_post`, not `{other}`"
        ))),
    }
}

/// Trims and validates one optional human-readable label.
fn normalize_label(label: Option<String>, message: &str) -> Result<Option<String>, HostingError> {
    let Some(label) = label else {
        return Ok(None);
    };
    let trimmed = label.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.len() > 64 || trimmed.chars().any(char::is_control) {
        return Err(HostingError::Message(message.to_owned()));
    }
    Ok(Some(trimmed.to_owned()))
}

/// Returns the effective plugin configuration a stored Console settings row
/// names.
fn plugins_config_from_row(row: &HostPluginSettings) -> Result<PluginsConfig, HostingError> {
    let public_directory_kind = row
        .public_directory_kind
        .as_deref()
        .map(|kind| {
            PublicDirectoryKind::parse(kind).ok_or_else(|| {
                HostingError::Message(format!(
                    "plugins.public_directory_kind `{kind}` is neither `integrations_sh` nor `mcp_registry`"
                ))
            })
        })
        .transpose()?;
    Ok(PluginsConfig {
        sources: row.sources.clone(),
        indexes: row.indexes.iter().map(|index| index.base.clone()).collect(),
        builtin_index: row.builtin_index,
        hidden_builtins: row.hidden_builtins.clone(),
        trusted_indexes: row
            .indexes
            .iter()
            .filter(|index| index.trusted)
            .map(|index| index.base.clone())
            .collect(),
        public_directory_kind,
        public_directory_url: row.public_directory_url.clone(),
        allow_custom_mcp_urls: row.allow_custom_mcp_urls,
    })
}

/// Returns the Console shape of one stored settings row.
fn admin_settings_from_row(row: &HostPluginSettings) -> Result<AdminPluginSettings, HostingError> {
    let effective = plugins_config_from_row(row)?;
    Ok(AdminPluginSettings {
        builtin_index: effective.builtin_index,
        hidden_builtins: effective.hidden_builtins,
        indexes: row
            .indexes
            .iter()
            .map(|index| AdminPluginIndex {
                base: index.base.clone(),
                label: index.label.clone(),
                trusted: index.trusted,
            })
            .collect(),
        sources: effective.sources,
        public_directory_kind: effective
            .public_directory_kind
            .map(|kind| kind.as_str().to_owned()),
        public_directory_url: effective.public_directory_url,
        allow_custom_mcp_urls: effective.allow_custom_mcp_urls,
    })
}

/// Returns the Console shape of the start-up config plugin settings.
fn admin_settings_from_config(config: &PluginsConfig) -> AdminPluginSettings {
    let trusted: HashSet<&str> = config.trusted_indexes.iter().map(String::as_str).collect();
    AdminPluginSettings {
        builtin_index: config.builtin_index,
        hidden_builtins: config.hidden_builtins.clone(),
        indexes: config
            .indexes
            .iter()
            .map(|base| AdminPluginIndex {
                base: base.clone(),
                label: None,
                trusted: trusted.contains(base.as_str()),
            })
            .collect(),
        sources: config.sources.clone(),
        public_directory_kind: config
            .public_directory_kind
            .map(|kind| kind.as_str().to_owned()),
        public_directory_url: config.public_directory_url.clone(),
        allow_custom_mcp_urls: config.allow_custom_mcp_urls,
    }
}

/// Returns every built-in plugin with its effective hidden flag.
fn builtin_views(effective: &AdminPluginSettings) -> Vec<AdminPluginBuiltinView> {
    let hidden: HashSet<&str> = effective
        .hidden_builtins
        .iter()
        .map(String::as_str)
        .collect();
    neha::builtin_plugins::entries()
        .iter()
        .map(|package| AdminPluginBuiltinView {
            name: package.name.to_owned(),
            description: package.description.to_owned(),
            category: package.category.to_owned(),
            hidden: hidden.contains(package.name),
        })
        .collect()
}

/// Returns the Console view of one stored Deployment OAuth client.
fn oauth_client_view(record: &HostMcpOAuthClientRecord) -> AdminMcpOAuthClientView {
    AdminMcpOAuthClientView {
        id: record.id.to_string(),
        url: record.url.clone(),
        label: record.label.clone(),
        client_id: record.client_id.clone(),
        has_secret: record.sealed_client_secret.is_some(),
        auth_method: auth_method_str(record.auth_method).to_owned(),
        scopes: record.scopes.clone(),
        send_resource: record.send_resource,
        source: "console".to_owned(),
        created_at: record.created_at,
        updated_at: record.updated_at,
    }
}

/// One validated Console OAuth client input.
struct ValidatedOAuthClientInput {
    url: String,
    label: Option<String>,
    client_id: String,
    client_secret: Option<String>,
    auth_method: OAuthTokenAuthMethod,
    scopes: Option<String>,
    send_resource: bool,
}

/// Validates one Console OAuth client input.
///
/// When `allow_missing_secret` is set, a confidential method may omit the
/// secret so an update can keep the stored one; the caller then requires an
/// existing sealed secret. Every other rule is the one deployment config
/// loading enforces.
fn validate_oauth_client_input(
    input: AdminMcpOAuthClientInput,
    allow_missing_secret: bool,
) -> Result<ValidatedOAuthClientInput, HostingError> {
    let auth_method = parse_auth_method(&input.auth_method)?;
    let label = normalize_label(
        input.label,
        "an OAuth client label is 1 to 64 printable bytes",
    )?;
    // A secret is opaque bytes: only an empty field means "no secret". A
    // space inside a client secret is part of the credential.
    let client_secret = input.client_secret.filter(|secret| !secret.is_empty());
    let scopes = input
        .scopes
        .map(|scopes| scopes.trim().to_owned())
        .filter(|scopes| !scopes.is_empty());
    let validation_secret =
        if allow_missing_secret && auth_method.presents_secret() && client_secret.is_none() {
            Some("placeholder".to_owned())
        } else {
            client_secret.clone()
        };
    let validated = OAuthClientConfig {
        url: input.url,
        client_id: input.client_id,
        client_secret: validation_secret,
        auth_method,
        scopes,
        send_resource: input.send_resource,
    }
    .validated()
    .map_err(|error| HostingError::Message(error.to_string()))?;
    Ok(ValidatedOAuthClientInput {
        url: validated.url,
        label,
        client_id: validated.client_id,
        client_secret,
        auth_method: validated.auth_method,
        scopes: validated.scopes,
        send_resource: validated.send_resource,
    })
}

impl ControlPlane {
    /// Returns the effective Deployment plugin settings and built-in catalog.
    ///
    /// # Errors
    ///
    /// Returns a refusal unless the caller is a fresh Operator, or a message
    /// when the stored settings are malformed.
    pub async fn plugin_settings(
        &self,
        operator: &HostAccount,
    ) -> Result<AdminPluginSettingsView, HostingError> {
        self.require_fresh_operator(operator, "only an Operator manages Deployment plugins")
            .await?;
        self.plugin_settings_view().await
    }

    async fn plugin_settings_view(&self) -> Result<AdminPluginSettingsView, HostingError> {
        let row = self.store.plugin_settings().await?;
        let (source, effective) = match row.as_ref().filter(|row| row.configured) {
            Some(row) => ("console", admin_settings_from_row(row)?),
            None => (
                "config",
                admin_settings_from_config(&self.plugin_seed.plugins),
            ),
        };
        let builtins = builtin_views(&effective);
        Ok(AdminPluginSettingsView {
            source: source.to_owned(),
            effective,
            builtins,
        })
    }

    /// Replaces the Deployment's Console plugin override and returns the fresh
    /// view.
    ///
    /// # Errors
    ///
    /// Returns a refusal unless the caller is a fresh Operator, or a validation
    /// message when the settings violate the deployment plugin rules.
    pub async fn update_plugin_settings(
        &self,
        operator: &HostAccount,
        input: AdminPluginSettings,
    ) -> Result<AdminPluginSettingsView, HostingError> {
        self.require_fresh_operator(operator, "only an Operator manages Deployment plugins")
            .await?;
        let mut labels = Vec::with_capacity(input.indexes.len());
        let mut trusted_bases = Vec::with_capacity(input.indexes.len());
        for index in &input.indexes {
            labels.push(normalize_label(
                index.label.clone(),
                "a plugin index label is 1 to 64 printable bytes",
            )?);
            if index.trusted {
                trusted_bases.push(index.base.clone());
            }
        }
        let public_directory_kind = input
            .public_directory_kind
            .as_deref()
            .map(|kind| {
                PublicDirectoryKind::parse(kind).ok_or_else(|| {
                    HostingError::Message(
                        "plugins.public_directory_kind is `integrations_sh` or `mcp_registry`"
                            .to_owned(),
                    )
                })
            })
            .transpose()?;
        let validated = validate_plugins_config(PluginsConfig {
            sources: input.sources,
            indexes: input.indexes.into_iter().map(|index| index.base).collect(),
            builtin_index: input.builtin_index,
            hidden_builtins: input.hidden_builtins,
            trusted_indexes: trusted_bases,
            public_directory_kind,
            public_directory_url: input.public_directory_url,
            allow_custom_mcp_urls: input.allow_custom_mcp_urls,
        })
        .map_err(|error| HostingError::Message(error.to_string()))?;
        validate_source_prefixes(
            &validated.sources,
            self.policy.security.allow_stdio_mcp,
            self.proxy.deployment(),
        )?;
        let indexes = validated
            .indexes
            .iter()
            .enumerate()
            .map(|(position, base)| HostPluginIndex {
                base: base.clone(),
                label: labels.get(position).cloned().flatten(),
                trusted: validated.trusted_indexes.contains(base),
            })
            .collect();
        let settings = HostPluginSettings {
            configured: true,
            builtin_index: validated.builtin_index,
            hidden_builtins: validated.hidden_builtins,
            indexes,
            sources: validated.sources,
            public_directory_kind: validated
                .public_directory_kind
                .map(|kind| kind.as_str().to_owned()),
            public_directory_url: validated.public_directory_url,
            allow_custom_mcp_urls: validated.allow_custom_mcp_urls,
            oauth_clients_configured: false,
            updated_at: Timestamp::now().as_microseconds(),
        };
        let mut tx = self.store.plugin_write_tx().await?;
        self.store.save_plugin_fields_in(&mut tx, &settings).await?;
        tx.commit().await.map_err(HostError::from)?;
        self.plugin_settings_view().await
    }

    /// Drops the Console plugin override so the start-up configuration applies
    /// again, preserving any OAuth client override.
    ///
    /// # Errors
    ///
    /// Returns a refusal unless the caller is a fresh Operator.
    pub async fn reset_plugin_settings(
        &self,
        operator: &HostAccount,
    ) -> Result<AdminPluginSettingsView, HostingError> {
        self.require_fresh_operator(operator, "only an Operator manages Deployment plugins")
            .await?;
        let settings = HostPluginSettings {
            updated_at: Timestamp::now().as_microseconds(),
            ..HostPluginSettings::default()
        };
        let mut tx = self.store.plugin_write_tx().await?;
        self.store.save_plugin_fields_in(&mut tx, &settings).await?;
        tx.commit().await.map_err(HostError::from)?;
        self.plugin_settings_view().await
    }

    /// Returns every effective Deployment OAuth client.
    ///
    /// # Errors
    ///
    /// Returns a refusal unless the caller is a fresh Operator.
    pub async fn oauth_clients(
        &self,
        operator: &HostAccount,
    ) -> Result<Vec<AdminMcpOAuthClientView>, HostingError> {
        self.require_fresh_operator(operator, "only an Operator manages Deployment plugins")
            .await?;
        self.oauth_clients_view().await
    }

    async fn oauth_clients_view(&self) -> Result<Vec<AdminMcpOAuthClientView>, HostingError> {
        let (row, records) = self.store.plugin_snapshot().await?;
        if row.is_some_and(|row| row.oauth_clients_configured) {
            return Ok(records.iter().map(oauth_client_view).collect());
        }
        Ok(self
            .plugin_seed
            .oauth_clients
            .iter()
            .enumerate()
            .map(|(index, client)| AdminMcpOAuthClientView {
                id: format!("config:{index}"),
                url: client.url.clone(),
                label: None,
                client_id: client.client_id.clone(),
                has_secret: client.client_secret.is_some(),
                auth_method: auth_method_str(client.auth_method).to_owned(),
                scopes: client.scopes.clone(),
                send_resource: client.send_resource,
                source: "config".to_owned(),
                created_at: 0,
                updated_at: 0,
            })
            .collect())
    }

    /// Returns where the effective Deployment plugin settings and OAuth
    /// clients come from, without reading or unsealing any client secret.
    ///
    /// A Space Pod records these labels at start so an Operator can tell
    /// whether the Pod resolved the Console override from the shared database
    /// or its local `config.toml` seed.
    ///
    /// # Errors
    ///
    /// Returns a message when the stored settings row cannot be read.
    pub async fn plugin_sources(&self) -> Result<PluginSources, HostingError> {
        let row = self.store.plugin_settings().await?;
        Ok(PluginSources::from_row(row.as_ref()))
    }

    /// Returns the effective Deployment plugin settings and OAuth clients for
    /// the Space runtime seam, in one consistent snapshot.
    ///
    /// The Deployment runtime reads this at each command entry so a Console
    /// change reaches every Space without reopening it. Client secrets are
    /// unsealed only here in memory and never enter a public view.
    ///
    /// # Errors
    ///
    /// Returns a message when a stored setting or sealed client secret cannot
    /// be decoded.
    pub async fn effective_deployment_plugins(
        &self,
    ) -> Result<(PluginsConfig, Vec<OAuthClientConfig>), HostingError> {
        let (row, records) = self.store.plugin_snapshot().await?;
        let seed = &self.plugin_seed;
        let plugins = match row.as_ref().filter(|row| row.configured) {
            Some(row) => {
                let public_directory_kind = row
                    .public_directory_kind
                    .as_deref()
                    .map(|kind| {
                        PublicDirectoryKind::parse(kind).ok_or_else(|| {
                            HostingError::Message(format!(
                                "plugins.public_directory_kind `{kind}` is neither `integrations_sh` nor `mcp_registry`"
                            ))
                        })
                    })
                    .transpose()?;
                PluginsConfig {
                    sources: row.sources.clone(),
                    indexes: row.indexes.iter().map(|index| index.base.clone()).collect(),
                    builtin_index: row.builtin_index,
                    hidden_builtins: row.hidden_builtins.clone(),
                    trusted_indexes: row
                        .indexes
                        .iter()
                        .filter(|index| index.trusted)
                        .map(|index| index.base.clone())
                        .collect(),
                    public_directory_kind,
                    public_directory_url: row.public_directory_url.clone(),
                    allow_custom_mcp_urls: row.allow_custom_mcp_urls,
                }
            }
            None => seed.plugins.clone(),
        };
        let oauth_clients = match row.as_ref().filter(|row| row.oauth_clients_configured) {
            Some(_) => {
                let mut clients = Vec::with_capacity(records.len());
                for record in records {
                    let client_secret = match record.sealed_client_secret.as_deref() {
                        Some(sealed) => Some(
                            open_host_oauth_client_secret(&self.key, record.id, sealed)
                                .map_err(HostingError::Message)?,
                        ),
                        None => None,
                    };
                    clients.push(OAuthClientConfig {
                        url: record.url,
                        client_id: record.client_id,
                        client_secret,
                        auth_method: record.auth_method,
                        scopes: record.scopes,
                        send_resource: record.send_resource,
                    });
                }
                clients
            }
            None => seed.oauth_clients.clone(),
        };
        Ok((plugins, oauth_clients))
    }

    /// Snapshots the start-up OAuth client seeds into the Console override
    /// before the first Console mutation.
    ///
    /// Editing or deleting one client therefore never drops the others the
    /// deployment config supplied, and a later reset restores them from the
    /// seed.
    async fn ensure_oauth_clients_console_in(&self, tx: &mut DbTx) -> Result<(), HostingError> {
        let existing = self.store.plugin_settings_in(tx).await?;
        if existing
            .as_ref()
            .is_some_and(|row| row.oauth_clients_configured)
        {
            return Ok(());
        }
        let now = Timestamp::now().as_microseconds();
        self.store.delete_all_mcp_oauth_clients_in(tx).await?;
        for client in &self.plugin_seed.oauth_clients {
            let id = Id::new();
            let url = normalize_oauth_client_url(&client.url).unwrap_or_else(|| client.url.clone());
            let sealed = match client.client_secret.as_deref() {
                Some(secret) => Some(
                    seal_host_oauth_client_secret(&self.key, id, secret)
                        .map_err(HostingError::Message)?,
                ),
                None => None,
            };
            self.store
                .insert_mcp_oauth_client_in(
                    tx,
                    &HostMcpOAuthClientRecord {
                        id,
                        url,
                        label: None,
                        client_id: client.client_id.clone(),
                        sealed_client_secret: sealed,
                        auth_method: client.auth_method,
                        scopes: client.scopes.clone(),
                        send_resource: client.send_resource,
                        created_at: now,
                        updated_at: now,
                    },
                )
                .await?;
        }
        self.store
            .set_oauth_clients_configured_in(tx, true, now)
            .await?;
        Ok(())
    }

    /// Resolves an OAuth client identifier to its stored row id.
    ///
    /// A `config:<index>` id names one start-up seed while the OAuth clients
    /// come from configuration; editing or deleting it first materializes the
    /// seeds so its stored row exists.
    async fn resolve_oauth_client_id_in(
        &self,
        tx: &mut DbTx,
        id: &str,
    ) -> Result<Option<Id>, HostingError> {
        if let Ok(id) = id.parse::<Id>() {
            return Ok(Some(id));
        }
        let Some(index) = id
            .strip_prefix("config:")
            .and_then(|rest| rest.parse::<usize>().ok())
        else {
            return Ok(None);
        };
        let row = self.store.plugin_settings_in(tx).await?;
        if row.as_ref().is_some_and(|row| row.oauth_clients_configured) {
            return Ok(None);
        }
        let Some(seed) = self.plugin_seed.oauth_clients.get(index) else {
            return Ok(None);
        };
        let seed_url = normalize_oauth_client_url(&seed.url).unwrap_or_else(|| seed.url.clone());
        self.ensure_oauth_clients_console_in(tx).await?;
        let records = self.store.list_mcp_oauth_clients_in(tx).await?;
        Ok(records
            .into_iter()
            .find(|record| {
                record.url == seed_url
                    || normalize_oauth_client_url(&record.url).as_deref() == Some(seed_url.as_str())
            })
            .map(|record| record.id))
    }

    /// Adds one Deployment OAuth client to the Console override.
    ///
    /// # Errors
    ///
    /// Returns a refusal unless the caller is a fresh Operator, a validation
    /// message for unusable input, or `HostError::OAuthClientUrlTaken` when
    /// another client already names the URL.
    pub async fn add_oauth_client(
        &self,
        operator: &HostAccount,
        input: AdminMcpOAuthClientInput,
    ) -> Result<AdminMcpOAuthClientView, HostingError> {
        self.require_fresh_operator(operator, "only an Operator manages Deployment plugins")
            .await?;
        let validated = validate_oauth_client_input(input, false)?;
        let mut tx = self.store.plugin_write_tx().await?;
        let row = self.store.plugin_settings_in(&mut tx).await?;
        let count = if row.as_ref().is_some_and(|row| row.oauth_clients_configured) {
            self.store.list_mcp_oauth_clients_in(&mut tx).await?.len()
        } else {
            self.plugin_seed.oauth_clients.len()
        };
        if count >= MAX_OAUTH_CLIENTS {
            return Err(HostingError::Message(format!(
                "a Deployment configures at most {MAX_OAUTH_CLIENTS} OAuth clients"
            )));
        }
        self.ensure_oauth_clients_console_in(&mut tx).await?;
        let now = Timestamp::now().as_microseconds();
        let id = Id::new();
        let sealed = match validated.client_secret.as_deref() {
            Some(secret) => Some(
                seal_host_oauth_client_secret(&self.key, id, secret)
                    .map_err(HostingError::Message)?,
            ),
            None => None,
        };
        let record = HostMcpOAuthClientRecord {
            id,
            url: validated.url,
            label: validated.label,
            client_id: validated.client_id,
            sealed_client_secret: sealed,
            auth_method: validated.auth_method,
            scopes: validated.scopes,
            send_resource: validated.send_resource,
            created_at: now,
            updated_at: now,
        };
        self.store
            .insert_mcp_oauth_client_in(&mut tx, &record)
            .await?;
        tx.commit().await.map_err(HostError::from)?;
        Ok(oauth_client_view(&record))
    }

    /// Updates one Deployment OAuth client, keeping its stored secret when the
    /// input omits one and clearing it when the client becomes public.
    ///
    /// # Errors
    ///
    /// Returns a refusal unless the caller is a fresh Operator, a validation
    /// message for unusable input, `NotFound` when the client does not exist,
    /// or `HostError::OAuthClientUrlTaken` when another client names the URL.
    pub async fn update_oauth_client(
        &self,
        operator: &HostAccount,
        id: &str,
        input: AdminMcpOAuthClientInput,
    ) -> Result<AdminMcpOAuthClientView, HostingError> {
        self.require_fresh_operator(operator, "only an Operator manages Deployment plugins")
            .await?;
        let validated = validate_oauth_client_input(input, true)?;
        let mut tx = self.store.plugin_write_tx().await?;
        let Some(id) = self.resolve_oauth_client_id_in(&mut tx, id).await? else {
            return Err(HostingError::NotFound(NO_SUCH_OAUTH_CLIENT));
        };
        let existing = self
            .store
            .list_mcp_oauth_clients_in(&mut tx)
            .await?
            .into_iter()
            .find(|record| record.id == id)
            .ok_or(HostingError::NotFound(NO_SUCH_OAUTH_CLIENT))?;
        let sealed_client_secret = if matches!(validated.auth_method, OAuthTokenAuthMethod::None) {
            None
        } else if let Some(secret) = validated.client_secret.as_deref() {
            Some(
                seal_host_oauth_client_secret(&self.key, existing.id, secret)
                    .map_err(HostingError::Message)?,
            )
        } else if let Some(sealed) = existing.sealed_client_secret.clone() {
            Some(sealed)
        } else {
            return Err(HostingError::Message(
                "a confidential OAuth client requires a client secret".to_owned(),
            ));
        };
        let updated = HostMcpOAuthClientRecord {
            id: existing.id,
            url: validated.url,
            label: validated.label,
            client_id: validated.client_id,
            sealed_client_secret,
            auth_method: validated.auth_method,
            scopes: validated.scopes,
            send_resource: validated.send_resource,
            created_at: existing.created_at,
            updated_at: Timestamp::now().as_microseconds(),
        };
        if !self
            .store
            .update_mcp_oauth_client_in(&mut tx, &updated)
            .await?
        {
            return Err(HostingError::NotFound(NO_SUCH_OAUTH_CLIENT));
        }
        tx.commit().await.map_err(HostError::from)?;
        Ok(oauth_client_view(&updated))
    }

    /// Removes one Deployment OAuth client.
    ///
    /// # Errors
    ///
    /// Returns a refusal unless the caller is a fresh Operator, or `NotFound`
    /// when the client does not exist.
    pub async fn delete_oauth_client(
        &self,
        operator: &HostAccount,
        id: &str,
    ) -> Result<(), HostingError> {
        self.require_fresh_operator(operator, "only an Operator manages Deployment plugins")
            .await?;
        let mut tx = self.store.plugin_write_tx().await?;
        let Some(id) = self.resolve_oauth_client_id_in(&mut tx, id).await? else {
            return Err(HostingError::NotFound(NO_SUCH_OAUTH_CLIENT));
        };
        if !self.store.delete_mcp_oauth_client_in(&mut tx, id).await? {
            return Err(HostingError::NotFound(NO_SUCH_OAUTH_CLIENT));
        }
        tx.commit().await.map_err(HostError::from)?;
        Ok(())
    }

    /// Drops the Console OAuth client override so the start-up clients apply
    /// again, preserving any plugin settings override.
    ///
    /// # Errors
    ///
    /// Returns a refusal unless the caller is a fresh Operator.
    pub async fn reset_oauth_clients(
        &self,
        operator: &HostAccount,
    ) -> Result<Vec<AdminMcpOAuthClientView>, HostingError> {
        self.require_fresh_operator(operator, "only an Operator manages Deployment plugins")
            .await?;
        let mut tx = self.store.plugin_write_tx().await?;
        self.store.delete_all_mcp_oauth_clients_in(&mut tx).await?;
        self.store
            .set_oauth_clients_configured_in(&mut tx, false, Timestamp::now().as_microseconds())
            .await?;
        tx.commit().await.map_err(HostError::from)?;
        self.oauth_clients_view().await
    }
}

#[cfg(test)]
mod tests {
    use neha::deployment::DeploymentMode;

    use super::*;

    #[test]
    fn plugin_sources_name_the_console_override_or_the_config_seed() {
        assert_eq!(
            PluginSources::from_row(None),
            PluginSources {
                plugins: "config",
                oauth_clients: "config",
            }
        );
        let mut row = HostPluginSettings::default();
        assert_eq!(PluginSources::from_row(Some(&row)).plugins, "config");
        row.configured = true;
        assert_eq!(
            PluginSources::from_row(Some(&row)),
            PluginSources {
                plugins: "console",
                oauth_clients: "config",
            }
        );
        row.oauth_clients_configured = true;
        assert_eq!(
            PluginSources::from_row(Some(&row)),
            PluginSources {
                plugins: "console",
                oauth_clients: "console",
            }
        );
    }

    #[test]
    fn source_prefixes_accept_repository_urls_and_refuse_local_paths_when_hosted() {
        let hosted = validate_source_prefixes(
            &[
                "https://github.com/acme/".to_owned(),
                "https://codeload.github.com/acme/".to_owned(),
                "http://127.0.0.1:8080/plugins/".to_owned(),
            ],
            false,
            DeploymentMode::Standalone,
        );
        assert!(hosted.is_ok(), "{hosted:?}");

        for source in [
            "/srv/neha-plugins/",
            "./plugins",
            "relative/dir",
            "file:///srv/neha-plugins/",
            "http://example.com/plugins/",
            "https://user:secret@example.com/plugins/",
            "https://example.com/plugins/?token=1",
            "https://example.com/plugins/#fragment",
        ] {
            let error =
                validate_source_prefixes(&[source.to_owned()], false, DeploymentMode::Standalone)
                    .expect_err("a hosted deployment refuses this source");
            assert!(
                matches!(error, HostingError::Message(ref message) if message.contains("plugins.sources")),
                "{source}: {error}"
            );
        }
    }

    #[test]
    fn local_source_prefixes_need_a_local_deployment_with_stdio_mcp() {
        let local = "/srv/neha-plugins/".to_owned();
        assert!(
            validate_source_prefixes(std::slice::from_ref(&local), true, DeploymentMode::Local)
                .is_ok()
        );
        for (allow_stdio_mcp, deployment) in [
            (true, DeploymentMode::Standalone),
            (false, DeploymentMode::Local),
            (true, DeploymentMode::Cluster),
        ] {
            let error =
                validate_source_prefixes(std::slice::from_ref(&local), allow_stdio_mcp, deployment)
                    .expect_err("a local directory prefix needs a Local deployment with stdio MCP");
            assert!(
                matches!(error, HostingError::Message(ref message) if message.contains("local directory path")),
                "{error}"
            );
        }
    }
}
