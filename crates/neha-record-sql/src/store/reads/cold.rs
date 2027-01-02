//! Commit-batch cold reads: the projection watermark check and the
//! canonical historical rows one batch names up front.

use super::*;

/// The internal error of one cold read before it becomes a [`ColdReadError`].
enum ColdReadFailure {
    Sql(SqlError),
    ColdRead(ColdReadError),
}

impl From<sqlx::Error> for ColdReadFailure {
    fn from(error: sqlx::Error) -> Self {
        Self::Sql(SqlError::from(error))
    }
}

impl From<SqlError> for ColdReadFailure {
    fn from(error: SqlError) -> Self {
        Self::Sql(error)
    }
}

impl From<neha_record::store_error::StoreError> for ColdReadFailure {
    fn from(error: neha_record::store_error::StoreError) -> Self {
        Self::Sql(SqlError::from(error))
    }
}

impl From<ColdReadError> for ColdReadFailure {
    fn from(error: ColdReadError) -> Self {
        Self::ColdRead(error)
    }
}

impl From<ColdReadFailure> for ColdReadError {
    fn from(error: ColdReadFailure) -> Self {
        match error {
            ColdReadFailure::Sql(error) => Self::Store(error.into()),
            ColdReadFailure::ColdRead(error) => error,
        }
    }
}

/// Reads one commit batch's cold historical rows, cascade Run scopes, and
/// watermark inside the caller's repeatable-read snapshot transaction.
pub async fn read_cold(
    exec: &mut DbExec<'_>,
    request: ColdReadRequest,
) -> Result<ColdReadBatch, ColdReadError> {
    read_cold_inner(exec, request)
        .await
        .map_err(ColdReadError::from)
}

/// Reads one batch's cold historical rows without comparing the snapshot
/// watermark with the caller's expected cursor.
///
/// Reserved for exclusive write-locked offline projection rebuild loops, which
/// write their own batches and keep Hot state to active Runs and pending or
/// active-Run Questions between pages.
pub async fn read_cold_unchecked(
    exec: &mut DbExec<'_>,
    request: ColdReadRequest,
) -> Result<ColdReadBatch, StoreError> {
    let watermark = request.expected_seq;
    if !request.needs_cold_read() {
        return Ok(ColdReadBatch::empty_for_request(watermark, request));
    }
    read_cold_rows(exec, request, watermark).await
}

async fn read_cold_inner(
    exec: &mut DbExec<'_>,
    request: ColdReadRequest,
) -> Result<ColdReadBatch, ColdReadFailure> {
    let expected_seq = request.expected_seq;
    let watermark = crate::store::auxiliary::read_last_seq(exec)
        .await
        .map_err(ColdReadFailure::from)?;
    if watermark != expected_seq {
        return Ok(ColdReadBatch::stale(watermark, request.read_set));
    }
    read_cold_rows(exec, request, watermark)
        .await
        .map_err(ColdReadFailure::from)
}

