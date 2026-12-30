//! Hot row derivation: Class A configuration and entity collections plus the
//! active Run lane and its side tables.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use neha::id::Id;
use neha::seq::Seq;
use serde::Serialize;

use crate::entities::dto::{
    ActiveRunDto, ReplySeqDto, RunAnswerDto, RunAnswerKind, RunReplyDto, RunSteerDto, WaitSkipDto,
};
use crate::projection::{
    ActiveRunEntryRow, ActiveRunRow, ApprovalExceptionRow, ApprovalRuleRow, AutomationRow,
    BoardGrantRow, BoardRow, BotRow, ChatRow, ComputerGrantRow, ComputerRow, FirstUseConsentRow,
    GroupMemberRow, GroupRow, LabsOverrideRow, McpRow, ModelRow, NotificationMuteRow,
    OwnerComputerConsentRow, PluginRow, ProjectionBase, ProjectionKey, ProjectionMaterializeError,
    ProjectionMutation, ProjectionRow, ProjectionRowKey, ProjectionTable, ProviderRow, RunScope,
    ScreenGenerationRow, ScreenMoveRow, ScriptRunConsentRow, SkillRow, SpaceSettingsRow,
    SpaceUserRow, UserPreferenceRow, VaultEntryRow, encode_sorted_json,
};
use crate::state::{
    BoardView, Change, ChatView, ColdDelta, GroupView, OrderDelta, RunView, StateCollections as _,
    StateDelta, VecDelta,
};

use super::{MutationSet, changed_value};

/// Appends every Hot row mutation: Class A entities, configuration, and the
/// active Run lane.
pub(super) fn collect(
    base: &dyn ProjectionBase,
    delta: &StateDelta,
    cold_delta: &ColdDelta,
    scopes: &[RunScope],
    output: &mut MutationSet,
) -> Result<(), ProjectionMaterializeError> {
    collect_core_entities(base, delta, output)?;
    collect_config_entities(base, delta, output)?;
    collect_active_run_state(base, delta, cold_delta, scopes, output)?;
    Ok(())
}

fn collect_core_entities(
    base: &dyn ProjectionBase,
    delta: &StateDelta,
    output: &mut MutationSet,
) -> Result<(), ProjectionMaterializeError> {
    for (id, change) in &delta.bots.changes {
        match change {
            Change::Upsert(touch) => output.upsert(&BotRow::from_view(&touch.value)?, false)?,
            Change::Delete { .. } => output.delete(ProjectionMutation::BotDelete(*id)),
            Change::Evict(_) => {}
        }
    }
    for (id, change) in &delta.computers.changes {
        match change {
            Change::Upsert(touch) => {
                output.upsert(&ComputerRow::from_view(&touch.value)?, false)?;
            }
            Change::Delete { .. } => output.delete(ProjectionMutation::ComputerDelete(*id)),
            Change::Evict(_) => {}
        }
    }
    for ((computer, bot), inserted, _) in &delta.computer_grants.changes {
        if *inserted {
            output.upsert(&ComputerGrantRow::from_pair(*computer, *bot), false)?;
        } else {
            output.delete(ProjectionMutation::ComputerGrantDelete {
                computer_id: *computer,
                bot_id: *bot,
            });
        }
    }
    for (id, change) in &delta.automation.changes {
        match change {
            Change::Upsert(touch) => {
                output.upsert(&AutomationRow::from_view(&touch.value)?, false)?;
            }
            Change::Delete { .. } => output.delete(ProjectionMutation::AutomationDelete(*id)),
            Change::Evict(_) => {}
        }
    }

    let failed_for = |id: Id| match delta
        .chat_runs
        .changes
        .iter()
        .find(|(known, _)| *known == id)
        .map(|(_, change)| change)
    {
        Some(Change::Upsert(touch)) => touch.value.failed,
        Some(Change::Delete { .. } | Change::Evict(_)) => false,
        None => base.chat_run_failed(&id),
    };
    let resolve_chat = |id: Id| -> Option<&ChatView> {
        match delta
            .chats
            .changes
            .iter()
            .find(|(known, _)| *known == id)
            .map(|(_, change)| change)
        {
            Some(Change::Upsert(touch)) => Some(&touch.value),
            Some(Change::Delete { .. } | Change::Evict(_)) => None,
            None => base.chat(&id),
        }
    };
    let resolve_group = |id: Id| -> Option<&GroupView> {
        match delta
            .groups
            .changes
            .iter()
            .find(|(known, _)| *known == id)
            .map(|(_, change)| change)
        {
            Some(Change::Upsert(touch)) => Some(&touch.value),
            Some(Change::Delete { .. } | Change::Evict(_)) => None,
            None => base.group(&id),
        }
    };
    let resolve_board = |id: Id| -> Option<&BoardView> {
        match delta
            .boards
            .changes
            .iter()
            .find(|(known, _)| *known == id)
            .map(|(_, change)| change)
        {
            Some(Change::Upsert(touch)) => Some(&touch.value),
            Some(Change::Delete { .. } | Change::Evict(_)) => None,
            None => base.board(&id),
        }
    };

    let mut touched_chats = BTreeSet::<Id>::new();
    let mut touched_groups = BTreeSet::<Id>::new();
    let mut touched_boards = BTreeSet::<Id>::new();
    for (id, _) in &delta.chats.changes {
        touched_chats.insert(*id);
    }
    for (id, _) in &delta.groups.changes {
        touched_groups.insert(*id);
    }
    for (id, _) in &delta.boards.changes {
        touched_boards.insert(*id);
    }
    for (id, _) in &delta.chat_runs.changes {
        if resolve_chat(*id).is_some() || base.chat(id).is_some() {
            touched_chats.insert(*id);
        } else if resolve_group(*id).is_some() || base.group(id).is_some() {
            touched_groups.insert(*id);
        } else if resolve_board(*id).is_some_and(|board| board.standalone)
            || base.board(id).is_some_and(|board| board.standalone)
        {
            touched_boards.insert(*id);
        }
    }

    for id in touched_chats {
        let Some(chat) = resolve_chat(id) else {
            output.delete(ProjectionMutation::ChatDelete(id));
            continue;
        };
        output.upsert(&ChatRow::from_view(chat, failed_for(id))?, false)?;
    }

    for id in touched_groups {
        let Some(group) = resolve_group(id) else {
            output.delete(ProjectionMutation::GroupMembersDelete { group_id: id });
            output.delete(ProjectionMutation::GroupDelete(id));
            continue;
        };
        output.upsert(&GroupRow::from_view(group, failed_for(id))?, false)?;
        let members_changed = base
            .group(&id)
            .is_none_or(|previous| previous.members != group.members);
        if members_changed {
            output.delete(ProjectionMutation::GroupMembersDelete { group_id: id });
            for (ordinal, member) in group.members.iter().enumerate() {
                output.upsert(&GroupMemberRow::from_view(id, member, ordinal)?, false)?;
            }
        }
    }

    for id in touched_boards {
        let Some(board) = resolve_board(id) else {
            output.delete(ProjectionMutation::BoardGrantsDelete { board_id: id });
            output.delete(ProjectionMutation::BoardDelete(id));
            continue;
        };
        output.upsert(&BoardRow::from_view(board, failed_for(id))?, false)?;
        let grants_changed = base
            .board(&id)
            .is_none_or(|previous| previous.members != board.members);
        if grants_changed {
            output.delete(ProjectionMutation::BoardGrantsDelete { board_id: id });
            for (ordinal, grant) in board.members.iter().enumerate() {
                output.upsert(&BoardGrantRow::from_view(id, grant, ordinal)?, false)?;
            }
        }
    }

    Ok(())
}

