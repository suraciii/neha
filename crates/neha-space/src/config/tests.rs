use std::path::Path;
use std::time::Duration;

use neha::id::Id;
use neha::record::OAuthTokenAuthMethod;

use super::{
    ApprovalsConfig, AuthConfig, Config, ConfigError, DeploymentPolicy, ExternalProvider,
    ExternalProviderKind, MicrosoftTenantMode, OAuthClientConfig, PluginsConfig, PublicPagesConfig,
    S3Storage, Storage, StorageSettings, deployment_storage_lookup, host_config_storage,
};
use crate::home::Home;

const S3_ENV: [(&str, &str); 3] = [
    ("NEHA_STORAGE_BUCKET", " neha "),
    ("NEHA_STORAGE_REGION", " eu-central-1 "),
    (
        "NEHA_STORAGE_ENDPOINT",
        " https://s3.eu-central-1.amazonaws.com ",
    ),
];

fn home_with(document: &str) -> (tempfile::TempDir, Home) {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("config.toml"), document).unwrap();
    let home = Home::open(dir.path()).unwrap();

    (dir, home)
}

fn env_lookup<'a>(
    values: &'a [(&'a str, &'a str)],
) -> impl Fn(&str) -> Result<Option<String>, ConfigError> + 'a {
    move |name| {
        Ok(values
            .iter()
            .find_map(|(key, value)| (*key == name).then(|| (*value).to_owned())))
    }
}

fn storage_from_values(values: &[(&str, &str)]) -> Result<Option<Storage>, ConfigError> {
    StorageSettings::from_env_lookup(env_lookup(values))
}

#[test]
fn a_non_utf8_storage_value_is_refused_without_its_value() {
    let error = super::storage_env_value(
        "NEHA_STORAGE_BUCKET",
        Err(std::env::VarError::NotUnicode(std::ffi::OsString::from(
            "secret-\u{fffd}",
        ))),
    )
    .unwrap_err();

    assert!(error.to_string().contains("NEHA_STORAGE_BUCKET"), "{error}");
    assert!(!error.to_string().contains("secret"), "{error}");
}

#[test]
fn a_storage_lookup_error_is_propagated() {
    let error = StorageSettings::from_env_lookup(|name| {
        if name == "NEHA_STORAGE_PREFIX" {
            Err(ConfigError::Invalid(format!("{name} must be valid UTF-8")))
        } else {
            Ok(None)
        }
    })
    .unwrap_err();

    assert!(error.to_string().contains("NEHA_STORAGE_PREFIX"), "{error}");
}

fn load_without_env(home: &Home) -> Result<Config, ConfigError> {
    Config::load_with_storage_lookup(home, None, || Ok(None), |_| None)
}

fn load_with_env(home: &Home, values: &[(&str, &str)]) -> Result<Config, ConfigError> {
    Config::load_with_storage_lookup(home, None, || storage_from_values(values), |_| None)
}

fn load_with_public_pages(home: &Home, values: &[(&str, &str)]) -> Result<Config, ConfigError> {
    Config::load_with_storage_lookup(home, None, || Ok(None), os_env_lookup(values))
}

fn deployment_with_env(root: &Path, values: &[(&str, &str)]) -> Result<Storage, ConfigError> {
    deployment_storage_lookup(root, || storage_from_values(values))
}

fn write_host_config(root: &Path, document: &str) {
    let host = root.join("host");
    std::fs::create_dir_all(&host).unwrap();
    std::fs::write(host.join("config.toml"), document).unwrap();
}

fn base_s3(prefix: &str) -> S3Storage {
    S3Storage {
        bucket: "neha".to_owned(),
        region: "eu-central-1".to_owned(),
        prefix: prefix.to_owned(),
        endpoint: "https://s3.eu-central-1.amazonaws.com".to_owned(),
        profile: Some("org-sso".to_owned()),
        virtual_host: true,
        sse_kms_key_id: Some("arn:aws:kms:key/1".to_owned()),
    }
}

fn s3_storage(home: &Home) -> super::S3Storage {
    let config = load_without_env(home).unwrap();
    let Storage::S3(storage) = config.storage else {
        panic!("expected the S3 store, got the local one");
    };

    storage
}

#[test]
fn cluster_workers_require_an_explicit_mode() {
    let error =
        super::validate_workers_values(super::DeploymentMode::Cluster, None, None).unwrap_err();
    assert!(error.to_string().contains("NEHA_WORKER_SUPERVISOR_URL"));
    assert!(
        super::validate_workers_values(super::DeploymentMode::Cluster, None, Some("true")).is_ok()
    );
    assert!(
        super::validate_workers_values(
            super::DeploymentMode::Cluster,
            Some("http://supervisor:8787"),
            None,
        )
        .is_ok()
    );
}

#[test]
fn cluster_workers_reject_ambiguous_or_invalid_modes() {
    let both = super::validate_workers_values(
        super::DeploymentMode::Cluster,
        Some("http://supervisor:8787"),
        Some("true"),
    )
    .unwrap_err();
    assert!(both.to_string().contains("mutually exclusive"));
    assert!(
        super::validate_workers_values(super::DeploymentMode::Cluster, None, Some("yes")).is_err()
    );
    assert!(
        super::validate_workers_values(
            super::DeploymentMode::Cluster,
            Some("file:///supervisor"),
            None,
        )
        .is_err()
    );
}

#[test]
fn standalone_workers_keep_the_supervisor_optional_but_validate_values() {
    let standalone = super::DeploymentMode::Standalone;
    assert!(super::validate_workers_values(standalone, None, None).is_ok());
    assert!(
        super::validate_workers_values(standalone, Some("http://supervisor:8787"), None).is_ok()
    );
    assert!(super::validate_workers_values(standalone, None, Some("true")).is_ok());
    assert!(
        super::validate_workers_values(standalone, Some("http://supervisor:8787"), Some("true"))
            .is_err()
    );
    assert!(super::validate_workers_values(standalone, None, Some("maybe")).is_err());
    assert!(super::validate_workers_values(standalone, Some("file:///supervisor"), None).is_err());
}

#[test]
fn hosted_single_space_requires_email_while_local_keeps_username_sign_in() {
    let hosted = super::DeploymentPolicy::resolve(
        super::DeploymentMode::Standalone,
        false,
        None,
        false,
        false,
        None,
    )
    .unwrap();
    assert!(hosted.security.require_email);
    let local = super::DeploymentPolicy::resolve(
        super::DeploymentMode::Local,
        false,
        None,
        false,
        false,
        None,
    )
    .unwrap();
    assert!(!local.security.require_email);
}

#[test]
fn outbound_proxy_and_allowlist_parsers_validate_values() {
    assert_eq!(super::parse_outbound_proxy("").unwrap(), None);
    assert_eq!(
        super::parse_outbound_proxy("  http://ssrf-proxy:3128  ").unwrap(),
        Some("http://ssrf-proxy:3128".to_owned())
    );
    assert_eq!(
        super::parse_outbound_proxy("https://proxy.corp.internal:8443").unwrap(),
        Some("https://proxy.corp.internal:8443".to_owned())
    );
    for bad in [
        "socks5://127.0.0.1:1080",
        "proxy.corp.internal:3128",
        "http://proxy.corp.internal#frag",
        "ftp://proxy.corp.internal",
    ] {
        assert!(
            super::parse_outbound_proxy(bad).is_err(),
            "{bad:?} must be rejected"
        );
    }

    assert!(super::parse_outbound_allowlist("  ").unwrap().is_empty());
    let entries = super::parse_outbound_allowlist(
        "10.20.0.0/16, mcp.corp.internal, *.llm.internal, 198.18.0.0/15,",
    )
    .unwrap();
    assert_eq!(entries.len(), 4);
    assert!(super::parse_outbound_allowlist("10.0.0.0/99").is_err());
    assert!(super::parse_outbound_allowlist("https://mcp.corp.internal").is_err());

    // A non-empty allowlist narrows single-Space egress to fail-closed unless
    // an explicit private-endpoint override widens it afterwards.
    let single = super::DeploymentPolicy::resolve(
        super::DeploymentMode::Standalone,
        false,
        None,
        false,
        false,
        None,
    )
    .unwrap();
    assert!(single.security.allow_private_endpoints);
    let empty_allowlist = single.clone().with_outbound_allowlist(Vec::new());
    assert!(empty_allowlist.security.allow_private_endpoints);

    let narrow = single
        .clone()
        .with_outbound_allowlist(entries.clone())
        .with_private_endpoints(None);
    assert!(!narrow.security.allow_private_endpoints);
    assert!(crate::net::endpoint_is_allowed(
        &narrow.security,
        "10.20.1.5",
        false
    ));
    assert!(!crate::net::endpoint_is_allowed(
        &narrow.security,
        "169.254.169.254",
        false
    ));

    let explicit_open = single
        .with_outbound_allowlist(entries)
        .with_private_endpoints(Some(true));
    assert!(explicit_open.security.allow_private_endpoints);
}

#[test]
fn absent_config_uses_defaults() {
    let dir = tempfile::tempdir().unwrap();
    let home = Home::open(dir.path()).unwrap();

    let config = load_without_env(&home).unwrap();

    assert!(matches!(config.storage, Storage::Local));
    assert_eq!(config.catalog.url, crate::catalog::DEFAULT_URL);
    assert_eq!(config.catalog.refresh_hours, 24);
    assert!(config.plugins.indexes.is_empty());
    assert!(config.plugins.builtin_index);
    assert!(config.plugins.hidden_builtins.is_empty());
    assert!(config.plugins.trusted_indexes.is_empty());
    assert_eq!(config.plugins.public_directory_kind, None);
    assert_eq!(config.plugins.public_directory_url, None);
    assert!(config.plugins.allow_custom_mcp_urls);
    assert_eq!(config.public_pages, PublicPagesConfig::default());
    assert!(
        !config
            .runtime(DeploymentPolicy::default())
            .public_pages_enabled(super::DeploymentMode::Standalone)
    );

    let root = auth_root("# the deployment root\n");
    let auth = auth_with(root.path(), &[]).unwrap();
    assert_eq!(auth, AuthConfig::default());
    assert!(auth.password_login);
    assert!(auth.providers.is_empty());
    assert!(auth.provider("google").is_none());
}

#[test]
fn local_refuses_the_fields_of_s3() {
    let (_dir, home) = home_with("[storage]\nbackend = \"local\"\nbucket = \"neha\"\n");

    let error = load_without_env(&home).unwrap_err();

    assert!(matches!(error, ConfigError::Invalid(_)), "{error}");
    assert!(error.to_string().contains("storage.bucket"), "{error}");
}

#[test]
fn s3_requires_a_bucket_and_a_region() {
    let (_dir, home) = home_with("[storage]\nbackend = \"s3\"\nregion = \"us-east-1\"\n");
    let error = load_without_env(&home).unwrap_err();
    assert!(error.to_string().contains("storage.bucket"), "{error}");

    let (_dir, home) = home_with("[storage]\nbackend = \"s3\"\nbucket = \"neha\"\n");
    let error = load_without_env(&home).unwrap_err();
    assert!(error.to_string().contains("storage.region"), "{error}");
}

#[test]
fn s3_requires_an_endpoint() {
    let (_dir, home) =
        home_with("[storage]\nbackend = \"s3\"\nbucket = \"neha\"\nregion = \"us-east-1\"\n");

    let error = load_without_env(&home).unwrap_err();

    assert!(matches!(error, ConfigError::Invalid(_)), "{error}");
    assert!(error.to_string().contains("storage.endpoint"), "{error}");
}

#[test]
fn an_endpoint_must_be_a_url() {
    for endpoint in ["s3.eu-central-1.amazonaws.com", "localhost:9000"] {
        let (_dir, home) = home_with(&format!(
            "[storage]\nbackend = \"s3\"\nbucket = \"neha\"\nregion = \"us-east-1\"\n\
                 endpoint = \"{endpoint}\"\n"
        ));

        let error = load_without_env(&home).unwrap_err();

        assert!(
            error.to_string().contains("storage.endpoint"),
            "{endpoint:?}: {error}"
        );
        assert!(error.to_string().contains("http://"), "{error}");
    }
}

#[test]
fn a_trailing_slash_is_trimmed_from_a_prefix() {
    let (_dir, home) = home_with(
        "[storage]\nbackend = \"s3\"\nbucket = \"neha\"\nregion = \"us-east-1\"\n\
             endpoint = \"https://s3.eu-central-1.amazonaws.com\"\n\
             prefix = \"spaces/acme///\"\n",
    );

    assert_eq!(s3_storage(&home).prefix, "spaces/acme");
}

#[test]
fn a_parse_error_names_the_position_without_the_secret() {
    let (_dir, home) =
        home_with("[storage]\nbackend = \"local\"\nsecret_access_key = \"REVIEW_SECRET_MARKER\"\n");

    let error = load_without_env(&home).unwrap_err();

    let message = error.to_string();
    assert!(!message.contains("REVIEW_SECRET_MARKER"), "{message}");
    assert!(message.contains("line 3"), "{message}");
    assert!(message.contains("column"), "{message}");
}

#[test]
fn s3_reads_the_store_it_names() {
    let (_dir, home) = home_with(
        "[storage]\nbackend = \"s3\"\nbucket = \"neha\"\nregion = \"eu-central-1\"\n\
             prefix = \"spaces/acme/\"\nendpoint = \"https://s3.eu-central-1.amazonaws.com\"\n\
             profile = \"org-sso\"\nvirtual_host = true\nsse_kms_key_id = \"arn:aws:kms:key/1\"\n",
    );

    let storage = s3_storage(&home);

    assert_eq!(storage.bucket, "neha");
    assert_eq!(storage.region, "eu-central-1");
    assert_eq!(storage.prefix, "spaces/acme");
    assert_eq!(storage.endpoint, "https://s3.eu-central-1.amazonaws.com");
    assert_eq!(storage.profile.as_deref(), Some("org-sso"));
    assert!(storage.virtual_host);
    assert_eq!(storage.sse_kms_key_id.as_deref(), Some("arn:aws:kms:key/1"));
}

#[test]
fn an_unknown_key_is_refused() {
    let (_dir, home) = home_with("[storage]\nbackend = \"local\"\nroot = \"/tmp\"\n");
    let error = load_without_env(&home).unwrap_err();
    assert!(matches!(error, ConfigError::Parse { .. }), "{error}");
    assert!(error.to_string().contains("root"), "{error}");

    let (_dir, home) = home_with("[record]\npath = \"db\"\n");
    let error = load_without_env(&home).unwrap_err();
    assert!(matches!(error, ConfigError::Parse { .. }), "{error}");
    assert!(error.to_string().contains("record"), "{error}");
}

#[test]
fn an_unknown_backend_is_refused() {
    let (_dir, home) = home_with("[storage]\nbackend = \"ftp\"\n");

    let error = load_without_env(&home).unwrap_err();

    assert!(error.to_string().contains("storage.backend"), "{error}");
    assert!(error.to_string().contains("local"), "{error}");
    assert!(error.to_string().contains("s3"), "{error}");
}

#[test]
fn a_prefix_cannot_leave_its_space() {
    for prefix in ["/spaces/acme", "/", "///", "spaces/../acme", "spaces\\acme"] {
        // A TOML literal string passes the prefix through unchanged, so a
        // backslash reaches the validator instead of the TOML parser.
        let (_dir, home) = home_with(&format!(
            "[storage]\nbackend = \"s3\"\nbucket = \"neha\"\nregion = \"us-east-1\"\n\
                 endpoint = \"https://s3.example.com\"\nprefix = '{prefix}'\n"
        ));

        let error = load_without_env(&home).unwrap_err();

        assert!(
            error.to_string().contains("storage.prefix"),
            "{prefix:?}: {error}"
        );
    }
}

#[test]
fn storage_env_without_values_leaves_the_choice_open() {
    assert!(storage_from_values(&[]).unwrap().is_none());
}

#[test]
fn storage_env_builds_a_normalized_s3_store() {
    for (value, expected) in [
        ("1", true),
        ("true", true),
        (" TrUe ", true),
        ("0", false),
        ("false", false),
    ] {
        let mut values = S3_ENV.to_vec();
        values.extend([
            ("NEHA_STORAGE_PREFIX", " spaces/acme/// "),
            ("NEHA_STORAGE_PROFILE", " org-sso "),
            ("NEHA_STORAGE_VIRTUAL_HOST", value),
            ("NEHA_STORAGE_SSE_KMS_KEY_ID", " arn:aws:kms:key/1 "),
        ]);

        let Storage::S3(storage) = storage_from_values(&values).unwrap().unwrap() else {
            panic!("expected the S3 store");
        };

        assert_eq!(storage.bucket, "neha");
        assert_eq!(storage.region, "eu-central-1");
        assert_eq!(storage.prefix, "spaces/acme");
        assert_eq!(storage.endpoint, "https://s3.eu-central-1.amazonaws.com");
        assert_eq!(storage.profile.as_deref(), Some("org-sso"));
        assert_eq!(storage.virtual_host, expected, "{value:?}");
        assert_eq!(storage.sse_kms_key_id.as_deref(), Some("arn:aws:kms:key/1"));
    }
}

