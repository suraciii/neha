//! Invitation creation, pending lists, revocation, and notification recovery.

use crate::postgres::{space_query, space_query_scalar};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use neha::id::Id;
use neha::time::Timestamp;
use rand::Rng as _;
use serde_json::Value;
use sqlx::Row;

use super::{
    IdentityError, PostgresIdentity, digest, finish_transaction, now, record_command_answer,
    recorded_identity_command,
};

/// How long an invitation link stays usable, in seconds.
pub const INVITATION_TTL_SECS: i64 = 7 * 24 * 60 * 60;

/// The longest label an invitation accepts.
pub const MAX_INVITATION_LABEL_CHARS: usize = 64;

/// An invitation an Admin made, as the pending list shows it.
pub use crate::identity::sqlite::invitations::Invitation;

impl PostgresIdentity {
    /// Makes an invitation link and returns it with the secret it carries.
    ///
    /// The invitation takes the given identifier, so a repeated call answers
    /// that same invitation and makes nothing new. The secret is returned
    /// once: the Space keeps only its digest.
    pub async fn create_invitation(
        &self,
        id: Id,
        created_by: Id,
    ) -> Result<(Invitation, Option<String>), IdentityError> {
        self.create_invitation_at(id, now(), created_by, "").await
    }

    /// Makes an invitation link at an explicit instant.
    pub(super) async fn create_invitation_at(
        &self,
        id: Id,
        created_at: i64,
        created_by: Id,
        label: &str,
    ) -> Result<(Invitation, Option<String>), IdentityError> {
        let (_identity_permit, mut transaction) = self.begin_permitted().await?;
        let result = async {
            if let Some(invitation) =
                existing_invitation(&mut transaction, self.space_id, id, created_by).await?
            {
                return Ok((invitation, None));
            }

            let (invitation, secret) = insert_invitation(
                &mut transaction,
                self.space_id,
                id,
                created_at,
                created_by,
                label,
            )
            .await?;

            Ok((invitation, Some(secret)))
        }
        .await;

        finish_transaction(transaction, result).await
    }

    /// Makes an invitation for one command, recording its answer in the same
    /// transaction.
    ///
    /// A crash either leaves both the invitation and the command's answer or
    /// neither, so a retry never makes a second invitation, and it never
    /// hands the secret out twice. A new invitation leaves every pending one
    /// in place: each admits one User on its own.
    ///
    /// The recorded answer and the caller's authority are checked before the
    /// label, so a command identifier held by another account, or reused for
    /// another request, answers the same refusal whatever label it carries.
    pub async fn create_invitation_for_command(
        &self,
        command: Id,
        fingerprint: &str,
        created_by: Id,
        administers: bool,
        label: &str,
    ) -> Result<InvitationCreated, IdentityError> {
        let created_at = now();
        let (_identity_permit, mut transaction) = self.begin_permitted().await?;
        let result = async {
            if let Some(answer) = recorded_identity_command(
                &mut transaction,
                self.space_id,
                command,
                fingerprint,
                created_by,
            )
            .await?
            {
                let notice = notice_for(&mut transaction, self.space_id, command).await?;
                return Ok(InvitationCreated::Recorded { answer, notice });
            }
            if !administers {
                return Err(IdentityError::Forbidden);
            }
            let label = validate_label(label)?;

            let (invitation, secret) = insert_invitation(
                &mut transaction,
                self.space_id,
                command,
                created_at,
                created_by,
                &label,
            )
            .await?;
            let answer = invitation_created_answer(&invitation, created_by)?;
            record_command_answer(
                &mut transaction,
                self.space_id,
                command,
                fingerprint,
                &answer,
            )
            .await?;
            let notice =
                record_notice(&mut transaction, self.space_id, command, created_by).await?;

            Ok(InvitationCreated::Made {
                invitation,
                secret,
                answer,
                notice,
            })
        }
        .await;

        finish_transaction(transaction, result).await
    }

    /// Returns the invitations that still admit one User, oldest first.
    pub async fn invitations(&self) -> Result<Vec<Invitation>, IdentityError> {
        let rows = space_query(
            self.space_id,
            "SELECT id, label, created_at, expires_at FROM invitations \
             WHERE claimed_by IS NULL AND expires_at > ? \
             ORDER BY created_at ASC, id ASC",
        )
        .bind(now())
        .fetch_all(&self.pool)
        .await?;

        rows.iter()
            .map(|row| -> Result<Invitation, IdentityError> {
                let id: String = row.try_get("id")?;
                Ok(Invitation {
                    id: id.parse().map_err(|_| IdentityError::Corrupt)?,
                    label: row.try_get("label")?,
                    created_at: row.try_get("created_at")?,
                    expires_at: row.try_get("expires_at")?,
                })
            })
            .collect()
    }

