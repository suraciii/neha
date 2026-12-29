//! The Local Desktop's passwordless Owner setup, session restore, and browser
//! handoff.
//!
//! A Local Space launched by Neha Desktop authenticates through one-time
//! credentials issued to the Desktop's main process: the setup token creates
//! the Owner without a password, a `desktop-session.ticket` restores the
//! Desktop's session after a restart or cleared cookie, and a browser handoff
//! code signs the system browser in from the Desktop menu. Every credential
//! is a bearer secret: only its SHA-256 digest reaches the deployment's
//! transient authentication state, redeeming consumes it once, and no
//! plaintext ticket or code appears in a log line.

use std::sync::Arc;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use neha::deployment::DeploymentMode;
use neha::id::Id;
use neha_net::auth_state;

use super::{ControlPlane, HostAccount, HostStore, HostingError, OPERATOR_TOKEN_FILE, store};

/// The transient-state kind one Desktop session ticket lives under.
pub const DESKTOP_SESSION_TICKET_KIND: &str = "hosting-desktop-session-ticket";

/// How long a Desktop session ticket stays redeemable, in seconds.
pub const DESKTOP_SESSION_TICKET_TTL_SECS: i64 = 600;

/// The transient-state kind one browser handoff code lives under.
pub const BROWSER_HANDOFF_KIND: &str = "hosting-browser-handoff";

/// How long a browser handoff code stays redeemable, in seconds.
pub const BROWSER_HANDOFF_TTL_SECS: i64 = 60;

/// The Session kind a redeemed Desktop session carries.
const DESKTOP_SESSION_CLIENT: &str = "desktop";

/// The Session kind a redeemed browser handoff carries.
const BROWSER_SESSION_CLIENT: &str = "browser";

/// The fixed marker a redacted `Debug` field prints instead of its value.
const REDACTED: &str = "<redacted>";

/// One issued browser handoff code and its lifetime.
pub struct BrowserHandoff {
    /// The plaintext code. It leaves the deployment only in the response.
    pub code: String,
    /// The lifetime in seconds.
    pub expires_in: u64,
}

impl std::fmt::Debug for BrowserHandoff {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BrowserHandoff")
            .field("code", &format_args!("{REDACTED}"))
            .field("expires_in", &self.expires_in)
            .finish()
    }
}

/// Returns whether a string has the shape of a locally issued secret.
fn canonical_secret(secret: &str) -> bool {
    secret.len() == 43
        && URL_SAFE_NO_PAD
            .decode(secret)
            .is_ok_and(|bytes| bytes.len() == 32)
}

/// Returns the transient key one secret is stored under.
fn secret_key(secret: &str) -> String {
    URL_SAFE_NO_PAD.encode(store::hash_token(secret))
}

/// The uniform answer when the transient state cannot be read or written.
fn state_unavailable() -> HostingError {
    HostingError::Unavailable("the Desktop authentication state is unavailable".to_owned())
}

/// The uniform refusal an unknown, expired, or already redeemed ticket gets.
fn desktop_session_refused() -> HostingError {
    HostingError::Unauthorized("the desktop session ticket is not valid or has expired")
}

/// The uniform refusal an unknown, expired, or already redeemed handoff gets.
fn browser_handoff_refused() -> HostingError {
    HostingError::Unauthorized("the browser handoff code is not valid or has expired")
}

impl ControlPlane {
    /// Returns whether this deployment may issue passwordless Local Desktop
    /// credentials at all: a Local single-Space policy with no email address.
    fn local_desktop_policy(&self) -> bool {
        self.proxy.deployment() == DeploymentMode::Local
            && !self.policy.security.require_email
            && self.single_origin()
    }

    /// Creates the first Local Operator without a password and signs the
    /// Desktop in.
    ///
    /// The one-time setup token is claimed atomically with the Account, so two
    /// concurrent requests cannot create two Owners and an invalid token or
    /// invalid username spends nothing. No password is hashed and no Argon2
    /// work runs: the account keeps the empty password hash that password
    /// sign-in always refuses.
    pub async fn setup_local_desktop_operator(
        self: &Arc<Self>,
        token: &str,
        username: &str,
        display_name: &str,
        space_name: Option<&str>,
    ) -> Result<(HostAccount, String), HostingError> {
        if !self.local_desktop_policy() {
            return Err(HostingError::Forbidden(
                "passwordless setup is available only on a Local single-Space deployment",
            ));
        }
        let token_hash = store::hash_token(token);
        // A token this deployment already spent or let expire is answered as
        // invalid even after the Owner exists, so a replay never looks like a
        // new setup attempt.
        if self.store.operator_token_unusable(&token_hash).await? {
            return Err(super::HostError::Token.into());
        }
        self.store.setup_ready(&token_hash).await?;
        let display_name = if display_name.trim().is_empty() {
            username
        } else {
            display_name
        };
        HostStore::validate_local_signup(username, display_name)?;
        let account = self
            .store
            .claim_local_operator(&token_hash, username, display_name, "", 1)
            .await?;
        let _ = std::fs::remove_file(self.config.root.join("host").join(OPERATOR_TOKEN_FILE));
        let _ = std::fs::remove_file(
            self.config
                .root
                .join("host")
                .join(crate::types::SETUP_TOKEN_FILE),
        );
        if self.single_origin() {
            self.space_control()?
                .ensure_default_space_named(&account, space_name)
                .await?;
        }
        let token = self
            .issue_host_session(account.id, DESKTOP_SESSION_CLIENT, "")
            .await?;
        Ok((account, token))
    }

