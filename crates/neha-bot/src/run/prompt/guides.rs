use neha::id::Id;

use crate::ports::BotLinksPort;
use neha_record::state::{RunView, State};

use super::*;

/// The recorded contexts that decide which built-in guides a Run may read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GuideScene {
    pub threaded: bool,
    pub manages_space: bool,
    pub subagent: bool,
    pub ssh: bool,
    /// Whether this Run is offered Local application tools (`computer-use`).
    pub screen_tools: bool,
    /// Whether this Run is offered Hosted browser or screen tools (`hosted-browser`).
    pub hosted_browser: bool,
    /// Whether the Run works the acting User's own 1:1 Chat with this Bot on
    /// an attended, non-quiet, human-initiated Run.
    ///
    /// Only that private Chat may prepare a Bot template or save a Skill, so
    /// those references are advertised there and nowhere else; an unattended or
    /// quiet Run in the same Chat cannot call either tool.
    pub owner_chat: bool,
    /// Whether the acting User opted into the `interactive_widgets`
    /// experimental feature (`visual-page`).
    pub interactive_widgets: bool,
}

/// Reads the run's context to decide which guides its index may advertise.
#[allow(clippy::too_many_arguments)]
pub fn guide_scene(
    state: &State,
    bot: Id,
    acting: Id,
    run: Option<Id>,
    chat: Option<Id>,
    screen_tools: bool,
    hosted_browser: bool,
    interactive_widgets: bool,
) -> GuideScene {
    guide_scene_for_run_view(
        state,
        bot,
        acting,
        run.and_then(|run| state.runs.get(&run)),
        chat,
        screen_tools,
        hosted_browser,
        interactive_widgets,
    )
}

/// Reads the context of a caller-resolved Run to decide which guides its index
/// may advertise.
#[allow(clippy::too_many_arguments)]
pub(super) fn guide_scene_for_run_view(
    state: &State,
    bot: Id,
    acting: Id,
    run: Option<&RunView>,
    chat: Option<Id>,
    screen_tools: bool,
    hosted_browser: bool,
    interactive_widgets: bool,
) -> GuideScene {
    let home = run
        .and_then(|run| run.computer)
        .or_else(|| state.bots.get(&bot).map(|bot| bot.computer));
    GuideScene {
        threaded: chat.is_some_and(|chat| {
            neha_record::state::StateAccess::is_threaded_container(state, chat)
        }),
        manages_space: state.manages_space(bot, acting),
        subagent: run.is_some_and(|run| run.subagent.is_some()),
        ssh: home
            .and_then(|home| state.computers.get(&home))
            .is_some_and(|computer| computer.kind == "ssh"),
        screen_tools,
        hosted_browser,
        owner_chat: run.is_some_and(|run| {
            run.bot == bot
                && run.acting == acting
                && chat == Some(run.chat)
                && run.origin == neha::record::RunOrigin::User
                && run.origin_attended
                && !run.quiet
                && run.subagent.is_none()
        }) && state
            .bots
            .get(&bot)
            .is_some_and(|view| view.owner == acting)
            && chat.is_some_and(|chat| {
                state
                    .chats
                    .get(&chat)
                    .is_some_and(|chat| chat.owner == acting && chat.bot == bot)
            }),
        interactive_widgets,
    }
}

/// Whether this Run is offered the current Local application tools
/// (`app_windows`, `app_observe`, `app_act`) that the `computer-use` guide
/// documents.
///
/// The Skills index and the `skill` tool both call this authority. A Local
/// Computer that only speaks the legacy tool family, or a Hosted Computer
/// that offers screen/browser tools instead, does not advertise Local app
/// guidance it cannot follow.
pub fn screen_tools_visible(state: &State, bot: Id, run: Id, links: &dyn BotLinksPort) -> bool {
    let Some(run) = state.runs.get(&run) else {
        return false;
    };
    let Some(bot) = state.bots.get(&bot) else {
        return false;
    };
    crate::computer_access::run_offers_app_tools(state, run, bot, links)
}