#[test]
fn storage_env_requires_each_s3_field_and_any_value_selects_s3() {
    for (missing, field) in [
        ("NEHA_STORAGE_BUCKET", "bucket"),
        ("NEHA_STORAGE_REGION", "region"),
        ("NEHA_STORAGE_ENDPOINT", "endpoint"),
    ] {
        let values = S3_ENV
            .into_iter()
            .filter(|(name, _)| *name != missing)
            .collect::<Vec<_>>();
        let error = storage_from_values(&values).unwrap_err();
        assert!(
            error.to_string().contains(&format!("storage.{field}")),
            "{error}"
        );
    }

    for (name, field) in [
        ("NEHA_STORAGE_BUCKET", "bucket"),
        ("NEHA_STORAGE_REGION", "region"),
        ("NEHA_STORAGE_ENDPOINT", "endpoint"),
    ] {
        let values = S3_ENV
            .into_iter()
            .map(|(key, value)| (key, if key == name { "" } else { value }))
            .collect::<Vec<_>>();
        let error = storage_from_values(&values).unwrap_err();
        assert!(
            error.to_string().contains(&format!("storage.{field}")),
            "{error}"
        );
    }

    let error = storage_from_values(&[("NEHA_STORAGE_PROFILE", "org-sso")]).unwrap_err();
    assert!(error.to_string().contains("storage.bucket"), "{error}");
}

#[test]
fn storage_env_refuses_an_invalid_virtual_host() {
    for value in ["yes", "2", ""] {
        let mut values = S3_ENV.to_vec();
        values.push(("NEHA_STORAGE_VIRTUAL_HOST", value));
        let error = storage_from_values(&values).unwrap_err();
        assert!(
            error.to_string().contains("NEHA_STORAGE_VIRTUAL_HOST"),
            "{error}"
        );
    }
}

#[test]
fn s3_refuses_blank_optional_profile_or_kms_key() {
    for (env_name, field) in [
        ("NEHA_STORAGE_PROFILE", "profile"),
        ("NEHA_STORAGE_SSE_KMS_KEY_ID", "sse_kms_key_id"),
    ] {
        for blank in ["", "   "] {
            let mut values = S3_ENV.to_vec();
            values.push((env_name, blank));
            let error = storage_from_values(&values).unwrap_err();
            assert!(
                error.to_string().contains(&format!("storage.{field}")),
                "{env_name}={blank:?}: {error}"
            );

            let (_dir, home) = home_with(&format!(
                "[storage]\nbackend = \"s3\"\nbucket = \"neha\"\nregion = \"us-east-1\"\n\
                 endpoint = \"http://127.0.0.1:8333\"\n{field} = \"{blank}\"\n"
            ));
            let error = load_without_env(&home).unwrap_err();
            assert!(
                error.to_string().contains(&format!("storage.{field}")),
                "config {field}={blank:?}: {error}"
            );
        }
    }
}

#[test]
fn storage_env_refuses_a_prefix_that_could_leave_its_space() {
    for prefix in ["/spaces/acme", "spaces/../acme", r"spaces\acme"] {
        let mut values = S3_ENV.to_vec();
        values.push(("NEHA_STORAGE_PREFIX", prefix));
        let error = storage_from_values(&values).unwrap_err();
        assert!(error.to_string().contains("storage.prefix"), "{error}");
    }
}

#[test]
fn for_space_scopes_each_space_under_the_base_prefix() {
    let first = "01890a5d-ac96-774b-bcce-b302099a8057"
        .parse::<Id>()
        .unwrap();
    let second = "01890a5d-ac96-774b-bcce-b302099a8058"
        .parse::<Id>()
        .unwrap();
    for (base_prefix, expected_first, expected_second) in [
        ("", format!("spaces/{first}"), format!("spaces/{second}")),
        (
            "tenants/acme",
            format!("tenants/acme/spaces/{first}"),
            format!("tenants/acme/spaces/{second}"),
        ),
    ] {
        let base = base_s3(base_prefix);
        let first_store = base.for_space(first);
        let second_store = base.for_space(second);

        assert_eq!(first_store.prefix, expected_first);
        assert_eq!(second_store.prefix, expected_second);
        assert_ne!(first_store.prefix, second_store.prefix);
        assert_eq!(first_store.bucket, base.bucket);
        assert_eq!(first_store.region, base.region);
        assert_eq!(first_store.endpoint, base.endpoint);
        assert_eq!(first_store.profile, base.profile);
        assert_eq!(first_store.virtual_host, base.virtual_host);
        assert_eq!(first_store.sse_kms_key_id, base.sse_kms_key_id);

        let Storage::S3(wrapped) = Storage::S3(base).for_space(first) else {
            panic!("expected the S3 store");
        };
        assert_eq!(wrapped.prefix, first_store.prefix);
    }

    assert!(matches!(Storage::Local.for_space(first), Storage::Local));
}

#[test]
fn storage_env_overrides_the_file_and_an_incomplete_override_is_not_ignored() {
    let (_dir, home) = home_with(
        "[storage]\nbackend = \"s3\"\nbucket = \"file-bucket\"\nregion = \"us-east-1\"\n\
         endpoint = \"https://s3.example.com\"\n",
    );

    let Storage::S3(storage) = load_with_env(&home, &S3_ENV).unwrap().storage else {
        panic!("expected the environment's S3 store");
    };
    assert_eq!(storage.bucket, "neha");
    assert_eq!(storage.region, "eu-central-1");
    assert_eq!(storage.endpoint, "https://s3.eu-central-1.amazonaws.com");

    let Storage::S3(storage) = load_with_env(&home, &[]).unwrap().storage else {
        panic!("expected the file's S3 store");
    };
    assert_eq!(storage.bucket, "file-bucket");

    let error = load_with_env(&home, &[("NEHA_STORAGE_BUCKET", "env-bucket")]).unwrap_err();
    assert!(error.to_string().contains("storage.region"), "{error}");
}

#[test]
fn an_explicit_store_skips_file_storage_validation_and_keeps_other_sections() {
    let (_dir, home) = home_with(
        "[storage]\nbackend = \"local\"\nbucket = \"ignored\"\n\
         [catalog]\nurl = \"https://catalog.example.com/api.json\"\nrefresh_hours = 6\n\
         [skills]\ninstructions_only = true\n\
         [plugins]\nbuiltin_index = false\nindexes = [\"https://packages.example.com/team/\"]\n\
         [limits]\nrun_max_actions = 321\n",
    );

    let config = Config::load_with_storage(&home, Some(Storage::Local)).unwrap();

    assert!(matches!(config.storage, Storage::Local));
    assert_eq!(config.catalog.url, "https://catalog.example.com/api.json");
    assert_eq!(config.catalog.refresh_hours, 6);
    assert!(config.skills.instructions_only);
    assert!(!config.plugins.builtin_index);
    assert_eq!(
        config.plugins.indexes,
        ["https://packages.example.com/team"]
    );
    assert_eq!(config.limits.run_max_actions, 321);
}

#[test]
fn an_absent_host_configuration_has_no_deployment_store() {
    let dir = tempfile::tempdir().unwrap();

    assert!(host_config_storage(dir.path()).unwrap().is_none());
}

#[test]
fn a_host_configuration_without_storage_is_local() {
    let dir = tempfile::tempdir().unwrap();
    write_host_config(dir.path(), "");

    assert!(matches!(
        host_config_storage(dir.path()).unwrap(),
        Some(Storage::Local)
    ));
}

#[test]
fn a_host_configuration_reads_the_s3_store() {
    let dir = tempfile::tempdir().unwrap();
    write_host_config(
        dir.path(),
        "[storage]\nbackend = \"s3\"\nbucket = \"neha\"\nregion = \"eu-central-1\"\n\
         endpoint = \"https://s3.eu-central-1.amazonaws.com\"\nprefix = \"tenants/acme/\"\n",
    );

    let Storage::S3(storage) = host_config_storage(dir.path()).unwrap().unwrap() else {
        panic!("expected the S3 store");
    };
    assert_eq!(storage.bucket, "neha");
    assert_eq!(storage.region, "eu-central-1");
    assert_eq!(storage.endpoint, "https://s3.eu-central-1.amazonaws.com");
    assert_eq!(storage.prefix, "tenants/acme");
}

#[test]
fn a_host_configuration_refuses_other_sections_and_unknown_storage_keys() {
    let dir = tempfile::tempdir().unwrap();
    for (document, key) in [
        (
            "[catalog]\nurl = \"https://catalog.example.com\"\n",
            "catalog",
        ),
        ("[storage]\nroot = \"/tmp\"\n", "root"),
    ] {
        write_host_config(dir.path(), document);
        let error = host_config_storage(dir.path()).unwrap_err();
        assert!(matches!(error, ConfigError::Parse { .. }), "{error}");
        assert!(error.to_string().contains(key), "{error}");
    }
}

#[test]
fn deployment_storage_prefers_env_then_host_then_root_over_local() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write_host_config(
        root,
        "[storage]\nbackend = \"s3\"\nbucket = \"host-bucket\"\nregion = \"us-east-1\"\n\
         endpoint = \"https://host.example.com\"\n",
    );
    std::fs::write(
        root.join("config.toml"),
        "[storage]\nbackend = \"s3\"\nbucket = \"root-bucket\"\nregion = \"us-east-1\"\n\
         endpoint = \"https://root.example.com\"\n",
    )
    .unwrap();

    let Storage::S3(storage) = deployment_with_env(root, &S3_ENV).unwrap() else {
        panic!("expected the environment's S3 store");
    };
    assert_eq!(storage.bucket, "neha");

    let Storage::S3(storage) = deployment_with_env(root, &[]).unwrap() else {
        panic!("expected the host configuration's S3 store");
    };
    assert_eq!(storage.bucket, "host-bucket");

    std::fs::remove_file(root.join("host/config.toml")).unwrap();
    let Storage::S3(storage) = deployment_with_env(root, &[]).unwrap() else {
        panic!("expected the legacy root configuration's S3 store");
    };
    assert_eq!(storage.bucket, "root-bucket");

    std::fs::remove_file(root.join("config.toml")).unwrap();
    assert!(matches!(
        deployment_with_env(root, &[]).unwrap(),
        Storage::Local
    ));
}

#[test]
fn deployment_storage_reads_only_the_root_storage_section() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("config.toml"),
        "[catalog]\nurl = \"https://catalog.example.com/api.json\"\n\
         [limits]\nrun_max_actions = 321\n\
         [storage]\nbackend = \"local\"\n",
    )
    .unwrap();

    assert!(matches!(
        deployment_with_env(dir.path(), &[]).unwrap(),
        Storage::Local
    ));
}

#[test]
fn deployment_storage_refuses_invalid_root_storage_and_names_the_field() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("config.toml"),
        "[storage]\nbackend = \"s3\"\nbucket = \"neha\"\nregion = \"us-east-1\"\n\
         endpoint = \"https://s3.example.com\"\nprefix = \"/outside\"\n",
    )
    .unwrap();

    let error = deployment_with_env(dir.path(), &[]).unwrap_err();

    assert!(error.to_string().contains("storage.prefix"), "{error}");
}

#[test]
fn deployment_storage_preserves_host_unknown_key_rejection() {
    let dir = tempfile::tempdir().unwrap();
    write_host_config(dir.path(), "[storage]\nroot = \"/tmp\"\n");

    let error = deployment_with_env(dir.path(), &[]).unwrap_err();

    assert!(matches!(error, ConfigError::Parse { .. }), "{error}");
    assert!(error.to_string().contains("root"), "{error}");
}

#[test]
fn unattended_expiry_defaults_to_thirty_minutes_and_accepts_durations() {
    let dir = tempfile::tempdir().unwrap();
    let home = Home::open(dir.path()).unwrap();
    assert_eq!(
        load_without_env(&home).unwrap().limits.unattended_expiry,
        Duration::from_secs(30 * 60)
    );
    for (text, seconds) in [
        ("1m", 60),
        ("90 minutes", 90 * 60),
        ("1h30m", 90 * 60),
        ("2 days", 2 * 24 * 60 * 60),
        ("30d", 30 * 24 * 60 * 60),
    ] {
        let (_dir, home) = home_with(&format!("[limits]\nunattended_expiry = \"{text}\"\n"));
        assert_eq!(
            load_without_env(&home).unwrap().limits.unattended_expiry,
            Duration::from_secs(seconds),
            "{text}"
        );
    }
}

#[test]
fn unattended_expiry_rejects_unknown_keys_and_out_of_range_durations() {
    for text in ["59s", "31d", "0m", "daily", "1.5h", "-1m", "1w"] {
        let (_dir, home) = home_with(&format!("[limits]\nunattended_expiry = \"{text}\"\n"));
        assert!(
            matches!(load_without_env(&home), Err(ConfigError::Invalid(_))),
            "{text}"
        );
    }
    let (_dir, home) = home_with("[limits]\nunattended_expiry_seconds = 60\n");
    assert!(matches!(
        load_without_env(&home),
        Err(ConfigError::Parse { .. })
    ));
}

#[test]
fn run_wall_clock_defaults_to_one_day_and_accepts_its_bounds() {
    let dir = tempfile::tempdir().unwrap();
    let home = Home::open(dir.path()).unwrap();
    assert_eq!(
        load_without_env(&home).unwrap().limits.run_wall_clock,
        Duration::from_secs(24 * 60 * 60)
    );
    for (text, seconds) in [
        ("1m", 60),
        ("2 days", 2 * 24 * 60 * 60),
        ("30d", 30 * 24 * 60 * 60),
    ] {
        let (_dir, home) = home_with(&format!("[limits]\nrun_wall_clock = \"{text}\"\n"));
        assert_eq!(
            load_without_env(&home).unwrap().limits.run_wall_clock,
            Duration::from_secs(seconds),
            "{text}"
        );
    }
}

#[test]
fn run_wall_clock_rejects_out_of_range_values_and_names_the_key() {
    for text in ["59s", "31d", "0m", "daily", "1.5h", "-1m", "1w"] {
        let (_dir, home) = home_with(&format!("[limits]\nrun_wall_clock = \"{text}\"\n"));
        let error = load_without_env(&home).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("limits.run_wall_clock must be a duration from 1 minute to 30 days"),
            "{text:?}: {error}"
        );
    }
    let (_dir, home) = home_with("[limits]\nrun_wall_seconds = 60\n");
    assert!(matches!(
        load_without_env(&home),
        Err(ConfigError::Parse { .. })
    ));
}

#[test]
fn run_max_actions_defaults_to_two_thousand_and_accepts_its_bounds() {
    let dir = tempfile::tempdir().unwrap();
    let home = Home::open(dir.path()).unwrap();
    assert_eq!(
        load_without_env(&home).unwrap().limits.run_max_actions,
        2_000
    );
    for value in [1, 100_000] {
        let (_dir, home) = home_with(&format!("[limits]\nrun_max_actions = {value}\n"));
        assert_eq!(
            load_without_env(&home).unwrap().limits.run_max_actions,
            value
        );
    }
}

#[test]
fn run_max_actions_rejects_out_of_range_values_and_names_the_key() {
    for value in [0_u32, 100_001] {
        let (_dir, home) = home_with(&format!("[limits]\nrun_max_actions = {value}\n"));
        let error = load_without_env(&home).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("limits.run_max_actions is from 1 through 100000"),
            "{value}: {error}"
        );
    }
}

#[test]
fn approval_review_defaults_to_no_model_and_twenty_seconds() {
    let dir = tempfile::tempdir().unwrap();
    let home = Home::open(dir.path()).unwrap();

    let config = load_without_env(&home).unwrap();

    assert_eq!(config.approvals.review_model, None);
    assert_eq!(config.approvals.review_timeout, Duration::from_secs(20));
    assert_eq!(
        config
            .runtime(DeploymentPolicy::default())
            .approvals
            .review_timeout,
        Duration::from_secs(20)
    );
    assert_eq!(
        ApprovalsConfig::default().review_timeout,
        Duration::from_secs(20)
    );
}

#[test]
fn approval_review_accepts_a_model_and_a_bounded_timeout() {
    let (_dir, home) = home_with(
        "[approvals]\nreview_model = \" review-model \"\nreview_timeout = \"2 seconds\"\n",
    );

    let config = load_without_env(&home).unwrap();

    assert_eq!(
        config.approvals.review_model.as_deref(),
        Some("review-model")
    );
    assert_eq!(config.approvals.review_timeout, Duration::from_secs(2));
    let runtime = config.runtime(DeploymentPolicy::default());
    assert_eq!(
        runtime.approvals.review_model.as_deref(),
        Some("review-model")
    );
    assert_eq!(runtime.approvals.review_timeout, Duration::from_secs(2));
    for (text, seconds) in [("1s", 1), ("30s", 30), ("60s", 60), ("20 sec", 20)] {
        let (_dir, home) = home_with(&format!("[approvals]\nreview_timeout = \"{text}\"\n"));
        assert_eq!(
            load_without_env(&home).unwrap().approvals.review_timeout,
            Duration::from_secs(seconds),
            "{text}"
        );
    }
}

