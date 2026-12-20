//! Deployment plugin settings and OAuth client administration.

use std::sync::Arc;

use neha::id::Id;
use neha::record::OAuthTokenAuthMethod;
use neha_host_api::{AdminMcpOAuthClientInput, AdminPluginIndex, AdminPluginSettings};
use neha_space::config::{
    DeploymentPluginSeed, OAuthClientConfig, PluginsConfig, PublicDirectoryKind,
};
use neha_space::seam::DeploymentPlugins as _;

use super::*;
use neha_host::test_support::plugins::{
    PluginWriteHoldOp, hold_plugin_write, stored_plugin_snapshot,
};

struct Seeded {
    hosting: Arc<Hosting>,
    operator: HostAccount,
    _directory: TempDir,
}

fn test_config(root: &std::path::Path) -> Config {
    Config {
        root: root.to_path_buf(),
        storage: Storage::Local,
        domain: DOMAIN.to_owned(),
        origin: ORIGIN.to_owned(),
        external_origin: None,
        ui: None,
        multi_space: false,
        worker_config: None,
        mailer: None,
    }
}

async fn seeded(seed: DeploymentPluginSeed) -> Seeded {
    let directory = tempfile::tempdir().expect("a temporary directory");
    let store = HostStore::open(directory.path())
        .await
        .expect("a host store");
    let operator = store
        .create_account("operator@example.com", "Operator", "unused", true, 0)
        .await
        .expect("an Operator");
    let mut hosting = Hosting::for_test(test_config(directory.path()), store);
    crate::runtime::with_control_plane_mut(&mut hosting, |cp| {
        cp.plugin_seed = seed;
    });
    Seeded {
        _directory: directory,
        hosting,
        operator,
    }
}

fn example_seed() -> DeploymentPluginSeed {
    let plugins = PluginsConfig {
        sources: vec!["https://git.example.com/".to_owned()],
        indexes: vec!["https://plugins.example.com/index.json".to_owned()],
        builtin_index: true,
        hidden_builtins: vec!["notion".to_owned()],
        trusted_indexes: vec!["https://plugins.example.com/index.json".to_owned()],
        public_directory_kind: Some(PublicDirectoryKind::IntegrationsSh),
        public_directory_url: Some("https://integrations.example.com".to_owned()),
        allow_custom_mcp_urls: false,
    };
    let oauth_clients = vec![
        OAuthClientConfig {
            url: "https://mcp.slack.com/mcp".to_owned(),
            client_id: "seed-slack".to_owned(),
            client_secret: Some("seed-secret".to_owned()),
            auth_method: OAuthTokenAuthMethod::ClientSecretBasic,
            scopes: Some("channels:read".to_owned()),
            send_resource: true,
        },
        OAuthClientConfig {
            url: "https://mcp.example.com/mcp".to_owned(),
            client_id: "seed-public".to_owned(),
            client_secret: None,
            auth_method: OAuthTokenAuthMethod::None,
            scopes: None,
            send_resource: true,
        },
    ];
    DeploymentPluginSeed {
        plugins,
        oauth_clients,
    }
}

fn oauth_input(url: &str, auth_method: &str) -> AdminMcpOAuthClientInput {
    AdminMcpOAuthClientInput {
        url: url.to_owned(),
        label: None,
        client_id: "test-client".to_owned(),
        client_secret: None,
        auth_method: auth_method.to_owned(),
        scopes: None,
        send_resource: true,
    }
}

fn secret_aad(id: Id) -> Vec<u8> {
    let mut aad = b"neha/host-mcp-oauth-client-secret/v1\0".to_vec();
    aad.extend_from_slice(id.to_string().as_bytes());
    aad
}

