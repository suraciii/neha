//! Space invitation issuance, redemption, and invitation-backed registration
//! on [`HostStore`].

use std::time::Duration;

use neha::id::Id;
use neha::time::Timestamp;
use neha_sql::db::{DbExec, Sql, is_unique_violation};

use super::members::space_membership_in;
use crate::store::rows::{
    ReceivedSpaceInvitationRow, received_space_invitation_from_row, space_invitation_from_row,
};
use crate::store::{
    HostAccount, HostError, HostSession, HostSpaceInvitation, HostSpaceInvitationSummary,
    HostStore, MAX_PENDING_DIRECT_INVITATIONS, SpaceInvitationKind, SpaceInvitationLookup,
    hash_token, normalize_email, normalize_invitation_label, normalize_username,
    space_invitation_code_purpose, space_invitation_token, validate_space_invitation_max_uses,
};

/// The columns every `HostSpaceInvitation` read expects.
const SPACE_INVITATION_COLUMNS: &str = "id, space_id, created_by, created_at, expires_at, \
     used_at, used_by, revoked_at, label, max_uses, use_count, token_hash, \
     recipient_identifier, declined_at, landing_kind, landing_id";

fn push_select_space_invitations(q: &mut Sql<'_>) {
    q.push("SELECT ")
        .push(SPACE_INVITATION_COLUMNS)
        .push(" FROM space_invitations");
}

/// How one transactional acceptance names its invitation: by the digest of its
/// bearer token (never the token), or by its identifier.
enum SpaceInvitationRef {
    /// The SHA-256 digest of the invitation's bearer token.
    TokenHash([u8; 32]),
    /// The invitation's identifier.
    Id(Id),
}

/// The result of accepting one Space invitation in a single transaction.
#[derive(Clone, Debug)]
pub(crate) struct AcceptedSpaceInvitation {
    /// The invitation after this acceptance consumed it, when it did.
    pub(crate) invitation: HostSpaceInvitation,
    /// Whether this acceptance inserted a new Membership.
    pub(crate) inserted: bool,
    /// Whether the caller must apply the invitation's landing target now.
    ///
    /// True when the invitation names a landing target and this acceptance
    /// admits a new Member, lets an existing Member redeem a live use, or
    /// lets the Account that already consumed an exhausted link retry it. A
    /// plain Space invitation accepted by an existing Member applies no
    /// landing.
    pub(crate) apply_landing: bool,
}

/// Appends `WHERE` and the predicate that names one invitation in `q`.
fn push_space_invitation_where<'a>(q: &mut Sql<'a>, invitation: &'a SpaceInvitationRef) {
    q.push(" WHERE ");
    match invitation {
        SpaceInvitationRef::TokenHash(token_hash) => {
            q.push("token_hash = ").bind(token_hash);
        }
        SpaceInvitationRef::Id(invitation_id) => {
            q.push("id = ").bind(*invitation_id);
        }
    }
}

/// Consumes one live invitation use inside the caller's transaction.
///
/// Both a joining Member and an existing Member redeeming a landing
/// invitation take the same conditional increment, so a finite invitation
/// records `used_at` and `used_by` exactly once and concurrent accepts cannot
/// overrun `max_uses`.
async fn consume_space_invitation_in(
    exec: &mut DbExec<'_>,
    key: &SpaceInvitationRef,
    account_id: Id,
    now: i64,
    invitation: &mut HostSpaceInvitation,
) -> Result<(), HostError> {
    let mut consume = exec.sql();
    consume
        .push(
            "UPDATE space_invitations \
             SET use_count = use_count + 1, \
                 used_at = CASE WHEN max_uses > 0 AND use_count + 1 >= max_uses THEN ",
        )
        .bind(now)
        .push(
            " ELSE used_at END, \
                 used_by = CASE WHEN max_uses > 0 AND use_count + 1 >= max_uses THEN ",
        )
        .bind(account_id)
        .push(" ELSE used_by END");
    push_space_invitation_where(&mut consume, key);
    consume
        .push(
            " AND used_at IS NULL AND revoked_at IS NULL \
              AND (max_uses = 0 OR use_count < max_uses) AND expires_at > ",
        )
        .bind(now);
    if exec.execute(consume).await? == 0 {
        return Err(HostError::Invitation(
            "the invitation is not valid or has expired",
        ));
    }
    invitation.use_count = invitation.use_count.saturating_add(1);
    if invitation.max_uses > 0 && invitation.use_count >= invitation.max_uses {
        invitation.used_at = Some(now);
        invitation.used_by = Some(account_id);
    }
    Ok(())
}

/// Appends the predicates every received-inbox read shares: the invitation is
/// a live direct invitation for `recipient`'s current Membership state.
///
/// A recipient who is already an active Member of the Space, or whose prior
/// Membership ended at or after the invitation was made, cannot act on it.
fn push_received_invitation_where(q: &mut Sql<'_>, now: i64) {
    q.push(
        " AND i.token_hash IS NULL \
           AND i.declined_at IS NULL AND i.revoked_at IS NULL AND i.used_at IS NULL \
           AND i.expires_at > ",
    )
    .bind(now)
    .push(
        " AND (i.max_uses = 0 OR i.use_count < i.max_uses) \
           AND NOT EXISTS ( \
             SELECT 1 FROM host_accounts r \
             WHERE (r.email = i.recipient_identifier OR r.username = i.recipient_identifier) \
               AND ( \
                 r.id = s.owner_account_id \
                 OR EXISTS (SELECT 1 FROM space_members m WHERE m.space_id = i.space_id \
                            AND m.account_id = r.id AND m.left_at IS NULL) \
                 OR EXISTS (SELECT 1 FROM space_members m WHERE m.space_id = i.space_id \
                            AND m.account_id = r.id AND m.left_at IS NOT NULL \
                            AND m.left_at >= i.created_at) \
               ) \
           )",
    );
}

/// Validates that a landing target is either absent or a named container pair.
fn normalize_invitation_landing(
    landing_kind: Option<&str>,
    landing_id: Option<Id>,
) -> Result<(Option<&str>, Option<Id>), HostError> {
    match (landing_kind, landing_id) {
        (None, None) => Ok((None, None)),
        (Some(kind @ ("board" | "group" | "bot")), Some(id)) => Ok((Some(kind), Some(id))),
        _ => Err(HostError::Invitation(
            "the invitation landing target is invalid",
        )),
    }
}

impl HostStore {
    // -------------------------------------------------------------------------
    // Space Invitations & Registration
    // -------------------------------------------------------------------------