#[test]
fn approval_review_rejects_invalid_values_and_wrong_types() {
    for text in ["0s", "61s", "1m", "1.5s", "-1s", "soon"] {
        let (_dir, home) = home_with(&format!("[approvals]\nreview_timeout = \"{text}\"\n"));
        let error = load_without_env(&home).unwrap_err();
        assert!(
            error.to_string().contains(
                "approvals.review_timeout must be a duration from 1 second to 60 seconds"
            ),
            "{text:?}: {error}"
        );
    }
    for document in [
        "[approvals]\nreview_timeout = 10\n",
        "[approvals]\nreview_model = 5\n",
        "[approvals]\nreview_model = \"  \"\n",
        "[approvals]\nreview_timeout_seconds = 10\n",
    ] {
        let (_dir, home) = home_with(document);
        assert!(
            load_without_env(&home).is_err(),
            "a bad approvals value must refuse the start: {document:?}"
        );
    }
}

#[test]
fn automation_limits_have_bounded_defaults_and_strict_keys() {
    let dir = tempfile::tempdir().unwrap();
    let home = Home::open(dir.path()).unwrap();
    let limits = load_without_env(&home).unwrap().limits;
    assert_eq!(limits.automations_per_bot, 50);
    assert_eq!(limits.automations_concurrent, 3);
    assert_eq!(limits.automations_per_hour, 60);
    assert_eq!(limits.automation_wall_clock, Duration::from_secs(60 * 60));
    assert_eq!(limits.automation_max_actions, 200);
    assert_eq!(limits.automation_auto_pause_failures, 5);

    let (_dir, home) = home_with(
        "[limits]\nautomations_per_bot = 10\nautomations_concurrent = 2\nautomations_per_hour = 30\nautomation_wall_clock = \"2h\"\nautomation_max_actions = 20\nautomation_auto_pause_failures = 3\n",
    );
    let limits = load_without_env(&home).unwrap().limits;
    assert_eq!(limits.automations_per_bot, 10);
    assert_eq!(limits.automations_concurrent, 2);
    assert_eq!(limits.automations_per_hour, 30);
    assert_eq!(
        limits.automation_wall_clock,
        Duration::from_secs(2 * 60 * 60)
    );
    assert_eq!(limits.automation_max_actions, 20);
    assert_eq!(limits.automation_auto_pause_failures, 3);

    for document in [
        "[limits]\nautomations_per_bot = 0\n",
        "[limits]\nautomations_concurrent = 101\n",
        "[limits]\nautomation_wall_clock = \"30s\"\n",
        "[limits]\nautomation_limits = 3\n",
    ] {
        let (_dir, home) = home_with(document);
        assert!(load_without_env(&home).is_err(), "{document}");
    }
}

#[test]
fn subagent_limits_default_to_one_day_and_thousand_actions_and_accept_short_overrides() {
    let dir = tempfile::tempdir().unwrap();
    let home = Home::open(dir.path()).unwrap();
    let limits = load_without_env(&home).unwrap().limits;
    assert_eq!(
        limits.subagent_wall_clock,
        Duration::from_secs(24 * 60 * 60)
    );
    assert_eq!(limits.subagent_max_actions, 1_000);

    let (_dir, home) =
        home_with("[limits]\nsubagent_wall_clock = \"45m\"\nsubagent_max_actions = 80\n");
    let limits = load_without_env(&home).unwrap().limits;
    assert_eq!(limits.subagent_wall_clock, Duration::from_secs(45 * 60));
    assert_eq!(limits.subagent_max_actions, 80);
}

#[test]
fn the_catalog_section_names_its_source_and_interval() {
    let (_dir, home) =
        home_with("[catalog]\nurl = \"https://catalog.example.com/api.json\"\nrefresh_hours = 0\n");

    let config = load_without_env(&home).unwrap();

    assert_eq!(config.catalog.url, "https://catalog.example.com/api.json");
    assert_eq!(config.catalog.refresh_hours, 0);
}

#[test]
fn a_catalog_url_must_be_a_web_address() {
    for url in ["", "models.dev/api.json", "ftp://models.dev/api.json"] {
        let (_dir, home) = home_with(&format!("[catalog]\nurl = \"{url}\"\n"));

        let error = load_without_env(&home).unwrap_err();

        assert!(matches!(error, ConfigError::Invalid(_)), "{url:?}: {error}");
        assert!(
            error.to_string().contains("catalog.url"),
            "{url:?}: {error}"
        );
    }
}

#[test]
fn an_unknown_catalog_key_is_refused() {
    let (_dir, home) = home_with("[catalog]\nrefresh_minutes = 5\n");

    let error = load_without_env(&home).unwrap_err();

    assert!(matches!(error, ConfigError::Parse { .. }), "{error}");
    assert!(error.to_string().contains("refresh_minutes"), "{error}");
}

#[test]
fn a_malformed_catalog_refresh_interval_is_refused() {
    for value in ["\"daily\"", "-1", "1.5"] {
        let (_dir, home) = home_with(&format!("[catalog]\nrefresh_hours = {value}\n"));

        let error = load_without_env(&home).unwrap_err();

        assert!(
            matches!(error, ConfigError::Parse { .. }),
            "{value}: {error}"
        );
    }
}

/// Reads the `[plugins]` section of one configuration.
fn plugins(home: &Home) -> PluginsConfig {
    load_without_env(home).unwrap().plugins
}

#[test]
fn the_builtin_index_defaults_on_and_can_be_disabled() {
    for (document, expected) in [
        (
            "[plugins]\nindexes = [\"https://index.example.com\"]\n",
            true,
        ),
        ("[plugins]\nbuiltin_index = true\n", true),
        ("[plugins]\nbuiltin_index = false\n", false),
    ] {
        let (_dir, home) = home_with(document);

        assert_eq!(plugins(&home).builtin_index, expected, "{document}");
    }
}

#[test]
fn an_unknown_plugins_key_is_still_refused() {
    let (_dir, home) = home_with("[plugins]\nbuiltin = true\n");

    let error = load_without_env(&home).unwrap_err();

    assert!(matches!(error, ConfigError::Parse { .. }), "{error}");
    assert!(error.to_string().contains("builtin"), "{error}");
}

#[test]
fn the_plugins_section_names_its_indexes() {
    let (_dir, home) = home_with(
        "[plugins]\nindexes = [\"https://packages.example.com/team/\", \"https://index.example.com\"]\n",
    );

    assert_eq!(
        plugins(&home).indexes,
        [
            "https://packages.example.com/team",
            "https://index.example.com"
        ]
    );
}

#[test]
fn plugins_indexes_names_each_index_once() {
    // A trailing slash and an encoded unreserved byte are two spellings
    // that name one address; each pair is refused.
    for pair in [
        [
            "https://packages.example.com/team/",
            "https://packages.example.com/team",
        ],
        [
            "https://packages.example.com/%7E",
            "https://packages.example.com/~",
        ],
    ] {
        let (_dir, home) = home_with(&format!(
            "[plugins]\nindexes = [\"{}\", \"{}\"]\n",
            pair[0], pair[1]
        ));

        let error = load_without_env(&home).unwrap_err();

        assert!(matches!(error, ConfigError::Invalid(_)), "{error}");
        let message = error.to_string();
        assert!(message.contains("more than once"), "{message}");
        // The refusal names the base the operator must remove.
        assert!(message.contains(pair[1]), "{message}");
    }
}

#[test]
fn two_malformed_escapes_stay_two_indexes() {
    // A server can serve different documents at these addresses, and the
    // malformed escapes must not compare equal.
    let (_dir, home) = home_with(
        "[plugins]\nindexes = [\"https://packages.example.com/team%zz\", \"https://packages.example.com/team%yy\"]\n",
    );

    let plugins = plugins(&home);

    assert_eq!(
        plugins.indexes,
        [
            "https://packages.example.com/team%zz",
            "https://packages.example.com/team%yy"
        ]
    );
}

#[test]
fn a_malformed_escape_stays_apart_from_a_valid_one() {
    // The first path has a malformed escape and then `%46`; the second has
    // the reserved escape `%2F`. A server serves different documents for
    // them, and they must be two indexes.
    let (_dir, home) = home_with(
        "[plugins]\nindexes = [\"https://packages.example.com/a%2%46b\", \"https://packages.example.com/a%2Fb\"]\n",
    );

    let plugins = plugins(&home);

    assert_eq!(
        plugins.indexes,
        [
            "https://packages.example.com/a%2%46b",
            "https://packages.example.com/a%2Fb"
        ]
    );
}

#[test]
fn plugins_indexes_names_at_most_eight_indexes() {
    let indexes = (0..9)
        .map(|index| format!("\"https://packages.example.com/{index}\""))
        .collect::<Vec<_>>()
        .join(", ");
    let (_dir, home) = home_with(&format!("[plugins]\nindexes = [{indexes}]\n"));

    let error = load_without_env(&home).unwrap_err();

    assert!(matches!(error, ConfigError::Invalid(_)), "{error}");
    assert!(error.to_string().contains("plugins.indexes"), "{error}");
    assert!(error.to_string().contains("8"), "{error}");
}

#[test]
fn a_plugins_index_must_be_an_https_url() {
    for url in [
        "http://packages.example.com",
        "ftp://packages.example.com",
        "packages.example.com",
        "",
    ] {
        let (_dir, home) = home_with(&format!("[plugins]\nindexes = [\"{url}\"]\n"));

        let error = load_without_env(&home).unwrap_err();

        assert!(matches!(error, ConfigError::Invalid(_)), "{url:?}: {error}");
        assert!(
            error.to_string().contains("plugins.indexes"),
            "{url:?}: {error}"
        );
    }

    // Plain HTTP is admitted on a loopback address only, so a test or a
    // registry on this machine can serve an index.
    let (_dir, home) = home_with("[plugins]\nindexes = [\"http://127.0.0.1:8099\"]\n");
    assert_eq!(plugins(&home).indexes, ["http://127.0.0.1:8099"]);
}

#[test]
fn a_plugins_index_carries_no_query_or_fragment() {
    for url in [
        "https://packages.example.com/?index=1",
        "https://packages.example.com/#index",
    ] {
        let (_dir, home) = home_with(&format!("[plugins]\nindexes = [\"{url}\"]\n"));

        let error = load_without_env(&home).unwrap_err();

        assert!(
            error.to_string().contains("plugins.indexes"),
            "{url}: {error}"
        );
    }
}

#[test]
fn a_trailing_slash_is_trimmed_from_a_plugins_index() {
    let (_dir, home) = home_with(
        "[plugins]\nindexes = [\"https://packages.example.com/team///\", \"https://index.example.com/\"]\n",
    );

    assert_eq!(
        plugins(&home).indexes,
        [
            "https://packages.example.com/team",
            "https://index.example.com"
        ]
    );
}

#[test]
fn allowed_mcp_domains_reads_file_and_env_overrides_file() {
    let home = tempfile::tempdir().unwrap();
    std::fs::write(
        home.path().join("config.toml"),
        "[mcp]\nallowed_domains = [\"mcp.stripe.com\", \"*.corp.example.com\"]\n",
    )
    .unwrap();

    let from_file = crate::config::Config::load_with_storage_at_lookup(
        home.path(),
        None,
        || Ok(None),
        |_| None,
    )
    .unwrap();
    assert_eq!(
        from_file.mcp.allowed_domains,
        ["mcp.stripe.com", "*.corp.example.com"]
    );

    let from_env = crate::config::Config::load_with_storage_at_lookup(
        home.path(),
        None,
        || Ok(None),
        |key| {
            (key == "NEHA_ALLOWED_MCP_DOMAINS")
                .then(|| std::ffi::OsString::from("docs.example.com, *.internal.example.com"))
        },
    )
    .unwrap();
    assert_eq!(
        from_env.mcp.allowed_domains,
        ["docs.example.com", "*.internal.example.com"]
    );

    // Deployment seed resolves `allowed_domains` across host/config.toml,
    // root config.toml (even when host/config.toml sets oauth_clients), and env.
    let root = tempfile::tempdir().unwrap();
    std::fs::write(
        root.path().join("config.toml"),
        "[mcp]\nallowed_domains = [\"root.example.com\"]\n",
    )
    .unwrap();
    std::fs::create_dir(root.path().join("host")).unwrap();
    std::fs::write(
        root.path().join("host").join("config.toml"),
        "[[mcp.oauth_clients]]\nurl = \"https://root.example.com/mcp\"\nclient_id = \"cid\"\n",
    )
    .unwrap();
    let fallback_to_root =
        crate::config::deployment_plugin_seed_with_lookup(root.path(), |_| None).unwrap();
    assert_eq!(fallback_to_root.allowed_mcp_domains, ["root.example.com"]);

    std::fs::write(
        root.path().join("host").join("config.toml"),
        "[mcp]\nallowed_domains = [\"host.example.com\"]\n",
    )
    .unwrap();
    let host_wins =
        crate::config::deployment_plugin_seed_with_lookup(root.path(), |_| None).unwrap();
    assert_eq!(host_wins.allowed_mcp_domains, ["host.example.com"]);

    let env_wins = crate::config::deployment_plugin_seed_with_lookup(root.path(), |key| {
        (key == "NEHA_ALLOWED_MCP_DOMAINS").then(|| std::ffi::OsString::from("*.env.example.com"))
    })
    .unwrap();
    assert_eq!(env_wins.allowed_mcp_domains, ["*.env.example.com"]);

    // Explicit empty NEHA_ALLOWED_MCP_DOMAINS overrides file-configured domains to unrestricted.
    let env_clears = crate::config::deployment_plugin_seed_with_lookup(root.path(), |key| {
        (key == "NEHA_ALLOWED_MCP_DOMAINS").then(|| std::ffi::OsString::from(""))
    })
    .unwrap();
    assert!(env_clears.allowed_mcp_domains.is_empty());

    // Malformed comma-only / empty segments are rejected instead of silently ignored.
    let malformed = crate::config::deployment_plugin_seed_with_lookup(root.path(), |key| {
        (key == "NEHA_ALLOWED_MCP_DOMAINS").then(|| std::ffi::OsString::from(",,,"))
    })
    .unwrap_err();
    assert!(
        malformed.to_string().contains("empty entries"),
        "{malformed}"
    );
}

#[test]
fn deployment_plugin_seed_reads_plugins_and_oauth_clients_from_the_root() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(
        root.path().join("config.toml"),
        "[catalog]\n\
         [plugins]\n\
         builtin_index = false\n\
         hidden_builtins = [\"linear\", \"notion\"]\n\
         indexes = [\"https://index.example.com/\"]\n\
         trusted_indexes = [\"https://index.example.com\"]\n\
         sources = [\"https://git.example.com/\"]\n\
         public_directory_kind = \"integrations_sh\"\n\
         public_directory_url = \"https://integrations.example.com\"\n\
         allow_custom_mcp_urls = false\n\
         [[mcp.oauth_clients]]\n\
         url = \"https://MCP.Example.com:443/mcp/\"\n\
         client_id = \"public-client\"\n\
         auth_method = \"none\"\n",
    )
    .unwrap();

    let seed = crate::config::deployment_plugin_seed(root.path()).unwrap();

    assert!(!seed.plugins.builtin_index);
    assert_eq!(seed.plugins.hidden_builtins, ["linear", "notion"]);
    assert_eq!(seed.plugins.indexes, ["https://index.example.com"]);
    assert_eq!(seed.plugins.trusted_indexes, ["https://index.example.com"]);
    assert_eq!(seed.plugins.sources, ["https://git.example.com/"]);
    assert_eq!(
        seed.plugins.public_directory_kind,
        Some(crate::config::PublicDirectoryKind::IntegrationsSh)
    );
    assert_eq!(
        seed.plugins.public_directory_url.as_deref(),
        Some("https://integrations.example.com")
    );
    assert!(!seed.plugins.allow_custom_mcp_urls);
    assert_eq!(seed.oauth_clients.len(), 1);
    assert_eq!(seed.oauth_clients[0].url, "https://mcp.example.com/mcp");
    assert_eq!(seed.oauth_clients[0].client_id, "public-client");
    assert_eq!(
        seed.oauth_clients[0].auth_method,
        OAuthTokenAuthMethod::None
    );
}

#[test]
fn the_host_config_seed_wins_over_the_legacy_root_seed() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(
        root.path().join("config.toml"),
        "[plugins]\nbuiltin_index = false\nhidden_builtins = [\"linear\"]\n",
    )
    .unwrap();
    std::fs::create_dir(root.path().join("host")).unwrap();
    std::fs::write(
        root.path().join("host").join("config.toml"),
        "[plugins]\nbuiltin_index = true\nhidden_builtins = [\"notion\"]\n",
    )
    .unwrap();

    let seed = crate::config::deployment_plugin_seed(root.path()).unwrap();

    assert!(seed.plugins.builtin_index);
    assert_eq!(seed.plugins.hidden_builtins, ["notion"]);

    // An absent deployment seed keeps the defaults and no OAuth clients.
    let empty = tempfile::tempdir().unwrap();
    let seed = crate::config::deployment_plugin_seed(empty.path()).unwrap();
    assert_eq!(seed.plugins, crate::config::PluginsConfig::default());
    assert!(seed.oauth_clients.is_empty());
}

