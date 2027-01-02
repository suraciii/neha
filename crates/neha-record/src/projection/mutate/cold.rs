//! Cold row derivation: historical collections, cascade deletes, and the
//! Runs that enter or leave the terminal cold snapshot.

use std::collections::{BTreeMap, BTreeSet};

use neha::id::Id;
use neha::record::{
    Author, AutomationOutcome, BotDeleted, BotTemplateLinkPublished, BotTemplateLinkRevoked, Event,
    PageDeleted, PagePublicLinkEnabled, PagePublicLinkRevoked, PageSaved,
};
use neha::seq::Seq;
use neha::time::Timestamp;
use neha::usage::Usage;

use crate::entities::dto::{AccessDto, ApprovalCardDto, StepDto};
use crate::projection::{
    ActionRow, ApprovalRow, AutomationFiringRow, BotTemplateLinkProjectionRow, CompactionRow,
    FileRow, FileScopeRow, GroupBotActivityRow, MemoryRow, MemoryTombstoneRow, MessageRow,
    PagePublicLinkProjectionRow, PageRow, PageVersionRow, ProjectionBase,
    ProjectionMaterializeError, ProjectionMutation, QuestionRow, RunRow, RunScope, RunSteerRow,
    TaskRow, ThreadRow, VaultRequestRow, VaultUseRow, encode_sorted_json, folded,
};
use crate::state::{
    ActionView, ApprovalView, Change, ColdDelta, ColdSnapshot, CompactionView, FileView,
    GroupChange, HistoryChange, MemoryTombstoneChange, MessageView, PageVersionView, QuestionView,
    RunView, StateDelta, TaskView, ThreadView,
};

use super::{
    EventRows, MutationSet, bigint, changed_value, decode, id, optional_text, scalar_text, text,
};

/// The batch inputs the cold row derivation reads.
pub(super) struct ColdInputs<'a> {
    pub(super) base: &'a dyn ProjectionBase,
    pub(super) delta: &'a StateDelta,
    pub(super) cold_base: &'a ColdSnapshot,
    pub(super) cold_delta: &'a ColdDelta,
    pub(super) events: &'a [Event],
    pub(super) scopes: &'a [RunScope],
}

/// Appends every cold row, cascade delete, and Run row mutation in batch order.
pub(super) fn collect(
    inputs: ColdInputs<'_>,
    event_rows: &mut EventRows,
    output: &mut MutationSet,
) -> Result<(), ProjectionMaterializeError> {
    let ColdInputs {
        base,
        delta,
        cold_base,
        cold_delta,
        events,
        scopes,
    } = inputs;
    collect_messages(cold_delta, output)?;
    collect_files(cold_delta, output)?;
    collect_pages(cold_delta, events, output)?;
    collect_bot_template_links(events, output)?;
    collect_runs(
        base, cold_base, delta, cold_delta, event_rows, scopes, output,
    )?;
    collect_bot_workspace_dirs(cold_delta, output);
    for scope in scopes {
        output.delete(ProjectionMutation::RunScopeDelete {
            scope: scope.clone(),
        });
        output.delete(ProjectionMutation::ActiveRunEntriesScopeDelete {
            scope: scope.clone(),
        });
        output.delete(ProjectionMutation::ActiveRunScopeDelete {
            scope: scope.clone(),
        });
        if let RunScope::Bot { bot, .. } = scope {
            output.delete(ProjectionMutation::ApprovalBotDelete { bot_id: *bot });
            output.delete(ProjectionMutation::CompactionBotDelete { bot_id: *bot });
            let keep_page_ids: Vec<Id> = cold_delta
                .pages
                .changes
                .iter()
                .filter_map(|(id, change)| match change {
                    Change::Upsert(touch)
                        if touch.value.view.bot == *bot && touch.value.view.read_only =>
                    {
                        Some(*id)
                    }
                    _ => None,
                })
                .collect();
            output.delete(ProjectionMutation::PageBotDelete {
                bot_id: *bot,
                keep_page_ids,
            });
            output.delete(ProjectionMutation::MemoryBotDelete { bot_id: *bot });
            output.delete(ProjectionMutation::VaultRequestBotDelete { bot_id: *bot });
        }
        // The same cascade removes every Message and Compaction of the
        // private Chats it covers. Naming the Chat clears those tables in
        // one statement instead of requiring resident Hot history.
        for chat in scope.chats() {
            output.delete(ProjectionMutation::MessageScopeDelete { chat_id: *chat });
            output.delete(ProjectionMutation::CompactionScopeDelete { chat_id: *chat });
        }
    }
    let is_deleted_standalone_board = |board: &Id| {
        base.is_threaded_container(board)
            || cold_delta
                .group_threads
                .groups
                .iter()
                .any(|(group, change)| {
                    group == board && matches!(change, GroupChange::Delete { .. })
                })
    };
    for board in &event_rows.deleted_boards {
        if is_deleted_standalone_board(board) {
            output.delete(ProjectionMutation::MessageScopeDelete { chat_id: *board });
            output.delete(ProjectionMutation::ApprovalScopeDelete { chat_id: *board });
            output.delete(ProjectionMutation::QuestionScopeDelete { chat_id: *board });
            output.delete(ProjectionMutation::CompactionScopeDelete { chat_id: *board });
            output.delete(ProjectionMutation::TaskScopeDelete { group_id: *board });
            output.delete(ProjectionMutation::VaultRequestScopeDelete { chat_id: *board });
        }
    }
    // `UserRemoved` also deletes solo standalone Boards and removes their Tasks and VaultRequests.
    for (board, change) in &delta.boards.changes {
        if matches!(change, Change::Delete { .. }) && is_deleted_standalone_board(board) {
            output.delete(ProjectionMutation::TaskScopeDelete { group_id: *board });
            output.delete(ProjectionMutation::VaultRequestScopeDelete { chat_id: *board });
        }
    }
    collect_approvals_and_questions(base, cold_base, delta, cold_delta, output)?;
    collect_compactions(cold_base, cold_delta, event_rows, output)?;
    collect_tasks(cold_delta, output)?;
    collect_threads(cold_base, cold_delta, output)?;
    collect_automation_firings(cold_delta, event_rows, output)?;
    collect_group_bot_activity(base, delta, cold_delta, event_rows, output)?;
    collect_memories(cold_delta, output)?;
    collect_memory_tombstones(cold_delta, output)?;
    collect_run_steers(cold_delta, output)?;
    collect_vault_requests(cold_delta, output)?;
    collect_vault_uses(cold_delta, output)?;
    Ok(())
}

/// The state of one Bot's template link after the events of a batch.
///
/// `preserve_published_at` records whether the first publish in the batch can
/// land on an already active stored row: a publish that follows a revoke in
/// the same batch starts from a tombstone or no row, so it always resets the
/// publication time.
enum BotTemplateLinkChange {
    /// No link event named this Bot.
    None,
    /// Only revokes named this Bot; the update preserves `published_at` and
    /// creates no row.
    RevokeOnly {
        revoked_at: Timestamp,
        updated_at: Timestamp,
        seq: Seq,
    },
    /// The link ends active after the batch.
    Active {
        preserve_published_at: bool,
        published_at: Timestamp,
        token_hash: String,
        updated_at: Timestamp,
        seq: Seq,
    },
    /// The link ends tombstoned after the batch.
    Tombstone {
        preserve_published_at: bool,
        published_at: Timestamp,
        revoked_at: Timestamp,
        updated_at: Timestamp,
        seq: Seq,
    },
    /// The Bot is deleted in this batch, so its link row goes away.
    Deleted,
}

