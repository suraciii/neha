//! Unified SQLite + PostgreSQL transactional command append path.
//!
//! Both backends own transaction setup, locking/fencing, PostgreSQL wakeup
//! indexing, and COMMIT handling; the complete inner append sequence lives
//! here once so write ordering, idempotency replay, marker guards, auxiliary
//! writes, entity updates, and projection writes never diverge across backends.

use neha::id::Id;
use neha::record::EventDraft;
use neha::seq::Seq;
use neha::time::Timestamp;

use crate::db::DbExec;

use crate::projection::ProjectionMutation;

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
pub async fn append_in_tx(
    exec: &mut DbExec<'_>,
    request: AppendRequest,
    planner: Option<AppendPlanner>,
    enforce_marker: bool,
) -> Result<PlannedAppend, StoreError> {
    append_rules::validate(&request)?;

    // On PostgreSQL, lock `space_cursors FOR UPDATE` before reading `commands`
    // so concurrent writers serialize on the cursor row in a single lock order.
    let pg_last_seq = if exec.dialect().is_postgres() {
        Some(auxiliary::read_last_seq_for_update(exec).await?)
    } else {
        None
    };

    let mut existing_q = exec.sql();
    existing_q
        .push("SELECT fingerprint, last_seq, result FROM commands WHERE ")
        .where_space()
        .push("command_id = ")
        .bind(request.command);
    if let Some(row) = exec.fetch_optional(existing_q).await? {
        let fingerprint = row.get_str("fingerprint")?;
        let last = row.get_i64("last_seq")?;
        let last_seq = Seq::from_i64(last).ok_or_else(|| corrupt("command cursor"))?;
        let stored = row.get_opt_str("result")?;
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

    let expected_seq = match pg_last_seq {
        Some(seq) => seq,
        None => auxiliary::read_last_seq(exec).await?,
    };
    if planner.is_some() && enforce_marker {
        let mut marker_q = exec.sql();
        marker_q
            .push("SELECT key, value FROM meta WHERE ")
            .where_space()
            .push("key IN ('projection_seq', 'hot_state_manifest_version')");
        let mut projection_seq = None;
        let mut manifest = None;
        for row in exec.fetch_all(marker_q).await? {
            let key = row.get_str("key")?;
            let value = row.get_str("value")?;
            match key.as_str() {
                "projection_seq" => projection_seq = Some(value),
                "hot_state_manifest_version" => manifest = Some(value),
                _ => unreachable!("marker query returned an unknown key"),
            }
        }
        crate::projection::validate_append_marker(
            projection_seq.as_deref(),
            manifest.as_deref(),
            expected_seq,
        )
        .map_err(|_| StoreError::Closed)?;
    }

    let at = request.at.unwrap_or_else(Timestamp::now);
    let finished_runs = append_rules::finished_runs(&request.events);
    let events = append_rules::event_batch(&request, expected_seq.as_i64(), at)?;
    let last_seq = append_rules::last_seq(&events);
    let drafts = request.events;
    // The planner runs after the marker gate and after the backend has read
    // the authoritative cursor. The live projection prebuilds its `CommitPlan`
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

    let stored_result = append_rules::stored_result(request.result.as_ref())?;
    let first_seq = events.first().expect("nonempty append").seq.as_i64();
    let mut cmd_insert = exec.sql();
    cmd_insert
        .insert("commands")
        .col("command_id", request.command)
        .col("fingerprint", request.fingerprint)
        .col("first_seq", first_seq)
        .col("last_seq", last_seq.as_i64())
        .col("result", stored_result)
        .col("created_at", at.as_microseconds())
        .finish();
    exec.execute(cmd_insert).await?;

    for confirmation in request.confirmations {
        let stored = append_rules::confirmation_result(&confirmation.result)?;
        let mut confirm_q = exec.sql();
        confirm_q
            .push("UPDATE commands SET result = ")
            .bind(stored)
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

    if let Some(plan) = &plan {
        crate::projection::writer::write_projections(exec, plan.projection_mutations()).await?;
        // The schema 70 reservation table is authoritative. While a
        // PostgreSQL rollout still serves N-1 readers, a batch that changed
        // reservations also rewrites the retired legacy folder maps from the
        // table in this same transaction so an N -> N-1 lease takeover sees
        // every new reservation; after `--contract` nothing legacy is written.
        let workspace_dirs_changed = plan.projection_mutations().iter().any(|mutation| {
            matches!(
                mutation,
                ProjectionMutation::BotWorkspaceDirReservationUpsert { .. }
                    | ProjectionMutation::BotWorkspaceDirComputerDelete { .. }
            )
        });
        if workspace_dirs_changed
            && crate::projection::writer::workspace_dir_bridge_active(exec).await?
        {
            crate::schema::rewrite_legacy_workspace_dir_meta(exec, &last_seq.as_i64().to_string())
                .await
                .map_err(|error| corrupt(error.to_string()))?;
        }
        crate::projection::writer::write_marker(exec, last_seq).await?;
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
