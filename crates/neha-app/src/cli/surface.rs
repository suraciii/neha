//! Top-level CLI presentation, grouped help rendering, and Bot shell allowlist.
//!
//! `clap` 4 renders every subcommand into one flat list. This module owns the
//! progressive-disclosure grouping for `neha`, `neha --help`, `neha computer --help`,
//! `neha library --help`, and `neha task --help`, plus the entry-point allowlist
//! when `NEHA_BOT_TOKEN` is active inside a Bot's Computer shell.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fmt::Write as _;

use anyhow::{Result, bail};
use clap::Command;
use neha_computer_daemon::daemon::bot::{BOT_CLI_SYNTAX_LINES, BotCliFamily, find_bot_cli_family};

use super::{Top, audio, board, chats, pages};

/// Top-level command groups shown by `neha --help`, in progressive order.
///
/// Every visible top-level subcommand in [`Top`] must appear in exactly one
/// group here; the unit test in this module enforces complete, duplicate-free
/// coverage so new commands never silently bloat an unsorted menu.
pub(super) const TOP_COMMAND_GROUPS: &[(&str, &[&str])] = &[
    (
        "Everyday Work",
        &[
            "chat",
            "bot",
            "board",
            "task",
            "group",
            "thread",
            "attention",
            "digest",
            "approval",
            "question",
            "file",
            "audio",
            "page",
            "search",
            "library",
        ],
    ),
    (
        "Tools & Automation",
        &[
            "computer",
            "vault",
            "mcp",
            "skill",
            "plugin",
            "automation",
            "channel",
            "run",
            "subagent",
        ],
    ),
    (
        "Account & Space",
        &[
            "login",
            "logout",
            "join",
            "signup",
            "whoami",
            "device",
            "space",
            "account",
            "user",
            "invitation",
            "provider",
            "model",
            "catalog",
            "web-search",
            "usage",
            "quota",
            "notification",
            "preference",
            "feature",
        ],
    ),
    (
        "Local & Maintenance",
        &[
            "serve",
            "supervisor",
            "update",
            "connect-qr",
            "diagnostics",
            "diag",
            "guide",
        ],
    ),
    ("Deployment & Operations", &["operator", "deployment"]),
];

/// Subcommand groups shown by `neha computer --help`.
pub(super) const COMPUTER_COMMAND_GROUPS: &[(&str, &[&str])] = &[
    (
        "Pairing & Daemon",
        &[
            "pair",
            "pair-token",
            "add",
            "pairings",
            "unpair",
            "run",
            "service",
            "prepare-office",
        ],
    ),
    (
        "Manage Computers",
        &[
            "list", "create", "rename", "update", "ssh", "wake", "stop", "reset", "revoke",
            "delete",
        ],
    ),
    (
        "Access & Control",
        &["grant", "ungrant", "policy", "apps", "control", "admin"],
    ),
    ("Tools (MCP & Process)", &["mcp", "process"]),
];

/// Action determined before full Clap parsing.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum PreParseAction {
    /// Continue with normal Clap parsing and dispatch.
    Continue,
    /// Print this text to stdout and exit 0 without starting a Tokio runtime.
    PrintAndExit(String),
    /// Refuse the command with this message before touching credentials or disk.
    Refuse(String),
}

/// Evaluates raw process arguments before Clap parsing and runtime startup.
///
/// Handles:
/// - Bot shell (`NEHA_BOT_TOKEN`) two-level allowlist pre-checks, scoped help
///   for allowed families and subcommands, and early refusal of disallowed
///   commands, flags (`--target`), or help probes.
/// - Human mode empty-argument quick start guide.
/// - Human mode grouped `neha --help`, grouped `neha computer --help`,
///   User-scoped `neha library --help`, and User-scoped `neha task --help`
///   (including leading `--target` forms and `<cmd> help` / bare `<cmd>` invocations).
pub(super) fn evaluate_pre_parse(
    args: &[OsString],
    root: &Command,
    bot_shell: bool,
) -> PreParseAction {
    let raw: Vec<String> = args
        .iter()
        .skip(1)
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    let refs: Vec<&str> = raw.iter().map(String::as_str).collect();

    if bot_shell {
        return evaluate_bot_pre_parse(&refs);
    }

    let mut built_root = root.clone();
    built_root.build();
    evaluate_human_pre_parse(&refs, &built_root)
}

fn evaluate_human_pre_parse(args: &[&str], built_root: &Command) -> PreParseAction {
    if args.is_empty() {
        return PreParseAction::PrintAndExit(render_quick_start());
    }

    let (rest, had_target) = strip_leading_target(args);
    match rest {
        // `neha --target foo` without a subcommand should stay a Clap error,
        // not silently print quick start.
        [] if had_target => PreParseAction::Continue,
        ["-h"] => PreParseAction::PrintAndExit(render_grouped_top_help(built_root, false)),
        ["--help"] | ["help"] => {
            PreParseAction::PrintAndExit(render_grouped_top_help(built_root, true))
        }
        ["computer"] | ["computer", "-h"] => {
            PreParseAction::PrintAndExit(render_grouped_computer_help(built_root, false))
        }
        ["computer", "--help" | "help"] | ["help", "computer"] => {
            PreParseAction::PrintAndExit(render_grouped_computer_help(built_root, true))
        }
        ["library"] | ["library", "-h"] => {
            PreParseAction::PrintAndExit(render_user_library_help(built_root, false))
        }
        ["library", "--help" | "help"] | ["help", "library"] => {
            PreParseAction::PrintAndExit(render_user_library_help(built_root, true))
        }
        ["task"] | ["task", "-h"] => {
            PreParseAction::PrintAndExit(render_user_task_help(built_root, false))
        }
        ["task", "--help" | "help"] | ["help", "task"] => {
            PreParseAction::PrintAndExit(render_user_task_help(built_root, true))
        }
        _ => PreParseAction::Continue,
    }
}

