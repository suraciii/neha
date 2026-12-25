//! Control Plane passkey, Authenticator, and device-code ceremonies.

use std::net::IpAddr;
use std::sync::Arc;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use neha::id::Id;
use neha::time::Timestamp;
use serde::Serialize;
use webauthn_rs::prelude::{
    CreationChallengeResponse, PublicKeyCredential, RegisterPublicKeyCredential,
    RequestChallengeResponse, Url,
};

use super::{
    ControlPlane, DeviceApproval, DeviceLoginPreview, DeviceLoginStart, DeviceLoginState,
    HostAccount, HostError, HostSession, HostingError,
};
use crate::authenticator;
use crate::passkey::normalize_passkey_name;
use crate::passkey::{PasskeyError, PasskeyView, Passkeys, Principal};
use neha::auth_state::{self, AuthStateBackend, RateLimitPermit};
use neha::seam::SessionClient;

/// The result of checking a password at the Control Plane.
#[derive(Clone, Debug)]
pub enum HostLogin {
    /// The password completed sign-in on its own.
    Session {
        /// The signed-in Account.
        account: HostAccount,
        /// The plaintext Host Session token.
        token: String,
    },
    /// The Account must present an Authenticator code.
    Authenticator {
        /// The single-use second-step challenge.
        challenge: String,
    },
}

/// The seed shown once when Authenticator setup starts.
#[derive(Serialize)]
pub struct AuthenticatorStart {
    /// The `otpauth` URI a QR code carries.
    pub uri: String,
    /// The base32 seed, returned only by this answer.
    pub secret: String,
}

/// The two shared password-login budgets reserved before authentication work.
pub struct LoginBudget {
    identifier: String,
    source_key: String,
    account: RateLimitPermit,
    source: RateLimitPermit,
}

/// Builds one Host ceremony service when the authentication origin is secure.
///
/// `scope` keeps the ceremonies of two origins apart in the shared transient
/// state: a challenge held for the loopback RP ID must not be readable under
/// the external RP ID, and each origin keeps its own ceremony budget.
pub fn passkeys(origin: &str, state: Arc<dyn AuthStateBackend>, scope: &str) -> Option<Passkeys> {
    let origin = Url::parse(origin).ok()?;
    Passkeys::with_backend(&origin, state, scope).ok()
}

impl ControlPlane {
    /// Returns the Host passkey service for the request's own origin, or the
    /// uniform unavailable answer.
    ///
    /// A Local Space with remote access serves two origins, and a WebAuthn
    /// credential is bound to the RP ID of the origin that created it. The
    /// ceremony must therefore run under the origin the browser reached.
    pub fn passkeys(&self, headers: &axum::http::HeaderMap) -> Result<&Passkeys, HostingError> {
        let external = self
            .request_origin(headers)
            .is_some_and(|origin| origin.kind == super::HostOriginKind::External);
        let service = if external {
            self.external_passkeys.as_ref()
        } else {
            self.passkeys.as_ref()
        };
        service.ok_or_else(|| HostingError::NotFound("this deployment offers no passkey"))
    }

    /// Normalizes a login identifier and reports whether it should look up an
    /// email address first. Hosted deployments with mixed email/username
    /// Accounts (for example `require_email = false` alongside GitHub OAuth)
    /// accept either identifier cleanly while preserving strict validation on
    /// email-only deployments when no `@` is given.
    pub(crate) fn normalize_login_identifier(
        &self,
        identifier: &str,
    ) -> Result<(String, bool), HostingError> {
        let trimmed = identifier.trim();
        let hosted = self.proxy.deployment() != neha::deployment::DeploymentMode::Local;
        if self.policy.security.require_email {
            if trimmed.contains('@') {
                return Ok((super::store::normalize_email(trimmed)?, true));
            }
            // A Hosted deployment with email-less external providers can hold
            // username-only Accounts alongside email Accounts.
            if hosted
                && self
                    .auth
                    .providers
                    .iter()
                    .any(|provider| !provider.requires_email(true))
            {
                return Ok((super::store::normalize_username(trimmed)?, false));
            }
            return Ok((super::store::normalize_email(trimmed)?, true));
        }
        if hosted
            && trimmed.contains('@')
            && let Ok(email) = super::store::normalize_email(trimmed)
        {
            return Ok((email, true));
        }
        Ok((super::store::normalize_username(trimmed)?, false))
    }

    /// Resolves an Account by normalized login identifier, falling back cleanly
    /// between email and username on Hosted deployments that hold mixed rows.
    pub(crate) async fn find_account_by_login_identifier(
        &self,
        identifier: &str,
        prefer_email: bool,
    ) -> Result<Option<(HostAccount, String)>, HostingError> {
        if prefer_email {
            if let Some(found) = self.store.account_by_email(identifier).await? {
                return Ok(Some(found));
            }
            if !self.policy.security.require_email {
                return Ok(self.store.account_by_username(identifier).await?);
            }
            return Ok(None);
        }
        Ok(self.store.account_by_username(identifier).await?)
    }