#[test]
fn plugin_validation_checks_the_deployment_extension_fields() {
    for (document, missing) in [
        (
            "[plugins]\nindexes = [\"https://index.example.com\"]\n\
             trusted_indexes = [\"https://other.example.com\"]\n",
            "trusted_indexes",
        ),
        (
            "[plugins]\npublic_directory_kind = \"bogus\"\n",
            "public_directory_kind",
        ),
        (
            "[plugins]\npublic_directory_url = \"https://integrations.example.com\"\n",
            "public_directory_url",
        ),
        (
            "[plugins]\nhidden_builtins = [\"linear\", \"linear\"]\n",
            "hidden_builtins",
        ),
    ] {
        let (_dir, home) = home_with(document);

        let error = load_without_env(&home).unwrap_err();

        assert!(
            matches!(error, ConfigError::Invalid(_)),
            "{document}: {error}"
        );
        assert!(error.to_string().contains(missing), "{document}: {error}");
    }
}

#[test]
fn an_oauth_client_url_is_matched_by_its_canonical_spelling() {
    let client = OAuthClientConfig {
        url: "https://MCP.Gmail.Example:443/mcp/".to_owned(),
        client_id: "id".to_owned(),
        client_secret: None,
        auth_method: OAuthTokenAuthMethod::None,
        scopes: None,
        send_resource: true,
    }
    .validated()
    .unwrap();

    assert_eq!(client.url, "https://mcp.gmail.example/mcp");
    assert!(client.matches("https://mcp.gmail.example/mcp"));
    assert!(client.matches("https://MCP.GMAIL.EXAMPLE:443/mcp/"));
    assert!(client.matches("https://mcp.gmail.example/mcp//"));
    assert!(!client.matches("https://mcp.gmail.example/mcp/v1"));
    assert!(!client.matches("https://mcp.gmail.example/other"));

    let root = OAuthClientConfig {
        url: "https://mcp.example.com/".to_owned(),
        ..client
    }
    .validated()
    .unwrap();
    assert_eq!(root.url, "https://mcp.example.com");
    assert!(root.matches("https://mcp.example.com"));

    let public_with_secret = OAuthClientConfig {
        client_secret: Some("secret".to_owned()),
        ..root
    };
    assert!(public_with_secret.validated().is_err());
    let confidential_without_secret = OAuthClientConfig {
        auth_method: OAuthTokenAuthMethod::ClientSecretBasic,
        ..crate::config::OAuthClientConfig {
            url: "https://mcp.example.com/mcp".to_owned(),
            client_id: "id".to_owned(),
            client_secret: None,
            auth_method: OAuthTokenAuthMethod::None,
            scopes: None,
            send_resource: true,
        }
    };
    assert!(confidential_without_secret.validated().is_err());
}

/// Writes a deployment root configuration and returns its temporary root.
fn auth_root(document: &str) -> tempfile::TempDir {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("config.toml"), document).unwrap();

    root
}

/// Reads the deployment sign-in configuration with an injected environment.
fn auth_with(root: &Path, values: &[(&str, &str)]) -> Result<AuthConfig, ConfigError> {
    super::deployment_auth_lookup_with(root, env_lookup(values))
}

/// One valid Google provider block with the given id and secret variable.
fn google_provider(id: &str, secret_env: &str) -> String {
    format!(
        "[[auth.providers]]\nid = \"{id}\"\nkind = \"google\"\nclient_id = \"google-client\"\nclient_secret_env = \"{secret_env}\"\n"
    )
}

/// One valid Microsoft provider block with the given tenant and trust flag.
fn microsoft_provider(tenant: &str, trust_unverified_email: bool) -> String {
    format!(
        "[auth]\n[[auth.providers]]\nid = \"microsoft\"\nkind = \"microsoft\"\ntenant = \"{tenant}\"\nclient_id = \"microsoft-client\"\nclient_secret_env = \"NEHA_AUTH_MICROSOFT_SECRET\"\ntrust_unverified_email = {trust_unverified_email}\n"
    )
}

/// One tenant GUID the configuration tests use.
const TENANT_ID: &str = "72f988bf-86f1-41af-91ab-2d7cd011db47";

/// One provider as an already-validated configuration would hold it.
fn sample_provider(id: &str, kind: ExternalProviderKind, display_name: &str) -> ExternalProvider {
    ExternalProvider {
        id: id.to_owned(),
        kind,
        display_name: display_name.to_owned(),
        client_id: "client".to_owned(),
        client_secret: "secret".to_owned(),
        issuer: None,
        tenant: None,
        scopes: vec!["openid".to_owned()],
        allowed_email_domains: Vec::new(),
        allow_sign_up: None,
        trust_unverified_email: false,
        require_email: None,
    }
}

#[test]
fn the_four_provider_kinds_parse_with_their_fields_and_default_scopes() {
    let document = r#"
[auth]
password_login = true

[[auth.providers]]
id = "google"
kind = "google"
client_id = "google-client"
client_secret_env = "NEHA_AUTH_GOOGLE_SECRET"

[[auth.providers]]
id = "github"
kind = "github"
client_id = "github-client"
client_secret_env = "NEHA_AUTH_GITHUB_SECRET"

[[auth.providers]]
id = "microsoft"
kind = "microsoft"
tenant = "72f988bf-86f1-41af-91ab-2d7cd011db47"
client_id = "microsoft-client"
client_secret_env = "NEHA_AUTH_MICROSOFT_SECRET"

[[auth.providers]]
id = "corp-okta"
kind = "oidc"
display_name = "Acme SSO"
issuer = "https://acme.okta.com/oauth2/default"
client_id = "okta-client"
client_secret_env = "NEHA_AUTH_OKTA_SECRET"
allowed_email_domains = ["Acme.COM", "acme.com", "mail.acme.com"]
allow_sign_up = true
trust_unverified_email = true
"#;
    let root = auth_root(document);
    let secrets = [
        ("NEHA_AUTH_GOOGLE_SECRET", "google-secret"),
        ("NEHA_AUTH_GITHUB_SECRET", "github-secret"),
        ("NEHA_AUTH_MICROSOFT_SECRET", "microsoft-secret"),
        ("NEHA_AUTH_OKTA_SECRET", "okta-secret"),
    ];

    let auth = auth_with(root.path(), &secrets).unwrap();

    assert!(auth.password_login);
    assert_eq!(auth.providers.len(), 4);

    let google = auth.provider("google").unwrap();
    assert_eq!(google.kind, ExternalProviderKind::Google);
    assert_eq!(google.display_name, "Google");
    assert_eq!(google.client_id, "google-client");
    assert_eq!(google.client_secret, "google-secret");
    assert_eq!(google.scopes, ["openid", "email", "profile"]);
    assert_eq!(google.issuer, None);
    assert_eq!(google.tenant, None);
    assert_eq!(google.allow_sign_up, None);
    assert!(!google.trust_unverified_email);
    assert!(google.allowed_email_domains.is_empty());

    let github = auth.provider("github").unwrap();
    assert_eq!(github.kind, ExternalProviderKind::GitHub);
    assert_eq!(github.display_name, "GitHub");
    assert_eq!(github.client_secret, "github-secret");
    assert_eq!(github.scopes, ["read:user", "user:email"]);

    let microsoft = auth.provider("microsoft").unwrap();
    assert_eq!(microsoft.kind, ExternalProviderKind::Microsoft);
    assert_eq!(microsoft.display_name, "Microsoft");
    assert_eq!(microsoft.tenant.as_deref(), Some(TENANT_ID));
    assert_eq!(microsoft.scopes, ["openid", "email", "profile"]);
    assert_eq!(
        microsoft.microsoft_tenant_mode(),
        Some(MicrosoftTenantMode::Single)
    );

    let oidc = auth.provider("corp-okta").unwrap();
    assert_eq!(oidc.kind, ExternalProviderKind::Oidc);
    assert_eq!(oidc.display_name, "Acme SSO");
    assert_eq!(
        oidc.issuer.as_deref(),
        Some("https://acme.okta.com/oauth2/default")
    );
    assert_eq!(oidc.tenant, None);
    assert_eq!(oidc.scopes, ["openid", "email", "profile"]);
    assert_eq!(oidc.allowed_email_domains, ["acme.com", "mail.acme.com"]);
    assert_eq!(oidc.allow_sign_up, Some(true));
    assert!(oidc.trust_unverified_email);
    assert_eq!(oidc.client_secret, "okta-secret");
}

#[test]
fn a_microsoft_tenant_defaults_to_common() {
    let document = "[auth]\n[[auth.providers]]\nid = \"microsoft\"\nkind = \"microsoft\"\nclient_id = \"microsoft-client\"\nclient_secret_env = \"NEHA_AUTH_MICROSOFT_SECRET\"\n";
    let root = auth_root(document);

    let auth = auth_with(
        root.path(),
        &[("NEHA_AUTH_MICROSOFT_SECRET", "microsoft-secret")],
    )
    .unwrap();

    assert_eq!(
        auth.provider("microsoft").unwrap().tenant.as_deref(),
        Some("common")
    );
}

#[test]
fn a_microsoft_tenant_accepts_a_sentinel_or_a_tenant_guid() {
    for (tenant, mode) in [
        ("common", MicrosoftTenantMode::Common),
        ("organizations", MicrosoftTenantMode::Organizations),
        ("consumers", MicrosoftTenantMode::Consumers),
        (TENANT_ID, MicrosoftTenantMode::Single),
    ] {
        let root = auth_root(&microsoft_provider(tenant, false));

        let auth = auth_with(
            root.path(),
            &[("NEHA_AUTH_MICROSOFT_SECRET", "microsoft-secret")],
        )
        .unwrap();

        let provider = auth.provider("microsoft").unwrap();
        assert_eq!(provider.tenant.as_deref(), Some(tenant), "{tenant}");
        assert_eq!(provider.microsoft_tenant_mode(), Some(mode), "{tenant}");
    }
}

#[test]
fn a_microsoft_tenant_is_stored_lowercase() {
    // An Operator copying the Tenant ID from the portal pastes it in whatever
    // case the portal showed; the signed issuer is lowercase.
    let root = auth_root(&microsoft_provider(
        "72F988BF-86F1-41AF-91AB-2D7CD011DB47",
        false,
    ));

    let auth = auth_with(
        root.path(),
        &[("NEHA_AUTH_MICROSOFT_SECRET", "microsoft-secret")],
    )
    .unwrap();

    let provider = auth.provider("microsoft").unwrap();
    assert_eq!(provider.tenant.as_deref(), Some(TENANT_ID));
    assert_eq!(
        provider.microsoft_tenant_mode(),
        Some(MicrosoftTenantMode::Single)
    );
}

#[test]
fn a_microsoft_domain_tenant_is_refused_with_the_tenant_id_to_use() {
    let root = auth_root(&microsoft_provider("contoso.onmicrosoft.com", false));

    let error = auth_with(
        root.path(),
        &[("NEHA_AUTH_MICROSOFT_SECRET", "microsoft-secret")],
    )
    .unwrap_err();

    assert!(matches!(error, ConfigError::Invalid(_)), "{error}");
    let message = error.to_string();
    assert!(message.contains("auth.providers[0].tenant"), "{message}");
    assert!(message.contains("Azure Tenant ID"), "{message}");
}

#[test]
fn a_single_tenant_microsoft_provider_may_trust_an_unverified_email() {
    let root = auth_root(&microsoft_provider(TENANT_ID, true));

    let auth = auth_with(
        root.path(),
        &[("NEHA_AUTH_MICROSOFT_SECRET", "microsoft-secret")],
    )
    .unwrap();

    let provider = auth.provider("microsoft").unwrap();
    assert!(provider.trust_unverified_email);
    assert_eq!(provider.tenant.as_deref(), Some(TENANT_ID));
}

#[test]
fn a_multitenant_microsoft_provider_cannot_trust_an_unverified_email() {
    for tenant in ["common", "organizations", "consumers"] {
        let root = auth_root(&microsoft_provider(tenant, true));

        let error = auth_with(
            root.path(),
            &[("NEHA_AUTH_MICROSOFT_SECRET", "microsoft-secret")],
        )
        .unwrap_err();

        assert!(
            matches!(error, ConfigError::Invalid(_)),
            "{tenant}: {error}"
        );
        let message = error.to_string();
        assert!(
            message.contains("auth.providers[0].trust_unverified_email"),
            "{tenant}: {message}"
        );
        // The refusal has to say how to sign in at all: a single tenant's GUID,
        // or the optional claim Microsoft publishes for a verified domain.
        assert!(message.contains("Azure Tenant ID"), "{tenant}: {message}");
        assert!(message.contains("xms_edov"), "{tenant}: {message}");
    }
}

#[test]
fn a_microsoft_provider_reports_the_tenant_mode_its_tenant_names() {
    for (tenant, mode) in [
        (None, MicrosoftTenantMode::Common),
        (Some("common"), MicrosoftTenantMode::Common),
        (Some("organizations"), MicrosoftTenantMode::Organizations),
        (Some("consumers"), MicrosoftTenantMode::Consumers),
        (Some(TENANT_ID), MicrosoftTenantMode::Single),
    ] {
        let mut provider =
            sample_provider("microsoft", ExternalProviderKind::Microsoft, "Microsoft");
        provider.tenant = tenant.map(str::to_owned);

        assert_eq!(provider.microsoft_tenant_mode(), Some(mode), "{tenant:?}");
    }

    // Only a Microsoft provider reads a tenant mode.
    let google = sample_provider("google", ExternalProviderKind::Google, "Google");
    assert_eq!(google.microsoft_tenant_mode(), None);
}

#[test]
fn a_custom_scope_list_must_keep_openid() {
    for (kind, fields) in [
        ("google", ""),
        ("microsoft", ""),
        (
            "oidc",
            "display_name = \"Acme SSO\"\nissuer = \"https://acme.okta.com/oauth2/default\"\n",
        ),
    ] {
        let document = format!(
            "[auth]\n[[auth.providers]]\nid = \"provider\"\nkind = \"{kind}\"\n{fields}client_id = \"client\"\nclient_secret_env = \"NEHA_AUTH_PROVIDER_SECRET\"\nscopes = [\"email\", \"profile\"]\n"
        );
        let root = auth_root(&document);

        let error = auth_with(
            root.path(),
            &[("NEHA_AUTH_PROVIDER_SECRET", "provider-secret")],
        )
        .unwrap_err();

        assert!(matches!(error, ConfigError::Invalid(_)), "{kind}: {error}");
        let message = error.to_string();
        assert!(
            message.contains("auth.providers[0].scopes"),
            "{kind}: {message}"
        );
        assert!(message.contains("openid"), "{kind}: {message}");
    }

    // The default set already carries `openid`, and GitHub speaks OAuth 2.0.
    let root = auth_root(&format!(
        "[auth]\n{}",
        google_provider("google", "NEHA_AUTH_GOOGLE_SECRET")
    ));
    auth_with(root.path(), &[("NEHA_AUTH_GOOGLE_SECRET", "google-secret")])
        .expect("a default Google provider");
}

#[test]
fn a_provider_id_must_be_a_short_lowercase_hyphenated_word() {
    let too_long = "a".repeat(33);
    for id in [
        "",
        "Google",
        "has space",
        "-leading",
        "trailing-",
        "under_score",
        "dot.id",
        too_long.as_str(),
    ] {
        let root = auth_root(&format!(
            "[auth]\n{}",
            google_provider(id, "NEHA_AUTH_GOOGLE_SECRET")
        ));

        let error = auth_with(root.path(), &[("NEHA_AUTH_GOOGLE_SECRET", "secret")]).unwrap_err();

        assert!(matches!(error, ConfigError::Invalid(_)), "{id:?}: {error}");
        assert!(
            error.to_string().contains("auth.providers[0].id"),
            "{id:?}: {error}"
        );
    }
}

#[test]
fn two_providers_cannot_share_an_id() {
    let document = format!(
        "[auth]\n{}{}",
        google_provider("google", "NEHA_AUTH_FIRST_SECRET"),
        google_provider("google", "NEHA_AUTH_SECOND_SECRET")
    );
    let root = auth_root(&document);

    let error = auth_with(
        root.path(),
        &[
            ("NEHA_AUTH_FIRST_SECRET", "first"),
            ("NEHA_AUTH_SECOND_SECRET", "second"),
        ],
    )
    .unwrap_err();

    assert!(error.to_string().contains("auth.providers"), "{error}");
    assert!(error.to_string().contains("google"), "{error}");
    assert!(error.to_string().contains("more than once"), "{error}");
}

#[test]
fn an_oidc_provider_requires_an_issuer_and_a_display_name() {
    let document = "[auth]\n[[auth.providers]]\nid = \"corp-okta\"\nkind = \"oidc\"\nclient_id = \"okta-client\"\nclient_secret_env = \"NEHA_AUTH_OKTA_SECRET\"\n";
    let root = auth_root(document);

    let error = auth_with(root.path(), &[("NEHA_AUTH_OKTA_SECRET", "okta-secret")]).unwrap_err();

    assert!(
        error
            .to_string()
            .contains("auth.providers[0].display_name is required"),
        "{error}"
    );

    let document = "[auth]\n[[auth.providers]]\nid = \"corp-okta\"\nkind = \"oidc\"\ndisplay_name = \"Acme SSO\"\nclient_id = \"okta-client\"\nclient_secret_env = \"NEHA_AUTH_OKTA_SECRET\"\n";
    let root = auth_root(document);

    let error = auth_with(root.path(), &[("NEHA_AUTH_OKTA_SECRET", "okta-secret")]).unwrap_err();

    assert!(
        error
            .to_string()
            .contains("auth.providers[0].issuer is required"),
        "{error}"
    );
}