/// Collects the Bot template link rows derived from link and Bot deletion
/// events in record order.
fn collect_bot_template_links(
    events: &[neha::record::Event],
    output: &mut MutationSet,
) -> Result<(), ProjectionMaterializeError> {
    let mut states: BTreeMap<Id, BotTemplateLinkChange> = BTreeMap::new();
    for event in events {
        match event.kind {
            neha::record::EventKind::BotTemplateLinkPublished => {
                let published: BotTemplateLinkPublished = decode(event)?;
                let state = states
                    .entry(published.bot)
                    .or_insert(BotTemplateLinkChange::None);
                let current = std::mem::replace(state, BotTemplateLinkChange::None);
                *state = match current {
                    BotTemplateLinkChange::None => BotTemplateLinkChange::Active {
                        preserve_published_at: true,
                        published_at: event.at,
                        token_hash: published.token_hash,
                        updated_at: event.at,
                        seq: event.seq,
                    },
                    BotTemplateLinkChange::RevokeOnly { .. } => BotTemplateLinkChange::Active {
                        preserve_published_at: false,
                        published_at: event.at,
                        token_hash: published.token_hash,
                        updated_at: event.at,
                        seq: event.seq,
                    },
                    BotTemplateLinkChange::Active {
                        preserve_published_at,
                        published_at,
                        ..
                    } => BotTemplateLinkChange::Active {
                        preserve_published_at,
                        published_at,
                        token_hash: published.token_hash,
                        updated_at: event.at,
                        seq: event.seq,
                    },
                    BotTemplateLinkChange::Tombstone { .. } => BotTemplateLinkChange::Active {
                        preserve_published_at: false,
                        published_at: event.at,
                        token_hash: published.token_hash,
                        updated_at: event.at,
                        seq: event.seq,
                    },
                    BotTemplateLinkChange::Deleted => BotTemplateLinkChange::Deleted,
                };
            }
            neha::record::EventKind::BotTemplateLinkRevoked => {
                let revoked: BotTemplateLinkRevoked = decode(event)?;
                let state = states
                    .entry(revoked.bot)
                    .or_insert(BotTemplateLinkChange::None);
                let current = std::mem::replace(state, BotTemplateLinkChange::None);
                *state = match current {
                    BotTemplateLinkChange::None => BotTemplateLinkChange::RevokeOnly {
                        revoked_at: event.at,
                        updated_at: event.at,
                        seq: event.seq,
                    },
                    BotTemplateLinkChange::RevokeOnly { .. } => BotTemplateLinkChange::RevokeOnly {
                        revoked_at: event.at,
                        updated_at: event.at,
                        seq: event.seq,
                    },
                    BotTemplateLinkChange::Active {
                        preserve_published_at,
                        published_at,
                        ..
                    } => BotTemplateLinkChange::Tombstone {
                        preserve_published_at,
                        published_at,
                        revoked_at: event.at,
                        updated_at: event.at,
                        seq: event.seq,
                    },
                    BotTemplateLinkChange::Tombstone {
                        preserve_published_at,
                        published_at,
                        ..
                    } => BotTemplateLinkChange::Tombstone {
                        preserve_published_at,
                        published_at,
                        revoked_at: event.at,
                        updated_at: event.at,
                        seq: event.seq,
                    },
                    BotTemplateLinkChange::Deleted => BotTemplateLinkChange::Deleted,
                };
            }
            neha::record::EventKind::BotDeleted => {
                let deleted: BotDeleted = decode(event)?;
                states.insert(deleted.bot, BotTemplateLinkChange::Deleted);
            }
            _ => {}
        }
    }
    for (bot, change) in states {
        match change {
            BotTemplateLinkChange::None => {}
            BotTemplateLinkChange::RevokeOnly {
                revoked_at,
                updated_at,
                seq,
            } => {
                output.insert(ProjectionMutation::BotTemplateLinkRevoke {
                    bot,
                    revoked_at,
                    updated_at,
                    seq,
                });
            }
            BotTemplateLinkChange::Active {
                preserve_published_at,
                published_at,
                token_hash,
                updated_at,
                seq,
            } => {
                output.insert(ProjectionMutation::BotTemplateLinkUpsert {
                    row: Box::new(BotTemplateLinkProjectionRow {
                        bot_id: bot.to_string(),
                        token_hash: Some(token_hash),
                        published_at: published_at.as_microseconds(),
                        updated_at: updated_at.as_microseconds(),
                        revoked_at: None,
                        seq: seq.as_i64(),
                    }),
                    preserve_published_at,
                });
            }
            BotTemplateLinkChange::Tombstone {
                preserve_published_at,
                published_at,
                revoked_at,
                updated_at,
                seq,
            } => {
                output.insert(ProjectionMutation::BotTemplateLinkUpsert {
                    row: Box::new(BotTemplateLinkProjectionRow {
                        bot_id: bot.to_string(),
                        token_hash: None,
                        published_at: published_at.as_microseconds(),
                        updated_at: updated_at.as_microseconds(),
                        revoked_at: Some(revoked_at.as_microseconds()),
                        seq: seq.as_i64(),
                    }),
                    preserve_published_at,
                });
            }
            BotTemplateLinkChange::Deleted => {
                output.delete(ProjectionMutation::BotTemplateLinkDelete(bot));
            }
        }
    }
    Ok(())
}

fn message_row(message: &MessageView) -> Result<MessageRow, ProjectionMaterializeError> {
    let files = message.file_ids();
    let files_json = if files.is_empty() {
        None
    } else {
        Some(text(&files)?)
    };
    let searchable = crate::state::chats::searchable_message_text(message);
    Ok(MessageRow {
        message_id: message.id.to_string(),
        chat_id: message.chat.to_string(),
        thread_id: id(message.thread_id),
        run_id: id(message.run),
        author: text(&message.author)?,
        acting_id: id(message.acting),
        text: message.text.clone(),
        text_folded: folded(&searchable),
        file_id: id(message.file),
        card_json: optional_text(&message.card)?,
        at: message.at.as_microseconds(),
        seq: message.seq.as_i64(),
        reply_to_id: id(message.reply_to),
        handoff_json: optional_text(&message.handoff)?,
        runs_json: text(&message.runs)?,
        mentions_json: text(&message.mentions)?,
        all_bots: i64::from(message.all_bots),
        compacted: 0,
        compacted_summary: None,
        automation_json: optional_text(&message.automation)?,
        bot_id: match message.author {
            Author::Bot(bot) => Some(bot.to_string()),
            Author::User(_) => None,
        },
        files_json,
        source_channel: optional_text(&message.source_channel)?,
    })
}