#[tokio::test]
async fn plugin_settings_override_snapshots_live_and_resets_preserving_oauth_override() {
    let seed = example_seed();
    let seeded = seeded(seed.clone()).await;
    let cp = &seeded.hosting.cp;
    let operator = &seeded.operator;

    let initial = cp
        .plugin_settings(operator)
        .await
        .expect("the seed settings");
    let seed_effective = initial.effective.clone();
    assert_eq!(initial.source, "config");
    assert!(seed_effective.builtin_index);
    assert_eq!(seed_effective.hidden_builtins, vec!["notion"]);
    assert_eq!(seed_effective.indexes.len(), 1);
    assert_eq!(
        seed_effective.indexes[0].base,
        "https://plugins.example.com/index.json"
    );
    assert_eq!(seed_effective.indexes[0].label, None);
    assert!(seed_effective.indexes[0].trusted);
    assert_eq!(seed_effective.sources, vec!["https://git.example.com/"]);
    assert_eq!(
        seed_effective.public_directory_kind.as_deref(),
        Some("integrations_sh")
    );
    assert_eq!(
        seed_effective.public_directory_url.as_deref(),
        Some("https://integrations.example.com")
    );
    assert!(!seed_effective.allow_custom_mcp_urls);
    assert_eq!(
        initial.builtins.len(),
        neha_space::builtin_plugins::entries().len()
    );
    assert!(
        initial
            .builtins
            .iter()
            .find(|builtin| builtin.name == "notion")
            .expect("notion")
            .hidden
    );
    assert!(
        !initial
            .builtins
            .iter()
            .find(|builtin| builtin.name == "linear")
            .expect("linear")
            .hidden
    );
    assert_eq!(
        seeded
            .hosting
            .snapshot()
            .await
            .expect("the seed snapshot")
            .plugins,
        seed.plugins
    );

    // A Console update takes effect on the very next snapshot, without
    // reopening a Space, and labels are trimmed while blank labels drop.
    let updated = cp
        .update_plugin_settings(
            operator,
            AdminPluginSettings {
                builtin_index: false,
                hidden_builtins: vec!["linear".to_owned()],
                indexes: vec![
                    AdminPluginIndex {
                        base: "https://plugins.example.com/index.json".to_owned(),
                        label: Some("  Internal  ".to_owned()),
                        trusted: true,
                    },
                    AdminPluginIndex {
                        base: "https://community.example.com/index.json".to_owned(),
                        label: Some("   ".to_owned()),
                        trusted: false,
                    },
                ],
                sources: vec!["https://git.example.com/".to_owned()],
                public_directory_kind: Some("mcp_registry".to_owned()),
                public_directory_url: Some("https://registry.example.com".to_owned()),
                allow_custom_mcp_urls: true,
            },
        )
        .await
        .expect("the Console settings");
    assert_eq!(updated.source, "console");
    assert!(!updated.effective.builtin_index);
    assert_eq!(updated.effective.hidden_builtins, vec!["linear"]);
    assert_eq!(
        updated.effective.indexes[0].label.as_deref(),
        Some("Internal")
    );
    assert_eq!(updated.effective.indexes[1].label, None);
    assert!(!updated.effective.indexes[1].trusted);
    assert!(
        updated
            .builtins
            .iter()
            .find(|builtin| builtin.name == "linear")
            .expect("linear")
            .hidden
    );
    let snapshot = seeded.hosting.snapshot().await.expect("the live snapshot");
    assert_eq!(
        snapshot.plugins,
        PluginsConfig {
            sources: vec!["https://git.example.com/".to_owned()],
            indexes: vec![
                "https://plugins.example.com".to_owned(),
                "https://community.example.com".to_owned(),
            ],
            builtin_index: false,
            hidden_builtins: vec!["linear".to_owned()],
            trusted_indexes: vec!["https://plugins.example.com".to_owned()],
            public_directory_kind: Some(PublicDirectoryKind::McpRegistry),
            public_directory_url: Some("https://registry.example.com".to_owned()),
            allow_custom_mcp_urls: true,
        }
    );
    assert_eq!(snapshot.oauth_clients, seed.oauth_clients);

    let mut invalid_kind = updated.effective.clone();
    invalid_kind.public_directory_kind = Some("bogus".to_owned());
    let error = cp
        .update_plugin_settings(operator, invalid_kind)
        .await
        .expect_err("an unknown public directory kind");
    assert!(
        matches!(
            error,
            neha_host::HostingError::Message(ref message)
                if message.contains("integrations_sh") && message.contains("mcp_registry")
        ),
        "{error}"
    );
    let mut invalid_label = updated.effective.clone();
    invalid_label.indexes[0].label = Some("x".repeat(65));
    let error = cp
        .update_plugin_settings(operator, invalid_label)
        .await
        .expect_err("an overlong label");
    assert!(
        matches!(error, neha_host::HostingError::Message(ref message) if message.contains("64")),
        "{error}"
    );

    // Adding an OAuth client sets the independent OAuth override; resetting
    // plugin settings returns them to the seed while that override survives.
    let added = cp
        .add_oauth_client(
            operator,
            AdminMcpOAuthClientInput {
                client_secret: Some("secret".to_owned()),
                auth_method: "client_secret_basic".to_owned(),
                ..oauth_input(
                    "https://mcp.calendar.example.com/mcp",
                    "client_secret_basic",
                )
            },
        )
        .await
        .expect("an added client");
    assert_eq!(added.source, "console");
    assert_eq!(
        cp.plugin_settings(operator)
            .await
            .expect("plugin settings after an OAuth add")
            .source,
        "console",
        "adding an OAuth client must not clear the plugin override"
    );

    let reset = cp
        .reset_plugin_settings(operator)
        .await
        .expect("the plugin reset");
    assert_eq!(reset.source, "config");
    assert_eq!(
        serde_json::to_value(&reset.effective).expect("the reset settings"),
        serde_json::to_value(&seed_effective).expect("the seed settings")
    );
    let snapshot = seeded.hosting.snapshot().await.expect("the reset snapshot");
    assert_eq!(snapshot.plugins, seed.plugins);
    assert_eq!(snapshot.oauth_clients.len(), 3);
    assert!(snapshot.oauth_clients.iter().any(|client| client.url
        == "https://mcp.calendar.example.com/mcp"
        && client.client_secret.as_deref() == Some("secret")));

    // The symmetric case: resetting OAuth clients restores the seed clients
    // while a plugin override survives.
    let plugin_override = AdminPluginSettings {
        builtin_index: false,
        hidden_builtins: vec!["notion".to_owned()],
        indexes: vec![AdminPluginIndex {
            base: "https://plugins.example.com/index.json".to_owned(),
            label: None,
            trusted: false,
        }],
        sources: Vec::new(),
        public_directory_kind: None,
        public_directory_url: None,
        allow_custom_mcp_urls: false,
    };
    let plugin_view = cp
        .update_plugin_settings(operator, plugin_override)
        .await
        .expect("the plugin override");
    assert_eq!(plugin_view.source, "console");
    let restored = cp
        .reset_oauth_clients(operator)
        .await
        .expect("the OAuth reset");
    assert_eq!(restored.len(), 2);
    assert_eq!(restored[0].id, "config:0");
    assert_eq!(restored[1].id, "config:1");
    assert!(restored.iter().all(|client| client.source == "config"));
    assert_eq!(
        cp.plugin_settings(operator)
            .await
            .expect("plugin settings after an OAuth reset")
            .source,
        "console",
        "resetting OAuth clients must not clear the plugin override"
    );
    let snapshot = seeded
        .hosting
        .snapshot()
        .await
        .expect("the symmetric reset snapshot");
    assert_eq!(snapshot.oauth_clients, seed.oauth_clients);
    assert_eq!(
        snapshot.plugins,
        PluginsConfig {
            sources: Vec::new(),
            indexes: vec!["https://plugins.example.com".to_owned()],
            builtin_index: false,
            hidden_builtins: vec!["notion".to_owned()],
            trusted_indexes: Vec::new(),
            public_directory_kind: None,
            public_directory_url: None,
            allow_custom_mcp_urls: false,
        }
    );

    // With no OAuth override left, resetting plugin settings clears the
    // plugin override and both families follow the seed again.
    let final_reset = cp
        .reset_plugin_settings(operator)
        .await
        .expect("the final plugin reset");
    assert_eq!(final_reset.source, "config");
    assert_eq!(
        serde_json::to_value(&final_reset.effective).expect("the reset settings"),
        serde_json::to_value(&seed_effective).expect("the seed settings")
    );
    assert_eq!(
        seeded
            .hosting
            .snapshot()
            .await
            .expect("the final snapshot")
            .oauth_clients,
        seed.oauth_clients
    );
}

