//! The pure formatting and read-only answer helpers of one Run's journal.
//!
//! These functions build recorded Run shapes and the text a Model reads back:
//! queued Subagent Runs, approval and management summaries, and Subagent
//! catalogs and lists. They take state or a history snapshot by reference and
//! never lock, admit, append, or touch the command plane.

use neha::id::Id;
use neha::vault::{
    VaultKind, VaultSchema, VaultTemplate, check_hint, check_kind_usable, check_label, check_name,
    entry_variables, secret_variable,
};
use neha_loop::RecordedCall as LoopCall;
use serde_json::{Value, json};

use crate::bot::approval::{sanitize_text, script_fields};
use crate::state::State;
use crate::store::read::HistorySnapshot;

/// Builds the `RunQueued` record of one Subagent Run.
///
/// Spawning and continuing a Subagent queue the same Run shape; only the
/// Message it answers, its title, and the input differ between the two.
// The record's fields are the wire contract; grouping them would add a type
// that only forwards back into this constructor.
#[allow(clippy::too_many_arguments)]
pub(super) fn queued_subagent(
    run: Id,
    chat: Id,
    bot: Id,
    message: Id,
    session_time_zone: Option<String>,
    subagent: Id,
    title: String,
    parent: Id,
    input: String,
) -> neha::record::RunQueued {
    neha::record::RunQueued {
        run,
        chat,
        bot,
        command: run,
        message,
        settles_command: false,
        allow_silent: true,
        origin: neha::record::RunOrigin::Subagent,
        standing_work: None,
        quiet: false,
        standing_command: None,
        standing_interval: None,
        standing_generation: None,
        standing_scheduled_at: None,
        standing_manual: false,
        standing_instruction: None,
        session_time_zone,
        subagent: Some(subagent),
        subagent_title: Some(title),
        subagent_parent: Some(parent),
        input: Some(input),
    }
}

/// Checks one credential request against the acting User's Vault.
///
/// It returns the entry the request replaces when the name is taken and the
/// request replaces it. The rules are the ones the projection enforces too:
/// a usable kind, the name and text bounds, and one pending request per name.
/// A taken name or a full Vault is not a refusal: the card is the User's chance
/// to reuse an entry or to save a one-off value, and `vault_submit` refuses only
/// a persistent save that would cross the entry limit. The refusal text is the
/// Model's own tool error.
#[allow(clippy::too_many_arguments)]
pub(crate) fn plan_credential_request(
    state: &State,
    acting: Id,
    bot: Id,
    kind: VaultKind,
    name: &str,
    label: &str,
    purpose: &str,
    replace: bool,
    ephemeral_only: bool,
    template: Option<VaultTemplate>,
    schema: Option<&VaultSchema>,
    defaults: Option<&std::collections::BTreeMap<String, serde_json::Value>>,
) -> Result<Option<Id>, String> {
    check_kind_usable(kind).map_err(|error| error.to_string())?;
    check_name(name).map_err(|error| error.to_string())?;
    check_label(label).map_err(|error| error.to_string())?;
    check_hint(purpose).map_err(|error| error.to_string())?;
    if ephemeral_only && replace {
        return Err("a one-off credential request cannot replace a saved entry".to_owned());
    }
    // A built-in template is its own schema; a custom one carries the schema
    // the caller declares. Neither names the other's fields.
    let (_template, _schema, resolved) = match (template, schema) {
        (Some(VaultTemplate::Custom), Some(schema)) => (
            Some(VaultTemplate::Custom),
            Some(schema.clone()),
            Some(schema.clone()),
        ),
        (Some(VaultTemplate::Custom), None) => {
            return Err("a custom credential request names the fields it declares".to_owned());
        }
        (Some(_), Some(_)) => {
            return Err("a built-in credential template names its fields itself".to_owned());
        }
        (Some(template), None) => (Some(template), None, template.schema()),
        (None, Some(schema)) => (
            Some(VaultTemplate::Custom),
            Some(schema.clone()),
            Some(schema.clone()),
        ),
        (None, None) => (None, None, None),
    };
    // A name derives the variables its secrets arrive in: a name that would
    // shadow a reserved variable could never be delivered.
    if let Some(schema) = &resolved {
        schema.check().map_err(|error| error.to_string())?;
        entry_variables(name, Some(schema)).map_err(|error| error.to_string())?;
    } else {
        secret_variable(name).map_err(|error| error.to_string())?;
    }
    if let Some(defaults) = defaults {
        let Some(schema) = &resolved else {
            return Err("a credential request without a schema names no defaults".to_owned());
        };
        schema
            .check_partial_public(defaults)
            .map_err(|error| error.to_string())?;
    }
    if state
        .vault_requests_for(acting)
        .iter()
        .any(|request| request.name == name)
    {
        return Err(format!(
            "a credential request for \"{name}\" is already pending"
        ));
    }
    if ephemeral_only {
        // A one-off-only request lives only for this Run and never persists to
        // the Vault, so it does not collide with an existing persistent entry.
        return Ok(None);
    }
    // A name the User already holds is not a refusal: the card offers the
    // existing entry to authorize, or a one-off entry beside it, and a replace
    // asks the User to change it. Only a Bot that may already use the entry is
    // asked to say whether the User should replace it. A new name is never
    // refused for capacity here: the User still has to answer the card, and
    // only a persistent save can overflow the Vault.
    match state.vault_entry_named(acting, name) {
        Some(existing) if replace => Ok(Some(existing.entry)),
        Some(existing) if !existing.bots.allows(bot) => Ok(None),
        Some(_) => Err(format!(
            "the Vault already holds an entry named \"{name}\" that you may use; call \
             request_credential again with \"replace\": true if the User should replace it"
        )),
        None => Ok(None),
    }
}