    /// Revokes a pending invitation. Returns whether one was revoked.
    ///
    /// An invitation a join is already claiming stays: the join owns it until
    /// it finishes or the start-up repair releases it.
    pub async fn revoke_invitation(&self, invitation: Id) -> Result<bool, IdentityError> {
        let deleted = self
            .execute_write(
                space_query(
                    self.space_id,
                    "DELETE FROM invitations WHERE id = ? AND claimed_by IS NULL",
                )
                .bind(invitation.to_string()),
            )
            .await?;

        Ok(deleted.rows_affected() > 0)
    }

    /// Revokes a pending invitation for one command, recording its answer in
    /// the same transaction.
    ///
    /// A crash either leaves the invitation revoked with its answer recorded
    /// or leaves both, so a retry answers from the record or finds the
    /// invitation already gone rather than inventing a success. The other
    /// pending invitations stay.
    ///
    /// The recorded answer's account and the caller's authority are checked
    /// before anything else, so another account's command identifier answers
    /// the same refusal whatever it carries.
    pub async fn revoke_invitation_for_command(
        &self,
        command: Id,
        fingerprint: &str,
        created_by: Id,
        invitation: Id,
        administers: bool,
    ) -> Result<InvitationRevoked, IdentityError> {
        let (_identity_permit, mut transaction) = self.begin_permitted().await?;
        let result = async {
            if let Some(answer) = recorded_identity_command(
                &mut transaction,
                self.space_id,
                command,
                fingerprint,
                created_by,
            )
            .await?
            {
                let notice = notice_for(&mut transaction, self.space_id, command).await?;
                return Ok(InvitationRevoked::Recorded { answer, notice });
            }
            if !administers {
                return Err(IdentityError::Forbidden);
            }

            let deleted = space_query(
                self.space_id,
                "DELETE FROM invitations WHERE id = ? AND claimed_by IS NULL",
            )
            .bind(invitation.to_string())
            .execute(&mut *transaction)
            .await?;
            if deleted.rows_affected() == 0 {
                return Ok(InvitationRevoked::Absent);
            }
            let answer = serde_json::json!({
                "user": created_by.to_string(),
                "invitation": invitation.to_string(),
                "revoked": true,
            });
            record_command_answer(
                &mut transaction,
                self.space_id,
                command,
                fingerprint,
                &answer,
            )
            .await?;
            let notice =
                record_notice(&mut transaction, self.space_id, command, created_by).await?;

            Ok(InvitationRevoked::Revoked { answer, notice })
        }
        .await;

        finish_transaction(transaction, result).await
    }

    /// Returns the notices a change still owes, with their author.
    ///
    /// A start replays them, so a crash between a change's transaction and its
    /// event's append loses no notification.
    pub async fn pending_notices(&self) -> Result<Vec<(Id, Id, Id)>, IdentityError> {
        let rows = space_query(
            self.space_id,
            "SELECT command_id, event_command, author FROM invitation_notices \
             ORDER BY created_at ASC, command_id ASC",
        )
        .fetch_all(&self.pool)
        .await?;

        rows.iter()
            .map(|row| -> Result<(Id, Id, Id), IdentityError> {
                let command: String = row.try_get("command_id")?;
                let event_command: String = row.try_get("event_command")?;
                let author: String = row.try_get("author")?;
                let parse = |text: &str| text.parse::<Id>().map_err(|_| IdentityError::Corrupt);

                Ok((parse(&command)?, parse(&event_command)?, parse(&author)?))
            })
            .collect()
    }

    /// Forgets a notice whose event the record now holds.
    pub async fn clear_notice(&self, command: Id) -> Result<(), IdentityError> {
        self.execute_write(
            space_query(
                self.space_id,
                "DELETE FROM invitation_notices WHERE command_id = ?",
            )
            .bind(command.to_string()),
        )
        .await?;

        Ok(())
    }
}

/// What a create-invitation command left behind.
pub use crate::identity::sqlite::invitations::InvitationCreated;

/// What a revoke-invitation command left behind.
pub use crate::identity::sqlite::invitations::InvitationRevoked;

