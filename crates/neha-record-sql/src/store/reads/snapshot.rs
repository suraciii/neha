//! The typed projection snapshot dispatcher.

use super::*;

/// Executes one typed projection read against an active SQLite or PostgreSQL
/// read transaction/connection using the default keyset batch size.
pub async fn read_projection_snapshot(
    exec: &mut DbExec<'_>,
    request: ReadRequest,
) -> Result<ReadResponse, StoreError> {
    read_projection_snapshot_with_batch(exec, request, neha_record::store::read::READ_BATCH_ROWS)
        .await
}

/// Executes one typed projection read against an active SQLite or PostgreSQL
/// read transaction/connection with an explicit per-statement keyset batch bound.
pub async fn read_projection_snapshot_with_batch(
    exec: &mut DbExec<'_>,
    request: ReadRequest,
    batch_rows: usize,
) -> Result<ReadResponse, StoreError> {
    match request {
        ReadRequest::SummonEvents { since_micros } => {
            let mut q = exec.sql();
            q.push(EVENTS)
                .push(" WHERE ")
                .where_space()
                .push("kind IN ('neha.summon.added', 'neha.summon.dismissed') AND at >= ")
                .bind(since_micros)
                .push(" ORDER BY seq ASC");
            let rows = exec.fetch_all(q).await?;
            let mut events = Vec::with_capacity(rows.len());
            for row in &rows {
                if let Some(event) = event_from_row(row)? {
                    events.push(event);
                }
            }
            Ok(ReadResponse::SummonEvents(events))
        }
        ReadRequest::LatestFailedRuns { pairs } => {
            let mut unique = pairs;
            unique.sort_unstable();
            unique.dedup();
            let mut marks: HashMap<(Id, Id), FailedRunMark> = HashMap::new();
            for chunk in unique.chunks(COLD_READ_PAIR_CHUNK) {
                let mut q = exec.sql();
                q.push("SELECT chat_id, thread_id, finished_at, seq, usage_seq FROM runs WHERE ")
                    .where_space()
                    .push(
                        "status = 'failed' AND subagent IS NULL AND finished_at IS NOT NULL \
                     AND (chat_id, thread_id) IN (",
                    );
                for (index, (chat, thread)) in chunk.iter().enumerate() {
                    if index > 0 {
                        q.push(", ");
                    }
                    q.push("(").bind(*chat).push(", ").bind(*thread).push(")");
                }
                q.push(") ORDER BY finished_at DESC, usage_seq DESC, seq DESC");
                for row in exec.fetch_all(q).await? {
                    let chat = required_id(row.get_str("chat_id")?)?;
                    let thread = required_id(row.get_str("thread_id")?)?;
                    let finished_at = Timestamp::from_microseconds(row.get_i64("finished_at")?)
                        .ok_or_else(|| corrupt("failed Run finished_at is out of range"))?;
                    let seq = row.get_i64("seq")?;
                    let usage_seq = row.get_i64("usage_seq")?;
                    let failure_seq = if usage_seq > 0 { usage_seq } else { seq };
                    let failure_seq = Seq::from_i64(failure_seq)
                        .ok_or_else(|| corrupt("failed Run seq is out of range"))?;
                    marks.entry((chat, thread)).or_insert(FailedRunMark {
                        at: finished_at,
                        seq: failure_seq,
                    });
                }
            }
            Ok(ReadResponse::LatestFailedRuns(marks))
        }
        ReadRequest::Messages {
            chat,
            thread,
            after,
            limit,
        } => {
            let limit = read_limit(limit)?;
            let mut q = exec.sql();
            q.push("SELECT ")
                .push(MESSAGE_COLUMNS)
                .push(" FROM messages WHERE ")
                .where_space()
                .push("chat_id = ")
                .bind(chat);
            if let Some(thread) = thread {
                q.push(" AND thread_id = ").bind(thread);
            }
            q.push(" AND seq > ")
                .bind(after.as_i64())
                .push(" ORDER BY seq ASC");
            if let Some(limit) = limit {
                q.push(" LIMIT ").bind(limit);
            }
            let rows = exec.fetch_all(q).await?;
            let messages = rows
                .iter()
                .map(|row| MessageRow::from_db_row(row)?.into_view())
                .collect::<Result<Vec<_>, _>>()?;
            Ok(ReadResponse::Messages(messages))
        }
        ReadRequest::MessagePage(query) => {
            if let Some(message_id) = query.message {
                let mut q = exec.sql();
                q.push("SELECT ")
                    .push(MESSAGE_COLUMNS)
                    .push(" FROM messages WHERE ")
                    .where_space()
                    .push("chat_id = ")
                    .bind(query.chat)
                    .push(" AND message_id = ")
                    .bind(message_id)
                    .push(" LIMIT 1");
                let row = exec.fetch_optional(q).await?;
                let messages = row
                    .as_ref()
                    .map(|row| MessageRow::from_db_row(row)?.into_view())
                    .transpose()?
                    .into_iter()
                    .collect();
                return Ok(ReadResponse::MessagePage(MessagePageRows {
                    messages,
                    has_more: false,
                }));
            }
            let fetch_limit = read_limit(Some(query.limit.saturating_add(1)))?
                .ok_or_else(|| corrupt("message page limit missing"))?;
            let mut q = exec.sql();
            q.push("SELECT ")
                .push(MESSAGE_COLUMNS)
                .push(" FROM messages WHERE ")
                .where_space()
                .push("chat_id = ")
                .bind(query.chat);
            if let Some(thread) = query.thread {
                q.push(" AND thread_id = ").bind(thread);
            } else if query.roots_only {
                q.push(" AND (thread_id IS NULL OR thread_id = message_id)");
            }
            if let Some(after) = query.after {
                q.push(" AND seq > ")
                    .bind(after.as_i64())
                    .push(" ORDER BY seq ASC LIMIT ")
                    .bind(fetch_limit);
                let rows = exec.fetch_all(q).await?;
                let has_more = rows.len() > query.limit;
                let messages = rows
                    .iter()
                    .take(query.limit)
                    .map(|row| MessageRow::from_db_row(row)?.into_view())
                    .collect::<Result<Vec<_>, _>>()?;
                Ok(ReadResponse::MessagePage(MessagePageRows {
                    messages,
                    has_more,
                }))
            } else {
                if let Some(before) = query.before {
                    q.push(" AND seq < ").bind(before.as_i64());
                }
                q.push(" ORDER BY seq DESC LIMIT ").bind(fetch_limit);
                let rows = exec.fetch_all(q).await?;
                let has_more = rows.len() > query.limit;
                let mut messages = rows
                    .iter()
                    .take(query.limit)
                    .map(|row| MessageRow::from_db_row(row)?.into_view())
                    .collect::<Result<Vec<_>, _>>()?;
                messages.reverse();
                Ok(ReadResponse::MessagePage(MessagePageRows {
                    messages,
                    has_more,
                }))
            }
        }
        ReadRequest::LastMessagePreviews { chats } => {
            let chats = sorted_unique_ids(chats);
            let mut previews = BTreeMap::new();
            for chunk in batch_chunks(exec.dialect(), &chats) {
                let chat_ids = id_strings(chunk);
                let mut q = exec.sql();
                match exec.dialect() {
                    Dialect::Sqlite => {
                        let json = serde_json::to_string(&chat_ids)
                            .map_err(|_| corrupt("preview chat list JSON could not be encoded"))?;
                        q.push(
                            "SELECT m.chat_id, m.seq, m.text, m.file_id, m.card_json, m.at \
                             FROM json_each(",
                        )
                        .bind(json)
                        .push(
                            ") AS c \
                             JOIN messages AS m ON m.rowid = (\
                               SELECT rowid FROM messages \
                               WHERE chat_id = c.value \
                               ORDER BY seq DESC LIMIT 1\
                             )",
                        );
                    }
                    Dialect::Postgres => {
                        q.push(
                            "SELECT c.chat_id, m.seq, m.text, m.file_id, m.card_json, m.at \
                             FROM unnest(",
                        )
                        .bind(DbVal::TextArray(chat_ids))
                        .push(
                            "::text[]) AS c(chat_id) \
                             CROSS JOIN LATERAL (\
                               SELECT seq, text, file_id, card_json, at \
                               FROM messages WHERE ",
                        )
                        .where_space()
                        .push(
                            "chat_id = c.chat_id \
                               ORDER BY seq DESC LIMIT 1\
                             ) m",
                        );
                    }
                }
                for mut row in exec.fetch_all(q).await? {
                    let chat_id = row
                        .get_str("chat_id")?
                        .parse::<Id>()
                        .map_err(|_| corrupt("invalid chat_id in last_message_previews"))?;
                    if is_skill_save_card(&row)? {
                        let before = row.get_i64("seq")?;
                        let Some(earlier) =
                            preview_before_skill_save(exec, chat_id, before).await?
                        else {
                            continue;
                        };
                        row = earlier;
                    }
                    previews.insert(chat_id, preview_from_row(&row)?);
                }
            }
            Ok(ReadResponse::LastMessagePreviews(previews))
        }
        ReadRequest::Threads {
            group,
            archived,
            before,
            limit,
        } => {
            let (batch_rows, _) = read_batch_rows(batch_rows)?;
            let mut threads = Vec::new();
            let mut after: Option<(i64, String)> =
                before.map(|(seq, thread)| (seq.as_i64(), thread.to_string()));
            let mut remaining = limit;
            loop {
                if remaining == Some(0) {
                    break;
                }
                let batch_limit = remaining.map_or(batch_rows, |left| left.min(batch_rows));
                let batch_limit_i64 = i64::try_from(batch_limit)
                    .map_err(|_| corrupt("thread page limit is too large"))?;
                let mut q = exec.sql();
                q.push("SELECT ")
                    .push(THREAD_COLUMNS)
                    .push(" FROM threads WHERE ")
                    .where_space()
                    .push("group_id = ")
                    .bind(group);
                match archived {
                    neha::surface::ArchiveFilter::Exclude => {
                        q.push(" AND archived_at IS NULL");
                    }
                    neha::surface::ArchiveFilter::Only => {
                        q.push(" AND archived_at IS NOT NULL");
                    }
                    neha::surface::ArchiveFilter::Include => {}
                }
                if let Some((after_seq, after_thread)) = &after {
                    q.push(" AND (last_activity_seq < ")
                        .bind(*after_seq)
                        .push(" OR (last_activity_seq = ")
                        .bind(*after_seq)
                        .push(" AND thread_id < ")
                        .bind(after_thread.clone())
                        .push("))");
                }
                q.push(" ORDER BY last_activity_seq DESC, thread_id DESC LIMIT ")
                    .bind(batch_limit_i64);
                let rows = exec.fetch_all(q).await?;
                let count = rows.len();
                for row in &rows {
                    threads.push(ThreadRow::from_db_row(row)?.into_snapshot()?);
                }
                if let Some(last) = rows.last() {
                    after = Some((
                        last.get_i64("last_activity_seq")?,
                        last.get_str("thread_id")?,
                    ));
                }
                if let Some(left) = remaining.as_mut() {
                    *left = left.saturating_sub(count);
                }
                if count < batch_limit {
                    break;
                }
            }
            Ok(ReadResponse::Threads(threads))
        }
        ReadRequest::ThreadsByIds { ids } => {
            let ids = sorted_unique_ids(ids);
            let mut threads = Vec::new();
            for chunk in batch_chunks(exec.dialect(), &ids) {
                let thread_ids = id_strings(chunk);
                let mut q = exec.sql();
                q.push("SELECT ")
                    .push(THREAD_COLUMNS)
                    .push(" FROM threads WHERE ")
                    .where_space()
                    .push("thread_id ")
                    .in_strings(&thread_ids);
                for row in &exec.fetch_all(q).await? {
                    threads.push(ThreadRow::from_db_row(row)?.into_snapshot()?);
                }
            }
            Ok(ReadResponse::Threads(threads))
        }
        ReadRequest::FilesPage {
            chat,
            before,
            limit,
        } => {
            let limit = read_limit(Some(limit))?.ok_or_else(|| corrupt("files page limit"))?;
            let mut q = exec.sql();
            q.push("SELECT ")
                .push(FILE_COLUMNS)
                .push(" FROM files WHERE ")
                .where_space()
                .push("chat_id = ")
                .bind(chat)
                .push(" AND media_type != ")
                .bind(neha::record::WIDGET_MIME_TYPE);
            if let Some(before) = before {
                q.push(" AND seq < ").bind(before.as_i64());
            }
            q.push(" ORDER BY seq DESC LIMIT ").bind(limit);
            let rows = exec.fetch_all(q).await?;
            let mut files = rows
                .iter()
                .map(|row| FileRow::from_db_row(row)?.into_view())
                .collect::<Result<Vec<_>, _>>()?;
            files.reverse();
            Ok(ReadResponse::Files(files))
        }
        ReadRequest::FilesByIds { ids, limit } => {
            let ids = sorted_unique_ids(ids);
            let sql_limit = read_limit(limit)?;
            let chunks: Vec<_> = batch_chunks(exec.dialect(), &ids).collect();
            let single_chunk = chunks.len() <= 1;
            let mut files = Vec::new();
            for chunk in chunks {
                let file_ids = id_strings(chunk);
                let mut q = exec.sql();
                q.push("SELECT ")
                    .push(FILE_COLUMNS)
                    .push(" FROM files WHERE ")
                    .where_space()
                    .push("file_id ")
                    .in_strings(&file_ids)
                    .push(" ORDER BY seq DESC, file_id DESC");
                if let Some(sql_limit) = sql_limit {
                    q.push(" LIMIT ").bind(sql_limit);
                }
                for row in exec.fetch_all(q).await? {
                    files.push(FileRow::from_db_row(&row)?.into_view()?);
                }
            }
            if !single_chunk {
                files.sort_by(|left, right| {
                    right
                        .seq
                        .cmp(&left.seq)
                        .then_with(|| right.id.cmp(&left.id))
                });
                if let Some(limit) = limit {
                    files.truncate(limit);
                }
            }
            Ok(ReadResponse::Files(files))
        }
        ReadRequest::FileBySha256 {
            chat,
            sha256,
            name,
            media_type,
        } => {
            let mut q = exec.sql();
            q.push("SELECT ")
                .push(FILE_COLUMNS)
                .push(" FROM files")
                .indexed_by("files_sha256")
                .push(" WHERE ")
                .where_space()
                .push("sha256 = ")
                .bind(sha256)
                .push(" AND chat_id = ")
                .bind(chat)
                .push(" AND name = ")
                .bind(name)
                .push(" AND media_type = ")
                .bind(media_type)
                .push(" ORDER BY seq ASC LIMIT 1");
            let row = exec.fetch_optional(q).await?;
            let view = row
                .as_ref()
                .map(|row| FileRow::from_db_row(row)?.into_view())
                .transpose()?;
            Ok(ReadResponse::File(view))
        }
        ReadRequest::Tasks {
            groups,
            filter,
            after_task,
            limit,
            archived,
            completed_since,
        } => {
            let groups = sorted_unique_ids(groups);
            let sql_limit = read_limit(limit)?;
            let chunks: Vec<_> = batch_chunks(exec.dialect(), &groups).collect();
            let single_chunk = chunks.len() <= 1;
            let mut tasks = Vec::new();
            for chunk in chunks {
                let group_ids = id_strings(chunk);
                let mut q = exec.sql();
                q.push("SELECT ")
                    .push(TASK_COLUMNS)
                    .push(" FROM tasks WHERE ")
                    .where_space()
                    .push("group_id ")
                    .in_strings(&group_ids);
                match filter {
                    TaskListFilter::All => {}
                    TaskListFilter::ReadyUnbound => {
                        q.push(" AND state = 'ready' AND active_run_id IS NULL");
                    }
                    TaskListFilter::InProgress => {
                        q.push(" AND state IN ('claimed', 'in_progress')");
                    }
                    TaskListFilter::BlockedUnbound => {
                        q.push(" AND state = 'blocked' AND active_run_id IS NULL");
                    }
                }
                match archived {
                    neha::surface::ArchiveFilter::Exclude => {
                        q.push(" AND archived_at IS NULL");
                    }
                    neha::surface::ArchiveFilter::Only => {
                        q.push(" AND archived_at IS NOT NULL");
                    }
                    neha::surface::ArchiveFilter::Include => {}
                }
                if let Some(completed_since) = completed_since {
                    q.push(" AND (state <> 'completed' OR COALESCE(state_changed_at, created) >= ")
                        .bind(completed_since.as_microseconds())
                        .push(")");
                }
                if let Some(after_task) = after_task {
                    q.push(" AND task_id > ").bind(after_task);
                }
                q.push(" ORDER BY task_id ASC");
                if let Some(sql_limit) = sql_limit {
                    q.push(" LIMIT ").bind(sql_limit);
                }
                for row in exec.fetch_all(q).await? {
                    tasks.push(TaskRow::from_db_row(&row)?.into_view()?);
                }
            }
            if !single_chunk {
                tasks.sort_by_key(|task| task.task);
                if let Some(limit) = limit {
                    tasks.truncate(limit);
                }
            }
            fill_task_work_plan_summaries(exec, &mut tasks).await?;
            Ok(ReadResponse::Tasks(tasks))
        }
        ReadRequest::OutcomeTasks {
            groups,
            floor,
            after,
            limit,
        } => {
            let sql_limit = read_limit(Some(limit))?
                .ok_or_else(|| corrupt("outcome task page limit is missing"))?;
            let groups = sorted_unique_ids(groups);
            let chunks: Vec<_> = batch_chunks(exec.dialect(), &groups).collect();
            let single_chunk = chunks.len() <= 1;
            let mut tasks = Vec::new();
            for chunk in chunks {
                let group_ids = id_strings(chunk);
                let mut q = exec.sql();
                q.push("SELECT ")
                    .push(TASK_COLUMNS)
                    .push(" FROM tasks WHERE ")
                    .where_space()
                    .push("group_id ")
                    .in_strings(&group_ids)
                    .push(" AND state IN ('completed', 'failed') AND archived_at IS NULL");
                if let Some(floor) = floor {
                    q.push(" AND changed_seq > ").bind(floor.as_i64());
                }
                if let Some((changed_seq, task)) = after {
                    q.push(" AND (changed_seq < ")
                        .bind(changed_seq.as_i64())
                        .push(" OR (changed_seq = ")
                        .bind(changed_seq.as_i64())
                        .push(" AND task_id < ")
                        .bind(task)
                        .push("))");
                }
                q.push(" ORDER BY changed_seq DESC, task_id DESC LIMIT ")
                    .bind(sql_limit);
                for row in exec.fetch_all(q).await? {
                    tasks.push(TaskRow::from_db_row(&row)?.into_view()?);
                }
            }
            if !single_chunk {
                tasks.sort_by(|left, right| {
                    right
                        .changed_seq
                        .cmp(&left.changed_seq)
                        .then_with(|| right.task.cmp(&left.task))
                });
                tasks.dedup_by_key(|task| task.task);
                tasks.truncate(limit);
            }
            fill_task_work_plan_summaries(exec, &mut tasks).await?;
            Ok(ReadResponse::Tasks(tasks))
        }
        ReadRequest::Task { task } => {
            let mut q = exec.sql();
            q.push("SELECT ")
                .push(TASK_COLUMNS)
                .push(" FROM tasks WHERE ")
                .where_space()
                .push("task_id = ")
                .bind(task);
            let row = exec.fetch_optional(q).await?;
            let mut view = row
                .as_ref()
                .map(|row| TaskRow::from_db_row(row)?.into_view_with_history())
                .transpose()?;
            if let Some(view) = view.as_mut() {
                fill_task_work_plan_summaries(exec, std::slice::from_mut(view)).await?;
            }
            Ok(ReadResponse::Task(Box::new(view)))
        }
        ReadRequest::Message { message } => {
            let mut q = exec.sql();
            q.push("SELECT ")
                .push(MESSAGE_COLUMNS)
                .push(" FROM messages WHERE ")
                .where_space()
                .push("message_id = ")
                .bind(message);
            let row = exec.fetch_optional(q).await?;
            let view = row
                .as_ref()
                .map(|row| MessageRow::from_db_row(row)?.into_view())
                .transpose()?;
            Ok(ReadResponse::Message(Box::new(view)))
        }
        ReadRequest::MessagesByIds { ids } => {
            let ids = sorted_unique_ids(ids);
            let mut messages = Vec::new();
            for chunk in batch_chunks(exec.dialect(), &ids) {
                let message_ids = id_strings(chunk);
                let mut q = exec.sql();
                q.push("SELECT ")
                    .push(MESSAGE_COLUMNS)
                    .push(" FROM messages WHERE ")
                    .where_space()
                    .push("message_id ")
                    .in_strings(&message_ids);
                for row in &exec.fetch_all(q).await? {
                    messages.push(MessageRow::from_db_row(row)?.into_view()?);
                }
            }
            messages.sort_by_key(|message| message.id);
            Ok(ReadResponse::Messages(messages))
        }
        ReadRequest::Run { run } => {
            let mut q = exec.sql();
            q.push("SELECT ")
                .push(RUN_DETAIL_COLUMNS)
                .push(" FROM runs WHERE ")
                .where_space()
                .push("run_id = ")
                .bind(run)
                .push(" AND status IN (")
                .push(TERMINAL_RUN_STATUSES)
                .push(")");
            let row = exec.fetch_optional(q).await?;
            let mut view = row
                .as_ref()
                .map(|row| RunRow::from_db_row(row)?.into_view())
                .transpose()?;
            if let Some(run_view) = view.as_mut() {
                let mut actions_q = exec.sql();
                actions_q
                    .push("SELECT ")
                    .push(ACTION_COLUMNS)
                    .push(" FROM run_actions WHERE ")
                    .where_space()
                    .push("run_id = ")
                    .bind(run)
                    .push(" ORDER BY step ASC, seq ASC, action_id ASC");
                run_view.actions = exec
                    .fetch_all(actions_q)
                    .await?
                    .iter()
                    .map(|row| ActionRow::from_db_row(row)?.into_view())
                    .collect::<Result<Vec<_>, _>>()?;
            }
            Ok(ReadResponse::Run(Box::new(view)))
        }
        ReadRequest::LatestThreadRun { chat, thread } => {
            let mut q = exec.sql();
            q.push("SELECT ")
                .push(RUN_SUMMARY_COLUMNS)
                .push(" FROM runs WHERE ")
                .where_space()
                .push("chat_id = ")
                .bind(chat)
                .push(" AND thread_id = ")
                .bind(thread)
                .push(" AND subagent IS NULL ORDER BY seq DESC LIMIT 1");
            let row = exec.fetch_optional(q).await?;
            let view = row
                .as_ref()
                .map(|row| RunRow::from_db_row(row)?.into_view())
                .transpose()?;
            Ok(ReadResponse::Run(Box::new(view)))
        }
        ReadRequest::ThreadHasNewerSucceededRun {
            chat,
            thread,
            run,
            seq,
            finished_at,
        } => {
            let mut q = exec.sql();
            q.push("SELECT EXISTS(SELECT 1 FROM runs WHERE ")
                .where_space()
                .push("chat_id = ")
                .bind(chat)
                .push(" AND thread_id = ")
                .bind(thread)
                .push(" AND subagent IS NULL AND run_id != ")
                .bind(run)
                .push(" AND status = 'succeeded' AND (seq > ")
                .bind(seq.as_i64())
                .push(" OR finished_at > ")
                .bind(finished_at.as_microseconds())
                .push("))");
            Ok(ReadResponse::ThreadHasNewerSucceededRun(
                exec.fetch_bool(q).await?,
            ))
        }
        ReadRequest::RunIdentity { run } => {
            let mut q = exec.sql();
            q.push(
                "SELECT run_id, chat_id, thread_id, bot_id, acting_id, subagent, origin, status, \
                 seq FROM runs WHERE ",
            )
            .where_space()
            .push("run_id = ")
            .bind(run);
            let row = exec.fetch_optional(q).await?;
            let identity = row
                .as_ref()
                .map(|row| RunIdentityRow::from_db_row(row)?.into_identity())
                .transpose()?;
            Ok(ReadResponse::RunIdentity(Box::new(identity)))
        }
        ReadRequest::RunUsage { run } => {
            let mut q = exec.sql();
            q.push(
                "SELECT acting_id, usage_seq, usage_uncached_input, usage_cache_read, \
                 usage_cache_write, usage_output, usage_reasoning, usage_web_search_requests \
                 FROM runs WHERE ",
            )
            .where_space()
            .push("run_id = ")
            .bind(run);
            let row = exec.fetch_optional(q).await?;
            let usage = row.as_ref().map(RunUsageRead::from_db_row).transpose()?;
            Ok(ReadResponse::RunUsage(Box::new(usage)))
        }
        ReadRequest::RunOriginAutomation { run, queued_seq } => {
            Ok(ReadResponse::RunOriginAutomation(
                read_run_origin_automation(exec, run, queued_seq).await?,
            ))
        }
        ReadRequest::RecentRestartRecoveryBootCount { since } => {
            let mut q = exec.sql();
            q.push("SELECT DISTINCT fingerprint FROM commands WHERE ")
                .where_space()
                .push("created_at >= ")
                .bind(since.as_microseconds())
                .push(" AND fingerprint LIKE 'recover.restart:%'");
            let mut boots = HashSet::new();
            for row in &exec.fetch_all(q).await? {
                let fingerprint = row.get_str("fingerprint")?;
                if let Some(boot) = fingerprint
                    .strip_prefix("recover.restart:")
                    .and_then(|rest| rest.split(':').next())
                    .filter(|boot| !boot.is_empty())
                {
                    boots.insert(boot.to_owned());
                }
            }
            Ok(ReadResponse::RestartRecoveryBootCount(
                u64::try_from(boots.len()).unwrap_or(u64::MAX),
            ))
        }
        ReadRequest::Runs(request) => Ok(ReadResponse::Runs(read_runs(exec, request).await?)),
        ReadRequest::RunInputMessages {
            runs,
            min_seq,
            max_seq,
        } => Ok(ReadResponse::RunInputMessages(
            read_run_input_messages(exec, runs, min_seq, max_seq).await?,
        )),
        ReadRequest::Subagents(query) => {
            Ok(ReadResponse::Subagents(read_subagents(exec, query).await?))
        }
        ReadRequest::BotUsages { bot, now } => Ok(ReadResponse::BotUsages(
            read_bot_usages(exec, bot, now).await?,
        )),
        ReadRequest::BotWorkspaceDirReservations { computer, folders } => {
            let reservations =
                super::cold::read_bot_workspace_dir_reservations(exec, computer, &folders).await?;
            Ok(ReadResponse::BotWorkspaceDirReservations(reservations))
        }
        ReadRequest::File { file } => {
            let mut q = exec.sql();
            q.push("SELECT ")
                .push(FILE_COLUMNS)
                .push(" FROM files WHERE ")
                .where_space()
                .push("file_id = ")
                .bind(file);
            let row = exec.fetch_optional(q).await?;
            let view = row
                .as_ref()
                .map(|row| FileRow::from_db_row(row)?.into_view())
                .transpose()?;
            Ok(ReadResponse::File(view))
        }
        ReadRequest::ActionImage { run, action } => {
            let mut q = exec.sql();
            q.push(
                "SELECT r.run_id, r.chat_id, r.acting_id, r.status, r.seq, a.image_sha256 \
                 FROM run_actions a JOIN runs r ON ",
            )
            .join_space("r", "a")
            .push("r.run_id = a.run_id WHERE ")
            .where_space_of("a")
            .push("a.run_id = ")
            .bind(run)
            .push(" AND a.action_id = ")
            .bind(action);
            let row = exec.fetch_optional(q).await?;
            let image = row
                .as_ref()
                .map(|row| ActionImageRow::from_db_row(row)?.into_snapshot())
                .transpose()?;
            Ok(ReadResponse::ActionImage(image))
        }
        ReadRequest::Page { page } => {
            let mut q = exec.sql();
            q.push("SELECT ")
                .push(PAGE_COLUMNS)
                .push(" FROM pages WHERE ")
                .where_space()
                .push("page_id = ")
                .bind(page);
            let row = exec.fetch_optional(q).await?;
            let view = row
                .as_ref()
                .map(|row| PageRow::from_db_row(row)?.into_view())
                .transpose()?;
            Ok(ReadResponse::Page(view))
        }
        ReadRequest::PagesByIds { ids, limit } => {
            let ids = sorted_unique_ids(ids);
            let sql_limit = read_limit(limit)?;
            let chunks: Vec<_> = batch_chunks(exec.dialect(), &ids).collect();
            let single_chunk = chunks.len() <= 1;
            let mut pages = Vec::new();
            for chunk in chunks {
                let page_ids = id_strings(chunk);
                let mut q = exec.sql();
                q.push("SELECT ")
                    .push(PAGE_COLUMNS)
                    .push(" FROM pages WHERE ")
                    .where_space()
                    .push("page_id ")
                    .in_strings(&page_ids)
                    .push(" ORDER BY updated DESC, page_id DESC");
                if let Some(sql_limit) = sql_limit {
                    q.push(" LIMIT ").bind(sql_limit);
                }
                for row in exec.fetch_all(q).await? {
                    pages.push(PageRow::from_db_row(&row)?.into_view()?);
                }
            }
            if !single_chunk {
                pages.sort_by_key(|page| std::cmp::Reverse((page.updated, page.id)));
                if let Some(limit) = limit {
                    pages.truncate(limit);
                }
            }
            Ok(ReadResponse::Pages(pages))
        }
        ReadRequest::PagePublicLink { page } => {
            let mut q = exec.sql();
            q.push("SELECT ")
                .push(PAGE_PUBLIC_LINK_COLUMNS)
                .push(" FROM page_public_links WHERE ")
                .where_space()
                .push("page_id = ")
                .bind(page);
            let link = exec
                .fetch_optional(q)
                .await?
                .as_ref()
                .map(public_link_row)
                .transpose()?;
            Ok(ReadResponse::PagePublicLink(link))
        }
        ReadRequest::PagePublicLinks => {
            let mut q = exec.sql();
            q.push("SELECT ")
                .push(PAGE_PUBLIC_LINK_COLUMNS)
                .push(" FROM page_public_links")
                .where_space_only()
                .push(" ORDER BY page_id");
            let links = exec
                .fetch_all(q)
                .await?
                .iter()
                .map(public_link_row)
                .collect::<Result<Vec<_>, _>>()?;
            Ok(ReadResponse::PagePublicLinks(links))
        }
        ReadRequest::BotTemplateLink { bot } => {
            let mut q = exec.sql();
            q.push("SELECT ")
                .push(BOT_TEMPLATE_LINK_COLUMNS)
                .push(" FROM bot_template_links WHERE ")
                .where_space()
                .push("bot_id = ")
                .bind(bot);
            let link = exec
                .fetch_optional(q)
                .await?
                .as_ref()
                .map(bot_template_link_row)
                .transpose()?;
            Ok(ReadResponse::BotTemplateLink(link))
        }
        ReadRequest::DigestWatermark { user } => {
            let watermark = crate::store::auxiliary::digest_watermark(exec, user).await?;
            Ok(ReadResponse::DigestWatermark(watermark))
        }
        ReadRequest::ReadWatermarks { user, conversation } => {
            let (batch_rows, batch) = read_batch_rows(batch_rows)?;
            let mut watermarks = Vec::new();
            let mut after: Option<(String, String)> = None;
            if let Some(conversation) = conversation {
                // Single-Conversation reads (used by `read_mark_all_threads`)
                // return the baseline plus every mark in that Conversation
                // without applying the Space-wide ordinary thread cap.
                loop {
                    let mut q = exec.sql();
                    q.push(
                        "SELECT conversation_id, thread_id, read_seq, manual_unread, updated_at \
                            FROM read_watermarks WHERE ",
                    )
                    .where_space()
                    .push("user_id = ")
                    .bind(user)
                    .push(" AND conversation_id IN ('', ")
                    .bind(conversation)
                    .push(")");
                    if let Some((conv, thread)) = after {
                        q.push(" AND (conversation_id, thread_id) > (")
                            .bind(conv)
                            .push(", ")
                            .bind(thread)
                            .push(")");
                    }
                    q.push(" ORDER BY conversation_id, thread_id LIMIT ")
                        .bind(batch);
                    let rows = exec.fetch_all(q).await?;
                    for row in &rows {
                        watermarks.push(crate::store::auxiliary::read_watermark_from_row(row)?);
                    }
                    if rows.len() < batch_rows {
                        break;
                    }
                    let last = rows.last().expect("a full watermark page");
                    after = Some((last.get_str("conversation_id")?, last.get_str("thread_id")?));
                }
            } else {
                // Space-wide reads always return the ('', '') baseline, all
                // conversation-level rows (`thread_id = ''`), and all
                // manually-unread thread marks (`manual_unread != 0`), and cap
                // ordinary thread watermarks to the most recent
                // `ORDINARY_THREAD_WATERMARK_LIMIT` so connect snapshots stay
                // bounded over time.
                let ordinary_limit =
                    i64::try_from(neha_record::store::read::ORDINARY_THREAD_WATERMARK_LIMIT)
                        .expect("ordinary thread watermark limit fits i64");
                loop {
                    let mut q = exec.sql();
                    q.push(
                        "SELECT conversation_id, thread_id, read_seq, manual_unread, updated_at \
                            FROM read_watermarks WHERE ",
                    )
                    .where_space()
                    .push("user_id = ")
                    .bind(user)
                    .push(" AND (thread_id = '' OR manual_unread != 0)");
                    if let Some((conv, thread)) = after {
                        q.push(" AND (conversation_id, thread_id) > (")
                            .bind(conv)
                            .push(", ")
                            .bind(thread)
                            .push(")");
                    }
                    q.push(" ORDER BY conversation_id, thread_id LIMIT ")
                        .bind(batch);
                    let rows = exec.fetch_all(q).await?;
                    for row in &rows {
                        watermarks.push(crate::store::auxiliary::read_watermark_from_row(row)?);
                    }
                    if rows.len() < batch_rows {
                        break;
                    }
                    let last = rows.last().expect("a full watermark page");
                    after = Some((last.get_str("conversation_id")?, last.get_str("thread_id")?));
                }
                let mut threads = exec.sql();
                threads
                    .push(
                        "SELECT conversation_id, thread_id, read_seq, manual_unread, updated_at \
                            FROM read_watermarks WHERE ",
                    )
                    .where_space()
                    .push("user_id = ")
                    .bind(user)
                    .push(" AND thread_id != '' AND manual_unread = 0")
                    .push(
                        " ORDER BY read_seq DESC, updated_at DESC, conversation_id ASC, thread_id ASC LIMIT ",
                    )
                    .bind(ordinary_limit);
                for row in &exec.fetch_all(threads).await? {
                    watermarks.push(crate::store::auxiliary::read_watermark_from_row(row)?);
                }
            }
            watermarks.sort_by_key(|row| (row.conversation, row.thread));
            Ok(ReadResponse::ReadWatermarks(watermarks))
        }
        ReadRequest::ReadWatermarksForThreads { user, targets } => {
            if targets.is_empty() {
                return Ok(ReadResponse::ReadWatermarks(Vec::new()));
            }
            let mut by_conv: BTreeMap<Id, Vec<Id>> = BTreeMap::new();
            for (conv, tid) in targets {
                by_conv.entry(conv).or_default().push(tid);
            }
            let mut watermarks = Vec::new();
            for (conv, mut tids) in by_conv {
                tids.sort();
                tids.dedup();
                for chunk in batch_chunks(exec.dialect(), &tids) {
                    let thread_ids = id_strings(chunk);
                    let mut q = exec.sql();
                    q.push(
                        "SELECT conversation_id, thread_id, read_seq, manual_unread, updated_at \
                            FROM read_watermarks WHERE ",
                    )
                    .where_space()
                    .push("user_id = ")
                    .bind(user)
                    .push(" AND conversation_id = ")
                    .bind(conv)
                    .push(" AND thread_id ")
                    .in_strings(&thread_ids);
                    for row in &exec.fetch_all(q).await? {
                        watermarks.push(crate::store::auxiliary::read_watermark_from_row(row)?);
                    }
                }
            }
            watermarks.sort_by_key(|row| (row.conversation, row.thread));
            Ok(ReadResponse::ReadWatermarks(watermarks))
        }
        ReadRequest::LatestNonSelfMessages {
            user,
            chats,
            roots_only,
        } => {
            let self_author = serde_json::to_string(&neha::record::Author::User(user))
                .map_err(|_| corrupt("self author JSON could not be encoded"))?;
            let latest =
                read_latest_non_self_messages(exec, &self_author, chats, roots_only).await?;
            Ok(ReadResponse::LatestNonSelfMessages(latest))
        }
        ReadRequest::UnreadRootSignals { user, groups } => {
            let self_author = serde_json::to_string(&neha::record::Author::User(user))
                .map_err(|_| corrupt("self author JSON could not be encoded"))?;
            let signals = read_unread_root_signals(exec, user, &self_author, groups).await?;
            Ok(ReadResponse::UnreadRootSignals(signals))
        }
        ReadRequest::RecentActiveThreads {
            groups,
            after_seq,
            limit_per_group,
        } => {
            let by_group =
                read_recent_active_threads(exec, groups, after_seq, limit_per_group).await?;
            Ok(ReadResponse::RecentActiveThreads(by_group))
        }
        ReadRequest::UnreadThreadSignals { user, targets } => {
            let self_author = serde_json::to_string(&neha::record::Author::User(user))
                .map_err(|_| corrupt("self author JSON could not be encoded"))?;
            let signals = read_unread_thread_signals(exec, user, &self_author, targets).await?;
            Ok(ReadResponse::UnreadThreadSignals(signals))
        }
        ReadRequest::ParticipatedThreads {
            user,
            groups,
            limit,
        } => {
            let self_author = serde_json::to_string(&neha::record::Author::User(user))
                .map_err(|_| corrupt("self author JSON could not be encoded"))?;
            let result = read_participated_threads(exec, user, &self_author, groups, limit).await?;
            Ok(ReadResponse::ParticipatedThreads(result))
        }
        ReadRequest::LibraryPins { user, scope } => {
            let mut q = exec.sql();
            q.push("SELECT item_kind, item_id FROM library_pins WHERE ")
                .where_space()
                .push("user_id = ")
                .bind(user)
                .push(" AND scope_id = ")
                .bind(scope)
                .push(" ORDER BY pinned_at DESC, item_kind, item_id");
            let pins = exec
                .fetch_all(q)
                .await?
                .iter()
                .map(|row| {
                    Ok(neha::surface::LibraryPinKey {
                        item_kind: scalar(row.get_str("item_kind")?)?,
                        item_id: required_id(row.get_str("item_id")?)?,
                    })
                })
                .collect::<Result<Vec<_>, StoreError>>()?;
            Ok(ReadResponse::LibraryPins(pins))
        }
        ReadRequest::SearchPages {
            needle_folded,
            chat,
            bot,
            since,
            until,
            after,
            limit,
        } => {
            if limit == 0 {
                return Ok(ReadResponse::Pages(Vec::new()));
            }
            let sql_limit = read_limit(Some(limit))?.ok_or_else(|| corrupt("page search limit"))?;
            let pattern = search_like_pattern(&needle_folded);
            let mut q = exec.sql();
            q.push("SELECT ")
                .push(PAGE_COLUMNS)
                .push(" FROM pages WHERE ")
                .where_space();
            // SQLite's lower() and PG's ILIKE do not both guarantee the
            // shared Unicode fold on every store. ASCII and uncased (CJK)
            // needles use the SQL prefilter; only a cased non-ASCII needle
            // falls back to the caller's fold check over the chat/bot/time
            // window.
            let sql_fold = needle_folded
                .chars()
                .all(|c| c.is_ascii() || c.to_lowercase().eq(c.to_uppercase()));
            if sql_fold {
                match exec.dialect() {
                    Dialect::Sqlite => {
                        q.push("lower(title) LIKE ")
                            .bind(pattern.as_str())
                            .push(" ESCAPE '\\'");
                    }
                    Dialect::Postgres => {
                        q.push("title ILIKE ")
                            .bind(pattern.as_str())
                            .push(" ESCAPE '\\'");
                    }
                }
            } else {
                q.push("1 = 1");
            }
            if let Some(chat) = chat {
                q.push(" AND chat_id = ").bind(chat);
            }
            if let Some(bot) = bot {
                q.push(" AND bot_id = ").bind(bot);
            }
            if let Some(since) = since {
                q.push(" AND updated >= ").bind(since);
            }
            if let Some(until) = until {
                q.push(" AND updated <= ").bind(until);
            }
            if let Some((updated, page)) = after {
                q.push(" AND (updated < ")
                    .bind(updated)
                    .push(" OR (updated = ")
                    .bind(updated)
                    .push(" AND page_id > ")
                    .bind(page)
                    .push("))");
            }
            q.push(" ORDER BY updated DESC, page_id ASC LIMIT ")
                .bind(sql_limit);
            let pages = exec
                .fetch_all(q)
                .await?
                .iter()
                .map(|row| PageRow::from_db_row(row)?.into_view())
                .collect::<Result<Vec<_>, _>>()?;
            Ok(ReadResponse::Pages(pages))
        }
        ReadRequest::PageLibrary { bot } => {
            // One Library listing is bounded to its newest items on each side
            // so a Bot with a long history cannot make one read load every Page
            // and File it ever produced. The bound matches the Library
            // listing's public item cap.
            let item_limit = i64::try_from(neha::surface::MAX_LIBRARY_ITEMS)
                .map_err(|_| corrupt("library limit"))?;
            let mut pages_q = exec.sql();
            pages_q
                .push("SELECT ")
                .push(PAGE_COLUMNS)
                .push(" FROM pages WHERE ")
                .where_space()
                .push("bot_id = ")
                .bind(bot)
                .push(" ORDER BY updated DESC, page_id ASC LIMIT ")
                .bind(item_limit);
            let pages = exec
                .fetch_all(pages_q)
                .await?
                .iter()
                .map(|row| PageRow::from_db_row(row)?.into_view())
                .collect::<Result<Vec<_>, _>>()?;

            let author = serde_json::to_string(&Author::Bot(bot))
                .map_err(|_| corrupt("the Bot File author could not be encoded"))?;
            let mut files_q = exec.sql();
            files_q
                .push("SELECT ")
                .push(FILE_COLUMNS)
                .push(" FROM files WHERE ")
                .where_space()
                .push("author = ")
                .bind(author)
                .push(" AND media_type != ")
                .bind(neha::record::WIDGET_MIME_TYPE)
                .push(" ORDER BY seq DESC LIMIT ")
                .bind(item_limit);
            let mut files = exec
                .fetch_all(files_q)
                .await?
                .iter()
                .map(|row| FileRow::from_db_row(row)?.into_view())
                .collect::<Result<Vec<_>, _>>()?;
            // Keep the Library's established oldest-first File order while
            // selecting the newest bounded set.
            files.reverse();
            Ok(ReadResponse::PageLibrary(PageLibraryRows {
                bot,
                pages,
                files,
            }))
        }
        ReadRequest::SearchMessages(search) => Ok(ReadResponse::SearchMessages(
            search_messages(exec, search).await?,
        )),
        ReadRequest::SearchFiles(search) => {
            Ok(ReadResponse::SearchFiles(search_files(exec, search).await?))
        }
        ReadRequest::SearchConversationHistory(request) => Ok(ReadResponse::Messages(
            search_conversation_history(exec, request).await?,
        )),
        ReadRequest::ReadConversationWindow(request) => Ok(ReadResponse::Messages(
            read_conversation_window(exec, request).await?,
        )),
        ReadRequest::GroupThreadActivity(request) => Ok(ReadResponse::ThreadActivity(
            read_group_thread_activity(exec, request).await?,
        )),
        ReadRequest::HistorySnapshot(request) => Ok(ReadResponse::HistorySnapshot(
            read_history_snapshot(exec, request, &mut || Box::pin(async {})).await?,
        )),
        ReadRequest::BotReplied(query) => Ok(ReadResponse::BotReplied(
            read_bot_replied_since(exec, query).await?,
        )),
        ReadRequest::HandoffCount(request) => Ok(ReadResponse::HandoffCount(
            read_handoff_count(exec, request).await?,
        )),
        ReadRequest::AutomationHistory { work, limit } => Ok(ReadResponse::AutomationHistory(
            read_automation_history(exec, work, limit).await?,
        )),
        ReadRequest::AutomationBaseline(request) => Ok(ReadResponse::AutomationBaseline(
            read_automation_baseline(exec, request).await?,
        )),
        ReadRequest::PushNotifications(request) => Ok(ReadResponse::PushNotifications(
            read_push_notifications(exec, request).await?,
        )),
        ReadRequest::PendingDeliveries(deliveries) => Ok(ReadResponse::PendingDeliveries(
            read_pending_deliveries(exec, deliveries).await?,
        )),
        ReadRequest::LaneRuns(query) => {
            Ok(ReadResponse::LaneRuns(read_lane_runs(exec, query).await?))
        }
        ReadRequest::ActiveSubagentRuns { bot } => Ok(ReadResponse::ActiveSubagentRuns(
            read_active_subagent_runs(exec, bot).await?,
        )),
        ReadRequest::ActiveMainRuns { bot } => Ok(ReadResponse::ActiveMainRuns(
            read_active_main_runs(exec, bot).await?,
        )),
        ReadRequest::ActiveLaneRunCount { bot, chat, thread } => {
            let mut q = exec.sql();
            q.push("SELECT COUNT(*) FROM runs")
                .indexed_by("runs_active_bot_chat")
                .push(" WHERE ")
                .where_space()
                .push("bot_id = ")
                .bind(bot)
                .push(" AND chat_id = ")
                .bind(chat);
            match thread {
                Some(thread) => {
                    q.push(" AND thread_id = ").bind(thread);
                }
                None => {
                    q.push(" AND thread_id IS NULL");
                }
            }
            q.push(" AND subagent IS NULL AND status IN ('queued', 'running')");
            Ok(ReadResponse::ActiveRunCount(total(
                exec.fetch_i64(q).await?,
            )?))
        }
        ReadRequest::DeliveryContext(query) => Ok(ReadResponse::DeliveryContext(
            read_delivery_context(exec, query).await?,
        )),
        ReadRequest::QueuePlace(query) => Ok(ReadResponse::QueuePlace(
            read_queue_place(exec, query).await?,
        )),
        ReadRequest::ActiveTaskForRun { run } => Ok(ReadResponse::ActiveTaskForRun(
            read_active_task_for_run(exec, run).await?,
        )),
        ReadRequest::SteerMessages { chat, message_ids } => Ok(ReadResponse::SteerMessages(
            read_steer_messages(exec, chat, message_ids).await?,
        )),
        ReadRequest::AutomationActiveRuns { work } => Ok(ReadResponse::AutomationActiveRuns(
            read_automation_active_runs(exec, work).await?,
        )),
        ReadRequest::AutomationOccurrence { work, scheduled_at } => {
            Ok(ReadResponse::AutomationOccurrence(Box::new(
                read_automation_occurrence(exec, work, scheduled_at).await?,
            )))
        }
        ReadRequest::AutomationHandledOccurrences { work, from, until } => {
            Ok(ReadResponse::AutomationHandledOccurrences(
                read_automation_handled_occurrences(exec, work, from, until).await?,
            ))
        }
        ReadRequest::AutomationUnfiredChecks => Ok(ReadResponse::AutomationUnfiredChecks(
            read_automation_unfired_checks(exec).await?,
        )),
        ReadRequest::AutomationAdmissionsInWindow {
            since,
            until,
            excluded,
        } => Ok(ReadResponse::AutomationAdmissions(
            read_automation_admissions_in_window(exec, since, until, excluded).await?,
        )),
        ReadRequest::WakeupHydration(request) => Ok(ReadResponse::WakeupHydration(Box::new(
            read_wakeup_hydration(exec, request).await?,
        ))),
        ReadRequest::Thread { group, thread } => Ok(ReadResponse::Thread(Box::new(
            read_thread(exec, group, thread).await?,
        ))),
        ReadRequest::FilesInScope { chat, file_ids } => Ok(ReadResponse::FilesInScope(
            read_files_in_scope(exec, chat, file_ids).await?,
        )),
        ReadRequest::Compaction { chat, thread, bot } => Ok(ReadResponse::Compaction(Box::new(
            read_compaction(exec, chat, thread, bot).await?,
        ))),
        ReadRequest::Questions { chat, limit } => Ok(ReadResponse::Questions(
            read_questions_in(exec, chat, limit).await?,
        )),
        ReadRequest::QuestionsForRuns { runs } => {
            let runs = sorted_unique_ids(runs);
            let chunks: Vec<_> = batch_chunks(exec.dialect(), &runs).collect();
            let single_chunk = chunks.len() <= 1;
            let mut questions = Vec::new();
            for chunk in chunks {
                let run_ids = id_strings(chunk);
                let mut q = exec.sql();
                q.push("SELECT ")
                    .push(QUESTION_COLUMNS)
                    .push(" FROM questions WHERE ")
                    .where_space()
                    .push("run_id ")
                    .in_strings(&run_ids)
                    .push(" ORDER BY seq ASC");
                for row in exec.fetch_all(q).await? {
                    questions.push(QuestionReadRow::from_db_row(&row)?.into_view()?);
                }
            }
            if !single_chunk {
                questions.sort_by_key(|question| question.seq);
            }
            Ok(ReadResponse::Questions(questions))
        }
        ReadRequest::Question { question } => Ok(ReadResponse::Question(Box::new(
            read_question(exec, question).await?,
        ))),
        ReadRequest::Approval { approval } => Ok(ReadResponse::Approval(Box::new(
            read_approval(exec, approval).await?,
        ))),
        ReadRequest::BotAffectedGroups { bot } => Ok(ReadResponse::BotAffectedGroups(
            read_bot_affected_groups(exec, bot).await?,
        )),
        ReadRequest::PendingQuestionIds { chat } => {
            let mut q = exec.sql();
            q.push("SELECT question_id FROM questions")
                .indexed_by("questions_pending")
                .push(" WHERE ")
                .where_space()
                .push("chat_id = ")
                .bind(chat)
                .push(" AND decision_json IS NULL AND expired = 0 AND closed = 0");
            let rows = exec.fetch_all(q).await?;
            let ids = rows
                .into_iter()
                .map(|row| required_id(row.col_str(0)?))
                .collect::<Result<Vec<_>, _>>()?;
            Ok(ReadResponse::PendingQuestionIds(ids))
        }
        ReadRequest::ActiveRunCount { bot } => {
            let mut q = exec.sql();
            q.push("SELECT COUNT(*) FROM runs")
                .indexed_by("runs_active_bot")
                .push(" WHERE ")
                .where_space()
                .push("bot_id = ")
                .bind(bot)
                .push(" AND subagent IS NULL AND status IN ('queued', 'running')");
            Ok(ReadResponse::ActiveRunCount(total(
                exec.fetch_i64(q).await?,
            )?))
        }
        ReadRequest::TaskForThread { group, thread } => {
            let mut q = exec.sql();
            q.push("SELECT ")
                .push(TASK_COLUMNS)
                .push(" FROM tasks")
                .indexed_by("tasks_group_thread")
                .push(" WHERE ")
                .where_space()
                .push("group_id = ")
                .bind(group)
                .push(" AND thread_id = ")
                .bind(thread)
                .push(" LIMIT 1");
            let mut view = exec
                .fetch_optional(q)
                .await?
                .as_ref()
                .map(|row| TaskRow::from_db_row(row)?.into_view())
                .transpose()?;
            if let Some(view) = view.as_mut() {
                fill_task_work_plan_summaries(exec, std::slice::from_mut(view)).await?;
            }
            Ok(ReadResponse::Task(Box::new(view)))
        }
        ReadRequest::TaskForActiveRun { run } => {
            let mut q = exec.sql();
            q.push("SELECT ")
                .push(TASK_COLUMNS)
                .push(" FROM tasks")
                .indexed_by("tasks_active_run")
                .push(" WHERE ")
                .where_space()
                .push("active_run_id = ")
                .bind(run)
                .push(" LIMIT 1");
            let mut view = exec
                .fetch_optional(q)
                .await?
                .as_ref()
                .map(|row| TaskRow::from_db_row(row)?.into_view())
                .transpose()?;
            if let Some(view) = view.as_mut() {
                fill_task_work_plan_summaries(exec, std::slice::from_mut(view)).await?;
            }
            Ok(ReadResponse::Task(Box::new(view)))
        }
        ReadRequest::TasksByIds { ids } => {
            let ids = sorted_unique_ids(ids);
            let mut tasks = Vec::new();
            for chunk in batch_chunks(exec.dialect(), &ids) {
                let id_strs = id_strings(chunk);
                let mut q = exec.sql();
                q.push("SELECT ")
                    .push(TASK_COLUMNS)
                    .push(" FROM tasks WHERE ")
                    .where_space()
                    .push("task_id ")
                    .in_strings(&id_strs)
                    .push(" ORDER BY task_id ASC");
                for row in exec.fetch_all(q).await? {
                    tasks.push(TaskRow::from_db_row(&row)?.into_view()?);
                }
            }
            fill_task_work_plan_summaries(exec, &mut tasks).await?;
            Ok(ReadResponse::Tasks(tasks))
        }
        ReadRequest::TasksForActiveRuns { runs } => {
            let runs = sorted_unique_ids(runs);
            let mut tasks = Vec::new();
            for chunk in batch_chunks(exec.dialect(), &runs) {
                let run_ids = id_strings(chunk);
                let mut q = exec.sql();
                q.push("SELECT ")
                    .push(TASK_COLUMNS)
                    .push(" FROM tasks WHERE ")
                    .where_space()
                    .push("active_run_id ")
                    .in_strings(&run_ids);
                for row in exec.fetch_all(q).await? {
                    tasks.push(TaskRow::from_db_row(&row)?.into_view()?);
                }
            }
            fill_task_work_plan_summaries(exec, &mut tasks).await?;
            Ok(ReadResponse::Tasks(tasks))
        }
        ReadRequest::TasksForThreads { pairs } => {
            let mut unique = pairs;
            unique.sort_unstable();
            unique.dedup();
            let mut tasks = Vec::new();
            for chunk in unique.chunks(COLD_READ_PAIR_CHUNK) {
                let mut q = exec.sql();
                q.non_persistent()
                    .push("SELECT ")
                    .push(TASK_COLUMNS)
                    .push(" FROM tasks WHERE ")
                    .where_space()
                    .push("(group_id, thread_id) IN (");
                for (index, (group, thread)) in chunk.iter().enumerate() {
                    if index > 0 {
                        q.push(", ");
                    }
                    q.push("(").bind(*group).push(", ").bind(*thread).push(")");
                }
                q.push(")");
                for row in exec.fetch_all(q).await? {
                    tasks.push(TaskRow::from_db_row(&row)?.into_view()?);
                }
            }
            fill_task_work_plan_summaries(exec, &mut tasks).await?;
            Ok(ReadResponse::Tasks(tasks))
        }
        ReadRequest::BoundTasks { group, claimed_by } => {
            let mut q = exec.sql();
            q.push("SELECT ").push(TASK_COLUMNS).push(" FROM tasks");
            if claimed_by.is_some() || group.is_none() {
                q.indexed_by("tasks_bound");
            }
            q.push(" WHERE ")
                .where_space()
                .push("state IN ('claimed', 'blocked') AND active_run_id IS NOT NULL");
            if let Some(group) = group {
                q.push(" AND group_id = ").bind(group);
            }
            if let Some(claimed_by) = claimed_by {
                q.push(" AND claimed_by_id = ").bind(claimed_by);
            }
            q.push(" ORDER BY task_id ASC");
            let mut tasks = exec
                .fetch_all(q)
                .await?
                .iter()
                .map(|row| TaskRow::from_db_row(row)?.into_view())
                .collect::<Result<Vec<_>, _>>()?;
            fill_task_work_plan_summaries(exec, &mut tasks).await?;
            Ok(ReadResponse::Tasks(tasks))
        }
        ReadRequest::TasksByAssignee { bot } => {
            let (batch_rows, batch) = read_batch_rows(batch_rows)?;
            let mut after: Option<Id> = None;
            let mut assignments = Vec::new();
            loop {
                let mut q = exec.sql();
                q.push("SELECT task_id, group_id FROM tasks")
                    .indexed_by("tasks_assignee")
                    .push(" WHERE ")
                    .where_space()
                    .push("assignee_id = ")
                    .bind(bot);
                if let Some(after) = after {
                    q.push(" AND task_id > ").bind(after);
                }
                q.push(" ORDER BY task_id ASC LIMIT ").bind(batch);
                let rows = exec.fetch_all(q).await?;
                let count = rows.len();
                for row in &rows {
                    assignments.push(TaskAssignment {
                        task: required_id(row.col_str(0)?)?,
                        group: required_id(row.col_str(1)?)?,
                    });
                }
                if let Some(last) = rows.last() {
                    after = Some(required_id(last.col_str(0)?)?);
                }
                if count < batch_rows {
                    break;
                }
            }
            Ok(ReadResponse::TaskAssignments(assignments))
        }
        ReadRequest::TaskStateCounts { groups } => {
            let groups = sorted_unique_ids(groups);
            let mut counts: HashMap<Id, HashMap<TaskState, usize>> = HashMap::new();
            for chunk in batch_chunks(exec.dialect(), &groups) {
                let group_ids = id_strings(chunk);
                let mut q = exec.sql();
                q.push("SELECT group_id, state, COUNT(*) AS count FROM tasks WHERE ")
                    .where_space()
                    .push("group_id ")
                    .in_strings(&group_ids)
                    .push(" AND archived_at IS NULL GROUP BY group_id, state");
                for row in exec.fetch_all(q).await? {
                    let group = required_id(row.get_str("group_id")?)?;
                    let state: TaskState = scalar(row.get_str("state")?)?;
                    let count = usize::try_from(row.get_i64("count")?)
                        .map_err(|_| corrupt("projected Task count is negative"))?;
                    counts.entry(group).or_default().insert(state, count);
                }
            }
            Ok(ReadResponse::TaskStateCounts(counts))
        }
        ReadRequest::ArchivedTaskGroups { groups } => {
            let groups = sorted_unique_ids(groups);
            let mut found = BTreeSet::new();
            for chunk in batch_chunks(exec.dialect(), &groups) {
                let group_ids = id_strings(chunk);
                let mut q = exec.sql();
                q.push("SELECT DISTINCT group_id FROM tasks WHERE ")
                    .where_space()
                    .push("group_id ")
                    .in_strings(&group_ids)
                    .push(" AND archived_at IS NOT NULL");
                for row in exec.fetch_all(q).await? {
                    found.insert(required_id(row.get_str("group_id")?)?);
                }
            }
            Ok(ReadResponse::ArchivedTaskGroups(found))
        }
        ReadRequest::WaitingDependents {
            group,
            completed_task,
        } => Ok(ReadResponse::Tasks(
            read_waiting_dependents(exec, group, completed_task).await?,
        )),
        ReadRequest::PendingApprovals {
            chat,
            with_expiry_only,
        } => {
            let mut q = exec.sql();
            q.push("SELECT card_json FROM approvals")
                .indexed_by("approvals_pending")
                .push(" WHERE ")
                .where_space()
                .push("decided IS NULL AND expired = 0");
            if let Some(chat) = chat {
                q.push(" AND chat_id = ").bind(chat);
            }
            if with_expiry_only {
                q.push(" AND expires_at IS NOT NULL");
            }
            q.push(" ORDER BY seq ASC");
            let approvals = exec
                .fetch_all(q)
                .await?
                .into_iter()
                .map(|row| decode_approval_card(&row.col_str(0)?))
                .collect::<Result<Vec<_>, _>>()?;
            Ok(ReadResponse::Approvals(approvals))
        }
        ReadRequest::ApprovalsForRun { run } => {
            let mut q = exec.sql();
            q.push("SELECT card_json FROM approvals")
                .indexed_by("approvals_run")
                .push(" WHERE ")
                .where_space()
                .push("run_id = ")
                .bind(run)
                .push(" ORDER BY seq ASC");
            let approvals = exec
                .fetch_all(q)
                .await?
                .into_iter()
                .map(|row| decode_approval_card(&row.col_str(0)?))
                .collect::<Result<Vec<_>, _>>()?;
            Ok(ReadResponse::Approvals(approvals))
        }
        ReadRequest::ApprovalForAction { run, action } => {
            let mut q = exec.sql();
            q.push("SELECT card_json FROM approvals")
                .indexed_by("approvals_run")
                .push(" WHERE ")
                .where_space()
                .push("run_id = ")
                .bind(run)
                .push(" AND action_id = ")
                .bind(action)
                .push(" ORDER BY seq DESC LIMIT 1");
            let approval = exec
                .fetch_opt_str(q)
                .await?
                .map(|json| decode_approval_card(&json))
                .transpose()?;
            Ok(ReadResponse::Approval(Box::new(approval)))
        }
        ReadRequest::LatestApprovalsForRuns { runs } => {
            let runs = sorted_unique_ids(runs);
            let mut by_run = HashMap::new();
            for chunk in batch_chunks(exec.dialect(), &runs) {
                let run_ids = id_strings(chunk);
                let mut q = exec.sql();
                q.push("SELECT run_id, card_json FROM approvals WHERE ")
                    .where_space()
                    .push("run_id ")
                    .in_strings(&run_ids)
                    .push(" ORDER BY seq DESC");
                for row in exec.fetch_all(q).await? {
                    let run_id = required_id(row.col_str(0)?)?;
                    if let std::collections::hash_map::Entry::Vacant(entry) = by_run.entry(run_id) {
                        entry.insert(decode_approval_card(&row.col_str(1)?)?);
                    }
                }
            }
            Ok(ReadResponse::ApprovalsByRun(by_run))
        }
        ReadRequest::PagesByChat { chat, after, limit } => Ok(ReadResponse::PageWindow(
            read_page_window(exec, PageScope::Chat(chat), after, limit).await?,
        )),
        ReadRequest::PagesByOwner {
            owner,
            after,
            limit,
        } => Ok(ReadResponse::PageWindow(
            read_page_window(exec, PageScope::Owner(owner), after, limit).await?,
        )),
        ReadRequest::PagesByBot { bot, after, limit } => Ok(ReadResponse::PageWindow(
            read_page_window(exec, PageScope::Bot(bot), after, limit).await?,
        )),
        ReadRequest::BotMemories { bot, active_only } => {
            let (batch_rows, batch) = read_batch_rows(batch_rows)?;
            let mut memories = Vec::new();
            let mut after: Option<i64> = None;
            loop {
                let mut q = exec.sql();
                q.push("SELECT ")
                    .push(MEMORY_COLUMNS)
                    .push(" FROM memories")
                    .indexed_by(if active_only {
                        "memories_bot_active_seq"
                    } else {
                        "memories_bot_seq"
                    })
                    .push(" WHERE ")
                    .where_space()
                    .push("bot_id = ")
                    .bind(bot);
                if active_only {
                    q.push(" AND superseded = 0");
                }
                if let Some(after) = after {
                    q.push(" AND seq > ").bind(after);
                }
                q.push(" ORDER BY seq ASC LIMIT ").bind(batch);
                let rows = exec.fetch_all(q).await?;
                let count = rows.len();
                for row in &rows {
                    memories.push(MemoryRow::from_db_row(row)?.into_view()?);
                }
                if let Some(last) = rows.last() {
                    after = Some(last.get_i64("seq")?);
                }
                if count < batch_rows {
                    break;
                }
            }
            Ok(ReadResponse::Memories(memories))
        }
        ReadRequest::BotMemoriesWhere {
            bot,
            active_only,
            kind,
            scope,
        } => {
            let (batch_rows, batch) = read_batch_rows(batch_rows)?;
            let mut memories = Vec::new();
            let mut after: Option<i64> = None;
            loop {
                let mut q = exec.sql();
                q.push("SELECT ")
                    .push(MEMORY_COLUMNS)
                    .push(" FROM memories")
                    .indexed_by(if active_only {
                        "memories_bot_active_seq"
                    } else {
                        "memories_bot_seq"
                    })
                    .push(" WHERE ")
                    .where_space()
                    .push("bot_id = ")
                    .bind(bot);
                if active_only {
                    q.push(" AND superseded = 0");
                }
                if let Some(kind) = kind {
                    q.push(" AND kind = ").bind(kind.as_str());
                }
                if let Some(scope) = scope {
                    q.push(" AND scope = ").bind(scope.as_str());
                }
                if let Some(after) = after {
                    q.push(" AND seq > ").bind(after);
                }
                q.push(" ORDER BY seq ASC LIMIT ").bind(batch);
                let rows = exec.fetch_all(q).await?;
                let count = rows.len();
                for row in &rows {
                    memories.push(MemoryRow::from_db_row(row)?.into_view()?);
                }
                if let Some(last) = rows.last() {
                    after = Some(last.get_i64("seq")?);
                }
                if count < batch_rows {
                    break;
                }
            }
            Ok(ReadResponse::Memories(memories))
        }
        ReadRequest::BotMemoryCount {
            bot,
            active_only,
            kind,
        } => {
            let mut q = exec.sql();
            q.push("SELECT COUNT(*) FROM memories WHERE ")
                .where_space()
                .push("bot_id = ")
                .bind(bot)
                .push(" AND kind = ")
                .bind(kind.as_str());
            if active_only {
                q.push(" AND superseded = 0");
            }
            Ok(ReadResponse::MemoryCount(total(exec.fetch_i64(q).await?)?))
        }
        ReadRequest::Memory { memory } => {
            let mut q = exec.sql();
            q.push("SELECT ")
                .push(MEMORY_COLUMNS)
                .push(" FROM memories WHERE ")
                .where_space()
                .push("memory_id = ")
                .bind(memory)
                .push(" LIMIT 1");
            let view = exec
                .fetch_optional(q)
                .await?
                .as_ref()
                .map(|row| MemoryRow::from_db_row(row)?.into_view())
                .transpose()?;
            Ok(ReadResponse::Memory(Box::new(view)))
        }
        ReadRequest::UserRemovedMemories {
            bot,
            scope,
            scope_id,
            acting,
            limit,
        } => {
            let texts =
                read_user_removed_memories(exec, bot, scope, scope_id, acting, limit).await?;
            Ok(ReadResponse::RemovedMemoryTexts(texts))
        }
        ReadRequest::OwnerMemoryCounts { owner } => {
            let mut q = exec.sql();
            q.push("SELECT m.bot_id, COUNT(*) AS count FROM memories m JOIN bots b ON ")
                .join_space("b", "m")
                .push("b.bot_id = m.bot_id WHERE ")
                .where_space_of("m")
                .push("b.owner_id = ")
                .bind(owner)
                .push(" AND m.superseded = 0 AND m.scope = 'owner' GROUP BY m.bot_id");
            let mut counts = HashMap::new();
            for row in exec.fetch_all(q).await? {
                let bot = required_id(row.get_str("bot_id")?)?;
                let count = u32::try_from(row.get_i64("count")?)
                    .map_err(|_| corrupt("Owner Memory count is out of range"))?;
                counts.insert(bot, count);
            }
            Ok(ReadResponse::OwnerMemoryCounts(counts))
        }
        ReadRequest::VaultRequest { request } => {
            let mut q = exec.sql();
            q.push("SELECT ")
                .push(VAULT_REQUEST_COLUMNS)
                .push(" FROM vault_requests WHERE ")
                .where_space()
                .push("request_id = ")
                .bind(request)
                .push(" LIMIT 1");
            let view = exec
                .fetch_optional(q)
                .await?
                .as_ref()
                .map(|row| VaultRequestRow::from_db_row(row)?.into_view())
                .transpose()?;
            Ok(ReadResponse::VaultRequest(Box::new(view)))
        }
        ReadRequest::VaultRequestsInChat {
            acting,
            chat,
            limit,
        } => {
            let limit = i64::try_from(history_list_limit(limit))
                .map_err(|_| corrupt("vault request list limit"))?;
            let mut latest_q = exec.sql();
            latest_q
                .push("SELECT ")
                .push(VAULT_REQUEST_COLUMNS)
                .push(" FROM vault_requests")
                .indexed_by("vault_requests_acting_chat_seq")
                .push(" WHERE ")
                .where_space()
                .push("acting_id = ")
                .bind(acting)
                .push(" AND chat_id = ")
                .bind(chat)
                .push(" ORDER BY seq DESC LIMIT ")
                .bind(limit);
            let mut latest = exec.fetch_all(latest_q).await?;
            latest.reverse();
            let mut pending_q = exec.sql();
            pending_q
                .push("SELECT ")
                .push(VAULT_REQUEST_COLUMNS)
                .push(" FROM vault_requests")
                .indexed_by("vault_requests_pending")
                .push(" WHERE ")
                .where_space()
                .push("acting_id = ")
                .bind(acting)
                .push(" AND chat_id = ")
                .bind(chat)
                .push(
                    " AND saved = 0 AND declined = 0 AND expired = 0 AND answered = 0 \
                     AND granted_entry_id IS NULL ORDER BY seq ASC",
                );
            let pending = exec.fetch_all(pending_q).await?;
            let mut seen = HashSet::new();
            let mut requests = Vec::with_capacity(latest.len() + pending.len());
            for row in latest.iter().chain(pending.iter()) {
                let view = VaultRequestRow::from_db_row(row)?.into_view()?;
                if seen.insert(view.request) {
                    requests.push(view);
                }
            }
            requests.sort_by_key(|view| view.seq.as_i64());
            Ok(ReadResponse::VaultRequests(requests))
        }
        ReadRequest::PendingVaultRequests {
            acting,
            chat,
            with_expiry_only,
        } => {
            let mut q = exec.sql();
            q.push("SELECT ")
                .push(VAULT_REQUEST_COLUMNS)
                .push(" FROM vault_requests")
                .indexed_by("vault_requests_pending")
                .push(" WHERE ")
                .where_space()
                .push(
                    "saved = 0 AND declined = 0 AND expired = 0 AND answered = 0 \
                     AND granted_entry_id IS NULL",
                );
            if let Some(acting) = acting {
                q.push(" AND acting_id = ").bind(acting);
            }
            if let Some(chat) = chat {
                q.push(" AND chat_id = ").bind(chat);
            }
            if with_expiry_only {
                q.push(" AND expires_at IS NOT NULL");
            }
            q.push(" ORDER BY seq ASC");
            let requests = exec
                .fetch_all(q)
                .await?
                .iter()
                .map(|row| VaultRequestRow::from_db_row(row)?.into_view())
                .collect::<Result<Vec<_>, _>>()?;
            Ok(ReadResponse::VaultRequests(requests))
        }
        ReadRequest::VaultRequestsForRuns { runs } => {
            let runs = sorted_unique_ids(runs);
            let chunks: Vec<_> = batch_chunks(exec.dialect(), &runs).collect();
            let single_chunk = chunks.len() <= 1;
            let mut requests = Vec::new();
            for chunk in chunks {
                let run_ids = id_strings(chunk);
                let mut q = exec.sql();
                q.push("SELECT ")
                    .push(VAULT_REQUEST_COLUMNS)
                    .push(" FROM vault_requests WHERE ")
                    .where_space()
                    .push("run_id ")
                    .in_strings(&run_ids)
                    .push(" ORDER BY seq ASC");
                for row in exec.fetch_all(q).await? {
                    requests.push(VaultRequestRow::from_db_row(&row)?.into_view()?);
                }
            }
            if !single_chunk {
                requests.sort_by_key(|req| req.seq);
            }
            Ok(ReadResponse::VaultRequests(requests))
        }
        ReadRequest::VaultUsesOnComputer { computer } => {
            let (batch_rows, batch) = read_batch_rows(batch_rows)?;
            let mut entries = Vec::new();
            let mut after: Option<String> = None;
            loop {
                let mut q = exec.sql();
                q.push("SELECT entry_id FROM vault_uses")
                    .indexed_by("vault_uses_computer")
                    .push(" WHERE ")
                    .where_space()
                    .push("computer_id = ")
                    .bind(computer);
                if let Some(after) = &after {
                    q.push(" AND entry_id > ").bind(after.clone());
                }
                q.push(" ORDER BY entry_id ASC LIMIT ").bind(batch);
                let rows = exec.fetch_all(q).await?;
                let count = rows.len();
                for row in &rows {
                    entries.push(required_id(row.col_str(0)?)?);
                }
                if let Some(last) = rows.last() {
                    after = Some(last.col_str(0)?);
                }
                if count < batch_rows {
                    break;
                }
            }
            Ok(ReadResponse::VaultUses(entries))
        }
        ReadRequest::RunStatusCounts => Ok(ReadResponse::RunStatusCounts(
            read_run_status_counts(exec).await?,
        )),
        ReadRequest::Metrics => Ok(ReadResponse::Metrics(read_metrics(exec).await?)),
    }
}