/// The largest summary the record keeps whole.
pub(super) const MAX_SUMMARY_BYTES: usize = 4096;

/// A text a User reads on the approval card.
///
/// Control characters are escaped and the full command is never silently cut:
/// a very long summary says how many bytes it left out. The complete
/// arguments are in the event and in `RunShow`.
pub(in crate::bot::run) fn approval_summary(
    call: &LoopCall,
    cwd: Option<&str>,
    style: neha::folder::PathStyle,
) -> String {
    let detail = match call.tool.as_str() {
        neha_loop::tools::RUN_SKILL_SCRIPT => {
            let (skill, script) = script_fields(call);
            match (skill, script) {
                (Some(skill), Some(script)) => Some(format!("{skill} {script}")),
                _ => None,
            }
        }
        neha_loop::tools::SHELL | neha_loop::tools::PROCESS_START => call
            .arguments
            .get("command")
            .and_then(Value::as_str)
            .map(|command| command.trim().to_owned()),
        neha_loop::tools::READ_FILE
        | neha_loop::tools::WRITE_FILE
        | neha_loop::tools::LIST_FILES => {
            call.arguments
                .get("path")
                .and_then(Value::as_str)
                .map(|path| {
                    // Show the path the daemon will actually read or write.
                    crate::bot::approval::resolve_action_path_for(path, cwd, style)
                        .or_else(|| crate::bot::approval::action_path_for(path, style))
                        .unwrap_or_else(|| path.trim().to_owned())
                })
        }
        neha_loop::tools::SCREEN_ACT => call
            .arguments
            .get("actions")
            .and_then(Value::as_array)
            .and_then(|actions| {
                let secrets: Vec<String> = actions
                    .iter()
                    .filter(|action| {
                        action.get("kind").and_then(Value::as_str) == Some("type_secret")
                    })
                    .filter_map(|action| {
                        let entry = action.get("entry").and_then(Value::as_str)?;
                        let field = action.get("field").and_then(Value::as_str);
                        Some(match field {
                            Some(field) => format!("type secret \"{entry}\" ({field})"),
                            None => format!("type secret \"{entry}\""),
                        })
                    })
                    .collect();
                (!secrets.is_empty()).then(|| secrets.join(", "))
            }),
        neha_loop::tools::APP_TYPE_SECRET => {
            let entry = call
                .arguments
                .get("entry")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let field = call.arguments.get("field").and_then(Value::as_str);
            let target = call
                .arguments
                .get("target")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let secret = match field {
                Some(field) => format!("type secret \"{entry}\" ({field})"),
                None => format!("type secret \"{entry}\""),
            };
            Some(if target.is_empty() {
                secret
            } else {
                format!("{secret} into {target}")
            })
        }
        _ => None,
    };
    let detail = sanitize_text(detail.as_deref().unwrap_or(""));
    let mut text = if detail.is_empty() {
        format!("{} on this Computer", call.tool)
    } else {
        format!("{}: {detail}", call.tool)
    };
    if let Some(cwd) = cwd {
        text.push_str(&format!(" (in {})", sanitize_text(cwd)));
    }

    clip_summary(&text)
}

