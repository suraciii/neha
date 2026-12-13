//! The Page commands: renaming, sharing, deleting, and reading the Pages a
//! Bot saved.
//!
//! Each Page has one owner and one author Bot. The client commands change
//! metadata and access; the Bot shell that writes a Page stays in the parent
//! module because it is a separate run-token entry point.

use neha::id::Id;
use neha::record::{
    Author, EventDraft, EventKind, PageAccess, PageAccessChanged, PageDeleted, PageRenamed,
    check_page_title,
};
use neha::surface::PageLibraryView;
use serde_json::json;

use crate::error::ApiError;
use crate::identity::Account;
use crate::state::{HasGrants, StateAccess};

use super::{
    CommandContext, Outcome, append, json_error, recorded_outcome, replay_owned, store_error,
};

/// Checks that `account` owns `page` on Hot ACL and returns its projected view.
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
        .map_err(store_error)?;
    let state = context
        .state
        .read()
        .map_err(|_| ApiError::internal("state lock"))?;
    if state.page_acl(page).is_none_or(|acl| acl.owner != account) {
        return Err(ApiError::not_found("no such Page"));
    }
    projected.ok_or_else(|| ApiError::not_found("no such Page"))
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
        let (owner, previous) = state
            .page_acl(page)
            .filter(|acl| acl.owner == account.id)
            .map(|acl| (acl.owner, acl.access.clone()))
            .ok_or_else(|| ApiError::not_found("no such Page"))?;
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
    let (access, source_chat) = {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let acl = state
            .page_acl(page)
            .filter(|acl| acl.owner == account.id)
            .ok_or_else(|| ApiError::not_found("no such Page"))?;
        (acl.access.clone(), Some(acl.source_chat))
    };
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
/// Reads one Page the caller may see.
pub(super) async fn page_show(
    context: &CommandContext<'_>,
    account: &Account,
    page: Id,
) -> Result<Outcome, ApiError> {
    let page = context
        .store
        .reader()
        .page_by_id(page)
        .await
        .map_err(store_error)?
        .ok_or_else(|| ApiError::not_found("no such Page"))?;
    let state = context
        .state
        .read()
        .map_err(|_| ApiError::internal("state lock"))?;
    if !state.page_readable(page.id, account.id) {
        return Err(ApiError::not_found("no such Page"));
    }
    Ok(Outcome {
        committed: None,
        result: serde_json::to_value(page).map_err(json_error)?,
        queued: Vec::new(),
        events: Vec::new(),
    })
}

/// The Hot ACL selects Pages by Board. SQL supplies their current summaries
/// and Files, and the final read fences revocation while those reads ran.
pub(crate) async fn board_library(
    context: &CommandContext<'_>,
    account: &Account,
    board: Id,
) -> Result<Outcome, ApiError> {
    let ids = {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        state
            .reads_board(board, account.id)
            .ok_or_else(|| ApiError::not_found("no such Board"))?;
        state
            .page_acls
            .iter()
            .filter_map(|(id, acl)| {
                (acl.source_chat == board && state.page_readable(*id, account.id)).then_some(*id)
            })
            .collect::<Vec<_>>()
    };
    let reader = context.store.reader();
    let mut pages = Vec::new();
    for id in ids {
        if let Some(page) = reader.page_by_id(id).await.map_err(store_error)? {
            pages.push(crate::store::read::page_summary(page, account.id));
        }
    }
    pages.sort_by_key(|page| std::cmp::Reverse((page.updated, page.id)));
    let files = reader
        .files_after(board, neha::seq::Seq::ZERO)
        .await
        .map_err(store_error)?;
    super::read(context.state, |state| {
        state
            .reads_board(board, account.id)
            .ok_or_else(|| ApiError::not_found("no such Board"))?;
        pages.retain(|page| state.page_readable(page.id, account.id));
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
        .filter(|page| state.page_readable(page.id, account.id))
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
