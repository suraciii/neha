//! The Page commands: renaming, sharing, deleting, and reading the Pages a
//! Bot saved.
//!
//! Each Page has one owner and one author Bot. The client commands change
//! metadata and access; the Bot shell that writes a Page stays in the parent
//! module because it is a separate run-token entry point.

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use neha::id::Id;
use neha::record::{
    Author, EventDraft, EventKind, PageAccess, PageAccessChanged, PageDeleted,
    PagePublicLinkEnabled, PagePublicLinkRevoked, PageRenamed, check_page_title,
};
use neha::surface::{PageLibraryView, PagePublicLinkView, PageView};
use rand::Rng as _;
use serde_json::json;
use sha2::{Digest, Sha256};

use crate::error::ApiError;
use crate::identity::Account;
use crate::state::{HasGrants, StateAccess};

use super::{
    CommandContext, Outcome, append, json_error, recorded_outcome, replay_owned, store_error,
};

/// The auxiliary-secret name that seals one Page's public-link token.
const PUBLIC_LINK_SECRET_PREFIX: &str = "page-public-link:";

fn public_link_secret_name(page: Id) -> String {
    format!("{PUBLIC_LINK_SECRET_PREFIX}{page}")
}

/// Returns the lowercase hex SHA-256 of a public link's raw 32-byte token.
pub(crate) fn public_link_token_hash(raw: &[u8]) -> String {
    Sha256::digest(raw)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn public_pages_origin(context: &CommandContext<'_>) -> Option<String> {
    if !context.config.public_pages_enabled(context.deployment) {
        return None;
    }
    context.config.public_pages.origin.clone()
}

/// Builds the owner-visible link view when one exists and the deployment can
/// serve it. The raw token is read only from the sealed auxiliary secret.
async fn owner_public_link(
    context: &CommandContext<'_>,
    page: Id,
) -> Result<Option<PagePublicLinkView>, ApiError> {
    let Some(origin) = public_pages_origin(context) else {
        return Ok(None);
    };
    let Some(record) = context
        .store
        .reader()
        .page_public_link(page)
        .await
        .map_err(store_error)?
    else {
        return Ok(None);
    };
    let token = context
        .secrets
        .get_named_secret(&public_link_secret_name(page))
        .await
        .map_err(|_| ApiError::internal("the Page public link could not be read"))?;
    let Some(token) = token else {
        return Ok(None);
    };
    Ok(Some(PagePublicLinkView {
        url: format!("{}/p/{token}", origin.trim_end_matches('/')),
        enabled_at: record.enabled_at,
    }))
}

/// Removes the snapshot and sealed token behind one Page's public link.
///
/// The snapshot is removed first so a failure leaves the link fail-closed.
pub(super) async fn delete_public_link_assets(
    context: &CommandContext<'_>,
    page: Id,
    token_hash: &str,
) -> Result<(), ApiError> {
    context.blobs.delete_public_page(token_hash).await?;
    context
        .secrets
        .delete_named_secret(&public_link_secret_name(page))
        .await
        .map_err(|_| ApiError::internal("the Page public link could not be revoked"))?;
    Ok(())
}

/// Checks that `account` owns `page` and returns its projected view.
async fn owned_page(
    context: &CommandContext<'_>,
    page: Id,
    account: Id,
) -> Result<neha::surface::PageView, ApiError> {
    let projected = context
        .store
        .reader()
        .page_by_id(page)
        .await
        .map_err(store_error)?
        .ok_or_else(|| ApiError::not_found("no such Page"))?;
    if projected.owner != account {
        return Err(ApiError::not_found("no such Page"));
    }
    Ok(projected)
}

/// Checks that a new Page access names only other Users of the Space.
fn checked_page_access(
    state: &crate::state::State,
    owner: Id,
    access: PageAccess,
) -> Result<PageAccess, ApiError> {
    access
        .validate()
        .map_err(|error| ApiError::invalid_argument(error.to_string()))?;
    if let PageAccess::People { users } = &access {
        for user in users {
            if *user == owner || !state.users.contains_key(user) {
                return Err(ApiError::invalid_argument(
                    "a Page may be shared only with other Users of this Space",
                ));
            }
        }
    }

    Ok(access)
}

pub(super) async fn page_rename(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    page: Id,
    title: String,
) -> Result<Outcome, ApiError> {
    if let Some(outcome) = replay_owned(context.store, command_id, &fingerprint, account).await? {
        return Ok(outcome);
    }
    let title = title.trim().to_owned();
    check_page_title(&title).map_err(|error| ApiError::invalid_argument(error.to_string()))?;
    let _library = context.locks.library().await;
    if let Some(outcome) = replay_owned(context.store, command_id, &fingerprint, account).await? {
        return Ok(outcome);
    }
    let (result, changed) = {
        let mut view = owned_page(context, page, account.id).await?;
        let changed = view.title != title;
        view.title = title.clone();
        let mut result = serde_json::to_value(view).map_err(json_error)?;
        result["user"] = json!(account.id);
        (result, changed)
    };
    if !changed {
        context
            .store
            .record_command_result(command_id, fingerprint, result.clone())
            .await
            .map_err(store_error)?;
        return Ok(Outcome {
            committed: None,
            result,
            queued: Vec::new(),
            events: Vec::new(),
        });
    }
    let data = PageRenamed { page, title };
    let draft = EventDraft::new(
        EventKind::PageRenamed,
        Author::User(account.id),
        serde_json::to_value(data).map_err(json_error)?,
    );
    let appended = append(
        context.store,
        command_id,
        fingerprint,
        vec![draft],
        Some(result.clone()),
        None,
    )
    .await?;
    if appended.existing {
        return recorded_outcome(context.store, command_id).await;
    }

    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: Vec::new(),
        events: appended.events,
    })
}

