//! Prompt and recovery history snapshots, Conversation windows, folding
//! search over Messages/Files/Conversations, and per-Bot usage totals.

use super::*;

/// Reads every projected row one prompt or recovery history needs inside one
/// repeatable-read snapshot, with an optional test hook after the Message read.
pub async fn read_history_snapshot(
    exec: &mut DbExec<'_>,
    request: HistoryRequest,
    after_messages: &mut (dyn FnMut() -> BoxFuture<'static, ()> + Send),
) -> Result<HistorySnapshot, StoreError> {
    let HistoryRequest {
        run,
        chat,
        thread,
        group,
        bot,
        acting,
        after,
        cutoff,
        run_seq,
        subagent,
        message_ids,
        run_ids,
        include_subagent_catalog,
    } = request;

    let mut current_q = exec.sql();
    current_q
        .push("SELECT ")
        .push(RUN_DETAIL_COLUMNS)
        .push(" FROM runs WHERE ")
        .where_space()
        .push("run_id = ")
        .bind(run);
    let current = exec
        .fetch_optional(current_q)
        .await?
        .ok_or_else(|| corrupt("history snapshot is missing its Run"))?;
    let current = RunRow::from_db_row(&current)?.into_view()?;

    let expected_thread = thread.filter(|_| group);
    let thread_key = expected_thread.map(|id| id.to_string()).unwrap_or_default();
    let mut comp_q = exec.sql();
    comp_q
        .push(
            "SELECT chat_id, thread_id, thread_key, bot_id, up_to_seq, summary, seq \
             FROM compactions WHERE ",
        )
        .where_space()
        .push("chat_id = ")
        .bind(chat)
        .push(" AND thread_key = ")
        .bind(&thread_key)
        .push(" AND bot_id = ")
        .bind(bot)
        .push(" AND up_to_seq < ")
        .bind(cutoff.as_i64());
    let compactions = exec
        .fetch_all(comp_q)
        .await?
        .iter()
        .map(|row| CompactionRow::from_db_row(row)?.into_view())
        .collect::<Result<Vec<_>, _>>()?;

    let compaction_up_to = compactions
        .first()
        .map(|view| view.up_to_seq)
        .filter(|up_to| *up_to > after);
    let (lower_op, lower_seq) = match compaction_up_to {
        // Keep the single boundary row at `up_to_seq` so `summary_up_to_at`
        // finds its date while skipping all earlier compacted Messages.
        Some(up_to) => (" >= ", up_to),
        None => (" > ", after),
    };
    let mut range_q = exec.sql();
    range_q
        .push("SELECT ")
        .push(MESSAGE_COLUMNS)
        .push(" FROM messages WHERE ")
        .where_space()
        .push("chat_id = ")
        .bind(chat);
    match expected_thread {
        Some(thread) => {
            range_q.push(" AND thread_id = ").bind(thread);
        }
        None => {
            range_q.push(" AND thread_id IS NULL");
        }
    }
    range_q
        .push(" AND seq")
        .push(lower_op)
        .bind(lower_seq.as_i64())
        .push(" AND seq <= ")
        .bind(cutoff.as_i64())
        .push(" ORDER BY seq ASC");
    let mut messages = exec
        .fetch_all(range_q)
        .await?
        .iter()
        .map(|row| MessageRow::from_db_row(row)?.into_view())
        .collect::<Result<Vec<_>, _>>()?;
    if let Some(limit) =
        neha_record::store::read::user_message_cutoff_for_run(current.origin, current.seq)
    {
        messages.retain(|message| {
            message.seq <= limit
                || !matches!(message.author, neha::record::Author::User(_))
                || message.id == current.message
                || compaction_up_to == Some(message.seq)
        });
    }

    let mut seen_messages: HashSet<Id> = messages.iter().map(|message| message.id).collect();
    let mut extra_ids: Vec<Id> = message_ids
        .iter()
        .copied()
        .filter(|id| !seen_messages.contains(id))
        .collect();
    if !seen_messages.contains(&current.message) {
        extra_ids.push(current.message);
    }
    let steer_set: HashSet<Id> = message_ids.iter().copied().collect();
    let extra_ids = sorted_unique_ids(extra_ids);
    for chunk in batch_chunks(exec.dialect(), &extra_ids) {
        let ids = id_strings(chunk);
        let mut q = exec.sql();
        q.push("SELECT ")
            .push(MESSAGE_COLUMNS)
            .push(" FROM messages WHERE ")
            .where_space()
            .push("chat_id = ")
            .bind(chat)
            .push(" AND message_id ")
            .in_strings(&ids);
        for row in exec.fetch_all(q).await? {
            let message = MessageRow::from_db_row(&row)?.into_view()?;
            if message.id != current.message && message.thread_id != expected_thread {
                continue;
            }
            if seen_messages.insert(message.id) {
                messages.push(message);
            }
        }
    }
    messages.sort_by_key(|message| message.seq);
    after_messages().await;
    #[cfg(any(test, feature = "test-support"))]
    crate::store::read::run_history_snapshot_hook(run).await;

    let file_ids = sorted_unique_ids(
        messages
            .iter()
            .filter(|message| {
                compaction_up_to.is_none_or(|up_to| message.seq != up_to)
                    || steer_set.contains(&message.id)
                    || message.id == current.message
            })
            .flat_map(MessageView::file_ids)
            .collect(),
    );
    let mut files = HashMap::new();
    for chunk in batch_chunks(exec.dialect(), &file_ids) {
        let ids = id_strings(chunk);
        let mut q = exec.sql();
        q.push("SELECT ")
            .push(FILE_COLUMNS)
            .push(" FROM file_scopes WHERE ")
            .where_space()
            .push("chat_id = ")
            .bind(chat)
            .push(" AND file_id ")
            .in_strings(&ids);
        for row in exec.fetch_all(q).await? {
            let file = FileRow::from_db_row(&row)?.into_view()?;
            files.insert((file.id, file.chat), file);
        }
    }

    let mut runs = HashMap::from([(current.id, current)]);
    let unique_runs = sorted_unique_ids(run_ids);
    for chunk in batch_chunks(exec.dialect(), &unique_runs) {
        let ids = id_strings(chunk);
        let mut q = exec.sql();
        q.push("SELECT ")
            .push(RUN_DETAIL_COLUMNS)
            .push(" FROM runs WHERE ")
            .where_space()
            .push("run_id ")
            .in_strings(&ids);
        for row in exec.fetch_all(q).await? {
            let run = RunRow::from_db_row(&row)?.into_view()?;
            runs.insert(run.id, run);
        }
    }
    if let Some(subagent) = subagent {
        let mut q = exec.sql();
        q.push("SELECT ")
            .push(RUN_DETAIL_COLUMNS)
            .push(" FROM runs WHERE ")
            .where_space()
            .push("subagent = ")
            .bind(subagent)
            .push(" AND chat_id = ")
            .bind(chat)
            .push(" AND bot_id = ")
            .bind(bot)
            .push(" AND acting_id = ")
            .bind(acting)
            .push(" AND seq < ")
            .bind(run_seq.as_i64())
            .push(" ORDER BY seq ASC");
        for row in exec.fetch_all(q).await? {
            let run = RunRow::from_db_row(&row)?.into_view()?;
            runs.insert(run.id, run);
        }
    }
    if include_subagent_catalog {
        let mut q = exec.sql();
        q.push("SELECT ")
            .push(RUN_DETAIL_COLUMNS)
            .push(" FROM runs WHERE ")
            .where_space()
            .push("run_id IN (SELECT r.run_id FROM runs r JOIN messages m ON ")
            .join_space("m", "r")
            .push("m.message_id = r.message_id WHERE ")
            .where_space_of("r")
            .push("r.chat_id = ")
            .bind(chat)
            .push(" AND r.bot_id = ")
            .bind(bot)
            .push(" AND r.acting_id = ")
            .bind(acting)
            .push(" AND r.subagent IS NOT NULL AND (");
        if group && let Some(thread) = thread {
            q.push("m.thread_id = ").bind(thread);
        } else {
            q.push("m.thread_id IS NULL");
        }
        q.push("))");
        let mut catalog_anchors = Vec::new();
        for row in exec.fetch_all(q).await? {
            let run = RunRow::from_db_row(&row)?.into_view()?;
            if !seen_messages.contains(&run.message) {
                catalog_anchors.push(run.message);
            }
            runs.insert(run.id, run);
        }
        if !catalog_anchors.is_empty() {
            let anchors = sorted_unique_ids(catalog_anchors);
            for chunk in batch_chunks(exec.dialect(), &anchors) {
                let ids = id_strings(chunk);
                let mut anchor_q = exec.sql();
                anchor_q
                    .push("SELECT ")
                    .push(MESSAGE_COLUMNS)
                    .push(" FROM messages WHERE ")
                    .where_space()
                    .push("chat_id = ")
                    .bind(chat)
                    .push(" AND message_id ")
                    .in_strings(&ids);
                for row in exec.fetch_all(anchor_q).await? {
                    let message = MessageRow::from_db_row(&row)?.into_view()?;
                    if seen_messages.insert(message.id) {
                        messages.push(message);
                    }
                }
            }
            messages.sort_by_key(|message| message.seq);
        }
    }

    Ok(HistorySnapshot {
        run,
        chat,
        group,
        bot,
        acting,
        cutoff,
        messages,
        files,
        compactions,
        runs,
        consumed_messages: message_ids,
    })
}

pub(super) async fn search_messages(
    exec: &mut DbExec<'_>,
    search: MessageSearch,
) -> Result<Vec<MessageView>, StoreError> {
    if search.chats.is_empty() || search.limit == 0 {
        return Ok(Vec::new());
    }
    let chats = sorted_unique_ids(search.chats);
    let limit = read_limit(Some(search.limit))?.expect("a nonzero search limit");
    let mut rows = Vec::new();
    match exec.dialect() {
        Dialect::Sqlite => {
            let use_fts = search.query.chars().count() >= 3;
            let fts_query = use_fts.then(|| sqlite_fts_query(&search.query));
            // One indexed Conversation scan at a time keeps ORDER BY seq DESC on
            // (chat_id, seq DESC); a multi-Chat ORDER BY would need a temporary sort.
            for chat in &chats {
                let mut q = exec.sql();
                q.push("SELECT ")
                    .push(MESSAGE_COLUMNS)
                    .push(" FROM messages WHERE ");
                if let Some(ref fts) = fts_query {
                    q.push(
                        "rowid IN (SELECT rowid FROM messages_fts \
                         WHERE messages_fts MATCH ",
                    )
                    .bind(fts.as_str())
                    .push(") AND instr(text_folded, ")
                    .bind(search.query.as_str())
                    .push(") > 0 AND chat_id = ")
                    .bind(*chat);
                } else {
                    q.push("chat_id = ")
                        .bind(*chat)
                        .push(" AND instr(text_folded, ")
                        .bind(search.query.as_str())
                        .push(") > 0");
                }
                if search.files_only {
                    q.push(
                        " AND (file_id IS NOT NULL OR EXISTS \
                         (SELECT 1 FROM json_each(files_json)))",
                    );
                }
                if let Some(since) = search.since {
                    q.push(" AND at >= ").bind(since);
                }
                if let Some(until) = search.until {
                    q.push(" AND at <= ").bind(until);
                }
                if let Some((seq, id)) = search.before {
                    q.push(" AND (seq < ")
                        .bind(seq.as_i64())
                        .push(" OR (seq = ")
                        .bind(seq.as_i64())
                        .push(" AND message_id < ")
                        .bind(id)
                        .push("))");
                }
                q.push(" ORDER BY seq DESC, message_id DESC LIMIT ")
                    .bind(limit);
                for row in exec.fetch_all(q).await? {
                    rows.push(MessageRow::from_db_row(&row)?);
                }
            }
        }
        #[cfg(feature = "postgres")]
        Dialect::Postgres => {
            let chat_ids = id_strings(&chats);
            let pattern = search_like_pattern(&search.query);
            let mut q = exec.sql();
            q.push("SELECT ")
                .push(MESSAGE_COLUMNS)
                .push(" FROM messages WHERE ")
                .where_space()
                .push("chat_id ")
                .in_strings(&chat_ids)
                .push(" AND text_folded LIKE ")
                .bind(pattern.as_str())
                .push(" ESCAPE '\\'");
            if search.files_only {
                q.push(
                    " AND (file_id IS NOT NULL OR EXISTS \
                     (SELECT 1 FROM jsonb_array_elements_text(files_json::jsonb)))",
                );
            }
            if let Some(since) = search.since {
                q.push(" AND at >= ").bind(since);
            }
            if let Some(until) = search.until {
                q.push(" AND at <= ").bind(until);
            }
            if let Some((seq, id)) = search.before {
                q.push(" AND (seq < ")
                    .bind(seq.as_i64())
                    .push(" OR (seq = ")
                    .bind(seq.as_i64())
                    .push(" AND message_id < ")
                    .bind(id)
                    .push("))");
            }
            q.push(" ORDER BY seq DESC, message_id DESC LIMIT ")
                .bind(limit);
            for row in exec.fetch_all(q).await? {
                rows.push(MessageRow::from_db_row(&row)?);
            }
        }
    }
    rows.sort_by(|left, right| {
        right
            .seq
            .cmp(&left.seq)
            .then_with(|| right.message_id.cmp(&left.message_id))
    });
    rows.truncate(search.limit);
    rows.into_iter()
        .map(MessageRow::into_view)
        .collect::<Result<Vec<_>, _>>()
        .map_err(StoreError::from)
}

fn push_search_files_select(q: &mut Sql<'_>, dialect: Dialect) {
    q.push("SELECT ")
        .push(FILE_COLUMNS)
        .push(", (SELECT message_id FROM messages WHERE ")
        .join_space("messages", "files")
        .push("chat_id = files.chat_id AND (file_id = files.file_id OR EXISTS ");
    match dialect {
        Dialect::Sqlite => q.push(
            "(SELECT 1 FROM json_each(messages.files_json) AS attachment \
             WHERE attachment.value = files.file_id)",
        ),
        #[cfg(feature = "postgres")]
        Dialect::Postgres => q.push(
            "(SELECT 1 FROM jsonb_array_elements_text(messages.files_json::jsonb) \
             AS attachment(file_id) WHERE attachment.file_id = files.file_id)",
        ),
    };
    q.push(") ORDER BY seq ASC LIMIT 1) AS carrier_message_id FROM files WHERE ")
        .where_space();
}

fn push_search_files_tail<'a>(
    q: &mut Sql<'a>,
    pattern: &'a str,
    since: Option<Timestamp>,
    until: Option<Timestamp>,
    before: Option<(Seq, Id)>,
    limit: i64,
) {
    q.push(" AND media_type != ")
        .bind(neha::record::WIDGET_MIME_TYPE)
        .push(" AND name_folded LIKE ")
        .bind(pattern)
        .push(" ESCAPE '\\'");
    if let Some(since) = since {
        q.push(" AND at >= ").bind(since);
    }
    if let Some(until) = until {
        q.push(" AND at <= ").bind(until);
    }
    if let Some((seq, id)) = before {
        q.push(" AND (seq < ")
            .bind(seq.as_i64())
            .push(" OR (seq = ")
            .bind(seq.as_i64())
            .push(" AND file_id < ")
            .bind(id)
            .push("))");
    }
    q.push(" ORDER BY seq DESC, file_id DESC LIMIT ")
        .bind(limit);
}