async fn read_cold_rows(
    exec: &mut DbExec<'_>,
    mut request: ColdReadRequest,
    watermark: Seq,
) -> Result<ColdReadBatch, StoreError> {
    let mut files: HashMap<(Id, Id), FileView> = HashMap::new();
    let pairs = requested_pairs(&request);
    for chunk in pairs.chunks(COLD_READ_PAIR_CHUNK) {
        let mut q = exec.sql();
        q.non_persistent()
            .push("SELECT ")
            .push(FILE_COLUMNS)
            .push(" FROM file_scopes WHERE ")
            .where_space()
            .push("(chat_id, file_id) IN (");
        for (index, (file, chat)) in chunk.iter().enumerate() {
            if index > 0 {
                q.push(", ");
            }
            q.push("(").bind(*chat).push(", ").bind(*file).push(")");
        }
        q.push(")");
        for row in exec.fetch_all(q).await? {
            let file = FileRow::from_db_row(&row)?.into_view()?;
            files.insert((file.id, file.chat), file);
        }
    }
    let scopes: Vec<Id> = request.file_scopes.iter().copied().collect();
    for chunk in scopes.chunks(COLD_READ_CHUNK) {
        let chat_ids = id_strings(chunk);
        let mut q = exec.sql();
        q.push("SELECT ")
            .push(FILE_COLUMNS)
            .push(" FROM file_scopes WHERE ")
            .where_space()
            .push("chat_id ")
            .in_strings(&chat_ids)
            .push(" ORDER BY seq ASC, file_id ASC");
        for row in exec.fetch_all(q).await? {
            let file = FileRow::from_db_row(&row)?.into_view()?;
            files.insert((file.id, file.chat), file);
        }
    }

    // The same snapshot names the Runs each cascade scope deletes, and which
    // of them are still active, with the predicate the projection and entity
    // writers apply.
    let mut run_ids: BTreeMap<RunScope, BTreeSet<Id>> = BTreeMap::new();
    let mut active_run_ids: BTreeMap<RunScope, BTreeSet<Id>> = BTreeMap::new();
    for scope in &request.run_scopes {
        let mut ids = BTreeSet::new();
        let mut active = BTreeSet::new();
        let chats: &[Id] = match scope {
            RunScope::Bot { bot, chats } => {
                let mut q = exec.sql();
                q.push("SELECT run_id, (status IN (")
                    .push(ACTIVE_RUN_STATUSES)
                    .push(")) AS active FROM runs WHERE ")
                    .where_space()
                    .push("bot_id = ")
                    .bind(*bot);
                for row in exec.fetch_all(q).await? {
                    let run = required_id(row.get_str("run_id")?)?;
                    if row.get_bool("active")? {
                        active.insert(run);
                    }
                    ids.insert(run);
                }
                chats
            }
            RunScope::Chats(chats) => chats,
        };
        for chunk in chats.chunks(COLD_READ_CHUNK) {
            let chat_ids = id_strings(chunk);
            let mut q = exec.sql();
            q.push("SELECT run_id FROM runs WHERE ")
                .where_space()
                .push("chat_id ")
                .in_strings(&chat_ids);
            for row in exec.fetch_all(q).await? {
                ids.insert(required_id(row.get_str("run_id")?)?);
            }
        }
        run_ids.entry(scope.clone()).or_default().extend(ids);
        if matches!(scope, RunScope::Bot { .. }) {
            active_run_ids
                .entry(scope.clone())
                .or_default()
                .extend(active);
        }
    }

    // Load requested Vault requests first so their Run IDs chase into
    // `all_sql_runs` inside the same snapshot.
    let mut vault_requests: HashMap<Id, VaultRequestView> = HashMap::new();
    let mut all_sql_runs = request.sql_runs.clone();
    let vault_req_list: Vec<Id> = request.sql_vault_requests.iter().copied().collect();
    for chunk in vault_req_list.chunks(COLD_READ_CHUNK) {
        let ids = id_strings(chunk);
        let mut q = exec.sql();
        q.push("SELECT ")
            .push(VAULT_REQUEST_COLUMNS)
            .push(" FROM vault_requests WHERE ")
            .where_space()
            .push("request_id ")
            .in_strings(&ids);
        for row in exec.fetch_all(q).await? {
            let view = VaultRequestRow::from_db_row(&row)?.into_view()?;
            request.read_set.insert_vault_request(view.request);
            request.read_set.insert_terminal_run(view.run);
            all_sql_runs.insert(view.run);
            vault_requests.insert(view.request, view);
        }
    }
    for (run_id, step, call_id) in &request.sql_vault_requests_by_call {
        let mut q = exec.sql();
        q.push("SELECT ")
            .push(VAULT_REQUEST_COLUMNS)
            .push(" FROM vault_requests")
            .indexed_by("vault_requests_run_call")
            .push(" WHERE ")
            .where_space()
            .push("run_id = ")
            .bind(*run_id)
            .push(" AND step = ")
            .bind(i64::from(*step))
            .push(" AND call_id = ")
            .bind(call_id.as_str());
        for row in exec.fetch_all(q).await? {
            let view = VaultRequestRow::from_db_row(&row)?.into_view()?;
            request.read_set.insert_vault_request(view.request);
            request.read_set.insert_terminal_run(view.run);
            all_sql_runs.insert(view.run);
            vault_requests.insert(view.request, view);
        }
    }

    // Load requested terminal Runs (and every Run a chase needs) in the same
    // repeatable-read snapshot. Replay and catch-up may legally chase an
    // active Run's anchor Message, Automation, or steer Message, so resolve
    // those chases before dropping active Runs from the terminal snapshot.
    all_sql_runs.extend(request.chase_run_messages.iter().copied());
    all_sql_runs.extend(request.chase_run_automation.iter().copied());
    all_sql_runs.extend(request.chase_steer_messages.iter().map(|(run, _)| *run));
    let mut runs: HashMap<Id, RunView> = HashMap::new();
    let run_id_list: Vec<Id> = all_sql_runs.into_iter().collect();
    for chunk in run_id_list.chunks(COLD_READ_CHUNK) {
        let ids = id_strings(chunk);
        let mut q = exec.sql();
        q.push("SELECT ")
            .push(RUN_DETAIL_COLUMNS)
            .push(" FROM runs WHERE ")
            .where_space()
            .push("run_id ")
            .in_strings(&ids);
        for row in exec.fetch_all(q).await? {
            let view = RunRow::from_db_row(&row)?.into_view()?;
            runs.insert(view.id, view);
        }
    }

    let mut message_pairs = request.sql_messages.clone();
    let mut automation_firing_runs = request.sql_automation_firing_runs.clone();
    let mut group_threads_to_load = request.sql_group_threads.clone();
    let mut chase_group_thread_messages = request.chase_group_thread_messages.clone();
    for run_id in &request.chase_run_messages {
        if let Some(run) = runs.get(run_id) {
            message_pairs.insert((run.message, run.chat));
            request.read_set.insert_message(run.message, run.chat);
            if let Some(thread) = run.thread_id {
                group_threads_to_load.insert((run.chat, thread));
                request.read_set.insert_group_thread(run.chat, thread);
            }
            chase_group_thread_messages.insert((run.chat, run.message));
        }
    }
    for run_id in &request.chase_run_automation {
        if let Some(run) = runs.get(run_id)
            && let Some(work) = run.automation
        {
            automation_firing_runs.insert((work, run.id));
            request.read_set.insert_automation_firings(work);
        }
    }
    for (run_id, msg_id) in &request.chase_steer_messages {
        if let Some(run) = runs.get(run_id) {
            message_pairs.insert((*msg_id, run.chat));
            request.read_set.insert_message(*msg_id, run.chat);
        }
    }

    // Active Runs are Hot state and never part of the terminal Run snapshot,
    // even when a Vault request or a message chase named them. Filter them
    // before loading actions so only terminal Runs pay for their actions.
    runs.retain(|_, run| !run.status.is_active());
    for run_id in runs.keys() {
        request.read_set.insert_terminal_run(*run_id);
    }
    if !runs.is_empty() {
        let found_runs: Vec<Id> = runs.keys().copied().collect();
        for chunk in found_runs.chunks(COLD_READ_CHUNK) {
            let ids = id_strings(chunk);
            let mut q = exec.sql();
            q.push("SELECT ")
                .push(ACTION_COLUMNS)
                .push(" FROM run_actions WHERE ")
                .where_space()
                .push("run_id ")
                .in_strings(&ids)
                .push(" ORDER BY step ASC, seq ASC, action_id ASC");
            for row in exec.fetch_all(q).await? {
                let action_row = ActionRow::from_db_row(&row)?;
                let run_id = required_id(action_row.run_id.clone())?;
                let action = action_row.into_view()?;
                if let Some(run) = runs.get_mut(&run_id)
                    && !run.actions.iter().any(|existing| existing.id == action.id)
                {
                    run.actions.push(action);
                }
            }
        }
    }

    // Load requested Messages by (chat, message_id) and (chat, up_to_seq)
    // directly from `messages`.
    let mut messages_by_key: HashMap<(Id, Seq), MessageView> = HashMap::new();
    let msg_pair_list: Vec<(Id, Id)> = message_pairs.iter().copied().collect();
    for chunk in msg_pair_list.chunks(COLD_READ_PAIR_CHUNK) {
        let mut q = exec.sql();
        q.non_persistent()
            .push("SELECT ")
            .push(MESSAGE_COLUMNS)
            .push(" FROM messages WHERE ")
            .where_space()
            .push("(chat_id, message_id) IN (");
        for (index, (msg, chat)) in chunk.iter().enumerate() {
            if index > 0 {
                q.push(", ");
            }
            q.push("(").bind(*chat).push(", ").bind(*msg).push(")");
        }
        q.push(")");
        for row in exec.fetch_all(q).await? {
            let view = MessageRow::from_db_row(&row)?.into_view()?;
            messages_by_key.insert((view.id, view.seq), view);
        }
    }
    let cursor_list: Vec<(Id, Seq)> = request.message_cursors.iter().copied().collect();
    for chunk in cursor_list.chunks(COLD_READ_PAIR_CHUNK) {
        let mut q = exec.sql();
        q.non_persistent()
            .push("SELECT ")
            .push(MESSAGE_COLUMNS)
            .push(" FROM messages WHERE ")
            .where_space()
            .push("(chat_id, seq) IN (");
        for (index, (chat, seq)) in chunk.iter().enumerate() {
            if index > 0 {
                q.push(", ");
            }
            q.push("(")
                .bind(*chat)
                .push(", ")
                .bind(seq.as_i64())
                .push(")");
        }
        q.push(")");
        for row in exec.fetch_all(q).await? {
            let view = MessageRow::from_db_row(&row)?.into_view()?;
            messages_by_key.insert((view.id, view.seq), view);
        }
    }
    for (group, msg_id) in &chase_group_thread_messages {
        if let Some(thread_id) = messages_by_key
            .values()
            .filter(|message| message.id == *msg_id && message.chat == *group)
            .min_by_key(|message| message.seq)
            .map(|message| message.thread_id.unwrap_or(message.id))
        {
            group_threads_to_load.insert((*group, thread_id));
            request.read_set.insert_group_thread(*group, thread_id);
        }
    }
    let messages = MessageLog::from_cold_read(
        messages_by_key.into_values(),
        request.message_cursors.iter().copied(),
    );

    // Load requested Pages + immutable versions.
    let mut pages: HashMap<Id, PageRecord> = HashMap::new();
    let page_list: Vec<Id> = request.sql_pages.iter().copied().collect();
    for chunk in page_list.chunks(COLD_READ_CHUNK) {
        let ids = id_strings(chunk);
        let mut q = exec.sql();
        q.push("SELECT ")
            .push(PAGE_COLUMNS)
            .push(" FROM pages WHERE ")
            .where_space()
            .push("page_id ")
            .in_strings(&ids);
        for row in exec.fetch_all(q).await? {
            let view = PageRow::from_db_row(&row)?.into_view()?;
            pages.insert(
                view.id,
                PageRecord {
                    view,
                    versions: HashMap::new(),
                },
            );
        }
    }
    if !pages.is_empty() {
        let found_pages: Vec<Id> = pages.keys().copied().collect();
        for chunk in found_pages.chunks(COLD_READ_CHUNK) {
            let ids = id_strings(chunk);
            let mut q = exec.sql();
            q.push("SELECT ")
                .push(PAGE_VERSION_COLUMNS)
                .push(" FROM page_versions WHERE ")
                .where_space()
                .push("page_id ")
                .in_strings(&ids);
            for row in exec.fetch_all(q).await? {
                let (page_id, version) = PageVersionReadRow::from_db_row(&row)?.into_version()?;
                if let Some(record) = pages.get_mut(&page_id) {
                    record.versions.insert(version.version, version);
                }
            }
        }
    }
    let owner_list: Vec<Id> = request.page_owner_scopes.iter().copied().collect();
    for chunk in owner_list.chunks(COLD_READ_CHUNK) {
        let ids = id_strings(chunk);
        let mut q = exec.sql();
        q.push("SELECT ")
            .push(PAGE_COLUMNS)
            .push(" FROM pages WHERE ")
            .where_space()
            .push("owner_id ")
            .in_strings(&ids);
        for row in exec.fetch_all(q).await? {
            let view = PageRow::from_db_row(&row)?.into_view()?;
            pages.entry(view.id).or_insert(PageRecord {
                view,
                versions: HashMap::new(),
            });
        }
    }
    // The Pages a deleted Bot hosts are read as one snapshot so its cascade
    // removes the writable ones and keeps its read-only archives.
    let bot_list: Vec<Id> = request.sql_pages_by_bot.iter().copied().collect();
    for chunk in bot_list.chunks(COLD_READ_CHUNK) {
        let ids = id_strings(chunk);
        let mut q = exec.sql();
        q.push("SELECT ")
            .push(PAGE_COLUMNS)
            .push(" FROM pages WHERE ")
            .where_space()
            .push("bot_id ")
            .in_strings(&ids);
        for row in exec.fetch_all(q).await? {
            let view = PageRow::from_db_row(&row)?.into_view()?;
            pages.entry(view.id).or_insert(PageRecord {
                view,
                versions: HashMap::new(),
            });
        }
    }
    // Every loaded Page carries its derived ACL; Page bodies and versions
    // cannot change separately from the ACL facts.
    let page_acls: HashMap<Id, PageAcl> = pages
        .iter()
        .map(|(id, record)| {
            (
                *id,
                PageAcl {
                    owner: record.view.owner,
                    access: record.view.access.clone(),
                    source_chat: record.view.chat,
                    bot: record.view.bot,
                    read_only: record.view.read_only,
                },
            )
        })
        .collect();
    for page in pages.keys() {
        request.read_set.insert_page(*page);
        request.read_set.insert_page_acl(*page);
    }

    // Load requested Approvals.
    let mut approvals: HashMap<Id, ApprovalView> = HashMap::new();
    let approval_list: Vec<Id> = request.sql_approvals.iter().copied().collect();
    for chunk in approval_list.chunks(COLD_READ_CHUNK) {
        let ids = id_strings(chunk);
        let mut q = exec.sql();
        q.push("SELECT card_json FROM approvals WHERE ")
            .where_space()
            .push("approval_id ")
            .in_strings(&ids);
        for row in exec.fetch_all(q).await? {
            let view = decode_approval_card(&row.col_str(0)?)?;
            request.read_set.insert_approval(view.approval);
            approvals.insert(view.approval, view);
        }
    }

    // Load requested Memories.
    let mut memories: HashMap<Id, MemoryView> = HashMap::new();
    let memory_list: Vec<Id> = request.sql_memories.iter().copied().collect();
    for chunk in memory_list.chunks(COLD_READ_CHUNK) {
        let ids = id_strings(chunk);
        let mut q = exec.sql();
        q.push("SELECT ")
            .push(MEMORY_COLUMNS)
            .push(" FROM memories WHERE ")
            .where_space()
            .push("memory_id ")
            .in_strings(&ids);
        for row in exec.fetch_all(q).await? {
            let view = MemoryRow::from_db_row(&row)?.into_view()?;
            memories.insert(view.memory, view);
        }
    }

    // Load requested Tasks, active-run-bound Tasks, dependency closures, and
    // 1-hop `Waiting` unlock dependents (+ their direct `needs`).
    let mut tasks: BTreeMap<Id, TaskView> = BTreeMap::new();
    let mut initial_task_ids: BTreeSet<Id> = request.sql_tasks.clone();
    initial_task_ids.extend(request.chase_task_needs_direct.iter().copied());
    initial_task_ids.extend(request.chase_task_needs_transitive.iter().copied());
    initial_task_ids.extend(request.chase_task_unlocks.iter().copied());
    let initial_task_list: Vec<Id> = initial_task_ids.into_iter().collect();
    for chunk in initial_task_list.chunks(COLD_READ_CHUNK) {
        let ids = id_strings(chunk);
        let mut q = exec.sql();
        q.push("SELECT ")
            .push(TASK_COLUMNS)
            .push(" FROM tasks WHERE ")
            .where_space()
            .push("task_id ")
            .in_strings(&ids);
        for row in exec.fetch_all(q).await? {
            let view = TaskRow::from_db_row(&row)?.into_view_with_history()?;
            tasks.insert(view.task, view);
        }
    }
    // Load the Tasks bound to requested Active Runs (`active_run_id = run`),
    // for the N-1 expiry replay compatibility rule. The Tasks map
    // deduplicates by Task ID against the explicit initial loads above.
    let active_run_list: Vec<Id> = request.sql_tasks_by_active_run.iter().copied().collect();
    for chunk in active_run_list.chunks(COLD_READ_CHUNK) {
        let ids = id_strings(chunk);
        let mut q = exec.sql();
        q.push("SELECT ")
            .push(TASK_COLUMNS)
            .push(" FROM tasks WHERE ")
            .where_space()
            .push("active_run_id ")
            .in_strings(&ids);
        for row in exec.fetch_all(q).await? {
            let view = TaskRow::from_db_row(&row)?.into_view_with_history()?;
            tasks.insert(view.task, view);
        }
    }
    // Load the Tasks bound to requested `(group, thread)` pairs, so a
    // `ThreadArchived` event can mirror its archive state onto the Task and a
    // human `PlanUpdated` clear can refuse a Task-bound Thread in the same
    // transaction.
    let task_thread_pairs: Vec<(Id, Id)> = request.sql_tasks_by_threads.iter().copied().collect();
    for chunk in task_thread_pairs.chunks(COLD_READ_PAIR_CHUNK) {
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
            let view = TaskRow::from_db_row(&row)?.into_view_with_history()?;
            tasks.insert(view.task, view);
        }
    }
    let unlock_seeds: BTreeSet<Id> = request.chase_task_unlocks.clone();
    let mut direct_needs: BTreeSet<Id> = BTreeSet::new();
    for tid in &request.chase_task_needs_direct {
        if let Some(task) = tasks.get(tid) {
            for need in &task.needs {
                if !tasks.contains_key(need) {
                    direct_needs.insert(*need);
                }
            }
        }
    }
    let direct_list: Vec<Id> = direct_needs.into_iter().collect();
    for chunk in direct_list.chunks(COLD_READ_CHUNK) {
        let ids = id_strings(chunk);
        let mut q = exec.sql();
        q.push("SELECT ")
            .push(TASK_COLUMNS)
            .push(" FROM tasks WHERE ")
            .where_space()
            .push("task_id ")
            .in_strings(&ids);
        for row in exec.fetch_all(q).await? {
            let view = TaskRow::from_db_row(&row)?.into_view_with_history()?;
            tasks.insert(view.task, view);
        }
    }
    if !request.chase_task_needs_transitive.is_empty() {
        let mut visited: HashSet<Id> = HashSet::new();
        let mut frontier: Vec<Id> = request
            .chase_task_needs_transitive
            .iter()
            .copied()
            .collect();
        while !frontier.is_empty() {
            let mut next_ids: BTreeSet<Id> = BTreeSet::new();
            for tid in frontier.drain(..) {
                if !visited.insert(tid) {
                    continue;
                }
                if let Some(task) = tasks.get(&tid) {
                    for need in &task.needs {
                        if !visited.contains(need) {
                            next_ids.insert(*need);
                        }
                    }
                }
            }
            let missing: Vec<Id> = next_ids
                .iter()
                .copied()
                .filter(|id| !tasks.contains_key(id))
                .collect();
            for chunk in missing.chunks(COLD_READ_CHUNK) {
                let ids = id_strings(chunk);
                let mut q = exec.sql();
                q.push("SELECT ")
                    .push(TASK_COLUMNS)
                    .push(" FROM tasks WHERE ")
                    .where_space()
                    .push("task_id ")
                    .in_strings(&ids);
                for row in exec.fetch_all(q).await? {
                    let view = TaskRow::from_db_row(&row)?.into_view_with_history()?;
                    tasks.insert(view.task, view);
                }
            }
            frontier.extend(next_ids);
        }
    }
    if !unlock_seeds.is_empty() {
        let mut dep_needs: BTreeSet<Id> = BTreeSet::new();
        for completed_task in unlock_seeds {
            let Some(group) = tasks.get(&completed_task).map(|task| task.group) else {
                continue;
            };
            for dep in read_waiting_dependents(exec, group, completed_task).await? {
                for need in &dep.needs {
                    if !tasks.contains_key(need) {
                        dep_needs.insert(*need);
                    }
                }
                tasks.insert(dep.task, dep);
            }
        }
        let dep_need_list: Vec<Id> = dep_needs
            .into_iter()
            .filter(|id| !tasks.contains_key(id))
            .collect();
        for chunk in dep_need_list.chunks(COLD_READ_CHUNK) {
            let ids = id_strings(chunk);
            let mut q = exec.sql();
            q.push("SELECT ")
                .push(TASK_COLUMNS)
                .push(" FROM tasks WHERE ")
                .where_space()
                .push("task_id ")
                .in_strings(&ids);
            for row in exec.fetch_all(q).await? {
                let view = TaskRow::from_db_row(&row)?.into_view_with_history()?;
                tasks.insert(view.task, view);
            }
        }
    }
    for task in tasks.keys() {
        request.read_set.insert_task(*task);
    }

    // Load requested historical Questions.
    let mut questions: HashMap<Id, QuestionView> = HashMap::new();
    let question_list: Vec<Id> = request.sql_questions.iter().copied().collect();
    for chunk in question_list.chunks(COLD_READ_CHUNK) {
        let ids = id_strings(chunk);
        let mut q = exec.sql();
        q.push("SELECT ")
            .push(QUESTION_COLUMNS)
            .push(" FROM questions WHERE ")
            .where_space()
            .push("question_id ")
            .in_strings(&ids);
        for row in exec.fetch_all(q).await? {
            let view = QuestionReadRow::from_db_row(&row)?.into_view()?;
            request.read_set.insert_question(view.question);
            questions.insert(view.question, view);
        }
    }

    // Load targeted Automation firing rows (1-row PK lookup per occurrence
    // and 1-row index lookup per finished Run, instead of loading the entire
    // firing history of an Automation).
    let mut automation_firings: HashMap<Id, Vec<AutomationFireView>> = HashMap::new();
    let mut seen_firings: HashSet<(Id, i64)> = HashSet::new();
    for (work, scheduled_at) in &request.sql_automation_firing_occurrences {
        let mut q = exec.sql();
        q.push(
            "SELECT scheduled_at, fired_at, outcome_json, run_status, run_error \
             FROM standing_firings WHERE ",
        )
        .where_space()
        .push("work_id = ")
        .bind(*work)
        .push(" AND scheduled_at = ")
        .bind(scheduled_at.as_microseconds());
        if let Some(row) = exec.fetch_optional(q).await? {
            let view = AutomationHistoryRow::from_db_row(&row)?.into_view()?;
            if seen_firings.insert((*work, view.scheduled_at.as_microseconds())) {
                automation_firings.entry(*work).or_default().push(view);
            }
        }
    }
    for (work, run_id) in automation_firing_runs {
        let mut q = exec.sql();
        q.push(
            "SELECT scheduled_at, fired_at, outcome_json, run_status, run_error \
             FROM standing_firings WHERE ",
        )
        .where_space()
        .push("work_id = ")
        .bind(work)
        .push(" AND run_id = ")
        .bind(run_id);
        for row in exec.fetch_all(q).await? {
            let view = AutomationHistoryRow::from_db_row(&row)?.into_view()?;
            if seen_firings.insert((work, view.scheduled_at.as_microseconds())) {
                automation_firings.entry(work).or_default().push(view);
            }
        }
    }

    // Load requested Compactions.
    let mut compactions: HashMap<(Id, Option<Id>, Id), CompactionView> = HashMap::new();
    for (chat, thread, bot) in &request.sql_compactions {
        if let Some(view) = read_compaction(exec, *chat, *thread, *bot).await? {
            request
                .read_set
                .insert_compaction(view.chat, view.thread, view.bot);
            compactions.insert((view.chat, view.thread, view.bot), view);
        }
    }
    for work in automation_firings.keys() {
        request.read_set.insert_automation_firings(*work);
    }

    // Load requested Group Threads.
    let mut group_threads: HashMap<Id, HashMap<Id, ThreadView>> = HashMap::new();
    let thread_pairs: Vec<(Id, Id)> = group_threads_to_load.into_iter().collect();
    for chunk in thread_pairs.chunks(COLD_READ_PAIR_CHUNK) {
        let mut q = exec.sql();
        q.non_persistent()
            .push("SELECT ")
            .push(THREAD_COLUMNS)
            .push(" FROM threads WHERE ")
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
            let view = ThreadRow::from_db_row(&row)?.into_snapshot()?.thread;
            group_threads
                .entry(view.chat)
                .or_default()
                .insert(view.id, view);
        }
    }

    // Load the folder reservations the reducers read for this batch. Only
    // requested `(Computer, folder)` pairs are fetched; a requested pair with
    // no row is unreserved.
    let mut bot_workspace_dir_reservations = BTreeMap::new();
    let reservation_pairs: Vec<(Id, String)> = request
        .bot_workspace_dir_reservations
        .iter()
        .map(|(computer, folder)| (*computer, folder.to_lowercase()))
        .collect();
    for chunk in reservation_pairs.chunks(COLD_READ_PAIR_CHUNK) {
        let mut q = exec.sql();
        q.non_persistent()
            .push("SELECT computer_id, folder_name, owner_bot_id FROM bot_workspace_dir_reservations WHERE ")
            .where_space()
            .push("(computer_id, folder_name) IN (");
        for (index, (computer, folder)) in chunk.iter().enumerate() {
            if index > 0 {
                q.push(", ");
            }
            q.push("(")
                .bind(*computer)
                .push(", ")
                .bind(folder.as_str())
                .push(")");
        }
        q.push(")");
        for row in exec.fetch_all(q).await? {
            let computer = required_id(row.get_str("computer_id")?)?;
            let folder = row.get_str("folder_name")?;
            let owner = optional_id(row.get_opt_str("owner_bot_id")?)?;
            bot_workspace_dir_reservations.insert((computer, folder), owner);
        }
    }

    let cold = ColdSnapshot {
        watermark,
        bot_workspace_dir_reservations,
        memories,
        vault_requests,
        approvals,
        compactions,
        automation_firings,
        messages,
        files: FileLog::from_cold_read(files.into_values(), std::iter::empty::<(Id, Seq)>()),
        group_threads,
        pages,
        page_acls,
        tasks,
        terminal_runs: runs,
        questions,
        run_ids,
        active_run_ids,
        ..ColdSnapshot::default()
    };
    Ok(ColdReadBatch::from_projection(watermark, request).with_cold(cold))
}