    /// Normalizes the identifier selected by deployment policy.
    pub fn normalize_identifier(&self, identifier: &str) -> Result<String, HostingError> {
        if self.policy.security.require_email {
            Ok(super::store::normalize_email(identifier)?)
        } else {
            Ok(super::store::normalize_username(identifier)?)
        }
    }

    /// Reserves one non-refunding per-IP slot for open Account registration.
    pub async fn reserve_open_register(&self, source: IpAddr) -> Result<(), HostingError> {
        let source_key = format!("ip:{source}");
        let reserved = self
            .auth_state
            .reserve_rate(
                "hosting-register",
                &source_key,
                15 * 60,
                20,
                10_000,
                auth_state::unix_micros_now(),
            )
            .await
            .map_err(|error| HostingError::Message(error.to_string()))?;
        if !reserved.allowed {
            return Err(HostingError::RateLimited);
        }
        Ok(())
    }

    /// Reserves the same Account and source budgets used by password login.
    pub async fn reserve_login_attempt(
        &self,
        source: IpAddr,
        identifier: &str,
    ) -> Result<LoginBudget, HostingError> {
        let source_key = format!("ip:{source}");
        let account_key = if self.policy.security.require_email {
            identifier.to_owned()
        } else {
            format!("account:{identifier}")
        };
        let account = self
            .auth_state
            .reserve_rate(
                "hosting-login",
                &account_key,
                15 * 60,
                5,
                10_000,
                auth_state::unix_micros_now(),
            )
            .await
            .map_err(|error| HostingError::Message(error.to_string()))?;
        if !account.allowed {
            return Err(HostingError::RateLimited);
        }
        let source = self
            .auth_state
            .reserve_rate(
                "hosting-login",
                &source_key,
                15 * 60,
                20,
                10_000,
                auth_state::unix_micros_now(),
            )
            .await
            .map_err(|error| HostingError::Message(error.to_string()))?;
        if !source.allowed {
            self.auth_state
                .refund_rate("hosting-login", &account_key, account.window_start)
                .await
                .map_err(|error| HostingError::Message(error.to_string()))?;
            return Err(HostingError::RateLimited);
        }
        Ok(LoginBudget {
            identifier: account_key,
            source_key,
            account,
            source,
        })
    }

    /// Clears failed attempts after a successful sign-in.
    pub async fn settle_login_success(&self, budget: &LoginBudget) -> Result<(), HostingError> {
        self.auth_state
            .clear_rate("hosting-login", &budget.identifier)
            .await
            .map_err(|error| HostingError::Message(error.to_string()))?;
        self.auth_state
            .refund_rate(
                "hosting-login",
                &budget.source_key,
                budget.source.window_start,
            )
            .await
            .map_err(|error| HostingError::Message(error.to_string()))?;
        Ok(())
    }

    /// Returns only this attempt's reservations without clearing older failures.
    pub async fn refund_login_attempt(&self, budget: &LoginBudget) -> Result<(), HostingError> {
        self.auth_state
            .refund_rate(
                "hosting-login",
                &budget.identifier,
                budget.account.window_start,
            )
            .await
            .map_err(|error| HostingError::Message(error.to_string()))?;
        self.auth_state
            .refund_rate(
                "hosting-login",
                &budget.source_key,
                budget.source.window_start,
            )
            .await
            .map_err(|error| HostingError::Message(error.to_string()))?;
        Ok(())
    }

    /// Starts adding a passkey to the signed-in Account.
    pub async fn start_passkey_registration(
        &self,
        headers: &axum::http::HeaderMap,
        account: &HostAccount,
        session: &HostSession,
    ) -> Result<(String, CreationChallengeResponse), HostingError> {
        let existing = self
            .store
            .passkeys(account.id)
            .await?
            .into_iter()
            .map(|passkey| passkey.credential_id)
            .collect::<Vec<_>>();
        let principal = Principal {
            id: account.id,
            display_name: account.display_name.clone(),
        };
        let client = SessionClient::new(&session.kind, &session.name);
        self.passkeys(headers)?
            .start_registration(&principal, &client, &existing)
            .await
            .map_err(Into::into)
    }

