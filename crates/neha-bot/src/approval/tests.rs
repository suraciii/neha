use neha::folder::PathStyle;
use neha::id::Id;
use neha::record::RuleEffect;
use neha::seq::Seq;
use neha_loop::RecordedCall as LoopCall;
use serde_json::json;

use neha_record::state::RuleView;

use super::{
    DerivedRule, ambiguous_rule_at, ambiguous_ssh_shell, derived_rule, lasting_scope_at,
    mcp_tool_is_read_only, recorded_derived_rule, rule_covers, rule_covers_for_target,
    rule_matches, rule_matches_at_for, rule_matches_at_for_target,
};

fn call(tool: &str, arguments: serde_json::Value) -> LoopCall {
    LoopCall {
        tool: tool.to_owned(),
        arguments,
        ..LoopCall::default()
    }
}

fn ask(tool: &str, command_prefix: Option<&str>, path_prefix: Option<&str>) -> RuleView {
    RuleView {
        rule: Id::new(),
        bot: Id::new(),
        user: Id::new(),
        effect: RuleEffect::Ask,
        tool: tool.to_owned(),
        command_prefix: command_prefix.map(ToOwned::to_owned),
        path_prefix: path_prefix.map(ToOwned::to_owned),
        server: None,
        skill: None,
        script: None,
        screen: false,
        app_computer: None,
        seq: Seq::from_i64(1).unwrap(),
        computer: None,
    }
}

fn derived(tool: &str, command_prefix: Option<&str>, path_prefix: Option<&str>) -> DerivedRule {
    DerivedRule {
        tool: tool.to_owned(),
        command_prefix: command_prefix.map(ToOwned::to_owned),
        path_prefix: path_prefix.map(ToOwned::to_owned),
        server: None,
        skill: None,
        script: None,
    }
}

fn script_rule(skill: Id, script: &str) -> DerivedRule {
    DerivedRule {
        tool: neha_loop::tools::RUN_SKILL_SCRIPT.to_owned(),
        command_prefix: None,
        path_prefix: None,
        server: None,
        skill: Some(skill),
        script: Some(script.to_owned()),
    }
}

fn ask_script(skill: Id, script: &str) -> RuleView {
    RuleView {
        rule: Id::new(),
        bot: Id::new(),
        user: Id::new(),
        effect: RuleEffect::Ask,
        tool: neha_loop::tools::RUN_SKILL_SCRIPT.to_owned(),
        command_prefix: None,
        path_prefix: None,
        server: None,
        skill: Some(skill),
        script: Some(script.to_owned()),
        screen: false,
        app_computer: None,
        seq: Seq::from_i64(1).unwrap(),
        computer: None,
    }
}

#[test]
fn a_derived_rule_covers_the_asks_it_contains() {
    let covers =
        |tool: &str, command_prefix: Option<&str>, path_prefix: Option<&str>, ask: &RuleView| {
            rule_covers_for_target(
                &derived(tool, command_prefix, path_prefix),
                ask,
                PathStyle::Posix,
                false,
            )
        };

    // A prefix covers a longer Ask at a word boundary. A Local or Hosted
    // equal-prefix Ask is replaced by the Always allow answer it raised;
    // SSH keeps it because its textual Ask also covers longer words.
    assert!(covers(
        "shell",
        Some("git"),
        None,
        &ask("shell", Some("git status"), None)
    ));
    assert!(covers(
        "shell",
        Some("git"),
        None,
        &ask("shell", Some("git"), None)
    ));
    assert!(!rule_covers_for_target(
        &derived("shell", Some("git"), None),
        &ask("shell", Some("git"), None),
        PathStyle::Posix,
        true
    ));
    assert!(!covers(
        "shell",
        Some("git status"),
        None,
        &ask("shell", Some("git"), None)
    ));
    // The Allow `git` no longer matches `github`, so it cannot cover it.
    assert!(!covers(
        "shell",
        Some("git"),
        None,
        &ask("shell", Some("github"), None)
    ));
    // An Ask naming an unsafe form is never covered by a safe Allow.
    assert!(!covers(
        "shell",
        Some("echo"),
        None,
        &ask("shell", Some("echo $(rm x)"), None)
    ));

    // A tool-only ask is covered only by a tool-only allow.
    assert!(!covers(
        "shell",
        Some("git"),
        None,
        &ask("shell", None, None)
    ));
    assert!(covers("shell", None, None, &ask("shell", None, None)));

    // The tool must be the same.
    assert!(!covers(
        "write_file",
        None,
        Some("."),
        &ask("read_file", None, Some("notes.txt"))
    ));

    // A path covers the paths under it, on a segment boundary.
    assert!(covers(
        "write_file",
        None,
        Some("/a"),
        &ask("write_file", None, Some("/a/b"))
    ));
    assert!(covers(
        "write_file",
        None,
        Some("/a"),
        &ask("write_file", None, Some("/a"))
    ));
    assert!(!covers(
        "write_file",
        None,
        Some("/a/b"),
        &ask("write_file", None, Some("/a"))
    ));
    assert!(!covers(
        "write_file",
        None,
        Some("/a"),
        &ask("write_file", None, Some("/ab"))
    ));
    assert!(!covers(
        "write_file",
        None,
        Some("/a"),
        &ask("write_file", None, Some("a/b"))
    ));

    // The workspace root covers relative asks and no absolute one.
    assert!(covers(
        "write_file",
        None,
        Some("."),
        &ask("write_file", None, Some("notes.txt"))
    ));
    assert!(covers(
        "write_file",
        None,
        Some("."),
        &ask("write_file", None, Some("dir/file"))
    ));
    assert!(!covers(
        "write_file",
        None,
        Some("."),
        &ask("write_file", None, Some("/abs"))
    ));
    assert!(covers(
        "write_file",
        None,
        Some("/"),
        &ask("write_file", None, Some("/abs"))
    ));
    assert!(!covers(
        "write_file",
        None,
        Some("/"),
        &ask("write_file", None, Some("rel"))
    ));

    // A script's allow covers the Ask for that skill's script alone.
    let skill = Id::new();
    assert!(rule_covers(
        &script_rule(skill, "collect.sh"),
        &ask_script(skill, "collect.sh")
    ));
    assert!(!rule_covers(
        &script_rule(skill, "collect.sh"),
        &ask_script(skill, "other.sh")
    ));
    assert!(!rule_covers(
        &script_rule(skill, "collect.sh"),
        &ask(neha_loop::tools::RUN_SKILL_SCRIPT, None, None)
    ));
}

#[test]
fn a_shell_prefix_matches_at_a_command_word_boundary() {
    let allow = |prefix: &str| RuleView {
        effect: RuleEffect::Allow,
        tool: neha_loop::tools::SHELL.to_owned(),
        command_prefix: Some(prefix.to_owned()),
        ..ask(neha_loop::tools::SHELL, None, None)
    };
    let matches_for = |prefix: &str, command: &str, style: PathStyle, ssh: bool| {
        rule_matches_at_for_target(
            &allow(prefix),
            &call(neha_loop::tools::SHELL, json!({"command": command})),
            None,
            None,
            style,
            ssh,
        )
    };
    let matches =
        |prefix: &str, command: &str| matches_for(prefix, command, PathStyle::Posix, false);

    // Local/Hosted and SSH share the same Allow judgment.
    for (style, ssh) in [
        (PathStyle::Posix, false),
        (PathStyle::Posix, true),
        (PathStyle::Windows, false),
        (PathStyle::Windows, true),
    ] {
        assert!(matches_for("ls", "ls", style, ssh));
        assert!(matches_for("ls", "ls /var/log", style, ssh));
        assert!(
            matches_for("ls", "  ls /var/log", style, ssh),
            "leading whitespace stays ignored"
        );
        assert!(!matches_for("ls", "lsof", style, ssh));
        assert!(!matches_for("ls", "lsblk", style, ssh));
        assert!(
            !matches_for("ls", "ls /var/log && id", style, ssh),
            "an Allow rule never covers a compound command"
        );
        assert!(!matches_for("ls", "ls; rm -rf /", style, ssh));
        assert!(!matches_for("ls", "ls || id", style, ssh));
        assert!(!matches_for("ls", "ls $(id)", style, ssh));
        assert!(!matches_for("ls", "ls `id`", style, ssh));
        assert!(!matches_for("ls", "ls > /tmp/out", style, ssh));
        assert!(!matches_for("ls", "ls < notes.txt", style, ssh));
        assert!(!matches_for("ls", "ls\nid", style, ssh));
        assert!(!matches_for("ls", "ls &", style, ssh));
        assert!(!matches_for("ls", "ls | sh", style, ssh));
        assert!(!matches_for("ls", "ls | rm -rf /", style, ssh));
    }
    assert!(matches("ls", "ls 2>&1"));
    assert!(matches("ls", "ls 2>/dev/null"));
    assert!(matches("ls", "ls 2>&1 | tail -n 20"));
    assert!(matches("ls", "ls 2>/dev/null | head -40"));
    assert!(matches("ls", "ls | head"));
    assert!(matches("ls", "ls | tail -n 20"));
    assert!(matches("ls", "ls | grep foo"));
    assert!(matches("ls", "ls | rg foo"));
    assert!(matches("ls", "ls | wc -l"));
    assert!(matches("ls", "ls | sort"));
    assert!(matches("ls", "ls | sort | head"));
    assert!(matches("cargo test", "cargo test 2>&1 | tail -n 20"));
    assert!(matches(
        "cargo test",
        "cargo test -- --nocapture 2>&1 | tail -n 20"
    ));
    assert!(!matches("cargo test", "cargo testx"));
    // Quoted operators are arguments, not separators.
    assert!(matches("ls", "ls \"a; b\""));
    assert!(matches("ls", "ls 'a && b'"));
    assert!(!matches("ls", "ls \"$(id)\""));
    assert!(matches("ls", "ls '$(id)'"));
    // Matching stays on the command as written: a rule for one path does
    // not cover a different executable that shares its basename.
    assert!(matches(
        "/usr/bin/git status",
        "/usr/bin/git status --short"
    ));
    assert!(!matches("git status", "/usr/bin/git status --short"));
    assert!(!matches("git status", "./git status"));
    // Windows command names are case-insensitive, so a lowercase derived
    // prefix covers a differently cased cmdlet.
    assert!(matches_for(
        "get-childitem",
        r"Get-ChildItem C:\Users",
        PathStyle::Windows,
        false
    ));
    // An Ask rule keeps the recorded textual-prefix meaning; broadening an
    // ask is safe and older records may contain a partial command word.
    let ask_rule = RuleView {
        effect: RuleEffect::Ask,
        tool: neha_loop::tools::SHELL.to_owned(),
        command_prefix: Some("git".to_owned()),
        ..ask(neha_loop::tools::SHELL, None, None)
    };
    assert!(rule_matches(
        &ask_rule,
        &call(neha_loop::tools::SHELL, json!({"command": "github"})),
    ));
    // An Allow "git" covers an Ask "git status" at a word boundary; an
    // equal prefix does not, because the textual Ask matches `github`.
    let status_ask = RuleView {
        effect: RuleEffect::Ask,
        tool: neha_loop::tools::SHELL.to_owned(),
        command_prefix: Some("git status".to_owned()),
        ..ask(neha_loop::tools::SHELL, None, None)
    };
    assert!(rule_covers_for_target(
        &derived("shell", Some("git"), None),
        &status_ask,
        neha::folder::PathStyle::Posix,
        true
    ));
    assert!(!rule_covers_for_target(
        &derived("shell", Some("git status"), None),
        &status_ask,
        neha::folder::PathStyle::Posix,
        true
    ));
    // A prefix that itself contains whitespace keeps its own meaning.
    assert!(matches("git status", "git status --short"));
    assert!(matches("ls ", "ls /var/log"));
}

