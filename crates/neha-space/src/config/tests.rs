use std::time::Duration;

use super::{Config, ConfigError, PluginsConfig, Storage};
use crate::home::Home;

fn home_with(document: &str) -> (tempfile::TempDir, Home) {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("config.toml"), document).unwrap();
    let home = Home::open(dir.path()).unwrap();

    (dir, home)
}

fn s3_storage(home: &Home) -> super::S3Storage {
    let config = Config::load(home).unwrap();
    let Storage::S3(storage) = config.storage else {
        panic!("expected the S3 store, got the local one");
    };

    storage
}

#[test]
fn an_absent_file_is_the_local_store() {
    let dir = tempfile::tempdir().unwrap();
    let home = Home::open(dir.path()).unwrap();

    let config = Config::load(&home).unwrap();

    assert!(matches!(config.storage, Storage::Local));
    assert_eq!(config.storage.to_string(), "a directory in this Space");
}

#[test]
fn local_refuses_the_fields_of_s3() {
    let (_dir, home) = home_with("[storage]\nbackend = \"local\"\nbucket = \"neha\"\n");

    let error = Config::load(&home).unwrap_err();

    assert!(matches!(error, ConfigError::Invalid(_)), "{error}");
    assert!(error.to_string().contains("storage.bucket"), "{error}");
}

#[test]
fn s3_requires_a_bucket_and_a_region() {
    let (_dir, home) = home_with("[storage]\nbackend = \"s3\"\nregion = \"us-east-1\"\n");
    let error = Config::load(&home).unwrap_err();
    assert!(error.to_string().contains("storage.bucket"), "{error}");

    let (_dir, home) = home_with("[storage]\nbackend = \"s3\"\nbucket = \"neha\"\n");
    let error = Config::load(&home).unwrap_err();
    assert!(error.to_string().contains("storage.region"), "{error}");
}

#[test]
fn s3_requires_an_endpoint() {
    let (_dir, home) =
        home_with("[storage]\nbackend = \"s3\"\nbucket = \"neha\"\nregion = \"us-east-1\"\n");

    let error = Config::load(&home).unwrap_err();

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

        let error = Config::load(&home).unwrap_err();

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

    let error = Config::load(&home).unwrap_err();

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
    let error = Config::load(&home).unwrap_err();
    assert!(matches!(error, ConfigError::Parse { .. }), "{error}");
    assert!(error.to_string().contains("root"), "{error}");

    let (_dir, home) = home_with("[record]\npath = \"db\"\n");
    let error = Config::load(&home).unwrap_err();
    assert!(matches!(error, ConfigError::Parse { .. }), "{error}");
    assert!(error.to_string().contains("record"), "{error}");
}

#[test]
fn an_unknown_backend_is_refused() {
    let (_dir, home) = home_with("[storage]\nbackend = \"ftp\"\n");

    let error = Config::load(&home).unwrap_err();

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

        let error = Config::load(&home).unwrap_err();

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
        Config::load(&home).unwrap().storage.to_string(),
        "s3://neha/spaces/acme at https://s3.eu-central-1.amazonaws.com"
    );

    let (_dir, home) = home_with(
        "[storage]\nbackend = \"s3\"\nbucket = \"neha\"\nregion = \"eu-central-1\"\n\
             endpoint = \"https://s3.eu-central-1.amazonaws.com\"\n",
    );
    assert_eq!(
        Config::load(&home).unwrap().storage.to_string(),
        "s3://neha at https://s3.eu-central-1.amazonaws.com"
    );
}

#[test]
fn an_absent_catalog_section_is_the_public_catalog() {
    let dir = tempfile::tempdir().unwrap();
    let home = Home::open(dir.path()).unwrap();

    let config = Config::load(&home).unwrap();

    assert_eq!(config.catalog.url, crate::catalog::DEFAULT_URL);
    assert_eq!(config.catalog.refresh_hours, 24);
    assert_eq!(Config::default().catalog.url, crate::catalog::DEFAULT_URL);
}

#[test]
fn unattended_expiry_defaults_to_thirty_minutes_and_accepts_durations() {
    let dir = tempfile::tempdir().unwrap();
    let home = Home::open(dir.path()).unwrap();
    assert_eq!(
        Config::load(&home).unwrap().limits.unattended_expiry,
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
            Config::load(&home).unwrap().limits.unattended_expiry,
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
            matches!(Config::load(&home), Err(ConfigError::Invalid(_))),
            "{text}"
        );
    }
    let (_dir, home) = home_with("[limits]\nunattended_expiry_seconds = 60\n");
    assert!(matches!(
        Config::load(&home),
        Err(ConfigError::Parse { .. })
    ));
}

