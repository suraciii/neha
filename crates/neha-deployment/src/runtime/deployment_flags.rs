//! The Deployment feature-flag seam a Space reads at command entry.
//!
//! PR 1 serves the static startup ruleset resolved from `[features]` TOML and
//! environment variables. Future dynamic Control Plane overrides can publish
//! updated rulesets through this same seam without changing Space code.

use std::sync::Arc;

use neha::flags::FlagRuleSet;
use neha_space::seam::DeploymentFlags;

use super::DeploymentRuntime;

impl DeploymentFlags for DeploymentRuntime {
    fn ruleset(&self) -> Arc<FlagRuleSet> {
        Arc::clone(&self.feature_flags)
    }
}
