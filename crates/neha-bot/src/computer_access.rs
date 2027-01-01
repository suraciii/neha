//! The single authority for which Computer one Run may act on.
//!
//! A Bot lives on exactly one Home Computer. A Computer's owner may also grant
//! that Bot use of another Computer they own. Every path that offers, approves,
//! or executes a Computer action reads this module, so the five conditions a
//! grant needs cannot drift apart:
//!
//! 1. the Bot belongs to the acting User;
//! 2. the Computer belongs to the acting User;
//! 3. a Computer Grant names this `(Computer, Bot)` pair;
//! 4. the Conversation is a solo owner container (the owner's 1:1 Chat, solo
//!    Group, or solo Board);
//! 5. the Run is owner-watched (`OwnerWatched`: attended owner `User` Run,
//!    solo `BoardTask`, or owner-watched `SubagentDelivery` / `ProcessEvent`),
//!    is the owner's own clean, externally untainted Schedule Automation
//!    (`OwnerSchedule`: Schedule `Automation`, or a clean Schedule-lineage
//!    `SubagentDelivery` / `ProcessEvent`), or is an owner-watched `Subagent`
//!    inheriting an already-allowed Local Computer (never a Bot handoff,
//!    Watcher, quiet check, Webhook firing, externally tainted Run, or SSH
//!    Subagent).

use neha::folder::PathStyle;
use neha::id::Id;
use neha::record::RunOrigin;

use neha_record::state::{BotView, ComputerView, RunView, State};

use crate::ports::BotLinksPort;

/// Returns whether `run` may use the granted `computer` owned by `bot.owner`.
///
/// Owner-watched Runs (`OwnerWatched`: an attended owner `User` Run, a solo
/// `BoardTask`, or an owner-watched `SubagentDelivery` / `ProcessEvent`) may
/// use any granted Local or SSH Computer in a solo owner container. The
/// owner's own clean Schedule lineage (`OwnerSchedule`: an owner-authored
/// Schedule Automation or a clean Schedule-derived `SubagentDelivery` /
/// `ProcessEvent`) may too, provided it has not picked up external taint
/// (`known_run_external_tainted(state, run) == Some(false)`). Unattended
/// origins (Bot handoffs, Watchers, quiet checks, Webhook firings, unattended
/// wakes/deliveries, or externally tainted Schedule Runs) are refused. A
/// `Subagent` may inherit a granted **Local** Computer only when it was
/// spawned from an owner-watched solo Run (`origin_attended`) and the owner
/// has already permanently allowed the parent Bot on that Local Computer
/// (`Allow`, or `AskFirst` with prior lasting first-use consent — never
/// `AskEvery`, `Disabled`, or SSH).
#[must_use]
pub fn run_allows_granted_computer(
    state: &State,
    run: &RunView,
    bot: &BotView,
    computer: &ComputerView,
) -> bool {
    if run.acting != bot.owner || computer.owner != run.acting {
        return false;
    }
    if !neha_record::state::StateAccess::is_solo_owner_container(state, run.chat, run.acting) {
        return false;
    }
    if run.origin == RunOrigin::Subagent {
        return run.origin_attended
            && computer.kind == "local"
            && match state.effective_local_execution_policy(computer) {
                neha::record::LocalExecutionPolicy::Allow => true,
                neha::record::LocalExecutionPolicy::AskFirst => {
                    state.first_use_allowed(bot.id, run.acting, computer.id)
                }
                neha::record::LocalExecutionPolicy::AskEvery
                | neha::record::LocalExecutionPolicy::Disabled => false,
            };
    }
    match state.local_trust_tier(run) {
        neha_record::state::LocalTrustTier::OwnerWatched => true,
        neha_record::state::LocalTrustTier::OwnerSchedule => {
            neha_record::state::taint::known_run_external_tainted(state, run) == Some(false)
        }
        neha_record::state::LocalTrustTier::UnattendedExternal
        | neha_record::state::LocalTrustTier::Shared => false,
    }
}

/// Returns whether a Run is owner-watched for its Computer's local MCP tools.
///
/// A local MCP server belongs to the machine's owner alone. It is offered only
/// in a solo owner container and only for a Run the owner is watching: an
/// attended User Run, a solo Board Task, or a Subagent delivery from an
/// attended parent. A Subagent's own Run, a scheduled Run, and a process wake
/// never reach it.
#[must_use]
pub fn owner_watched_for_computer_mcp(state: &State, run: &RunView, acting: Id) -> bool {
    if run.acting != acting || run.subagent.is_some() {
        return false;
    }
    if !matches!(
        run.origin,
        RunOrigin::User | RunOrigin::BoardTask | RunOrigin::SubagentDelivery
    ) {
        return false;
    }
    if !state
        .bots
        .get(&run.bot)
        .is_some_and(|bot| bot.owner == acting)
    {
        return false;
    }
    matches!(
        state.local_trust_tier(run),
        neha_record::state::LocalTrustTier::OwnerWatched
    )
}

/// Returns the path style one Computer uses for prompts, tool schemas, and
/// path formatting.
///
/// Non-Local Computers (Hosted and SSH) always use POSIX. A Local Computer
/// prefers the path style its daemon handshake declared — which covers a
/// Local Space's default `"This computer"` whose recorded `workspace` is empty
/// — and falls back to recorded paths (`workspace` and the Run's `cwd`) when
/// no handshake has been observed yet.
#[must_use]
pub fn computer_path_style(
    computer: &ComputerView,
    run_cwd: Option<&str>,
    declared: Option<PathStyle>,
) -> PathStyle {
    if computer.kind != "local" {
        return PathStyle::Posix;
    }
    if let Some(style) = declared {
        return style;
    }
    for path in [Some(computer.working_dir.as_str()), run_cwd]
        .into_iter()
        .flatten()
    {
        let trimmed = path.trim();
        if !trimmed.is_empty() {
            return neha::folder::workspace_path_style(trimmed);
        }
    }
    computer.path_style
}