fn apply_order(delta: &OrderDelta, base: &[Id]) -> Vec<Id> {
    let removed = delta
        .removed
        .iter()
        .map(|(index, _)| *index)
        .collect::<BTreeSet<_>>();
    base.iter()
        .enumerate()
        .filter(|(index, _)| !removed.contains(index))
        .map(|(_, id)| *id)
        .chain(delta.appended.iter().copied())
        .collect()
}

fn set_contains<K: Eq + std::hash::Hash>(
    base: &HashSet<K>,
    changes: &[(K, bool, Seq)],
    key: &K,
) -> bool {
    changes
        .iter()
        .find(|(known, _, _)| known == key)
        .map_or_else(|| base.contains(key), |(_, inserted, _)| *inserted)
}

fn vec_ordinal(index: usize, removed: &BTreeSet<usize>) -> Result<u32, ProjectionMaterializeError> {
    let final_index = index - removed.range(..index).count();
    u32::try_from(final_index).map_err(|_| ProjectionMaterializeError::Integer {
        value: final_index as u64,
    })
}

#[allow(clippy::too_many_arguments)]
fn collect_ordered_vec<T, R: ProjectionRow>(
    base: &[T],
    delta: &VecDelta<T>,
    table: ProjectionTable,
    id: fn(&T) -> Id,
    make_row: impl Fn(&T, u32) -> Result<R, ProjectionMaterializeError>,
    make_delete: impl Fn(Id) -> ProjectionMutation,
    output: &mut MutationSet,
) -> Result<(BTreeSet<Id>, BTreeSet<usize>), ProjectionMaterializeError> {
    if delta.base.is_empty() && delta.appended.is_empty() {
        return Ok((BTreeSet::new(), BTreeSet::new()));
    }
    let duplicates = delta.duplicate_ids(id);
    if !duplicates.is_empty() {
        return Err(ProjectionMaterializeError::Duplicate {
            key: ProjectionRowKey::text(table, duplicates[0]),
        });
    }
    let removed = delta
        .base
        .iter()
        .filter(|change| matches!(change.change, Change::Delete { .. }))
        .map(|change| change.index)
        .chain(
            delta
                .appended
                .iter()
                .filter_map(|append| append.replaces_base),
        )
        .collect::<BTreeSet<_>>();
    let replacements = delta
        .base
        .iter()
        .filter_map(|change| match &change.change {
            Change::Upsert(touch) => Some((change.index, touch)),
            Change::Delete { .. } | Change::Evict(_) => None,
        })
        .collect::<BTreeMap<_, _>>();
    let suffix_start = removed.first().copied();
    for append in &delta.appended {
        let append_id = id(&append.touch.value);
        if base
            .iter()
            .enumerate()
            .any(|(index, value)| !removed.contains(&index) && id(value) == append_id)
        {
            return Err(ProjectionMaterializeError::Duplicate {
                key: ProjectionRowKey::text(table, append_id),
            });
        }
    }
    let mut emitted = BTreeSet::new();
    for change in &delta.base {
        match &change.change {
            Change::Upsert(touch) => {
                if suffix_start.is_some_and(|start| change.index >= start) {
                    continue;
                }
                let row = make_row(&touch.value, vec_ordinal(change.index, &removed)?)?;
                output.upsert(&row, false)?;
                emitted.insert(change.id);
            }
            Change::Delete { .. } | Change::Evict(_) => {
                output.delete(make_delete(change.id));
                emitted.insert(change.id);
            }
        }
    }
    if let Some(start) = suffix_start {
        for (index, value) in base.iter().enumerate().skip(start) {
            if removed.contains(&index) {
                continue;
            }
            let value = replacements.get(&index).map_or(value, |touch| &touch.value);
            let row = make_row(value, vec_ordinal(index, &removed)?)?;
            output.upsert(&row, false)?;
            emitted.insert(id(value));
        }
    }
    let base_len = base.len() - removed.len();
    for (position, append) in delta.appended.iter().enumerate() {
        let ordinal = u32::try_from(base_len + position).map_err(|_| {
            ProjectionMaterializeError::Integer {
                value: (base_len + position) as u64,
            }
        })?;
        let row = make_row(&append.touch.value, ordinal)?;
        output.upsert(&row, false)?;
        emitted.insert(id(&append.touch.value));
    }
    Ok((emitted, removed))
}