/// Rows per backward page while a last-Message preview skips `skill_save` Cards.
const PREVIEW_SKIP_SCAN_ROWS: usize = 32;

/// Returns whether one selected Message row carries a `skill_save` Card of any state.
///
/// The Card JSON is parsed in Rust rather than matched with a dialect-specific
/// SQL JSON function, so SQLite and PostgreSQL read the same `kind` and a
/// malformed Card never looks like a `skill_save` Card.
fn is_skill_save_card(row: &DbRow) -> Result<bool, StoreError> {
    let Some(raw_card) = row.get_opt_str("card_json")? else {
        return Ok(false);
    };
    Ok(serde_json::from_str::<neha::record::CardData>(&raw_card)
        .is_ok_and(|card| card.kind == neha::record::SKILL_SAVE_CARD_KIND))
}

/// Finds the latest Message in `chat` older than `before_seq` that is not a
/// `skill_save` Card, for the Chat's last-Message preview.
///
/// Pages backward so a Chat whose tail is a run of `skill_save` Cards still
/// reaches its latest real Message. Returns `None` when no older Message
/// qualifies, which leaves the Chat without a preview instead of surfacing a
/// `skill_save` Card as an app.
async fn preview_before_skill_save(
    exec: &mut DbExec<'_>,
    chat: Id,
    before_seq: i64,
) -> Result<Option<DbRow>, StoreError> {
    let limit = read_limit(Some(PREVIEW_SKIP_SCAN_ROWS))?
        .ok_or_else(|| corrupt("preview scan limit missing"))?;
    let mut before = before_seq;
    loop {
        let mut q = exec.sql();
        q.push("SELECT seq, text, file_id, card_json, at FROM messages WHERE ")
            .where_space()
            .push("chat_id = ")
            .bind(chat)
            .push(" AND seq < ")
            .bind(before)
            .push(" ORDER BY seq DESC LIMIT ")
            .bind(limit);
        let rows = exec.fetch_all(q).await?;
        let count = rows.len();
        for row in rows {
            if !is_skill_save_card(&row)? {
                return Ok(Some(row));
            }
            before = row.get_i64("seq")?;
        }
        if count < PREVIEW_SKIP_SCAN_ROWS {
            return Ok(None);
        }
    }
}