#[test]
fn a_display_summary_never_changes_rule_matching() {
    let shell_rule = ask(neha_loop::tools::SHELL, Some("git"), None);
    let without = call(neha_loop::tools::SHELL, json!({"command": "git status"}));
    let with = call(
        neha_loop::tools::SHELL,
        json!({"command": "git status", "summary": "check the working tree"}),
    );
    assert!(super::rule_matches_at_for(
        &shell_rule,
        &without,
        None,
        None,
        PathStyle::Posix
    ));
    assert!(super::rule_matches_at_for(
        &shell_rule,
        &with,
        None,
        None,
        PathStyle::Posix
    ));
    let blocked_rule = ask(neha_loop::tools::SHELL, Some("rm"), None);
    let blocked = call(
        neha_loop::tools::SHELL,
        json!({"command": "git status", "summary": "rm -rf"}),
    );
    assert!(
        !super::rule_matches_at_for(&blocked_rule, &blocked, None, None, PathStyle::Posix),
        "a summary is display text, not the command a rule judges"
    );
    let path_rule = ask(neha_loop::tools::READ_FILE, None, Some("notes"));
    let read = call(
        neha_loop::tools::READ_FILE,
        json!({"path": "notes/a.txt", "summary": "other/path"}),
    );
    assert!(super::rule_matches_at_for(
        &path_rule,
        &read,
        None,
        None,
        PathStyle::Posix
    ));
    assert!(neha_loop::tools::parse(neha_loop::tools::SHELL, &with.arguments.to_string()).is_ok());
}

#[test]
fn every_compound_shell_form_is_ambiguous_for_the_ssh_guard() {
    for command in [
        "ls /var/log && id",
        "ls; id",
        "ls\nid",
        "ls $(id)",
        "ls /var/log > /tmp/out",
        "`id`",
        "\u{00A0}ls",
        "ls\u{00A0}/var/log",
        "ls\u{2003}/var/log",
    ] {
        assert!(
            ambiguous_ssh_shell(&call(neha_loop::tools::SHELL, json!({"command": command}))),
            "{command:?} must ask on an SSH host"
        );
    }
    for command in ["ls /var/log", "git status --short"] {
        assert!(
            !ambiguous_ssh_shell(&call(neha_loop::tools::SHELL, json!({"command": command}))),
            "{command:?} is a form a prefix can judge"
        );
    }
    assert!(
        !ambiguous_ssh_shell(&call(
            neha_loop::tools::WRITE_FILE,
            json!({"command": "ls; id"})
        )),
        "only a shell call has a command form"
    );
}

#[test]
fn a_server_rule_covers_only_its_own_server_and_tool() {
    let server = Id::new();
    let derived = DerivedRule {
        tool: "search".to_owned(),
        command_prefix: None,
        path_prefix: None,
        server: Some(server),
        skill: None,
        script: None,
    };
    let mut own = ask("search", None, None);
    own.server = Some(server);
    assert!(rule_covers_for_target(
        &derived,
        &own,
        PathStyle::Posix,
        false
    ));
    // An Ask rule that names no server is wider, so an Allow for one
    // server does not remove it.
    assert!(!rule_covers_for_target(
        &derived,
        &ask("search", None, None),
        PathStyle::Posix,
        false
    ));
    // Another server's Ask is another rule.
    let mut other = ask("search", None, None);
    other.server = Some(Id::new());
    assert!(!rule_covers_for_target(
        &derived,
        &other,
        PathStyle::Posix,
        false
    ));
}

#[test]
fn an_mcp_tool_name_is_read_only_only_when_nothing_names_a_write() {
    // The three naming styles the official plugins use.
    for name in [
        "list_issues",
        "get_issue",
        "search_documentation",
        "notion-search",
        "notion-fetch",
        "resolve-library-id",
        "files.read",
        "getIssueDetails",
        "API-get-page",
        "query-docs",
    ] {
        assert!(mcp_tool_is_read_only(name, None, false), "{name}");
    }
    for name in [
        "create_issue",
        "update_issue",
        "API-post-page",
        "API-patch-page",
        "API-delete-page",
        "createPullRequest",
        "sendMessage",
        "notion-create-pages",
    ] {
        assert!(!mcp_tool_is_read_only(name, None, false), "{name}");
    }
    // An unknown name declares nothing, so it is a write.
    assert!(!mcp_tool_is_read_only("frobnicate", None, false));
    assert!(mcp_tool_is_read_only("frobnicate", Some(true), false));

    // The server's declarations are read on both sides.
    assert!(mcp_tool_is_read_only("wipe", Some(true), false));
    assert!(!mcp_tool_is_read_only("list_issues", Some(false), false));
    assert!(!mcp_tool_is_read_only("list_issues", None, true));
    assert!(!mcp_tool_is_read_only("list_issues", Some(true), true));

    // A write verb vetoes even a declared read-only tool, and a compound
    // name is a write because a prefix cannot judge its second action.
    for name in [
        "delete_all_records",
        "sendMessage",
        "get_or_create_issue",
        "search_and_replace",
        "list_then_remove",
    ] {
        assert!(!mcp_tool_is_read_only(name, Some(true), false), "{name}");
    }
}

#[test]
fn an_email_read_tool_name_asks_nothing_without_a_declaration() {
    // A mail server need not annotate `readOnlyHint`: reading a mailbox
    // changes nothing outside the reader, so the name alone must decide.
    for name in [
        "list_messages",
        "search_threads",
        "get_message",
        "read_email",
        "fetch_mailbox",
        // A write verb may be the object of a read, not the action.
        "get_draft",
        "get_label",
        "list_labels",
        "list_drafts",
        "search_flags",
    ] {
        assert!(mcp_tool_is_read_only(name, None, false), "{name}");
    }
}

#[test]
fn an_email_write_tool_name_is_a_write_even_when_the_server_claims_read_only() {
    // Every mail action that stores, reorganizes, sends, or deletes is a
    // write whatever the server's hint says: a mislabelled tool still
    // reaches the approval card and the taint gate.
    for name in [
        "create_draft",
        "draft_reply",
        "compose_message",
        "label_message",
        "trash_message",
        "archive_thread",
        "mark_as_read",
        "move_email",
        "send_message",
        "send_draft",
        "delete_message",
        "flag_message",
        "unflag_message",
        "unlabel_message",
        "star_message",
        "unstar_message",
        "spam_message",
        "untrash_message",
    ] {
        assert!(!mcp_tool_is_read_only(name, None, false), "{name}");
        assert!(
            !mcp_tool_is_read_only(name, Some(true), false),
            "{name} is mislabelled read-only"
        );
    }
}

#[test]
fn a_commit_read_tool_name_is_read_while_commit_actions_are_writes() {
    // `commit` and `commits` are also objects of a read: a history viewer
    // reads, while a tool whose action commits is still a write.
    for name in [
        "get_commit",
        "list_commits",
        "get_commits",
        "get_commit_diff",
    ] {
        assert!(mcp_tool_is_read_only(name, None, false), "{name}");
        assert!(mcp_tool_is_read_only(name, Some(true), false), "{name}");
    }
    for name in ["commit", "commit_changes", "create_commit"] {
        assert!(!mcp_tool_is_read_only(name, None, false), "{name}");
        assert!(
            !mcp_tool_is_read_only(name, Some(true), false),
            "{name} is mislabelled read-only"
        );
    }
}

#[test]
fn an_allow_rule_never_makes_an_ambiguous_form_ask() {
    let allow_shell = |prefix: &str| RuleView {
        effect: RuleEffect::Allow,
        tool: neha_loop::tools::SHELL.to_owned(),
        command_prefix: Some(prefix.to_owned()),
        ..ask(neha_loop::tools::SHELL, None, None)
    };
    let command = call(
        neha_loop::tools::SHELL,
        json!({"command": "git status && npm test"}),
    );
    assert!(
        !ambiguous_rule_at(
            &command,
            std::slice::from_ref(&allow_shell("git")),
            None,
            neha::folder::PathStyle::Posix,
        ),
        "an Allow rule states the action runs; no ask rule can be bypassed"
    );
    let piped = call(
        neha_loop::tools::SHELL,
        json!({"command": "cat a | grep b"}),
    );
    assert!(!ambiguous_rule_at(
        &piped,
        &[allow_shell("cat")],
        None,
        neha::folder::PathStyle::Posix,
    ));

    // The same form asks again as soon as an ask rule exists to defeat.
    let dangerous = call(
        neha_loop::tools::SHELL,
        json!({"command": "git status && rm -rf /"}),
    );
    let ask_shell = RuleView {
        effect: RuleEffect::Ask,
        tool: neha_loop::tools::SHELL.to_owned(),
        command_prefix: None,
        ..ask(neha_loop::tools::SHELL, None, None)
    };
    assert!(ambiguous_rule_at(
        &dangerous,
        &[allow_shell("git"), ask_shell],
        None,
        neha::folder::PathStyle::Posix,
    ));
    let ask_rm = RuleView {
        effect: RuleEffect::Ask,
        tool: neha_loop::tools::SHELL.to_owned(),
        command_prefix: Some("rm".to_owned()),
        ..ask(neha_loop::tools::SHELL, None, None)
    };
    assert!(ambiguous_rule_at(
        &dangerous,
        std::slice::from_ref(&ask_rm),
        None,
        neha::folder::PathStyle::Posix,
    ));
}

#[test]
fn a_windows_non_ascii_path_asks_only_when_an_ask_rule_exists() {
    let allow = RuleView {
        effect: RuleEffect::Allow,
        tool: neha_loop::tools::WRITE_FILE.to_owned(),
        path_prefix: Some("docs".to_owned()),
        ..ask(neha_loop::tools::WRITE_FILE, None, None)
    };
    let report = call(neha_loop::tools::WRITE_FILE, json!({"path": "报告.md"}));
    assert!(
        !ambiguous_rule_at(
            &report,
            std::slice::from_ref(&allow),
            None,
            neha::folder::PathStyle::Windows,
        ),
        "only an Allow rule is no rule an ambiguous form could circumvent"
    );
    let ask_write = RuleView {
        effect: RuleEffect::Ask,
        tool: neha_loop::tools::WRITE_FILE.to_owned(),
        path_prefix: None,
        ..ask(neha_loop::tools::WRITE_FILE, None, None)
    };
    assert!(ambiguous_rule_at(
        &report,
        &[allow, ask_write],
        None,
        neha::folder::PathStyle::Windows,
    ));
}
#[test]
fn a_shell_rule_covers_the_same_process_start_command() {
    let start = call(
        neha_loop::tools::PROCESS_START,
        serde_json::json!({"command": "git status"}),
    );
    assert!(
        super::rule_matches_at_for(
            &ask("shell", Some("git"), None),
            &start,
            None,
            None,
            PathStyle::Posix,
        ),
        "the User's shell rule judges the same managed start"
    );
    assert!(
        !super::rule_matches_at_for(
            &ask("shell", Some("npm"), None),
            &start,
            None,
            None,
            PathStyle::Posix,
        ),
        "another command's rule does not"
    );
    let allow_git = RuleView {
        effect: RuleEffect::Allow,
        tool: neha_loop::tools::SHELL.to_owned(),
        command_prefix: Some("git".to_owned()),
        ..ask(neha_loop::tools::SHELL, None, None)
    };
    assert!(
        rule_matches_at_for(&allow_git, &start, None, None, PathStyle::Posix),
        "an Allow shell rule covers the same managed start at a word boundary"
    );
    let compound = call(
        neha_loop::tools::PROCESS_START,
        serde_json::json!({"command": "git status; rm -rf /"}),
    );
    assert!(
        !rule_matches_at_for(&allow_git, &compound, None, None, PathStyle::Posix),
        "the managed start gets the same compound-form refusal"
    );
}