pub(super) async fn search_files(
    exec: &mut DbExec<'_>,
    search: FileSearch,
) -> Result<Vec<FileSearchMatch>, StoreError> {
    if search.chats.is_empty() || search.limit == 0 {
        return Ok(Vec::new());
    }
    let chats = sorted_unique_ids(search.chats);
    let limit = read_limit(Some(search.limit))?.expect("a nonzero search limit");
    let pattern = search_like_pattern(&search.query);
    let mut rows = Vec::with_capacity(search.limit);
    match exec.dialect() {
        Dialect::Sqlite => {
            for chat in &chats {
                let mut q = exec.sql();
                push_search_files_select(&mut q, exec.dialect());
                q.push("chat_id = ").bind(*chat);
                push_search_files_tail(
                    &mut q,
                    &pattern,
                    search.since,
                    search.until,
                    search.before,
                    limit,
                );
                for candidate in exec.fetch_all(q).await? {
                    let carrier = candidate.get_opt_str("carrier_message_id")?;
                    rows.push((FileRow::from_db_row(&candidate)?, carrier));
                }
            }
        }
        #[cfg(feature = "postgres")]
        Dialect::Postgres => {
            let chat_ids = id_strings(&chats);
            let mut q = exec.sql();
            push_search_files_select(&mut q, exec.dialect());
            q.push("chat_id ").in_strings(&chat_ids);
            push_search_files_tail(
                &mut q,
                &pattern,
                search.since,
                search.until,
                search.before,
                limit,
            );
            for candidate in exec.fetch_all(q).await? {
                let carrier = candidate.get_opt_str("carrier_message_id")?;
                rows.push((FileRow::from_db_row(&candidate)?, carrier));
            }
        }
    }
    rows.sort_by(|(left, _), (right, _)| {
        right
            .seq
            .cmp(&left.seq)
            .then_with(|| right.file_id.cmp(&left.file_id))
    });
    rows.truncate(search.limit);

    let carrier_ids: Vec<String> = rows
        .iter()
        .filter_map(|(_, carrier)| carrier.clone())
        .collect();
    let mut carriers = HashMap::new();
    for chunk in batch_chunks(exec.dialect(), &carrier_ids) {
        let mut q = exec.sql();
        q.push("SELECT ")
            .push(MESSAGE_COLUMNS)
            .push(" FROM messages WHERE ")
            .where_space()
            .push("message_id ")
            .in_strings(chunk);
        for row in exec.fetch_all(q).await? {
            let message = MessageRow::from_db_row(&row)?.into_view()?;
            carriers.insert(message.id.to_string(), message);
        }
    }
    rows.into_iter()
        .map(|(file, carrier)| {
            Ok(FileSearchMatch {
                file: file.into_view()?,
                carrier: carrier.and_then(|id| carriers.remove(&id)),
            })
        })
        .collect()
}