/// Builds the last-Message preview one selected Message row contributes.
fn preview_from_row(row: &DbRow) -> Result<LastMessagePreview, StoreError> {
    let raw_text = row.get_str("text")?;
    let card_json = row.get_opt_str("card_json")?;
    let mut text = truncate_preview_text(&raw_text);
    if text.trim().is_empty()
        && let Some(raw_card) = card_json.as_deref()
        && let Ok(parsed_card) = serde_json::from_str::<neha::record::CardData>(raw_card)
        && let Some(summary) = neha_record::state::chats::card_summary(Some(&parsed_card))
    {
        text = truncate_preview_text(&summary);
    }
    let file = row.get_opt_str("file_id")?.is_some();
    let card = card_json.is_some();
    let at = Timestamp::from_microseconds(row.get_i64("at")?)
        .ok_or_else(|| corrupt("invalid timestamp in last_message_previews"))?;
    Ok(LastMessagePreview {
        text,
        file,
        card,
        at,
    })
}

fn has_files_json(row: &DbRow) -> Result<bool, StoreError> {
    let Some(raw) = row.get_opt_str("files_json")? else {
        return Ok(false);
    };
    Ok(serde_json::from_str::<Vec<Id>>(&raw).is_ok_and(|files| !files.is_empty()))
}

