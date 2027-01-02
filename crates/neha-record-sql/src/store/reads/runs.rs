//! Run reads: detail and list queries, Run actions and summaries, push
//! notifications, pending deliveries, lane runs, and delivery context.

use super::*;

fn push_run_read_select(q: &mut Sql<'_>, detail: bool) {
    q.push("SELECT ")
        .push(if detail {
            RUN_DETAIL_COLUMNS
        } else {
            RUN_SUMMARY_COLUMNS
        })
        .push(
            ", m.model_name, m.thinking_level, \
             CASE WHEN EXISTS(SELECT 1 FROM run_reasoning rr WHERE ",
        )
        .join_space("rr", "runs")
        .push(
            "rr.run = runs.run_id) THEN 1 ELSE 0 END AS reasoning_present \
             FROM runs LEFT JOIN run_metadata m ON ",
        )
        .join_space("m", "runs")
        .push("m.run = runs.run_id");
}

fn push_run_list_filter(q: &mut Sql<'_>, query: &RunListQuery, chat_ids: &[String]) {
    q.where_space_of("runs")
        .push("acting_id = ")
        .bind(query.acting)
        .push(" AND subagent IS NULL AND chat_id ")
        .in_json_or_array(chat_ids);
    if let Some(bot) = query.bot {
        q.push(" AND bot_id = ").bind(bot);
    }
    if let Some(chat) = query.chat {
        q.push(" AND chat_id = ").bind(chat);
    }
    if let Some(thread) = query.thread {
        q.push(" AND thread_id = ").bind(thread);
    }
    if let Some(before) = query.before_seq {
        q.push(" AND COALESCE(started_seq, seq) < ")
            .bind(before.as_i64());
    }
}

async fn load_run_actions(
    exec: &mut DbExec<'_>,
    runs: &mut [RunSnapshot],
    detail: bool,
) -> Result<(), StoreError> {
    if runs.is_empty() {
        return Ok(());
    }
    if detail {
        let run = runs[0].run.id;
        let mut q = exec.sql();
        q.push("SELECT ")
            .push(ACTION_COLUMNS)
            .push(" FROM run_actions WHERE ")
            .where_space()
            .push("run_id = ")
            .bind(run)
            .push(" ORDER BY step, seq, action_id");
        runs[0].run.actions = exec
            .fetch_all(q)
            .await?
            .iter()
            .map(|row| ActionRow::from_db_row(row)?.into_view())
            .collect::<Result<Vec<_>, _>>()?;
        return Ok(());
    }
    let ids = sorted_unique_ids(runs.iter().map(|snapshot| snapshot.run.id).collect());
    let mut actions: HashMap<Id, Vec<RunActionTool>> = HashMap::new();
    for chunk in batch_chunks(exec.dialect(), &ids) {
        let run_ids = id_strings(chunk);
        let mut q = exec.sql();
        q.push("SELECT run_id, tool, server_id, status, CASE WHEN server_id IS NULL AND tool IN (")
            .push(FILE_PATH_ACTION_TOOLS)
            .push(") THEN ");
        push_safe_json_string(&mut q, "arguments_json", "path");
        q.push(" ELSE NULL END AS action_path, CASE WHEN server_id IS NULL AND tool = 'shell' THEN SUBSTR(");
        push_safe_json_string(&mut q, "arguments_json", "command");
        q.push(", 1, 512) ELSE NULL END AS shell_command, CASE WHEN server_id IS NULL AND tool = 'shell' AND shell_json IS NOT NULL AND shell_json <> '' THEN CAST(")
            .json_text_field("shell_json", "exit_code")
            .push(" AS TEXT) ELSE NULL END AS shell_exit_code, CASE WHEN server_id IS NULL AND tool = 'run_skill_script' THEN script ELSE NULL END AS skill_script, CASE WHEN error IS NOT NULL THEN SUBSTR(error, 1, 512) ELSE NULL END AS action_error, SUBSTR(CASE WHEN server_id IS NULL AND tool = 'process_start' THEN ");
        push_safe_json_string(&mut q, "arguments_json", "label");
        q.push(" WHEN server_id IS NULL AND tool IN (")
            .push(WIDE_SUMMARY_TOOLS)
            .push(") THEN ");
        push_safe_json_string(&mut q, "arguments_json", "summary");
        q.push(" ELSE NULL END, 1, 4096) AS intent, ");
        push_screen_kinds(&mut q);
        q.push(" AS screen_kinds, ");
        push_browser_kinds(&mut q);
        q.push(" AS browser_kinds, CASE WHEN server_id IS NULL AND tool IN ('browser_navigate', 'web_fetch') THEN SUBSTR(");
        push_safe_json_string(&mut q, "arguments_json", "url");
        q.push(", 1, 512) ELSE NULL END AS browser_url, CASE WHEN server_id IS NULL AND tool IN ('browser_snapshot', 'web_search') THEN SUBSTR(");
        push_safe_json_string(&mut q, "arguments_json", "query");
        q.push(", 1, 200) ELSE NULL END AS browser_query, ");
        q.push("CASE WHEN server_id IS NULL AND tool = 'process_start' AND status = 'succeeded' AND truncated = 0 AND omitted_bytes = 0 THEN output ELSE NULL END AS process_start_output, SUBSTR(CASE WHEN server_id IS NULL AND tool IN ('process_read', 'process_write', 'process_stop') THEN ");
        push_safe_json_string(&mut q, "arguments_json", "session_id");
        q.push(" ELSE NULL END, 1, 512) AS process_session, ");
        push_mcp_arg(&mut q);
        q.push(
            " AS mcp_arg, SUBSTR(CASE WHEN server_id IS NULL AND tool = 'run_skill_script' THEN ",
        );
        push_safe_json_string(&mut q, "arguments_json", "skill");
        q.push(" WHEN server_id IS NULL AND tool = 'skill' THEN ");
        push_safe_json_string(&mut q, "arguments_json", "name");
        q.push(" ELSE NULL END, 1, 4096) AS skill_arg, SUBSTR(CASE WHEN server_id IS NULL AND tool = 'transfer_file' THEN ");
        push_safe_json_string(&mut q, "arguments_json", "from_path");
        q.push(" ELSE NULL END, 1, 4096) AS from_path, SUBSTR(CASE WHEN server_id IS NULL AND tool = 'transfer_file' THEN ");
        push_safe_json_string(&mut q, "arguments_json", "to_path");
        q.push(" ELSE NULL END, 1, 4096) AS to_path, CASE WHEN server_id IS NULL AND truncated = 0 AND omitted_bytes = 0 AND tool IN (")
            .push(LISTING_OUTPUT_TOOLS)
            .push(") THEN output ELSE NULL END AS listing_output, ")
            .push("CASE WHEN server_id IS NULL AND tool = 'space_create_bot' AND status = 'succeeded' AND truncated = 0 THEN output END AS create_result, ")
            .push("CASE WHEN server_id IS NULL AND tool = 'space_update_bot' THEN arguments_json END AS bot_update ")
            .push("FROM run_actions WHERE ")
            .where_space()
            .push("run_id ")
            .in_strings(&run_ids)
            .push(" ORDER BY step, seq, action_id");
        for row in exec.fetch_all(q).await? {
            let run = row
                .get_str("run_id")?
                .parse::<Id>()
                .map_err(|_| corrupt("projection action Run id"))?;
            let status = scalar(row.get_str("status")?)?;
            let exit_code = row
                .get_opt_str("shell_exit_code")?
                .and_then(|value| value.parse::<i32>().ok());
            // Decode these two text fields tolerantly. Older results may not
            // be JSON, and even valid tool arguments can contain escapes such
            // as \u0000 that PostgreSQL's jsonb cannot represent.
            let created_bot = row.get_opt_str("create_result")?.and_then(|text| {
                let result = serde_json::from_str::<serde_json::Value>(&text).ok()?;
                result.pointer("/bot/id")?.as_str()?.parse().ok()
            });
            let instructions_bot = row.get_opt_str("bot_update")?.and_then(|text| {
                let args = serde_json::from_str::<serde_json::Value>(&text).ok()?;
                args.get("instructions")?.as_str()?;
                args.get("bot")?.as_str()?.parse().ok()
            });
            // `process_start` output is free text (a withheld result is not JSON),
            // so parse it here instead of casting it to jsonb in SQL.
            let process_start_session = row.get_opt_str("process_start_output")?.and_then(|text| {
                let result = serde_json::from_str::<serde_json::Value>(&text).ok()?;
                let session = result.get("session")?.as_str()?;
                Some(session.chars().take(512).collect::<String>())
            });
            let process_session = row
                .get_opt_str("process_session")?
                .or(process_start_session);
            actions.entry(run).or_default().push(RunActionTool {
                tool: row.get_str("tool")?,
                server: optional_id(row.get_opt_str("server_id")?)?,
                path: row.get_opt_str("action_path")?,
                status,
                intent: row.get_opt_str("intent")?,
                screen_kinds: row.get_opt_str("screen_kinds")?,
                browser_url: row.get_opt_str("browser_url")?,
                browser_query: row.get_opt_str("browser_query")?,
                browser_kinds: row.get_opt_str("browser_kinds")?,
                mcp_arg: row.get_opt_str("mcp_arg")?,
                skill_arg: row.get_opt_str("skill_arg")?,
                from_path: row.get_opt_str("from_path")?,
                to_path: row.get_opt_str("to_path")?,
                command: row.get_opt_str("shell_command")?,
                process_session,
                exit_code,
                script: row.get_opt_str("skill_script")?,
                listing_output: row.get_opt_str("listing_output")?,
                created_bot,
                instructions_bot,
                error: row.get_opt_str("action_error")?,
            });
        }
    }
    for snapshot in runs {
        snapshot.action_tools = actions.remove(&snapshot.run.id).unwrap_or_default();
    }
    Ok(())
}

