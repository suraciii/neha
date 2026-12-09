//! Derives entity mutations from touched after-images and tombstones only.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use neha::id::Id;
use neha::record::RunStatus;
use neha::seq::Seq;
use serde_json::Value;
use thiserror::Error;

use crate::projection::RunScope;
use crate::state::{
    ApprovalView, Change, OrderDelta, QuestionView, RunView, State, StateCollections, StateDelta,
    VaultRequestView, VecDelta,
};

use super::dto::*;
use super::{EntityChange, EntityKindName, EntityMutation};

/// A materializer invariant or DTO failure. These reject the batch before SQL.
#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub(crate) enum EntityMaterializeError {
    #[error("duplicate entity id {entity_id} for kind {kind:?}: {message}")]
    Duplicate {
        kind: EntityKindName,
        entity_id: String,
        message: String,
    },
    #[error("entity ordinal {ordinal} does not fit in a DTO")]
    Ordinal { ordinal: usize },
    #[error(transparent)]
    Dto(#[from] EntityDtoError),
    #[error("entity JSON could not be built: {0}")]
    Json(String),
}

/// The backend-independent entity planner.
pub(crate) struct EntityMaterializer;

impl EntityMaterializer {
    /// The required singleton row for a Space whose first event does not
    /// otherwise touch settings. Normal first appends and empty rebuilds use
    /// the same DTO encoder as every other entity mutation.
    pub(crate) fn initial_settings(
        state: &State,
    ) -> Result<EntityMutation, EntityMaterializeError> {
        let payload = EntityPayload::SpaceSettings(SpaceSettingsDto {
            singleton: (),
            default_thinking: state.default_thinking,
            welcome_bot_setting: state.welcome_bot_setting,
            standing_work_paused: state.standing_work_paused,
            allow_personal_providers_setting: state.allow_personal_providers_setting,
            desktop_quotas: state.desktop_quotas,
            user_order: state.user_order.clone(),
            computer_order: state.computer_order.clone(),
            group_order: state.group_order.clone(),
        });
        Ok(EntityMutation {
            kind: EntityKindName::SpaceSettings,
            entity_id: "singleton".to_owned(),
            dto_version: ENTITY_DTO_VERSION,
            change: EntityChange::Upsert {
                data_json: payload.encode("singleton")?,
                updated_seq: Seq::ZERO,
            },
        })
    }

    pub(crate) fn mutations(
        delta: &StateDelta,
        state: &State,
        scopes: &[RunScope],
    ) -> Result<Vec<EntityMutation>, EntityMaterializeError> {
        let mut output = MutationBuilder::default();
        collect_settings(delta, state, &mut output)?;
        collect_simple_maps(delta, &mut output)?;
        collect_chats(delta, state, &mut output)?;
        collect_vec_entities(delta, state, &mut output)?;
        collect_set_entities(delta, &mut output)?;
        // One point lookup per Run for every child and reference pass.
        let runs = run_change_map(&delta.runs.changes);
        collect_run_children(delta, state, &runs, &mut output)?;
        collect_runs(delta, state, &runs, scopes, &mut output)?;
        collect_run_scope_deletes(scopes, &mut output);
        collect_pending_and_run_references(delta, state, &runs, &mut output)?;
        Ok(output.finish())
    }
}

#[derive(Default)]
struct MutationBuilder {
    rows: BTreeMap<(EntityKindName, String), EntityMutation>,
    run_deletes: BTreeMap<Id, EntityMutation>,
    run_scope_deletes: Vec<EntityMutation>,
}

impl MutationBuilder {
    fn upsert(
        &mut self,
        payload: &EntityPayload,
        entity_id: String,
        updated_seq: Seq,
    ) -> Result<(), EntityMaterializeError> {
        let kind = payload.kind();
        let data_json = payload.encode(&entity_id)?;
        let key = (kind, entity_id.clone());
        if self.rows.contains_key(&key) {
            return Err(EntityMaterializeError::Duplicate {
                kind,
                entity_id,
                message: "the final delta contains more than one after-image".to_owned(),
            });
        }
        self.rows.insert(
            key,
            EntityMutation {
                kind,
                entity_id,
                dto_version: ENTITY_DTO_VERSION,
                change: EntityChange::Upsert {
                    data_json,
                    updated_seq,
                },
            },
        );
        Ok(())
    }

    /// A final cascade delete wins over an earlier after-image. Repeated
    // cascade deletes are harmless and keep the greatest touch sequence.
    fn delete(&mut self, kind: EntityKindName, entity_id: String, updated_seq: Seq) {
        let key = (kind, entity_id.clone());
        let replace = match self.rows.get(&key) {
            None => true,
            Some(EntityMutation {
                change: EntityChange::Delete { updated_seq: old },
                ..
            }) => updated_seq > *old,
            Some(_) => true,
        };
        if replace {
            self.rows.insert(
                key,
                EntityMutation {
                    kind,
                    entity_id,
                    dto_version: ENTITY_DTO_VERSION,
                    change: EntityChange::Delete { updated_seq },
                },
            );
        }
    }

    fn delete_run_children(
        &mut self,
        run: Id,
        action_ids: Vec<Id>,
        updated_seq: Seq,
    ) -> Result<(), EntityMaterializeError> {
        let mut unique = BTreeSet::new();
        for action in &action_ids {
            if !unique.insert(*action) {
                return Err(EntityMaterializeError::Duplicate {
                    kind: EntityKindName::RunAction,
                    entity_id: action.to_string(),
                    message: "a run contains the same action id more than once".to_owned(),
                });
            }
        }
        self.run_deletes.insert(
            run,
            EntityMutation {
                kind: EntityKindName::ActiveRun,
                entity_id: run.to_string(),
                dto_version: ENTITY_DTO_VERSION,
                change: EntityChange::DeleteRunChildren {
                    run,
                    action_ids,
                    updated_seq,
                },
            },
        );
        Ok(())
    }

    fn delete_run_scope(&mut self, scope: &RunScope) {
        self.run_scope_deletes.push(EntityMutation {
            kind: EntityKindName::ActiveRun,
            entity_id: scope.key(),
            dto_version: ENTITY_DTO_VERSION,
            change: EntityChange::DeleteRunScope {
                scope: scope.clone(),
            },
        });
    }

    fn finish(self) -> Vec<EntityMutation> {
        self.run_scope_deletes
            .into_iter()
            .chain(self.run_deletes.into_values())
            .chain(self.rows.into_values())
            .collect()
    }
}