fn non_self_message_from_row(
    row: &DbRow,
) -> Result<Option<neha_record::store::LatestNonSelfMessage>, StoreError> {
    if is_skill_save_card(row)? {
        return Ok(None);
    }
    let raw_text = row.get_str("text")?;
    let file = row.get_opt_str("file_id")?.is_some() || has_files_json(row)?;
    let card_json = row.get_opt_str("card_json")?;
    let card = card_json.is_some();
    if raw_text.trim().is_empty() && !file && !card {
        return Ok(None);
    }
    let mut text = truncate_preview_text(&raw_text);
    if text.trim().is_empty()
        && let Some(raw_card) = card_json.as_deref()
        && let Ok(parsed_card) = serde_json::from_str::<neha::record::CardData>(raw_card)
        && let Some(summary) = neha_record::state::chats::card_summary(Some(&parsed_card))
    {
        text = truncate_preview_text(&summary);
    }
    let seq = Seq::from_i64(row.get_i64("seq")?)
        .ok_or_else(|| corrupt("invalid seq in unread message scan"))?;
    let at = Timestamp::from_microseconds(row.get_i64("at")?)
        .ok_or_else(|| corrupt("invalid timestamp in unread message scan"))?;
    let author: neha::record::Author = serde_json::from_str(&row.get_str("author")?)
        .map_err(|_| corrupt("invalid author JSON in unread message scan"))?;
    Ok(Some(neha_record::store::LatestNonSelfMessage {
        seq,
        author,
        at,
        text,
        file,
        card,
    }))
}