/// Loads at most the newest `limit` actions of one Run, returned in their
/// chronological order.
async fn load_run_actions_limited(
    exec: &mut DbExec<'_>,
    run: Id,
    limit: usize,
) -> Result<Vec<neha_record::state::ActionView>, StoreError> {
    if limit == 0 {
        return Ok(Vec::new());
    }
    let limit = i64::try_from(limit).unwrap_or(i64::MAX);
    let mut q = exec.sql();
    q.push("SELECT ")
        .push(ACTION_COLUMNS)
        .push(" FROM run_actions WHERE ")
        .where_space()
        .push("run_id = ")
        .bind(run)
        .push(" ORDER BY step DESC, seq DESC, action_id DESC LIMIT ")
        .bind(limit);
    let mut actions = exec
        .fetch_all(q)
        .await?
        .iter()
        .map(|row| ActionRow::from_db_row(row)?.into_view())
        .collect::<Result<Vec<_>, _>>()?;
    actions.reverse();
    Ok(actions)
}

/// Loads at most the newest `limit` actions of each named Run in one query
/// per batch, returned in their chronological order.
async fn load_run_actions_limited_many(
    exec: &mut DbExec<'_>,
    runs: &[Id],
    limit: usize,
) -> Result<HashMap<Id, Vec<neha_record::state::ActionView>>, StoreError> {
    if limit == 0 || runs.is_empty() {
        return Ok(HashMap::new());
    }
    let limit = i64::try_from(limit).unwrap_or(i64::MAX);
    let mut actions: HashMap<Id, Vec<neha_record::state::ActionView>> = HashMap::new();
    for chunk in batch_chunks(exec.dialect(), runs) {
        let run_ids = id_strings(chunk);
        let mut q = exec.sql();
        q.push("SELECT ")
            .push(ACTION_COLUMNS)
            .push(" FROM (SELECT ")
            .push(ACTION_COLUMNS)
            .push(", ROW_NUMBER() OVER (PARTITION BY run_id ORDER BY step DESC, seq DESC, action_id DESC) AS action_rank FROM run_actions WHERE ")
            .where_space()
            .push("run_id ")
            .in_strings(&run_ids)
            .push(") ranked WHERE action_rank <= ")
            .bind(limit)
            .push(" ORDER BY step, seq, action_id");
        for row in exec.fetch_all(q).await? {
            let run = row
                .get_str("run_id")?
                .parse::<Id>()
                .map_err(|_| corrupt("projection action Run id"))?;
            actions
                .entry(run)
                .or_default()
                .push(ActionRow::from_db_row(&row)?.into_view()?);
        }
    }
    Ok(actions)
}

/// Appends an expression extracting one JSON string field from `column`.
///
/// SQLite checks `json_valid` before touching JSON functions, and PostgreSQL
/// skips the `jsonb` cast when the text carries an escaped NUL (`\u0000`)
/// that `jsonb` cannot represent. Either guard makes a broken record yield
/// NULL so summaries fall back to their other rules.
fn push_safe_json_string(q: &mut Sql<'_>, column: &'static str, key: &'static str) {
    match q.dialect() {
        Dialect::Sqlite => {
            q.push("(CASE WHEN json_valid(")
                .push(column)
                .push(") THEN (CASE WHEN json_type(")
                .push(column)
                .push(", '$.")
                .push(key)
                .push("') = 'text' THEN json_extract(")
                .push(column)
                .push(", '$.")
                .push(key)
                .push("') ELSE NULL END) ELSE NULL END)");
        }
        Dialect::Postgres => {
            q.push("(CASE WHEN LENGTH(")
                .push(column)
                .push(") = LENGTH(REPLACE(")
                .push(column)
                .push(", '\\u0000', '')) THEN (CASE WHEN jsonb_typeof((")
                .push(column)
                .push("::jsonb) -> '")
                .push(key)
                .push("') = 'string' THEN (")
                .push(column)
                .push("::jsonb ->> '")
                .push(key)
                .push("') ELSE NULL END) ELSE NULL END)");
        }
    }
}

/// Appends an expression that extracts the first four `screen_act` action
/// kinds, joined by `|`, for the shared summary rule.
fn push_screen_kinds(q: &mut Sql<'_>) {
    push_action_kinds(q, "screen_act");
}

/// Appends the same action-kind extraction for a `browser_act` call.
fn push_browser_kinds(q: &mut Sql<'_>) {
    push_action_kinds(q, "browser_act");
}

