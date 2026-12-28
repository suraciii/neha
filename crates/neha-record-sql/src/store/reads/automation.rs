//! Automation ballooning reads: active runs, occurrences, admissions,
//! baseline, history, and wakeup hydration.

use super::*;

pub(super) async fn read_automation_active_runs(
    exec: &mut DbExec<'_>,
    work: Option<Id>,
) -> Result<Vec<Id>, StoreError> {
    let mut q = exec.sql();
    q.push("SELECT run_id FROM runs")
        .indexed_by("runs_standing_active")
        .push(" WHERE ")
        .where_space()
        .push("origin IN ('automation', 'standing_work') AND status IN ('queued', 'running', 'waiting')");
    if let Some(work) = work {
        q.push(" AND standing_work_id = ").bind(work);
    }
    q.push(" ORDER BY seq ASC");
    exec.fetch_all(q)
        .await?
        .into_iter()
        .map(|row| required_id(row.col_str(0)?))
        .collect()
}

pub(super) async fn read_automation_occurrence(
    exec: &mut DbExec<'_>,
    work: Id,
    scheduled_at: Timestamp,
) -> Result<AutomationOccurrence, StoreError> {
    let mut firing_q = exec.sql();
    firing_q
        .push(
            "SELECT scheduled_at, fired_at, outcome_json, run_status, run_error \
             FROM standing_firings WHERE ",
        )
        .where_space()
        .push("work_id = ")
        .bind(work)
        .push(" AND scheduled_at = ")
        .bind(scheduled_at)
        .push(" LIMIT 1");
    let firing = exec
        .fetch_optional(firing_q)
        .await?
        .as_ref()
        .map(|row| AutomationHistoryRow::from_db_row(row)?.into_view())
        .transpose()?;

    let mut check_q = exec.sql();
    check_q
        .push("SELECT run_id FROM runs")
        .indexed_by("runs_standing_quiet")
        .push(" WHERE ")
        .where_space()
        .push("quiet = 1 AND standing_work_id = ")
        .bind(work)
        .push(" AND standing_scheduled_at = ")
        .bind(scheduled_at)
        .push(" ORDER BY seq ASC LIMIT 1");
    let check_id = exec.fetch_opt_str(check_q).await?;
    Ok(AutomationOccurrence {
        firing,
        check_run: parse_id(check_id)?,
    })
}

pub(super) async fn read_automation_handled_occurrences(
    exec: &mut DbExec<'_>,
    work: Id,
    from: Timestamp,
    until: Option<Timestamp>,
) -> Result<BTreeSet<Timestamp>, StoreError> {
    let mut fired_q = exec.sql();
    fired_q
        .push("SELECT scheduled_at FROM standing_firings WHERE ")
        .where_space()
        .push("work_id = ")
        .bind(work)
        .push(" AND scheduled_at >= ")
        .bind(from);
    if let Some(until) = until {
        fired_q.push(" AND scheduled_at <= ").bind(until);
    }
    let fired = exec.fetch_all(fired_q).await?;

    let mut checked_q = exec.sql();
    checked_q
        .push("SELECT DISTINCT standing_scheduled_at FROM runs")
        .indexed_by("runs_standing_quiet")
        .push(" WHERE ")
        .where_space()
        .push("quiet = 1 AND standing_work_id = ")
        .bind(work)
        .push(" AND standing_scheduled_at >= ")
        .bind(from);
    if let Some(until) = until {
        checked_q.push(" AND standing_scheduled_at <= ").bind(until);
    }
    let checked = exec.fetch_all(checked_q).await?;

    let mut handled = BTreeSet::new();
    for row in fired.into_iter().chain(checked) {
        let micros = row.col_i64(0)?;
        let timestamp = Timestamp::from_microseconds(micros)
            .ok_or_else(|| corrupt("Automation occurrence timestamp is out of range"))?;
        handled.insert(timestamp);
    }
    Ok(handled)
}

