//! Unified SQLite + PostgreSQL storage for external identities linked to Accounts.

use neha::id::Id;
use neha::time::Timestamp;
use neha_sql::db::{LockKey, is_unique_violation};

use super::accounts::{SELECT_ACCOUNTS, lock_account};
use super::rows::{account_from_row, identity_from_row, inserted_session};
use super::{
    HostAccount, HostError, HostIdentity, HostSession, HostStore, normalize_email,
    normalize_username,
};

/// One newly linked external identity and whether the link also verified the
/// Account's email address in the same transaction.
#[derive(Clone, Debug)]
pub struct LinkedIdentity {
    /// The newly stored external identity row.
    pub identity: HostIdentity,
    /// The updated Account when this link transitioned `email_verified` from
    /// `false` to `true`.
    pub verified_account: Option<HostAccount>,
}

impl HostStore {
    /// Returns the Account one external identity signs in.
    pub async fn identity_account(
        &self,
        provider_id: &str,
        subject: &str,
    ) -> Result<Option<HostAccount>, HostError> {
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let mut q = exec.sql();
        q.push(SELECT_ACCOUNTS)
            .push(
                "WHERE id IN (SELECT account_id FROM host_account_identities WHERE provider_id = ",
            )
            .bind(provider_id)
            .push(" AND subject = ")
            .bind(subject)
            .push(")");
        let Some(row) = exec.fetch_optional(q).await? else {
            return Ok(None);
        };
        Ok(Some(account_from_row(&row)?))
    }

    /// Returns every external identity linked to one Account, oldest first.
    pub async fn identities(&self, account: Id) -> Result<Vec<HostIdentity>, HostError> {
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let mut q = exec.sql();
        q.push(
            "SELECT id, account_id, provider_id, subject, email, created_at \
             FROM host_account_identities WHERE account_id = ",
        )
        .bind(account)
        .push(" ORDER BY created_at, id");
        let rows = exec.fetch_all(q).await?;
        rows.iter()
            .map(identity_from_row)
            .collect::<Result<Vec<_>, sqlx::Error>>()
            .map_err(HostError::from)
    }

    /// Links one external identity to its Account and inserts its Session.
    ///
    /// The identity is linked when no Account owns it yet, its stored address
    /// follows the provider's latest answer, and the Session is inserted
    /// without the Authenticator step the password path requires. Another
    /// Account owning the identity is [`HostError::IdentityTaken`], and a
    /// first link whose address the Account no longer holds is
    /// [`HostError::SignInChanged`].
    #[allow(clippy::too_many_arguments)]
    pub async fn sign_in_with_identity(
        &self,
        account: Id,
        provider_id: &str,
        subject: &str,
        provider_email: Option<&str>,
        kind: &str,
        name: &str,
        token_hash: &[u8; 32],
    ) -> Result<(HostAccount, HostSession), HostError> {
        let provider_email = provider_email.map(normalize_email).transpose()?;
        let account_key = account.to_string();
        let now = Timestamp::now().as_microseconds();
        let mut tx = self.begin_write().await?;
        let answer = {
            let mut exec = tx.exec();
            // One Account row serializes its own links, and the unique index on
            // `(provider_id, subject)` decides which Account owns an identity.
            lock_account(&mut exec, account).await?;
            let mut stored_q = exec.sql();
            stored_q
                .push(SELECT_ACCOUNTS)
                .push("WHERE id = ")
                .bind(&account_key)
                .push(" AND status = 'active'");
            let Some(stored) = exec.fetch_optional(stored_q).await? else {
                return Err(HostError::AccountDisabled);
            };
            let account_row = account_from_row(&stored)?;
            let mut link = exec.sql();
            link.insert_unscoped("host_account_identities")
                .col("id", Id::new())
                .col("account_id", &account_key)
                .col("provider_id", provider_id)
                .col("subject", subject)
                .col("email", provider_email.as_deref())
                .col("created_at", now)
                .finish()
                .on_conflict(&["provider_id", "subject"])
                .push(" DO NOTHING");
            let linked = exec.execute(link).await?;
            // The insert keeps whoever owned the pair first, so reading it back
            // tells this sign-in whether another Account already signs in
            // through the same identity.
            let mut owner_q = exec.sql();
            owner_q
                .push("SELECT account_id FROM host_account_identities WHERE provider_id = ")
                .bind(provider_id)
                .push(" AND subject = ")
                .bind(subject);
            let owner = exec.fetch_opt_str(owner_q).await?;
            if owner.as_deref() != Some(account_key.as_str()) {
                return Err(HostError::IdentityTaken);
            }
            // A first link proves the Account still owns the address the
            // provider just proved; a concurrent address change fails closed
            // instead of linking an identity to an address the Account no
            // longer holds.
            if linked == 1
                && (provider_email.is_none()
                    || account_row.email.as_deref() != provider_email.as_deref()
                    || !account_row.email_verified)
            {
                return Err(HostError::SignInChanged);
            }
            if let Some(email) = provider_email.as_deref() {
                let mut update = exec.sql();
                update
                    .push("UPDATE host_account_identities SET email = ")
                    .bind(email)
                    .push(" WHERE provider_id = ")
                    .bind(provider_id)
                    .push(" AND subject = ")
                    .bind(subject)
                    .push(" AND account_id = ")
                    .bind(&account_key);
                exec.execute(update).await?;
            }
            let session_id = Id::new();
            let mut insert_session = exec.sql();
            insert_session
                .insert_unscoped("host_sessions")
                .col("id", session_id)
                .col("token_hash", token_hash)
                .col("account_id", &account_key)
                .col("kind", kind)
                .col("name", name)
                .col("created_at", now)
                .col("last_seen", now)
                .finish();
            let inserted = exec.execute(insert_session).await?;
            let session = inserted_session(inserted, session_id, account, None, kind, name, now)?;
            (account_row, session)
        };
        tx.commit().await?;
        Ok(answer)
    }