/// Returns which shell syntax a Run's `shell` and `process_start` tool schemas
/// should advertise.
#[must_use]
pub fn shell_target_for_run(
    state: &State,
    run: Option<Id>,
    bot: Id,
    links: Option<&dyn BotLinksPort>,
) -> neha_loop::tools::ShellTarget {
    shell_target_for_run_view(state, run.and_then(|id| state.runs.get(&id)), bot, links)
}

/// Returns which shell syntax a Run's `shell` and `process_start` tool schemas
/// should advertise, using a caller-resolved Run view so an evicted terminal
/// Run keeps its recorded Computer context.
#[must_use]
pub(crate) fn shell_target_for_run_view(
    state: &State,
    run_view: Option<&RunView>,
    bot: Id,
    links: Option<&dyn BotLinksPort>,
) -> neha_loop::tools::ShellTarget {
    let Some(bot_view) = state.bots.get(&bot) else {
        return neha_loop::tools::ShellTarget::Posix;
    };
    let home = run_view
        .map(|run_view| home_computer(run_view, bot_view))
        .unwrap_or(bot_view.computer);
    let mut has_posix = false;
    let mut has_windows = false;
    let mut observe = |id: Id, cwd: Option<&str>| {
        let style = state
            .computers
            .get(&id)
            .map(|view| {
                computer_path_style(
                    view,
                    cwd,
                    links.and_then(|links| links.declared_path_style(id)),
                )
            })
            .unwrap_or(PathStyle::Posix);
        match style {
            PathStyle::Windows => has_windows = true,
            PathStyle::Posix => has_posix = true,
        }
    };
    observe(home, run_view.and_then(|run_view| run_view.cwd.as_deref()));
    if let Some(run_view) = run_view {
        for granted in eligible_granted_computers(state, run_view, bot_view) {
            observe(granted, None);
        }
    }
    match (has_posix, has_windows) {
        (false, true) => neha_loop::tools::ShellTarget::PowerShell,
        (true, true) => neha_loop::tools::ShellTarget::Mixed,
        _ => neha_loop::tools::ShellTarget::Posix,
    }
}

/// Returns whether every Computer this Run may reach is an SSH Computer.
///
/// An SSH Computer keeps no managed process sessions (`process_*`), so a Run
/// that can reach only SSH Computers drops those tools from its offer instead
/// of advertising commands that will always refuse. A Run that can also reach
/// a Hosted or Local Computer (as its Home or via an eligible Computer Grant)
/// keeps the family.
#[must_use]
pub fn ssh_only_for_run(state: &State, run: Option<Id>, bot: Id) -> bool {
    ssh_only_for_run_view(state, run.and_then(|id| state.runs.get(&id)), bot)
}

/// Returns whether every Computer a caller-resolved Run may reach is an SSH
/// Computer.
#[must_use]
pub(crate) fn ssh_only_for_run_view(state: &State, run_view: Option<&RunView>, bot: Id) -> bool {
    let Some(bot_view) = state.bots.get(&bot) else {
        return false;
    };
    let home = run_view
        .map(|run_view| home_computer(run_view, bot_view))
        .unwrap_or(bot_view.computer);
    let is_ssh = |id: Id| {
        state
            .computers
            .get(&id)
            .is_some_and(|view| view.kind == "ssh")
    };
    if !is_ssh(home) {
        return false;
    }
    let Some(run_view) = run_view else {
        return true;
    };
    eligible_granted_computers(state, run_view, bot_view)
        .into_iter()
        .all(is_ssh)
}

/// Returns whether at least one Computer this Run may reach supports
/// `file_edit_window` (`edit_file` and `read_file` `offset`/`limit`).
///
/// In-process Hosted runtimes and SSH Computers always support it. A live
/// remote Local daemon or Hosted Worker must explicitly advertise
/// [`neha::computer::FILE_EDIT_WINDOW_CAPABILITY`]; if every reachable
/// Computer is an online older daemon that lacks it, the Run omits `edit_file`
/// and `read_file`'s window arguments from its offered tool schemas.
#[must_use]
pub fn file_edit_window_offered_for_run(
    state: &State,
    run: Option<Id>,
    bot: Id,
    links: Option<&dyn BotLinksPort>,
) -> bool {
    file_edit_window_offered_for_run_view(state, run.and_then(|id| state.runs.get(&id)), bot, links)
}

/// Returns whether at least one Computer a caller-resolved Run may reach
/// supports `file_edit_window`.
#[must_use]
pub(crate) fn file_edit_window_offered_for_run_view(
    state: &State,
    run_view: Option<&RunView>,
    bot: Id,
    links: Option<&dyn BotLinksPort>,
) -> bool {
    let Some(bot_view) = state.bots.get(&bot) else {
        return true;
    };
    let home = run_view
        .map(|run_view| home_computer(run_view, bot_view))
        .unwrap_or(bot_view.computer);
    let supports = |id: Id| -> bool {
        let Some(view) = state.computers.get(&id) else {
            return true;
        };
        match view.kind.as_str() {
            "ssh" => true,
            "hosted" => match links {
                Some(links) if links.hosted_workers() && links.online(id) => {
                    links.has_capability(id, neha::computer::FILE_EDIT_WINDOW_CAPABILITY)
                }
                _ => true,
            },
            "local" => match links {
                Some(links) if links.online(id) || links.channel_version(id).is_some() => {
                    links.has_capability(id, neha::computer::FILE_EDIT_WINDOW_CAPABILITY)
                }
                _ => true,
            },
            _ => true,
        }
    };
    if supports(home) {
        return true;
    }
    let Some(run_view) = run_view else {
        return false;
    };
    eligible_granted_computers(state, run_view, bot_view)
        .into_iter()
        .any(supports)
}