fn collect_config_entities(
    base: &dyn ProjectionBase,
    delta: &StateDelta,
    output: &mut MutationSet,
) -> Result<(), ProjectionMaterializeError> {
    let state = base.state();

    // 1. Space settings singleton.
    let mut settings_seq = None;
    for seq_opt in [
        delta.default_thinking.value.as_ref().map(|t| t.seq),
        delta.review_model.value.as_ref().map(|t| t.seq),
        delta.welcome_bot_setting.value.as_ref().map(|t| t.seq),
        delta.automations_paused.value.as_ref().map(|t| t.seq),
        delta
            .allow_personal_providers_setting
            .value
            .as_ref()
            .map(|t| t.seq),
        delta.space_web_search.value.as_ref().map(|t| t.seq),
        delta.desktop_quotas.value.as_ref().map(|t| t.seq),
        delta.space_limits.value.as_ref().map(|t| t.seq),
        delta.user_order.seq,
        delta.computer_order.seq,
        delta.group_order.seq,
    ]
    .into_iter()
    .flatten()
    {
        settings_seq = Some(settings_seq.map_or(seq_opt, |current: Seq| current.max(seq_opt)));
    }
    if let Some(updated_seq) = settings_seq {
        let dto = crate::entities::dto::SpaceSettingsDto {
            singleton: (),
            default_thinking: delta.default_thinking.get(&state.default_thinking),
            review_model: delta.review_model.get(&state.review_model),
            welcome_bot_setting: delta.welcome_bot_setting.get(&state.welcome_bot_setting),
            automations_paused: delta.automations_paused.get(&state.automations_paused),
            allow_personal_providers_setting: delta
                .allow_personal_providers_setting
                .get(&state.allow_personal_providers_setting),
            web_search: delta.space_web_search.get(&state.space_web_search),
            desktop_quotas: delta.desktop_quotas.get(&state.desktop_quotas),
            limits: delta.space_limits.get(&state.space_limits),
            user_order: apply_order(&delta.user_order, &state.user_order),
            computer_order: apply_order(&delta.computer_order, &state.computer_order),
            group_order: apply_order(&delta.group_order, &state.group_order),
        };
        output.upsert(&SpaceSettingsRow::from_dto(&dto, updated_seq)?, false)?;
    }

    // 2. Simple config/security maps.
    for (id, change) in &delta.users.changes {
        match change {
            Change::Upsert(touch) => {
                output.upsert(&SpaceUserRow::from_view(&touch.value, touch.seq)?, false)?;
            }
            Change::Delete { .. } => output.delete(ProjectionMutation::SpaceUserDelete(*id)),
            Change::Evict(_) => {}
        }
    }
    for (id, change) in &delta.providers.changes {
        match change {
            Change::Upsert(touch) => {
                output.upsert(&ProviderRow::from_view(&touch.value)?, false)?;
            }
            Change::Delete { .. } => output.delete(ProjectionMutation::ProviderDelete(*id)),
            Change::Evict(_) => {}
        }
    }
    for (id, change) in &delta.models.changes {
        match change {
            Change::Upsert(touch) => {
                output.upsert(&ModelRow::from_view(&touch.value)?, false)?;
            }
            Change::Delete { .. } => output.delete(ProjectionMutation::ModelDelete(*id)),
            Change::Evict(_) => {}
        }
    }

    // 3. Ordered Vec config/security collections (`approval_rules`, `skills`,
    //    `mcps`, `plugins`, `vault_entries`).
    collect_ordered_vec(
        &state.rules,
        &delta.rules,
        ProjectionTable::ApprovalRules,
        |rule| rule.rule,
        ApprovalRuleRow::from_view,
        ProjectionMutation::ApprovalRuleDelete,
        output,
    )?;
    collect_ordered_vec(
        &state.skills,
        &delta.skills,
        ProjectionTable::Skills,
        |skill| skill.id,
        SkillRow::from_view,
        ProjectionMutation::SkillDelete,
        output,
    )?;
    collect_ordered_vec(
        &state.mcps,
        &delta.mcps,
        ProjectionTable::Mcps,
        |server| server.server,
        McpRow::from_view,
        ProjectionMutation::McpDelete,
        output,
    )?;
    collect_ordered_vec(
        &state.plugins,
        &delta.plugins,
        ProjectionTable::Plugins,
        |plugin| plugin.plugin,
        PluginRow::from_view,
        ProjectionMutation::PluginDelete,
        output,
    )?;
    let last_use_for = |entry_id: Id| {
        changed_value(
            state.vault_last_use(entry_id).as_ref(),
            &delta.vault_last_uses.changes,
            &entry_id,
        )
    };
    let (emitted_vault, removed_vault) = collect_ordered_vec(
        &state.vault,
        &delta.vault,
        ProjectionTable::VaultEntries,
        |entry| entry.entry,
        |entry, ordinal| VaultEntryRow::from_view(entry, ordinal, last_use_for(entry.entry)),
        ProjectionMutation::VaultEntryDelete,
        output,
    )?;
    // Standalone `vault_last_uses` updates (when `delta.vault` itself did not
    // touch the entry) still rewrite the canonical `vault_entries` row.
    for (entry_id, _) in &delta.vault_last_uses.changes {
        if emitted_vault.contains(entry_id) {
            continue;
        }
        if let Some((index, entry)) = state
            .vault
            .iter()
            .enumerate()
            .find(|(index, entry)| !removed_vault.contains(index) && entry.entry == *entry_id)
        {
            let ordinal = vec_ordinal(index, &removed_vault)?;
            output.upsert(
                &VaultEntryRow::from_view(entry, ordinal, last_use_for(*entry_id))?,
                false,
            )?;
        }
    }

    // 4. Unified `user_preferences` (`in_flight_mode`, `approval_mode`,
    //    `primary_bot_id`, `primary_bot_initialized`).
    let mut touched_pref_users = BTreeSet::<Id>::new();
    for (user, _) in &delta.in_flight_modes.changes {
        touched_pref_users.insert(*user);
    }
    for (user, _) in &delta.approval_modes.changes {
        touched_pref_users.insert(*user);
    }
    for (user, _) in &delta.primary_bots.changes {
        touched_pref_users.insert(*user);
    }
    for (user, _) in &delta.user_web_search.changes {
        touched_pref_users.insert(*user);
    }
    for (user, _, _) in &delta.primary_bot_initialized.changes {
        touched_pref_users.insert(*user);
    }
    for user in touched_pref_users {
        let in_flight_mode = changed_value(
            state.in_flight_modes.get(&user),
            &delta.in_flight_modes.changes,
            &user,
        );
        let approval_mode = changed_value(
            state.approval_modes.get(&user),
            &delta.approval_modes.changes,
            &user,
        );
        let primary_bot = changed_value(
            state.primary_bots.get(&user),
            &delta.primary_bots.changes,
            &user,
        );
        let primary_bot_initialized = set_contains(
            &state.primary_bot_initialized,
            &delta.primary_bot_initialized.changes,
            &user,
        );
        let web_search = changed_value(
            state.user_web_search.get(&user),
            &delta.user_web_search.changes,
            &user,
        );
        if in_flight_mode.is_none()
            && approval_mode.is_none()
            && primary_bot.is_none()
            && !primary_bot_initialized
            && web_search.is_none()
        {
            output.delete(ProjectionMutation::UserPreferenceDelete(user));
        } else {
            output.upsert(
                &UserPreferenceRow::from_parts(
                    user,
                    in_flight_mode,
                    approval_mode,
                    primary_bot,
                    primary_bot_initialized,
                    web_search.as_ref(),
                )?,
                false,
            )?;
        }
    }

    // 5. `notification_mutes`, consent tables, and screen state.
    for ((user, scope), change) in &delta.notification_mutes.changes {
        match change {
            Change::Upsert(touch) if touch.value => {
                output.upsert(
                    &NotificationMuteRow::from_parts(*user, *scope, true)?,
                    false,
                )?;
            }
            Change::Upsert(_) | Change::Delete { .. } | Change::Evict(_) => {
                // The record stores only muted scopes: an unmute deletes the
                // row rather than writing a `muted = 0` tombstone.
                output.delete(ProjectionMutation::NotificationMuteDelete {
                    user_id: *user,
                    scope_json: encode_sorted_json(scope)?,
                });
            }
        }
    }
    for ((user, id), change) in &delta.approval_exceptions.changes {
        match change {
            Change::Upsert(touch) => {
                output.upsert(
                    &ApprovalExceptionRow::from_view(*user, &touch.value)?,
                    false,
                )?;
            }
            Change::Delete { .. } | Change::Evict(_) => {
                output.delete(ProjectionMutation::ApprovalExceptionDelete {
                    user_id: *user,
                    id: id.clone(),
                });
            }
        }
    }
    for ((scope, user, flag_key), change) in &delta.labs_overrides.changes {
        match change {
            Change::Upsert(touch) => {
                output.upsert(
                    &LabsOverrideRow::from_record(*scope, *user, flag_key, touch.value),
                    false,
                )?;
            }
            Change::Delete { .. } | Change::Evict(_) => {
                output.delete(ProjectionMutation::LabsOverrideDelete {
                    scope: *scope,
                    user_id: *user,
                    flag_key: flag_key.clone(),
                });
            }
        }
    }
    for ((bot, user, computer), inserted, _) in &delta.first_use_allowed.changes {
        if *inserted {
            output.upsert(
                &FirstUseConsentRow::from_triple(*bot, *user, *computer),
                false,
            )?;
        } else {
            output.delete(ProjectionMutation::FirstUseConsentDelete {
                bot_id: *bot,
                user_id: *user,
                computer_id: *computer,
            });
        }
    }
    for ((bot, user, skill, script), inserted, _) in &delta.script_runs.changes {
        if *inserted {
            output.upsert(
                &ScriptRunConsentRow::from_parts(*bot, *user, *skill, script.clone()),
                false,
            )?;
        } else {
            output.delete(ProjectionMutation::ScriptRunConsentDelete {
                bot_id: *bot,
                user_id: *user,
                skill_id: *skill,
                script: script.clone(),
            });
        }
    }
    for ((owner, computer), inserted, _) in &delta.owner_computer_allowed.changes {
        if *inserted {
            output.upsert(
                &OwnerComputerConsentRow::from_pair(*owner, *computer),
                false,
            )?;
        } else {
            output.delete(ProjectionMutation::OwnerComputerConsentDelete {
                owner_id: *owner,
                computer_id: *computer,
            });
        }
    }
    for ((computer, bot), change) in &delta.screen_generations.changes {
        match change {
            Change::Upsert(touch) => {
                output.upsert(
                    &ScreenGenerationRow::from_parts(*computer, *bot, touch.value)?,
                    false,
                )?;
            }
            Change::Delete { .. } | Change::Evict(_) => {
                output.delete(ProjectionMutation::ScreenGenerationDelete {
                    computer_id: *computer,
                    bot_key: bot.map(|id| id.to_string()).unwrap_or_default(),
                });
            }
        }
    }
    for (bot, change) in &delta.screen_moved_from.changes {
        match change {
            Change::Upsert(touch) => {
                output.upsert(&ScreenMoveRow::from_pair(*bot, touch.value), false)?;
            }
            Change::Delete { .. } | Change::Evict(_) => {
                output.delete(ProjectionMutation::ScreenMoveDelete(*bot));
            }
        }
    }

    Ok(())
}