/// Reads one Computer's folder reservations, restricted to `folders` when it
/// names any; an empty list reads every row of the Computer.
///
/// The keys are the stored full-Unicode-lowercase folder names. A row with no
/// owner is a tombstone and is returned as `Some(None)`; a requested folder
/// with no row is absent from the map (unreserved).
pub(super) async fn read_bot_workspace_dir_reservations(
    exec: &mut DbExec<'_>,
    computer: Id,
    folders: &[String],
) -> Result<HashMap<String, Option<Id>>, StoreError> {
    let mut reservations = HashMap::new();
    let mut folders: Vec<String> = folders.iter().map(|folder| folder.to_lowercase()).collect();
    if folders.is_empty() {
        let mut q = exec.sql();
        q.push("SELECT folder_name, owner_bot_id FROM bot_workspace_dir_reservations WHERE ")
            .where_space()
            .push("computer_id = ")
            .bind(computer)
            .push(" ORDER BY folder_name ASC");
        for row in exec.fetch_all(q).await? {
            let folder = row.get_str("folder_name")?;
            let owner = optional_id(row.get_opt_str("owner_bot_id")?)?;
            reservations.insert(folder, owner);
        }
        return Ok(reservations);
    }
    folders.sort_unstable();
    folders.dedup();
    // One statement stays under SQLite's 999-variable cap: one bind per folder
    // name plus the Computer identifier.
    for chunk in folders.chunks(COLD_READ_CHUNK - 1) {
        let mut q = exec.sql();
        q.push("SELECT folder_name, owner_bot_id FROM bot_workspace_dir_reservations WHERE ")
            .where_space()
            .push("computer_id = ")
            .bind(computer)
            .push(" AND folder_name ")
            .in_strings(chunk);
        for row in exec.fetch_all(q).await? {
            let folder = row.get_str("folder_name")?;
            let owner = optional_id(row.get_opt_str("owner_bot_id")?)?;
            reservations.insert(folder, owner);
        }
    }
    Ok(reservations)
}
