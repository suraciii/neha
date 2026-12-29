//! What every command must settle before its handler runs.
//!
//! Every command admits its acting Member, seals a stable fingerprint (keyed
//! for secret-bearing commands), and lets the Record decide the role because a
//! role change writes the Record and Membership row separately.

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as BASE64_URL_SAFE_NO_PAD;
use neha::id::Id;
use neha::surface::CommandCall;
use sha2::{Digest, Sha256};

use crate::error::ApiError;
use crate::identity::Account;
use crate::secrets::Secrets;

use super::CommandContext;
use super::context::env::MemberEnv;

/// Admits a command through the first layer.
///
/// `check_member` is true for every command-surface caller, so the gate checks
/// the acting Member. Only a caller that already verified Membership — or a
/// unit test of the skip — passes false; the error texts are the command
/// surface's own refusal.
pub(crate) async fn admit_write_gate(
    context: &CommandContext<'_>,
    acting: Id,
    check_member: bool,
) -> Result<(), ApiError> {
    context.member_env().admit_write(acting, check_member).await
}

impl MemberEnv<'_> {
    pub(crate) async fn admit_write(&self, acting: Id, check_member: bool) -> Result<(), ApiError> {
        let member_active = if check_member {
            self.deployment.member_active(self.core, acting).await?
        } else {
            true
        };
        neha_bot::run::admission::write_gate(member_active).map_err(ApiError::from)
    }
}

/// Admits one command and returns the caller's recorded role with its
/// fingerprint.
pub(super) async fn admit(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    command: &CommandCall,
) -> Result<(Account, String), ApiError> {
    admit_write_gate(context, account.id, true).await?;
    // A Vault command carries a value the Record never keeps. Its fingerprint
    // is keyed with the Space's master key, and the caller and command id are
    // part of what is keyed: a stolen command table cannot confirm a guessed
    // short value offline, and another Account reusing a recorded command id
    // can neither match nor learn from the mismatch.
    let fingerprint = match command {
        CommandCall::VaultSet(_)
        | CommandCall::VaultSubmit { .. }
        | CommandCall::VaultSubmitScoped(_)
        | CommandCall::VaultReplace { .. } => {
            bound_fingerprint(context.secrets(), "vault", command_id, account.id, command)?
        }
        // An SSH create or update carries a key or password the Record never
        // keeps. Its fingerprint is keyed for the same reason a Vault value's
        // is: the command table must not confirm a guessed secret offline.
        CommandCall::ComputerSshCreate(_) | CommandCall::ComputerSshUpdate(_) => {
            bound_fingerprint(context.secrets(), "ssh", command_id, account.id, command)?
        }
        _ => fingerprint(command)?,
    };
    // The record decides a role; the account row is what authenticates the
    // call. A change that reached the record but not the row must not make a
    // demoted Admin keep acting or refuse the new Owner.
    let account = account_with_recorded_role(context.state(), account)?;

    Ok((account, fingerprint))
}

/// Returns the account with the role the record gives it.
///
/// The account row authenticates who is calling; the record decides what the
/// caller may do. A role change writes both, but a crash between the two
/// leaves the row behind, and this closes that gap for every command.
fn account_with_recorded_role(
    state: neha_record::state::StateRef<'_>,
    account: &Account,
) -> Result<Account, ApiError> {
    let state = state.read().map_err(|_| ApiError::internal("state lock"))?;
    let Some(user) = state.users.get(&account.id) else {
        return Err(ApiError::forbidden(
            "this account is not a User of the Space",
        ));
    };
    let mut account = account.clone();
    account.role = user.role;
    account.is_admin = user.role.administers();

    Ok(account)
}

/// Keys a sensitive command's fingerprint to its caller and command id.
///
/// The stored command table must never confirm a guessed password or Vault
/// value offline. The exact bytes are part of the replay contract: command
/// id, caller id, then the serialized command, separated by colons.
fn bound_fingerprint(
    secrets: &Secrets,
    domain: &str,
    command_id: Id,
    caller: Id,
    command: &CommandCall,
) -> Result<String, ApiError> {
    let mut payload = command_id.to_string().into_bytes();
    payload.push(b':');
    payload.extend_from_slice(caller.to_string().as_bytes());
    payload.push(b':');
    payload.extend_from_slice(
        &serde_json::to_vec(command).map_err(|_| ApiError::internal("bad command"))?,
    );
    Ok(secrets.command_fingerprint(domain, &payload))
}

/// Returns the unkeyed fingerprint of one command payload.
///
/// A `CommandCall` keeps its exact bytes; another serializable payload, such
/// as the voice smalltalk record that has no public command variant, hashes by
/// the same rule.
pub(crate) fn fingerprint<T: serde::Serialize>(command: &T) -> Result<String, ApiError> {
    let bytes = serde_json::to_vec(command).map_err(|_| ApiError::internal("bad command"))?;
    let digest = Sha256::digest(&bytes);

    Ok(format!("v1:{}", BASE64_URL_SAFE_NO_PAD.encode(digest)))
}
