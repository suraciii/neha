//! Unified SQLite + PostgreSQL projection metadata reads, offline record
//! verification, and the explicit offline projection rebuild helper.
//!
//! Keeps hot-start O(1) event-bound probes, full offline continuity checks,
//! and cold-open projection metadata loading in one authoritative
//! backend-neutral module.

use std::collections::HashSet;

use neha::seq::Seq;
use neha::time::Timestamp;
use serde::Serialize;

use crate::db::DbExec;
use crate::projection::{
    ActiveRunEntryRow, ActiveRunRow, ApprovalExceptionRow, ApprovalRuleRow, AutomationRow,
    BoardGrantRow, BoardRow, BotRow, ChatRow, ComputerGrantRow, ComputerRow, FirstUseConsentRow,
    GroupMemberRow, GroupRow, HotProjectionRows, HydratedProjectionTrust, LabsOverrideRow, McpRow,
    ModelRow, NotificationMuteRow, OwnerComputerConsentRow, PluginRow, ProjectionMetadata,
    ProjectionMutation, ProjectionTable, ProviderRow, QuestionRow, ScreenGenerationRow,
    ScreenMoveRow, ScriptRunConsentRow, SkillRow, SpaceSettingsRow, SpaceUserRow,
    StoredActiveRunChildrenRow, StoredVaultRunGrantRow, UserPreferenceRow, VaultEntryRow, writer,
};
use neha_record::commit::CommitPlan;
use neha_record::state::{State, WakeupState};

use super::sql_error::SqlError as StoreError;
use super::{auxiliary, reads};

/// Number of raw record events replayed per projection rebuild or catch-up batch.
pub const REBUILD_PAGE_SIZE: usize = 256;

/// Maximum projection or entity rows deleted per transaction during a batched
/// rebuild reset, keeping WAL pressure and lock hold times bounded.
pub const REBUILD_DELETE_BATCH_SIZE: i64 = 5_000;

fn corrupt(reason: impl Into<String>) -> StoreError {
    StoreError::Corrupt(reason.into())
}

fn parse_meta_seq(text: &str, key: &str) -> Result<Seq, StoreError> {
    if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(corrupt(format!("{key} is not a valid cursor")));
    }
    text.parse::<i64>()
        .ok()
        .and_then(Seq::from_i64)
        .ok_or_else(|| corrupt(format!("{key} is not a valid cursor")))
}

/// Verifies that the unpruned physical `events` window forms a contiguous
/// `(floor_seq + 1)..=last_seq` sequence (or is empty when `floor_seq == last_seq`).
pub fn verify_event_continuity(
    last_seq: Seq,
    floor_seq: Seq,
    count: i64,
    min_seq: Option<i64>,
    max_seq: Option<i64>,
) -> Result<(), StoreError> {
    let last = last_seq.as_i64();
    let floor = floor_seq.as_i64();
    if floor > last {
        return Err(corrupt(format!(
            "events shape: floor_seq {floor} exceeds last_seq {last}"
        )));
    }
    let expected_count = last - floor;
    let min_val = min_seq.unwrap_or(0);
    let max_val = max_seq.unwrap_or(0);
    let valid = if expected_count == 0 {
        count == 0 && min_seq.is_none() && max_seq.is_none()
    } else {
        count == expected_count && min_seq == Some(floor.saturating_add(1)) && max_seq == Some(last)
    };
    if !valid {
        return Err(corrupt(format!(
            "events shape (count {count}, min {min_val}, max {max_val}) \
             does not match window {}..={last} (floor_seq {floor})",
            floor.saturating_add(1)
        )));
    }
    Ok(())
}

/// O(1) hot-start boundary check against the `events` primary key index.
///
/// Proves that no event exists past `last_seq`, an empty `last_seq == 0` Space
/// holds no stray rows, and when `floor_seq < last_seq` the tail event
/// `seq = last_seq` is present — without scanning the `events` table. Full
/// interior continuity scanning (`COUNT(*)/MIN/MAX`) lives in
/// [`verify_space_record`] (`neha db verify`).
pub async fn verify_event_bounds_fast(
    exec: &mut DbExec<'_>,
    last_seq: Seq,
    floor_seq: Seq,
) -> Result<(), StoreError> {
    if floor_seq > last_seq {
        return Err(corrupt(format!(
            "events shape: floor_seq {} exceeds last_seq {}",
            floor_seq.as_i64(),
            last_seq.as_i64()
        )));
    }
    if last_seq == Seq::ZERO {
        let mut any_q = exec.sql();
        any_q
            .push("SELECT EXISTS(SELECT 1 FROM events")
            .where_space_only()
            .push(")");
        if exec.fetch_bool(any_q).await? {
            return Err(corrupt(
                "events shape: last_seq is 0 but events table is not empty",
            ));
        }
        return Ok(());
    }
    let mut ahead_q = exec.sql();
    ahead_q
        .push("SELECT EXISTS(SELECT 1 FROM events WHERE ")
        .where_space()
        .push("seq > ")
        .bind(last_seq.as_i64())
        .push(")");
    if exec.fetch_bool(ahead_q).await? {
        return Err(corrupt(format!(
            "events shape: events exist beyond last_seq {}",
            last_seq.as_i64()
        )));
    }
    if floor_seq < last_seq {
        let mut tail_q = exec.sql();
        tail_q
            .push("SELECT EXISTS(SELECT 1 FROM events WHERE ")
            .where_space()
            .push("seq = ")
            .bind(last_seq.as_i64())
            .push(")");
        if !exec.fetch_bool(tail_q).await? {
            return Err(corrupt(format!(
                "events shape: missing tail event at last_seq {}",
                last_seq.as_i64()
            )));
        }
    }
    Ok(())
}

/// Offline integrity report produced by [`verify_space_record`] (`neha db verify`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SpaceVerifyReport {
    pub last_seq: i64,
    pub floor_seq: i64,
    pub event_count: i64,
    pub min_seq: Option<i64>,
    pub max_seq: Option<i64>,
    pub pruned_residue_count: i64,
    pub status: String,
}

/// Runs full offline verification of one Space record: full `events` window
/// continuity (`COUNT(*)/MIN/MAX` over `seq > floor_seq`), absence of out-of-range
/// rows, and projection/entity trust hydration.
pub async fn verify_space_record(exec: &mut DbExec<'_>) -> Result<SpaceVerifyReport, StoreError> {
    let metadata = read_projection_metadata(exec).await?;
    let last_seq = metadata.last_seq;
    let floor_seq = metadata.floor_seq;

    let mut shape_q = exec.sql();
    shape_q
        .push(
            "SELECT COUNT(*) AS event_count, MIN(seq) AS min_seq, MAX(seq) AS max_seq \
             FROM events WHERE ",
        )
        .where_space()
        .push("seq > ")
        .bind(floor_seq.as_i64());
    let shape = exec.fetch_one(shape_q).await?;
    let event_count = shape.get_i64("event_count")?;
    let min_seq = shape.get_opt_i64("min_seq")?;
    let max_seq = shape.get_opt_i64("max_seq")?;
    verify_event_continuity(last_seq, floor_seq, event_count, min_seq, max_seq)?;

    let mut non_positive_q = exec.sql();
    non_positive_q
        .push("SELECT EXISTS(SELECT 1 FROM events WHERE ")
        .where_space()
        .push("seq <= 0)");
    if exec.fetch_bool(non_positive_q).await? {
        return Err(corrupt("events shape: non-positive seq row exists"));
    }

    let pruned_residue_count = if floor_seq > Seq::ZERO {
        let mut residue_q = exec.sql();
        residue_q
            .push("SELECT COUNT(*) FROM events WHERE ")
            .where_space()
            .push("seq <= ")
            .bind(floor_seq.as_i64());
        exec.fetch_i64(residue_q).await?
    } else {
        0
    };

    let status = match metadata.trust_and_hydrate() {
        HydratedProjectionTrust::Fresh => "fresh".to_owned(),
        HydratedProjectionTrust::Trusted(_) => "ok".to_owned(),
        HydratedProjectionTrust::Refuse(reason) => return Err(StoreError::Refused(reason)),
    };

    Ok(SpaceVerifyReport {
        last_seq: last_seq.as_i64(),
        floor_seq: floor_seq.as_i64(),
        event_count,
        min_seq,
        max_seq,
        pruned_residue_count,
        status,
    })
}

