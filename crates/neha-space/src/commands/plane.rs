//! The shared command authority used by client commands and Bot tools.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use neha::id::Id;
use tokio::sync::broadcast;
use ts_rs::TS;

use crate::blobs::Blobs;
use crate::bot::automation::StandingControl;
use crate::bot::expiry::Expiry;
use crate::bot::run::RunQueue;
use crate::catalog::CatalogStore;
use crate::computer_link::ComputerLinks;
use crate::config::SpaceConfig;
use crate::identity::{Account, Identity};
use crate::local::{LocalPluginRoot, LocalSandboxRoot};
use crate::oauth::OAuthClient;
use crate::package_index::PackageIndexCache;
use crate::presence::Presence;
use crate::screens::Screens;
use crate::secrets::Secrets;
use crate::server::{
    ApiError, DelegatedModels, FanoutRouter, HostedComputePricing, PairingAttempts,
    SessionAuthority, SpaceDirectory, identity_error,
};
use crate::state::{SharedRuntime, State};
use crate::store::ProjectedStore;
use crate::workers::WorkerRuntime;

use super::{CommandContext, Locks, McpToolsCache, PendingSignIn};

/// Returns whether one local Account still belongs to its delegated Space.
pub(crate) async fn member_active(
    identity: &Identity,
    authority: &dyn SessionAuthority,
    space_id: &str,
    account: Id,
) -> Result<bool, ApiError> {
    if !authority.requires_delegated_subject() {
        return Ok(true);
    }
    let Some(subject) = identity
        .delegated_subject(account)
        .await
        .map_err(identity_error)?
    else {
        return Ok(false);
    };
    authority
        .member_active(space_id, &subject)
        .await
        .map_err(|message| {
            ApiError::internal(format!("delegated authentication failed: {message}"))
        })
}

/// Counts of a Member's Space-side resources that leaving or removal disposes.
///
/// The preview names no Bot, Page, Group, or Standing Work: the caller only
/// learns how much will change.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct DepartureImpact {
    /// Bots the Member owns.
    pub owned_bots: usize,
    /// Owned Bots other Members may use.
    pub shared_bots: usize,
    /// Standing Work other Members created on those Bots.
    pub affected_other_standing_work: usize,
    /// Shared Pages that move to the Space Owner as read-only.
    pub shared_pages_to_archive: usize,
    /// Private Pages that will be deleted.
    pub private_pages_deleted: usize,
    /// Groups whose owner must choose an in-Group successor.
    pub groups_needing_successor: usize,
}

pub(crate) struct DepartureBotRow<'a> {
    pub id: Id,
    pub owner: Id,
    pub access: &'a neha::record::BotAccess,
}

pub(crate) struct DepartureStandingWorkRow {
    pub bot: Id,
    pub creator: Id,
}

pub(crate) struct DepartureGroupRow<'a> {
    pub owner: Id,
    pub members: &'a [crate::state::GroupMemberView],
}

pub(crate) struct DeparturePageRow<'a> {
    pub owner: Id,
    pub access: &'a neha::record::PageAccess,
    pub read_only: bool,
}

impl DepartureImpact {
    /// Counts one Account's departure effects from a replayed projection.
    pub(crate) fn for_state(state: &State, account: Id) -> Self {
        Self::for_rows(
            state.bots.values().map(|bot| DepartureBotRow {
                id: bot.id,
                owner: bot.owner,
                access: &bot.access,
            }),
            state
                .standing_work
                .values()
                .map(|work| DepartureStandingWorkRow {
                    bot: work.bot,
                    creator: work.creator,
                }),
            state.groups.values().map(|group| DepartureGroupRow {
                owner: group.owner,
                members: &group.members,
            }),
            state.page_acls.values().map(|acl| DeparturePageRow {
                owner: acl.owner,
                access: &acl.access,
                read_only: acl.read_only,
            }),
            account,
        )
    }