/// How a Run reaches one Computer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ComputerUseKind {
    /// The Bot's Home Computer, always available.
    Home,
    /// A Computer Grant, available only under the five conditions.
    Granted,
}

/// Why a Run may not use one Computer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ComputerUseError {
    /// The Run acts for someone other than the Bot's owner.
    NotBotOwner,
    /// No such Computer.
    NotFound,
    /// The Computer belongs to someone other than the acting User.
    NotComputerOwner,
    /// No grant names this `(Computer, Bot)` pair.
    NotGranted,
    /// A grant applies only in a solo owner container during an
    /// owner-trusted Run.
    RequiresPrivateAttendedChat,
    /// This version grants Local and SSH Computers only.
    NotGrantable,
}

impl ComputerUseError {
    /// The sentence a Model or a client reads.
    #[must_use]
    pub const fn message(self) -> &'static str {
        match self {
            Self::NotBotOwner => "only the Bot's owner may use its granted Computers",
            Self::NotFound => "that Computer does not exist",
            Self::NotComputerOwner => "the Computer belongs to someone else",
            Self::NotGranted => "this Bot has no grant for that Computer",
            Self::RequiresPrivateAttendedChat => {
                "a granted Computer applies only in the owner's own Chat, solo Group, or solo Board during an owner-watched Run or the owner's own clean Schedule Automation (never a Watcher, Webhook, or externally tainted Run)"
            }
            Self::NotGrantable => {
                "only a Local Computer or an SSH Computer can be granted to a Bot in this version"
            }
        }
    }
}

/// Returns how one Run reaches a target Computer, or why it may not.
pub fn resolve_run_computer_use(
    state: &State,
    run: &RunView,
    bot: &BotView,
    target: Id,
) -> Result<ComputerUseKind, ComputerUseError> {
    let home = home_computer(run, bot);
    if target == home {
        return Ok(ComputerUseKind::Home);
    }
    if run.acting != bot.owner {
        return Err(ComputerUseError::NotBotOwner);
    }
    let computer = state
        .computers
        .get(&target)
        .ok_or(ComputerUseError::NotFound)?;
    if computer.owner != run.acting {
        return Err(ComputerUseError::NotComputerOwner);
    }
    // A Local Computer fences its folders through its daemon; an SSH Computer
    // has no fence at all, so its approval card is the boundary instead. A
    // Hosted Computer is refused: a grant must never wake a billed Worker.
    if !matches!(computer.kind.as_str(), "local" | "ssh") {
        return Err(ComputerUseError::NotGrantable);
    }
    if !state.has_computer_grant(target, bot.id) {
        return Err(ComputerUseError::NotGranted);
    }
    // Cross-Computer access belongs only to a solo owner container (and for
    // Subagents, only owner-watched spawns onto an already-allowed Local grant).
    if !run_allows_granted_computer(state, run, bot, computer) {
        return Err(ComputerUseError::RequiresPrivateAttendedChat);
    }
    Ok(ComputerUseKind::Granted)
}

/// The Computer a Run acts on when no action names one.
#[must_use]
pub fn home_computer(run: &RunView, bot: &BotView) -> Id {
    run.computer.unwrap_or(bot.computer)
}

/// Returns the working directory a Run's Computer serves.
///
/// The directory the Run pinned when it started wins, so a mid-Run change to
/// the machine's workspace cannot move the path a prompt or approval card
/// names. The directory the live greeting reported comes next, and the
/// recorded Workspace last.
pub fn run_workspace(
    state: &State,
    run: &RunView,
    computer: Id,
    links: Option<&dyn BotLinksPort>,
) -> Option<String> {
    let view = state.computers.get(&computer)?;
    links
        .and_then(|links| {
            links
                .run_workspace(run.id, computer)
                .or_else(|| links.reported_workspace(computer))
        })
        .filter(|workspace| !workspace.trim().is_empty())
        .or_else(|| (!view.working_dir.trim().is_empty()).then(|| view.working_dir.clone()))
}