/// Loads active-run children (`runs`, `run_actions`), active
/// non-persistent `vault_run_grants`, and all canonical Hot entity tables
/// inside the caller's read snapshot.
pub async fn load_hot_projection_rows(
    exec: &mut DbExec<'_>,
) -> Result<HotProjectionRows, StoreError> {
    load_hot_projection_rows_inner(exec, false, false, true, true).await
}

async fn load_hot_projection_rows_inner(
    exec: &mut DbExec<'_>,
    skip_approval_exceptions: bool,
    skip_labs_overrides: bool,
    include_web_search: bool,
    include_space_limits: bool,
) -> Result<HotProjectionRows, StoreError> {
    let mut rows = HotProjectionRows::default();
    Box::pin(load_hot_run_children(exec, &mut rows)).await?;
    Box::pin(load_hot_runtime_entities(exec, &mut rows)).await?;
    Box::pin(load_hot_config_entities(
        exec,
        &mut rows,
        include_web_search,
        include_space_limits,
    ))
    .await?;
    Box::pin(load_hot_pref_and_consent_entities(
        exec,
        &mut rows,
        skip_approval_exceptions,
        skip_labs_overrides,
        include_web_search,
    ))
    .await?;
    Box::pin(load_hot_active_run_entities(exec, &mut rows)).await?;
    Ok(rows)
}