/// Strips any leading `--target <value>` or `--target=<value>` pairs for human
/// help routing, returning the remaining slice and whether any `--target` was
/// stripped.
fn strip_leading_target<'a>(mut args: &'a [&'a str]) -> (&'a [&'a str], bool) {
    let mut had_target = false;
    loop {
        if let Some(rest) = args.strip_prefix(&["--target"]) {
            if rest.is_empty() {
                // Incomplete `--target`; let Clap report the missing value.
                return (args, had_target);
            }
            had_target = true;
            args = &rest[1..];
        } else if let Some(first) = args.first()
            && first.starts_with("--target=")
        {
            had_target = true;
            args = &args[1..];
        } else {
            return (args, had_target);
        }
    }
}

fn evaluate_bot_pre_parse(args: &[&str]) -> PreParseAction {
    // Reject `--target` anywhere before `--` immediately so it can never bypass
    // Bot shell scoping or trigger Clap's human help/error pages.
    if has_target_flag_before_double_dash(args) {
        return PreParseAction::Refuse(bot_target_refusal_message());
    }

    match args {
        [] | ["help"] => return PreParseAction::PrintAndExit(render_bot_top_help()),
        ["-V"] | ["--version"] => return PreParseAction::Continue,
        _ if args.iter().all(|arg| matches!(*arg, "-h" | "--help")) => {
            return PreParseAction::PrintAndExit(render_bot_top_help());
        }
        [first, ..] if first.starts_with('-') => {
            // Any other leading flag (including `--`, `-V --help`, `--help foo`,
            // or unknown options) must never fall through to Clap's full 61-command
            // top-level help or host usage messages.
            return PreParseAction::Refuse(bot_shell_refusal_message());
        }
        _ => {}
    }

    // Handle `neha help <family> [<verb> ...]`
    if let Some((&"help", rest)) = args.split_first() {
        return match rest {
            [] => PreParseAction::PrintAndExit(render_bot_top_help()),
            [family] => match find_bot_cli_family(family) {
                Some(entry) => PreParseAction::PrintAndExit(render_bot_family_help(entry.name)),
                None => PreParseAction::Refuse(bot_shell_refusal_message()),
            },
            [family, verb, ..] => match find_bot_cli_family(family) {
                Some(entry) if bot_family_allows_verb(entry, verb) => {
                    PreParseAction::PrintAndExit(render_bot_family_help(entry.name))
                }
                _ => PreParseAction::Refuse(bot_shell_refusal_message()),
            },
        };
    }

    let Some((&family_name, rest)) = args.split_first() else {
        return PreParseAction::PrintAndExit(render_bot_top_help());
    };
    let Some(family) = find_bot_cli_family(family_name) else {
        return PreParseAction::Refuse(bot_shell_refusal_message());
    };

    // Families without subcommands (`guide`).
    if family.subcommands.is_empty() {
        if has_help_flag_before_double_dash(rest) {
            return PreParseAction::PrintAndExit(render_bot_family_help(family.name));
        }
        return PreParseAction::Continue;
    }

    // Families with subcommands: enforce second-level allowlist before Clap so
    // disallowed subcommands (e.g. `library pin --help`, `chat read --help`)
    // and bare family invocations never leak human-only subcommands or flags.
    let Some((&verb, verb_rest)) = rest.split_first() else {
        return PreParseAction::PrintAndExit(render_bot_family_help(family.name));
    };
    if matches!(verb, "-h" | "--help") {
        return PreParseAction::PrintAndExit(render_bot_family_help(family.name));
    }
    if verb == "help" {
        return match verb_rest {
            [] => PreParseAction::PrintAndExit(render_bot_family_help(family.name)),
            [target, ..] if bot_family_allows_verb(family, target) => {
                PreParseAction::PrintAndExit(render_bot_family_help(family.name))
            }
            _ => PreParseAction::Refuse(bot_shell_refusal_message()),
        };
    }
    if !bot_family_allows_verb(family, verb) {
        return PreParseAction::Refuse(bot_shell_refusal_message());
    }
    // Always render scoped Bot syntax for `-h`/`--help` on allowed subcommands
    // so human-only flags (`--bot`, `--group`, `--no-wait`, `--target`) never leak.
    if has_help_flag_before_double_dash(verb_rest) {
        return PreParseAction::PrintAndExit(render_bot_family_help(family.name));
    }
    PreParseAction::Continue
}

fn bot_family_allows_verb(family: &BotCliFamily, verb: &str) -> bool {
    family.subcommands.contains(&verb) || family.aliases.contains(&verb)
}

fn has_help_flag_before_double_dash(args: &[&str]) -> bool {
    for arg in args {
        if *arg == "--" {
            break;
        }
        if matches!(*arg, "-h" | "--help") {
            return true;
        }
    }
    false
}

fn has_target_flag_before_double_dash(args: &[&str]) -> bool {
    for arg in args {
        if *arg == "--" {
            break;
        }
        if *arg == "--target" || arg.starts_with("--target=") {
            return true;
        }
    }
    false
}

fn bot_target_refusal_message() -> String {
    "`--target` cannot be used inside a Bot shell (NEHA_BOT_TOKEN is active); \
     a Bot shell is bound to NEHA_SPACE_URL and NEHA_CHAT."
        .to_owned()
}

/// Error message returned when a disallowed command is invoked inside a Bot shell.
pub(super) fn bot_shell_refusal_message() -> String {
    "this command is not available inside a Bot shell (NEHA_BOT_TOKEN is active); \
     a Bot shell only runs its scoped Run-token commands and never accesses host \
     credentials, local machine settings, or deployment administration. \
     Run `neha --help` to see the allowed Bot commands."
        .to_owned()
}

/// Formats a Clap parse error for a Bot shell without leaking human-only
/// `tip:` suggestions or `Usage:` lines (such as `--target` or `--bot`).
pub(super) fn format_bot_parse_error(args: &[OsString], error: &clap::Error) -> String {
    let rendered = error.render().to_string();
    let mut lines = Vec::new();
    for line in rendered.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty()
            || trimmed.starts_with("tip:")
            || trimmed.starts_with("Usage:")
            || trimmed.starts_with("For more information")
        {
            break;
        }
        if lines.is_empty() {
            lines.push(line.strip_prefix("error: ").unwrap_or(line).to_owned());
        } else {
            lines.push(line.to_owned());
        }
    }
    let summary = if lines.is_empty() {
        "invalid command arguments".to_owned()
    } else {
        lines.join("\n")
    };
    let family = args
        .get(1)
        .and_then(|arg| arg.to_str())
        .and_then(find_bot_cli_family);
    let hint = match family {
        Some(entry) => format!(
            "Run `neha {} --help` to see the allowed syntax.",
            entry.name
        ),
        None => "Run `neha --help` to see the allowed Bot commands.".to_owned(),
    };
    if summary.contains('\n') {
        format!("{summary}\n{hint}")
    } else if summary.ends_with('.') {
        format!("{summary} {hint}")
    } else {
        format!("{summary}. {hint}")
    }
}

