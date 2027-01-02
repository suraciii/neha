//! Unified SQLite + PostgreSQL transactional command append path.
//!
//! Both backends own transaction setup, locking/fencing, PostgreSQL wakeup
//! indexing, and COMMIT handling; the complete inner append sequence lives
//! here once so write ordering, idempotency replay, auxiliary writes, entity
//! updates, and projection writes never diverge across backends.

use neha::id::Id;
use neha::record::EventDraft;
use neha::seq::Seq;
use neha::time::Timestamp;

use crate::db::DbExec;

use super::sql_error::SqlError as StoreError;
use super::{
    AppendPlanner, AppendRequest, AppendResult, PlannedAppend, SecretWrite, VaultValueWrite,
    auxiliary, billing,
};
use neha_record::store::append_rules;

fn corrupt(reason: impl Into<String>) -> StoreError {
    StoreError::Corrupt(reason.into())
}

/// Executes the shared transactional body of `append` and `append_planned`
/// inside the caller's already-open write transaction.
///
/// The caller owns transaction begin/commit, PostgreSQL writer fencing and
/// `space_next_wakeups` updates, `CommitUnknown` mapping, and post-commit
/// event metrics (`observe_recorded_events`).
pub(crate) async fn append_in_tx(
    exec: &mut DbExec<'_>,
    mut request: AppendRequest,
    planner: Option<AppendPlanner>,
) -> Result<PlannedAppend, StoreError> {
    // On PostgreSQL, lock `space_cursors FOR UPDATE` before reading `commands`
    // so concurrent writers serialize on the cursor row in a single lock order.
    let pg_last_seq = if exec.dialect().is_postgres() {
        Some(auxiliary::read_last_seq_for_update(exec).await?)
    } else {
        None
    };

    let mut existing_q = exec.sql();
    existing_q
        .push("SELECT actor_id, fingerprint, last_seq, result FROM commands WHERE ")
        .where_space()
        .push("command_id = ")
        .bind(request.command);
    if let Some(row) = exec.fetch_optional(existing_q).await? {
        let stored_actor = row
            .get_opt_str("actor_id")?
            .map(|actor| actor.parse::<Id>().map_err(|_| corrupt("command actor")))
            .transpose()?;
        let fingerprint = row.get_str("fingerprint")?;
        let last = row.get_i64("last_seq")?;
        let last_seq = Seq::from_i64(last).ok_or_else(|| corrupt("command cursor"))?;
        let stored = row.get_opt_str("result")?;
        let owner =
            stored_actor.or_else(|| stored.as_deref().and_then(auxiliary::legacy_result_actor));
        if owner != request.actor_id {
            return Err(StoreError::CommandActorMismatch(request.command));
        }
        let result = append_rules::replay_result(&request, &fingerprint, stored.as_deref())?;
        return Ok(PlannedAppend {
            result: AppendResult {
                events: Vec::new(),
                last_seq,
                existing: true,
                result,
            },
            plan: None,
        });
    }

    let min_reader_version = crate::projection::writer::read_min_reader_version(exec).await?;
    if exec.dialect() == crate::db::Dialect::Postgres
        && min_reader_version.unwrap_or(0) < neha::schema::THREAD_ARCHIVE_SCHEMA_VERSION
        && request
            .events
            .iter()
            .any(|draft| draft.kind == neha::record::EventKind::ThreadArchived)
    {
        return Err(StoreError::UpgradeRequired {
            kind: "neha.thread.archived".to_owned(),
        });
    }
    if exec.dialect() == crate::db::Dialect::Postgres
        && min_reader_version.unwrap_or(0) < neha::schema::TASK_STATUS_HONESTY_SCHEMA_VERSION
    {
        for draft in &mut request.events {
            if draft.kind == neha::record::EventKind::TaskCreated
                && draft.data.get("state").and_then(|value| value.as_str()) == Some("in_progress")
            {
                return Err(StoreError::UpgradeRequired {
                    kind: "neha.task.created".to_owned(),
                });
            }
            if draft.kind == neha::record::EventKind::TaskStateChanged {
                let data = &mut draft.data;
                let state = data.get("state").and_then(|value| value.as_str());
                let unbound_blocked =
                    state == Some("blocked") && data.get("run").is_none_or(|value| value.is_null());
                if state == Some("in_progress") || unbound_blocked {
                    return Err(StoreError::UpgradeRequired {
                        kind: "neha.task.state_changed".to_owned(),
                    });
                }
                // Schema 80 readers use `#[serde(deny_unknown_fields)]` on
                // `TaskStateChanged`: omit `source` until every reader is 81.
                if let Some(object) = data.as_object_mut() {
                    object.remove("source");
                }
            }
        }
    }
    if exec.dialect() == crate::db::Dialect::Postgres
        && min_reader_version.unwrap_or(0) < neha::schema::PAUSED_TASK_SCHEMA_VERSION
    {
        for draft in &request.events {
            if draft.kind == neha::record::EventKind::RunFinished
                && draft
                    .data
                    .get("stop_cause")
                    .is_some_and(|value| !value.is_null())
            {
                return Err(StoreError::UpgradeRequired {
                    kind: "neha.run.finished".to_owned(),
                });
            }
            if draft.kind == neha::record::EventKind::TaskStateChanged
                && draft.data.get("state").and_then(|value| value.as_str()) == Some("paused")
            {
                return Err(StoreError::UpgradeRequired {
                    kind: "neha.task.state_changed".to_owned(),
                });
            }
        }
    }
    if exec.dialect() == crate::db::Dialect::Postgres
        && min_reader_version.unwrap_or(0) < neha::schema::MCP_USER_OAUTH_CLIENTS_SCHEMA_VERSION
    {
        for draft in &request.events {
            if matches!(
                draft.kind,
                neha::record::EventKind::McpOAuthClientSet
                    | neha::record::EventKind::McpOAuthClientCleared
            ) && draft.data.get("user").is_some()
            {
                return Err(StoreError::UpgradeRequired {
                    kind: draft.kind.as_str().to_owned(),
                });
            }
        }
    }

    let expected_seq = match pg_last_seq {
        Some(seq) => seq,
        None => auxiliary::read_last_seq(exec).await?,
    };

    // A deferred wake fires in the same transaction as its `RunQueued` event:
    // a claim that lost a race with a cancel, reschedule, or another claim
    // rolls back the whole append instead of queueing a duplicate Run.
    if let Some(claim) = request.deferred_wake_claim.take() {
        let claimed = super::deferred_wake::claim_due_deferred_wake(
            exec,
            claim.bot,
            claim.chat,
            claim.thread,
            claim.expected_due_at,
            claim.now,
        )
        .await?;
        if claimed.is_none() {
            return Err(StoreError::DeferredWakeUnavailable);
        }
    }

    let at = request.at.unwrap_or_else(Timestamp::now);
    let finished_runs = append_rules::finished_runs(&request.events);
    let events = append_rules::event_batch(&request, expected_seq.as_i64(), at)?;
    let last_seq = append_rules::last_seq(&events);
    let drafts = request.events;
    // The planner runs after the backend has read the authoritative cursor
    // and `last_seq`. The live projection prebuilds its `CommitPlan`
    // before this transaction and the planner only checks that `expected_seq`
    // still matches, so no reducer or projection CPU runs while the write
    // transaction is open.
    let plan = if let Some(planner) = planner {
        Some(planner(expected_seq, &events, at)?)
    } else {
        None
    };

    for (draft, event) in drafts.into_iter().zip(&events) {
        insert_event(exec, event.seq, &draft, event.at, request.command).await?;
    }

    auxiliary::write_last_seq(exec, last_seq).await?;

    let stored_result = request
        .result
        .as_ref()
        .map(|result| {
            auxiliary::encode_command_result_for_storage_with_min_reader(
                min_reader_version,
                request.actor_id,
                result,
            )
        })
        .transpose()?;
    let first_seq = events.first().expect("nonempty append").seq.as_i64();
    let mut cmd_insert = exec.sql();
    cmd_insert
        .insert("commands")
        .col("command_id", request.command)
        .col("actor_id", request.actor_id)
        .col("fingerprint", request.fingerprint)
        .col("first_seq", first_seq)
        .col("last_seq", last_seq.as_i64())
        .col("result", stored_result)
        .col("created_at", at.as_microseconds())
        .finish();
    exec.execute(cmd_insert).await?;

    for confirmation in request.confirmations {
        let confirmed_actor = if auxiliary::legacy_command_actor_retired(min_reader_version) {
            None
        } else {
            auxiliary::command_actor_or_legacy(exec, confirmation.command).await?
        };
        let stored = auxiliary::encode_command_result_for_storage_with_min_reader(
            min_reader_version,
            confirmed_actor,
            &confirmation.result,
        )?;
        let mut confirm_q = exec.sql();
        confirm_q.push("UPDATE commands SET result = ").bind(stored);
        if let Some(actor) = confirmed_actor {
            confirm_q
                .push(", actor_id = COALESCE(actor_id, ")
                .bind(actor)
                .push(")");
        }
        confirm_q
            .push(" WHERE ")
            .where_space()
            .push("command_id = ")
            .bind(confirmation.command);
        let updated = exec.execute(confirm_q).await?;
        if updated != 1 {
            tracing::warn!(
                target: "neha::store",
                event = "command.confirmation.missing",
                command_id = %confirmation.command,
                "skipping confirmation for missing or TTL-expired command receipt"
            );
        }
    }

    for run in finished_runs {
        auxiliary::delete_continuations_for_run(exec, &run).await?;
    }
    if let Some(continuation) = request.continuation {
        auxiliary::write_continuation(exec, &continuation).await?;
    }

    if let Some(reasoning) = request.reasoning {
        match reasoning.row {
            Some(row) => {
                auxiliary::upsert_reasoning(exec, reasoning.run, reasoning.step, &row).await?;
            }
            None => {
                auxiliary::delete_reasoning(exec, reasoning.run, reasoning.step).await?;
            }
        }
    }

    if let Some(metadata) = request.run_metadata {
        auxiliary::upsert_run_metadata(exec, &metadata).await?;
    }

    for write in request.vault_writes {
        match write {
            VaultValueWrite::Upsert {
                entry,
                owner,
                sealed,
                ciphertext,
            } => {
                let mut q = exec.sql();
                q.insert("vault_values")
                    .col("entry", entry)
                    .col("owner", owner)
                    .col("sealed", sealed)
                    .col("ciphertext", ciphertext)
                    .finish()
                    .on_conflict(&["entry"])
                    .push(
                        " DO UPDATE SET owner = excluded.owner, \
                         sealed = excluded.sealed, ciphertext = excluded.ciphertext",
                    );
                exec.execute(q).await?;
            }
            VaultValueWrite::Delete { entry } => {
                let mut q = exec.sql();
                q.push("DELETE FROM vault_values WHERE ")
                    .where_space()
                    .push("entry = ")
                    .bind(entry);
                exec.execute(q).await?;
            }
        }
    }

    let secret_updated_at = at.as_microseconds();
    for write in request.secret_writes {
        match write {
            SecretWrite::Upsert { name, ciphertext } => {
                auxiliary::put_secret_at(exec, &name, &ciphertext, secret_updated_at).await?;
            }
            SecretWrite::Delete { name } => {
                auxiliary::delete_secret(exec, &name).await?;
            }
            SecretWrite::DeletePrefix { prefix } => {
                auxiliary::delete_secrets(exec, &prefix).await?;
            }
        }
    }

    if let Some(write) = request.quota_policy_write {
        billing::apply_quota_policy_write_in_tx(exec, &write).await?;
    }

    for clear in request.thread_read_clears {
        auxiliary::mark_thread_read_for_space(
            exec,
            clear.conversation,
            clear.thread,
            clear.read_seq,
            at,
        )
        .await?;
    }

    if let Some(plan) = &plan {
        crate::projection::writer::write_projections(exec, plan.projection_mutations()).await?;
        crate::projection::writer::write_marker_with_min_reader(exec, last_seq, min_reader_version)
            .await?;
    } else {
        // Raw record appends remain available to fixtures, but they cannot
        // leave a trustworthy marker over events the projection writer did
        // not see. The next planned append refuses until startup rebuilds.
        crate::projection::writer::invalidate_marker(exec).await?;
    }

    Ok(PlannedAppend {
        result: AppendResult {
            events,
            last_seq,
            existing: false,
            result: request.result,
        },
        plan,
    })
}

/// Inserts one validated record event row.
async fn insert_event(
    exec: &mut DbExec<'_>,
    seq: Seq,
    draft: &EventDraft,
    at: Timestamp,
    command: Id,
) -> Result<(), StoreError> {
    let author = serde_json::to_string(&draft.author).map_err(|_| corrupt("author"))?;
    let data = serde_json::to_string(&draft.data).map_err(|_| corrupt("event data"))?;
    let mut q = exec.sql();
    q.insert("events")
        .col("seq", seq.as_i64())
        .col("kind", draft.kind.as_str())
        .col("class", draft.kind.class().as_str())
        .col("version", i64::from(draft.version))
        .col("at", at.as_microseconds())
        .col("author", author)
        .col("acting", draft.acting)
        .col("command", command)
        .col("data", data)
        .finish();
    exec.execute(q).await?;
    Ok(())
}