/// Searches one Conversation's projection rows for every folded word.
///
/// A Message matches when its own text holds every word, or when any File it
/// carried does. The File branch joins the carrier's row, so one ORDER BY and
/// one LIMIT cover both and a page never skips a carrier.
pub(super) async fn search_conversation_history(
    exec: &mut DbExec<'_>,
    request: HistorySearchRequest,
) -> Result<Vec<MessageView>, StoreError> {
    let limit = read_limit(Some(request.limit))?.expect("a history search limit");
    if !exec.dialect().is_postgres() && !request.terms.is_empty() {
        // SQLite keeps the message branch and the File-name branch in
        // separate compound arms. An `OR EXISTS(...)` around the FTS5 probe
        // lets the planner start from the Conversation scan and only probe
        // `messages_fts` as a list subquery; a UNION lets the left arm drive
        // from `messages_fts` (CROSS JOIN pins that order) and look up each
        // matching Message by rowid, while the right arm probes `file_scopes`
        // per carried Message. The compound ORDER BY/LIMIT still returns one
        // newest-first page.
        let mut q = exec.sql();
        // One trigram phrase prefilters the rows before the exact per-word
        // `instr` checks; a word shorter than three characters cannot be a
        // trigram and is left to `instr` alone.
        let fts_term = request
            .terms
            .iter()
            .filter(|term| term.chars().count() >= 3)
            .max_by_key(|term| term.chars().count());
        q.non_persistent().push("SELECT m.* FROM ");
        if let Some(term) = fts_term {
            q.push(
                "messages_fts f CROSS JOIN messages m ON m.rowid = f.rowid \
                 WHERE f.chat_id = ",
            )
            .bind(request.chat)
            .push(" AND f.messages_fts MATCH ")
            .bind(sqlite_fts_query(term))
            .push(" AND ");
        } else {
            // The chat filter is appended once after the terms, so the
            // short-word arm does not bind `m.chat_id` twice.
            q.push("messages m WHERE ");
        }
        for (index, term) in request.terms.iter().enumerate() {
            if index > 0 {
                q.push(" AND ");
            }
            q.push("instr(m.text_folded, ")
                .bind(term.as_str())
                .push(") > 0");
        }
        q.push(" AND m.chat_id = ").bind(request.chat);
        push_history_search_tail(&mut q, &request, Dialect::Sqlite, "m.");
        q.push(" UNION SELECT m.* FROM messages m WHERE m.chat_id = ")
            .bind(request.chat)
            .push(
                " AND EXISTS (SELECT 1 FROM file_scopes f \
                 WHERE f.chat_id = m.chat_id \
                 AND (f.file_id = m.file_id OR EXISTS \
                 (SELECT 1 FROM json_each(m.files_json) AS attachment \
                 WHERE attachment.value = f.file_id))",
            );
        for term in &request.terms {
            q.push(" AND instr(f.name_folded, ")
                .bind(term.as_str())
                .push(") > 0");
        }
        q.push(")");
        push_history_search_tail(&mut q, &request, Dialect::Sqlite, "m.");
        q.push(" ORDER BY seq DESC LIMIT ").bind(limit);
        let rows = exec.fetch_all(q).await?;
        return rows
            .iter()
            .map(|row| MessageRow::from_db_row(row)?.into_view())
            .collect::<Result<Vec<_>, _>>()
            .map_err(StoreError::from);
    }
    let mut q = exec.sql();
    q.non_persistent()
        .push("SELECT ")
        .push(MESSAGE_COLUMNS)
        .push(" FROM messages WHERE ")
        .where_space()
        .push("chat_id = ")
        .bind(request.chat);

    // The SQLite branch above already answered every non-empty word search,
    // so only a PostgreSQL build reaches this filter; a SQLite build has no
    // terms left here.
    #[cfg(feature = "postgres")]
    if !request.terms.is_empty() {
        q.push(" AND ((");
        for (index, term) in request.terms.iter().enumerate() {
            if index > 0 {
                q.push(" AND ");
            }
            q.push("text_folded LIKE ")
                .bind(search_like_pattern(term))
                .push(" ESCAPE '\\'");
        }
        q.push(") OR EXISTS (SELECT 1 FROM file_scopes f WHERE ")
            .join_space("f", "messages")
            .push(
                "f.chat_id = messages.chat_id AND (f.file_id = messages.file_id OR EXISTS \
                 (SELECT 1 FROM jsonb_array_elements_text(messages.files_json::jsonb) \
                 AS attachment(file_id) WHERE attachment.file_id = f.file_id))",
            );
        for term in &request.terms {
            q.push(" AND f.name_folded LIKE ")
                .bind(search_like_pattern(term))
                .push(" ESCAPE '\\'");
        }
        q.push("))");
    }

    if let Some(thread) = request.thread {
        q.push(" AND thread_id = ").bind(thread);
    }
    if let Some(author) = request.author {
        // The tag is one of two SQL constants, never a bound value.
        match exec.dialect() {
            Dialect::Sqlite => {
                q.push(" AND instr(author, '")
                    .push(author.tag())
                    .push("') > 0");
            }
            #[cfg(feature = "postgres")]
            Dialect::Postgres => {
                q.push(" AND position('")
                    .push(author.tag())
                    .push("' in author) > 0");
            }
        }
    }
    if let Some(since) = request.since {
        q.push(" AND at >= ").bind(since);
    }
    if let Some(until) = request.until {
        q.push(" AND at <= ").bind(until);
    }
    q.push(" AND seq <= ").bind(request.max_seq.as_i64());
    if let Some(before_seq) = request.before_seq {
        q.push(" AND seq < ").bind(before_seq.as_i64());
    }
    q.push(" ORDER BY seq DESC LIMIT ").bind(limit);

    exec.fetch_all(q)
        .await?
        .iter()
        .map(|row| MessageRow::from_db_row(row)?.into_view())
        .collect::<Result<Vec<_>, _>>()
        .map_err(StoreError::from)
}