/// Returns the invitation a repeated create names, if it exists.
async fn existing_invitation(
    connection: &mut sqlx::PgConnection,
    space_id: Id,
    id: Id,
    created_by: Id,
) -> Result<Option<Invitation>, IdentityError> {
    let row = space_query(
        space_id,
        "SELECT created_by, created_at, expires_at, label FROM invitations WHERE id = ?",
    )
    .bind(id.to_string())
    .fetch_optional(&mut *connection)
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    let owner: String = row.try_get("created_by")?;
    if owner != created_by.to_string() {
        return Err(IdentityError::Corrupt);
    }

    Ok(Some(Invitation {
        id,
        label: row.try_get("label")?,
        created_at: row.try_get("created_at")?,
        expires_at: row.try_get("expires_at")?,
    }))
}

/// Inserts an invitation that takes the command's identifier, and returns it
/// with its secret. Every pending invitation stays: each admits one User.
async fn insert_invitation(
    connection: &mut sqlx::PgConnection,
    space_id: Id,
    id: Id,
    created_at: i64,
    created_by: Id,
    label: &str,
) -> Result<(Invitation, String), IdentityError> {
    let mut bytes = [0_u8; 32];
    rand::rng().fill_bytes(&mut bytes);
    let secret = URL_SAFE_NO_PAD.encode(bytes);
    let secret_hash = digest(&secret);
    let expires_at = created_at.saturating_add(INVITATION_TTL_SECS.saturating_mul(1_000_000));

    space_query(
        space_id,
        "INSERT INTO invitations (id, secret_hash, created_by, created_at, expires_at, label) \
         VALUES (?, ?, ?, ?, ?, ?)",
    )
    .bind(id.to_string())
    .bind(secret_hash.as_slice())
    .bind(created_by.to_string())
    .bind(created_at)
    .bind(expires_at)
    .bind(label)
    .execute(&mut *connection)
    .await?;

    Ok((
        Invitation {
            id,
            label: label.to_owned(),
            created_at,
            expires_at,
        },
        secret,
    ))
}

/// Trims an invitation's label and checks its length.
fn validate_label(label: &str) -> Result<String, IdentityError> {
    let trimmed = label.trim();
    if trimmed.chars().count() > MAX_INVITATION_LABEL_CHARS || trimmed.chars().any(is_unprintable) {
        return Err(IdentityError::InvalidLabel);
    }

    Ok(trimmed.to_owned())
}

/// Whether a character has no glyph a list can show: a control code, or a
/// format character that reorders or hides what follows it.
fn is_unprintable(character: char) -> bool {
    character.is_control()
        || matches!(
            character,
            '\u{200B}'..='\u{200F}'
                | '\u{202A}'..='\u{202E}'
                | '\u{2060}'..='\u{2064}'
                | '\u{2066}'..='\u{2069}'
                | '\u{FEFF}'
        )
}

/// The answer a create-invitation command records: the invitation and its
/// maker, never the secret.
fn invitation_created_answer(
    invitation: &Invitation,
    created_by: Id,
) -> Result<Value, IdentityError> {
    let created_at =
        Timestamp::from_microseconds(invitation.created_at).ok_or(IdentityError::Corrupt)?;
    let expires_at =
        Timestamp::from_microseconds(invitation.expires_at).ok_or(IdentityError::Corrupt)?;
    let view = crate::state::InvitationView {
        id: invitation.id,
        label: invitation.label.clone(),
        created_at,
        expires_at,
    };

    serde_json::to_value(serde_json::json!({
        "user": created_by.to_string(),
        "invitation": view,
    }))
    .map_err(|_| IdentityError::Corrupt)
}

/// Returns the event command a change still owes, if it was not appended.
async fn notice_for(
    connection: &mut sqlx::PgConnection,
    space_id: Id,
    command: Id,
) -> Result<Option<Id>, IdentityError> {
    let row: Option<String> = space_query_scalar(
        space_id,
        "SELECT event_command FROM invitation_notices WHERE command_id = ?",
    )
    .bind(command.to_string())
    .fetch_optional(&mut *connection)
    .await?;

    row.map(|text| text.parse().map_err(|_| IdentityError::Corrupt))
        .transpose()
}

/// Records the event a change owes in the transaction that made the change.
///
/// The event command is chosen here, so an append that a crash interrupted can
/// be retried with the same identifier and answers its earlier events.
async fn record_notice(
    connection: &mut sqlx::PgConnection,
    space_id: Id,
    command: Id,
    created_by: Id,
) -> Result<Id, IdentityError> {
    let event_command = Id::new();
    space_query(
        space_id,
        "INSERT INTO invitation_notices (command_id, event_command, author, created_at) \
         VALUES (?, ?, ?, ?)",
    )
    .bind(command.to_string())
    .bind(event_command.to_string())
    .bind(created_by.to_string())
    .bind(now())
    .execute(&mut *connection)
    .await?;

    Ok(event_command)
}