/// Appends an expression extracting the first four action kinds of `tool`,
/// joined by `|`, for the built-in summary rule.
fn push_action_kinds(q: &mut Sql<'_>, tool: &'static str) {
    match q.dialect() {
        Dialect::Sqlite => {
            const PATHS: [&str; 4] = [
                "$.actions[0].kind",
                "$.actions[1].kind",
                "$.actions[2].kind",
                "$.actions[3].kind",
            ];
            q.push("(CASE WHEN server_id IS NULL AND tool = '")
                .push(tool)
                .push("' AND json_valid(arguments_json) THEN (CASE WHEN json_type(arguments_json, '$.actions') = 'array' THEN NULLIF(SUBSTR(");
            for (index, path) in PATHS.iter().enumerate() {
                if index > 0 {
                    q.push(" || '|' || ");
                }
                q.push("COALESCE(CASE WHEN json_type(arguments_json, '")
                    .push(path)
                    .push("') = 'text' THEN json_extract(arguments_json, '")
                    .push(path)
                    .push("') ELSE '' END, '')");
            }
            q.push(", 1, 4096), '|||') ELSE NULL END) ELSE NULL END)");
        }
        Dialect::Postgres => {
            const PATHS: [&str; 4] = [
                "{actions,0,kind}",
                "{actions,1,kind}",
                "{actions,2,kind}",
                "{actions,3,kind}",
            ];
            const INDEXES: [&str; 4] = ["0", "1", "2", "3"];
            q.push("(CASE WHEN server_id IS NULL AND tool = '")
                .push(tool)
                .push("' AND LENGTH(arguments_json) = LENGTH(REPLACE(arguments_json, '\\u0000', '')) THEN (CASE WHEN jsonb_typeof((arguments_json::jsonb) -> 'actions') = 'array' THEN NULLIF(SUBSTR(");
            for (index, (path, action)) in PATHS.iter().zip(INDEXES).enumerate() {
                if index > 0 {
                    q.push(" || '|' || ");
                }
                q.push(
                    "COALESCE(CASE WHEN jsonb_typeof(((arguments_json::jsonb) -> 'actions') -> ",
                )
                .push(action)
                .push(" -> 'kind') = 'string' THEN ((arguments_json::jsonb) #>> '")
                .push(path)
                .push("') ELSE '' END, '')");
            }
            q.push(", 1, 4096), '|||') ELSE NULL END) ELSE NULL END)");
        }
    }
}

/// Appends the expression extracting one MCP call's most descriptive scalar
/// argument, skipping sensitive fallback keys and overlong fallback scalars.
fn push_mcp_arg(q: &mut Sql<'_>) {
    match q.dialect() {
        Dialect::Sqlite => {
            q.push("(CASE WHEN server_id IS NOT NULL AND json_valid(arguments_json) THEN (CASE WHEN json_type(arguments_json) = 'object' THEN (SELECT SUBSTR(mcp_scalar.scalar_text, 1, 4096) FROM (SELECT je.key AS key, CASE je.type WHEN 'text' THEN je.value WHEN 'true' THEN 'true' WHEN 'false' THEN 'false' ELSE CAST(je.value AS TEXT) END AS scalar_text, CASE je.key");
            push_mcp_key_order(q);
            q.push(" ELSE 9 END AS rank FROM json_each(arguments_json) AS je WHERE je.type IN ('text', 'integer', 'real', 'true', 'false')) AS mcp_scalar WHERE TRIM(mcp_scalar.scalar_text, ' ' || char(9) || char(10) || char(11) || char(12) || char(13)) <> '' AND (mcp_scalar.rank <= 8 OR (LENGTH(mcp_scalar.scalar_text) <= ");
            q.bind(i32::try_from(MCP_FALLBACK_MAX_CHARS).unwrap_or(i32::MAX));
            q.push(" AND NOT (");
            push_sensitive_key_filter(q);
            q.push("))) ORDER BY mcp_scalar.rank, mcp_scalar.key LIMIT 1) ELSE NULL END) ELSE NULL END)");
        }
        Dialect::Postgres => {
            q.push("(CASE WHEN server_id IS NOT NULL AND LENGTH(arguments_json) = LENGTH(REPLACE(arguments_json, '\\u0000', '')) THEN (CASE WHEN jsonb_typeof(arguments_json::jsonb) = 'object' THEN (SELECT SUBSTR(mcp_scalar.scalar_text, 1, 4096) FROM (SELECT je.key AS key, CASE jsonb_typeof(je.value) WHEN 'string' THEN (je.value #>> '{}') WHEN 'number' THEN (je.value #>> '{}') WHEN 'boolean' THEN (je.value #>> '{}') ELSE NULL END AS scalar_text, CASE je.key");
            push_mcp_key_order(q);
            q.push(" ELSE 9 END AS rank FROM jsonb_each(arguments_json::jsonb) AS je(key, value) WHERE jsonb_typeof(je.value) IN ('string', 'number', 'boolean')) AS mcp_scalar WHERE BTRIM(mcp_scalar.scalar_text, ' ' || CHR(9) || CHR(10) || CHR(11) || CHR(12) || CHR(13)) <> '' AND (mcp_scalar.rank <= 8 OR (LENGTH(mcp_scalar.scalar_text) <= ");
            q.bind(i32::try_from(MCP_FALLBACK_MAX_CHARS).unwrap_or(i32::MAX));
            q.push(" AND NOT (");
            push_sensitive_key_filter(q);
            q.push("))) ORDER BY mcp_scalar.rank, mcp_scalar.key LIMIT 1) ELSE NULL END) ELSE NULL END)");
        }
    }
}

/// Appends the priority order of [`MCP_ARGUMENT_KEYS`] to the MCP argument
/// subquery.
fn push_mcp_key_order(q: &mut Sql<'_>) {
    for (position, key) in MCP_ARGUMENT_KEYS.iter().enumerate() {
        q.push(" WHEN ")
            .bind(*key)
            .push(" THEN CAST(")
            .bind(i32::try_from(position + 1).unwrap_or(i32::MAX))
            .push(" AS INTEGER)");
    }
}

/// Appends the SQL predicate that matches a sensitive MCP argument key.
fn push_sensitive_key_filter(q: &mut Sql<'_>) {
    q.push("LOWER(mcp_scalar.key) = ")
        .bind(SENSITIVE_ARGUMENT_KEY_EXACT);
    for suffix in SENSITIVE_ARGUMENT_KEY_SUFFIXES {
        q.push(" OR LOWER(mcp_scalar.key) LIKE ")
            .bind(like_suffix_pattern(suffix))
            .push(" ESCAPE '\\'");
    }
    for part in SENSITIVE_ARGUMENT_KEY_PARTS {
        q.push(" OR LOWER(mcp_scalar.key) LIKE ")
            .bind(like_contains_pattern(part))
            .push(" ESCAPE '\\'");
    }
}

/// Escapes the LIKE wildcard characters in one bound key fragment.
fn escape_like(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len() + 2);
    for character in text.chars() {
        if matches!(character, '\\' | '%' | '_') {
            escaped.push('\\');
        }
        escaped.push(character);
    }
    escaped
}

/// Returns the bound LIKE pattern matching any key containing `part`.
fn like_contains_pattern(part: &str) -> String {
    format!("%{}%", escape_like(part))
}

