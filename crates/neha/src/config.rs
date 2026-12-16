//! Configuration vocabulary shared by deployment and Space startup.

use std::fmt;
use std::path::PathBuf;
use std::time::Duration;

use thiserror::Error;

use crate::deployment::DeploymentMode;
use crate::id::Id;

/// Where the bytes of Files are stored.
#[derive(Clone, Debug, Default)]
pub enum Storage {
    /// A directory under the Space home.
    #[default]
    Local,
    /// A prefix of an S3-compatible bucket.
    S3(S3Storage),
}

impl Storage {
    /// Scopes an S3 store to one Space; a local store stays local.
    #[must_use]
    pub fn for_space(&self, space_id: Id) -> Storage {
        match self {
            Self::Local => Self::Local,
            Self::S3(storage) => Self::S3(storage.for_space(space_id)),
        }
    }
}

/// How Auto review judges an action that would otherwise ask.
///
/// Auto review resolves a review Model from the Space's choice, this
/// `review_model`, the Space or Deployment default Model, or the acting User's
/// own Personal Model, in that order. The timeout bounds one review call, so a
/// slow reviewer falls back to asking instead of stalling the Run.
#[derive(Clone, Debug)]
pub struct ApprovalsConfig {
    /// The Model Auto review calls when the Space has no explicit choice.
    pub review_model: Option<String>,
    /// How long one review call may take.
    pub review_timeout: Duration,
}

impl Default for ApprovalsConfig {
    fn default() -> Self {
        Self {
            review_model: None,
            review_timeout: Duration::from_secs(10),
        }
    }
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
    /// How many Subagents one Bot may run at once.
    pub max_concurrent_subagents: u32,
    /// How deep Subagents may nest.
    pub max_subagent_depth: u32,
    /// How many finished Subagents may wake their parent without a new User
    /// Message.
    pub max_subagent_deliveries: u32,
    /// The Subagent wall-clock budget, capped by the global Run budget.
    pub subagent_wall_clock: Duration,
    /// The Subagent Action budget, capped by the global Run budget.
    pub subagent_max_actions: u32,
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
            max_concurrent_subagents: 4,
            max_subagent_depth: 1,
            max_subagent_deliveries: 8,
            subagent_wall_clock: Duration::from_secs(30 * 60),
            subagent_max_actions: 100,
        }
    }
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

impl S3Storage {
    /// Derives the store scoped to one Space under `spaces/<space_id>`.
    #[must_use]
    pub fn for_space(&self, space_id: Id) -> S3Storage {
        let space_prefix = format!("spaces/{space_id}");
        let prefix = if self.prefix.is_empty() {
            space_prefix
        } else {
            format!("{}/{}", self.prefix, space_prefix)
        };

        Self {
            prefix,
            ..self.clone()
        }
    }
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

fn database_utf8_env(
    lookup: &mut impl FnMut(&str) -> Option<std::ffi::OsString>,
    name: &str,
) -> Result<Option<String>, ConfigError> {
    let Some(value) = lookup(name) else {
        return Ok(None);
    };
    value
        .into_string()
        .map(Some)
        .map_err(|_| ConfigError::Invalid(format!("{name} is not UTF-8")))
}

/// The database backend and PostgreSQL pool parameters resolved once at startup.
#[derive(Clone, PartialEq, Eq)]
pub enum DatabasePlan {
    /// Local per-Space SQLite databases.
    Sqlite,
    /// Shared PostgreSQL pools.
    Postgres {
        /// The runtime PostgreSQL connection URL (`NEHA_DATABASE_URL`).
        url: String,
        /// The optional owner-role PostgreSQL URL for schema setup (`NEHA_PG_INIT_DATABASE_URL`).
        init_url: Option<String>,
        /// Optional pool size override (`NEHA_PG_MAX_CONNECTIONS`, at least 2).
        max_connections: Option<u32>,
        /// Optional prepared-statement cache capacity (`NEHA_PG_STATEMENT_CACHE`).
        statement_cache: Option<usize>,
    },
}

impl fmt::Debug for DatabasePlan {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Database URLs carry role passwords; redact them from logs and panic output.
        match self {
            Self::Sqlite => formatter.write_str("DatabasePlan::Sqlite"),
            Self::Postgres {
                init_url,
                max_connections,
                statement_cache,
                ..
            } => formatter
                .debug_struct("DatabasePlan::Postgres")
                .field("url", &"<redacted>")
                .field("init_url", &init_url.as_ref().map(|_| "<redacted>"))
                .field("max_connections", max_connections)
                .field("statement_cache", statement_cache)
                .finish(),
        }
    }
}

