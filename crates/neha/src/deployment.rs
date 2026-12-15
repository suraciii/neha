//! Shared Deployment topology and client-surface wire enums.
//!
//! Both the Control Plane (`GET /api/host/config`) and a Space
//! (`GET /api/space/bootstrap`) report these closed enumerations so clients
//! choose navigation, origin handling, and Deployment-specific controls
//! without stringly-typed comparisons.

use std::fmt;

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::config::ConfigError;

/// What a Deployment's client surface offers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[ts(export_to = "deployment.ts")]
#[serde(rename_all = "snake_case")]
pub enum UxMode {
    /// One Space: the client hides Your Spaces and Operator controls.
    Single,
    /// Many Spaces: the client shows Your Spaces and Operator controls.
    Multi,
}

impl UxMode {
    /// Returns the canonical wire spelling.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Single => "single",
            Self::Multi => "multi",
        }
    }
}

impl fmt::Display for UxMode {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// How browser requests reach the Control Plane and Spaces.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[ts(export_to = "deployment.ts")]
#[serde(rename_all = "snake_case")]
pub enum AddressMode {
    /// One origin serves `/api/host/*` and the default Space with one shared Host Session cookie.
    SingleOrigin,
    /// The root domain serves the Control Plane and each Space answers on `<address>.<domain>`.
    Subdomain,
}

impl AddressMode {
    /// Returns the canonical wire spelling.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::SingleOrigin => "single_origin",
            Self::Subdomain => "subdomain",
        }
    }
}

impl fmt::Display for AddressMode {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// The Deployment topology an Operator selected.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[ts(export_to = "deployment.ts")]
#[serde(rename_all = "snake_case")]
pub enum DeploymentMode {
    /// A Space on the User's own machine.
    #[default]
    Local,
    /// One Hosted Deployment on one host.
    Standalone,
    /// A Hosted Deployment in a multi-node cluster.
    Cluster,
}

impl DeploymentMode {
    /// Returns the canonical wire spelling.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::Standalone => "standalone",
            Self::Cluster => "cluster",
        }
    }

    /// Reads `NEHA_DEPLOYMENT_MODE`; an unset value keeps the local default.
    pub fn from_env() -> Result<Self, ConfigError> {
        Self::from_env_lookup(|name| std::env::var_os(name))
    }

    /// Reads `NEHA_DEPLOYMENT_MODE` from a caller-supplied environment lookup.
    #[doc(hidden)]
    pub fn from_env_lookup(
        mut lookup: impl FnMut(&str) -> Option<std::ffi::OsString>,
    ) -> Result<Self, ConfigError> {
        let Some(value) = lookup("NEHA_DEPLOYMENT_MODE") else {
            return Ok(Self::default());
        };
        let value = value
            .into_string()
            .map_err(|_| ConfigError::Invalid("NEHA_DEPLOYMENT_MODE is not UTF-8".to_owned()))?;
        match value.trim().to_ascii_lowercase().as_str() {
            "local" => Ok(Self::Local),
            "standalone" => Ok(Self::Standalone),
            "cluster" => Ok(Self::Cluster),
            _ => Err(ConfigError::Invalid(
                "NEHA_DEPLOYMENT_MODE must be \"local\", \"standalone\", or \"cluster\"".to_owned(),
            )),
        }
    }

    /// Returns whether this is a Cluster deployment.
    #[must_use]
    pub fn is_cluster(self) -> bool {
        self == Self::Cluster
    }

    /// Returns whether this deployment requires PostgreSQL.
    ///
    /// SQLite is reserved for Local (single-machine) mode; every service
    /// deployment (`Standalone` and `Cluster`) uses PostgreSQL.
    #[must_use]
    pub fn requires_postgres(self) -> bool {
        matches!(self, Self::Standalone | Self::Cluster)
    }

    /// Returns the human-readable label used in startup diagnostics.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Local => "Local",
            Self::Standalone => "Standalone",
            Self::Cluster => "Cluster",
        }
    }
}

impl fmt::Display for DeploymentMode {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::{AddressMode, DeploymentMode, UxMode};

    #[test]
    fn wire_names_round_trip_and_reject_unknown_values() {
        for (mode, wire) in [(UxMode::Single, "single"), (UxMode::Multi, "multi")] {
            assert_eq!(mode.as_str(), wire);
            assert_eq!(serde_json::to_value(mode).unwrap(), wire);
            assert_eq!(
                serde_json::from_value::<UxMode>(serde_json::json!(wire)).unwrap(),
                mode
            );
        }
        assert!(serde_json::from_value::<UxMode>(serde_json::json!("unknown")).is_err());

        for (mode, wire) in [
            (AddressMode::SingleOrigin, "single_origin"),
            (AddressMode::Subdomain, "subdomain"),
        ] {
            assert_eq!(mode.as_str(), wire);
            assert_eq!(serde_json::to_value(mode).unwrap(), wire);
            assert_eq!(
                serde_json::from_value::<AddressMode>(serde_json::json!(wire)).unwrap(),
                mode
            );
        }
        assert!(serde_json::from_value::<AddressMode>(serde_json::json!("single-origin")).is_err());

        for (mode, wire) in [
            (DeploymentMode::Local, "local"),
            (DeploymentMode::Standalone, "standalone"),
            (DeploymentMode::Cluster, "cluster"),
        ] {
            assert_eq!(mode.as_str(), wire);
            assert_eq!(serde_json::to_value(mode).unwrap(), wire);
            assert_eq!(
                serde_json::from_value::<DeploymentMode>(serde_json::json!(wire)).unwrap(),
                mode
            );
        }
        assert!(serde_json::from_value::<DeploymentMode>(serde_json::json!("hosted")).is_err());
    }
}