/// Appends the Message filters and cursor bounds shared by both compound arms
/// of a history search.
fn push_history_search_tail(
    q: &mut Sql<'_>,
    request: &HistorySearchRequest,
    dialect: Dialect,
    prefix: &'static str,
) {
    if let Some(thread) = request.thread {
        q.push(" AND ")
            .push(prefix)
            .push("thread_id = ")
            .bind(thread);
    }
    if let Some(author) = request.author {
        // The tag is one of two SQL constants, never a bound value.
        match dialect {
            Dialect::Sqlite => {
                q.push(" AND instr(")
                    .push(prefix)
                    .push("author, '")
                    .push(author.tag())
                    .push("') > 0");
            }
            #[cfg(feature = "postgres")]
            Dialect::Postgres => {
                q.push(" AND position('")
                    .push(author.tag())
                    .push("' in ")
                    .push(prefix)
                    .push("author) > 0");
            }
        }
    }
    if let Some(since) = request.since {
        q.push(" AND ").push(prefix).push("at >= ").bind(since);
    }
    if let Some(until) = request.until {
        q.push(" AND ").push(prefix).push("at <= ").bind(until);
    }
    q.push(" AND ")
        .push(prefix)
        .push("seq <= ")
        .bind(request.max_seq.as_i64());
    if let Some(before_seq) = request.before_seq {
        q.push(" AND ")
            .push(prefix)
            .push("seq < ")
            .bind(before_seq.as_i64());
    }
}

