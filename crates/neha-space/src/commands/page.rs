//! The Page commands: renaming, sharing, deleting, and reading the Pages a
//! Bot saved.
//!
//! Each Page has one owner and one author Bot. The client commands change
//! metadata and access; the Bot shell that writes a Page stays in the parent
//! module because it is a separate run-token entry point.
//!
//! The Library reads and the pin command live here too: a Library is the
//! readable Pages and Files of one Bot or Board, and a pin is the caller's
//! own mark on one item of it.

use super::public_links::{
    delete_public_link_assets, public_link_secret_name, public_link_token_hash,
};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use neha::id::Id;
use neha::record::{
    Author, EventDraft, EventKind, PageAccess, PageAccessChanged, PageDeleted,
    PagePublicLinkEnabled, PagePublicLinkRevoked, PageRenamed, check_page_title,
};
use neha::surface::{
    FileSummary, LibraryPageCursor, LibraryPinKey, LibraryPinKind, PageLibraryView,
    PagePublicLinkView, PageSummary, PageView,
};
use neha::time::Timestamp;
use neha_record::store::MAX_LIBRARY_PINS_PER_SCOPE;
use rand::Rng as _;
use serde_json::json;

use crate::error::ApiError;
use crate::identity::Account;
use neha_record::state::{HasGrants, StateAccess};
use neha_record_sql::store::SecretWrite;
use neha_space_api::responses::PageDeleteResult;

use super::{
    CommandEnvelope, Outcome, PageEnv, append, append_with_secrets, json_error, recorded_outcome,
    replay_owned, store_error,
};

#[cfg(test)]
static PUBLIC_LINK_ENABLE_PAUSES: neha_record::pause::PauseMap<Id> =
    neha_record::pause::PauseMap::new();

/// Pauses one public-link enable after its candidate assets are ready and
/// before its append, so a test can make another append win.
#[cfg(test)]
pub(crate) fn pause_public_link_enable_for_test(command: Id) -> neha_record::pause::PauseGuard<Id> {
    PUBLIC_LINK_ENABLE_PAUSES.arm(command)
}

#[cfg(test)]
async fn pause_public_link_enable(command: Id) {
    PUBLIC_LINK_ENABLE_PAUSES.hit(&command).await;
}

fn public_pages_origin(context: &PageEnv<'_>) -> Option<String> {
    if !context
        .core
        .config
        .public_pages_enabled(context.core.deployment)
    {
        return None;
    }
    context.core.config.public_pages.origin.clone()
}

/// Prepares the HTML bytes of a public Page snapshot.
///
/// Public Pages are cookie-less and shared outside the Space, so every internal
/// `neha:` link target is removed from `<a href>` and SVG `<a href>` /
/// `<a xlink:href>` attributes while the human-readable link text and the rest
/// of the document stay untouched. Removing only the link target turns a
/// shared internal reference into plain readable text: no Space UUID leaks and
/// no dead `neha:` link reaches an external visitor. Non-link text is never
/// rewritten.
pub(crate) fn public_page_snapshot_bytes(html: &[u8]) -> Vec<u8> {
    match std::str::from_utf8(html) {
        Ok(text) => sanitize_public_page_html(text).into_bytes(),
        Err(_) => html.to_vec(),
    }
}

/// Deterministically removes internal `neha:` link targets from one HTML
/// document's anchor start tags.
fn sanitize_public_page_html(html: &str) -> String {
    let bytes = html.as_bytes();
    let mut out = String::with_capacity(html.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] != b'<' {
            let next = html[index..]
                .find('<')
                .map_or(bytes.len(), |offset| index + offset);
            out.push_str(&html[index..next]);
            index = next;
            continue;
        }
        if html[index..].starts_with("<!--") {
            if let Some(end) = html[index + 4..].find("-->") {
                let end = index + 4 + end + 3;
                out.push_str(&html[index..end]);
                index = end;
            } else {
                out.push_str(&html[index..]);
                break;
            }
            continue;
        }
        if index + 1 < bytes.len() && (bytes[index + 1] == b'!' || bytes[index + 1] == b'?') {
            let end = html[index..]
                .find('>')
                .map_or(bytes.len(), |offset| index + offset + 1);
            out.push_str(&html[index..end]);
            index = end;
            continue;
        }
        if index + 1 < bytes.len() && bytes[index + 1] == b'/' {
            let end = html[index..]
                .find('>')
                .map_or(bytes.len(), |offset| index + offset + 1);
            out.push_str(&html[index..end]);
            index = end;
            continue;
        }
        let mut name_end = index + 1;
        while name_end < bytes.len()
            && (bytes[name_end].is_ascii_alphanumeric()
                || matches!(bytes[name_end], b'-' | b':' | b'_'))
        {
            name_end += 1;
        }
        if name_end == index + 1 {
            out.push('<');
            index += 1;
            continue;
        }
        let mut tag_end = name_end;
        let mut quote = None;
        while tag_end < bytes.len() {
            let byte = bytes[tag_end];
            if let Some(active) = quote {
                if byte == active {
                    quote = None;
                }
            } else if byte == b'"' || byte == b'\'' {
                quote = Some(byte);
            } else if byte == b'>' {
                tag_end += 1;
                break;
            }
            tag_end += 1;
        }
        if tag_end == bytes.len() && bytes.last() != Some(&b'>') {
            out.push_str(&html[index..]);
            break;
        }
        let name = &html[index + 1..name_end];
        if name.eq_ignore_ascii_case("a") {
            out.push_str(&rewrite_anchor_tag(&html[index..tag_end]));
        } else {
            out.push_str(&html[index..tag_end]);
        }
        let self_closing = tag_end >= 2 && bytes.get(tag_end - 2) == Some(&b'/');
        index = tag_end;
        let lower = name.to_ascii_lowercase();
        if !self_closing
            && matches!(
                lower.as_str(),
                "script"
                    | "style"
                    | "textarea"
                    | "title"
                    | "xmp"
                    | "iframe"
                    | "noembed"
                    | "noframes"
                    | "plaintext"
            )
        {
            if let Some(close) = find_closing_tag(html, index, &lower) {
                out.push_str(&html[index..close]);
                index = close;
            } else {
                out.push_str(&html[index..]);
                break;
            }
        }
    }
    out
}