#[test]
fn an_issuer_must_be_https_without_a_query_fragment_or_credential() {
    for issuer in [
        "http://acme.example.com/oauth2",
        "https://acme.example.com/oauth2?audience=1",
        "https://acme.example.com/oauth2#section",
        "https://user:pass@acme.example.com/oauth2",
        // To a URL parser `//` begins another authority, so this issuer names
        // a different host than it reads.
        "https://acme.example.com//oauth2",
        "https://acme.example.com/oauth2//default",
        "acme.example.com/oauth2",
        "",
    ] {
        let document = format!(
            "[auth]\n[[auth.providers]]\nid = \"corp-okta\"\nkind = \"oidc\"\ndisplay_name = \"Acme SSO\"\nissuer = \"{issuer}\"\nclient_id = \"okta-client\"\nclient_secret_env = \"NEHA_AUTH_OKTA_SECRET\"\n"
        );
        let root = auth_root(&document);

        let error =
            auth_with(root.path(), &[("NEHA_AUTH_OKTA_SECRET", "okta-secret")]).unwrap_err();

        assert!(
            matches!(error, ConfigError::Invalid(_)),
            "{issuer:?}: {error}"
        );
        assert!(
            error.to_string().contains("auth.providers[0].issuer"),
            "{issuer:?}: {error}"
        );
    }
}

#[test]
fn a_loopback_issuer_may_use_http_for_a_local_provider() {
    let document = "[auth]\n[[auth.providers]]\nid = \"corp-idp\"\nkind = \"oidc\"\ndisplay_name = \"Local IdP\"\nissuer = \"http://127.0.0.1:8099/oauth2\"\nclient_id = \"idp-client\"\nclient_secret_env = \"NEHA_AUTH_IDP_SECRET\"\n";
    let root = auth_root(document);

    let auth = auth_with(root.path(), &[("NEHA_AUTH_IDP_SECRET", "idp-secret")]).unwrap();

    assert_eq!(
        auth.provider("corp-idp").unwrap().issuer.as_deref(),
        Some("http://127.0.0.1:8099/oauth2")
    );
}

#[test]
fn a_preset_provider_cannot_carry_an_issuer() {
    let document = "[auth]\n[[auth.providers]]\nid = \"google\"\nkind = \"google\"\nissuer = \"https://accounts.google.com\"\nclient_id = \"google-client\"\nclient_secret_env = \"NEHA_AUTH_GOOGLE_SECRET\"\n";
    let root = auth_root(document);

    let error =
        auth_with(root.path(), &[("NEHA_AUTH_GOOGLE_SECRET", "google-secret")]).unwrap_err();

    assert!(
        error.to_string().contains("auth.providers[0].issuer"),
        "{error}"
    );
    assert!(
        error.to_string().contains("only allowed when kind"),
        "{error}"
    );
}

#[test]
fn an_oidc_provider_cannot_carry_a_microsoft_tenant() {
    let document = "[auth]\n[[auth.providers]]\nid = \"corp-okta\"\nkind = \"oidc\"\ndisplay_name = \"Acme SSO\"\nissuer = \"https://acme.okta.com/oauth2/default\"\ntenant = \"common\"\nclient_id = \"okta-client\"\nclient_secret_env = \"NEHA_AUTH_OKTA_SECRET\"\n";
    let root = auth_root(document);

    let error = auth_with(root.path(), &[("NEHA_AUTH_OKTA_SECRET", "okta-secret")]).unwrap_err();

    assert!(
        error.to_string().contains("auth.providers[0].tenant"),
        "{error}"
    );
    assert!(
        error.to_string().contains("only allowed when kind"),
        "{error}"
    );
}

#[test]
fn a_tenant_with_a_path_or_space_is_refused() {
    for tenant in [
        "../etc",
        "a/b",
        "..",
        "bad tenant",
        ".tenant",
        "tenant.",
        "a..b",
    ] {
        let document = format!(
            "[auth]\n[[auth.providers]]\nid = \"microsoft\"\nkind = \"microsoft\"\ntenant = \"{tenant}\"\nclient_id = \"microsoft-client\"\nclient_secret_env = \"NEHA_AUTH_MICROSOFT_SECRET\"\n"
        );
        let root = auth_root(&document);

        let error = auth_with(
            root.path(),
            &[("NEHA_AUTH_MICROSOFT_SECRET", "microsoft-secret")],
        )
        .unwrap_err();

        assert!(
            matches!(error, ConfigError::Invalid(_)),
            "{tenant:?}: {error}"
        );
        assert!(
            error.to_string().contains("auth.providers[0].tenant"),
            "{tenant:?}: {error}"
        );
    }
}

#[test]
fn a_provider_requires_a_secret_environment_variable_name() {
    let document = "[auth]\n[[auth.providers]]\nid = \"google\"\nkind = \"google\"\nclient_id = \"google-client\"\n";
    let root = auth_root(document);

    let error = auth_with(root.path(), &[]).unwrap_err();

    assert!(
        error
            .to_string()
            .contains("auth.providers[0].client_secret_env is required"),
        "{error}"
    );
}

#[test]
fn a_secret_environment_variable_must_be_set() {
    let root = auth_root(&format!(
        "[auth]\n{}",
        google_provider("google", "NEHA_AUTH_GOOGLE_SECRET")
    ));

    let error = auth_with(root.path(), &[]).unwrap_err();

    assert!(
        error.to_string().contains(
            "auth.providers[0].client_secret_env names `NEHA_AUTH_GOOGLE_SECRET`, which is not set"
        ),
        "{error}"
    );
}

#[test]
fn an_empty_or_control_secret_names_its_variable_without_echoing_the_value() {
    let root = auth_root(&format!(
        "[auth]\n{}",
        google_provider("google", "NEHA_AUTH_GOOGLE_SECRET")
    ));

    let empty = auth_with(root.path(), &[("NEHA_AUTH_GOOGLE_SECRET", "")]).unwrap_err();
    assert!(
        empty
            .to_string()
            .contains("names `NEHA_AUTH_GOOGLE_SECRET`, whose value is empty"),
        "{empty}"
    );

    let control = auth_with(
        root.path(),
        &[("NEHA_AUTH_GOOGLE_SECRET", "top-secret\nvalue")],
    )
    .unwrap_err();
    let message = control.to_string();
    assert!(message.contains("NEHA_AUTH_GOOGLE_SECRET"), "{message}");
    assert!(message.contains("control character"), "{message}");
    assert!(!message.contains("top-secret"), "{message}");
}

#[test]
fn an_environment_lookup_error_is_propagated() {
    let root = auth_root(&format!(
        "[auth]\n{}",
        google_provider("google", "NEHA_AUTH_GOOGLE_SECRET")
    ));

    let error = super::deployment_auth_lookup_with(root.path(), |name| {
        Err(ConfigError::Invalid(format!("{name} must be valid UTF-8")))
    })
    .unwrap_err();

    assert!(
        error.to_string().contains("NEHA_AUTH_GOOGLE_SECRET"),
        "{error}"
    );
}

#[test]
fn a_client_id_must_be_non_empty_without_control_characters() {
    // The TOML escape reaches the parser as a control character.
    for client_id in ["", "bad\\u0001"] {
        let document = format!(
            "[auth]\n[[auth.providers]]\nid = \"google\"\nkind = \"google\"\nclient_id = \"{client_id}\"\nclient_secret_env = \"NEHA_AUTH_GOOGLE_SECRET\"\n"
        );
        let root = auth_root(&document);

        let error =
            auth_with(root.path(), &[("NEHA_AUTH_GOOGLE_SECRET", "google-secret")]).unwrap_err();

        assert!(
            error.to_string().contains("auth.providers[0].client_id"),
            "{client_id:?}: {error}"
        );
    }
}

#[test]
fn an_allowed_email_domain_must_be_a_domain_and_is_deduplicated() {
    for domain in [
        "acme",
        "@acme.com",
        "ac me.com",
        "acme..com",
        "-acme.com",
        "acme.com.",
        "acme.com/path",
    ] {
        let document = format!(
            "[auth]\n[[auth.providers]]\nid = \"corp-okta\"\nkind = \"oidc\"\ndisplay_name = \"Acme SSO\"\nissuer = \"https://acme.okta.com/oauth2/default\"\nclient_id = \"okta-client\"\nclient_secret_env = \"NEHA_AUTH_OKTA_SECRET\"\nallowed_email_domains = [\"{domain}\"]\n"
        );
        let root = auth_root(&document);

        let error =
            auth_with(root.path(), &[("NEHA_AUTH_OKTA_SECRET", "okta-secret")]).unwrap_err();

        assert!(
            matches!(error, ConfigError::Invalid(_)),
            "{domain:?}: {error}"
        );
        assert!(
            error
                .to_string()
                .contains("auth.providers[0].allowed_email_domains[0]"),
            "{domain:?}: {error}"
        );
    }
}

#[test]
fn disabling_password_login_requires_at_least_one_provider() {
    let root = auth_root("[auth]\npassword_login = false\n");

    let error = auth_with(root.path(), &[]).unwrap_err();

    assert!(
        error.to_string().contains(
            "auth.password_login is false, so at least one auth.providers entry is required"
        ),
        "{error}"
    );
}

#[test]
fn disabling_password_login_with_a_provider_is_accepted() {
    let root = auth_root(&format!(
        "[auth]\npassword_login = false\n{}",
        google_provider("google", "NEHA_AUTH_GOOGLE_SECRET")
    ));

    let auth = auth_with(root.path(), &[("NEHA_AUTH_GOOGLE_SECRET", "google-secret")]).unwrap();

    assert!(!auth.password_login);
    assert_eq!(auth.providers.len(), 1);
}

#[test]
fn explicit_scopes_must_be_a_non_empty_list_of_short_whitespace_free_tokens() {
    for scopes in [
        "[]".to_owned(),
        "[\"has space\"]".to_owned(),
        "[\"tab\\there\"]".to_owned(),
        "[\"\"]".to_owned(),
        format!("[\"{}\"]", "a".repeat(129)),
    ] {
        let document = format!(
            "[auth]\n[[auth.providers]]\nid = \"corp-okta\"\nkind = \"oidc\"\ndisplay_name = \"Acme SSO\"\nissuer = \"https://acme.okta.com/oauth2/default\"\nclient_id = \"okta-client\"\nclient_secret_env = \"NEHA_AUTH_OKTA_SECRET\"\nscopes = {scopes}\n"
        );
        let root = auth_root(&document);

        let error =
            auth_with(root.path(), &[("NEHA_AUTH_OKTA_SECRET", "okta-secret")]).unwrap_err();

        assert!(
            matches!(error, ConfigError::Invalid(_)),
            "{scopes}: {error}"
        );
        assert!(
            error.to_string().contains("auth.providers[0].scopes"),
            "{scopes}: {error}"
        );
    }
}

#[test]
fn explicit_scopes_replace_the_default_set() {
    let document = "[auth]\n[[auth.providers]]\nid = \"corp-okta\"\nkind = \"oidc\"\ndisplay_name = \"Acme SSO\"\nissuer = \"https://acme.okta.com/oauth2/default\"\nclient_id = \"okta-client\"\nclient_secret_env = \"NEHA_AUTH_OKTA_SECRET\"\nscopes = [\"openid\", \"groups\"]\n";
    let root = auth_root(document);

    let auth = auth_with(root.path(), &[("NEHA_AUTH_OKTA_SECRET", "okta-secret")]).unwrap();

    assert_eq!(
        auth.provider("corp-okta").unwrap().scopes,
        ["openid", "groups"]
    );
}

#[test]
fn trust_unverified_email_is_refused_for_google_and_github() {
    for kind in ["google", "github"] {
        let document = format!(
            "[auth]\n[[auth.providers]]\nid = \"provider\"\nkind = \"{kind}\"\nclient_id = \"client\"\nclient_secret_env = \"NEHA_AUTH_PROVIDER_SECRET\"\ntrust_unverified_email = true\n"
        );
        let root = auth_root(&document);

        let error = auth_with(
            root.path(),
            &[("NEHA_AUTH_PROVIDER_SECRET", "provider-secret")],
        )
        .unwrap_err();

        assert!(matches!(error, ConfigError::Invalid(_)), "{kind}: {error}");
        let message = error.to_string();
        assert!(
            message.contains("auth.providers[0].trust_unverified_email"),
            "{kind}: {message}"
        );
        assert!(
            message.contains(
                "only allowed when kind = \"oidc\" or a single-tenant kind = \"microsoft\""
            ),
            "{kind}: {message}"
        );
    }
}

#[test]
fn an_unknown_auth_key_is_refused() {
    let root = auth_root("[auth]\npassword_logins = false\n");

    let error = auth_with(root.path(), &[]).unwrap_err();

    assert!(matches!(error, ConfigError::Parse { .. }), "{error}");
    assert!(error.to_string().contains("password_logins"), "{error}");
}

#[test]
fn an_unknown_provider_key_is_refused() {
    let document = "[auth]\n[[auth.providers]]\nid = \"google\"\nkind = \"google\"\ndisplay_nam = \"Google\"\nclient_id = \"google-client\"\nclient_secret_env = \"NEHA_AUTH_GOOGLE_SECRET\"\n";
    let root = auth_root(document);

    let error =
        auth_with(root.path(), &[("NEHA_AUTH_GOOGLE_SECRET", "google-secret")]).unwrap_err();

    assert!(matches!(error, ConfigError::Parse { .. }), "{error}");
    assert!(error.to_string().contains("display_nam"), "{error}");
}

#[test]
fn the_host_auth_section_wins_over_the_root_one() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(
        root.path().join("config.toml"),
        format!(
            "[auth]\n{}",
            google_provider("root-google", "NEHA_AUTH_ROOT_SECRET")
        ),
    )
    .unwrap();
    write_host_config(
        root.path(),
        &format!(
            "[auth]\n{}",
            google_provider("host-google", "NEHA_AUTH_HOST_SECRET")
        ),
    );

    let auth = auth_with(
        root.path(),
        &[
            ("NEHA_AUTH_ROOT_SECRET", "root-secret"),
            ("NEHA_AUTH_HOST_SECRET", "host-secret"),
        ],
    )
    .unwrap();

    assert!(auth.provider("host-google").is_some());
    assert!(auth.provider("root-google").is_none());
}

#[test]
fn a_host_file_without_an_auth_section_falls_back_to_the_root_one() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(
        root.path().join("config.toml"),
        format!(
            "[auth]\n{}",
            google_provider("root-google", "NEHA_AUTH_ROOT_SECRET")
        ),
    )
    .unwrap();
    write_host_config(root.path(), "[storage]\nbackend = \"local\"\n");

    let auth = auth_with(root.path(), &[("NEHA_AUTH_ROOT_SECRET", "root-secret")]).unwrap();

    assert!(auth.provider("root-google").is_some());
    assert_eq!(auth.providers.len(), 1);
}

#[test]
fn a_debug_dump_redacts_the_client_secret() {
    let root = auth_root(&format!(
        "[auth]\n{}",
        google_provider("google", "NEHA_AUTH_GOOGLE_SECRET")
    ));
    let auth = auth_with(
        root.path(),
        &[("NEHA_AUTH_GOOGLE_SECRET", "super-secret-value")],
    )
    .unwrap();

    let provider = format!("{:?}", auth.provider("google").unwrap());
    assert!(provider.contains("<redacted>"), "{provider}");
    assert!(!provider.contains("super-secret-value"), "{provider}");
    assert!(provider.contains("google"), "{provider}");

    let config = format!("{auth:?}");
    assert!(!config.contains("super-secret-value"), "{config}");
}

#[test]
fn a_local_deployment_refuses_configured_external_sign_in() {
    let root = auth_root(&format!(
        "[auth]\n{}",
        google_provider("google", "NEHA_AUTH_GOOGLE_SECRET")
    ));
    let auth = auth_with(root.path(), &[("NEHA_AUTH_GOOGLE_SECRET", "google-secret")]).unwrap();

    assert!(auth.validate_for(super::DeploymentMode::Standalone).is_ok());
    assert!(auth.validate_for(super::DeploymentMode::Cluster).is_ok());

    let error = auth.validate_for(super::DeploymentMode::Local).unwrap_err();
    assert!(
        error.to_string().contains(
            "a Local deployment does not offer external sign-in; the [auth] section belongs to a Hosted deployment"
        ),
        "{error}"
    );

    assert!(
        AuthConfig::default()
            .validate_for(super::DeploymentMode::Local)
            .is_ok()
    );
    let disabled = AuthConfig {
        password_login: false,
        providers: Vec::new(),
        ..AuthConfig::default()
    };
    assert!(disabled.validate_for(super::DeploymentMode::Local).is_err());
}

#[test]
fn a_provider_callback_address_ignores_a_trailing_slash_on_the_origin() {
    let provider = sample_provider("corp-okta", ExternalProviderKind::Oidc, "Acme SSO");

    assert_eq!(
        provider.redirect_uri("https://neha.example.com"),
        "https://neha.example.com/api/host/oauth/corp-okta/callback"
    );
    assert_eq!(
        provider.redirect_uri("https://neha.example.com/"),
        "https://neha.example.com/api/host/oauth/corp-okta/callback"
    );
    assert_eq!(
        provider.redirect_uri("https://neha.example.com///"),
        "https://neha.example.com/api/host/oauth/corp-okta/callback"
    );
}

