//! Token identity for public links and revocation of Page snapshots.

use neha::id::Id;
use sha2::{Digest, Sha256};

use super::CommandContext;
use crate::error::ApiError;

/// The auxiliary-secret name that seals one Page's public-link token.
const PUBLIC_LINK_SECRET_PREFIX: &str = "page-public-link:";

pub(super) fn public_link_secret_name(page: Id) -> String {
    format!("{PUBLIC_LINK_SECRET_PREFIX}{page}")
}

/// Returns the lowercase hex SHA-256 of a public link's raw 32-byte token.
pub(crate) fn public_link_token_hash(raw: &[u8]) -> String {
    Sha256::digest(raw)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// Removes the snapshot and sealed token behind one Page's public link.
///
/// The snapshot is removed first so a failure leaves the link fail-closed.
pub(super) async fn delete_public_link_assets(
    context: &CommandContext<'_>,
    page: Id,
    token_hash: &str,
) -> Result<(), ApiError> {
    context.blobs().delete_public_page(token_hash).await?;
    context
        .secrets()
        .delete_named_secret(&public_link_secret_name(page))
        .await
        .map_err(|_| ApiError::internal("the Page public link could not be revoked"))?;
    Ok(())
}
