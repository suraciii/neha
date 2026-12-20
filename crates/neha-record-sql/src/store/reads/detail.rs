//! Focused row reads for one Thread, its Files, Compactions, Questions,
//! Approvals, and the Bot's affected Groups.

use super::*;

pub(super) async fn read_thread(
    exec: &mut DbExec<'_>,
    group: Option<Id>,
    thread: Id,
) -> Result<Option<ThreadView>, StoreError> {
    let mut q = exec.sql();
    q.push("SELECT ")
        .push(THREAD_COLUMNS)
        .push(" FROM threads WHERE ")
        .where_space();
    if let Some(group) = group {
        q.push("group_id = ").bind(group).push(" AND ");
    }
    q.push("thread_id = ").bind(thread).push(" LIMIT 1");
    exec.fetch_optional(q)
        .await?
        .as_ref()
        .map(|row| Ok(ThreadRow::from_db_row(row)?.into_snapshot()?.thread))
        .transpose()
}

pub(super) async fn read_files_in_scope(
    exec: &mut DbExec<'_>,
    chat: Id,
    file_ids: Vec<Id>,
) -> Result<HashMap<Id, FileView>, StoreError> {
    let mut files = HashMap::new();
    let ids = sorted_unique_ids(file_ids);
    for chunk in batch_chunks(exec.dialect(), &ids) {
        let id_strs = id_strings(chunk);
        let mut q = exec.sql();
        q.push("SELECT ")
            .push(FILE_COLUMNS)
            .push(" FROM file_scopes WHERE ")
            .where_space()
            .push("chat_id = ")
            .bind(chat)
            .push(" AND file_id ")
            .in_strings(&id_strs);
        for row in exec.fetch_all(q).await? {
            let view = FileRow::from_db_row(&row)?.into_view()?;
            files.insert(view.id, view);
        }
    }
    Ok(files)
}

