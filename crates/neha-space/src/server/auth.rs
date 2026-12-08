//! The authentication authority a Space runs under.
//!
//! A Space either signs its Users in itself or delegates every sign-in to the
//! multi-Space hosting layer. The two modes are chosen when the Space opens,
//! so a delegated Space has no local sign-in route to forget to disable.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use crate::identity::DelegatedCredentialSource;
use neha::id::Id;

/// A future returned by a delegated-auth call.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// What the hosting layer knows about a signed-in Account.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DelegatedIdentity {
    /// The Control Plane Account this Membership belongs to.
    pub host_account_id: Id,
    /// The opaque subject this Space uses for the Account.
    pub subject: String,
    /// The Account's display name, the first name its Membership takes.
    pub display_name: String,
    /// The hosting layer's session identifier.
    pub host_session_id: Id,
    /// The client kind recorded by the Control Plane Session.
    pub kind: String,
    /// The client name recorded by the Control Plane Session.
    pub name: String,
    /// When the Control Plane Session was created, in Unix microseconds.
    pub created_at: i64,
    /// When the Control Plane Session last acted, in Unix microseconds.
    pub last_seen: i64,
    /// Whether this request presented the Host Session or a derived Space Session.
    pub credential_source: DelegatedCredentialSource,
}

/// A handoff exchanged for the host session token it names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DelegatedSignIn {
    /// The host session token the browser keeps in this Space's cookie.
    pub token: String,
    /// The Account behind the token.
    pub identity: DelegatedIdentity,
}

/// The narrow seam a delegated Space uses to reach the hosting layer.
///
/// Every method is scoped to one Space by the caller; the hosting layer
/// decides whether an Account belongs here.
pub trait DelegatedAuth: Send + Sync {
    /// Returns the cookie name this Space uses for delegated Sessions.
    fn session_cookie_name(&self, space_id: &str) -> String;

    /// Returns the Account a host session token names for this Space.
    fn resolve_token<'a>(
        &'a self,
        space_id: &'a str,
        token: &'a str,
    ) -> BoxFuture<'a, Result<Option<DelegatedIdentity>, String>>;

    /// Consumes a one-time handoff code and returns the session token it
    /// carries. A code works once and only for the Space it was made for.
    fn exchange_handoff<'a>(
        &'a self,
        space_id: &'a str,
        code: &'a str,
    ) -> BoxFuture<'a, Result<Option<DelegatedSignIn>, String>>;

    /// Returns the live Control Plane Session identifiers for one Membership.
    fn live_sessions<'a>(
        &'a self,
        space_id: &'a str,
        subject: &'a str,
    ) -> BoxFuture<'a, Result<Vec<Id>, String>>;

    /// Returns every live Control Plane Session admitted to this Space.
    fn all_live_sessions<'a>(&'a self, space_id: &'a str)
    -> BoxFuture<'a, Result<Vec<Id>, String>>;

    /// Returns whether this Space's credential, its root Session, and the
    /// delegated Account's Membership in this Space are all still live.
    fn space_session_active<'a>(
        &'a self,
        space_id: &'a str,
        subject: &'a str,
        host_session_id: Id,
        source: DelegatedCredentialSource,
    ) -> BoxFuture<'a, Result<bool, String>>;

    /// Returns whether a delegated Account still belongs to this Space,
    /// independently of any one login Session.
    fn member_active<'a>(
        &'a self,
        space_id: &'a str,
        subject: &'a str,
    ) -> BoxFuture<'a, Result<bool, String>>;

    /// Records that an admitted request used the host session.
    fn touch_session<'a>(&'a self, session: Id) -> BoxFuture<'a, Result<(), String>>;

    /// Returns the root origin a handoff must come from.
    fn root_origin<'a>(
        &'a self,
        space_id: &'a str,
    ) -> BoxFuture<'a, Result<Option<String>, String>>;

    /// Returns the display name the hosting directory gives this Space.
    fn space_name<'a>(&'a self, space_id: &'a str)
    -> BoxFuture<'a, Result<Option<String>, String>>;

    /// Ends one host session, and with it every Space it reached.
    fn revoke_session<'a>(&'a self, session: Id) -> BoxFuture<'a, Result<(), String>>;

    /// Ends one host session's credentials in this Space only.
    fn revoke_space_session<'a>(
        &'a self,
        space_id: &'a str,
        host_session_id: Id,
    ) -> BoxFuture<'a, Result<(), String>>;

    /// Ends every session of one Account subject from one live caller.
    fn revoke_all<'a>(
        &'a self,
        subject: &'a str,
        caller: Id,
    ) -> BoxFuture<'a, Result<Option<Vec<Id>>, String>>;
}

/// The authentication authority one Space runs under.
#[derive(Clone)]
pub enum AuthMode {
    /// The Space holds its own accounts and signs them in.
    Local,
    /// Every sign-in comes from the multi-Space hosting layer.
    Delegated {
        /// The immutable identifier of this Space.
        space_id: String,
        /// The hosting layer this Space asks.
        auth: Arc<dyn DelegatedAuth>,
        /// The Space-scoped Settings directory.
        directory: Arc<dyn crate::server::SpaceDirectory>,
        /// Deployment hosted Models and Space credit accounting seam.
        models: Option<Arc<dyn crate::server::DelegatedModels>>,
    },
}

impl AuthMode {
    /// Returns whether this Space delegates its sign-ins.
    #[must_use]
    pub fn is_delegated(&self) -> bool {
        matches!(self, Self::Delegated { .. })
    }

    /// Returns the Space identifier and hosting seam, when delegated.
    #[must_use]
    pub fn delegated(&self) -> Option<(&str, &Arc<dyn DelegatedAuth>)> {
        match self {
            Self::Local => None,
            Self::Delegated {
                space_id,
                auth,
                directory: _,
                models: _,
            } => Some((space_id, auth)),
        }
    }

    /// Returns the parsed Space identifier and Deployment Models seam, when configured.
    #[must_use]
    pub fn delegated_models(&self) -> Option<(Id, &Arc<dyn crate::server::DelegatedModels>)> {
        match self {
            Self::Local => None,
            Self::Delegated {
                space_id, models, ..
            } => {
                let parsed = space_id.parse::<Id>().ok()?;
                models.as_ref().map(|models| (parsed, models))
            }
        }
    }

    /// Returns the Space-scoped Settings directory, when delegated.
    #[must_use]
    pub fn space_directory(&self) -> Option<&Arc<dyn crate::server::SpaceDirectory>> {
        match self {
            Self::Local => None,
            Self::Delegated { directory, .. } => Some(directory),
        }
    }

    /// Returns the Space identifier, when delegated.
    #[must_use]
    pub fn space_id(&self) -> Option<&str> {
        match self {
            Self::Local => None,
            Self::Delegated { space_id, .. } => Some(space_id),
        }
    }
}

/// The issuer name a delegated Space writes beside a pairwise subject.
pub const DELEGATED_ISSUER: &str = "neha-host";

impl std::fmt::Debug for AuthMode {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Local => formatter.write_str("AuthMode::Local"),
            Self::Delegated { space_id, .. } => formatter
                .debug_struct("AuthMode::Delegated")
                .field("space_id", space_id)
                .finish(),
        }
    }
}