/// Enforces the strict Bot shell allowlist on a parsed CLI command.
///
/// Mirrors the 14 Bot commands exposed by `neha-worker` so a Local Computer
/// Bot shell exposes the exact same surface and cannot execute host-local,
/// offline-ops, or human-Account commands.
pub(super) fn enforce_bot_shell_allowlist(command: &Top, explicit_target: bool) -> Result<()> {
    if explicit_target {
        bail!("{}", bot_target_refusal_message());
    }
    let allowed = matches!(
        command,
        Top::Guide(_)
            | Top::Library {
                command: pages::LibraryCommand::List { .. },
            }
            | Top::File {
                command: chats::FileCommand::Get { .. } | chats::FileCommand::Put { .. },
            }
            | Top::Audio {
                command: audio::AudioCommand::Transcribe { .. },
            }
            | Top::Chat {
                command: chats::ChatCommand::Send { .. } | chats::ChatCommand::Export { .. },
            }
            | Top::Page {
                command: pages::PageCommand::Get { .. } | pages::PageCommand::Save { .. },
            }
            | Top::Board {
                command: board::BoardCommand::Read { .. },
            }
            | Top::Task {
                command: board::TaskCommand::List { .. } | board::TaskCommand::Get { .. },
            }
            | Top::Thread {
                command: chats::ThreadCommand::List { .. } | chats::ThreadCommand::Read { .. },
            }
    );
    if !allowed {
        bail!("{}", bot_shell_refusal_message());
    }
    Ok(())
}

/// Renders the concise quick-start overview printed when `neha` runs with no arguments.
pub(super) fn render_quick_start() -> String {
    let mut out = String::new();
    let _ = writeln!(out, "Run a Space and talk to its Bots.");
    let _ = writeln!(out);
    let _ = writeln!(out, "Usage: neha [OPTIONS] <COMMAND>");
    let _ = writeln!(out);
    let _ = writeln!(out, "Getting Started:");
    let _ = writeln!(
        out,
        "  neha serve                Start a Local or Hosted Space on this machine"
    );
    let _ = writeln!(out, "  neha login --url <URL>    Sign in to a Deployment");
    let _ = writeln!(
        out,
        "  neha computer pair        Pair this machine as a Local Computer"
    );
    let _ = writeln!(out);
    let _ = writeln!(out, "Everyday Work:");
    let _ = writeln!(
        out,
        "  neha chat send <TEXT>     Send a Message to your Primary Bot"
    );
    let _ = writeln!(out, "  neha bot list             List your Bots");
    let _ = writeln!(out, "  neha board list           List Boards you can read");
    let _ = writeln!(
        out,
        "  neha attention            List requests waiting for your answer"
    );
    let _ = writeln!(out);
    let _ = writeln!(
        out,
        "Run `neha --help` for the full grouped command list, or `neha guide` for built-in guides."
    );
    out
}

/// Renders the full top-level help grouped by user workflow.
pub(super) fn render_grouped_top_help(built_root: &Command, long_help: bool) -> String {
    let mut out = String::new();
    if let Some(about) = built_root.get_about() {
        let _ = writeln!(out, "{about}");
        let _ = writeln!(out);
    }
    let _ = writeln!(out, "Usage: neha [OPTIONS] <COMMAND>");
    render_command_groups(&mut out, built_root, TOP_COMMAND_GROUPS);
    append_options_section(&mut out, built_root, long_help);
    let _ = writeln!(out);
    let _ = writeln!(
        out,
        "Run `neha <command> --help` for details on a command, or `neha guide` for built-in guides."
    );
    out
}