#[tokio::test]
async fn plugin_and_oauth_mutations_serialize_without_leaving_a_stale_override() {
    let seed = example_seed();
    let seeded = seeded(seed.clone()).await;
    let cp = &seeded.hosting.cp;
    let operator = &seeded.operator;

    // A plugin update that starts while an OAuth reset is in flight must not
    // carry the pre-reset `oauth_clients_configured = true` into its write.
    cp.add_oauth_client(
        operator,
        AdminMcpOAuthClientInput {
            client_secret: Some("secret".to_owned()),
            auth_method: "client_secret_basic".to_owned(),
            ..oauth_input(
                "https://mcp.calendar.example.com/mcp",
                "client_secret_basic",
            )
        },
    )
    .await
    .expect("an added OAuth client");
    let hold = hold_plugin_write(&cp.store, PluginWriteHoldOp::OAuthReset)
        .await
        .expect("the in-flight OAuth reset");
    let hosting = seeded.hosting.clone();
    let account = operator.clone();
    let mut update = tokio::spawn(async move {
        hosting
            .cp
            .update_plugin_settings(
                &account,
                AdminPluginSettings {
                    builtin_index: false,
                    hidden_builtins: vec!["linear".to_owned()],
                    indexes: Vec::new(),
                    sources: Vec::new(),
                    public_directory_kind: None,
                    public_directory_url: None,
                    allow_custom_mcp_urls: false,
                },
            )
            .await
    });
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(100), &mut update)
            .await
            .is_err(),
        "update_plugin_settings must wait for the open plugin write transaction"
    );
    hold.commit().await.expect("the OAuth reset commit");
    let updated = tokio::time::timeout(std::time::Duration::from_secs(5), update)
        .await
        .expect("update_plugin_settings completes after the commit")
        .expect("the update task")
        .expect("the plugin update");
    assert_eq!(updated.source, "console");
    assert!(!updated.effective.builtin_index);
    let snapshot = seeded.hosting.snapshot().await.expect("the snapshot");
    assert_eq!(
        snapshot.oauth_clients, seed.oauth_clients,
        "a plugin update must not resurrect the stale OAuth override flag"
    );
    assert!(!snapshot.plugins.builtin_index);
    assert_eq!(snapshot.plugins.hidden_builtins, vec!["linear".to_owned()]);
    assert!(!snapshot.plugins.allow_custom_mcp_urls);
    let stored = stored_plugin_snapshot(&cp.store)
        .await
        .expect("the store snapshot");
    let row = stored.settings.expect("the settings row");
    assert!(row.configured);
    assert!(!row.oauth_clients_configured);
    assert!(
        stored.oauth_clients.is_empty(),
        "the OAuth reset must not leave orphan client rows"
    );
    let clients = cp.oauth_clients(operator).await.expect("the OAuth clients");
    assert_eq!(clients.len(), 2);
    assert_eq!(clients[0].id, "config:0");
    assert_eq!(clients[1].id, "config:1");

    // The symmetric case: an OAuth reset that starts while a plugin save is in
    // flight waits for that transaction and then clears only its own family.
    cp.add_oauth_client(
        operator,
        AdminMcpOAuthClientInput {
            client_secret: Some("secret-2".to_owned()),
            auth_method: "client_secret_basic".to_owned(),
            ..oauth_input(
                "https://mcp.calendar.example.com/mcp",
                "client_secret_basic",
            )
        },
    )
    .await
    .expect("another OAuth override");

    // Hold the plugin write transaction open with a plugin override in
    // progress, then start an OAuth reset. The reset must wait for the
    // transaction and then clear only its own family.
    let hold = hold_plugin_write(&cp.store, PluginWriteHoldOp::SavePluginOverride)
        .await
        .expect("the in-flight plugin override");
    let hosting = seeded.hosting.clone();
    let account = operator.clone();
    let mut reset = tokio::spawn(async move { hosting.cp.reset_oauth_clients(&account).await });
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(100), &mut reset)
            .await
            .is_err(),
        "reset_oauth_clients must wait for the open plugin write transaction"
    );
    hold.commit().await.expect("the plugin override commit");
    let restored = tokio::time::timeout(std::time::Duration::from_secs(5), reset)
        .await
        .expect("reset_oauth_clients completes after the commit")
        .expect("the reset task")
        .expect("the OAuth reset");
    assert_eq!(restored.len(), 2);
    assert_eq!(restored[0].id, "config:0");
    assert_eq!(restored[1].id, "config:1");
    assert!(restored.iter().all(|client| client.source == "config"));

    // Final state: the plugin override survives, the OAuth override is gone,
    // and no orphaned client rows remain.
    let snapshot = seeded.hosting.snapshot().await.expect("the snapshot");
    assert_eq!(snapshot.oauth_clients, seed.oauth_clients);
    let settings = cp
        .plugin_settings(operator)
        .await
        .expect("the plugin settings");
    assert_eq!(settings.source, "console");
    let stored = stored_plugin_snapshot(&cp.store)
        .await
        .expect("the store snapshot");
    let row = stored.settings.expect("the settings row");
    assert!(row.configured);
    assert!(!row.oauth_clients_configured);
    assert!(
        stored.oauth_clients.is_empty(),
        "reset must not leave orphan client rows"
    );

    // The inverse concurrent order: a plugin update and an OAuth reset started
    // together leave both families consistent whichever wins the lock.
    cp.add_oauth_client(
        operator,
        AdminMcpOAuthClientInput {
            client_secret: Some("secret-3".to_owned()),
            auth_method: "client_secret_basic".to_owned(),
            ..oauth_input("https://mcp.other.example.com/mcp", "client_secret_basic")
        },
    )
    .await
    .expect("a third OAuth override");
    let (updated, reset) = tokio::join!(
        cp.update_plugin_settings(
            operator,
            AdminPluginSettings {
                builtin_index: false,
                hidden_builtins: vec!["linear".to_owned()],
                indexes: Vec::new(),
                sources: Vec::new(),
                public_directory_kind: None,
                public_directory_url: None,
                allow_custom_mcp_urls: false,
            },
        ),
        cp.reset_oauth_clients(operator)
    );
    let updated = updated.expect("the concurrent plugin update");
    let reset = reset.expect("the concurrent OAuth reset");
    assert_eq!(updated.source, "console");
    assert_eq!(reset.len(), 2);
    assert!(reset.iter().all(|client| client.id.starts_with("config:")));
    let snapshot = seeded
        .hosting
        .snapshot()
        .await
        .expect("the concurrent snapshot");
    assert_eq!(snapshot.oauth_clients, seed.oauth_clients);
    assert!(!snapshot.plugins.builtin_index);
    assert_eq!(snapshot.plugins.hidden_builtins, vec!["linear".to_owned()]);
    assert!(!snapshot.plugins.allow_custom_mcp_urls);
    let stored = stored_plugin_snapshot(&cp.store)
        .await
        .expect("the final store snapshot");
    let row = stored.settings.expect("the final settings row");
    assert!(row.configured);
    assert!(!row.oauth_clients_configured);
    assert!(stored.oauth_clients.is_empty());
}