    /// Stores a verified registration and returns its Account-facing view.
    pub async fn finish_passkey_registration(
        &self,
        headers: &axum::http::HeaderMap,
        account: &HostAccount,
        session: &HostSession,
        challenge: &str,
        credential: &RegisterPublicKeyCredential,
        name: Option<&str>,
    ) -> Result<PasskeyView, HostingError> {
        let name = normalize_passkey_name(name).map_err(|_| {
            HostingError::Message("a passkey name is at most 64 printable characters".to_owned())
        })?;
        let client = SessionClient::new(&session.kind, &session.name);
        let passkey = self
            .passkeys(headers)?
            .finish_registration(challenge, account.id, &client, credential)
            .await
            .map_err(HostingError::from)?;
        let credential_id = passkey.cred_id().to_vec();
        let state = serde_json::to_string(&passkey)
            .map_err(|_| HostingError::Message("the passkey cannot be stored".to_owned()))?;
        let stored = self
            .store
            .add_passkey(
                account.id,
                session.id,
                &credential_id,
                &state,
                name.as_deref(),
            )
            .await?;
        // Binding a passkey is a credential change: automatic Desktop restore
        // must not outlive it.
        self.withdraw_desktop_session_tickets().await?;
        Ok(PasskeyView {
            id: URL_SAFE_NO_PAD.encode(credential_id),
            created_at: stored.created_at,
            name,
            current_session: false,
            session_count: 0,
        })
    }

    /// Lists the caller's passkeys and their live Session counts.
    pub async fn list_passkeys(
        &self,
        account: Id,
        session: Id,
    ) -> Result<Vec<PasskeyView>, HostingError> {
        Ok(self.store.passkey_views(account, session).await?)
    }

    /// Renames one of the caller's passkeys.
    pub async fn rename_passkey(
        &self,
        account: Id,
        session: Id,
        credential_id: &[u8],
        name: Option<&str>,
    ) -> Result<(), HostingError> {
        let name = normalize_passkey_name(name).map_err(|_| {
            HostError::Invalid("a passkey name is at most 64 printable characters".to_owned())
        })?;
        if self
            .store
            .rename_passkey(account, session, credential_id, name.as_deref())
            .await?
        {
            Ok(())
        } else {
            Err(HostingError::NotFound("no such passkey"))
        }
    }

    /// Removes a passkey and broadcasts every Session revocation it caused.
    pub async fn remove_passkey(
        &self,
        account: Id,
        credential_id: &[u8],
    ) -> Result<(), HostingError> {
        let space_ids = self.account_space_ids(account).await?;
        let Some(revoked) = self.store.remove_passkey(account, credential_id).await? else {
            return Err(HostingError::NotFound("no such passkey"));
        };
        self.space_control()?
            .notify_revoked_sessions(&space_ids, &revoked, false)
            .await?;
        Ok(())
    }

    /// Starts passkey sign-in under the password login's shared budgets.
    pub async fn start_passkey_login(
        &self,
        headers: &axum::http::HeaderMap,
        source: IpAddr,
        identifier: &str,
    ) -> Result<Option<(String, RequestChallengeResponse)>, HostingError> {
        let (identifier, prefer_email) = self.normalize_login_identifier(identifier)?;
        let _budget = self.reserve_login_attempt(source, &identifier).await?;
        let ceremonies = self.passkeys(headers)?;
        let found = self
            .find_account_by_login_identifier(&identifier, prefer_email)
            .await?;
        let Some((account, _)) = found.filter(|(account, _)| account.status == "active") else {
            return Ok(None);
        };
        let rows = self.store.passkeys(account.id).await?;
        let mut credentials = Vec::with_capacity(rows.len());
        for row in rows {
            match serde_json::from_str(&row.passkey_json) {
                Ok(passkey) => credentials.push(passkey),
                Err(_) => {
                    return Err(HostingError::Message(
                        "a stored passkey cannot be read".to_owned(),
                    ));
                }
            }
        }
        if credentials.is_empty() {
            return Ok(None);
        }
        let principal = Principal {
            id: account.id,
            display_name: account.display_name.clone(),
        };
        let client = SessionClient::new("browser", "");
        match ceremonies
            .start_authentication(&principal, &credentials, &client)
            .await
        {
            Ok(answer) => {
                self.refund_login_attempt(&_budget).await?;
                Ok(Some(answer))
            }
            Err(PasskeyError::Busy) => Err(HostingError::RateLimited),
            Err(_) => Ok(None),
        }
    }