fn collect_run_scope_deletes(scopes: &[RunScope], output: &mut MutationBuilder) {
    for scope in scopes {
        output.delete_run_scope(scope);
    }
}

fn collect_settings(
    delta: &StateDelta,
    state: &State,
    output: &mut MutationBuilder,
) -> Result<(), EntityMaterializeError> {
    let mut seq = None;
    if let Some(touch) = &delta.default_thinking.value {
        seq = Some(seq.map_or(touch.seq, |current: Seq| current.max(touch.seq)));
    }
    if let Some(touch) = &delta.welcome_bot_setting.value {
        seq = Some(seq.map_or(touch.seq, |current: Seq| current.max(touch.seq)));
    }
    if let Some(touch) = &delta.standing_work_paused.value {
        seq = Some(seq.map_or(touch.seq, |current: Seq| current.max(touch.seq)));
    }
    if let Some(touch) = &delta.allow_personal_providers_setting.value {
        seq = Some(seq.map_or(touch.seq, |current: Seq| current.max(touch.seq)));
    }
    if let Some(touch) = &delta.desktop_quotas.value {
        seq = Some(seq.map_or(touch.seq, |current: Seq| current.max(touch.seq)));
    }
    for order in [&delta.user_order, &delta.computer_order, &delta.group_order] {
        if let Some(touched) = order.seq {
            seq = Some(seq.map_or(touched, |current| current.max(touched)));
        }
    }
    let Some(seq) = seq else {
        return Ok(());
    };
    output.upsert(
        &EntityPayload::SpaceSettings(SpaceSettingsDto {
            singleton: (),
            default_thinking: delta.default_thinking.get(&state.default_thinking),
            welcome_bot_setting: delta.welcome_bot_setting.get(&state.welcome_bot_setting),
            standing_work_paused: delta.standing_work_paused.get(&state.standing_work_paused),
            allow_personal_providers_setting: delta
                .allow_personal_providers_setting
                .get(&state.allow_personal_providers_setting),
            desktop_quotas: delta.desktop_quotas.get(&state.desktop_quotas),
            user_order: apply_order(&delta.user_order, &state.user_order),
            computer_order: apply_order(&delta.computer_order, &state.computer_order),
            group_order: apply_order(&delta.group_order, &state.group_order),
        }),
        "singleton".to_owned(),
        seq,
    )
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

fn collect_simple_maps(
    delta: &StateDelta,
    output: &mut MutationBuilder,
) -> Result<(), EntityMaterializeError> {
    for (id, change) in &delta.users.changes {
        match change {
            Change::Upsert(touch) => output.upsert(
                &EntityPayload::User(UserDto::from(&touch.value)),
                id.to_string(),
                touch.seq,
            )?,
            Change::Delete { seq } => output.delete(EntityKindName::User, id.to_string(), *seq),
        }
    }
    for (id, change) in &delta.providers.changes {
        match change {
            Change::Upsert(touch) => output.upsert(
                &EntityPayload::Provider(ProviderDto::from(&touch.value)),
                id.to_string(),
                touch.seq,
            )?,
            Change::Delete { seq } => output.delete(EntityKindName::Provider, id.to_string(), *seq),
        }
    }
    for (id, change) in &delta.models.changes {
        match change {
            Change::Upsert(touch) => output.upsert(
                &EntityPayload::Model(ModelDto::from(&touch.value)),
                id.to_string(),
                touch.seq,
            )?,
            Change::Delete { seq } => output.delete(EntityKindName::Model, id.to_string(), *seq),
        }
    }
    for (id, change) in &delta.bots.changes {
        match change {
            Change::Upsert(touch) => output.upsert(
                &EntityPayload::Bot(BotDto::from(&touch.value)),
                id.to_string(),
                touch.seq,
            )?,
            Change::Delete { seq } => output.delete(EntityKindName::Bot, id.to_string(), *seq),
        }
    }
    for (id, change) in &delta.computers.changes {
        match change {
            Change::Upsert(touch) => output.upsert(
                &EntityPayload::Computer(ComputerDto::from(&touch.value)),
                id.to_string(),
                touch.seq,
            )?,
            Change::Delete { seq } => output.delete(EntityKindName::Computer, id.to_string(), *seq),
        }
    }
    for (id, change) in &delta.tasks.changes {
        match change {
            Change::Upsert(touch) => output.upsert(
                &EntityPayload::Task(TaskDto::from(&touch.value)),
                id.to_string(),
                touch.seq,
            )?,
            Change::Delete { seq } => output.delete(EntityKindName::Task, id.to_string(), *seq),
        }
    }
    for (id, change) in &delta.boards.changes {
        match change {
            Change::Upsert(touch) => output.upsert(
                &EntityPayload::Board(BoardDto::from(&touch.value)),
                id.to_string(),
                touch.seq,
            )?,
            Change::Delete { seq } => output.delete(EntityKindName::Board, id.to_string(), *seq),
        }
    }
    for (id, change) in &delta.standing_work.changes {
        match change {
            Change::Upsert(touch) => output.upsert(
                &EntityPayload::StandingWork(StandingWorkDto::from(&touch.value)),
                id.to_string(),
                touch.seq,
            )?,
            Change::Delete { seq } => {
                output.delete(EntityKindName::StandingWork, id.to_string(), *seq)
            }
        }
    }
    for (id, change) in &delta.page_acls.changes {
        match change {
            Change::Upsert(touch) => output.upsert(
                &EntityPayload::PageAcl(PageAclDto {
                    page: *id,
                    owner: touch.value.owner,
                    access: touch.value.access.clone(),
                    source_chat: touch.value.source_chat,
                    bot: touch.value.bot,
                    read_only: touch.value.read_only,
                }),
                id.to_string(),
                touch.seq,
            )?,
            Change::Delete { seq } => output.delete(EntityKindName::PageAcl, id.to_string(), *seq),
        }
    }
    for ((user, scope), change) in &delta.notification_mutes.changes {
        let id = tuple_json(&[
            serde_json::to_value(user).expect("id serializes"),
            serde_json::to_value(scope).expect("scope serializes"),
        ]);
        match change {
            Change::Upsert(touch) => output.upsert(
                &EntityPayload::NotificationMute(NotificationMuteDto {
                    user: *user,
                    scope: *scope,
                    muted: touch.value,
                }),
                id,
                touch.seq,
            )?,
            Change::Delete { seq } => output.delete(EntityKindName::NotificationMute, id, *seq),
        }
    }
    for (user, change) in &delta.in_flight_modes.changes {
        match change {
            Change::Upsert(touch) => output.upsert(
                &EntityPayload::InFlightMode(InFlightModeDto {
                    user: *user,
                    mode: touch.value,
                }),
                user.to_string(),
                touch.seq,
            )?,
            Change::Delete { seq } => {
                output.delete(EntityKindName::InFlightMode, user.to_string(), *seq)
            }
        }
    }
    for (user, change) in &delta.approval_modes.changes {
        match change {
            Change::Upsert(touch) => output.upsert(
                &EntityPayload::UserApprovalMode(UserApprovalModeDto {
                    user: *user,
                    mode: touch.value,
                }),
                user.to_string(),
                touch.seq,
            )?,
            Change::Delete { seq } => {
                output.delete(EntityKindName::UserApprovalMode, user.to_string(), *seq)
            }
        }
    }
    for (user, change) in &delta.primary_bots.changes {
        match change {
            Change::Upsert(touch) => output.upsert(
                &EntityPayload::PrimaryBot(PrimaryBotDto {
                    user: *user,
                    bot: touch.value,
                }),
                user.to_string(),
                touch.seq,
            )?,
            Change::Delete { seq } => {
                output.delete(EntityKindName::PrimaryBot, user.to_string(), *seq)
            }
        }
    }
    for (entry, change) in &delta.vault_last_uses.changes {
        match change {
            Change::Upsert(touch) => output.upsert(
                &EntityPayload::VaultLastUse(VaultLastUseDto {
                    entry: *entry,
                    at: touch.value.0,
                    bot: touch.value.1,
                }),
                entry.to_string(),
                touch.seq,
            )?,
            Change::Delete { seq } => {
                output.delete(EntityKindName::VaultLastUse, entry.to_string(), *seq)
            }
        }
    }
    for (bot, change) in &delta.screen_moved_from.changes {
        match change {
            Change::Upsert(touch) => output.upsert(
                &EntityPayload::ScreenMove(ScreenMoveDto {
                    bot: *bot,
                    from_computer: touch.value,
                }),
                bot.to_string(),
                touch.seq,
            )?,
            Change::Delete { seq } => {
                output.delete(EntityKindName::ScreenMove, bot.to_string(), *seq)
            }
        }
    }
    for ((computer, bot), change) in &delta.screen_generations.changes {
        let id = tuple_json(&[
            serde_json::to_value(computer).expect("id serializes"),
            serde_json::to_value(bot).expect("optional id serializes"),
        ]);
        match change {
            Change::Upsert(touch) => output.upsert(
                &EntityPayload::ScreenGeneration(ScreenGenerationDto {
                    computer: *computer,
                    bot: *bot,
                    generation: touch.value,
                }),
                id,
                touch.seq,
            )?,
            Change::Delete { seq } => output.delete(EntityKindName::ScreenGeneration, id, *seq),
        }
    }
    Ok(())
}

fn collect_chats(
    delta: &StateDelta,
    state: &State,
    output: &mut MutationBuilder,
) -> Result<(), EntityMaterializeError> {
    let failed_for = |id: Id| match delta
        .chat_runs
        .changes
        .iter()
        .find(|(known, _)| *known == id)
        .map(|(_, change)| change)
    {
        Some(Change::Upsert(touch)) => touch.value.failed,
        Some(Change::Delete { .. }) => false,
        None => state.chat_runs.get(&id).is_some_and(|runs| runs.failed),
    };

    let mut touched_chats = BTreeMap::<Id, Seq>::new();
    let mut touched_groups = BTreeMap::<Id, Seq>::new();
    for (id, change) in &delta.chats.changes {
        let seq = match change {
            Change::Upsert(touch) => touch.seq,
            Change::Delete { seq } => *seq,
        };
        touched_chats.insert(*id, seq);
    }
    for (id, change) in &delta.groups.changes {
        let seq = match change {
            Change::Upsert(touch) => touch.seq,
            Change::Delete { seq } => *seq,
        };
        touched_groups.insert(*id, seq);
    }
    for (id, change) in &delta.chat_runs.changes {
        let seq = match change {
            Change::Upsert(touch) => touch.seq,
            Change::Delete { seq } => *seq,
        };
        if changed_value(state.chats.get(id), &delta.chats.changes, id).is_some()
            || state.chats.contains_key(id)
        {
            touched_chats
                .entry(*id)
                .and_modify(|old| *old = (*old).max(seq))
                .or_insert(seq);
        } else if changed_value(state.groups.get(id), &delta.groups.changes, id).is_some()
            || state.groups.contains_key(id)
        {
            touched_groups
                .entry(*id)
                .and_modify(|old| *old = (*old).max(seq))
                .or_insert(seq);
        }
    }
    for (id, seq) in touched_chats {
        let Some(chat) = changed_value(state.chats.get(&id), &delta.chats.changes, &id) else {
            output.delete(EntityKindName::Chat, id.to_string(), seq);
            continue;
        };
        let mut dto = ChatDto::from(&chat);
        dto.failed = failed_for(id);
        output.upsert(&EntityPayload::Chat(dto), id.to_string(), seq)?;
    }
    for (id, seq) in touched_groups {
        let Some(group) = changed_value(state.groups.get(&id), &delta.groups.changes, &id) else {
            output.delete(EntityKindName::Group, id.to_string(), seq);
            continue;
        };
        let mut dto = GroupDto::from(&group);
        dto.failed = failed_for(id);
        output.upsert(&EntityPayload::Group(dto), id.to_string(), seq)?;
    }
    Ok(())
}

fn collect_vec_entities(
    delta: &StateDelta,
    state: &State,
    output: &mut MutationBuilder,
) -> Result<(), EntityMaterializeError> {
    collect_vec(
        &state.rules,
        &delta.rules,
        EntityKindName::Rule,
        |rule| rule.rule,
        |rule| rule.seq,
        |rule, ordinal| {
            let mut dto = RuleDto::from(rule);
            dto.ordinal = ordinal;
            EntityPayload::Rule(dto)
        },
        |_| true,
        output,
    )?;
    collect_vec(
        &state.skills,
        &delta.skills,
        EntityKindName::Skill,
        |skill| skill.id,
        |skill| skill.seq,
        |skill, ordinal| {
            let mut dto = SkillDto::from(skill);
            dto.ordinal = ordinal;
            EntityPayload::Skill(dto)
        },
        |_| true,
        output,
    )?;
    collect_vec(
        &state.mcps,
        &delta.mcps,
        EntityKindName::McpServer,
        |server| server.server,
        |server| server.seq,
        |server, ordinal| {
            let mut dto = McpServerDto::from(server);
            dto.ordinal = ordinal;
            EntityPayload::McpServer(dto)
        },
        |_| true,
        output,
    )?;
    collect_vec(
        &state.plugins,
        &delta.plugins,
        EntityKindName::Plugin,
        |plugin| plugin.plugin,
        |plugin| plugin.seq,
        |plugin, ordinal| {
            let mut dto = PluginDto::from(plugin);
            dto.ordinal = ordinal;
            EntityPayload::Plugin(dto)
        },
        |_| true,
        output,
    )?;
    collect_vec(
        &state.memories,
        &delta.memories,
        EntityKindName::Memory,
        |memory| memory.memory,
        |memory| memory.seq,
        |memory, ordinal| {
            let mut dto = MemoryDto::from(memory);
            dto.ordinal = ordinal;
            EntityPayload::Memory(dto)
        },
        |_| true,
        output,
    )?;
    collect_vec(
        &state.vault,
        &delta.vault,
        EntityKindName::VaultEntry,
        |entry| entry.entry,
        |entry| entry.seq,
        |entry, ordinal| {
            let mut dto = VaultEntryDto::from(entry);
            dto.ordinal = ordinal;
            EntityPayload::VaultEntry(dto)
        },
        |_| true,
        output,
    )?;
    collect_vec(
        &state.standing_admissions,
        &delta.standing_admissions,
        EntityKindName::StandingAdmission,
        |(run, _)| *run,
        |_| Seq::ZERO,
        |(run, admitted_at), ordinal| {
            EntityPayload::StandingAdmission(StandingAdmissionDto {
                run: *run,
                admitted_at: *admitted_at,
                ordinal,
            })
        },
        |_| true,
        output,
    )
}

#[allow(clippy::too_many_arguments)]
fn collect_vec<T>(
    base: &[T],
    delta: &VecDelta<T>,
    kind: EntityKindName,
    id: fn(&T) -> Id,
    value_seq: fn(&T) -> Seq,
    payload: impl Fn(&T, u32) -> EntityPayload,
    keep: impl Fn(&T) -> bool,
    output: &mut MutationBuilder,
) -> Result<(), EntityMaterializeError> {
    if delta.base.is_empty() && delta.appended.is_empty() {
        return Ok(());
    }
    let duplicates = delta.duplicate_ids(id);
    if !duplicates.is_empty() {
        let duplicate = duplicates[0];
        return Err(EntityMaterializeError::Duplicate {
            kind,
            entity_id: duplicate.to_string(),
            message: "the Vec delta repeats an entity id".to_owned(),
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
            Change::Delete { .. } => None,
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
            return Err(EntityMaterializeError::Duplicate {
                kind,
                entity_id: append_id.to_string(),
                message: "an appended entity duplicates a surviving base id".to_owned(),
            });
        }
    }
    for change in &delta.base {
        match &change.change {
            Change::Upsert(touch) => {
                if suffix_start.is_some_and(|start| change.index >= start) {
                    continue;
                }
                emit_vec_value(
                    kind,
                    &change.id,
                    &touch.value,
                    ordinal(change.index, &removed)?,
                    touch.seq,
                    keep(&touch.value),
                    &payload,
                    output,
                )?;
            }
            Change::Delete { seq } => {
                output.delete(kind, change.id.to_string(), *seq);
            }
        }
    }
    if let Some(start) = suffix_start {
        for (index, value) in base.iter().enumerate().skip(start) {
            if removed.contains(&index) {
                continue;
            }
            let (value, touched_seq) = replacements
                .get(&index)
                .map_or((value, None), |touch| (&touch.value, Some(touch.seq)));
            // `updated_seq` describes the value's last logical touch. An
            // ordinal-only rewrite must not make it depend on commit batching.
            let seq = touched_seq.unwrap_or_else(|| value_seq(value));
            emit_vec_value(
                kind,
                &id(value),
                value,
                ordinal(index, &removed)?,
                seq,
                keep(value),
                &payload,
                output,
            )?;
        }
    }
    let base_len = base.len() - removed.len();
    for (position, append) in delta.appended.iter().enumerate() {
        let value = &append.touch.value;
        let ordinal =
            u32::try_from(base_len + position).map_err(|_| EntityMaterializeError::Ordinal {
                ordinal: base_len + position,
            })?;
        emit_vec_value(
            kind,
            &id(value),
            value,
            ordinal,
            append.touch.seq,
            keep(value),
            &payload,
            output,
        )?;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn emit_vec_value<T>(
    kind: EntityKindName,
    id: &Id,
    value: &T,
    ordinal: u32,
    seq: Seq,
    keep: bool,
    payload: &impl Fn(&T, u32) -> EntityPayload,
    output: &mut MutationBuilder,
) -> Result<(), EntityMaterializeError> {
    if keep {
        output.upsert(&payload(value, ordinal), id.to_string(), seq)?;
    } else {
        output.delete(kind, id.to_string(), seq);
    }
    Ok(())
}

fn ordinal(index: usize, removed: &BTreeSet<usize>) -> Result<u32, EntityMaterializeError> {
    let final_index = index - removed.range(..index).count();
    u32::try_from(final_index).map_err(|_| EntityMaterializeError::Ordinal {
        ordinal: final_index,
    })
}

fn collect_set_entities(
    delta: &StateDelta,
    output: &mut MutationBuilder,
) -> Result<(), EntityMaterializeError> {
    for (user, inserted, seq) in &delta.primary_bot_initialized.changes {
        if *inserted {
            output.upsert(
                &EntityPayload::PrimaryBotInitialized(UserIdDto { user: *user }),
                user.to_string(),
                *seq,
            )?;
        } else {
            output.delete(
                EntityKindName::PrimaryBotInitialized,
                user.to_string(),
                *seq,
            );
        }
    }
    for ((entry, computer), inserted, seq) in &delta.vault_uses.changes {
        let id = id_tuple_json(&[*entry, *computer]);
        if *inserted {
            output.upsert(
                &EntityPayload::VaultUse(VaultUseDto {
                    entry: *entry,
                    computer: *computer,
                }),
                id,
                *seq,
            )?;
        } else {
            output.delete(EntityKindName::VaultUse, id, *seq);
        }
    }
    for ((bot, user, computer), inserted, seq) in &delta.first_use_allowed.changes {
        let id = id_tuple_json(&[*bot, *user, *computer]);
        if *inserted {
            output.upsert(
                &EntityPayload::FirstUse(FirstUseDto {
                    bot: *bot,
                    user: *user,
                    computer: *computer,
                }),
                id,
                *seq,
            )?;
        } else {
            output.delete(EntityKindName::FirstUse, id, *seq);
        }
    }
    for ((bot, user, skill, script), inserted, seq) in &delta.script_runs.changes {
        let id = tuple_json(&[
            serde_json::to_value(bot).expect("id serializes"),
            serde_json::to_value(user).expect("id serializes"),
            serde_json::to_value(skill).expect("id serializes"),
            Value::String(script.clone()),
        ]);
        if *inserted {
            output.upsert(
                &EntityPayload::ScriptRun(ScriptRunDto {
                    bot: *bot,
                    user: *user,
                    skill: *skill,
                    script: script.clone(),
                }),
                id,
                *seq,
            )?;
        } else {
            output.delete(EntityKindName::ScriptRun, id, *seq);
        }
    }
    for ((bot, user, server, tool), inserted, seq) in &delta.mcp_calls.changes {
        let id = tuple_json(&[
            serde_json::to_value(bot).expect("id serializes"),
            serde_json::to_value(user).expect("id serializes"),
            serde_json::to_value(server).expect("id serializes"),
            Value::String(tool.clone()),
        ]);
        if *inserted {
            output.upsert(
                &EntityPayload::McpCall(McpCallDto {
                    bot: *bot,
                    user: *user,
                    server: *server,
                    tool: tool.clone(),
                }),
                id,
                *seq,
            )?;
        } else {
            output.delete(EntityKindName::McpCall, id, *seq);
        }
    }
    for ((owner, computer), inserted, seq) in &delta.owner_computer_allowed.changes {
        let id = tuple_json(&[
            serde_json::to_value(owner).expect("id serializes"),
            serde_json::to_value(computer).expect("id serializes"),
        ]);
        if *inserted {
            output.upsert(
                &EntityPayload::OwnerComputer(OwnerComputerDto {
                    owner: *owner,
                    computer: *computer,
                }),
                id,
                *seq,
            )?;
        } else {
            output.delete(EntityKindName::OwnerComputer, id, *seq);
        }
    }
    for (run, inserted, seq) in &delta.local_runs.changes {
        if *inserted {
            output.upsert(
                &EntityPayload::LocalRun(RunIdDto { run: *run }),
                run.to_string(),
                *seq,
            )?;
        } else {
            output.delete(EntityKindName::LocalRun, run.to_string(), *seq);
        }
    }
    for (run, change) in &delta.run_denied_calls.changes {
        match change {
            Change::Upsert(touch) => output.upsert(
                &EntityPayload::RunDeniedCalls(RunDeniedCallsDto {
                    run: *run,
                    calls: touch.value.clone(),
                }),
                run.to_string(),
                touch.seq,
            )?,
            Change::Delete { seq } => {
                output.delete(EntityKindName::RunDeniedCalls, run.to_string(), *seq)
            }
        }
    }
    for (run, inserted, seq) in &delta.screen_runs.changes {
        if *inserted {
            output.upsert(
                &EntityPayload::ScreenRun(RunIdDto { run: *run }),
                run.to_string(),
                *seq,
            )?;
        } else {
            output.delete(EntityKindName::ScreenRun, run.to_string(), *seq);
        }
    }
    for (run, inserted, seq) in &delta.app_control_runs.changes {
        if *inserted {
            output.upsert(
                &EntityPayload::AppControlRun(RunIdDto { run: *run }),
                run.to_string(),
                *seq,
            )?;
        } else {
            output.delete(EntityKindName::AppControlRun, run.to_string(), *seq);
        }
    }
    Ok(())
}

fn collect_run_children(
    delta: &StateDelta,
    state: &State,
    runs: &RunChangeMap<'_>,
    output: &mut MutationBuilder,
) -> Result<(), EntityMaterializeError> {
    collect_run_vec(
        runs,
        state,
        &delta.replies.changes,
        &state.replies,
        EntityKindName::RunReply,
        |run, ordinal, reply| {
            EntityPayload::RunReply(RunReplyDto {
                run,
                ordinal,
                reply: reply.clone(),
            })
        },
        output,
    )?;
    collect_run_vec(
        runs,
        state,
        &delta.run_steers.changes,
        &state.run_steers,
        EntityKindName::RunSteer,
        |run, ordinal, message| {
            let (message_seq, app_context) = changed_value(
                state.run_steer_contexts.get(&(run, *message)),
                &delta.run_steer_contexts.changes,
                &(run, *message),
            )
            .map_or((None, Vec::new()), |(seq, entries)| (Some(seq), entries));
            EntityPayload::RunSteer(RunSteerDto {
                run,
                ordinal,
                message: *message,
                message_seq,
                app_context,
            })
        },
        output,
    )?;
    collect_run_vec(
        runs,
        state,
        &delta.wait_skips.changes,
        &state.wait_skips,
        EntityKindName::WaitSkip,
        |run, ordinal, skipped| {
            EntityPayload::WaitSkip(WaitSkipDto {
                run,
                ordinal,
                skipped: skipped.clone(),
            })
        },
        output,
    )?;
    for ((run, step, call), change) in &delta.vault_answers.changes {
        if !is_active_run(state, runs, *run) {
            continue;
        }
        if matches!(change, Change::Upsert(_)) {
            ensure_answer_unique(
                state,
                delta,
                (*run, *step, call.clone()),
                RunAnswerKind::Vault,
            )?;
        }
        collect_answer(
            (*run, *step, call.clone()),
            change,
            RunAnswerKind::Vault,
            output,
        )?;
    }
    for ((run, step, call), change) in &delta.memory_answers.changes {
        if !is_active_run(state, runs, *run) {
            continue;
        }
        if matches!(change, Change::Upsert(_)) {
            ensure_answer_unique(
                state,
                delta,
                (*run, *step, call.clone()),
                RunAnswerKind::Memory,
            )?;
        }
        collect_answer(
            (*run, *step, call.clone()),
            change,
            RunAnswerKind::Memory,
            output,
        )?;
    }
    for ((run, step, call), change) in &delta.plan_writes.changes {
        if !is_active_run(state, runs, *run) {
            continue;
        }
        if matches!(change, Change::Upsert(_)) {
            ensure_answer_unique(
                state,
                delta,
                (*run, *step, call.clone()),
                RunAnswerKind::Plan,
            )?;
        }
        collect_answer(
            (*run, *step, call.clone()),
            change,
            RunAnswerKind::Plan,
            output,
        )?;
    }
    for ((run, step, call), change) in &delta.subagent_answers.changes {
        if !is_active_run(state, runs, *run) {
            continue;
        }
        if matches!(change, Change::Upsert(_)) {
            ensure_answer_unique(
                state,
                delta,
                (*run, *step, call.clone()),
                RunAnswerKind::Subagent,
            )?;
        }
        collect_answer(
            (*run, *step, call.clone()),
            change,
            RunAnswerKind::Subagent,
            output,
        )?;
    }
    for ((run, step), change) in &delta.reply_seqs.changes {
        if !is_active_run(state, runs, *run) {
            continue;
        }
        let id = tuple_json(&[
            serde_json::to_value(run).expect("id serializes"),
            serde_json::to_value(step).expect("number serializes"),
        ]);
        match change {
            Change::Upsert(touch) => output.upsert(
                &EntityPayload::ReplySeq(ReplySeqDto {
                    run: *run,
                    step: *step,
                    seq: touch.value,
                }),
                id,
                touch.seq,
            )?,
            Change::Delete { seq } => output.delete(EntityKindName::ReplySeq, id, *seq),
        }
    }
    Ok(())
}

fn collect_run_vec<T: Clone>(
    runs: &RunChangeMap<'_>,
    state: &State,
    changes: &[(Id, Change<Vec<T>>)],
    base: &HashMap<Id, Vec<T>>,
    kind: EntityKindName,
    payload: impl Fn(Id, u32, &T) -> EntityPayload,
    output: &mut MutationBuilder,
) -> Result<(), EntityMaterializeError> {
    for (run, change) in changes {
        if !is_active_run(state, runs, *run) {
            continue;
        }
        let previous = base.get(run).map(Vec::as_slice).unwrap_or(&[]);
        let (after, seq) = match change {
            Change::Upsert(touch) => (touch.value.as_slice(), touch.seq),
            Change::Delete { seq } => (&[][..], *seq),
        };
        for (position, value) in after.iter().enumerate() {
            let id = tuple_json(&[
                serde_json::to_value(run).expect("id serializes"),
                serde_json::to_value(position).expect("ordinal serializes"),
            ]);
            let ordinal = u32::try_from(position)
                .map_err(|_| EntityMaterializeError::Ordinal { ordinal: position })?;
            output.upsert(&payload(*run, ordinal, value), id, seq)?;
        }
        for position in after.len()..previous.len() {
            let id = tuple_json(&[
                serde_json::to_value(run).expect("id serializes"),
                serde_json::to_value(position).expect("ordinal serializes"),
            ]);
            output.delete(kind, id, seq);
        }
    }
    Ok(())
}

fn collect_answer<T: Clone + serde::Serialize>(
    key: (Id, u32, String),
    change: &Change<T>,
    kind: RunAnswerKind,
    output: &mut MutationBuilder,
) -> Result<(), EntityMaterializeError> {
    let id = tuple_json(&[
        serde_json::to_value(key.0).expect("id serializes"),
        serde_json::to_value(key.1).expect("number serializes"),
        Value::String(key.2.clone()),
    ]);
    match change {
        Change::Upsert(touch) => output.upsert(
            &EntityPayload::RunAnswer(RunAnswerDto {
                run: key.0,
                step: key.1,
                call: key.2.clone(),
                kind,
                value: serde_json::to_value(&touch.value)
                    .map_err(|error| EntityMaterializeError::Json(error.to_string()))?,
            }),
            id,
            touch.seq,
        ),
        Change::Delete { seq } => {
            output.delete(EntityKindName::RunAnswer, id, *seq);
            Ok(())
        }
    }
}

fn ensure_answer_unique(
    state: &State,
    delta: &StateDelta,
    key: (Id, u32, String),
    kind: RunAnswerKind,
) -> Result<(), EntityMaterializeError> {
    let duplicate = kind != RunAnswerKind::Vault
        && answer_exists(&state.vault_answers, &delta.vault_answers.changes, &key)
        || kind != RunAnswerKind::Memory
            && answer_exists(&state.memory_answers, &delta.memory_answers.changes, &key)
        || kind != RunAnswerKind::Plan
            && answer_exists(&state.plan_writes, &delta.plan_writes.changes, &key)
        || kind != RunAnswerKind::Subagent
            && answer_exists(
                &state.subagent_answers,
                &delta.subagent_answers.changes,
                &key,
            );
    if duplicate {
        return Err(EntityMaterializeError::Duplicate {
            kind: EntityKindName::RunAnswer,
            entity_id: tuple_json(&[
                serde_json::to_value(key.0).expect("id serializes"),
                serde_json::to_value(key.1).expect("number serializes"),
                Value::String(key.2),
            ]),
            message: "one call has more than one answer kind".to_owned(),
        });
    }
    Ok(())
}

fn answer_exists<K: Eq + std::hash::Hash, V: Clone>(
    base: &HashMap<K, V>,
    changes: &[(K, Change<V>)],
    key: &K,
) -> bool {
    changed_value(base.get(key), changes, key).is_some()
}

fn collect_runs(
    delta: &StateDelta,
    state: &State,
    runs: &RunChangeMap<'_>,
    scopes: &[RunScope],
    output: &mut MutationBuilder,
) -> Result<(), EntityMaterializeError> {
    let touched = delta
        .runs
        .changes
        .iter()
        .map(|(id, change)| {
            let seq = match change {
                Change::Upsert(touch) => touch.seq,
                Change::Delete { seq } => *seq,
            };
            (*id, seq)
        })
        .chain(delta.run_observations.changes.iter().map(|(id, change)| {
            let seq = match change {
                Change::Upsert(touch) => touch.seq,
                Change::Delete { seq } => *seq,
            };
            (*id, seq)
        }))
        .chain(delta.run_decisions.changes.iter().map(|(id, change)| {
            let seq = match change {
                Change::Upsert(touch) => touch.seq,
                Change::Delete { seq } => *seq,
            };
            (*id, seq)
        }))
        .chain(
            delta
                .observation_required
                .changes
                .iter()
                .map(|(id, _, seq)| (*id, *seq)),
        )
        .chain(delta.resume_notes.changes.iter().map(|(id, change)| {
            let seq = match change {
                Change::Upsert(touch) => touch.seq,
                Change::Delete { seq } => *seq,
            };
            (*id, seq)
        }))
        .chain(
            delta
                .handoff_runs
                .changes
                .iter()
                .map(|(id, _, seq)| (*id, *seq)),
        )
        .chain(delta.handoff_since.changes.iter().map(|(id, change)| {
            let seq = match change {
                Change::Upsert(touch) => touch.seq,
                Change::Delete { seq } => *seq,
            };
            (*id, seq)
        }))
        .chain(
            delta
                .handoff_observed
                .changes
                .iter()
                .map(|(id, _, seq)| (*id, *seq)),
        )
        .chain(delta.run_usage.changes.iter().map(|(id, change)| {
            let seq = match change {
                Change::Upsert(touch) => touch.seq,
                Change::Delete { seq } => *seq,
            };
            (*id, seq)
        }))
        .chain(
            delta
                .attended_runs
                .changes
                .iter()
                .map(|(id, _, seq)| (*id, *seq)),
        )
        .chain(
            delta
                .handed_off_runs
                .changes
                .iter()
                .map(|(id, _, seq)| (*id, *seq)),
        )
        .chain(delta.run_app_contexts.changes.iter().map(|(id, change)| {
            let seq = match change {
                Change::Upsert(touch) => touch.seq,
                Change::Delete { seq } => *seq,
            };
            (*id, seq)
        }))
        .chain(delta.run_activity.changes.iter().map(|(id, change)| {
            let seq = match change {
                Change::Upsert(touch) => touch.seq,
                Change::Delete { seq } => *seq,
            };
            (*id, seq)
        }))
        .fold(BTreeMap::<Id, Seq>::new(), |mut touched, (id, seq)| {
            touched
                .entry(id)
                .and_modify(|old| *old = (*old).max(seq))
                .or_insert(seq);
            touched
        });
    for (id, seq) in touched {
        let change = runs.get(&id).copied();
        let (run, active, run_changed) = match change {
            Some(Change::Upsert(touch)) => (&touch.value, is_active(&touch.value), true),
            Some(Change::Delete { .. }) => {
                let Some(run) = state.runs.get(&id) else {
                    continue;
                };
                // The scoped delete removes this Run and its tuple children
                // from `space_entities`; a per-Run delete would repeat it.
                if scopes.iter().any(|scope| scope.covers(run.bot, run.chat)) {
                    continue;
                }
                (run, false, true)
            }
            None => {
                let Some(run) = state.runs.get(&id) else {
                    continue;
                };
                (run, is_active(run), false)
            }
        };
        if !active {
            output.delete(EntityKindName::ActiveRun, id.to_string(), seq);
            let mut action_ids = run
                .actions
                .iter()
                .map(|action| action.id)
                .collect::<BTreeSet<_>>();
            if let Some(previous) = state.runs.get(&id) {
                action_ids.extend(previous.actions.iter().map(|action| action.id));
            }
            output.delete_run_children(id, action_ids.into_iter().collect(), seq)?;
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
            Some(Change::Delete { .. }) => None,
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
            Some(Change::Delete { .. }) => None,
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
        output.upsert(
            &EntityPayload::ActiveRun(Box::new(dto)),
            id.to_string(),
            seq,
        )?;
        if !run_changed {
            continue;
        }
        // Only diff against a previously active Run: finishing a Run cascades
        // away its `RunStep` and `RunAction` rows, so a revived Run must
        // re-emit every step and action fresh. Iterate in reverse with a seen
        // set so duplicate `step.index` / `action.id` entries evaluate only the
        // latest authoritative value and never revert to an earlier duplicate.
        let previous_active = state.runs.get(&id).filter(|previous| is_active(previous));
        let mut seen_steps = HashSet::new();
        for step in run.steps.iter().rev() {
            if !seen_steps.insert(step.index) {
                continue;
            }
            let unchanged = previous_active.is_some_and(|previous| {
                previous.steps.iter().rfind(|old| old.index == step.index) == Some(step)
            });
            if unchanged {
                continue;
            }
            let step_id = tuple_json(&[
                serde_json::to_value(run.id).expect("id serializes"),
                serde_json::to_value(step.index).expect("number serializes"),
            ]);
            let mut payload = StepDto::from(step);
            payload.run = run.id;
            let step_seq = delta
                .run_step_touches
                .get(&(run.id, step.index))
                .copied()
                .unwrap_or(seq);
            output.upsert(&EntityPayload::RunStep(payload), step_id, step_seq)?;
        }
        if let Some(previous) = previous_active {
            for step in &previous.steps {
                if !run.steps.iter().any(|current| current.index == step.index) {
                    output.delete(
                        EntityKindName::RunStep,
                        tuple_json(&[
                            serde_json::to_value(run.id).expect("id serializes"),
                            serde_json::to_value(step.index).expect("number serializes"),
                        ]),
                        seq,
                    );
                }
            }
        }
        let mut seen_actions = HashSet::new();
        for (position, action) in run.actions.iter().enumerate().rev() {
            if !seen_actions.insert(action.id) {
                continue;
            }
            let generation = changed_value(
                state.screenshot_generations.get(&action.id),
                &delta.screenshot_generations.changes,
                &action.id,
            );
            let prev_generation = state.screenshot_generations.get(&action.id).copied();
            let unchanged = previous_active.is_some_and(|previous| {
                previous
                    .actions
                    .iter()
                    .enumerate()
                    .rfind(|(_, old)| old.id == action.id)
                    == Some((position, action))
                    && prev_generation == generation
            });
            if unchanged {
                continue;
            }
            let mut payload = ActionDto::from(action);
            payload.run = run.id;
            payload.screenshot_generation = generation;
            payload.ordinal = u32::try_from(position)
                .map_err(|_| EntityMaterializeError::Ordinal { ordinal: position })?;
            let action_seq = delta
                .run_action_touches
                .get(&action.id)
                .copied()
                .unwrap_or(seq);
            output.upsert(
                &EntityPayload::RunAction(payload),
                action.id.to_string(),
                action_seq,
            )?;
        }
        if let Some(previous) = previous_active {
            for action in &previous.actions {
                if !run.actions.iter().any(|current| current.id == action.id) {
                    output.delete(EntityKindName::RunAction, action.id.to_string(), seq);
                }
            }
        }
    }
    Ok(())
}

fn collect_pending_and_run_references(
    delta: &StateDelta,
    state: &State,
    runs: &RunChangeMap<'_>,
    output: &mut MutationBuilder,
) -> Result<(), EntityMaterializeError> {
    collect_vec(
        &state.approvals,
        &delta.approvals,
        EntityKindName::Approval,
        |approval| approval.approval,
        |approval| approval.seq,
        |approval, ordinal| {
            let mut dto = ApprovalDto::from(approval);
            dto.ordinal = ordinal;
            EntityPayload::Approval(dto)
        },
        |approval| approval_retained(state, runs, approval),
        output,
    )?;
    for (id, change) in &delta.questions.changes {
        match change {
            Change::Upsert(touch) => {
                if question_retained(state, runs, &touch.value) {
                    let mut dto = QuestionDto::from(&touch.value);
                    if let Some(answer_id) = touch.value.answer
                        && let Some((seq, entries)) = changed_value(
                            state.run_steer_contexts.get(&(touch.value.run, answer_id)),
                            &delta.run_steer_contexts.changes,
                            &(touch.value.run, answer_id),
                        )
                    {
                        dto.answer_app_context_seq = Some(seq);
                        dto.answer_app_context = entries;
                    }
                    output.upsert(&EntityPayload::Question(dto), id.to_string(), touch.seq)?;
                } else {
                    output.delete(EntityKindName::Question, id.to_string(), touch.seq);
                }
            }
            Change::Delete { seq } => {
                output.delete(EntityKindName::Question, id.to_string(), *seq);
            }
        }
    }
    for (id, change) in &delta.vault_requests.changes {
        match change {
            Change::Upsert(touch) => {
                if vault_request_retained(state, runs, &touch.value) {
                    output.upsert(
                        &EntityPayload::VaultRequest(VaultRequestDto::from(&touch.value)),
                        id.to_string(),
                        touch.seq,
                    )?;
                } else {
                    output.delete(EntityKindName::VaultRequest, id.to_string(), touch.seq);
                }
            }
            Change::Delete { seq } => {
                output.delete(EntityKindName::VaultRequest, id.to_string(), *seq);
            }
        }
    }
    // A run tombstone expires every decided/expired Approval and Question that
    // was retained only for that Run's active lifetime. Pending cards keep
    // their independent pending lifetime, and Vault requests stay resident
    // until explicit User/Bot removal.
    let mut finished_runs = BTreeMap::<Id, Seq>::new();
    for (run, change) in &delta.runs.changes {
        if is_active_run(state, runs, *run) {
            continue;
        }
        let seq = match change {
            Change::Upsert(touch) => touch.seq,
            Change::Delete { seq } => *seq,
        };
        finished_runs
            .entry(*run)
            .and_modify(|known| *known = (*known).max(seq))
            .or_insert(seq);
    }
    if !finished_runs.is_empty() {
        for approval in &state.approvals {
            let Some(seq) = finished_runs.get(&approval.run).copied() else {
                continue;
            };
            let current = delta
                .approvals
                .base
                .iter()
                .find(|change| change.id == approval.approval)
                .map(|change| &change.change);
            let final_approval = match current {
                Some(Change::Upsert(touch)) => &touch.value,
                Some(Change::Delete { .. }) => continue,
                None => approval,
            };
            if !approval_retained(state, runs, final_approval) {
                output.delete(EntityKindName::Approval, approval.approval.to_string(), seq);
            }
        }
        for question in state.questions.values() {
            let Some(seq) = finished_runs.get(&question.run).copied() else {
                continue;
            };
            let current = delta
                .questions
                .changes
                .iter()
                .find(|(id, _)| *id == question.question)
                .map(|(_, change)| change);
            let final_question = match current {
                Some(Change::Upsert(touch)) => &touch.value,
                Some(Change::Delete { .. }) => continue,
                None => question,
            };
            if !question_retained(state, runs, final_question) {
                output.delete(EntityKindName::Question, question.question.to_string(), seq);
            }
        }
    }
    Ok(())
}

fn approval_retained(state: &State, runs: &RunChangeMap<'_>, approval: &ApprovalView) -> bool {
    approval.decided.is_none() && !approval.expired || is_active_run(state, runs, approval.run)
}

fn question_retained(state: &State, runs: &RunChangeMap<'_>, question: &QuestionView) -> bool {
    question.pending() || is_active_run(state, runs, question.run)
}

fn vault_request_retained(
    _state: &State,
    _runs: &RunChangeMap<'_>,
    _request: &VaultRequestView,
) -> bool {
    true
}

/// One point lookup per Run in the batch instead of a linear scan per entry.
type RunChangeMap<'a> = HashMap<Id, &'a Change<RunView>>;

fn run_change_map(changes: &[(Id, Change<RunView>)]) -> RunChangeMap<'_> {
    changes.iter().map(|(id, change)| (*id, change)).collect()
}

fn final_run<'a>(state: &'a State, changes: &RunChangeMap<'a>, id: Id) -> Option<&'a RunView> {
    match changes.get(&id).copied() {
        Some(Change::Upsert(touch)) => Some(&touch.value),
        Some(Change::Delete { .. }) => None,
        None => state.runs.get(&id),
    }
}

fn is_active(run: &RunView) -> bool {
    matches!(
        run.status,
        RunStatus::Queued | RunStatus::Running | RunStatus::Waiting
    )
}

fn is_active_run(state: &State, changes: &RunChangeMap<'_>, id: Id) -> bool {
    final_run(state, changes, id).is_some_and(is_active)
}

fn changed_value<K: Eq, V: Clone>(
    base: Option<&V>,
    changes: &[(K, Change<V>)],
    key: &K,
) -> Option<V> {
    match changes
        .iter()
        .find(|(known, _)| known == key)
        .map(|(_, change)| change)
    {
        Some(Change::Upsert(touch)) => Some(touch.value.clone()),
        Some(Change::Delete { .. }) => None,
        None => base.cloned(),
    }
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