fn row_mentions_user(row: &DbRow, user: Id) -> Result<bool, StoreError> {
    let raw = row.get_str("mentions_json")?;
    if raw == "[]" || raw.is_empty() {
        return Ok(false);
    }
    Ok(serde_json::from_str::<Vec<Id>>(&raw).is_ok_and(|ids| ids.contains(&user)))
}

fn row_participants_contains_user(row: &DbRow, user: Id) -> Result<bool, StoreError> {
    let raw = row.get_str("participants_json")?;
    if raw == "[]" || raw.is_empty() {
        return Ok(false);
    }
    Ok(serde_json::from_str::<Vec<neha::record::Author>>(&raw)
        .is_ok_and(|authors| authors.contains(&neha::record::Author::User(user))))
}

async fn read_latest_non_self_messages(
    exec: &mut DbExec<'_>,
    self_author: &str,
    chats: Vec<Id>,
    roots_only: bool,
) -> Result<BTreeMap<Id, neha_record::store::LatestNonSelfMessage>, StoreError> {
    let chats = sorted_unique_ids(chats);
    let mut latest = BTreeMap::new();
    for chunk in batch_chunks(exec.dialect(), &chats) {
        let chat_ids = id_strings(chunk);
        let mut q = exec.sql();
        match exec.dialect() {
            Dialect::Sqlite => {
                let json = serde_json::to_string(&chat_ids)
                    .map_err(|_| corrupt("latest non-self chat list JSON could not be encoded"))?;
                q.push(
                    "SELECT m.chat_id, m.seq, m.author, m.text, m.file_id, m.files_json, \
                     m.card_json, m.at \
                     FROM json_each(",
                )
                .bind(json)
                .push(
                    ") AS c \
                     JOIN messages AS m ON m.rowid = (\
                       SELECT rowid FROM messages \
                       WHERE chat_id = c.value AND author != ",
                )
                .bind(self_author);
                if roots_only {
                    match exec.dialect() {
                        Dialect::Sqlite => {
                            q.push(" AND (thread_id IS NULL OR (thread_id = message_id AND NOT EXISTS (SELECT 1 FROM threads t WHERE t.group_id = messages.chat_id AND t.thread_id = messages.message_id AND t.archived_at IS NOT NULL)))");
                        }
                        Dialect::Postgres => {
                            q.push(" AND (thread_id IS NULL OR (thread_id = message_id AND NOT EXISTS (SELECT 1 FROM threads t WHERE t.space_id = messages.space_id AND t.group_id = messages.chat_id AND t.thread_id = messages.message_id AND t.archived_at IS NOT NULL)))");
                        }
                    }
                }
                q.push(" ORDER BY seq DESC LIMIT 1)");
            }
            Dialect::Postgres => {
                q.push(
                    "SELECT c.chat_id, m.seq, m.author, m.text, m.file_id, m.files_json, \
                     m.card_json, m.at \
                     FROM unnest(",
                )
                .bind(DbVal::TextArray(chat_ids))
                .push(
                    "::text[]) AS c(chat_id) \
                     CROSS JOIN LATERAL (\
                       SELECT seq, author, text, file_id, files_json, card_json, at \
                       FROM messages WHERE ",
                )
                .where_space()
                .push("chat_id = c.chat_id AND author != ")
                .bind(self_author);
                if roots_only {
                    q.push(" AND (thread_id IS NULL OR (thread_id = message_id AND NOT EXISTS (SELECT 1 FROM threads t WHERE t.space_id = messages.space_id AND t.group_id = messages.chat_id AND t.thread_id = messages.message_id AND t.archived_at IS NOT NULL)))");
                }
                q.push(" ORDER BY seq DESC LIMIT 1) m");
            }
        }
        for row in exec.fetch_all(q).await? {
            let chat_id = required_id(row.get_str("chat_id")?)?;
            if let Some(msg) = non_self_message_from_row(&row)? {
                latest.insert(chat_id, msg);
            } else {
                let before = row.get_i64("seq")?;
                if let Some(earlier) = latest_visible_non_self_message_before(
                    exec,
                    chat_id,
                    self_author,
                    roots_only,
                    before,
                )
                .await?
                {
                    latest.insert(chat_id, earlier);
                }
            }
        }
    }
    Ok(latest)
}