#[tokio::test]
async fn oauth_client_override_materializes_seeds_and_keeps_omitted_secrets() {
    let seed = example_seed();
    let seeded = seeded(seed.clone()).await;
    let cp = &seeded.hosting.cp;
    let operator = &seeded.operator;

    let clients = cp.oauth_clients(operator).await.expect("the seed clients");
    assert_eq!(clients.len(), 2);
    assert_eq!(clients[0].id, "config:0");
    assert_eq!(clients[0].url, "https://mcp.slack.com/mcp");
    assert_eq!(clients[0].label, None);
    assert_eq!(clients[0].client_id, "seed-slack");
    assert!(clients[0].has_secret);
    assert_eq!(clients[0].auth_method, "client_secret_basic");
    assert_eq!(clients[0].scopes.as_deref(), Some("channels:read"));
    assert!(clients[0].send_resource);
    assert_eq!(clients[0].source, "config");
    assert_eq!((clients[0].created_at, clients[0].updated_at), (0, 0));
    assert_eq!(clients[1].id, "config:1");
    assert_eq!(clients[1].url, "https://mcp.example.com/mcp");
    assert_eq!(clients[1].client_id, "seed-public");
    assert!(!clients[1].has_secret);
    assert_eq!(clients[1].auth_method, "none");
    assert_eq!(clients[1].source, "config");
    assert!(
        stored_plugin_snapshot(&cp.store)
            .await
            .expect("the store snapshot")
            .settings
            .is_none(),
        "reading the config clients must not materialize them"
    );

    // Updating a synthetic config id snapshots every seed into the Console
    // override, keeps the omitted secret, and leaves the other seed intact.
    let mut update = oauth_input("https://mcp.slack.com/mcp", "client_secret_post");
    update.label = Some("  Slack  ".to_owned());
    update.client_id = "console-slack".to_owned();
    update.scopes = Some("   ".to_owned());
    update.send_resource = false;
    let updated = cp
        .update_oauth_client(operator, "config:0", update)
        .await
        .expect("the updated client");
    let stored_id: Id = updated.id.parse().expect("a stored client id");
    assert_eq!(updated.label.as_deref(), Some("Slack"));
    assert_eq!(updated.client_id, "console-slack");
    assert!(updated.has_secret);
    assert_eq!(updated.auth_method, "client_secret_post");
    assert_eq!(updated.scopes, None);
    assert!(!updated.send_resource);
    assert_eq!(updated.source, "console");

    let clients = cp
        .oauth_clients(operator)
        .await
        .expect("the console clients");
    assert_eq!(clients.len(), 2);
    let public = clients
        .iter()
        .find(|client| client.url == "https://mcp.example.com/mcp")
        .expect("the other seed");
    assert_eq!(public.client_id, "seed-public");
    assert!(!public.has_secret);
    assert_eq!(public.auth_method, "none");
    assert_eq!(public.source, "console");
    assert_ne!(public.id, "config:1");

    let snapshot = seeded.hosting.snapshot().await.expect("the live snapshot");
    assert_eq!(snapshot.plugins, seed.plugins);
    let slack = snapshot
        .oauth_clients
        .iter()
        .find(|client| client.url == "https://mcp.slack.com/mcp")
        .expect("the slack client");
    assert_eq!(slack.client_secret.as_deref(), Some("seed-secret"));
    assert_eq!(slack.client_id, "console-slack");
    assert_eq!(slack.auth_method, OAuthTokenAuthMethod::ClientSecretPost);
    assert_eq!(slack.scopes, None);
    assert!(!slack.send_resource);

    let stored = stored_plugin_snapshot(&cp.store)
        .await
        .expect("the stored clients");
    let record = stored
        .oauth_clients
        .into_iter()
        .find(|record| record.id == stored_id)
        .expect("the stored slack client");
    let sealed = record.sealed_client_secret.expect("a sealed client secret");
    assert_ne!(sealed, b"seed-secret");
    assert_eq!(
        neha_crypto::crypto::open(&seeded.hosting.cp.key, &sealed, &secret_aad(stored_id))
            .expect("the sealed secret opens"),
        b"seed-secret"
    );

    // A materialized client no longer answers to its synthetic config id.
    let error = cp
        .delete_oauth_client(operator, "config:0")
        .await
        .expect_err("a stale synthetic id");
    assert!(
        matches!(error, neha_host::HostingError::NotFound(_)),
        "{error}"
    );
}