    /// Returns whether the passwordless single-member Owner may restore a
    /// Desktop session in the default Space.
    async fn desktop_session_space(&self, owner: Id) -> Result<Option<Id>, HostingError> {
        if !self.local_desktop_policy() {
            return Ok(None);
        }
        let Some(account) = self.store.account(owner).await? else {
            return Ok(None);
        };
        if account.status != "active"
            || self.has_password(owner).await?
            || self.has_passkey(owner).await?
            || self.has_authenticator(owner).await?
        {
            return Ok(None);
        }
        let Some(space_id) = self.default_space_id().await? else {
            return Ok(None);
        };
        let Some(space) = self.store.space(space_id).await? else {
            return Ok(None);
        };
        if space.owner_account_id != owner {
            return Ok(None);
        }
        if self.store.space_members(space_id).await?.len() > 1 {
            return Ok(None);
        }
        Ok(Some(space_id))
    }

    /// Replaces any outstanding Desktop session ticket with a fresh one.
    ///
    /// Returns `None` and leaves no live ticket when the Space is no longer a
    /// passwordless single-member Local Space: an Account that set a password,
    /// a disabled Account, an Owner that lost the Space, or a Space that gained
    /// another Member must not keep an automatic session restore alive.
    pub async fn refresh_desktop_session_ticket(
        &self,
        space_id: Id,
        owner: Id,
    ) -> Result<Option<String>, HostingError> {
        self.clear_desktop_session_tickets().await?;
        if self.desktop_session_space(owner).await? != Some(space_id) {
            return Ok(None);
        }
        let ticket = store::random_token();
        let expires_at =
            auth_state::unix_micros_now() + DESKTOP_SESSION_TICKET_TTL_SECS * 1_000_000;
        self.auth_state
            .put(
                DESKTOP_SESSION_TICKET_KIND,
                &secret_key(&ticket),
                owner.to_string().into_bytes(),
                expires_at,
            )
            .await
            .map_err(|_| state_unavailable())?;
        // A second Member may commit between the eligibility read above and
        // this put; its own withdrawal can therefore run before the ticket
        // lands. Re-check after the put and withdraw again when the Space is
        // no longer a passwordless single-member Local Space, so a live ticket
        // never outlives the join and becomes redeemable again after a leave.
        if self.desktop_session_space(owner).await? != Some(space_id) {
            self.clear_desktop_session_tickets().await?;
            return Ok(None);
        }
        Ok(Some(ticket))
    }

    /// Removes every live Desktop session ticket.
    pub async fn clear_desktop_session_tickets(&self) -> Result<(), HostingError> {
        let live = self
            .auth_state
            .entries(DESKTOP_SESSION_TICKET_KIND)
            .await
            .map_err(|_| state_unavailable())?;
        for (key, _) in live {
            self.auth_state
                .remove(DESKTOP_SESSION_TICKET_KIND, &key)
                .await
                .map_err(|_| state_unavailable())?;
        }
        Ok(())
    }

    /// Remembers the file that carries the current Desktop session ticket.
    ///
    /// The deployment runtime derives the path from the configuration
    /// directory and reports it when it writes the file; `None` forgets it.
    pub fn remember_desktop_ticket_path(&self, path: Option<std::path::PathBuf>) {
        *self
            .desktop_ticket_path
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = path;
    }

    /// Withdraws every Desktop session ticket, in transient state and on disk.
    ///
    /// The live tickets are cleared first and the file the runtime reported is
    /// removed best-effort: a file left behind cannot be redeemed once its
    /// ticket is gone, and the next runtime open rewrites or removes it.
    pub async fn withdraw_desktop_session_tickets(&self) -> Result<(), HostingError> {
        self.clear_desktop_session_tickets().await?;
        let path = self
            .desktop_ticket_path
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        if let Some(path) = path {
            let _ = tokio::fs::remove_file(path).await;
        }
        Ok(())
    }

