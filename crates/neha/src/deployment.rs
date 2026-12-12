//! Shared Deployment topology and client-surface wire enums.
//!
//! Both the Control Plane (`GET /api/host/config`) and a Space
//! (`GET /api/space/bootstrap`) report these closed enumerations so clients
//! choose navigation, origin handling, and Deployment-specific controls
//! without stringly-typed comparisons.

use std::fmt;

use serde::{Deserialize, Serialize};
use ts_rs::TS;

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
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[ts(export_to = "deployment.ts")]
#[serde(rename_all = "snake_case")]
pub enum DeploymentMode {
    /// A Space on the User's own machine.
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