/// Whether this scene may read one named reference of one built-in guide.
///
/// The one authority for what the Skills index advertises and what the
/// `skill` tool answers: a hidden reference is absent from both.
pub(super) fn reference_visible(
    scene: GuideScene,
    guide: &neha::guides::Guide,
    reference: &neha::guides::GuideReference,
) -> bool {
    match (guide.name, reference.name) {
        // Every non-Subagent may read which Computer to pick and how to pair.
        ("neha:doc", "computers") => !scene.subagent,
        // An SSH host has no `neha` CLI, so only a Group, management Run, or
        // owner 1:1 Chat (where `containers` tools are open) needs the
        // collaboration and Task-promotion rules.
        ("neha:doc", "collaboration") => {
            !scene.ssh
                || (!scene.subagent && (scene.threaded || scene.manages_space || scene.owner_chat))
        }
        // Only the acting User's Primary Bot is offered the Space tools.
        ("neha:doc", "primary-bot") => !scene.subagent && scene.manages_space,
        // Desktop operation guidance is shown only to a non-Subagent Run
        // offered Local application tools (Home Local or granted Local).
        ("neha:doc", "computer-use") => scene.screen_tools && !scene.subagent,
        // Hosted browser/screen guidance is shown only to a non-SSH Run
        // offered Hosted browser or screen tools.
        ("neha:doc", "hosted-browser") => scene.hosted_browser && !scene.subagent && !scene.ssh,
        // Only a non-Primary Bot's owner in its own 1:1 Chat may package a
        // template; a Subagent or a Group run never sees the guide.
        ("neha:doc", "template") => {
            scene.owner_chat && !scene.threaded && !scene.manages_space && !scene.subagent
        }
        // Saving a Skill is allowed for the acting User's own 1:1 Chat with
        // the Bot, including the Primary Bot. A Group, Board, or Subagent
        // never saves one, and a Run that read outside content still reads
        // the guide: the save itself decides whether to ask for confirmation.
        ("neha:doc", "skill-authoring") => scene.owner_chat && !scene.threaded && !scene.subagent,
        // Interactive inline views are offered to non-Subagent Runs only when
        // the acting User opted into `interactive_widgets`.
        ("neha:doc", "visual-page") => !scene.subagent && scene.interactive_widgets,
        _ => false,
    }
}

/// The references of one built-in guide this scene may read, in guide order.
pub fn visible_references(
    scene: GuideScene,
    guide: &neha::guides::Guide,
) -> Vec<&'static neha::guides::GuideReference> {
    guide
        .references
        .iter()
        .filter(|reference| reference_visible(scene, guide, reference))
        .collect()
}

/// The built-in guides this scene exposes, in index order.
///
/// `neha:doc` is the single Skills entry point, so it is visible when at least
/// one of its references is; a Run never sees an index with nothing to load.
pub fn guides_for(scene: GuideScene) -> Vec<&'static neha::guides::Guide> {
    if visible_references(scene, &neha::guides::DOC).is_empty() {
        Vec::new()
    } else {
        vec![&neha::guides::DOC]
    }
}

/// Whether this Run may load one named built-in guide or reference.
///
/// A guide name answers whether at least one of its references is visible; a
/// reference name answers whether that reference is visible. The `skill` tool
/// uses this same authority to decide what it may return.
#[allow(clippy::too_many_arguments)]
pub fn guide_visible(
    state: &State,
    bot: Id,
    acting: Id,
    run: Option<Id>,
    chat: Option<Id>,
    screen_tools: bool,
    hosted_browser: bool,
    interactive_widgets: bool,
    name: &str,
) -> bool {
    let scene = guide_scene(
        state,
        bot,
        acting,
        run,
        chat,
        screen_tools,
        hosted_browser,
        interactive_widgets,
    );
    if let Some(guide) = neha::guides::get(name) {
        return !visible_references(scene, guide).is_empty();
    }
    neha::guides::GUIDES.iter().any(|guide| {
        visible_references(scene, guide)
            .iter()
            .any(|reference| reference.name == name)
    })
}

/// The characters the Skills index may spend on descriptions when the caller
/// names no Model window.
///
/// It is the historical budget, kept so a caller without a Model offers the
/// same index it offered before the budget existed.
pub(super) const DEFAULT_SKILL_INDEX_CHARS: usize = 8_000;

