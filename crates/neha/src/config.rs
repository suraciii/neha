//! Configuration vocabulary shared by deployment and Space startup.

use std::fmt;
use std::path::PathBuf;

use thiserror::Error;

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