pub(super) async fn read_group_thread_activity(
    exec: &mut DbExec<'_>,
    request: ThreadActivityRequest,
) -> Result<Vec<ThreadActivity>, StoreError> {
    let bound = request.max_seq.as_i64();
    let mut q = exec.sql();
    q.push(
        "WITH activity AS ( \
            SELECT thread_id, MAX(seq) AS max_seq, \
                   CAST(COALESCE(SUM(CASE WHEN message_id <> thread_id THEN 1 ELSE 0 END), 0) \
                       AS BIGINT) AS reply_count \
            FROM messages WHERE ",
    )
    .where_space()
    .push("chat_id = ")
    .bind(request.group)
    .push(" AND seq <= ")
    .bind(bound)
    .push(
        " AND thread_id IS NOT NULL \
         GROUP BY thread_id \
         ) \
         SELECT m.thread_id, m.seq, m.at, activity.reply_count \
         FROM messages m \
         JOIN activity ON activity.thread_id = m.thread_id AND activity.max_seq = m.seq \
         WHERE ",
    )
    .where_space_of("m")
    .push("m.chat_id = ")
    .bind(request.group)
    .push(" ORDER BY m.thread_id ASC");

    exec.fetch_all(q)
        .await?
        .into_iter()
        .map(|row| -> Result<ThreadActivity, StoreError> {
            Ok(ThreadActivity::from_row(
                row.col_str(0)?,
                row.col_i64(1)?,
                row.col_i64(2)?,
                row.col_i64(3)?,
            )?)
        })
        .collect()
}

fn push_history_window_base(q: &mut Sql<'_>, request: &HistoryWindowRequest) {
    q.push("SELECT ")
        .push(MESSAGE_COLUMNS)
        .push(" FROM messages WHERE ")
        .where_space()
        .push("chat_id = ")
        .bind(request.chat);
    if let Some(thread) = request.thread {
        q.push(" AND thread_id = ").bind(thread);
    }
    q.push(" AND seq <= ").bind(request.max_seq.as_i64());
}

