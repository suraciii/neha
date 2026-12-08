//! The Control Plane session authority every Space runs under.

use std::future::Future;
use std::pin::Pin;

use neha::id::Id;

use crate::identity::Account;

/// A future returned by a session-authority call.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// What the Control Plane knows about a signed-in Account.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DelegatedIdentity {
    /// The Control Plane Account this Membership belongs to.
    pub host_account_id: Id,
    /// The opaque subject this Space uses for the Account.
    pub subject: String,
    /// The Account's display name, the first name its Membership takes.
    pub display_name: String,
    /// The Control Plane's session identifier.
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

/// A handoff exchanged for the Host Session token it names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DelegatedSignIn {
    /// The Host Session token the browser keeps in this Space's cookie.
    pub token: String,
    /// The Account behind the token.
    pub identity: DelegatedIdentity,
}

/// The client metadata a Control Plane Session records.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SessionClient {
    /// The kind of client, such as `browser` or `cli`.
    pub kind: String,
    /// The name the client gave itself, or empty.
    pub name: String,
}

impl SessionClient {
    /// A client of a known kind and name.
    pub fn new(kind: &str, name: &str) -> Self {
        Self {
            kind: kind.to_owned(),
            name: name.to_owned(),
        }
    }
}

/// One signed-in client of an Account.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Session {
    /// The Control Plane Session identifier, which the wire carries.
    pub id: Id,
    /// The kind of client that signed in.
    pub kind: String,
    /// The name the client gave itself, or empty.
    pub name: String,
    /// When the client signed in.
    pub created_at: i64,
    /// When the client last used its Session.
    pub last_seen: i64,
    /// The credential that admitted this Session.
    pub credential_source: Option<DelegatedCredentialSource>,
}

/// Which credential admitted a Space Session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DelegatedCredentialSource {
    /// The native Control Plane Bearer Session.
    HostSession,
    /// A browser credential derived by the one-time Space handoff.
    SpaceSession,
}

/// A token's Account and the Session it belongs to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Authenticated {
    /// The Account.
    pub account: Account,
    /// The Session that signed it in.
    pub session: Session,
}

/// The narrow seam a Space uses to reach its Control Plane.
///
/// Every method is scoped to one Space by the caller; the Control Plane decides
/// whether an Account belongs here. A Space keeps no second Session authority.
pub trait SessionAuthority: Send + Sync {
    /// Returns the cookie name this Space uses for browser Sessions.
    fn session_cookie_name(&self, space_id: &str) -> String;

    /// Returns the Account a Session token names for this Space.
    fn resolve_token<'a>(
        &'a self,
        space_id: &'a str,
        token: &'a str,
    ) -> BoxFuture<'a, Result<Option<DelegatedIdentity>, String>>;

    /// Consumes a one-time handoff code and returns the Session token it carries.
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
    /// Account's Membership in this Space are all still live.
    fn space_session_active<'a>(
        &'a self,
        space_id: &'a str,
        subject: &'a str,
        host_session_id: Id,
        source: DelegatedCredentialSource,
    ) -> BoxFuture<'a, Result<bool, String>>;

    /// Returns whether an Account still belongs to this Space, independently of
    /// any one Session.
    fn member_active<'a>(
        &'a self,
        space_id: &'a str,
        subject: &'a str,
    ) -> BoxFuture<'a, Result<bool, String>>;

    /// Whether a caller must have a projected subject before membership can be
    /// checked. Test authorities that never provision delegated identities
    /// override this to skip the projection lookup.
    fn requires_delegated_subject(&self) -> bool {
        true
    }

    /// Records that an admitted request used the Host Session.
    fn touch_session<'a>(&'a self, session: Id) -> BoxFuture<'a, Result<(), String>>;

    /// Returns the root origin a handoff must come from.
    fn root_origin<'a>(
        &'a self,
        space_id: &'a str,
    ) -> BoxFuture<'a, Result<Option<String>, String>>;

    /// Returns the display name the directory gives this Space.
    fn space_name<'a>(&'a self, space_id: &'a str)
    -> BoxFuture<'a, Result<Option<String>, String>>;

    /// Ends one Host Session, and with it every Space it reached.
    fn revoke_session<'a>(&'a self, session: Id) -> BoxFuture<'a, Result<(), String>>;

    /// Ends one Host Session's credentials in this Space only.
    fn revoke_space_session<'a>(
        &'a self,
        space_id: &'a str,
        host_session_id: Id,
    ) -> BoxFuture<'a, Result<(), String>>;

    /// Ends every Session of one Account from one live caller.
    fn revoke_all<'a>(
        &'a self,
        subject: &'a str,
        caller: Id,
    ) -> BoxFuture<'a, Result<Option<Vec<Id>>, String>>;
}