/// Returns why the acting User may not use a Computer's local MCP server.
///
/// The same conditions hold before a card is written, when an answered card
/// resumes, and at dispatch: the call is on the Run's Home Computer, the
/// owner is acting in an attended Run, the machine is not SSH, and its channel
/// is live and speaks the Computer MCP version.
#[must_use]
pub fn computer_mcp_refusal(
    state: &State,
    run: &RunView,
    bot: &BotView,
    acting: Id,
    source: Id,
    links: &dyn BotLinksPort,
) -> Option<String> {
    if source != home_computer(run, bot) {
        return Some("the Computer's local MCP server is no longer offered to this Run".to_owned());
    }
    if run.subagent.is_some() {
        return Some("a Subagent cannot use its Computer's local MCP tools".to_owned());
    }
    let Some(view) = state.computers.get(&source) else {
        return Some("the Computer is gone".to_owned());
    };
    if view.kind == "ssh" {
        return Some("an SSH Computer does not run Computer MCP servers".to_owned());
    }
    if view.owner != acting {
        return Some("only the Computer's owner may use its local MCP tools".to_owned());
    }
    // A Computer's local MCP servers belong to the machine's owner alone. A
    // shared Group or Board carries other people's Messages, so an injected
    // call there could reach the owner's tools without the owner's own
    // consent; such a container never offers or approves Computer MCP.
    if !neha_record::state::StateAccess::is_solo_owner_container(state, run.chat, acting) {
        return Some(
            "a Computer's local MCP tools are available only in the owner's private conversation"
                .to_owned(),
        );
    }
    if !owner_watched_for_computer_mcp(state, run, acting) {
        return Some("a Computer's local MCP tools require its owner watching this Run".to_owned());
    }
    if !links.online(source) {
        let status = view
            .update_status
            .or_else(|| links.computer_update_status(source));
        return Some(neha::computer::local_unavailable_refusal(
            &view.name, status,
        ));
    }
    // A live link negotiated the channel capabilities; a missing channel
    // version means the Computer went offline between the online check and
    // this read.
    if links.has_capability(source, neha::computer::COMPUTER_MCP_CAPABILITY) {
        None
    } else if links.channel_version(source).is_some() {
        Some(neha::computer::feature_unavailable_refusal(
            &view.name,
            neha::computer::ComputerFeature::ComputerMcp,
        ))
    } else {
        Some("the Computer's channel is not ready for local MCP tools".to_owned())
    }
}

/// The Computers a Run may name beside its Home Computer, in record order.
///
/// An empty answer is the ordinary single-Computer Run: its prompt and tools
/// stay exactly what they always were.
#[must_use]
pub fn eligible_granted_computers(state: &State, run: &RunView, bot: &BotView) -> Vec<Id> {
    if run.acting != bot.owner {
        return Vec::new();
    }
    let home = home_computer(run, bot);
    state
        .granted_computers(bot.id)
        .into_iter()
        .filter(|computer| {
            state.computers.get(computer).is_some_and(|view| {
                view.owner == run.acting
                    && view.id != home
                    && matches!(view.kind.as_str(), "local" | "ssh")
                    && run_allows_granted_computer(state, run, bot, view)
            })
        })
        .collect()
}

/// Whether this Run is allowed Local application-control tools
/// (`app_windows`, `app_observe`, `app_act`).
///
/// Interactive desktop control is offered only to non-Subagent Runs watched
/// by the machine owner.
#[must_use]
pub fn run_allows_app_control(state: &State, run: &RunView) -> bool {
    run.subagent.is_none() && state.attended_for_management(run)
}

/// The eligible granted Local Computers that currently offer application-control
/// tools (`app_windows`, `app_observe`, `app_act`) to this Run.
///
/// Subagents and unattended Runs never receive interactive desktop tools. A
/// Local Computer with a driver offers them even while an operating-system
/// permission is still missing, so the Model can reach the in-conversation
/// permission guide instead of never seeing the tools.
#[must_use]
pub fn eligible_granted_app_computers(
    state: &State,
    run: &RunView,
    bot: &BotView,
    links: &dyn BotLinksPort,
) -> Vec<Id> {
    if !run_allows_app_control(state, run) {
        return Vec::new();
    }
    eligible_granted_computers(state, run, bot)
        .into_iter()
        .filter(|computer| {
            state.computers.get(computer).is_some_and(|view| {
                view.kind == "local" && links.offers_apps(state, view, run.acting)
            })
        })
        .collect()
}

/// Returns whether this Run is offered Local application-control tools
/// (`app_windows`, `app_observe`, `app_act`), either on a Local Home Computer
/// or on an eligible granted Local Computer.
///
/// This is the single authority read by `screens_offered` (tool offering) and
/// `screen_tools_visible` (`neha:doc` `computer-use` guide visibility). Tool
/// availability follows the driver; a missing operating-system permission is
/// handled by the planner's `ComputerPermission` guide card.
#[must_use]
pub fn run_offers_app_tools(
    state: &State,
    run: &RunView,
    bot: &BotView,
    links: &dyn BotLinksPort,
) -> bool {
    if !run_allows_app_control(state, run) {
        return false;
    }
    let home = home_computer(run, bot);
    if state
        .computers
        .get(&home)
        .is_some_and(|view| view.kind == "local" && links.offers_apps(state, view, run.acting))
    {
        return true;
    }
    !eligible_granted_app_computers(state, run, bot, links).is_empty()
}

/// Resolves the target Computer for one tool call.
///
/// For non-app tools this delegates directly to [`resolve_tool_target`]. For
/// Local application tools (`app_windows`, `app_observe`, `app_act`, and
/// retired `app_*` calls), an explicit `computer` argument always resolves by
/// name or ID; when omitted on a non-Local Home Computer (Hosted or SSH), it
/// defaults to the sole eligible granted Local Computer with app control, or
/// returns a self-correcting error naming candidates when more than one is
/// available.
pub fn resolve_call_target(
    state: &State,
    run: &RunView,
    bot: &BotView,
    tool: &str,
    arguments: &serde_json::Value,
    links: &dyn BotLinksPort,
) -> Result<Id, String> {
    if !neha::tool::is_app_tool(tool) {
        return resolve_tool_target(state, run, bot, arguments);
    }
    let named = arguments
        .get("computer")
        .and_then(|value| value.as_str())
        .map(str::trim)
        .filter(|value| !value.is_empty());
    if named.is_some() {
        return resolve_named_computer(state, run, bot, named);
    }
    let home = home_computer(run, bot);
    if state
        .computers
        .get(&home)
        .is_some_and(|view| view.kind == "local")
    {
        return Ok(home);
    }
    let app_ready = eligible_granted_app_computers(state, run, bot, links);
    match app_ready.as_slice() {
        [only] => Ok(*only),
        [] => {
            // If exactly one granted Local Computer exists (e.g. currently
            // offline or lacking app-control permission), target it so Phase 1
            // and Phase 2 preflight report the specific refusal for that machine.
            let granted_locals: Vec<Id> = eligible_granted_computers(state, run, bot)
                .into_iter()
                .filter(|computer| {
                    state
                        .computers
                        .get(computer)
                        .is_some_and(|view| view.kind == "local")
                })
                .collect();
            if granted_locals.len() == 1 {
                Ok(granted_locals[0])
            } else {
                Ok(home)
            }
        }
        many => {
            let names: Vec<&str> = many
                .iter()
                .filter_map(|id| state.computers.get(id).map(|view| view.name.as_str()))
                .collect();
            Err(format!(
                "more than one Local Computer supports app control ({}); pass `computer` with \
                 the target Computer name or ID",
                names.join(", ")
            ))
        }
    }
}