/// Emits the batch's folder reservation writes and Computer deletions for the
/// writer's custom statement phase, in the order the cold delta applies.
fn collect_bot_workspace_dirs(delta: &ColdDelta, output: &mut MutationSet) {
    for computer in &delta.bot_workspace_dir_computer_deletes {
        output.push_ordered(ProjectionMutation::BotWorkspaceDirComputerDelete {
            computer: *computer,
        });
    }
    for ((computer, folder), write) in &delta.bot_workspace_dir_reservations {
        output.push_ordered(ProjectionMutation::BotWorkspaceDirReservationUpsert {
            computer: *computer,
            folder: folder.clone(),
            owner: write.owner,
            preserve_existing: write.preserve_existing,
        });
    }
}

fn collect_messages(
    cold_delta: &ColdDelta,
    output: &mut MutationSet,
) -> Result<(), ProjectionMaterializeError> {
    // `messages.message_id` is a single-column primary key. The history
    // keeps every `(id, seq)` entry, while this log keeps the last actual
    // write or deletion for the ID, so the single row follows the latest
    // cursor whether the writes share a batch or not.
    for (id, change) in &cold_delta.messages.projection {
        match &change.value {
            Some(message) => {
                debug_assert_eq!(message.id, *id);
                output.upsert(&message_row(message)?, false)?;
            }
            None => output.delete(ProjectionMutation::MessageDelete(*id)),
        }
    }
    Ok(())
}

fn file_row(file: &FileView) -> Result<FileRow, ProjectionMaterializeError> {
    Ok(FileRow {
        file_id: file.id.to_string(),
        chat_id: file.chat.to_string(),
        name: file.name.clone(),
        name_folded: folded(&file.name),
        media_type: file.media_type.clone(),
        sha256: file.sha256.clone(),
        size: bigint(file.size)?,
        author: text(&file.author)?,
        acting_id: id(file.acting),
        at: file.at.as_microseconds(),
        seq: file.seq.as_i64(),
    })
}

fn file_scope_row(file: &FileView) -> Result<FileScopeRow, ProjectionMaterializeError> {
    Ok(FileScopeRow {
        chat_id: file.chat.to_string(),
        file_id: file.id.to_string(),
        name: file.name.clone(),
        name_folded: folded(&file.name),
        media_type: file.media_type.clone(),
        sha256: file.sha256.clone(),
        size: bigint(file.size)?,
        author: text(&file.author)?,
        acting_id: id(file.acting),
        at: file.at.as_microseconds(),
        seq: file.seq.as_i64(),
    })
}

fn collect_files(
    cold_delta: &ColdDelta,
    output: &mut MutationSet,
) -> Result<(), ProjectionMaterializeError> {
    // `files.file_id` is the existing single-column primary key. Hot
    // history keeps `(file_id, chat)` keys; this independent log preserves the
    // last actual write or deletion even when the net Hot change is empty.
    for (id, change) in &cold_delta.files.projection {
        match &change.value {
            Some(file) => output.upsert(&file_row(file)?, true)?,
            None => output.delete(ProjectionMutation::FileDelete(*id)),
        }
    }
    // `files` collapses both Conversations of one File ID into a single
    // row, so the per-Conversation rows come from the batch's final compound
    // changes: an upsert or recreation writes this Chat's after-image, and a
    // tombstone removes only this Chat's row.
    for ((file_id, chat_id), change) in &cold_delta.files.changes {
        match change {
            HistoryChange::Upsert(file) | HistoryChange::Recreate(file) => {
                debug_assert_eq!(file.id, *file_id);
                debug_assert_eq!(file.chat, *chat_id);
                output.upsert(&file_scope_row(file)?, false)?;
            }
            HistoryChange::Delete => {
                output.delete(ProjectionMutation::FileScopeDelete {
                    chat_id: *chat_id,
                    file_id: *file_id,
                });
            }
        }
    }
    Ok(())
}

fn run_row(run: &RunView) -> Result<RunRow, ProjectionMaterializeError> {
    let usage = run.usage.unwrap_or_default();
    Ok(RunRow {
        run_id: run.id.to_string(),
        chat_id: run.chat.to_string(),
        // Captured when the Run was queued: a later Message under the same
        // identifier cannot move it into another Thread.
        thread_id: id(run.thread_id),
        bot_id: run.bot.to_string(),
        acting_id: run.acting.to_string(),
        command_id: run.command.to_string(),
        message_id: run.message.to_string(),
        origin: scalar_text(&run.origin)?,
        quiet: i64::from(run.quiet),
        automation_id: id(run.automation),
        automation_scheduled_at: run.automation_scheduled_at.map(|at| at.as_microseconds()),
        automation_command: run.automation_command.clone(),
        automation_interval: run.automation_interval.map(bigint).transpose()?,
        automation_generation: run.automation_generation.map(bigint).transpose()?,
        automation_manual: i64::from(run.automation_manual),
        status: scalar_text(&run.status)?,
        started_at: run.started_at.map(|at| at.as_microseconds()),
        started_seq: run.started.map(|seq| seq.as_i64()),
        seq: run.seq.as_i64(),
        usage_seq: run.usage_seq.as_i64(),
        reply_id: id(run.reply),
        error: run.error.clone(),
        approval_id: id(run.approval),
        vault_request_id: id(run.vault_request),
        question_id: id(run.question),
        cwd: run.cwd.clone(),
        cwd_writable: i64::from(run.cwd_writable),
        computer_id: id(run.computer),
        access_json: optional_text(&run.access.as_ref().map(AccessDto::from))?,
        usage_uncached_input: bigint(usage.uncached_input)?,
        usage_cache_read: bigint(usage.cache_read)?,
        usage_cache_write: bigint(usage.cache_write)?,
        usage_output: bigint(usage.output)?,
        usage_reasoning: bigint(usage.reasoning)?,
        usage_web_search_requests: bigint(usage.web_search_requests)?,
        steps_json: text(
            &run.steps
                .iter()
                .map(|step| StepDto {
                    run: run.id,
                    ..StepDto::from(step)
                })
                .collect::<Vec<_>>(),
        )?,
        plan_json: text(&run.plan)?,
        waiting_json: optional_text(&run.waiting)?,
        subagent: id(run.subagent),
        subagent_title: run.subagent_title.clone(),
        subagent_parent: id(run.subagent_parent),
        input: run.input.clone(),
        result: run.result.clone(),
        delivered: i64::from(run.delivered),
        // Both taint levels share the one historical integer column so the
        // change needs no schema migration; see the codec in `state::taint`.
        taint_code: crate::state::taint::encode_projection(run.tainted, run.external_taint),
        finished_at: run.finished_at.map(|at| at.as_microseconds()),
        origin_automation_id: id(run.origin_automation),
        queued_at: run.queued_at.map(|at| at.as_microseconds()),
        locale: run.locale.clone(),
    })
}