/// Renders `neha computer --help` grouped into four logical categories.
pub(super) fn render_grouped_computer_help(built_root: &Command, long_help: bool) -> String {
    let Some(computer) = built_root.find_subcommand("computer") else {
        return String::new();
    };
    let mut out = String::new();
    if let Some(about) = computer.get_about() {
        let _ = writeln!(out, "{about}");
        let _ = writeln!(out);
    }
    let _ = writeln!(out, "Usage: neha computer [OPTIONS] <COMMAND>");
    render_command_groups(&mut out, computer, COMPUTER_COMMAND_GROUPS);
    append_options_section(&mut out, computer, long_help);
    out
}

/// Renders `neha library --help` for a human User, hiding the Bot-only `list`
/// subcommand while preserving propagated global options such as `--target`.
pub(super) fn render_user_library_help(built_root: &Command, long_help: bool) -> String {
    let Some(library) = built_root.find_subcommand("library") else {
        return String::new();
    };
    let mut cmd = library
        .clone()
        .bin_name("neha library")
        .about("Pin and unpin Library items for this account")
        .mut_subcommand("list", |sub| sub.hide(true));
    let rendered = if long_help {
        cmd.render_long_help()
    } else {
        cmd.render_help()
    };
    let mut out = rendered.to_string();
    if !out.ends_with('\n') {
        out.push('\n');
    }
    let _ = writeln!(
        out,
        "\nTo list Library items as a User, run `neha page list --bot <bot>` or `neha board library list <board>`."
    );
    out
}

/// Renders `neha task --help` for a human User, hiding the Bot-oriented `get`
/// alias in favor of `show` while preserving propagated global options.
pub(super) fn render_user_task_help(built_root: &Command, long_help: bool) -> String {
    let Some(task) = built_root.find_subcommand("task") else {
        return String::new();
    };
    let mut cmd = task
        .clone()
        .bin_name("neha task")
        .mut_subcommand("get", |sub| sub.hide(true));
    let rendered = if long_help {
        cmd.render_long_help()
    } else {
        cmd.render_help()
    };
    let mut out = rendered.to_string();
    if !out.ends_with('\n') {
        out.push('\n');
    }
    out
}

/// Renders Clap's own `Options:` block from `cmd` so custom grouped help pages
/// never drift from the live `Cli` argument definitions.
fn append_options_section(out: &mut String, cmd: &Command, long_help: bool) {
    let mut options_cmd = cmd.clone().help_template("{options}");
    let rendered = if long_help {
        options_cmd.render_long_help().to_string()
    } else {
        options_cmd.render_help().to_string()
    };
    let trimmed = rendered.trim_end();
    if trimmed.is_empty() {
        return;
    }
    let _ = writeln!(out);
    let _ = writeln!(out, "Options:");
    let _ = writeln!(out, "{trimmed}");
}

fn render_command_groups(out: &mut String, parent: &Command, groups: &[(&str, &[&str])]) {
    let subcommands: BTreeMap<&str, &Command> = parent
        .get_subcommands()
        .filter(|sub| !sub.is_hide_set() && sub.get_name() != "help")
        .map(|sub| (sub.get_name(), sub))
        .collect();

    let width = subcommands
        .keys()
        .map(|name| name.len())
        .max()
        .unwrap_or(0)
        .max(12);

    for (heading, names) in groups {
        let entries: Vec<&Command> = names
            .iter()
            .filter_map(|name| subcommands.get(name).copied())
            .collect();
        if entries.is_empty() {
            continue;
        }
        let _ = writeln!(out);
        let _ = writeln!(out, "{heading}:");
        for sub in entries {
            let name = sub.get_name();
            let about = sub
                .get_about()
                .map(|text| text.to_string())
                .unwrap_or_default();
            let first_line = about.lines().next().unwrap_or_default();
            let aliases: Vec<&str> = sub.get_visible_aliases().collect();
            if aliases.is_empty() {
                let _ = writeln!(out, "  {name:<width$}  {first_line}");
            } else {
                let label = if aliases.len() == 1 {
                    "alias"
                } else {
                    "aliases"
                };
                let alias_list = aliases.join(", ");
                let _ = writeln!(
                    out,
                    "  {name:<width$}  {first_line} [{label}: {alias_list}]"
                );
            }
        }
    }
}

/// Renders the Bot-scoped top-level help from the shared `BOT_CLI_SYNTAX_LINES`
/// source of truth used by `neha-worker`.
pub(super) fn render_bot_top_help() -> String {
    let mut out = String::new();
    let _ = writeln!(out, "neha — Bot shell commands (NEHA_BOT_TOKEN is active)");
    let _ = writeln!(out);
    for line in BOT_CLI_SYNTAX_LINES {
        let _ = writeln!(out, "  {line}");
    }
    let _ = writeln!(out);
    let _ = writeln!(out, "  Every command accepts `--help` for its own syntax.");
    out
}