fn shell_view(tool: &str, command: &str) -> neha_record::state::ApprovalView {
    neha_record::state::ApprovalView {
        approval: Id::new(),
        run: Id::new(),
        bot: Id::new(),
        computer: Id::new(),
        chat: Id::new(),
        thread: None,
        subagent_title: None,
        acting: Id::new(),
        action: Id::new(),
        index: 0,
        step: 1,
        call: "c1".to_owned(),
        tool: tool.to_owned(),
        arguments: serde_json::json!({ "command": command }),
        summary: "run".to_owned(),
        reason: neha::record::ApprovalReason::Rule,
        ambiguous: false,
        rule: None,
        lasting_scope: None,
        lasting_scope_display: None,
        server: None,
        skill: None,
        script: None,
        script_sha256: None,
        grant_folder: None,
        read_grant_folder: None,
        cwd: None,
        path_style: None,
        ssh_settings: None,
        transfer_from: None,
        transfer_from_settings: None,
        ssh_host_key_fingerprint: None,
        mcp_url_plan: None,
        cautions: Vec::new(),
        decided: None,
        expires_at: None,
        review_reason: None,
        review_context: None,
        review_unavailable: false,
        review_failed: false,
        http_fill_origin: None,
        app: None,
        outgoing_draft: None,
        decided_outgoing_draft: None,
        expired: false,
        handoff: false,
        seq: Seq::from_i64(2).unwrap(),
    }
}

#[test]
fn an_always_allow_on_process_start_writes_a_shell_rule() {
    let mut view = shell_view(neha_loop::tools::PROCESS_START, "npm test");
    view.reason = neha::record::ApprovalReason::FirstUseLocal;
    view.decided = Some(true);
    let rule = super::derived_rule(&view, None, PathStyle::Posix).expect("a rule");
    assert_eq!(
        rule.tool,
        neha_loop::tools::SHELL,
        "the lasting answer is a shell rule, so one consent covers both tools"
    );
    assert_eq!(rule.command_prefix.as_deref(), Some("npm test"));

    // A card resumed after a restart reads its recorded scope, including a
    // managed start's scope, without re-deriving it.
    view.lasting_scope = Some(neha::record::ApprovalScope::Shell {
        prefix: "make".to_owned(),
    });
    let recorded = recorded_derived_rule(&view, PathStyle::Posix).expect("recorded rule");
    assert_eq!(recorded.tool, neha_loop::tools::SHELL);
    assert_eq!(recorded.command_prefix.as_deref(), Some("make"));

    // Without a recorded scope a managed start still offers no lasting rule.
    view.lasting_scope = None;
    assert!(recorded_derived_rule(&view, PathStyle::Posix).is_err());
}

#[test]
fn shell_prefix_derivation_is_tight_and_shared_with_the_card_scope() {
    use neha::record::ApprovalScope;

    let cases: &[(&str, PathStyle, Option<&str>)] = &[
        ("git status", PathStyle::Posix, Some("git status")),
        ("git status --short", PathStyle::Posix, Some("git status")),
        ("/usr/bin/git status", PathStyle::Posix, Some("git status")),
        ("cargo test", PathStyle::Posix, Some("cargo test")),
        ("npm test", PathStyle::Posix, Some("npm test")),
        ("pnpm install", PathStyle::Posix, Some("pnpm install")),
        ("yarn build", PathStyle::Posix, Some("yarn build")),
        ("kubectl get pods", PathStyle::Posix, Some("kubectl get")),
        ("gh pr view 1", PathStyle::Posix, Some("gh pr")),
        ("docker run alpine", PathStyle::Posix, Some("docker run")),
        (
            "docker compose up -d",
            PathStyle::Posix,
            Some("docker compose up"),
        ),
        (
            "neha task list --json",
            PathStyle::Posix,
            Some("neha task list"),
        ),
        (
            "neha page show abc",
            PathStyle::Posix,
            Some("neha page show"),
        ),
        (
            "neha file put checkout.png",
            PathStyle::Posix,
            Some("neha file put"),
        ),
        ("make all", PathStyle::Posix, Some("make")),
        ("/usr/bin/make all", PathStyle::Posix, Some("make")),
        (
            "cargo test 2>&1 | tail -n 20",
            PathStyle::Posix,
            Some("cargo test"),
        ),
        ("echo 'a; b'", PathStyle::Posix, Some("echo")),
        (
            r"C:\tools\git.exe status",
            PathStyle::Windows,
            Some("git status"),
        ),
        (
            r"Get-ChildItem C:\Users",
            PathStyle::Windows,
            Some("get-childitem"),
        ),
        ("", PathStyle::Posix, None),
        ("   ", PathStyle::Posix, None),
        ("sh -c 'echo hi'", PathStyle::Posix, None),
        ("bash script.sh", PathStyle::Posix, None),
        ("zsh", PathStyle::Posix, None),
        ("fish -c ls", PathStyle::Posix, None),
        ("cmd /c dir", PathStyle::Posix, None),
        ("powershell -Command dir", PathStyle::Posix, None),
        ("pwsh.exe -c ls", PathStyle::Windows, None),
        ("python3.12 script.py", PathStyle::Posix, None),
        ("/usr/bin/python3.12 script.py", PathStyle::Posix, None),
        ("node app.js", PathStyle::Posix, None),
        ("ruby x.rb", PathStyle::Posix, None),
        ("perl x.pl", PathStyle::Posix, None),
        ("rm -rf target", PathStyle::Posix, None),
        ("/bin/rm target", PathStyle::Posix, None),
        ("mv a b", PathStyle::Posix, None),
        ("dd if=a of=b", PathStyle::Posix, None),
        ("curl https://example.com", PathStyle::Posix, None),
        ("wget https://example.com", PathStyle::Posix, None),
        ("sudo ls", PathStyle::Posix, None),
        ("env FOO=bar ls", PathStyle::Posix, None),
        ("xargs rm", PathStyle::Posix, None),
        ("nohup make", PathStyle::Posix, None),
    ];
    for &(command, style, expected) in cases {
        let card = lasting_scope_at(
            &call(
                neha_loop::tools::SHELL,
                serde_json::json!({"command": command}),
            ),
            None,
            style,
        );
        let derived = derived_rule(&shell_view(neha_loop::tools::SHELL, command), None, style);
        match expected {
            Some(prefix) => {
                assert_eq!(
                    card,
                    Some(ApprovalScope::Shell {
                        prefix: prefix.to_owned()
                    }),
                    "card scope for {command:?}"
                );
                let derived = derived.unwrap_or_else(|error| panic!("{command:?}: {error}"));
                assert_eq!(derived.tool, neha_loop::tools::SHELL, "{command:?}");
                assert_eq!(
                    derived.command_prefix.as_deref(),
                    Some(prefix),
                    "derived rule for {command:?}"
                );
            }
            None => {
                assert_eq!(card, None, "card scope for {command:?}");
                assert!(derived.is_err(), "{command:?} must derive no lasting rule");
            }
        }
    }

    // The remaining refusals: wrappers the first matrix left out, leading
    // environment assignments, unsafe compound syntax, and subcommand CLIs
    // without a clean subcommand.
    for command in [
        "timeout 5 make",
        "time make",
        "npx cowsay hi",
        "exec make",
        "eval make",
        "open file",
        "start calc",
        "command rm -rf /",
        "cd /tmp",
        "export PATH=/tmp",
        "FOO=bar git status",
        "FOO=1 make",
        "git status; rm -rf /",
        "git status && rm x",
        "git status || true",
        "git status $(rm x)",
        "git status `whoami`",
        "git status > out",
        "git status < in",
        "git status | sh",
        "git status | rm x",
        "git status\nrm x",
        "git",
        "git -C /repo status",
        "git --version",
        "npm --prefix /tmp test",
        "docker compose",
        "docker compose -f x up",
        "neha",
        "neha task",
        "neha --help",
        "neha task --bad",
        "$CMD foo",
        "! git status",
    ] {
        let style = PathStyle::Posix;
        assert_eq!(
            lasting_scope_at(
                &call(
                    neha_loop::tools::SHELL,
                    serde_json::json!({"command": command})
                ),
                None,
                style,
            ),
            None,
            "{command:?} must offer no lasting scope"
        );
        assert!(
            derived_rule(&shell_view(neha_loop::tools::SHELL, command), None, style).is_err(),
            "{command:?} must derive no lasting rule"
        );
    }

    // PROCESS_START shares the same prefix and persists as a shell rule.
    let start = call(
        neha_loop::tools::PROCESS_START,
        serde_json::json!({"command": "git status"}),
    );
    assert_eq!(
        lasting_scope_at(&start, None, PathStyle::Posix),
        Some(ApprovalScope::Shell {
            prefix: "git status".to_owned()
        })
    );
    let derived = derived_rule(
        &shell_view(neha_loop::tools::PROCESS_START, "git status"),
        None,
        PathStyle::Posix,
    )
    .expect("a managed start derives a rule");
    assert_eq!(derived.tool, neha_loop::tools::SHELL);
    assert_eq!(derived.command_prefix.as_deref(), Some("git status"));
}

mod read_tests {
    use neha::folder::PathStyle;
    use neha::record::ApprovalScope;
    use neha_loop::RecordedCall as LoopCall;
    use serde_json::json;

    use neha_record::state::AccessView;

    use crate::approval::{ReadDecision, ReadTarget, read_grant_for};

    fn access() -> AccessView {
        AccessView {
            full_access: false,
            grants: Vec::new(),
            read_grants: Vec::new(),
            cwd_writable: true,
            computers: Vec::new(),
        }
    }

    fn report() -> neha::computer::ReadIsolationReport {
        neha::computer::ReadIsolationReport {
            workspace: Some("/home/ada/Neha".to_owned()),
            home: Some("/home/ada".to_owned()),
            toolchain: vec!["/home/ada/.rustup/toolchains".to_owned()],
            system: vec!["/usr".to_owned(), "/etc".to_owned()],
            denied: vec![
                "/home/ada/.ssh".to_owned(),
                "/home/ada/.config/neha".to_owned(),
            ],
            case_insensitive: false,
        }
    }

    fn call(tool: &str, path: &str) -> LoopCall {
        LoopCall {
            tool: tool.to_owned(),
            arguments: json!({"path": path}),
            ..LoopCall::default()
        }
    }