fn find_closing_tag(html: &str, start: usize, name: &str) -> Option<usize> {
    let bytes = html.as_bytes();
    let mut cursor = start;
    while let Some(offset) = html[cursor..].find('<') {
        let index = cursor + offset;
        if bytes.get(index + 1) == Some(&b'/') {
            let name_start = index + 2;
            let name_end = name_start + name.len();
            if bytes
                .get(name_start..name_end)
                .is_some_and(|slice| slice.eq_ignore_ascii_case(name.as_bytes()))
            {
                let after = bytes.get(name_end);
                if after
                    .is_none_or(|byte| byte.is_ascii_whitespace() || *byte == b'>' || *byte == b'/')
                {
                    return Some(index);
                }
            }
        }
        cursor = index + 1;
    }
    None
}

fn rewrite_anchor_tag(tag: &str) -> String {
    let bytes = tag.as_bytes();
    let len = bytes.len();
    let mut out = String::with_capacity(len);
    let mut name_end = 1;
    while name_end < len
        && (bytes[name_end].is_ascii_alphanumeric()
            || matches!(bytes[name_end], b'-' | b':' | b'_'))
    {
        name_end += 1;
    }
    out.push_str(&tag[..name_end]);
    let end = if bytes.last() == Some(&b'>') {
        len - 1
    } else {
        len
    };
    let mut index = name_end;
    while index < end {
        let sep_start = index;
        while index < end && bytes[index].is_ascii_whitespace() {
            index += 1;
        }
        let separator = &tag[sep_start..index];
        if index >= end {
            out.push_str(separator);
            break;
        }
        if bytes[index] == b'/' {
            out.push_str(separator);
            out.push_str(&tag[index..]);
            return out;
        }
        let attr_start = index;
        while index < end
            && !bytes[index].is_ascii_whitespace()
            && !matches!(bytes[index], b'=' | b'>' | b'/')
        {
            index += 1;
        }
        let attr_name_end = index;
        if attr_name_end == attr_start {
            out.push_str(separator);
            out.push_str(&tag[attr_start..]);
            return out;
        }
        let mut scan = index;
        while scan < end && bytes[scan].is_ascii_whitespace() {
            scan += 1;
        }
        let mut value_range = None;
        if scan < end && bytes[scan] == b'=' {
            scan += 1;
            while scan < end && bytes[scan].is_ascii_whitespace() {
                scan += 1;
            }
            if scan < end && (bytes[scan] == b'"' || bytes[scan] == b'\'') {
                let quote = bytes[scan];
                scan += 1;
                let value_start = scan;
                while scan < end && bytes[scan] != quote {
                    scan += 1;
                }
                let value_end = scan;
                if scan < end {
                    scan += 1;
                }
                value_range = Some((value_start, value_end));
            } else {
                let value_start = scan;
                while scan < end && !bytes[scan].is_ascii_whitespace() && bytes[scan] != b'>' {
                    scan += 1;
                }
                value_range = Some((value_start, scan));
            }
        }
        index = scan;
        let attr_name = &tag[attr_start..attr_name_end];
        let link_attr =
            attr_name.eq_ignore_ascii_case("href") || attr_name.eq_ignore_ascii_case("xlink:href");
        let strip = link_attr
            && value_range.is_some_and(|(start, end)| is_neha_link_value(&tag[start..end]));
        if !strip {
            if separator.is_empty()
                && out
                    .chars()
                    .last()
                    .is_none_or(|character| !character.is_ascii_whitespace())
            {
                out.push(' ');
            }
            out.push_str(separator);
            out.push_str(&tag[attr_start..index]);
        }
    }
    out.push_str(&tag[end..]);
    out
}

fn is_neha_link_value(raw: &str) -> bool {
    let trimmed = raw.trim();
    trimmed
        .get(..5)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("neha:"))
}

