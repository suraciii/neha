//! Batch authorization and live title resolution for inline entity links.
//!
//! `entity_resolve` is read-only: it consults the Hot state for the entities
//! it holds and one bounded batch read per cold table for the rest, then
//! rechecks every authority against the current Hot projection. Missing,
//! deleted, and unauthorized entities are omitted identically, so the answer
//! never leaks existence or a title across a permission boundary.

use std::collections::HashMap;
use std::collections::hash_map::Entry;

use neha::entity_ref::{EntityRefKind, MAX_ENTITY_TITLE_CHARS, sanitize_display_text};
use neha::id::Id;
use neha::surface::{
    ContainerKind as WireContainerKind, EntityResolveQuery, MAX_ENTITY_RESOLVE_ITEMS,
    ResolvedEntity,
};
use neha_record::state::{ContainerKind, State, StateAccess as _, StateRef, TaskView, UserView};
use neha_record::store::StoreReader;
use neha_record::store::read::ThreadSnapshot;

use crate::commands::authority::group_read;
use crate::error::ApiError;
use crate::identity::Account;

use super::{ChatsEnv, Outcome, read_json, store_error};

struct BoundTask {
    id: Id,
    title: Option<String>,
}

/// Answers one `entity_resolve` command.
pub(crate) async fn entity_resolve(
    context: &ChatsEnv<'_>,
    account: &Account,
    command: neha::surface::EntityResolve,
) -> Result<Outcome, ApiError> {
    if command.items.len() > MAX_ENTITY_RESOLVE_ITEMS {
        return Err(ApiError::invalid_argument(format!(
            "entity_resolve accepts at most {MAX_ENTITY_RESOLVE_ITEMS} items"
        )));
    }
    let resolved = resolve_query_items(
        context.core.store,
        context.core.state,
        account.id,
        command.items,
    )
    .await?;
    read_json(context.core.state, |_| {
        Ok(neha::surface::EntityResolveResult { resolved })
    })
}

