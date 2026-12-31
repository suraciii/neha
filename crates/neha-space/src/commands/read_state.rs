//! Persisted Conversation & Thread read watermarks and authoritative L2
//! direct-unread projection.
//!
//! One authoritative module owns what counts as direct (L2) unread activity:
//! - 1:1 Chat: any visible non-self Message above the caller's read cursor.
//! - Group / Board Thread: relevant when the caller authored the root,
//!   participated in the Thread, owns a Task bound to the Thread, belongs to a
//!   solo-owner private Group, or was `@mentioned` / `acting` on an unread
//!   Message in the Thread.
//! - Group main stream (roots): L2 when solo-owner private Group or when an
//!   unread root Message `@mentions` the caller (or has `acting == caller`).
//!   Shared Group non-mention roots stay L3 (no Roster dot, no push) while
//!   retaining the caller's `read_seq` for the in-stream continuity divider.

use std::collections::{BTreeMap, HashMap, HashSet};

use neha::id::Id;
use neha::record::Author;
use neha::seq::Seq;
use neha::time::Timestamp;
use neha_record::state::{ContainerKind, HasGrants, State, StateAccess};
use neha_record::store::read::ORDINARY_THREAD_WATERMARK_LIMIT;
use neha_record::store::{ReadWatermark, ThreadSnapshot};
use neha_space_api::responses::{
    ConversationReadState, ReadMarkAllThreadsResult, ReadMarkResult, ReadStateListResult,
    RelevantPreview, ThreadReadWatermark, UnreadThreadSummary,
};

use crate::error::ApiError;
use crate::identity::Account;
use crate::presence::ReadStateChange;

use super::{Outcome, PreferencesEnv, store_error};

/// Maximum recently active Threads inspected per Group or Board during one
/// `read_state_list` call.
const MAX_ACTIVE_THREADS_PER_CONTAINER: usize = 200;

/// Maximum participated Threads returned across all Groups and Boards in one
/// `read_state_list` response.
const MAX_PARTICIPATED_THREADS: usize = 2000;

struct ContainerSnapshot {
    chats: Vec<Id>,
    groups: Vec<(Id, bool)>,
    boards: Vec<(Id, bool)>,
}

fn is_solo_owner_group(state: &State, group_id: Id, user: Id) -> bool {
    let Some(group) = state.groups.get(&group_id) else {
        return false;
    };
    if group.owner != user || group.public() {
        return false;
    }
    !group.members.iter().any(|member| {
        matches!(
            member.member,
            neha::record::GroupMemberRef::User { id } if id != user
        )
    })
}

fn is_solo_owner_board(state: &State, board_id: Id, user: Id) -> bool {
    let Some(board) = state.boards.get(&board_id) else {
        return false;
    };
    if board.owner != user || board.grants().everyone.is_some() {
        return false;
    }
    !board.grants().members.iter().any(|member| {
        matches!(
            member.member,
            neha::record::GroupMemberRef::User { id } if id != user
        )
    })
}

fn collect_readable_containers(state: &State, user: Id) -> ContainerSnapshot {
    let chats = state
        .chats
        .values()
        .filter(|chat| chat.owner == user)
        .map(|chat| chat.id)
        .collect::<Vec<_>>();
    let groups = state
        .group_order
        .iter()
        .filter_map(|id| {
            let group = state.reads_group(*id, user)?;
            if group.archived {
                return None;
            }
            Some((group.id, is_solo_owner_group(state, group.id, user)))
        })
        .collect::<Vec<_>>();
    let boards = state
        .boards
        .keys()
        .filter_map(|id| {
            let board = state.reads_board(*id, user)?;
            if board.archived {
                return None;
            }
            Some((board.board, is_solo_owner_board(state, board.board, user)))
        })
        .collect::<Vec<_>>();
    ContainerSnapshot {
        chats,
        groups,
        boards,
    }
}

/// Ensures `user` has an initialized cold-start read baseline row in
/// `read_watermarks`, appending it to `rows` if lazily created.
async fn ensure_user_baseline(
    context: &PreferencesEnv<'_>,
    user: Id,
    rows: &mut Vec<ReadWatermark>,
) -> Result<Seq, ApiError> {
    if let Some(row) = rows
        .iter()
        .find(|row| row.conversation.is_none() && row.thread.is_none())
    {
        return Ok(row.read_seq);
    }
    let current_last_seq = context.core.store.last_seq().await.map_err(store_error)?;
    let now = Timestamp::now();
    let baseline = context
        .core
        .store
        .ensure_read_baseline(user, current_last_seq, now)
        .await
        .map_err(store_error)?;
    rows.push(ReadWatermark {
        conversation: None,
        thread: None,
        read_seq: baseline,
        manual_unread: false,
        updated_at: now,
    });
    Ok(baseline)
}