#[test]
fn run_wall_clock_defaults_to_one_day_and_accepts_its_bounds() {
    let dir = tempfile::tempdir().unwrap();
    let home = Home::open(dir.path()).unwrap();
    assert_eq!(
        Config::load(&home).unwrap().limits.run_wall_clock,
        Duration::from_secs(24 * 60 * 60)
    );
    for (text, seconds) in [
        ("1m", 60),
        ("2 days", 2 * 24 * 60 * 60),
        ("30d", 30 * 24 * 60 * 60),
    ] {
        let (_dir, home) = home_with(&format!("[limits]\nrun_wall_clock = \"{text}\"\n"));
        assert_eq!(
            Config::load(&home).unwrap().limits.run_wall_clock,
            Duration::from_secs(seconds),
            "{text}"
        );
    }
}

#[test]
fn run_wall_clock_rejects_out_of_range_values_and_names_the_key() {
    for text in ["59s", "31d", "0m", "daily", "1.5h", "-1m", "1w"] {
        let (_dir, home) = home_with(&format!("[limits]\nrun_wall_clock = \"{text}\"\n"));
        let error = Config::load(&home).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("limits.run_wall_clock must be a duration from 1 minute to 30 days"),
            "{text:?}: {error}"
        );
    }
    let (_dir, home) = home_with("[limits]\nrun_wall_seconds = 60\n");
    assert!(matches!(
        Config::load(&home),
        Err(ConfigError::Parse { .. })
    ));
}

#[test]
fn run_max_actions_defaults_to_two_thousand_and_accepts_its_bounds() {
    let dir = tempfile::tempdir().unwrap();
    let home = Home::open(dir.path()).unwrap();
    assert_eq!(Config::load(&home).unwrap().limits.run_max_actions, 2_000);
    for value in [1, 100_000] {
        let (_dir, home) = home_with(&format!("[limits]\nrun_max_actions = {value}\n"));
        assert_eq!(Config::load(&home).unwrap().limits.run_max_actions, value);
    }
}

#[test]
fn run_max_actions_rejects_out_of_range_values_and_names_the_key() {
    for value in [0_u32, 100_001] {
        let (_dir, home) = home_with(&format!("[limits]\nrun_max_actions = {value}\n"));
        let error = Config::load(&home).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("limits.run_max_actions is from 1 through 100000"),
            "{value}: {error}"
        );
    }
}

#[test]
fn standing_work_limits_have_bounded_defaults_and_strict_keys() {
    let dir = tempfile::tempdir().unwrap();
    let home = Home::open(dir.path()).unwrap();
    let limits = Config::load(&home).unwrap().limits;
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
    let limits = Config::load(&home).unwrap().limits;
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
        assert!(Config::load(&home).is_err(), "{document}");
    }
}

#[test]
fn the_catalog_section_names_its_source_and_interval() {
    let (_dir, home) =
        home_with("[catalog]\nurl = \"https://catalog.example.com/api.json\"\nrefresh_hours = 0\n");

    let config = Config::load(&home).unwrap();

    assert_eq!(config.catalog.url, "https://catalog.example.com/api.json");
    assert_eq!(config.catalog.refresh_hours, 0);
}

#[test]
fn a_catalog_url_must_be_a_web_address() {
    for url in ["", "models.dev/api.json", "ftp://models.dev/api.json"] {
        let (_dir, home) = home_with(&format!("[catalog]\nurl = \"{url}\"\n"));

        let error = Config::load(&home).unwrap_err();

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

    let error = Config::load(&home).unwrap_err();

    assert!(matches!(error, ConfigError::Parse { .. }), "{error}");
    assert!(error.to_string().contains("refresh_minutes"), "{error}");
}

#[test]
fn a_malformed_catalog_refresh_interval_is_refused() {
    for value in ["\"daily\"", "-1", "1.5"] {
        let (_dir, home) = home_with(&format!("[catalog]\nrefresh_hours = {value}\n"));

        let error = Config::load(&home).unwrap_err();

        assert!(
            matches!(error, ConfigError::Parse { .. }),
            "{value}: {error}"
        );
    }
}

/// Reads the `[plugins]` section of one configuration.
fn plugins(home: &Home) -> PluginsConfig {
    Config::load(home).unwrap().plugins
}

#[test]
fn an_absent_plugins_section_names_no_indexes() {
    let dir = tempfile::tempdir().unwrap();
    let home = Home::open(dir.path()).unwrap();

    let config = Config::load(&home).unwrap().plugins;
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

    let error = Config::load(&home).unwrap_err();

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

        let error = Config::load(&home).unwrap_err();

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

    let error = Config::load(&home).unwrap_err();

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

        let error = Config::load(&home).unwrap_err();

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

        let error = Config::load(&home).unwrap_err();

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