    /// Creates one Space invitation and returns its bearer token once.
    ///
    /// The token is derived from the Deployment key and the new invitation's
    /// identifier, so the database stores only its digest.
    #[allow(clippy::too_many_arguments)]
    pub async fn create_space_invitation(
        &self,
        created_by: Id,
        space_id: Id,
        ttl: Duration,
        label: Option<&str>,
        max_uses: u32,
        landing_kind: Option<&str>,
        landing_id: Option<Id>,
        token_key: &[u8; 32],
    ) -> Result<(String, HostSpaceInvitation), HostError> {
        let (token, invitation) = self
            .create_space_invitation_impl(
                created_by,
                space_id,
                ttl,
                label,
                max_uses,
                landing_kind,
                landing_id,
                None,
                token_key,
            )
            .await?;
        Ok((
            token.ok_or(HostError::Invitation("the invitation was not created"))?,
            invitation,
        ))
    }

    /// Creates one invitation for an explicit request id. A replay returns the
    /// stored row without its secret; without a request id every call is new.
    /// The Space row lock serializes retries across Host replicas.
    #[allow(clippy::too_many_arguments)]
    pub async fn create_space_invitation_idempotent(
        &self,
        created_by: Id,
        space_id: Id,
        ttl: Duration,
        label: Option<&str>,
        max_uses: u32,
        landing_kind: Option<&str>,
        landing_id: Option<Id>,
        requested_id: Option<Id>,
        token_key: &[u8; 32],
    ) -> Result<(Option<String>, HostSpaceInvitation), HostError> {
        self.create_space_invitation_impl(
            created_by,
            space_id,
            ttl,
            label,
            max_uses,
            landing_kind,
            landing_id,
            requested_id,
            token_key,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn create_space_invitation_impl(
        &self,
        created_by: Id,
        space_id: Id,
        ttl: Duration,
        label: Option<&str>,
        max_uses: u32,
        landing_kind: Option<&str>,
        landing_id: Option<Id>,
        requested_id: Option<Id>,
        token_key: &[u8; 32],
    ) -> Result<(Option<String>, HostSpaceInvitation), HostError> {
        let label = normalize_invitation_label(label)?;
        let max_uses = validate_space_invitation_max_uses(max_uses)?;
        let (landing_kind, landing_id) = normalize_invitation_landing(landing_kind, landing_id)?;
        let now = Timestamp::now().as_microseconds();
        let mut tx = self.begin_write().await?;
        let result = async {
            let mut exec = tx.exec();
            let mut lock_space = exec.sql();
            lock_space
                .push("SELECT id FROM host_spaces WHERE id = ")
                .bind(space_id)
                .for_update();
            if exec.fetch_optional(lock_space).await?.is_none() {
                return Err(HostError::Invitation("the Space is no longer available"));
            }
            let mut allowed_q = exec.sql();
            allowed_q
                .push("SELECT 1 FROM host_spaces s WHERE s.id = ")
                .bind(space_id)
                .push(" AND (s.owner_account_id = ")
                .bind(created_by)
                .push(
                    " OR EXISTS (SELECT 1 FROM space_members m WHERE m.space_id = s.id \
                       AND m.account_id = ",
                )
                .bind(created_by)
                .push(" AND m.left_at IS NULL AND m.role IN ('owner', 'admin')))");
            if exec.fetch_optional(allowed_q).await?.is_none() {
                return Err(HostError::Invitation("the Space is no longer available"));
            }
            if let Some(requested_id) = requested_id {
                let mut existing_q = exec.sql();
                push_select_space_invitations(&mut existing_q);
                existing_q.push(" WHERE id = ").bind(requested_id);
                if let Some(row) = exec.fetch_optional(existing_q).await? {
                    let invitation = space_invitation_from_row(&row)?;
                    if invitation.space_id != space_id
                        || invitation.created_by != created_by
                        || invitation.label != label
                        || invitation.max_uses != max_uses
                        || invitation.kind != SpaceInvitationKind::Link
                        || invitation.landing_kind.as_deref() != landing_kind
                        || invitation.landing_id != landing_id
                    {
                        return Err(HostError::Invitation(
                            "the request_id was used for a different invitation",
                        ));
                    }
                    return Ok((None, invitation));
                }
            }
            let id = requested_id.unwrap_or_default();
            let token = space_invitation_token(token_key, id)?;
            let token_hash = hash_token(&token);
            let expires_at = now
                .checked_add(i64::try_from(ttl.as_micros()).unwrap_or(i64::MAX))
                .ok_or(HostError::Invitation("the invitation lifetime is too long"))?;
            let mut insert = exec.sql();
            insert
                .push(
                    "INSERT INTO space_invitations \
                     (id, token_hash, space_id, created_by, created_at, expires_at, revoked_at, \
                      label, max_uses, use_count, landing_kind, landing_id) \
                     VALUES (",
                )
                .bind(id)
                .push(", ")
                .bind(&token_hash)
                .push(", ")
                .bind(space_id)
                .push(", ")
                .bind(created_by)
                .push(", ")
                .bind(now)
                .push(", ")
                .bind(expires_at)
                .push(", NULL, ")
                .bind(label.as_deref())
                .push(", ")
                .bind(i64::from(max_uses))
                .push(", 0, ")
                .bind(landing_kind)
                .push(", ")
                .bind(landing_id)
                .push(")");
            exec.execute(insert).await?;
            Ok((
                Some(token),
                HostSpaceInvitation {
                    id,
                    space_id,
                    created_by,
                    created_at: now,
                    expires_at,
                    used_at: None,
                    used_by: None,
                    revoked_at: None,
                    label,
                    max_uses,
                    use_count: 0,
                    recipient: None,
                    declined_at: None,
                    kind: SpaceInvitationKind::Link,
                    landing_kind: landing_kind.map(str::to_owned),
                    landing_id,
                },
            ))
        }
        .await;
        match result {
            Ok(answer) => {
                tx.commit().await?;
                Ok(answer)
            }
            Err(error) => {
                let _ = tx.rollback().await;
                Err(error)
            }
        }
    }

    /// Returns one Space's invitation metadata, newest first. The bearer token
    /// and its hash never leave the database.
    pub async fn list_space_invitations(
        &self,
        space_id: Id,
    ) -> Result<Vec<HostSpaceInvitationSummary>, HostError> {
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let mut q = exec.sql();
        push_select_space_invitations(&mut q);
        q.push(" WHERE space_id = ")
            .bind(space_id)
            .push(" ORDER BY created_at DESC, id");
        let rows = exec.fetch_all(q).await?;
        let now = Timestamp::now().as_microseconds();
        rows.iter()
            .map(space_invitation_from_row)
            .map(|invitation| {
                let invitation = invitation?;
                let status = invitation.status(now);
                Ok(HostSpaceInvitationSummary {
                    id: invitation.id,
                    created_by: invitation.created_by,
                    created_at: invitation.created_at,
                    expires_at: invitation.expires_at,
                    used_at: invitation.used_at,
                    revoked_at: invitation.revoked_at,
                    label: invitation.label,
                    max_uses: invitation.max_uses,
                    use_count: invitation.use_count,
                    status,
                    recipient: invitation.recipient,
                    declined_at: invitation.declined_at,
                    kind: invitation.kind,
                    landing_kind: invitation.landing_kind,
                    landing_id: invitation.landing_id,
                })
            })
            .collect()
    }

    /// Revokes one unused invitation in a Space. Expired invitations may also
    /// be marked revoked; used and already-revoked invitations are refused.
    pub async fn revoke_space_invitation(
        &self,
        space_id: Id,
        invitation_id: Id,
    ) -> Result<bool, HostError> {
        let mut tx = self.begin_write().await?;
        let result = async {
            let mut exec = tx.exec();
            let mut update = exec.sql();
            update
                .push("UPDATE space_invitations SET revoked_at = ")
                .bind(Timestamp::now().as_microseconds())
                .push(" WHERE id = ")
                .bind(invitation_id)
                .push(" AND space_id = ")
                .bind(space_id)
                .push(" AND used_at IS NULL AND revoked_at IS NULL AND declined_at IS NULL");
            if exec.execute(update).await? != 0 {
                return Ok(true);
            }
            let mut exists_q = exec.sql();
            exists_q
                .push("SELECT 1 FROM space_invitations WHERE id = ")
                .bind(invitation_id)
                .push(" AND space_id = ")
                .bind(space_id);
            if exec.fetch_optional(exists_q).await?.is_some() {
                Err(HostError::InvitationNotPending)
            } else {
                Ok(false)
            }
        }
        .await;
        match result {
            Ok(revoked) => {
                tx.commit().await?;
                Ok(revoked)
            }
            Err(error) => {
                let _ = tx.rollback().await;
                Err(error)
            }
        }
    }

    /// Creates one direct Space invitation addressed to a normalized recipient
    /// (an email address or username).
    ///
    /// A direct invitation has no bearer token, admits exactly one Account, and
    /// lives at most once per recipient in a Space. The Space row lock
    /// serializes creation across Host replicas, so the live check between the
    /// lock and the insert cannot race. A replayed `requested_id` returns the
    /// stored row; the same id with different content is refused.
    pub async fn create_direct_space_invitation(
        &self,
        created_by: Id,
        space_id: Id,
        ttl: Duration,
        label: Option<&str>,
        recipient: &str,
        requested_id: Option<Id>,
    ) -> Result<HostSpaceInvitation, HostError> {
        let label = normalize_invitation_label(label)?;
        if recipient.is_empty() {
            return Err(HostError::Invalid(
                "enter a valid recipient for the invitation".to_owned(),
            ));
        }
        let now = Timestamp::now().as_microseconds();
        let mut tx = self.begin_write().await?;
        let result = async {
            let mut exec = tx.exec();
            let mut lock_space = exec.sql();
            lock_space
                .push("SELECT status FROM host_spaces WHERE id = ")
                .bind(space_id)
                .for_update();
            let Some(locked) = exec.fetch_optional(lock_space).await? else {
                return Err(HostError::Invitation("the Space is no longer available"));
            };
            if locked.col_str(0)? != "active" {
                return Err(HostError::Invitation("the Space is no longer available"));
            }
            let mut allowed_q = exec.sql();
            allowed_q
                .push("SELECT 1 FROM host_spaces s WHERE s.id = ")
                .bind(space_id)
                .push(" AND (s.owner_account_id = ")
                .bind(created_by)
                .push(
                    " OR EXISTS (SELECT 1 FROM space_members m WHERE m.space_id = s.id \
                       AND m.account_id = ",
                )
                .bind(created_by)
                .push(" AND m.left_at IS NULL AND m.role IN ('owner', 'admin')))");
            if exec.fetch_optional(allowed_q).await?.is_none() {
                return Err(HostError::Invitation("the Space is no longer available"));
            }
            if let Some(requested_id) = requested_id {
                let mut existing_q = exec.sql();
                push_select_space_invitations(&mut existing_q);
                existing_q.push(" WHERE id = ").bind(requested_id);
                if let Some(row) = exec.fetch_optional(existing_q).await? {
                    let invitation = space_invitation_from_row(&row)?;
                    if invitation.space_id != space_id
                        || invitation.created_by != created_by
                        || invitation.label != label
                        || invitation.kind != SpaceInvitationKind::Direct
                        || invitation.recipient.as_deref() != Some(recipient)
                    {
                        return Err(HostError::Invitation(
                            "the request_id was used for a different invitation",
                        ));
                    }
                    return Ok(invitation);
                }
            }
            let mut member_q = exec.sql();
            member_q
                .push(
                    "SELECT 1 FROM host_accounts a \
                     WHERE (a.email = ",
                )
                .bind(recipient)
                .push(" OR a.username = ")
                .bind(recipient)
                .push(") AND (a.id = (SELECT owner_account_id FROM host_spaces WHERE id = ")
                .bind(space_id)
                .push(") OR EXISTS (SELECT 1 FROM space_members m WHERE m.space_id = ")
                .bind(space_id)
                .push(" AND m.account_id = a.id AND m.left_at IS NULL))");
            if exec.fetch_optional(member_q).await?.is_some() {
                return Err(HostError::RecipientAlreadyMember);
            }
            let mut pending_q = exec.sql();
            pending_q
                .push(
                    "SELECT 1 FROM space_invitations \
                     WHERE space_id = ",
                )
                .bind(space_id)
                .push(" AND recipient_identifier = ")
                .bind(recipient)
                .push(
                    " AND token_hash IS NULL AND used_at IS NULL AND revoked_at IS NULL \
                      AND declined_at IS NULL AND expires_at > ",
                )
                .bind(now)
                .push(" AND (max_uses = 0 OR use_count < max_uses)");
            if exec.fetch_optional(pending_q).await?.is_some() {
                return Err(HostError::InvitationAlreadyPending);
            }
            let mut limit_q = exec.sql();
            limit_q
                .push(
                    "SELECT COUNT(*) FROM space_invitations \
                     WHERE space_id = ",
                )
                .bind(space_id)
                .push(
                    " AND token_hash IS NULL AND used_at IS NULL AND revoked_at IS NULL \
                       AND declined_at IS NULL AND expires_at > ",
                )
                .bind(now)
                .push(" AND (max_uses = 0 OR use_count < max_uses)");
            let pending = exec.fetch_i64(limit_q).await?;
            if pending >= i64::from(MAX_PENDING_DIRECT_INVITATIONS) {
                return Err(HostError::InvitationLimitReached);
            }
            let id = requested_id.unwrap_or_default();
            let expires_at = now
                .checked_add(i64::try_from(ttl.as_micros()).unwrap_or(i64::MAX))
                .ok_or(HostError::Invitation("the invitation lifetime is too long"))?;
            let mut insert = exec.sql();
            insert
                .push(
                    "INSERT INTO space_invitations \
                     (id, token_hash, space_id, created_by, created_at, expires_at, revoked_at, \
                      label, max_uses, use_count, recipient_identifier, declined_at) \
                     VALUES (",
                )
                .bind(id)
                .push(", NULL, ")
                .bind(space_id)
                .push(", ")
                .bind(created_by)
                .push(", ")
                .bind(now)
                .push(", ")
                .bind(expires_at)
                .push(", NULL, ")
                .bind(label.as_deref())
                .push(", 1, 0, ")
                .bind(recipient)
                .push(", NULL)");
            exec.execute(insert).await.map_err(|error| {
                if is_unique_violation(&error) {
                    HostError::InvitationAlreadyPending
                } else {
                    error.into()
                }
            })?;
            Ok(HostSpaceInvitation {
                id,
                space_id,
                created_by,
                created_at: now,
                expires_at,
                used_at: None,
                used_by: None,
                revoked_at: None,
                label,
                max_uses: 1,
                use_count: 0,
                recipient: Some(recipient.to_owned()),
                declined_at: None,
                kind: SpaceInvitationKind::Direct,
                landing_kind: None,
                landing_id: None,
            })
        }
        .await;
        match result {
            Ok(invitation) => {
                tx.commit().await?;
                Ok(invitation)
            }
            Err(error) => {
                let _ = tx.rollback().await;
                Err(error)
            }
        }
    }

    /// Lists the live direct invitations addressed to `recipient`, newest
    /// first, with the Space name and inviter each reveals.
    pub async fn received_space_invitations(
        &self,
        recipient: &str,
        now: i64,
    ) -> Result<Vec<ReceivedSpaceInvitationRow>, HostError> {
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let mut q = exec.sql();
        q.push(
            "SELECT i.id, i.space_id, i.created_by, i.created_at, i.expires_at, i.used_at, \
                    i.used_by, i.revoked_at, i.label, i.max_uses, i.use_count, i.token_hash, \
                    i.recipient_identifier, i.declined_at, i.landing_kind, i.landing_id, \
                    s.name AS space_name, s.address AS space_address, \
                    a.display_name AS inviter_display_name, a.username AS inviter_username, \
                    a.email AS inviter_email \
             FROM space_invitations i \
             JOIN host_spaces s ON s.id = i.space_id AND s.status = 'active' \
             JOIN host_accounts a ON a.id = i.created_by \
             WHERE i.recipient_identifier = ",
        )
        .bind(recipient);
        push_received_invitation_where(&mut q, now);
        q.push(" ORDER BY i.created_at DESC, i.id DESC");
        let rows = exec.fetch_all(q).await?;
        rows.iter()
            .map(received_space_invitation_from_row)
            .collect::<Result<_, _>>()
            .map_err(Into::into)
    }

    /// Counts the live direct invitations addressed to `recipient`.
    pub async fn count_received_space_invitations(
        &self,
        recipient: &str,
        now: i64,
    ) -> Result<u32, HostError> {
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let mut q = exec.sql();
        q.push(
            "SELECT COUNT(*) FROM space_invitations i \
             JOIN host_spaces s ON s.id = i.space_id AND s.status = 'active' \
             WHERE i.recipient_identifier = ",
        )
        .bind(recipient);
        push_received_invitation_where(&mut q, now);
        let count = exec.fetch_i64(q).await?;
        Ok(u32::try_from(count).unwrap_or(0))
    }

    /// Returns one Space invitation without its bearer token, whether it is
    /// unused, used, or expired.
    pub async fn space_invitation(
        &self,
        token: &str,
    ) -> Result<Option<HostSpaceInvitation>, HostError> {
        let token_hash = hash_token(token);
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let mut q = exec.sql();
        push_select_space_invitations(&mut q);
        q.push(" WHERE token_hash = ").bind(&token_hash);
        let row = exec.fetch_optional(q).await?;
        row.as_ref()
            .map(space_invitation_from_row)
            .transpose()
            .map_err(Into::into)
    }

    /// Returns one Space invitation by identifier without its bearer token,
    /// whether it is unused, used, or expired.
    pub async fn space_invitation_by_id(
        &self,
        invitation_id: Id,
    ) -> Result<Option<HostSpaceInvitation>, HostError> {
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let mut q = exec.sql();
        push_select_space_invitations(&mut q);
        q.push(" WHERE id = ").bind(invitation_id);
        let row = exec.fetch_optional(q).await?;
        row.as_ref()
            .map(space_invitation_from_row)
            .transpose()
            .map_err(Into::into)
    }

    /// Returns the stored digest of one invitation's bearer token, if it has
    /// one. A direct invitation has none.
    pub async fn space_invitation_token_hash(
        &self,
        invitation_id: Id,
    ) -> Result<Option<[u8; 32]>, HostError> {
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let mut q = exec.sql();
        q.push("SELECT token_hash FROM space_invitations WHERE id = ")
            .bind(invitation_id);
        let Some(row) = exec.fetch_optional(q).await? else {
            return Ok(None);
        };
        let Some(bytes) = row.get_opt_bytes("token_hash")? else {
            return Ok(None);
        };
        bytes
            .try_into()
            .map(Some)
            .map_err(|_| HostError::Invalid("the invitation token is malformed".to_owned()))
    }

    /// Returns one unused, unexpired invitation to an active Space without
    /// exposing its bearer token.
    pub async fn live_space_invitation(
        &self,
        token: &str,
    ) -> Result<Option<HostSpaceInvitation>, HostError> {
        let token_hash = hash_token(token);
        let now = Timestamp::now().as_microseconds();
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let mut q = exec.sql();
        q.push(
            "SELECT i.id, i.space_id, i.created_by, i.created_at, i.expires_at, i.used_at, \
                    i.used_by, i.revoked_at, i.label, i.max_uses, i.use_count, i.token_hash, \
                    i.recipient_identifier, i.declined_at, i.landing_kind, i.landing_id \
             FROM space_invitations i \
             JOIN host_spaces s ON s.id = i.space_id AND s.status = 'active' \
             WHERE i.token_hash = ",
        )
        .bind(&token_hash)
        .push(
            " AND i.used_at IS NULL AND i.revoked_at IS NULL \
              AND (i.max_uses = 0 OR i.use_count < i.max_uses) AND i.expires_at > ",
        )
        .bind(now);
        let row = exec.fetch_optional(q).await?;
        row.as_ref()
            .map(space_invitation_from_row)
            .transpose()
            .map_err(Into::into)
    }

    /// Returns the Account that consumed one invitation, if any.
    pub async fn space_invitation_used_by(&self, token: &str) -> Result<Option<Id>, HostError> {
        let token_hash = hash_token(token);
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let mut q = exec.sql();
        q.push("SELECT used_by FROM space_invitations WHERE token_hash = ")
            .bind(&token_hash)
            .push(" AND used_at IS NOT NULL");
        let Some(row) = exec.fetch_optional(q).await? else {
            return Ok(None);
        };
        row.col_opt_str(0)?
            .map(|id| {
                id.parse()
                    .map_err(|_| HostError::Invalid("bad account id".to_owned()))
            })
            .transpose()
    }

    /// Returns an invitation's Space, inviter, expiry, and used state without
    /// consuming it or returning its bearer token.
    pub async fn space_invitation_info(
        &self,
        token: &str,
    ) -> Result<Option<SpaceInvitationLookup>, HostError> {
        let token_hash = hash_token(token);
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let mut q = exec.sql();
        q.push(
            "SELECT space_id, created_by, expires_at, used_at, revoked_at \
             FROM space_invitations WHERE token_hash = ",
        )
        .bind(&token_hash)
        .push(" AND revoked_at IS NULL");
        let Some(row) = exec.fetch_optional(q).await? else {
            return Ok(None);
        };
        Ok(Some((
            row.get_id("space_id")?,
            row.get_id("created_by")?,
            row.get_i64("expires_at")?,
            row.get_opt_i64("used_at")?.is_some(),
        )))
    }

    /// Admits an existing Account to a Space and consumes the invitation in
    /// one transaction.
    ///
    /// Returns the invitation after this acceptance and whether it inserted a
    /// new Membership. A plain invitation leaves a live invitation pending
    /// for an existing Member; a landing invitation consumes one use so a
    /// finite link cannot grant unlimited landing authority.
    pub async fn accept_space_invitation(
        &self,
        token: &str,
        account_id: Id,
    ) -> Result<(HostSpaceInvitation, bool), HostError> {
        let accepted = self
            .accept_space_invitation_outcome(token, account_id)
            .await?;
        Ok((accepted.invitation, accepted.inserted))
    }

    /// Accepts one invitation link and reports whether its landing target
    /// must be applied now.
    pub(crate) async fn accept_space_invitation_outcome(
        &self,
        token: &str,
        account_id: Id,
    ) -> Result<AcceptedSpaceInvitation, HostError> {
        self.accept_space_invitation_ref(
            SpaceInvitationRef::TokenHash(hash_token(token)),
            account_id,
        )
        .await
    }

    /// Admits an existing Account to the Space of the invitation with this
    /// identifier, applying the checks and consumption of
    /// [`Self::accept_space_invitation`].
    pub async fn accept_space_invitation_by_id(
        &self,
        invitation_id: Id,
        account_id: Id,
    ) -> Result<(HostSpaceInvitation, bool), HostError> {
        let accepted = self
            .accept_space_invitation_by_id_outcome(invitation_id, account_id)
            .await?;
        Ok((accepted.invitation, accepted.inserted))
    }

    /// Accepts one invitation by identifier and reports whether its landing
    /// target must be applied now.
    pub(crate) async fn accept_space_invitation_by_id_outcome(
        &self,
        invitation_id: Id,
        account_id: Id,
    ) -> Result<AcceptedSpaceInvitation, HostError> {
        self.accept_space_invitation_ref(SpaceInvitationRef::Id(invitation_id), account_id)
            .await
    }

    async fn accept_space_invitation_ref(
        &self,
        key: SpaceInvitationRef,
        account_id: Id,
    ) -> Result<AcceptedSpaceInvitation, HostError> {
        let mut tx = self.begin_write().await?;
        let now = Timestamp::now().as_microseconds();
        let result = async {
            let mut exec = tx.exec();
            let mut inv_q = exec.sql();
            push_select_space_invitations(&mut inv_q);
            push_space_invitation_where(&mut inv_q, &key);
            // Only a bearer-link invitation is consumed through a token or the
            // Desktop handoff; a direct invitation is accepted from its
            // recipient's inbox, where the recipient is checked.
            inv_q.push(" AND token_hash IS NOT NULL").for_update();
            let row = exec
                .fetch_optional(inv_q)
                .await?
                .ok_or(HostError::Invitation(
                    "the invitation is not valid or has expired",
                ))?;
            let mut invitation = space_invitation_from_row(&row)?;
            if invitation.revoked_at.is_some() || invitation.declined_at.is_some() {
                return Err(HostError::Invitation(
                    "the invitation is not valid or has expired",
                ));
            }
            let mut space_q = exec.sql();
            space_q
                .push("SELECT status FROM host_spaces WHERE id = ")
                .bind(invitation.space_id)
                .push(" AND status = 'active'");
            if exec.fetch_optional(space_q).await?.is_none() {
                return Err(HostError::Invitation("the Space is no longer available"));
            }
            let mut account_q = exec.sql();
            account_q
                .push("SELECT 1 FROM host_accounts WHERE id = ")
                .bind(account_id)
                .push(" AND status = 'active'");
            if exec.fetch_optional(account_q).await?.is_none() {
                return Err(HostError::Invitation("the Account is no longer available"));
            }
            let member = space_membership_in(&mut exec, invitation.space_id, account_id).await?;
            if invitation.expires_at <= now {
                return Err(HostError::Invitation(
                    "the invitation is not valid or has expired",
                ));
            }
            let has_landing = invitation.landing_kind.is_some();
            if invitation.is_exhausted() {
                if invitation.used_by == Some(account_id) && member.is_some() {
                    return Ok(AcceptedSpaceInvitation {
                        invitation,
                        inserted: false,
                        apply_landing: has_landing,
                    });
                }
                return Err(HostError::Invitation(
                    "the invitation is not valid or has expired",
                ));
            }
            if member.is_some() {
                if !has_landing {
                    return Ok(AcceptedSpaceInvitation {
                        invitation,
                        inserted: false,
                        apply_landing: false,
                    });
                }
                // An existing Member redeeming a live landing invitation
                // consumes one use exactly like a joining Member, so a
                // finite link cannot grant unlimited landing authority.
                consume_space_invitation_in(&mut exec, &key, account_id, now, &mut invitation)
                    .await?;
                return Ok(AcceptedSpaceInvitation {
                    invitation,
                    inserted: false,
                    apply_landing: true,
                });
            }
            let mut prev_q = exec.sql();
            prev_q
                .push(
                    "SELECT left_at, cleanup_completed_at FROM space_members \
                     WHERE space_id = ",
                )
                .bind(invitation.space_id)
                .push(" AND account_id = ")
                .bind(account_id);
            if let Some(prev) = exec.fetch_optional(prev_q).await? {
                let left_at = prev.get_opt_i64("left_at")?;
                let cleaned = prev.get_opt_i64("cleanup_completed_at")?;
                if left_at.is_some() && cleaned.is_none() {
                    return Err(HostError::MembershipCleanupPending);
                }
                if left_at.is_some_and(|left_at| invitation.created_at <= left_at) {
                    return Err(HostError::Invitation(
                        "the invitation is not valid or has expired",
                    ));
                }
            }
            let subject = self.subject_for(invitation.space_id, account_id);
            let mut upsert = exec.sql();
            upsert
                .insert_unscoped("space_members")
                .col("space_id", invitation.space_id)
                .col("account_id", account_id)
                .col("role", "member")
                .col("created_at", now)
                .col("subject", subject.as_deref())
                .finish()
                .push(
                    " ON CONFLICT(space_id, account_id) DO UPDATE SET \
                      role = 'member', created_at = excluded.created_at, \
                      left_at = NULL, cleanup_completed_at = NULL, \
                      subject = COALESCE(excluded.subject, space_members.subject)",
                );
            exec.execute(upsert).await?;
            consume_space_invitation_in(&mut exec, &key, account_id, now, &mut invitation).await?;
            Ok(AcceptedSpaceInvitation {
                invitation,
                inserted: true,
                apply_landing: has_landing,
            })
        }
        .await;
        match result {
            Ok(answer) => {
                tx.commit().await?;
                Ok(answer)
            }
            Err(error) => {
                let _ = tx.rollback().await;
                Err(error)
            }
        }
    }

    /// Accepts one direct Space invitation addressed to `recipient`.
    ///
    /// Runs in one transaction: the invitation row is locked, matched against
    /// its recipient, and consumed; a missing Membership is inserted as
    /// `member`. Its Space must be active. The Account that already consumed
    /// the invitation may retry, which returns without another Membership
    /// write. Concurrent accepts serialize on the invitation row and its
    /// conditional update, so only one consumes it.
    pub async fn accept_received_space_invitation(
        &self,
        invitation_id: Id,
        account_id: Id,
        recipient: &str,
    ) -> Result<(HostSpaceInvitation, bool), HostError> {
        let mut tx = self.begin_write().await?;
        let now = Timestamp::now().as_microseconds();
        let result = async {
            let mut exec = tx.exec();
            let mut inv_q = exec.sql();
            push_select_space_invitations(&mut inv_q);
            inv_q
                .push(" WHERE id = ")
                .bind(invitation_id)
                .push(" AND recipient_identifier = ")
                .bind(recipient)
                .for_update();
            let row = exec
                .fetch_optional(inv_q)
                .await?
                .ok_or(HostError::Invitation(
                    "the invitation is not valid or has expired",
                ))?;
            let mut invitation = space_invitation_from_row(&row)?;
            if invitation.kind != SpaceInvitationKind::Direct {
                return Err(HostError::Invitation(
                    "the invitation is not valid or has expired",
                ));
            }
            if invitation.revoked_at.is_some() || invitation.declined_at.is_some() {
                return Err(HostError::InvitationNotPending);
            }
            let mut space_q = exec.sql();
            space_q
                .push("SELECT status FROM host_spaces WHERE id = ")
                .bind(invitation.space_id)
                .push(" AND status = 'active'");
            if exec.fetch_optional(space_q).await?.is_none() {
                return Err(HostError::Invitation("no such Space"));
            }
            let mut account_q = exec.sql();
            account_q
                .push("SELECT 1 FROM host_accounts WHERE id = ")
                .bind(account_id)
                .push(" AND status = 'active'");
            if exec.fetch_optional(account_q).await?.is_none() {
                return Err(HostError::Invitation("the Account is no longer available"));
            }
            let member = space_membership_in(&mut exec, invitation.space_id, account_id).await?;
            if invitation.used_at.is_some() {
                if invitation.used_by == Some(account_id) && member.is_some() {
                    return Ok((invitation, false));
                }
                return Err(HostError::InvitationNotPending);
            }
            if invitation.expires_at <= now {
                return Err(HostError::InvitationNotPending);
            }
            let inserted = if member.is_some() {
                false
            } else {
                let mut prev_q = exec.sql();
                prev_q
                    .push(
                        "SELECT left_at, cleanup_completed_at FROM space_members \
                         WHERE space_id = ",
                    )
                    .bind(invitation.space_id)
                    .push(" AND account_id = ")
                    .bind(account_id);
                if let Some(prev) = exec.fetch_optional(prev_q).await? {
                    let left_at = prev.get_opt_i64("left_at")?;
                    let cleaned = prev.get_opt_i64("cleanup_completed_at")?;
                    if left_at.is_some() && cleaned.is_none() {
                        return Err(HostError::MembershipCleanupPending);
                    }
                    if left_at.is_some_and(|left_at| invitation.created_at <= left_at) {
                        return Err(HostError::Invitation(
                            "the invitation is not valid or has expired",
                        ));
                    }
                }
                let subject = self.subject_for(invitation.space_id, account_id);
                let mut upsert = exec.sql();
                upsert
                    .insert_unscoped("space_members")
                    .col("space_id", invitation.space_id)
                    .col("account_id", account_id)
                    .col("role", "member")
                    .col("created_at", now)
                    .col("subject", subject.as_deref())
                    .finish()
                    .push(
                        " ON CONFLICT(space_id, account_id) DO UPDATE SET \
                          role = 'member', created_at = excluded.created_at, \
                          left_at = NULL, cleanup_completed_at = NULL, \
                          subject = COALESCE(excluded.subject, space_members.subject)",
                    );
                exec.execute(upsert).await?;
                true
            };
            let mut consume = exec.sql();
            consume
                .push("UPDATE space_invitations SET used_at = ")
                .bind(now)
                .push(", used_by = ")
                .bind(account_id)
                .push(", use_count = 1 WHERE id = ")
                .bind(invitation.id)
                .push(
                    " AND token_hash IS NULL AND used_at IS NULL \
                        AND revoked_at IS NULL AND declined_at IS NULL",
                );
            if exec.execute(consume).await? == 0 {
                return Err(HostError::InvitationNotPending);
            }
            invitation.used_at = Some(now);
            invitation.used_by = Some(account_id);
            invitation.use_count = 1;
            Ok((invitation, inserted))
        }
        .await;
        match result {
            Ok(answer) => {
                tx.commit().await?;
                Ok(answer)
            }
            Err(error) => {
                let _ = tx.rollback().await;
                Err(error)
            }
        }
    }

    /// Declines one direct Space invitation addressed to `recipient`.
    ///
    /// Declining an already-declined invitation succeeds; a used, revoked, or
    /// expired invitation is no longer pending and is refused with
    /// [`HostError::InvitationNotPending`]. An unknown invitation, or one
    /// addressed to someone else, is reported as invalid.
    pub async fn decline_received_space_invitation(
        &self,
        invitation_id: Id,
        account_id: Id,
        recipient: &str,
    ) -> Result<(), HostError> {
        let mut tx = self.begin_write().await?;
        let now = Timestamp::now().as_microseconds();
        let result = async {
            let mut exec = tx.exec();
            let mut inv_q = exec.sql();
            push_select_space_invitations(&mut inv_q);
            inv_q
                .push(" WHERE id = ")
                .bind(invitation_id)
                .push(" AND recipient_identifier = ")
                .bind(recipient)
                .for_update();
            let row = exec
                .fetch_optional(inv_q)
                .await?
                .ok_or(HostError::Invitation(
                    "the invitation is not valid or has expired",
                ))?;
            let invitation = space_invitation_from_row(&row)?;
            if invitation.kind != SpaceInvitationKind::Direct {
                return Err(HostError::Invitation(
                    "the invitation is not valid or has expired",
                ));
            }
            let mut space_q = exec.sql();
            space_q
                .push("SELECT status FROM host_spaces WHERE id = ")
                .bind(invitation.space_id)
                .push(" AND status = 'active'");
            if exec.fetch_optional(space_q).await?.is_none() {
                return Err(HostError::Invitation("no such Space"));
            }
            let mut account_q = exec.sql();
            account_q
                .push("SELECT 1 FROM host_accounts WHERE id = ")
                .bind(account_id)
                .push(" AND status = 'active'");
            if exec.fetch_optional(account_q).await?.is_none() {
                return Err(HostError::Invitation("the Account is no longer available"));
            }
            if invitation.declined_at.is_some() {
                return Ok(());
            }
            if invitation.used_at.is_some() || invitation.revoked_at.is_some() {
                return Err(HostError::InvitationNotPending);
            }
            if invitation.expires_at <= now {
                return Err(HostError::InvitationNotPending);
            }
            let mut update = exec.sql();
            update
                .push("UPDATE space_invitations SET declined_at = ")
                .bind(now)
                .push(" WHERE id = ")
                .bind(invitation_id)
                .push(
                    " AND token_hash IS NULL AND used_at IS NULL \
                      AND revoked_at IS NULL AND declined_at IS NULL",
                );
            if exec.execute(update).await? == 0 {
                return Err(HostError::InvitationNotPending);
            }
            Ok(())
        }
        .await;
        match result {
            Ok(()) => {
                tx.commit().await?;
                Ok(())
            }
            Err(error) => {
                let _ = tx.rollback().await;
                Err(error)
            }
        }
    }

    /// Creates an Account, Membership, and root Session from one Space
    /// invitation in a single write transaction. The email code is spent in
    /// the same transaction, so any later failure restores it unchanged.
    #[allow(clippy::too_many_arguments)]
    pub async fn register_space_account(
        &self,
        token: &str,
        email: &str,
        display_name: &str,
        password_hash: &str,
        session_hash: &[u8; 32],
        email_code: Option<&str>,
        require_code: bool,
        identity: Option<(&str, &str)>,
    ) -> Result<(HostAccount, HostSession, Id), HostError> {
        self.register_space_account_with_identity(
            token,
            Some(email),
            None,
            display_name,
            password_hash,
            session_hash,
            email_code,
            require_code,
            identity,
        )
        .await
    }

    /// Creates a Local Account, Membership, and root Session from one Space
    /// invitation in a single write transaction.
    pub async fn register_local_space_account(
        &self,
        token: &str,
        username: &str,
        display_name: &str,
        password_hash: &str,
        session_hash: &[u8; 32],
    ) -> Result<(HostAccount, HostSession, Id), HostError> {
        self.register_space_account_with_identity(
            token,
            None,
            Some(username),
            display_name,
            password_hash,
            session_hash,
            None,
            false,
            None,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn register_space_account_with_identity(
        &self,
        token: &str,
        email: Option<&str>,
        username: Option<&str>,
        display_name: &str,
        password_hash: &str,
        session_hash: &[u8; 32],
        email_code: Option<&str>,
        require_code: bool,
        identity: Option<(&str, &str)>,
    ) -> Result<(HostAccount, HostSession, Id), HostError> {
        let email = email.map(normalize_email).transpose()?;
        let username = username.map(normalize_username).transpose()?;
        if email.is_some() {
            Self::validate_signup(email.as_deref().unwrap_or_default(), display_name)?;
        } else {
            Self::validate_local_signup(username.as_deref().unwrap_or_default(), display_name)?;
        }
        let display_name = display_name.trim();
        let token_hash = hash_token(token);
        // Only a present address can be verified: an email-less Account starts
        // unverified even when created through an identity provider.
        let email_verified_row = email.is_some() && (require_code || identity.is_some());
        let id = Id::new();
        let session_id = Id::new();
        let mut tx = self.begin_write().await?;
        let now = Timestamp::now().as_microseconds();
        let result = async {
            let mut exec = tx.exec();
            let mut inv_q = exec.sql();
            push_select_space_invitations(&mut inv_q);
            inv_q
                .push(" WHERE token_hash = ")
                .bind(&token_hash)
                .for_update();
            let row = exec
                .fetch_optional(inv_q)
                .await?
                .ok_or(HostError::Invitation(
                    "the invitation is not valid or has expired",
                ))?;
            let invitation = space_invitation_from_row(&row)?;
            if invitation.revoked_at.is_some() {
                return Err(HostError::Invitation(
                    "the invitation is not valid or has expired",
                ));
            }
            let mut space_q = exec.sql();
            space_q
                .push("SELECT status FROM host_spaces WHERE id = ")
                .bind(invitation.space_id)
                .push(" AND status = 'active'");
            if exec.fetch_optional(space_q).await?.is_none() {
                return Err(HostError::Invitation("the Space is no longer available"));
            }
            if invitation.is_exhausted() || invitation.expires_at <= now {
                return Err(HostError::Invitation(
                    "the invitation is not valid or has expired",
                ));
            }
            if let Some(email) = &email {
                let mut email_q = exec.sql();
                email_q
                    .push("SELECT 1 FROM host_accounts WHERE email = ")
                    .bind(email.as_str());
                if exec.fetch_optional(email_q).await?.is_some() {
                    return Err(HostError::AccountExists);
                }
            }
            if let Some(username) = &username {
                let mut user_q = exec.sql();
                user_q
                    .push("SELECT 1 FROM host_accounts WHERE ")
                    .lower_username("username")
                    .push(" = ")
                    .bind(username.as_str());
                if exec.fetch_optional(user_q).await?.is_some() {
                    return Err(HostError::UsernameTaken);
                }
            }
            if require_code
                && let Some(email) = &email
                && !crate::store::accounts::verify_code_tx(
                    &mut exec,
                    &space_invitation_code_purpose(invitation.id),
                    email,
                    email_code.unwrap_or_default(),
                    now,
                )
                .await?
            {
                return Err(HostError::Invalid(
                    "the email code is not valid or has expired".to_owned(),
                ));
            }
            let mut insert_account = exec.sql();
            insert_account
                .insert_unscoped("host_accounts")
                .col("id", id)
                .col("email", email.as_deref())
                .col("username", username.as_deref())
                .col("display_name", display_name)
                .col("password_hash", password_hash)
                .col("is_operator", 0_i64)
                .col("space_quota", 0_i64)
                // An identity provider proved this address, so the Account that
                // joins through one starts verified even though no Email code was
                // mailed.
                .col_flag("email_verified", email_verified_row)
                .col("created_at", now)
                .finish();
            if let Err(error) = exec.execute(insert_account).await {
                if is_unique_violation(&error) {
                    return Err(if username.is_some() {
                        HostError::UsernameTaken
                    } else {
                        HostError::AccountExists
                    });
                }
                return Err(error.into());
            }
            crate::store::accounts::link_registered_identity(
                &mut exec,
                id,
                identity,
                email.as_deref(),
                now,
            )
            .await?;
            let subject = self.subject_for(invitation.space_id, id);
            let mut insert_member = exec.sql();
            insert_member
                .insert_unscoped("space_members")
                .col("space_id", invitation.space_id)
                .col("account_id", id)
                .col("role", "member")
                .col("created_at", now)
                .col("subject", subject.as_deref())
                .finish();
            exec.execute(insert_member).await?;

            let mut consume = exec.sql();
            consume
                .push(
                    "UPDATE space_invitations \
                     SET use_count = use_count + 1, \
                         used_at = CASE WHEN max_uses > 0 AND use_count + 1 >= max_uses THEN ",
                )
                .bind(now)
                .push(
                    " ELSE used_at END, \
                         used_by = CASE WHEN max_uses > 0 AND use_count + 1 >= max_uses THEN ",
                )
                .bind(id)
                .push(" ELSE used_by END WHERE token_hash = ")
                .bind(&token_hash)
                .push(
                    " AND used_at IS NULL AND revoked_at IS NULL \
                      AND (max_uses = 0 OR use_count < max_uses) AND expires_at > ",
                )
                .bind(now);
            if exec.execute(consume).await? == 0 {
                return Err(HostError::Invitation(
                    "the invitation is not valid or has expired",
                ));
            }
            let mut insert_session = exec.sql();
            insert_session
                .insert_unscoped("host_sessions")
                .col("id", session_id)
                .col("token_hash", session_hash)
                .col("account_id", id)
                .col("kind", "space-invitation")
                .col("name", "Space invitation")
                .col("created_at", now)
                .col("last_seen", now)
                .finish();
            exec.execute(insert_session).await?;

            Ok((
                HostAccount {
                    id,
                    email,
                    username,
                    email_verified: email_verified_row,
                    display_name: display_name.to_owned(),
                    is_operator: false,
                    space_quota: 0,
                    status: "active".to_owned(),
                    created_at: now,
                },
                HostSession {
                    id: session_id,
                    account_id: id,
                    kind: "space-invitation".to_owned(),
                    name: "Space invitation".to_owned(),
                    passkey_id: None,
                    created_at: now,
                    last_seen: now,
                },
                invitation.space_id,
            ))
        }
        .await;
        match result {
            Ok(answer) => {
                tx.commit().await?;
                Ok(answer)
            }
            Err(error) => {
                let _ = tx.rollback().await;
                Err(error)
            }
        }
    }
}

#[cfg(any(test, feature = "test-support"))]
impl HostStore {
    /// Writes a recipient identifier onto an existing link invitation so the
    /// contract tests can prove the received inbox ignores bearer-token rows.
    pub async fn set_space_invitation_recipient_for_test(
        &self,
        invitation_id: Id,
        recipient: &str,
    ) -> Result<(), HostError> {
        let mut tx = self.begin_write().await?;
        let mut exec = tx.exec();
        let mut q = exec.sql();
        q.push("UPDATE space_invitations SET recipient_identifier = ")
            .bind(recipient)
            .push(" WHERE id = ")
            .bind(invitation_id);
        exec.execute(q).await?;
        tx.commit().await?;
        Ok(())
    }

    /// Sets a link invitation's expiry so tests can expire a consumed link
    /// without waiting for real time.
    /// Sets a link invitation's expiry so tests can expire a consumed link
    /// without waiting for real time.
    pub async fn set_space_invitation_expiry_for_test(
        &self,
        invitation_id: Id,
        expires_at: i64,
    ) -> Result<(), HostError> {
        let mut tx = self.begin_write().await?;
        let mut exec = tx.exec();
        let mut q = exec.sql();
        q.push("UPDATE space_invitations SET expires_at = ")
            .bind(expires_at)
            .push(" WHERE id = ")
            .bind(invitation_id);
        exec.execute(q).await?;
        tx.commit().await?;
        Ok(())
    }
}