pub(super) async fn page_sharing(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    page: Id,
    access: PageAccess,
) -> Result<Outcome, ApiError> {
    if let Some(outcome) = replay_owned(context.store, command_id, &fingerprint, account).await? {
        return Ok(outcome);
    }
    let _library = context.locks.library().await;
    if let Some(outcome) = replay_owned(context.store, command_id, &fingerprint, account).await? {
        return Ok(outcome);
    }
    let mut view = owned_page(context, page, account.id).await?;
    let (result, previous, changed) = {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let (owner, previous) = (view.owner, view.access.clone());
        if previous == PageAccess::Group || access == PageAccess::Group {
            return Err(ApiError::invalid_argument(
                "a Group Page is shared with its Group",
            ));
        }
        // Board access follows the original source; the caller cannot retarget a Page.
        if access == PageAccess::Board && state.reads_board(view.chat, owner).is_none() {
            return Err(ApiError::invalid_argument(
                "a Page can be shared only with its source Board",
            ));
        }
        let access = checked_page_access(&state, owner, access.clone())?;
        let changed = previous != access;
        view.access = access.clone();
        let mut result = serde_json::to_value(view).map_err(json_error)?;
        result["user"] = json!(account.id);
        (result, previous, changed)
    };
    if !changed {
        context
            .store
            .record_command_result(command_id, fingerprint, result.clone())
            .await
            .map_err(store_error)?;
        return Ok(Outcome {
            committed: None,
            result,
            queued: Vec::new(),
            events: Vec::new(),
        });
    }
    let data = PageAccessChanged {
        page,
        previous,
        access,
    };
    let draft = EventDraft::new(
        EventKind::PageAccessChanged,
        Author::User(account.id),
        serde_json::to_value(data).map_err(json_error)?,
    );
    let appended = append(
        context.store,
        command_id,
        fingerprint,
        vec![draft],
        Some(result.clone()),
        None,
    )
    .await?;
    if appended.existing {
        return recorded_outcome(context.store, command_id).await;
    }

    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: Vec::new(),
        events: appended.events,
    })
}

pub(super) async fn page_delete(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    page: Id,
) -> Result<Outcome, ApiError> {
    if let Some(outcome) = replay_owned(context.store, command_id, &fingerprint, account).await? {
        return Ok(outcome);
    }
    let _library = context.locks.library().await;
    if let Some(outcome) = replay_owned(context.store, command_id, &fingerprint, account).await? {
        return Ok(outcome);
    }
    let view = owned_page(context, page, account.id).await?;
    if let Some(link) = context
        .store
        .reader()
        .page_public_link(page)
        .await
        .map_err(store_error)?
    {
        delete_public_link_assets(context, page, &link.token_hash).await?;
    }
    let (access, source_chat) = (view.access, Some(view.chat));
    let result = json!({"page": page, "user": account.id});
    let data = PageDeleted {
        page,
        access,
        source_chat,
    };
    let draft = EventDraft::new(
        EventKind::PageDeleted,
        Author::User(account.id),
        serde_json::to_value(data).map_err(json_error)?,
    );
    let appended = append(
        context.store,
        command_id,
        fingerprint,
        vec![draft],
        Some(result.clone()),
        None,
    )
    .await?;
    if appended.existing {
        return recorded_outcome(context.store, command_id).await;
    }

    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: Vec::new(),
        events: appended.events,
    })
}