/// Returns the bound LIKE pattern matching any key ending with `suffix`.
fn like_suffix_pattern(suffix: &str) -> String {
    format!("%{}", escape_like(suffix))
}

pub(super) async fn read_runs(
    exec: &mut DbExec<'_>,
    request: RunReadRequest,
) -> Result<RunSnapshotBatch, StoreError> {
    let watermark = crate::store::auxiliary::read_last_seq(exec).await?;
    let mut snapshots = Vec::new();
    let mut detail = false;
    match request {
        RunReadRequest::One(run) => {
            detail = true;
            let mut q = exec.sql();
            push_run_read_select(&mut q, true);
            q.push(" WHERE ")
                .where_space_of("runs")
                .push("run_id = ")
                .bind(run);
            if let Some(row) = exec.fetch_optional(q).await? {
                snapshots.push(RunReadRow::from_db_row(&row)?.into_snapshot()?);
            }
        }
        RunReadRequest::Trace { run, action_limit } => {
            let mut q = exec.sql();
            push_run_read_select(&mut q, true);
            q.push(" WHERE ")
                .where_space_of("runs")
                .push("run_id = ")
                .bind(run);
            if let Some(row) = exec.fetch_optional(q).await? {
                let mut snapshot = RunReadRow::from_db_row(&row)?.into_snapshot()?;
                snapshot.run.actions = load_run_actions_limited(exec, run, action_limit).await?;
                snapshots.push(snapshot);
            }
            return Ok(RunSnapshotBatch {
                runs: snapshots,
                watermark,
            });
        }
        RunReadRequest::Traces { runs, action_limit } => {
            let ids = sorted_unique_ids(runs);
            if ids.is_empty() {
                return Ok(RunSnapshotBatch {
                    runs: snapshots,
                    watermark,
                });
            }
            for chunk in batch_chunks(exec.dialect(), &ids) {
                let run_ids = id_strings(chunk);
                let mut q = exec.sql();
                push_run_read_select(&mut q, false);
                q.push(" WHERE ")
                    .where_space_of("runs")
                    .push("run_id ")
                    .in_strings(&run_ids);
                for row in exec.fetch_all(q).await? {
                    snapshots.push(RunReadRow::from_db_row(&row)?.into_snapshot()?);
                }
            }
            let actions = load_run_actions_limited_many(exec, &ids, action_limit).await?;
            for snapshot in &mut snapshots {
                snapshot.run.actions = actions.get(&snapshot.run.id).cloned().unwrap_or_default();
            }
            return Ok(RunSnapshotBatch {
                runs: snapshots,
                watermark,
            });
        }
        RunReadRequest::Ids(ids) => {
            let ids = sorted_unique_ids(ids);
            for chunk in batch_chunks(exec.dialect(), &ids) {
                let run_ids = id_strings(chunk);
                let mut q = exec.sql();
                push_run_read_select(&mut q, false);
                q.push(" WHERE ")
                    .where_space_of("runs")
                    .push("run_id ")
                    .in_strings(&run_ids);
                for row in exec.fetch_all(q).await? {
                    snapshots.push(RunReadRow::from_db_row(&row)?.into_snapshot()?);
                }
            }
        }
        RunReadRequest::AnchorMessage {
            chat,
            bot,
            acting,
            message,
        } => {
            let mut q = exec.sql();
            push_run_read_select(&mut q, false);
            q.push(" WHERE ")
                .where_space_of("runs")
                .push("chat_id = ")
                .bind(chat)
                .push(" AND bot_id = ")
                .bind(bot)
                .push(" AND acting_id = ")
                .bind(acting)
                .push(" AND message_id = ")
                .bind(message);
            for row in exec.fetch_all(q).await? {
                snapshots.push(RunReadRow::from_db_row(&row)?.into_snapshot()?);
            }
            return Ok(RunSnapshotBatch {
                runs: snapshots,
                watermark,
            });
        }
        RunReadRequest::Children(children) => {
            let limit = i64::try_from(children.limit)
                .map_err(|_| corrupt("child Run limit is too large"))?;
            let mut q = exec.sql();
            push_run_read_select(&mut q, false);
            q.push(" WHERE ")
                .where_space_of("runs")
                .push("subagent_parent = ")
                .bind(children.parent)
                .push(" AND acting_id = ")
                .bind(children.acting)
                .push(" AND chat_id = ")
                .bind(children.chat)
                .push(" AND subagent IS NOT NULL ORDER BY started_at DESC, seq DESC, run_id DESC LIMIT ")
                .bind(limit);
            for row in exec.fetch_all(q).await? {
                snapshots.push(RunReadRow::from_db_row(&row)?.into_snapshot()?);
            }
        }
        RunReadRequest::List(query) => {
            if query.chats.is_empty() {
                return Ok(RunSnapshotBatch {
                    runs: Vec::new(),
                    watermark,
                });
            }
            let chat_ids = id_strings(&query.chats);
            let terminal_limit = i64::try_from(query.terminal_limit)
                .map_err(|_| corrupt("Run page limit is too large"))?;

            let mut terminal_q = exec.sql();
            push_run_read_select(&mut terminal_q, false);
            terminal_q.push(" WHERE ");
            push_run_list_filter(&mut terminal_q, &query, &chat_ids);
            terminal_q
                .push(" AND status IN (")
                .push(TERMINAL_RUN_STATUSES)
                .push(") ORDER BY COALESCE(started_seq, seq) DESC, run_id DESC LIMIT ")
                .bind(terminal_limit);
            for row in exec.fetch_all(terminal_q).await? {
                snapshots.push(RunReadRow::from_db_row(&row)?.into_snapshot()?);
            }

            let mut active_q = exec.sql();
            push_run_read_select(&mut active_q, false);
            active_q.push(" WHERE ");
            push_run_list_filter(&mut active_q, &query, &chat_ids);
            active_q
                .push(" AND status IN (")
                .push(ACTIVE_RUN_STATUSES)
                .push(") ORDER BY COALESCE(started_seq, seq) DESC, run_id DESC");
            for row in exec.fetch_all(active_q).await? {
                snapshots.push(RunReadRow::from_db_row(&row)?.into_snapshot()?);
            }
        }
        RunReadRequest::ConversationUserHistory(query) => {
            return read_conversation_user_history(exec, query, watermark, true).await;
        }
        RunReadRequest::ConversationUserHistoryForTrace(query) => {
            return read_conversation_user_history(exec, query, watermark, false).await;
        }
    }
    load_run_actions(exec, &mut snapshots, detail).await?;
    Ok(RunSnapshotBatch {
        runs: snapshots,
        watermark,
    })
}