fn action_row(
    run: Id,
    action: &ActionView,
    seq: Seq,
    screenshot_generation: Option<u64>,
) -> Result<ActionRow, ProjectionMaterializeError> {
    Ok(ActionRow {
        action_id: action.id.to_string(),
        run_id: run.to_string(),
        step: i64::from(action.step),
        seq: seq.as_i64(),
        tool: action.tool.clone(),
        arguments_json: text(&action.arguments)?,
        server_id: id(action.server),
        computer_id: id(action.computer),
        skill_id: id(action.skill),
        script: action.script.clone(),
        script_sha256: action.script_sha256.clone(),
        finished: i64::from(action.finished),
        status: scalar_text(&action.status)?,
        output: action.output.clone(),
        shell_json: optional_text(&action.shell)?,
        truncated: i64::from(action.truncated),
        omitted_bytes: bigint(action.omitted_bytes)?,
        error: action.error.clone(),
        image_sha256: action.image.clone(),
        screenshot_generation: screenshot_generation.map(bigint).transpose()?,
    })
}

fn collect_runs(
    base: &dyn ProjectionBase,
    cold_base: &ColdSnapshot,
    delta: &StateDelta,
    cold_delta: &ColdDelta,
    event_rows: &mut EventRows,
    scopes: &[RunScope],
    output: &mut MutationSet,
) -> Result<(), ProjectionMaterializeError> {
    for (run_id, change) in &delta.runs.changes {
        match change {
            Change::Upsert(touch) => {
                emit_run_upsert(base, cold_base, delta, event_rows, output, &touch.value)?;
            }
            Change::Delete { .. } => {
                // Every Run tombstone in a batch comes from the BotDeleted or
                // UserRemoved event that also produced these scopes. The
                // scoped delete removes the rows and actions in one
                // predicate, so a per-ID tombstone would only duplicate it.
                //
                // A batch with no removal event cannot carry a Run tombstone;
                // the per-ID path stays for such a hand-built delta and for
                // the historical behavior a writer test may replay.
                if !scopes.is_empty() {
                    continue;
                }
                let Some(run) = base.run(run_id) else {
                    continue;
                };
                let actions = run
                    .actions
                    .iter()
                    .map(|action| action.id)
                    .collect::<BTreeSet<_>>();
                output.delete_run(
                    *run_id,
                    run.chat,
                    actions.into_iter().collect(),
                    run.subagent.is_none(),
                );
            }
            Change::Evict(_) => {
                // A terminal Run leaves Hot state through the cold delta; its
                // canonical row is emitted from `cold_delta.terminal_runs`.
            }
        }
    }
    for (_, change) in &cold_delta.terminal_runs.changes {
        match change {
            Change::Upsert(touch) => {
                emit_run_upsert(base, cold_base, delta, event_rows, output, &touch.value)?;
            }
            Change::Delete { .. } | Change::Evict(_) => {
                // Leaving the cold snapshot means the Run moved back into Hot
                // state (a late revival) or a cascade scope already deletes it.
                // Neither removes the canonical row through this key.
            }
        }
    }
    Ok(())
}

fn emit_run_upsert(
    base: &dyn ProjectionBase,
    cold_base: &ColdSnapshot,
    delta: &StateDelta,
    event_rows: &EventRows,
    output: &mut MutationSet,
    run: &RunView,
) -> Result<(), ProjectionMaterializeError> {
    let base_run = base
        .run(&run.id)
        .or_else(|| cold_base.terminal_runs.get(&run.id));
    if !base_run.is_some_and(|base| run_row_unchanged(base, run)) {
        let row = run_row(run)?;
        output.upsert(&row, false)?;
    }
    emit_bot_usage_delta(base_run, run, output);
    let final_actions = run
        .actions
        .iter()
        .map(|action| action.id)
        .collect::<BTreeSet<_>>();
    if base_run.is_none()
        || (final_actions.is_empty() && base_run.is_some_and(|run| !run.actions.is_empty()))
    {
        output.delete(ProjectionMutation::RunActionsReconcile {
            run_id: run.id,
            final_action_ids: Vec::new(),
            stale_action_ids: Vec::new(),
            delete_all: true,
        });
    } else if !final_actions.is_empty() {
        let stale_actions = base_run
            .into_iter()
            .flat_map(|run| run.actions.iter())
            .map(|action| action.id)
            .filter(|action| !final_actions.contains(action))
            .collect::<Vec<_>>();
        if !stale_actions.is_empty() {
            output.delete(ProjectionMutation::RunActionsReconcile {
                run_id: run.id,
                final_action_ids: final_actions.iter().copied().collect(),
                stale_action_ids: stale_actions,
                delete_all: false,
            });
        }
    }
    emit_run_thread_update(base, delta, base_run, run, output);
    for action in &run.actions {
        let generation = changed_value(
            base.screenshot_generation(&action.id),
            &delta.screenshot_generations.changes,
            &action.id,
        );
        let seq = event_rows.action_seqs.get(&action.id).copied().or_else(|| {
            // Persist any in-flight `screenshot_generation` into
            // `run_actions` for active Runs (ON CONFLICT preserves
            // the original ActionStarted seq).
            (run.status.is_active() && generation.is_some()).then_some(run.seq)
        });
        if let Some(seq) = seq {
            output.upsert(&action_row(run.id, action, seq, generation)?, false)?;
        }
    }
    if event_rows.finished_runs.contains(&run.id) || !run.status.is_active() {
        output.insert(ProjectionMutation::RunClearScreenshotGenerations { run_id: run.id });
    }
    Ok(())
}

/// Exhaustively matches `RunView` and compares the fields that enter `runs`.
///
/// The destructuring has no `..`: every field must be named either as
/// compared (written by `run_row`) or as ignored (never in the row), so a new
/// `RunView` field fails to compile until classified. Comparison is by view
/// value; a field that encodes to the same row is rewritten conservatively.
macro_rules! run_row_matches {
    (
        $base:expr,
        $run:expr;
        compared { $($compared:ident),* $(,)? }
        ignored { $($ignored:ident),* $(,)? }
    ) => {{
        let RunView {
            $($compared,)*
            $($ignored: _,)*
        } = $run;
        true $(&& *$compared == $base.$compared)*
    }};
}

/// Whether `run` would write the same `runs` row as `base`.
///
/// That lets an `ActionStarted`/`ActionFinished` commit skip rewriting an
/// unchanged row without silently missing a future column.
fn run_row_unchanged(base: &RunView, run: &RunView) -> bool {
    run_row_matches!(
        base,
        run;
        compared {
            id,
            chat,
            bot,
            acting,
            command,
            origin,
            origin_automation,
            automation,
            quiet,
            automation_command,
            automation_interval,
            automation_generation,
            automation_scheduled_at,
            automation_manual,
            locale,
            queued_at,
            message,
            thread_id,
            subagent,
            subagent_title,
            subagent_parent,
            input,
            result,
            delivered,
            seq,
            started,
            started_at,
            finished_at,
            status,
            reply,
            usage,
            usage_seq,
            error,
            approval,
            vault_request,
            question,
            cwd,
            cwd_writable,
            computer,
            access,
            steps,
            plan,
            tainted,
            external_taint,
            waiting,
        }
        ignored {
            settles_command,
            allow_silent,
            origin_attended,
            automation_instruction,
            session_time_zone,
            budget_deadline,
            error_code,
            cwd_configured,
            once_grant,
            once_read_grant,
            actions,
        }
    )
}