/// Enables one revocable public read-only link for a Page.
///
/// The snapshot and sealed token are written before the event commits, so a
/// failed append leaves no record claiming a link whose bytes are missing.
/// The command result omits the URL: callers read it from `page_show`, which
/// decrypts it only for the owner, so the raw bearer token never enters the
/// command-result table or the event log.
pub(super) async fn page_public_link_enable(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    page: Id,
) -> Result<Outcome, ApiError> {
    if let Some(outcome) = replay_owned(context.store, command_id, &fingerprint, account).await? {
        return Ok(outcome);
    }
    let _library = context.locks.library().await;
    if let Some(outcome) = replay_owned(context.store, command_id, &fingerprint, account).await? {
        return Ok(outcome);
    }
    public_pages_origin(context)
        .ok_or_else(|| ApiError::forbidden("public Page links are not enabled for this Space"))?;
    let view = owned_page(context, page, account.id).await?;
    let existing = context
        .store
        .reader()
        .page_public_link(page)
        .await
        .map_err(store_error)?;
    if let Some(link) = &existing {
        if context
            .secrets
            .get_named_secret(&public_link_secret_name(page))
            .await
            .ok()
            .flatten()
            .is_some()
        {
            // Re-enabling an already readable link keeps its token but
            // refreshes (or heals) the snapshot for the current version.
            let bytes = context.blobs.get(&view.sha256).await?;
            if let Err(error) = context
                .blobs
                .put_public_page(&link.token_hash, bytes.into())
                .await
            {
                let _ = context.blobs.delete_public_page(&link.token_hash).await;
                return Err(error.into());
            }
            let result = serde_json::to_value(crate::commands::responses::PageWriteResult {
                page: PageView {
                    public_link: None,
                    ..view
                },
                user: account.id,
            })
            .map_err(json_error)?;
            context
                .store
                .record_command_result(command_id, fingerprint, result.clone())
                .await
                .map_err(store_error)?;
            return Ok(Outcome {
                committed: None,
                result,
                queued: Vec::new(),
                events: Vec::new(),
            });
        }
        // The record still names a link whose sealed token is gone; remove
        // that snapshot before replacing it so an old URL cannot linger.
        context.blobs.delete_public_page(&link.token_hash).await?;
    }
    let mut raw = [0_u8; 32];
    rand::rng().fill_bytes(&mut raw);
    let token_hash = public_link_token_hash(&raw);
    let token = URL_SAFE_NO_PAD.encode(raw);
    let bytes = context.blobs.get(&view.sha256).await?;
    context
        .blobs
        .put_public_page(&token_hash, bytes.into())
        .await?;
    if let Err(error) = context
        .secrets
        .put_named_secret(&public_link_secret_name(page), token.as_bytes())
        .await
    {
        let _ = context.blobs.delete_public_page(&token_hash).await;
        let _ = error;
        return Err(ApiError::internal(
            "the Page public link could not be stored",
        ));
    }
    let draft = EventDraft::new(
        EventKind::PagePublicLinkEnabled,
        Author::User(account.id),
        serde_json::to_value(PagePublicLinkEnabled {
            page,
            token_hash: token_hash.clone(),
        })
        .map_err(json_error)?,
    );
    let result = serde_json::to_value(crate::commands::responses::PageWriteResult {
        page: PageView {
            public_link: None,
            ..view
        },
        user: account.id,
    })
    .map_err(json_error)?;
    let appended = match append(
        context.store,
        command_id,
        fingerprint,
        vec![draft],
        Some(result.clone()),
        None,
    )
    .await
    {
        Ok(appended) => appended,
        Err(error) => {
            let _ = context.blobs.delete_public_page(&token_hash).await;
            let _ = context
                .secrets
                .delete_named_secret(&public_link_secret_name(page))
                .await;
            return Err(error);
        }
    };
    if appended.existing {
        let _ = context.blobs.delete_public_page(&token_hash).await;
        let _ = context
            .secrets
            .delete_named_secret(&public_link_secret_name(page))
            .await;
        return recorded_outcome(context.store, command_id).await;
    }
    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: Vec::new(),
        events: appended.events,
    })
}