/// Reads one Conversation/Thread's prior terminal Runs; the failed-Run
/// handoff reader also loads the leading Failed Run's action-tool summaries,
/// while the tool-trace reader leaves them to its own bounded action read.
async fn read_conversation_user_history(
    exec: &mut DbExec<'_>,
    query: ConversationUserRunsQuery,
    watermark: Seq,
    include_failed_actions: bool,
) -> Result<RunSnapshotBatch, StoreError> {
    if query.limit == 0 {
        return Ok(RunSnapshotBatch {
            runs: Vec::new(),
            watermark,
        });
    }
    let limit = i64::try_from(query.limit).map_err(|_| corrupt("Run page limit is too large"))?;
    let mut q = exec.sql();
    push_run_read_select(&mut q, false);
    q.push(" WHERE ")
        .where_space_of("runs")
        .push("chat_id = ")
        .bind(query.chat)
        .push(" AND bot_id = ")
        .bind(query.bot);
    if query.include_handoff_origins {
        q.push(
            " AND subagent IS NULL AND quiet = 0 AND origin IN ('user', 'board_task', \
             'process_event', 'subagent_delivery') AND status IN (",
        );
    } else {
        q.push(" AND subagent IS NULL AND origin = 'user' AND status IN (");
    }
    q.push(TERMINAL_RUN_STATUSES)
        .push(") AND COALESCE(started_seq, seq) < ")
        .bind(query.before_seq.as_i64());
    match query.thread {
        Some(thread) => {
            q.push(" AND thread_id = ").bind(thread);
        }
        None => {
            q.push(" AND thread_id IS NULL");
        }
    }
    if let Some(acting) = query.acting {
        q.push(" AND acting_id = ").bind(acting);
    }
    q.push(" ORDER BY COALESCE(started_seq, seq) DESC, run_id DESC LIMIT ")
        .bind(limit);
    let mut snapshots = Vec::new();
    for row in exec.fetch_all(q).await? {
        snapshots.push(RunReadRow::from_db_row(&row)?.into_snapshot()?);
    }
    if include_failed_actions
        && snapshots
            .first()
            .is_some_and(|snapshot| snapshot.run.status == RunStatus::Failed)
    {
        load_run_actions(exec, &mut snapshots[..1], false).await?;
    }
    Ok(RunSnapshotBatch {
        runs: snapshots,
        watermark,
    })
}

/// Reads follow-up input Message IDs (answered Questions and steered Messages)
/// associated with the named Runs in `(min_seq, max_seq]` inside one read
/// transaction.
pub(super) async fn read_run_input_messages(
    exec: &mut DbExec<'_>,
    runs: Vec<Id>,
    min_seq: Seq,
    max_seq: Seq,
) -> Result<HashMap<Id, Vec<Id>>, StoreError> {
    let unique_runs = sorted_unique_ids(runs);
    if unique_runs.is_empty() {
        return Ok(HashMap::new());
    }
    let mut by_run: HashMap<Id, Vec<Id>> = HashMap::new();
    for chunk in batch_chunks(exec.dialect(), &unique_runs) {
        let run_ids = id_strings(chunk);
        let mut q = exec.sql();
        q.push("SELECT run_id, answer_id FROM questions WHERE ")
            .where_space()
            .push("run_id ")
            .in_strings(&run_ids)
            .push(" AND answer_id IS NOT NULL ORDER BY seq ASC");
        for row in exec.fetch_all(q).await? {
            let run_id = required_id(row.get_str("run_id")?)?;
            if let Some(answer_id) = parse_id(row.get_opt_str("answer_id")?)? {
                let list = by_run.entry(run_id).or_default();
                if !list.contains(&answer_id) {
                    list.push(answer_id);
                }
            }
        }
    }
    if max_seq > min_seq {
        read_run_steers(exec, &unique_runs, min_seq, max_seq, &mut by_run).await?;
    }
    Ok(by_run)
}

/// Reads each Run's steering Message IDs in `(min_seq, max_seq]` from the
/// `run_steers` projection table, in ascending event `seq` order.
async fn read_run_steers(
    exec: &mut DbExec<'_>,
    runs: &[Id],
    min_seq: Seq,
    max_seq: Seq,
    by_run: &mut HashMap<Id, Vec<Id>>,
) -> Result<(), StoreError> {
    for chunk in batch_chunks(exec.dialect(), runs) {
        let run_ids = id_strings(chunk);
        let mut q = exec.sql();
        q.push("SELECT run_id, message_id FROM run_steers WHERE ")
            .where_space()
            .push("run_id ")
            .in_strings(&run_ids)
            .push(" AND seq > ")
            .bind(min_seq.as_i64())
            .push(" AND seq <= ")
            .bind(max_seq.as_i64())
            .push(" ORDER BY seq ASC");
        for row in exec.fetch_all(q).await? {
            let run_id = required_id(row.get_str("run_id")?)?;
            let message_id = required_id(row.get_str("message_id")?)?;
            let list = by_run.entry(run_id).or_default();
            if !list.contains(&message_id) {
                list.push(message_id);
            }
        }
    }
    Ok(())
}

pub(super) async fn read_subagents(
    exec: &mut DbExec<'_>,
    query: SubagentQuery,
) -> Result<SubagentBatch, StoreError> {
    let mut q = exec.sql();
    q.push(
        "SELECT run_id, subagent, chat_id, bot_id, acting_id, origin, seq, started_at, status, ",
    );
    if query.active_only {
        q.push(
            "subagent_title, CAST(NULL AS TEXT) AS result, CAST(NULL AS TEXT) AS error, \
             0 AS step_count, 0 AS plan_count, tainted",
        );
    } else {
        q.push("subagent_title, result, error, ")
            .json_array_len("steps_json")
            .push(" AS step_count, ")
            .json_array_len("plan_json")
            .push(" AS plan_count, tainted");
    }
    q.push(" FROM runs");
    if query.thread.is_some() {
        q.indexed_by("runs_subagent_thread");
    }
    q.push(" WHERE ").where_space().push("subagent IS NOT NULL");
    if let Some(chat) = query.chat {
        q.push(" AND chat_id = ").bind(chat);
    }
    if let Some(bot) = query.bot {
        q.push(" AND bot_id = ").bind(bot);
    }
    if let Some(acting) = query.acting {
        q.push(" AND acting_id = ").bind(acting);
    }
    if let Some(subagent) = query.subagent {
        q.push(" AND subagent = ").bind(subagent);
    }
    if let Some(thread) = query.thread {
        match thread {
            Some(thread) => {
                q.push(" AND thread_id = ").bind(thread);
            }
            None => {
                q.push(" AND thread_id IS NULL");
            }
        }
    }
    if query.active_only {
        q.push(" AND status IN (")
            .push(ACTIVE_RUN_STATUSES)
            .push(")");
    }
    if query.thread.is_none() || query.limit.is_some() {
        q.push(" ORDER BY seq DESC, run_id DESC");
    }
    if let Some(limit) = query.limit {
        let limit =
            i64::try_from(limit).map_err(|_| corrupt("Subagent history limit is too large"))?;
        q.push(" LIMIT ").bind(limit);
    }
    let runs = exec
        .fetch_all(q)
        .await?
        .iter()
        .map(|row| SubagentReadRow::from_db_row(row)?.into_run())
        .collect::<Result<Vec<_>, _>>()?;
    Ok(SubagentBatch { runs })
}