/// Resolves the `computer` argument one tool call carries.
///
/// Absent names the Home Computer. A value may be an exact identifier or a
/// name that names exactly one Computer the Run may use.
pub fn resolve_tool_target(
    state: &State,
    run: &RunView,
    bot: &BotView,
    arguments: &serde_json::Value,
) -> Result<Id, String> {
    let home = home_computer(run, bot);
    let Some(named) = arguments
        .get("computer")
        .or_else(|| arguments.get("to_computer"))
        .and_then(|value| value.as_str())
    else {
        return Ok(home);
    };
    resolve_named_computer(state, run, bot, Some(named))
}

/// Resolves one optional Computer name or id.
///
/// Absent or empty names the Home Computer. A name must name exactly one
/// Computer among the Home and granted ones.
pub fn resolve_named_computer(
    state: &State,
    run: &RunView,
    bot: &BotView,
    named: Option<&str>,
) -> Result<Id, String> {
    let home = home_computer(run, bot);
    let Some(named) = named else {
        return Ok(home);
    };
    let named = named.trim();
    if named.is_empty() {
        return Ok(home);
    }
    let target = if let Ok(id) = named.parse::<Id>() {
        id
    } else {
        let mut matches: Vec<Id> = std::iter::once(home)
            .chain(eligible_granted_computers(state, run, bot))
            .filter(|computer| {
                state
                    .computers
                    .get(computer)
                    .is_some_and(|view| view.name.eq_ignore_ascii_case(named))
            })
            .collect();
        match matches.len() {
            0 => {
                // A Computer the acting User owns may exist but be outside
                // this Run's grant rules. Name the real refusal and a
                // concrete path instead of claiming it does not exist, while
                // forbidding the Model from substituting the Home Computer.
                // Another User's Computer is never revealed by name.
                let mut own: Vec<Id> = state
                    .computers
                    .values()
                    .filter(|view| {
                        view.owner == run.acting && view.name.eq_ignore_ascii_case(named)
                    })
                    .map(|view| view.id)
                    .collect();
                match own.len() {
                    0 => return Err(unknown_computer_message(state, run, bot, named)),
                    1 => {
                        let target = own.remove(0);
                        return match resolve_run_computer_use(state, run, bot, target) {
                            Ok(_) => Ok(target),
                            Err(error) => {
                                Err(computer_use_error_message(state, run, bot, target, error))
                            }
                        };
                    }
                    _ => {
                        return Err(format!(
                            "more than one Computer is named {named:?}; pass its exact ID"
                        ));
                    }
                }
            }
            1 => matches.remove(0),
            _ => {
                return Err(format!(
                    "more than one Computer is named {named:?}; pass its exact ID"
                ));
            }
        }
    };
    resolve_run_computer_use(state, run, bot, target)
        .map_err(|error| computer_use_error_message(state, run, bot, target, error))?;
    Ok(target)
}

/// Returns the Model-facing refusal for a name no Computer available to this
/// Run answers to. It forbids substituting the Home Computer without
/// confirming whether another User's Computer exists.
fn unknown_computer_message(state: &State, run: &RunView, bot: &BotView, named: &str) -> String {
    let home = home_computer(run, bot);
    match state
        .computers
        .get(&home)
        .filter(|view| view.kind == "hosted" || view.owner == run.acting)
        .map(|view| view.name.as_str())
    {
        Some(home_name) => format!(
            "there is no Computer named {named:?} available to this Run; do not substitute the Bot's Home Computer {home_name:?} for it without asking the User"
        ),
        None => format!(
            "there is no Computer named {named:?} available to this Run; do not substitute another Computer for it without asking the User"
        ),
    }
}