/// Builds the owner-visible link view when one exists and the deployment can
/// serve it. The raw token is read only from the sealed auxiliary secret.
async fn owner_public_link(
    context: &PageEnv<'_>,
    page: Id,
) -> Result<Option<PagePublicLinkView>, ApiError> {
    if public_pages_origin(context).is_none() {
        return Ok(None);
    }
    let Some(record) = context
        .core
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
        .provider_keys
        .get_named_secret(&public_link_secret_name(page))
        .await
        .map_err(|_| ApiError::internal("the Page public link could not be read"))?;
    let Some(token) = token else {
        return Ok(None);
    };
    let Some(url) = context.core.config.public_pages_link(
        context.core.deployment,
        context.core.space_id,
        &token,
    ) else {
        return Ok(None);
    };
    Ok(Some(PagePublicLinkView {
        url,
        enabled_at: record.enabled_at,
    }))
}

/// Checks that `account` owns `page` and returns its projected view.
async fn owned_page(
    context: &PageEnv<'_>,
    page: Id,
    account: Id,
) -> Result<neha::surface::PageView, ApiError> {
    let projected = context
        .core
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
    state: &neha_record::state::State,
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
    context: &PageEnv<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    page: Id,
    title: String,
) -> Result<Outcome, ApiError> {
    if let Some(outcome) =
        replay_owned(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    let title = title.trim().to_owned();
    check_page_title(&title).map_err(|error| ApiError::invalid_argument(error.to_string()))?;
    let _library = context.core.locks.library().await;
    if let Some(outcome) =
        replay_owned(context.core.store, command_id, &fingerprint, account).await?
    {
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
            .core
            .store
            .record_command_result(command_id, fingerprint, account.id, result.clone())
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
        context.core.store,
        account.id,
        command_id,
        fingerprint,
        vec![draft],
        Some(result.clone()),
        None,
    )
    .await?;
    if appended.existing {
        return recorded_outcome(context.core.store, command_id).await;
    }

    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: Vec::new(),
        events: appended.events,
    })
}