pub(super) async fn read_push_notifications(
    exec: &mut DbExec<'_>,
    request: PushNotificationRequest,
) -> Result<PushNotifications, StoreError> {
    let mut notifications = PushNotifications::default();
    let run_ids = sorted_unique_ids(request.runs);
    for chunk in batch_chunks(exec.dialect(), &run_ids) {
        let ids = id_strings(chunk);
        let mut q = exec.sql();
        q.push(
            "SELECT r.run_id, r.chat_id, r.thread_id, r.bot_id, r.acting_id, \
             r.message_id, r.origin, r.quiet, r.subagent, r.subagent_parent, \
             r.reply_id, \
             m.reply_to_id AS source_reply_to_id, \
             CASE WHEN EXISTS (SELECT 1 FROM run_actions a WHERE ",
        )
        .join_space("a", "r")
        .push("a.run_id = r.run_id AND a.server_id IS NULL AND a.tool IN (")
        .bind(neha::tool::PRESENT_CARD)
        .push(", ")
        .bind(neha::tool::PRESENT_WIDGET)
        .push(", ")
        .bind(neha::tool::PRESENT_TASK_STATUS)
        .push(
            ") AND a.status = 'succeeded') THEN 1 ELSE 0 END AS presented_view_card, \
             CASE WHEN EXISTS (SELECT 1 FROM background_processes bp WHERE bp.chat_id = r.chat_id \
               AND ((bp.thread_id = r.thread_id) OR (bp.thread_id IS NULL AND r.thread_id IS NULL)) \
               AND bp.status = 'running') THEN 1 ELSE 0 END AS background_running, \
             CASE WHEN EXISTS (SELECT 1 FROM deferred_wakes dw WHERE dw.chat_id = r.chat_id \
               AND ((dw.thread_id = r.thread_id) OR (dw.thread_id IS NULL AND r.thread_id IS NULL)) \
               AND dw.status = 'pending') THEN 1 ELSE 0 END AS deferred_pending \
             FROM runs r LEFT JOIN messages m ON ",
        )
        .join_space("m", "r")
        .push("m.message_id = r.message_id WHERE ")
        .where_space_of("r")
        .push("r.run_id ")
        .in_strings(&ids);
        for row in exec.fetch_all(q).await? {
            let run = PushRun::from_db_row(&row)?;
            notifications.runs.insert(run.id, run);
        }
    }

    let mut messages = request.messages;
    for run in notifications.runs.values() {
        messages.push(run.message);
        if let Some(reply_to) = run.source_reply_to {
            messages.push(reply_to);
        }
        if let Some(reply) = run.reply {
            messages.push(reply);
        }
    }
    let messages = sorted_unique_ids(messages);
    for chunk in batch_chunks(exec.dialect(), &messages) {
        let ids = id_strings(chunk);
        let mut q = exec.sql();
        q.push(
            "SELECT message_id, chat_id, thread_id, author, mentions_json, reply_to_id \
             FROM messages WHERE ",
        )
        .where_space()
        .push("message_id ")
        .in_strings(&ids);
        for row in exec.fetch_all(q).await? {
            let message = PushMessage::from_db_row(&row)?;
            notifications.messages.insert(message.id, message);
        }
    }

    let mut bots = request.bots;
    bots.extend(notifications.runs.values().map(|run| run.bot));
    let bots = sorted_unique_ids(bots);
    for chunk in batch_chunks(exec.dialect(), &bots) {
        let ids = id_strings(chunk);
        let mut q = exec.sql();
        q.push("SELECT bot_id, name FROM bots WHERE ")
            .where_space()
            .push("bot_id ")
            .in_strings(&ids);
        for row in exec.fetch_all(q).await? {
            let bot = required_id(row.get_str("bot_id")?)?;
            let name = row.get_str("name")?;
            notifications.bot_names.insert(bot, name);
        }
    }

    let task_ids = sorted_unique_ids(request.tasks);
    for chunk in batch_chunks(exec.dialect(), &task_ids) {
        let ids = id_strings(chunk);
        let mut q = exec.sql();
        q.push("SELECT ")
            .push(TASK_COLUMNS)
            .push(" FROM tasks WHERE ")
            .where_space()
            .push("task_id ")
            .in_strings(&ids);
        for row in exec.fetch_all(q).await? {
            let task = TaskRow::from_db_row(&row)?.into_view()?;
            notifications.tasks.insert(task.task, task);
        }
    }

    let mut task_threads = request.task_threads;
    for run in notifications.runs.values() {
        let thread = run
            .thread
            .or_else(|| {
                notifications
                    .messages
                    .get(&run.message)
                    .and_then(|message| message.thread)
            })
            .unwrap_or(run.message);
        task_threads.push((run.chat, thread));
    }
    task_threads.sort_unstable();
    task_threads.dedup();
    for chunk in task_threads.chunks(COLD_READ_PAIR_CHUNK) {
        let mut q = exec.sql();
        q.non_persistent()
            .push("SELECT group_id, thread_id FROM tasks WHERE ")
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
            let group = required_id(row.col_str(0)?)?;
            let thread = required_id(row.col_str(1)?)?;
            notifications.task_threads.insert((group, thread));
        }
    }

    Ok(notifications)
}

pub(super) async fn read_pending_deliveries(
    exec: &mut DbExec<'_>,
    deliveries: PendingDeliveryQuery,
) -> Result<Vec<RunView>, StoreError> {
    let PendingDeliveryQuery {
        bot,
        chat,
        acting,
        cancelled,
    } = deliveries;
    let mut q = exec.sql();
    q.push("SELECT ")
        .push(RUN_DETAIL_COLUMNS)
        .push(" FROM runs")
        .indexed_by("runs_pending_delivery")
        .push(" WHERE ")
        .where_space()
        .push("bot_id = ")
        .bind(bot);
    if let Some(chat) = chat {
        q.push(" AND chat_id = ").bind(chat);
    }
    if let Some(acting) = acting {
        q.push(" AND acting_id = ").bind(acting);
    }
    // The partial index carries the terminal statuses; a pump that excludes
    // stopped children keeps the predicate usable and filters that status out.
    q.push(" AND subagent IS NOT NULL AND delivered = 0 AND status IN (")
        .push(TERMINAL_RUN_STATUSES)
        .push(")");
    if !cancelled {
        q.push(" AND status <> 'cancelled'");
    }
    q.push(" ORDER BY seq ASC");
    let mut runs = exec
        .fetch_all(q)
        .await?
        .iter()
        .map(|row| RunRow::from_db_row(row)?.into_view())
        .collect::<Result<Vec<_>, _>>()?;
    if !runs.is_empty() {
        let message_ids = sorted_unique_ids(runs.iter().map(|run| run.message).collect());
        let mut threads_by_anchor: HashMap<(Id, Id), Id> = HashMap::new();
        for chunk in batch_chunks(exec.dialect(), &message_ids) {
            let ids = id_strings(chunk);
            let mut anchor_q = exec.sql();
            anchor_q
                .push("SELECT message_id, chat_id, thread_id FROM messages WHERE ")
                .where_space()
                .push("message_id ")
                .in_strings(&ids)
                .push(" AND thread_id IS NOT NULL");
            for row in exec.fetch_all(anchor_q).await? {
                let message_id = required_id(row.col_str(0)?)?;
                let chat_id = required_id(row.col_str(1)?)?;
                if let Some(thread_id) = row.col_opt_str(2)? {
                    let thread_id = thread_id
                        .parse()
                        .map_err(|_| corrupt("invalid anchor message thread id"))?;
                    threads_by_anchor.insert((message_id, chat_id), thread_id);
                }
            }
        }
        for run in &mut runs {
            if let Some(&thread_id) = threads_by_anchor.get(&(run.message, run.chat)) {
                run.thread_id = Some(thread_id);
            }
        }
    }
    Ok(runs)
}

