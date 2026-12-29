//! Where this Space runs its Hosted Computers.

use neha::id::Id;
use neha_computer::LocalRuntime;

use crate::config::DeploymentMode;
use crate::local::LocalSandboxRoot;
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

    /// Returns whether this Space can create a Hosted Computer right now.
    ///
    /// A Worker-backed Space can. A process-local backend must pass the same
    /// sandbox probe a create would; the probe uses a throwaway directory and
    /// records nothing. A missing backend can never host one.
    pub(crate) fn can_create(self, local_hosted: Option<&LocalSandboxRoot>) -> bool {
        match self {
            Self::Worker => true,
            Self::Local => {
                let Some(local) = local_hosted else {
                    return false;
                };
                let probe = local.root().join(format!(".hosted-probe-{}", Id::new()));
                let available = std::fs::create_dir_all(&probe).is_ok()
                    && LocalRuntime::hosted_with_hidden(&probe, vec![local.root().to_path_buf()])
                        .is_ok();
                let _ = std::fs::remove_dir_all(&probe);
                available
            }
            Self::Missing => false,
        }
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