fn collect_active_run_state(
    base: &dyn ProjectionBase,
    delta: &StateDelta,
    cold_delta: &ColdDelta,
    scopes: &[RunScope],
    output: &mut MutationSet,
) -> Result<(), ProjectionMaterializeError> {
    let state = base.state();
    let runs: HashMap<Id, &Change<RunView>> = delta
        .runs
        .changes
        .iter()
        .map(|(id, change)| (*id, change))
        .collect();
    let terminal_runs: HashMap<Id, &Change<RunView>> = cold_delta
        .terminal_runs
        .changes
        .iter()
        .map(|(id, change)| (*id, change))
        .collect();
    let is_active_run = |id: Id| -> bool {
        match runs.get(&id).copied() {
            Some(Change::Upsert(touch)) => touch.value.status.is_active(),
            Some(Change::Delete { .. } | Change::Evict(_)) => false,
            None if terminal_runs.contains_key(&id) => false,
            None => state
                .runs
                .get(&id)
                .is_some_and(|run| run.status.is_active()),
        }
    };

    // 1. Active Runs (`active_runs`).
    let mut touched_runs = BTreeSet::<Id>::new();
    for (id, _) in &delta.runs.changes {
        touched_runs.insert(*id);
    }
    for (id, _) in &cold_delta.terminal_runs.changes {
        touched_runs.insert(*id);
    }
    for (id, _) in &delta.run_observations.changes {
        touched_runs.insert(*id);
    }
    for (id, _) in &delta.run_decisions.changes {
        touched_runs.insert(*id);
    }
    for (id, _, _) in &delta.observation_required.changes {
        touched_runs.insert(*id);
    }
    for (id, _) in &delta.resume_notes.changes {
        touched_runs.insert(*id);
    }
    for (id, _, _) in &delta.handoff_runs.changes {
        touched_runs.insert(*id);
    }
    for (id, _) in &delta.handoff_since.changes {
        touched_runs.insert(*id);
    }
    for (id, _, _) in &delta.handoff_observed.changes {
        touched_runs.insert(*id);
    }
    for (id, _) in &delta.run_usage.changes {
        touched_runs.insert(*id);
    }
    for (id, _, _) in &delta.attended_runs.changes {
        touched_runs.insert(*id);
    }
    for (id, _, _) in &delta.handed_off_runs.changes {
        touched_runs.insert(*id);
    }
    for (id, _, _) in &delta.addressed_by_steer_runs.changes {
        touched_runs.insert(*id);
    }
    for (id, _) in &delta.run_app_contexts.changes {
        touched_runs.insert(*id);
    }
    for (id, _) in &delta.run_activity.changes {
        touched_runs.insert(*id);
    }

    for id in touched_runs {
        let change = runs.get(&id).copied();
        let (run, active) = match change {
            Some(Change::Upsert(touch)) => (&touch.value, touch.value.status.is_active()),
            Some(Change::Evict(touch)) => (&touch.value, false),
            Some(Change::Delete { .. }) => {
                let Some(run) = state.runs.get(&id) else {
                    continue;
                };
                if scopes.iter().any(|scope| scope.covers(run.bot, run.chat)) {
                    continue;
                }
                (run, false)
            }
            None if terminal_runs.contains_key(&id) => {
                output.delete(ProjectionMutation::ActiveRunEntriesDelete { run_id: id });
                output.delete(ProjectionMutation::ActiveRunDelete(id));
                continue;
            }
            None => {
                let Some(run) = state.runs.get(&id) else {
                    continue;
                };
                (run, run.status.is_active())
            }
        };
        if !active {
            output.delete(ProjectionMutation::ActiveRunEntriesDelete { run_id: id });
            output.delete(ProjectionMutation::ActiveRunDelete(id));
            continue;
        }
        let mut dto = ActiveRunDto::from(run);
        dto.resume_note = changed_value(
            state.resume_notes.get(&id),
            &delta.resume_notes.changes,
            &id,
        );
        dto.handoff = set_contains(&state.handoff_runs, &delta.handoff_runs.changes, &id);
        dto.handoff_since = changed_value(
            state.handoff_since.get(&id),
            &delta.handoff_since.changes,
            &id,
        );
        dto.handoff_observed = set_contains(
            &state.handoff_observed,
            &delta.handoff_observed.changes,
            &id,
        );
        dto.run_observation = match delta
            .run_observations
            .changes
            .iter()
            .find(|(known, _)| *known == id)
            .map(|(_, change)| change)
        {
            Some(Change::Upsert(touch)) => Some(touch.value),
            Some(Change::Delete { .. } | Change::Evict(_)) => None,
            None => state.run_observation(&id).copied(),
        };
        dto.run_decision = match delta
            .run_decisions
            .changes
            .iter()
            .find(|(known, _)| *known == id)
            .map(|(_, change)| change)
        {
            Some(Change::Upsert(touch)) => Some(touch.value),
            Some(Change::Delete { .. } | Change::Evict(_)) => None,
            None => state.run_decision_binding(id),
        };
        dto.observation_required = match delta
            .observation_required
            .changes
            .iter()
            .find(|(known, _, _)| *known == id)
            .map(|(_, required, _)| *required)
        {
            Some(required) => required,
            None => state.observation_required(id),
        };
        dto.attended = set_contains(&state.attended_runs, &delta.attended_runs.changes, &id);
        dto.handed_off = set_contains(&state.handed_off_runs, &delta.handed_off_runs.changes, &id);
        dto.addressed_by_steer = set_contains(
            &state.addressed_by_steer_runs,
            &delta.addressed_by_steer_runs.changes,
            &id,
        );
        if let Some(ledger) =
            changed_value(state.run_usage_ledger(&id), &delta.run_usage.changes, &id)
        {
            let mut replies: Vec<u32> = ledger.replies.iter().copied().collect();
            replies.sort_unstable();
            let mut steps: Vec<u32> = ledger.steps.iter().copied().collect();
            steps.sort_unstable();
            dto.usage_total = Some(ledger.total);
            dto.usage_replies = replies;
            dto.usage_steps = steps;
        }
        if let Some((context_seq, entries)) = changed_value(
            state.run_app_contexts.get(&id),
            &delta.run_app_contexts.changes,
            &id,
        ) {
            dto.message_app_context_seq = Some(context_seq);
            dto.message_app_context = entries;
        }
        dto.last_activity = changed_value(
            state.run_activity.get(&id),
            &delta.run_activity.changes,
            &id,
        );
        output.upsert(&ActiveRunRow::from_dto(&dto)?, false)?;
    }

    // 2. Active Run child entries (`active_run_entries`).
    collect_active_run_vec(
        &is_active_run,
        &delta.replies.changes,
        &state.replies,
        ActiveRunEntryRow::KIND_REPLY,
        |run, ordinal, reply| {
            ActiveRunEntryRow::from_payload(
                run,
                ActiveRunEntryRow::KIND_REPLY,
                ordinal.to_string(),
                &RunReplyDto {
                    run,
                    ordinal,
                    reply: reply.clone(),
                },
            )
        },
        output,
    )?;
    collect_active_run_vec(
        &is_active_run,
        &delta.run_steers.changes,
        &state.run_steers,
        ActiveRunEntryRow::KIND_STEER,
        |run, ordinal, message| {
            let (message_seq, app_context) = changed_value(
                state.run_steer_contexts.get(&(run, *message)),
                &delta.run_steer_contexts.changes,
                &(run, *message),
            )
            .map_or((None, Vec::new()), |(seq, entries)| (Some(seq), entries));
            ActiveRunEntryRow::from_payload(
                run,
                ActiveRunEntryRow::KIND_STEER,
                ordinal.to_string(),
                &RunSteerDto {
                    run,
                    ordinal,
                    message: *message,
                    message_seq,
                    app_context,
                },
            )
        },
        output,
    )?;
    collect_active_run_vec(
        &is_active_run,
        &delta.wait_skips.changes,
        &state.wait_skips,
        ActiveRunEntryRow::KIND_WAIT_SKIP,
        |run, ordinal, skipped| {
            ActiveRunEntryRow::from_payload(
                run,
                ActiveRunEntryRow::KIND_WAIT_SKIP,
                ordinal.to_string(),
                &WaitSkipDto {
                    run,
                    ordinal,
                    skipped: skipped.clone(),
                },
            )
        },
        output,
    )?;

    let check_answer_unique = |key: &(Id, u32, String), kind: RunAnswerKind| {
        let duplicate = kind != RunAnswerKind::Vault
            && changed_value(
                state.vault_answers.get(key),
                &delta.vault_answers.changes,
                key,
            )
            .is_some()
            || kind != RunAnswerKind::Memory
                && changed_value(
                    state.memory_answers.get(key),
                    &delta.memory_answers.changes,
                    key,
                )
                .is_some()
            || kind != RunAnswerKind::Plan
                && changed_value(state.plan_writes.get(key), &delta.plan_writes.changes, key)
                    .is_some()
            || kind != RunAnswerKind::Subagent
                && changed_value(
                    state.subagent_answers.get(key),
                    &delta.subagent_answers.changes,
                    key,
                )
                .is_some();
        if duplicate {
            return Err(ProjectionMaterializeError::Duplicate {
                key: ProjectionRowKey {
                    table: ProjectionTable::ActiveRunEntries,
                    parts: vec![
                        ProjectionKey::Text(key.0.to_string()),
                        ProjectionKey::Text(ActiveRunEntryRow::KIND_ANSWER.to_owned()),
                        ProjectionKey::Text(ActiveRunEntryRow::answer_key(key.1, &key.2)),
                    ],
                },
            });
        }
        Ok(())
    };
    collect_active_run_answers(
        &is_active_run,
        &check_answer_unique,
        &delta.vault_answers.changes,
        RunAnswerKind::Vault,
        output,
    )?;
    collect_active_run_answers(
        &is_active_run,
        &check_answer_unique,
        &delta.memory_answers.changes,
        RunAnswerKind::Memory,
        output,
    )?;
    collect_active_run_answers(
        &is_active_run,
        &check_answer_unique,
        &delta.plan_writes.changes,
        RunAnswerKind::Plan,
        output,
    )?;
    collect_active_run_answers(
        &is_active_run,
        &check_answer_unique,
        &delta.subagent_answers.changes,
        RunAnswerKind::Subagent,
        output,
    )?;

    for ((run, step), change) in &delta.reply_seqs.changes {
        if !is_active_run(*run) {
            continue;
        }
        let entry_key = step.to_string();
        match change {
            Change::Upsert(touch) => {
                output.upsert(
                    &ActiveRunEntryRow::from_payload(
                        *run,
                        ActiveRunEntryRow::KIND_REPLY_SEQ,
                        entry_key,
                        &ReplySeqDto {
                            run: *run,
                            step: *step,
                            seq: touch.value,
                        },
                    )?,
                    false,
                )?;
            }
            Change::Delete { .. } | Change::Evict(_) => {
                output.delete(ProjectionMutation::ActiveRunEntryDelete {
                    run_id: *run,
                    entry_kind: ActiveRunEntryRow::KIND_REPLY_SEQ,
                    entry_key,
                });
            }
        }
    }
    for (run, inserted, _) in &delta.local_runs.changes {
        if *inserted {
            if !is_active_run(*run) {
                continue;
            }
            output.upsert(
                &ActiveRunEntryRow {
                    run_id: run.to_string(),
                    entry_kind: ActiveRunEntryRow::KIND_LOCAL_RUN.to_owned(),
                    entry_key: String::new(),
                    data_json: "{}".to_owned(),
                },
                false,
            )?;
        } else {
            output.delete(ProjectionMutation::ActiveRunEntryDelete {
                run_id: *run,
                entry_kind: ActiveRunEntryRow::KIND_LOCAL_RUN,
                entry_key: String::new(),
            });
        }
    }
    for (run, change) in &delta.run_denied_calls.changes {
        match change {
            Change::Upsert(touch) => {
                if !is_active_run(*run) {
                    continue;
                }
                output.upsert(
                    &ActiveRunEntryRow::from_payload(
                        *run,
                        ActiveRunEntryRow::KIND_RUN_DENIED_CALLS,
                        String::new(),
                        &touch.value,
                    )?,
                    false,
                )?;
            }
            Change::Delete { .. } | Change::Evict(_) => {
                output.delete(ProjectionMutation::ActiveRunEntryDelete {
                    run_id: *run,
                    entry_kind: ActiveRunEntryRow::KIND_RUN_DENIED_CALLS,
                    entry_key: String::new(),
                });
            }
        }
    }
    // `screen_runs` and `app_control_runs` are tracked independently of
    // `is_active_run` so hydration matches replayed state identically.
    for (run, inserted, _) in &delta.screen_runs.changes {
        if *inserted {
            output.upsert(
                &ActiveRunEntryRow {
                    run_id: run.to_string(),
                    entry_kind: ActiveRunEntryRow::KIND_SCREEN_RUN.to_owned(),
                    entry_key: String::new(),
                    data_json: "{}".to_owned(),
                },
                false,
            )?;
        } else {
            output.delete(ProjectionMutation::ActiveRunEntryDelete {
                run_id: *run,
                entry_kind: ActiveRunEntryRow::KIND_SCREEN_RUN,
                entry_key: String::new(),
            });
        }
    }
    for ((run, computer), inserted, _) in &delta.app_control_runs.changes {
        let entry_key = computer.to_string();
        if *inserted {
            output.upsert(
                &ActiveRunEntryRow {
                    run_id: run.to_string(),
                    entry_kind: ActiveRunEntryRow::KIND_APP_CONTROL_RUN.to_owned(),
                    entry_key,
                    data_json: "{}".to_owned(),
                },
                false,
            )?;
        } else {
            output.delete(ProjectionMutation::ActiveRunEntryDelete {
                run_id: *run,
                entry_kind: ActiveRunEntryRow::KIND_APP_CONTROL_RUN,
                entry_key,
            });
        }
    }
    // Run-scoped application consents follow `app_control_runs`: each one is
    // an active-run entry so a restart keeps the Run's answer.
    for ((run, computer, app_id), inserted, _) in &delta.run_app_access.changes {
        let entry_key = ActiveRunEntryRow::app_key(*computer, app_id);
        if *inserted {
            output.upsert(
                &ActiveRunEntryRow {
                    run_id: run.to_string(),
                    entry_kind: ActiveRunEntryRow::KIND_RUN_APP_ACCESS.to_owned(),
                    entry_key,
                    data_json: "{}".to_owned(),
                },
                false,
            )?;
        } else {
            output.delete(ProjectionMutation::ActiveRunEntryDelete {
                run_id: *run,
                entry_kind: ActiveRunEntryRow::KIND_RUN_APP_ACCESS,
                entry_key,
            });
        }
    }
    for ((run, computer, app_id), inserted, _) in &delta.run_app_foreground.changes {
        let entry_key = ActiveRunEntryRow::app_key(*computer, app_id);
        if *inserted {
            output.upsert(
                &ActiveRunEntryRow {
                    run_id: run.to_string(),
                    entry_kind: ActiveRunEntryRow::KIND_RUN_APP_FOREGROUND.to_owned(),
                    entry_key,
                    data_json: "{}".to_owned(),
                },
                false,
            )?;
        } else {
            output.delete(ProjectionMutation::ActiveRunEntryDelete {
                run_id: *run,
                entry_kind: ActiveRunEntryRow::KIND_RUN_APP_FOREGROUND,
                entry_key,
            });
        }
    }

    Ok(())
}