/// Whether every Bot a management call names belongs to the acting User.
///
/// Returns whether every Bot one management call names belongs to the user.
///
/// A shared Bot is usable but not owned: its owner answers for it, so Auto
/// review and a routine member write must not judge it. Board claimants and
/// Task assignees are named Bots too.
pub(super) fn named_bots_owned(
    state: &State,
    acting: Id,
    call: &neha_loop::tools::SpaceManagementCall,
) -> bool {
    call.named_bots()
        .into_iter()
        .all(|bot| state.owned_bot(bot, acting).is_some())
}

/// Returns whether Auto review may judge one management write.
///
/// Creating a Group with people or as public, or widening a Bot's access,
/// changes who can reach what; those stay with the User even unattended.
pub(super) fn management_reviewable(
    state: &State,
    acting: Id,
    call: &neha_loop::tools::SpaceManagementCall,
) -> bool {
    if let neha_loop::tools::SpaceManagementCall::CreateGroup(arguments) = call
        && (!arguments.users.is_empty() || arguments.public)
    {
        return false;
    }
    // A member change on a Bot someone else owns is theirs to answer.
    named_bots_owned(state, acting, call)
}

/// The user-facing summary of one Space management Approval.
///
/// A Grant change names every principal and role the User is about to grant or
/// revoke, so one Allow once can be checked against what it will do. Lists are
/// clipped by [`clip_summary`] rather than shortened silently.
pub(super) fn space_management_summary(
    state: &State,
    acting: Id,
    call: &neha_loop::tools::SpaceManagementCall,
    ssh_create: Option<&crate::bot::management::SshCreatePlan>,
) -> String {
    use neha::record::{GroupMemberRef, GroupPrincipal, GroupRole};
    use neha_loop::tools::SpaceManagementCall as Management;

    let user = |id| crate::bot::management::user_name(state, id);
    let bot = |id| crate::bot::management::visible_bot_name(state, acting, id);
    let principal = |principal: GroupPrincipal| {
        crate::bot::management::principal_label(state, acting, principal)
    };
    let role = |role: GroupRole| match role {
        GroupRole::Read => "read",
        GroupRole::Post => "post",
        GroupRole::Manage => "manage",
    };
    let member = |member: GroupMemberRef| match member {
        GroupMemberRef::User { id } => format!("User {:?}", user(id)),
        GroupMemberRef::Bot { id } => format!("Bot {:?}", bot(id)),
    };
    let subscription = |subscription: neha::record::GroupBotSubscription| match subscription {
        neha::record::GroupBotSubscription::Mentions => "mentions",
        neha::record::GroupBotSubscription::NewThreads => "new threads",
    };
    let (named, secondary) = crate::bot::management::summary_names(state, acting, call);
    let text = match call {
        Management::CreateBot(arguments) => {
            let computer = match arguments.computer {
                Some(neha::surface::BotComputer::Local) => " on the Local Computer",
                Some(neha::surface::BotComputer::Hosted) => " on a new Hosted Computer",
                Some(neha::surface::BotComputer::Id(computer)) => {
                    return clip_summary(&sanitize_text(&format!(
                        "Create Bot {:?} on Computer {computer}",
                        arguments.name
                    )));
                }
                None => " on the Space Computer",
            };
            format!("Create Bot {:?}{computer}", arguments.name)
        }
        Management::UpdateBot(arguments) => {
            let mut changes = Vec::new();
            if let Some(name) = &arguments.name {
                changes.push(format!("name {name:?}"));
            }
            if let Some(model) = arguments.model {
                changes.push(format!("model {model}"));
            }
            if let Some(thinking) = arguments.thinking {
                changes.push(format!("thinking {thinking:?}").to_lowercase());
            }
            if let Some(instructions) = &arguments.instructions {
                changes.push(format!("instructions {:?}", sanitize_text(instructions)));
            } else if arguments.clear_instructions {
                changes.push("no instructions".to_owned());
            }
            let label = named.unwrap_or_else(|| arguments.bot.to_string());
            if changes.is_empty() {
                format!("Update Bot {label:?}")
            } else {
                format!("Update Bot {label:?}: {}", changes.join(", "))
            }
        }
        Management::UpdateGroup(arguments) => {
            let mut changes = Vec::new();
            if let Some(name) = &arguments.name {
                changes.push(format!("name {name:?}"));
            }
            if let Some(description) = &arguments.description {
                changes.push(format!("description {:?}", sanitize_text(description)));
            } else if arguments.clear_description {
                changes.push("no description".to_owned());
            }
            let label = named.unwrap_or_else(|| arguments.group.to_string());
            if changes.is_empty() {
                format!("Update Group {label:?}")
            } else {
                format!("Update Group {label:?}: {}", changes.join(", "))
            }
        }
        Management::DeleteBot { .. } => format!(
            "Delete Bot {:?}",
            named.unwrap_or_else(|| "a Bot".to_owned())
        ),
        Management::CreateGroup(arguments) => {
            let mut members = arguments
                .users
                .iter()
                .map(|id| format!("User {:?}", user(*id)))
                .collect::<Vec<_>>();
            members.extend(
                arguments
                    .bots
                    .iter()
                    .map(|id| format!("Bot {:?}", bot(*id))),
            );
            let members = if members.is_empty() {
                "no members".to_owned()
            } else {
                members.join(", ")
            };
            let visibility = if arguments.public {
                "public"
            } else {
                "private"
            };
            format!(
                "Create {visibility} Group {:?} for {members}",
                arguments.name
            )
        }
        Management::AddGroupMember(arguments) => format!(
            "Add {} to Group {group:?}",
            member(arguments.member),
            group = named.unwrap_or_else(|| arguments.group.to_string())
        ),
        Management::RemoveGroupMember(arguments) => format!(
            "Remove {} from Group {group:?}",
            member(arguments.member),
            group = named.unwrap_or_else(|| arguments.group.to_string())
        ),
        Management::SetGroupGrant(arguments) => format!(
            "Set {} to {} in Group {group:?}",
            principal(arguments.principal),
            role(arguments.role),
            group = named.unwrap_or_else(|| arguments.group.to_string())
        ),
        Management::RevokeGroupGrant(arguments) => format!(
            "Revoke {} in Group {group:?}",
            principal(arguments.principal),
            group = named.unwrap_or_else(|| arguments.group.to_string())
        ),
        Management::SubscribeGroupBot(arguments) => format!(
            "Set Bot {:?} to {} in Group {group:?}",
            bot(arguments.bot),
            subscription(arguments.subscription),
            group = named.unwrap_or_else(|| arguments.group.to_string())
        ),
        Management::CreateBoard(arguments) => {
            let mut parts = Vec::new();
            for id in &arguments.users {
                parts.push(format!("User {:?} post", user(*id)));
            }
            for id in &arguments.bots {
                parts.push(format!("Bot {:?} post", bot(*id)));
            }
            if arguments.public {
                parts.push("Everyone read".to_owned());
            }
            if !arguments.claimants.is_empty() {
                let claimants = arguments
                    .claimants
                    .iter()
                    .map(|id| format!("Bot {:?}", bot(*id)))
                    .collect::<Vec<_>>();
                parts.push(format!("claimants {}", claimants.join(", ")));
            }
            if arguments.canvas.is_some() {
                parts.push("initial Canvas".to_owned());
            }
            if !arguments.tasks.is_empty() {
                parts.push(format!("{} Task(s)", arguments.tasks.len()));
            }
            let shared = !arguments.users.is_empty()
                || !arguments.bots.is_empty()
                || !arguments.claimants.is_empty()
                || arguments.public
                || arguments.tasks.iter().any(|task| task.assignee.is_some());
            let suffix = if parts.is_empty() {
                String::new()
            } else {
                format!(" with {}", parts.join(", "))
            };
            format!(
                "Create {}Board {:?}{suffix}",
                if shared { "shared " } else { "solo " },
                arguments.name
            )
        }
        Management::UpdateBoard(arguments) => {
            let board = named.unwrap_or_else(|| arguments.board.to_string());
            let mut changes = Vec::new();
            if let Some(name) = &arguments.name {
                changes.push(format!("name {name:?}"));
            }
            if let Some(description) = &arguments.description {
                changes.push(format!("description {:?}", sanitize_text(description)));
            } else if arguments.clear_description {
                changes.push("no description".to_owned());
            }
            if let Some(claimants) = &arguments.claimants {
                let claimants = claimants
                    .iter()
                    .map(|id| format!("Bot {:?}", bot(*id)))
                    .collect::<Vec<_>>();
                changes.push(if claimants.is_empty() {
                    "no claimants".to_owned()
                } else {
                    format!("claimants {}", claimants.join(", "))
                });
            }
            if let Some(tags) = &arguments.tags {
                changes.push(if tags.is_empty() {
                    "no labels".to_owned()
                } else {
                    format!("labels {}", tags.join(", "))
                });
            }
            for grant in &arguments.grants {
                changes.push(format!(
                    "grant {} {}",
                    principal(grant.principal),
                    role(grant.role)
                ));
            }
            for revoked in &arguments.revoke_grants {
                changes.push(format!("revoke {}", principal(*revoked)));
            }
            match arguments.archived {
                Some(true) => changes.push("archive".to_owned()),
                Some(false) => changes.push("restore".to_owned()),
                None => {}
            }
            if changes.is_empty() {
                format!("Update Board {board:?}")
            } else {
                format!("Update Board {board:?}: {}", changes.join(", "))
            }
        }
        Management::DeleteBoard { board } => {
            format!(
                "Delete Board {:?}",
                named.unwrap_or_else(|| board.to_string())
            )
        }
        Management::RouteToBoard(arguments) => {
            let board = named.unwrap_or_else(|| arguments.board.to_string());
            match (&arguments.canvas, &arguments.task) {
                (Some(canvas), None) => {
                    let mode = match canvas.mode {
                        neha_loop::tools::BoardCanvasMode::Append => "Append to",
                        neha_loop::tools::BoardCanvasMode::Replace => "Replace",
                    };
                    format!("{mode} Canvas on Board {board:?}")
                }
                (None, Some(task)) => format!(
                    "Create Task {:?} on Board {board:?}",
                    sanitize_text(&task.text)
                ),
                _ => format!("Route to Board {board:?}"),
            }
        }
        Management::AddComputer(arguments) => match &arguments.name {
            Some(name) => format!(
                "Add Local Computer {:?} (pairing code {})",
                name.trim(),
                arguments.code
            ),
            None => format!("Add Local Computer (pairing code {})", arguments.code),
        },
        Management::AddSshComputer(arguments) => match ssh_create {
            Some(plan) => format!(
                "Add SSH Computer {:?} -> {}@{}:{} (fingerprint: {})",
                plan.target.name,
                plan.target.username,
                plan.target.host,
                plan.target.port,
                plan.host_key_fingerprint
            ),
            None => format!("Add SSH Computer {:?}", arguments.name),
        },
        Management::GrantComputer(arguments) => format!(
            "Grant Bot {:?} access to Computer {:?}",
            secondary.unwrap_or_else(|| arguments.bot.to_string()),
            named.unwrap_or_else(|| arguments.computer.to_string())
        ),
        Management::UngrantComputer(arguments) => format!(
            "Ungrant Bot {:?} access to Computer {:?}",
            secondary.unwrap_or_else(|| arguments.bot.to_string()),
            named.unwrap_or_else(|| arguments.computer.to_string())
        ),
        Management::MoveBot(arguments) => {
            let from = state
                .bots
                .get(&arguments.bot)
                .map(|bot| {
                    crate::bot::management::visible_computer_name(state, acting, bot.computer)
                })
                .unwrap_or_else(|| "its current Computer".to_owned());
            let to =
                crate::bot::management::visible_computer_name(state, acting, arguments.computer);
            format!(
                "Move Bot {:?} from Computer {:?} to Computer {:?}",
                named.unwrap_or_else(|| arguments.bot.to_string()),
                from,
                to
            )
        }
        _ => format!("Manage Space with {}", call.name()),
    };
    clip_summary(&sanitize_text(&text))
}