    /// Starts a usernameless (discoverable) passkey sign-in under a dedicated
    /// per-IP budget and isolated ceremony bucket so anonymous traffic cannot
    /// starve signed-in registrations or identifier-addressed sign-ins.
    pub async fn start_discoverable_passkey_login(
        &self,
        headers: &axum::http::HeaderMap,
        source: IpAddr,
    ) -> Result<(String, RequestChallengeResponse), HostingError> {
        let ceremonies = self.passkeys(headers)?;
        let source_key = format!("ip:{source}");
        let reserved = self
            .auth_state
            .reserve_rate(
                "hosting-passkey-discoverable",
                &source_key,
                15 * 60,
                30,
                10_000,
                auth_state::unix_micros_now(),
            )
            .await
            .map_err(|error| HostingError::Message(error.to_string()))?;
        if !reserved.allowed {
            return Err(HostingError::RateLimited);
        }
        let client = SessionClient::new("browser", "");
        ceremonies
            .start_discoverable_authentication(&client)
            .await
            .map_err(|error| match error {
                PasskeyError::Busy => HostingError::RateLimited,
                other => other.into(),
            })
    }

    /// Finishes passkey sign-in (identifier-addressed or discoverable) and
    /// creates an ordinary Host Session.
    pub async fn finish_passkey_login(
        &self,
        headers: &axum::http::HeaderMap,
        source: IpAddr,
        challenge: &str,
        credential: &PublicKeyCredential,
    ) -> Result<Option<(HostAccount, String)>, HostingError> {
        let ceremonies = self.passkeys(headers)?;
        let client = SessionClient::new("browser", "");
        if let Some(discoverable_state) = ceremonies
            .take_discoverable_authentication(challenge, &client)
            .await
        {
            // The discoverable ceremony is already atomically consumed above so
            // no failed assertion can replay it. Rate-limit uniformly per IP
            // before touching the store, and match a stored passkey before
            // charging the Account's login budget so forged (uuid, bogus_cred)
            // assertions cannot lock out arbitrary Accounts or probe UUIDs.
            let source_key = format!("ip:{source}");
            let reserved = self
                .auth_state
                .reserve_rate(
                    "hosting-passkey-discoverable-finish",
                    &source_key,
                    15 * 60,
                    30,
                    10_000,
                    auth_state::unix_micros_now(),
                )
                .await
                .map_err(|error| HostingError::Message(error.to_string()))?;
            if !reserved.allowed {
                return Err(HostingError::RateLimited);
            }
            let Ok((account_id, cred_id)) =
                ceremonies.identify_discoverable_authentication(credential)
            else {
                return Ok(None);
            };
            let Some(account) = self.store.account(account_id).await? else {
                return Ok(None);
            };
            if account.status != "active" {
                return Ok(None);
            }
            let Some(row) = self
                .store
                .passkey_for_credential(account.id, cred_id)
                .await?
            else {
                return Ok(None);
            };
            let stored_passkey = serde_json::from_str(&row.passkey_json)
                .map_err(|_| HostingError::Message("a stored passkey cannot be read".to_owned()))?;
            let identifier = self.account_identifier(&account);
            let budget = self.reserve_login_attempt(source, &identifier).await?;
            let Ok(result) = ceremonies.verify_discoverable_authentication(
                *discoverable_state,
                credential,
                stored_passkey,
            ) else {
                return Ok(None);
            };
            return self
                .commit_passkey_login_session(account, &client, result, &budget)
                .await;
        }
        let Some(principal) = ceremonies.peek(challenge).await else {
            return Ok(None);
        };
        let Some(account) = self.store.account(principal.id).await? else {
            return Ok(None);
        };
        if account.status != "active" {
            return Ok(None);
        }
        let identifier = self.account_identifier(&account);
        let budget = self.reserve_login_attempt(source, &identifier).await?;
        let result = ceremonies
            .finish_authentication(challenge, account.id, &client, credential)
            .await;
        let result = match result {
            Ok(result) => result,
            Err(_) => return Ok(None),
        };
        self.commit_passkey_login_session(account, &client, result, &budget)
            .await
    }