    /// Links one external identity to a signed-in Account.
    ///
    /// An explicit link does not require the provider's address to match the
    /// Account's: the User is already signed in and is choosing to add a way
    /// in. Another Account owning the pair is [`HostError::IdentityTaken`].
    ///
    /// When `verify_matching_email` is `true` and the locked Account is still
    /// unverified with the exact same normalized address, the Account's email
    /// is marked verified in the same write transaction.
    pub async fn link_identity(
        &self,
        account: Id,
        provider_id: &str,
        subject: &str,
        email: Option<&str>,
        verify_matching_email: bool,
    ) -> Result<LinkedIdentity, HostError> {
        let email = email.map(normalize_email).transpose()?;
        let account_key = account.to_string();
        let identity_id = Id::new();
        let now = Timestamp::now().as_microseconds();
        let mut tx = self.begin_write().await?;
        let answer = {
            let mut exec = tx.exec();
            lock_account(&mut exec, account).await?;
            let mut stored_q = exec.sql();
            stored_q
                .push(SELECT_ACCOUNTS)
                .push("WHERE id = ")
                .bind(&account_key)
                .push(" AND status = 'active'");
            let Some(stored) = exec.fetch_optional(stored_q).await? else {
                return Err(HostError::AccountDisabled);
            };
            let mut account_row = account_from_row(&stored)?;
            let mut link = exec.sql();
            link.insert_unscoped("host_account_identities")
                .col("id", identity_id)
                .col("account_id", &account_key)
                .col("provider_id", provider_id)
                .col("subject", subject)
                .col("email", email.as_deref())
                .col("created_at", now)
                .finish()
                .on_conflict(&["provider_id", "subject"])
                .push(" DO NOTHING");
            match exec.execute(link).await {
                Ok(1) => {}
                Ok(_) => return Err(HostError::IdentityTaken),
                Err(error) => {
                    return Err(if is_unique_violation(&error) {
                        HostError::IdentityTaken
                    } else {
                        error.into()
                    });
                }
            }
            let mut verified_account = None;
            if verify_matching_email
                && !account_row.email_verified
                && let (Some(account_email), Some(provider_email)) =
                    (account_row.email.as_deref(), email.as_deref())
                && normalize_email(account_email).ok().as_deref() == Some(provider_email)
            {
                let mut verify = exec.sql();
                verify
                    .push("UPDATE host_accounts SET email_verified = 1 WHERE id = ")
                    .bind(&account_key)
                    .push(" AND email_verified = 0");
                if exec.execute(verify).await? == 1 {
                    account_row.email_verified = true;
                    verified_account = Some(account_row);
                }
            }
            LinkedIdentity {
                identity: HostIdentity {
                    id: identity_id,
                    account_id: account,
                    provider_id: provider_id.to_owned(),
                    subject: subject.to_owned(),
                    email,
                    created_at: now,
                },
                verified_account,
            }
        };
        tx.commit().await?;
        Ok(answer)
    }