async fn latest_visible_non_self_message_before(
    exec: &mut DbExec<'_>,
    chat: Id,
    self_author: &str,
    roots_only: bool,
    before_seq: i64,
) -> Result<Option<neha_record::store::LatestNonSelfMessage>, StoreError> {
    let limit = read_limit(Some(PREVIEW_SKIP_SCAN_ROWS))?
        .ok_or_else(|| corrupt("unread preview scan limit missing"))?;
    let mut before = before_seq;
    loop {
        let mut q = exec.sql();
        q.push("SELECT seq, author, text, file_id, files_json, card_json, at FROM messages WHERE ")
            .where_space()
            .push("chat_id = ")
            .bind(chat)
            .push(" AND author != ")
            .bind(self_author);
        if roots_only {
            match exec.dialect() {
                Dialect::Sqlite => {
                    q.push(" AND (thread_id IS NULL OR (thread_id = message_id AND NOT EXISTS (SELECT 1 FROM threads t WHERE t.group_id = messages.chat_id AND t.thread_id = messages.message_id AND t.archived_at IS NOT NULL)))");
                }
                Dialect::Postgres => {
                    q.push(" AND (thread_id IS NULL OR (thread_id = message_id AND NOT EXISTS (SELECT 1 FROM threads t WHERE t.space_id = messages.space_id AND t.group_id = messages.chat_id AND t.thread_id = messages.message_id AND t.archived_at IS NOT NULL)))");
                }
            }
        }
        q.push(" AND seq < ")
            .bind(before)
            .push(" ORDER BY seq DESC LIMIT ")
            .bind(limit);
        let rows = exec.fetch_all(q).await?;
        let count = rows.len();
        for row in &rows {
            if let Some(message) = non_self_message_from_row(row)? {
                return Ok(Some(message));
            }
        }
        if count < PREVIEW_SKIP_SCAN_ROWS {
            return Ok(None);
        }
        before = rows
            .last()
            .map(|row| row.get_i64("seq"))
            .transpose()?
            .ok_or_else(|| corrupt("missing seq in non-self message fallback"))?;
    }
}