#[test]
fn a_preset_brand_name_stands_in_for_an_omitted_display_name() {
    for (kind, brand) in [
        (ExternalProviderKind::Google, "Google"),
        (ExternalProviderKind::GitHub, "GitHub"),
        (ExternalProviderKind::Microsoft, "Microsoft"),
    ] {
        let provider = sample_provider("preset", kind, "");
        assert_eq!(provider.brand_display_name(), brand);
    }

    let oidc = sample_provider("corp-okta", ExternalProviderKind::Oidc, "Acme SSO");
    assert_eq!(oidc.brand_display_name(), "Acme SSO");
}

#[test]
fn a_provider_allow_sign_up_overrides_the_deployment_registration_mode() {
    let auth = AuthConfig::default();
    let mut provider = sample_provider("corp-okta", ExternalProviderKind::Oidc, "Acme SSO");

    assert!(auth.allows_sign_up(&provider, true));
    assert!(!auth.allows_sign_up(&provider, false));

    provider.allow_sign_up = Some(true);
    assert!(auth.allows_sign_up(&provider, false));

    provider.allow_sign_up = Some(false);
    assert!(!auth.allows_sign_up(&provider, true));
}

#[test]
fn a_space_config_tolerates_the_deployment_auth_section() {
    // A Cluster deployment copies its root config.toml into every Space home,
    // so the Space parser must accept the deployment-wide section it ignores.
    let document = r#"
[auth]
password_login = true

[[auth.providers]]
id = "google"
kind = "google"
client_id = "google-client"
client_secret_env = "NEHA_AUTH_GOOGLE_SECRET"
"#;
    let (_dir, home) = home_with(document);

    let config = load_without_env(&home).unwrap();

    assert!(config.mcp.oauth_clients.is_empty());
}

fn os_env_lookup<'a>(
    values: &'a [(&'a str, &'a str)],
) -> impl FnMut(&str) -> Option<std::ffi::OsString> + 'a {
    move |name| {
        values
            .iter()
            .find_map(|(key, value)| (*key == name).then(|| std::ffi::OsString::from(value)))
    }
}

#[test]
fn database_plan_parses_and_validates_modes_and_redacts_debug() {
    use super::{DatabasePlan, DeploymentMode};

    assert_eq!(
        DatabasePlan::from_env_lookup(DeploymentMode::Local, os_env_lookup(&[])).unwrap(),
        DatabasePlan::Sqlite
    );
    assert_eq!(
        DatabasePlan::from_env_lookup(
            DeploymentMode::Local,
            os_env_lookup(&[("NEHA_DATABASE_URL", "sqlite:///tmp/space.db")]),
        )
        .unwrap(),
        DatabasePlan::Sqlite
    );
    assert!(
        DatabasePlan::from_env_lookup(
            DeploymentMode::Local,
            os_env_lookup(&[("NEHA_DATABASE_URL", "postgres://user:secret@127.0.0.1/neha")]),
        )
        .is_err()
    );
    for deployment in [DeploymentMode::Standalone, DeploymentMode::Cluster] {
        for values in [
            &[][..],
            &[("NEHA_DATABASE_URL", "")][..],
            &[("NEHA_DATABASE_URL", "sqlite:///tmp/space.db")][..],
            &[("NEHA_DATABASE_URL", "mysql://127.0.0.1/neha")][..],
            &[
                ("NEHA_DATABASE_URL", "postgres://u:p@127.0.0.1/neha"),
                ("NEHA_PG_MAX_CONNECTIONS", "1"),
            ][..],
            &[
                ("NEHA_DATABASE_URL", "postgres://u:p@127.0.0.1/neha"),
                ("NEHA_PG_MAX_CONNECTIONS", "abc"),
            ][..],
            &[
                ("NEHA_DATABASE_URL", "postgres://u:p@127.0.0.1/neha"),
                ("NEHA_PG_INIT_DATABASE_URL", "sqlite:///tmp/init.db"),
            ][..],
            &[
                ("NEHA_DATABASE_URL", "postgres://u:p@127.0.0.1/neha"),
                ("NEHA_PG_STATEMENT_CACHE", "-1"),
            ][..],
        ] {
            assert!(
                DatabasePlan::from_env_lookup(deployment, os_env_lookup(values)).is_err(),
                "{deployment:?}: {values:?}"
            );
        }
    }

    let plan = DatabasePlan::from_env_lookup(
        DeploymentMode::Cluster,
        os_env_lookup(&[
            (
                "NEHA_DATABASE_URL",
                " postgresql://runtime:RUNTIME_SECRET@db.internal/neha ",
            ),
            (
                "NEHA_PG_INIT_DATABASE_URL",
                " postgres://owner:OWNER_SECRET@db.internal/neha ",
            ),
            ("NEHA_PG_MAX_CONNECTIONS", " 16 "),
            ("NEHA_PG_STATEMENT_CACHE", " 64 "),
        ]),
    )
    .unwrap();
    assert_eq!(
        plan,
        DatabasePlan::Postgres {
            url: "postgresql://runtime:RUNTIME_SECRET@db.internal/neha".to_owned(),
            init_url: Some("postgres://owner:OWNER_SECRET@db.internal/neha".to_owned()),
            max_connections: Some(16),
            statement_cache: Some(64),
        }
    );
    let debug = format!("{plan:?}");
    assert!(!debug.contains("RUNTIME_SECRET"), "{debug}");
    assert!(!debug.contains("OWNER_SECRET"), "{debug}");

    // Empty NEHA_PG_INIT_DATABASE_URL disables owner-side startup setup
    // (used when Compose or K8s overrides an external DB initialized out of band).
    let no_init = DatabasePlan::from_env_lookup(
        DeploymentMode::Standalone,
        os_env_lookup(&[
            (
                "NEHA_DATABASE_URL",
                "postgres://runtime:pw@db.internal/neha",
            ),
            ("NEHA_PG_INIT_DATABASE_URL", "   "),
        ]),
    )
    .unwrap();
    assert_eq!(
        no_init,
        DatabasePlan::Postgres {
            url: "postgres://runtime:pw@db.internal/neha".to_owned(),
            init_url: None,
            max_connections: None,
            statement_cache: None,
        }
    );
}

#[test]
fn deployment_plan_enforces_local_standalone_and_cluster_rules() {
    use super::{
        DEFAULT_PASSIVATION_IDLE, DatabasePlan, DeploymentMode, DeploymentPlan, WorkerPlan,
    };

    let kek_hex = "ab".repeat(32);

    // Local ignores NEHA_KEK, defaults to SQLite + LocalOnly + 300s passivation.
    let local = DeploymentPlan::from_env_lookup(
        Storage::Local,
        false,
        None,
        true,
        os_env_lookup(&[
            ("NEHA_KEK", &kek_hex),
            ("NEHA_GATEWAY_URL", " https://gw.example/ "),
        ]),
    )
    .unwrap();
    assert_eq!(local.deployment, DeploymentMode::Local);
    assert_eq!(local.database, DatabasePlan::Sqlite);
    assert!(local.kek.is_none());
    assert!(matches!(local.workers, WorkerPlan::LocalOnly));
    assert!(!local.policy.security.require_email);
    assert_eq!(local.passivation_idle, DEFAULT_PASSIVATION_IDLE);
    assert_eq!(local.gateway_url.as_deref(), Some("https://gw.example"));
    assert!(local.local_push_relay_url.is_none());

    let local_custom = DeploymentPlan::from_env_lookup(
        Storage::Local,
        false,
        None,
        true,
        os_env_lookup(&[("NEHA_PUSH_RELAY_URL", "https://relay.example.com")]),
    )
    .unwrap();
    assert_eq!(
        local_custom.local_push_relay_url.as_deref(),
        Some("https://relay.example.com/api/push-relay")
    );
    assert!(
        DeploymentPlan::from_env_lookup(
            Storage::Local,
            false,
            None,
            true,
            os_env_lookup(&[("NEHA_PUSH_RELAY_URL", "http://relay.example.com")]),
        )
        .is_err(),
        "a Local push relay URL must use https"
    );

    // Standalone requires PostgreSQL, allows local File storage and optional KEK,
    // and enforces WorkerPlan mutual exclusion and policy overrides.
    assert!(
        DeploymentPlan::from_env_lookup(
            Storage::Local,
            false,
            None,
            true,
            os_env_lookup(&[("NEHA_DEPLOYMENT_MODE", "standalone")]),
        )
        .is_err(),
        "Standalone without PostgreSQL must be refused"
    );
    let standalone = DeploymentPlan::from_env_lookup(
        Storage::Local,
        true,
        Some("neha.example"),
        true,
        os_env_lookup(&[
            ("NEHA_DEPLOYMENT_MODE", "standalone"),
            ("NEHA_DATABASE_URL", "postgres://neha@db.internal/neha"),
            ("NEHA_KEK", &kek_hex),
            ("NEHA_WORKER_SUPERVISOR_URL", "http://supervisor:8787/"),
            ("NEHA_CONTAINERIZED", "1"),
            ("NEHA_MAX_SPACES", "12"),
            ("NEHA_OUTBOUND_ALLOWLIST", "10.20.0.0/16"),
            ("NEHA_OUTBOUND_PROXY", "http://proxy.internal:3128"),
        ]),
    )
    .unwrap();
    assert_eq!(standalone.deployment, DeploymentMode::Standalone);
    assert!(standalone.database.is_postgres());
    assert!(standalone.kek.is_some());
    assert!(standalone.workers.is_supervisor());
    assert!(standalone.containerized);
    assert_eq!(standalone.policy.max_spaces, Some(12));
    assert!(!standalone.policy.security.allow_private_endpoints);
    assert_eq!(
        standalone.policy.security.outbound_proxy.as_deref(),
        Some("http://proxy.internal:3128")
    );
    let scoped = standalone.workers.for_space("space-1", "team.neha.example");
    assert!(scoped.is_supervisor());
    assert!(matches!(
        WorkerPlan::Disabled.for_space("space-1", "team.neha.example"),
        WorkerPlan::Disabled
    ));

    // WorkerPlan rejects mutual exclusion across all topologies.
    let conflict = DeploymentPlan::from_env_lookup(
        Storage::Local,
        false,
        None,
        true,
        os_env_lookup(&[
            ("NEHA_WORKER_SUPERVISOR_URL", "http://supervisor:8787"),
            ("NEHA_WORKERS_DISABLED", "true"),
        ]),
    )
    .unwrap_err();
    assert!(
        conflict.to_string().contains("mutually exclusive"),
        "{conflict}"
    );

    // Cluster with space_resources=true requires PG, S3, KEK, Gateway secret, and explicit WorkerPlan.
    let cluster_base = [
        ("NEHA_DEPLOYMENT_MODE", "cluster"),
        ("NEHA_DATABASE_URL", "postgres://neha@db.internal/neha"),
        ("NEHA_KEK", kek_hex.as_str()),
        ("NEHA_GATEWAY_SECRET", "gateway-secret"),
        ("NEHA_WORKERS_DISABLED", "true"),
    ];
    let cluster = DeploymentPlan::from_env_lookup(
        Storage::S3(base_s3("tenants")),
        true,
        Some("neha.example"),
        true,
        os_env_lookup(&cluster_base),
    )
    .unwrap();
    assert_eq!(cluster.deployment, DeploymentMode::Cluster);
    assert!(cluster.database.is_postgres());
    assert!(cluster.kek.is_some());
    assert!(cluster.workers.is_disabled());

    // Missing S3 in Cluster (space_resources=true) is refused.
    assert!(
        DeploymentPlan::from_env_lookup(
            Storage::Local,
            true,
            Some("neha.example"),
            true,
            os_env_lookup(&cluster_base),
        )
        .is_err()
    );

    // Stateless Host (space_resources=false) in Cluster needs PG + Gateway secret,
    // not S3, KEK, or Workers.
    let stateless_host = DeploymentPlan::from_env_lookup(
        Storage::Local,
        true,
        Some("neha.example"),
        false,
        os_env_lookup(&[
            ("NEHA_DEPLOYMENT_MODE", "cluster"),
            ("NEHA_DATABASE_URL", "postgres://neha@db.internal/neha"),
            ("NEHA_GATEWAY_SECRET", "gateway-secret"),
        ]),
    )
    .unwrap();
    assert_eq!(stateless_host.deployment, DeploymentMode::Cluster);
    assert!(stateless_host.kek.is_none());
    assert!(stateless_host.workers.is_disabled());
}

#[test]
fn worker_desktop_limit_ceilings_are_validated_during_startup() {
    use super::{DeploymentMode, WorkerPlan};

    for (variable, value) in [
        ("NEHA_MAX_HOSTED_COMPUTERS_PER_USER", "0"),
        ("NEHA_MAX_HOSTED_COMPUTERS_PER_SPACE", "invalid"),
    ] {
        let error =
            WorkerPlan::from_env_lookup(DeploymentMode::Standalone, true, |name| match name {
                "NEHA_WORKER_SUPERVISOR_URL" => Some("http://supervisor:8787".into()),
                "NEHA_MAX_HOSTED_COMPUTERS_PER_USER" | "NEHA_MAX_HOSTED_COMPUTERS_PER_SPACE" => {
                    (name == variable).then(|| value.into())
                }
                _ => None,
            })
            .unwrap_err();
        assert!(error.to_string().contains(variable), "{error}");
    }

    let workers =
        WorkerPlan::from_env_lookup(DeploymentMode::Standalone, true, |name| match name {
            "NEHA_WORKER_SUPERVISOR_URL" => Some("http://supervisor:8787".into()),
            "NEHA_HOSTED_COMPUTERS_PER_SPACE" => Some("4".into()),
            "NEHA_MAX_HOSTED_COMPUTERS_PER_SPACE" => Some("4".into()),
            _ => None,
        })
        .unwrap();
    assert_eq!(
        workers.supervisor().unwrap().desktop_limit_ceilings(),
        (Some(4), Some(4))
    );
}

#[test]
fn passivation_idle_keeps_default_and_positive_bounds() {
    use super::{DEFAULT_PASSIVATION_IDLE, DeploymentPlan};

    for raw in [
        None,
        Some(""),
        Some("   "),
        Some("0"),
        Some("-5"),
        Some("abc"),
    ] {
        let values: Vec<(&str, &str)> = raw
            .map(|value| vec![("NEHA_PASSIVATION_IDLE_SECONDS", value)])
            .unwrap_or_default();
        let plan = DeploymentPlan::from_env_lookup(
            Storage::Local,
            false,
            None,
            true,
            os_env_lookup(&values),
        )
        .unwrap();
        assert_eq!(plan.passivation_idle, DEFAULT_PASSIVATION_IDLE, "{raw:?}");
    }

    for (raw, expected) in [("1", 1), (" 3600 ", 3600)] {
        let plan = DeploymentPlan::from_env_lookup(
            Storage::Local,
            false,
            None,
            true,
            os_env_lookup(&[("NEHA_PASSIVATION_IDLE_SECONDS", raw)]),
        )
        .unwrap();
        assert_eq!(
            plan.passivation_idle,
            Duration::from_secs(expected),
            "{raw:?}"
        );
    }
}

#[test]
fn workspace_archive_policy_defaults_to_off_and_validates_its_bounds() {
    use super::{
        MAX_WORKSPACE_ARCHIVE_IDLE_DAYS, WorkspaceArchivePolicy,
        workspace_archive_policy_from_lookup,
    };

    assert_eq!(
        workspace_archive_policy_from_lookup(os_env_lookup(&[])).unwrap(),
        WorkspaceArchivePolicy::default(),
        "an unset deployment keeps archiving off"
    );
    for raw in ["", "  ", "0"] {
        let policy = workspace_archive_policy_from_lookup(os_env_lookup(&[(
            "NEHA_WORKING_DIR_ARCHIVE_IDLE_DAYS",
            raw,
        )]))
        .unwrap();
        assert_eq!(policy.idle_days, 0, "{raw:?}");
        assert!(policy.enabled);
        assert!(!policy.is_active());
    }
    for (raw, expected) in [("7", 7), (" 14 ", 14), ("3650", 3650)] {
        let policy = workspace_archive_policy_from_lookup(os_env_lookup(&[(
            "NEHA_WORKING_DIR_ARCHIVE_IDLE_DAYS",
            raw,
        )]))
        .unwrap();
        assert_eq!(
            policy,
            WorkspaceArchivePolicy {
                idle_days: expected,
                enabled: true
            },
            "{raw:?}"
        );
        assert!(policy.is_active());
    }
    for raw in ["-1", "abc", "1.5", "3651", "18446744073709551616"] {
        let error = workspace_archive_policy_from_lookup(os_env_lookup(&[(
            "NEHA_WORKING_DIR_ARCHIVE_IDLE_DAYS",
            raw,
        )]))
        .unwrap_err();
        assert!(
            matches!(&error, ConfigError::Invalid(message) if message.contains(
                &format!("0 through {MAX_WORKSPACE_ARCHIVE_IDLE_DAYS}")
            )),
            "{raw:?}: {error}"
        );
    }
    // An always-on deployment never archives and never schedules an archive
    // wake, matching the Worker configuration's accepted true values.
    for truthy in ["1", "true", "yes"] {
        let policy = workspace_archive_policy_from_lookup(os_env_lookup(&[
            ("NEHA_WORKING_DIR_ARCHIVE_IDLE_DAYS", "7"),
            ("NEHA_WORKER_ALWAYS_ON", truthy),
        ]))
        .unwrap();
        assert_eq!(policy.idle_days, 7);
        assert!(!policy.enabled, "{truthy}");
        assert!(!policy.is_active());
    }
    for falsy in ["0", "false", "no"] {
        let policy = workspace_archive_policy_from_lookup(os_env_lookup(&[
            ("NEHA_WORKING_DIR_ARCHIVE_IDLE_DAYS", "7"),
            ("NEHA_WORKER_ALWAYS_ON", falsy),
        ]))
        .unwrap();
        assert!(policy.enabled, "{falsy}");
        assert!(policy.is_active());
    }
    // Legacy `NEHA_WORKSPACE_ARCHIVE_IDLE_DAYS` remains honored when the new
    // name is unset, and canonical takes precedence when both are set.
    let legacy = workspace_archive_policy_from_lookup(os_env_lookup(&[(
        "NEHA_WORKSPACE_ARCHIVE_IDLE_DAYS",
        "14",
    )]))
    .unwrap();
    assert_eq!(legacy.idle_days, 14);
    let canonical_wins = workspace_archive_policy_from_lookup(os_env_lookup(&[
        ("NEHA_WORKING_DIR_ARCHIVE_IDLE_DAYS", "5"),
        ("NEHA_WORKSPACE_ARCHIVE_IDLE_DAYS", "14"),
    ]))
    .unwrap();
    assert_eq!(canonical_wins.idle_days, 5);
}