/// Lists the caller's persisted read watermarks and authoritative L2 direct
/// unread states across all readable Chats, Groups, and Boards.
pub(super) async fn read_state_list(
    context: &PreferencesEnv<'_>,
    account: &Account,
) -> Result<Outcome, ApiError> {
    let user = account.id;
    let mut rows = context
        .core
        .store
        .reader()
        .read_watermarks(user)
        .await
        .map_err(store_error)?;
    let baseline_seq = ensure_user_baseline(context, user, &mut rows).await?;

    let mut conv_marks: HashMap<Id, ReadWatermark> = HashMap::new();
    let mut thread_marks: HashMap<(Id, Id), ReadWatermark> = HashMap::new();
    for row in rows {
        match (row.conversation, row.thread) {
            (Some(conv), None) => {
                conv_marks.insert(conv, row);
            }
            (Some(conv), Some(thread)) => {
                thread_marks.insert((conv, thread), row);
            }
            _ => {}
        }
    }
    // Measure ordinary thread marks before any readable-container filtering so
    // archived or revoked rows cannot hide truncation at the Space-wide cap.
    let ordinary_thread_marks = thread_marks
        .values()
        .filter(|row| !row.manual_unread)
        .count();

    let snapshot = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        collect_readable_containers(&state, user)
    };

    let group_ids = snapshot
        .groups
        .iter()
        .map(|(id, _)| *id)
        .collect::<Vec<_>>();
    let threaded_ids = group_ids
        .iter()
        .copied()
        .chain(snapshot.boards.iter().map(|(id, _)| *id))
        .collect::<Vec<_>>();

    let reader = context.core.store.reader();
    let latest_chat_msgs = reader
        .latest_non_self_messages(user, snapshot.chats.clone(), false)
        .await
        .map_err(store_error)?;
    let latest_group_roots = reader
        .latest_non_self_messages(user, group_ids.clone(), true)
        .await
        .map_err(store_error)?;

    // For shared Groups whose latest non-self root is above the caller's read
    // cursor, inspect whether any unread root directly mentions or acts for
    // the caller.
    let mut shared_root_checks = Vec::new();
    for (group_id, solo) in &snapshot.groups {
        if *solo {
            continue;
        }
        let eff_read = conv_marks
            .get(group_id)
            .map_or(baseline_seq, |row| row.read_seq.max(baseline_seq));
        if latest_group_roots
            .get(group_id)
            .is_some_and(|msg| msg.seq > eff_read)
        {
            shared_root_checks.push((*group_id, eff_read));
        }
    }
    let root_signals = reader
        .unread_root_signals(user, shared_root_checks)
        .await
        .map_err(store_error)?;

    // Inspect recently active Threads above `baseline_seq` across Groups and Boards,
    // and merge any manually unread Threads that fall at/below `baseline_seq` or
    // outside the top-N active window.
    let mut active_threads = reader
        .recent_active_threads(
            threaded_ids.clone(),
            baseline_seq,
            MAX_ACTIVE_THREADS_PER_CONTAINER,
        )
        .await
        .map_err(store_error)?;
    let threaded_set: HashSet<Id> = threaded_ids.iter().copied().collect();
    let mut present_threads: HashSet<(Id, Id)> = active_threads
        .iter()
        .flat_map(|(conv, list)| list.iter().map(|snap| (*conv, snap.thread.id)))
        .collect();
    let missing_manual_ids: Vec<Id> = thread_marks
        .iter()
        .filter_map(|((conv, tid), row)| {
            (row.manual_unread
                && threaded_set.contains(conv)
                && !present_threads.contains(&(*conv, *tid)))
            .then_some(*tid)
        })
        .collect();
    if !missing_manual_ids.is_empty() {
        for snap in reader
            .threads_by_ids(&missing_manual_ids)
            .await
            .map_err(store_error)?
        {
            let key = (snap.thread.chat, snap.thread.id);
            if snap.thread.archived_at.is_none()
                && thread_marks.get(&key).is_some_and(|row| row.manual_unread)
                && present_threads.insert(key)
            {
                active_threads
                    .entry(snap.thread.chat)
                    .or_default()
                    .push(snap);
            }
        }
    }

    // If the Space-wide ordinary thread watermark read hit its cap, fetch the
    // exact watermarks for any active Threads missing from the capped window so
    // already-read Threads never reappear as ghost unreads.
    if ordinary_thread_marks >= ORDINARY_THREAD_WATERMARK_LIMIT {
        let missing_targets: Vec<(Id, Id)> = active_threads
            .iter()
            .flat_map(|(conv, list)| {
                list.iter().filter_map(|snap| {
                    let key = (*conv, snap.thread.id);
                    (!thread_marks.contains_key(&key)).then_some(key)
                })
            })
            .collect();
        if !missing_targets.is_empty() {
            for row in reader
                .read_watermarks_for_threads(user, missing_targets)
                .await
                .map_err(store_error)?
            {
                if let (Some(conv), Some(thread)) = (row.conversation, row.thread) {
                    thread_marks.insert((conv, thread), row);
                }
            }
        }
    }

    let mut thread_signal_targets = Vec::new();
    let mut candidate_threads: BTreeMap<(Id, Id), (&ThreadSnapshot, Seq, bool)> = BTreeMap::new();
    for (container, list) in &active_threads {
        for thread_snap in list {
            let mark = thread_marks.get(&(*container, thread_snap.thread.id));
            let eff_thread_read = mark.map_or(baseline_seq, |row| row.read_seq.max(baseline_seq));
            let manual_thread_unread = mark.is_some_and(|row| row.manual_unread);
            if thread_snap.thread.last_activity_seq > eff_thread_read || manual_thread_unread {
                if thread_snap.thread.last_activity_seq > eff_thread_read {
                    thread_signal_targets.push((
                        *container,
                        thread_snap.thread.id,
                        eff_thread_read,
                    ));
                }
                candidate_threads.insert(
                    (*container, thread_snap.thread.id),
                    (thread_snap, eff_thread_read, manual_thread_unread),
                );
            }
        }
    }
    let thread_signals = reader
        .unread_thread_signals(user, thread_signal_targets)
        .await
        .map_err(store_error)?;
    let mut participated = reader
        .participated_threads(user, threaded_ids.clone(), MAX_PARTICIPATED_THREADS)
        .await
        .map_err(store_error)?;
    let participated_set: HashSet<(Id, Id)> = participated
        .threads
        .iter()
        .flat_map(|(container, tids)| tids.iter().map(|tid| (*container, *tid)))
        .collect();

    let group_solo_map: HashMap<Id, bool> = snapshot.groups.iter().copied().collect();
    let board_solo_map: HashMap<Id, bool> = snapshot.boards.iter().copied().collect();
    let mut conversations = Vec::new();

    // 1. 1:1 Chats
    for chat_id in &snapshot.chats {
        let mark = conv_marks.get(chat_id);
        let eff_read = mark.map_or(baseline_seq, |row| row.read_seq.max(baseline_seq));
        let manual_unread = mark.is_some_and(|row| row.manual_unread);
        let latest = latest_chat_msgs.get(chat_id);
        let latest_main_unread_seq = latest.filter(|msg| msg.seq > eff_read).map(|msg| msg.seq);
        let has_main_unread = latest_main_unread_seq.is_some();
        let has_unread = manual_unread || has_main_unread;
        let latest_relevant_preview =
            latest
                .filter(|msg| msg.seq > eff_read)
                .map(|msg| RelevantPreview {
                    author: msg.author,
                    text: msg.text.clone(),
                    file: msg.file,
                    card: msg.card,
                    at: msg.at,
                    seq: msg.seq,
                });
        conversations.push(ConversationReadState {
            conversation: *chat_id,
            read_seq: eff_read,
            manual_unread,
            has_unread,
            has_main_unread,
            latest_main_unread_seq,
            has_mention: false,
            latest_relevant_preview,
            unread_threads: Vec::new(),
            participated_threads: Vec::new(),
        });
    }

    // 2. Groups and Boards
    for container_id in &threaded_ids {
        let is_group = group_solo_map.contains_key(container_id);
        let solo = group_solo_map
            .get(container_id)
            .or_else(|| board_solo_map.get(container_id))
            .copied()
            .unwrap_or(false);
        let mark = conv_marks.get(container_id);
        let eff_read = mark.map_or(baseline_seq, |row| row.read_seq.max(baseline_seq));
        let manual_unread = mark.is_some_and(|row| row.manual_unread);

        let mut has_mention = false;
        let mut main_l2_unread = false;
        let mut latest_main_unread_seq: Option<Seq> = None;
        let mut best_preview: Option<RelevantPreview> = None;

        if is_group
            && let Some(latest_root) = latest_group_roots.get(container_id)
            && latest_root.seq > eff_read
        {
            if solo {
                main_l2_unread = true;
                latest_main_unread_seq = Some(latest_root.seq);
                best_preview = Some(RelevantPreview {
                    author: latest_root.author,
                    text: latest_root.text.clone(),
                    file: latest_root.file,
                    card: latest_root.card,
                    at: latest_root.at,
                    seq: latest_root.seq,
                });
            } else if let Some(signal) = root_signals.get(container_id)
                && (signal.has_mention || signal.has_acting)
            {
                main_l2_unread = true;
                has_mention |= signal.has_mention;
                if let Some(msg) = &signal.latest_relevant {
                    latest_main_unread_seq = Some(msg.seq);
                    best_preview = Some(RelevantPreview {
                        author: msg.author,
                        text: msg.text.clone(),
                        file: msg.file,
                        card: msg.card,
                        at: msg.at,
                        seq: msg.seq,
                    });
                }
            }
        }

        let mut unread_threads = Vec::new();
        if let Some(list) = active_threads.get(container_id) {
            for thread_snap in list {
                let tid = thread_snap.thread.id;
                let Some((_, eff_thread_read, manual_thread_unread)) =
                    candidate_threads.get(&(*container_id, tid))
                else {
                    continue;
                };
                if let Some(signal) = thread_signals.get(&(*container_id, tid))
                    && let Some(latest_non_self) = &signal.latest_non_self
                {
                    let participates = thread_snap.thread.author == Author::User(user)
                        || thread_snap
                            .thread
                            .participants
                            .contains(&Author::User(user))
                        || participated_set.contains(&(*container_id, tid));
                    let relevant = *manual_thread_unread
                        || solo
                        || participates
                        || signal.has_mention
                        || signal.has_acting;
                    if !relevant {
                        continue;
                    }
                    has_mention |= signal.has_mention;
                    let preview_candidate = RelevantPreview {
                        author: latest_non_self.author,
                        text: latest_non_self.text.clone(),
                        file: latest_non_self.file,
                        card: latest_non_self.card,
                        at: latest_non_self.at,
                        seq: latest_non_self.seq,
                    };
                    if best_preview
                        .as_ref()
                        .is_none_or(|current| preview_candidate.seq > current.seq)
                    {
                        best_preview = Some(preview_candidate);
                    }
                    unread_threads.push(UnreadThreadSummary {
                        thread: tid,
                        root_preview: thread_snap.thread.preview.clone(),
                        reply_count: thread_snap.thread.reply_count,
                        read_seq: *eff_thread_read,
                        latest_seq: latest_non_self.seq,
                        latest_at: latest_non_self.at,
                        latest_author: latest_non_self.author,
                        latest_preview: latest_non_self.text.clone(),
                        latest_file: latest_non_self.file,
                        latest_card: latest_non_self.card,
                        has_mention: signal.has_mention,
                    });
                } else if *manual_thread_unread {
                    let latest_author = thread_snap
                        .thread
                        .latest
                        .as_ref()
                        .map_or(thread_snap.thread.author, |latest| latest.author);
                    let latest_preview = thread_snap
                        .thread
                        .latest
                        .as_ref()
                        .map_or_else(|| thread_snap.thread.preview.clone(), |l| l.preview.clone());
                    let latest_file = thread_snap
                        .thread
                        .latest
                        .as_ref()
                        .map_or(thread_snap.thread.file.is_some(), |l| l.file.is_some());
                    let latest_card = thread_snap
                        .thread
                        .latest
                        .as_ref()
                        .map_or(thread_snap.thread.card.is_some(), |l| l.card.is_some());
                    unread_threads.push(UnreadThreadSummary {
                        thread: tid,
                        root_preview: thread_snap.thread.preview.clone(),
                        reply_count: thread_snap.thread.reply_count,
                        read_seq: *eff_thread_read,
                        latest_seq: thread_snap.thread.last_activity_seq,
                        latest_at: thread_snap.thread.last_activity,
                        latest_author,
                        latest_preview,
                        latest_file,
                        latest_card,
                        has_mention: false,
                    });
                }
            }
        }
        unread_threads.sort_by(|left, right| {
            right
                .latest_seq
                .cmp(&left.latest_seq)
                .then_with(|| left.thread.cmp(&right.thread))
        });

        let has_unread = manual_unread || main_l2_unread || !unread_threads.is_empty();
        let participated_threads = participated
            .threads
            .remove(container_id)
            .unwrap_or_default();
        conversations.push(ConversationReadState {
            conversation: *container_id,
            read_seq: eff_read,
            manual_unread,
            has_unread,
            has_main_unread: main_l2_unread,
            latest_main_unread_seq,
            has_mention,
            latest_relevant_preview: best_preview,
            unread_threads,
            participated_threads,
        });
    }

    let readable_set: HashSet<Id> = snapshot
        .chats
        .iter()
        .copied()
        .chain(threaded_ids.iter().copied())
        .collect();
    let threads = thread_marks
        .into_iter()
        .filter(|((conv, _), _)| readable_set.contains(conv))
        .map(|((conversation, thread), row)| ThreadReadWatermark {
            conversation,
            thread,
            read_seq: row.read_seq.max(baseline_seq),
            manual_unread: row.manual_unread,
        })
        .collect::<Vec<_>>();

    let result = ReadStateListResult {
        baseline_seq,
        conversations,
        threads,
        participated_threads_complete: Some(participated.complete),
    };
    Outcome::read(result)
}