#[tokio::test]
async fn creating_and_updating_oauth_clients_seals_secrets_and_clears_them_for_public_clients() {
    let seeded = seeded(DeploymentPluginSeed::default()).await;
    let cp = &seeded.hosting.cp;
    let operator = &seeded.operator;

    let mut public_with_secret = oauth_input("https://mcp.public.example.com/mcp", "none");
    public_with_secret.client_secret = Some("secret".to_owned());
    let error = cp
        .add_oauth_client(operator, public_with_secret)
        .await
        .expect_err("a public client with a secret");
    assert!(
        matches!(
            error,
            neha_host::HostingError::Message(ref message)
                if message.contains("public OAuth client cannot carry a client secret")
        ),
        "{error}"
    );
    let error = cp
        .add_oauth_client(
            operator,
            oauth_input("https://mcp.conf.example.com/mcp", "client_secret_basic"),
        )
        .await
        .expect_err("a confidential client without a secret");
    assert!(
        matches!(
            error,
            neha_host::HostingError::Message(ref message)
                if message.contains("confidential OAuth client requires a client secret")
        ),
        "{error}"
    );

    let mut input = oauth_input(
        "https://mcp.calendar.example.com/mcp",
        "client_secret_basic",
    );
    input.label = Some("  Calendar  ".to_owned());
    input.client_id = "calendar-client".to_owned();
    input.client_secret = Some("  top-secret  ".to_owned());
    input.scopes = Some("  read:all  ".to_owned());
    let created = cp
        .add_oauth_client(operator, input)
        .await
        .expect("a confidential client");
    let created_id: Id = created.id.parse().expect("a client id");
    assert!(created.has_secret);
    assert_eq!(created.label.as_deref(), Some("Calendar"));
    assert_eq!(created.client_id, "calendar-client");
    assert_eq!(created.auth_method, "client_secret_basic");
    assert_eq!(created.scopes.as_deref(), Some("read:all"));
    assert_eq!(created.source, "console");
    assert!(created.created_at > 0);
    assert_eq!(created.created_at, created.updated_at);
    let serialized = serde_json::to_value(&created).expect("the Console view");
    assert_eq!(serialized["has_secret"], json!(true));
    assert!(
        serialized.get("client_secret").is_none(),
        "the Console view must never carry the secret: {serialized}"
    );

    let records = stored_plugin_snapshot(&cp.store)
        .await
        .expect("the stored clients")
        .oauth_clients;
    let sealed = records[0]
        .sealed_client_secret
        .clone()
        .expect("a sealed client secret");
    assert_ne!(sealed, b"top-secret");
    let aad = secret_aad(created_id);
    assert_eq!(
        neha_crypto::crypto::open(&seeded.hosting.cp.key, &sealed, &aad)
            .expect("the sealed secret opens with the client's AAD"),
        b"  top-secret  ",
        "a client secret is opaque bytes, so its surrounding spaces stay part of it"
    );
    assert!(
        neha_crypto::crypto::open(&seeded.hosting.cp.key, &sealed, b"wrong aad").is_err(),
        "the secret is bound to its client id"
    );

    // Omitting the secret on an update keeps the stored sealed value.
    let updated = cp
        .update_oauth_client(
            operator,
            &created.id,
            AdminMcpOAuthClientInput {
                url: "https://mcp.calendar.example.com/mcp".to_owned(),
                label: None,
                client_id: "calendar-client-2".to_owned(),
                client_secret: None,
                auth_method: "client_secret_post".to_owned(),
                scopes: Some(String::new()),
                send_resource: false,
            },
        )
        .await
        .expect("the update");
    assert_eq!(updated.client_id, "calendar-client-2");
    assert_eq!(updated.auth_method, "client_secret_post");
    assert_eq!(updated.scopes, None);
    assert!(updated.has_secret);
    assert_eq!(updated.created_at, created.created_at);
    let records = stored_plugin_snapshot(&cp.store)
        .await
        .expect("the updated clients")
        .oauth_clients;
    assert_eq!(
        records[0].sealed_client_secret.as_deref(),
        Some(sealed.as_slice()),
        "omitting the secret keeps the stored sealed value"
    );
    let snapshot = seeded.hosting.snapshot().await.expect("the live snapshot");
    assert_eq!(
        snapshot.oauth_clients[0].client_secret.as_deref(),
        Some("  top-secret  ")
    );

    // Switching to a public client clears the stored secret.
    let public = cp
        .update_oauth_client(
            operator,
            &created.id,
            AdminMcpOAuthClientInput {
                url: "https://mcp.calendar.example.com/mcp".to_owned(),
                label: None,
                client_id: "calendar-client-2".to_owned(),
                client_secret: Some(String::new()),
                auth_method: "none".to_owned(),
                scopes: None,
                send_resource: true,
            },
        )
        .await
        .expect("a public client");
    assert!(!public.has_secret);
    assert_eq!(public.auth_method, "none");
    assert!(
        stored_plugin_snapshot(&cp.store)
            .await
            .expect("the stored clients")
            .oauth_clients[0]
            .sealed_client_secret
            .is_none()
    );
    assert_eq!(
        seeded
            .hosting
            .snapshot()
            .await
            .expect("the live snapshot")
            .oauth_clients[0]
            .client_secret,
        None
    );

    // A confidential client cannot be restored without a secret.
    let error = cp
        .update_oauth_client(
            operator,
            &created.id,
            oauth_input(
                "https://mcp.calendar.example.com/mcp",
                "client_secret_basic",
            ),
        )
        .await
        .expect_err("a confidential client without a secret");
    assert!(
        matches!(
            error,
            neha_host::HostingError::Message(ref message)
                if message.contains("confidential OAuth client requires a client secret")
        ),
        "{error}"
    );

    // A duplicate URL is a conflict the route maps to HTTP 409, including a
    // differently spelled URL that canonicalizes to the same server.
    cp.add_oauth_client(
        operator,
        oauth_input("https://mcp.other.example.com/mcp", "none"),
    )
    .await
    .expect("another client");
    let duplicate = cp
        .add_oauth_client(
            operator,
            oauth_input("https://MCP.OTHER.EXAMPLE.COM/mcp/", "none"),
        )
        .await
        .expect_err("a duplicate client url");
    assert!(
        matches!(
            duplicate,
            neha_host::HostingError::Host(neha_host::HostError::OAuthClientUrlTaken)
        ),
        "{duplicate:?}"
    );
    let api_error: neha_host::control_plane::routes::HostApiError = duplicate.into();
    let (status, body) = api_error.into_test_body();
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["code"], json!("oauth_client_url_taken"));
    assert_eq!(
        body["message"],
        json!("another Deployment OAuth client already names this URL")
    );
}