pub(super) async fn read_run_status_counts(
    exec: &mut DbExec<'_>,
) -> Result<RunStatusCounts, StoreError> {
    let mut counts = RunStatusCounts::default();
    let mut q = exec.sql();
    q.push("SELECT status, COUNT(*) AS count FROM runs WHERE ")
        .where_space()
        .push("status IN ('queued', 'running', 'waiting') GROUP BY status");
    for row in exec.fetch_all(q).await? {
        let (status, count) = run_status_count_from_row(&row)?;
        match status {
            RunStatus::Queued => counts.queued = count,
            RunStatus::Running => counts.running = count,
            RunStatus::Waiting => counts.waiting = count,
            RunStatus::Succeeded | RunStatus::Failed | RunStatus::Cancelled => {}
        }
    }
    Ok(counts)
}

pub(super) async fn read_metrics(exec: &mut DbExec<'_>) -> Result<ProjectionMetrics, StoreError> {
    let status = read_run_status_counts(exec).await?;
    let mut approvals_q = exec.sql();
    approvals_q
        .push("SELECT COUNT(*) FROM approvals")
        .indexed_by("approvals_pending")
        .push(" WHERE ")
        .where_space()
        .push("decided IS NULL AND expired = 0");
    let approvals_pending = u64::try_from(exec.fetch_i64(approvals_q).await?)
        .map_err(|_| corrupt("projected Approval count is negative"))?;

    let mut recent_q = exec.sql();
    recent_q
        .push(
            "SELECT run_id, bot_id, status, seq, started_seq, usage_seq, \
             usage_uncached_input, usage_cache_read, usage_cache_write, \
             usage_output, usage_reasoning, usage_web_search_requests FROM runs",
        )
        .where_space_only()
        .push(" ORDER BY seq DESC LIMIT 10");
    let recent_runs = exec
        .fetch_all(recent_q)
        .await?
        .iter()
        .map(ProjectionRecentRun::from_db_row)
        .collect::<Result<Vec<_>, _>>()?;

    Ok(ProjectionMetrics {
        queued: status.queued,
        running: status.running,
        waiting: status.waiting,
        approvals_pending,
        recent_runs,
    })
}

pub(super) async fn read_bot_replied_since(
    exec: &mut DbExec<'_>,
    query: BotReplyQuery,
) -> Result<bool, StoreError> {
    let mut q = exec.sql();
    q.push("SELECT EXISTS(SELECT 1 FROM messages WHERE ")
        .where_space()
        .push("chat_id = ")
        .bind(query.chat);
    match query.thread {
        Some(thread) => {
            q.push(" AND thread_id = ").bind(thread);
        }
        None => {
            q.push(" AND thread_id IS NULL");
        }
    }
    q.push(" AND seq > ")
        .bind(query.after.as_i64())
        .push(" AND seq <= ")
        .bind(query.upto.as_i64())
        .push(" AND bot_id IS NOT NULL)");
    Ok(exec.fetch_bool(q).await?)
}

pub(super) async fn read_handoff_count(
    exec: &mut DbExec<'_>,
    request: HandoffBudgetRequest,
) -> Result<u64, StoreError> {
    let mut q = exec.sql();
    q.push("SELECT COUNT(*) FROM messages WHERE ")
        .where_space()
        .push("chat_id = ")
        .bind(request.chat);
    match request.thread {
        Some(thread) => {
            q.push(" AND thread_id = ").bind(thread);
        }
        None => {
            q.push(" AND thread_id IS NULL");
        }
    }
    q.push(
        " AND handoff_json IS NOT NULL \
         AND seq > (SELECT COALESCE(MAX(seq), 0) FROM messages WHERE ",
    )
    .where_space()
    .push("chat_id = ")
    .bind(request.chat);
    match request.thread {
        Some(thread) => {
            q.push(" AND thread_id = ").bind(thread);
        }
        None => {
            q.push(" AND thread_id IS NULL");
        }
    }
    q.push(" AND bot_id IS NULL)");
    total(exec.fetch_i64(q).await?).map_err(StoreError::from)
}

pub(super) async fn read_lane_runs(
    exec: &mut DbExec<'_>,
    query: LaneRunQuery,
) -> Result<LaneRuns, StoreError> {
    let (queued, active_run) = match query.subagent {
        Some(subagent) => {
            let mut queued_q = exec.sql();
            queued_q
                .push("SELECT run_id FROM runs")
                .indexed_by("runs_active_subagent")
                .push(" WHERE ")
                .where_space()
                .push("bot_id = ")
                .bind(query.bot)
                .push(" AND subagent = ")
                .bind(subagent)
                .push(
                    " AND subagent IS NOT NULL \
                     AND status IN ('queued', 'running', 'waiting') AND status = 'queued' \
                     ORDER BY seq ASC LIMIT 1",
                );
            let queued_id = exec.fetch_opt_str(queued_q).await?;

            let mut active_q = exec.sql();
            active_q
                .push("SELECT run_id FROM runs")
                .indexed_by("runs_active_subagent")
                .push(" WHERE ")
                .where_space()
                .push("bot_id = ")
                .bind(query.bot)
                .push(" AND subagent = ")
                .bind(subagent)
                .push(
                    " AND subagent IS NOT NULL \
                     AND status IN ('queued', 'running', 'waiting') \
                     AND status IN ('running', 'waiting') \
                     ORDER BY seq ASC LIMIT 1",
                );
            let active_id = exec.fetch_opt_str(active_q).await?;
            (parse_id(queued_id)?, parse_id(active_id)?)
        }
        None => {
            let mut queued_q = exec.sql();
            if let Some(chat) = query.chat {
                queued_q
                    .push("SELECT run_id FROM runs")
                    .indexed_by("runs_active_bot_chat")
                    .push(" WHERE ")
                    .where_space()
                    .push("bot_id = ")
                    .bind(query.bot)
                    .push(" AND chat_id = ")
                    .bind(chat);
                match query.thread {
                    Some(thread) => {
                        queued_q.push(" AND thread_id = ").bind(thread);
                    }
                    None => {
                        queued_q.push(" AND thread_id IS NULL");
                    }
                }
                queued_q.push(
                    " AND subagent IS NULL \
                     AND status IN ('queued', 'running') AND status = 'queued' \
                     ORDER BY seq ASC LIMIT 1",
                );
            } else {
                queued_q
                    .push("SELECT run_id FROM runs")
                    .indexed_by("runs_active_bot")
                    .push(" WHERE ")
                    .where_space()
                    .push("bot_id = ")
                    .bind(query.bot)
                    .push(
                        " AND subagent IS NULL \
                         AND status IN ('queued', 'running') AND status = 'queued' \
                         ORDER BY seq ASC LIMIT 1",
                    );
            }
            let queued_id = exec.fetch_opt_str(queued_q).await?;
            // A Main lane does not block its own queue on a working Run.
            (parse_id(queued_id)?, None)
        }
    };
    Ok(LaneRuns { queued, active_run })
}