fn ensure_readable_conversation(
    state: &State,
    user: Id,
    conversation: Id,
    require_threaded: bool,
) -> Result<(), ApiError> {
    let readable = match state.container_kind(conversation) {
        Some(ContainerKind::Chat) => state.owned_chat(conversation, user).is_some(),
        Some(ContainerKind::Group) => state.reads_group(conversation, user).is_some(),
        Some(ContainerKind::Board) => state.reads_board(conversation, user).is_some(),
        None => false,
    };
    if !readable {
        return Err(ApiError::not_found("no such Conversation"));
    }
    if require_threaded && !state.is_threaded_container(conversation) {
        return Err(ApiError::not_found("no such Group"));
    }
    Ok(())
}

async fn ensure_thread_exists(
    context: &PreferencesEnv<'_>,
    conversation: Id,
    thread: Id,
) -> Result<(), ApiError> {
    let reader = context.core.store.reader();
    let message = reader.message_by_id(thread).await.map_err(store_error)?;
    if message.is_some_and(|msg| msg.chat == conversation) {
        return Ok(());
    }
    let has_task = reader
        .tasks_for_groups(&[conversation], false)
        .await
        .map_err(store_error)?
        .into_iter()
        .any(|task| task.thread == thread);
    if !has_task {
        return Err(ApiError::not_found("no such Thread"));
    }
    Ok(())
}