#[tokio::test]
async fn deleting_last_oauth_client_does_not_resurrect_seeds_until_reset() {
    let seed = example_seed();
    let seeded = seeded(seed.clone()).await;
    let cp = &seeded.hosting.cp;
    let operator = &seeded.operator;

    // Keep a plugin override in place to prove the OAuth reset preserves it.
    cp.update_plugin_settings(
        operator,
        AdminPluginSettings {
            builtin_index: false,
            hidden_builtins: vec!["linear".to_owned()],
            indexes: Vec::new(),
            sources: Vec::new(),
            public_directory_kind: None,
            public_directory_url: None,
            allow_custom_mcp_urls: true,
        },
    )
    .await
    .expect("the plugin override");

    cp.delete_oauth_client(operator, "config:0")
        .await
        .expect("deleting a seed client materializes then deletes it");
    let clients = cp
        .oauth_clients(operator)
        .await
        .expect("the remaining client");
    assert_eq!(clients.len(), 1);
    assert_eq!(clients[0].url, "https://mcp.example.com/mcp");

    let last_id = clients[0].id.clone();
    cp.delete_oauth_client(operator, &last_id)
        .await
        .expect("deleting the last client");
    assert!(
        cp.oauth_clients(operator)
            .await
            .expect("an empty client list")
            .is_empty()
    );
    assert!(
        seeded
            .hosting
            .snapshot()
            .await
            .expect("the empty snapshot")
            .oauth_clients
            .is_empty(),
        "deleting every client must not resurrect the seed clients"
    );
    let error = cp
        .delete_oauth_client(operator, &last_id)
        .await
        .expect_err("deleting a missing client");
    assert!(
        matches!(error, neha_host::HostingError::NotFound(_)),
        "{error}"
    );

    let restored = cp
        .reset_oauth_clients(operator)
        .await
        .expect("the OAuth reset");
    assert_eq!(restored.len(), 2);
    assert_eq!(restored[0].id, "config:0");
    assert_eq!(restored[1].id, "config:1");
    assert!(restored.iter().all(|client| client.source == "config"));
    assert_eq!(
        seeded
            .hosting
            .snapshot()
            .await
            .expect("the restored snapshot")
            .oauth_clients,
        seed.oauth_clients
    );
    let settings = cp
        .plugin_settings(operator)
        .await
        .expect("plugin settings after the OAuth reset");
    assert_eq!(
        settings.source, "console",
        "resetting OAuth clients must preserve the plugin override"
    );
    assert!(!settings.effective.builtin_index);
}