pub(super) async fn read_automation_unfired_checks(
    exec: &mut DbExec<'_>,
) -> Result<Vec<Id>, StoreError> {
    let mut q = exec.sql();
    q.push("SELECT r.run_id FROM runs AS r")
        .indexed_by("runs_standing_quiet")
        .push(" WHERE ")
        .where_space_of("r")
        .push("r.quiet = 1 AND r.status IN (")
        .push(TERMINAL_RUN_STATUSES)
        .push(
            ") AND r.standing_work_id IS NOT NULL \
             AND r.standing_scheduled_at IS NOT NULL \
             AND NOT EXISTS (SELECT 1 FROM standing_firings AS f WHERE ",
        )
        .join_space("f", "r")
        .push(
            "f.work_id = r.standing_work_id AND f.scheduled_at = r.standing_scheduled_at) \
             ORDER BY r.seq ASC",
        );
    exec.fetch_all(q)
        .await?
        .into_iter()
        .map(|row| required_id(row.col_str(0)?))
        .collect()
}

pub(crate) async fn read_wakeup_hydration(
    exec: &mut DbExec<'_>,
    request: WakeupHydrationRequest,
) -> Result<WakeupHydration, StoreError> {
    let mut hydration = WakeupHydration::default();
    let mut works = request.works;
    works.sort_by_key(|(id, _)| *id);
    works.dedup_by_key(|(id, _)| *id);

    for &(work_id, next_due) in &works {
        let mut q = exec.sql();
        q.push("SELECT scheduled_at FROM standing_firings WHERE ")
            .where_space()
            .push("work_id = ")
            .bind(work_id);
        if let Some(anchor) = next_due {
            q.push(" AND scheduled_at >= ")
                .bind(anchor.as_microseconds());
        }
        q.push(" ORDER BY scheduled_at ASC");
        for row in exec.fetch_all(q).await? {
            let at = Timestamp::from_microseconds(row.col_i64(0)?)
                .ok_or_else(|| corrupt("Automation firing scheduled_at is out of range"))?;
            hydration
                .automation_firings
                .entry(work_id)
                .or_default()
                .push(at);
        }

        // Only live works with an active `effective_next_due` anchor can match
        // quiet Runs (`WakeupState::record_occurrence` is a no-op when
        // `effective_next_due` is `None` or `scheduled_at < next_due`).
        // Querying per active work keeps `INDEXED BY runs_standing_quiet`
        // selective and never loads historical quiet Runs from deleted works.
        if let Some(anchor) = next_due {
            let mut quiet_q = exec.sql();
            quiet_q
                .push(
                    "SELECT run_id, standing_work_id, bot_id, chat_id, standing_scheduled_at \
                     FROM runs",
                )
                .indexed_by("runs_standing_quiet")
                .push(" WHERE ")
                .where_space()
                .push("quiet = 1 AND standing_work_id = ")
                .bind(work_id)
                .push(" AND standing_scheduled_at >= ")
                .bind(anchor.as_microseconds())
                .push(" ORDER BY seq ASC");
            for row in exec.fetch_all(quiet_q).await? {
                let scheduled_at = Timestamp::from_microseconds(row.col_i64(4)?)
                    .ok_or_else(|| corrupt("Automation quiet run scheduled_at is out of range"))?;
                hydration.quiet_runs.push(WakeupQuietRun {
                    run: required_id(row.col_str(0)?)?,
                    work: required_id(row.col_str(1)?)?,
                    bot: required_id(row.col_str(2)?)?,
                    chat: required_id(row.col_str(3)?)?,
                    scheduled_at,
                });
            }
        }
    }

    let mut approval_exp_q = exec.sql();
    approval_exp_q
        .push(
            "SELECT approval_id, run_id, bot_id, chat_id, expires_at \
             FROM approvals",
        )
        .indexed_by("approvals_pending")
        .push(" WHERE ")
        .where_space()
        .push("decided IS NULL AND expired = 0 AND expires_at IS NOT NULL");
    for row in exec.fetch_all(approval_exp_q).await? {
        let expires_at = Timestamp::from_microseconds(row.col_i64(4)?)
            .ok_or_else(|| corrupt("Approval expires_at is out of range"))?;
        hydration.pending_expiries.push(PendingWaitExpiry {
            wait: ExpirableWait::Approval(required_id(row.col_str(0)?)?),
            run: required_id(row.col_str(1)?)?,
            bot: required_id(row.col_str(2)?)?,
            chat: required_id(row.col_str(3)?)?,
            expires_at,
        });
    }

    let mut vault_exp_q = exec.sql();
    vault_exp_q
        .push(
            "SELECT request_id, run_id, bot_id, chat_id, expires_at \
             FROM vault_requests",
        )
        .indexed_by("vault_requests_pending")
        .push(" WHERE ")
        .where_space()
        .push(
            "saved = 0 AND declined = 0 AND expired = 0 AND answered = 0 \
             AND granted_entry_id IS NULL AND expires_at IS NOT NULL",
        );
    for row in exec.fetch_all(vault_exp_q).await? {
        let expires_at = Timestamp::from_microseconds(row.col_i64(4)?)
            .ok_or_else(|| corrupt("Vault request expires_at is out of range"))?;
        hydration.pending_expiries.push(PendingWaitExpiry {
            wait: ExpirableWait::Credential(required_id(row.col_str(0)?)?),
            run: required_id(row.col_str(1)?)?,
            bot: required_id(row.col_str(2)?)?,
            chat: required_id(row.col_str(3)?)?,
            expires_at,
        });
    }

    let mut denied_q = exec.sql();
    denied_q
        .push("SELECT r.run_id FROM runs AS r JOIN approvals AS a ON ")
        .join_space("a", "r")
        .push("a.approval_id = r.approval_id WHERE ")
        .where_space_of("r")
        .push("r.status = 'waiting' AND r.approval_id IS NOT NULL AND a.decided = 0");
    for row in exec.fetch_all(denied_q).await? {
        hydration
            .denied_waiting_runs
            .push(required_id(row.col_str(0)?)?);
    }

    Ok(hydration)
}