/// Advances the caller's read watermark for one Conversation or Thread and
/// notifies other active connections of the same Account.
pub(super) async fn read_mark(
    context: &PreferencesEnv<'_>,
    account: &Account,
    conversation: Id,
    thread: Option<Id>,
    seq: Seq,
) -> Result<Outcome, ApiError> {
    {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        ensure_readable_conversation(&state, account.id, conversation, thread.is_some())?;
    }
    if let Some(thread_id) = thread {
        ensure_thread_exists(context, conversation, thread_id).await?;
    }
    let now = Timestamp::now();
    let stored = context
        .core
        .store
        .set_read_watermark(account.id, conversation, thread, seq, now)
        .await
        .map_err(store_error)?;
    context
        .delivery
        .presence
        .notify_read_state_changed(ReadStateChange {
            user: account.id,
            source_connection: context.connection,
            conversation,
            thread,
            read_seq: stored.read_seq,
            manual_unread: stored.manual_unread,
        });
    let result = ReadMarkResult {
        conversation,
        thread,
        read_seq: stored.read_seq,
        manual_unread: stored.manual_unread,
    };
    Outcome::read(result)
}

/// Sets or clears a manual-unread marker on one Conversation or Thread.
pub(super) async fn read_mark_unread(
    context: &PreferencesEnv<'_>,
    account: &Account,
    conversation: Id,
    thread: Option<Id>,
    unread: bool,
) -> Result<Outcome, ApiError> {
    {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        ensure_readable_conversation(&state, account.id, conversation, thread.is_some())?;
    }
    if let Some(thread_id) = thread {
        ensure_thread_exists(context, conversation, thread_id).await?;
    }
    let now = Timestamp::now();
    let stored = context
        .core
        .store
        .set_manual_unread(account.id, conversation, thread, unread, now)
        .await
        .map_err(store_error)?;
    context
        .delivery
        .presence
        .notify_read_state_changed(ReadStateChange {
            user: account.id,
            source_connection: context.connection,
            conversation,
            thread,
            read_seq: stored.read_seq,
            manual_unread: stored.manual_unread,
        });
    let result = ReadMarkResult {
        conversation,
        thread,
        read_seq: stored.read_seq,
        manual_unread: stored.manual_unread,
    };
    Outcome::read(result)
}