/// Resolves entity references for one viewer, preserving input order and
/// deduplicating identical `(id, kind)` queries.
///
/// The same function backs the command handler and channel outbound title
/// substitution, so both authorize an entity through one implementation.
pub(crate) async fn resolve_query_items(
    store: &neha_record_sql::store::ProjectedStore,
    state: StateRef<'_>,
    viewer: Id,
    items: Vec<EntityResolveQuery>,
) -> Result<Vec<ResolvedEntity>, ApiError> {
    if items.len() > MAX_ENTITY_RESOLVE_ITEMS {
        return Err(ApiError::invalid_argument(format!(
            "entity_resolve accepts at most {MAX_ENTITY_RESOLVE_ITEMS} items"
        )));
    }
    let mut queries: Vec<EntityResolveQuery> = Vec::new();
    for item in items {
        if !queries.contains(&item) {
            queries.push(item);
        }
    }
    if queries.is_empty() {
        return Ok(Vec::new());
    }

    let mut task_ids: Vec<Id> = Vec::new();
    let mut thread_ids: Vec<Id> = Vec::new();
    let mut page_ids: Vec<Id> = Vec::new();
    let mut file_ids: Vec<Id> = Vec::new();
    {
        let state = state.read().map_err(|_| ApiError::internal("state lock"))?;
        for query in &queries {
            match query.kind {
                Some(EntityRefKind::Task) => push_unique(&mut task_ids, query.id),
                Some(EntityRefKind::Thread) => push_unique(&mut thread_ids, query.id),
                Some(EntityRefKind::Page) => push_unique(&mut page_ids, query.id),
                Some(EntityRefKind::File) => push_unique(&mut file_ids, query.id),
                Some(EntityRefKind::Group | EntityRefKind::Board | EntityRefKind::Bot) => {}
                None => {
                    let hot = state.groups.contains_key(&query.id)
                        || state.boards.contains_key(&query.id)
                        || state.bots.contains_key(&query.id);
                    if !hot {
                        push_unique(&mut task_ids, query.id);
                        push_unique(&mut thread_ids, query.id);
                        push_unique(&mut page_ids, query.id);
                        push_unique(&mut file_ids, query.id);
                    }
                }
            }
        }
    }

    let reader = store.reader();
    let (tasks, threads, pages, files) = tokio::try_join!(
        fetch_tasks(&reader, &task_ids),
        fetch_threads(&reader, &thread_ids),
        fetch_pages(&reader, &page_ids),
        fetch_files(&reader, &file_ids),
    )?;
    let mut threads: HashMap<Id, ThreadSnapshot> = threads
        .into_iter()
        .map(|snapshot| (snapshot.thread.id, snapshot))
        .collect();

    // A Task without its own title falls back to its Thread's preview. The
    // Thread may not have been named by the request, so fetch those rows now.
    let missing_task_threads: Vec<Id> = tasks
        .values()
        .filter_map(|task| {
            let has_title = task.title.as_deref().is_some_and(|title| {
                !sanitize_display_text(title, MAX_ENTITY_TITLE_CHARS).is_empty()
            });
            (!has_title && !threads.contains_key(&task.thread)).then_some(task.thread)
        })
        .collect();
    // A Thread bound to a Task uses the Task's title when one exists.
    let thread_task_pairs: Vec<(Id, Id)> = threads
        .values()
        .map(|snapshot| (snapshot.thread.chat, snapshot.thread.id))
        .collect();
    let (fallback_threads, thread_tasks) = tokio::try_join!(
        async {
            if missing_task_threads.is_empty() {
                return Ok(Vec::new());
            }
            fetch_threads(&reader, &missing_task_threads).await
        },
        async {
            if thread_task_pairs.is_empty() {
                return Ok(Vec::new());
            }
            reader
                .tasks_for_threads(&thread_task_pairs)
                .await
                .map_err(store_error)
        },
    )?;
    for snapshot in fallback_threads {
        threads.insert(snapshot.thread.id, snapshot);
    }
    let mut thread_tasks = thread_tasks;
    thread_tasks.sort_unstable_by_key(|task| task.task);
    let mut bound_tasks: HashMap<Id, BoundTask> = HashMap::new();
    for task in thread_tasks {
        let title = task
            .title
            .as_deref()
            .map(|title| sanitize_display_text(title, MAX_ENTITY_TITLE_CHARS))
            .filter(|title| !title.is_empty());
        match bound_tasks.entry(task.thread) {
            Entry::Vacant(entry) => {
                entry.insert(BoundTask {
                    id: task.task,
                    title,
                });
            }
            Entry::Occupied(mut entry) => {
                if entry.get().title.is_none() && title.is_some() {
                    entry.insert(BoundTask {
                        id: task.task,
                        title,
                    });
                }
            }
        }
    }
    let pages: HashMap<Id, neha::surface::PageView> =
        pages.into_iter().map(|page| (page.id, page)).collect();
    let files: HashMap<Id, neha::surface::FileSummary> =
        files.into_iter().map(|file| (file.id, file)).collect();

    let state = state.read().map_err(|_| ApiError::internal("state lock"))?;
    let mut resolved = Vec::with_capacity(queries.len());
    for query in &queries {
        let entity = match query.kind {
            Some(EntityRefKind::Group) => resolve_group(&state, query.id, viewer),
            Some(EntityRefKind::Board) => resolve_board(&state, query.id, viewer),
            Some(EntityRefKind::Bot) => resolve_bot(&state, query.id, viewer),
            Some(EntityRefKind::Task) => {
                resolve_task(&state, query.id, viewer, tasks.get(&query.id), &threads)
            }
            Some(EntityRefKind::Thread) => resolve_thread(
                &state,
                query.id,
                viewer,
                threads.get(&query.id),
                &bound_tasks,
            ),
            Some(EntityRefKind::Page) => {
                resolve_page(&state, query.id, viewer, pages.get(&query.id))
            }
            Some(EntityRefKind::File) => {
                resolve_file(&state, query.id, viewer, files.get(&query.id))
            }
            None => resolve_group(&state, query.id, viewer)
                .or_else(|| resolve_board(&state, query.id, viewer))
                .or_else(|| resolve_bot(&state, query.id, viewer))
                .or_else(|| resolve_task(&state, query.id, viewer, tasks.get(&query.id), &threads))
                .or_else(|| {
                    resolve_thread(
                        &state,
                        query.id,
                        viewer,
                        threads.get(&query.id),
                        &bound_tasks,
                    )
                })
                .or_else(|| resolve_page(&state, query.id, viewer, pages.get(&query.id)))
                .or_else(|| resolve_file(&state, query.id, viewer, files.get(&query.id))),
        };
        if let Some(entity) = entity {
            resolved.push(entity);
        }
    }
    Ok(resolved)
}

