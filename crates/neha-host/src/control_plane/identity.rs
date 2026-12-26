//! Control Plane identity: Operator setup, sign-in, Sessions, email codes,
//! Passwords, Authenticators, Passkeys, Account administration, and the
//! deployment-wide invitations those ceremonies redeem.

use std::net::IpAddr;
use std::sync::Arc;

use axum::http::HeaderMap;
use neha::id::Id;

use super::mail::{self, MailLocale, MailPurpose};
use super::*;

impl ControlPlane {
    /// Creates the first Operator account and signs it in.
    pub async fn setup_operator(
        self: &Arc<Self>,
        token: &str,
        email: Option<&str>,
        username: Option<&str>,
        display_name: &str,
        password: &str,
    ) -> Result<(HostAccount, String), HostingError> {
        if password.len() < crate::password::MIN_PASSWORD_BYTES {
            return Err(HostingError::PasswordTooShort);
        }
        let token_hash = store::hash_token(token);
        self.store.setup_ready(&token_hash).await?;
        let password = password.to_owned();
        let permit = Arc::clone(&self.password_work)
            .acquire_owned()
            .await
            .map_err(|_| HostingError::Message("the deployment is shutting down".to_owned()))?;
        let password_hash_params = self.password_hash_params;
        let hash = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            password_hash_params.hash_password(&password)
        })
        .await
        .map_err(|_| HostingError::Message("password work was interrupted".to_owned()))??;
        let quota = if self.single_origin() { 1 } else { 3 };
        let account = if self.policy.security.require_email {
            let email = email.ok_or_else(|| HostError::InvalidEmail)?;
            HostStore::validate_signup(email, display_name)?;
            self.store
                .claim_operator(&token_hash, email, display_name, &hash, quota)
                .await?
        } else {
            let username = username.ok_or_else(|| {
                HostError::InvalidUsername("a username is 1 to 64 printable characters")
            })?;
            let display_name = if display_name.trim().is_empty() {
                username
            } else {
                display_name
            };
            HostStore::validate_local_signup(username, display_name)?;
            self.store
                .claim_local_operator(&token_hash, username, display_name, &hash, quota)
                .await?
        };
        let _ = std::fs::remove_file(self.config.root.join("host").join(OPERATOR_TOKEN_FILE));
        let _ = std::fs::remove_file(
            self.config
                .root
                .join("host")
                .join(crate::types::SETUP_TOKEN_FILE),
        );
        if self.single_origin() {
            self.space_control()?.ensure_default_space(&account).await?;
        }
        let token = self.issue_host_session(account.id, "browser", "").await?;
        Ok((account, token))
    }

    /// Creates one Account invitation and its root-domain join URL.
    pub async fn create_invitation(
        &self,
        operator: &HostAccount,
        quota: u32,
    ) -> Result<(String, HostInvitation), HostingError> {
        let operator = self
            .require_fresh_operator(operator, "only an Operator can manage invitations")
            .await?;
        let (token, invitation) = self
            .store
            .create_account_invitation(operator.id, quota, INVITATION_TTL)
            .await?;
        Ok((
            format!("{}/invite#{}", self.sharing_origin(), token),
            invitation,
        ))
    }

    /// Sends a one-time code that binds an invitation to an email address.
    pub async fn send_invitation_code(
        &self,
        source: IpAddr,
        token: &str,
        email: &str,
        locale: MailLocale,
    ) -> Result<(), HostingError> {
        if !store::canonical_invitation_token(token)
            || self.store.live_invitation_quota(token).await?.is_none()
        {
            return Err(HostingError::Host(HostError::Invitation(
                "the invitation is not valid or has expired",
            )));
        }
        let email = store::normalize_email(email)?;
        if !self.verification_required() {
            return Ok(());
        }
        self.reserve_code_request(source, &email).await?;
        let code = self
            .store
            .create_email_code("invite", &email, EMAIL_CODE_TTL)
            .await?;
        self.send_mail(&email, MailPurpose::Invite, locale, &code)
            .await
    }

    /// Sends a one-time code that binds a Space invitation to a new email.
    /// Returns whether the deployment requires the code before registration.
    pub async fn request_space_invitation_code(
        &self,
        source: IpAddr,
        token: &str,
        email: &str,
        locale: MailLocale,
    ) -> Result<bool, HostingError> {
        if !store::canonical_invitation_token(token) {
            return Err(HostingError::NotFound(
                "the invitation is not valid or has expired",
            ));
        }
        let invitation =
            self.store
                .live_space_invitation(token)
                .await?
                .ok_or(HostingError::NotFound(
                    "the invitation is not valid or has expired",
                ))?;
        let email = store::normalize_email(email)?;
        if self.verification_required() {
            self.reserve_code_request(source, &email).await?;
        }
        if self.store.account_by_email(&email).await?.is_some() {
            return Err(HostError::AccountExists.into());
        }
        if !self.verification_required() {
            return Ok(false);
        }
        let code = self
            .store
            .create_email_code(
                &store::space_invitation_code_purpose(invitation.id),
                &email,
                EMAIL_CODE_TTL,
            )
            .await?;
        self.send_mail(&email, MailPurpose::SpaceInvite, locale, &code)
            .await?;
        Ok(true)
    }

    /// Sends a one-time code that verifies an existing Account's email.
    pub async fn send_account_email_code(
        &self,
        source: IpAddr,
        account: &HostAccount,
        locale: MailLocale,
    ) -> Result<(), HostingError> {
        if !self.verification_required() {
            return Err(HostingError::Message(EMAIL_UNCONFIGURED.to_owned()));
        }
        let email = account
            .email
            .as_deref()
            .ok_or_else(|| HostingError::Message(EMAIL_UNCONFIGURED.to_owned()))?;
        self.reserve_code_request(source, email).await?;
        let code = self
            .store
            .create_email_code("account", email, EMAIL_CODE_TTL)
            .await?;
        self.send_mail(email, MailPurpose::Account, locale, &code)
            .await
    }

    /// Verifies an existing Account's email with a one-time code.
    pub async fn verify_account_email(
        &self,
        account: &HostAccount,
        code: &str,
    ) -> Result<HostAccount, HostingError> {
        let email = account
            .email
            .as_deref()
            .ok_or_else(Self::invalid_email_code)?;
        let verified = self
            .store
            .verify_account_email(account.id, email, code)
            .await?
            .ok_or_else(Self::invalid_email_code)?;
        self.grant_initial_credit_if_eligible(&verified).await;
        Ok(verified)
    }

    /// Returns whether this Account is eligible for automatic one-time initial
    /// Deployment credit.
    pub async fn initial_credit_eligible(&self, account: &HostAccount) -> bool {
        if !self.config.multi_space {
            return false;
        }
        if self.verification_required()
            && self.policy.security.require_email
            && account.email.is_some()
            && !account.email_verified
        {
            return false;
        }
        if self.auth.initial_credit_invited_only && !account.is_operator {
            return matches!(
                self.store.has_redeemed_account_invitation(account.id).await,
                Ok(true)
            );
        }
        true
    }

    /// Grants the one-time initial Deployment credit directly to an eligible
    /// multi-Space Account if not yet granted (no Space required).
    pub async fn grant_initial_credit_if_eligible(&self, account: &HostAccount) {
        if !self.initial_credit_eligible(account).await {
            return;
        }
        let _ = self.store.grant_initial_credit_once(account.id).await;
    }

    /// Returns the resolved admission settings for this Deployment.
    pub async fn admission_settings(&self) -> Result<AdmissionSettings, HostingError> {
        let stored = self.store.deployment_config().await?;
        let registration_mode = stored
            .registration_mode
            .unwrap_or(self.env_registration_mode);
        let default_space_quota = if self.single_origin() {
            0
        } else {
            stored
                .default_space_quota
                .unwrap_or(self.env_default_space_quota)
        };
        Ok(AdmissionSettings {
            registration_mode,
            default_space_quota,
        })
    }

    /// Updates Deployment admission settings under Operator authority.
    pub async fn update_admission_settings(
        &self,
        operator: &HostAccount,
        registration_mode: Option<crate::RegistrationMode>,
        default_space_quota: Option<u32>,
    ) -> Result<AdmissionSettings, HostingError> {
        self.require_fresh_operator(operator, "only an Operator can change admission settings")
            .await?;
        if let Some(quota) = default_space_quota
            && quota > 100
        {
            return Err(HostingError::Message(
                "default_space_quota must be at most 100".to_owned(),
            ));
        }
        let mut config = self.store.deployment_config().await?;
        if let Some(mode) = registration_mode {
            config.registration_mode = Some(mode);
        }
        if let Some(quota) = default_space_quota
            && !self.single_origin()
        {
            config.default_space_quota = Some(quota);
        }
        config.updated_at = Timestamp::now().as_microseconds();
        self.store.set_deployment_config(&config).await?;
        self.admission_settings().await
    }

    /// Returns whether an Account currently has a non-empty password hash.
    pub async fn has_password(&self, account: Id) -> Result<bool, HostingError> {
        Ok(self
            .store
            .account_password_hash(account)
            .await?
            .is_some_and(|hash| !hash.is_empty()))
    }

    /// Sends a one-time sign-in / open-registration Email code.
    ///
    /// Always succeeds cleanly after rate-limit checks and delivers asynchronously
    /// so neither status nor response timing reveals whether an email exists in
    /// `invite_only` mode.
    pub async fn request_email_otp(
        self: &Arc<Self>,
        source: IpAddr,
        email: &str,
        locale: MailLocale,
    ) -> Result<(), HostingError> {
        if !self.policy.security.require_email {
            return Err(HostingError::Message(
                EMAIL_INVITATIONS_UNAVAILABLE.to_owned(),
            ));
        }
        if self.config.mailer.is_none() {
            return Err(HostingError::Message(EMAIL_UNCONFIGURED.to_owned()));
        }
        let email = store::normalize_email(email)?;
        self.reserve_code_request(source, &email).await?;
        let existing = self.store.account_by_email(&email).await?;
        let should_send = match &existing {
            Some((account, _)) => account.status == "active",
            None => {
                self.admission_settings().await?.registration_mode == crate::RegistrationMode::Open
            }
        };
        if !should_send {
            return Ok(());
        }
        // A sign-in proof for an existing Account names that Account, so a
        // later address change cannot hand it to the next owner.
        let purpose = existing
            .as_ref()
            .map(|(account, _)| store::email_otp_code_purpose(account.id))
            .unwrap_or_else(|| EMAIL_OTP_PURPOSE.to_owned());
        let code = self
            .store
            .create_email_code(&purpose, &email, EMAIL_CODE_TTL)
            .await?;
        let hosting = Arc::clone(self);
        tokio::spawn(async move {
            // `send_mail` records the one structured failure event; the caller
            // still answers cleanly so neither status nor timing reveals
            // whether the address exists.
            let _ = hosting
                .send_mail(&email, MailPurpose::EmailOtp, locale, &code)
                .await;
        });
        Ok(())
    }

    /// Completes one-time Email code sign-in, or creates a passwordless verified
    /// Account when `registration_mode` is `open`.
    pub async fn verify_email_otp(
        self: &Arc<Self>,
        source: IpAddr,
        email: &str,
        code: &str,
        display_name: Option<&str>,
        client: SessionClient,
    ) -> Result<EmailOtpOutcome, HostingError> {
        if !self.policy.security.require_email {
            return Err(HostingError::Message(
                EMAIL_INVITATIONS_UNAVAILABLE.to_owned(),
            ));
        }
        if self.config.mailer.is_none() {
            return Err(HostingError::Message(EMAIL_UNCONFIGURED.to_owned()));
        }
        let email = store::normalize_email(email)?;
        let client = Self::normalize_login_client(client)?;
        let budget = self.reserve_login_attempt(source, &email).await?;
        if let Some((mut account, password_hash)) = self.store.account_by_email(&email).await? {
            if account.status != "active" {
                return Err(Self::invalid_email_code());
            }
            if !self
                .store
                .consume_email_code(&store::email_otp_code_purpose(account.id), &email, code)
                .await?
            {
                return Err(Self::invalid_email_code());
            }
            if !account.email_verified {
                // The code proves the address it was sent to; a concurrent
                // change makes that proof stale.
                if !self
                    .store
                    .mark_email_verified_for(account.id, &email)
                    .await?
                {
                    return Err(Self::invalid_email_code());
                }
                account.email_verified = true;
                self.grant_initial_credit_if_eligible(&account).await;
            }
            let token = match self
                .issue_host_session_checked(
                    account.id,
                    &password_hash,
                    Some(&email),
                    &client.kind,
                    &client.name,
                )
                .await
            {
                Ok(token) => {
                    self.settle_login_success(&budget).await?;
                    token
                }
                Err(HostingError::Host(HostError::AuthenticatorRequired)) => {
                    self.refund_login_attempt(&budget).await?;
                    let stored = self
                        .store
                        .authenticator(account.id)
                        .await?
                        .filter(|stored| stored.confirmed)
                        .ok_or(HostingError::Host(HostError::SignInChanged))?;
                    let challenge = self
                        .authenticators
                        .issue(
                            crate::passkey::Principal {
                                id: account.id,
                                display_name: account.display_name,
                            },
                            client,
                            password_hash,
                            stored.sealed_seed,
                            Some(email.clone()),
                        )
                        .await;
                    return Ok(EmailOtpOutcome::Authenticator { challenge });
                }
                Err(HostingError::Host(HostError::AccountDisabled)) => {
                    self.refund_login_attempt(&budget).await?;
                    return Err(Self::invalid_email_code());
                }
                Err(error) => return Err(error),
            };
            return Ok(EmailOtpOutcome::Session {
                account,
                token,
                created: false,
                space_url: None,
            });
        }

        let admission = self.admission_settings().await?;
        if admission.registration_mode != crate::RegistrationMode::Open {
            return Err(Self::invalid_email_code());
        }
        if !self
            .store
            .check_email_code(EMAIL_OTP_PURPOSE, &email, code)
            .await?
        {
            return Err(Self::invalid_email_code());
        }
        self.reserve_open_register(source).await?;
        let display_name = derive_display_name(display_name, &email);
        let session_token = store::random_token();
        let session_hash = store::hash_token(&session_token);
        let (account, session) = self
            .store
            .create_open_account(
                Some(&email),
                None,
                &display_name,
                "",
                admission.default_space_quota,
                true,
                &session_hash,
                &client.kind,
                &client.name,
                Some((EMAIL_OTP_PURPOSE, code)),
            )
            .await
            .map_err(|error| match error {
                HostError::Invalid(message)
                    if message.starts_with("the email code is not valid") =>
                {
                    Self::invalid_email_code()
                }
                other => other.into(),
            })?;
        self.settle_login_success(&budget).await?;
        self.grant_initial_credit_if_eligible(&account).await;
        let space_url = self
            .space_control()?
            .complete_open_onboarding(&account, &session)
            .await;
        Ok(EmailOtpOutcome::Session {
            account,
            token: session_token,
            created: true,
            space_url,
        })
    }

    /// Registers a new Account directly when `registration_mode` is `open`.
    #[allow(clippy::too_many_arguments)]
    pub async fn register_open(
        self: &Arc<Self>,
        source: IpAddr,
        email: Option<&str>,
        username: Option<&str>,
        display_name: Option<&str>,
        password: &str,
        code: Option<&str>,
        client: SessionClient,
    ) -> Result<OpenRegistration, HostingError> {
        let admission = self.admission_settings().await?;
        if admission.registration_mode != crate::RegistrationMode::Open {
            return Err(HostingError::RegistrationClosed);
        }
        if password.len() < crate::password::MIN_PASSWORD_BYTES {
            return Err(HostingError::PasswordTooShort);
        }
        let client = Self::normalize_login_client(client)?;
        let (email, username, resolved_name) = if self.policy.security.require_email {
            let email = store::normalize_email(
                email.ok_or_else(|| HostingError::Message("an email is required".to_owned()))?,
            )?;
            let name = derive_display_name(display_name, &email);
            HostStore::validate_signup(&email, &name)?;
            (Some(email), None, name)
        } else {
            let username = store::normalize_username(username.ok_or_else(|| {
                HostingError::Host(HostError::InvalidUsername(
                    "a username is 1 to 64 printable characters",
                ))
            })?)?;
            let name = match display_name.map(str::trim) {
                Some(name) if !name.is_empty() => name.to_owned(),
                _ => username.clone(),
            };
            HostStore::validate_local_signup(&username, &name)?;
            (None, Some(username), name)
        };
        self.reserve_open_register(source).await?;
        let require_code = self.policy.security.require_email && self.verification_required();
        if let Some(email) = &email
            && require_code
            && !self
                .store
                .check_email_code(EMAIL_OTP_PURPOSE, email, code.unwrap_or_default())
                .await?
        {
            // When an existing active Account requests a verification code from
            // the open-registration form, `request_email_otp` issues a code
            // scoped to that Account's ID to preserve anti-enumeration. If the
            // caller proves inbox ownership with that Account's valid code,
            // tell them the email is already registered instead of looping on
            // `invalid_email_code`.
            if let Some((existing, _)) = self.store.account_by_email(email).await?
                && existing.status == "active"
                && self
                    .store
                    .check_email_code(
                        &store::email_otp_code_purpose(existing.id),
                        email,
                        code.unwrap_or_default(),
                    )
                    .await?
            {
                return Err(HostingError::Host(HostError::EmailTaken));
            }
            return Err(Self::invalid_email_code());
        }
        let permit = Arc::clone(&self.password_work)
            .acquire_owned()
            .await
            .map_err(|_| HostingError::Message("the deployment is shutting down".to_owned()))?;
        let password_owned = password.to_owned();
        let password_hash_params = self.password_hash_params;
        let hash = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            password_hash_params.hash_password(&password_owned)
        })
        .await
        .map_err(|_| HostingError::Message("password work was interrupted".to_owned()))??;
        let session_token = store::random_token();
        let session_hash = store::hash_token(&session_token);
        let email_otp = if require_code {
            Some((EMAIL_OTP_PURPOSE, code.unwrap_or_default()))
        } else {
            None
        };
        let (account, session) = self
            .store
            .create_open_account(
                email.as_deref(),
                username.as_deref(),
                &resolved_name,
                &hash,
                admission.default_space_quota,
                require_code,
                &session_hash,
                &client.kind,
                &client.name,
                email_otp,
            )
            .await
            .map_err(|error| match error {
                HostError::Invalid(message)
                    if message.starts_with("the email code is not valid") =>
                {
                    Self::invalid_email_code()
                }
                other => other.into(),
            })?;
        self.grant_initial_credit_if_eligible(&account).await;
        let space_url = self
            .space_control()?
            .complete_open_onboarding(&account, &session)
            .await;
        Ok(OpenRegistration {
            account,
            token: session_token,
            space_url,
        })
    }

    /// Renders one 6-digit code and delivers it through the configured gateway.
    ///
    /// A failed delivery is recorded once by the shared logger and reported to
    /// the caller as the unchanged public refusal.
    async fn send_mail(
        &self,
        to: &str,
        purpose: MailPurpose,
        locale: MailLocale,
        code: &str,
    ) -> Result<(), HostingError> {
        let mailer = self
            .config
            .mailer
            .as_ref()
            .ok_or_else(|| HostingError::Message(EMAIL_UNCONFIGURED.to_owned()))?;
        let message = mail::code_message(purpose, locale, &self.config.domain, code);
        if let Err(failure) = mail::deliver(&self.mail_http, mailer, to, &message).await {
            mail::log_failure(purpose, to, Some(code), mailer.secret(), &failure);
            return Err(HostingError::Message(
                "the email could not be sent".to_owned(),
            ));
        }
        Ok(())
    }

    /// Sends the Operator connectivity test. The caller gates Operator
    /// authority; validation and rate limiting follow an ordinary code request,
    /// and only a gateway failure reports upstream detail.
    pub async fn send_test_mail(
        &self,
        _operator: &HostAccount,
        source: IpAddr,
        to: &str,
        locale: MailLocale,
    ) -> Result<(), mail::MailTestError> {
        let Some(mailer) = self.config.mailer.as_ref() else {
            return Err(mail::MailTestError::Unconfigured);
        };
        let email = store::normalize_email(to).map_err(HostingError::from)?;
        self.reserve_code_request(source, &email).await?;
        let message = mail::test_message(locale, &self.config.domain);
        match mail::deliver(&self.mail_http, mailer, &email, &message).await {
            Ok(()) => Ok(()),
            Err(failure) => {
                mail::log_failure(MailPurpose::Test, &email, None, mailer.secret(), &failure);
                Err(mail::MailTestError::Gateway {
                    status: failure.status(),
                    detail: mail::redact_secrets(failure.detail(), &email, None, mailer.secret()),
                })
            }
        }
    }

    /// Returns every Account invitation for an Operator.
    pub async fn list_invitations(
        &self,
        operator: &HostAccount,
    ) -> Result<Vec<HostInvitation>, HostingError> {
        self.require_fresh_operator(operator, "only an Operator can manage invitations")
            .await?;
        Ok(self.store.list_account_invitations().await?)
    }

    /// Revokes one unused Account invitation for an Operator.
    pub async fn revoke_invitation(
        &self,
        operator: &HostAccount,
        id: Id,
    ) -> Result<bool, HostingError> {
        self.require_fresh_operator(operator, "only an Operator can manage invitations")
            .await?;
        Ok(self.store.revoke_account_invitation(id).await?)
    }

    /// Returns every Account for an Operator, oldest first.
    pub async fn admin_accounts(
        &self,
        operator: &HostAccount,
    ) -> Result<Vec<HostAccount>, HostingError> {
        self.require_fresh_operator(operator, "only an Operator can administer Accounts")
            .await?;
        Ok(self.store.all_accounts().await?)
    }

    /// Disables or restores one non-Operator Account and/or replaces its Space
    /// quota. At least one field must be present; an unknown id changes
    /// nothing.
    pub async fn update_account(
        &self,
        operator: &HostAccount,
        target_id: Id,
        disabled: Option<bool>,
        space_quota: Option<u32>,
    ) -> Result<HostAccount, HostingError> {
        let operator = self
            .require_fresh_operator(operator, "only an Operator can administer Accounts")
            .await?;
        if disabled.is_none() && space_quota.is_none() {
            return Err(HostingError::Message(
                "provide disabled or space_quota".to_owned(),
            ));
        }
        if let Some(quota) = space_quota
            && quota > 100
        {
            return Err(HostingError::Message(
                "space_quota must be at most 100".to_owned(),
            ));
        }
        if space_quota.is_some() {
            self.reject_single_origin_mutation()?;
        }
        // Freeze and Resume for an Account must not interleave: an older
        // freeze traversal must not cancel Runs created after Resume won.
        let _serial = self.account_changes.lock().await;
        let _account = self.account_change_lock(target_id).await?;
        let mut account = self
            .store
            .account(target_id)
            .await?
            .ok_or(HostingError::NotFound("no such Account"))?;
        if let Some(disabled) = disabled {
            if account.id == operator.id {
                return Err(HostingError::Forbidden(
                    "an Operator cannot disable their own Account",
                ));
            }
            if account.is_operator {
                return Err(HostingError::Forbidden(
                    "Operator Accounts cannot be disabled",
                ));
            }
            if disabled {
                self.store.disable_account(account.id).await?;
                account.status = "disabled".to_owned();
                // A frozen Account must stop consuming Providers now, not only
                // lose its sessions. Each open Space cancels its Runs and its
                // scheduler gates future Firing on the Account status.
                if let Err(error) = self
                    .space_control()?
                    .notify_account_frozen(account.id)
                    .await
                {
                    tracing::warn!(
                        target: "neha::hosting",
                        event = "hosting.account.freeze_incomplete",
                        account = %account.id,
                        error = %error,
                        "the Account is disabled, but its Spaces could not cancel their Runs"
                    );
                    return Err(HostingError::FreezeIncomplete(
                        super::routes::FREEZE_INCOMPLETE_MESSAGE.to_owned(),
                    ));
                }
            } else if self.store.set_account_status(account.id, "active").await? {
                account.status = "active".to_owned();
            } else {
                return Err(HostingError::NotFound("no such Account"));
            }
        }
        if let Some(quota) = space_quota {
            if !self
                .store
                .update_account_space_quota(account.id, quota)
                .await?
            {
                return Err(HostingError::NotFound("no such Account"));
            }
            account.space_quota = quota;
        }
        Ok(account)
    }

    /// Returns every Space and its Owner's sign-in identifier for an Operator.
    pub async fn admin_spaces(
        &self,
        operator: &HostAccount,
    ) -> Result<Vec<(HostSpace, String)>, HostingError> {
        self.require_fresh_operator(operator, "only an Operator can administer Spaces")
            .await?;
        let mut spaces = Vec::new();
        let mut directory = self.store.all_spaces().await?;
        directory.extend(self.store.deleted_spaces().await?);
        directory.sort_by_key(|space| (space.created_at, space.id.to_string()));
        for space in directory {
            let owner = self
                .store
                .account(space.owner_account_id)
                .await?
                .ok_or_else(|| HostingError::Message("the Space Owner is gone".to_owned()))?;
            spaces.push((
                space,
                owner
                    .email
                    .or_else(|| owner.username.clone())
                    .unwrap_or_default(),
            ));
        }
        Ok(spaces)
    }

    /// Creates and signs in one Account from a public invitation.
    pub async fn redeem_invitation(
        &self,
        token: &str,
        email: Option<&str>,
        username: Option<&str>,
        display_name: &str,
        password: &str,
        code: Option<&str>,
    ) -> Result<(HostAccount, String), HostingError> {
        if self.proxy.deployment() == neha::deployment::DeploymentMode::Local {
            return Err(HostingError::Message(
                EMAIL_INVITATIONS_UNAVAILABLE.to_owned(),
            ));
        }
        if !store::canonical_invitation_token(token)
            || self.store.live_invitation_quota(token).await?.is_none()
        {
            return Err(HostingError::Host(HostError::Invitation(
                "the invitation is not valid or has expired",
            )));
        }
        if password.len() < crate::password::MIN_PASSWORD_BYTES {
            return Err(HostingError::PasswordTooShort);
        }
        let (email, username, resolved_name) = if self.policy.security.require_email {
            let email = store::normalize_email(
                email.ok_or_else(|| HostingError::Message("an email is required".to_owned()))?,
            )?;
            let name = derive_display_name(Some(display_name), &email);
            HostStore::validate_signup(&email, &name)?;
            (Some(email), None, name)
        } else {
            let username = store::normalize_username(username.ok_or_else(|| {
                HostingError::Host(HostError::InvalidUsername(
                    "a username is 1 to 64 printable characters",
                ))
            })?)?;
            let name = if display_name.trim().is_empty() {
                username.clone()
            } else {
                display_name.trim().to_owned()
            };
            HostStore::validate_local_signup(&username, &name)?;
            (None, Some(username), name)
        };
        let require_code = self.policy.security.require_email && self.verification_required();
        if let Some(email) = &email
            && require_code
            && !self
                .store
                .check_email_code("invite", email, code.unwrap_or_default())
                .await?
        {
            return Err(Self::invalid_email_code());
        }
        let permit = Arc::clone(&self.password_work)
            .acquire_owned()
            .await
            .map_err(|_| HostingError::Message("the deployment is shutting down".to_owned()))?;
        let password = password.to_owned();
        let password_hash_params = self.password_hash_params;
        let hash = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            password_hash_params.hash_password(&password)
        })
        .await
        .map_err(|_| HostingError::Message("password work was interrupted".to_owned()))??;
        let session_token = store::random_token();
        let session_hash = store::hash_token(&session_token);
        let account = self
            .store
            .redeem_account_invitation_with_identifier(
                token,
                email.as_deref(),
                username.as_deref(),
                &resolved_name,
                &hash,
                &session_hash,
                code,
                require_code,
                None,
            )
            .await?;
        self.grant_initial_credit_if_eligible(&account).await;
        Ok((account, session_token))
    }

    /// Bounds code sends per email and source.
    async fn reserve_code_request(&self, source: IpAddr, email: &str) -> Result<(), HostingError> {
        let email_key = format!("email:{email}");
        let source_key = format!("ip:{source}");
        let email = self
            .auth_state
            .reserve_rate(
                "hosting-code",
                &email_key,
                15 * 60,
                3,
                usize::MAX,
                auth_state::unix_micros_now(),
            )
            .await
            .map_err(|error| HostingError::Message(error.to_string()))?;
        if !email.allowed {
            return Err(HostingError::RateLimited);
        }
        let source = self
            .auth_state
            .reserve_rate(
                "hosting-code",
                &source_key,
                15 * 60,
                10,
                usize::MAX,
                auth_state::unix_micros_now(),
            )
            .await
            .map_err(|error| HostingError::Message(error.to_string()))?;
        if !source.allowed {
            self.auth_state
                .refund_rate("hosting-code", &email_key, email.window_start)
                .await
                .map_err(|error| HostingError::Message(error.to_string()))?;
            return Err(HostingError::RateLimited);
        }
        Ok(())
    }

    /// Bounds email-change attempts per Account and source before any proof.
    ///
    /// The Account bucket is reserved first and refunded when the source bucket
    /// refuses, mirroring the shared code-request budget.
    async fn reserve_email_change_attempt(
        &self,
        source: IpAddr,
        account: Id,
    ) -> Result<(), HostingError> {
        let account_key = format!("account:{account}");
        let source_key = format!("ip:{source}");
        let account = self
            .auth_state
            .reserve_rate(
                "email-change",
                &account_key,
                15 * 60,
                5,
                usize::MAX,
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
                "email-change",
                &source_key,
                15 * 60,
                10,
                usize::MAX,
                auth_state::unix_micros_now(),
            )
            .await
            .map_err(|error| HostingError::Message(error.to_string()))?;
        if !source.allowed {
            self.auth_state
                .refund_rate("email-change", &account_key, account.window_start)
                .await
                .map_err(|error| HostingError::Message(error.to_string()))?;
            return Err(HostingError::RateLimited);
        }
        Ok(())
    }

    /// Requests a password-reset code without revealing whether the Account
    /// exists.
    pub async fn request_password_reset(
        self: &Arc<Self>,
        source: IpAddr,
        email: &str,
        locale: MailLocale,
    ) -> Result<(), HostingError> {
        if !self.verification_required() {
            return Err(HostingError::Message(EMAIL_UNCONFIGURED.to_owned()));
        }
        let email = store::normalize_email(email)?;
        self.reserve_code_request(source, &email).await?;
        let Some((account, _)) = self.store.account_by_email(&email).await? else {
            return Ok(());
        };
        if !account.email_verified {
            return Ok(());
        }
        let code = self
            .store
            .create_email_code(
                &store::reset_code_purpose(account.id),
                &email,
                EMAIL_CODE_TTL,
            )
            .await?;
        let hosting = Arc::clone(self);
        tokio::spawn(async move {
            // `send_mail` records the one structured failure event; the caller
            // still answers cleanly so neither status nor timing reveals
            // whether the Account exists.
            let _ = hosting
                .send_mail(&email, MailPurpose::Reset, locale, &code)
                .await;
        });
        Ok(())
    }

    /// Resets a password with a one-time code and revokes every existing
    /// root and Space Session of the Account.
    pub async fn reset_password(
        &self,
        email: &str,
        code: &str,
        new_password: &str,
    ) -> Result<(), HostingError> {
        if !self.verification_required() {
            return Err(HostingError::Message(EMAIL_UNCONFIGURED.to_owned()));
        }
        let email = store::normalize_email(email)?;
        if new_password.len() < crate::password::MIN_PASSWORD_BYTES {
            return Err(HostingError::PasswordTooShort);
        }
        let account = self
            .store
            .account_by_email(&email)
            .await?
            .map(|(account, _)| account)
            .ok_or_else(Self::invalid_email_code)?;
        if !account.email_verified
            || !self
                .store
                .check_email_code(&store::reset_code_purpose(account.id), &email, code)
                .await?
        {
            return Err(Self::invalid_email_code());
        }
        let permit = Arc::clone(&self.password_work)
            .acquire_owned()
            .await
            .map_err(|_| HostingError::Message("the deployment is shutting down".to_owned()))?;
        let password = new_password.to_owned();
        let password_hash_params = self.password_hash_params;
        let hash = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            password_hash_params.hash_password(&password)
        })
        .await
        .map_err(|_| HostingError::Message("password work was interrupted".to_owned()))??;
        let space_ids = self.account_space_ids(account.id).await?;
        let revoked = self
            .store
            .reset_password(account.id, &email, code, &hash)
            .await?
            .ok_or_else(Self::invalid_email_code)?;
        // Withdraw the Desktop ticket before the Space notification, so a
        // `NotificationPending` answer cannot skip removing the old file.
        self.withdraw_desktop_session_tickets().await?;
        self.space_control()?
            .notify_revoked_sessions(&space_ids, &revoked, true)
            .await?;
        Ok(())
    }

    /// Returns one invitation's quota without consuming it.
    pub async fn invitation_quota(&self, token: &str) -> Result<Option<u32>, HostingError> {
        if !store::canonical_invitation_token(token) {
            return Ok(None);
        }
        Ok(self.store.live_invitation_quota(token).await?)
    }

    /// Applies one public invitation to an already signed-in Account.
    pub async fn accept_invitation(
        &self,
        account: &HostAccount,
        token: &str,
    ) -> Result<(HostAccount, bool), HostingError> {
        let (updated, consumed) = self
            .store
            .accept_account_invitation(token, account.id)
            .await?;
        if consumed {
            self.grant_initial_credit_if_eligible(&updated).await;
        }
        Ok((updated, consumed))
    }

    /// Reconciles SingleOrigin Operator authority from the default Space Record
    /// before verifying that `operator` is still an active Deployment Operator.
    ///
    /// Fails closed with [`HostingError::DirectoryUnavailable`] (HTTP 503) when
    /// the default Space directory cannot be synced, preventing a deposed
    /// SingleOrigin Owner from acting on stale cached `is_operator` state.
    pub async fn require_fresh_operator(
        &self,
        operator: &HostAccount,
        message: &'static str,
    ) -> Result<HostAccount, HostingError> {
        let current = if self.single_origin() {
            if let Some(space_id) = self.default_space_id().await? {
                self.space_control()?
                    .sync_space_id(space_id)
                    .await
                    .map_err(|error| {
                        tracing::warn!(
                            target: "neha::hosting",
                            event = "hosting.operator.sync_failed",
                            space = %space_id,
                            error = %error,
                            "an Operator request was refused before directory authorization"
                        );
                        HostingError::DirectoryUnavailable
                    })?;
            }
            self.store
                .account(operator.id)
                .await?
                .filter(|fresh| fresh.status == "active")
                .ok_or(HostingError::Unauthorized(
                    "sign in to the deployment first",
                ))?
        } else {
            operator.clone()
        };
        Self::require_operator(&current, message)?;
        Ok(current)
    }

    fn require_operator(operator: &HostAccount, message: &'static str) -> Result<(), HostingError> {
        if operator.is_operator {
            Ok(())
        } else {
            Err(HostingError::Forbidden(message))
        }
    }

    pub fn invalid_email_code() -> HostingError {
        HostingError::Message("the email code is not valid or has expired".to_owned())
    }

    /// Checks one policy-selected identifier and password, signing the client in.
    pub async fn login(
        &self,
        source: IpAddr,
        identifier: &str,
        password: &str,
        client: SessionClient,
    ) -> Result<Option<HostLogin>, HostingError> {
        let (identifier, matched_by_email) = self.normalize_login_identifier(identifier)?;
        let client = Self::normalize_login_client(client)?;
        let budget = self.reserve_login_attempt(source, &identifier).await?;
        let found = self
            .find_account_by_login_identifier(&identifier, matched_by_email)
            .await?;
        let password = password.to_owned();
        let permit = Arc::clone(&self.password_work)
            .acquire_owned()
            .await
            .map_err(|_| HostingError::Message("the deployment is shutting down".to_owned()))?;
        let password_hash_params = self.password_hash_params;
        let dummy_password_hash = Arc::clone(&self.dummy_password_hash);
        let verified = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            let dummy = || {
                dummy_password_hash
                    .get_or_init(|| {
                        password_hash_params
                            .hash_password("neha deployment dummy password")
                            .expect("a dummy password hash")
                    })
                    .as_str()
            };
            match found {
                Some((account, hash)) => {
                    if hash.is_empty() {
                        // Spend the same Argon2 work for passwordless Accounts as
                        // unknown identifiers or wrong passwords. The dummy hash
                        // is built here too, off the async worker.
                        let _ = crate::password::password_matches(dummy(), &password);
                        None
                    } else if crate::password::password_matches(&hash, &password)
                        && account.status == "active"
                    {
                        Some((account, hash))
                    } else {
                        None
                    }
                }
                None => {
                    // Check a dummy hash so an unknown identifier costs the same work
                    // as a wrong password.
                    let _ = crate::password::password_matches(dummy(), &password);
                    None
                }
            }
        })
        .await
        .map_err(|_| HostingError::Message("password work was interrupted".to_owned()))?;
        let Some((account, password_hash)) = verified else {
            return Ok(None);
        };
        let expected_email = matched_by_email.then(|| account.email.clone()).flatten();
        let token = match self
            .issue_host_session_checked(
                account.id,
                &password_hash,
                expected_email.as_deref(),
                &client.kind,
                &client.name,
            )
            .await
        {
            Ok(token) => {
                self.settle_login_success(&budget).await?;
                token
            }
            Err(HostingError::Host(HostError::AuthenticatorRequired)) => {
                self.refund_login_attempt(&budget).await?;
                let stored = self
                    .store
                    .authenticator(account.id)
                    .await?
                    .filter(|stored| stored.confirmed)
                    .ok_or(HostingError::Host(HostError::SignInChanged))?;
                let challenge = self
                    .authenticators
                    .issue(
                        crate::passkey::Principal {
                            id: account.id,
                            display_name: account.display_name,
                        },
                        client,
                        password_hash,
                        stored.sealed_seed,
                        expected_email,
                    )
                    .await;
                return Ok(Some(HostLogin::Authenticator { challenge }));
            }
            Err(HostingError::Host(HostError::AccountDisabled)) => {
                self.refund_login_attempt(&budget).await?;
                return Ok(None);
            }
            Err(error) => return Err(error),
        };
        Ok(Some(HostLogin::Session { account, token }))
    }

    fn normalize_login_client(client: SessionClient) -> Result<SessionClient, HostingError> {
        let kind = client.kind.trim().to_owned();
        let name = client.name.trim().to_owned();
        if kind.is_empty()
            || kind.chars().count() > 64
            || name.chars().count() > 64
            || kind.chars().any(char::is_control)
            || name.chars().any(char::is_control)
        {
            return Err(HostError::Invalid(
                "a client kind and name are at most 64 printable characters".to_owned(),
            )
            .into());
        }
        Ok(SessionClient { kind, name })
    }

    /// Returns the address a request came from, reading a trusted proxy's
    /// forwarded address when the peer is one.
    pub fn client_ip(
        &self,
        peer: IpAddr,
        method: &axum::http::Method,
        uri: &axum::http::Uri,
        headers: &HeaderMap,
    ) -> IpAddr {
        self.proxy.client_ip(peer, method, uri, headers)
    }

    async fn issue_host_session_checked(
        &self,
        account: Id,
        password_hash: &str,
        expected_email: Option<&str>,
        kind: &str,
        name: &str,
    ) -> Result<String, HostingError> {
        let token = store::random_token();
        let hash = store::hash_token(&token);
        self.store
            .create_session_checked(account, password_hash, expected_email, kind, name, &hash)
            .await?;
        Ok(token)
    }

    pub async fn issue_host_session(
        &self,
        account: Id,
        kind: &str,
        name: &str,
    ) -> Result<String, HostingError> {
        let token = store::random_token();
        let hash = store::hash_token(&token);
        self.store
            .create_session(account, kind, name, &hash)
            .await?;
        Ok(token)
    }

    /// Issues one Host Session and returns both its token and its identifier.
    ///
    /// Direct pairing binds the peer row to the Session it just minted, so the
    /// caller needs the identifier without resolving the token again.
    pub async fn issue_host_session_with_id(
        &self,
        account: Id,
        kind: &str,
        name: &str,
    ) -> Result<(String, Id), HostingError> {
        let token = store::random_token();
        let hash = store::hash_token(&token);
        let session = self
            .store
            .create_session(account, kind, name, &hash)
            .await?;
        Ok((token, session.id))
    }

    /// Ends one host session by its identifier.
    pub async fn revoke_session(&self, session: Id) -> Result<(), HostingError> {
        if let Some(revoked) = self.store.revoke_session(session).await? {
            self.space_control()?
                .notify_revoked_sessions(&[], &revoked, false)
                .await?;
        }
        Ok(())
    }

    /// Revokes one Session owned by an Account and closes its Space sockets.
    pub async fn revoke_session_for_account(
        &self,
        account: Id,
        session: Id,
    ) -> Result<(), HostingError> {
        let space_ids = self.account_space_ids(account).await?;
        let revoked = self
            .store
            .revoke_session_for_account(account, session)
            .await?
            .ok_or(HostingError::NotFound("no such session"))?;
        self.space_control()?
            .notify_revoked_sessions(&space_ids, &revoked, false)
            .await?;
        Ok(())
    }

    /// Revokes the other Sessions as one change. The caller remains signed in
    /// and the account's work continues, as with a single Session revocation.
    pub async fn revoke_other_sessions(&self, account: Id, caller: Id) -> Result<(), HostingError> {
        let space_ids = self.account_space_ids(account).await?;
        let revoked = self
            .store
            .revoke_others_for_caller(account, caller)
            .await?
            .ok_or(HostingError::NotFound("no such session"))?;
        self.space_control()?
            .notify_revoked_sessions(&space_ids, &revoked, false)
            .await?;
        Ok(())
    }

    /// Revokes every Session of an Account while its caller still holds one.
    pub async fn revoke_all_sessions(&self, account: Id, caller: Id) -> Result<(), HostingError> {
        let space_ids = self.account_space_ids(account).await?;
        let revoked = self
            .store
            .revoke_all_for_caller(account, caller)
            .await?
            .ok_or(HostingError::NotFound("no such session"))?;
        self.space_control()?
            .notify_revoked_sessions(&space_ids, &revoked, true)
            .await?;
        Ok(())
    }

    /// Changes an Account password, keeping the caller and revoking its other
    /// Sessions and derived Space credentials.
    pub async fn change_password(
        &self,
        account: Id,
        caller: Id,
        current_password: &str,
        new_password: &str,
    ) -> Result<(), HostingError> {
        if new_password.len() < crate::password::MIN_PASSWORD_BYTES {
            return Err(HostingError::PasswordTooShort);
        }
        let old_hash = self
            .store
            .account_password_hash(account)
            .await?
            .ok_or(HostingError::InvalidCurrentPassword)?;
        let expected_old_hash = old_hash.clone();
        let current_password = current_password.to_owned();
        let new_password = new_password.to_owned();
        let permit = Arc::clone(&self.password_work)
            .acquire_owned()
            .await
            .map_err(|_| HostingError::Message("the deployment is shutting down".to_owned()))?;
        let password_hash_params = self.password_hash_params;
        let new_hash = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            if !old_hash.is_empty()
                && !crate::password::password_matches(&old_hash, &current_password)
            {
                return Ok(None);
            }
            password_hash_params.hash_password(&new_password).map(Some)
        })
        .await
        .map_err(|_| HostingError::Message("password work was interrupted".to_owned()))??;
        let Some(new_hash) = new_hash else {
            return Err(HostingError::InvalidCurrentPassword);
        };
        let space_ids = self.account_space_ids(account).await?;
        let revoked = self
            .store
            .set_password_and_revoke(account, caller, &expected_old_hash, &new_hash)
            .await?
            .ok_or_else(|| {
                HostingError::Message("the password changed concurrently; try again".to_owned())
            })?;
        // A password is an explicit credential: automatic Desktop restore must
        // not outlive it, even when notifying the Spaces answers 202.
        self.withdraw_desktop_session_tickets().await?;
        self.space_control()?
            .notify_revoked_sessions(&space_ids, &revoked, false)
            .await?;
        Ok(())
    }

    /// Requests an Account email change, proving every configured credential.
    ///
    /// A Deployment that delivers email sends a six-digit code to the new
    /// address and changes nothing yet. One that cannot deliver email refuses a
    /// verified address and moves an unverified one at once. Admission, the
    /// password, and the Authenticator are checked before the answer reveals
    /// whether another Account owns the address.
    #[allow(clippy::too_many_arguments)]
    pub async fn request_email_change(
        &self,
        source: IpAddr,
        account: &HostAccount,
        caller: Id,
        email: &str,
        password: Option<&str>,
        authenticator: Option<&str>,
        locale: MailLocale,
    ) -> Result<EmailChangeOutcome, HostingError> {
        if !self.email_change_allowed(account) {
            return Err(HostingError::Message(
                EMAIL_INVITATIONS_UNAVAILABLE.to_owned(),
            ));
        }
        let email = store::normalize_email(email)?;
        if account
            .email
            .as_deref()
            .is_some_and(|current| current.eq_ignore_ascii_case(&email))
        {
            return Err(HostingError::EmailUnchanged);
        }
        self.reserve_email_change_attempt(source, account.id)
            .await?;
        if self.has_password(account.id).await? {
            let password = password.ok_or(HostingError::InvalidCurrentPassword)?;
            self.confirm_current_password(account.id, password).await?;
        }
        if self.has_authenticator(account.id).await? {
            let authenticator = authenticator.ok_or(HostingError::InvalidAuthenticatorCode)?;
            self.confirm_authenticator_step(account.id, authenticator)
                .await?;
        }
        // Only a caller who passed every factor learns who owns the address.
        if self.store.account_by_email(&email).await?.is_some() {
            return Err(HostingError::EmailTaken);
        }
        if self.verification_required() {
            self.reserve_code_request(source, &email).await?;
            let code = self
                .store
                .create_email_code(
                    &store::email_change_code_purpose(account.id),
                    &email,
                    EMAIL_CODE_TTL,
                )
                .await?;
            self.send_mail(&email, MailPurpose::EmailChange, locale, &code)
                .await?;
            return Ok(EmailChangeOutcome::CodeSent);
        }
        let space_ids = self.account_space_ids(account.id).await?;
        let outcome = self
            .store
            .change_email(account.id, caller, &email)
            .await
            .map_err(email_change_store_error)?;
        let Some((change, revoked)) = outcome else {
            // The store accepted the snapshot only while the row was still
            // unverified; the caller's own snapshot decides which answer fits.
            return Err(if account.email_verified {
                HostingError::Message(EMAIL_UNCONFIGURED.to_owned())
            } else {
                HostingError::Message("the email was verified concurrently; try again".to_owned())
            });
        };
        // The change is committed. A Space notification failure only delays
        // the closed sockets, so the answer stays the clean direct success.
        match self.space_control() {
            Ok(control) => {
                if let Err(error) = control
                    .notify_revoked_sessions(&space_ids, &revoked, false)
                    .await
                {
                    Self::log_revoke_pending(&error);
                }
            }
            Err(error) => Self::log_revoke_pending(&error),
        }
        Ok(EmailChangeOutcome::Changed(change.account))
    }

    /// Confirms one email-change code and replaces the Account address.
    ///
    /// The store spends the code, replaces the address, and ends every other
    /// Session in one transaction. The previous address receives a non-code
    /// notice asynchronously, so a mail failure never fails a committed change.
    pub async fn confirm_email_change(
        self: &Arc<Self>,
        account: &HostAccount,
        caller: Id,
        email: &str,
        code: &str,
        locale: MailLocale,
    ) -> Result<HostAccount, HostingError> {
        if !self.email_change_allowed(account) {
            return Err(HostingError::Message(
                EMAIL_INVITATIONS_UNAVAILABLE.to_owned(),
            ));
        }
        let email = store::normalize_email(email)?;
        let space_ids = self.account_space_ids(account.id).await?;
        let outcome = self
            .store
            .change_email_with_code(account.id, caller, &email, code)
            .await
            .map_err(email_change_store_error)?;
        let Some((change, revoked)) = outcome else {
            return Err(Self::invalid_email_code());
        };
        // The commit above is final: the previous address is informed in the
        // background, and a delivery failure only records its one event.
        if change.previous_verified {
            let hosting = Arc::clone(self);
            let previous = change.previous_email.clone();
            tokio::spawn(async move {
                let _ = hosting.send_email_change_notice(&previous, locale).await;
            });
        }
        if !change.previous_verified && change.account.email_verified {
            self.grant_initial_credit_if_eligible(&change.account).await;
        }
        self.space_control()?
            .notify_revoked_sessions(&space_ids, &revoked, false)
            .await?;
        Ok(change.account)
    }

    /// Records a committed change whose Space notification is still pending.
    fn log_revoke_pending(error: &HostingError) {
        tracing::warn!(
            target: "neha::hosting",
            event = "hosting.session.revoke_pending",
            error = %error,
            "an email change committed; a Space notification is pending"
        );
    }

    /// Proves the caller's current password under the bounded hashing pool.
    async fn confirm_current_password(
        &self,
        account: Id,
        password: &str,
    ) -> Result<(), HostingError> {
        let hash = self
            .store
            .account_password_hash(account)
            .await?
            .ok_or(HostingError::InvalidCurrentPassword)?;
        let password = password.to_owned();
        let permit = Arc::clone(&self.password_work)
            .acquire_owned()
            .await
            .map_err(|_| HostingError::Message("the deployment is shutting down".to_owned()))?;
        let matched = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            crate::password::password_matches(&hash, &password)
        })
        .await
        .map_err(|_| HostingError::Message("password work was interrupted".to_owned()))?;
        if matched {
            Ok(())
        } else {
            Err(HostingError::InvalidCurrentPassword)
        }
    }

    /// Delivers the previous-address notice after a committed address change.
    ///
    /// A failure is recorded once and never reported: the change already
    /// committed, and the notice only informs an inbox that may no longer be
    /// the Account's.
    async fn send_email_change_notice(
        &self,
        to: &str,
        locale: MailLocale,
    ) -> Result<(), HostingError> {
        let Some(mailer) = self.config.mailer.as_ref() else {
            return Ok(());
        };
        let message = mail::notice_message(locale, &self.config.domain, Some(to));
        if let Err(failure) = mail::deliver(&self.mail_http, mailer, to, &message).await {
            mail::log_failure(
                MailPurpose::EmailChangeNotice,
                to,
                None,
                mailer.secret(),
                &failure,
            );
            return Err(HostingError::Message(
                "the email could not be sent".to_owned(),
            ));
        }
        Ok(())
    }

    /// Returns the cookie attributes a host session uses for one request.
    ///
    /// The name and `Secure` attribute follow the origin the request reached:
    /// a Local Space's loopback origin and its external HTTPS origin hold
    /// separate cookies, so neither can borrow the other's session.
    #[must_use]
    pub fn session_cookie(&self, headers: &axum::http::HeaderMap, token: &str) -> String {
        let origin = self.request_origin(headers);
        // Without a Host there is no resolved origin; the cookie name still
        // follows the deployment origin, so its `Secure` attribute must too.
        let secure = origin.as_ref().map_or_else(
            || self.public_origin().starts_with("https://"),
            |origin| origin.secure,
        );
        let name = origin
            .map(|origin| origin.cookie_name)
            .unwrap_or_else(|| self.session_cookie_name());
        format!(
            "{}={token}; Path=/; HttpOnly; SameSite={}; Max-Age=34560000{}",
            name,
            self.cookie_same_site(secure),
            if secure { "; Secure" } else { "" }
        )
    }

    /// Returns the cookie that clears the root session of one request.
    #[must_use]
    pub fn clear_session_cookie(&self, headers: &axum::http::HeaderMap) -> String {
        let origin = self.request_origin(headers);
        let secure = origin.as_ref().map_or_else(
            || self.public_origin().starts_with("https://"),
            |origin| origin.secure,
        );
        let name = origin
            .map(|origin| origin.cookie_name)
            .unwrap_or_else(|| self.session_cookie_name());
        format!(
            "{}=; Path=/; HttpOnly; SameSite={}; Max-Age=0{}",
            name,
            self.cookie_same_site(secure),
            if secure { "; Secure" } else { "" }
        )
    }

    /// Returns the `SameSite` policy a root cookie uses.
    fn cookie_same_site(&self, secure: bool) -> &'static str {
        // A development HTTP deployment reaches its root from a Space
        // subdomain as a different site, and a custom-domain Space can also
        // live on a different eTLD+1 from the root Console. Lax keeps those
        // top-level navigations and handoff returns signed in while keeping
        // mutations first-party; standard HTTPS subdomain deployments keep
        // Strict.
        if matches!(self.policy.address_mode, AddressMode::Subdomain { .. })
            && (!secure || self.policy.allow_custom_space_domains)
        {
            "Lax"
        } else {
            "Strict"
        }
    }
}

/// Maps a store refusal on an address change onto its public answer.
fn email_change_store_error(error: HostError) -> HostingError {
    match error {
        HostError::EmailTaken => HostingError::EmailTaken,
        other => other.into(),
    }
}
