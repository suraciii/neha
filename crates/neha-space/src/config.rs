//! The Space's configuration file.
//!
//! One file, `<home>/config.toml`, names where the bytes of Files are stored,
//! where the model catalog comes from, and which package indexes the Admin
//! allows. An absent file means the defaults, so a Space that never needed S3
//! or a catalog override keeps working unchanged. The file is strict: an
//! unknown key, an S3 field beside the local backend, or a malformed value
//! refuses the start instead of being ignored.

use std::fmt;
use std::path::PathBuf;
use std::time::Duration;

use serde::Deserialize;
use thiserror::Error;

use crate::home::Home;

/// The file a Space reads its configuration from.
const CONFIG_FILE: &str = "config.toml";

/// One Space's configuration.
#[derive(Clone, Debug, Default)]
pub struct Config {
    /// Where the bytes of Files are stored.
    pub storage: Storage,
    /// Where the model catalog comes from and how long it stays fresh.
    pub catalog: CatalogConfig,
    /// What the Space does with the scripts a skill carries.
    pub skills: SkillsConfig,
    /// Where the Space may install a package from, and which package indexes
    /// it may read.
    pub plugins: PluginsConfig,
    /// Limits for work that waits without its User.
    pub limits: LimitsConfig,
}

/// The package sources and indexes a Space may read.
///
/// An empty source list allows no repositories or directories. The built-in
/// official directory is available unless `builtin_index` disables it; the
/// Admin names any additional package indexes to browse and install from.
#[derive(Clone, Debug)]
pub struct PluginsConfig {
    /// Source prefixes a package may come from.
    pub sources: Vec<String>,
    /// Index base URLs, without their trailing slashes.
    pub indexes: Vec<String>,
    /// Whether the built-in official directory is available.
    pub builtin_index: bool,
}

impl Default for PluginsConfig {
    fn default() -> Self {
        Self {
            sources: Vec::new(),
            indexes: Vec::new(),
            builtin_index: true,
        }
    }
}

/// What the Space does with the scripts a skill carries.
#[derive(Clone, Copy, Debug, Default)]
pub struct SkillsConfig {
    /// Whether the Space treats skills as instructions only, so the scripts of
    /// a skill never reach a Computer.
    pub instructions_only: bool,
}

/// Limits for unattended work and for each Run.
#[derive(Clone, Copy, Debug)]
pub struct LimitsConfig {
    /// How long an unattended Approval, credential request, or Question waits.
    pub unattended_expiry: Duration,
    /// The global wall-clock budget of one Run; Standing Work uses the stricter
    /// of this and its own limit.
    pub run_wall_clock: Duration,
    /// The global Action budget of one Run; Standing Work uses the stricter of
    /// this and its own limit.
    pub run_max_actions: u32,
    /// How many Standing Work items one Bot may hold.
    pub standing_work_per_bot: u32,
    /// How many Standing Work runs one Space may run at once.
    pub standing_work_concurrent: u32,
    /// How many Standing Work firings one Space may record per hour.
    pub standing_work_per_hour: u32,
    /// The Standing Work wall-clock budget, capped by the global Run budget.
    pub standing_work_wall_clock: Duration,
    /// The Standing Work Action budget, capped by the global Run budget.
    pub standing_work_max_actions: u32,
    /// How many consecutive failed normal runs pause Standing Work.
    pub standing_work_auto_pause_failures: u32,
    /// How many automatic Thread handoffs may follow one human Message.
    pub max_thread_handoffs: u32,
}

impl Default for LimitsConfig {
    fn default() -> Self {
        Self {
            unattended_expiry: Duration::from_secs(30 * 60),
            run_wall_clock: Duration::from_secs(24 * 60 * 60),
            run_max_actions: 2_000,
            standing_work_per_bot: 50,
            standing_work_concurrent: 3,
            standing_work_per_hour: 60,
            standing_work_wall_clock: Duration::from_secs(60 * 60),
            standing_work_max_actions: 200,
            standing_work_auto_pause_failures: 5,
            max_thread_handoffs: 8,
        }
    }
}

/// The models.dev catalog.
#[derive(Clone, Debug)]
pub struct CatalogConfig {
    /// The address the catalog is fetched from.
    pub url: String,
    /// How many hours a cached catalog stays fresh; 0 disables background refresh.
    pub refresh_hours: u64,
}