    /// Counts departure effects from the same rows used by the replayed State.
    pub(crate) fn for_rows<'a, B, S, G, P>(
        bots: B,
        standing_work: S,
        groups: G,
        pages: P,
        account: Id,
    ) -> Self
    where
        B: IntoIterator<Item = DepartureBotRow<'a>>,
        S: IntoIterator<Item = DepartureStandingWorkRow>,
        G: IntoIterator<Item = DepartureGroupRow<'a>>,
        P: IntoIterator<Item = DeparturePageRow<'a>>,
    {
        use neha::record::{BotAccess, GroupMemberRef, PageAccess};
        let bots: Vec<DepartureBotRow<'a>> = bots.into_iter().collect();
        let pages: Vec<DeparturePageRow<'a>> = pages.into_iter().collect();
        let owned_bots: Vec<&DepartureBotRow> =
            bots.iter().filter(|bot| bot.owner == account).collect();
        let shared_bots = owned_bots
            .iter()
            .filter(|bot| bot.access != &BotAccess::OwnerOnly)
            .count();
        let affected_other_standing_work = standing_work
            .into_iter()
            .filter(|work| {
                work.creator != account && owned_bots.iter().any(|bot| bot.id == work.bot)
            })
            .count();
        let shared_pages_to_archive = pages
            .iter()
            .filter(|page| {
                page.owner == account && page.access != &PageAccess::OwnerOnly && !page.read_only
            })
            .count();
        let private_pages_deleted = pages
            .iter()
            .filter(|page| page.owner == account && page.access == &PageAccess::OwnerOnly)
            .count();
        let groups_needing_successor = groups
            .into_iter()
            .filter(|group| {
                group.owner == account
                    && group
                        .members
                        .iter()
                        .any(|member| matches!(member.member, GroupMemberRef::User { id } if id != account))
            })
            .count();
        Self {
            owned_bots: owned_bots.len(),
            shared_bots,
            affected_other_standing_work,
            shared_pages_to_archive,
            private_pages_deleted,
            groups_needing_successor,
        }
    }
}

/// Every shared handle a command handler can use.
///
/// The HTTP server and each Run pump hold this same plane. A Bot management
/// tool therefore calls the real command handlers instead of duplicating their
/// validation, locks, or event writes.
pub struct CommandPlane {
    pub(crate) store: Arc<ProjectedStore>,
    pub(crate) state: crate::state::SharedState,
    pub(crate) runtime: SharedRuntime,
    pub(crate) closed: Arc<AtomicBool>,
    pub(crate) config: Arc<SpaceConfig>,
    /// The path root of a process-local Hosted Computer; absent when a
    /// Supervisor supplies the Workspaces or the deployment keeps none.
    pub(crate) local_hosted: Option<LocalSandboxRoot>,
    /// The path root a `stdio` MCP server's data lives in; absent when this
    /// deployment refuses `stdio` servers.
    pub(crate) local_plugins: Option<LocalPluginRoot>,
    pub(crate) blobs: Arc<Blobs>,
    pub(crate) secrets: Arc<Secrets>,
    pub(crate) identity: Identity,
    pub(crate) links: Arc<ComputerLinks>,
    pub(crate) screens: Arc<Screens>,
    pub(crate) presence: Presence,
    pub(crate) pairings: tokio::sync::Mutex<PairingAttempts>,
    /// The command-plane locks, in the one global order.
    pub(crate) locks: Arc<Locks>,
    pub(crate) worker_runtime: Option<Arc<WorkerRuntime>>,
    /// Bills worker-backed Hosted Computer sessions; absent when the Space runs
    /// no Workers (Local, or a deployment with Hosted Computers disabled).
    pub(crate) compute_meter: Option<Arc<crate::compute_meter::ComputeMeter>>,
    /// The Control Plane Hosted Compute policy seam, when a Hosting process
    /// owns this Space's billing configuration.
    pub(crate) hosted_compute: Option<Arc<dyn HostedComputePricing>>,
    pub(crate) mcp_tools: McpToolsCache,
    pub(crate) runs: Arc<RunQueue>,
    pub(crate) expiry: Expiry,
    pub(crate) standing: Arc<StandingControl>,
    pub(crate) events: broadcast::Sender<neha::record::Event>,
    pub(crate) fanout: Arc<FanoutRouter>,
    pub(crate) revocations: broadcast::Sender<Id>,
    pub(crate) catalog: Arc<CatalogStore>,
    pub(crate) package_indexes: PackageIndexCache,
    pub(crate) signins: tokio::sync::Mutex<HashMap<Id, PendingSignIn>>,
    pub(crate) oauth: OAuthClient,
    pub(crate) authority: Arc<dyn SessionAuthority>,
    pub(crate) directory: Arc<dyn SpaceDirectory>,
    pub(crate) space_id: String,
    /// Deployment hosted Models and Space credit accounting, when this Space
    /// runs under a Control Plane that hosts Models.
    pub(crate) models: Option<Arc<dyn DelegatedModels>>,
    /// Per-Space in-memory tracker for active in-flight Model call reservations.
    pub(crate) quota_reservations: Arc<crate::billing::QuotaReservations>,
    pub(crate) browser_host: String,
    pub(crate) public_url: Option<String>,
}