async fn fetch_tasks(reader: &StoreReader, ids: &[Id]) -> Result<HashMap<Id, TaskView>, ApiError> {
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    reader.tasks_by_ids(ids).await.map_err(store_error)
}

async fn fetch_threads(reader: &StoreReader, ids: &[Id]) -> Result<Vec<ThreadSnapshot>, ApiError> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    reader.threads_by_ids(ids).await.map_err(store_error)
}

async fn fetch_pages(
    reader: &StoreReader,
    ids: &[Id],
) -> Result<Vec<neha::surface::PageView>, ApiError> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    reader
        .pages_by_ids(ids, Some(ids.len()))
        .await
        .map_err(store_error)
}

async fn fetch_files(
    reader: &StoreReader,
    ids: &[Id],
) -> Result<Vec<neha::surface::FileSummary>, ApiError> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    reader
        .files_by_ids(ids, Some(ids.len()))
        .await
        .map_err(store_error)
}

fn push_unique(ids: &mut Vec<Id>, id: Id) {
    if !ids.contains(&id) {
        ids.push(id);
    }
}

fn sanitize_title(raw: &str) -> String {
    sanitize_display_text(raw, MAX_ENTITY_TITLE_CHARS)
}

fn sanitize_subtitle(raw: &str) -> Option<String> {
    let subtitle = sanitize_display_text(raw, MAX_ENTITY_TITLE_CHARS);
    (!subtitle.is_empty()).then_some(subtitle)
}

fn wire_container_kind(kind: Option<ContainerKind>) -> Option<WireContainerKind> {
    match kind {
        Some(ContainerKind::Chat) => Some(WireContainerKind::Chat),
        Some(ContainerKind::Group) => Some(WireContainerKind::Group),
        Some(ContainerKind::Board) => Some(WireContainerKind::Board),
        None => None,
    }
}

fn container_name(state: &State, id: Id) -> Option<String> {
    if let Some(group) = state.groups.get(&id) {
        return sanitize_subtitle(&group.name);
    }
    if let Some(board) = state.boards.get(&id) {
        return sanitize_subtitle(&board.name);
    }
    let chat = state.chats.get(&id)?;
    let bot = state.bots.get(&chat.bot)?;
    sanitize_subtitle(&bot.name)
}

fn container_archived(state: &State, id: Id) -> bool {
    match state.container_kind(id) {
        Some(ContainerKind::Group) => state.groups.get(&id).is_some_and(|group| group.archived),
        Some(ContainerKind::Board) => state.boards.get(&id).is_some_and(|board| board.archived),
        Some(ContainerKind::Chat) | None => false,
    }
}

fn container_fields(state: &State, id: Id) -> (Option<Id>, Option<WireContainerKind>, bool) {
    (
        Some(id),
        wire_container_kind(state.container_kind(id)),
        container_archived(state, id),
    )
}

fn resolve_group(state: &State, id: Id, viewer: Id) -> Option<ResolvedEntity> {
    let group = state.reads_group(id, viewer)?;
    Some(ResolvedEntity {
        id,
        kind: EntityRefKind::Group,
        title: sanitize_title(&group.name),
        subtitle: None,
        container_id: None,
        container_kind: Some(WireContainerKind::Group),
        thread_id: None,
        bound_task_id: None,
        media_type: None,
        bot_picture: None,
        archived: group.archived,
        navigable: true,
    })
}

fn resolve_board(state: &State, id: Id, viewer: Id) -> Option<ResolvedEntity> {
    let board = state.boards.get(&id)?;
    let administers = state.users.get(&viewer).is_some_and(UserView::is_admin);
    if !state.board_readable(board, viewer, administers) {
        return None;
    }
    Some(ResolvedEntity {
        id,
        kind: EntityRefKind::Board,
        title: sanitize_title(&board.name),
        subtitle: None,
        container_id: None,
        container_kind: Some(WireContainerKind::Board),
        thread_id: None,
        bound_task_id: None,
        media_type: None,
        bot_picture: None,
        archived: board.archived,
        navigable: true,
    })
}