/// Keeps the head and tail of a very long summary and says what it left out.
pub(super) fn clip_summary(text: &str) -> String {
    if text.len() <= MAX_SUMMARY_BYTES {
        return text.to_owned();
    }
    let mut head_end = 0;
    for (index, ch) in text.char_indices() {
        if index >= 3072 {
            break;
        }
        head_end = index + ch.len_utf8();
    }
    let mut tail_start = text.len();
    for (index, _) in text.char_indices().rev() {
        if text.len() - index > 768 {
            break;
        }
        tail_start = index;
    }
    if tail_start <= head_end {
        return text.to_owned();
    }
    let omitted = tail_start - head_end;

    format!(
        "{}… ({omitted} bytes omitted) …{}",
        &text[..head_end],
        &text[tail_start..]
    )
}

/// Answers one Subagent catalog call from its SQL Thread anchor and rows.
pub(super) fn subagent_catalog_answer(
    runs: &[crate::store::read::SubagentRun],
    one: Option<Id>,
) -> String {
    let mut grouped: std::collections::BTreeMap<Id, Vec<&crate::store::read::SubagentRun>> =
        std::collections::BTreeMap::new();
    for run in runs {
        grouped.entry(run.subagent).or_default().push(run);
    }
    for runs in grouped.values_mut() {
        runs.sort_by_key(|run| run.seq);
    }
    if let Some(id) = one {
        let Some(runs) = grouped.get(&id) else {
            return "No such Subagent belongs to this Conversation.".to_owned();
        };
        let latest = select_subagent_record(runs).expect("a grouped Subagent has at least one Run");
        return json!({
            "subagent": id,
            "title": latest.title,
            "status": latest.status,
            "run": latest.id,
            "started_at": latest.started_at,
            "error": latest.error,
            "steps": latest.steps,
            "plan": latest.plan,
            "runs": runs.len(),
            "output": latest.result,
            // The parent Run becomes tainted only when the child read text it
            // did not write. A record written before the flag existed fails
            // closed to tainted.
            "tainted": latest.tainted != Some(false),
        })
        .to_string();
    }
    let mut items = Vec::new();
    for (id, runs) in grouped.iter().rev().take(20) {
        let latest = select_subagent_record(runs).expect("a grouped Subagent has at least one Run");
        items.push(json!({
            "subagent": id,
            "title": latest.title,
            "status": latest.status,
            "run": latest.id,
            "error": latest.error,
            "runs": runs.len(),
        }));
    }
    json!({"subagents": items}).to_string()
}