#[test]
fn compute_pool_helpers_delegate_to_the_canonical_contract() {
    let cases = [
        "", "default", "a", "0", "pool-a", "a-", "a--b", "A", "a_b", "-a", "a b", "é", "\0",
        "a\u{7f}",
    ];
    for value in cases {
        assert_eq!(
            super::valid_compute_pool(value),
            neha::compute_pool::valid_compute_pool(value),
            "{value:?}"
        );
    }
    let boundary = "a".repeat(super::COMPUTE_POOL_MAX_LEN);
    assert!(super::valid_compute_pool(&boundary));
    assert!(!super::valid_compute_pool(&format!("{boundary}a")));
    assert_eq!(
        super::DEFAULT_COMPUTE_POOL,
        neha::compute_pool::DEFAULT_COMPUTE_POOL
    );
    assert_eq!(
        super::COMPUTE_POOL_MAX_LEN,
        neha::compute_pool::COMPUTE_POOL_MAX_LEN
    );
}

#[test]
fn event_retention_policy_validates_env_and_defaults_to_seven_days() {
    let unset = super::event_retention_policy_from_lookup(|_| None).unwrap();
    assert_eq!(unset.retention_days, super::DEFAULT_EVENT_RETENTION_DAYS);
    assert!(unset.is_active());

    let empty = super::event_retention_policy_from_lookup(|name| {
        (name == "NEHA_EVENT_RETENTION_DAYS").then(|| std::ffi::OsString::from("   "))
    })
    .unwrap();
    assert_eq!(empty.retention_days, super::DEFAULT_EVENT_RETENTION_DAYS);
    assert!(empty.is_active());

    let disabled = super::event_retention_policy_from_lookup(|name| {
        (name == "NEHA_EVENT_RETENTION_DAYS").then(|| std::ffi::OsString::from("0"))
    })
    .unwrap();
    assert_eq!(disabled.retention_days, 0);
    assert!(!disabled.is_active());

    let max = super::event_retention_policy_from_lookup(|name| {
        (name == "NEHA_EVENT_RETENTION_DAYS")
            .then(|| std::ffi::OsString::from(super::MAX_EVENT_RETENTION_DAYS.to_string()))
    })
    .unwrap();
    assert_eq!(max.retention_days, super::MAX_EVENT_RETENTION_DAYS);
    assert!(max.is_active());

    for invalid in ["-1", "abc", "3651", "99999"] {
        let error = super::event_retention_policy_from_lookup(|name| {
            (name == "NEHA_EVENT_RETENTION_DAYS").then(|| std::ffi::OsString::from(invalid))
        })
        .unwrap_err();
        assert!(
            error.to_string().contains("NEHA_EVENT_RETENTION_DAYS"),
            "{invalid}: {error}"
        );
    }
}

#[test]
fn public_pages_stay_off_until_a_hosted_deployment_names_an_origin() {
    use super::{DeploymentMode, SpaceConfig};

    assert_eq!(
        SpaceConfig::default().public_pages,
        PublicPagesConfig::default(),
        "a running Space without configuration serves no public Pages"
    );
    let dir = tempfile::tempdir().unwrap();
    let home = Home::open(dir.path()).unwrap();

    // An origin alone turns linking on in every Hosted deployment; a Local
    // deployment keeps it off.
    let config = load_with_public_pages(
        &home,
        &[("NEHA_PUBLIC_PAGES_ORIGIN", " https://pages.example.com/ ")],
    )
    .unwrap();
    assert_eq!(
        config.public_pages,
        PublicPagesConfig {
            origin: Some("https://pages.example.com".to_owned()),
            allow_public_page_links: true,
        }
    );
    let runtime = config.runtime(DeploymentPolicy::default());
    assert_eq!(runtime.public_pages, config.public_pages);
    assert!(
        !runtime.public_pages_enabled(DeploymentMode::Local),
        "a Local deployment serves nothing publicly"
    );
    assert!(runtime.public_pages_enabled(DeploymentMode::Standalone));
    assert!(
        runtime.public_pages_enabled(DeploymentMode::Cluster),
        "a Cluster deployment serves public Pages through its Space directory"
    );
    let subdomain = config.runtime(
        DeploymentPolicy::resolve(
            DeploymentMode::Standalone,
            true,
            Some("neha.example.com"),
            false,
            false,
            None,
        )
        .unwrap(),
    );
    assert!(
        subdomain.public_pages_enabled(DeploymentMode::Standalone),
        "a Hosted multi-Space/Subdomain deployment routes public Pages by Space id"
    );
    assert_eq!(
        subdomain
            .public_pages_link(
                DeploymentMode::Standalone,
                "01890a5d-ac96-774b-bcce-b302099a8057",
                "token",
            )
            .as_deref(),
        Some("https://pages.example.com/p/01890a5d-ac96-774b-bcce-b302099a8057/token")
    );
    assert_eq!(
        runtime
            .public_pages_link(DeploymentMode::Standalone, "ignored", "token")
            .as_deref(),
        Some("https://pages.example.com/p/token"),
        "the Standalone SingleOrigin link stays /p/<token>"
    );

    // The link switch turns linking off, and the file's origin still loads.
    let config = load_with_public_pages(
        &home,
        &[
            ("NEHA_PUBLIC_PAGES_ORIGIN", "https://pages.example.com"),
            ("NEHA_ALLOW_PUBLIC_PAGE_LINKS", "0"),
        ],
    )
    .unwrap();
    assert_eq!(
        config.public_pages,
        PublicPagesConfig {
            origin: Some("https://pages.example.com".to_owned()),
            allow_public_page_links: false,
        }
    );
    assert!(
        !config
            .runtime(DeploymentPolicy::default())
            .public_pages_enabled(DeploymentMode::Cluster),
        "the link switch turns public Pages off even on a Cluster deployment"
    );
    assert_eq!(
        config
            .runtime(DeploymentPolicy::default())
            .public_pages_link(DeploymentMode::Cluster, "ignored", "token"),
        None
    );

    // A switch without an origin has nothing to link to.
    let config =
        load_with_public_pages(&home, &[("NEHA_ALLOW_PUBLIC_PAGE_LINKS", "true")]).unwrap();
    assert_eq!(config.public_pages, PublicPagesConfig::default());

    // A loopback origin serves a local test of a hosted deployment.
    let config = load_with_public_pages(
        &home,
        &[("NEHA_PUBLIC_PAGES_ORIGIN", "http://localhost:8090")],
    )
    .unwrap();
    assert_eq!(
        config.public_pages.origin.as_deref(),
        Some("http://localhost:8090")
    );
    assert!(
        config
            .runtime(DeploymentPolicy::default())
            .public_pages_enabled(DeploymentMode::Standalone)
    );
}

#[test]
fn public_template_links_follow_the_public_pages_gate_and_route_shape() {
    use super::{DeploymentMode, SpaceConfig};

    let space_id = "01890a5d-ac96-774b-bcce-b302099a8057";
    assert_eq!(
        SpaceConfig::default().public_template_link(DeploymentMode::Standalone, space_id, "token"),
        None,
        "a Space without a public origin has no template link"
    );

    let dir = tempfile::tempdir().unwrap();
    let home = Home::open(dir.path()).unwrap();
    let config = load_with_public_pages(
        &home,
        &[("NEHA_PUBLIC_PAGES_ORIGIN", "https://pages.example.com/")],
    )
    .unwrap();
    let single = config.runtime(DeploymentPolicy::default());
    assert_eq!(
        single
            .public_template_link(DeploymentMode::Standalone, "ignored", "token")
            .as_deref(),
        Some("https://pages.example.com/t/token"),
        "the Standalone SingleOrigin template link stays /t/<token>"
    );
    for deployment in [DeploymentMode::Standalone, DeploymentMode::Cluster] {
        let scoped = config.runtime(
            DeploymentPolicy::resolve(
                deployment,
                true,
                Some("neha.example.com"),
                false,
                false,
                None,
            )
            .unwrap(),
        );
        assert_eq!(
            scoped.public_template_link(deployment, space_id, "token"),
            Some(format!("https://pages.example.com/t/{space_id}/token")),
            "{deployment:?} routes a template link by Space id"
        );
    }
    assert_eq!(
        single.public_template_link(DeploymentMode::Local, space_id, "token"),
        None,
        "a Local deployment never serves a public template link"
    );

    let config = load_with_public_pages(
        &home,
        &[
            ("NEHA_PUBLIC_PAGES_ORIGIN", "https://pages.example.com"),
            ("NEHA_ALLOW_PUBLIC_PAGE_LINKS", "0"),
        ],
    )
    .unwrap();
    assert_eq!(
        config
            .runtime(DeploymentPolicy::default())
            .public_template_link(DeploymentMode::Standalone, space_id, "token"),
        None,
        "the shared public-pages switch also gates template links"
    );
}

#[test]
fn a_deployment_public_pages_origin_must_stay_outside_its_domain_and_space_wildcard() {
    use super::DeploymentPlan;

    let cluster_base = [
        ("NEHA_DEPLOYMENT_MODE", "cluster"),
        ("NEHA_DATABASE_URL", "postgres://neha@db.internal/neha"),
        (
            "NEHA_KEK",
            "abababababababababababababababababababababababababababababababab",
        ),
        ("NEHA_GATEWAY_SECRET", "gateway-secret"),
        ("NEHA_WORKERS_DISABLED", "true"),
    ];
    let plan_with_origin = |origin: &str| {
        let mut values = cluster_base.to_vec();
        values.push(("NEHA_PUBLIC_PAGES_ORIGIN", origin));
        DeploymentPlan::from_env_lookup(
            Storage::S3(base_s3("tenants")),
            true,
            Some("neha.example.com"),
            true,
            os_env_lookup(&values),
        )
    };
    for refused in [
        "https://neha.example.com",
        "https://team.neha.example.com",
        "https://a.b.neha.example.com",
    ] {
        let error = plan_with_origin(refused).unwrap_err();
        assert!(
            error.to_string().contains("must differ"),
            "{refused}: {error}"
        );
    }
    assert!(
        plan_with_origin("https://pages.example.net").is_ok(),
        "a public origin outside the deployment namespace is accepted"
    );

    // A single-origin deployment reserves only its root domain; a subdomain
    // of that domain is not a Space namespace there.
    let single_origin = DeploymentPlan::from_env_lookup(
        Storage::Local,
        false,
        Some("neha.example.com"),
        true,
        os_env_lookup(&[
            ("NEHA_DEPLOYMENT_MODE", "standalone"),
            ("NEHA_DATABASE_URL", "postgres://neha@db.internal/neha"),
            (
                "NEHA_KEK",
                "abababababababababababababababababababababababababababababababab",
            ),
            ("NEHA_WORKER_SUPERVISOR_URL", "http://supervisor:8787"),
            ("NEHA_PUBLIC_PAGES_ORIGIN", "https://pages.neha.example.com"),
        ]),
    );
    assert!(
        single_origin.is_ok(),
        "SingleOrigin has no Space subdomain namespace"
    );
    assert!(
        DeploymentPlan::from_env_lookup(
            Storage::Local,
            false,
            Some("neha.example.com"),
            true,
            os_env_lookup(&[
                ("NEHA_DEPLOYMENT_MODE", "standalone"),
                ("NEHA_DATABASE_URL", "postgres://neha@db.internal/neha"),
                (
                    "NEHA_KEK",
                    "abababababababababababababababababababababababababababababababab"
                ),
                ("NEHA_WORKER_SUPERVISOR_URL", "http://supervisor:8787"),
                ("NEHA_PUBLIC_PAGES_ORIGIN", "https://neha.example.com"),
            ]),
        )
        .is_err(),
        "the deployment root domain is refused in SingleOrigin too"
    );
}

#[test]
fn reading_a_cold_spaces_public_pages_config_does_not_create_its_home() {
    let directory = tempfile::tempdir().unwrap();
    let cold = directory.path().join("spaces/cold");
    let config =
        Config::load_with_storage_at_lookup(&cold, Some(Storage::Local), || Ok(None), |_| None)
            .unwrap();
    assert_eq!(config.public_pages, PublicPagesConfig::default());
    assert!(
        !cold.exists(),
        "a cold Host check must not prepare the Space"
    );
}

#[test]
fn public_pages_configuration_names_its_variable_when_invalid() {
    let dir = tempfile::tempdir().unwrap();
    let home = Home::open(dir.path()).unwrap();

    for bad in [
        "pages.example.com",
        "http://pages.example.com",
        "https://pages.example.com/pages",
        "https://pages.example.com/?q=1",
        "https://user:secret@pages.example.com",
    ] {
        let error =
            load_with_public_pages(&home, &[("NEHA_PUBLIC_PAGES_ORIGIN", bad)]).unwrap_err();
        assert!(
            matches!(&error, ConfigError::Invalid(message) if message.contains("NEHA_PUBLIC_PAGES_ORIGIN")),
            "{bad:?}: {error}"
        );
        assert!(
            !error.to_string().contains("secret"),
            "{bad:?}: the refused value is not echoed: {error}"
        );
    }
    for bad in ["yes", "on", "2", "maybe"] {
        let error =
            load_with_public_pages(&home, &[("NEHA_ALLOW_PUBLIC_PAGE_LINKS", bad)]).unwrap_err();
        assert!(
            matches!(&error, ConfigError::Invalid(message) if message.contains("NEHA_ALLOW_PUBLIC_PAGE_LINKS")),
            "{bad:?}: {error}"
        );
    }
}

#[test]
fn the_public_pages_section_reads_the_file_and_the_environment_wins() {
    let (_dir, home) = home_with("[public_pages]\norigin = \"https://pages.example.com/\"\n");
    let config = load_without_env(&home).unwrap();
    assert_eq!(
        config.public_pages,
        PublicPagesConfig {
            origin: Some("https://pages.example.com".to_owned()),
            allow_public_page_links: true,
        },
        "an origin without a switch allows linking"
    );
    let config =
        load_with_public_pages(&home, &[("NEHA_ALLOW_PUBLIC_PAGE_LINKS", "false")]).unwrap();
    assert!(
        !config.public_pages.allow_public_page_links,
        "the environment wins over the file"
    );
    assert_eq!(
        config.public_pages.origin.as_deref(),
        Some("https://pages.example.com")
    );
    let config = load_with_public_pages(
        &home,
        &[("NEHA_PUBLIC_PAGES_ORIGIN", "https://other.example.com")],
    )
    .unwrap();
    assert_eq!(
        config.public_pages,
        PublicPagesConfig {
            origin: Some("https://other.example.com".to_owned()),
            allow_public_page_links: true,
        },
        "an origin from the environment replaces the file's"
    );

    // A file switch without an origin has nothing to link to.
    let (_dir, home) = home_with("[public_pages]\nallow_public_page_links = true\n");
    let config = load_without_env(&home).unwrap();
    assert_eq!(config.public_pages, PublicPagesConfig::default());

    // The section is strict: an unknown key or a value of the wrong type is a
    // parse failure, and a refused origin names its key.
    let (_dir, home) = home_with("[public_pages]\norigi = \"https://pages.example.com\"\n");
    assert!(matches!(
        load_without_env(&home),
        Err(ConfigError::Parse { .. })
    ));
    let (_dir, home) = home_with("[public_pages]\nallow_public_page_links = \"yes\"\n");
    assert!(matches!(
        load_without_env(&home),
        Err(ConfigError::Parse { .. })
    ));
    let (_dir, home) = home_with("[public_pages]\norigin = \"http://pages.example.com\"\n");
    let error = load_without_env(&home).unwrap_err();
    assert!(
        matches!(&error, ConfigError::Invalid(message) if message.contains("public_pages.origin")),
        "{error}"
    );
}