    /// Redeems one one-use Desktop session ticket for a fresh Host Session.
    ///
    /// The ticket is consumed before eligibility is read, so a Space that
    /// gained a Member or an Account that set a password refuses the attempt
    /// and spends the ticket instead of leaving it replayable.
    pub async fn redeem_desktop_session_ticket(
        &self,
        ticket: &str,
    ) -> Result<(HostAccount, String), HostingError> {
        if !canonical_secret(ticket) {
            return Err(desktop_session_refused());
        }
        let Some(stored) = self
            .auth_state
            .consume(DESKTOP_SESSION_TICKET_KIND, &secret_key(ticket))
            .await
            .map_err(|_| state_unavailable())?
        else {
            return Err(desktop_session_refused());
        };
        // The ticket is spent from here on: eligibility is read after the
        // consume, and every answer drops the file on disk too so no stale
        // restore credential outlives the attempt.
        let redeemed: Result<(HostAccount, String), HostingError> = async {
            let owner = std::str::from_utf8(&stored)
                .ok()
                .and_then(|value| value.parse::<Id>().ok())
                .ok_or_else(desktop_session_refused)?;
            let account = self
                .store
                .account(owner)
                .await?
                .ok_or_else(desktop_session_refused)?;
            if self.desktop_session_space(owner).await?.is_none() {
                return Err(desktop_session_refused());
            }
            let token = self
                .issue_host_session(account.id, DESKTOP_SESSION_CLIENT, "")
                .await?;
            Ok((account, token))
        }
        .await;
        match redeemed {
            Ok(redeemed) => {
                // The redeemed ticket is spent; no other copy may restore the
                // Desktop or stay on disk.
                self.withdraw_desktop_session_tickets().await?;
                Ok(redeemed)
            }
            Err(error) => {
                // Best-effort: the refusal or failure stays the answer.
                if let Err(withdraw) = self.withdraw_desktop_session_tickets().await {
                    tracing::warn!(
                        target: "neha::hosting",
                        event = "hosting.desktop_session.withdraw_failed",
                        error = %withdraw,
                        "the spent Desktop session ticket file could not be withdrawn after a refusal"
                    );
                }
                Err(error)
            }
        }
    }

    /// Issues one short-lived one-use code that signs a browser in as `account`.
    pub async fn create_browser_handoff(
        &self,
        account: &HostAccount,
    ) -> Result<BrowserHandoff, HostingError> {
        if !self.local_desktop_policy() {
            return Err(HostingError::Forbidden(
                "browser handoff is available only on a Local single-Space deployment",
            ));
        }
        let code = store::random_token();
        let expires_at = auth_state::unix_micros_now() + BROWSER_HANDOFF_TTL_SECS * 1_000_000;
        self.auth_state
            .put(
                BROWSER_HANDOFF_KIND,
                &secret_key(&code),
                account.id.to_string().into_bytes(),
                expires_at,
            )
            .await
            .map_err(|_| state_unavailable())?;
        Ok(BrowserHandoff {
            code,
            expires_in: u64::try_from(BROWSER_HANDOFF_TTL_SECS).unwrap_or(60),
        })
    }

    /// Redeems one browser handoff code for a browser Host Session.
    ///
    /// Unknown, expired, used, or disabled-Account codes get the same refusal,
    /// and redeeming consumes the code before looking the Account up.
    pub async fn redeem_browser_handoff(
        &self,
        code: &str,
    ) -> Result<(HostAccount, String), HostingError> {
        if !self.local_desktop_policy() || !canonical_secret(code) {
            return Err(browser_handoff_refused());
        }
        let Some(stored) = self
            .auth_state
            .consume(BROWSER_HANDOFF_KIND, &secret_key(code))
            .await
            .map_err(|_| state_unavailable())?
        else {
            return Err(browser_handoff_refused());
        };
        let account_id = std::str::from_utf8(&stored)
            .ok()
            .and_then(|value| value.parse::<Id>().ok())
            .ok_or_else(browser_handoff_refused)?;
        let Some(account) = self.store.account(account_id).await? else {
            return Err(browser_handoff_refused());
        };
        if account.status != "active" {
            return Err(browser_handoff_refused());
        }
        let token = self
            .issue_host_session(account.id, BROWSER_SESSION_CLIENT, "")
            .await?;
        Ok((account, token))
    }
}

#[cfg(test)]
mod tests {
    use super::{BrowserHandoff, canonical_secret, secret_key, store};

    #[test]
    fn transient_keys_are_digests_and_never_the_plaintext_secret() {
        let secret = store::random_token();
        assert!(canonical_secret(&secret));
        let key = secret_key(&secret);
        assert_ne!(key, secret);
        assert!(!key.contains(&secret));
        assert!(!canonical_secret("too short"));
        assert!(!canonical_secret(&"A".repeat(44)));
    }

    #[test]
    fn a_browser_handoff_never_prints_its_code() {
        let handoff = BrowserHandoff {
            code: "s3cr3t-code-value".to_owned(),
            expires_in: 60,
        };
        let rendered = format!("{handoff:?}");
        assert!(!rendered.contains("s3cr3t-code-value"), "{rendered}");
        assert!(rendered.contains("<redacted>"), "{rendered}");
        assert!(rendered.contains("expires_in: 60"), "{rendered}");
    }
}