/// Returns the Model-facing refusal for an unavailable Computer. It forbids
/// substituting the Home Computer and gives the real reason plus a
/// grant-or-move path so the caller can recover without pretending to act on
/// the target.
fn computer_use_error_message(
    state: &State,
    run: &RunView,
    bot: &BotView,
    target: Id,
    error: ComputerUseError,
) -> String {
    let home = home_computer(run, bot);
    let home_name = state
        .computers
        .get(&home)
        .filter(|view| view.kind == "hosted" || view.owner == run.acting)
        .map(|view| view.name.as_str());
    let target_name = state
        .computers
        .get(&target)
        .filter(|view| view.owner == run.acting)
        .map(|view| view.name.as_str());
    let target_label = |fallback: &str| match target_name {
        Some(name) => format!("{name:?}"),
        None => fallback.to_owned(),
    };
    let forbid_substitution = |subject: &str| match home_name {
        Some(home_name) => {
            format!("Do not substitute the Bot's Home Computer {home_name:?} for {subject}")
        }
        None => format!("Do not substitute another Computer for {subject}"),
    };
    match error {
        ComputerUseError::NotFound => format!(
            "{}. {} without asking the User",
            error.message(),
            forbid_substitution("it")
        ),
        ComputerUseError::NotBotOwner => {
            let subject = target_label("the requested Computer");
            format!(
                "{}. {}; use a Bot you own to act on a Computer you own, or ask the Bot's owner to run this from their own Chat",
                error.message(),
                forbid_substitution(&subject)
            )
        }
        ComputerUseError::NotComputerOwner => format!(
            "{}. {}; ask the User to pick a Computer they own",
            error.message(),
            forbid_substitution("it")
        ),
        ComputerUseError::NotGranted => {
            let subject = target_label("that Computer");
            let reason = match target_name {
                Some(name) => format!("this Bot has no grant for {name:?}"),
                None => error.message().to_owned(),
            };
            format!(
                "{reason}. {}; tell the User to grant {subject} to this Bot or move this Bot there",
                forbid_substitution(&subject)
            )
        }
        ComputerUseError::RequiresPrivateAttendedChat => {
            let subject = target_label("the requested Computer");
            format!(
                "{}. {}; report this to the User and suggest using a clean Schedule in their own Chat or moving a dedicated Bot onto {subject}",
                error.message(),
                forbid_substitution(&subject)
            )
        }
        ComputerUseError::NotGrantable => {
            let subject = target_label("the requested Computer");
            format!(
                "{}. {}; tell the User that the Bot must move to it to act there",
                error.message(),
                forbid_substitution(&subject)
            )
        }
    }
}

/// Returns whether a Run read content from outside the Space's own machines.
///
/// Reading a Space Hosted or Local Computer, including a Computer MCP answer
/// from one of them, never makes the Run external: the owner granted those
/// machines to the Bot and their own work stays low-friction. Only a Space MCP
/// answer, an open-web read, a Library Page, an `externalRead` script, an SSH
/// host, a Watcher or ProcessEvent input, or a Subagent that read one of these
/// makes the Run external. This is the same authority the Run's durable
/// external taint and Auto review read.
#[must_use]
pub fn tainted_outside_computer(state: &State, run: &RunView) -> bool {
    tainted_outside_computer_with_cold(state, run, None)
}

/// Like [`tainted_outside_computer`], using cold-history evidence resolved from
/// the projection so evicted clean child deliveries do not false-positive and
/// evicted tainted parents or prior Subagent turns still fail closed.
#[must_use]
pub fn tainted_outside_computer_with_cold(
    state: &State,
    run: &RunView,
    resolved: Option<&ResolvedOutsideTaint>,
) -> bool {
    if resolved.is_some_and(|evidence| evidence.tainted) {
        return true;
    }
    let Some(view) = state.runs.get(&run.id) else {
        return false;
    };
    // A process wake from an untrusted or legacy origin (`external_taint != Some(false)`)
    // fails closed to external. A clean solo space-owned wake (`Some(false)`)
    // starts external-clean and becomes external only if a later action reads
    // outside the Space's own machines.
    if view.origin == RunOrigin::ProcessEvent && view.external_taint != Some(false) {
        return true;
    }
    // A Home action records no target, so an action without one belongs to the
    // Run's Home Computer; a record written before Grants existed has no target
    // on any action and every one of them is the Home Computer's.
    let home = state
        .bots
        .get(&run.bot)
        .map(|bot| run.computer.unwrap_or(bot.computer));
    // A Subagent continuation turn replays the private history of the earlier
    // turns in its prompt, and every Subagent Run receives its delegated
    // prompt from its parent Run. Either an unproven prior turn or a tainted
    // parent makes this Run's input external even when it calls no new tool.
    if let Some(subagent) = view.subagent {
        if let Some(parent_id) = view.subagent_parent {
            match state.runs.get(&parent_id) {
                Some(parent) => {
                    if parent.id != view.id
                        && parent.subagent.is_none()
                        && (crate::run::auto_review::parent_hot_external_taint(state, parent_id).0
                            || tainted_outside_computer_with_cold(state, parent, resolved))
                    {
                        return true;
                    }
                }
                None => {
                    // An evicted parent Run cannot prove itself clean from Hot
                    // state alone; fail closed unless the projection explicitly
                    // proved `external_taint == Some(false)`.
                    if !resolved
                        .is_some_and(|evidence| evidence.clean_cold_runs.contains(&parent_id))
                    {
                        return true;
                    }
                }
            }
        }
        if state.runs.values().any(|prior| {
            prior.id != view.id
                && prior.subagent == Some(subagent)
                && prior.chat == view.chat
                && prior.bot == view.bot
                && prior.acting == view.acting
                && prior.seq < view.seq
                && prior.external_taint != Some(false)
        }) {
            return true;
        }
    }
    let action_tainted = view
        .actions
        .iter()
        .filter(|action| action.finished)
        .any(|action| {
            // A skill script declared `externalRead` fetched content from outside
            // every Computer even though it ran as an own-Computer action.
            if neha_record::state::taint::skill_script_external_read(
                state,
                action.skill,
                action.script.as_deref(),
                action.script_sha256.as_deref(),
            ) {
                return true;
            }
            if neha_record::state::taint::external_read_taints(
                state,
                &action.tool,
                action.server,
                action.computer,
                home,
            ) {
                return true;
            }
            // A Library Page read is external text even though it reaches no
            // Computer; a Thread read or a refused Page read carries no body.
            if action.status == neha::record::ActionStatus::Succeeded
                && crate::run::auto_review::reads_library_page(&action.tool, &action.arguments)
            {
                return true;
            }
            // A transfer brings its source's content across. Only a source that
            // is not one of the Space's Hosted or Local machines is external.
            if action.tool == "transfer_file" {
                let named = action
                    .arguments
                    .get("from_computer")
                    .and_then(|value| value.as_str());
                let recorded = resolved
                    .and_then(|evidence| evidence.transfer_approvals.get(&action.id).copied());
                return neha_record::state::taint::transfer_source_external_with_recorded(
                    state, recorded, named, home,
                );
            }
            false
        });
    if action_tainted {
        return true;
    }
    // A Watcher's quiet check answers with command output the Run reads as
    // its trigger; no Action records it, so the scan above cannot see it.
    if crate::run::auto_review::watcher_trigger(view) {
        return true;
    }
    state.run_replies(run.id).iter().any(|reply| {
        // A consumed delivery is text the child produced. Only a child known
        // clean leaves the target alone; a child that left Hot cannot prove
        // itself clean unless its durable projection row proved
        // `external_taint == Some(false)`, so unresolved cold deliveries still
        // fail closed.
        let delivered = reply
            .consumed_deliveries
            .iter()
            .any(|child| match state.runs.get(child) {
                Some(child) => child.external_taint != Some(false),
                None => !resolved.is_some_and(|evidence| evidence.clean_cold_runs.contains(child)),
            });
        // A detail read carries the child's durable flag. A plain list and a
        // definite refusal carry no external text, so they stay clean.
        let read = reply.calls.iter().any(|call| {
            call.server.is_none()
                && call.tool == neha_loop::tools::SUBAGENT_LIST
                && call
                    .arguments
                    .get("subagent")
                    .is_some_and(|subagent| !subagent.is_null())
                && state
                    .subagent_answers
                    .get(&(run.id, reply.step, call.call.clone()))
                    .and_then(|answer| {
                        crate::run::auto_review::subagent_detail_external_taint(answer)
                    })
                    == Some(true)
        });
        delivered || read
    })
}