/// Emits the thread-status work a Run upsert needs.
///
/// A Run that names its Thread only refreshes `threads.last_run_status` when
/// the facts deriving it (status, Thread, Subagent identity) changed or the row
/// was recreated with a later `seq`. A Run without a Thread never touches a
/// private 1:1 Chat, which has no Threads; only a historical or recreated
/// Group or Board Run whose Thread may still resolve from the source Message
/// asks the writer to resolve it.
fn emit_run_thread_update(
    base: &dyn ProjectionBase,
    delta: &StateDelta,
    base_run: Option<&RunView>,
    run: &RunView,
    output: &mut MutationSet,
) {
    // A changed `seq` means the row is a recreated or reused Run id: the
    // writer may clear the row's old Thread, so treat it as a new row.
    let recreated = base_run.is_some_and(|base| base.seq != run.seq);
    let changed = base_run.is_none_or(|base| {
        base.status != run.status
            || base.thread_id != run.thread_id
            || base.subagent != run.subagent
            || base.seq != run.seq
    });
    if let Some(thread_id) = run.thread_id {
        if run.subagent.is_none() && changed {
            output.insert(ProjectionMutation::RefreshThreadRunStatus {
                chat_id: run.chat,
                thread_id,
            });
        }
        return;
    }
    let private_chat = base.chat(&run.chat).is_some()
        || delta
            .chats
            .changes
            .iter()
            .any(|(chat, change)| *chat == run.chat && matches!(change, Change::Upsert(_)));
    if private_chat {
        return;
    }
    if base_run.is_none() || recreated || (run.subagent.is_none() && changed) {
        output.insert(ProjectionMutation::ResolveRunThread {
            run_id: run.id,
            chat_id: run.chat,
            message_id: run.message,
            refresh_status: run.subagent.is_none(),
        });
    }
}

/// Emits the Bot usage total delta of one Run upsert.
///
/// A Run that first becomes started contributes its whole usage, even when
/// that usage is zero: the Bot's totals row must exist to carry
/// `since_started_at`. A Run whose start moves earlier contributes a zero
/// delta that still moves `since_started_at` back. A start that moves later,
/// or a cleared start, is not subtracted because the stored total is a
/// monotonic sum of recorded starts; a Run tombstone or cascade recomputes the
/// affected Bots from the surviving Runs instead.
fn emit_bot_usage_delta(base_run: Option<&RunView>, run: &RunView, output: &mut MutationSet) {
    let Some(started_at) = run.started_at else {
        return;
    };
    let new_usage = run.usage.unwrap_or_default();
    let old_started = base_run.and_then(|base| base.started_at);
    let delta = match old_started {
        None => new_usage,
        Some(old_started) => {
            let old_usage = base_run.map(|base| base.usage.unwrap_or_default());
            let delta = saturating_usage_delta(new_usage, old_usage.unwrap_or_default());
            if delta == Usage::default() && started_at >= old_started {
                return;
            }
            delta
        }
    };
    output.insert(ProjectionMutation::BotUsageTotalDelta {
        run: run.id,
        bot: run.bot,
        started_at,
        delta,
    });
}

fn saturating_usage_delta(new: Usage, old: Usage) -> Usage {
    Usage {
        uncached_input: new.uncached_input.saturating_sub(old.uncached_input),
        cache_read: new.cache_read.saturating_sub(old.cache_read),
        cache_write: new.cache_write.saturating_sub(old.cache_write),
        output: new.output.saturating_sub(old.output),
        reasoning: new.reasoning.saturating_sub(old.reasoning),
        web_search_requests: new
            .web_search_requests
            .saturating_sub(old.web_search_requests),
    }
}

fn approval_row(approval: &ApprovalView) -> Result<ApprovalRow, ProjectionMaterializeError> {
    Ok(ApprovalRow {
        approval_id: approval.approval.to_string(),
        run_id: approval.run.to_string(),
        chat_id: approval.chat.to_string(),
        bot_id: approval.bot.to_string(),
        action_id: approval.action.to_string(),
        tool: approval.tool.clone(),
        summary: approval.summary.clone(),
        reason: scalar_text(&approval.reason)?,
        decided: approval.decided.map(i64::from),
        expired: i64::from(approval.expired),
        expires_at: approval.expires_at.map(|at| at.as_microseconds()),
        seq: approval.seq.as_i64(),
        handoff: i64::from(approval.handoff),
        card_json: text(&ApprovalCardDto::from(approval))?,
    })
}

fn question_row(
    base: &dyn ProjectionBase,
    cold_base: &ColdSnapshot,
    delta: &StateDelta,
    cold_delta: &ColdDelta,
    question: &QuestionView,
) -> Result<QuestionRow, ProjectionMaterializeError> {
    let answer_context = question.answer.and_then(|answer_id| {
        let key = (question.run, answer_id);
        let steer_context = match delta
            .run_steer_contexts
            .changes
            .iter()
            .find(|(known, _)| *known == key)
            .map(|(_, change)| change)
        {
            Some(Change::Upsert(touch)) => Some(touch.value.clone()),
            Some(Change::Delete { .. } | Change::Evict(_)) | None => {
                // `RunFinished` releases every Run-scoped replay context in the
                // same batch that may have decided the Question. The historical
                // Question still records the context its answer carried, so
                // read the committed context rather than the released delta.
                base.state().run_steer_contexts.get(&key).cloned()
            }
        };
        steer_context.or_else(|| {
            // A same-batch `QuestionDecided` + `RunFinished` has no committed
            // steer context yet: the answer Message carries the same sequence
            // and app context the reducer copied before releasing it.
            // Read the earliest Message with this identity in the Question's
            // Conversation: one batch may reuse the ID in another Chat or at
            // several cursors, and the live reducer and replay both pick that
            // earliest scoped row.
            let message = cold_delta.messages.value_by_id_scope(
                &cold_base.messages,
                answer_id,
                question.chat,
            )?;
            (!message.app_context.is_empty()).then(|| (message.seq, message.app_context.clone()))
        })
    });
    let (answer_app_context_seq, answer_app_context_json) = match answer_context {
        Some((seq, entries)) if !entries.is_empty() => {
            (Some(seq.as_i64()), Some(encode_sorted_json(&entries)?))
        }
        _ => (None, None),
    };
    Ok(QuestionRow {
        question_id: question.question.to_string(),
        message_id: Some(question.message.to_string()),
        run_id: question.run.to_string(),
        chat_id: question.chat.to_string(),
        bot_id: question.bot.to_string(),
        acting_id: question.acting.to_string(),
        step: i64::from(question.step),
        call_index: i64::from(question.index),
        call: question.call.clone(),
        input_json: text(&question.input)?,
        decision_json: optional_text(&question.decision)?,
        answer_id: id(question.answer),
        expired: i64::from(question.expired),
        closed: i64::from(question.closed),
        expires_at: question.expires_at.map(|at| at.as_microseconds()),
        seq: question.seq.as_i64(),
        answer_app_context_seq,
        answer_app_context_json,
    })
}

