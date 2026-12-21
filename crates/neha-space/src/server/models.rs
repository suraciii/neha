//! The narrow Control Plane seam a delegated Space uses to read Deployment
//! hosted Models, inspect its Space credit balance, and record idempotent
//! Deployment usage debits without copying Operator API keys into the Space.
//!
//! The authoritative seam types live in [`crate::seam`] so `billing` and
//! `compute_meter` do not depend on `server`; this module re-exports them for
//! callers under `server`.

pub use crate::seam::{
    ComputeUsageDebit, DelegatedModels, DeploymentFlags, DeploymentModelCatalog,
    DeploymentModelRuntime, DeploymentPluginSnapshot, DeploymentPlugins, DeploymentUsageDebit,
    HostedComputePricing, StaticDeploymentFlags,
};
