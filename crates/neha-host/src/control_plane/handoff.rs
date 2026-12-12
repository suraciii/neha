//! Handing a Space invitation from a signed-in browser to a Desktop.
//!
//! The browser mints one short-lived code and the Desktop's main process
//! redeems it from the `neha://join?code=…` link it was handed. The code is a
//! bearer credential: only its SHA-256 digest reaches the deployment's
//! transient authentication state, redeeming consumes it once, and the
//! invitation token and Account it is bound to never appear in a log line.

use std::sync::Arc;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use neha::id::Id;
use serde::{Deserialize, Serialize};

use super::{ControlPlane, HostAccount, HostingError, store};
use neha_space::auth_state;

/// The transient-state kind one Desktop handoff code lives under.
pub(crate) const HANDOFF_KIND: &str = "hosting-desktop-handoff";

/// How long a Desktop handoff code stays redeemable, in seconds.
pub(crate) const HANDOFF_TTL_SECS: i64 = 600;

/// The Session kind a redeemed Desktop Session carries.
const DESKTOP_SESSION_KIND: &str = "desktop";

/// The fixed marker a redacted `Debug` field prints instead of its value.
const REDACTED: &str = "<redacted>";

/// What one handoff code is bound to.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct HandoffState {
    /// The identifier of the Space invitation the Desktop will accept. The
    /// invitation token never reaches transient state (identity Law 5).
    invitation_id: String,
    /// The Account the code belongs to.
    account: String,
}

/// One issued handoff code and its remaining lifetime.
pub(crate) struct DesktopHandoff {
    /// The plaintext code. It leaves the deployment only in the response.
    pub(crate) code: String,
    /// The remaining lifetime in seconds.
    pub(crate) expires_in: u64,
}

impl std::fmt::Debug for DesktopHandoff {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DesktopHandoff")
            .field("code", &format_args!("{REDACTED}"))
            .field("expires_in", &self.expires_in)
            .finish()
    }
}

/// One redeemed handoff: the Desktop Session and the Space URL to open.
pub(crate) struct DesktopRedeem {
    /// The plaintext Host Session token. It leaves only in the response cookie.
    pub(crate) session_token: String,
    /// The Space's canonical address. The Desktop saves it and opens it with
    /// the root Session the same response delivers.
    pub(crate) url: String,
}

impl std::fmt::Debug for DesktopRedeem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DesktopRedeem")
            .field("session_token", &format_args!("{REDACTED}"))
            .field("url", &self.url)
            .finish()
    }
}

/// Returns whether a string has the shape of an issued handoff code.
fn canonical_code(code: &str) -> bool {
    code.len() == 43
        && URL_SAFE_NO_PAD
            .decode(code)
            .is_ok_and(|bytes| bytes.len() == 32)
}

/// Returns the transient key one handoff code is stored under.
fn handoff_key(code: &str) -> String {
    URL_SAFE_NO_PAD.encode(store::hash_token(code))
}

/// The uniform refusal an unknown, expired, or already redeemed code gets.
fn not_found() -> HostingError {
    HostingError::NotFound("the handoff code is not valid or has expired")
}

/// The uniform answer when the handoff state cannot be read or written.
fn state_unavailable() -> HostingError {
    HostingError::Unavailable("the Desktop handoff state is unavailable".to_owned())
}

impl ControlPlane {
    /// Issues one one-time code for a Space invitation this Account may use.
    ///
    /// A lookup that succeeds binds the code to both the invitation and the
    /// Account. An invitation this Account already spent still looks up
    /// (the idempotent retry the acceptance itself promises), so a Desktop
    /// retry never has to reopen the browser.
    pub(crate) async fn create_desktop_handoff(
        &self,
        account: &HostAccount,
        invitation: &str,
    ) -> Result<DesktopHandoff, HostingError> {
        self.lookup_space_invitation(invitation, Some(account.id))
            .await?;
        // The state carries only the invitation's identifier: the token is a
        // way in and never reaches transient state (identity Law 5).
        let invitation_id = self
            .store
            .space_invitation(invitation)
            .await?
            .ok_or(HostingError::NotFound(
                "the invitation is not valid or has expired",
            ))?
            .id;
        let code = store::random_token();
        let state = HandoffState {
            invitation_id: invitation_id.to_string(),
            account: account.id.to_string(),
        };
        let value = serde_json::to_vec(&state).map_err(|_| state_unavailable())?;
        let expires_at = auth_state::unix_micros_now() + HANDOFF_TTL_SECS * 1_000_000;
        self.auth_state
            .put(HANDOFF_KIND, &handoff_key(&code), value, expires_at)
            .await
            .map_err(|_| state_unavailable())?;
        Ok(DesktopHandoff {
            code,
            expires_in: u64::try_from(HANDOFF_TTL_SECS).unwrap_or(600),
        })
    }

    /// Redeems one handoff code into a Desktop Session and the Space URL.
    ///
    /// The code is consumed before anything else is read, so two concurrent
    /// redemptions cannot both win and a refusal never spends another code.
    /// The Session belongs to the Account the browser bound at creation, not
    /// to whoever is signed in on the computer that redeems it.
    pub(crate) async fn redeem_desktop_handoff(
        self: &Arc<Self>,
        code: &str,
    ) -> Result<DesktopRedeem, HostingError> {
        if !canonical_code(code) {
            return Err(not_found());
        }
        let Some(stored) = self
            .auth_state
            .consume(HANDOFF_KIND, &handoff_key(code))
            .await
            .map_err(|_| state_unavailable())?
        else {
            return Err(not_found());
        };
        let state = serde_json::from_slice::<HandoffState>(&stored).map_err(|_| not_found())?;
        let account_id: Id = state.account.parse().map_err(|_| not_found())?;
        let invitation_id: Id = state.invitation_id.parse().map_err(|_| not_found())?;
        let Some(account) = self.store.account(account_id).await? else {
            return Err(not_found());
        };
        if account.status != "active" {
            return Err(HostingError::Forbidden("the Account cannot sign in"));
        }
        // Reading the invitation and the Space's canonical address before
        // acceptance keeps a refused invitation from minting a Session. The
        // Desktop saves that address, not the one-time `/__auth` handoff the
        // acceptance mints: it already receives the root Session, and opening
        // the Space then goes through the ordinary signed-in path.
        let invitation = self
            .store
            .space_invitation_by_id(invitation_id)
            .await?
            .filter(|invitation| invitation.revoked_at.is_none())
            .ok_or(HostingError::NotFound(
                "the invitation is not valid or has expired",
            ))?;
        let address = self
            .store
            .space(invitation.space_id)
            .await?
            .ok_or(HostingError::NotFound("no such Space"))?
            .address;
        let session_token = self
            .issue_host_session(account.id, DESKTOP_SESSION_KIND, "")
            .await?;
        // The just-minted token names exactly the Session that acceptance
        // delegates the Space handoff to.
        let Some((_, session)) = self
            .store
            .authenticate(&store::hash_token(&session_token))
            .await?
        else {
            return Err(HostingError::Unavailable(
                "the Desktop Session is unavailable".to_owned(),
            ));
        };
        if let Err(error) = self
            .accept_space_invitation_by_id(&account, &session, invitation_id)
            .await
        {
            // A handoff that never completed must not leave a Session behind.
            let _ = self.revoke_session(session.id).await;
            return Err(error);
        }
        let url = self.shared_space_origin(&address);
        Ok(DesktopRedeem { session_token, url })
    }
}