/// Renders scoped help for one Bot-allowed command family.
fn render_bot_family_help(family: &str) -> String {
    match family {
        "guide" => concat!(
            "neha guide [<name-or-reference>]\n\n",
            "  Print a built-in guide or reference; omit the name to list them.\n",
        )
        .to_owned(),
        "library" => {
            "neha library list [--json]\n\n  --json  print the Library response as JSON\n".to_owned()
        }
        "file" => concat!(
            "neha file get <id> [--out <path>]\n",
            "neha file put [--json] <path>\n\n",
            "  <id>        the File to download into the Bot's directory\n",
            "  --out PATH  write here (`-` for stdout) instead of the Bot's Working directory\n",
            "  <path>      the file to upload into the Chat without a Message\n",
            "  --json      print the uploaded File record as JSON\n",
        )
        .to_owned(),
        "audio" => concat!(
            "neha audio transcribe <file> [--timestamps] [--language <code>] [--model <name>] [--json]\n\n",
            "  <file>           local audio file to transcribe (at most 25 MiB)\n",
            "  --timestamps     request segment-level timestamps when supported\n",
            "  --language CODE  optional ISO-639 language hint (e.g. en, zh)\n",
            "  --model NAME     optional speech-to-text Model name override\n",
            "  --json           print the structured transcription response as JSON\n",
        )
        .to_owned(),
        "chat" => concat!(
            "neha chat send --file <path> [--chat <id>] [text]\n",
            "neha chat export [--out <path>]\n\n",
            "  --file PATH  the File in the Bot's directory to send\n",
            "  --chat ID    the Chat the token is bound to (optional)\n",
            "  text         an optional Message body\n",
            "  --out PATH   destination Markdown file for `chat export` (stdout when omitted)\n",
        )
        .to_owned(),
        "page" => concat!(
            "neha page get <id> [--out <path>]\n",
            "neha page save --file <path> --title <title> [--page <id>]\n\n",
            "  <id>           the Page to download into the Bot's directory\n",
            "  --out PATH     write here (`-` for stdout) instead of the Bot's Working directory\n",
            "  --file PATH    the HTML file to save (or pass one positional PATH)\n",
            "  --title TITLE  the title a new Page receives\n",
            "  --page ID      append a version to this Page instead\n",
        )
        .to_owned(),
        "board" => concat!(
            "neha board read [--json] [--no-canvas]\n\n",
            "  --json       print the answer as JSON\n",
            "  --no-canvas  leave the Canvas body out\n",
        )
        .to_owned(),
        "task" => concat!(
            "neha task list [--json]\n",
            "neha task get <id> [--tail <n>] [--json]\n\n",
            "  <id>      the Task to read with its Thread tail\n",
            "  --tail N  how many Thread Messages to read (default 20, at most 100)\n",
            "  --json    print the answer as JSON\n",
        )
        .to_owned(),
        "thread" => concat!(
            "neha thread list [--limit <n>] [--before-seq <seq>] [--json]\n",
            "neha thread read <id> [--tail <n>] [--before-seq <seq>] [--json]\n\n",
            "  --limit N         how many Threads to list (default 20, at most 100)\n",
            "  <id>              the Thread to read\n",
            "  --tail N          how many Messages to read (default 20, at most 100)\n",
            "  --before-seq SEQ  read Messages before this sequence number instead\n",
            "  --json            print the answer as JSON\n",
        )
        .to_owned(),
        _ => render_bot_top_help(),
    }
}