/// The earlier turns and parent evidence of one Subagent whose history may be
/// cold.
struct SubagentHistory {
    chat: Id,
    bot: Id,
    acting: Id,
    subagent: Id,
    before: neha::seq::Seq,
    known: std::collections::HashMap<Id, Option<bool>>,
    hot_tainted: bool,
    cold_flags: Vec<Id>,
}

/// Evidence a synchronous Hot scan cannot decide without querying cold Run rows
/// from the projection.
pub struct ColdOutsideTaint {
    subagent: Option<SubagentHistory>,
    cold_deliveries: Vec<Id>,
    transfer_runs: Vec<Id>,
}

/// Cold-history taint evidence resolved from the projection for one Run.
#[derive(Clone, Debug, Default)]
pub struct ResolvedOutsideTaint {
    /// Whether cold Subagent history (parent or earlier turns) or any missing /
    /// externally tainted cold delivery already proved the Run tainted.
    pub tainted: bool,
    /// Evicted Run IDs (Subagent parent or consumed child deliveries) whose
    /// durable projection row explicitly proved `external_taint == Some(false)`.
    clean_cold_runs: std::collections::HashSet<Id>,
    /// SQL-resolved `transfer_from` sources keyed by `action_id` for `transfer_file`
    /// actions whose Approval card left Hot `state.approvals`.
    transfer_approvals: std::collections::HashMap<Id, Option<Id>>,
}

/// Captures the cold external-taint evidence (Subagent parent/earlier turns,
/// evicted `consumed_deliveries`, and `transfer_file` Approval runs) of one Run
/// without cloning the whole State.
///
/// Returns `None` when the Run is not a Subagent, every consumed delivery is
/// still resident in Hot `state.runs`, and no `transfer_file` action needs an
/// evicted Approval lookup, avoiding any database round trip on the common path.
pub fn cold_outside_taint(state: &State, run: &RunView) -> Option<ColdOutsideTaint> {
    let subagent = subagent_history_external(state, run);
    let mut cold_deliveries = Vec::new();
    let mut transfer_runs = Vec::new();
    let mut collect_cold_deliveries = |run_id: Id| {
        for reply in state.run_replies(run_id) {
            for child in &reply.consumed_deliveries {
                if !state.runs.contains_key(child) && !cold_deliveries.contains(child) {
                    cold_deliveries.push(*child);
                }
            }
        }
    };
    let mut collect_transfer_run = |run_view: &RunView| {
        let needs_lookup = run_view
            .actions
            .iter()
            .any(|action| action.tool == "transfer_file");
        if needs_lookup && !transfer_runs.contains(&run_view.id) {
            transfer_runs.push(run_view.id);
        }
    };
    collect_cold_deliveries(run.id);
    if let Some(view) = state.runs.get(&run.id) {
        collect_transfer_run(view);
    }
    if run.subagent.is_some()
        && let Some(parent_id) = run.subagent_parent
        && let Some(parent) = state.runs.get(&parent_id)
        && parent.id != run.id
        && parent.subagent.is_none()
    {
        collect_cold_deliveries(parent.id);
        collect_transfer_run(parent);
    }
    if subagent.is_none() && cold_deliveries.is_empty() && transfer_runs.is_empty() {
        return None;
    }
    Some(ColdOutsideTaint {
        subagent,
        cold_deliveries,
        transfer_runs,
    })
}