fn collect_active_run_vec<T: Clone>(
    is_active_run: &impl Fn(Id) -> bool,
    changes: &[(Id, Change<Vec<T>>)],
    base: &HashMap<Id, Vec<T>>,
    entry_kind: &'static str,
    make_row: impl Fn(Id, u32, &T) -> Result<ActiveRunEntryRow, ProjectionMaterializeError>,
    output: &mut MutationSet,
) -> Result<(), ProjectionMaterializeError> {
    for (run, change) in changes {
        if !is_active_run(*run) {
            continue;
        }
        let previous = base.get(run).map(Vec::as_slice).unwrap_or(&[]);
        let after = match change {
            Change::Upsert(touch) => touch.value.as_slice(),
            Change::Delete { .. } | Change::Evict(_) => &[][..],
        };
        for (position, value) in after.iter().enumerate() {
            let ordinal =
                u32::try_from(position).map_err(|_| ProjectionMaterializeError::Integer {
                    value: position as u64,
                })?;
            output.upsert(&make_row(*run, ordinal, value)?, false)?;
        }
        for position in after.len()..previous.len() {
            output.delete(ProjectionMutation::ActiveRunEntryDelete {
                run_id: *run,
                entry_kind,
                entry_key: position.to_string(),
            });
        }
    }
    Ok(())
}