pub(super) async fn read_automation_history(
    exec: &mut DbExec<'_>,
    work: Id,
    limit: usize,
) -> Result<Option<Vec<AutomationFireView>>, StoreError> {
    let mut legacy_q = exec.sql();
    legacy_q
        .push("SELECT COUNT(*) FROM standing_firings WHERE ")
        .where_space()
        .push("work_id = ")
        .bind(work)
        .push(" AND seq IS NULL");
    if exec.fetch_i64(legacy_q).await? != 0 {
        return Ok(None);
    }
    let limit = read_limit(Some(limit))?.expect("an Automation history limit");
    let mut q = exec.sql();
    q.push(
        "SELECT scheduled_at, fired_at, outcome_json, run_status, run_error \
         FROM standing_firings WHERE ",
    )
    .where_space()
    .push("work_id = ")
    .bind(work)
    .push(" ORDER BY seq DESC, fired_at DESC, scheduled_at DESC LIMIT ")
    .bind(limit);
    exec.fetch_all(q)
        .await?
        .iter()
        .map(|row| AutomationHistoryRow::from_db_row(row)?.into_view())
        .collect::<Result<Vec<_>, _>>()
        .map_err(StoreError::from)
        .map(Some)
}

pub(super) async fn read_automation_admissions_in_window(
    exec: &mut DbExec<'_>,
    since: Timestamp,
    until: Timestamp,
    excluded: Option<Id>,
) -> Result<u64, StoreError> {
    let since_us = since.as_microseconds();
    let until_us = until.as_microseconds();

    // 1. Admitted firings already recorded in `automation_firings`
    //    (backed by partial index `standing_firings_admitted`).
    let mut fired_q = exec.sql();
    fired_q
        .push("SELECT COUNT(*) FROM standing_firings WHERE ")
        .where_space()
        .push("run_id IS NOT NULL AND fired_at > ")
        .bind(since_us)
        .push(" AND fired_at <= ")
        .bind(until_us);
    if let Some(excluded) = excluded {
        fired_q.push(" AND run_id <> ").bind(excluded);
    }
    let fired = exec.fetch_i64(fired_q).await?;

    // 2. Plus in-flight / unfired quiet Watcher checks in the same window that
    //    have not yet written `AutomationFired` (reserves the slot until the
    //    check either stays quiet or transfers its slot on escalation).
    //    `runs.queued_at` records the `RunQueued` instant in `(since, until]`.
    let unfired_quiet = if event_facts_readable(exec).await? {
        read_unfired_quiet_admissions_from_runs(exec, since_us, until_us, excluded).await?
    } else {
        read_unfired_quiet_admissions_from_events(exec, since_us, until_us, excluded).await?
    };
    Ok(u64::try_from(fired.saturating_add(unfired_quiet)).unwrap_or(0))
}