pub(super) async fn read_conversation_window(
    exec: &mut DbExec<'_>,
    request: HistoryWindowRequest,
) -> Result<Vec<MessageView>, StoreError> {
    if request.limit == 0 {
        return Ok(Vec::new());
    }
    let limit = read_limit(Some(request.limit))?.expect("a history window limit");
    let rows = if let Some(around_seq) = request.around_seq {
        // The centre Message anchors the window: half the rows read at or
        // before it, the rest after it, so the answer stays centred even when
        // one side runs out. A one-Message window still holds the centre.
        let before_count = (request.limit / 2).max(1);
        let after_count = request.limit - before_count;
        let before_limit = read_limit(Some(before_count))?.expect("a nonzero history window half");
        let after_limit =
            read_limit(Some(after_count))?.expect("a history window half fits the limit");

        let mut before_q = exec.sql();
        push_history_window_base(&mut before_q, &request);
        before_q
            .push(" AND seq <= ")
            .bind(around_seq.as_i64())
            .push(" ORDER BY seq DESC LIMIT ")
            .bind(before_limit);
        let mut before = exec
            .fetch_all(before_q)
            .await?
            .iter()
            .map(MessageRow::from_db_row)
            .collect::<Result<Vec<_>, _>>()?;
        before.reverse();
        let mut rows = before;
        if after_count > 0 {
            let mut after_q = exec.sql();
            push_history_window_base(&mut after_q, &request);
            after_q
                .push(" AND seq > ")
                .bind(around_seq.as_i64())
                .push(" ORDER BY seq ASC LIMIT ")
                .bind(after_limit);
            let after = exec
                .fetch_all(after_q)
                .await?
                .iter()
                .map(MessageRow::from_db_row)
                .collect::<Result<Vec<_>, _>>()?;
            rows.extend(after);
        }
        rows.sort_by_key(|row| row.seq);
        rows.truncate(request.limit);
        rows
    } else if let Some(after_seq) = request.after_seq {
        let mut q = exec.sql();
        push_history_window_base(&mut q, &request);
        q.push(" AND seq > ").bind(after_seq.as_i64());
        if let Some(before_seq) = request.before_seq {
            q.push(" AND seq < ").bind(before_seq.as_i64());
        }
        q.push(" ORDER BY seq ASC LIMIT ").bind(limit);
        exec.fetch_all(q)
            .await?
            .iter()
            .map(MessageRow::from_db_row)
            .collect::<Result<Vec<_>, _>>()?
    } else {
        // The newest Messages are read newest first and reversed into the
        // ascending order every window answer uses.
        let mut q = exec.sql();
        push_history_window_base(&mut q, &request);
        if let Some(before_seq) = request.before_seq {
            q.push(" AND seq < ").bind(before_seq.as_i64());
        }
        q.push(" ORDER BY seq DESC LIMIT ").bind(limit);
        let mut rows = exec
            .fetch_all(q)
            .await?
            .iter()
            .map(MessageRow::from_db_row)
            .collect::<Result<Vec<_>, _>>()?;
        rows.reverse();
        rows
    };
    rows.into_iter()
        .map(MessageRow::into_view)
        .collect::<Result<Vec<_>, _>>()
        .map_err(StoreError::from)
}

/// The six Run usage counters and their SQL aliases, for the all-time totals.
const BOT_USAGE_TOTAL_SUMS: [(&str, &str, &str, &str); 6] = [
    ("usage_uncached_input", "t_ui", "t_ui_hi", "t_ui_lo"),
    ("usage_cache_read", "t_cr", "t_cr_hi", "t_cr_lo"),
    ("usage_cache_write", "t_cw", "t_cw_hi", "t_cw_lo"),
    ("usage_output", "t_out", "t_out_hi", "t_out_lo"),
    ("usage_reasoning", "t_rsn", "t_rsn_hi", "t_rsn_lo"),
    ("usage_web_search_requests", "t_web", "t_web_hi", "t_web_lo"),
];

/// The six Run usage counters restricted to the trailing 30 days.
const BOT_USAGE_MONTH_SUMS: [(&str, &str, &str, &str); 6] = [
    (
        "CASE WHEN started_at <= bounds.now_at AND started_at >= bounds.cut_30 THEN usage_uncached_input ELSE 0 END",
        "m_ui",
        "m_ui_hi",
        "m_ui_lo",
    ),
    (
        "CASE WHEN started_at <= bounds.now_at AND started_at >= bounds.cut_30 THEN usage_cache_read ELSE 0 END",
        "m_cr",
        "m_cr_hi",
        "m_cr_lo",
    ),
    (
        "CASE WHEN started_at <= bounds.now_at AND started_at >= bounds.cut_30 THEN usage_cache_write ELSE 0 END",
        "m_cw",
        "m_cw_hi",
        "m_cw_lo",
    ),
    (
        "CASE WHEN started_at <= bounds.now_at AND started_at >= bounds.cut_30 THEN usage_output ELSE 0 END",
        "m_out",
        "m_out_hi",
        "m_out_lo",
    ),
    (
        "CASE WHEN started_at <= bounds.now_at AND started_at >= bounds.cut_30 THEN usage_reasoning ELSE 0 END",
        "m_rsn",
        "m_rsn_hi",
        "m_rsn_lo",
    ),
    (
        "CASE WHEN started_at <= bounds.now_at AND started_at >= bounds.cut_30 THEN usage_web_search_requests ELSE 0 END",
        "m_web",
        "m_web_hi",
        "m_web_lo",
    ),
];

