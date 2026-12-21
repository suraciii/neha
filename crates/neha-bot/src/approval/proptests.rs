use neha::folder::PathStyle;
use neha::id::Id;
use neha::record::{Caution, RuleEffect};
use neha::seq::Seq;
use neha_loop::{Decision, RecordedCall as LoopCall};
use proptest::prelude::*;
use proptest::test_runner::RngSeed;
use serde_json::json;

use neha_record::state::RuleView;

use super::shell::{
    allow_command_matches, allow_shell_first_stage, lasting_shell_prefix, shell_words,
};
use super::{
    DerivedRule, ambiguous_rule_at, ambiguous_ssh_shell, cautions_for_call_for, decisive_rule,
    is_read_only_shell_command_for, mcp_tool_is_read_only, rule_covers_for_target,
    rule_matches_at_for_target, rule_specificity,
};

fn config() -> ProptestConfig {
    ProptestConfig {
        cases: 128,
        failure_persistence: None,
        rng_seed: RngSeed::Fixed(0x4e65_6861_0001),
        ..ProptestConfig::default()
    }
}

fn rule(
    effect: RuleEffect,
    tool: &str,
    command_prefix: Option<String>,
    path_prefix: Option<String>,
    server: Option<Id>,
    skill: Option<Id>,
    script: Option<String>,
) -> RuleView {
    RuleView {
        rule: Id::new(),
        bot: Id::new(),
        user: Id::new(),
        effect,
        tool: tool.to_owned(),
        command_prefix,
        path_prefix,
        server,
        skill,
        script,
        screen: false,
        app_computer: None,
        computer: None,
        seq: Seq::from_i64(1).unwrap(),
    }
}

fn word() -> impl Strategy<Value = String> {
    "[a-z]{1,8}"
}

fn path_style() -> impl Strategy<Value = PathStyle> {
    prop_oneof![Just(PathStyle::Posix), Just(PathStyle::Windows)]
}

fn safe_read_only_line(style: PathStyle) -> impl Strategy<Value = String> {
    match style {
        PathStyle::Posix => prop::sample::select(vec![
            "pwd".to_owned(),
            "ls -la".to_owned(),
            "cat notes.txt".to_owned(),
            "git status".to_owned(),
            "git log --oneline".to_owned(),
            "rg hello src".to_owned(),
            "find . -name '*.rs'".to_owned(),
            "neha task list --json".to_owned(),
            "echo hello".to_owned(),
            "uptime".to_owned(),
            "free -h".to_owned(),
            "df -h".to_owned(),
            "ls 2>/dev/null | head -n 5".to_owned(),
        ])
        .boxed(),
        PathStyle::Windows => prop::sample::select(vec![
            r"Get-ChildItem C:\Users".to_owned(),
            r#"Get-ChildItem "C:\Users\""#.to_owned(),
            r"dir C:\Users".to_owned(),
            r"ls C:\Users -Name".to_owned(),
            "Get-Content notes.txt".to_owned(),
            "Select-String -Pattern todo notes.txt".to_owned(),
            "git status".to_owned(),
            r#"rg "hello" src"#.to_owned(),
            "echo hello".to_owned(),
            "neha task list --json".to_owned(),
        ])
        .boxed(),
    }
}

fn unsafe_shell_line(style: PathStyle) -> impl Strategy<Value = String> {
    let mut lines = vec![
        "rm -rf /tmp/x".to_owned(),
        "curl https://example.com".to_owned(),
        "git push origin main".to_owned(),
        "find . -delete".to_owned(),
        "fd -x rm".to_owned(),
        "rg --pre=evil foo .".to_owned(),
        "sort -o out.txt in.txt".to_owned(),
        "ls > out.txt".to_owned(),
        "ls &".to_owned(),
        r"Get-ChildItem C:\Users -OutFile out.txt".to_owned(),
    ];
    if style == PathStyle::Windows {
        lines.extend([
            "sort /o out.txt".to_owned(),
            "neha page show /foo".to_owned(),
            r#"fd "a"" -x calc.exe ""b""#.to_owned(),
            r#"rg "a \" " --pre=calc.exe . """#.to_owned(),
        ]);
    }
    prop::sample::select(lines)
}