fn collect_approvals_and_questions(
    base: &dyn ProjectionBase,
    cold_base: &ColdSnapshot,
    delta: &StateDelta,
    cold_delta: &ColdDelta,
    output: &mut MutationSet,
) -> Result<(), ProjectionMaterializeError> {
    for (id, change) in &cold_delta.approvals.changes {
        match change {
            Change::Upsert(touch) => {
                output.upsert(&approval_row(&touch.value)?, false)?;
            }
            Change::Delete { .. } | Change::Evict(_) => {
                output.delete(ProjectionMutation::ApprovalDelete(*id));
            }
        }
    }
    for (id, change) in &delta.questions.changes {
        match change {
            Change::Upsert(touch) => {
                output.upsert(
                    &question_row(base, cold_base, delta, cold_delta, &touch.value)?,
                    false,
                )?;
            }
            Change::Delete { .. } => output.delete(ProjectionMutation::QuestionDelete(*id)),
            Change::Evict(_) => {}
        }
    }
    for (id, change) in &cold_delta.questions.changes {
        match change {
            Change::Upsert(touch) => {
                // A finished Run moves every Question of the Run out of Hot
                // state, including decided and expired ones that already have
                // canonical rows. Skip the redundant upsert when the Question
                // left Hot unchanged; re-writing it after the Run released its
                // steer contexts would clear `answer_app_context_*`. A pending
                // Question closed by `RunFinished` differs from its Hot view
                // and is still written.
                let evicted = delta
                    .questions
                    .changes
                    .iter()
                    .any(|(key, change)| key == id && matches!(change, Change::Evict(_)));
                if evicted && base.state().questions.get(id) == Some(&touch.value) {
                    continue;
                }
                output.upsert(
                    &question_row(base, cold_base, delta, cold_delta, &touch.value)?,
                    false,
                )?;
            }
            Change::Delete { .. } | Change::Evict(_) => {
                output.delete(ProjectionMutation::QuestionDelete(*id));
            }
        }
    }
    Ok(())
}

fn page_row(page: &crate::state::PageRecord) -> Result<PageRow, ProjectionMaterializeError> {
    Ok(PageRow {
        page_id: page.view.id.to_string(),
        chat_id: page.view.chat.to_string(),
        owner_id: page.view.owner.to_string(),
        bot_id: page.view.bot.to_string(),
        title: page.view.title.clone(),
        access: text(&page.view.access)?,
        read_only: i64::from(page.view.read_only),
        current_version: i64::from(page.view.current_version),
        media_type: page.view.media_type.clone(),
        size: bigint(page.view.size)?,
        sha256: page.view.sha256.clone(),
        created: page.view.created.as_microseconds(),
        updated: page.view.updated.as_microseconds(),
        seq: page.view.seq.as_i64(),
    })
}

fn page_version_row(
    page: Id,
    version: &PageVersionView,
) -> Result<PageVersionRow, ProjectionMaterializeError> {
    Ok(PageVersionRow {
        page_id: page.to_string(),
        version: i64::from(version.version),
        media_type: version.media_type.clone(),
        size: bigint(version.size)?,
        sha256: version.sha256.clone(),
        at: version.at.as_microseconds(),
        seq: version.seq.as_i64(),
    })
}

/// The public link one Page holds after the events of a batch.
#[derive(Clone)]
enum PublicLinkChange {
    /// The link an enable event gave it.
    Enabled(PagePublicLinkProjectionRow),
    /// No link. `Some` names the token a revoke retires only while the stored
    /// row still holds it; `None` removes whatever the Page held.
    Revoked(Option<String>),
}

fn collect_pages(
    cold_delta: &ColdDelta,
    events: &[neha::record::Event],
    output: &mut MutationSet,
) -> Result<(), ProjectionMaterializeError> {
    let mut created_pages = BTreeSet::new();
    let mut links: BTreeMap<Id, PublicLinkChange> = BTreeMap::new();
    // Event order matters: PageDeleted → PageCreated(same id) coalesces to one
    // final Page upsert, but the old immutable versions must still be deleted.
    for event in events {
        match event.kind {
            neha::record::EventKind::PageCreated => {
                let created: neha::record::PageCreated = decode(event)?;
                created_pages.insert(created.page);
            }
            neha::record::EventKind::PageSaved => {
                let saved: PageSaved = decode(event)?;
                let version = PageVersionView {
                    version: saved.version,
                    media_type: saved.media_type.clone(),
                    size: saved.size,
                    sha256: saved.sha256.clone(),
                    at: event.at,
                    seq: event.seq,
                };
                output.upsert(&page_version_row(saved.page, &version)?, true)?;
            }
            neha::record::EventKind::PageDeleted => {
                let deleted: PageDeleted = decode(event)?;
                output.delete_page_versions(deleted.page);
                links.insert(deleted.page, PublicLinkChange::Revoked(None));
            }
            neha::record::EventKind::PagePublicLinkEnabled => {
                let enabled: PagePublicLinkEnabled = decode(event)?;
                links.insert(
                    enabled.page,
                    PublicLinkChange::Enabled(PagePublicLinkProjectionRow {
                        page_id: enabled.page.to_string(),
                        token_hash: enabled.token_hash,
                        enabled_at: event.at.as_microseconds(),
                        seq: event.seq.as_i64(),
                    }),
                );
            }
            neha::record::EventKind::PagePublicLinkRevoked => {
                let revoked: PagePublicLinkRevoked = decode(event)?;
                let change = match links.get(&revoked.page) {
                    // An enable earlier in this batch named another token: the
                    // revoke is late and leaves the new link alone.
                    Some(PublicLinkChange::Enabled(row))
                        if row.token_hash != revoked.token_hash =>
                    {
                        continue;
                    }
                    // The revoked link never reaches the table, and whatever
                    // the Page held before this batch goes with it.
                    Some(PublicLinkChange::Enabled(_)) => PublicLinkChange::Revoked(None),
                    Some(PublicLinkChange::Revoked(_)) => continue,
                    // Only the stored row knows whether this is the current
                    // token, so the delete names the token it may remove.
                    None => PublicLinkChange::Revoked(Some(revoked.token_hash)),
                };
                links.insert(revoked.page, change);
            }
            _ => {}
        }
    }
    for (id, change) in &cold_delta.pages.changes {
        match change {
            Change::Upsert(touch) => output.upsert(&page_row(&touch.value)?, false)?,
            Change::Delete { .. } | Change::Evict(_) => output.delete_page(*id),
        }
    }
    let final_pages = cold_delta
        .pages
        .changes
        .iter()
        .map(|(id, _)| *id)
        .collect::<BTreeSet<_>>();
    // A Page created and removed by a parent cascade in the same batch has no
    // final delta entry. Its event-derived versions are therefore orphans.
    for page in created_pages {
        if !final_pages.contains(&page) {
            output.discard_page_versions(page);
        }
    }
    // A Page the batch deleted has no link to write; its `PageDelete` removes
    // the row the cascade takes.
    for (page, change) in links {
        let deleted = cold_delta
            .pages
            .changes
            .iter()
            .any(|(id, change)| *id == page && matches!(change, Change::Delete { .. }));
        if deleted {
            continue;
        }
        match change {
            PublicLinkChange::Enabled(row) => output.upsert(&row, false)?,
            PublicLinkChange::Revoked(None) => {
                output.delete(ProjectionMutation::PagePublicLinkDelete(page));
            }
            PublicLinkChange::Revoked(Some(token_hash)) => {
                output.delete(ProjectionMutation::PagePublicLinkRevoke { page, token_hash });
            }
        }
    }
    Ok(())
}