/// The six Run usage counters restricted to the trailing 7 days.
const BOT_USAGE_WEEK_SUMS: [(&str, &str, &str, &str); 6] = [
    (
        "CASE WHEN started_at <= bounds.now_at AND started_at >= bounds.cut_7 THEN usage_uncached_input ELSE 0 END",
        "w_ui",
        "w_ui_hi",
        "w_ui_lo",
    ),
    (
        "CASE WHEN started_at <= bounds.now_at AND started_at >= bounds.cut_7 THEN usage_cache_read ELSE 0 END",
        "w_cr",
        "w_cr_hi",
        "w_cr_lo",
    ),
    (
        "CASE WHEN started_at <= bounds.now_at AND started_at >= bounds.cut_7 THEN usage_cache_write ELSE 0 END",
        "w_cw",
        "w_cw_hi",
        "w_cw_lo",
    ),
    (
        "CASE WHEN started_at <= bounds.now_at AND started_at >= bounds.cut_7 THEN usage_output ELSE 0 END",
        "w_out",
        "w_out_hi",
        "w_out_lo",
    ),
    (
        "CASE WHEN started_at <= bounds.now_at AND started_at >= bounds.cut_7 THEN usage_reasoning ELSE 0 END",
        "w_rsn",
        "w_rsn_hi",
        "w_rsn_lo",
    ),
    (
        "CASE WHEN started_at <= bounds.now_at AND started_at >= bounds.cut_7 THEN usage_web_search_requests ELSE 0 END",
        "w_web",
        "w_web_hi",
        "w_web_lo",
    ),
];

/// The negative-usage probe shared by the legacy scan and the bounded window.
const NEGATIVE_RUN_USAGE: &str = "usage_uncached_input < 0 OR usage_cache_read < 0 \
    OR usage_cache_write < 0 OR usage_output < 0 OR usage_reasoning < 0 \
    OR usage_web_search_requests < 0";

fn decode_usage_sums(
    row: &crate::db::DbRow,
    dialect: Dialect,
    specs: &[(&str, &str, &str, &str); 6],
) -> Result<Usage, StoreError> {
    Ok(Usage {
        uncached_input: read_saturating_sum(row, dialect, specs[0].1, specs[0].2, specs[0].3)?,
        cache_read: read_saturating_sum(row, dialect, specs[1].1, specs[1].2, specs[1].3)?,
        cache_write: read_saturating_sum(row, dialect, specs[2].1, specs[2].2, specs[2].3)?,
        output: read_saturating_sum(row, dialect, specs[3].1, specs[3].2, specs[3].3)?,
        reasoning: read_saturating_sum(row, dialect, specs[4].1, specs[4].2, specs[4].3)?,
        web_search_requests: read_saturating_sum(row, dialect, specs[5].1, specs[5].2, specs[5].3)?,
    })
}

/// Aggregates Run token usage totals per Bot across all time, the trailing 30
/// days, and the trailing 7 days.
///
/// SQLite always reads the schema 69 summary tables. PostgreSQL reads them
/// only once `min_reader_version` reaches 69, so a Schema-69 Pod serving an
/// Expand-only database keeps the legacy all-time scan; the gate is read in
/// the same transaction as the aggregation.
pub(super) async fn read_bot_usages(
    exec: &mut DbExec<'_>,
    bot: Option<Id>,
    now: Timestamp,
) -> Result<HashMap<Id, BotUsage>, StoreError> {
    if crate::store::usage_totals_readable(exec).await? {
        read_bot_usages_from_totals(exec, bot, now).await
    } else {
        read_bot_usages_legacy(exec, bot, now).await
    }
}