fn adversarial_unicode_shell() -> impl Strategy<Value = String> {
    let token = prop::sample::select(vec![
        "ls",
        "find",
        "cd",
        "git",
        "neha",
        " ",
        "\t",
        "\\",
        "\\\"",
        "\"\"",
        "'",
        "\"",
        "&&",
        "||",
        "|",
        ";",
        "&",
        "$",
        "$(",
        "`",
        ">",
        "<",
        "(",
        ")",
        "2>/dev/null",
        "2>&1",
        "\\(",
        "\\)",
        "/",
        ":",
        "=",
        "-",
        "--",
        "^",
        "%",
        ",",
        "@",
        "\n",
        "\r",
        "\0",
        "é",
        "ñ",
        "中",
        "作文",
        "🚀",
        "\u{201C}",
        "\u{2014}",
        "\u{00A0}",
        "\u{3000}",
        "\u{0085}",
    ]);
    prop::collection::vec(token, 0..=16).prop_map(|parts| parts.concat())
}

proptest! {
    #![proptest_config(config())]

    #[test]
    fn decisive_rule_breaks_ties_in_favor_of_ask_and_is_order_independent(
        prefix in "[a-z /._-]{0,16}",
        extra_rules in prop::collection::vec(
            (any::<bool>(), "[a-z]{1,6}"),
            0..=6,
        ),
    ) {
        // Equal specificity Ask and Allow MUST resolve to Wait (Ask).
        let ask_same = rule(RuleEffect::Ask, "shell", Some(prefix.clone()), None, None, None, None);
        let allow_same = rule(RuleEffect::Allow, "shell", Some(prefix.clone()), None, None, None, None);
        prop_assert_eq!(decisive_rule(&[ask_same.clone(), allow_same.clone()]), Some(Decision::Wait));
        prop_assert_eq!(decisive_rule(&[allow_same, ask_same]), Some(Decision::Wait));

        // Any set of matching rules obeys the strict specificity ordering:
        // Allow wins iff max_allow_specificity > max_ask_specificity.
        let mut rules: Vec<RuleView> = extra_rules
            .into_iter()
            .map(|(is_allow, p)| {
                rule(
                    if is_allow { RuleEffect::Allow } else { RuleEffect::Ask },
                    "shell",
                    Some(p),
                    None,
                    None,
                    None,
                    None,
                )
            })
            .collect();
        let max_ask = rules
            .iter()
            .filter(|r| r.effect == RuleEffect::Ask)
            .map(rule_specificity)
            .max();
        let max_allow = rules
            .iter()
            .filter(|r| r.effect == RuleEffect::Allow)
            .map(rule_specificity)
            .max();
        let expected = match (max_ask, max_allow) {
            (Some(a), Some(b)) if b > a => Some(Decision::Allow),
            (Some(_), Some(_)) | (Some(_), None) => Some(Decision::Wait),
            (None, Some(_)) => Some(Decision::Allow),
            (None, None) => None,
        };
        prop_assert_eq!(decisive_rule(&rules), expected);
        rules.reverse();
        prop_assert_eq!(decisive_rule(&rules), expected);
    }

    #[test]
    fn ambiguous_shell_metacharacters_fail_closed_when_ask_exists_or_on_ssh(
        left in "[a-z0-9 _.-]{1,12}",
        meta in prop::sample::select(vec![';', '|', '&', '\n', '\r', '`', '$', '>', '<', '(', ')']),
        right in "[a-z0-9 _.-]{0,12}",
        tool in prop_oneof![Just(neha_loop::tools::SHELL), Just(neha_loop::tools::PROCESS_START)],
    ) {
        let cmd = format!("{left}{meta}{right}");
        let call = LoopCall {
            tool: tool.to_owned(),
            arguments: json!({ "command": cmd }),
            ..LoopCall::default()
        };
        let ask_rule = rule(RuleEffect::Ask, neha_loop::tools::SHELL, Some("echo".to_owned()), None, None, None, None);
        let allow_only = rule(RuleEffect::Allow, neha_loop::tools::SHELL, Some("echo".to_owned()), None, None, None, None);

        // With an Ask rule present, metacharacters MUST be flagged ambiguous.
        prop_assert!(ambiguous_rule_at(&call, &[ask_rule], None, PathStyle::Posix));
        // Without any Ask rule, Allow rules never make a local call stricter.
        prop_assert!(!ambiguous_rule_at(&call, &[allow_only], None, PathStyle::Posix));
        // On SSH, shell metacharacters always fail closed even with zero Ask rules.
        if tool == neha_loop::tools::SHELL {
            prop_assert!(ambiguous_ssh_shell(&call));
        }
    }

    #[test]
    fn ambiguous_path_climbs_fail_closed_when_ask_exists(
        seg1 in "[a-z]{1,6}",
        seg2 in "[a-z]{1,6}",
        style in path_style(),
    ) {
        let climb = match style {
            PathStyle::Posix => format!("/{seg1}/../{seg2}"),
            PathStyle::Windows => format!("C:\\{seg1}\\..\\{seg2}"),
        };
        let call = LoopCall {
            tool: neha_loop::tools::WRITE_FILE.to_owned(),
            arguments: json!({ "path": climb }),
            ..LoopCall::default()
        };
        let ask_prefix = match style {
            PathStyle::Posix => format!("/{seg1}"),
            PathStyle::Windows => format!("C:\\{seg1}"),
        };
        let ask_rule = rule(
            RuleEffect::Ask,
            neha_loop::tools::WRITE_FILE,
            None,
            Some(ask_prefix),
            None,
            None,
            None,
        );
        prop_assert!(ambiguous_rule_at(&call, &[ask_rule], None, style));
    }

    #[test]
    fn rule_covers_for_target_is_sound_for_shell_commands(
        allow_prefix in word(),
        ask_suffix in prop_oneof![
            word().prop_map(|w| format!(" {w}")),
            word(),
            Just(String::new()),
        ],
        arg_tail in word(),
        ssh in any::<bool>(),
    ) {
        let ask_prefix = format!("{allow_prefix}{ask_suffix}");
        let derived = DerivedRule {
            tool: neha_loop::tools::SHELL.to_owned(),
            command_prefix: Some(allow_prefix.clone()),
            path_prefix: None,
            server: None,
            skill: None,
            script: None,
        };
        let ask_rule = rule(
            RuleEffect::Ask,
            neha_loop::tools::SHELL,
            Some(ask_prefix.clone()),
            None,
            None,
            None,
            None,
        );

        // A Local/Hosted equal-prefix Ask is replaced by the Allow an Always
        // allow writes; on SSH an equal prefix Ask (`git`) also covers `github`
        // while Allow (`git`) matches at word boundaries only, so it must stay.
        if ask_prefix == allow_prefix {
            prop_assert_eq!(
                rule_covers_for_target(&derived, &ask_rule, PathStyle::Posix, ssh),
                !ssh
            );
        } else if rule_covers_for_target(&derived, &ask_rule, PathStyle::Posix, ssh) {
            // Soundness: for a strictly longer Ask the Allow must cover every
            // command the textual-prefix Ask still catches.
            let allow_rule = rule(
                RuleEffect::Allow,
                &derived.tool,
                derived.command_prefix.clone(),
                derived.path_prefix.clone(),
                derived.server,
                derived.skill,
                derived.script.clone(),
            );
            for cmd in [
                ask_prefix.clone(),
                format!("{ask_prefix} {arg_tail}"),
                format!("{ask_prefix}{arg_tail}"),
            ] {
                let call = LoopCall {
                    tool: neha_loop::tools::SHELL.to_owned(),
                    arguments: json!({ "command": cmd }),
                    ..LoopCall::default()
                };
                if rule_matches_at_for_target(&ask_rule, &call, None, None, PathStyle::Posix, ssh) {
                    prop_assert!(
                        rule_matches_at_for_target(&allow_rule, &call, None, None, PathStyle::Posix, ssh),
                        "soundness violation (ssh={}): allow={:?} claimed to cover ask={:?}, but missed {:?}",
                        ssh,
                        allow_prefix,
                        ask_prefix,
                        cmd
                    );
                }
            }
        }
    }

    #[test]
    fn mcp_tool_is_read_only_is_conservative(
        verb in prop::sample::select(vec![
            "delete", "remove", "create", "update", "write", "drop", "exec", "run",
            "list", "get", "read", "search", "fetch", "frobnicate",
        ]),
        noun in prop::sample::select(vec!["", "item", "record", "user", "entry", "box"]),
        read_only_hint in prop::option::of(any::<bool>()),
    ) {
        let name = if noun.is_empty() { verb.to_owned() } else { format!("{verb}_{noun}") };

        // `destructive_hint == true` ALWAYS forces non-read-only, even with `read_only_hint == Some(true)`.
        prop_assert!(!mcp_tool_is_read_only(&name, read_only_hint, true));

        // Explicit `read_only_hint == Some(false)` ALWAYS forces non-read-only.
        prop_assert!(!mcp_tool_is_read_only(&name, Some(false), false));

        // Explicit write verbs veto even `read_only_hint == Some(true)`.
        if matches!(verb, "delete" | "remove" | "create" | "update" | "write" | "drop" | "exec" | "run") {
            prop_assert!(
                !mcp_tool_is_read_only(&name, None, false),
                "write verb treated as read-only without hint: {}",
                name
            );
            prop_assert!(
                !mcp_tool_is_read_only(&name, Some(true), false),
                "write verb failed to veto read_only_hint=true: {}",
                name
            );
        }

        // Unknown verbs with no hint MUST NOT be auto-treated as read-only.
        if verb == "frobnicate" {
            prop_assert!(
                !mcp_tool_is_read_only(&name, None, false),
                "unexpected read-only for {}",
                name
            );
        }
    }

    // -------------------------------------------------------------------------
    // Adversarial Shell Suite 1: Fail-closed injection oracle on
    // `is_read_only_shell_command_for` (POSIX & Windows, including #1166
    // Windows CRT `\"`, PowerShell `""`, and `cmd.exe` `/` switch invariants).
    // -------------------------------------------------------------------------
    #[test]
    fn read_only_shell_injection_oracle_fails_closed(
        style in path_style(),
        base in prop::sample::select(vec![
            "ls", "pwd", "cat notes.txt", "echo hi", "rg todo src", "git status",
        ]),
        arg in word(),
        common_injection in prop::sample::select(vec![
            "> out.txt",
            ">> out.txt",
            "< in.txt",
            "1>out.txt",
            "2>/tmp/err",
            "2>/dev/null&",
            "2>&1&",
            "`id`",
            "$(id)",
            "\"$(id)\"",
            "\"`id`\"",
            "(pwd)",
            "*",
            "*.rs",
            "?",
            "[a]",
            "{a,b}",
            "$HOME",
            "\"$HOME\"",
            "~root",
            "&",
            "& pwd",
            "&&& pwd",
            "\"unclosed",
            "'unclosed",
            "^flag",
            "%PATH%",
            "\"a\",\"--pre=evil\"",
            "@args",
        ]),
        unicode_hazard in prop::sample::select(vec![
            '\u{00AB}', '\u{00BB}', '\u{2010}', '\u{2013}', '\u{2014}', '\u{2018}',
            '\u{2019}', '\u{201C}', '\u{201D}', '\u{2032}', '\u{2039}', '\u{2212}',
            '\u{300C}', '\u{300F}', '\u{FE58}', '\u{FE63}', '\u{FF02}', '\u{FF07}',
            '\u{FF0D}', '\u{0081}', '\u{0085}', '\u{00A0}', '\u{1680}', '\u{2003}',
            '\u{2028}', '\u{2029}', '\u{202F}', '\u{205F}', '\u{3000}',
        ]),
        native_cmd in prop::sample::select(vec![
            "fd", "rg", "find", "git status", "git diff", "sort", "neha page show", "echo", "cat",
        ]),
        windows_cmd_or_cmdlet in prop::sample::select(vec![
            "sort", "neha page show", "cat", "rg", "echo", "Get-ChildItem", "dir", "ls",
            "Get-Content", "Select-String", "Test-Path", "Get-Item", "Measure-Object",
        ]),
        dangerous_flag_pair in prop::sample::select(vec![
            ("find .", "-exec"),
            ("find .", "-execdir"),
            ("find .", "-ok"),
            ("find .", "-okdir"),
            ("find .", "-delete"),
            ("find .", "-fprint"),
            ("find .", "-fprintf"),
            ("find .", "-fls"),
            ("fd", "-x"),
            ("fd", "-X"),
            ("fd", "-xrm"),
            ("fd", "-Hx"),
            ("fd", "--exec"),
            ("fd", "--exec-batch"),
            ("fd", "--exec=rm"),
            ("git status", "--output=out.txt"),
            ("git diff", "--output=out.txt"),
            ("git diff", "-Oout.txt"),
            ("git diff", "--ext-diff"),
            ("git diff", "--textconv"),
            ("git branch --list", "-d"),
            ("git branch --list", "-D"),
            ("git branch --list", "-m"),
            ("git branch --list", "-f"),
            ("git branch --list", "-u"),
            ("rg", "--pre"),
            ("rg", "--pre=evil"),
            ("sort", "-o"),
            ("sort", "-oout.txt"),
            ("sort", "-ro"),
            ("sort", "--output=out.txt"),
            ("date", "-s"),
            ("date", "-s2026"),
            ("date", "--set=2026"),
            ("date", "010100002026"),
            ("printf", "-v"),
            ("printf", "-vPATH"),
            ("env", "-S"),
            ("env", "-i"),
            ("env", "-u"),
            ("env", "rm"),
        ]),
        quote_mode in 0_u8..3_u8,
    ) {
        // 1. General redirection/substitution/glob/lone-&/unbalanced/PowerShell injections fail closed.
        let injected = format!("{base} {common_injection}");
        prop_assert!(
            !is_read_only_shell_command_for(&injected, style),
            "injection must fail closed ({style:?}): {injected:?}"
        );

        // 2. Unicode quotes, dashes, non-ASCII whitespace and control chars fail closed anywhere.
        for candidate in [
            format!("{unicode_hazard}{base}"),
            format!("{base} {unicode_hazard}{arg}"),
            format!("{base}{unicode_hazard}"),
        ] {
            prop_assert!(
                !is_read_only_shell_command_for(&candidate, style),
                "unicode hazard must fail closed ({style:?}): {candidate:?}"
            );
        }

        // 3. Windows-specific #1166 invariants: single quotes on native/cmd.exe-shared commands,
        //    file-opening redirects/tilde (`2>/dev/null`, `2>$null`), mid-token/attached-suffix
        //    quotes, CRT `\"` escape desync, PowerShell 5.1 `""` desync, and `cmd.exe` `/` switches.
        for win_hazard in [
            format!("{base} '{arg}'"),
            format!("{base} 2>/dev/null"),
            format!("{base} 2>$null"),
            format!("{base} ~/{arg}"),
            format!("{windows_cmd_or_cmdlet} a' $(Set-Content out.txt {arg}) b'"),
            format!("{windows_cmd_or_cmdlet} '{arg}'-OutVariable x"),
            format!("{native_cmd} \"a\\\" -x {arg} \\\"\""),
            format!("{native_cmd} \"a \\\" \" {arg} \"\""),
            format!("{native_cmd} \"a\"\" -x {arg} \"\"b\""),
            format!("{windows_cmd_or_cmdlet} /{arg}"),
            format!("{windows_cmd_or_cmdlet} /o {arg}"),
            format!("{windows_cmd_or_cmdlet} /O {arg}"),
            format!("where {arg}"),
        ] {
            prop_assert!(
                !is_read_only_shell_command_for(&win_hazard, PathStyle::Windows),
                "Windows hazard must fail closed: {win_hazard:?}"
            );
        }

        // 4. Quoted and unquoted dangerous flags on sensitive allowlisted commands fail closed.
        let (cmd_head, flag) = dangerous_flag_pair;
        let rendered_flag = match (style, quote_mode) {
            (_, 0) => flag.to_owned(),
            (_, 1) => format!("\"{flag}\""),
            (PathStyle::Posix, _) => format!("'{flag}'"),
            (PathStyle::Windows, _) => format!("\"{flag}\""),
        };
        let flagged = format!("{cmd_head} {rendered_flag} {arg}");
        prop_assert!(
            !is_read_only_shell_command_for(&flagged, style),
            "dangerous flag must fail closed ({style:?}): {flagged:?}"
        );
    }

    // -------------------------------------------------------------------------
    // Adversarial Shell Suite 2: Arbitrary Unicode panic-freedom & UTF-8
    // boundary fuzzing across all shell parsers and byte-indexed scanners.
    // -------------------------------------------------------------------------
    #[test]
    fn shell_scanners_never_panic_on_arbitrary_or_adversarial_unicode(
        arbitrary in any::<String>(),
        crafted in adversarial_unicode_shell(),
        style in path_style(),
    ) {
        for input in [&arbitrary, &crafted] {
            let _ = is_read_only_shell_command_for(input, style);
            let _ = allow_shell_first_stage(input, style);
            let _ = shell_words(input, style);
            if let Some(prefix) = lasting_shell_prefix(input, style) {
                prop_assert!(!prefix.is_empty(), "derived prefix must never be empty");
                prop_assert!(prefix.is_ascii(), "derived prefix must be ASCII: {prefix:?}");
                prop_assert!(
                    !prefix.chars().any(|ch| matches!(
                        ch,
                        ';' | '|' | '&' | '\n' | '\r' | '`' | '>' | '<' | '(' | ')'
                    )),
                    "derived prefix must never carry shell metacharacters: {prefix:?}"
                );
            }
        }
    }

    // -------------------------------------------------------------------------
    // Adversarial Shell Suite 3: `lasting_shell_prefix` & `allow_command_matches`
    // security invariants (unsafe interpreters/wrappers, env assignments,
    // compound refusal, word-boundary enforcement, bare-command self-match).
    // -------------------------------------------------------------------------
    #[test]
    fn lasting_shell_prefix_and_allow_command_matches_enforce_security_invariants(
        style in path_style(),
        unsafe_word in prop::sample::select(vec![
            "sh", "bash", "zsh", "fish", "cmd", "powershell", "pwsh", "node", "ruby", "perl",
            "rm", "mv", "dd", "curl", "wget", "sudo", "env", "xargs", "nohup", "timeout",
            "exec", "eval", "open", "start", "command", "cd", "export", "unset", "set",
            "source", "alias", "unalias", "trap", "builtin", "kill", "time", "watch",
            "nice", "stdbuf", "setsid", "npx", "pnpx", "parallel", "ssh", "python",
            "python3", "python3.12", "powershell7", "start-process",
        ]),
        path_prefix in prop::sample::select(vec!["", "/usr/bin/", "/bin/", "C:\\Windows\\System32\\"]),
        version_suffix in prop::sample::select(vec!["", "3", "3.12", "20"]),
        exe_suffix in prop::sample::select(vec!["", ".exe", ".EXE"]),
        uppercase_unsafe in any::<bool>(),
        safe_bare in prop::sample::select(vec![
            "rg", "pytest", "make", "ruff", "eslint", "just", "ls", "cat", "fd",
        ]),
        boundary_suffix in "[a-z0-9]{1,6}",
        plain_arg in word(),
        compound_tail in prop::sample::select(vec![
            "; rm -rf /",
            "&& rm -rf /",
            "|| rm -rf /",
            "> out.txt",
            "< in.txt",
            "| rm -rf /",
            "&",
            "$(id)",
            "`id`",
            "\nrm -rf /",
        ]),
        env_key in "[A-Za-z_][A-Za-z0-9_]{0,6}",
        subcommand_cli in prop::sample::select(vec![
            "git", "cargo", "npm", "pnpm", "yarn", "kubectl", "gh", "docker", "neha",
        ]),
    ) {
        // 1. Unsafe interpreters/wrappers/destructive/builtins NEVER yield a lasting prefix,
        //    even with path prefixes, version suffixes, `.exe`, or uppercase spelling.
        let base_unsafe = if uppercase_unsafe {
            unsafe_word.to_ascii_uppercase()
        } else {
            unsafe_word.to_owned()
        };
        let normalized_path = match style {
            PathStyle::Posix if path_prefix.contains('\\') => "",
            _ => path_prefix,
        };
        let unsafe_cmd = format!("{normalized_path}{base_unsafe}{version_suffix}{exe_suffix} {plain_arg}");
        prop_assert_eq!(
            lasting_shell_prefix(&unsafe_cmd, style),
            None,
            "unsafe command must never produce a lasting prefix ({:?}): {:?}",
            style,
            unsafe_cmd
        );

        // 2. Leading env assignment NEVER yields a lasting prefix.
        let env_cmd = format!("{env_key}={plain_arg} {safe_bare} {plain_arg}");
        prop_assert_eq!(
            lasting_shell_prefix(&env_cmd, style),
            None,
            "env assignment must never produce a lasting prefix ({:?}): {:?}",
            style,
            env_cmd
        );

        // 3. Compound / redirected / substituted / non-read-only piped commands NEVER yield a
        //    lasting prefix and NEVER match an Allow rule.
        let compound_cmd = format!("{safe_bare} {plain_arg} {compound_tail}");
        prop_assert_eq!(
            lasting_shell_prefix(&compound_cmd, style),
            None,
            "compound form must never produce a lasting prefix ({:?}): {:?}",
            style,
            compound_cmd
        );
        prop_assert!(
            !allow_command_matches(&compound_cmd, safe_bare, style),
            "compound form must never match Allow prefix ({style:?}): {compound_cmd:?}"
        );

        // 4. Word-boundary enforcement: `safe_bare` must NEVER match `safe_bare + suffix`.
        let longer_word = format!("{safe_bare}{boundary_suffix}");
        prop_assert!(
            !allow_command_matches(&longer_word, safe_bare, style),
            "word boundary violated ({style:?}): {safe_bare:?} matched {longer_word:?}"
        );
        prop_assert!(
            !allow_command_matches(&format!("{longer_word} {plain_arg}"), safe_bare, style),
            "word boundary violated with args ({style:?}): {safe_bare:?} matched {longer_word:?}"
        );

        // 5. Bare-command self-match: a safe bare command derives itself and matches itself.
        let bare_cmd = format!("{safe_bare} {plain_arg}");
        let derived = lasting_shell_prefix(&bare_cmd, style);
        prop_assert_eq!(derived.as_deref(), Some(safe_bare));
        prop_assert!(allow_command_matches(&bare_cmd, safe_bare, style));
        prop_assert!(allow_command_matches(safe_bare, safe_bare, style));
        if style == PathStyle::Windows {
            let upper_cmd = format!("{} {plain_arg}", safe_bare.to_ascii_uppercase());
            prop_assert!(allow_command_matches(&upper_cmd, safe_bare, style));
        }

        // 6. Subcommand CLIs without a subcommand or with a leading flag NEVER yield a prefix.
        prop_assert_eq!(lasting_shell_prefix(subcommand_cli, style), None);
        prop_assert_eq!(
            lasting_shell_prefix(&format!("{subcommand_cli} --version"), style),
            None
        );
    }

    // -------------------------------------------------------------------------
    // Adversarial Shell Suite 4: Multi-line compositionality of
    // `is_read_only_shell_command_for` and parity with `cautions_for_call_for`.
    // -------------------------------------------------------------------------
    #[test]
    fn multiline_read_only_compositionality_and_caution_parity(
        style in path_style(),
        use_crlf in any::<bool>(),
        insert_blank_lines in any::<bool>(),
        poison_index in 0_usize..5_usize,
        bad_line_posix in unsafe_shell_line(PathStyle::Posix),
        bad_line_win in unsafe_shell_line(PathStyle::Windows),
        arbitrary_cmd in adversarial_unicode_shell(),
        safe_lines_posix in prop::collection::vec(safe_read_only_line(PathStyle::Posix), 1..=4),
        safe_lines_win in prop::collection::vec(safe_read_only_line(PathStyle::Windows), 1..=4),
    ) {
        let sep = if use_crlf { "\r\n" } else { "\n" };
        let (safe_lines, bad_line) = match style {
            PathStyle::Posix => (safe_lines_posix, bad_line_posix),
            PathStyle::Windows => (safe_lines_win, bad_line_win),
        };

        // Joining any non-empty sequence of proven read-only lines (with optional blank
        // lines) MUST stay read-only and carry no NotUndoable caution.
        let mut composed = Vec::new();
        for line in &safe_lines {
            prop_assert!(is_read_only_shell_command_for(line, style));
            if insert_blank_lines {
                composed.push("   ".to_owned());
            }
            composed.push(line.clone());
        }
        let all_safe_script = composed.join(sep);
        prop_assert!(
            is_read_only_shell_command_for(&all_safe_script, style),
            "all-safe multiline script must classify read-only ({style:?}): {all_safe_script:?}"
        );
        prop_assert_eq!(
            cautions_for_call_for(
                neha_loop::tools::SHELL,
                &json!({ "command": &all_safe_script }),
                style,
            ),
            Vec::<Caution>::new()
        );

        // Inserting ANY single unsafe line at ANY position MUST flip the whole script
        // to non-read-only and restore the NotUndoable caution.
        prop_assert!(!is_read_only_shell_command_for(&bad_line, style));
        let mut poisoned = safe_lines;
        let idx = poison_index % (poisoned.len() + 1);
        poisoned.insert(idx, bad_line);
        let poisoned_script = poisoned.join(sep);
        prop_assert!(
            !is_read_only_shell_command_for(&poisoned_script, style),
            "poisoned multiline script must fail closed ({style:?}): {poisoned_script:?}"
        );
        prop_assert_eq!(
            cautions_for_call_for(
                neha_loop::tools::SHELL,
                &json!({ "command": &poisoned_script }),
                style,
            ),
            vec![Caution::NotUndoable]
        );

        // Exact parity between `is_read_only_shell_command_for` and `cautions_for_call_for`
        // across arbitrary shell inputs, while mutating non-shell tools ALWAYS keep NotUndoable.
        let expected_cautions = if is_read_only_shell_command_for(&arbitrary_cmd, style) {
            Vec::new()
        } else {
            vec![Caution::NotUndoable]
        };
        prop_assert_eq!(
            cautions_for_call_for(
                neha_loop::tools::SHELL,
                &json!({ "command": &arbitrary_cmd }),
                style,
            ),
            expected_cautions
        );
        for non_shell_mutating in [
            neha_loop::tools::PROCESS_START,
            neha_loop::tools::WRITE_FILE,
            neha_loop::tools::RUN_SKILL_SCRIPT,
        ] {
            prop_assert_eq!(
                cautions_for_call_for(
                    non_shell_mutating,
                    &json!({ "command": &all_safe_script }),
                    style,
                ),
                vec![Caution::NotUndoable]
            );
        }
    }
}
