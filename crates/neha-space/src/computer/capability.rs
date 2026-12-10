//! Where this Space runs its Hosted Computers.

use crate::config::DeploymentMode;
use crate::workers::WorkerConfig;

/// Where a Hosted Computer's Workspace lives in this process.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum HostedBackend {
    /// A Supervisor owns it in a Worker container; the Space only names the
    /// deployment-relative path it hands over.
    Worker,
    /// A sandbox in this process owns it under the Space home.
    Local,
    /// Neither is configured: the container backend is offline or absent and
    /// this deployment runs no process-local Hosted Computers.
    Missing,
}

impl HostedBackend {
    /// Resolves the backend from the values a start already knows.
    pub(crate) fn resolve(
        deployment: DeploymentMode,
        worker_config: Option<&WorkerConfig>,
        workers_disabled: bool,
    ) -> Self {
        if worker_config.is_some() {
            Self::Worker
        } else if !workers_disabled && !deployment.is_cluster() {
            Self::Local
        } else {
            Self::Missing
        }
    }

    /// Reads the backend a running Space already resolved.
    pub(crate) fn of_runtime(worker: bool, local: bool) -> Self {
        if worker {
            Self::Worker
        } else if local {
            Self::Local
        } else {
            Self::Missing
        }
    }

    /// Returns whether a Worker container holds this Space's Hosted Computers.
    pub(crate) fn is_worker(self) -> bool {
        matches!(self, Self::Worker)
    }

    /// Returns whether this process's sandbox holds its Hosted Computers.
    pub(crate) fn is_local(self) -> bool {
        matches!(self, Self::Local)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_worker_supervisor_wins_over_the_local_sandbox() {
        let config = crate::workers::WorkerConfig::for_test(
            "http://127.0.0.1:1".to_owned(),
            "secret",
            false,
            std::time::Duration::from_secs(1),
        );
        assert_eq!(
            HostedBackend::resolve(DeploymentMode::Local, Some(&config), false),
            HostedBackend::Worker
        );
        assert_eq!(
            HostedBackend::resolve(DeploymentMode::Standalone, None, false),
            HostedBackend::Local
        );
        assert_eq!(
            HostedBackend::resolve(DeploymentMode::Standalone, None, true),
            HostedBackend::Missing
        );
        assert_eq!(
            HostedBackend::resolve(DeploymentMode::Cluster, None, false),
            HostedBackend::Missing
        );
        assert!(HostedBackend::of_runtime(true, false).is_worker());
        assert!(HostedBackend::of_runtime(false, true).is_local());
        assert_eq!(
            HostedBackend::of_runtime(false, false),
            HostedBackend::Missing
        );
    }
}