async fn load_hot_run_children(
    exec: &mut DbExec<'_>,
    rows: &mut HotProjectionRows,
) -> Result<(), StoreError> {
    let mut active_run_q = exec.sql();
    active_run_q
        .push("SELECT run_id, status, seq, steps_json FROM runs WHERE ")
        .where_space()
        .push("status IN ('queued', 'running', 'waiting') ORDER BY run_id");
    rows.active_runs = exec
        .fetch_all(active_run_q)
        .await?
        .into_iter()
        .map(|row| {
            Ok(StoredActiveRunChildrenRow {
                run_id: row.get_str("run_id")?,
                status: row.get_str("status")?,
                seq: row.get_i64("seq")?,
                steps_json: row.get_str("steps_json")?,
            })
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()?;

    let mut active_run_actions_q = exec.sql();
    active_run_actions_q
        .push("SELECT ")
        .push(crate::store::read::ACTION_COLUMNS)
        .push(" FROM run_actions WHERE ")
        .where_space()
        .push("run_id IN (SELECT run_id FROM runs WHERE ")
        .where_space()
        .push(
            "status IN ('queued', 'running', 'waiting')) \
             ORDER BY run_id ASC, step ASC, seq ASC, action_id ASC",
        );
    rows.active_run_actions = exec
        .fetch_all(active_run_actions_q)
        .await?
        .iter()
        .map(<crate::projection::ActionRow as crate::store::read::FromDbRow>::from_db_row)
        .collect::<Result<Vec<_>, _>>()?;

    let mut grants_q = exec.sql();
    grants_q
        .push("SELECT run_id, granted_entry_id FROM vault_requests WHERE ")
        .where_space()
        .push("granted_persistent = 0 AND granted_entry_id IS NOT NULL AND run_id IN (SELECT run_id FROM runs WHERE ")
        .where_space()
        .push(
            "status IN ('queued', 'running', 'waiting')) \
             ORDER BY run_id ASC, granted_entry_id ASC",
        );
    rows.vault_run_grants = exec
        .fetch_all(grants_q)
        .await?
        .into_iter()
        .map(|row| {
            Ok(StoredVaultRunGrantRow {
                run_id: row.get_str("run_id")?,
                entry_id: row.get_str("granted_entry_id")?,
            })
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()?;
    Ok(())
}

async fn load_hot_runtime_entities(
    exec: &mut DbExec<'_>,
    rows: &mut HotProjectionRows,
) -> Result<(), StoreError> {
    let has_starter_prompts = bots_have_starter_prompts_column(exec).await?;
    let mut bots_q = exec.sql();
    bots_q.push(
        "SELECT bot_id, owner_id, access_json, manage_bots, name, description, \
             instructions, workspace_dir, computer_id, chat_id, created, full_access, \
             grants_json, read_grants_json, computer_access_json, thinking, model_id, \
             model_name, skills_json, mcps_json, picture_json, response_mode",
    );
    if has_starter_prompts {
        bots_q.push(", starter_prompts_json");
    }
    bots_q
        .push(" FROM bots")
        .where_space_only()
        .push(" ORDER BY bot_id ASC");
    let bots = exec
        .fetch_all(bots_q)
        .await?
        .into_iter()
        .map(|row| {
            Ok(BotRow {
                bot_id: row.get_str("bot_id")?,
                owner_id: row.get_str("owner_id")?,
                access_json: row.get_str("access_json")?,
                manage_bots: row.get_int("manage_bots")?,
                name: row.get_str("name")?,
                description: row.get_opt_str("description")?,
                instructions: row.get_opt_str("instructions")?,
                workspace_dir: row.get_opt_str("workspace_dir")?,
                computer_id: row.get_str("computer_id")?,
                chat_id: row.get_str("chat_id")?,
                created: row.get_i64("created")?,
                full_access: row.get_int("full_access")?,
                grants_json: row.get_str("grants_json")?,
                read_grants_json: row.get_str("read_grants_json")?,
                computer_access_json: row.get_str("computer_access_json")?,
                thinking: row.get_opt_str("thinking")?,
                model_id: row.get_opt_str("model_id")?,
                model_name: row.get_opt_str("model_name")?,
                skills_json: row.get_str("skills_json")?,
                mcps_json: row.get_str("mcps_json")?,
                picture_json: row.get_opt_str("picture_json")?,
                response_mode: row.get_str("response_mode")?,
                starter_prompts_json: if has_starter_prompts {
                    row.get_opt_str("starter_prompts_json")?
                } else {
                    None
                },
            })
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()?;

    let has_update_policy = computers_have_update_policy_column(exec).await?;
    let has_app_policy = computers_have_app_policy_columns(exec).await?;
    let mut computers_q = exec.sql();
    computers_q
        .push(
            "SELECT computer_id, owner_id, kind, workspace, name, sharing, is_space, \
             ssh_json, execution_policy, screen_geometry",
        )
        .push(if has_update_policy {
            ", update_policy"
        } else {
            ""
        })
        .push(if has_app_policy {
            ", app_grants_json, require_foreground_consent"
        } else {
            ""
        })
        .push(" FROM computers")
        .where_space_only()
        .push(" ORDER BY computer_id ASC");
    let computers = exec
        .fetch_all(computers_q)
        .await?
        .into_iter()
        .map(|row| {
            Ok(ComputerRow {
                computer_id: row.get_str("computer_id")?,
                owner_id: row.get_str("owner_id")?,
                kind: row.get_str("kind")?,
                workspace: row.get_opt_str("workspace")?,
                name: row.get_str("name")?,
                sharing: row.get_str("sharing")?,
                is_space: row.get_int("is_space")?,
                ssh_json: row.get_opt_str("ssh_json")?,
                execution_policy: row.get_opt_str("execution_policy")?,
                screen_geometry: row.get_opt_str("screen_geometry")?,
                update_policy: if has_update_policy {
                    row.get_opt_str("update_policy")?
                } else {
                    None
                },
                app_grants_json: if has_app_policy {
                    row.get_opt_str("app_grants_json")?
                } else {
                    None
                },
                require_foreground_consent: if has_app_policy {
                    row.get_opt_int("require_foreground_consent")?
                } else {
                    None
                },
            })
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()?;

    let mut computer_grants_q = exec.sql();
    computer_grants_q
        .push("SELECT computer_id, bot_id FROM computer_grants")
        .where_space_only()
        .push(" ORDER BY computer_id ASC, bot_id ASC");
    let computer_grants = exec
        .fetch_all(computer_grants_q)
        .await?
        .into_iter()
        .map(|row| {
            Ok(ComputerGrantRow {
                computer_id: row.get_str("computer_id")?,
                bot_id: row.get_str("bot_id")?,
            })
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()?;

    let has_work_plan = chats_have_work_plan_columns(exec).await?;
    let mut chats_q = exec.sql();
    chats_q.push("SELECT chat_id, owner_id, bot_id, status, active_run_id, plan_json");
    if has_work_plan {
        chats_q.push(", work_plan_json, work_plan_updated_at");
    }
    chats_q
        .push(", waiting_json, failed FROM chats")
        .where_space_only()
        .push(" ORDER BY chat_id ASC");
    let chats = exec
        .fetch_all(chats_q)
        .await?
        .into_iter()
        .map(|row| {
            Ok(ChatRow {
                chat_id: row.get_str("chat_id")?,
                owner_id: row.get_str("owner_id")?,
                bot_id: row.get_str("bot_id")?,
                status: row.get_str("status")?,
                active_run_id: row.get_opt_str("active_run_id")?,
                plan_json: row.get_opt_str("plan_json")?,
                work_plan_json: if has_work_plan {
                    row.get_opt_str("work_plan_json")?
                } else {
                    None
                },
                work_plan_updated_at: if has_work_plan {
                    row.get_opt_i64("work_plan_updated_at")?
                } else {
                    None
                },
                waiting_json: row.get_opt_str("waiting_json")?,
                failed: row.get_int("failed")?,
            })
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()?;

    let has_group_archived = groups_have_archived_column(exec).await?;
    let mut groups_q = exec.sql();
    groups_q
        .push(
            "SELECT group_id, owner_id, name, description, created, everyone_role, status, \
             active_runs_json, deleted_bots_json, board_id, canvas_json, failed",
        )
        .push(if has_group_archived { ", archived" } else { "" })
        .push(" FROM groups")
        .where_space_only()
        .push(" ORDER BY group_id ASC");
    let groups = exec
        .fetch_all(groups_q)
        .await?
        .into_iter()
        .map(|row| {
            Ok(GroupRow {
                group_id: row.get_str("group_id")?,
                owner_id: row.get_str("owner_id")?,
                name: row.get_str("name")?,
                description: row.get_opt_str("description")?,
                created: row.get_i64("created")?,
                everyone_role: row.get_opt_str("everyone_role")?,
                status: row.get_str("status")?,
                active_runs_json: row.get_str("active_runs_json")?,
                deleted_bots_json: row.get_str("deleted_bots_json")?,
                board_id: row.get_opt_str("board_id")?,
                archived: if has_group_archived {
                    row.get_int("archived")?
                } else {
                    0
                },
                canvas_json: row.get_opt_str("canvas_json")?,
                failed: row.get_int("failed")?,
            })
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()?;

    let mut group_members_q = exec.sql();
    group_members_q
        .push(
            "SELECT group_id, member_kind, member_id, role, added_by, subscription, ordinal \
             FROM group_members",
        )
        .where_space_only()
        .push(" ORDER BY group_id ASC, ordinal ASC, member_kind ASC, member_id ASC");
    let group_members = exec
        .fetch_all(group_members_q)
        .await?
        .into_iter()
        .map(|row| {
            Ok(GroupMemberRow {
                group_id: row.get_str("group_id")?,
                member_kind: row.get_str("member_kind")?,
                member_id: row.get_str("member_id")?,
                role: row.get_str("role")?,
                added_by: row.get_opt_str("added_by")?,
                subscription: row.get_opt_str("subscription")?,
                ordinal: row.get_int("ordinal")?,
            })
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()?;

    let mut boards_q = exec.sql();
    boards_q
        .push(
            "SELECT board_id, owner_id, name, description, claimants_json, tags_json, created, \
             standalone, everyone_role, archived, canvas_json, deleted_bots_json, failed \
             FROM boards",
        )
        .where_space_only()
        .push(" ORDER BY board_id ASC");
    let boards = exec
        .fetch_all(boards_q)
        .await?
        .into_iter()
        .map(|row| {
            Ok(BoardRow {
                board_id: row.get_str("board_id")?,
                owner_id: row.get_str("owner_id")?,
                name: row.get_str("name")?,
                description: row.get_opt_str("description")?,
                claimants_json: row.get_str("claimants_json")?,
                tags_json: row.get_str("tags_json")?,
                created: row.get_i64("created")?,
                standalone: row.get_int("standalone")?,
                everyone_role: row.get_opt_str("everyone_role")?,
                archived: row.get_int("archived")?,
                canvas_json: row.get_opt_str("canvas_json")?,
                deleted_bots_json: row.get_str("deleted_bots_json")?,
                failed: row.get_int("failed")?,
            })
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()?;

    let mut board_grants_q = exec.sql();
    board_grants_q
        .push(
            "SELECT board_id, principal_kind, principal_id, role, added_by, subscription, ordinal \
             FROM board_grants",
        )
        .where_space_only()
        .push(" ORDER BY board_id ASC, ordinal ASC, principal_kind ASC, principal_id ASC");
    let board_grants = exec
        .fetch_all(board_grants_q)
        .await?
        .into_iter()
        .map(|row| {
            Ok(BoardGrantRow {
                board_id: row.get_str("board_id")?,
                principal_kind: row.get_str("principal_kind")?,
                principal_id: row.get_str("principal_id")?,
                role: row.get_str("role")?,
                added_by: row.get_opt_str("added_by")?,
                subscription: row.get_opt_str("subscription")?,
                ordinal: row.get_int("ordinal")?,
            })
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()?;

    let mut automations_q = exec.sql();
    automations_q
        .push(
            "SELECT work_id, bot_id, conversation_id, creator_id, name, trigger_json, prompt, \
             prompt_author_id, time_zone, paused, done, next_due, failures, seq, \
             trigger_generation, last_failed_run_id, fingerprint FROM standing_works",
        )
        .where_space_only()
        .push(" ORDER BY work_id ASC");
    let automations = exec
        .fetch_all(automations_q)
        .await?
        .into_iter()
        .map(|row| {
            Ok(AutomationRow {
                work_id: row.get_str("work_id")?,
                bot_id: row.get_str("bot_id")?,
                conversation_id: row.get_str("conversation_id")?,
                creator_id: row.get_str("creator_id")?,
                name: row.get_str("name")?,
                trigger_json: row.get_str("trigger_json")?,
                prompt: row.get_str("prompt")?,
                prompt_author_id: row.get_opt_str("prompt_author_id")?,
                time_zone: row.get_str("time_zone")?,
                paused: row.get_int("paused")?,
                done: row.get_int("done")?,
                next_due: row.get_opt_i64("next_due")?,
                failures: row.get_int("failures")?,
                seq: row.get_i64("seq")?,
                trigger_generation: row.get_i64("trigger_generation")?,
                last_failed_run_id: row.get_opt_str("last_failed_run_id")?,
                fingerprint: row.get_opt_str("fingerprint")?,
            })
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()?;
    rows.bots = bots;
    rows.computers = computers;
    rows.computer_grants = computer_grants;
    rows.chats = chats;
    rows.groups = groups;
    rows.group_members = group_members;
    rows.boards = boards;
    rows.board_grants = board_grants;
    rows.automations = automations;
    Ok(())
}

async fn load_hot_config_entities(
    exec: &mut DbExec<'_>,
    rows: &mut HotProjectionRows,
    include_web_search: bool,
    include_space_limits: bool,
) -> Result<(), StoreError> {
    let mut space_settings_q = exec.sql();
    space_settings_q
        .push(
            "SELECT singleton, default_thinking, review_model_id, welcome_bot_setting, \
             standing_work_paused, allow_personal_providers_setting, desktop_quotas_json, \
             user_order_json, computer_order_json, group_order_json, updated_seq",
        )
        .push(if include_web_search {
            ", web_search_json"
        } else {
            ""
        })
        .push(if include_space_limits {
            ", limits_json"
        } else {
            ""
        })
        .push(" FROM space_settings")
        .where_space_only()
        .push(" ORDER BY singleton ASC");
    let space_settings = exec
        .fetch_all(space_settings_q)
        .await?
        .into_iter()
        .map(|row| {
            Ok(SpaceSettingsRow {
                singleton: row.get_str("singleton")?,
                default_thinking: row.get_opt_str("default_thinking")?,
                review_model_id: row.get_opt_str("review_model_id")?,
                welcome_bot_setting: row.get_opt_int("welcome_bot_setting")?,
                automations_paused: row.get_int("standing_work_paused")?,
                allow_personal_providers_setting: row
                    .get_opt_int("allow_personal_providers_setting")?,
                desktop_quotas_json: row.get_opt_str("desktop_quotas_json")?,
                user_order_json: row.get_str("user_order_json")?,
                computer_order_json: row.get_str("computer_order_json")?,
                group_order_json: row.get_str("group_order_json")?,
                updated_seq: row.get_i64("updated_seq")?,
                web_search_json: if include_web_search {
                    row.get_opt_str("web_search_json")?
                } else {
                    None
                },
                limits_json: if include_space_limits {
                    row.get_opt_str("limits_json")?
                } else {
                    None
                },
            })
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()?;

    let mut space_users_q = exec.sql();
    space_users_q
        .push("SELECT user_id, display_name, role, authenticator, updated_seq FROM space_users")
        .where_space_only()
        .push(" ORDER BY user_id ASC");
    let space_users = exec
        .fetch_all(space_users_q)
        .await?
        .into_iter()
        .map(|row| {
            Ok(SpaceUserRow {
                user_id: row.get_str("user_id")?,
                display_name: row.get_str("display_name")?,
                role: row.get_str("role")?,
                authenticator: row.get_int("authenticator")?,
                updated_seq: row.get_i64("updated_seq")?,
            })
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()?;

    let mut providers_q = exec.sql();
    providers_q
        .push(
            "SELECT provider_id, protocol, base_url, vendor, metadata_vendor, discovery_mode, \
             owner_id, scope, name, enabled FROM providers",
        )
        .where_space_only()
        .push(" ORDER BY provider_id ASC");
    let providers = exec
        .fetch_all(providers_q)
        .await?
        .into_iter()
        .map(|row| {
            Ok(ProviderRow {
                provider_id: row.get_str("provider_id")?,
                protocol: row.get_str("protocol")?,
                base_url: row.get_str("base_url")?,
                vendor: row.get_opt_str("vendor")?,
                metadata_vendor: row.get_opt_str("metadata_vendor")?,
                discovery_mode: row.get_opt_str("discovery_mode")?,
                owner_id: row.get_opt_str("owner_id")?,
                scope: row.get_str("scope")?,
                name: row.get_opt_str("name")?,
                enabled: row.get_opt_int("enabled")?,
            })
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()?;

    let mut models_q = exec.sql();
    models_q
        .push(
            "SELECT model_id, provider_id, name, context_limit, max_output, reads_images, thinks, \
             tools, thinking_json, thinking_levels_json, source_json, overrides_json, \
             display_name, status, release_date, metadata_unavailable, field_sources_json, \
             pricing_json, scope, is_default FROM models",
        )
        .where_space_only()
        .push(" ORDER BY model_id ASC");
    let models = exec
        .fetch_all(models_q)
        .await?
        .into_iter()
        .map(|row| {
            Ok(ModelRow {
                model_id: row.get_str("model_id")?,
                provider_id: row.get_str("provider_id")?,
                name: row.get_str("name")?,
                context_limit: row.get_i64("context_limit")?,
                max_output: row.get_i64("max_output")?,
                reads_images: row.get_int("reads_images")?,
                thinks: row.get_int("thinks")?,
                tools: row.get_int("tools")?,
                thinking_json: row.get_opt_str("thinking_json")?,
                thinking_levels_json: row.get_str("thinking_levels_json")?,
                source_json: row.get_opt_str("source_json")?,
                overrides_json: row.get_opt_str("overrides_json")?,
                display_name: row.get_opt_str("display_name")?,
                status: row.get_opt_str("status")?,
                release_date: row.get_opt_str("release_date")?,
                metadata_unavailable: row.get_opt_int("metadata_unavailable")?,
                field_sources_json: row.get_opt_str("field_sources_json")?,
                pricing_json: row.get_opt_str("pricing_json")?,
                scope: row.get_str("scope")?,
                is_default: row.get_int("is_default")?,
            })
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()?;

    let mut rules_q = exec.sql();
    rules_q
        .push(
            "SELECT rule_id, bot_id, user_id, effect, tool, command_prefix, path_prefix, \
             server_id, skill_id, script, screen, app_computer_id, computer_id, seq, ordinal \
             FROM approval_rules",
        )
        .where_space_only()
        .push(" ORDER BY ordinal ASC, rule_id ASC");
    let approval_rules = exec
        .fetch_all(rules_q)
        .await?
        .into_iter()
        .map(|row| {
            Ok(ApprovalRuleRow {
                rule_id: row.get_str("rule_id")?,
                bot_id: row.get_str("bot_id")?,
                user_id: row.get_str("user_id")?,
                effect: row.get_str("effect")?,
                tool: row.get_str("tool")?,
                command_prefix: row.get_opt_str("command_prefix")?,
                path_prefix: row.get_opt_str("path_prefix")?,
                server_id: row.get_opt_str("server_id")?,
                skill_id: row.get_opt_str("skill_id")?,
                script: row.get_opt_str("script")?,
                screen: row.get_int("screen")?,
                app_computer_id: row.get_opt_str("app_computer_id")?,
                computer_id: row.get_opt_str("computer_id")?,
                seq: row.get_i64("seq")?,
                ordinal: row.get_int("ordinal")?,
            })
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()?;

    let mut skills_q = exec.sql();
    skills_q
        .push(
            "SELECT skill_id, library, bot_id, name, description, body, scripts_json, \
             references_json, assets_json, by_user_id, plugin_id, seq, ordinal FROM skills",
        )
        .where_space_only()
        .push(" ORDER BY ordinal ASC, skill_id ASC");
    let skills = exec
        .fetch_all(skills_q)
        .await?
        .into_iter()
        .map(|row| {
            Ok(SkillRow {
                skill_id: row.get_str("skill_id")?,
                library: row.get_str("library")?,
                bot_id: row.get_opt_str("bot_id")?,
                name: row.get_str("name")?,
                description: row.get_str("description")?,
                body: row.get_str("body")?,
                scripts_json: row.get_str("scripts_json")?,
                references_json: row.get_str("references_json")?,
                assets_json: row.get_str("assets_json")?,
                by_user_id: row.get_str("by_user_id")?,
                plugin_id: row.get_opt_str("plugin_id")?,
                seq: row.get_i64("seq")?,
                ordinal: row.get_int("ordinal")?,
            })
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()?;

    let mut mcps_q = exec.sql();
    let has_user_oauth_clients = mcps_have_user_oauth_clients_column(exec).await?;
    mcps_q.push(
        "SELECT server_id, name, url, command, args_json, env_json, cwd, data_cwd, scope, \
         user_id, by_user_id, plugin_id, headers_json, oauth_client_json",
    );
    if has_user_oauth_clients {
        mcps_q.push(", user_oauth_clients_json");
    }
    mcps_q
        .push(", auth_required, seq, ordinal FROM mcps")
        .where_space_only()
        .push(" ORDER BY ordinal ASC, server_id ASC");
    let mcps = exec
        .fetch_all(mcps_q)
        .await?
        .into_iter()
        .map(|row| {
            Ok(McpRow {
                server_id: row.get_str("server_id")?,
                name: row.get_str("name")?,
                url: row.get_opt_str("url")?,
                command: row.get_opt_str("command")?,
                args_json: row.get_str("args_json")?,
                env_json: row.get_str("env_json")?,
                cwd: row.get_opt_str("cwd")?,
                data_cwd: row.get_int("data_cwd")?,
                scope: row.get_str("scope")?,
                user_id: row.get_opt_str("user_id")?,
                by_user_id: row.get_str("by_user_id")?,
                plugin_id: row.get_opt_str("plugin_id")?,
                headers_json: row.get_str("headers_json")?,
                oauth_client_json: row.get_opt_str("oauth_client_json")?,
                user_oauth_clients_json: if has_user_oauth_clients {
                    row.get_opt_str("user_oauth_clients_json")?
                } else {
                    None
                },
                auth_required: row.get_int("auth_required")?,
                seq: row.get_i64("seq")?,
                ordinal: row.get_int("ordinal")?,
            })
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()?;

    let mut plugins_q = exec.sql();
    plugins_q
        .push(
            "SELECT plugin_id, name, version, digest, commit_sha, source, source_identity, \
             enabled, servers_json, skills_json, skipped_json, seq, ordinal FROM plugins",
        )
        .where_space_only()
        .push(" ORDER BY ordinal ASC, plugin_id ASC");
    let plugins = exec
        .fetch_all(plugins_q)
        .await?
        .into_iter()
        .map(|row| {
            Ok(PluginRow {
                plugin_id: row.get_str("plugin_id")?,
                name: row.get_str("name")?,
                version: row.get_opt_str("version")?,
                digest: row.get_str("digest")?,
                commit_sha: row.get_opt_str("commit_sha")?,
                source: row.get_str("source")?,
                source_identity: row.get_opt_str("source_identity")?,
                enabled: row.get_int("enabled")?,
                servers_json: row.get_str("servers_json")?,
                skills_json: row.get_str("skills_json")?,
                skipped_json: row.get_str("skipped_json")?,
                seq: row.get_i64("seq")?,
                ordinal: row.get_int("ordinal")?,
            })
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()?;

    let mut vault_entries_q = exec.sql();
    vault_entries_q
        .push(
            "SELECT entry_id, owner_id, kind, name, label, hint, bots_json, template, \
             schema_json, values_json, ephemeral_run_id, sealed_id, seq, ordinal, \
             last_used_at, last_used_by_bot_id FROM vault_entries",
        )
        .where_space_only()
        .push(" ORDER BY ordinal ASC, entry_id ASC");
    let vault_entries = exec
        .fetch_all(vault_entries_q)
        .await?
        .into_iter()
        .map(|row| {
            Ok(VaultEntryRow {
                entry_id: row.get_str("entry_id")?,
                owner_id: row.get_str("owner_id")?,
                kind: row.get_str("kind")?,
                name: row.get_str("name")?,
                label: row.get_str("label")?,
                hint: row.get_str("hint")?,
                bots_json: row.get_str("bots_json")?,
                template: row.get_opt_str("template")?,
                schema_json: row.get_opt_str("schema_json")?,
                values_json: row.get_opt_str("values_json")?,
                ephemeral_run_id: row.get_opt_str("ephemeral_run_id")?,
                sealed_id: row.get_opt_str("sealed_id")?,
                seq: row.get_i64("seq")?,
                ordinal: row.get_int("ordinal")?,
                last_used_at: row.get_opt_i64("last_used_at")?,
                last_used_by_bot_id: row.get_opt_str("last_used_by_bot_id")?,
            })
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()?;
    rows.space_settings = space_settings;
    rows.space_users = space_users;
    rows.providers = providers;
    rows.models = models;
    rows.approval_rules = approval_rules;
    rows.skills = skills;
    rows.mcps = mcps;
    rows.plugins = plugins;
    rows.vault_entries = vault_entries;
    Ok(())
}

async fn load_hot_pref_and_consent_entities(
    exec: &mut DbExec<'_>,
    rows: &mut HotProjectionRows,
    skip_approval_exceptions: bool,
    skip_labs_overrides: bool,
    include_web_search: bool,
) -> Result<(), StoreError> {
    let mut user_prefs_q = exec.sql();
    user_prefs_q
        .push(
            "SELECT user_id, in_flight_mode, approval_mode, primary_bot_id, \
             primary_bot_initialized",
        )
        .push(if include_web_search {
            ", web_search_json"
        } else {
            ""
        })
        .push(" FROM user_preferences")
        .where_space_only()
        .push(" ORDER BY user_id ASC");
    let user_preferences = exec
        .fetch_all(user_prefs_q)
        .await?
        .into_iter()
        .map(|row| {
            Ok(UserPreferenceRow {
                user_id: row.get_str("user_id")?,
                in_flight_mode: row.get_opt_str("in_flight_mode")?,
                approval_mode: row.get_opt_str("approval_mode")?,
                primary_bot_id: row.get_opt_str("primary_bot_id")?,
                primary_bot_initialized: row.get_int("primary_bot_initialized")?,
                web_search_json: if include_web_search {
                    row.get_opt_str("web_search_json")?
                } else {
                    None
                },
            })
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()?;

    let mut mutes_q = exec.sql();
    mutes_q
        .push("SELECT user_id, scope_json, muted FROM notification_mutes")
        .where_space_only()
        .push(" ORDER BY user_id ASC, scope_json ASC");
    let notification_mutes = exec
        .fetch_all(mutes_q)
        .await?
        .into_iter()
        .map(|row| {
            Ok(NotificationMuteRow {
                user_id: row.get_str("user_id")?,
                scope_json: row.get_str("scope_json")?,
                muted: row.get_int("muted")?,
            })
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()?;

    let mut first_use_q = exec.sql();
    first_use_q
        .push("SELECT bot_id, user_id, computer_id FROM first_use_consents")
        .where_space_only()
        .push(" ORDER BY bot_id ASC, user_id ASC, computer_id ASC");
    let first_use_consents = exec
        .fetch_all(first_use_q)
        .await?
        .into_iter()
        .map(|row| {
            Ok(FirstUseConsentRow {
                bot_id: row.get_str("bot_id")?,
                user_id: row.get_str("user_id")?,
                computer_id: row.get_str("computer_id")?,
            })
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()?;

    let mut script_runs_q = exec.sql();
    script_runs_q
        .push("SELECT bot_id, user_id, skill_id, script FROM script_run_consents")
        .where_space_only()
        .push(" ORDER BY bot_id ASC, user_id ASC, skill_id ASC, script ASC");
    let script_run_consents = exec
        .fetch_all(script_runs_q)
        .await?
        .into_iter()
        .map(|row| {
            Ok(ScriptRunConsentRow {
                bot_id: row.get_str("bot_id")?,
                user_id: row.get_str("user_id")?,
                skill_id: row.get_str("skill_id")?,
                script: row.get_str("script")?,
            })
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()?;

    let mut owner_comp_q = exec.sql();
    owner_comp_q
        .push("SELECT owner_id, computer_id FROM owner_computer_consents")
        .where_space_only()
        .push(" ORDER BY owner_id ASC, computer_id ASC");
    let owner_computer_consents = exec
        .fetch_all(owner_comp_q)
        .await?
        .into_iter()
        .map(|row| {
            Ok(OwnerComputerConsentRow {
                owner_id: row.get_str("owner_id")?,
                computer_id: row.get_str("computer_id")?,
            })
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()?;

    let mut screen_gens_q = exec.sql();
    screen_gens_q
        .push("SELECT computer_id, bot_key, generation FROM screen_generations")
        .where_space_only()
        .push(" ORDER BY computer_id ASC, bot_key ASC");
    let screen_generations = exec
        .fetch_all(screen_gens_q)
        .await?
        .into_iter()
        .map(|row| {
            Ok(ScreenGenerationRow {
                computer_id: row.get_str("computer_id")?,
                bot_key: row.get_str("bot_key")?,
                generation: row.get_i64("generation")?,
            })
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()?;

    let mut screen_moves_q = exec.sql();
    screen_moves_q
        .push("SELECT bot_id, from_computer_id FROM screen_moves")
        .where_space_only()
        .push(" ORDER BY bot_id ASC");
    let screen_moves = exec
        .fetch_all(screen_moves_q)
        .await?
        .into_iter()
        .map(|row| {
            Ok(ScreenMoveRow {
                bot_id: row.get_str("bot_id")?,
                from_computer_id: row.get_str("from_computer_id")?,
            })
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()?;
    let approval_exceptions = if skip_approval_exceptions {
        Vec::new()
    } else {
        let mut exceptions_q = exec.sql();
        exceptions_q
            .push("SELECT user_id, id, effect, text, enabled, created_at FROM approval_exceptions")
            .where_space_only()
            .push(" ORDER BY user_id ASC, created_at ASC, id ASC");
        exec.fetch_all(exceptions_q)
            .await?
            .into_iter()
            .map(|row| {
                Ok(ApprovalExceptionRow {
                    user_id: row.get_str("user_id")?,
                    id: row.get_str("id")?,
                    effect: row.get_str("effect")?,
                    text: row.get_str("text")?,
                    enabled: row.get_int("enabled")?,
                    created_at: row.get_i64("created_at")?,
                })
            })
            .collect::<Result<Vec<_>, sqlx::Error>>()?
    };
    let labs_overrides = if skip_labs_overrides {
        Vec::new()
    } else {
        let mut labs_q = exec.sql();
        labs_q
            .push("SELECT scope, user_id, flag_key, enabled, updated_seq FROM labs_overrides")
            .where_space_only()
            .push(" ORDER BY scope ASC, user_id ASC, flag_key ASC");
        exec.fetch_all(labs_q)
            .await?
            .into_iter()
            .map(|row| {
                Ok(LabsOverrideRow {
                    scope: row.get_str("scope")?,
                    user_id: row.get_str("user_id")?,
                    flag_key: row.get_str("flag_key")?,
                    enabled: row.get_int("enabled")?,
                    updated_seq: row.get_i64("updated_seq")?,
                })
            })
            .collect::<Result<Vec<_>, sqlx::Error>>()?
    };
    rows.user_preferences = user_preferences;
    rows.notification_mutes = notification_mutes;
    rows.first_use_consents = first_use_consents;
    rows.script_run_consents = script_run_consents;
    rows.owner_computer_consents = owner_computer_consents;
    rows.screen_generations = screen_generations;
    rows.screen_moves = screen_moves;
    rows.approval_exceptions = approval_exceptions;
    rows.labs_overrides = labs_overrides;
    Ok(())
}

async fn load_hot_active_run_entities(
    exec: &mut DbExec<'_>,
    rows: &mut HotProjectionRows,
) -> Result<(), StoreError> {
    let mut active_run_records_q = exec.sql();
    active_run_records_q
        .push("SELECT run_id, chat_id, bot_id, status, state_json FROM active_runs")
        .where_space_only()
        .push(" ORDER BY run_id ASC");
    let active_run_records = exec
        .fetch_all(active_run_records_q)
        .await?
        .into_iter()
        .map(|row| {
            Ok(ActiveRunRow {
                run_id: row.get_str("run_id")?,
                chat_id: row.get_str("chat_id")?,
                bot_id: row.get_str("bot_id")?,
                status: row.get_str("status")?,
                state_json: row.get_str("state_json")?,
            })
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()?;

    let mut active_run_entries_q = exec.sql();
    active_run_entries_q
        .push("SELECT run_id, entry_kind, entry_key, data_json FROM active_run_entries")
        .where_space_only()
        .push(" ORDER BY run_id ASC, entry_kind ASC, entry_key ASC");
    let active_run_entries = exec
        .fetch_all(active_run_entries_q)
        .await?
        .into_iter()
        .map(|row| {
            Ok(ActiveRunEntryRow {
                run_id: row.get_str("run_id")?,
                entry_kind: row.get_str("entry_kind")?,
                entry_key: row.get_str("entry_key")?,
                data_json: row.get_str("data_json")?,
            })
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()?;

    let mut active_questions_q = exec.sql();
    active_questions_q
        .push(
            "SELECT question_id, message_id, run_id, chat_id, bot_id, acting_id, step, \
             call_index, call, input_json, decision_json, answer_id, expired, closed, \
             expires_at, seq, answer_app_context_seq, answer_app_context_json \
             FROM questions WHERE ",
        )
        .where_space()
        .push(
            "((decision_json IS NULL AND expired = 0 AND closed = 0) \
              OR run_id IN (SELECT run_id FROM active_runs",
        )
        .where_space_only()
        .push(")) ORDER BY question_id ASC");
    let active_questions = exec
        .fetch_all(active_questions_q)
        .await?
        .into_iter()
        .map(|row| {
            Ok(QuestionRow {
                question_id: row.get_str("question_id")?,
                message_id: row.get_opt_str("message_id")?,
                run_id: row.get_str("run_id")?,
                chat_id: row.get_str("chat_id")?,
                bot_id: row.get_str("bot_id")?,
                acting_id: row.get_str("acting_id")?,
                step: row.get_int("step")?,
                call_index: row.get_int("call_index")?,
                call: row.get_str("call")?,
                input_json: row.get_str("input_json")?,
                decision_json: row.get_opt_str("decision_json")?,
                answer_id: row.get_opt_str("answer_id")?,
                expired: row.get_int("expired")?,
                closed: row.get_int("closed")?,
                expires_at: row.get_opt_i64("expires_at")?,
                seq: row.get_i64("seq")?,
                answer_app_context_seq: row.get_opt_i64("answer_app_context_seq")?,
                answer_app_context_json: row.get_opt_str("answer_app_context_json")?,
            })
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()?;

    rows.active_run_records = active_run_records;
    rows.active_run_entries = active_run_entries;
    rows.active_questions = active_questions;
    Ok(())
}

/// Whether the canonical `bots` table carries the schema 65 additively added
/// `starter_prompts_json` column.
///
/// A schema 64 SQLite source opened by the offline migrator predates that
/// column; its Hot rows read as having no starter prompts and the target
/// column keeps its default until new writes.
async fn bots_have_starter_prompts_column(exec: &mut DbExec<'_>) -> Result<bool, StoreError> {
    let mut q = exec.sql();
    if exec.dialect().is_postgres() {
        q.push(
            "SELECT EXISTS (SELECT 1 FROM pg_catalog.pg_attribute a \
             JOIN pg_catalog.pg_class c ON c.oid = a.attrelid \
             JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
             WHERE n.nspname = current_schema() AND c.relname = 'bots' \
             AND a.attname = 'starter_prompts_json' AND NOT a.attisdropped)",
        );
    } else {
        q.push(
            "SELECT EXISTS (SELECT 1 FROM pragma_table_info('bots') \
             WHERE name = 'starter_prompts_json')",
        );
    }
    Ok(exec.fetch_bool(q).await?)
}

/// Whether `computers` carries the schema 66 `update_policy` column.
///
/// The offline migrator reads schema 64/65 sources with this build. A missing
/// column means every Computer keeps the nullable `Ask` default until a new
/// policy event is projected; it must not force a rebuild or refuse the source.
async fn computers_have_update_policy_column(exec: &mut DbExec<'_>) -> Result<bool, StoreError> {
    let mut q = exec.sql();
    if exec.dialect().is_postgres() {
        q.push(
            "SELECT EXISTS (SELECT 1 FROM pg_catalog.pg_attribute a \
             JOIN pg_catalog.pg_class c ON c.oid = a.attrelid \
             JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
             WHERE n.nspname = current_schema() AND c.relname = 'computers' \
             AND a.attname = 'update_policy' AND NOT a.attisdropped)",
        );
    } else {
        q.push(
            "SELECT EXISTS (SELECT 1 FROM pragma_table_info('computers') \
             WHERE name = 'update_policy')",
        );
    }
    Ok(exec.fetch_bool(q).await?)
}

/// Whether `computers` carries the schema 82 `app_grants_json` and
/// `require_foreground_consent` columns.
///
/// The offline migrator reads schema 81 sources with this build. A missing
/// column pair means every Computer keeps no application grants and asks
/// before bringing an application to the foreground until a new policy event
/// is projected; it must not force a rebuild or refuse the source.
async fn computers_have_app_policy_columns(exec: &mut DbExec<'_>) -> Result<bool, StoreError> {
    let mut q = exec.sql();
    if exec.dialect().is_postgres() {
        q.push(
            "SELECT EXISTS (SELECT 1 FROM pg_catalog.pg_attribute a \
             JOIN pg_catalog.pg_class c ON c.oid = a.attrelid \
             JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
             WHERE n.nspname = current_schema() AND c.relname = 'computers' \
             AND a.attname = 'app_grants_json' AND NOT a.attisdropped) \
             AND EXISTS (SELECT 1 FROM pg_catalog.pg_attribute a \
             JOIN pg_catalog.pg_class c ON c.oid = a.attrelid \
             JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
             WHERE n.nspname = current_schema() AND c.relname = 'computers' \
             AND a.attname = 'require_foreground_consent' AND NOT a.attisdropped)",
        );
    } else {
        q.push(
            "SELECT EXISTS (SELECT 1 FROM pragma_table_info('computers') \
             WHERE name = 'app_grants_json') \
             AND EXISTS (SELECT 1 FROM pragma_table_info('computers') \
             WHERE name = 'require_foreground_consent')",
        );
    }
    Ok(exec.fetch_bool(q).await?)
}

/// Whether `chats` carries the schema 87 `work_plan_json` and
/// `work_plan_updated_at` columns.
///
/// An offline migration source written before schema 87 has no Chat work
/// progress columns; its rows read as having no Chat work plan until new
/// writes.
async fn chats_have_work_plan_columns(exec: &mut DbExec<'_>) -> Result<bool, StoreError> {
    let mut q = exec.sql();
    if exec.dialect().is_postgres() {
        q.push(
            "SELECT EXISTS (SELECT 1 FROM pg_catalog.pg_attribute a \
             JOIN pg_catalog.pg_class c ON c.oid = a.attrelid \
             JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
             WHERE n.nspname = current_schema() AND c.relname = 'chats' \
             AND a.attname = 'work_plan_json' AND NOT a.attisdropped) \
             AND EXISTS (SELECT 1 FROM pg_catalog.pg_attribute a \
             JOIN pg_catalog.pg_class c ON c.oid = a.attrelid \
             JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
             WHERE n.nspname = current_schema() AND c.relname = 'chats' \
             AND a.attname = 'work_plan_updated_at' AND NOT a.attisdropped)",
        );
    } else {
        q.push(
            "SELECT EXISTS (SELECT 1 FROM pragma_table_info('chats') \
             WHERE name = 'work_plan_json') \
             AND EXISTS (SELECT 1 FROM pragma_table_info('chats') \
             WHERE name = 'work_plan_updated_at')",
        );
    }
    Ok(exec.fetch_bool(q).await?)
}

async fn groups_have_archived_column(exec: &mut DbExec<'_>) -> Result<bool, StoreError> {
    let mut q = exec.sql();
    if exec.dialect().is_postgres() {
        q.push(
            "SELECT EXISTS (SELECT 1 FROM pg_catalog.pg_attribute a \
             JOIN pg_catalog.pg_class c ON c.oid = a.attrelid \
             JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
             WHERE n.nspname = current_schema() AND c.relname = 'groups' \
             AND a.attname = 'archived' AND NOT a.attisdropped)",
        );
    } else {
        q.push(
            "SELECT EXISTS (SELECT 1 FROM pragma_table_info('groups') \
             WHERE name = 'archived')",
        );
    }
    Ok(exec.fetch_bool(q).await?)
}

/// Whether `mcps` carries the schema 86 `user_oauth_clients_json` column.
///
/// The offline migrator reads schema 85 and older sources with this build. A
/// missing column means every server starts with no personal overrides until
/// a new override event is projected; it must not force a rebuild or refuse
/// the source.
async fn mcps_have_user_oauth_clients_column(exec: &mut DbExec<'_>) -> Result<bool, StoreError> {
    let mut q = exec.sql();
    if exec.dialect().is_postgres() {
        q.push(
            "SELECT EXISTS (SELECT 1 FROM pg_catalog.pg_attribute a \
             JOIN pg_catalog.pg_class c ON c.oid = a.attrelid \
             JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
             WHERE n.nspname = current_schema() AND c.relname = 'mcps' \
             AND a.attname = 'user_oauth_clients_json' AND NOT a.attisdropped)",
        );
    } else {
        q.push(
            "SELECT EXISTS (SELECT 1 FROM pragma_table_info('mcps') \
             WHERE name = 'user_oauth_clients_json')",
        );
    }
    Ok(exec.fetch_bool(q).await?)
}

/// Reads the cursor, O(1) event-bound checks, the one allowed legacy cursor
/// marker, and required Hot DTO rows inside the caller's consistent read
/// snapshot.
///
/// A failed compatibility check refuses the Space without loading entity or
/// Hot projection tables.
pub async fn read_projection_metadata(
    exec: &mut DbExec<'_>,
) -> Result<ProjectionMetadata, StoreError> {
    // A current SQLite Space must still carry its required auxiliary catalog.
    // Check it before reading trust markers so a missing table can never be
    // accepted as Fresh/Trusted or sign a manifest.
    let mut sqlite_version = None;
    if let Some(connection) = exec.sqlite_conn_mut() {
        let version: i64 = sqlx::query_scalar("PRAGMA user_version")
            .fetch_one(&mut *connection)
            .await?;
        crate::schema::verify_current_sqlite_catalog(connection)
            .await
            .map_err(|error| StoreError::Corrupt(error.to_string()))?;
        sqlite_version = Some(version);
    }
    let last_seq = auxiliary::read_last_seq(exec).await?;

    let mut marker_q = exec.sql();
    marker_q
        .push("SELECT key, value FROM meta WHERE ")
        .where_space()
        .push(
            "key IN ('projection_seq', 'floor_seq', 'rebuild_cursor', \
             'min_reader_version')",
        );
    let mut projection_seq = None;
    let mut min_reader_version = None;
    let mut floor_seq = Seq::ZERO;
    let mut rebuild_cursor = None;
    for row in exec.fetch_all(marker_q).await? {
        let key = row.get_str("key")?;
        let value = row.get_str("value")?;
        match key.as_str() {
            "projection_seq" => projection_seq = Some(value),
            "floor_seq" => floor_seq = parse_meta_seq(&value, "floor_seq")?,
            "rebuild_cursor" => rebuild_cursor = Some(parse_meta_seq(&value, "rebuild_cursor")?),
            "min_reader_version" => min_reader_version = value.parse::<i64>().ok(),
            _ => unreachable!("marker query returned an unknown key"),
        }
    }

    verify_event_bounds_fast(exec, last_seq, floor_seq).await?;

    // Probe the catalog before reading projection tables so a legacy database
    // predating the schema 38 additive tables reports untrusted metadata rather
    // than a SQL error; the cursor and event-bound checks above stay authoritative.
    let mut tables_q = exec.sql();
    if exec.dialect().is_postgres() {
        tables_q.push(
            "SELECT c.relname::text \
             FROM pg_catalog.pg_class c \
             JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
             WHERE n.nspname = current_schema() \
               AND c.relkind IN ('r', 'p', 'v', 'f') \
               AND (pg_catalog.pg_has_role(c.relowner, 'USAGE') \
                    OR pg_catalog.has_table_privilege(c.oid, 'SELECT, INSERT, UPDATE, DELETE, TRUNCATE, REFERENCES, TRIGGER') \
                    OR pg_catalog.has_any_column_privilege(c.oid, 'SELECT, INSERT, UPDATE, REFERENCES'))",
        );
    } else {
        tables_q.push("SELECT name FROM sqlite_master WHERE type = 'table'");
    }
    let tables: HashSet<String> = exec
        .fetch_all(tables_q)
        .await?
        .into_iter()
        .map(|row| row.col_str(0))
        .collect::<Result<HashSet<String>, sqlx::Error>>()?;
    // A current schema 66 Space requires every projection table. The offline
    // migrator also reads trusted schema 64 SQLite sources, whose projections
    // predate the additive schema 65 `bot_template_links` table: that table
    // starts empty on the target and must not fail the source read.
    let legacy_source = sqlite_version
        .is_some_and(|version| version < neha::schema::BOT_TEMPLATE_LINKS_SCHEMA_VERSION);
    // A trusted schema 67/68 SQLite source predates the schema 69 summary
    // tables; the offline migrator recreates them on the target, so their
    // absence on the source is not a missing projection.
    let legacy_usage_source = sqlite_version
        .is_some_and(|version| version < neha::schema::BOT_USAGE_TOTALS_SCHEMA_VERSION);
    let legacy_workspace_dirs_source = sqlite_version.is_some_and(|version| {
        version < neha::schema::BOT_WORKSPACE_DIR_RESERVATIONS_SCHEMA_VERSION
    });
    let legacy_memory_source = sqlite_version
        .is_some_and(|version| version < neha::schema::MEMORY_TOMBSTONES_SCHEMA_VERSION);
    // A trusted schema 75/76 SQLite source predates the schema 77 `run_steers`
    // table; the target recreates it empty, so its absence is not a missing
    // projection.
    let legacy_run_steers_source =
        sqlite_version.is_some_and(|version| version < neha::schema::EVENT_FACTS_SCHEMA_VERSION);
    if let Some(missing) = ProjectionTable::missing_core(|name| {
        tables.contains(name)
            || (legacy_source && name == ProjectionTable::BotTemplateLinks.name())
            || (legacy_usage_source && matches!(name, "bot_usage_totals" | "bot_usage_cost_totals"))
            || (legacy_workspace_dirs_source && name == "bot_workspace_dir_reservations")
            || (legacy_memory_source && name == ProjectionTable::MemoryTombstones.name())
            || (legacy_run_steers_source && name == ProjectionTable::RunSteers.name())
    }) {
        return Err(corrupt(format!(
            "the projection table {missing} is missing; this Space must be restored from a backup"
        )));
    }
    let mut metadata = ProjectionMetadata {
        last_seq,
        floor_seq,
        rebuild_cursor,
        projection_seq,
        min_reader_version,
        hot_projections: None,
        has_projection_rows: None,
    };

    if metadata.needs_hot_projections() {
        let skip_approval_exceptions = !tables.contains("approval_exceptions");
        let skip_labs_overrides = !tables.contains("labs_overrides");
        metadata.hot_projections = Some(
            Box::pin(load_hot_projection_rows_inner(
                exec,
                skip_approval_exceptions,
                skip_labs_overrides,
                sqlite_version
                    .is_none_or(|version| version >= neha::schema::WEB_SEARCH_SCHEMA_VERSION),
                sqlite_version
                    .is_none_or(|version| version >= neha::schema::SPACE_LIMITS_SCHEMA_VERSION),
            ))
            .await?,
        );
    }

    if metadata.needs_projection_presence() {
        let mut has_projection_rows = false;
        for table in ProjectionTable::ALL {
            let physical = table.name();
            if !tables.contains(physical) {
                continue;
            }
            let mut q = exec.sql();
            q.push("SELECT EXISTS(SELECT 1 FROM ")
                .push(physical)
                .where_space_only()
                .push(")");
            has_projection_rows |= exec.fetch_bool(q).await?;
        }
        if !exec.dialect().is_postgres() && tables.contains("messages_fts") {
            let mut fts_q = exec.sql();
            fts_q.push("SELECT EXISTS(SELECT 1 FROM messages_fts)");
            has_projection_rows |= exec.fetch_bool(fts_q).await?;
        }
        metadata.has_projection_rows = Some(has_projection_rows);
    }

    Ok(metadata)
}

/// Deletes at most `limit` rows from one projection or entity table for the
/// current Space inside an active write transaction.
pub async fn delete_projection_table_batch(
    exec: &mut DbExec<'_>,
    table: &'static str,
    limit: i64,
) -> Result<u64, StoreError> {
    let mut q = exec.sql();
    if exec.dialect().is_postgres() {
        q.push("DELETE FROM ")
            .push(table)
            .push(" WHERE ")
            .where_space()
            .push("ctid IN (SELECT ctid FROM ")
            .push(table)
            .where_space_only()
            .push(" LIMIT ")
            .bind(limit)
            .push(")");
    } else {
        q.push("DELETE FROM ")
            .push(table)
            .push(" WHERE rowid IN (SELECT rowid FROM ")
            .push(table)
            .push(" LIMIT ")
            .bind(limit)
            .push(")");
    }
    exec.execute(q).await.map_err(StoreError::from)
}

/// Hydrates Hot [`State`] and [`WakeupState`] from the canonical Hot tables
/// at `expected_seq` inside the caller's read snapshot. Returns `Ok(None)`
/// when the persisted checkpoint cannot be validated cleanly so an unpruned
/// rebuild can fall back to seq0.
/// Hydrates a resumed rebuild checkpoint from the projection tables.
///
/// The schema 70 reservation table is rewritten in the same batch
/// transactions as the projection rows and checkpoint cursor, so any
/// checkpoint written by this build is consistent. A pre-schema-70 checkpoint
/// is cleared by the v70 migration and therefore never resumed.
pub async fn hydrate_rebuild_resume_state(
    exec: &mut DbExec<'_>,
    expected_seq: Seq,
) -> Result<Option<(State, WakeupState)>, StoreError> {
    hydrate_resume_state(exec, expected_seq).await
}

pub async fn hydrate_resume_state(
    exec: &mut DbExec<'_>,
    expected_seq: Seq,
) -> Result<Option<(State, WakeupState)>, StoreError> {
    let hot = load_hot_projection_rows(exec).await?;
    let Ok(state) = neha_record::entities::hydrate_hot_state_checked(&hot, Some(expected_seq))
    else {
        return Ok(None);
    };
    let wakeup_request = neha_record::store::read::WakeupHydrationRequest::from_hot_state(&state);
    let wakeup_data = reads::read_wakeup_hydration(exec, wakeup_request).await?;
    let Ok(wakeup) = WakeupState::from_hot_and_projections(&state, &wakeup_data) else {
        return Ok(None);
    };
    Ok(Some((state, wakeup)))
}

/// Deletes at most `limit` rows from SQLite's `messages_fts` virtual table
/// inside an active write transaction.
pub async fn delete_sqlite_fts_batch(exec: &mut DbExec<'_>, limit: i64) -> Result<u64, StoreError> {
    let Some(conn) = exec.sqlite_conn_mut() else {
        return Ok(0);
    };
    let result = sqlx::query(
        "DELETE FROM messages_fts WHERE rowid IN (SELECT rowid FROM messages_fts LIMIT ?)",
    )
    .bind(limit)
    .execute(conn)
    .await?;
    Ok(result.rows_affected())
}

/// Writes one replayed rebuild batch's canonical SQL mutations inside
/// the active write transaction.
pub async fn write_rebuild_batch(
    exec: &mut DbExec<'_>,
    plan: &CommitPlan,
) -> Result<(), StoreError> {
    writer::write_projections(exec, plan.projection_mutations()).await
}

/// Rebuilds the schema 69 usage summary tables from their canonical sources
/// inside the caller's open write transaction.
///
/// `bot_usage_totals` is derived from the started Runs (split-safe sums, never
/// a raw `SUM`); `bot_usage_cost_totals` is derived from the immutable
/// `usage_records` ledger, so it is empty on an import whose ledger was
/// stripped. The projection rebuild and the offline import both call this
/// helper before they stamp trust.
pub async fn rebuild_usage_totals_in_tx(exec: &mut DbExec<'_>) -> Result<(), StoreError> {
    writer::rebuild_bot_usage_totals(exec).await?;
    writer::rebuild_bot_usage_cost_totals(exec).await?;
    Ok(())
}

/// Writes the initial `space_settings` singleton when no events were applied,
/// stamps the legacy projection trust markers at `last_seq` while the Space's
/// reader gate is below 78, and clears any resumable `rebuild_cursor`.
pub async fn finalize_rebuild_in_tx(
    exec: &mut DbExec<'_>,
    state: &State,
    applied_seq: Seq,
    last_seq: Seq,
) -> Result<(), StoreError> {
    if applied_seq == Seq::ZERO {
        let settings_row = SpaceSettingsRow::from_state(state, Seq::ZERO)
            .map_err(|error| StoreError::Corrupt(error.to_string()))?;
        writer::write_projections(
            exec,
            &[ProjectionMutation::SpaceSettingsUpsert(Box::new(
                settings_row,
            ))],
        )
        .await?;
    }
    rebuild_usage_totals_in_tx(exec).await?;
    writer::write_marker(exec, last_seq).await?;
    auxiliary::clear_rebuild_cursor(exec).await?;
    Ok(())
}

/// Rebuilds every canonical Space table from `seq0` inside the caller's single
/// active write transaction. Reserved for offline migration, migration
/// fixtures, and benchmarks; runtime open never calls it. Refuses when
/// `meta.floor_seq > 0`.
pub async fn rebuild_projections_in_tx(exec: &mut DbExec<'_>) -> Result<(State, Seq), StoreError> {
    let floor_seq = auxiliary::read_floor_seq(exec).await?;
    if floor_seq > Seq::ZERO {
        return Err(corrupt(format!(
            "offline projection rebuild refused after event pruning (floor_seq={})",
            floor_seq.as_i64()
        )));
    }
    writer::reset_projections(exec).await?;
    let last = auxiliary::read_last_seq_for_update(exec).await?;
    let mut state = State::default();
    let mut wakeup = WakeupState::from_state(&state, &neha_record::state::ColdStore::complete())
        .map_err(StoreError::Corrupt)?;
    let mut cursor = Seq::ZERO;
    let mut applied_seq = Seq::ZERO;
    while cursor < last {
        let page = reads::read_raw_events_from(exec, cursor, REBUILD_PAGE_SIZE).await?;
        if page.next <= cursor {
            return Err(corrupt("projection replay made no progress"));
        }
        let next_cursor = page.next;
        let events = page.into_events_until(cursor, last)?;
        cursor = next_cursor;
        if events.is_empty() {
            continue;
        }
        let next_applied = events.last().expect("nonempty event page").seq;
        let cold_read_req = neha_record::state::cold_read::ColdReadRequest::for_events(
            &state,
            applied_seq,
            &events,
        );
        let cold_read = reads::read_cold_unchecked(exec, cold_read_req).await?;
        let plan = CommitPlan::build_replay_with_cold_read(
            &state,
            applied_seq,
            events,
            &wakeup,
            Timestamp::now(),
            Some(cold_read),
        )
        .map_err(|error| StoreError::Corrupt(format!("projection replay failed: {error}")))?;
        write_rebuild_batch(exec, &plan).await?;
        plan.apply(applied_seq, &mut state, &mut wakeup)
            .map_err(|error| StoreError::FatalProjection(error.to_string()))?;
        applied_seq = next_applied;
    }
    if cursor != last {
        return Err(corrupt(format!(
            "projection replay ended at {cursor:?}, expected last_seq {last:?}"
        )));
    }
    finalize_rebuild_in_tx(exec, &state, applied_seq, last).await?;
    Ok((state, last))
}