/// Answers one Subagent list call from the same snapshot as recovery history.
pub(crate) fn snapshot_subagent_list_answer(
    snapshot: &HistorySnapshot,
    bot: Id,
    chat: Id,
    acting: Id,
    parent_run: Id,
    one: Option<Id>,
) -> String {
    let thread = snapshot
        .run(parent_run)
        .and_then(|run| snapshot.message(run.message))
        .and_then(|message| message.thread_id);
    subagent_list_answer_from(
        snapshot.runs.values(),
        thread,
        |message| {
            snapshot
                .message(message)
                .and_then(|message| message.thread_id)
        },
        bot,
        chat,
        acting,
        one,
    )
}

pub(super) fn select_subagent_record<'a>(
    runs: &[&'a crate::store::read::SubagentRun],
) -> Option<&'a crate::store::read::SubagentRun> {
    crate::state::select_subagent_run(runs.iter().copied(), |run| run.status, |run| run.seq)
}

fn select_subagent_view<'a>(
    runs: &[&'a crate::state::RunView],
) -> Option<&'a crate::state::RunView> {
    crate::state::select_subagent_run(runs.iter().copied(), |run| run.status, |run| run.seq)
}

fn subagent_list_answer_from<'a>(
    runs: impl Iterator<Item = &'a crate::state::RunView>,
    thread: Option<Id>,
    thread_of: impl Fn(Id) -> Option<Id>,
    bot: Id,
    chat: Id,
    acting: Id,
    one: Option<Id>,
) -> String {
    let mut grouped: std::collections::BTreeMap<Id, Vec<&crate::state::RunView>> =
        std::collections::BTreeMap::new();
    for run in runs {
        if run.chat == chat
            && run.bot == bot
            && run.acting == acting
            && thread_of(run.message) == thread
            && let Some(id) = run.subagent
        {
            grouped.entry(id).or_default().push(run);
        }
    }
    for runs in grouped.values_mut() {
        runs.sort_by_key(|run| run.seq);
    }
    if let Some(id) = one {
        let Some(runs) = grouped.get(&id) else {
            return "No such Subagent belongs to this Conversation.".to_owned();
        };
        let latest = select_subagent_view(runs).expect("a grouped Subagent has at least one Run");
        return json!({
            "subagent": id,
            "title": latest.subagent_title,
            "status": latest.status,
            "run": latest.id,
            "started_at": latest.started_at,
            "error": latest.error,
            "steps": latest.steps.len(),
            "plan": latest.plan.len(),
            "runs": runs.len(),
            "output": latest.result,
            "tainted": latest.tainted != Some(false),
        })
        .to_string();
    }
    let mut items = Vec::new();
    for (id, runs) in grouped.iter().rev().take(20) {
        let latest = select_subagent_view(runs).expect("a grouped Subagent has at least one Run");
        items.push(json!({
            "subagent": id,
            "title": latest.subagent_title,
            "status": latest.status,
            "run": latest.id,
            "error": latest.error,
            "runs": runs.len(),
        }));
    }
    json!({"subagents": items}).to_string()
}