pub(super) async fn read_active_main_runs(
    exec: &mut DbExec<'_>,
    bot: Id,
) -> Result<Vec<ActiveMainRun>, StoreError> {
    let mut q = exec.sql();
    q.push("SELECT run_id, chat_id, thread_id FROM runs")
        .indexed_by("runs_active_bot")
        .push(" WHERE ")
        .where_space()
        .push("bot_id = ")
        .bind(bot)
        .push(
            " AND subagent IS NULL \
             AND status IN ('queued', 'running') \
             ORDER BY seq ASC",
        );
    exec.fetch_all(q)
        .await?
        .into_iter()
        .map(|row| {
            Ok(ActiveMainRun {
                run: required_id(row.col_str(0)?)?,
                chat: required_id(row.col_str(1)?)?,
                thread: parse_id(row.col_opt_str(2)?)?,
            })
        })
        .collect()
}

pub(super) async fn read_active_subagent_runs(
    exec: &mut DbExec<'_>,
    bot: Id,
) -> Result<Vec<ActiveSubagentRun>, StoreError> {
    let mut q = exec.sql();
    q.push("SELECT run_id, subagent FROM runs")
        .indexed_by("runs_active_subagent")
        .push(" WHERE ")
        .where_space()
        .push("bot_id = ")
        .bind(bot)
        .push(
            " AND subagent IS NOT NULL \
             AND status IN ('queued', 'running', 'waiting') \
             ORDER BY seq ASC",
        );
    exec.fetch_all(q)
        .await?
        .into_iter()
        .map(|row| {
            Ok(ActiveSubagentRun {
                run: required_id(row.col_str(0)?)?,
                subagent: required_id(row.col_str(1)?)?,
            })
        })
        .collect()
}

pub(super) async fn read_delivery_context(
    exec: &mut DbExec<'_>,
    query: DeliveryContextQuery,
) -> Result<DeliveryContext, StoreError> {
    let mut active_q = exec.sql();
    active_q
        .push("SELECT run_id FROM runs")
        .indexed_by("runs_active_bot")
        .push(" WHERE ")
        .where_space()
        .push("bot_id = ")
        .bind(query.bot)
        .push(" AND subagent IS NULL AND status IN ('queued', 'running') AND chat_id = ")
        .bind(query.chat)
        .push(" AND acting_id = ")
        .bind(query.acting);
    match query.thread {
        Some(thread) => {
            active_q.push(" AND thread_id = ").bind(thread);
        }
        None => {
            active_q.push(" AND thread_id IS NULL");
        }
    }
    let active_runs = exec
        .fetch_all(active_q)
        .await?
        .into_iter()
        .map(|row| required_id(row.col_str(0)?))
        .collect::<Result<Vec<_>, _>>()?;

    let deliveries_since_user = if query.include_budget {
        // A User Message always resets the count. A Board Task's budget also
        // starts at its own claim: the later of the two cursors is where its
        // deliveries count, so a reopened Task inherits none of the claim
        // before it and a Task Thread still resets on what the User wrote.
        let mut user_q = exec.sql();
        user_q
            .push("SELECT COALESCE(MAX(seq), 0) FROM messages WHERE ")
            .where_space()
            .push("chat_id = ")
            .bind(query.chat);
        match query.thread {
            Some(thread) => {
                user_q.push(" AND thread_id = ").bind(thread);
            }
            None => {
                user_q.push(" AND thread_id IS NULL");
            }
        }
        user_q.push(" AND bot_id IS NULL");
        let last_user = exec.fetch_i64(user_q).await?;
        let last_user = match query.since {
            Some(since) => last_user.max(since.as_i64()),
            None => last_user,
        };

        let mut count_q = exec.sql();
        count_q
            .push("SELECT COUNT(*) FROM runs AS r")
            .indexed_by("runs_chat_seq")
            .push(" WHERE ")
            .where_space_of("r")
            .push("r.chat_id = ")
            .bind(query.chat)
            .push(" AND r.seq > ")
            .bind(last_user)
            .push(" AND r.bot_id = ")
            .bind(query.bot)
            .push(" AND r.acting_id = ")
            .bind(query.acting)
            .push(" AND r.origin = 'subagent_delivery'");
        // The two budgets never share a delivery: a Board Task counts the
        // deliveries its claim continued, and a Chat or Group Thread counts the
        // ordinary ones. Counting both on one side would let the other starve
        // at a limit of one.
        count_q.push(if query.claim_deliveries_only {
            " AND r.subagent_parent IS NOT NULL"
        } else {
            " AND r.subagent_parent IS NULL"
        });
        count_q
            .push(" AND (SELECT m.thread_id FROM messages AS m WHERE ")
            .join_space("m", "r")
            .push("m.message_id = r.message_id AND m.chat_id = r.chat_id)");
        match query.thread {
            Some(thread) => {
                count_q.push(" = ").bind(thread);
            }
            None => {
                count_q.push(" IS NULL");
            }
        }
        total(exec.fetch_i64(count_q).await?)?
    } else {
        0
    };

    Ok(DeliveryContext {
        active_runs,
        deliveries_since_user,
    })
}

pub(super) async fn read_queue_place(
    exec: &mut DbExec<'_>,
    query: QueuePlaceQuery,
) -> Result<u32, StoreError> {
    let mut q = exec.sql();
    q.push("SELECT COUNT(*) FROM runs")
        .indexed_by("runs_active_bot_chat")
        .push(" WHERE ")
        .where_space()
        .push("bot_id = ")
        .bind(query.bot)
        .push(" AND chat_id = ")
        .bind(query.chat);
    match query.thread {
        Some(thread) => {
            q.push(" AND thread_id = ").bind(thread);
        }
        None => {
            q.push(" AND thread_id IS NULL");
        }
    }
    q.push(" AND subagent IS NULL AND status IN ('queued', 'running') AND seq < ")
        .bind(query.before.as_i64());
    let active = exec.fetch_i64(q).await?;
    active
        .checked_add(1)
        .and_then(|place| u32::try_from(place).ok())
        .ok_or_else(|| corrupt("queue place is out of range"))
}

pub(super) async fn read_active_task_for_run(
    exec: &mut DbExec<'_>,
    run: Id,
) -> Result<Option<Id>, StoreError> {
    let mut q = exec.sql();
    q.push("SELECT task_id FROM tasks")
        .indexed_by("tasks_active_run")
        .push(" WHERE ")
        .where_space()
        .push("active_run_id = ")
        .bind(run)
        .push(" LIMIT 1");
    parse_id(exec.fetch_opt_str(q).await?)
}

pub(super) async fn read_steer_messages(
    exec: &mut DbExec<'_>,
    chat: Id,
    message_ids: Vec<Id>,
) -> Result<SteerMessages, StoreError> {
    let mut messages = HashMap::new();
    let mut file_ids = Vec::new();
    let unique_messages = sorted_unique_ids(message_ids);
    for chunk in batch_chunks(exec.dialect(), &unique_messages) {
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
            file_ids.extend(message.file_ids());
            messages.insert(message.id, message);
        }
    }
    let mut files = HashMap::new();
    let unique_files = sorted_unique_ids(file_ids);
    for chunk in batch_chunks(exec.dialect(), &unique_files) {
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
            files.insert(file.id, file);
        }
    }
    Ok(SteerMessages { messages, files })
}