/// The characters the Skills index may spend on descriptions for a window of
/// `context_window` tokens.
///
/// A Model's window is measured in tokens while the index is measured in
/// characters, so the two are converted here, in one place: four characters
/// approximate one token, and the index may claim 2% of the window, which is
/// `context_window * 2 / 25` characters. A window of `0` means the caller
/// knows no Model, and the historical budget applies. The cap keeps a large
/// window from making every request pay for an arbitrarily long index; a tiny
/// window degrades the index toward names only.
pub(super) fn skill_index_chars(context_window: u32) -> usize {
    if context_window == 0 {
        return DEFAULT_SKILL_INDEX_CHARS;
    }
    let budget = u64::try_from(DEFAULT_SKILL_INDEX_CHARS).unwrap_or(u64::MAX);
    usize::try_from((u64::from(context_window) * 2 / 25).min(budget))
        .unwrap_or(DEFAULT_SKILL_INDEX_CHARS)
}

/// The one line the Skills index adds when the description budget ran out.
///
/// It says the name-only entries are still loadable, so a short entry never
/// reads as an unavailable skill.
pub(super) const SKILL_NAME_ONLY_HINT: &str = "The skills listed by name alone above are still available: call `skill` with one of those names to read it.\n";

/// Returns the tools a Bot may call, and the skills it may load.
///
/// A skill's name and description enter the Bot's context; its body enters
/// only when the Bot loads the skill. A Run without user skills, the built-in
/// Office Skill, or visible built-in guides is offered no skill tool.
///
/// The caller knows no Model window here, so the description index keeps its
/// historical budget.
#[allow(clippy::too_many_arguments)]
pub fn run_tools_and_skills(
    state: neha_record::state::StateRef<'_>,
    bot: Id,
    acting: Id,
    instructions_only: bool,
    solo_local: bool,
    screens: crate::run::ScreenOffer,
    run: Option<Id>,
    chat: Option<Id>,
    links: Option<&dyn BotLinksPort>,
) -> (Vec<neha_loop::ToolSpec>, String) {
    run_tools_and_skills_with_budget(
        state,
        bot,
        acting,
        instructions_only,
        solo_local,
        screens,
        run,
        chat,
        links,
        0,
        false,
    )
}

/// Returns the tools a Bot may call, and the skills it may load, budgeting the
/// Skills index for a Model with `context_window` tokens.
///
/// Descriptions are the expensive part of the index, so a smaller window keeps
/// every skill's name — the name is what the `skill` tool needs — while the
/// entries past the budget lose their description. A description is never
/// truncated: a half sentence reads as a complete one and would mislead the
/// Model about what the skill does. Guides and the Space-management, Local, and
/// Automation anchors are fixed instruction text, not a catalog that grows with
/// the Bot's library, so they never count against the budget and never degrade.
#[allow(clippy::too_many_arguments)]
pub fn run_tools_and_skills_with_budget(
    state: neha_record::state::StateRef<'_>,
    bot: Id,
    acting: Id,
    instructions_only: bool,
    solo_local: bool,
    screens: crate::run::ScreenOffer,
    run: Option<Id>,
    chat: Option<Id>,
    links: Option<&dyn BotLinksPort>,
    context_window: u32,
    interactive_widgets: bool,
) -> (Vec<neha_loop::ToolSpec>, String) {
    let run_view = run.and_then(|run| {
        state
            .read()
            .ok()
            .and_then(|state| state.runs.get(&run).cloned())
    });
    run_tools_and_skills_with_budget_for_run_view(
        state,
        bot,
        acting,
        instructions_only,
        solo_local,
        screens,
        run_view.as_ref(),
        chat,
        links,
        context_window,
        interactive_widgets,
    )
}