/// The default refresh interval of a cached catalog.
const DEFAULT_REFRESH_HOURS: u64 = 24;

impl Default for CatalogConfig {
    fn default() -> Self {
        Self {
            url: crate::catalog::DEFAULT_URL.to_owned(),
            refresh_hours: DEFAULT_REFRESH_HOURS,
        }
    }
}

impl Config {
    /// Reads `<home>/config.toml`; an absent file is the local default.
    pub fn load(home: &Home) -> Result<Self, ConfigError> {
        let path = home.root().join(CONFIG_FILE);
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self::default());
            }
            Err(source) => return Err(ConfigError::Read { path, source }),
        };
        let document: Document =
            toml::from_str(&text).map_err(|source| parse_failure(&path, &text, source))?;

        Ok(Self {
            storage: document.storage.into_storage()?,
            catalog: document.catalog.into_catalog()?,
            skills: SkillsConfig {
                instructions_only: document.skills.instructions_only.unwrap_or(false),
            },
            plugins: document.plugins.into_plugins()?,
            limits: document.limits.into_limits()?,
        })
    }
}

/// Where the bytes of Files are stored.
#[derive(Clone, Debug, Default)]
pub enum Storage {
    /// A directory under the Space home.
    #[default]
    Local,
    /// A prefix of an S3-compatible bucket.
    S3(S3Storage),
}

/// What an S3-compatible store needs.
#[derive(Clone, Debug)]
pub struct S3Storage {
    /// The bucket that holds this Space's objects.
    pub bucket: String,
    /// The bucket's region; every S3 service names one, even outside AWS.
    pub region: String,
    /// The key prefix that belongs to this Space, without edge slashes.
    pub prefix: String,
    /// The service endpoint the bucket lives at.
    pub endpoint: String,
    /// The credential profile to read; absent means the default chain.
    pub profile: Option<String>,
    /// Whether requests use bucket-as-host addressing.
    pub virtual_host: bool,
    /// A KMS key for server-side encryption; absent means no SSE-KMS.
    pub sse_kms_key_id: Option<String>,
}

impl fmt::Display for Storage {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Local => formatter.write_str("a directory in this Space"),
            Self::S3(storage) => {
                write!(formatter, "s3://{}", storage.bucket)?;
                if !storage.prefix.is_empty() {
                    write!(formatter, "/{}", storage.prefix)?;
                }
                write!(formatter, " at {}", storage.endpoint)
            }
        }
    }
}

/// The parsed `config.toml`; an absent section is that section's default.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Document {
    #[serde(default)]
    storage: StorageSettings,
    #[serde(default)]
    catalog: CatalogSettings,
    #[serde(default)]
    skills: SkillsSettings,
    #[serde(default)]
    plugins: PluginsSettings,
    #[serde(default)]
    limits: LimitsSettings,
}

/// The `[plugins]` section.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct PluginsSettings {
    sources: Option<Vec<String>>,
    indexes: Option<Vec<String>>,
    builtin_index: Option<bool>,
}

impl PluginsSettings {
    fn into_plugins(self) -> Result<PluginsConfig, ConfigError> {
        let sources = self.sources.unwrap_or_default();
        if sources.len() > 64 {
            return Err(ConfigError::Invalid(
                "plugins.sources names at most 64 sources".to_owned(),
            ));
        }
        for source in &sources {
            if source.is_empty() || source.len() > 512 || source.chars().any(char::is_control) {
                return Err(ConfigError::Invalid(
                    "a plugins.sources entry is 1 to 512 printable bytes".to_owned(),
                ));
            }
        }

        let indexes = self.indexes.unwrap_or_default();
        if indexes.len() > crate::package_index::MAX_INDEXES {
            return Err(ConfigError::Invalid(format!(
                "plugins.indexes names at most {} indexes",
                crate::package_index::MAX_INDEXES
            )));
        }
        // One parser decides what a base is, for the configuration and for
        // every fetch: a base the configuration stores is one the Space can
        // read, and the stored form is the one cache entries are keyed by.
        // Two spellings of one address are one index: the key decodes the
        // escapes that name the same byte, while the stored base keeps the
        // spelling its operator wrote for the fetch. Naming one index twice
        // would show it and its packages twice on Browse.
        let mut normalized = Vec::with_capacity(indexes.len());
        let mut seen = std::collections::HashSet::with_capacity(indexes.len());
        for index in indexes {
            let base = crate::package_index::parse_base(&index).map_err(|reason| {
                ConfigError::Invalid(format!("a plugins.indexes entry {reason}"))
            })?;
            if !seen.insert(crate::package_index::base_key(&base)) {
                return Err(ConfigError::Invalid(format!(
                    "plugins.indexes names `{base}` more than once"
                )));
            }
            normalized.push(base);
        }

        Ok(PluginsConfig {
            sources,
            indexes: normalized,
            builtin_index: self.builtin_index.unwrap_or(true),
        })
    }
}