type RunAnswerKey = (Id, u32, String);

fn collect_active_run_answers<T: Clone + Serialize>(
    is_active_run: &impl Fn(Id) -> bool,
    check_unique: &impl Fn(&RunAnswerKey, RunAnswerKind) -> Result<(), ProjectionMaterializeError>,
    changes: &[(RunAnswerKey, Change<T>)],
    kind: RunAnswerKind,
    output: &mut MutationSet,
) -> Result<(), ProjectionMaterializeError> {
    for (key, change) in changes {
        if !is_active_run(key.0) {
            continue;
        }
        let entry_key = ActiveRunEntryRow::answer_key(key.1, &key.2);
        match change {
            Change::Upsert(touch) => {
                check_unique(key, kind)?;
                let dto = RunAnswerDto {
                    run: key.0,
                    step: key.1,
                    call: key.2.clone(),
                    kind,
                    value: serde_json::to_value(&touch.value)
                        .map_err(|error| ProjectionMaterializeError::Json(error.to_string()))?,
                };
                output.upsert(
                    &ActiveRunEntryRow::from_payload(
                        key.0,
                        ActiveRunEntryRow::KIND_ANSWER,
                        entry_key,
                        &dto,
                    )?,
                    false,
                )?;
            }
            Change::Delete { .. } | Change::Evict(_) => {
                output.delete(ProjectionMutation::ActiveRunEntryDelete {
                    run_id: key.0,
                    entry_kind: ActiveRunEntryRow::KIND_ANSWER,
                    entry_key,
                });
            }
        }
    }
    Ok(())
}