/// Counts quiet Automation checks queued in `(since_us, until_us]` from their
/// projected `runs.queued_at` instant.
async fn read_unfired_quiet_admissions_from_runs(
    exec: &mut DbExec<'_>,
    since_us: i64,
    until_us: i64,
    excluded: Option<Id>,
) -> Result<i64, StoreError> {
    let mut q = exec.sql();
    q.push("SELECT COUNT(*) FROM runs AS r")
        .indexed_by("runs_queued_at")
        .push(" WHERE ")
        .where_space_of("r")
        .push("r.queued_at > ")
        .bind(since_us)
        .push(" AND r.queued_at <= ")
        .bind(until_us)
        .push(
            " AND r.quiet = 1 AND r.origin IN ('automation', 'standing_work') \
              AND r.standing_work_id IS NOT NULL AND r.standing_scheduled_at IS NOT NULL",
        );
    if let Some(excluded) = excluded {
        q.push(" AND r.run_id <> ").bind(excluded);
    }
    q.push(" AND NOT EXISTS (SELECT 1 FROM standing_firings AS f WHERE ")
        .join_space("f", "r")
        .push("f.work_id = r.standing_work_id AND f.scheduled_at = r.standing_scheduled_at)");
    Ok(exec.fetch_i64(q).await?)
}

/// Counts quiet Automation checks queued in `(since_us, until_us]` from the
/// `events` table.
///
/// Only the pre-schema-77 PostgreSQL mixed-version fallback uses this read.
async fn read_unfired_quiet_admissions_from_events(
    exec: &mut DbExec<'_>,
    since_us: i64,
    until_us: i64,
    excluded: Option<Id>,
) -> Result<i64, StoreError> {
    // First bound the `(since, until]` window to `[min_seq, max_seq]` via
    // `events_at` so `runs` scans only Runs from the last hour via
    // `runs_seq_desc` rather than every historical quiet Run.
    let mut bounds_q = exec.sql();
    bounds_q
        .push("SELECT MIN(seq), MAX(seq) FROM events WHERE ")
        .where_space()
        .push("at > ")
        .bind(since_us)
        .push(" AND at <= ")
        .bind(until_us);
    let bounds_row = exec.fetch_one(bounds_q).await?;
    let (Some(min_seq), Some(max_seq)) = (bounds_row.col_opt_i64(0)?, bounds_row.col_opt_i64(1)?)
    else {
        return Ok(0);
    };

    let mut quiet_q = exec.sql();
    quiet_q
        .push("SELECT COUNT(*) FROM runs AS r")
        .indexed_by("runs_seq_desc")
        .push(" JOIN events AS e ON ")
        .join_space("e", "r")
        .push("e.seq = r.seq WHERE ")
        .where_space_of("r")
        .push("r.seq >= ")
        .bind(min_seq)
        .push(" AND r.seq <= ")
        .bind(max_seq)
        .push(
            " AND r.quiet = 1 AND r.origin IN ('automation', 'standing_work') \
              AND r.standing_work_id IS NOT NULL AND r.standing_scheduled_at IS NOT NULL",
        );
    if let Some(excluded) = excluded {
        quiet_q.push(" AND r.run_id <> ").bind(excluded);
    }
    quiet_q
        .push(" AND e.at > ")
        .bind(since_us)
        .push(" AND e.at <= ")
        .bind(until_us)
        .push(" AND NOT EXISTS (SELECT 1 FROM standing_firings AS f WHERE ")
        .join_space("f", "r")
        .push("f.work_id = r.standing_work_id AND f.scheduled_at = r.standing_scheduled_at)");
    Ok(exec.fetch_i64(quiet_q).await?)
}