#[tokio::test]
async fn admin_plugin_and_oauth_routes_round_trip_for_hosted_operator() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;

    let plugins = fixture
        .get("/api/host/admin/plugins", DOMAIN, Some(&root_cookie))
        .await;
    assert_eq!(plugins.status(), StatusCode::OK);
    let plugins: Value = plugins.json().await.expect("admin plugin settings");
    assert_eq!(plugins["source"], json!("config"));
    assert_eq!(plugins["effective"]["builtin_index"], json!(true));
    assert_eq!(plugins["effective"]["allow_custom_mcp_urls"], json!(true));
    assert!(
        plugins["effective"]["indexes"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        plugins["builtins"].as_array().unwrap().len(),
        neha_space::builtin_plugins::entries().len()
    );

    let updated = fixture
        .patch(
            "/api/host/admin/plugins",
            DOMAIN,
            Some(&root_cookie),
            json!({
                "builtin_index": false,
                "hidden_builtins": ["linear"],
                "indexes": [{
                    "base": "https://plugins.example.com/index.json",
                    "label": "Internal",
                    "trusted": true,
                }],
                "sources": ["https://git.example.com/"],
                "public_directory_kind": "integrations_sh",
                "public_directory_url": "https://integrations.example.com",
                "allow_custom_mcp_urls": false,
            }),
        )
        .await;
    let status = updated.status();
    let body = updated.text().await.expect("the update answer");
    assert_eq!(status, StatusCode::OK, "{body}");
    let updated: Value = serde_json::from_str(&body).expect("the plugin view");
    assert_eq!(updated["source"], json!("console"));
    assert_eq!(updated["effective"]["builtin_index"], json!(false));
    assert_eq!(updated["effective"]["hidden_builtins"], json!(["linear"]));
    assert_eq!(
        updated["effective"]["indexes"][0]["label"],
        json!("Internal")
    );
    assert_eq!(
        updated["effective"]["public_directory_kind"],
        json!("integrations_sh")
    );
    assert_eq!(updated["effective"]["allow_custom_mcp_urls"], json!(false));

    let reset = fixture
        .post(
            "/api/host/admin/plugins/reset",
            DOMAIN,
            Some(&root_cookie),
            json!({}),
        )
        .await;
    assert_eq!(reset.status(), StatusCode::OK);
    let reset: Value = reset.json().await.expect("the reset plugin view");
    assert_eq!(reset["source"], json!("config"));

    // Origin enforcement and Operator-only access on the new family.
    for origin in [None, Some("https://evil.test")] {
        let mut request = fixture
            .client
            .post(format!("{}/api/host/admin/plugins/reset", fixture.base))
            .header(reqwest::header::HOST, DOMAIN)
            .header(reqwest::header::COOKIE, &root_cookie)
            .json(&json!({}));
        if let Some(origin) = origin {
            request = request.header(reqwest::header::ORIGIN, origin);
        }
        let refused = request.send().await.expect("a response");
        assert_eq!(refused.status(), StatusCode::FORBIDDEN);
    }
    let (_member, member_cookie) = fixture.account_cookie("member@example.com", 0).await;
    for path in ["/api/host/admin/plugins", "/api/host/admin/oauth-clients"] {
        let refused = fixture.get(path, DOMAIN, Some(&member_cookie)).await;
        assert_eq!(refused.status(), StatusCode::FORBIDDEN, "{path}");
    }
    let refused = fixture
        .post(
            "/api/host/admin/oauth-clients/reset",
            DOMAIN,
            Some(&member_cookie),
            json!({}),
        )
        .await;
    assert_eq!(refused.status(), StatusCode::FORBIDDEN);

    let listed = fixture
        .get("/api/host/admin/oauth-clients", DOMAIN, Some(&root_cookie))
        .await;
    assert_eq!(listed.status(), StatusCode::OK);
    let listed: Value = listed.json().await.expect("the empty client list");
    assert_eq!(listed, json!([]));

    let created = fixture
        .post(
            "/api/host/admin/oauth-clients",
            DOMAIN,
            Some(&root_cookie),
            json!({
                "url": "https://mcp.calendar.example.com/mcp",
                "label": "Calendar",
                "client_id": "calendar-client",
                "client_secret": "route-secret",
                "auth_method": "client_secret_basic",
                "scopes": "read:all",
                "send_resource": true,
            }),
        )
        .await;
    assert_eq!(created.status(), StatusCode::OK);
    let created: Value = created.json().await.expect("the created client");
    assert_eq!(created["has_secret"], json!(true));
    assert_eq!(created["source"], json!("console"));
    assert!(created.get("client_secret").is_none());
    let client_id = created["id"].as_str().expect("a client id").to_owned();
    let parsed_id: Id = client_id.parse().expect("a client Id");
    let record = stored_plugin_snapshot(&fixture._running.hosting.cp.store)
        .await
        .expect("the stored clients")
        .oauth_clients
        .into_iter()
        .find(|record| record.id == parsed_id)
        .expect("the created record");
    let sealed = record.sealed_client_secret.expect("a sealed client secret");
    assert_ne!(sealed, b"route-secret");
    assert_eq!(
        neha_crypto::crypto::open(
            &fixture._running.hosting.cp.key,
            &sealed,
            &secret_aad(parsed_id)
        )
        .expect("the sealed secret opens"),
        b"route-secret"
    );

    let duplicate = fixture
        .post(
            "/api/host/admin/oauth-clients",
            DOMAIN,
            Some(&root_cookie),
            json!({
                "url": "https://MCP.CALENDAR.EXAMPLE.COM/mcp/",
                "client_id": "other",
                "auth_method": "none",
                "send_resource": true,
            }),
        )
        .await;
    assert_eq!(duplicate.status(), StatusCode::CONFLICT);
    let duplicate: Value = duplicate.json().await.expect("the conflict body");
    assert_eq!(duplicate["code"], json!("oauth_client_url_taken"));
    assert_eq!(
        duplicate["message"],
        json!("another Deployment OAuth client already names this URL")
    );

    let patched = fixture
        .patch(
            &format!("/api/host/admin/oauth-clients/{client_id}"),
            DOMAIN,
            Some(&root_cookie),
            json!({
                "url": "https://mcp.calendar.example.com/mcp",
                "label": "Calendar 2",
                "client_id": "calendar-client-2",
                "auth_method": "client_secret_post",
                "scopes": "read:all",
                "send_resource": false,
            }),
        )
        .await;
    assert_eq!(patched.status(), StatusCode::OK);
    let patched: Value = patched.json().await.expect("the updated client");
    assert_eq!(patched["has_secret"], json!(true));
    assert_eq!(patched["client_id"], json!("calendar-client-2"));
    assert_eq!(patched["auth_method"], json!("client_secret_post"));
    assert_eq!(patched["send_resource"], json!(false));

    let deleted = fixture
        .delete(
            &format!("/api/host/admin/oauth-clients/{client_id}"),
            DOMAIN,
            Some(&root_cookie),
        )
        .await;
    assert_eq!(deleted.status(), StatusCode::NO_CONTENT);
    let listed = fixture
        .get("/api/host/admin/oauth-clients", DOMAIN, Some(&root_cookie))
        .await;
    let listed: Value = listed.json().await.expect("the emptied client list");
    assert_eq!(listed, json!([]));
    let missing = fixture
        .delete(
            &format!("/api/host/admin/oauth-clients/{client_id}"),
            DOMAIN,
            Some(&root_cookie),
        )
        .await;
    assert_eq!(missing.status(), StatusCode::NOT_FOUND);
    let missing: Value = missing.json().await.expect("the not-found body");
    assert_eq!(missing["code"], json!("not_found"));

    let reset = fixture
        .post(
            "/api/host/admin/oauth-clients/reset",
            DOMAIN,
            Some(&root_cookie),
            json!({}),
        )
        .await;
    assert_eq!(reset.status(), StatusCode::OK);
    let reset: Value = reset.json().await.expect("the reset client list");
    assert_eq!(reset, json!([]));
}