async fn read_recent_active_threads(
    exec: &mut DbExec<'_>,
    groups: Vec<Id>,
    after_seq: Seq,
    limit_per_group: usize,
) -> Result<BTreeMap<Id, Vec<neha_record::store::ThreadSnapshot>>, StoreError> {
    let limit = read_limit(Some(limit_per_group))?
        .ok_or_else(|| corrupt("recent active threads limit missing"))?;
    let groups = sorted_unique_ids(groups);
    let mut by_group: BTreeMap<Id, Vec<neha_record::store::ThreadSnapshot>> = BTreeMap::new();
    for chunk in batch_chunks(exec.dialect(), &groups) {
        let group_ids = id_strings(chunk);
        let mut q = exec.sql();
        match exec.dialect() {
            Dialect::Sqlite => {
                let json = serde_json::to_string(&group_ids)
                    .map_err(|_| corrupt("recent active groups JSON could not be encoded"))?;
                q.push("SELECT ")
                    .push(THREAD_COLUMNS)
                    .push(" FROM (SELECT ")
                    .push(THREAD_COLUMNS)
                    .push(
                        ", ROW_NUMBER() OVER (\
                           PARTITION BY group_id \
                           ORDER BY last_activity_seq DESC, thread_id DESC\
                         ) AS rn \
                         FROM threads \
                         WHERE group_id IN (SELECT value FROM json_each(",
                    )
                    .bind(json)
                    .push(")) AND archived_at IS NULL AND last_activity_seq > ")
                    .bind(after_seq.as_i64())
                    .push(") WHERE rn <= ")
                    .bind(limit)
                    .push(" ORDER BY group_id ASC, last_activity_seq DESC, thread_id DESC");
            }
            Dialect::Postgres => {
                q.push("SELECT t.* FROM unnest(")
                    .bind(DbVal::TextArray(group_ids))
                    .push("::text[]) AS g(group_id) CROSS JOIN LATERAL (SELECT ")
                    .push(THREAD_COLUMNS)
                    .push(" FROM threads WHERE ")
                    .where_space()
                    .push("group_id = g.group_id AND archived_at IS NULL AND last_activity_seq > ")
                    .bind(after_seq.as_i64())
                    .push(" ORDER BY last_activity_seq DESC, thread_id DESC LIMIT ")
                    .bind(limit)
                    .push(
                        ") t ORDER BY t.group_id ASC, t.last_activity_seq DESC, t.thread_id DESC",
                    );
            }
        }
        for row in &exec.fetch_all(q).await? {
            let snap = ThreadRow::from_db_row(row)?.into_snapshot()?;
            by_group.entry(snap.thread.chat).or_default().push(snap);
        }
    }
    Ok(by_group)
}

/// Rows per page while scanning unread mention/acting signal candidates.
const UNREAD_SIGNAL_PAGE_ROWS: usize = 64;

/// Message columns read to evaluate unread mention/acting signals.
const UNREAD_SIGNAL_MESSAGE_COLUMNS: &str = "m.chat_id, m.seq, m.author, m.acting_id, m.text, \
    m.file_id, m.files_json, m.card_json, m.mentions_json, m.at";

/// Appends `WITH targets AS (...)` for root-signal `(chat_id, after_seq)` pairs.
fn push_unread_root_targets(q: &mut Sql<'_>, targets: &[(Id, Seq)]) -> Result<(), StoreError> {
    match q.dialect() {
        Dialect::Sqlite => {
            let pairs: Vec<(String, i64)> = targets
                .iter()
                .map(|(group, seq)| (group.to_string(), seq.as_i64()))
                .collect();
            let json = serde_json::to_string(&pairs)
                .map_err(|_| corrupt("unread root target JSON could not be encoded"))?;
            q.push(
                "WITH targets AS (\
                   SELECT json_extract(value, '$[0]') AS chat_id, \
                          CAST(json_extract(value, '$[1]') AS INTEGER) AS after_seq \
                   FROM json_each(",
            )
            .bind(json)
            .push(")) ");
        }
        Dialect::Postgres => {
            let chat_ids: Vec<String> =
                targets.iter().map(|(group, _)| group.to_string()).collect();
            let after_seqs: Vec<i64> = targets.iter().map(|(_, seq)| seq.as_i64()).collect();
            q.push("WITH targets AS (SELECT * FROM unnest(")
                .bind(DbVal::TextArray(chat_ids))
                .push("::text[], ")
                .bind(DbVal::I64Array(after_seqs))
                .push("::bigint[]) AS t(chat_id, after_seq)) ");
        }
    }
    Ok(())
}

/// Appends `WITH targets AS (...)` for thread-signal
/// `(chat_id, thread_id, after_seq)` triples.
fn push_unread_thread_targets(
    q: &mut Sql<'_>,
    targets: &[(Id, Id, Seq)],
) -> Result<(), StoreError> {
    match q.dialect() {
        Dialect::Sqlite => {
            let triples: Vec<(String, String, i64)> = targets
                .iter()
                .map(|(group, thread, seq)| (group.to_string(), thread.to_string(), seq.as_i64()))
                .collect();
            let json = serde_json::to_string(&triples)
                .map_err(|_| corrupt("unread thread target JSON could not be encoded"))?;
            q.push(
                "WITH targets AS (\
                   SELECT json_extract(value, '$[0]') AS chat_id, \
                          json_extract(value, '$[1]') AS thread_id, \
                          CAST(json_extract(value, '$[2]') AS INTEGER) AS after_seq \
                   FROM json_each(",
            )
            .bind(json)
            .push(")) ");
        }
        Dialect::Postgres => {
            let chat_ids: Vec<String> = targets
                .iter()
                .map(|(group, _, _)| group.to_string())
                .collect();
            let thread_ids: Vec<String> = targets
                .iter()
                .map(|(_, thread, _)| thread.to_string())
                .collect();
            let after_seqs: Vec<i64> = targets.iter().map(|(_, _, seq)| seq.as_i64()).collect();
            q.push("WITH targets AS (SELECT * FROM unnest(")
                .bind(DbVal::TextArray(chat_ids))
                .push("::text[], ")
                .bind(DbVal::TextArray(thread_ids))
                .push("::text[], ")
                .bind(DbVal::I64Array(after_seqs))
                .push("::bigint[]) AS t(chat_id, thread_id, after_seq)) ");
        }
    }
    Ok(())
}

/// Appends the candidate filter for a message that acts for or mentions `user`.
///
/// The JSON check only narrows candidates; callers still validate each row
/// with [`row_mentions_user`] and [`non_self_message_from_row`]. A
/// `mentions_json` record that SQLite or PostgreSQL cannot safely parse, such
/// as the `\u0000` escape `jsonb` rejects, passes through to Rust instead of
/// failing the read.
fn push_unread_signal_candidate(q: &mut Sql<'_>, user: Id) {
    q.push("(m.acting_id = ")
        .bind(user)
        .push(" OR (m.mentions_json != '[]' AND ");
    match q.dialect() {
        Dialect::Sqlite => {
            q.push(
                "(CASE WHEN json_valid(m.mentions_json) THEN EXISTS (\
                   SELECT 1 FROM json_each(m.mentions_json) WHERE value = ",
            )
            .bind(user)
            .push(") ELSE 1 END)");
        }
        Dialect::Postgres => {
            q.push(
                "(CASE WHEN pg_input_is_valid(m.mentions_json, 'jsonb') \
                   THEN (m.mentions_json::jsonb ? ",
            )
            .bind(user)
            .push(") ELSE TRUE END)");
        }
    }
    q.push("))");
}

fn row_acts_for_user(row: &DbRow, user: Id) -> Result<bool, StoreError> {
    Ok(row
        .get_opt_str("acting_id")?
        .and_then(|raw| raw.parse::<Id>().ok())
        == Some(user))
}

async fn read_unread_root_signals(
    exec: &mut DbExec<'_>,
    user: Id,
    self_author: &str,
    groups: Vec<(Id, Seq)>,
) -> Result<BTreeMap<Id, neha_record::store::UnreadRootSignal>, StoreError> {
    let mut target_map: BTreeMap<Id, Seq> = BTreeMap::new();
    for (group, after_seq) in groups {
        target_map
            .entry(group)
            .and_modify(|existing| *existing = (*existing).min(after_seq))
            .or_insert(after_seq);
    }
    let mut signals: BTreeMap<Id, neha_record::store::UnreadRootSignal> = target_map
        .keys()
        .map(|group| {
            (
                *group,
                neha_record::store::UnreadRootSignal {
                    has_mention: false,
                    has_acting: false,
                    latest_relevant: None,
                },
            )
        })
        .collect();
    let entries: Vec<(Id, Seq)> = target_map.into_iter().collect();
    let (batch_rows, batch) = read_batch_rows(UNREAD_SIGNAL_PAGE_ROWS)?;
    // Page candidates newest-first per group and stop a group as soon as both
    // signals and its latest relevant message are known.
    for chunk in batch_chunks(exec.dialect(), &entries) {
        let mut pending: Vec<(Id, Seq)> = chunk.to_vec();
        let mut after: Option<(String, i64)> = None;
        while !pending.is_empty() {
            let mut q = exec.sql();
            push_unread_root_targets(&mut q, &pending)?;
            q.push("SELECT ")
                .push(UNREAD_SIGNAL_MESSAGE_COLUMNS)
                .push(" FROM targets t JOIN messages m ON m.chat_id = t.chat_id WHERE ")
                .where_space_of("m")
                .push(
                    "(m.thread_id IS NULL OR m.thread_id = m.message_id) \
                     AND m.seq > t.after_seq \
                     AND m.author != ",
                )
                .bind(self_author)
                .push(" AND NOT EXISTS (SELECT 1 FROM threads th WHERE ")
                .push("th.group_id = m.chat_id AND th.thread_id = m.message_id AND th.archived_at IS NOT NULL")
                .push(match exec.dialect() {
                    Dialect::Sqlite => "",
                    Dialect::Postgres => " AND th.space_id = m.space_id",
                })
                .push(")")
                .push(" AND ");
            push_unread_signal_candidate(&mut q, user);
            if let Some((chat_id, seq)) = after {
                q.push(" AND (m.chat_id, m.seq) < (")
                    .bind(chat_id)
                    .push(", ")
                    .bind(seq)
                    .push(")");
            }
            q.push(" ORDER BY m.chat_id DESC, m.seq DESC LIMIT ")
                .bind(batch);
            let rows = exec.fetch_all(q).await?;
            for row in &rows {
                let chat_id = required_id(row.get_str("chat_id")?)?;
                let Some(signal) = signals.get_mut(&chat_id) else {
                    continue;
                };
                if signal.has_mention && signal.has_acting && signal.latest_relevant.is_some() {
                    continue;
                }
                let Some(message) = non_self_message_from_row(row)? else {
                    continue;
                };
                let mentioned = row_mentions_user(row, user)?;
                let acting = row_acts_for_user(row, user)?;
                if !mentioned && !acting {
                    continue;
                }
                signal.has_mention |= mentioned;
                signal.has_acting |= acting;
                if signal.latest_relevant.is_none() {
                    signal.latest_relevant = Some(message);
                }
            }
            if rows.len() < batch_rows {
                break;
            }
            let last = rows.last().expect("a full root signal page");
            after = Some((last.get_str("chat_id")?, last.get_i64("seq")?));
            pending.retain(|(group, _)| {
                !signals.get(group).is_some_and(|signal| {
                    signal.has_mention && signal.has_acting && signal.latest_relevant.is_some()
                })
            });
        }
    }
    Ok(signals)
}