pub(super) async fn read_automation_baseline(
    exec: &mut DbExec<'_>,
    request: AutomationBaselineRequest,
) -> Result<Option<neha::computer::ShellOutput>, StoreError> {
    let Some((command, interval, generation)) = request.comparable_identity() else {
        return Ok(None);
    };
    let manual = i64::from(request.manual);
    let initial_scheduled_at = request.scheduled_at.as_microseconds();
    let initial_seq = request.seq.as_i64();

    // 1. Preserve legacy pre-v38 fallback: if any prior quiet Run of this Work
    //    lacks its Watcher identity columns, fall back to Hot state.
    let mut legacy_q = exec.sql();
    legacy_q
        .push("SELECT EXISTS(SELECT 1 FROM runs WHERE ")
        .where_space()
        .push("standing_work_id = ")
        .bind(request.work)
        .push(" AND run_id <> ")
        .bind(request.current_run)
        .push(
            " AND quiet = 1 AND status IN ('succeeded', 'failed') \
             AND (standing_scheduled_at < ",
        )
        .bind(initial_scheduled_at)
        .push(" OR (standing_scheduled_at = ")
        .bind(initial_scheduled_at)
        .push(" AND seq < ")
        .bind(initial_seq)
        .push(
            ")) AND (standing_command IS NULL OR standing_interval IS NULL \
             OR standing_generation IS NULL OR standing_manual IS NULL))",
        );
    if exec.fetch_bool(legacy_q).await? {
        return Ok(None);
    }

    // 2. Walk prior matching quiet Runs in bounded keyset pages (index-backed by
    //    `runs_standing_baseline`), verify firing proof via point lookups on
    //    `automation_firings`, and point-read the last action's `shell_json`
    //    directly from `run_actions` (zero `runs.actions_json` reads).
    const PAGE_LIMIT: i64 = 32;
    let mut cursor_scheduled_at = initial_scheduled_at;
    let mut cursor_seq = initial_seq;
    loop {
        let mut runs_q = exec.sql();
        runs_q
            .push("SELECT run_id, standing_scheduled_at, seq FROM runs WHERE ")
            .where_space()
            .push("standing_work_id = ")
            .bind(request.work)
            .push(" AND run_id <> ")
            .bind(request.current_run)
            .push(" AND quiet = 1 AND status IN ('succeeded', 'failed') AND standing_command = ")
            .bind(command)
            .push(" AND standing_interval = ")
            .bind(interval)
            .push(" AND standing_generation = ")
            .bind(generation)
            .push(" AND standing_manual = ")
            .bind(manual)
            .push(" AND (standing_scheduled_at < ")
            .bind(cursor_scheduled_at)
            .push(" OR (standing_scheduled_at = ")
            .bind(cursor_scheduled_at)
            .push(" AND seq < ")
            .bind(cursor_seq)
            .push(")) ORDER BY standing_scheduled_at DESC, seq DESC LIMIT ")
            .bind(PAGE_LIMIT);
        let rows = exec.fetch_all(runs_q).await?;
        if rows.is_empty() {
            return Ok(None);
        }
        let page_len = rows.len() as i64;
        for row in &rows {
            let run_id_str = row.get_str("run_id")?;
            let Some(row_scheduled_at) = row.get_opt_i64("standing_scheduled_at")? else {
                return Ok(None);
            };
            let row_seq = row.get_i64("seq")?;
            cursor_scheduled_at = row_scheduled_at;
            cursor_seq = row_seq;

            let Ok(run_id) = run_id_str.parse::<Id>() else {
                return Ok(None);
            };
            let mut firing_q = exec.sql();
            firing_q
                .push("SELECT outcome_json FROM standing_firings WHERE ")
                .where_space()
                .push("work_id = ")
                .bind(request.work)
                .push(" AND (scheduled_at = ")
                .bind(row_scheduled_at)
                .push(" OR run_id = ")
                .bind(run_id)
                .push(")");
            let outcomes = exec
                .fetch_all(firing_q)
                .await?
                .into_iter()
                .map(|r| r.col_str(0))
                .collect::<Result<Vec<_>, _>>()?;
            let Some(baselines) = neha_record::store::read::automation_baseline_runs(outcomes)
            else {
                return Ok(None);
            };
            if !baselines.contains(&run_id) {
                continue;
            }
            let mut action_q = exec.sql();
            action_q
                .push("SELECT shell_json FROM run_actions WHERE ")
                .where_space()
                .push("run_id = ")
                .bind(run_id)
                .push(" ORDER BY step DESC, seq DESC, action_id DESC LIMIT 1");
            if let Some(action_row) = exec.fetch_optional(action_q).await?
                && let Some(shell_json) = action_row.get_opt_str("shell_json")?
            {
                let Ok(shell) = serde_json::from_str::<neha::computer::ShellOutput>(&shell_json)
                else {
                    return Ok(None);
                };
                return Ok(Some(shell));
            }
        }
        if page_len < PAGE_LIMIT {
            return Ok(None);
        }
    }
}