fn compaction_row(view: &CompactionView) -> CompactionRow {
    CompactionRow {
        chat_id: view.chat.to_string(),
        thread_id: id(view.thread),
        thread_key: view
            .thread
            .map(|thread| thread.to_string())
            .unwrap_or_default(),
        bot_id: view.bot.to_string(),
        up_to_seq: view.up_to_seq.as_i64(),
        summary: view.summary.clone(),
        seq: view.seq.as_i64(),
    }
}

fn collect_compactions(
    cold_base: &ColdSnapshot,
    cold_delta: &ColdDelta,
    event_rows: &mut EventRows,
    output: &mut MutationSet,
) -> Result<(), ProjectionMaterializeError> {
    for (key, change) in &cold_delta.compactions.changes {
        match change {
            Change::Upsert(touch) => {
                output.upsert(&compaction_row(&touch.value), false)?;
            }
            Change::Delete { .. } | Change::Evict(_) => {
                output.delete(ProjectionMutation::CompactionDelete {
                    chat_id: key.0,
                    thread_key: key.1.map(|thread| thread.to_string()).unwrap_or_default(),
                    bot_id: key.2,
                });
            }
        }
    }
    let mut boundaries = BTreeMap::<(Id, Id), Seq>::new();
    for (_event, compacted) in std::mem::take(&mut event_rows.compactions) {
        if compacted.thread.is_some() {
            continue;
        }
        let key = (compacted.chat, compacted.bot);
        let previous = boundaries.get(&key).copied().or_else(|| {
            let old_key = (compacted.chat, None, compacted.bot);
            cold_base
                .compactions
                .get(&old_key)
                .map(|previous| previous.up_to_seq)
        });
        if let Some(previous) = previous {
            output.insert(ProjectionMutation::MessageCompaction {
                chat_id: compacted.chat,
                boundary_seq: previous,
                compacted: false,
                summary: None,
            });
        }
        // The writer updates the boundary through the indexed (chat_id, seq)
        // point lookup, so no message-id history scan is needed here.
        output.insert(ProjectionMutation::MessageCompaction {
            chat_id: compacted.chat,
            boundary_seq: compacted.up_to_seq,
            compacted: true,
            summary: Some(compacted.summary),
        });
        boundaries.insert(key, compacted.up_to_seq);
    }
    Ok(())
}

fn task_row(task: &TaskView) -> Result<TaskRow, ProjectionMaterializeError> {
    Ok(TaskRow {
        task_id: task.task.to_string(),
        group_id: task.group.to_string(),
        root_message_id: task.root_message.to_string(),
        thread_id: task.thread.to_string(),
        owner_id: task.owner.to_string(),
        assignee_id: id(task.assignee),
        state: scalar_text(&task.state)?,
        active_run_id: id(task.active_run),
        claimed_by_id: id(task.claimed_by),
        created: task.created.as_microseconds(),
        changed_seq: task.changed_seq.as_i64(),
        tags_json: text(&task.tags)?,
        needs_json: text(&task.needs)?,
        title: task.title.clone(),
        external_taint: task.external_taint.map(i64::from),
        origin_message_id: id(task.origin_message),
        state_reason: task.state_reason.clone(),
        state_history_json: match &task.state_history {
            Some(history) => Some(text(history)?),
            None => None,
        },
        archived_at: task.archived_at.map(|at| at.as_microseconds()),
        state_changed_at: task.state_changed_at.map(|at| at.as_microseconds()),
    })
}

fn collect_tasks(
    cold_delta: &ColdDelta,
    output: &mut MutationSet,
) -> Result<(), ProjectionMaterializeError> {
    for (id, change) in &cold_delta.tasks.changes {
        match change {
            Change::Upsert(touch) => output.upsert(&task_row(&touch.value)?, false)?,
            Change::Delete { .. } | Change::Evict(_) => {
                output.delete(ProjectionMutation::TaskDelete(*id));
            }
        }
    }
    Ok(())
}

fn thread_row(thread: &ThreadView) -> Result<ThreadRow, ProjectionMaterializeError> {
    Ok(ThreadRow {
        thread_id: thread.id.to_string(),
        group_id: thread.chat.to_string(),
        author: text(&thread.author)?,
        preview: thread.preview.clone(),
        card_kind: thread.card.clone(),
        file_id: id(thread.file),
        created: thread.created.as_microseconds(),
        created_seq: thread.created_seq.as_i64(),
        reply_count: i64::from(thread.reply_count),
        latest_json: optional_text(&thread.latest)?,
        participants_json: text(&thread.participants)?,
        last_activity: thread.last_activity.as_microseconds(),
        last_activity_seq: thread.last_activity_seq.as_i64(),
        last_run_status: "idle".to_owned(),
        archived_at: thread.archived_at.map(|at| at.as_microseconds()),
        plan_json: thread
            .work_plan
            .as_ref()
            .map(|plan| text(&plan.entries))
            .transpose()?,
        plan_updated_at: thread
            .work_plan
            .as_ref()
            .map(|plan| plan.updated_at.as_microseconds()),
        plan_updated_by: id(thread.work_plan.as_ref().and_then(|plan| plan.updated_by)),
    })
}

fn collect_threads(
    cold_base: &ColdSnapshot,
    cold_delta: &ColdDelta,
    output: &mut MutationSet,
) -> Result<(), ProjectionMaterializeError> {
    for (group, change) in &cold_delta.group_threads.groups {
        match change {
            GroupChange::Replace { removed, .. } => {
                for thread in removed {
                    output.delete(ProjectionMutation::ThreadDelete(*thread));
                }
            }
            GroupChange::Delete { .. } => {
                output.delete(ProjectionMutation::GroupThreadsDelete { group_id: *group });
                if let Some(threads) = cold_base.group_threads.get(group) {
                    for thread in threads.keys() {
                        output.delete(ProjectionMutation::ThreadDelete(*thread));
                    }
                }
            }
        }
    }
    for ((_group, thread), change) in &cold_delta.group_threads.threads {
        match change {
            Change::Upsert(touch) => {
                output.insert(ProjectionMutation::RefreshThreadRunStatus {
                    chat_id: touch.value.chat,
                    thread_id: touch.value.id,
                });
                output.upsert(&thread_row(&touch.value)?, false)?;
            }
            Change::Delete { .. } | Change::Evict(_) => {
                output.delete(ProjectionMutation::ThreadDelete(*thread));
            }
        }
    }
    // Threads first created and then removed with their Group in this batch do
    // not appear in the nested-map delta. Their retained Messages still name
    // the final thread IDs, so delete those explicitly as well.
    for change in cold_delta.messages.changes.values() {
        let (HistoryChange::Upsert(message) | HistoryChange::Recreate(message)) = change else {
            continue;
        };
        if let Some(thread) = message.thread_id
            && cold_delta
                .group_threads
                .groups
                .iter()
                .any(|(group, change)| {
                    *group == message.chat && matches!(change, GroupChange::Delete { .. })
                })
        {
            output.delete(ProjectionMutation::ThreadDelete(thread));
        }
    }
    Ok(())
}