/// The `[skills]` section.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct SkillsSettings {
    /// Whether skills are instructions only, so their scripts never run.
    instructions_only: Option<bool>,
}

/// The `[limits]` section, before its duration is checked.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct LimitsSettings {
    unattended_expiry: Option<String>,
    run_wall_clock: Option<String>,
    run_max_actions: Option<u32>,
    standing_work_per_bot: Option<u32>,
    standing_work_concurrent: Option<u32>,
    standing_work_per_hour: Option<u32>,
    standing_work_wall_clock: Option<String>,
    standing_work_max_actions: Option<u32>,
    standing_work_auto_pause_failures: Option<u32>,
    max_thread_handoffs: Option<u32>,
}

impl LimitsSettings {
    fn into_limits(self) -> Result<LimitsConfig, ConfigError> {
        let unattended_expiry = match self.unattended_expiry {
            Some(text) => parse_unattended_expiry(&text).ok_or_else(|| {
                ConfigError::Invalid(
                    "limits.unattended_expiry must be a duration from 1 minute to 30 days"
                        .to_owned(),
                )
            })?,
            None => LimitsConfig::default().unattended_expiry,
        };
        let default = LimitsConfig::default();
        let run_wall_clock = match self.run_wall_clock {
            Some(text) => parse_unattended_expiry(&text).ok_or_else(|| {
                ConfigError::Invalid(
                    "limits.run_wall_clock must be a duration from 1 minute to 30 days".to_owned(),
                )
            })?,
            None => default.run_wall_clock,
        };
        let run_max_actions = self.run_max_actions.unwrap_or(default.run_max_actions);
        let standing_work_wall_clock = match self.standing_work_wall_clock {
            Some(text) => parse_unattended_expiry(&text).ok_or_else(|| {
                ConfigError::Invalid(
                    "limits.standing_work_wall_clock must be a duration from 1 minute to 30 days"
                        .to_owned(),
                )
            })?,
            None => default.standing_work_wall_clock,
        };
        let standing_work_per_bot = self
            .standing_work_per_bot
            .unwrap_or(default.standing_work_per_bot);
        let standing_work_concurrent = self
            .standing_work_concurrent
            .unwrap_or(default.standing_work_concurrent);
        let standing_work_per_hour = self
            .standing_work_per_hour
            .unwrap_or(default.standing_work_per_hour);
        let standing_work_max_actions = self
            .standing_work_max_actions
            .unwrap_or(default.standing_work_max_actions);
        let standing_work_auto_pause_failures = self
            .standing_work_auto_pause_failures
            .unwrap_or(default.standing_work_auto_pause_failures);
        let max_thread_handoffs = self
            .max_thread_handoffs
            .unwrap_or(default.max_thread_handoffs);
        for (key, value, max) in [
            ("run_max_actions", run_max_actions, 100_000),
            ("standing_work_per_bot", standing_work_per_bot, 1_000),
            ("standing_work_concurrent", standing_work_concurrent, 100),
            ("standing_work_per_hour", standing_work_per_hour, 100_000),
            (
                "standing_work_max_actions",
                standing_work_max_actions,
                100_000,
            ),
            (
                "standing_work_auto_pause_failures",
                standing_work_auto_pause_failures,
                1_000,
            ),
            ("max_thread_handoffs", max_thread_handoffs, 32),
        ] {
            if value == 0 || value > max {
                return Err(ConfigError::Invalid(format!(
                    "limits.{key} is from 1 through {max}"
                )));
            }
        }

        Ok(LimitsConfig {
            unattended_expiry,
            run_wall_clock,
            run_max_actions,
            standing_work_per_bot,
            standing_work_concurrent,
            standing_work_per_hour,
            standing_work_wall_clock,
            standing_work_max_actions,
            standing_work_auto_pause_failures,
            max_thread_handoffs,
        })
    }
}