/// Returns the latest Run of one Subagent in the parent's Thread.
pub(crate) fn subagent_latest_run(
    state: &crate::state::State,
    bot: Id,
    chat: Id,
    acting: Id,
    parent_run: Id,
    subagent: Id,
) -> Option<crate::state::RunView> {
    let thread = state
        .runs
        .get(&parent_run)
        .and_then(|run| state.run_thread_id(run));
    subagent_latest_run_from(
        state.runs.values(),
        thread,
        |message| {
            state
                .runs
                .values()
                .find(|run| run.message == message && run.chat == chat && run.thread_id.is_some())
                .and_then(|run| run.thread_id)
                .or_else(|| state.message(message, chat).and_then(|view| view.thread_id))
        },
        bot,
        chat,
        acting,
        subagent,
    )
}

/// Returns the latest Run of one Subagent from a recovery history snapshot.
pub(crate) fn snapshot_subagent_latest_run(
    snapshot: &HistorySnapshot,
    bot: Id,
    chat: Id,
    acting: Id,
    parent_run: Id,
    subagent: Id,
) -> Option<crate::state::RunView> {
    let thread = snapshot
        .run(parent_run)
        .and_then(|run| snapshot.message(run.message))
        .and_then(|message| message.thread_id);
    subagent_latest_run_from(
        snapshot.runs.values(),
        thread,
        |message| {
            snapshot
                .message(message)
                .and_then(|message| message.thread_id)
        },
        bot,
        chat,
        acting,
        subagent,
    )
}

fn subagent_latest_run_from<'a>(
    runs: impl Iterator<Item = &'a crate::state::RunView>,
    thread: Option<Id>,
    thread_of: impl Fn(Id) -> Option<Id>,
    bot: Id,
    chat: Id,
    acting: Id,
    subagent: Id,
) -> Option<crate::state::RunView> {
    runs.filter(|run| {
        run.subagent == Some(subagent)
            && run.chat == chat
            && run.bot == bot
            && run.acting == acting
            && thread_of(run.message) == thread
    })
    .max_by_key(|run| run.seq)
    .cloned()
}