fn outcome_run(outcome: &AutomationOutcome) -> Option<Id> {
    match outcome {
        AutomationOutcome::Started { run, .. } | AutomationOutcome::Checked { run } => Some(*run),
        AutomationOutcome::Skipped { .. } => None,
    }
}

fn collect_automation_firings(
    cold_delta: &ColdDelta,
    event_rows: &mut EventRows,
    output: &mut MutationSet,
) -> Result<(), ProjectionMaterializeError> {
    for (work, change) in &cold_delta.automation_firings.changes {
        let Change::Upsert(touch) = change else {
            continue;
        };
        for firing in &touch.value {
            let scheduled = firing.scheduled_at.as_microseconds();
            let fired = event_rows.fired.get(&(*work, scheduled));
            let finished = outcome_run(&firing.outcome)
                .is_some_and(|run| event_rows.finished_runs.contains(&run));
            if fired.is_none() && !finished {
                continue;
            }
            output.upsert(
                &AutomationFiringRow {
                    work_id: work.to_string(),
                    scheduled_at: scheduled,
                    fired_at: fired
                        .map_or(firing.fired_at, |event| event.at)
                        .as_microseconds(),
                    seq: fired.map(|event| event.seq.as_i64()),
                    outcome_json: text(&firing.outcome)?,
                    run_id: id(outcome_run(&firing.outcome)),
                    run_status: firing
                        .run_status
                        .map(|status| scalar_text(&status))
                        .transpose()?,
                    run_error: firing.run_error.clone(),
                },
                false,
            )?;
        }
    }
    Ok(())
}

fn collect_group_bot_activity(
    base: &dyn ProjectionBase,
    delta: &StateDelta,
    cold_delta: &ColdDelta,
    event_rows: &EventRows,
    output: &mut MutationSet,
) -> Result<(), ProjectionMaterializeError> {
    let is_group = |chat: Id| {
        base.is_threaded_container(&chat)
            || delta.boards.changes.iter().any(|(id, change)| {
                *id == chat && matches!(change, Change::Upsert(touch) if touch.value.standalone)
            })
            || event_rows.created_groups.contains(&chat)
            || delta
                .groups
                .changes
                .iter()
                .any(|(group, change)| *group == chat && matches!(change, Change::Upsert(_)))
    };
    let mut latest = BTreeMap::<(Id, Id), GroupBotActivityRow>::new();
    // Every MessageAdded contributes to its Group's Bot activity, including a
    // repeated ID at a later cursor: the direct replay applies each event and
    // the row keeps the latest cursor either way.
    for change in cold_delta.messages.changes.values() {
        let (HistoryChange::Upsert(message) | HistoryChange::Recreate(message)) = change else {
            continue;
        };
        if !is_group(message.chat) {
            continue;
        }
        let mut bots = BTreeSet::new();
        if let Author::Bot(bot) = message.author {
            bots.insert(bot);
        }
        if let Some(handoff) = &message.handoff {
            bots.extend(handoff.path.iter().copied());
        }
        for bot in bots {
            let row = GroupBotActivityRow {
                group_id: message.chat.to_string(),
                bot_id: bot.to_string(),
                last_message_id: message.id.to_string(),
                last_seq: message.seq.as_i64(),
            };
            match latest.get(&(message.chat, bot)) {
                Some(previous) if previous.last_seq >= row.last_seq => {}
                _ => {
                    latest.insert((message.chat, bot), row);
                }
            }
        }
    }
    for row in latest.into_values() {
        output.upsert(&row, false)?;
    }
    Ok(())
}

fn collect_memories(
    delta: &ColdDelta,
    output: &mut MutationSet,
) -> Result<(), ProjectionMaterializeError> {
    for (id, change) in &delta.memories.changes {
        match change {
            Change::Upsert(touch) => output.upsert(&MemoryRow::from_view(&touch.value)?, false)?,
            Change::Delete { .. } | Change::Evict(_) => {
                output.delete(ProjectionMutation::MemoryDelete(*id));
            }
        }
    }
    Ok(())
}

/// Writes the batch's coalesced Memory tombstones.
///
/// The reducer already dropped writes a later permanent deletion in the same
/// batch covers, and that deletion's SQL cascade removes stored rows, so each
/// key here is the batch's final word for its tombstone row.
fn collect_memory_tombstones(
    delta: &ColdDelta,
    output: &mut MutationSet,
) -> Result<(), ProjectionMaterializeError> {
    for (key, change) in &delta.memory_tombstones {
        match change {
            MemoryTombstoneChange::Upsert { text, removed_seq } => {
                output.upsert(
                    &MemoryTombstoneRow::from_key(key, text, *removed_seq),
                    false,
                )?;
            }
            MemoryTombstoneChange::Delete => {
                output.delete(ProjectionMutation::MemoryTombstoneDelete {
                    bot_id: key.bot,
                    scope: key.scope,
                    scope_id: key.scope_id.clone(),
                    acting_user_id: key.acting_user_id.clone(),
                    match_hash: MemoryTombstoneRow::match_hash(&key.normalized_text),
                });
            }
        }
    }
    Ok(())
}

/// Writes the batch's durable `RunSteered` facts, keyed by `(run, message)`.
///
/// The reducer already dropped writes for Runs a later permanent deletion in
/// the same batch removes, and that deletion's SQL cascade removes stored rows,
/// so each key here is the batch's final word for its steer row.
fn collect_run_steers(
    delta: &ColdDelta,
    output: &mut MutationSet,
) -> Result<(), ProjectionMaterializeError> {
    for ((run, message), seq) in &delta.run_steers {
        output.upsert(
            &RunSteerRow {
                run_id: run.to_string(),
                message_id: message.to_string(),
                seq: seq.as_i64(),
            },
            false,
        )?;
    }
    Ok(())
}

fn collect_vault_requests(
    delta: &ColdDelta,
    output: &mut MutationSet,
) -> Result<(), ProjectionMaterializeError> {
    for (id, change) in &delta.vault_requests.changes {
        match change {
            Change::Upsert(touch) => {
                output.upsert(&VaultRequestRow::from_view(&touch.value)?, false)?;
            }
            Change::Delete { .. } | Change::Evict(_) => {
                output.delete(ProjectionMutation::VaultRequestDelete(*id));
            }
        }
    }
    Ok(())
}

fn collect_vault_uses(
    delta: &ColdDelta,
    output: &mut MutationSet,
) -> Result<(), ProjectionMaterializeError> {
    for ((entry, computer), inserted, _) in &delta.vault_uses.changes {
        if *inserted {
            output.upsert(&VaultUseRow::from_pair(*entry, *computer), false)?;
        }
    }
    Ok(())
}