#[test]
fn features_section_and_env_precedence_resolve_deterministically() {
    use neha::flags::{FeatureFlag, FlagReason, FlagRule, LabsOverride};

    let os_entries = |pairs: &[(&str, &str)]| {
        pairs
            .iter()
            .map(|(k, v)| (std::ffi::OsString::from(k), std::ffi::OsString::from(v)))
            .collect::<Vec<_>>()
    };

    // TOML supports both bool and string rule forms.
    let (_dir, home) = home_with(
        "[features]\n\
         channel_weixin = false\n\
         channel_telegram = false\n\
         test_wip = \"on\"\n\
         test_user_lab = \"force_off\"\n",
    );
    let config = load_without_env(&home).unwrap();
    assert_eq!(
        config.features.rules.get(&FeatureFlag::ChannelWeixin),
        Some(&FlagRule::DefaultOff)
    );
    assert_eq!(
        config.features.rules.get(&FeatureFlag::ChannelTelegram),
        Some(&FlagRule::DefaultOff)
    );
    assert_eq!(
        config.features.rules.get(&FeatureFlag::TestWip),
        Some(&FlagRule::DefaultOn)
    );
    assert_eq!(
        config.features.rules.get(&FeatureFlag::TestUserLab),
        Some(&FlagRule::ForceOff)
    );

    // Deployment precedence: root config.toml < host/config.toml < NEHA_FEATURES
    // < NEHA_FEATURE_<KEY>.
    let root = tempfile::tempdir().unwrap();
    std::fs::write(
        root.path().join("config.toml"),
        "[features]\nchannel_weixin = false\ntest_wip = false\n",
    )
    .unwrap();
    std::fs::create_dir(root.path().join("host")).unwrap();
    std::fs::write(
        root.path().join("host").join("config.toml"),
        "[features]\nchannel_weixin = true\ntest_wip = true\n",
    )
    .unwrap();

    // host/config.toml beats root config.toml.
    let seed = super::deployment_feature_seed_with_env(root.path(), Vec::new(), true).unwrap();
    assert!(seed.is_enabled(FeatureFlag::ChannelWeixin, LabsOverride::default()));
    assert!(seed.is_enabled(FeatureFlag::TestWip, LabsOverride::default()));

    // The retired NEHA_CHANNEL_WEIXIN_ENABLED spelling no longer overrides the
    // deployment configuration.
    let seed = super::deployment_feature_seed_with_env(
        root.path(),
        os_entries(&[("NEHA_CHANNEL_WEIXIN_ENABLED", "0")]),
        true,
    )
    .unwrap();
    let eval = seed.evaluate(FeatureFlag::ChannelWeixin, LabsOverride::default());
    assert!(eval.enabled);
    assert_eq!(eval.reason, FlagReason::ConfigSeed);

    // `!key` in NEHA_FEATURES sets ForceOff (KillSwitch).
    let seed = super::deployment_feature_seed_with_env(
        root.path(),
        os_entries(&[("NEHA_FEATURES", "channel_weixin,!test_user_lab")]),
        true,
    )
    .unwrap();
    assert!(seed.is_enabled(FeatureFlag::ChannelWeixin, LabsOverride::default()));
    let locked = seed.evaluate(
        FeatureFlag::TestUserLab,
        LabsOverride {
            user_enabled: Some(true),
            space_enabled: None,
        },
    );
    assert!(!locked.enabled);
    assert!(locked.locked_off);
    assert_eq!(locked.reason, FlagReason::KillSwitch);

    // NEHA_FEATURE_<KEY> beats NEHA_FEATURES.
    let seed = super::deployment_feature_seed_with_env(
        root.path(),
        os_entries(&[
            ("NEHA_FEATURES", "channel_weixin"),
            ("NEHA_FEATURE_CHANNEL_WEIXIN", "force_off"),
        ]),
        true,
    )
    .unwrap();
    let eval = seed.evaluate(FeatureFlag::ChannelWeixin, LabsOverride::default());
    assert!(!eval.enabled);
    assert!(eval.locked_off);
    assert_eq!(eval.reason, FlagReason::KillSwitch);
}

#[test]
fn features_reject_malformed_conflicting_and_strict_unknown_keys() {
    let os_entries = |pairs: &[(&str, &str)]| {
        pairs
            .iter()
            .map(|(k, v)| (std::ffi::OsString::from(k), std::ffi::OsString::from(v)))
            .collect::<Vec<_>>()
    };

    // Malformed / conflicting env entries fail fast even when unknown keys are lenient.
    for (pairs, expected) in [
        (&[("NEHA_FEATURE_", "on")][..], "NEHA_FEATURE_"),
        (&[("NEHA_FEATURES", "channel_weixin,")][..], "empty"),
        (
            &[("NEHA_FEATURES", "channel_weixin,!channel_weixin")][..],
            "conflicting",
        ),
        (
            &[("NEHA_FEATURE_CHANNEL_WEIXIN", "maybe")][..],
            "NEHA_FEATURE_CHANNEL_WEIXIN",
        ),
    ] {
        let error = super::features_from_env_entries(os_entries(pairs), false).unwrap_err();
        assert!(
            matches!(&error, ConfigError::Invalid(msg) if msg.contains(expected)),
            "pairs={pairs:?} error={error}"
        );
    }

    // Strict mode (development/test) rejects unknown flag keys; lenient mode
    // (staging/production) ignores retired/unknown keys instead of failing boot.
    let root = tempfile::tempdir().unwrap();
    std::fs::write(
        root.path().join("config.toml"),
        "[features]\nretired_old_flag = true\n",
    )
    .unwrap();
    let strict_err =
        super::deployment_feature_seed_with_env(root.path(), Vec::new(), true).unwrap_err();
    assert!(
        matches!(&strict_err, ConfigError::Invalid(msg) if msg.contains("retired_old_flag")),
        "{strict_err}"
    );
    let lenient = super::deployment_feature_seed_with_env(
        root.path(),
        os_entries(&[("NEHA_FEATURES", "another_retired_flag")]),
        false,
    )
    .unwrap();
    assert!(lenient.rules.is_empty());

    // Non-UTF-8 env value and key are rejected cleanly on Unix.
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt as _;
        let bad = std::ffi::OsString::from_vec(vec![0xff, 0xfe]);
        let error = super::features_from_env_entries(
            vec![(std::ffi::OsString::from("NEHA_FEATURES"), bad.clone())],
            false,
        )
        .unwrap_err();
        assert!(
            matches!(&error, ConfigError::Invalid(msg) if msg.contains("UTF-8")),
            "{error}"
        );

        let mut bad_key = b"NEHA_FEATURE_".to_vec();
        bad_key.extend_from_slice(&[0xff, 0xfe]);
        let key_error = super::features_from_env_entries(
            vec![(
                std::ffi::OsString::from_vec(bad_key),
                std::ffi::OsString::from("on"),
            )],
            false,
        )
        .unwrap_err();
        assert!(
            matches!(&key_error, ConfigError::Invalid(msg) if msg.contains("UTF-8")),
            "{key_error}"
        );

        // Unrelated non-UTF-8 OS env vars still skip cleanly.
        let unrelated = super::features_from_env_entries(
            vec![(std::ffi::OsString::from_vec(vec![0xff]), bad)],
            false,
        )
        .unwrap();
        assert!(unrelated.rules.is_empty());
    }

    // Conflicting mixed-case NEHA_FEATURE_<KEY> entries fail closed instead of
    // depending on OS environment iteration order.
    let conflict = super::features_from_env_entries(
        os_entries(&[
            ("NEHA_FEATURE_CHANNEL_WEIXIN", "off"),
            ("NEHA_FEATURE_channel_weixin", "on"),
        ]),
        false,
    )
    .unwrap_err();
    assert!(
        matches!(&conflict, ConfigError::Invalid(msg) if msg.contains("conflicting")),
        "{conflict}"
    );

    // Unknown-flag strictness follows NEHA_ENV: development/test fail fast,
    // staging/production/unset tolerate retired keys.
    assert!(super::strict_unknown_flags_from_env(|_| {
        Some(std::ffi::OsString::from("development"))
    }));
    assert!(super::strict_unknown_flags_from_env(|_| {
        Some(std::ffi::OsString::from("test"))
    }));
    assert!(!super::strict_unknown_flags_from_env(|_| {
        Some(std::ffi::OsString::from("staging"))
    }));
    assert!(!super::strict_unknown_flags_from_env(|_| {
        Some(std::ffi::OsString::from("production"))
    }));
    assert!(!super::strict_unknown_flags_from_env(|_| None));
}

fn load_with_limits_env(home: &Home, values: &[(&str, &str)]) -> Result<Config, ConfigError> {
    Config::load_with_storage_lookup(home, None, || Ok(None), os_env_lookup(values))
}

#[test]
fn file_storage_limit_defaults_and_zero_mean_unlimited() {
    for document in ["", "[limits]\nmax_space_file_bytes = 0\n"] {
        let (_dir, home) = home_with(document);
        let config = load_with_limits_env(&home, &[]).unwrap();
        assert_eq!(config.limits.max_space_file_bytes, None);
        assert_eq!(
            config
                .runtime(DeploymentPolicy::default())
                .limits
                .max_space_file_bytes,
            None
        );
    }
}

#[test]
fn file_storage_limit_preserves_the_32_mib_quota_floor() {
    let floor: u64 = 32 * 1024 * 1024;
    let (_dir, home) = home_with(&format!("[limits]\nmax_space_file_bytes = {floor}\n"));
    let config = load_with_limits_env(&home, &[]).unwrap();
    assert_eq!(config.limits.max_space_file_bytes, Some(floor));
    assert_eq!(
        config
            .runtime(DeploymentPolicy::default())
            .limits
            .max_space_file_bytes,
        Some(floor)
    );

    let (_dir, home) = home_with(&format!("[limits]\nmax_space_file_bytes = {}\n", floor - 1));
    let error = load_with_limits_env(&home, &[]).unwrap_err();
    assert!(
        error.to_string().contains("limits.max_space_file_bytes"),
        "{error}"
    );
}

#[test]
fn file_storage_limit_rejects_malformed_toml_and_names_the_key() {
    for value in ["\"32 MiB\"", "-1", "18446744073709551616"] {
        let (_dir, home) = home_with(&format!("[limits]\nmax_space_file_bytes = {value}\n"));
        let error = load_with_limits_env(&home, &[]).unwrap_err();
        assert!(
            error.to_string().contains("limits.max_space_file_bytes"),
            "{error}"
        );
    }
}

#[test]
fn file_storage_limit_environment_overrides_toml_and_fails_closed() {
    let (_dir, home) = home_with("[limits]\nmax_space_file_bytes = 1\n");
    assert_eq!(
        load_with_limits_env(&home, &[("NEHA_MAX_SPACE_FILE_BYTES", "67108864")])
            .unwrap()
            .limits
            .max_space_file_bytes,
        Some(64 * 1024 * 1024)
    );
    assert_eq!(
        load_with_limits_env(&home, &[("NEHA_MAX_SPACE_FILE_BYTES", "0")])
            .unwrap()
            .limits
            .max_space_file_bytes,
        None
    );

    for value in ["", "nope", "-1", "1", "33554431", "18446744073709551616"] {
        let error =
            load_with_limits_env(&home, &[("NEHA_MAX_SPACE_FILE_BYTES", value)]).unwrap_err();
        assert!(
            error.to_string().contains("NEHA_MAX_SPACE_FILE_BYTES"),
            "{error}"
        );
    }
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt as _;

        let error = super::max_space_file_bytes_from_lookup(|_| {
            Some(std::ffi::OsString::from_vec(vec![0xff]))
        })
        .unwrap_err();
        assert!(
            error.to_string().contains("NEHA_MAX_SPACE_FILE_BYTES"),
            "{error}"
        );
    }
}

#[test]
fn auth_require_email_and_initial_credit_policy_parse_and_validate() {
    let dir = tempfile::tempdir().unwrap();
    let host_dir = dir.path().join("host");
    std::fs::create_dir_all(&host_dir).unwrap();
    std::fs::write(
        host_dir.join("config.toml"),
        r#"
[auth]
password_login = true
require_email = false
initial_credit_invited_only = true

[[auth.providers]]
id = "github"
kind = "github"
client_id = "gh-client"
client_secret_env = "GH_SECRET"
require_email = false
"#,
    )
    .unwrap();
    let auth = super::deployment_auth_lookup_with(dir.path(), |name| match name {
        "GH_SECRET" => Ok(Some("secret-value".to_owned())),
        _ => Ok(None),
    })
    .unwrap();
    assert_eq!(auth.require_email, Some(false));
    assert!(auth.initial_credit_invited_only);
    assert_eq!(auth.providers.len(), 1);
    assert!(!auth.providers[0].requires_email(true));
    assert!(auth.validate_for(super::DeploymentMode::Standalone).is_ok());
    assert!(auth.validate_for(super::DeploymentMode::Local).is_err());

    // Environment variables override `[auth]` values.
    let overridden = super::deployment_auth_lookup_with(dir.path(), |name| match name {
        "GH_SECRET" => Ok(Some("secret-value".to_owned())),
        "NEHA_AUTH_REQUIRE_EMAIL" => Ok(Some("true".to_owned())),
        "NEHA_INITIAL_CREDIT_INVITED_ONLY" => Ok(Some("false".to_owned())),
        _ => Ok(None),
    })
    .unwrap();
    assert_eq!(overridden.require_email, Some(true));
    assert!(!overridden.initial_credit_invited_only);

    // `allowed_email_domains` cannot be combined with `require_email = false`.
    std::fs::write(
        host_dir.join("config.toml"),
        r#"
[auth]
[[auth.providers]]
id = "corp"
kind = "oidc"
display_name = "Corp"
issuer = "https://idp.example.com"
client_id = "cid"
client_secret_env = "CID_SECRET"
allowed_email_domains = ["example.com"]
require_email = false
"#,
    )
    .unwrap();
    let err = super::deployment_auth_lookup_with(dir.path(), |name| match name {
        "CID_SECRET" => Ok(Some("secret-value".to_owned())),
        _ => Ok(None),
    })
    .unwrap_err();
    assert!(err.to_string().contains("allowed_email_domains"), "{err}");
}

#[test]
fn concurrency_ceilings_read_optional_env_and_refuse_bad_values() {
    for value in ["", "   "] {
        let (_dir, home) = home_with("");
        let config =
            load_with_limits_env(&home, &[("NEHA_CEILING_CONCURRENT_RUNS_PER_BOT", value)])
                .unwrap();
        assert!(config.ceilings.is_empty(), "blank env means unset");
        assert!(
            config
                .runtime(DeploymentPolicy::default())
                .ceilings
                .is_empty()
        );
    }
    let (_dir, home) = home_with("");
    let config = load_with_limits_env(
        &home,
        &[
            ("NEHA_CEILING_CONCURRENT_RUNS_PER_BOT", "5"),
            ("NEHA_CEILING_CONCURRENT_SUBAGENTS", "6"),
            ("NEHA_CEILING_AUTOMATIONS_CONCURRENT", "10"),
        ],
    )
    .unwrap();
    assert_eq!(config.ceilings.max_concurrent_runs_per_bot, Some(5));
    assert_eq!(config.ceilings.max_concurrent_subagents, Some(6));
    assert_eq!(config.ceilings.automations_concurrent, Some(10));
    let runtime = config.runtime(DeploymentPolicy::default());
    assert_eq!(runtime.ceilings.max_concurrent_runs_per_bot, Some(5));

    for (name, value) in [
        ("NEHA_CEILING_CONCURRENT_RUNS_PER_BOT", "0"),
        ("NEHA_CEILING_CONCURRENT_RUNS_PER_BOT", "65"),
        ("NEHA_CEILING_CONCURRENT_RUNS_PER_BOT", "many"),
        ("NEHA_CEILING_CONCURRENT_SUBAGENTS", "0"),
        ("NEHA_CEILING_CONCURRENT_SUBAGENTS", "65"),
        ("NEHA_CEILING_AUTOMATIONS_CONCURRENT", "0"),
        ("NEHA_CEILING_AUTOMATIONS_CONCURRENT", "101"),
        ("NEHA_CEILING_AUTOMATIONS_CONCURRENT", "-1"),
    ] {
        let (_dir, home) = home_with("");
        let error = load_with_limits_env(&home, &[(name, value)]).unwrap_err();
        assert!(error.to_string().contains(name), "{name}={value}: {error}");
    }
}

#[test]
fn a_config_baseline_above_a_ceiling_starts_and_clamps_at_runtime() {
    let (_dir, home) =
        home_with("[limits]\nmax_concurrent_runs_per_bot = 8\nmax_concurrent_subagents = 8\n");
    let config = load_with_limits_env(
        &home,
        &[
            ("NEHA_CEILING_CONCURRENT_RUNS_PER_BOT", "5"),
            ("NEHA_CEILING_CONCURRENT_SUBAGENTS", "4"),
        ],
    )
    .unwrap();
    assert_eq!(config.limits.max_concurrent_runs_per_bot, 8);
    let runtime = config.runtime(DeploymentPolicy::default());
    assert_eq!(runtime.limits.max_concurrent_runs_per_bot, 8);
    let resolved = runtime.limits.resolve_concurrency(None, &runtime.ceilings);
    assert_eq!(resolved.max_concurrent_runs_per_bot, 5);
    assert_eq!(resolved.max_concurrent_subagents, 4);
}