/// Parses a compact duration such as `30m`, `1h30m`, or `2 days`.
fn parse_unattended_expiry(text: &str) -> Option<Duration> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    let bytes = text.as_bytes();
    let mut at = 0;
    let mut total = Duration::ZERO;
    while at < bytes.len() {
        while at < bytes.len() && bytes[at].is_ascii_whitespace() {
            at += 1;
        }
        let start = at;
        while at < bytes.len() && bytes[at].is_ascii_digit() {
            at += 1;
        }
        if start == at {
            return None;
        }
        let amount = text[start..at].parse::<u64>().ok()?;
        while at < bytes.len() && bytes[at].is_ascii_whitespace() {
            at += 1;
        }
        let start = at;
        while at < bytes.len() && bytes[at].is_ascii_alphabetic() {
            at += 1;
        }
        let seconds = match &text[start..at] {
            "s" | "sec" | "secs" | "second" | "seconds" => amount,
            "m" | "min" | "mins" | "minute" | "minutes" => amount.checked_mul(60)?,
            "h" | "hr" | "hrs" | "hour" | "hours" => amount.checked_mul(60 * 60)?,
            "d" | "day" | "days" => amount.checked_mul(24 * 60 * 60)?,
            _ => return None,
        };
        total = total.checked_add(Duration::from_secs(seconds))?;
    }
    (Duration::from_secs(60)..=Duration::from_secs(30 * 24 * 60 * 60))
        .contains(&total)
        .then_some(total)
}

/// The `[catalog]` section, before its values are checked against each other.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct CatalogSettings {
    url: Option<String>,
    refresh_hours: Option<u64>,
}

impl CatalogSettings {
    fn into_catalog(self) -> Result<CatalogConfig, ConfigError> {
        let default = CatalogConfig::default();
        let url = match self.url {
            Some(url) => {
                if url.is_empty() {
                    return Err(ConfigError::Invalid(
                        "catalog.url must not be empty".to_owned(),
                    ));
                }
                if !url.starts_with("http://") && !url.starts_with("https://") {
                    return Err(ConfigError::Invalid(
                        "catalog.url must start with \"http://\" or \"https://\"".to_owned(),
                    ));
                }
                url
            }
            None => default.url,
        };

        Ok(CatalogConfig {
            url,
            refresh_hours: self.refresh_hours.unwrap_or(default.refresh_hours),
        })
    }
}

/// The `[storage]` section, before its values are checked against each other.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct StorageSettings {
    backend: Option<String>,
    bucket: Option<String>,
    region: Option<String>,
    prefix: Option<String>,
    endpoint: Option<String>,
    profile: Option<String>,
    virtual_host: Option<bool>,
    sse_kms_key_id: Option<String>,
}

impl StorageSettings {
    fn into_storage(self) -> Result<Storage, ConfigError> {
        match self.backend.as_deref().unwrap_or("local") {
            "local" => self.into_local(),
            "s3" => self.into_s3(),
            other => Err(ConfigError::Invalid(format!(
                "storage.backend must be \"local\" or \"s3\", not {other:?}"
            ))),
        }
    }

    fn into_local(self) -> Result<Storage, ConfigError> {
        let s3_fields = [
            ("bucket", self.bucket.is_some()),
            ("region", self.region.is_some()),
            ("prefix", self.prefix.is_some()),
            ("endpoint", self.endpoint.is_some()),
            ("profile", self.profile.is_some()),
            ("virtual_host", self.virtual_host.is_some()),
            ("sse_kms_key_id", self.sse_kms_key_id.is_some()),
        ];
        if let Some((field, _)) = s3_fields.iter().find(|(_, set)| *set) {
            return Err(ConfigError::Invalid(format!(
                "storage.{field} is only allowed with storage.backend = \"s3\""
            )));
        }

        Ok(Storage::Local)
    }