impl CommandPlane {
    /// Returns where this Space's Hosted Computers run.
    pub(crate) fn hosted_backend(&self) -> crate::computer::HostedBackend {
        crate::computer::HostedBackend::of_runtime(
            self.worker_runtime.is_some(),
            self.local_hosted.is_some(),
        )
    }

    /// Returns whether the owning Space has stopped accepting work.
    pub(crate) fn is_closed(&self) -> bool {
        self.closed.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Returns whether a local Account still belongs to this delegated Space.
    pub(crate) async fn delegated_member_active(&self, account: Id) -> Result<bool, ApiError> {
        member_active(
            &self.identity,
            self.authority.as_ref(),
            &self.space_id,
            account,
        )
        .await
    }

    /// Counts what leaving disposes, without naming any private resource.
    pub(crate) fn departure_impact(&self, account: Id) -> Result<DepartureImpact, ApiError> {
        let state = self
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        Ok(DepartureImpact::for_state(&state, account))
    }

    /// Stops every Run that acts for one Account or uses one of its Bots.
    ///
    /// This is the shared entry for a cluster Account freeze, a session
    /// revocation, and a departure cleanup. Those callers run in control
    /// request and retry tasks that entered no root, so the entry seeds one
    /// before the stop takes the Bots' admits and gates.
    pub(crate) async fn stop_account_runs(&self, account: Id) -> Result<(), ApiError> {
        crate::commands::command_root(async {
            let context = self.context(Id::new());
            crate::commands::member_leave::stop_account_runs(&context, account).await
        })
        .await
    }

    /// Builds the context one command uses for a connection.
    pub(crate) fn context(&self, connection: Id) -> CommandContext<'_> {
        CommandContext {
            store: &self.store,
            state: &self.state,
            runtime: &self.runtime,
            config: &self.config,
            local_hosted: self.local_hosted.as_ref(),
            local_plugins: self.local_plugins.as_ref(),
            blobs: &self.blobs,
            secrets: &self.secrets,
            identity: &self.identity,
            links: &self.links,
            screens: &self.screens,
            presence: &self.presence,
            connection,
            pairings: &self.pairings,
            locks: &self.locks,
            management_held: false,
            hosted: self.hosted_backend(),
            worker: self.worker_runtime.as_deref(),
            compute_meter: self.compute_meter.as_ref(),
            mcp_tools: &self.mcp_tools,
            runs: &self.runs,
            run_wake: None,
            expiry: self.expiry.clone(),
            standing: &self.standing,
            events: &self.events,
            revocations: &self.revocations,
            catalog: &self.catalog,
            plugin_indexes: &self.package_indexes,
            signins: &self.signins,
            oauth: &self.oauth,
            browser_origin: self.browser_origin(),
            authority: self.authority.as_ref(),
            directory: self.directory.as_ref(),
            space_id: &self.space_id,
            models: self.models.as_ref(),
            quota_reservations: &self.quota_reservations,
        }
    }

    /// Returns the parsed Space identifier and Deployment Models seam, when
    /// this Space runs under a Control Plane that hosts Models.
    pub(crate) fn delegated_models(&self) -> Option<(Id, &Arc<dyn DelegatedModels>)> {
        Some((self.space_id.parse::<Id>().ok()?, self.models.as_ref()?))
    }

    /// Rebuilds the acting Account from the authoritative projection.
    pub(crate) fn acting_account(&self, acting: Id) -> Result<Account, ApiError> {
        let state = self
            .state
            .read()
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
            .runtime
            .lock()
            .ok()
            .and_then(|runtime| runtime.url.clone())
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
        member_active(self.identity, self.authority, self.space_id, account).await
    }
}