/// Revokes a Page's public read-only link, closing its snapshot first.
pub(super) async fn page_public_link_revoke(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    page: Id,
) -> Result<Outcome, ApiError> {
    if let Some(outcome) = replay_owned(context.store, command_id, &fingerprint, account).await? {
        return Ok(outcome);
    }
    let _library = context.locks.library().await;
    if let Some(outcome) = replay_owned(context.store, command_id, &fingerprint, account).await? {
        return Ok(outcome);
    }
    let view = owned_page(context, page, account.id).await?;
    let existing = context
        .store
        .reader()
        .page_public_link(page)
        .await
        .map_err(store_error)?;
    let result = serde_json::to_value(crate::commands::responses::PageWriteResult {
        page: PageView {
            public_link: None,
            ..view
        },
        user: account.id,
    })
    .map_err(json_error)?;
    let Some(link) = existing else {
        context
            .store
            .record_command_result(command_id, fingerprint, result.clone())
            .await
            .map_err(store_error)?;
        return Ok(Outcome {
            committed: None,
            result,
            queued: Vec::new(),
            events: Vec::new(),
        });
    };
    delete_public_link_assets(context, page, &link.token_hash).await?;
    let draft = EventDraft::new(
        EventKind::PagePublicLinkRevoked,
        Author::User(account.id),
        serde_json::to_value(PagePublicLinkRevoked {
            page,
            token_hash: link.token_hash,
        })
        .map_err(json_error)?,
    );
    let appended = append(
        context.store,
        command_id,
        fingerprint,
        vec![draft],
        Some(result.clone()),
        None,
    )
    .await?;
    if appended.existing {
        return recorded_outcome(context.store, command_id).await;
    }
    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: Vec::new(),
        events: appended.events,
    })
}
/// Reads one Page the caller may see.
pub(super) async fn page_show(
    context: &CommandContext<'_>,
    account: &Account,
    page: Id,
) -> Result<Outcome, ApiError> {
    let mut page = context
        .store
        .reader()
        .page_by_id(page)
        .await
        .map_err(store_error)?
        .ok_or_else(|| ApiError::not_found("no such Page"))?;
    let readable = {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        state.can_read_page(&page.access, page.owner, page.chat, account.id)
    };
    if !readable {
        return Err(ApiError::not_found("no such Page"));
    }
    if page.owner == account.id {
        page.public_link = owner_public_link(context, page.id).await?;
    }
    Ok(Outcome {
        committed: None,
        result: serde_json::to_value(page).map_err(json_error)?,
        queued: Vec::new(),
        events: Vec::new(),
    })
}

/// SQL supplies the Board's Pages and Files, and the final read fences
/// membership and access rules while those reads ran.
pub(crate) async fn board_library(
    context: &CommandContext<'_>,
    account: &Account,
    board: Id,
) -> Result<Outcome, ApiError> {
    {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        state
            .reads_board(board, account.id)
            .ok_or_else(|| ApiError::not_found("no such Board"))?;
    }
    let reader = context.store.reader();
    let raw_pages = reader
        .pages_by_chat(board, None)
        .await
        .map_err(store_error)?;
    let files = reader
        .files_page(board, None, neha::surface::MAX_LIBRARY_ITEMS)
        .await
        .map_err(store_error)?;
    super::read(context.state, |state| {
        state
            .reads_board(board, account.id)
            .ok_or_else(|| ApiError::not_found("no such Board"))?;
        let pages = raw_pages
            .into_iter()
            .filter(|page| state.can_read_page(&page.access, page.owner, page.chat, account.id))
            .take(neha::surface::MAX_LIBRARY_ITEMS)
            .map(|page| crate::store::read::page_summary(page, account.id))
            .collect::<Vec<_>>();
        Ok(json!(super::responses::BoardLibraryResult { pages, files }))
    })
}

/// Lists a Bot's Pages and the Files the caller may read.
pub(super) async fn page_library(
    context: &CommandContext<'_>,
    account: &Account,
    bot: Id,
) -> Result<Outcome, ApiError> {
    let library = context
        .store
        .reader()
        .page_library(bot)
        .await
        .map_err(store_error)?;
    let state = context
        .state
        .read()
        .map_err(|_| ApiError::internal("state lock"))?;
    let usable = state.can_use_bot(bot, account.id).is_some()
        || state.boards.values().any(|board| {
            board.standalone
                && board.grants().can_read(account.id)
                && board.grants().bot_role(bot).is_some()
        })
        || state.groups.values().any(|group| {
            state.user_in_group(group.id, account.id)
                && group
                    .members
                    .iter()
                    .any(|member| member.member == neha::record::GroupMemberRef::Bot { id: bot })
        });
    if !usable {
        return Err(ApiError::not_found("no such Bot"));
    }
    let pages = library
        .pages
        .into_iter()
        .filter(|page| state.can_read_page(&page.access, page.owner, page.chat, account.id))
        .map(|page| crate::store::read::page_summary(page, account.id))
        .collect::<Vec<_>>();
    let files = library
        .files
        .into_iter()
        .filter(|file| state.reads_container(file.chat, account.id))
        .collect::<Vec<_>>();
    Ok(Outcome {
        committed: None,
        result: serde_json::to_value(PageLibraryView { bot, pages, files }).map_err(json_error)?,
        queued: Vec::new(),
        events: Vec::new(),
    })
}