    async fn commit_passkey_login_session(
        &self,
        account: HostAccount,
        client: &SessionClient,
        result: webauthn_rs::prelude::AuthenticationResult,
        budget: &LoginBudget,
    ) -> Result<Option<(HostAccount, String)>, HostingError> {
        let credential_id = result.cred_id().to_vec();
        let token = super::store::random_token();
        let token_hash = super::store::hash_token(&token);
        let session = self
            .store
            .finish_passkey_sign_in(
                account.id,
                &credential_id,
                &client.kind,
                &client.name,
                &token_hash,
                Box::new(|stored| crate::passkey::settle_passkey(stored, &result)),
            )
            .await;
        match session {
            Ok(_) => {
                self.settle_login_success(budget).await?;
                Ok(Some((account, token)))
            }
            Err(
                HostError::PasskeyMissing | HostError::PasskeyReplayed | HostError::AccountDisabled,
            ) => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    /// Starts Authenticator enrollment, replaying the same waiting seed on retry.
    pub async fn start_authenticator(
        &self,
        account: &HostAccount,
    ) -> Result<AuthenticatorStart, HostingError> {
        self.require_authenticator_schema()?;
        let stored = self.store.authenticator(account.id).await?;
        let seed = match stored {
            Some(stored) if stored.confirmed => {
                return Err(HostingError::Message(
                    "an Authenticator is already enabled".to_owned(),
                ));
            }
            Some(stored) => self.open_authenticator(account.id, &stored.sealed_seed)?,
            None => {
                let seed = authenticator::seed().to_vec();
                let sealed = self.seal_authenticator(account.id, &seed)?;
                if self
                    .store
                    .put_authenticator(account.id, &sealed, Timestamp::now().as_microseconds())
                    .await?
                {
                    seed
                } else {
                    let stored = self
                        .store
                        .authenticator(account.id)
                        .await?
                        .ok_or(HostingError::Host(HostError::SignInChanged))?;
                    if stored.confirmed {
                        return Err(HostingError::Message(
                            "an Authenticator is already enabled".to_owned(),
                        ));
                    }
                    self.open_authenticator(account.id, &stored.sealed_seed)?
                }
            }
        };
        let secret = authenticator::base32(&seed);
        Ok(AuthenticatorStart {
            uri: authenticator::otpauth_uri(&account.display_name, &secret),
            secret,
        })
    }

    /// Confirms the waiting seed with a fresh RFC 6238 step.
    pub async fn confirm_authenticator(&self, account: Id, code: &str) -> Result<(), HostingError> {
        self.require_authenticator_schema()?;
        if !self.authenticators.reserve_confirmation(account).await {
            return Err(HostingError::RateLimited);
        }
        let stored = self
            .store
            .authenticator(account)
            .await?
            .ok_or_else(invalid_code)?;
        if stored.confirmed {
            return Err(invalid_code());
        }
        let seed = self.open_authenticator(account, &stored.sealed_seed)?;
        let Some(step) = authenticator::matches(&seed, code, authenticator::unix_now()) else {
            authenticator::log_refusal("confirm", account);
            return Err(invalid_code());
        };
        if !self
            .store
            .confirm_authenticator(
                account,
                &stored.sealed_seed,
                step,
                Timestamp::now().as_microseconds(),
            )
            .await?
        {
            return Err(invalid_code());
        }
        self.authenticators.clear_confirmation(account).await;
        // A confirmed Authenticator is a credential change: automatic Desktop
        // restore must not outlive it.
        self.withdraw_desktop_session_tickets().await?;
        Ok(())
    }

    /// Refuses enrollment while an older physical Host baseline is still serving.
    fn require_authenticator_schema(&self) -> Result<(), HostingError> {
        if self.host_schema_version == super::HOST_SCHEMA_VERSION {
            Ok(())
        } else {
            Err(HostingError::SchemaUpgradeRequired)
        }
    }

    /// Removes the caller's Authenticator with a current code.
    pub async fn remove_authenticator(&self, account: Id, code: &str) -> Result<(), HostingError> {
        if !self.authenticators.reserve_confirmation(account).await {
            return Err(HostingError::RateLimited);
        }
        let stored = self
            .store
            .authenticator(account)
            .await?
            .ok_or_else(invalid_code)?;
        let seed = self.open_authenticator(account, &stored.sealed_seed)?;
        let Some(step) = authenticator::matches(&seed, code, authenticator::unix_now()) else {
            authenticator::log_refusal("remove", account);
            return Err(invalid_code());
        };
        if !self
            .store
            .remove_authenticator(account, Some(&stored.sealed_seed), Some(step))
            .await?
        {
            return Err(invalid_code());
        }
        self.authenticators.clear_confirmation(account).await;
        Ok(())
    }

    /// Completes a password-plus-Authenticator sign-in exactly once.
    pub async fn finish_authenticator_login(
        &self,
        source: IpAddr,
        challenge: &str,
        code: &str,
    ) -> Result<Option<(HostAccount, String)>, HostingError> {
        let Some(waiting) = self.authenticators.peek(challenge).await else {
            return Ok(None);
        };
        let account = waiting.account;
        let current =
            self.store.account(account.id).await?.ok_or_else(|| {
                HostingError::Message("the sign-in changed; start again".to_owned())
            })?;
        // A Hosted email challenge is bound to the address it was issued for;
        // a challenge without one predates that rule and must not settle.
        if self.policy.security.require_email
            && current.email.is_some()
            && waiting.identifier.is_none()
        {
            self.authenticators.remove(challenge).await;
            return Ok(None);
        }
        let identifier = self.account_identifier(&current);
        let budget = self.reserve_login_attempt(source, &identifier).await?;
        let seed = self.open_authenticator(account.id, &waiting.sealed)?;
        let step = authenticator::matches(&seed, code, authenticator::unix_now());
        if self
            .authenticators
            .complete(challenge, || step.is_some())
            .await
            .is_none()
        {
            return Ok(None);
        }
        let Some(step) = step else {
            authenticator::log_refusal("login", account.id);
            return Ok(None);
        };
        let token = super::store::random_token();
        let token_hash = super::store::hash_token(&token);
        match self
            .store
            .finish_authenticator_sign_in(
                account.id,
                &waiting.password_hash,
                &waiting.sealed,
                step,
                waiting.identifier.as_deref(),
                &waiting.client.kind,
                &waiting.client.name,
                &token_hash,
            )
            .await
        {
            Ok(_) => {
                self.authenticators.remove(challenge).await;
                self.settle_login_success(&budget).await?;
                Ok(Some((current, token)))
            }
            Err(HostError::InvalidCode) => {
                self.authenticators.spend(challenge).await;
                Ok(None)
            }
            Err(HostError::SignInChanged) => {
                self.authenticators.remove(challenge).await;
                Ok(None)
            }
            Err(error) => Err(error.into()),
        }
    }

    /// Resets another Account's Authenticator under Operator authority.
    pub async fn reset_authenticator(
        &self,
        operator: &HostAccount,
        account: Id,
    ) -> Result<(), HostingError> {
        let operator = self
            .require_fresh_operator(operator, "only an Operator can reset an Authenticator")
            .await?;
        if operator.id == account {
            return Err(HostingError::Message(
                "an Operator cannot reset their own Authenticator".to_owned(),
            ));
        }
        if self.store.account(account).await?.is_none() {
            return Err(HostingError::NotFound("no such Account"));
        }
        self.store.remove_authenticator(account, None, None).await?;
        Ok(())
    }

    /// Returns whether the Account has a confirmed Authenticator.
    pub async fn has_authenticator(&self, account: Id) -> Result<bool, HostingError> {
        Ok(self.store.has_authenticator(account).await?)
    }

    /// Returns whether the Account has at least one bound passkey.
    pub async fn has_passkey(&self, account: Id) -> Result<bool, HostingError> {
        Ok(self.store.has_passkey(account).await?)
    }

    /// Confirms one current RFC 6238 step for an Account change.
    ///
    /// A missing, wrong, or already-used code answers `invalid_authenticator_code`
    /// without touching the Account or revealing whether another Account owns the
    /// requested address. The step is spent under the same monotonic rule as
    /// sign-in, so the same code never authorizes a second change.
    pub async fn confirm_authenticator_step(
        &self,
        account: Id,
        code: &str,
    ) -> Result<(), HostingError> {
        if !self.authenticators.reserve_confirmation(account).await {
            return Err(HostingError::RateLimited);
        }
        let stored = self
            .store
            .authenticator(account)
            .await?
            .filter(|stored| stored.confirmed)
            .ok_or(HostingError::InvalidAuthenticatorCode)?;
        let seed = self.open_authenticator(account, &stored.sealed_seed)?;
        let Some(step) = authenticator::matches(&seed, code, authenticator::unix_now()) else {
            authenticator::log_refusal("email_change", account);
            return Err(HostingError::InvalidAuthenticatorCode);
        };
        if !self
            .store
            .consume_authenticator_step(account, &stored.sealed_seed, step)
            .await?
        {
            return Err(HostingError::InvalidAuthenticatorCode);
        }
        self.authenticators.clear_confirmation(account).await;
        Ok(())
    }

    /// Starts a CLI device login with per-source admission.
    pub async fn start_device_login(
        &self,
        source: IpAddr,
        client: &str,
        token_hash: &[u8; 32],
        poll_hash: &[u8; 32],
    ) -> Result<DeviceLoginStart, HostingError> {
        let source_key = source.to_string();
        let allowed = self
            .auth_state
            .reserve_rate(
                "hosting-device-start",
                &source_key,
                60,
                neha::identity::MAX_PAIR_ATTEMPTS as u32,
                10_000,
                auth_state::unix_micros_now(),
            )
            .await
            .map_err(|error| HostingError::Message(error.to_string()))?;
        if !allowed.allowed {
            return Err(HostingError::RateLimited);
        }
        let pending = self
            .auth_state
            .reserve_rate(
                "hosting-device-pending",
                &source_key,
                neha::identity::PAIRING_TTL_SECS,
                u32::try_from(neha::identity::MAX_PENDING_PER_SOURCE).unwrap_or(2),
                10_000,
                auth_state::unix_micros_now(),
            )
            .await
            .map_err(|error| HostingError::Message(error.to_string()))?;
        if !pending.allowed {
            return Err(HostingError::RateLimited);
        }
        let started = self
            .store
            .begin_device_login(
                Timestamp::now().as_microseconds(),
                client,
                token_hash,
                poll_hash,
            )
            .await;
        let started = match started {
            Ok(started) => started,
            Err(error) => {
                let _ = self
                    .auth_state
                    .refund_rate("hosting-device-pending", &source_key, pending.window_start)
                    .await;
                return Err(error.into());
            }
        };
        let binding = serde_json::to_vec(&(source_key, pending.window_start))
            .map_err(|_| HostingError::Message("the device login cannot be held".to_owned()))?;
        self.auth_state
            .put(
                "hosting-device-source",
                &device_code_key(&started.code),
                binding,
                Timestamp::now().as_microseconds()
                    + neha::identity::PAIRING_TTL_SECS.saturating_mul(1_000_000),
            )
            .await
            .map_err(|error| HostingError::Message(error.to_string()))?;
        Ok(started)
    }

    /// Polls a CLI device login without returning its token.
    pub async fn poll_device_login(
        &self,
        source: IpAddr,
        device: &str,
        secret: &str,
    ) -> Result<Option<DeviceLoginState>, HostingError> {
        let allowed = self
            .auth_state
            .reserve_rate(
                "hosting-device-poll",
                &source.to_string(),
                60,
                120,
                10_000,
                auth_state::unix_micros_now(),
            )
            .await
            .map_err(|error| HostingError::Message(error.to_string()))?;
        if !allowed.allowed {
            return Err(HostingError::RateLimited);
        }
        Ok(self
            .store
            .poll_device_login(device, secret, Timestamp::now().as_microseconds())
            .await?)
    }

    /// Reserves one Account-scoped device-code attempt.
    async fn reserve_device_attempt(&self, account: Id) -> Result<RateLimitPermit, HostingError> {
        let allowed = self
            .auth_state
            .reserve_rate(
                "hosting-device-code",
                &format!("account:{account}"),
                60,
                neha::identity::MAX_PAIR_ATTEMPTS as u32,
                10_000,
                auth_state::unix_micros_now(),
            )
            .await
            .map_err(|error| HostingError::Message(error.to_string()))?;
        if allowed.allowed {
            Ok(allowed)
        } else {
            Err(HostingError::RateLimited)
        }
    }

    /// Refunds a successful device-code attempt without erasing failed guesses.
    async fn refund_device_attempt(
        &self,
        account: Id,
        permit: &RateLimitPermit,
    ) -> Result<(), HostingError> {
        self.auth_state
            .refund_rate(
                "hosting-device-code",
                &format!("account:{account}"),
                permit.window_start,
            )
            .await
            .map_err(|error| HostingError::Message(error.to_string()))
    }

    /// Previews the terminal named by a pending code.
    pub async fn preview_device_login(
        &self,
        account: Id,
        code: &str,
    ) -> Result<DeviceLoginPreview, HostingError> {
        let permit = self.reserve_device_attempt(account).await?;
        let preview = self
            .store
            .preview_device_login(code, Timestamp::now().as_microseconds())
            .await;
        let preview = match preview {
            Ok(preview) => preview,
            Err(error) => {
                self.refund_device_attempt(account, &permit).await?;
                return Err(error.into());
            }
        };
        match preview {
            Some(preview) => {
                self.refund_device_attempt(account, &permit).await?;
                Ok(preview)
            }
            // The code may name a browser connection instead of a command
            // line login; the two share one approval surface.
            None => match self.preview_browser_connect(account, code).await {
                Some(preview) => {
                    self.refund_device_attempt(account, &permit).await?;
                    Ok(preview)
                }
                None => Err(HostingError::NotFound("no such device login")),
            },
        }
    }

    /// Approves a code and creates its ordinary CLI Host Session.
    pub async fn approve_device_login(
        self: &Arc<Self>,
        account: &HostAccount,
        session: &HostSession,
        code: &str,
    ) -> Result<DeviceApproval, HostingError> {
        if let Some(approval) = self
            .store
            .device_approval(code, account.id, Timestamp::now().as_microseconds())
            .await?
        {
            self.release_device_source(code).await;
            return Ok(approval);
        }
        let permit = self.reserve_device_attempt(account.id).await?;
        let approval = self
            .store
            .approve_device_login(code, account.id, Timestamp::now().as_microseconds())
            .await;
        let approval = match approval {
            Ok(approval) => approval,
            Err(error) => {
                self.refund_device_attempt(account.id, &permit).await?;
                return Err(error.into());
            }
        };
        self.release_device_source(code).await;
        match approval {
            Some(approval) => {
                self.refund_device_attempt(account.id, &permit).await?;
                Ok(approval)
            }
            // The code named a browser connection: approve that request and
            // let its own poll deliver the Session.
            None => match self.approve_browser_connect(account, session, code).await {
                Ok(Some(approval)) => {
                    self.refund_device_attempt(account.id, &permit).await?;
                    Ok(approval)
                }
                Ok(None) => Err(HostingError::NotFound("no such device login")),
                Err(error) => {
                    self.refund_device_attempt(account.id, &permit).await?;
                    Err(error)
                }
            },
        }
    }

    /// Declines a pending device code.
    pub async fn deny_device_login(&self, account: Id, code: &str) -> Result<(), HostingError> {
        let permit = self.reserve_device_attempt(account).await?;
        let denied = self
            .store
            .deny_device_login(code, Timestamp::now().as_microseconds())
            .await;
        let denied = match denied {
            Ok(denied) => denied,
            Err(error) => {
                self.refund_device_attempt(account, &permit).await?;
                return Err(error.into());
            }
        };
        self.release_device_source(code).await;
        if denied {
            self.refund_device_attempt(account, &permit).await?;
            return Ok(());
        }
        // The code may name a browser connection; decline that request.
        match self.deny_browser_connect(code).await {
            Ok(true) => {
                self.refund_device_attempt(account, &permit).await?;
                Ok(())
            }
            Ok(false) => Err(HostingError::NotFound("no such device login")),
            Err(error) => {
                self.refund_device_attempt(account, &permit).await?;
                Err(error)
            }
        }
    }

    /// Releases the per-source pending slot when a code reaches a decision.
    async fn release_device_source(&self, code: &str) {
        let Ok(Some(binding)) = self
            .auth_state
            .consume("hosting-device-source", &device_code_key(code))
            .await
        else {
            return;
        };
        let Ok((source, window_start)) = serde_json::from_slice::<(String, i64)>(&binding) else {
            return;
        };
        let _ = self
            .auth_state
            .refund_rate("hosting-device-pending", &source, window_start)
            .await;
    }

    /// Returns the best rate-limit identifier for an Account across email,
    /// username, and Account id so mixed Hosted Accounts never fail sign-in.
    fn account_identifier(&self, account: &HostAccount) -> String {
        if self.policy.security.require_email {
            account
                .email
                .as_deref()
                .or(account.username.as_deref())
                .map(str::to_owned)
                .unwrap_or_else(|| account.id.to_string())
        } else {
            account
                .username
                .as_deref()
                .or(account.email.as_deref())
                .map(str::to_owned)
                .unwrap_or_else(|| account.id.to_string())
        }
    }

    /// Seals an Authenticator seed with the Control Plane key and Account AAD.
    fn seal_authenticator(&self, account: Id, seed: &[u8]) -> Result<Vec<u8>, HostingError> {
        let aad = authenticator_aad(account);
        neha_crypto::crypto::seal(&self.key, seed, &aad).map_err(|_| {
            HostingError::Message("the Authenticator seed cannot be sealed".to_owned())
        })
    }

    /// Opens an Authenticator seed only under its Account's associated data.
    fn open_authenticator(&self, account: Id, sealed: &[u8]) -> Result<Vec<u8>, HostingError> {
        let aad = authenticator_aad(account);
        neha_crypto::crypto::open(&self.key, sealed, &aad)
            .map_err(|_| HostingError::Message("the Authenticator seed cannot be read".to_owned()))
    }
}

/// The associated data that binds a sealed seed to one Account.
pub fn authenticator_aad(account: Id) -> Vec<u8> {
    let mut aad = b"neha/host-totp/v1\0".to_vec();
    aad.extend_from_slice(account.to_string().as_bytes());
    aad
}

/// The digest key that binds transient device-code admission state.
fn device_code_key(code: &str) -> String {
    URL_SAFE_NO_PAD.encode(super::store::device_code_hash(code))
}

/// The uniform wrong-code answer.
fn invalid_code() -> HostingError {
    HostingError::Host(HostError::InvalidCode)
}

impl From<PasskeyError> for HostingError {
    fn from(error: PasskeyError) -> Self {
        match error {
            PasskeyError::Unavailable => Self::NotFound("this deployment offers no passkey"),
            PasskeyError::Busy => Self::RateLimited,
            PasskeyError::Expired
            | PasskeyError::Mismatch
            | PasskeyError::Malformed
            | PasskeyError::Refused
            | PasskeyError::Record(_) => Self::Unauthorized("the passkey was refused"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::authenticator_aad;

    #[test]
    fn authenticator_aad_is_versioned_and_account_bound() {
        let account = neha::id::Id::new();
        let mut expected = b"neha/host-totp/v1\0".to_vec();
        expected.extend_from_slice(account.to_string().as_bytes());
        assert_eq!(authenticator_aad(account), expected);
    }
}
