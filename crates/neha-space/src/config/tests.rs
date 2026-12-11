use std::path::Path;
use std::time::Duration;

use neha::id::Id;

use super::{
    ApprovalsConfig, Config, ConfigError, DeploymentPolicy, PluginsConfig, S3Storage, Storage,
    StorageSettings, deployment_storage_lookup, host_config_storage,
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
    Config::load_with_storage_lookup(home, None, || Ok(None))
}

fn load_with_env(home: &Home, values: &[(&str, &str)]) -> Result<Config, ConfigError> {
    Config::load_with_storage_lookup(home, None, || storage_from_values(values))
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
fn an_absent_file_is_the_local_store() {
    let dir = tempfile::tempdir().unwrap();
    let home = Home::open(dir.path()).unwrap();

    let config = load_without_env(&home).unwrap();

    assert!(matches!(config.storage, Storage::Local));
    assert_eq!(config.storage.to_string(), "a directory in this Space");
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
fn display_names_the_store() {
    assert_eq!(Storage::Local.to_string(), "a directory in this Space");

    let (_dir, home) = home_with(
        "[storage]\nbackend = \"s3\"\nbucket = \"neha\"\nregion = \"eu-central-1\"\n\
             prefix = \"spaces/acme\"\nendpoint = \"https://s3.eu-central-1.amazonaws.com\"\n",
    );
    assert_eq!(
        load_without_env(&home).unwrap().storage.to_string(),
        "s3://neha/spaces/acme at https://s3.eu-central-1.amazonaws.com"
    );

    let (_dir, home) = home_with(
        "[storage]\nbackend = \"s3\"\nbucket = \"neha\"\nregion = \"eu-central-1\"\n\
             endpoint = \"https://s3.eu-central-1.amazonaws.com\"\n",
    );
    assert_eq!(
        load_without_env(&home).unwrap().storage.to_string(),
        "s3://neha at https://s3.eu-central-1.amazonaws.com"
    );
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
fn an_absent_catalog_section_is_the_public_catalog() {
    let dir = tempfile::tempdir().unwrap();
    let home = Home::open(dir.path()).unwrap();

    let config = load_without_env(&home).unwrap();

    assert_eq!(config.catalog.url, crate::catalog::DEFAULT_URL);
    assert_eq!(config.catalog.refresh_hours, 24);
    assert_eq!(Config::default().catalog.url, crate::catalog::DEFAULT_URL);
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
fn approval_review_defaults_to_no_model_and_ten_seconds() {
    let dir = tempfile::tempdir().unwrap();
    let home = Home::open(dir.path()).unwrap();

    let config = load_without_env(&home).unwrap();

    assert_eq!(config.approvals.review_model, None);
    assert_eq!(config.approvals.review_timeout, Duration::from_secs(10));
    assert_eq!(
        config
            .runtime(DeploymentPolicy::default())
            .approvals
            .review_timeout,
        Duration::from_secs(10)
    );
    assert_eq!(
        ApprovalsConfig::default().review_timeout,
        Duration::from_secs(10)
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
    for (text, seconds) in [("1s", 1), ("30s", 30), ("10 sec", 10)] {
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
    for text in ["0s", "31s", "1m", "1.5s", "-1s", "soon"] {
        let (_dir, home) = home_with(&format!("[approvals]\nreview_timeout = \"{text}\"\n"));
        let error = load_without_env(&home).unwrap_err();
        assert!(
            error.to_string().contains(
                "approvals.review_timeout must be a duration from 1 second to 30 seconds"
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
fn standing_work_limits_have_bounded_defaults_and_strict_keys() {
    let dir = tempfile::tempdir().unwrap();
    let home = Home::open(dir.path()).unwrap();
    let limits = load_without_env(&home).unwrap().limits;
    assert_eq!(limits.standing_work_per_bot, 50);
    assert_eq!(limits.standing_work_concurrent, 3);
    assert_eq!(limits.standing_work_per_hour, 60);
    assert_eq!(
        limits.standing_work_wall_clock,
        Duration::from_secs(60 * 60)
    );
    assert_eq!(limits.standing_work_max_actions, 200);
    assert_eq!(limits.standing_work_auto_pause_failures, 5);

    let (_dir, home) = home_with(
        "[limits]\nstanding_work_per_bot = 10\nstanding_work_concurrent = 2\nstanding_work_per_hour = 30\nstanding_work_wall_clock = \"2h\"\nstanding_work_max_actions = 20\nstanding_work_auto_pause_failures = 3\n",
    );
    let limits = load_without_env(&home).unwrap().limits;
    assert_eq!(limits.standing_work_per_bot, 10);
    assert_eq!(limits.standing_work_concurrent, 2);
    assert_eq!(limits.standing_work_per_hour, 30);
    assert_eq!(
        limits.standing_work_wall_clock,
        Duration::from_secs(2 * 60 * 60)
    );
    assert_eq!(limits.standing_work_max_actions, 20);
    assert_eq!(limits.standing_work_auto_pause_failures, 3);

    for document in [
        "[limits]\nstanding_work_per_bot = 0\n",
        "[limits]\nstanding_work_concurrent = 101\n",
        "[limits]\nstanding_work_wall_clock = \"30s\"\n",
        "[limits]\nstanding_work_limits = 3\n",
    ] {
        let (_dir, home) = home_with(document);
        assert!(load_without_env(&home).is_err(), "{document}");
    }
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
fn an_absent_plugins_section_names_no_indexes() {
    let dir = tempfile::tempdir().unwrap();
    let home = Home::open(dir.path()).unwrap();

    let config = load_without_env(&home).unwrap().plugins;
    assert!(config.indexes.is_empty());
    assert!(config.builtin_index);
    assert!(PluginsConfig::default().builtin_index);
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