/// Returns the tools a Bot may call and the skills it may load, using a
/// caller-resolved Run view so an evicted terminal Run keeps its recorded
/// Subagent, owner-Chat, and Computer context.
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_tools_and_skills_with_budget_for_run_view(
    state: neha_record::state::StateRef<'_>,
    bot: Id,
    acting: Id,
    instructions_only: bool,
    solo_local: bool,
    screens: crate::run::ScreenOffer,
    run: Option<&RunView>,
    chat: Option<Id>,
    links: Option<&dyn BotLinksPort>,
    context_window: u32,
    interactive_widgets: bool,
) -> (Vec<neha_loop::ToolSpec>, String) {
    let max_skill_chars = skill_index_chars(context_window);
    let manages_space = state
        .read()
        .map(|state| state.manages_space(bot, acting))
        .unwrap_or(false);
    let (skills, subagent) = state
        .read()
        .map(|state| {
            let mut skills = state
                .skills_of(bot)
                .into_iter()
                .map(|skill| {
                    (
                        skill.name.clone(),
                        skill.description.clone(),
                        !skill.scripts.is_empty(),
                    )
                })
                .collect::<Vec<_>>();
            // The read-only built-in Office Skill is visible before the User
            // installs the package and stays visible unless a disabled
            // package or an enabled same-name Skill hides it.
            if state.offers_implicit_office_skill(bot)
                && let Some(package) = neha::builtin_plugins::find("office")
            {
                skills.push((
                    package.name.to_owned(),
                    package.description.to_owned(),
                    false,
                ));
            }
            let subagent = run.is_some_and(|view| view.subagent.is_some());
            (skills, subagent)
        })
        .unwrap_or_default();
    // The `computer-use` guide documents the current Local application tools;
    // `hosted-browser` documents Hosted browser and screen tools.
    let screen_tools = screens.has_app_tools();
    let hosted_browser = screens.has_hosted_surface();
    let (guides, tracked_work_pointer) = state
        .read()
        .map(|state| {
            let scene = guide_scene_for_run_view(
                &state,
                bot,
                acting,
                run,
                chat,
                screen_tools,
                hosted_browser,
                interactive_widgets,
            );
            let tracked_work =
                scene.owner_chat && !scene.threaded && !scene.manages_space && !scene.subagent;
            (guides_for(scene), tracked_work)
        })
        .unwrap_or_default();
    let (shell_target, ssh_only, file_edit_window) = state
        .read()
        .map(|state| {
            (
                crate::computer_access::shell_target_for_run_view(&state, run, bot, links),
                crate::computer_access::ssh_only_for_run_view(&state, run, bot),
                crate::computer_access::file_edit_window_offered_for_run_view(
                    &state, run, bot, links,
                ),
            )
        })
        .unwrap_or((neha_loop::tools::ShellTarget::Posix, false, true));
    // The Space-management tools are not offered statically: a Primary Bot
    // loads them on demand through `load_tools` (see `discover_tools`).
    let mut tools = neha_loop::tools::specs_for(shell_target);
    if !file_edit_window {
        neha_loop::tools::strip_file_edit_window_tools(&mut tools);
    }
    if screens.hosted_images {
        tools.extend(neha_loop::tools::screen_specs());
    }
    if screens.hosted_browser {
        tools.extend(neha_loop::tools::browser_specs());
    }
    if screens.app_tools {
        tools.extend(neha_loop::tools::app_specs());
    }
    if screens.takeover {
        tools.push(neha_loop::tools::control_request_spec());
    }
    let has_scripts = skills.iter().any(|(_, _, scripts)| *scripts);
    tools.retain(|tool| match tool.name.as_str() {
        neha_loop::tools::SKILL => !skills.is_empty() || !guides.is_empty(),
        neha_loop::tools::RUN_SKILL_SCRIPT => has_scripts && !instructions_only,
        neha_loop::tools::PRESENT_WIDGET => interactive_widgets && !subagent,
        name if ssh_only && neha_loop::tools::PROCESS_NAMES.contains(&name) => false,
        _ => true,
    });
    if skills.is_empty() && guides.is_empty() && !manages_space && subagent {
        return (tools, String::new());
    }
    let mut text = String::new();
    if !skills.is_empty() || !guides.is_empty() {
        text.push_str("\n\nSkills you have:\n");
        // Once one entry stops fitting, every later one does too: the index
        // stays ordered so a full description never follows a short one.
        let mut spent = 0;
        let mut degraded = false;
        for (name, description, _) in &skills {
            let line = format!("- {name}: {description}\n");
            let cost = line.chars().count();
            if !degraded && spent + cost <= max_skill_chars {
                spent += cost;
                text.push_str(&line);
            } else {
                degraded = true;
                text.push_str(&format!("- {name}\n"));
            }
        }
        for guide in &guides {
            text.push_str(&format!("- {}: {}\n", guide.name, guide.description));
        }
        if degraded {
            text.push_str(SKILL_NAME_ONLY_HINT);
        }
        text.push_str(
            "Use the `skill` tool with a skill's name to read its body before you follow it.",
        );
    }
    if !subagent {
        text.push_str(AUTOMATION_PROMPT);
    }
    if tracked_work_pointer {
        text.push_str(TRACKED_WORK_PROMPT);
    }
    if manages_space {
        text.push_str(SPACE_MANAGEMENT_PROMPT);
        if solo_local {
            text.push_str(SOLO_LOCAL_SPACE_PROMPT);
        }
    }
    (tools, text)
}