pub(super) async fn page_sharing(
    context: &PageEnv<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    page: Id,
    access: PageAccess,
) -> Result<Outcome, ApiError> {
    if let Some(outcome) =
        replay_owned(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    let _library = context.core.locks.library().await;
    if let Some(outcome) =
        replay_owned(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    let mut view = owned_page(context, page, account.id).await?;
    let (result, previous, changed) = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let (owner, previous) = (view.owner, view.access.clone());
        // Group access follows the original source, symmetric to Board: the
        // owner may restore or narrow it only while they belong to the source
        // Group, and a Page is never retargeted to another Group.
        if access == PageAccess::Group && !state.user_in_group(view.chat, owner) {
            return Err(ApiError::invalid_argument(
                "a Page can be shared only with its source Group",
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
            .core
            .store
            .record_command_result(command_id, fingerprint, account.id, result.clone())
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
        context.core.store,
        account.id,
        command_id,
        fingerprint,
        vec![draft],
        Some(result.clone()),
        None,
    )
    .await?;
    if appended.existing {
        return recorded_outcome(context.core.store, command_id).await;
    }

    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: Vec::new(),
        events: appended.events,
    })
}

pub(super) async fn page_delete(
    context: &PageEnv<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    page: Id,
) -> Result<Outcome, ApiError> {
    if let Some(outcome) =
        replay_owned(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    let _library = context.core.locks.library().await;
    if let Some(outcome) =
        replay_owned(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    let view = owned_page(context, page, account.id).await?;
    if let Some(link) = context
        .core
        .store
        .reader()
        .page_public_link(page)
        .await
        .map_err(store_error)?
    {
        delete_public_link_assets(
            context.files.blobs,
            context.secrets.provider_keys,
            page,
            &link.token_hash,
        )
        .await?;
    }
    let (access, source_chat) = (view.access, Some(view.chat));
    let result = serde_json::to_value(PageDeleteResult {
        page,
        user: account.id,
    })
    .map_err(json_error)?;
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
        context.core.store,
        account.id,
        command_id,
        fingerprint,
        vec![draft],
        Some(result.clone()),
        None,
    )
    .await?;
    if appended.existing {
        return recorded_outcome(context.core.store, command_id).await;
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
    context: &PageEnv<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    page: Id,
) -> Result<Outcome, ApiError> {
    if let Some(outcome) =
        replay_owned(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    let _library = context.core.locks.library().await;
    if let Some(outcome) =
        replay_owned(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    public_pages_origin(context)
        .ok_or_else(|| ApiError::forbidden("public Page links are not enabled for this Space"))?;
    let view = owned_page(context, page, account.id).await?;
    let existing = context
        .core
        .store
        .reader()
        .page_public_link(page)
        .await
        .map_err(store_error)?;
    if let Some(link) = &existing {
        if context
            .secrets
            .provider_keys
            .get_named_secret(&public_link_secret_name(page))
            .await
            .ok()
            .flatten()
            .is_some()
        {
            // Re-enabling an already readable link keeps its token but
            // refreshes (or heals) the snapshot for the current version.
            let bytes = context.files.blobs.get(&view.sha256).await?;
            let snapshot = public_page_snapshot_bytes(&bytes);
            if let Err(error) = context
                .files
                .blobs
                .put_public_page(&link.token_hash, snapshot.into())
                .await
            {
                let _ = context
                    .files
                    .blobs
                    .delete_public_page(&link.token_hash)
                    .await;
                return Err(error.into());
            }
            let result = serde_json::to_value(neha_space_api::responses::PageWriteResult {
                page: PageView {
                    public_link: None,
                    ..view
                },
                user: account.id,
            })
            .map_err(json_error)?;
            context
                .core
                .store
                .record_command_result(command_id, fingerprint, account.id, result.clone())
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
        context
            .files
            .blobs
            .delete_public_page(&link.token_hash)
            .await?;
    }
    let mut raw = [0_u8; 32];
    rand::rng().fill_bytes(&mut raw);
    let token_hash = public_link_token_hash(&raw);
    let token = URL_SAFE_NO_PAD.encode(raw);
    let bytes = context.files.blobs.get(&view.sha256).await?;
    let snapshot = public_page_snapshot_bytes(&bytes);
    context
        .files
        .blobs
        .put_public_page(&token_hash, snapshot.into())
        .await?;
    let secret_name = public_link_secret_name(page);
    let ciphertext = match context
        .secrets
        .provider_keys
        .seal_named_secret(&secret_name, token.as_bytes())
    {
        Ok(ciphertext) => ciphertext,
        Err(_) => {
            let _ = context.files.blobs.delete_public_page(&token_hash).await;
            return Err(ApiError::internal(
                "the Page public link could not be stored",
            ));
        }
    };
    let secret_write = SecretWrite::Upsert {
        name: secret_name,
        ciphertext,
    };
    let draft = EventDraft::new(
        EventKind::PagePublicLinkEnabled,
        Author::User(account.id),
        serde_json::to_value(PagePublicLinkEnabled {
            page,
            token_hash: token_hash.clone(),
        })
        .map_err(json_error)?,
    );
    let result = serde_json::to_value(neha_space_api::responses::PageWriteResult {
        page: PageView {
            public_link: None,
            ..view
        },
        user: account.id,
    })
    .map_err(json_error)?;
    #[cfg(test)]
    pause_public_link_enable(command_id).await;
    let appended = match append_with_secrets(
        context.core.store,
        account.id,
        command_id,
        fingerprint,
        vec![draft],
        Some(result.clone()),
        vec![secret_write],
    )
    .await
    {
        Ok(appended) => appended,
        Err(error) => {
            // An append can report an error after its transaction committed.
            // Remove the candidate snapshot only when this call did not record
            // the link; the sealed token itself commits atomically with it.
            // A committed command keeps its snapshot. If the commit is
            // unknown, keep the candidate too: deleting it could close a
            // link whose event and secret actually committed.
            if let Ok(None) = context.core.store.command(command_id).await {
                let _ = context.files.blobs.delete_public_page(&token_hash).await;
            }
            return Err(error);
        }
    };
    if appended.existing {
        let _ = context.files.blobs.delete_public_page(&token_hash).await;
        // The winning append already sealed its token. This call only wrote
        // a candidate snapshot under a different hash, never that secret.
        return recorded_outcome(context.core.store, command_id).await;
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
    context: &PageEnv<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    page: Id,
) -> Result<Outcome, ApiError> {
    if let Some(outcome) =
        replay_owned(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    let _library = context.core.locks.library().await;
    if let Some(outcome) =
        replay_owned(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    let view = owned_page(context, page, account.id).await?;
    let existing = context
        .core
        .store
        .reader()
        .page_public_link(page)
        .await
        .map_err(store_error)?;
    let result = serde_json::to_value(neha_space_api::responses::PageWriteResult {
        page: PageView {
            public_link: None,
            ..view
        },
        user: account.id,
    })
    .map_err(json_error)?;
    let Some(link) = existing else {
        context
            .core
            .store
            .record_command_result(command_id, fingerprint, account.id, result.clone())
            .await
            .map_err(store_error)?;
        return Ok(Outcome {
            committed: None,
            result,
            queued: Vec::new(),
            events: Vec::new(),
        });
    };
    delete_public_link_assets(
        context.files.blobs,
        context.secrets.provider_keys,
        page,
        &link.token_hash,
    )
    .await?;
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
        context.core.store,
        account.id,
        command_id,
        fingerprint,
        vec![draft],
        Some(result.clone()),
        None,
    )
    .await?;
    if appended.existing {
        return recorded_outcome(context.core.store, command_id).await;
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
    context: &PageEnv<'_>,
    account: &Account,
    page: Id,
) -> Result<Outcome, ApiError> {
    let mut page = context
        .core
        .store
        .reader()
        .page_by_id(page)
        .await
        .map_err(store_error)?
        .ok_or_else(|| ApiError::not_found("no such Page"))?;
    let readable = {
        let state = context
            .core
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
    Outcome::read(page)
}

/// Reads up to `MAX_LIBRARY_ITEMS` Pages of one Conversation the viewer may
/// read right now in bounded keyset windows.
///
/// The live ACL is applied to each SQL window, so newer unreadable Pages never
/// starve an older readable Page; the scan stops as soon as it collects
/// `MAX_LIBRARY_ITEMS` readable Pages or exhausts the Conversation.
pub(crate) async fn read_library_pages(
    reader: &neha_record_sql::store::StoreReader,
    state: neha_record::state::StateRef<'_>,
    chat: Id,
    viewer: Id,
) -> Result<Vec<PageView>, neha_record_sql::store::StoreError> {
    let mut pages = Vec::new();
    let mut after = None;
    loop {
        let window = reader
            .pages_by_chat_page(chat, after, neha_record::store::read::READ_BATCH_ROWS)
            .await?;
        let remaining = neha::surface::MAX_LIBRARY_ITEMS.saturating_sub(pages.len());
        if remaining > 0 && !window.pages.is_empty() {
            let guard = state.read().map_err(|_| {
                neha_record_sql::store::StoreError::Corrupt("the Space state is locked".to_owned())
            })?;
            pages.extend(
                window
                    .pages
                    .into_iter()
                    .filter(|page| guard.can_read_page(&page.access, page.owner, page.chat, viewer))
                    .take(remaining),
            );
        }
        if pages.len() >= neha::surface::MAX_LIBRARY_ITEMS {
            break;
        }
        match window.next {
            Some(next) => after = Some(next),
            None => break,
        }
    }
    Ok(pages)
}

/// Reads one keyset page of the unpinned, readable Pages of `board`, newest
/// updated first.
///
/// The scan walks `pages_by_chat_page` windows until it has `limit` Pages or
/// one more readable unpinned Page proves a next page exists. The returned
/// cursor names the last Page returned, so the next read continues with older
/// ones; an unreadable or pinned Page never consumes a place in the page.
async fn read_board_library_page_window(
    reader: &neha_record_sql::store::StoreReader,
    state: neha_record::state::StateRef<'_>,
    board: Id,
    viewer: Id,
    after: Option<LibraryPageCursor>,
    pinned: &std::collections::HashSet<Id>,
    limit: usize,
) -> Result<(Vec<PageView>, Option<LibraryPageCursor>), neha_record_sql::store::StoreError> {
    let mut pages = Vec::new();
    let mut cursor = after.map(|cursor| neha_record::store::read::PageCursor {
        updated: cursor.updated,
        page: cursor.page,
    });
    loop {
        let window = reader
            .pages_by_chat_page(board, cursor, neha_record::store::read::READ_BATCH_ROWS)
            .await?;
        if window.pages.is_empty() {
            break;
        }
        {
            let guard = state.read().map_err(|_| {
                neha_record_sql::store::StoreError::Corrupt("the Space state is locked".to_owned())
            })?;
            for page in window.pages {
                if pinned.contains(&page.id) {
                    continue;
                }
                if !guard.can_read_page(&page.access, page.owner, page.chat, viewer) {
                    continue;
                }
                if pages.len() == limit {
                    let next = pages.last().map(|page: &PageView| LibraryPageCursor {
                        updated: page.updated,
                        page: page.id,
                    });
                    return Ok((pages, next));
                }
                pages.push(page);
            }
        }
        match window.next {
            Some(next) => cursor = Some(next),
            None => break,
        }
    }
    Ok((pages, None))
}

/// Reads one keyset page of the unpinned Files of `board`, newest record
/// cursor first, returned in the Library's established oldest-first order.
///
/// The returned cursor names the oldest returned File's record cursor, so the
/// next read continues with older Files; a pinned File never consumes a place
/// in the page.
async fn read_board_library_file_window(
    reader: &neha_record_sql::store::StoreReader,
    board: Id,
    before: Option<neha::seq::Seq>,
    pinned: &std::collections::HashSet<Id>,
    limit: usize,
) -> Result<(Vec<FileSummary>, Option<neha::seq::Seq>), neha_record_sql::store::StoreError> {
    let mut newest_first: Vec<FileSummary> = Vec::new();
    let mut cursor = before;
    loop {
        let batch = reader
            .files_page(board, cursor, neha_record::store::read::READ_BATCH_ROWS)
            .await?;
        let Some(oldest) = batch.first().map(|file| file.seq) else {
            break;
        };
        for file in batch.into_iter().rev() {
            if pinned.contains(&file.id) {
                continue;
            }
            if newest_first.len() == limit {
                let next = newest_first.last().map(|file| file.seq);
                newest_first.reverse();
                return Ok((newest_first, next));
            }
            newest_first.push(file);
        }
        cursor = Some(oldest);
    }
    newest_first.reverse();
    Ok((newest_first, None))
}

/// SQL supplies the Board's Pages and Files, and the final read fences
/// membership and access rules while those reads ran.
///
/// The caller's pins are fetched by identifier independently of the regular
/// 200-item window, so a pinned Page or File past the window never disappears
/// from the Library. The regular unpinned lists page with `pages_cursor` and
/// `files_cursor`; a reader that names neither keeps the old bounded first
/// page.
pub(crate) async fn board_library(
    core: &super::Core<'_>,
    account: &Account,
    board: Id,
    pages_cursor: Option<LibraryPageCursor>,
    files_cursor: Option<neha::seq::Seq>,
    limit: Option<usize>,
) -> Result<Outcome, ApiError> {
    container_library(
        core,
        account,
        board,
        pages_cursor,
        files_cursor,
        limit,
        false,
    )
    .await
}

/// Reads a Board or Group Library (when `allow_group` is true) with pin support.
pub(crate) async fn container_library(
    core: &super::Core<'_>,
    account: &Account,
    board: Id,
    pages_cursor: Option<LibraryPageCursor>,
    files_cursor: Option<neha::seq::Seq>,
    limit: Option<usize>,
    allow_group: bool,
) -> Result<Outcome, ApiError> {
    {
        let state = core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let readable = state.reads_board(board, account.id).is_some()
            || (allow_group && state.reads_group(board, account.id).is_some());
        if !readable {
            return Err(ApiError::not_found(if allow_group {
                "no such Board or Group"
            } else {
                "no such Board"
            }));
        }
    }
    let limit = limit
        .unwrap_or(neha::surface::MAX_LIBRARY_ITEMS)
        .clamp(1, neha::surface::MAX_LIBRARY_ITEMS);
    let reader = core.store.reader();
    let pin_rows = reader
        .library_pins(account.id, board)
        .await
        .map_err(store_error)?;
    let pinned_page_ids: Vec<Id> = pin_rows
        .iter()
        .filter(|pin| pin.item_kind == LibraryPinKind::Page)
        .map(|pin| pin.item_id)
        .collect();
    let pinned_file_ids: Vec<Id> = pin_rows
        .iter()
        .filter(|pin| pin.item_kind == LibraryPinKind::File)
        .map(|pin| pin.item_id)
        .collect();
    let raw_pinned_pages = reader
        .pages_by_ids(&pinned_page_ids, None)
        .await
        .map_err(store_error)?;
    let raw_pinned_files = reader
        .files_by_ids(&pinned_file_ids, None)
        .await
        .map_err(store_error)?;
    let pinned_pages_by_id: std::collections::HashMap<Id, PageView> = raw_pinned_pages
        .into_iter()
        .map(|page| (page.id, page))
        .collect();
    let pinned_files_by_id: std::collections::HashMap<Id, FileSummary> = raw_pinned_files
        .into_iter()
        .map(|file| (file.id, file))
        .collect();
    let (pinned_pages, pinned_files, pinned_keys, pinned_page_set, pinned_file_set) = {
        let state = core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let mut pinned_pages = Vec::new();
        let mut pinned_files = Vec::new();
        let mut pins = Vec::new();
        for pin in pin_rows {
            match pin.item_kind {
                LibraryPinKind::Page => {
                    let Some(page) = pinned_pages_by_id.get(&pin.item_id) else {
                        continue;
                    };
                    if page.chat != board
                        || !state.can_read_page(&page.access, page.owner, page.chat, account.id)
                    {
                        continue;
                    }
                    pinned_pages.push(neha_record_sql::store::read::page_summary(
                        page.clone(),
                        account.id,
                    ));
                    pins.push(pin);
                }
                LibraryPinKind::File => {
                    let Some(file) = pinned_files_by_id.get(&pin.item_id) else {
                        continue;
                    };
                    if file.chat != board || !state.reads_container(file.chat, account.id) {
                        continue;
                    }
                    pinned_files.push(file.clone());
                    pins.push(pin);
                }
            }
        }
        let page_ids = pinned_pages.iter().map(|page| page.id).collect();
        let file_ids = pinned_files.iter().map(|file| file.id).collect();
        (pinned_pages, pinned_files, pins, page_ids, file_ids)
    };
    let (regular_pages, next_pages_cursor) = read_board_library_page_window(
        &reader,
        core.state,
        board,
        account.id,
        pages_cursor,
        &pinned_page_set,
        limit,
    )
    .await
    .map_err(store_error)?;
    let (regular_files, next_files_cursor) =
        read_board_library_file_window(&reader, board, files_cursor, &pinned_file_set, limit)
            .await
            .map_err(store_error)?;
    super::read(core.state, |state| {
        let readable = state.reads_board(board, account.id).is_some()
            || (allow_group && state.reads_group(board, account.id).is_some());
        if !readable {
            return Err(ApiError::not_found(if allow_group {
                "no such Board or Group"
            } else {
                "no such Board"
            }));
        }
        let mut pages = Vec::new();
        for page in pinned_pages {
            if state.can_read_page(&page.access, page.owner, page.chat, account.id) {
                pages.push(page);
            }
        }
        for page in regular_pages {
            let summary = neha_record_sql::store::read::page_summary(page, account.id);
            if state.can_read_page(&summary.access, summary.owner, summary.chat, account.id) {
                pages.push(summary);
            }
        }
        let mut files = Vec::new();
        for file in pinned_files {
            if file.chat == board && state.reads_container(file.chat, account.id) {
                files.push(file);
            }
        }
        files.extend(regular_files);
        let pins = pinned_keys
            .into_iter()
            .filter(|pin| match pin.item_kind {
                LibraryPinKind::Page => pages.iter().any(|page| page.id == pin.item_id),
                LibraryPinKind::File => files.iter().any(|file| file.id == pin.item_id),
            })
            .collect::<Vec<_>>();
        Ok(json!(neha_space_api::responses::BoardLibraryResult {
            pages,
            files,
            pins,
            next_pages_cursor,
            next_files_cursor,
        }))
    })
}

/// Returns whether `account` may read `bot`'s Library.
///
/// A Bot's Library is readable to whoever may chat with it, to the readers of
/// a standalone Board that granted it a role, and to the members of a Group
/// it belongs to.
fn bot_library_usable(state: &neha_record::state::State, bot: Id, account: Id) -> bool {
    state.can_use_bot(bot, account).is_some()
        || state.boards.values().any(|board| {
            board.standalone
                && board.grants().can_read(account)
                && board.grants().bot_role(bot).is_some()
        })
        || state.groups.values().any(|group| {
            state.user_in_group(group.id, account)
                && group
                    .members
                    .iter()
                    .any(|member| member.member == neha::record::GroupMemberRef::Bot { id: bot })
        })
}

/// Keeps only the pins whose item is in the Library the caller just read.
///
/// A pin outlives its item and the caller's access to it, so the stored keys
/// are filtered against the visible list: a deleted item, one the caller can
/// no longer read, or one past the list's bound never reaches the client.
/// The stored order (most recently pinned first) is kept.
fn pins_among(
    pins: Vec<LibraryPinKey>,
    pages: &[PageSummary],
    files: &[FileSummary],
) -> Vec<LibraryPinKey> {
    pins.into_iter()
        .filter(|pin| match pin.item_kind {
            LibraryPinKind::Page => pages.iter().any(|page| page.id == pin.item_id),
            LibraryPinKind::File => files.iter().any(|file| file.id == pin.item_id),
        })
        .collect()
}

/// Lists a Bot's Pages and the Files the caller may read.
pub(super) async fn page_library(
    context: &PageEnv<'_>,
    account: &Account,
    bot: Id,
) -> Result<Outcome, ApiError> {
    let library = context
        .core
        .store
        .reader()
        .page_library(bot)
        .await
        .map_err(store_error)?;
    let pins = context
        .core
        .store
        .reader()
        .library_pins(account.id, bot)
        .await
        .map_err(store_error)?;
    let state = context
        .core
        .state
        .read()
        .map_err(|_| ApiError::internal("state lock"))?;
    if !bot_library_usable(&state, bot, account.id) {
        return Err(ApiError::not_found("no such Bot"));
    }
    let pages = library
        .pages
        .into_iter()
        .filter(|page| state.can_read_page(&page.access, page.owner, page.chat, account.id))
        .map(|page| neha_record_sql::store::read::page_summary(page, account.id))
        .collect::<Vec<_>>();
    let files = library
        .files
        .into_iter()
        .filter(|file| state.reads_container(file.chat, account.id))
        .collect::<Vec<_>>();
    let pins = pins_among(pins, &pages, &files);
    Outcome::read(PageLibraryView {
        bot,
        pages,
        files,
        pins,
    })
}

/// One Library item as the record holds it.
enum LibraryItem {
    Page(PageView),
    File(neha_record::state::FileView),
}

/// Checks that `item` is readable right now in the Library `scope` names.
///
/// A scope that names a Board is that Board's Library; any other scope is a
/// Bot's Library and must be usable by the caller (the `page_library` rule).
/// The item must live in that scope and be readable by the caller: a Page
/// through its access, a File through the container it was sent to. The
/// scope settles first, and every refusal answers `not_found`, so a caller
/// learns neither whether an item exists nor anything about a scope or item
/// it cannot read.
async fn check_pinnable(
    context: &PageEnv<'_>,
    user: Id,
    scope: Id,
    item_kind: LibraryPinKind,
    item_id: Id,
) -> Result<(), ApiError> {
    let board_scope = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        if state.boards.contains_key(&scope) {
            state
                .reads_board(scope, user)
                .ok_or_else(|| ApiError::not_found("no such Board"))?;
            true
        } else if bot_library_usable(&state, scope, user) {
            false
        } else {
            return Err(ApiError::not_found("no such Bot"));
        }
    };
    let reader = context.core.store.reader();
    let item = match item_kind {
        LibraryPinKind::Page => reader
            .page_by_id(item_id)
            .await
            .map_err(store_error)?
            .map(LibraryItem::Page),
        LibraryPinKind::File => reader
            .file_by_id(item_id)
            .await
            .map_err(store_error)?
            .filter(|file| !neha::record::is_widget_media_type(&file.media_type))
            .map(LibraryItem::File),
    };
    let Some(item) = item else {
        return Err(ApiError::not_found("no such Library item"));
    };
    let state = context
        .core
        .state
        .read()
        .map_err(|_| ApiError::internal("state lock"))?;
    let in_scope = match &item {
        LibraryItem::Page(page) => {
            if board_scope {
                page.chat == scope
            } else {
                page.bot == scope
            }
        }
        LibraryItem::File(file) => {
            if board_scope {
                file.chat == scope
            } else {
                file.author == Author::Bot(scope)
            }
        }
    };
    let readable = match &item {
        LibraryItem::Page(page) => state.can_read_page(&page.access, page.owner, page.chat, user),
        LibraryItem::File(file) => state.reads_container(file.chat, user),
    };
    if !in_scope || !readable {
        return Err(ApiError::not_found("no such Library item"));
    }
    Ok(())
}

/// Pins or unpins one File or Page in the caller's own Library scope.
///
/// A pin is the caller's own row and appends no event; the command result is
/// the record's idempotency receipt. Unpinning needs no visibility, so a
/// User can always drop a pin whose item was deleted or whose access went
/// away. Pinning checks the scope and the item first. The store refuses a
/// new pin past [`MAX_LIBRARY_PINS_PER_SCOPE`] for the caller and scope.
pub(super) async fn library_pin_set(
    envelope: CommandEnvelope<'_, &PageEnv<'_>>,
    scope: Id,
    item_kind: LibraryPinKind,
    item_id: Id,
    pinned: bool,
) -> Result<Outcome, ApiError> {
    let CommandEnvelope {
        context,
        account,
        command_id,
        fingerprint,
    } = envelope;
    if let Some(outcome) =
        replay_owned(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    if pinned {
        check_pinnable(context, account.id, scope, item_kind, item_id).await?;
    }
    let stored = context
        .core
        .store
        .set_library_pin(
            account.id,
            scope,
            item_kind,
            item_id,
            pinned,
            Timestamp::now(),
        )
        .await
        .map_err(store_error)?;
    if !stored {
        return Err(ApiError::invalid_argument(format!(
            "a User may pin at most {MAX_LIBRARY_PINS_PER_SCOPE} items in one Library"
        )));
    }
    let result = serde_json::to_value(neha_space_api::responses::LibraryPinSetResult {
        user: account.id,
        scope,
        item_kind,
        item_id,
        pinned,
    })
    .map_err(json_error)?;
    context
        .core
        .store
        .record_command_result(command_id, fingerprint, envelope.account.id, result.clone())
        .await
        .map_err(store_error)?;
    Ok(Outcome {
        committed: None,
        result,
        queued: Vec::new(),
        events: Vec::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID_A: &str = "0190a5b0-1234-7abc-8def-1234567890ab";
    const ID_B: &str = "01a2badf-226b-7770-9c89-89afef9eaf16";

    #[test]
    fn public_snapshot_strips_neha_links_from_html_and_svg_anchors_and_keeps_text() {
        let html = format!(
            r#"<p>Open <a href="neha:thread/{ID_A}">Design review</a>, <a href='neha:task/{ID_B}'>Ship it</a>, <a href=neha:page/{ID_A}>Plan</a>, <a HREF = "NEHA:bot/{ID_B}">Bot</a>, <a href="neha:thread/{ID_A}"class="tight">Tight</a> and <a href="https://example.com/docs">Docs</a>.</p>
<svg viewBox="0 0 10 10"><a href="neha:file/{ID_A}"><text>File</text></a><a xlink:href='neha:board/{ID_B}'><rect/></a><a title="a > b" href="neha:group/{ID_A}"/></svg>"#
        );
        let sanitized =
            String::from_utf8(public_page_snapshot_bytes(html.as_bytes())).expect("UTF-8 stays");
        assert!(!sanitized.contains(ID_A), "{sanitized}");
        assert!(!sanitized.contains(ID_B), "{sanitized}");
        assert!(
            !sanitized.to_ascii_lowercase().contains("neha:"),
            "{sanitized}"
        );
        assert!(sanitized.contains("<a>Design review</a>"), "{sanitized}");
        assert!(sanitized.contains("<a>Ship it</a>"), "{sanitized}");
        assert!(sanitized.contains("<a>Plan</a>"), "{sanitized}");
        assert!(sanitized.contains("<a>Bot</a>"), "{sanitized}");
        assert!(
            sanitized.contains(r#"<a class="tight">Tight</a>"#),
            "{sanitized}"
        );
        assert!(
            sanitized.contains("<a><text>File</text></a>"),
            "{sanitized}"
        );
        assert!(
            sanitized.contains(r#"<a href="https://example.com/docs">Docs</a>"#),
            "{sanitized}"
        );
        assert!(sanitized.contains("<a><rect/></a>"), "{sanitized}");
        assert!(sanitized.contains(r#"<a title="a > b"/>"#), "{sanitized}");
    }

    #[test]
    fn public_snapshot_never_rewrites_text_comments_scripts_or_unrelated_anchors() {
        let html = format!(
            r##"<p>Literal neha:thread/{ID_A} stays.</p><!-- <a href="neha:thread/{ID_A}">x</a> --><script>const x = '<a href="neha:thread/{ID_A}">y</a>';</script><style>a[href="neha:thread/{ID_A}"]{{}}</style><textarea><a href="neha:thread/{ID_A}">z</a></textarea><a name="anchor">Anchor</a><a href="mailto:user@example.com">Mail</a><a href="#top">Top</a>"##
        );
        assert_eq!(sanitize_public_page_html(&html), html);
    }

    #[test]
    fn public_snapshot_leaves_non_utf8_bytes_unchanged() {
        let bytes = [0xff, b'<', b'a'];
        assert_eq!(public_page_snapshot_bytes(&bytes), bytes);
    }

    #[test]
    fn public_snapshot_does_not_treat_a_self_closing_svg_title_as_raw_text() {
        let html = format!(
            r#"<svg><title/><a href="neha:thread/{ID_A}">After title</a></svg><p>Tail</p>"#
        );
        let sanitized = sanitize_public_page_html(&html);
        assert!(!sanitized.contains("neha:"), "{sanitized}");
        assert!(!sanitized.contains(ID_A), "{sanitized}");
        assert!(sanitized.contains("<a>After title</a>"), "{sanitized}");
        assert!(sanitized.contains("<p>Tail</p>"), "{sanitized}");
    }
}