fn resolve_bot(state: &State, id: Id, viewer: Id) -> Option<ResolvedEntity> {
    let bot = state.can_use_bot(id, viewer)?;
    Some(ResolvedEntity {
        id,
        kind: EntityRefKind::Bot,
        title: sanitize_title(&bot.name),
        subtitle: None,
        container_id: None,
        container_kind: None,
        thread_id: None,
        bound_task_id: None,
        media_type: None,
        bot_picture: bot.picture,
        archived: false,
        navigable: true,
    })
}

fn resolve_task(
    state: &State,
    id: Id,
    viewer: Id,
    task: Option<&TaskView>,
    threads: &HashMap<Id, ThreadSnapshot>,
) -> Option<ResolvedEntity> {
    let task = task?;
    group_read(state, task.group, viewer).ok()?;
    let title = task
        .title
        .as_deref()
        .map(sanitize_title)
        .filter(|title| !title.is_empty())
        .or_else(|| {
            threads
                .get(&task.thread)
                .filter(|snapshot| snapshot.thread.chat == task.group)
                .map(|snapshot| sanitize_title(&snapshot.thread.preview))
                .filter(|title| !title.is_empty())
        })
        .unwrap_or_default();
    let (container_id, container_kind, container_archived) = container_fields(state, task.group);
    let archived = container_archived || task.archived_at.is_some();
    Some(ResolvedEntity {
        id,
        kind: EntityRefKind::Task,
        title,
        subtitle: container_name(state, task.group),
        container_id,
        container_kind,
        thread_id: Some(task.thread),
        bound_task_id: None,
        media_type: None,
        bot_picture: None,
        archived,
        navigable: true,
    })
}

fn resolve_thread(
    state: &State,
    id: Id,
    viewer: Id,
    snapshot: Option<&ThreadSnapshot>,
    bound_tasks: &HashMap<Id, BoundTask>,
) -> Option<ResolvedEntity> {
    let thread = &snapshot?.thread;
    if !state.is_threaded_container(thread.chat) || !state.reads_container(thread.chat, viewer) {
        return None;
    }
    let bound = bound_tasks.get(&thread.id);
    let title = bound
        .and_then(|task| task.title.clone())
        .unwrap_or_else(|| sanitize_title(&thread.preview));
    let (container_id, container_kind, container_archived) = container_fields(state, thread.chat);
    let archived = container_archived || thread.archived_at.is_some();
    Some(ResolvedEntity {
        id,
        kind: EntityRefKind::Thread,
        title,
        subtitle: container_name(state, thread.chat),
        container_id,
        container_kind,
        thread_id: None,
        bound_task_id: bound.map(|task| task.id),
        media_type: None,
        bot_picture: None,
        archived,
        navigable: true,
    })
}

fn resolve_page(
    state: &State,
    id: Id,
    viewer: Id,
    page: Option<&neha::surface::PageView>,
) -> Option<ResolvedEntity> {
    let page = page?;
    if !state.can_read_page(&page.access, page.owner, page.chat, viewer) {
        return None;
    }
    let (container_id, container_kind, archived) = container_fields(state, page.chat);
    Some(ResolvedEntity {
        id,
        kind: EntityRefKind::Page,
        title: sanitize_title(&page.title),
        subtitle: sanitize_subtitle(&format!("v{}", page.current_version)),
        container_id,
        container_kind,
        thread_id: None,
        bound_task_id: None,
        media_type: None,
        bot_picture: None,
        archived,
        navigable: true,
    })
}

fn resolve_file(
    state: &State,
    id: Id,
    viewer: Id,
    file: Option<&neha::surface::FileSummary>,
) -> Option<ResolvedEntity> {
    let file = file?;
    if neha::record::is_widget_media_type(&file.media_type)
        || !state.reads_container(file.chat, viewer)
    {
        return None;
    }
    let (container_id, container_kind, archived) = container_fields(state, file.chat);
    Some(ResolvedEntity {
        id,
        kind: EntityRefKind::File,
        title: sanitize_title(&file.name),
        subtitle: container_name(state, file.chat),
        container_id,
        container_kind,
        thread_id: None,
        bound_task_id: None,
        media_type: Some(file.media_type.clone()),
        bot_picture: None,
        archived,
        navigable: true,
    })
}
