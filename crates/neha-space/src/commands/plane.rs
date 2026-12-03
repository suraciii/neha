//! The shared command authority used by client commands and Bot tools.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use neha::id::Id;
use tokio::sync::broadcast;

use crate::authenticator::Challenges;
use crate::blobs::Blobs;
use crate::catalog::CatalogStore;
use crate::computer_link::ComputerLinks;
use crate::config::PluginsConfig;
use crate::expiry::Expiry;
use crate::home::Home;
use crate::identity::{Account, Identity};
use crate::oauth::OAuthClient;
use crate::package_index::PackageIndexCache;
use crate::presence::Presence;
use crate::runs::RunQueue;
use crate::screens::Screens;
use crate::secrets::Secrets;
use crate::server::{ApiError, AuthMode, PairingAttempts, identity_error};
use crate::standing::StandingControl;
use crate::state::State;
use crate::store::Store;
use crate::workers::WorkerRuntime;

use super::{CommandContext, GroupLocks, PendingSignIn};

/// Returns whether one local Account still belongs to its delegated Space.
pub(crate) async fn member_active(
    identity: &Identity,
    auth_mode: &AuthMode,
    account: Id,
) -> Result<bool, ApiError> {
    let Some((space_id, auth)) = auth_mode.delegated() else {
        return Ok(true);
    };
    let Some(subject) = identity
        .delegated_subject(account)
        .await
        .map_err(identity_error)?
    else {
        return Ok(false);
    };
    auth.member_active(space_id, &subject)
        .await
        .map_err(|message| {
            ApiError::internal(format!("delegated authentication failed: {message}"))
        })
}

/// Every shared handle a command handler can use.
///
/// The HTTP server and each Run pump hold this same plane. A Bot management
/// tool therefore calls the real command handlers instead of duplicating their
/// validation, locks, or event writes.
pub struct CommandPlane {
    pub(crate) store: Arc<Store>,
    pub(crate) state: Arc<Mutex<State>>,
    pub(crate) home: Home,
    pub(crate) blobs: Arc<Blobs>,
    pub(crate) secrets: Arc<Secrets>,
    pub(crate) identity: Identity,
    pub(crate) authenticators: Challenges,
    pub(crate) links: Arc<ComputerLinks>,
    pub(crate) screens: Arc<Screens>,
    pub(crate) presence: Presence,
    pub(crate) pairings: tokio::sync::Mutex<PairingAttempts>,
    pub(crate) approvals: Arc<tokio::sync::Mutex<()>>,
    pub(crate) groups: Arc<GroupLocks>,
    pub(crate) board_attachments: Arc<tokio::sync::Mutex<()>>,
    pub(crate) computer_assignments: tokio::sync::Mutex<()>,
    pub(crate) management: tokio::sync::Mutex<()>,
    pub(crate) worker_runtime: Option<Arc<WorkerRuntime>>,
    pub(crate) provider_writes: tokio::sync::Mutex<()>,
    pub(crate) provider_commit: Arc<tokio::sync::Mutex<()>>,
    pub(crate) library: tokio::sync::Mutex<()>,
    pub(crate) roles: tokio::sync::Mutex<()>,
    pub(crate) runs: Arc<RunQueue>,
    pub(crate) expiry: Expiry,
    pub(crate) standing: Arc<StandingControl>,
    pub(crate) events: broadcast::Sender<neha::record::Event>,
    pub(crate) revocations: broadcast::Sender<Id>,
    pub(crate) catalog: Arc<CatalogStore>,
    pub(crate) plugins: PluginsConfig,
    pub(crate) package_indexes: PackageIndexCache,
    pub(crate) signins: tokio::sync::Mutex<HashMap<Id, PendingSignIn>>,
    pub(crate) signin_start: tokio::sync::Mutex<()>,
    pub(crate) oauth: OAuthClient,
    pub(crate) auth_mode: AuthMode,
    pub(crate) browser_host: String,
    pub(crate) public_url: Option<String>,
}

impl CommandPlane {
    /// Returns whether a local Account still belongs to this delegated Space.
    pub(crate) async fn delegated_member_active(&self, account: Id) -> Result<bool, ApiError> {
        member_active(&self.identity, &self.auth_mode, account).await
    }

    /// Builds the context one command uses for a connection.
    pub(crate) fn context(&self, connection: Id) -> CommandContext<'_> {
        CommandContext {
            store: &self.store,
            state: &self.state,
            home: &self.home,
            blobs: &self.blobs,
            secrets: &self.secrets,
            identity: &self.identity,
            authenticators: &self.authenticators,
            links: &self.links,
            screens: &self.screens,
            presence: &self.presence,
            connection,
            pairings: &self.pairings,
            approvals: &self.approvals,
            groups: &self.groups,
            board_attachments: &self.board_attachments,
            computer_assignments: &self.computer_assignments,
            management: &self.management,
            management_held: false,
            workers: self.worker_runtime.is_some(),
            worker: self.worker_runtime.as_deref(),
            provider_writes: &self.provider_writes,
            provider_commit: &self.provider_commit,
            library: &self.library,
            roles: &self.roles,
            runs: &self.runs,
            expiry: self.expiry.clone(),
            standing: &self.standing,
            events: &self.events,
            revocations: &self.revocations,
            catalog: &self.catalog,
            plugins: &self.plugins,
            plugin_indexes: &self.package_indexes,
            signins: &self.signins,
            signin_start: &self.signin_start,
            oauth: &self.oauth,
            browser_origin: self.browser_origin(),
            auth_mode: &self.auth_mode,
        }
    }

    /// Rebuilds the acting Account from the authoritative projection.
    pub(crate) fn acting_account(&self, acting: Id) -> Result<Account, ApiError> {
        let state = self
            .state
            .lock()
            .map_err(|_| ApiError::internal("state lock"))?;
        let user = state
            .users
            .get(&acting)
            .ok_or_else(|| ApiError::not_found("no such User"))?;
        Ok(Account {
            id: user.id,
            display_name: user.display_name.clone(),
            is_admin: user.is_admin(),
            role: user.role,
        })
    }

    /// Returns the origin the browser client uses for this Space.
    pub(crate) fn browser_origin(&self) -> String {
        if let Some(public_url) = &self.public_url {
            return public_url.clone();
        }
        let port = self
            .state
            .lock()
            .ok()
            .and_then(|state| state.url.clone())
            .and_then(|url| reqwest::Url::parse(&url).ok())
            .and_then(|url| url.port());
        match port {
            Some(port) => format!("http://{}:{port}", self.browser_host),
            None => format!("http://{}", self.browser_host),
        }
    }
}

impl CommandContext<'_> {
    /// Returns whether one local Account still belongs to this delegated Space.
    pub(crate) async fn delegated_member_active(&self, account: Id) -> Result<bool, ApiError> {
        member_active(self.identity, self.auth_mode, account).await
    }
}