#[cfg(feature = "postgres")]
#[tokio::test]
async fn postgres_plugin_settings_and_oauth_clients_are_atomic_and_secret_safe() {
    let Some(url) = neha_record_sql::postgres::test_database_url() else {
        eprintln!("skipping PostgreSQL plugin settings test: NEHA_TEST_DATABASE_URL is not set");
        return;
    };
    let (pool, schema) = crate::postgres::test_pool(&url).await.unwrap();
    let store = neha_host::HostStore::open_postgres((*pool).clone())
        .await
        .unwrap();
    let operator = store
        .create_account("operator@example.com", "Operator", "unused", true, 0)
        .await
        .unwrap();
    let directory = tempfile::tempdir().unwrap();
    let seed = example_seed();
    let mut hosting = Hosting::for_test(test_config(directory.path()), store);
    crate::runtime::with_control_plane_mut(&mut hosting, |cp| {
        cp.plugin_seed = seed.clone();
    });
    let cp = &hosting.cp;

    // A PostgreSQL BYTEA secret round-trips with opaque whitespace and the
    // Console view never carries it.
    let mut input = oauth_input("https://mcp.pg.example.com/mcp", "client_secret_basic");
    input.client_secret = Some("  pg-secret  ".to_owned());
    let created = cp
        .add_oauth_client(&operator, input)
        .await
        .expect("a PostgreSQL OAuth client");
    assert!(created.has_secret);
    let serialized = serde_json::to_value(&created).unwrap();
    assert!(serialized.get("client_secret").is_none());
    let snapshot = hosting.snapshot().await.expect("the PostgreSQL snapshot");
    let pg_client = snapshot
        .oauth_clients
        .iter()
        .find(|client| client.url == "https://mcp.pg.example.com/mcp")
        .expect("the PostgreSQL client");
    assert_eq!(pg_client.client_secret.as_deref(), Some("  pg-secret  "));

    // A differently spelled URL canonicalizes to one client and conflicts.
    let duplicate = cp
        .add_oauth_client(
            &operator,
            oauth_input("https://MCP.PG.EXAMPLE.COM/mcp/", "none"),
        )
        .await
        .expect_err("a duplicate PostgreSQL client URL");
    assert!(
        matches!(
            duplicate,
            neha_host::HostingError::Host(neha_host::HostError::OAuthClientUrlTaken)
        ),
        "{duplicate:?}"
    );

    // A concurrent plugin update and OAuth reset serialize in PostgreSQL:
    // neither family loses the other, and no stale true flag resurrects the
    // reset OAuth override.
    let (updated, restored) = tokio::join!(
        cp.update_plugin_settings(
            &operator,
            AdminPluginSettings {
                builtin_index: false,
                hidden_builtins: vec!["linear".to_owned()],
                indexes: Vec::new(),
                sources: Vec::new(),
                public_directory_kind: None,
                public_directory_url: None,
                allow_custom_mcp_urls: false,
            },
        ),
        cp.reset_oauth_clients(&operator)
    );
    updated.expect("the concurrent PostgreSQL plugin update");
    restored.expect("the concurrent PostgreSQL OAuth reset");
    let snapshot = hosting
        .snapshot()
        .await
        .expect("the final PostgreSQL snapshot");
    assert_eq!(snapshot.oauth_clients, seed.oauth_clients);
    assert!(!snapshot.plugins.builtin_index);
    assert_eq!(snapshot.plugins.hidden_builtins, vec!["linear".to_owned()]);
    assert!(!snapshot.plugins.allow_custom_mcp_urls);
    let stored = stored_plugin_snapshot(&cp.store)
        .await
        .expect("the PostgreSQL store snapshot");
    let row = stored.settings.expect("the PostgreSQL settings row");
    assert!(row.configured);
    assert!(!row.oauth_clients_configured);
    assert!(stored.oauth_clients.is_empty());

    pool.close().await;
    neha_record_sql::postgres::drop_test_schema(&url, &schema)
        .await
        .unwrap();
}

#[tokio::test]
async fn hosted_plugin_settings_refuse_local_sources_and_name_the_effective_source() {
    let Seeded {
        _directory,
        mut hosting,
        operator,
    } = seeded(example_seed()).await;
    let initial = hosting.cp.plugin_sources().await.expect("plugin sources");
    assert_eq!(initial.plugins, "config");
    assert_eq!(initial.oauth_clients, "config");

    crate::runtime::with_control_plane_mut(&mut hosting, |cp| {
        cp.policy.security.allow_stdio_mcp = false;
    });
    let cp = &hosting.cp;
    let refused = cp
        .update_plugin_settings(
            &operator,
            AdminPluginSettings {
                builtin_index: true,
                hidden_builtins: Vec::new(),
                indexes: Vec::new(),
                sources: vec!["/srv/neha-plugins/".to_owned()],
                public_directory_kind: None,
                public_directory_url: None,
                allow_custom_mcp_urls: true,
            },
        )
        .await
        .expect_err("a hosted deployment refuses a local source prefix");
    assert!(
        matches!(
            &refused,
            neha_host::HostingError::Message(message) if message.contains("local directory path")
        ),
        "{refused}"
    );
    assert_eq!(
        cp.plugin_settings(&operator)
            .await
            .expect("the settings")
            .source,
        "config",
        "a refused update writes nothing"
    );

    let updated = cp
        .update_plugin_settings(
            &operator,
            AdminPluginSettings {
                builtin_index: true,
                hidden_builtins: Vec::new(),
                indexes: vec![AdminPluginIndex {
                    base: "https://plugins.example.com/neha/index.json".to_owned(),
                    label: None,
                    trusted: false,
                }],
                sources: vec!["https://github.com/acme/".to_owned()],
                public_directory_kind: None,
                public_directory_url: None,
                allow_custom_mcp_urls: true,
            },
        )
        .await
        .expect("a repository source prefix");
    assert_eq!(updated.source, "console");
    assert_eq!(
        updated.effective.indexes[0].base, "https://plugins.example.com/neha",
        "a saved index base names its directory once"
    );
    let sources = cp.plugin_sources().await.expect("the plugin sources");
    assert_eq!(sources.plugins, "console");
    assert_eq!(sources.oauth_clients, "config");

    cp.add_oauth_client(
        &operator,
        AdminMcpOAuthClientInput {
            client_secret: Some("secret".to_owned()),
            auth_method: "client_secret_basic".to_owned(),
            ..oauth_input(
                "https://mcp.calendar.example.com/mcp",
                "client_secret_basic",
            )
        },
    )
    .await
    .expect("an added client");
    assert_eq!(
        cp.plugin_sources()
            .await
            .expect("the plugin sources")
            .oauth_clients,
        "console"
    );
}