/// Marks every active Thread inside one Group or Board read up to its latest
/// activity cursor.
pub(super) async fn read_mark_all_threads(
    context: &PreferencesEnv<'_>,
    account: &Account,
    conversation: Id,
) -> Result<Outcome, ApiError> {
    {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        ensure_readable_conversation(&state, account.id, conversation, true)?;
    }
    let reader = context.core.store.reader();
    let mut existing_rows = reader
        .read_watermarks_for(account.id, Some(conversation))
        .await
        .map_err(store_error)?;
    let baseline_seq = ensure_user_baseline(context, account.id, &mut existing_rows).await?;
    let existing_threads: HashMap<Id, ReadWatermark> = existing_rows
        .into_iter()
        .filter_map(|row| row.thread.map(|thread| (thread, row)))
        .collect();
    let threads = reader
        .threads_for_group(conversation)
        .await
        .map_err(store_error)?;
    // Only upsert and broadcast Threads that actually have unread replies or a
    // manual-unread flag, avoiding unbounded write/broadcast bursts over
    // reply-free root Messages.
    let updates: Vec<(Id, Seq)> = threads
        .into_iter()
        .filter_map(|snap| {
            let existing = existing_threads.get(&snap.thread.id);
            let eff_read = existing.map_or(baseline_seq, |row| row.read_seq.max(baseline_seq));
            let manual_unread = existing.is_some_and(|row| row.manual_unread);
            let has_unread_replies =
                snap.thread.reply_count > 0 && snap.thread.last_activity_seq > eff_read;
            if has_unread_replies || manual_unread {
                Some((snap.thread.id, snap.thread.last_activity_seq.max(eff_read)))
            } else {
                None
            }
        })
        .collect();
    if updates.is_empty() {
        let result = ReadMarkAllThreadsResult {
            conversation,
            marked: Vec::new(),
        };
        return Outcome::read(result);
    }
    let now = Timestamp::now();
    let stored = context
        .core
        .store
        .set_read_watermarks_batch(account.id, conversation, updates, now)
        .await
        .map_err(store_error)?;
    let mut marked = Vec::with_capacity(stored.len());
    for row in stored {
        context
            .delivery
            .presence
            .notify_read_state_changed(ReadStateChange {
                user: account.id,
                source_connection: context.connection,
                conversation,
                thread: row.thread,
                read_seq: row.read_seq,
                manual_unread: row.manual_unread,
            });
        marked.push(ReadMarkResult {
            conversation,
            thread: row.thread,
            read_seq: row.read_seq,
            manual_unread: row.manual_unread,
        });
    }
    let result = ReadMarkAllThreadsResult {
        conversation,
        marked,
    };
    Outcome::read(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::fixtures::TestSpace;
    use neha::record::{EventDraft, EventKind};
    use neha::role::Role;
    use neha_record::store::AppendRequest;
    use serde_json::json;

    #[tokio::test]
    async fn read_state_list_and_mark_all_threads_avoid_ghost_unread_and_write_burst_past_cap() {
        let space = TestSpace::open().await;
        let owner = space
            .plane
            .identity
            .create_delegated_account(crate::seam::DELEGATED_ISSUER, "owner", "Ada", Role::Owner)
            .await
            .unwrap();
        let member = space
            .plane
            .identity
            .create_delegated_account(
                crate::seam::DELEGATED_ISSUER,
                "member",
                "Grace",
                Role::Member,
            )
            .await
            .unwrap();

        let group = Id::new();
        let archived_group = Id::new();
        space
            .plane
            .store
            .append(AppendRequest::new(
                Id::new(),
                "read-state-cap:setup",
                vec![
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(owner.id),
                        json!({"display_name": "Ada", "is_admin": true}),
                    ),
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(member.id),
                        json!({"display_name": "Grace", "is_admin": false}),
                    ),
                    EventDraft::new(
                        EventKind::GroupCreated,
                        Author::User(owner.id),
                        json!({"group": group, "owner": owner.id, "name": "Ops"}),
                    ),
                    EventDraft::new(
                        EventKind::GroupMemberAdded,
                        Author::User(owner.id),
                        json!({
                            "group": group,
                            "member": {"kind": "user", "id": member.id},
                            "added_by": owner.id,
                        }),
                    ),
                    EventDraft::new(
                        EventKind::GroupCreated,
                        Author::User(owner.id),
                        json!({"group": archived_group, "owner": owner.id, "name": "Old"}),
                    ),
                    EventDraft::new(
                        EventKind::GroupArchived,
                        Author::User(owner.id),
                        json!({"group": archived_group, "archived": true}),
                    ),
                ],
            ))
            .await
            .unwrap();

        let now = Timestamp::now();
        let baseline_seq = space.plane.store.last_seq().await.unwrap();
        space
            .plane
            .store
            .ensure_read_baseline(owner.id, baseline_seq, now)
            .await
            .unwrap();

        // Create an active Thread in `group` with a reply from `member` and mark
        // it completely read for `owner`.
        let capped_thread = Id::new();
        let reply = Id::new();
        space
            .plane
            .store
            .append(AppendRequest::new(
                Id::new(),
                "read-state-cap:thread",
                vec![
                    EventDraft::new(
                        EventKind::MessageAdded,
                        Author::User(owner.id),
                        json!({
                            "message": capped_thread,
                            "chat": group,
                            "text": "root topic",
                        }),
                    ),
                    EventDraft::new(
                        EventKind::MessageAdded,
                        Author::User(member.id),
                        json!({
                            "message": reply,
                            "chat": group,
                            "reply_to": capped_thread,
                            "text": "member reply",
                        }),
                    ),
                ],
            ))
            .await
            .unwrap();
        let reply_seq = space.plane.store.last_seq().await.unwrap();
        space
            .plane
            .store
            .set_read_watermark(owner.id, group, Some(capped_thread), reply_seq, now)
            .await
            .unwrap();
        space
            .plane
            .store
            .set_read_watermark(owner.id, group, None, reply_seq, now)
            .await
            .unwrap();

        // Fill the Space-wide ordinary thread watermark cap with newer marks in
        // `archived_group` so `capped_thread` is pushed out of `read_watermarks`
        // AND all 2,000 capped rows belong to an archived (non-readable) Group.
        let archived_marks: Vec<(Id, Seq)> = (0..ORDINARY_THREAD_WATERMARK_LIMIT)
            .map(|idx| {
                let s =
                    Seq::from_i64(reply_seq.as_i64() + 100 + i64::try_from(idx).unwrap()).unwrap();
                (Id::new(), s)
            })
            .collect();
        space
            .plane
            .store
            .set_read_watermarks_batch(owner.id, archived_group, archived_marks, now)
            .await
            .unwrap();

        let ctx = space.context();
        let listed: ReadStateListResult = serde_json::from_value(
            read_state_list(&ctx.preferences_env(), &owner)
                .await
                .unwrap()
                .result,
        )
        .unwrap();
        let group_state = listed
            .conversations
            .iter()
            .find(|conv| conv.conversation == group)
            .expect("active group present in read_state_list");
        assert!(
            group_state.unread_threads.is_empty(),
            "capped-out already-read Thread must not surface as a ghost unread: {:?}",
            group_state.unread_threads
        );
        assert!(
            !group_state.has_unread,
            "active group must remain fully read past the 2,000 watermark cap"
        );
        assert!(
            listed.threads.iter().any(|wm| {
                wm.conversation == group && wm.thread == capped_thread && wm.read_seq == reply_seq
            }),
            "point-fetched watermark for the active Thread must be included"
        );

        // Now push `capped_thread` past 2,000 ordinary marks inside `group`
        // itself and verify `read_mark_all_threads` produces zero writes.
        let group_marks: Vec<(Id, Seq)> = (0..ORDINARY_THREAD_WATERMARK_LIMIT)
            .map(|idx| {
                let s = Seq::from_i64(reply_seq.as_i64() + 10_000 + i64::try_from(idx).unwrap())
                    .unwrap();
                (Id::new(), s)
            })
            .collect();
        space
            .plane
            .store
            .set_read_watermarks_batch(owner.id, group, group_marks, now)
            .await
            .unwrap();

        let marked: ReadMarkAllThreadsResult = serde_json::from_value(
            read_mark_all_threads(&ctx.preferences_env(), &owner, group)
                .await
                .unwrap()
                .result,
        )
        .unwrap();
        assert!(
            marked.marked.is_empty(),
            "read_mark_all_threads must not re-mark already-read Threads past 2,000 rows: {:?}",
            marked.marked
        );
    }

    #[tokio::test]
    async fn archived_thread_is_excluded_from_read_state_and_mark_all() {
        let space = TestSpace::open().await;
        let owner = space
            .plane
            .identity
            .create_delegated_account(crate::seam::DELEGATED_ISSUER, "owner", "Ada", Role::Owner)
            .await
            .unwrap();
        let member = space
            .plane
            .identity
            .create_delegated_account(
                crate::seam::DELEGATED_ISSUER,
                "member",
                "Grace",
                Role::Member,
            )
            .await
            .unwrap();
        let group = Id::new();
        let root = Id::new();
        let plain = Id::new();
        space
            .plane
            .store
            .append(AppendRequest::new(
                Id::new(),
                "read-state-archive:setup",
                vec![
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(owner.id),
                        json!({"display_name": "Ada", "is_admin": true}),
                    ),
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(member.id),
                        json!({"display_name": "Grace", "is_admin": false}),
                    ),
                    EventDraft::new(
                        EventKind::GroupCreated,
                        Author::User(owner.id),
                        json!({"group": group, "owner": owner.id, "name": "Ops"}),
                    ),
                    EventDraft::new(
                        EventKind::GroupMemberAdded,
                        Author::User(owner.id),
                        json!({
                            "group": group,
                            "member": {"kind": "user", "id": member.id},
                            "added_by": owner.id,
                        }),
                    ),
                    EventDraft::new(
                        EventKind::MessageAdded,
                        Author::User(owner.id),
                        json!({"message": root, "chat": group, "text": "root topic"}),
                    ),
                    EventDraft::new(
                        EventKind::MessageAdded,
                        Author::User(owner.id),
                        json!({"message": plain, "chat": group, "text": "plain topic"}),
                    ),
                ],
            ))
            .await
            .unwrap();
        let now = Timestamp::now();
        let baseline_seq = space.plane.store.last_seq().await.unwrap();
        space
            .plane
            .store
            .ensure_read_baseline(owner.id, baseline_seq, now)
            .await
            .unwrap();
        space
            .plane
            .store
            .append(AppendRequest::new(
                Id::new(),
                "read-state-archive:reply-and-archive",
                vec![
                    EventDraft::new(
                        EventKind::MessageAdded,
                        Author::User(member.id),
                        json!({
                            "message": Id::new(),
                            "chat": group,
                            "reply_to": root,
                            "text": "unread reply in an archived thread",
                        }),
                    ),
                    EventDraft::new(
                        EventKind::ThreadArchived,
                        Author::User(owner.id),
                        json!({
                            "chat": group,
                            "thread": root,
                            "archived": true,
                            "source": "manual",
                        }),
                    ),
                ],
            ))
            .await
            .unwrap();
        let ctx = space.context();
        let listed: ReadStateListResult = serde_json::from_value(
            read_state_list(&ctx.preferences_env(), &owner)
                .await
                .unwrap()
                .result,
        )
        .unwrap();
        let group_state = listed
            .conversations
            .iter()
            .find(|conv| conv.conversation == group)
            .expect("active group present in read_state_list");
        assert!(
            group_state.unread_threads.is_empty(),
            "archived Thread must not surface as unread: {:?}",
            group_state.unread_threads
        );
        assert!(
            !group_state.has_unread,
            "archived Thread must not make the Group unread"
        );
        let marked: ReadMarkAllThreadsResult = serde_json::from_value(
            read_mark_all_threads(&ctx.preferences_env(), &owner, group)
                .await
                .unwrap()
                .result,
        )
        .unwrap();
        assert!(
            marked.marked.is_empty(),
            "mark-all-threads must skip archived Threads: {:?}",
            marked.marked
        );
    }
}
