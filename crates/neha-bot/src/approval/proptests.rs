use neha::folder::PathStyle;
use neha::id::Id;
use neha::record::RuleEffect;
use neha::seq::Seq;
use neha_loop::{Decision, RecordedCall as LoopCall};
use proptest::prelude::*;
use proptest::test_runner::RngSeed;
use serde_json::json;

use neha_record::state::RuleView;

use super::{
    DerivedRule, ambiguous_rule_at, ambiguous_ssh_shell, decisive_rule, mcp_tool_is_read_only,
    rule_covers_for_target, rule_matches_at_for_target, rule_specificity,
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
        style in prop_oneof![Just(PathStyle::Posix), Just(PathStyle::Windows)],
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
}