pub(super) async fn read_compaction(
    exec: &mut DbExec<'_>,
    chat: Id,
    thread: Option<Id>,
    bot: Id,
) -> Result<Option<CompactionView>, StoreError> {
    let thread_key = thread.map(|id| id.to_string()).unwrap_or_default();
    let mut q = exec.sql();
    q.push(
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
    .push(" LIMIT 1");
    exec.fetch_optional(q)
        .await?
        .as_ref()
        .map(|row| CompactionRow::from_db_row(row)?.into_view())
        .transpose()
        .map_err(StoreError::from)
}

pub(super) async fn read_questions_in(
    exec: &mut DbExec<'_>,
    chat: Id,
    limit: Option<usize>,
) -> Result<Vec<QuestionView>, StoreError> {
    let limit =
        i64::try_from(history_list_limit(limit)).map_err(|_| corrupt("question list limit"))?;
    let mut latest_q = exec.sql();
    latest_q
        .push("SELECT ")
        .push(QUESTION_COLUMNS)
        .push(" FROM questions WHERE ")
        .where_space()
        .push("chat_id = ")
        .bind(chat)
        .push(" ORDER BY seq DESC LIMIT ")
        .bind(limit);
    let mut rows = exec.fetch_all(latest_q).await?;
    rows.reverse();

    // An active card is never truncated, even when it is older than the newest
    // page of answered or expired Questions.
    let mut pending_q = exec.sql();
    pending_q
        .push("SELECT ")
        .push(QUESTION_COLUMNS)
        .push(" FROM questions")
        .indexed_by("questions_pending")
        .push(" WHERE ")
        .where_space()
        .push("chat_id = ")
        .bind(chat)
        .push(" AND decision_json IS NULL AND expired = 0 AND closed = 0 ORDER BY seq ASC");
    let pending = exec.fetch_all(pending_q).await?;

    let mut seen = HashSet::new();
    let mut questions = Vec::with_capacity(rows.len() + pending.len());
    for row in rows.iter().chain(pending.iter()) {
        let view = QuestionReadRow::from_db_row(row)?.into_view()?;
        if seen.insert(view.question) {
            questions.push(view);
        }
    }
    questions.sort_by_key(|view| view.seq.as_i64());
    Ok(questions)
}

pub(super) async fn read_question(
    exec: &mut DbExec<'_>,
    question: Id,
) -> Result<Option<QuestionView>, StoreError> {
    let mut q = exec.sql();
    q.push("SELECT ")
        .push(QUESTION_COLUMNS)
        .push(" FROM questions WHERE ")
        .where_space()
        .push("question_id = ")
        .bind(question)
        .push(" LIMIT 1");
    exec.fetch_optional(q)
        .await?
        .as_ref()
        .map(|row| QuestionReadRow::from_db_row(row)?.into_view())
        .transpose()
        .map_err(StoreError::from)
}

pub(super) fn decode_approval_card(json: &str) -> Result<ApprovalView, StoreError> {
    let dto: ApprovalCardDto = serde_json::from_str(json)
        .map_err(|error| corrupt(format!("invalid approval card json: {error}")))?;
    Ok(ApprovalView::from(dto))
}

pub(super) async fn read_waiting_dependents(
    exec: &mut DbExec<'_>,
    group: Id,
    completed_task: Id,
) -> Result<Vec<TaskView>, StoreError> {
    let need_source = match exec.dialect() {
        Dialect::Sqlite => "json_each(d.needs_json) AS need",
        #[cfg(feature = "postgres")]
        Dialect::Postgres => "json_array_elements_text(d.needs_json::json) AS need(value)",
    };
    let mut q = exec.sql();
    q.push("SELECT ")
        .push(TASK_COLUMNS)
        .push(" FROM tasks AS d WHERE ")
        .where_space_of("d")
        .push("d.group_id = ")
        .bind(group)
        .push(" AND d.state = 'waiting' AND EXISTS (SELECT 1 FROM ")
        .push(need_source)
        .push(" WHERE need.value = ")
        .bind(completed_task)
        .push(") ORDER BY d.task_id ASC");
    exec.fetch_all(q)
        .await?
        .iter()
        .map(|row| TaskRow::from_db_row(row)?.into_view())
        .collect::<Result<Vec<_>, _>>()
        .map_err(StoreError::from)
}

pub(super) async fn read_approval(
    exec: &mut DbExec<'_>,
    approval: Id,
) -> Result<Option<ApprovalView>, StoreError> {
    let mut q = exec.sql();
    q.push("SELECT card_json FROM approvals WHERE ")
        .where_space()
        .push("approval_id = ")
        .bind(approval)
        .push(" LIMIT 1");
    exec.fetch_opt_str(q)
        .await?
        .map(|json| decode_approval_card(&json))
        .transpose()
}

pub(super) async fn read_bot_affected_groups(
    exec: &mut DbExec<'_>,
    bot: Id,
) -> Result<Vec<Id>, StoreError> {
    let bot_id = bot.to_string();
    let author = serde_json::to_string(&Author::Bot(bot))
        .map_err(|error| corrupt(format!("invalid bot author json: {error}")))?;
    let mut groups = BTreeSet::new();

    let mut activity_q = exec.sql();
    activity_q
        .push("SELECT DISTINCT group_id FROM group_bot_activity WHERE ")
        .where_space()
        .push("bot_id = ")
        .bind(&bot_id);
    for row in exec.fetch_all(activity_q).await? {
        groups.insert(required_id(row.col_str(0)?)?);
    }

    let mut msg_q = exec.sql();
    msg_q
        .push("SELECT DISTINCT chat_id FROM messages WHERE ")
        .where_space()
        .push("bot_id IS NOT NULL AND bot_id = ")
        .bind(&bot_id);
    for row in exec.fetch_all(msg_q).await? {
        groups.insert(required_id(row.col_str(0)?)?);
    }

    let mut handoff_q = exec.sql();
    handoff_q
        .push("SELECT DISTINCT chat_id FROM messages WHERE ")
        .where_space()
        .push("handoff_json IS NOT NULL AND EXISTS (SELECT 1 FROM ");
    match exec.dialect() {
        Dialect::Sqlite => {
            handoff_q
                .push(
                    "json_each(messages.handoff_json, '$.path') AS handoff \
                       WHERE handoff.value = ",
                )
                .bind(&bot_id)
                .push(")");
        }
        #[cfg(feature = "postgres")]
        Dialect::Postgres => {
            handoff_q
                .push(
                    "jsonb_array_elements_text(messages.handoff_json::jsonb -> 'path') \
                       AS handoff(value) WHERE handoff.value = ",
                )
                .bind(&bot_id)
                .push(")");
        }
    }
    for row in exec.fetch_all(handoff_q).await? {
        groups.insert(required_id(row.col_str(0)?)?);
    }

    let mut file_q = exec.sql();
    file_q
        .push("SELECT DISTINCT chat_id FROM file_scopes WHERE ")
        .where_space()
        .push("author = ")
        .bind(&author);
    for row in exec.fetch_all(file_q).await? {
        groups.insert(required_id(row.col_str(0)?)?);
    }

    Ok(groups.into_iter().collect())
}