    fn into_s3(self) -> Result<Storage, ConfigError> {
        let bucket = required(self.bucket, "bucket")?;
        let region = required(self.region, "region")?;
        let endpoint = required(self.endpoint, "endpoint")?;
        if !endpoint.starts_with("http://") && !endpoint.starts_with("https://") {
            return Err(ConfigError::Invalid(
                "storage.endpoint must start with \"http://\" or \"https://\"".to_owned(),
            ));
        }
        let prefix = prefix(self.prefix.unwrap_or_default())?;

        Ok(Storage::S3(S3Storage {
            bucket,
            region,
            prefix,
            endpoint,
            profile: self.profile,
            virtual_host: self.virtual_host.unwrap_or(false),
            sse_kms_key_id: self.sse_kms_key_id,
        }))
    }
}

/// Returns one required, non-empty S3 value.
fn required(value: Option<String>, field: &str) -> Result<String, ConfigError> {
    match value {
        Some(value) if !value.trim().is_empty() => Ok(value.trim().to_owned()),
        _ => Err(ConfigError::Invalid(format!(
            "storage.{field} is required when storage.backend = \"s3\""
        ))),
    }
}

/// Returns the normalized key prefix, refusing values that could escape it.
///
/// The leading slash is checked before trailing slashes are trimmed, so a
/// prefix that is only slashes cannot become the empty prefix.
fn prefix(value: String) -> Result<String, ConfigError> {
    if value.starts_with('/') {
        return Err(ConfigError::Invalid(
            "storage.prefix must not start with '/'".to_owned(),
        ));
    }
    let prefix = value.trim_end_matches('/');
    if prefix.contains("..") {
        return Err(ConfigError::Invalid(
            "storage.prefix must not contain \"..\"".to_owned(),
        ));
    }
    if prefix.contains('\\') {
        return Err(ConfigError::Invalid(
            "storage.prefix must not contain a backslash".to_owned(),
        ));
    }

    Ok(prefix.to_owned())
}

/// The configuration cannot be read.
#[derive(Debug, Error)]
pub enum ConfigError {
    /// The file exists but cannot be read.
    #[error("cannot read the configuration at {}: {source}", path.display())]
    Read {
        /// The file that cannot be read.
        path: PathBuf,
        /// Why it cannot be read.
        #[source]
        source: std::io::Error,
    },
    /// The file is not the TOML this build knows.
    #[error(
        "cannot parse the configuration at {}, line {line}, column {column}: {message}",
        path.display()
    )]
    Parse {
        /// The file that cannot be parsed.
        path: PathBuf,
        /// The 1-based line the failure points at.
        line: usize,
        /// The 1-based column the failure points at.
        column: usize,
        /// What went wrong, without the offending line's text.
        message: String,
    },
    /// A value is not valid for the store it names.
    #[error("the configuration is invalid: {0}")]
    Invalid(String),
}

/// Turns a TOML failure into an error that never carries the document text.
///
/// The file may hold a secret, and `toml::de::Error`'s `Display` quotes the
/// offending line. Only the position and the message are kept.
fn parse_failure(path: &std::path::Path, text: &str, error: toml::de::Error) -> ConfigError {
    let (line, column) = error
        .span()
        .map_or((1, 1), |span| position(text, span.start));

    ConfigError::Parse {
        path: path.to_path_buf(),
        line,
        column,
        message: error.message().to_owned(),
    }
}

/// Returns the 1-based line and column of a byte offset.
fn position(text: &str, offset: usize) -> (usize, usize) {
    let mut offset = offset.min(text.len());
    while offset > 0 && !text.is_char_boundary(offset) {
        offset -= 1;
    }
    let before = &text[..offset];
    let line = before.matches('\n').count() + 1;
    let column = before
        .rsplit('\n')
        .next()
        .map_or(1, |line| line.chars().count() + 1);

    (line, column)
}

#[cfg(test)]
mod tests {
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
        let (_dir, home) = home_with(
            "[storage]\nbackend = \"local\"\nsecret_access_key = \"REVIEW_SECRET_MARKER\"\n",
        );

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
        let (_dir, home) = home_with(
            "[catalog]\nurl = \"https://catalog.example.com/api.json\"\nrefresh_hours = 0\n",
        );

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
}