    /// Removes one external identity, refusing to leave the Account no way in.
    ///
    /// Every count that decides the guard is read in the same transaction as
    /// the delete, so two removals cannot both see a surviving third way in.
    /// A method the Deployment cannot actually offer does not count: a stored
    /// password hash when password sign-in is off, and a link to a provider
    /// that was since removed from `[auth]`.
    pub async fn unlink_identity(
        &self,
        account: Id,
        identity: Id,
        password_usable: bool,
        email_usable: bool,
        providers: &[&str],
    ) -> Result<(), HostError> {
        let account_key = account.to_string();
        let mut tx = self.begin_write().await?;
        {
            let mut exec = tx.exec();
            lock_account(&mut exec, account).await?;
            let mut hash_q = exec.sql();
            hash_q
                .push("SELECT password_hash FROM host_accounts WHERE id = ")
                .bind(&account_key);
            let Some(password_hash) = exec.fetch_opt_str(hash_q).await? else {
                return Err(HostError::AccountDisabled);
            };
            let mut owner_q = exec.sql();
            owner_q
                .push("SELECT 1 FROM host_account_identities WHERE id = ")
                .bind(identity)
                .push(" AND account_id = ")
                .bind(&account_key);
            if exec.fetch_optional(owner_q).await?.is_none() {
                return Err(HostError::IdentityMissing);
            }
            let mut verified_q = exec.sql();
            verified_q
                .push("SELECT email_verified FROM host_accounts WHERE id = ")
                .bind(&account_key);
            let email_verified = exec.fetch_i64(verified_q).await? != 0;
            let mut passkeys_q = exec.sql();
            passkeys_q
                .push("SELECT COUNT(*) FROM host_passkeys WHERE account_id = ")
                .bind(&account_key);
            let passkeys = exec.fetch_i64(passkeys_q).await?;
            let remaining = if providers.is_empty() {
                // No provider is configured, so no link is a way in.
                0
            } else {
                let mut remaining_q = exec.sql();
                remaining_q
                    .push("SELECT COUNT(*) FROM host_account_identities WHERE account_id = ")
                    .bind(&account_key)
                    .push(" AND id <> ")
                    .bind(identity)
                    .push(" AND provider_id IN (");
                for (index, provider) in providers.iter().enumerate() {
                    if index > 0 {
                        remaining_q.push(", ");
                    }
                    remaining_q.bind(*provider);
                }
                remaining_q.push(")");
                exec.fetch_i64(remaining_q).await?
            };
            let password_way = password_usable && !password_hash.is_empty();
            let email_way = email_usable && email_verified;
            if !password_way && passkeys == 0 && remaining == 0 && !email_way {
                return Err(HostError::LastSignInMethod);
            }
            let mut delete = exec.sql();
            delete
                .push("DELETE FROM host_account_identities WHERE id = ")
                .bind(identity)
                .push(" AND account_id = ")
                .bind(&account_key);
            exec.execute(delete).await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// Creates a verified passwordless Account with its first identity and Session.
    #[allow(clippy::too_many_arguments)]
    pub async fn create_identity_account(
        &self,
        provider_id: &str,
        subject: &str,
        email: &str,
        display_name: &str,
        space_quota: u32,
        client_kind: &str,
        client_name: &str,
        token_hash: &[u8; 32],
    ) -> Result<(HostAccount, HostSession), HostError> {
        self.create_identity_account_with_identifier(
            provider_id,
            subject,
            Some(email),
            None,
            true,
            display_name,
            space_quota,
            client_kind,
            client_name,
            token_hash,
        )
        .await
    }

    /// Creates a passwordless Account backed by one external identity, using
    /// an email address and/or a username.
    #[allow(clippy::too_many_arguments)]
    pub async fn create_identity_account_with_identifier(
        &self,
        provider_id: &str,
        subject: &str,
        email: Option<&str>,
        username: Option<&str>,
        email_verified: bool,
        display_name: &str,
        space_quota: u32,
        client_kind: &str,
        client_name: &str,
        token_hash: &[u8; 32],
    ) -> Result<(HostAccount, HostSession), HostError> {
        let email = email.map(normalize_email).transpose()?;
        let username = username.map(normalize_username).transpose()?;
        if let Some(email) = email.as_deref() {
            Self::validate_signup(email, display_name)?;
        } else {
            Self::validate_local_signup(username.as_deref().unwrap_or_default(), display_name)?;
        }
        let email_verified = email.is_some() && email_verified;
        let display_name = display_name.trim();
        let id = Id::new();
        let session_id = Id::new();
        let now = Timestamp::now().as_microseconds();
        let mut tx = self.begin_write().await?;
        {
            let mut exec = tx.exec();
            if let Some(email) = &email {
                // Two sign-ins competing for one address take this lock in the same
                // order, so the loser reaches the unique index and reports a
                // conflict instead of failing a concurrent write.
                exec.lock(LockKey::HostEmail(email)).await?;
                let mut existing_q = exec.sql();
                existing_q
                    .push("SELECT 1 FROM host_accounts WHERE email = ")
                    .bind(email);
                if exec.fetch_optional(existing_q).await?.is_some() {
                    return Err(HostError::EmailTaken);
                }
            }
            if let Some(username) = &username {
                let mut existing_q = exec.sql();
                existing_q
                    .push("SELECT 1 FROM host_accounts WHERE ")
                    .lower_username("username")
                    .push(" = ")
                    .bind(username);
                if exec.fetch_optional(existing_q).await?.is_some() {
                    return Err(HostError::UsernameTaken);
                }
            }
            let mut insert_account = exec.sql();
            insert_account
                .insert_unscoped("host_accounts")
                .col("id", id)
                .col("email", email.as_deref())
                .col("username", username.as_deref())
                .col("display_name", display_name)
                // An external sign-in stores no password, and an empty hash
                // never matches the verifier.
                .col("password_hash", "")
                .col("is_operator", 0_i64)
                .col("space_quota", i64::from(space_quota))
                .col_flag("email_verified", email_verified)
                .col("created_at", now)
                .finish();
            exec.execute(insert_account).await.map_err(|error| {
                if is_unique_violation(&error) {
                    if email.is_some() && username.is_none() {
                        HostError::EmailTaken
                    } else {
                        HostError::UsernameTaken
                    }
                } else {
                    error.into()
                }
            })?;
            let mut link = exec.sql();
            link.insert_unscoped("host_account_identities")
                .col("id", Id::new())
                .col("account_id", id)
                .col("provider_id", provider_id)
                .col("subject", subject)
                .col("email", email.as_deref())
                .col("created_at", now)
                .finish();
            exec.execute(link).await.map_err(|error| {
                if is_unique_violation(&error) {
                    HostError::IdentityTaken
                } else {
                    error.into()
                }
            })?;
            let mut insert_session = exec.sql();
            insert_session
                .insert_unscoped("host_sessions")
                .col("id", session_id)
                .col("token_hash", token_hash)
                .col("account_id", id)
                .col("kind", client_kind)
                .col("name", client_name)
                .col("created_at", now)
                .col("last_seen", now)
                .finish();
            exec.execute(insert_session).await?;
        }
        tx.commit().await?;
        Ok((
            HostAccount {
                id,
                email,
                username,
                email_verified,
                display_name: display_name.to_owned(),
                is_operator: false,
                space_quota,
                status: "active".to_owned(),
                created_at: now,
            },
            HostSession {
                id: session_id,
                account_id: id,
                kind: client_kind.to_owned(),
                name: client_name.to_owned(),
                passkey_id: None,
                created_at: now,
                last_seen: now,
            },
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Opens one fresh Store with one Account and its first link.
    async fn account_with_one_link(password_hash: &str) -> (HostStore, tempfile::TempDir, Id) {
        let directory = tempfile::tempdir().expect("a temporary directory");
        let store = HostStore::open(directory.path()).await.expect("a store");
        let account = store
            .create_account("linked@example.com", "Linked", password_hash, false, 1)
            .await
            .expect("an Account");
        store
            .link_identity(
                account.id,
                "corp",
                "subject-1",
                Some("linked@example.com"),
                false,
            )
            .await
            .expect("a link");
        (store, directory, account.id)
    }

    /// Adds one passkey so the Account keeps another way in.
    async fn add_passkey(store: &HostStore, account: Id) {
        let session = store
            .create_session(account, "browser", "test", &[7; 32])
            .await
            .expect("a Session");
        store
            .add_passkey(account, session.id, b"credential", "{}", Some("Laptop"))
            .await
            .expect("a passkey");
    }

    #[tokio::test]
    async fn an_at_sign_username_resolves_after_the_email_miss() {
        // A Local username may be an RFC email, a non-RFC `user@host` name, or
        // a leading `@` handle; each must resolve to the Owner.
        for username in ["alice@contoso.com", "alice@workstation", "@alice"] {
            let directory = tempfile::tempdir().expect("a temporary directory");
            let store = HostStore::open(directory.path()).await.expect("a store");
            let token_hash = [9; 32];
            store
                .create_operator_token(
                    &token_hash,
                    neha::time::Timestamp::now().as_microseconds() + 600_000_000,
                )
                .await
                .expect("a setup token");
            let owner = store
                .claim_local_operator(&token_hash, username, "Alice", "", 1)
                .await
                .expect("the Local Owner");
            let found = store
                .account_by_identifier(username)
                .await
                .expect("a lookup")
                .expect("the Local Owner by username");
            assert_eq!(found.id, owner.id, "{username}");
        }

        // An email Account still resolves by email first.
        let directory = tempfile::tempdir().expect("a temporary directory");
        let store = HostStore::open(directory.path()).await.expect("a store");
        let emailed = store
            .create_account("bob@example.com", "Bob", "", false, 1)
            .await
            .expect("an email Account");
        let found = store
            .account_by_identifier("bob@example.com")
            .await
            .expect("a lookup")
            .expect("the email Account");
        assert_eq!(found.id, emailed.id);
    }

    #[tokio::test]
    async fn a_link_is_the_last_way_in_only_when_no_other_way_works() {
        // An Account that signed in through its provider stores no password.
        let (store, _directory, account) = account_with_one_link("").await;
        let link = store.identities(account).await.expect("the link")[0].id;
        assert!(matches!(
            store
                .unlink_identity(account, link, false, false, &["corp"])
                .await,
            Err(HostError::LastSignInMethod)
        ));

        // A provider removed from the configuration keeps its link, but that
        // link no longer signs anyone in.
        assert!(matches!(
            store
                .unlink_identity(account, link, false, false, &["other"])
                .await,
            Err(HostError::LastSignInMethod)
        ));

        // An Email code reaches the Account only once its address is verified.
        assert!(matches!(
            store.unlink_identity(account, link, false, true, &[]).await,
            Err(HostError::LastSignInMethod)
        ));

        // A stored password counts only while password sign-in is offered.
        let (store, _directory, account) = account_with_one_link("a-hash").await;
        let link = store.identities(account).await.expect("the link")[0].id;
        assert!(matches!(
            store
                .unlink_identity(account, link, false, false, &[])
                .await,
            Err(HostError::LastSignInMethod)
        ));
        store
            .unlink_identity(account, link, true, false, &[])
            .await
            .expect("a password is another way in");
        assert!(
            store
                .identities(account)
                .await
                .expect("the links")
                .is_empty()
        );
    }

    #[tokio::test]
    async fn a_passkey_or_another_link_lets_the_first_one_go() {
        let (store, _directory, account) = account_with_one_link("").await;
        add_passkey(&store, account).await;
        let link = store.identities(account).await.expect("the link")[0].id;
        store
            .unlink_identity(account, link, false, false, &[])
            .await
            .expect("a passkey is another way in");

        let (store, _directory, account) = account_with_one_link("").await;
        store
            .link_identity(account, "corp", "subject-2", None, false)
            .await
            .expect("a second link");
        let link = store.identities(account).await.expect("the links")[0].id;
        store
            .unlink_identity(account, link, false, false, &["corp"])
            .await
            .expect("another link is another way in");
        assert_eq!(store.identities(account).await.expect("the links").len(), 1);
    }

    #[tokio::test]
    async fn concurrent_removals_never_leave_the_account_without_a_way_in() {
        let (store, _directory, account) = account_with_one_link("").await;
        store
            .link_identity(account, "corp", "subject-2", None, false)
            .await
            .expect("a second link");
        let links: Vec<Id> = store
            .identities(account)
            .await
            .expect("the links")
            .into_iter()
            .map(|identity| identity.id)
            .collect();
        let (one, two) = tokio::join!(
            store.unlink_identity(account, links[0], false, false, &["corp"]),
            store.unlink_identity(account, links[1], false, false, &["corp"]),
        );
        let remaining = store.identities(account).await.expect("the links");
        assert!(
            !remaining.is_empty(),
            "one removal must keep the other link: {one:?} {two:?}"
        );
        assert_eq!(remaining.len(), 1);
    }

    #[tokio::test]
    async fn another_accounts_link_is_not_the_callers_to_remove() {
        let (store, _directory, account) = account_with_one_link("").await;
        let other = store
            .create_account("other@example.com", "Other", "hash", false, 1)
            .await
            .expect("another Account");
        let link = store.identities(account).await.expect("the link")[0].id;
        assert!(matches!(
            store
                .unlink_identity(other.id, link, true, false, &["corp"])
                .await,
            Err(HostError::IdentityMissing)
        ));
        assert_eq!(store.identities(account).await.expect("the links").len(), 1);
    }
}