/// The schema 69 fast path: all-time totals and `since` from
/// `bot_usage_totals`, plus the bounded trailing-30-day `runs` window for the
/// week/month windows.
async fn read_bot_usages_from_totals(
    exec: &mut DbExec<'_>,
    bot: Option<Id>,
    now: Timestamp,
) -> Result<HashMap<Id, BotUsage>, StoreError> {
    const DAY_MICROS: i64 = 24 * 60 * 60 * 1_000_000;
    let now_micros = now.as_microseconds();
    let thirty_days = now_micros.saturating_sub(30 * DAY_MICROS);
    let seven_days = now_micros.saturating_sub(7 * DAY_MICROS);
    let dialect = exec.dialect();

    // All-time totals: one row per Bot (O(Bots)).
    let mut totals_q = exec.sql();
    totals_q
        .push(
            "SELECT bot_id, since_started_at, uncached_input_hi, uncached_input_lo, \
             cache_read_hi, cache_read_lo, cache_write_hi, cache_write_lo, \
             output_hi, output_lo, reasoning_hi, reasoning_lo, \
             web_search_requests_hi, web_search_requests_lo \
             FROM bot_usage_totals WHERE ",
        )
        .where_space()
        .push("1 = 1");
    if let Some(bot) = bot {
        totals_q.push(" AND bot_id = ").bind(bot);
    }
    let mut usages = HashMap::new();
    for row in exec.fetch_all(totals_q).await? {
        let bot_id = row
            .get_str("bot_id")?
            .parse::<Id>()
            .map_err(|_| corrupt("invalid bot_id in bot_usage_totals"))?;
        let since = Timestamp::from_microseconds(row.get_i64("since_started_at")?)
            .ok_or_else(|| corrupt("invalid since_started_at in bot_usage_totals"))?;
        usages.insert(
            bot_id,
            BotUsage {
                total: crate::store::read_split_usage_totals(&row)?,
                since: Some(since),
                ..BotUsage::default()
            },
        );
    }

    // Bounded window: only Runs started in the trailing 30 days can land in
    // the month or week windows; the `runs_started_at` / `runs_bot_started`
    // indexes serve it without an all-time scan.
    let mut q = exec.sql();
    q.push("WITH bounds(now_at, cut_30, cut_7) AS (SELECT CAST(")
        .bind(now_micros)
        .push(" AS BIGINT), CAST(")
        .bind(thirty_days)
        .push(" AS BIGINT), CAST(")
        .bind(seven_days)
        .push(
            " AS BIGINT)) SELECT bot_id, MIN(started_at) AS min_started_30, \
             CAST(COALESCE(MAX(CASE WHEN ",
        )
        .push(NEGATIVE_RUN_USAGE)
        .push(" THEN 1 ELSE 0 END), 0) AS BIGINT) AS has_negative");
    for &(expr, pg, hi, lo) in BOT_USAGE_MONTH_SUMS
        .iter()
        .chain(BOT_USAGE_WEEK_SUMS.iter())
    {
        push_saturating_sum(&mut q, dialect, expr, pg, hi, lo);
    }
    q.push(" FROM runs CROSS JOIN bounds WHERE ")
        .where_space()
        .push(
            "started_at IS NOT NULL AND started_at <= bounds.now_at \
             AND started_at >= bounds.cut_30",
        );
    if let Some(bot) = bot {
        q.push(" AND bot_id = ").bind(bot);
    }
    q.push(" GROUP BY bot_id");
    for row in exec.fetch_all(q).await? {
        let bot_id = row
            .get_str("bot_id")?
            .parse::<Id>()
            .map_err(|_| corrupt("invalid bot_id in runs"))?;
        if row.get_i64("has_negative")? != 0 {
            return Err(corrupt("negative usage count in runs"));
        }
        let month = decode_usage_sums(&row, dialect, &BOT_USAGE_MONTH_SUMS)?;
        let week = decode_usage_sums(&row, dialect, &BOT_USAGE_WEEK_SUMS)?;
        if let Some(usage) = usages.get_mut(&bot_id) {
            usage.last_30_days = month;
            usage.last_7_days = week;
        } else {
            // A Bot with window Runs but no summary row predates the schema 69
            // backfill (or the summary is being repaired); the bounded window
            // is the best exact evidence available.
            let since = Timestamp::from_microseconds(row.get_i64("min_started_30")?)
                .ok_or_else(|| corrupt("invalid min started_at in runs"))?;
            usages.insert(
                bot_id,
                BotUsage {
                    total: month,
                    last_30_days: month,
                    last_7_days: week,
                    since: Some(since),
                    ..BotUsage::default()
                },
            );
        }
    }
    Ok(usages)
}

/// The pre-schema-69 aggregate: one all-time scan of started `runs`, with
/// split-safe saturating sums over all time, the trailing 30 days, and the
/// trailing 7 days.
async fn read_bot_usages_legacy(
    exec: &mut DbExec<'_>,
    bot: Option<Id>,
    now: Timestamp,
) -> Result<HashMap<Id, BotUsage>, StoreError> {
    const DAY_MICROS: i64 = 24 * 60 * 60 * 1_000_000;
    let now_micros = now.as_microseconds();
    let thirty_days = now_micros.saturating_sub(30 * DAY_MICROS);
    let seven_days = now_micros.saturating_sub(7 * DAY_MICROS);
    let dialect = exec.dialect();
    let mut q = exec.sql();
    q.push("WITH bounds(now_at, cut_30, cut_7) AS (SELECT CAST(")
        .bind(now_micros)
        .push(" AS BIGINT), CAST(")
        .bind(thirty_days)
        .push(" AS BIGINT), CAST(")
        .bind(seven_days)
        .push(
            " AS BIGINT)) SELECT bot_id, MIN(started_at) AS min_started, MAX(started_at) AS max_started, \
             CAST(COALESCE(MAX(CASE WHEN ",
        )
        .push(NEGATIVE_RUN_USAGE)
        .push(
            " THEN 1 ELSE 0 END), 0) AS BIGINT) AS has_negative",
        );
    for &(expr, pg, hi, lo) in BOT_USAGE_TOTAL_SUMS
        .iter()
        .chain(BOT_USAGE_MONTH_SUMS.iter())
        .chain(BOT_USAGE_WEEK_SUMS.iter())
    {
        push_saturating_sum(&mut q, dialect, expr, pg, hi, lo);
    }
    q.push(" FROM runs CROSS JOIN bounds WHERE ")
        .where_space()
        .push("started_at IS NOT NULL");
    if let Some(bot) = bot {
        q.push(" AND bot_id = ").bind(bot);
    }
    q.push(" GROUP BY bot_id");

    let mut usages = HashMap::new();
    for row in exec.fetch_all(q).await? {
        let bot_id = row
            .get_str("bot_id")?
            .parse::<Id>()
            .map_err(|_| corrupt("invalid bot_id in runs"))?;
        if row.get_i64("has_negative")? != 0 {
            return Err(corrupt("negative usage count in runs"));
        }
        let min_started = Timestamp::from_microseconds(row.get_i64("min_started")?)
            .ok_or_else(|| corrupt("invalid min started_at in runs"))?;
        let _max_started = Timestamp::from_microseconds(row.get_i64("max_started")?)
            .ok_or_else(|| corrupt("invalid max started_at in runs"))?;
        usages.insert(
            bot_id,
            BotUsage {
                total: decode_usage_sums(&row, dialect, &BOT_USAGE_TOTAL_SUMS)?,
                last_30_days: decode_usage_sums(&row, dialect, &BOT_USAGE_MONTH_SUMS)?,
                last_7_days: decode_usage_sums(&row, dialect, &BOT_USAGE_WEEK_SUMS)?,
                since: Some(min_started),
                ..BotUsage::default()
            },
        );
    }
    Ok(usages)
}