/// Validates that `groups` covers every visible subcommand of `parent` exactly once.
#[cfg(test)]
fn assert_groups_cover_visible_subcommands(parent: &Command, groups: &[(&str, &[&str])]) {
    use std::collections::BTreeSet;
    let visible: BTreeSet<&str> = parent
        .get_subcommands()
        .filter(|sub| !sub.is_hide_set() && sub.get_name() != "help")
        .map(Command::get_name)
        .collect();

    let mut seen = BTreeSet::new();
    for (heading, names) in groups {
        assert!(
            !names.is_empty(),
            "help group `{heading}` must not be empty"
        );
        for name in *names {
            assert!(
                seen.insert(*name),
                "subcommand `{name}` appears more than once in help groups"
            );
            assert!(
                visible.contains(name),
                "subcommand `{name}` in group `{heading}` is missing or hidden in clap definition"
            );
        }
    }

    let missing: Vec<&str> = visible.difference(&seen).copied().collect();
    assert!(
        missing.is_empty(),
        "visible subcommands missing from help groups: {missing:?}"
    );
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;

    use clap::{CommandFactory as _, Parser as _};
    use neha_computer_daemon::daemon::bot::{BOT_CLI_FAMILIES, BOT_CLI_SYNTAX_LINES};

    use super::{
        COMPUTER_COMMAND_GROUPS, PreParseAction, TOP_COMMAND_GROUPS,
        assert_groups_cover_visible_subcommands, enforce_bot_shell_allowlist, evaluate_pre_parse,
        render_bot_top_help, render_grouped_computer_help, render_grouped_top_help,
        render_quick_start, render_user_library_help, render_user_task_help,
    };
    use crate::cli::Cli;

    fn os_args(items: &[&str]) -> Vec<OsString> {
        items.iter().map(OsString::from).collect()
    }

    fn built_root() -> clap::Command {
        let mut root = Cli::command();
        root.build();
        root
    }

    #[test]
    fn top_help_groups_cover_every_visible_subcommand_exactly_once() {
        let root = Cli::command();
        assert_groups_cover_visible_subcommands(&root, TOP_COMMAND_GROUPS);
    }

    #[test]
    fn computer_help_groups_cover_every_visible_subcommand_exactly_once() {
        let root = Cli::command();
        let computer = root
            .find_subcommand("computer")
            .expect("computer subcommand exists");
        assert!(
            computer
                .find_subcommand("worker")
                .expect("worker exists")
                .is_hide_set(),
            "`computer worker` must stay hidden from user-facing help"
        );
        assert_groups_cover_visible_subcommands(computer, COMPUTER_COMMAND_GROUPS);
    }

    #[test]
    fn human_mode_quick_start_grouped_help_and_options_stay_in_sync_with_clap() {
        let root = Cli::command();
        let built = built_root();

        let bare = evaluate_pre_parse(&os_args(&["neha"]), &root, false);
        let PreParseAction::PrintAndExit(quick) = bare else {
            panic!("bare `neha` should print quick start, got: {bare:?}");
        };
        assert_eq!(quick, render_quick_start());
        assert!(quick.contains("Getting Started:"), "{quick}");
        assert!(quick.contains("Everyday Work:"), "{quick}");

        // `--target foo` without a subcommand must continue to Clap error.
        assert_eq!(
            evaluate_pre_parse(&os_args(&["neha", "--target", "foo"]), &root, false),
            PreParseAction::Continue
        );

        // Leading `--target` still routes to grouped top/computer/library help.
        for args in [
            &["neha", "--help"][..],
            &["neha", "--target", "foo", "--help"][..],
            &["neha", "--target=foo", "-h"][..],
            &["neha", "--target", "foo", "help"][..],
        ] {
            let PreParseAction::PrintAndExit(help) =
                evaluate_pre_parse(&os_args(args), &root, false)
            else {
                panic!("expected grouped help for {args:?}");
            };
            assert!(help.contains("Everyday Work:"), "{help}");
            assert!(help.contains("Deployment & Operations:"), "{help}");
            assert!(help.contains("--target <TARGET>"), "{help}");
        }

        let help = render_grouped_top_help(&built, true);
        let everyday = help.find("Everyday Work:").expect("Everyday Work heading");
        let ops = help
            .find("Deployment & Operations:")
            .expect("Deployment & Operations heading");
        assert!(everyday < ops);
        assert!(
            help.lines().any(|line| {
                line.trim_start().starts_with("automation")
                    && line.contains("List and manage Automations")
            }),
            "{help}"
        );
        assert!(
            help.contains("[alias: notifications]"),
            "single visible alias uses singular `[alias: ...]`: {help}"
        );
        assert!(!help.contains("  bridge "), "hidden command leaked: {help}");
        // Every non-hidden long option on `Cli` must be rendered dynamically.
        for arg in built.get_arguments() {
            if !arg.is_hide_set()
                && let Some(long) = arg.get_long()
            {
                assert!(
                    help.contains(&format!("--{long}")),
                    "option --{long} missing from grouped top help:\n{help}"
                );
            }
        }

        for args in [
            &["neha", "computer"][..],
            &["neha", "computer", "--help"][..],
            &["neha", "computer", "help"][..],
            &["neha", "--target", "foo", "computer", "--help"][..],
        ] {
            let PreParseAction::PrintAndExit(computer_help) =
                evaluate_pre_parse(&os_args(args), &root, false)
            else {
                panic!("expected grouped computer help for {args:?}");
            };
            assert!(
                computer_help.contains("Pairing & Daemon:"),
                "{computer_help}"
            );
            assert!(
                computer_help.contains("--target <TARGET>"),
                "{computer_help}"
            );
            assert!(!computer_help.contains("  worker "), "{computer_help}");
        }
        assert!(render_grouped_computer_help(&built, true).contains("Tools (MCP & Process):"));

        for args in [
            &["neha", "library"][..],
            &["neha", "library", "--help"][..],
            &["neha", "library", "help"][..],
            &["neha", "--target", "foo", "library", "--help"][..],
        ] {
            let PreParseAction::PrintAndExit(library_help) =
                evaluate_pre_parse(&os_args(args), &root, false)
            else {
                panic!("expected user library help for {args:?}");
            };
            assert!(library_help.contains("pin"), "{library_help}");
            assert!(library_help.contains("unpin"), "{library_help}");
            assert!(
                library_help.contains("--target <TARGET>"),
                "propagated global --target must remain in library help:\n{library_help}"
            );
            assert!(
                !library_help
                    .lines()
                    .any(|line| line.trim_start().starts_with("list ")),
                "Bot-only `library list` must be hidden from User help: {library_help}"
            );
        }
        assert!(render_user_library_help(&built, true).contains("neha page list --bot"));

        for args in [
            &["neha", "task"][..],
            &["neha", "task", "--help"][..],
            &["neha", "task", "help"][..],
            &["neha", "--target", "foo", "task", "--help"][..],
        ] {
            let PreParseAction::PrintAndExit(task_help) =
                evaluate_pre_parse(&os_args(args), &root, false)
            else {
                panic!("expected user task help for {args:?}");
            };
            assert!(task_help.contains("show"), "{task_help}");
            assert!(
                task_help.contains("--target <TARGET>"),
                "propagated global --target must remain in task help:\n{task_help}"
            );
            assert!(
                !task_help
                    .lines()
                    .any(|line| line.trim_start().starts_with("get ")),
                "Bot-oriented `task get` must be hidden from User help: {task_help}"
            );
        }
        assert!(render_user_task_help(&built, true).contains("show"));
    }

    #[test]
    fn bot_shell_pre_parse_blocks_flag_and_subcommand_help_bypasses() {
        let root = Cli::command();

        for args in [
            &["neha"][..],
            &["neha", "--help"][..],
            &["neha", "-h"][..],
            &["neha", "-h", "-h"][..],
            &["neha", "help"][..],
        ] {
            let PreParseAction::PrintAndExit(text) =
                evaluate_pre_parse(&os_args(args), &root, true)
            else {
                panic!("expected Bot top help for {args:?}");
            };
            assert_eq!(text, render_bot_top_help());
            for syntax in BOT_CLI_SYNTAX_LINES {
                assert!(text.contains(syntax), "missing `{syntax}` in:\n{text}");
            }
            assert!(!text.contains("deployment"), "{text}");
            assert!(!text.contains("operator"), "{text}");
            assert!(!text.contains("serve"), "{text}");
        }

        // Allowed families & subcommands render scoped Bot syntax without human flags.
        for args in [
            &["neha", "chat"][..],
            &["neha", "chat", "--help"][..],
            &["neha", "chat", "send", "--help"][..],
            &["neha", "chat", "export", "-h"][..],
            &["neha", "help", "chat"][..],
            &["neha", "help", "chat", "send"][..],
            &["neha", "chat", "help", "send"][..],
        ] {
            let PreParseAction::PrintAndExit(text) =
                evaluate_pre_parse(&os_args(args), &root, true)
            else {
                panic!("expected scoped Bot chat help for {args:?}");
            };
            assert!(text.contains("neha chat send --file"), "{text}");
            assert!(text.contains("neha chat export"), "{text}");
            assert!(!text.contains("--no-wait"), "{text}");
            assert!(!text.contains("--target"), "{text}");
            assert!(!text.contains("--group"), "{text}");
        }

        // Every flag bypass, disallowed family, and disallowed subcommand must refuse.
        for disallowed in [
            &["neha", "--target", "x", "--help"][..],
            &["neha", "--target=x", "-h"][..],
            &["neha", "--target", "x", "help"][..],
            &["neha", "--target", "x", "deployment", "--help"][..],
            &["neha", "--target=x", "computer", "--help"][..],
            &["neha", "--target", "x", "bridge", "--help"][..],
            &["neha", "--target", "x", "help", "deployment"][..],
            &["neha", "--help", "foo"][..],
            &["neha", "-V", "--help"][..],
            &["neha", "--", "deployment"][..],
            &["neha", "deployment", "--help"][..],
            &["neha", "operator", "accounts"][..],
            &["neha", "computer", "mcp", "list"][..],
            &["neha", "serve"][..],
            &["neha", "update", "--check"][..],
            &["neha", "help", "deployment"][..],
            &["neha", "library", "pin", "--help"][..],
            &["neha", "library", "pin"][..],
            &["neha", "help", "library", "pin"][..],
            &["neha", "chat", "read", "--help"][..],
            &["neha", "board", "grant", "--help"][..],
            &["neha", "page", "share", "--help"][..],
            &["neha", "task", "create", "--help"][..],
            &["neha", "thread", "open", "--help"][..],
            &["neha", "task", "list", "--target", "x"][..],
        ] {
            let action = evaluate_pre_parse(&os_args(disallowed), &root, true);
            let PreParseAction::Refuse(msg) = action else {
                panic!("expected refusal for {disallowed:?}, got {action:?}");
            };
            assert!(msg.contains("NEHA_BOT_TOKEN"), "{disallowed:?}: {msg}");
        }
    }

    #[test]
    fn bot_shell_contract_matches_shared_neha_computer_catalog() {
        let root = Cli::command();
        // Every family and subcommand in the shared `BOT_CLI_FAMILIES` catalog
        // must exist in `neha-app`'s Clap tree and pass pre-parse routing.
        let mut total_commands = 0usize;
        for family in BOT_CLI_FAMILIES {
            let sub = root
                .find_subcommand(family.name)
                .unwrap_or_else(|| panic!("missing Bot family `{}` in neha-app", family.name));
            if family.subcommands.is_empty() {
                total_commands += 1;
                assert!(matches!(
                    evaluate_pre_parse(&os_args(&["neha", family.name, "--help"]), &root, true),
                    PreParseAction::PrintAndExit(_)
                ));
            } else {
                for verb in family.subcommands {
                    total_commands += 1;
                    assert!(
                        sub.find_subcommand(verb).is_some(),
                        "missing Bot command `neha {} {}` in neha-app",
                        family.name,
                        verb
                    );
                    assert!(matches!(
                        evaluate_pre_parse(
                            &os_args(&["neha", family.name, verb, "--help"]),
                            &root,
                            true
                        ),
                        PreParseAction::PrintAndExit(_)
                    ));
                }
                for alias in family.aliases {
                    assert!(matches!(
                        evaluate_pre_parse(
                            &os_args(&["neha", family.name, alias, "--help"]),
                            &root,
                            true
                        ),
                        PreParseAction::PrintAndExit(_)
                    ));
                }
            }
        }
        assert_eq!(total_commands, BOT_CLI_SYNTAX_LINES.len());
    }

    #[test]
    fn bot_shell_allowlist_accepts_exact_fourteen_contract_commands_and_rejects_others() {
        let sample_id = neha::id::Id::new().to_string();
        let allowed_cases: Vec<Vec<String>> = vec![
            vec!["neha".into(), "guide".into()],
            vec!["neha".into(), "library".into(), "list".into()],
            vec![
                "neha".into(),
                "file".into(),
                "get".into(),
                sample_id.clone(),
            ],
            vec![
                "neha".into(),
                "file".into(),
                "put".into(),
                "report.png".into(),
            ],
            vec![
                "neha".into(),
                "audio".into(),
                "transcribe".into(),
                "voice.ogg".into(),
            ],
            vec![
                "neha".into(),
                "chat".into(),
                "send".into(),
                "--file".into(),
                "report.pdf".into(),
            ],
            vec!["neha".into(), "chat".into(), "export".into()],
            vec![
                "neha".into(),
                "page".into(),
                "get".into(),
                sample_id.clone(),
            ],
            vec![
                "neha".into(),
                "page".into(),
                "save".into(),
                "--file".into(),
                "index.html".into(),
                "--title".into(),
                "Demo".into(),
            ],
            vec!["neha".into(), "board".into(), "read".into()],
            vec!["neha".into(), "task".into(), "list".into()],
            vec![
                "neha".into(),
                "task".into(),
                "get".into(),
                sample_id.clone(),
            ],
            vec!["neha".into(), "thread".into(), "list".into()],
            vec![
                "neha".into(),
                "thread".into(),
                "read".into(),
                sample_id.clone(),
            ],
        ];
        assert_eq!(allowed_cases.len(), BOT_CLI_SYNTAX_LINES.len());

        for args in &allowed_cases {
            let cli = Cli::try_parse_from(args).unwrap_or_else(|e| panic!("{args:?}: {e}"));
            enforce_bot_shell_allowlist(&cli.command, false)
                .unwrap_or_else(|e| panic!("must allow {args:?}: {e}"));
            let target_err = enforce_bot_shell_allowlist(&cli.command, true).unwrap_err();
            assert!(
                target_err.to_string().contains("NEHA_BOT_TOKEN"),
                "{target_err}"
            );
        }

        let refused_cases: Vec<Vec<String>> = vec![
            vec!["neha".into(), "serve".into()],
            vec!["neha".into(), "supervisor".into()],
            vec![
                "neha".into(),
                "deployment".into(),
                "reset-password".into(),
                "--account".into(),
                "alice".into(),
            ],
            vec!["neha".into(), "db".into(), "verify".into()],
            vec![
                "neha".into(),
                "downloads".into(),
                "sync".into(),
                "--dir".into(),
                "/tmp".into(),
            ],
            vec![
                "neha".into(),
                "space".into(),
                "export".into(),
                "--offline".into(),
                "--to".into(),
                "out.tar.gz".into(),
            ],
            vec![
                "neha".into(),
                "computer".into(),
                "mcp".into(),
                "list".into(),
            ],
            vec!["neha".into(), "computer".into(), "probe-screen".into()],
            vec!["neha".into(), "computer".into(), "capture-screen".into()],
            vec!["neha".into(), "computer".into(), "pick-desktop".into()],
            vec!["neha".into(), "computer".into(), "pairings".into()],
            vec!["neha".into(), "update".into(), "--check".into()],
            vec!["neha".into(), "operator".into(), "accounts".into()],
            vec![
                "neha".into(),
                "library".into(),
                "pin".into(),
                "--bot".into(),
                sample_id.clone(),
                "--page".into(),
                sample_id.clone(),
            ],
            vec![
                "neha".into(),
                "page".into(),
                "list".into(),
                "--bot".into(),
                "b".into(),
            ],
            vec!["neha".into(), "chat".into(), "list".into()],
            vec!["neha".into(), "board".into(), "list".into()],
            vec![
                "neha".into(),
                "task".into(),
                "show".into(),
                sample_id.clone(),
            ],
            vec!["neha".into(), "whoami".into()],
            vec!["neha".into(), "vault".into(), "list".into()],
            vec![
                "neha".into(),
                "deployment".into(),
                "db".into(),
                "verify".into(),
            ],
            vec![
                "neha".into(),
                "deployment".into(),
                "downloads".into(),
                "sync".into(),
                "--dir".into(),
                "installers".into(),
            ],
            vec![
                "neha".into(),
                "deployment".into(),
                "migrate-db".into(),
                "--data".into(),
                "home".into(),
            ],
            vec![
                "neha".into(),
                "deployment".into(),
                "migrate-schema".into(),
                "--expand".into(),
            ],
            vec!["neha".into(), "account".into(), "password".into()],
            vec![
                "neha".into(),
                "account".into(),
                "email".into(),
                "verify".into(),
            ],
            vec![
                "neha".into(),
                "account".into(),
                "authenticator".into(),
                "setup".into(),
            ],
            vec![
                "neha".into(),
                "account".into(),
                "session".into(),
                "list".into(),
            ],
            vec![
                "neha".into(),
                "account".into(),
                "redeem".into(),
                "https://example.com/invite/abc".into(),
            ],
            vec![
                "neha".into(),
                "approval".into(),
                "rule".into(),
                "list".into(),
            ],
            vec![
                "neha".into(),
                "computer".into(),
                "control".into(),
                "decline".into(),
                sample_id.clone(),
            ],
        ];

        for args in &refused_cases {
            let cli = Cli::try_parse_from(args).unwrap_or_else(|e| panic!("{args:?}: {e}"));
            let err = enforce_bot_shell_allowlist(&cli.command, false)
                .expect_err(&format!("Bot shell must refuse {args:?}"));
            assert!(
                err.to_string().contains("NEHA_BOT_TOKEN"),
                "refusal for {args:?} must name NEHA_BOT_TOKEN: {err}"
            );
        }
    }

    #[test]
    fn bot_parse_error_strips_human_tips_and_usage_lines() {
        let root = Cli::command();

        // Unknown flag close to human-only `--bot` must not leak Clap's `tip:`
        // or `Usage:` (which would expose `--bot` and `--target`).
        let args = os_args(&["neha", "chat", "send", "--bo"]);
        let error = root
            .clone()
            .try_get_matches_from(&args)
            .expect_err("unknown flag must fail parsing");
        let formatted = super::format_bot_parse_error(&args, &error);
        assert!(
            formatted.contains("unexpected argument '--bo'"),
            "{formatted}"
        );
        assert!(formatted.contains("neha chat --help"), "{formatted}");
        assert!(!formatted.contains("tip:"), "{formatted}");
        assert!(!formatted.contains("Usage:"), "{formatted}");
        assert!(!formatted.contains("--bot"), "{formatted}");
        assert!(!formatted.contains("--target"), "{formatted}");

        // Missing required argument keeps its reason and points to family help.
        let missing = os_args(&["neha", "file", "get"]);
        let error = root
            .try_get_matches_from(&missing)
            .expect_err("missing required arg must fail parsing");
        let formatted = super::format_bot_parse_error(&missing, &error);
        assert!(formatted.contains("neha file --help"), "{formatted}");
        assert!(!formatted.contains("Usage:"), "{formatted}");
    }
}