/// The issuer name a Space writes beside a pairwise subject.
pub const DELEGATED_ISSUER: &str = "neha-host";

/// The authority used by a directly opened runtime outside a Deployment.
///
/// Unified `neha serve` always supplies the Hosting Control Plane. This refusal
/// keeps the lower-level test/startup seam from becoming a second sign-in path.
#[cfg(not(any(test, feature = "test-support")))]
pub struct UnavailableSessionAuthority;

#[cfg(not(any(test, feature = "test-support")))]
impl SessionAuthority for UnavailableSessionAuthority {
    fn session_cookie_name(&self, _space_id: &str) -> String {
        "neha_session_unavailable".to_owned()
    }

    fn resolve_token<'a>(
        &'a self,
        _space_id: &'a str,
        _token: &'a str,
    ) -> BoxFuture<'a, Result<Option<DelegatedIdentity>, String>> {
        Box::pin(async { Ok(None) })
    }

    fn exchange_handoff<'a>(
        &'a self,
        _space_id: &'a str,
        _code: &'a str,
    ) -> BoxFuture<'a, Result<Option<DelegatedSignIn>, String>> {
        Box::pin(async { Ok(None) })
    }

    fn live_sessions<'a>(
        &'a self,
        _space_id: &'a str,
        _subject: &'a str,
    ) -> BoxFuture<'a, Result<Vec<Id>, String>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn all_live_sessions<'a>(
        &'a self,
        _space_id: &'a str,
    ) -> BoxFuture<'a, Result<Vec<Id>, String>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn space_session_active<'a>(
        &'a self,
        _space_id: &'a str,
        _subject: &'a str,
        _host_session_id: Id,
        _source: DelegatedCredentialSource,
    ) -> BoxFuture<'a, Result<bool, String>> {
        // A direct start without the Control Plane cannot prove a delegated
        // Session is live, so it refuses rather than admitting one.
        Box::pin(async { Ok(false) })
    }

    fn member_active<'a>(
        &'a self,
        _space_id: &'a str,
        _subject: &'a str,
    ) -> BoxFuture<'a, Result<bool, String>> {
        // Without an authority there is no Membership proof to trust.
        Box::pin(async { Ok(false) })
    }

    fn requires_delegated_subject(&self) -> bool {
        true
    }

    fn touch_session<'a>(&'a self, _session: Id) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async { Ok(()) })
    }

    fn root_origin<'a>(
        &'a self,
        _space_id: &'a str,
    ) -> BoxFuture<'a, Result<Option<String>, String>> {
        Box::pin(async { Ok(None) })
    }

    fn space_name<'a>(
        &'a self,
        _space_id: &'a str,
    ) -> BoxFuture<'a, Result<Option<String>, String>> {
        Box::pin(async { Ok(None) })
    }

    fn revoke_session<'a>(&'a self, _session: Id) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async { Ok(()) })
    }

    fn revoke_space_session<'a>(
        &'a self,
        _space_id: &'a str,
        _host_session_id: Id,
    ) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async { Ok(()) })
    }

    fn revoke_all<'a>(
        &'a self,
        _subject: &'a str,
        _caller: Id,
    ) -> BoxFuture<'a, Result<Option<Vec<Id>>, String>> {
        Box::pin(async { Ok(None) })
    }
}