/// Captures the identity and Hot evidence of a Subagent's parent Run and
/// earlier turns at the external level.
///
/// The approval boundary asks this question: a parent that only read its own
/// machine left no external content, while a parent that read outside taints
/// its child before the child's next Local mutation.
fn subagent_history_external(state: &State, run: &RunView) -> Option<SubagentHistory> {
    let subagent = run.subagent?;
    let mut known = std::collections::HashMap::new();
    let mut hot_tainted = false;
    let mut cold_flags = Vec::new();
    if let Some(parent_id) = run.subagent_parent {
        let (parent_tainted, parent_cold) =
            crate::run::auto_review::parent_hot_external_taint(state, parent_id);
        hot_tainted |= parent_tainted;
        cold_flags.extend(parent_cold);
    }
    for prior in state.runs.values().filter(|other| {
        other.id != run.id
            && other.subagent == Some(subagent)
            && other.chat == run.chat
            && other.bot == run.bot
            && other.acting == run.acting
            && other.seq < run.seq
    }) {
        known.insert(prior.id, prior.external_taint);
        hot_tainted |= prior.external_taint != Some(false);
    }
    Some(SubagentHistory {
        chat: run.chat,
        bot: run.bot,
        acting: run.acting,
        subagent,
        before: run.seq,
        known,
        hot_tainted,
        cold_flags,
    })
}

/// Resolves cold Subagent history and evicted consumed deliveries from the
/// projection in one bounded pass.
///
/// Any missing row, legacy `tainted == None`, or query failure fails closed to
/// `tainted = true`. Only evicted deliveries explicitly proven `Some(false)`
/// are admitted as clean.
pub async fn resolve_outside_taint(
    reader: &neha_record::store::StoreReader,
    evidence: &ColdOutsideTaint,
) -> ResolvedOutsideTaint {
    if evidence
        .subagent
        .as_ref()
        .is_some_and(|history| history.hot_tainted)
    {
        return ResolvedOutsideTaint {
            tainted: true,
            ..Default::default()
        };
    }

    let mut transfer_approvals = std::collections::HashMap::new();
    for &run_id in &evidence.transfer_runs {
        let Ok(approvals) = reader.approvals_for_run(run_id).await else {
            return ResolvedOutsideTaint {
                tainted: true,
                ..Default::default()
            };
        };
        for approval in approvals {
            transfer_approvals.insert(approval.action, approval.transfer_from);
        }
    }

    let mut all_cold_flags = Vec::new();
    if let Some(history) = &evidence.subagent {
        for id in &history.cold_flags {
            if !all_cold_flags.contains(id) {
                all_cold_flags.push(*id);
            }
        }
    }
    for id in &evidence.cold_deliveries {
        if !all_cold_flags.contains(id) {
            all_cold_flags.push(*id);
        }
    }

    let mut clean_cold_runs = std::collections::HashSet::new();
    if !all_cold_flags.is_empty() {
        let Ok(batch) = reader.runs_by_ids(&all_cold_flags).await else {
            return ResolvedOutsideTaint {
                tainted: true,
                clean_cold_runs,
                transfer_approvals,
            };
        };
        let mut flags = std::collections::HashMap::new();
        for snapshot in batch.runs {
            flags.insert(snapshot.run.id, snapshot.run.external_taint);
        }
        if all_cold_flags
            .iter()
            .any(|id| flags.get(id).copied().flatten() != Some(false))
        {
            return ResolvedOutsideTaint {
                tainted: true,
                clean_cold_runs,
                transfer_approvals,
            };
        }
        clean_cold_runs.extend(all_cold_flags.iter().copied());
    }

    if let Some(history) = &evidence.subagent
        && subagent_prior_turns_tainted(reader, history).await
    {
        return ResolvedOutsideTaint {
            tainted: true,
            clean_cold_runs: std::collections::HashSet::new(),
            transfer_approvals,
        };
    }

    ResolvedOutsideTaint {
        tainted: false,
        clean_cold_runs,
        transfer_approvals,
    }
}

/// Resolves whether a Subagent's earlier turns are proven clean in the record.
///
/// Any prior turn the record no longer returns fails closed; a query failure is
/// treated the same way.
async fn subagent_prior_turns_tainted(
    reader: &neha_record::store::StoreReader,
    history: &SubagentHistory,
) -> bool {
    let query = neha_record::store::read::SubagentQuery {
        chat: Some(history.chat),
        bot: Some(history.bot),
        acting: Some(history.acting),
        subagent: Some(history.subagent),
        thread: None,
        limit: None,
        active_only: false,
    };
    let Ok(batch) = reader.subagent_runs(query).await else {
        return true;
    };
    let mut returned = std::collections::HashSet::new();
    for prior in batch.runs.iter().filter(|prior| prior.seq < history.before) {
        returned.insert(prior.id);
        let flag = history
            .known
            .get(&prior.id)
            .copied()
            .flatten()
            .or(prior.external_taint);
        if flag != Some(false) {
            return true;
        }
    }
    history.known.keys().any(|id| !returned.contains(id))
}

/// Whether one tool name runs as a Computer action.
///
/// A Record tool (`list_computers`, memory, plan, Vault, a Question) reaches no
/// Computer and cannot taint one, even though its Event names no target.
#[must_use]
pub fn is_computer_action_tool(tool: &str) -> bool {
    matches!(
        tool,
        "shell"
            | "read_file"
            | "write_file"
            | "edit_file"
            | "list_files"
            | "run_skill_script"
            | "screenshot"
            | "screen_act"
            | "browser_navigate"
            | "browser_snapshot"
            | "browser_act"
            | "transfer_file"
            | "process_start"
            | "process_read"
            | "process_write"
            | "process_stop"
            | "process_list"
    ) || tool.starts_with("app_")
}

#[cfg(test)]
mod tests;