async fn latest_visible_non_self_thread_reply_before(
    exec: &mut DbExec<'_>,
    group: Id,
    thread: Id,
    self_author: &str,
    after_seq: Seq,
    before_seq: i64,
) -> Result<Option<neha_record::store::LatestNonSelfMessage>, StoreError> {
    let limit = read_limit(Some(PREVIEW_SKIP_SCAN_ROWS))?
        .ok_or_else(|| corrupt("unread thread preview scan limit missing"))?;
    let mut before = before_seq;
    loop {
        let mut q = exec.sql();
        q.push("SELECT seq, author, text, file_id, files_json, card_json, at FROM messages WHERE ")
            .where_space()
            .push("chat_id = ")
            .bind(group)
            .push(" AND thread_id = ")
            .bind(thread)
            .push(" AND message_id != thread_id AND seq > ")
            .bind(after_seq.as_i64())
            .push(" AND seq < ")
            .bind(before)
            .push(" AND author != ")
            .bind(self_author)
            .push(" ORDER BY seq DESC LIMIT ")
            .bind(limit);
        let rows = exec.fetch_all(q).await?;
        let count = rows.len();
        for row in &rows {
            if let Some(message) = non_self_message_from_row(row)? {
                return Ok(Some(message));
            }
        }
        if count < PREVIEW_SKIP_SCAN_ROWS {
            return Ok(None);
        }
        before = rows
            .last()
            .map(|row| row.get_i64("seq"))
            .transpose()?
            .ok_or_else(|| corrupt("missing seq in non-self thread reply fallback"))?;
    }
}

async fn read_unread_thread_signals(
    exec: &mut DbExec<'_>,
    user: Id,
    self_author: &str,
    targets: Vec<(Id, Id, Seq)>,
) -> Result<BTreeMap<(Id, Id), neha_record::store::UnreadThreadSignal>, StoreError> {
    let mut target_map: BTreeMap<(Id, Id), Seq> = BTreeMap::new();
    for (group, thread, after_seq) in targets {
        target_map
            .entry((group, thread))
            .and_modify(|existing| *existing = (*existing).min(after_seq))
            .or_insert(after_seq);
    }
    let mut signals: BTreeMap<(Id, Id), neha_record::store::UnreadThreadSignal> = target_map
        .keys()
        .map(|key| {
            (
                *key,
                neha_record::store::UnreadThreadSignal {
                    latest_non_self: None,
                    has_mention: false,
                    has_acting: false,
                },
            )
        })
        .collect();
    let entries: Vec<(Id, Id, Seq)> = target_map.iter().map(|((g, t), s)| (*g, *t, *s)).collect();

    // 4a. Latest non-self reply per `(group, thread, after_seq)`.
    let mut active_targets: Vec<(Id, Id, Seq)> = Vec::new();
    for chunk in batch_chunks(exec.dialect(), &entries) {
        let mut q = exec.sql();
        push_unread_thread_targets(&mut q, chunk)?;
        match exec.dialect() {
            Dialect::Sqlite => {
                q.push(
                    "SELECT m.chat_id, m.thread_id, m.seq, m.author, m.text, m.file_id, \
                            m.files_json, m.card_json, m.at \
                     FROM targets t \
                     JOIN messages m ON m.rowid = (\
                       SELECT rowid FROM messages \
                       WHERE chat_id = t.chat_id \
                         AND thread_id = t.thread_id \
                         AND message_id != thread_id \
                         AND seq > t.after_seq \
                         AND author != ",
                )
                .bind(self_author)
                .push(" ORDER BY seq DESC LIMIT 1)");
            }
            Dialect::Postgres => {
                q.push(
                    "SELECT t.chat_id, t.thread_id, m.seq, m.author, m.text, m.file_id, \
                            m.files_json, m.card_json, m.at \
                     FROM targets t \
                     CROSS JOIN LATERAL (\
                       SELECT seq, author, text, file_id, files_json, card_json, at \
                       FROM messages WHERE ",
                )
                .where_space()
                .push(
                    "chat_id = t.chat_id \
                     AND thread_id = t.thread_id \
                     AND message_id != thread_id \
                     AND seq > t.after_seq \
                     AND author != ",
                )
                .bind(self_author)
                .push(" ORDER BY seq DESC LIMIT 1) m");
            }
        }
        for row in &exec.fetch_all(q).await? {
            let group_id = required_id(row.get_str("chat_id")?)?;
            let thread_id = required_id(row.get_str("thread_id")?)?;
            let Some(&after_seq) = target_map.get(&(group_id, thread_id)) else {
                continue;
            };
            let msg = match non_self_message_from_row(row)? {
                Some(message) => Some(message),
                None => {
                    latest_visible_non_self_thread_reply_before(
                        exec,
                        group_id,
                        thread_id,
                        self_author,
                        after_seq,
                        row.get_i64("seq")?,
                    )
                    .await?
                }
            };
            if let Some(message) = msg {
                if let Some(signal) = signals.get_mut(&(group_id, thread_id)) {
                    signal.latest_non_self = Some(message);
                }
                active_targets.push((group_id, thread_id, after_seq));
            }
        }
    }

    // 4b. Mention/acting signals ONLY for targets that have a visible non-self reply.
    let (batch_rows, batch) = read_batch_rows(UNREAD_SIGNAL_PAGE_ROWS)?;
    // SQL narrows to mention/acting candidates; Rust still applies visibility
    // and exact mention checks, so `skill_save` and empty rows never count.
    for chunk in batch_chunks(exec.dialect(), &active_targets) {
        let mut pending: Vec<(Id, Id, Seq)> = chunk.to_vec();
        let mut after: Option<(String, String, i64)> = None;
        while !pending.is_empty() {
            let mut q = exec.sql();
            push_unread_thread_targets(&mut q, &pending)?;
            q.push("SELECT m.thread_id, ")
                .push(UNREAD_SIGNAL_MESSAGE_COLUMNS)
                .push(
                    " FROM targets t \
                     JOIN messages m ON m.chat_id = t.chat_id AND m.thread_id = t.thread_id \
                     WHERE ",
                )
                .where_space_of("m")
                .push("m.message_id != m.thread_id AND m.seq > t.after_seq AND m.author != ")
                .bind(self_author)
                .push(" AND ");
            push_unread_signal_candidate(&mut q, user);
            if let Some((chat_id, thread_id, seq)) = after {
                q.push(" AND (m.chat_id, m.thread_id, m.seq) < (")
                    .bind(chat_id)
                    .push(", ")
                    .bind(thread_id)
                    .push(", ")
                    .bind(seq)
                    .push(")");
            }
            q.push(" ORDER BY m.chat_id DESC, m.thread_id DESC, m.seq DESC LIMIT ")
                .bind(batch);
            let rows = exec.fetch_all(q).await?;
            for row in &rows {
                let group_id = required_id(row.get_str("chat_id")?)?;
                let thread_id = required_id(row.get_str("thread_id")?)?;
                let Some(signal) = signals.get_mut(&(group_id, thread_id)) else {
                    continue;
                };
                if signal.has_mention && signal.has_acting {
                    continue;
                }
                if non_self_message_from_row(row)?.is_none() {
                    continue;
                }
                signal.has_mention |= row_mentions_user(row, user)?;
                signal.has_acting |= row_acts_for_user(row, user)?;
            }
            if rows.len() < batch_rows {
                break;
            }
            let last = rows.last().expect("a full thread signal page");
            after = Some((
                last.get_str("chat_id")?,
                last.get_str("thread_id")?,
                last.get_i64("seq")?,
            ));
            pending.retain(|(group, thread, _)| {
                !signals
                    .get(&(*group, *thread))
                    .is_some_and(|signal| signal.has_mention && signal.has_acting)
            });
        }
    }
    Ok(signals)
}

async fn read_participated_threads(
    exec: &mut DbExec<'_>,
    user: Id,
    self_author: &str,
    groups: Vec<Id>,
    limit: usize,
) -> Result<neha_record::store::ParticipatedThreadsResult, StoreError> {
    let groups = sorted_unique_ids(groups);
    if groups.is_empty() {
        return Ok(neha_record::store::ParticipatedThreadsResult {
            threads: BTreeMap::new(),
            complete: true,
        });
    }
    if limit == 0 {
        return Ok(neha_record::store::ParticipatedThreadsResult {
            threads: BTreeMap::new(),
            complete: false,
        });
    }
    let fetch_limit = read_limit(Some(limit.saturating_add(1)))?
        .ok_or_else(|| corrupt("participated threads limit missing"))?;
    let user_like = format!("%\"{user}\"%");
    let mut best_seq: HashMap<(Id, Id), i64> = HashMap::new();
    let mut truncated = false;

    for chunk in batch_chunks(exec.dialect(), &groups) {
        let group_ids = id_strings(chunk);
        let mut q = exec.sql();
        q.push(
            "SELECT group_id, thread_id, author, participants_json, last_activity_seq \
             FROM threads WHERE ",
        )
        .where_space()
        .push("group_id ")
        .in_strings(&group_ids)
        .push(" AND archived_at IS NULL")
        .push(" AND (author = ")
        .bind(self_author)
        .push(" OR participants_json LIKE ")
        .bind(user_like.as_str())
        .push(") ORDER BY last_activity_seq DESC, thread_id DESC LIMIT ")
        .bind(fetch_limit);
        let rows = exec.fetch_all(q).await?;
        if rows.len() > limit {
            truncated = true;
        }
        for row in &rows {
            let authored = row.get_str("author")? == self_author;
            if !authored && !row_participants_contains_user(row, user)? {
                continue;
            }
            let group_id = required_id(row.get_str("group_id")?)?;
            let thread_id = required_id(row.get_str("thread_id")?)?;
            let seq = row.get_i64("last_activity_seq")?;
            best_seq
                .entry((group_id, thread_id))
                .and_modify(|existing| *existing = (*existing).max(seq))
                .or_insert(seq);
        }

        let mut tq = exec.sql();
        tq.push("SELECT group_id, thread_id, changed_seq FROM tasks WHERE ")
            .where_space()
            .push("owner_id = ")
            .bind(user)
            .push(" AND group_id ")
            .in_strings(&group_ids)
            .push(" AND archived_at IS NULL")
            .push(" ORDER BY changed_seq DESC, thread_id DESC LIMIT ")
            .bind(fetch_limit);
        let task_rows = exec.fetch_all(tq).await?;
        if task_rows.len() > limit {
            truncated = true;
        }
        for row in &task_rows {
            let group_id = required_id(row.get_str("group_id")?)?;
            let thread_id = required_id(row.get_str("thread_id")?)?;
            let seq = row.get_i64("changed_seq")?;
            best_seq
                .entry((group_id, thread_id))
                .and_modify(|existing| *existing = (*existing).max(seq))
                .or_insert(seq);
        }
    }

    let mut ranked: Vec<((Id, Id), i64)> = best_seq.into_iter().collect();
    ranked.sort_by(|(left_key, left_seq), (right_key, right_seq)| {
        right_seq
            .cmp(left_seq)
            .then_with(|| left_key.0.cmp(&right_key.0))
            .then_with(|| left_key.1.cmp(&right_key.1))
    });
    if ranked.len() > limit {
        truncated = true;
        ranked.truncate(limit);
    }

    let mut threads: BTreeMap<Id, Vec<Id>> = BTreeMap::new();
    for ((group_id, thread_id), _) in ranked {
        threads.entry(group_id).or_default().push(thread_id);
    }
    Ok(neha_record::store::ParticipatedThreadsResult {
        threads,
        complete: !truncated,
    })
}

/// Resolves recent memory texts explicitly deleted by a User (`Author::User`)
/// in one `(bot, scope, scope_id, acting)` scope, newest first, from the
/// `memory_tombstones` projection.
async fn read_user_removed_memories(
    exec: &mut DbExec<'_>,
    bot: Id,
    scope: neha::memory::MemoryScope,
    scope_id: Option<Id>,
    acting: Id,
    limit: usize,
) -> Result<Vec<String>, StoreError> {
    if limit == 0 {
        return Ok(Vec::new());
    }
    let mut q = exec.sql();
    q.push("SELECT text FROM memory_tombstones WHERE ")
        .where_space()
        .push("bot_id = ")
        .bind(bot)
        .push(" AND scope = ")
        .bind(scope.as_str())
        .push(" AND scope_id = ")
        .bind(scope_id.map(|id| id.to_string()).unwrap_or_default())
        .push(" AND acting_user_id = ")
        .bind(
            scope
                .tombstone_actor(acting)
                .map(|id| id.to_string())
                .unwrap_or_default(),
        )
        .push(" ORDER BY removed_seq DESC LIMIT ")
        .bind(read_limit(Some(limit.min(50)))?);
    exec.fetch_all(q)
        .await?
        .iter()
        .map(|row| Ok(row.get_str("text")?))
        .collect()
}

/// Fills each Task's compact work progress summary from its Thread's persisted
/// progress columns, in one batched query per read.
async fn fill_task_work_plan_summaries(
    exec: &mut DbExec<'_>,
    tasks: &mut [TaskView],
) -> Result<(), StoreError> {
    let mut thread_ids: Vec<Id> = tasks.iter().map(|task| task.thread).collect();
    thread_ids.sort_unstable();
    thread_ids.dedup();
    if thread_ids.is_empty() {
        return Ok(());
    }
    let mut summaries: HashMap<Id, neha_record::state::WorkPlanSummary> = HashMap::new();
    for chunk in batch_chunks(exec.dialect(), &thread_ids) {
        let ids = id_strings(chunk);
        let mut q = exec.sql();
        q.push("SELECT thread_id, plan_json, plan_updated_at FROM threads WHERE ")
            .where_space()
            .push("thread_id ")
            .in_strings(&ids);
        for row in exec.fetch_all(q).await? {
            let thread_id = required_id(row.get_str("thread_id")?)?;
            let plan = neha_record::store::read::decode_work_plan(
                row.get_opt_str("plan_json")?.as_deref(),
                row.get_opt_i64("plan_updated_at")?,
                None,
            )?;
            if let Some(plan) = plan {
                summaries.insert(thread_id, neha_record::state::WorkPlanSummary::from(&plan));
            }
        }
    }
    for task in tasks {
        task.work_plan_summary = summaries.get(&task.thread).cloned();
    }
    Ok(())
}