impl DatabasePlan {
    /// Parses and validates database environment variables once for `deployment`.
    pub fn from_env(deployment: DeploymentMode) -> Result<Self, ConfigError> {
        Self::from_env_lookup(deployment, |name| std::env::var_os(name))
    }

    /// Returns whether this plan selects PostgreSQL.
    #[must_use]
    pub fn is_postgres(&self) -> bool {
        matches!(self, Self::Postgres { .. })
    }

    #[doc(hidden)]
    pub fn from_env_lookup(
        deployment: DeploymentMode,
        mut lookup: impl FnMut(&str) -> Option<std::ffi::OsString>,
    ) -> Result<Self, ConfigError> {
        let database = database_utf8_env(&mut lookup, "NEHA_DATABASE_URL")?;
        let url = match database.as_deref().map(str::trim) {
            None => {
                if deployment.requires_postgres() {
                    return Err(ConfigError::Invalid(format!(
                        "a {} deployment requires NEHA_DATABASE_URL to name PostgreSQL; SQLite is only for Local mode",
                        deployment.label()
                    )));
                }
                return Ok(Self::Sqlite);
            }
            Some(value) if value.is_empty() || value.starts_with("sqlite:") => {
                if deployment.requires_postgres() {
                    return Err(ConfigError::Invalid(format!(
                        "a {} deployment requires PostgreSQL, not SQLite; SQLite is only for Local mode",
                        deployment.label()
                    )));
                }
                return Ok(Self::Sqlite);
            }
            Some(value) => {
                if deployment == DeploymentMode::Local {
                    return Err(ConfigError::Invalid(
                        "a Local deployment uses SQLite; PostgreSQL is for Standalone or Cluster"
                            .to_owned(),
                    ));
                }
                if !(value.starts_with("postgres://") || value.starts_with("postgresql://")) {
                    return Err(ConfigError::Invalid(
                        "NEHA_DATABASE_URL must be a postgres:// or postgresql:// URL".to_owned(),
                    ));
                }
                value.to_owned()
            }
        };

        let max_connections = match database_utf8_env(&mut lookup, "NEHA_PG_MAX_CONNECTIONS")? {
            Some(value) => {
                let max = value.trim().parse::<u32>().map_err(|_| {
                    ConfigError::Invalid(
                        "NEHA_PG_MAX_CONNECTIONS must be a positive integer".to_owned(),
                    )
                })?;
                if max < 2 {
                    return Err(ConfigError::Invalid(
                        "NEHA_PG_MAX_CONNECTIONS must be at least 2".to_owned(),
                    ));
                }
                Some(max)
            }
            None => None,
        };

        let init_url = match database_utf8_env(&mut lookup, "NEHA_PG_INIT_DATABASE_URL")? {
            Some(value) => {
                let value = value.trim();
                if value.is_empty() {
                    None
                } else if !(value.starts_with("postgres://") || value.starts_with("postgresql://"))
                {
                    return Err(ConfigError::Invalid(
                        "NEHA_PG_INIT_DATABASE_URL must be a postgres:// or postgresql:// URL"
                            .to_owned(),
                    ));
                } else {
                    Some(value.to_owned())
                }
            }
            None => None,
        };

        let statement_cache = match database_utf8_env(&mut lookup, "NEHA_PG_STATEMENT_CACHE")? {
            Some(value) => {
                let capacity = value.trim().parse::<usize>().map_err(|_| {
                    ConfigError::Invalid(
                        "NEHA_PG_STATEMENT_CACHE must be a non-negative integer".to_owned(),
                    )
                })?;
                Some(capacity)
            }
            None => None,
        };

        Ok(Self::Postgres {
            url,
            init_url,
            max_connections,
            statement_cache,
        })
    }
}