    fn decide<'a>(
        access: &'a AccessView,
        cwd: Option<&'a str>,
        call: &'a LoopCall,
        report: &'a neha::computer::ReadIsolationReport,
    ) -> ReadDecision {
        read_grant_for(ReadTarget {
            access,
            cwd,
            call,
            style: neha::folder::PathStyle::Posix,
            workspace: report.workspace.as_deref(),
            bot: "bot-1",
            isolation: Some(report),
        })
    }

    #[test]
    fn reads_the_machine_already_allows_ask_nothing() {
        let mut access = access();
        access.grants = vec!["/data/shared".to_owned()];
        access.read_grants = vec!["/data/library".to_owned()];
        for path in [
            // The Bot's own folder, resolved from the Workspace report.
            "/home/ada/Neha/bot-1/notes.txt",
            "/data/shared/report.md",
            "/data/library/book.txt",
            "/home/ada/.rustup/toolchains/stable/bin/rustc",
            "/etc/hostname",
            "/usr/bin/env",
        ] {
            assert_eq!(
                decide(&access, None, &call("read_file", path), &report()),
                ReadDecision::Allowed,
                "{path}"
            );
        }
        // A relative path with no run directory sits in the Bot's folder.
        assert_eq!(
            decide(&access, None, &call("read_file", "notes.txt"), &report()),
            ReadDecision::Allowed
        );
        // A full-access Bot reads as the machine user.
        let mut full = access.clone();
        full.full_access = true;
        assert_eq!(
            decide(
                &full,
                None,
                &call("read_file", "/home/ada/notes.txt"),
                &report()
            ),
            ReadDecision::Allowed
        );
    }

    #[test]
    fn a_read_outside_the_allowlist_asks_for_the_folder() {
        let access = access();
        // The home holds `~/.ssh`, so the card may allow this read once but
        // cannot widen over the protected store.
        assert_eq!(
            decide(
                &access,
                None,
                &call("read_file", "/home/ada/notes.txt"),
                &report()
            ),
            ReadDecision::Ask {
                folder: "/home/ada".to_owned(),
                lasting: None,
            }
        );
        // A folder without a protected store offers the lasting read-only
        // grant.
        assert_eq!(
            decide(
                &access,
                None,
                &call("read_file", "/srv/notes.txt"),
                &report()
            ),
            ReadDecision::Ask {
                folder: "/srv".to_owned(),
                lasting: Some(ApprovalScope::ReadGrant {
                    folder: "/srv".to_owned()
                }),
            }
        );
        // Listing a folder names that folder itself, so a lasting answer
        // covers exactly what the Bot listed.
        assert_eq!(
            decide(
                &access,
                None,
                &call("list_files", "/home/ada/projects"),
                &report()
            ),
            ReadDecision::Ask {
                folder: "/home/ada/projects".to_owned(),
                lasting: Some(ApprovalScope::ReadGrant {
                    folder: "/home/ada/projects".to_owned()
                }),
            }
        );
    }

    #[test]
    fn a_relative_climb_out_of_the_bot_folder_asks() {
        // `..` from the Bot's folder reaches the Workspace, which the daemon
        // does not allow; the Space must not wave it through as "inside the
        // Bot's folder".
        assert_eq!(
            decide(
                &access(),
                None,
                &call("read_file", "../other-bot/notes.txt"),
                &report()
            ),
            ReadDecision::Ask {
                folder: "/home/ada/Neha/other-bot".to_owned(),
                lasting: Some(ApprovalScope::ReadGrant {
                    folder: "/home/ada/Neha/other-bot".to_owned()
                }),
            }
        );
    }

    #[test]
    fn a_dot_dot_that_stays_inside_the_bot_folder_is_readable() {
        assert_eq!(
            decide(
                &access(),
                None,
                &call("read_file", "sub/../notes.txt"),
                &report()
            ),
            ReadDecision::Allowed
        );
    }

    #[test]
    fn a_run_directory_is_readable() {
        let access = access();
        assert_eq!(
            decide(
                &access,
                Some("/data/project"),
                &call("read_file", "notes.txt"),
                &report()
            ),
            ReadDecision::Allowed
        );
        assert_eq!(
            decide(
                &access,
                Some("/data/project"),
                &call("read_file", "/data/other/notes.txt"),
                &report()
            ),
            ReadDecision::Ask {
                folder: "/data/other".to_owned(),
                lasting: Some(ApprovalScope::ReadGrant {
                    folder: "/data/other".to_owned()
                }),
            }
        );
    }

    #[test]
    fn a_protected_path_is_refused_without_a_card() {
        for path in [
            "/home/ada/.ssh/id_ed25519",
            "/home/ada/.config/neha/credential.json",
        ] {
            match decide(&access(), None, &call("read_file", path), &report()) {
                ReadDecision::Refused(reason) => {
                    assert!(
                        reason.contains("the path is hidden from this Computer"),
                        "{reason}"
                    );
                    assert!(reason.ends_with(path), "{reason}");
                }
                other => panic!("{path} must be refused, got {other:?}"),
            }
        }
    }

    #[test]
    fn a_case_insensitive_machine_refuses_a_protected_store_under_any_spelling() {
        // macOS APFS names `~/.SSH` and `~/.ssh` one directory, and
        // `~/LIBRARY/Keychains` and `~/Library/Keychains` likewise. The Space
        // must refuse both before writing a card the machine would only deny.
        let mac = neha::computer::ReadIsolationReport {
            workspace: Some("/Users/ada/Neha".to_owned()),
            home: Some("/Users/ada".to_owned()),
            toolchain: vec!["/Users/ada/.rustup/toolchains".to_owned()],
            system: vec!["/usr".to_owned(), "/etc".to_owned()],
            denied: vec![
                "/Users/ada/.ssh".to_owned(),
                "/Users/ada/Library/Keychains".to_owned(),
            ],
            case_insensitive: true,
        };
        for path in [
            "/Users/ada/.SSH/id_ed25519",
            "/Users/ada/LIBRARY/Keychains/login.keychain-db",
        ] {
            match decide(&access(), None, &call("read_file", path), &mac) {
                ReadDecision::Refused(reason) => {
                    assert!(reason.ends_with(path), "{reason}");
                }
                other => panic!("{path} must be refused, got {other:?}"),
            }
        }
        // A case-sensitive machine keeps the spellings apart: the same read
        // asks for the folder instead of being refused outright.
        let linux = neha::computer::ReadIsolationReport {
            case_insensitive: false,
            ..mac.clone()
        };
        assert!(matches!(
            decide(
                &access(),
                None,
                &call("read_file", "/Users/ada/.SSH/id_ed25519"),
                &linux
            ),
            ReadDecision::Ask { .. }
        ));
        // A grant spelled in another case still covers a read on the
        // case-insensitive machine, so no spurious card is raised.
        let mut granting = access();
        granting.read_grants.push("/Users/ada/Documents".to_owned());
        assert_eq!(
            decide(
                &granting,
                None,
                &call("read_file", "/Users/ada/DOCUMENTS/notes.txt"),
                &mac
            ),
            ReadDecision::Allowed
        );
    }

    #[test]
    fn a_daemon_without_a_report_asks_nothing() {
        let access = access();
        let call = call("read_file", "/home/ada/notes.txt");
        assert_eq!(
            read_grant_for(ReadTarget {
                access: &access,
                cwd: None,
                call: &call,
                style: neha::folder::PathStyle::Posix,
                workspace: None,
                bot: "bot-1",
                isolation: None,
            }),
            ReadDecision::Allowed
        );
    }

    #[test]
    fn windows_paths_use_the_same_judgment() {
        let access = access();
        let mut report = report();
        report.workspace = Some(r"C:\Users\Ada\Neha".to_owned());
        report.home = Some(r"C:\Users\Ada".to_owned());
        report.toolchain = vec![r"C:\Users\Ada\.rustup\toolchains".to_owned()];
        report.system = vec![r"C:\Windows".to_owned()];
        report.denied = vec![r"C:\Users\Ada\.ssh".to_owned()];
        let decide = |path: &str| {
            read_grant_for(ReadTarget {
                access: &access,
                cwd: None,
                call: &call("read_file", path),
                style: neha::folder::PathStyle::Windows,
                workspace: report.workspace.as_deref(),
                bot: "bot-1",
                isolation: Some(&report),
            })
        };
        assert_eq!(
            decide(r"C:\Users\Ada\Neha\bot-1\notes.txt"),
            ReadDecision::Allowed
        );
        assert_eq!(decide(r"C:\Windows\win.ini"), ReadDecision::Allowed);
        assert_eq!(
            decide(r"C:\Users\Ada\notes.txt"),
            ReadDecision::Ask {
                folder: r"C:\Users\Ada".to_owned(),
                lasting: None,
            }
        );
        assert_eq!(
            decide(r"C:\Work\notes.txt"),
            ReadDecision::Ask {
                folder: r"C:\Work".to_owned(),
                lasting: Some(ApprovalScope::ReadGrant {
                    folder: r"C:\Work".to_owned()
                }),
            }
        );
        assert!(matches!(
            decide(r"C:\Users\Ada\.ssh\id_ed25519"),
            ReadDecision::Refused(_)
        ));
    }

    #[test]
    fn a_read_grant_scope_is_shown_with_its_folder() {
        let scope = ApprovalScope::ReadGrant {
            folder: "/home/ada/notes\n".to_owned(),
        };
        assert_eq!(
            crate::approval::display_scope(&scope),
            ApprovalScope::ReadGrant {
                folder: "/home/ada/notes\\n".to_owned()
            }
        );
    }

    #[test]
    fn a_read_only_shell_command_is_classified_conservatively() {
        for command in [
            "pwd",
            "pwd; ls -a",
            "ls -la",
            "ls -a",
            "rg foo src",
            "cat notes.txt | head -n 5",
            "git status",
            "git log --oneline -5",
            "git branch --list",
            "git branch --list -a",
            "grep -R todo src && wc -l src/lib.rs",
            "ls | sort",
            "sort -r",
            "find . -name '*.rs'",
            "grep -R 'todo' src",
            "env",
            "env FOO=bar",
            "printenv PATH",
            "date",
            "date -u",
            "printf hello",
            "printf 'hello\\n'",
        ] {
            assert!(
                crate::approval::is_read_only_shell_command(command),
                "{command} is read-only"
            );
        }
        for command in [
            "ls; rm -rf /",
            "echo hi > out.txt",
            "cat notes.txt >> notes.txt",
            "echo $(whoami)",
            "echo `whoami`",
            "find . -delete",
            "find '-delete'",
            "find \"-delete\"",
            "'rm' -rf /",
            "sudo ls",
            "rg '--pre' cat pattern",
            "ls -- /tmp",
            "fd '-x' rm",
            "tree '-o' /tmp/report.txt",
            "file '-C'",
            "date '-s2020-01-01'",
            "find . -exec rm {} ;",
            "fd -x rm",
            "fd --exec=rm",
            "fd --exec-batch=rm",
            "fd -xrm",
            "rg --pre cat pattern",
            "git branch new-branch",
            "git log --output=log.txt",
            "git diff --ext-diff",
            "git show --textconv",
            "env rm -rf /",
            "env -S'rm -rf /'",
            "env --split-string=rm -rf /",
            "date -s 2020-01-01",
            "date -s2020-01-01",
            "date --se=2020-01-01",
            "file -C",
            "file --compile",
            "tree -aoreport.txt",
            "hostname evil",
            "tree -o report.txt",
            "tree -oreport.txt",
            "tree --out=report.txt",
            "sleep 10 &",
            "echo 'unbalanced",
            "date *",
            "file *",
            "ls *.rs",
            "find . -name *.rs",
            "grep -R $PATTERN src",
            "grep -R \"$PATTERN\" src",
            "ls | sh",
            // Unicode quotes and dashes tokenize differently in PowerShell
            // and POSIX shells than ASCII knows.
            "rg “--pre=probe.cmd” x",
            "fd “-x” whoami",
            "git diff “--output=C:/tmp/a”",
            "echo 'a’ $env:USERNAME ‘b'",
            "ls –la",
            // `cmd.exe` and its fallback path.
            "find . -^d^e^l^e^t^e",
            "echo %PATH%",
            // `printf -v` rewrites shell variables in bash and other shells.
            "printf -v PATH /tmp/evil; ls",
            "printf -v HOME /tmp/evil; git status",
            // Option checks on commands that can still write or run a program.
            "git status --help",
            "git branch --list -D main",
            "git branch --list -d old",
            "git branch --list -m old new",
            "git branch --list -M old new",
            "git branch --list -c old new",
            "git branch --list -C old new",
            "git branch --list -f main",
            "git branch --list -u origin/main",
            "git branch --list -aD main",
            "sort -o out.txt",
            "sort -oout.txt",
            "sort --output=out.txt",
            "date 010100002026",
            "",
        ] {
            assert!(
                !crate::approval::is_read_only_shell_command(command),
                "{command:?} must not classify as read-only"
            );
        }
    }

    #[test]
    fn a_read_only_shell_command_allows_posix_stderr_home_find_groups_and_command_lookup() {
        for command in [
            "whoami; hostname; echo ---; ls -a ~ 2>/dev/null | head -40; echo ---; ls -a ~/.config 2>/dev/null; echo ---; find ~ -maxdepth 4 \\( -iname \"*mail*\" -o -iname \"*imap*\" -o -iname \"*smtp*\" -o -iname \"*thunderbird*\" \\) 2>/dev/null | head -30",
            "command -v himalaya 2>&1",
            "command -v himalaya",
            "command -v foo bar",
            "ls ~",
            "ls ~/dir",
            "ls 2>/dev/null | head -5",
            "ls 2>&1; pwd",
            "find . \\( -name a \\)",
        ] {
            assert!(
                crate::approval::is_read_only_shell_command(command),
                "{command:?} must stay read-only"
            );
        }
    }

    #[test]
    fn a_read_only_shell_command_refuses_unsafe_redirect_home_find_and_command_forms() {
        for command in [
            "ls > /tmp/out",
            "ls 2>/tmp/err",
            "ls 2>>/dev/null",
            "ls 1>/dev/null",
            "ls 2>&1>file",
            "ls 2>/dev/null>out",
            "ls x2>/dev/null",
            "ls 2>/dev/nullx",
            "echo \"2>/dev/null\"",
            "echo '2>/dev/null'",
            "ls 2>/dev/null &",
            "ls 2>/dev/null&",
            "ls 2>&1&",
            "ls 2>/dev/null; rm -rf /",
            "2>/dev/null",
            "ls ~root",
            "ls foo~bar",
            "ls ~/foo~bar",
            "find . -delete",
            "find . -exec rm {} +",
            "(ls)",
            "echo $(whoami)",
            "find . \\( -name a \\) -delete",
            "find . \\( -name a \\) -exec rm {} +",
            "ls \\(",
            "sh -c 'find . \\( -name a \\)'",
            "command rm -rf /",
            "command -v",
            "command -v -p ls",
            "command -v ls -x",
        ] {
            assert!(
                !crate::approval::is_read_only_shell_command(command),
                "{command:?} must not classify as read-only"
            );
        }
        // On Windows, `2>/dev/null` and `2>$null` stay refused because
        // `cmd.exe` fallback would open a file on disk, while `2>&1` merges
        // stderr into stdout in both PowerShell and `cmd.exe`.
        assert!(crate::approval::is_read_only_shell_command_for(
            "ls 2>&1",
            PathStyle::Windows
        ));
        assert!(crate::approval::is_read_only_shell_command_for(
            r"Get-ChildItem C:\Users 2>&1",
            PathStyle::Windows
        ));
        for command in [
            "ls 2>/dev/null",
            "Get-ChildItem 2>$null",
            "ls ~",
            "ls ~/.config",
            "find . \\( -name a \\)",
        ] {
            assert!(
                !crate::approval::is_read_only_shell_command_for(command, PathStyle::Windows),
                "{command:?} must not classify as read-only on Windows"
            );
        }
    }

    #[test]
    fn a_read_only_shell_command_refuses_powershell_and_windows_bypasses() {
        // PowerShell folds an unquoted comma into separate array elements and
        // splats an unquoted `@`; the same text would look like one harmless
        // quoted word to an ASCII splitter.
        for command in [
            r#"rg "a","--pre=evil.cmd" x"#,
            r#"fd "a","-x","calc.exe""#,
            r#"git diff "a","--output=C:/evil.txt""#,
            r#"git branch --list "a","-D","main""#,
            r#"env "a=1","calc.exe""#,
            "rg @args x",
            "fd @paths",
            "env @args",
            "date @args",
        ] {
            assert!(
                !crate::approval::is_read_only_shell_command_for(command, PathStyle::Posix),
                "POSIX and PowerShell both must refuse {command:?}"
            );
            assert!(
                !crate::approval::is_read_only_shell_command_for(command, PathStyle::Windows),
                "Windows must refuse {command:?}"
            );
        }

        // `cmd.exe` does not treat `'` as quoting, so the ASCII single-quoted
        // words PowerShell's own read-only commands do not need are refused.
        for command in [
            "rg 'a --pre=evil.cmd b' x",
            "fd 'a -x calc.exe b'",
            "find . 'a -delete b'",
            "grep 'foo' src",
            "find . -name '*.rs'",
        ] {
            assert!(
                !crate::approval::is_read_only_shell_command_for(command, PathStyle::Windows),
                "Windows must refuse the single-quoted form {command:?}"
            );
        }
        // POSIX shells still read the same normal quoting as one literal word.
        for command in [
            "grep -R 'todo' src",
            "find . -name '*.rs'",
            "printf 'hello\\n'",
        ] {
            assert!(
                crate::approval::is_read_only_shell_command_for(command, PathStyle::Posix),
                "POSIX quoting stays read-only for {command:?}"
            );
        }
        // A plain Windows read-only pipeline without single quotes still passes.
        assert!(crate::approval::is_read_only_shell_command_for(
            r#"rg "a,b" src"#,
            PathStyle::Windows
        ));
    }

    #[test]
    fn windows_backslashes_are_path_separators_not_escapes() {
        // A Windows backslash is a literal path separator, not the POSIX
        // escape that would fold a space into the preceding word and hide the
        // flag or command that follows.
        for command in [
            r"fd .\ -x calc.exe",
            r"find .\ -delete",
            r"rg foo\ --pre=calc.exe .",
            r"env a=b\ calc.exe",
            r"Get-ChildItem C:\Users\ -OutFile out.txt",
            r#"fd "a\" -x calc.exe \"""#,
            r#"fd "a \" " -x calc.exe ""#,
            r#"fd "a\" " -x calc.exe ""#,
            r#"rg "a \" " --pre=calc.exe . ""#,
            r#"find "a \" " -delete ""#,
            r#"git status "a \" " --output=pwn ""#,
            r#"neha page show "a\"" --out=pwn ""#,
            r#"fd "a"" -x calc.exe ""b""#,
            r#"rg "a"" --pre=calc.exe . ""b""#,
            r#"find "a"" -delete ""b""#,
            r#"git diff "a"" --output=pwn ""b""#,
            r#"sort "a"" /o out.txt ""b""#,
            r#"neha page show "a"" --out=pwn ""b""#,
            "neha page show /foo",
            "sort /o out.txt",
            "sort /O out.txt",
            r"Get-ChildItem C:\Users\ -OutVariable leaked",
            r"Get-ChildItem C:\Users\ -Wait",
            r"cat notes.txt -OutVariable leaked",
            r"pwd -Wait",
            "where notes.txt",
            "WHERE notes.txt",
        ] {
            assert!(
                !crate::approval::is_read_only_shell_command_for(command, PathStyle::Windows),
                "Windows must refuse {command:?}"
            );
        }
        for command in [
            r#"Get-ChildItem "C:\Users\""#,
            r"Get-ChildItem C:\Users\",
            r#"cd "C:\Users\" && dir"#,
            r#"cd "C:\Users\" && ls"#,
            r#"ls "C:\Program Files\""#,
            r"ls C:\Users -Name",
            r"dir C:\Users",
        ] {
            assert!(
                crate::approval::is_read_only_shell_command_for(command, PathStyle::Windows),
                "Windows must allow the trailing-backslash path in {command:?}"
            );
        }
        // POSIX behavior is unchanged: an unquoted backslash still makes the
        // pipeline ambiguous and fails closed.
        for command in [
            r"fd .\ -x calc.exe",
            r"find .\ -delete",
            r"rg foo\ --pre=calc.exe .",
            r"env a=b\ calc.exe",
            r"Get-ChildItem C:\Users\ -OutFile out.txt",
            r#"fd "a\" -x calc.exe \"""#,
            r#"Get-ChildItem "C:\Users\""#,
        ] {
            assert!(
                !crate::approval::is_read_only_shell_command(command),
                "POSIX keeps refusing {command:?}"
            );
        }
    }

    #[test]
    fn a_read_only_shell_command_refuses_unicode_quotes_dashes_and_controls() {
        // PowerShell treats the Unicode quotation marks as quotes and POSIX
        // shells treat the Unicode dashes as option prefixes, so every
        // character that changes the words the classifier and the shell parse
        // fails closed.
        for quote in [
            '\u{2018}', '\u{2019}', '\u{201A}', '\u{201B}', '\u{201C}', '\u{201D}', '\u{201E}',
            '\u{201F}', '\u{2032}', '\u{2033}', '\u{2034}', '\u{2035}', '\u{2036}', '\u{2037}',
            '\u{2039}', '\u{203A}', '\u{00AB}', '\u{00BB}', '\u{FF02}', '\u{FF07}', '\u{300C}',
            '\u{300D}', '\u{300E}', '\u{300F}',
        ] {
            let command = format!("echo {quote}hi{quote}");
            assert!(
                !crate::approval::is_read_only_shell_command(&command),
                "{quote:?} must not classify as read-only"
            );
        }
        for dash in [
            '\u{2010}', '\u{2011}', '\u{2012}', '\u{2013}', '\u{2014}', '\u{2015}', '\u{2212}',
            '\u{FE58}', '\u{FE63}', '\u{FF0D}',
        ] {
            let command = format!("ls {dash}la");
            assert!(
                !crate::approval::is_read_only_shell_command(&command),
                "{dash:?} must not classify as read-only"
            );
        }
        for space in [
            '\u{0081}', '\u{0085}', '\u{00A0}', '\u{1680}', '\u{2003}', '\u{2028}', '\u{2029}',
            '\u{202F}', '\u{205F}', '\u{3000}',
        ] {
            for command in [format!("ls{space}la"), format!("ls {space}la")] {
                assert!(
                    !crate::approval::is_read_only_shell_command(&command),
                    "{space:?} in {command:?} must not classify as read-only"
                );
            }
        }
    }

    #[test]
    fn a_system_inspection_pipeline_is_read_only_and_carries_no_caution() {
        // The inspection a Bot runs once it is bound to a computer; `echo
        // '---'` separates the sections.
        let inspection = "uptime; echo '---'; nproc; echo '---'; free -h; echo '---'; df -h; echo '---'; uname -a";
        assert!(crate::approval::is_read_only_shell_command_for(
            inspection,
            PathStyle::Posix
        ));
        assert_eq!(
            crate::approval::cautions_for_call(
                neha_loop::tools::SHELL,
                &json!({"command": inspection})
            ),
            Vec::new(),
            "the inspection changes nothing, so it carries no caution"
        );
        // The same pipeline with a redirection, a substitution, or a command
        // outside the list stays a mutation and keeps the caution.
        for command in [
            format!("{inspection} > report.txt"),
            "uptime; echo $(nproc)".to_owned(),
            "uptime; nproc; curl https://example.com".to_owned(),
            "df -h; mkfs.ext4 /dev/sda1".to_owned(),
        ] {
            assert!(
                !crate::approval::is_read_only_shell_command(&command),
                "{command:?} must not classify as read-only"
            );
            assert_eq!(
                crate::approval::cautions_for_call(
                    neha_loop::tools::SHELL,
                    &json!({"command": command.as_str()})
                ),
                vec![crate::approval::Caution::NotUndoable],
                "{command:?} keeps the caution"
            );
        }
    }

    #[test]
    fn system_observation_commands_pass_only_observe_only_options() {
        for command in [
            "uptime",
            "uptime -p",
            "uptime --since",
            "nproc",
            "nproc --all",
            "free",
            "free -h",
            "free -b -l -t -w",
            "df",
            "df -h",
            "df -h /",
            "df -aH -T -t ext4",
            "df --all --type=ext4",
            "du",
            "du -h -d 1",
            "du -sh --human-readable .",
            "du --max-depth=1 /var/log",
            "id",
            "id -un",
            "id root",
            "lscpu",
            "lscpu -e -b",
            "lscpu --json --all",
            "lsblk",
            "lsblk -o NAME",
            "lsblk -o 'NAME,SIZE,MOUNTPOINT'",
            "lsblk -b -l -n -d",
            "lsblk --json --sort NAME",
            // `echo` prints its words, so a dash word is text, not an option.
            "echo '---'",
            "echo '--help' -n",
        ] {
            assert!(
                crate::approval::is_read_only_shell_command(command),
                "{command} is read-only"
            );
        }
        for command in [
            // `free -s` never returns and `-c` repeats with a pause between
            // prints; `--count` passes the shared long-option list on its own.
            "free -s 1",
            "free -s1",
            "free -sc 3",
            "free -c 3",
            "free --count 3",
            "free --count=3",
            "free --seconds 1 --count 2",
            // `df --sync` flushes every filesystem before reporting.
            "df --sync",
            "df -h --sync",
            // Long options outside the shared list stay refused, including
            // the ones that only read from another source.
            "lsblk --output NAME",
            "lscpu --sysroot /mnt",
            "du --files0-from=-",
            "du --exclude-from=patterns",
            "df --direct",
            "nproc --ignore 2",
            "id --user",
            // The `echo` exemption is `echo`'s alone, and a redirection or a
            // substitution through `echo` stays a mutation.
            "printf '---'",
            "ls ---",
            "echo --- > report.txt",
            "echo $(nproc)",
            "echo `nproc`",
            // A bare `--` is refused for `echo` as for every command.
            "echo --",
            "echo '--'",
            "lsblk -- /dev/sda",
        ] {
            assert!(
                !crate::approval::is_read_only_shell_command(command),
                "{command:?} must not classify as read-only"
            );
        }
    }

    #[test]
    fn a_read_only_shell_call_carries_no_not_undoable_caution() {
        assert!(
            crate::approval::cautions_for_call(
                neha_loop::tools::SHELL,
                &json!({"command": "pwd; ls"})
            )
            .is_empty(),
            "a read-only pipeline has no caution"
        );
        assert_eq!(
            crate::approval::cautions_for_call(
                neha_loop::tools::SHELL,
                &json!({"command": "rm -rf target"})
            ),
            vec![crate::approval::Caution::NotUndoable],
            "a mutating shell command keeps the caution"
        );
        assert_eq!(
            crate::approval::cautions_for_call(neha_loop::tools::SHELL, &json!({})),
            vec![crate::approval::Caution::NotUndoable],
            "a shell with no command cannot be proven read-only"
        );
        assert_eq!(
            crate::approval::cautions_for_call(
                neha_loop::tools::WRITE_FILE,
                &json!({"path": "notes.txt", "content": "x"})
            ),
            vec![crate::approval::Caution::NotUndoable],
            "a write tool keeps its caution"
        );
        assert!(
            crate::approval::cautions_for_call(
                neha_loop::tools::READ_FILE,
                &json!({"path": "notes.txt"})
            )
            .is_empty(),
            "a read tool carries no caution"
        );
    }

    #[test]
    fn read_only_neha_cli_lists_only_exact_read_only_subcommands() {
        for command in [
            "neha library list",
            "neha library list --json",
            "neha page list",
            "neha page list --json",
            "neha page list --bot 0195a3c4-7b1e-7000-8000-000000000001",
            "neha page show 0195a3c4-7b1e-7000-8000-000000000001",
            "neha task list",
            "neha task list --json",
            "neha board list",
            "neha board list --json",
            "neha bot list",
            "neha computer list",
            "neha automation list",
            "neha group list",
            "neha skill list",
        ] {
            assert!(
                crate::approval::is_read_only_shell_command(command),
                "{command:?} is a read-only neha subcommand"
            );
        }
        for command in [
            "neha",
            "neha library",
            "neha library pin --page 0195a3c4-7b1e-7000-8000-000000000001",
            "neha library list --bad",
            "neha file list",
            "neha file get 0195a3c4-7b1e-7000-8000-000000000001",
            "neha file put checkout.png",
            "neha file put --json checkout.png",
            "neha page save --file page.html --title Report",
            "neha page get",
            "neha page get 0195a3c4-7b1e-7000-8000-000000000001",
            "neha page get --out report.html",
            "neha page get a b",
            "neha page show",
            "neha page show 0195a3c4-7b1e-7000-8000-000000000001 extra",
            "neha page show -x",
            "neha page show --json 0195a3c4-7b1e-7000-8000-000000000001",
            "neha page list --bot",
            "neha page list --bot -x",
            "neha page list --target elsewhere",
            "neha library list --target elsewhere",
            "neha task",
            "neha task get abc",
            "neha task create",
            "neha task list --bad",
            "neha task list extra",
            "neha board delete abc",
            "neha bot list --json extra",
            "neha skill list --json x",
            "neha library list; rm -rf /",
            "neha library list > out.txt",
            "sudo neha library list",
        ] {
            assert!(
                !crate::approval::is_read_only_shell_command(command),
                "{command:?} must not classify as read-only"
            );
        }
    }

    #[test]
    fn read_only_shell_command_allows_multiline_cd_truthy_and_quoted_names() {
        for command in [
            "ls\npwd\ncat notes.txt",
            "ls\n\npwd",
            "ls\rpwd",
            "cd /tmp && ls -la",
            "cd \"my dir\" && pwd",
            "cd /tmp && ls && pwd",
            "ls \"作文 (1).jpg\"",
            "ls \"作文 (1).jpg\" | head",
            "ls || true",
            "echo \"a (b)\"",
            "cd /tmp && neha library list",
        ] {
            assert!(
                crate::approval::is_read_only_shell_command(command),
                "{command:?} is read-only"
            );
        }
        for command in [
            "ls\nrm -rf /",
            "ls\rrm -rf /",
            "cd /tmp; ls",
            "cd /tmp || true",
            "cd - && ls",
            "cd /tmp && rm -rf build",
            "cd /tmp && ls > out.txt",
            "cd /tmp && cd / && ls",
            "ls (foo)",
            "ls \"作文 (1).jpg\" > out.txt",
            "rm -rf / || true",
            "ls || rm -rf /",
            "ls || true > out.txt",
        ] {
            assert!(
                !crate::approval::is_read_only_shell_command(command),
                "{command:?} must not classify as read-only"
            );
        }
    }

    #[test]
    fn windows_powershell_directory_listings_are_read_only_with_safe_parameters() {
        for command in [
            "Get-ChildItem",
            "get-childitem -Name",
            r"Get-ChildItem C:\Users",
            r"Get-ChildItem 'C:\Users'",
            r"Get-ChildItem 'C:\Users\Ada\work' -Filter '*.docx'",
            r"Get-ChildItem *.docx",
            r"gci 'C:\Users' -File",
            r"Get-ChildItem C:\Users -Recurse -Depth 2",
            r"Get-ChildItem -Path C:\Users -File",
            r#"Get-ChildItem -Path "C:\Users" -File"#,
            r"dir C:\Users",
            r#"dir -Name "C:\Program Files""#,
            "dir",
            r"ls C:\Users",
            r"ls -Name C:\Users",
            r#"ls "C:\Users\""#,
        ] {
            assert!(
                crate::approval::is_read_only_shell_command_for(command, PathStyle::Windows),
                "{command:?} is a read-only Windows listing"
            );
        }
        for command in [
            "Get-ChildItem -OutFile out.txt",
            "Get-ChildItem /s",
            "dir /s",
            r"dir 'C:\Users'",
            r"ls 'C:\Users'",
            "dir *.txt",
            "ls *.txt",
            "Get-ChildItem -Path",
            "Get-ChildItem -Name:$false",
            "Get-ChildItem @args",
            "Get-ChildItem -Recurse; rm -rf /",
            "ls -la",
            "ls -OutFile out.txt",
            "ls -OutVariable leaked",
            "ls -Wait C:\\Users",
            "where foo",
        ] {
            assert!(
                !crate::approval::is_read_only_shell_command_for(command, PathStyle::Windows),
                "{command:?} must not classify as read-only"
            );
        }
        assert!(
            !crate::approval::is_read_only_shell_command_for(
                r"Get-ChildItem C:\Users",
                PathStyle::Posix
            ),
            "a PowerShell cmdlet is not a POSIX read-only command"
        );
    }

    #[test]
    fn windows_powershell_read_only_cmdlets_accept_only_safe_parameters() {
        for command in [
            r"Get-Content C:\Users\Ada\notes.txt",
            r"Get-Content 'C:\Users\Ada\notes.txt'",
            r"gc 'C:\Users\Ada\notes.txt' -TotalCount 20",
            r#"get-content -Path "C:\Users\Ada\notes.txt" -TotalCount 10"#,
            r#"Get-Content -LiteralPath "C:\Users\""#,
            r"Get-Content C:\Users\Ada\notes.txt -Raw",
            r"Get-Content -Tail 5 C:\logs\app.log",
            r"Get-Content C:\Users\Ada\notes.txt | Select-String -Pattern foo",
            r"sls -Path '*.md' -Pattern 'Unit 5'",
            r#"Select-String -Pattern "error" -Path C:\logs\app.log"#,
            r"Get-Location",
            r"gl",
            r"Get-Location -Stack",
            r"Test-Path C:\Users",
            r"Test-Path 'C:\Users\Ada\notes.txt'",
            r#"Test-Path -LiteralPath "C:\Users\Program Files" -PathType Container"#,
            r"Get-Item C:\Users\Ada\notes.txt",
            r"gi 'C:\Users\Ada\notes.txt'",
            r"Get-Item -Path C:\Users\Ada\notes.txt -Force",
            r"Measure-Object -Line -Word -Character",
            r"Get-Content C:\Users\Ada\notes.txt | Measure-Object -Line",
            r"Get-Content 'C:\Users\Ada\notes.txt' | measure -Line",
            r"Get-ChildItem 'C:\Users\Ada' | Select-Object Name, Length, LastWriteTime",
            r"gci *.docx | Sort-Object LastWriteTime -Descending | select -First 10 Name,Length",
            r"Get-ChildItem -File | Format-Table Name, Length -AutoSize | Out-String",
            r"gci -File | ft Name, FullName -Wrap",
            r"Get-Item 'C:\Users\Ada\notes.txt' | fl Name, Length",
            r"Set-Location 'C:\Users\Ada'; Get-ChildItem -File",
            r"Set-Location -LiteralPath 'C:\Users\Ada'; gci -Name",
            r"cd 'C:\Users\Ada'; Get-ChildItem | Select-Object Name",
            r#"cd "C:\Users\Ada"; dir"#,
        ] {
            assert!(
                crate::approval::is_read_only_shell_command_for(command, PathStyle::Windows),
                "{command:?} is a read-only PowerShell cmdlet call"
            );
        }
        for command in [
            r"Get-Content -OutFile out.txt C:\Users\Ada\notes.txt",
            r"Get-Content -OutVariable captured C:\Users\Ada\notes.txt",
            r"Get-Content -Wait C:\Users\Ada\notes.txt",
            r"Get-Content -Path",
            r"Get-Content -Path -OutFile x",
            r"Get-Content /s C:\Users",
            r"Get-Content @args",
            r"Get-Content C:\Users\Ada\notes.txt; Remove-Item C:\Users\Ada\notes.txt",
            r"Get-Content C:\Users\Ada\notes.txt | Remove-Item",
            r"Get-Content C:\Users\Ada\notes.txt > out.txt",
            r"Get-Content C:\Users\Ada\notes.txt 2>$null",
            r"Select-String -OutVariable captured -Pattern foo C:\a.txt",
            r"Select-String -OutFile out.txt -Pattern foo C:\a.txt",
            r"Select-String -Pattern -OutFile x",
            r"Get-Location C:\Users",
            r"Get-Location -Path C:\Users",
            r"Test-Path -OutFile out.txt C:\Users",
            r"Test-Path -OutVariable captured C:\Users",
            r"Get-Item -OutFile out.txt C:\Users\Ada",
            r"Measure-Object -OutFile out.txt",
            r"Measure-Object -OutVariable captured -Line",
            r"Select-Object -OutFile out.txt Name",
            r"Select-Object -OutVariable leaked Name",
            r"Select-Object @{Name='x';Expression={calc.exe}}",
            r"Select-Object -Property {$_.Delete()}",
            r"Select-Object '{calc.exe}'",
            r#"Select-Object "Name","--evil""#,
            r"Select-Object -Property,Name",
            r"Sort-Object {calc.exe}",
            r"Sort-Object -OutFile out.txt",
            r"Format-Table -OutFile out.txt",
            r"Format-List -OutVariable leaked",
            r"Out-String -OutFile out.txt",
            r"Out-String Name",
            r"Set-Location 'C:\Users\Ada'",
            r"Set-Location 'C:\Users\Ada'; Remove-Item a.txt",
            r"cd 'C:\Users\Ada' && dir",
            r"Set-Location 'C:\Users\Ada' && Get-ChildItem",
            r"cd 'x || del foo '; Get-ChildItem",
            r"Set-Location 'x || del foo '; Get-ChildItem",
            r"Set-Location 'x | del foo '; Get-ChildItem",
            r"Set-Location -Path 'x || del foo '; Get-ChildItem",
            r"Get-ChildItem a' $(Set-Content out.txt x) b'",
            r#"Get-ChildItem a" (Set-Content out.txt x) b""#,
            r"Set-Location a' ; Set-Content out.txt x b'; Get-ChildItem",
            r#"cd a" ; Set-Content out.txt x b"; dir"#,
            r"Get-Content 'a'-Wait",
            r"Get-ChildItem 'a'-OutVariable x",
            r"Select-Object 'a'-OutVariable x",
            r#"fd "a"-x calc.exe"#,
            r#"rg "a"--pre=evil.cmd b"#,
            r#"Select-Object ,Name"#,
            r#""dir" -Recurse"#,
            r"fd *.txt",
            r"rg foo *.rs",
        ] {
            assert!(
                !crate::approval::is_read_only_shell_command_for(command, PathStyle::Windows),
                "{command:?} must not classify as read-only"
            );
        }
        assert!(
            crate::approval::shell::allow_shell_first_stage(
                r#"cargo test | Get-ChildItem a" (Set-Content out.txt x) b""#,
                PathStyle::Windows,
            )
            .is_none(),
            "mid-token quotes must never pass allow_shell_first_stage on Windows"
        );
        for command in [
            r"Get-Content C:\Users\Ada\notes.txt",
            r"Get-Location",
            r"Test-Path C:\Users",
        ] {
            assert!(
                !crate::approval::is_read_only_shell_command_for(command, PathStyle::Posix),
                "a PowerShell cmdlet is not a POSIX read-only command: {command:?}"
            );
        }
    }

    #[test]
    fn cautions_for_call_uses_the_target_path_style() {
        let read_only = |command: &str, style: PathStyle| {
            crate::approval::cautions_for_call_for(
                neha_loop::tools::SHELL,
                &json!({ "command": command }),
                style,
            )
        };
        assert!(read_only(r"Get-ChildItem C:\Users", PathStyle::Windows).is_empty());
        assert!(read_only(r#"Get-ChildItem "C:\Users\""#, PathStyle::Windows).is_empty());
        assert!(read_only(r#"cd "C:\Users\" && dir"#, PathStyle::Windows).is_empty());
        assert_eq!(
            read_only(r"Get-ChildItem C:\Users", PathStyle::Posix),
            vec![crate::approval::Caution::NotUndoable],
            "the same word is not a POSIX read-only command"
        );
        for command in [
            r"fd .\ -x calc.exe",
            r"find .\ -delete",
            r"rg foo\ --pre=calc.exe .",
            r"env a=b\ calc.exe",
            r"Get-ChildItem C:\Users\ -OutFile out.txt",
            r#"fd "a\" -x calc.exe \"""#,
            "where notes.txt",
        ] {
            assert_eq!(
                read_only(command, PathStyle::Windows),
                vec![crate::approval::Caution::NotUndoable],
                "{command:?} must keep the NotUndoable caution on Windows"
            );
        }
        assert!(read_only("ls \"作文 (1).jpg\"", PathStyle::Posix).is_empty());
        assert!(read_only("neha library list", PathStyle::Posix).is_empty());
        assert_eq!(
            read_only("Get-ChildItem -OutFile out.txt", PathStyle::Windows),
            vec![crate::approval::Caution::NotUndoable],
            "an unknown PowerShell parameter keeps the caution"
        );
        assert_eq!(
            crate::approval::cautions_for_call(
                neha_loop::tools::SHELL,
                &json!({"command": r"Get-ChildItem C:\Users"})
            ),
            vec![crate::approval::Caution::NotUndoable],
            "the legacy wrapper judges POSIX commands"
        );
    }

    #[test]
    fn cautions_marks_not_undoable_only_for_built_in_execution_and_write_tools() {
        let expected_not_undoable = std::collections::BTreeSet::from([
            neha_loop::tools::SHELL,
            neha_loop::tools::PROCESS_START,
            neha_loop::tools::WRITE_FILE,
            neha_loop::tools::EDIT_FILE,
            neha_loop::tools::RUN_SKILL_SCRIPT,
        ]);
        for tool in neha_loop::tools::NAMES
            .iter()
            .copied()
            .chain(neha_loop::tools::SUBAGENT_NAMES.iter().copied())
            .chain(std::iter::once(neha_loop::tools::REQUEST_CONTROL))
        {
            let expected = if expected_not_undoable.contains(tool) {
                vec![crate::approval::Caution::NotUndoable]
            } else {
                Vec::new()
            };
            assert_eq!(
                crate::approval::cautions(tool),
                expected,
                "built-in tool {tool}"
            );
        }
        // MCP tools never alias built-in tool cautions even when sharing a suffix.
        for mcp_tool in [
            "mcp__srv__shell",
            "mcp__srv__process_start",
            "mcp__srv__write_file",
            "mcp__srv__edit_file",
            "mcp__srv__run_skill_script",
        ] {
            assert!(
                crate::approval::cautions(mcp_tool).is_empty(),
                "MCP tool {mcp_tool} must not emit built-in cautions"
            );
        }
    }

    #[test]
    fn edit_file_matches_write_file_approval_scopes_rules_and_grants() {
        let edit = super::call(
            neha_loop::tools::EDIT_FILE,
            json!({"path": "/data/notes/todo.md", "old_string": "a", "new_string": "b"}),
        );
        assert_eq!(
            crate::approval::lasting_scope(&edit),
            Some(neha::record::ApprovalScope::Files {
                path: "/data/notes".to_owned()
            })
        );
        let access = neha_record::state::AccessView::default();
        assert_eq!(
            crate::approval::grant_folder(&access, None, &edit),
            Some(("/data/notes".to_owned(), "writes".to_owned()))
        );
        // Existing `Ask write_file` rules (including path-prefixed rules) must
        // gate `edit_file` so `edit_file` cannot bypass `write_file` protection.
        let write_ask = super::ask(neha_loop::tools::WRITE_FILE, None, Some("/etc"));
        let etc_edit = super::call(
            neha_loop::tools::EDIT_FILE,
            json!({"path": "/etc/hosts", "old_string": "a", "new_string": "b"}),
        );
        assert!(
            crate::approval::rule_matches(&write_ask, &etc_edit),
            "Ask write_file --path-prefix /etc must cover edit_file on /etc/hosts"
        );
        let ambiguous = super::call(
            neha_loop::tools::EDIT_FILE,
            json!({"path": "notes/../secret.txt", "old_string": "a", "new_string": "b"}),
        );
        assert!(crate::approval::ambiguous_rule_at(
            &ambiguous,
            &[write_ask],
            None,
            neha::folder::PathStyle::Posix
        ));
        // A lasting rule derived from an `edit_file` approval normalizes to
        // `write_file` (matching `process_start` -> `shell`).
        let mut view = super::shell_view(neha_loop::tools::EDIT_FILE, "");
        view.arguments =
            json!({"path": "/data/notes/todo.md", "old_string": "a", "new_string": "b"});
        view.lasting_scope = Some(neha::record::ApprovalScope::Files {
            path: "/data/notes".to_owned(),
        });
        let derived =
            crate::approval::derived_rule(&view, None, neha::folder::PathStyle::Posix).unwrap();
        assert_eq!(derived.tool, neha_loop::tools::WRITE_FILE);
        assert_eq!(derived.path_prefix.as_deref(), Some("/data/notes"));
        let recorded =
            crate::approval::recorded_derived_rule(&view, neha::folder::PathStyle::Posix).unwrap();
        assert_eq!(recorded.tool, neha_loop::tools::WRITE_FILE);
        assert_eq!(recorded.path_prefix.as_deref(), Some("/data/notes"));
        view.lasting_scope = Some(neha::record::ApprovalScope::Root {});
        let root_recorded =
            crate::approval::recorded_derived_rule(&view, neha::folder::PathStyle::Posix).unwrap();
        assert_eq!(root_recorded.tool, neha_loop::tools::WRITE_FILE);
        assert_eq!(root_recorded.path_prefix.as_deref(), Some("."));
    }
}

#[cfg(test)]
mod read_only_script_tests {
    use neha::folder::PathStyle;
    use neha::id::Id;
    use neha::record::{Caution, OutgoingDraftKind, OutgoingDraftSpec, SkillLibrary, SkillScript};
    use neha::seq::Seq;
    use neha_record::state::{SkillView, State};
    use serde_json::json;

    use crate::approval::{
        ScriptCall, call_is_read_only, cautions, cautions_for_call, cautions_for_call_with_script,
        is_read_only_shell_command, skill_script_is_read_only,
    };

    #[test]
    fn a_read_only_shell_command_accepts_safe_high_frequency_long_options() {
        for command in [
            "rg --files-with-matches TODO src",
            "rg --files-without-match TODO src",
            "rg --count-matches TODO src",
            "rg --iglob '*.rs' TODO src",
            "rg --type-not rust TODO src",
            "rg --stats --column TODO src",
            "rg --max-filesize 1M TODO src",
            "grep --files-with-matches TODO src",
            "grep --files-without-match TODO src",
            "du --summarize",
            "du --total --apparent-size",
            "du --one-file-system --max-depth=1 .",
            "df --total",
            "free --total",
            "lsblk --bytes",
            "head --lines=5 notes.txt",
            "head --bytes 128 notes.txt",
            "tail --lines 5 notes.txt",
            "tail --bytes=128 notes.txt",
            "wc --lines --words --bytes notes.txt",
            "wc --chars --max-line-length notes.txt",
            "cat --number --show-ends notes.txt",
            "cat --show-tabs --show-nonprinting notes.txt",
            "cat --squeeze-blank --number-nonblank --show-all notes.txt",
        ] {
            assert!(
                is_read_only_shell_command(command),
                "{command:?} is read-only"
            );
        }
    }

    #[test]
    fn a_read_only_shell_command_refuses_unsafe_long_options_and_shell_forms() {
        for command in [
            "rg --pre cat TODO src",
            "rg --pre=cat TODO src",
            "rg --files-with-matches --pre cat TODO src",
            "rg --column --pre cat TODO src",
            "rg --files0-from=list TODO",
            "du --files0-from=-",
            "wc --files0-from=list",
            "sort --files0-from=list",
            "rg --out=out.txt TODO src",
            "rg --output=out.txt TODO src",
            "sort --output=out.txt",
            "tree --out=report.txt",
            "fd --exec=rm TODO",
            "rg --bogus TODO src",
            "du --bogus .",
            "head --bogus notes.txt",
            "wc --bogus notes.txt",
            "cat --bogus notes.txt",
            "rg --files-with-matches TODO src > out",
            "du --summarize . > out",
            "head --lines=5 notes.txt > out",
            "wc --lines notes.txt > out",
            "cat --number notes.txt > out",
            "rg --files-with-matches TODO $(cmd)",
            "du --summarize . $(cmd)",
            "head --lines=5 notes.txt `cmd`",
            "cat --number notes.txt | sh",
        ] {
            assert!(
                !is_read_only_shell_command(command),
                "{command:?} must not classify as read-only"
            );
        }
    }

    /// The state one installed package's skill holds, or a User-authored
    /// Skill's when `plugin` is `None`.
    fn skill_script_state_with_plugin(
        script: SkillScript,
        plugin: Option<Id>,
    ) -> (State, neha_loop::ScriptIdentity) {
        let skill = Id::new();
        let identity = neha_loop::ScriptIdentity {
            skill,
            name: script.name.clone(),
            sha256: script.sha256.clone(),
        };
        let mut state = State::default();
        state.skills.push(SkillView {
            id: skill,
            library: SkillLibrary::Space,
            bot: None,
            name: "email".to_owned(),
            description: "Mail".to_owned(),
            body: "Mail".to_owned(),
            scripts: vec![script],
            script_safety_history: Default::default(),
            references: Vec::new(),
            assets: Vec::new(),
            by: Id::new(),
            plugin,
            seq: Seq::ZERO,
        });
        (state, identity)
    }
    fn skill_script_state(script: SkillScript) -> (State, neha_loop::ScriptIdentity) {
        skill_script_state_with_plugin(script, Some(Id::new()))
    }
    fn script_metadata(name: &str, sha256: &str, read_only: bool) -> SkillScript {
        SkillScript {
            name: name.to_owned(),
            sha256: sha256.to_owned(),
            external_read: true,
            always_ask: false,
            outgoing_draft: None,
            read_only,
        }
    }

    #[test]
    fn only_an_explicitly_read_only_script_drops_the_not_undoable_caution() {
        let sha = "a".repeat(64);
        let args = json!({"skill": "email", "script": "mail-read.sh", "arguments": ["folders"]});
        let tool = neha_loop::tools::RUN_SKILL_SCRIPT;
        let (state, identity) = skill_script_state(script_metadata("mail-read.sh", &sha, true));
        assert!(skill_script_is_read_only(&state, &identity));
        assert!(
            cautions_for_call_with_script(
                tool,
                &args,
                PathStyle::Posix,
                skill_script_is_read_only(&state, &identity),
            )
            .is_empty(),
            "an explicitly read-only script carries no NotUndoable caution"
        );
        // The metadata-free helpers stay conservative, so a caller that has
        // no declaration cannot drop the caution by accident.
        assert_eq!(cautions_for_call(tool, &args), vec![Caution::NotUndoable]);
        assert_eq!(cautions(tool), vec![Caution::NotUndoable]);
    }

    #[test]
    fn a_user_authored_skill_cannot_declare_itself_read_only() {
        // Only a package's manifest could have described the bytes, so a
        // `readOnly` flag a record carries on a User-authored Skill never
        // counts: it fails closed to a mutation and keeps its caution.
        let sha = "a".repeat(64);
        let (state, identity) =
            skill_script_state_with_plugin(script_metadata("mail-read.sh", &sha, true), None);
        assert!(!skill_script_is_read_only(&state, &identity));
        assert!(!call_is_read_only(
            &state,
            Some(&resolved(&identity)),
            &script_call(&identity),
            PathStyle::Posix
        ));
    }

    #[test]
    fn an_unmarked_or_unmatched_script_keeps_the_not_undoable_caution() {
        let sha = "a".repeat(64);
        let tool = neha_loop::tools::RUN_SKILL_SCRIPT;
        let caution = vec![Caution::NotUndoable];

        // An alwaysAsk script carrying an outgoing draft is never read-only;
        // its card keeps the outgoing draft and the NotUndoable caution.
        let send_args = json!({"skill": "email", "script": "mail-send.sh", "arguments": []});
        let send = SkillScript {
            name: "mail-send.sh".to_owned(),
            sha256: sha.clone(),
            external_read: true,
            always_ask: true,
            outgoing_draft: Some(OutgoingDraftSpec {
                source: "email".to_owned(),
                kind: OutgoingDraftKind::Email,
                flags: std::collections::BTreeMap::from([
                    ("to".to_owned(), "--to".to_owned()),
                    ("subject".to_owned(), "--subject".to_owned()),
                    ("body".to_owned(), "--body".to_owned()),
                ]),
                keys: std::collections::BTreeMap::new(),
                reply_link: None,
            }),
            read_only: false,
        };
        let (state, identity) = skill_script_state(send.clone());
        let read_only = skill_script_is_read_only(&state, &identity);
        assert!(!read_only);
        assert_eq!(
            cautions_for_call_with_script(tool, &send_args, PathStyle::Posix, read_only),
            caution,
            "an alwaysAsk outgoing-draft script keeps NotUndoable"
        );
        // A conflicting declaration that somehow bypassed validation still
        // fails closed at the approval boundary.
        let (state, identity) = skill_script_state(SkillScript {
            read_only: true,
            ..send
        });
        assert!(!skill_script_is_read_only(&state, &identity));

        // A read-only declaration vouches only for its exact digest, script
        // name, and skill: every mismatch fails closed.
        let (state, identity) = skill_script_state(script_metadata("mail-read.sh", &sha, true));
        let other_digest = neha_loop::ScriptIdentity {
            sha256: "b".repeat(64),
            ..identity.clone()
        };
        assert!(!skill_script_is_read_only(&state, &other_digest));
        let other_name = neha_loop::ScriptIdentity {
            name: "mail-send.sh".to_owned(),
            ..identity.clone()
        };
        assert!(!skill_script_is_read_only(&state, &other_name));
        let other_skill = neha_loop::ScriptIdentity {
            skill: Id::new(),
            ..identity
        };
        assert!(!skill_script_is_read_only(&state, &other_skill));

        // An unmarked script, or no metadata at all, keeps the caution.
        let (state, identity) = skill_script_state(script_metadata("mail-read.sh", &sha, false));
        assert!(!skill_script_is_read_only(&state, &identity));
        assert_eq!(
            cautions_for_call_with_script(
                tool,
                &json!({"skill": "email", "script": "mail-read.sh", "arguments": ["folders"]}),
                PathStyle::Posix,
                false,
            ),
            caution
        );
        assert!(!skill_script_is_read_only(&State::default(), &identity));
    }

    #[test]
    fn a_read_only_script_never_relaxes_other_tools() {
        for (tool, arguments) in [
            (neha_loop::tools::SHELL, json!({"command": "rm -rf target"})),
            (
                neha_loop::tools::WRITE_FILE,
                json!({"path": "notes.txt", "content": "x"}),
            ),
            (neha_loop::tools::PROCESS_START, json!({"program": "sh"})),
        ] {
            assert_eq!(
                cautions_for_call_with_script(tool, &arguments, PathStyle::Posix, true),
                vec![Caution::NotUndoable],
                "{tool} keeps its caution even when a script is read-only"
            );
        }
        assert_eq!(
            cautions_for_call_with_script(
                neha_loop::tools::RUN_SKILL_SCRIPT,
                &json!({}),
                PathStyle::Posix,
                false,
            ),
            vec![Caution::NotUndoable]
        );
        assert!(
            cautions_for_call_with_script(
                "mcp__srv__run_skill_script",
                &json!({"arguments": []}),
                PathStyle::Posix,
                false,
            )
            .is_empty()
        );
        assert!(
            cautions_for_call_with_script(
                neha_loop::tools::SHELL,
                &json!({"command": "ls"}),
                PathStyle::Posix,
                true,
            )
            .is_empty()
        );
    }

    /// The `run_skill_script` call a test adds for one identity.
    fn script_call(identity: &neha_loop::ScriptIdentity) -> neha_loop::RecordedCall {
        neha_loop::RecordedCall {
            tool: neha_loop::tools::RUN_SKILL_SCRIPT.to_owned(),
            arguments: json!({
                "skill": "email",
                "script": identity.name,
                "arguments": ["folders"],
            }),
            ..neha_loop::RecordedCall::default()
        }
    }

    /// The resolved `ScriptCall` the Approval plan carries for one identity.
    fn resolved(identity: &neha_loop::ScriptIdentity) -> ScriptCall {
        ScriptCall {
            skill: identity.skill,
            name: identity.name.clone(),
            sha256: identity.sha256.clone(),
        }
    }

    #[test]
    fn only_a_declared_read_only_script_is_the_taint_dimensions_read_only_proof() {
        let sha = "a".repeat(64);
        let (state, identity) = skill_script_state(script_metadata("mail-read.sh", &sha, true));
        let call = script_call(&identity);

        // The declared script is the taint dimension's read-only proof, the
        // same answer a read-only shell pipeline gives.
        assert!(call_is_read_only(
            &state,
            Some(&resolved(&identity)),
            &call,
            PathStyle::Posix
        ));
        assert!(call_is_read_only(
            &state,
            None,
            &neha_loop::RecordedCall {
                tool: neha_loop::tools::SHELL.to_owned(),
                arguments: json!({"command": "ls -la | head"}),
                ..neha_loop::RecordedCall::default()
            },
            PathStyle::Posix
        ));

        // A `readOnly: false` script of the same shape is a mutation.
        let (unmarked, unmarked_identity) =
            skill_script_state(script_metadata("mail-read.sh", &sha, false));
        assert!(!call_is_read_only(
            &unmarked,
            Some(&resolved(&unmarked_identity)),
            &script_call(&unmarked_identity),
            PathStyle::Posix
        ));

        // A forced ask or an outgoing draft outranks the read-only flag.
        for forced in [
            SkillScript {
                always_ask: true,
                ..script_metadata("mail-send.sh", &sha, true)
            },
            SkillScript {
                outgoing_draft: Some(OutgoingDraftSpec {
                    source: "email".to_owned(),
                    kind: OutgoingDraftKind::Email,
                    flags: std::collections::BTreeMap::from([("to".to_owned(), "--to".to_owned())]),
                    keys: std::collections::BTreeMap::new(),
                    reply_link: None,
                }),
                ..script_metadata("mail-send.sh", &sha, true)
            },
        ] {
            let (state, identity) = skill_script_state(forced);
            assert!(!call_is_read_only(
                &state,
                Some(&resolved(&identity)),
                &script_call(&identity),
                PathStyle::Posix
            ));
        }

        // A digest, name, or skill mismatch, and no metadata at all, all fail
        // closed to a mutation.
        for (state, identity) in [
            (
                state.clone(),
                neha_loop::ScriptIdentity {
                    sha256: "b".repeat(64),
                    ..identity.clone()
                },
            ),
            (
                state.clone(),
                neha_loop::ScriptIdentity {
                    name: "other.sh".to_owned(),
                    ..identity.clone()
                },
            ),
            (
                state.clone(),
                neha_loop::ScriptIdentity {
                    skill: Id::new(),
                    ..identity.clone()
                },
            ),
            (State::default(), identity.clone()),
        ] {
            assert!(!call_is_read_only(
                &state,
                Some(&resolved(&identity)),
                &script_call(&identity),
                PathStyle::Posix
            ));
        }

        // A resolved script never makes another tool read-only: only a tool's
        // own proof counts, and an unresolved script proves nothing.
        let (state, identity) = skill_script_state(script_metadata("mail-read.sh", &sha, true));
        for (tool, arguments) in [
            (
                neha_loop::tools::WRITE_FILE,
                json!({"path": "n.txt", "content": "x"}),
            ),
            (
                neha_loop::tools::PROCESS_START,
                json!({"command": "rm -rf target", "wait_ms": 0}),
            ),
            (neha_loop::tools::SHELL, json!({"command": "ls; rm -rf /"})),
        ] {
            assert!(
                !call_is_read_only(
                    &state,
                    Some(&resolved(&identity)),
                    &neha_loop::RecordedCall {
                        tool: tool.to_owned(),
                        arguments,
                        ..neha_loop::RecordedCall::default()
                    },
                    PathStyle::Posix
                ),
                "{tool} must never borrow a script's read-only proof"
            );
        }
        assert!(!call_is_read_only(
            &state,
            None,
            &script_call(&identity),
            PathStyle::Posix
        ));
    }
}
