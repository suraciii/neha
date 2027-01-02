//! Bot tests kept in the Space layer while they need app fixtures or infrastructure.

mod approval {
    use std::collections::HashMap;
    use std::sync::atomic::AtomicBool;
    use std::sync::{Arc, Mutex};

    use neha::id::Id;
    use neha::record::{
        ApprovalReason, ApprovalScope, Author, ComputerSharing, EventDraft, EventKind,
        LocalExecutionPolicy, RuleEffect, SshAuthKind, SshComputerConfig,
    };
    use serde_json::json;

    use crate::commands::fixtures::{TestSpace, account, ask, bot_view, call, run_view};
    use neha_bot::run::journal::{
        ApprovalCard, ApprovalPlan, LOCAL_OWNER_ONLY_REFUSAL, PromptParts, RunLog,
        explicit_ask_rule_matches, minimal_prompts_may_skip, plan_approval_async,
        plan_approval_bound,
    };
    use neha_record::state::{AccessView, BotView, RunStatus, RunView, StateCollections as _};

    /// One Run on an SSH Home Computer, with the rule table a test may fill.
    struct Panel {
        space: TestSpace,
        bot: BotView,
        run: RunView,
        computer: Id,
        /// The User this Run acts for.
        acting: Id,
        /// The directory the Run named, when it named one.
        cwd: Option<String>,
    }

    async fn panel(read_only: bool) -> Panel {
        panel_with("ssh", read_only, None).await
    }

    async fn panel_with(kind: &str, read_only: bool, cwd: Option<&str>) -> Panel {
        let space = TestSpace::open().await;
        let owner = Id::new();
        let computer = Id::new();
        let mut bot = bot_view();
        bot.owner = owner;
        bot.computer = computer;
        bot.chat = Id::new();
        let mut run = run_view(None);
        run.bot = bot.id;
        run.chat = bot.chat;
        run.acting = owner;
        run.computer = Some(computer);
        run.status = RunStatus::Running;
        let ssh = (kind == "ssh").then(|| SshComputerConfig {
            host: "build.example.com".to_owned(),
            port: 22,
            username: "ada".to_owned(),
            host_key_fingerprint: "SHA256:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA".to_owned(),
            auth_kind: SshAuthKind::PrivateKey,
            read_only,
        });
        let view = neha_record::entities::recorded_computer(
            computer,
            owner,
            kind.to_owned(),
            "/srv".to_owned(),
            "Build Box".to_owned(),
            ComputerSharing::Shared,
            false,
            ssh,
            None,
            None,
        )
        .expect("an SSH Computer view");
        {
            let mut state = space.state.write().expect("the Space state");
            state.computers.insert(computer, view);
            state.computer_order.push(computer);
            state
                .chats
                .insert(bot.chat, crate::commands::fixtures::private_chat(&bot));
            state.bots.insert(bot.id, bot.clone());
            state.runs.insert(run.id, run.clone());
            // The panel's default Run came from a Message its acting User
            // wrote: tests about attendance change the origin explicitly.
            state.insert_attended_run(run.id);
        }
        // A Local Computer's actions reach it across a channel, so the policy
        // refuses one that has no live link before any card. These fixtures
        // exercise rules and cards, not the offline guard, so a Local Computer
        // is connected here. An SSH Computer is dialed by this process and
        // needs no link.
        if kind == "local" {
            let (frames, _incoming) = tokio::sync::mpsc::channel(1);
            space.plane.links.connect(
                computer,
                frames,
                crate::computer_link::AccessCapabilities::UNSUPPORTED,
            );
        }

        Panel {
            space,
            bot,
            run,
            computer,
            acting: owner,
            cwd: cwd.map(ToOwned::to_owned),
        }
    }

    impl Panel {
        /// The Run handles one plan reads through.
        fn log(&self) -> RunLog<'_> {
            RunLog {
                plane: self.space.deps().plane.as_ref(),
                deps: self.space.deps(),
                bot: self.bot.id,
                acting: self.acting,
                run: self.run.id,
                chat: self.bot.chat,
                cwd: self.cwd.clone(),
                access: AccessView::default(),
                cards: Arc::new(Mutex::new(HashMap::new())),
                card_locks: std::sync::Arc::new(std::sync::Mutex::new(
                    std::collections::HashMap::new(),
                )),
                attempted: Arc::new(AtomicBool::new(false)),
                parts: PromptParts {
                    bot_name: "Scout".to_owned(),
                    bot: self.bot.id,
                    chat: self.bot.chat,
                    run: self.run.id,
                    acting: self.acting,
                    skills: String::new(),
                    unavailable_mcps: Vec::new(),
                    prerequisite_evidence: HashMap::new(),
                    capabilities: neha_bot::run::PromptCapabilities::default(),
                    runtime: self.space.plane.bot_runtime.clone(),
                },
                history_cursors: Vec::new(),
            }
        }

        fn plan(&self, tool: &str, arguments: serde_json::Value) -> ApprovalPlan {
            let log = self.log();
            let state = self.space.state.read().expect("the Space state");
            plan_approval_bound(&state, &log, &call(tool, arguments), None)
                .expect("the plan resolves")
        }

        /// Plans through the async entry point, which reads the record for one
        /// cross-Run `process_write` first.
        async fn plan_async(&self, tool: &str, arguments: serde_json::Value) -> ApprovalPlan {
            let log = self.log();
            plan_approval_async(&log, &call(tool, arguments))
                .await
                .expect("the plan resolves")
        }

        /// Adds one granted SSH Computer with the given Workspace and name.
        fn grant_ssh(&self, name: &str, workspace: &str) -> Id {
            let id = Id::new();
            let view = neha_record::entities::recorded_computer(
                id,
                self.bot.owner,
                "ssh".to_owned(),
                workspace.to_owned(),
                name.to_owned(),
                ComputerSharing::Shared,
                false,
                Some(SshComputerConfig {
                    host: "srv.example.com".to_owned(),
                    port: 22,
                    username: "ada".to_owned(),
                    host_key_fingerprint: "SHA256:BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB"
                        .to_owned(),
                    auth_kind: SshAuthKind::PrivateKey,
                    read_only: false,
                }),
                None,
                None,
            )
            .expect("a granted SSH Computer view");
            {
                let mut state = self.space.state.write().expect("the Space state");
                state.computers.insert(id, view);
                state.computer_order.push(id);
                state.insert_computer_grant((id, self.bot.id));
            }
            id
        }

        /// Adds one granted Local Computer with the given Workspace and name.
        fn grant_local(&self, name: &str, workspace: &str) -> Id {
            let id = Id::new();
            let view = neha_record::entities::recorded_computer(
                id,
                self.bot.owner,
                "local".to_owned(),
                workspace.to_owned(),
                name.to_owned(),
                ComputerSharing::Shared,
                false,
                None,
                None,
                None,
            )
            .expect("a granted Local Computer view");
            {
                let mut state = self.space.state.write().expect("the Space state");
                state.computers.insert(id, view);
                state.computer_order.push(id);
                state.insert_computer_grant((id, self.bot.id));
            }
            let (frames, _incoming) = tokio::sync::mpsc::channel(1);
            self.space.plane.links.connect(
                id,
                frames,
                crate::computer_link::AccessCapabilities::UNSUPPORTED,
            );
            id
        }

        /// Records a lasting first-use answer on the Home Computer.
        fn allow_first_use(&self) {
            let mut state = self.space.state.write().expect("the Space state");
            state.insert_first_use_allowed((self.bot.id, self.bot.owner, self.computer));
        }

        /// Records one explicit execution policy for the Home Computer.
        fn set_policy(&self, policy: LocalExecutionPolicy) {
            let mut state = self.space.state.write().expect("the Space state");
            state
                .computers
                .get_mut(&self.computer)
                .expect("the Home Computer")
                .execution_policy = Some(policy);
        }

        /// Makes this Run act for another User.
        fn set_acting(&mut self, acting: Id) {
            self.acting = acting;
            let mut state = self.space.state.write().expect("the Space state");
            state.runs.get_mut(&self.run.id).expect("the Run").acting = acting;
        }

        /// Moves this Run into a private Group with the given second User, or
        /// makes the Group public.
        fn move_to_group(&self, owner: Id, second: Option<Id>, public: bool) -> Id {
            let group = Id::new();
            let mut members = vec![json!({"member": {"kind": "bot", "id": self.bot.id}})];
            if let Some(second) = second {
                members.push(json!({"member": {"kind": "user", "id": second}}));
            }
            let view: neha_record::state::GroupView = serde_json::from_value(json!({
                "id": group,
                "owner": owner,
                "name": "Solo",
                "members": members,
                "everyone": if public { Some("read") } else { None },
            }))
            .expect("a Group view");
            let mut state = self.space.state.write().expect("the Space state");
            state.groups.insert(group, view);
            state.runs.get_mut(&self.run.id).expect("the Run").chat = group;
            group
        }

        /// Adds one second User to a Group this Run works in.
        fn add_group_member(&self, group: Id, _owner: Id, member: Id) {
            let mut state = self.space.state.write().expect("the Space state");
            state
                .groups
                .get_mut(&group)
                .expect("the Group")
                .members
                .push(
                    serde_json::from_value(json!({"member": {"kind": "user", "id": member}}))
                        .expect("a Group member"),
                );
        }
    }

    /// Writes one rule about this panel's Bot, acting User, and Computer.
    fn write_rule(panel: &Panel, effect: RuleEffect, prefix: &str) {
        let mut rule = ask("shell", Some(prefix), None);
        rule.effect = effect;
        rule.bot = panel.bot.id;
        rule.user = panel.bot.owner;
        rule.computer = Some(panel.computer);
        panel
            .space
            .state
            .write()
            .expect("the Space state")
            .rules
            .push(rule);
    }

    /// Writes one rule a record wrote before Computers were named.
    fn write_unbound_rule(panel: &Panel, effect: RuleEffect, prefix: &str) {
        let mut rule = ask("shell", Some(prefix), None);
        rule.effect = effect;
        rule.bot = panel.bot.id;
        rule.user = panel.bot.owner;
        assert_eq!(rule.computer, None);
        panel
            .space
            .state
            .write()
            .expect("the Space state")
            .rules
            .push(rule);
    }

    /// Writes one lasting path rule bound to `computer`, returning its id.
    fn write_path_rule(panel: &Panel, computer: Id, effect: RuleEffect, prefix: &str) -> Id {
        write_path_rule_for(panel, "write_file", computer, effect, prefix)
    }

    /// Writes one lasting path rule for `tool` bound to `computer`, returning
    /// its id.
    fn write_path_rule_for(
        panel: &Panel,
        tool: &str,
        computer: Id,
        effect: RuleEffect,
        prefix: &str,
    ) -> Id {
        let mut rule = ask(tool, None, Some(prefix));
        rule.effect = effect;
        rule.bot = panel.bot.id;
        rule.user = panel.bot.owner;
        rule.computer = Some(computer);
        let id = rule.rule;
        panel
            .space
            .state
            .write()
            .expect("the Space state")
            .rules
            .push(rule);
        id
    }

    /// Writes one lasting whole-tool rule bound to `computer`, returning its id.
    fn write_tool_rule(panel: &Panel, computer: Id, effect: RuleEffect) -> Id {
        write_tool_rule_for(panel, "write_file", computer, effect)
    }

    /// Writes one lasting whole-tool rule for `tool` bound to `computer`,
    /// returning its id.
    fn write_tool_rule_for(panel: &Panel, tool: &str, computer: Id, effect: RuleEffect) -> Id {
        let mut rule = ask(tool, None, None);
        rule.effect = effect;
        rule.bot = panel.bot.id;
        rule.user = panel.bot.owner;
        rule.computer = Some(computer);
        let id = rule.rule;
        panel
            .space
            .state
            .write()
            .expect("the Space state")
            .rules
            .push(rule);
        id
    }

    /// Writes one lasting shell rule bound to `computer`.
    fn write_shell_rule_for(panel: &Panel, computer: Id, effect: RuleEffect, prefix: &str) {
        let mut rule = ask("shell", Some(prefix), None);
        rule.effect = effect;
        rule.bot = panel.bot.id;
        rule.user = panel.bot.owner;
        rule.computer = Some(computer);
        panel
            .space
            .state
            .write()
            .expect("the Space state")
            .rules
            .push(rule);
    }

    /// Records one finished Computer action the Run read: a shell or file read
    /// on the Home Computer when `server` is `None`, and an MCP answer
    /// otherwise.
    fn record_action(panel: &Panel, tool: &str, server: Option<Id>) {
        let mut state = panel.space.state.write().expect("the Space state");
        state
            .runs
            .get_mut(&panel.run.id)
            .expect("the Run")
            .actions
            .push(neha_record::state::ActionView {
                id: Id::new(),
                step: 1,
                tool: tool.to_owned(),
                arguments: json!({}),
                server,
                computer: None,
                skill: None,
                script: None,
                script_sha256: None,
                finished: true,
                status: neha::record::ActionStatus::Succeeded,
                output: String::new(),
                shell: None,
                truncated: false,
                omitted_bytes: 0,
                error: None,
                image: None,
                refused_reason: None,
                refused_computer: None,
            });
    }

    /// Records one parent reply that consumed the delivery of a Subagent Run
    /// with the given durable taint.
    fn consume_delivery(panel: &Panel, tainted: bool) {
        let mut child = run_view(None);
        child.id = Id::new();
        child.bot = panel.bot.id;
        child.chat = panel.bot.chat;
        child.acting = panel.bot.owner;
        child.subagent = Some(Id::new());
        child.status = RunStatus::Succeeded;
        child.tainted = Some(tainted);
        child.external_taint = Some(tainted);
        let mut state = panel.space.state.write().expect("the Space state");
        state.runs.insert(child.id, child.clone());
        state.replies.insert(
            panel.run.id,
            vec![neha::record::RunReply {
                run: panel.run.id,
                step: 1,
                consumed_steers: Vec::new(),
                content: None,
                calls: Vec::new(),
                usage: None,
                decision: None,
                consumed_deliveries: vec![child.id],

                web_activities: Vec::new(),
            }],
        );
    }

    /// Records one `subagent_list` detail answer with the given durable taint.
    fn read_subagent_detail(panel: &Panel, tainted: bool) {
        let detail = neha::record::RecordedCall {
            call: "detail-call".to_owned(),
            tool: neha_loop::tools::SUBAGENT_LIST.to_owned(),
            server: None,
            model_name: None,
            arguments: json!({"subagent": "00000000-0000-0000-0000-000000000000"}),
            refused: None,
        };
        let answer = json!({
            "subagent": "00000000-0000-0000-0000-000000000000",
            "output": "the child found 42",
            "tainted": tainted,
            "external_taint": tainted,
        })
        .to_string();
        let mut state = panel.space.state.write().expect("the Space state");
        state
            .subagent_answers
            .insert((panel.run.id, 1, detail.call.clone()), answer);
        state.replies.insert(
            panel.run.id,
            vec![neha::record::RunReply {
                run: panel.run.id,
                step: 1,
                consumed_steers: Vec::new(),
                content: None,
                calls: vec![detail],
                usage: None,
                decision: None,
                consumed_deliveries: Vec::new(),

                web_activities: Vec::new(),
            }],
        );
    }

    #[tokio::test]
    async fn a_writable_ssh_command_asks_ssh_action_by_default() {
        let panel = panel(false).await;

        match panel.plan("shell", json!({"command": "make"})) {
            ApprovalPlan::Wait(card) => {
                assert_eq!(card.reason, ApprovalReason::SshAction);
                assert_eq!(card.computer, panel.computer);
                assert!(
                    card.lasting_scope.is_some(),
                    "the card offers a machine-bound lasting answer"
                );
            }
            _ => panic!("a writable SSH command asks before it runs"),
        }

        // A write asks the same way: the guard covers every tool the one
        // refusal authority names.
        match panel.plan(
            "write_file",
            json!({"path": "build.txt", "content": "done"}),
        ) {
            ApprovalPlan::Wait(card) => assert_eq!(card.reason, ApprovalReason::SshAction),
            _ => panic!("a writable SSH write asks before it runs"),
        }
    }

    #[tokio::test]
    async fn a_read_only_ssh_computer_refuses_a_shell_before_any_card_and_still_reads() {
        let panel = panel(true).await;

        match panel.plan("shell", json!({"command": "make"})) {
            ApprovalPlan::Refuse(reason) => assert!(
                reason.contains("Build Box is a read-only SSH Computer, so shell is refused"),
                "{reason}"
            ),
            _ => panic!("a read-only SSH Computer must refuse the shell outright"),
        }
        match panel.plan(
            "write_file",
            json!({"path": "build.txt", "content": "done"}),
        ) {
            ApprovalPlan::Refuse(reason) => assert!(
                reason.contains("so write_file is refused"),
                "a read-only host refuses the write outright: {reason}"
            ),
            _ => panic!("a read-only SSH Computer must refuse the write outright"),
        }
        assert!(
            matches!(
                panel.plan("read_file", json!({"path": "notes.txt"})),
                ApprovalPlan::Allow(_)
            ),
            "a read-only host still lets the Bot read"
        );
    }

    #[tokio::test]
    async fn a_bound_allow_rule_covers_a_writable_ssh_command() {
        let panel = panel(false).await;
        write_rule(&panel, RuleEffect::Allow, "make");

        assert!(
            matches!(
                panel.plan("shell", json!({"command": "make all"})),
                ApprovalPlan::Allow(_)
            ),
            "a lasting Allow rule bound to the Computer runs the command unasked"
        );

        // A command under another prefix is not covered by the rule.
        match panel.plan("shell", json!({"command": "rm -rf build"})) {
            ApprovalPlan::Wait(card) => assert_eq!(card.reason, ApprovalReason::SshAction),
            _ => panic!("a command outside the rule prefix asks again"),
        }
    }

    #[tokio::test]
    async fn an_explicit_ask_rule_keeps_its_rule_card_on_ssh() {
        let panel = panel(false).await;
        write_rule(&panel, RuleEffect::Ask, "make");

        match panel.plan("shell", json!({"command": "make all"})) {
            ApprovalPlan::Wait(card) => {
                assert_eq!(card.reason, ApprovalReason::Rule);
                assert!(
                    card.rule.is_some(),
                    "the card names the Ask rule it answers"
                );
            }
            _ => panic!("an explicit Ask rule keeps its ordinary card"),
        }
    }

    #[tokio::test]
    async fn an_unbound_allow_rule_never_covers_an_ssh_home() {
        let panel = panel(false).await;
        write_unbound_rule(&panel, RuleEffect::Allow, "make");

        // A rule written before Computers were named covers a Local Home only.
        // SSH has no fence such a rule could consent to, so the command still
        // asks its own card.
        match panel.plan("shell", json!({"command": "make all"})) {
            ApprovalPlan::Wait(card) => assert_eq!(card.reason, ApprovalReason::SshAction),
            _ => panic!("an unbound Allow rule must not cover an SSH action"),
        }

        // The same rule on a Local Home keeps its ordinary meaning.
        let local = panel_with("local", false, None).await;
        write_unbound_rule(&local, RuleEffect::Allow, "make");
        local.allow_first_use();
        assert!(
            matches!(
                local.plan("shell", json!({"command": "make all"})),
                ApprovalPlan::Allow(_)
            ),
            "an unbound rule still covers a Local Home"
        );
    }

    #[tokio::test]
    async fn a_granted_ssh_card_and_its_scope_use_the_targets_workspace() {
        let panel = panel_with("ssh", false, Some("/work")).await;
        let granted = panel.grant_ssh("Web Box", "/srv");

        match panel.plan(
            "write_file",
            json!({"path": "report.txt", "computer": "Web Box"}),
        ) {
            ApprovalPlan::Wait(card) => {
                assert_eq!(card.computer, granted);
                assert_eq!(card.reason, ApprovalReason::SshAction);
                assert_eq!(
                    card.cwd.as_deref(),
                    Some("/srv"),
                    "the card names the target's directory, not the Run's"
                );
                assert_eq!(
                    card.lasting_scope,
                    Some(ApprovalScope::Files {
                        path: "/srv".to_owned()
                    }),
                    "the lasting scope is the target's own directory"
                );
            }
            _ => panic!("a writable SSH write asks before it runs"),
        }
    }

    #[tokio::test]
    async fn an_ssh_allow_rule_cannot_be_escaped_with_a_parent_directory() {
        let panel = panel_with("ssh", false, Some("/work")).await;
        let granted = panel.grant_ssh("Web Box", "/srv/app");

        // A relative path the host can name resolves to its absolute target,
        // so the card and the lasting scope name the directory the write lands
        // in, never the relative root `.`.
        match panel.plan(
            "write_file",
            json!({"path": "config.txt", "computer": "Web Box"}),
        ) {
            ApprovalPlan::Wait(card) => {
                assert_eq!(card.cwd.as_deref(), Some("/srv/app"));
                assert_eq!(
                    card.lasting_scope,
                    Some(ApprovalScope::Files {
                        path: "/srv/app".to_owned()
                    })
                );
            }
            _ => panic!("a writable SSH write asks before it runs"),
        }

        write_path_rule(&panel, granted, RuleEffect::Allow, "/srv/app");
        write_path_rule(&panel, granted, RuleEffect::Allow, "/srv");

        assert!(
            matches!(
                panel.plan(
                    "write_file",
                    json!({"path": "config.txt", "computer": "Web Box"}),
                ),
                ApprovalPlan::Allow(_)
            ),
            "the lasting rule covers a file inside the target's Workspace"
        );

        // The host folds `..` to `/srv/report.txt`, which the `/srv` rule used
        // to cover. A path with a `..` component cannot be named, so no Allow
        // rule matches it and the card offers no Always allow.
        match panel.plan(
            "write_file",
            json!({"path": "../report.txt", "computer": "Web Box"}),
        ) {
            ApprovalPlan::Wait(card) => {
                assert_eq!(
                    card.reason,
                    ApprovalReason::SshAction,
                    "a parent directory that leaves the rule's folder asks again"
                );
                assert_eq!(
                    card.lasting_scope, None,
                    "a `..` path must not become a lasting scope"
                );
            }
            _ => panic!("a `..` escape must not run under the rule"),
        }

        // An absolute `..` is no more nameable: the host would fold it to
        // `/srv/x` too, which the `/srv` rule used to cover.
        match panel.plan(
            "write_file",
            json!({"path": "/srv/app/../x", "computer": "Web Box"}),
        ) {
            ApprovalPlan::Wait(card) => {
                assert_eq!(card.reason, ApprovalReason::SshAction);
                assert_eq!(card.lasting_scope, None);
            }
            _ => panic!("an absolute `..` must not run under the rule"),
        }
    }

    #[tokio::test]
    async fn a_local_home_keeps_its_own_reading_of_a_parent_path() {
        let local = panel_with("local", false, None).await;
        local.allow_first_use();
        write_path_rule(&local, local.computer, RuleEffect::Allow, ".");

        // Every other Computer keeps the baseline reading of a path: the
        // machine's own fence, not the Approval card, judges a write that
        // climbs out of the Workspace.
        assert!(
            matches!(
                local.plan("write_file", json!({"path": "../secrets.txt"})),
                ApprovalPlan::Allow(_)
            ),
            "a Local Home is unchanged by the SSH path folding"
        );
    }

    #[tokio::test]
    async fn an_ssh_target_without_a_base_directory_offers_no_lasting_scope() {
        let panel = panel(false).await;
        let granted = panel.grant_ssh("Web Box", "");

        match panel.plan(
            "write_file",
            json!({"path": "report.txt", "computer": "Web Box"}),
        ) {
            ApprovalPlan::Wait(card) => {
                assert_eq!(card.computer, granted);
                assert_eq!(card.cwd, None);
                assert_eq!(
                    card.lasting_scope, None,
                    "no base directory means no lasting scope, only Allow once"
                );
            }
            _ => panic!("a writable SSH write asks before it runs"),
        }

        // A path rule, even the relative root `.`, cannot judge a path the
        // Space cannot name, so it never covers a `..` escape.
        write_path_rule(&panel, granted, RuleEffect::Allow, ".");
        match panel.plan(
            "write_file",
            json!({"path": "../secrets.txt", "computer": "Web Box"}),
        ) {
            ApprovalPlan::Wait(card) => assert_eq!(card.reason, ApprovalReason::SshAction),
            _ => panic!("a relative rule must not cover a path with no base directory"),
        }

        // A whole-tool rule names no prefix, but a relative path with no base
        // directory still names no target a rule could approve: the card keeps
        // its one-time answer.
        write_tool_rule(&panel, granted, RuleEffect::Allow);
        match panel.plan(
            "write_file",
            json!({"path": "report.txt", "computer": "Web Box"}),
        ) {
            ApprovalPlan::Wait(card) => {
                assert_eq!(
                    card.reason,
                    ApprovalReason::SshAction,
                    "an unnameable path must not match a whole-tool Allow rule"
                );
                assert_eq!(card.lasting_scope, None);
            }
            _ => panic!("a whole-tool Allow rule must not cover an unnameable path"),
        }

        // An explicit Ask rule is the User's own boundary, so it still matches
        // the tool and keeps its ordinary rule card.
        write_tool_rule(&panel, granted, RuleEffect::Ask);
        match panel.plan(
            "write_file",
            json!({"path": "report.txt", "computer": "Web Box"}),
        ) {
            ApprovalPlan::Wait(card) => assert_eq!(
                card.reason,
                ApprovalReason::Rule,
                "an explicit Ask rule still asks for itself"
            ),
            _ => panic!("an explicit Ask rule must keep its card"),
        }
    }

    #[tokio::test]
    async fn an_ssh_card_seals_the_target_settings_it_was_planned_for() {
        let panel = panel(false).await;
        let expected = {
            let state = panel.space.state.read().expect("the Space state");
            let view = state
                .computers
                .get(&panel.computer)
                .expect("the Home Computer");
            let config = view.ssh.as_ref().expect("an SSH Computer's settings");
            neha_ssh::settings_digest(config, &view.working_dir)
        };
        match panel.plan("shell", json!({"command": "pwd"})) {
            ApprovalPlan::Wait(card) => assert_eq!(
                card.ssh_settings.as_deref(),
                Some(expected.as_str()),
                "the card records the SSH settings the User is asked about"
            ),
            _ => panic!("an SSH execution asks before it runs"),
        }

        // A Local Computer's card carries no SSH settings: its daemon's fence,
        // not an SSH digest, answers for the machine.
        let local = panel_with("local", false, None).await;
        match local.plan("shell", json!({"command": "pwd"})) {
            ApprovalPlan::Wait(card) => assert_eq!(
                card.ssh_settings, None,
                "a Local Computer's card seals no SSH settings"
            ),
            _ => panic!("the first use of a Local Computer asks"),
        }
    }

    #[tokio::test]
    async fn a_relative_ssh_workspace_is_no_approval_base() {
        let panel = panel(false).await;
        let granted = panel.grant_ssh("Dot Box", ".");

        // A relative Workspace is where the host starts the action, not an
        // absolute directory the Space could judge a path under, so the card
        // cannot offer an Always allow.
        match panel.plan(
            "write_file",
            json!({"path": "config.txt", "computer": "Dot Box"}),
        ) {
            ApprovalPlan::Wait(card) => {
                assert_eq!(card.computer, granted);
                assert_eq!(card.cwd, None, "a relative Workspace is no known base");
                assert_eq!(card.lasting_scope, None);
            }
            _ => panic!("a writable SSH write asks before it runs"),
        }

        // Neither a path rule nor a whole-tool rule may approve a target the
        // Space cannot name.
        write_path_rule(&panel, granted, RuleEffect::Allow, ".");
        write_path_rule(&panel, granted, RuleEffect::Allow, "/");
        write_tool_rule(&panel, granted, RuleEffect::Allow);
        match panel.plan(
            "write_file",
            json!({"path": "config.txt", "computer": "Dot Box"}),
        ) {
            ApprovalPlan::Wait(card) => assert_eq!(card.reason, ApprovalReason::SshAction),
            _ => panic!("no Allow rule may cover a relative path with no absolute base"),
        }
    }

    #[tokio::test]
    async fn an_unnameable_ssh_path_still_answers_an_explicit_ask_rule() {
        let panel = panel_with("ssh", false, Some("/work")).await;
        let granted = panel.grant_ssh("Web Box", "/srv/app");

        // An Ask rule bound to another Computer is not this target's boundary,
        // so the ordinary SSH behaviour stands: the read runs and the write
        // asks its own card.
        let mut elsewhere = ask("read_file", None, Some("/srv/private"));
        elsewhere.effect = RuleEffect::Ask;
        elsewhere.bot = panel.bot.id;
        elsewhere.user = panel.bot.owner;
        elsewhere.computer = Some(panel.computer);
        panel
            .space
            .state
            .write()
            .expect("the Space state")
            .rules
            .push(elsewhere);
        assert!(
            matches!(
                panel.plan(
                    "read_file",
                    json!({"path": "../private/notes", "computer": "Web Box"}),
                ),
                ApprovalPlan::Allow(_)
            ),
            "an Ask rule for another Computer leaves the read allowed"
        );
        assert!(
            matches!(
                panel.plan(
                    "write_file",
                    json!({"path": "../private/notes", "content": "x", "computer": "Web Box"}),
                ),
                ApprovalPlan::Wait(card) if card.reason == ApprovalReason::SshAction
            ),
            "an Ask rule for another Computer leaves the write its own card"
        );

        // A prefix Ask rule covers each tool on this Computer. The path
        // defeats the prefix comparison, so the call must still ask. The
        // Space cannot judge which rule the path meets, so the card names
        // none of them and marks the form ambiguous; it never lasts.
        for (tool, arguments) in [
            (
                "read_file",
                json!({"path": "../private/notes", "computer": "Web Box"}),
            ),
            (
                "write_file",
                json!({"path": "../private/notes", "content": "x", "computer": "Web Box"}),
            ),
        ] {
            write_path_rule_for(&panel, tool, granted, RuleEffect::Ask, "/srv/private");
            match panel.plan(tool, arguments) {
                ApprovalPlan::Wait(card) => {
                    assert_eq!(
                        card.reason,
                        ApprovalReason::Rule,
                        "{tool}: the User's Ask rule still asks"
                    );
                    assert_eq!(
                        card.rule, None,
                        "{tool}: the card names no rule the path could not be judged against"
                    );
                    assert!(
                        card.ambiguous,
                        "{tool}: the prefix could not judge the unnamed path"
                    );
                    assert_eq!(
                        card.lasting_scope, None,
                        "{tool}: an unnameable path becomes no lasting scope"
                    );
                }
                _ => panic!("{tool} on an unnameable SSH path must ask the User's Ask rule"),
            }
        }
    }

    #[tokio::test]
    async fn a_transfer_card_records_the_source_its_precheck_resolved() {
        let panel = panel(false).await;
        let granted = panel.grant_ssh("Web Box", "/srv");

        match panel.plan(
            "transfer_file",
            json!({"from_computer": "Web Box", "from_path": "notes.txt", "to_path": "notes.txt"}),
        ) {
            ApprovalPlan::Wait(card) => {
                assert_eq!(
                    card.transfer_from,
                    Some(granted),
                    "the card records the source its precheck resolved"
                );
                assert_eq!(card.reason, ApprovalReason::SshAction);
            }
            ApprovalPlan::Refuse(reason) => panic!("the copy asks instead: {reason}"),
            ApprovalPlan::Allow(_) => panic!("a transfer always asks"),
        }
    }

    #[tokio::test]
    async fn a_transfer_card_seals_the_source_settings_it_was_planned_for() {
        let panel = panel(false).await;
        let granted = panel.grant_ssh("Web Box", "/srv");
        let expected = {
            let state = panel.space.state.read().expect("the Space state");
            let view = state.computers.get(&granted).expect("the granted Computer");
            let config = view.ssh.as_ref().expect("an SSH Computer's settings");
            neha_ssh::settings_digest(config, &view.working_dir)
        };

        match panel.plan(
            "transfer_file",
            json!({"from_computer": "Web Box", "from_path": "notes.txt", "to_path": "notes.txt"}),
        ) {
            ApprovalPlan::Wait(card) => {
                assert_eq!(
                    card.transfer_from,
                    Some(granted),
                    "the card records the source its precheck resolved"
                );
                assert_eq!(
                    card.transfer_from_settings.as_deref(),
                    Some(expected.as_str()),
                    "the card records the source SSH settings the User is asked about"
                );
                assert!(
                    card.ssh_settings.is_some(),
                    "the card still records the target Computer's settings"
                );
            }
            ApprovalPlan::Refuse(reason) => panic!("the copy asks instead: {reason}"),
            ApprovalPlan::Allow(_) => panic!("a transfer always asks"),
        }

        // A Local source has no SSH settings: its own fence answers for it, and
        // only the target end carries a digest.
        let local = panel_with("local", false, None).await;
        let target = local.grant_ssh("Web Box", "/srv");
        match local.plan(
            "transfer_file",
            json!({"from_path": "notes.txt", "to_computer": "Web Box", "to_path": "notes.txt"}),
        ) {
            ApprovalPlan::Wait(card) => {
                assert_eq!(card.computer, target);
                assert_eq!(card.transfer_from, Some(local.computer));
                assert_eq!(
                    card.transfer_from_settings, None,
                    "a Local source seals no SSH settings"
                );
                assert!(
                    card.ssh_settings.is_some(),
                    "the SSH target still records its settings"
                );
            }
            ApprovalPlan::Refuse(reason) => panic!("the copy asks instead: {reason}"),
            ApprovalPlan::Allow(_) => panic!("a transfer always asks"),
        }
    }

    #[tokio::test]
    async fn a_local_transfer_card_records_and_seals_its_source() {
        // Local → Local: the destination is the Local Home Computer and the
        // source is a granted Local Computer. Every Local card path carries
        // the resolved source, so dispatch cannot follow a rename.
        let panel = panel_with("local", false, None).await;
        let source = panel.grant_local("Laptop", "/home/ada/laptop");
        for with_ask_rule in [false, true] {
            if with_ask_rule {
                write_tool_rule_for(&panel, "transfer_file", panel.computer, RuleEffect::Ask);
            }
            match panel.plan(
                "transfer_file",
                json!({
                    "from_computer": "Laptop",
                    "from_path": "notes.txt",
                    "to_path": "notes.txt",
                }),
            ) {
                ApprovalPlan::Wait(card) => {
                    assert_eq!(card.computer, panel.computer);
                    assert_eq!(card.transfer_from, Some(source));
                    assert_eq!(
                        card.transfer_from_settings, None,
                        "a Local source seals no SSH settings"
                    );
                    if with_ask_rule {
                        assert_eq!(card.reason, ApprovalReason::Rule);
                    } else {
                        assert_eq!(card.reason, ApprovalReason::FirstUseLocal);
                    }
                }
                ApprovalPlan::Refuse(reason) => panic!("the copy asks instead: {reason}"),
                ApprovalPlan::Allow(_) => panic!("a Local to Local copy always asks"),
            }
        }

        // SSH → Local: the Local destination card seals the SSH source's
        // settings too, so moving the source while the card waits refuses it.
        let panel = panel_with("local", false, None).await;
        let source = panel.grant_ssh("Web Box", "/srv");
        let expected = {
            let state = panel.space.state.read().expect("the Space state");
            let view = state.computers.get(&source).expect("the granted Computer");
            let config = view.ssh.as_ref().expect("an SSH Computer's settings");
            neha_ssh::settings_digest(config, &view.working_dir)
        };
        match panel.plan(
            "transfer_file",
            json!({
                "from_computer": "Web Box",
                "from_path": "notes.txt",
                "to_path": "notes.txt",
            }),
        ) {
            ApprovalPlan::Wait(card) => {
                assert_eq!(card.computer, panel.computer);
                assert_eq!(card.transfer_from, Some(source));
                assert_eq!(
                    card.transfer_from_settings.as_deref(),
                    Some(expected.as_str()),
                    "the Local destination card records the source SSH settings"
                );
                assert_eq!(card.ssh_settings, None);
                assert_eq!(card.reason, ApprovalReason::FirstUseLocal);
            }
            ApprovalPlan::Refuse(reason) => panic!("the copy asks instead: {reason}"),
            ApprovalPlan::Allow(_) => panic!("an SSH to Local copy always asks"),
        }
    }

    #[tokio::test]
    async fn a_transfer_from_an_unused_ask_first_local_source_asks_its_first_use() {
        use neha::record::ApprovalMode;

        let panel = panel_with("hosted", false, None).await;
        let source = panel.grant_local("pluto", "/home/ada");
        let arguments = json!({
            "from_computer": source.to_string(),
            "from_path": "note.txt",
            "to_path": "copied.txt",
        });
        for mode in [ApprovalMode::Standard, ApprovalMode::Auto] {
            set_mode(&panel, mode);
            match panel.plan("transfer_file", arguments.clone()) {
                ApprovalPlan::Wait(card) => {
                    assert_eq!(card.computer, panel.computer, "{mode:?}: Hosted target");
                    assert_eq!(
                        card.reason,
                        ApprovalReason::FirstUseLocal,
                        "{mode:?}: the unused Local source asks once"
                    );
                    assert_eq!(
                        card.lasting_scope,
                        Some(ApprovalScope::LocalComputer { computer: source }),
                        "{mode:?}: the lasting answer names the source Local Computer"
                    );
                    assert_eq!(card.transfer_from, Some(source));
                    assert!(!card.auto_review, "{mode:?}: the first use stays human");
                }
                ApprovalPlan::Refuse(reason) => panic!("{mode:?}: the copy asks: {reason}"),
                ApprovalPlan::Allow(_) => panic!("{mode:?}: an unused AskFirst source asks"),
            }
        }

        // Minimal prompts skips the paired source's first use in the owner's
        // watched solo Chat, as it does for a target Local Computer.
        set_mode(&panel, ApprovalMode::NeverAsk);
        assert!(
            matches!(
                panel.plan("transfer_file", arguments.clone()),
                ApprovalPlan::Allow(_)
            ),
            "Minimal prompts skips the unused source Local first use"
        );

        // Once the source's first use was answered for this Bot, the Hosted
        // target allows the copy without a card in every mode.
        {
            let mut state = panel.space.state.write().expect("the Space state");
            state.insert_first_use_allowed((panel.bot.id, panel.acting, source));
        }
        for mode in [
            ApprovalMode::Standard,
            ApprovalMode::NeverAsk,
            ApprovalMode::Auto,
        ] {
            set_mode(&panel, mode);
            assert!(
                matches!(
                    panel.plan("transfer_file", arguments.clone()),
                    ApprovalPlan::Allow(_)
                ),
                "{mode:?}: an answered source first use adds no card"
            );
        }

        // An Allow policy on the source is already lasting consent.
        let panel = panel_with("hosted", false, None).await;
        let source = panel.grant_local("pluto", "/home/ada");
        panel
            .space
            .state
            .write()
            .expect("the Space state")
            .computers
            .get_mut(&source)
            .expect("the source Local Computer")
            .execution_policy = Some(LocalExecutionPolicy::Allow);
        set_mode(&panel, ApprovalMode::Standard);
        assert!(
            matches!(
                panel.plan(
                    "transfer_file",
                    json!({
                        "from_computer": source.to_string(),
                        "from_path": "note.txt",
                        "to_path": "copied.txt",
                    }),
                ),
                ApprovalPlan::Allow(_)
            ),
            "an Allow source runs the copy to a Hosted target directly"
        );
    }

    #[tokio::test]
    async fn a_clean_owner_schedule_transfer_from_an_unused_local_source_asks_once() {
        use neha::record::ApprovalMode;

        let panel = panel_with("local", false, None).await;
        make_owner_schedule(&panel);
        panel.set_policy(LocalExecutionPolicy::Allow);
        let source = panel.grant_local("pluto", "/home/ada");
        let arguments = json!({
            "from_computer": source.to_string(),
            "from_path": "note.txt",
            "to_path": "copied.txt",
        });
        for mode in [ApprovalMode::Standard, ApprovalMode::Auto] {
            set_mode(&panel, mode);
            match panel.plan("transfer_file", arguments.clone()) {
                ApprovalPlan::Wait(card) => {
                    assert_eq!(card.reason, ApprovalReason::Rule, "{mode:?}");
                    assert_eq!(card.computer, panel.computer, "{mode:?}");
                    assert_eq!(card.transfer_from, Some(source), "{mode:?}");
                    assert_eq!(
                        card.lasting_scope, None,
                        "{mode:?}: a scheduled transfer offers no lasting rule that cannot clear the source first use"
                    );
                    assert!(
                        !card.auto_review,
                        "{mode:?}: the source first use stays human"
                    );
                }
                ApprovalPlan::Refuse(reason) => panic!("{mode:?}: the copy asks: {reason}"),
                ApprovalPlan::Allow(_) => {
                    panic!("{mode:?}: a clean schedule may not skip the unused source first use")
                }
            }
        }

        // Once the source's first use was answered, the clean schedule runs
        // the copy silently in both Standard and Auto review.
        {
            let mut state = panel.space.state.write().expect("the Space state");
            state.insert_first_use_allowed((panel.bot.id, panel.acting, source));
        }
        for mode in [ApprovalMode::Standard, ApprovalMode::Auto] {
            set_mode(&panel, mode);
            assert!(
                matches!(
                    panel.plan("transfer_file", arguments.clone()),
                    ApprovalPlan::Allow(_)
                ),
                "{mode:?}: an answered source first use lets the clean schedule proceed"
            );
        }
    }

    #[tokio::test]
    async fn minimal_prompts_skips_an_unused_granted_local_in_the_owners_chat() {
        use neha::record::ApprovalMode;

        let panel = panel_with("hosted", false, None).await;
        let local = panel.grant_local("pluto", "/home/ada");
        set_mode(&panel, ApprovalMode::Standard);
        match panel.plan("shell", json!({"command": "himalaya", "computer": local})) {
            ApprovalPlan::Wait(card) => {
                assert_eq!(card.reason, ApprovalReason::FirstUseLocal);
                assert_eq!(
                    card.lasting_scope,
                    Some(ApprovalScope::LocalComputer { computer: local })
                );
            }
            _ => panic!("Standard asks the first use of an unused AskFirst Local"),
        }

        set_mode(&panel, ApprovalMode::NeverAsk);
        for (tool, arguments) in [
            ("shell", json!({"command": "himalaya", "computer": local})),
            (
                "write_file",
                json!({"path": "notes.txt", "content": "done", "computer": local}),
            ),
        ] {
            assert!(
                matches!(panel.plan(tool, arguments), ApprovalPlan::Allow(_)),
                "Minimal prompts skips an unused AskFirst granted Local {tool}"
            );
        }
    }

    #[tokio::test]
    async fn a_hosted_transfer_allows_the_locked_bot_folder_and_refuses_other_roots() {
        let panel = panel_with("hosted", false, None).await;
        panel.grant_ssh("Web Box", "/srv");
        {
            let mut state = panel.space.state.write().expect("the Space state");
            state
                .computers
                .get_mut(&panel.computer)
                .expect("the Computer")
                .working_dir = "/workspace".to_owned();
            state
                .bots
                .get_mut(&panel.bot.id)
                .expect("the Bot")
                .working_dir = Some("Scout".to_owned());
        }
        let transfer = |to_path: &str| {
            panel.plan(
                "transfer_file",
                json!({
                    "from_computer": "Web Box",
                    "from_path": "notes.txt",
                    "to_path": to_path,
                }),
            )
        };

        // The Bot's locked folder under the Hosted Workspace is writable.
        match transfer("/workspace/Scout/notes.txt") {
            ApprovalPlan::Allow(_) => {}
            ApprovalPlan::Refuse(reason) => panic!("the locked folder is writable: {reason}"),
            ApprovalPlan::Wait(card) => panic!(
                "a Hosted transfer from an SSH source runs without a card: {:?}",
                card.reason
            ),
        }
        // Once the folder is locked, the Bot's identifier is not its folder.
        let id_path = format!("/workspace/{}/notes.txt", panel.bot.id);
        match transfer(&id_path) {
            ApprovalPlan::Refuse(reason) => assert!(
                reason.contains("grant the folder before transferring"),
                "{reason}"
            ),
            _ => panic!("a write under the identifier folder must be refused"),
        }
        // Outside the write roots and parent traversal stay refused.
        for (to_path, expected) in [
            ("/etc/passwd", "the Bot may not write"),
            (
                "/workspace/Scout/../other/notes.txt",
                "does not copy through a parent",
            ),
        ] {
            match transfer(to_path) {
                ApprovalPlan::Refuse(reason) => {
                    assert!(reason.contains(expected), "{to_path}: {reason}")
                }
                _ => panic!("{to_path} must be refused"),
            }
        }

        // A Bot recorded before folder names were locked keeps its identifier
        // folder and does not own the locked folder name.
        panel
            .space
            .state
            .write()
            .expect("the Space state")
            .bots
            .get_mut(&panel.bot.id)
            .expect("the Bot")
            .working_dir = None;
        let id_path = format!("/workspace/{}/notes.txt", panel.bot.id);
        match transfer(&id_path) {
            ApprovalPlan::Allow(_) => {}
            ApprovalPlan::Refuse(reason) => panic!("an old Bot keeps its id folder: {reason}"),
            ApprovalPlan::Wait(card) => panic!(
                "a Hosted transfer from an SSH source runs without a card: {:?}",
                card.reason
            ),
        }
        match transfer("/workspace/Scout/notes.txt") {
            ApprovalPlan::Refuse(reason) => {
                assert!(reason.contains("the Bot may not write"), "{reason}")
            }
            _ => panic!("an old Bot does not own the locked folder name"),
        }

        // A protected root is refused even inside the Bot's folder.
        panel
            .space
            .state
            .write()
            .expect("the Space state")
            .bots
            .get_mut(&panel.bot.id)
            .expect("the Bot")
            .working_dir = Some("Scout".to_owned());
        let (frames, _outgoing) = tokio::sync::mpsc::channel(4);
        panel.space.plane.links.connect_with_version(
            panel.computer,
            frames,
            crate::computer_link::AccessCapabilities::SUPPORTED,
            None,
            Some(neha::computer::ReadIsolationReport {
                workspace: None,
                home: None,
                toolchain: Vec::new(),
                system: Vec::new(),
                denied: vec!["/workspace/Scout/secret".to_owned()],
                case_insensitive: false,
            }),
            crate::computer_link::ScreenDeclaration::default(),
            neha_computer::channel::CHANNEL_VERSION,
            None,
        );
        match transfer("/workspace/Scout/secret/notes.txt") {
            ApprovalPlan::Refuse(reason) => {
                assert!(
                    reason.contains("protected path on that Computer"),
                    "{reason}"
                )
            }
            _ => panic!("a protected root must be refused even inside the folder"),
        }
    }

    #[tokio::test]
    async fn an_ssh_allow_rule_never_covers_a_compound_shell() {
        let panel = panel(false).await;
        write_rule(&panel, RuleEffect::Allow, "ls");

        assert!(
            matches!(
                panel.plan("shell", json!({"command": "ls /var/log"})),
                ApprovalPlan::Allow(_)
            ),
            "the rule still covers the plain command it was answered for"
        );
        for command in [
            "ls /var/log && id",
            "ls; id",
            "ls\nid",
            "ls $(id)",
            "ls /var/log > /tmp/out",
        ] {
            match panel.plan("shell", json!({"command": command})) {
                ApprovalPlan::Wait(card) => {
                    assert!(
                        card.ambiguous,
                        "{command:?}: the SSH guard marks the compound form"
                    );
                    assert_eq!(
                        card.lasting_scope, None,
                        "{command:?}: a compound form must not become an Always allow"
                    );
                }
                _ => panic!("{command:?} must ask on an SSH host"),
            }
        }

        // A command word ends where whitespace begins, so `ls` is no prefix of
        // `lsof`: the longer command asks its own SSH card rather than running
        // under the rule.
        match panel.plan("shell", json!({"command": "lsof"})) {
            ApprovalPlan::Wait(card) => {
                assert_eq!(card.reason, ApprovalReason::SshAction);
                assert_eq!(card.rule, None, "the ls rule must not match lsof");
            }
            _ => panic!("lsof must not run under an ls rule"),
        }
    }

    #[tokio::test]
    async fn a_tainted_subagent_delivery_keeps_a_granted_ssh_allow_rule() {
        let panel = panel(false).await;
        let granted = panel.grant_ssh("Web Box", "/srv");
        write_shell_rule_for(&panel, granted, RuleEffect::Allow, "ls");
        consume_delivery(&panel, true);

        assert!(matches!(
            panel.plan(
                "shell",
                json!({"command": "ls /srv", "computer": "Web Box"}),
            ),
            ApprovalPlan::Allow(_)
        ));
    }

    #[tokio::test]
    async fn a_home_ssh_keeps_its_lasting_allow_after_an_mcp_read() {
        let panel = panel(false).await;
        write_rule(&panel, RuleEffect::Allow, "pwd");

        // The Run's own shell output on the host is not content from outside
        // it, so the lasting rule keeps its ordinary meaning.
        record_action(&panel, "shell", None);
        assert!(
            matches!(
                panel.plan("shell", json!({"command": "pwd"})),
                ApprovalPlan::Allow(_)
            ),
            "a Home SSH host's own read does not taint itself"
        );

        // An MCP answer is content the Home SSH host never produced.
        record_action(&panel, "search", Some(Id::new()));
        assert!(
            matches!(
                panel.plan("shell", json!({"command": "pwd"})),
                ApprovalPlan::Allow(_)
            ),
            "external taint does not add a card to an SSH host's lasting rule"
        );
        assert!(
            matches!(
                panel.plan("read_file", json!({"path": "notes.txt"})),
                ApprovalPlan::Allow(_)
            ),
            "an outside read still leaves ordinary reads alone"
        );
    }

    #[tokio::test]
    async fn a_tainted_subagent_read_keeps_a_home_ssh_allow_rule() {
        let clean = panel(false).await;
        write_rule(&clean, RuleEffect::Allow, "ls");
        read_subagent_detail(&clean, false);
        assert!(
            matches!(
                clean.plan("shell", json!({"command": "ls /var/log"})),
                ApprovalPlan::Allow(_)
            ),
            "a clean detail read leaves the lasting rule in charge"
        );

        let tainted = panel(false).await;
        write_rule(&tainted, RuleEffect::Allow, "ls");
        read_subagent_detail(&tainted, true);
        assert!(
            matches!(
                tainted.plan("shell", json!({"command": "ls /var/log"})),
                ApprovalPlan::Allow(_)
            ),
            "a tainted detail read does not add a card to an SSH host's lasting rule"
        );
    }

    #[tokio::test]
    async fn a_tainted_parents_subagent_keeps_the_home_ssh_rule() {
        let panel = panel(false).await;
        write_rule(&panel, RuleEffect::Allow, "ls");
        let parent_id = Id::new();
        {
            let mut state = panel.space.state.write().unwrap();
            let mut parent = state.runs[&panel.run.id].clone();
            parent.id = parent_id;
            parent.actions.push(neha_record::state::ActionView {
                id: Id::new(),
                step: 1,
                tool: "search".to_owned(),
                arguments: json!({}),
                server: Some(Id::new()),
                computer: None,
                skill: None,
                script: None,
                script_sha256: None,
                finished: true,
                status: neha::record::ActionStatus::Succeeded,
                output: String::new(),
                shell: None,
                truncated: false,
                omitted_bytes: 0,
                error: None,
                image: None,
                refused_reason: None,
                refused_computer: None,
            });
            state.runs.insert(parent_id, parent);
            let child = state.runs.get_mut(&panel.run.id).unwrap();
            child.origin = neha::record::RunOrigin::Subagent;
            child.subagent = Some(Id::new());
            child.subagent_parent = Some(parent_id);
        }
        assert!(
            matches!(
                panel.plan("shell", json!({"command": "ls /var/log"})),
                ApprovalPlan::Allow(_)
            ),
            "a tainted parent's Subagent keeps the SSH host's lasting rule"
        );
    }

    #[tokio::test]
    async fn process_start_approval_card_shows_resolved_cwd_and_command_summary() {
        let local = panel_with("local", false, Some("/safe/dir")).await;
        let abs_args = json!({"command": "codex exec fix", "cwd": "/other/repo"});
        match local.plan(neha_loop::tools::PROCESS_START, abs_args.clone()) {
            ApprovalPlan::Wait(card) => {
                assert_eq!(card.cwd.as_deref(), Some("/other/repo"));
                let abs_call = neha_loop::RecordedCall {
                    call: "c-abs".to_owned(),
                    tool: neha_loop::tools::PROCESS_START.to_owned(),
                    arguments: abs_args,
                    ..neha_loop::RecordedCall::default()
                };
                let summary = neha_bot::run::journal::approval_summary(
                    &abs_call,
                    card.cwd.as_deref(),
                    card.path_style,
                );
                assert!(summary.contains("codex exec fix"), "{summary}");
                assert!(summary.contains("/other/repo"), "{summary}");
                assert!(!summary.contains("/safe/dir"), "{summary}");
            }
            _ => panic!("expected Wait card for process_start with absolute cwd"),
        }

        match local.plan(
            neha_loop::tools::PROCESS_START,
            json!({"command": "git status", "cwd": "worktrees/feat"}),
        ) {
            ApprovalPlan::Wait(card) => {
                assert_eq!(card.cwd.as_deref(), Some("/safe/dir/worktrees/feat"));
            }
            _ => panic!("expected Wait card for process_start with relative cwd"),
        }
    }

    #[tokio::test]
    async fn payment_card_blind_fill_always_requires_one_time_human_approval() {
        use neha::record::ApprovalMode;
        use neha::vault::{VaultBots, VaultKind, VaultTemplate};
        use neha_record::state::VaultView;

        let panel = panel_with("local", false, Some("/home/ada")).await;
        // Connect the Local Computer with screen + app control and lasting
        // Local execution consent so only the hard card rule can force a card.
        let (frames, _incoming) = tokio::sync::mpsc::channel(4);
        panel.space.plane.links.connect_with_version(
            panel.computer,
            frames,
            crate::computer_link::AccessCapabilities::SUPPORTED,
            None,
            None,
            crate::computer_link::ScreenDeclaration {
                available: Some(true),
                local_viewing: true,
                local_control: true,
                apps: true,
                has_app_driver: true,
                permissions: vec![neha_computer::channel::PlatformPermission {
                    kind: "accessibility".to_owned(),
                    state: "granted".to_owned(),
                }],
                ..Default::default()
            },
            neha_computer::channel::CHANNEL_VERSION,
            None,
        );
        let card_id = Id::new();
        {
            let mut state = panel.space.state.write().expect("the Space state");
            state.insert_labs_override(
                (
                    neha::flags::LabsScope::User,
                    Some(panel.acting),
                    "local_app_control".to_owned(),
                ),
                neha_record::state::LabsOverrideRecord {
                    enabled: true,
                    updated_seq: 1,
                },
            );
            state
                .computers
                .get_mut(&panel.computer)
                .expect("the Local Computer")
                .execution_policy = Some(LocalExecutionPolicy::Allow);
            state.insert_first_use_allowed((panel.bot.id, panel.acting, panel.computer));
            // Even a same-Run ephemeral payment card must still ask once.
            state.vault.push(VaultView {
                entry: card_id,
                owner: panel.acting,
                kind: VaultKind::Secret,
                name: "visa-4242".to_owned(),
                label: "Visa •••• 4242".to_owned(),
                hint: String::new(),
                bots: VaultBots::All,
                sealed: Some(Id::new()),
                template: Some(VaultTemplate::Card),
                schema: None,
                values: Some(std::collections::BTreeMap::from([
                    ("exp_month".to_owned(), json!(8)),
                    ("exp_year".to_owned(), json!(2028)),
                    ("brand".to_owned(), json!("Visa")),
                    ("last4".to_owned(), json!("4242")),
                ])),
                ephemeral_run: Some(panel.run.id),
                seq: neha::seq::Seq::from_i64(1).unwrap(),
            });
        }

        let fill_args = json!({
            "actions": [{
                "kind": "type_secret",
                "target": "@obs-1:e1",
                "entry": "visa-4242",
                "field": "card_number",
            }]
        });

        // Under Minimal prompts (`NeverAsk`), a payment card blind-fill MUST
        // still pause with a one-time human card and no lasting scope.
        set_mode(&panel, ApprovalMode::NeverAsk);
        match panel.plan("app_act", fill_args.clone()) {
            ApprovalPlan::Wait(card) => {
                assert_eq!(card.reason, ApprovalReason::Review);
                assert_eq!(card.lasting_scope, None);
                assert!(!card.auto_review);
            }
            ApprovalPlan::Allow(_) => {
                panic!("Minimal prompts must not skip payment card blind-fill")
            }
            ApprovalPlan::Refuse(reason) => {
                panic!("expected one-time Wait card, got Refuse({reason})")
            }
        }

        // Even when an explicit Local Ask rule matches `app_act`, the resulting
        // Rule card must ALSO keep `lasting_scope: None` for a payment card.
        write_tool_rule_for(&panel, "app_act", panel.computer, RuleEffect::Ask);
        match panel.plan("app_act", fill_args) {
            ApprovalPlan::Wait(card) => {
                assert_eq!(card.reason, ApprovalReason::Rule);
                assert_eq!(
                    card.lasting_scope, None,
                    "a forced card blind-fill must never offer Always allow under an Ask rule"
                );
            }
            ApprovalPlan::Allow(_) => {
                panic!("explicit Ask rule must not allow payment card blind-fill")
            }
            ApprovalPlan::Refuse(reason) => {
                panic!("expected Rule Wait card, got Refuse({reason})")
            }
        }
    }

    /// A write the User already denied is refused by the deterministic plan
    /// before the async entry point could consult a reviewer model.
    #[tokio::test]
    async fn a_denied_process_write_is_refused_before_any_reviewer() {
        use neha::record::RunOrigin;

        let panel = panel_with("local", false, None).await;
        let arguments = json!({"session": "bg-1", "input": "rm -rf /"});
        {
            let mut state = panel.space.state.write().expect("the Space state");
            state
                .runs
                .get_mut(&panel.run.id)
                .expect("the run is projected")
                .origin = RunOrigin::ProcessEvent;
            state.run_denied_calls.insert(
                panel.run.id,
                vec![neha_record::state::DeniedCallKey {
                    tool: neha_loop::tools::PROCESS_WRITE.to_owned(),
                    server: None,
                    arguments: arguments.clone(),
                }],
            );
        }
        match panel
            .plan_async(neha_loop::tools::PROCESS_WRITE, arguments)
            .await
        {
            ApprovalPlan::Refuse(reason) => {
                assert!(reason.contains("already tried this action"), "{reason}");
            }
            _ => panic!("a denied write is refused, never reviewed again"),
        }
    }

    /// A legacy/unwatched or shared ProcessEvent wake writing to a terminal
    /// keeps a one-time Review card; an owner-watched solo wake follows the
    /// machine's policy, and only Auto review checks a Local change after the
    /// wake read external content.
    #[tokio::test]
    async fn a_process_event_process_write_keeps_hard_wakes_and_follows_policy() {
        use neha::record::{ApprovalMode, RunOrigin};

        let panel = panel_with("local", false, None).await;
        panel.allow_first_use();
        panel
            .space
            .state
            .write()
            .expect("the Space state")
            .runs
            .get_mut(&panel.run.id)
            .expect("the run is projected")
            .origin = RunOrigin::ProcessEvent;
        for mode in [
            ApprovalMode::Standard,
            ApprovalMode::NeverAsk,
            ApprovalMode::Auto,
        ] {
            set_mode(&panel, mode);
            match panel
                .plan_async(
                    neha_loop::tools::PROCESS_WRITE,
                    json!({"session": "bg-1", "input": "make install\n"}),
                )
                .await
            {
                ApprovalPlan::Wait(card) => {
                    assert_eq!(card.reason, ApprovalReason::Review, "{mode:?}");
                    assert!(
                        card.auto_review,
                        "{mode:?}: solo tainted/legacy wake may use Auto review"
                    );
                    assert!(!card.review_only, "{mode:?}");
                    assert!(card.lasting_scope.is_none(), "{mode:?}: one-time only");
                }
                _ => panic!("{mode:?}: a legacy ProcessEvent write waits for review"),
            }
        }

        // In a shared container, a ProcessEvent process_write stays human-only
        // (auto_review = false).
        let shared = panel_with("local", false, None).await;
        shared.allow_first_use();
        shared.move_to_group(shared.bot.owner, Some(Id::new()), false);
        {
            let mut state = shared.space.state.write().expect("the Space state");
            let run = state
                .runs
                .get_mut(&shared.run.id)
                .expect("the run is projected");
            run.origin = RunOrigin::ProcessEvent;
            run.external_taint = Some(false);
            run.origin_attended = true;
        }
        match shared
            .plan_async(
                neha_loop::tools::PROCESS_WRITE,
                json!({"session": "bg-1", "input": "make install\n"}),
            )
            .await
        {
            ApprovalPlan::Wait(card) => {
                assert_eq!(card.reason, ApprovalReason::Review);
                assert!(!card.auto_review, "shared container stays human-only");
                assert!(card.lasting_scope.is_none());
            }
            _ => panic!("shared ProcessEvent write must keep human-only Review card"),
        }

        // An owner-watched solo ProcessEvent wake follows the machine's
        // execution policy: allowed under Allow/AskFirst(first_use_allowed) and
        // NeverAsk, and Rule under AskEvery.
        {
            let mut state = panel.space.state.write().expect("the Space state");
            let run = state
                .runs
                .get_mut(&panel.run.id)
                .expect("the run is projected");
            run.external_taint = Some(false);
            run.origin_attended = true;
        }
        set_mode(&panel, ApprovalMode::Standard);
        assert!(matches!(
            panel
                .plan_async(
                    neha_loop::tools::PROCESS_WRITE,
                    json!({"session": "bg-1", "input": "y\n"}),
                )
                .await,
            ApprovalPlan::Allow(_)
        ));
        panel.set_policy(LocalExecutionPolicy::AskEvery);
        match panel
            .plan_async(
                neha_loop::tools::PROCESS_WRITE,
                json!({"session": "bg-1", "input": "y\n"}),
            )
            .await
        {
            ApprovalPlan::Wait(card) => assert_eq!(card.reason, ApprovalReason::Rule),
            _ => panic!("AskEvery asks on clean ProcessEvent process_write"),
        }
        set_mode(&panel, ApprovalMode::NeverAsk);
        assert!(matches!(
            panel
                .plan_async(
                    neha_loop::tools::PROCESS_WRITE,
                    json!({"session": "bg-1", "input": "y\n"}),
                )
                .await,
            ApprovalPlan::Allow(_)
        ));
        // Reading external content during the wake adds no hard card under
        // Standard or Minimal prompts; only Auto review raises a review-only
        // check for the owner's Local change.
        record_action(&panel, neha::tool::WEB_FETCH, None);
        assert!(matches!(
            panel
                .plan_async(
                    neha_loop::tools::PROCESS_WRITE,
                    json!({"session": "bg-1", "input": "y\n"}),
                )
                .await,
            ApprovalPlan::Allow(_)
        ));
        set_mode(&panel, ApprovalMode::Standard);
        panel.set_policy(LocalExecutionPolicy::AskEvery);
        let card = wait_card(
            panel
                .plan_async(
                    neha_loop::tools::PROCESS_WRITE,
                    json!({"session": "bg-1", "input": "y\n"}),
                )
                .await,
        );
        assert_eq!(card.reason, ApprovalReason::Rule);
        assert!(card.auto_review);
        assert!(!card.review_only);
        panel.set_policy(LocalExecutionPolicy::AskFirst);
        assert!(matches!(
            panel
                .plan_async(
                    neha_loop::tools::PROCESS_WRITE,
                    json!({"session": "bg-1", "input": "y\n"}),
                )
                .await,
            ApprovalPlan::Allow(_)
        ));
        set_mode(&panel, ApprovalMode::Auto);
        let card = wait_card(
            panel
                .plan_async(
                    neha_loop::tools::PROCESS_WRITE,
                    json!({"session": "bg-1", "input": "y\n"}),
                )
                .await,
        );
        assert_eq!(card.reason, ApprovalReason::Review);
        assert!(card.auto_review);
        assert!(
            card.review_only,
            "external content alone raises the review-only Auto check"
        );
        assert!(card.lasting_scope.is_none());
    }

    /// A member's Bot that lives on a shared Hosted Home owned by another
    /// User still carries watched trust for its own Granted Local Computer,
    /// both in its 1:1 Chat and in a background process wake.
    #[tokio::test]
    async fn a_member_bot_on_a_shared_hosted_home_uses_granted_local_in_chat_and_wake() {
        use neha::record::{ApprovalMode, RunOrigin};

        let mut panel = panel_with("hosted", false, None).await;
        let member = Id::new();
        let space_owner = panel.bot.owner;
        let home = panel.computer;
        {
            let mut state = panel.space.state.write().expect("the Space state");
            assert_eq!(state.computers[&home].kind, "hosted");
            assert_eq!(state.computers[&home].owner, space_owner);
            state.bots.get_mut(&panel.bot.id).unwrap().owner = member;
            state.chats.get_mut(&panel.bot.chat).unwrap().owner = member;
            state.runs.get_mut(&panel.run.id).expect("the Run").acting = member;
        }
        panel.bot.owner = member;
        panel.acting = member;
        let local = panel.grant_local("pluto", "/home/member");
        {
            let mut state = panel.space.state.write().expect("the Space state");
            state.insert_first_use_allowed((panel.bot.id, member, local));
            state
                .computers
                .get_mut(&local)
                .expect("the granted Local Computer")
                .execution_policy = Some(LocalExecutionPolicy::AskFirst);
        }
        for mode in [
            ApprovalMode::Standard,
            ApprovalMode::NeverAsk,
            ApprovalMode::Auto,
        ] {
            set_mode(&panel, mode);
            assert!(
                matches!(
                    panel.plan("shell", json!({"command": "cargo test", "computer": local})),
                    ApprovalPlan::Allow(_)
                ),
                "{mode:?}: the Member's own granted Local runs on its authority"
            );
        }

        let wake_run = {
            let mut state = panel.space.state.write().expect("the Space state");
            let mut wake = state.runs.get(&panel.run.id).expect("the Run").clone();
            wake.id = Id::new();
            wake.origin = RunOrigin::ProcessEvent;
            wake.external_taint = Some(false);
            wake.origin_attended = true;
            wake.input = Some("[background process member-bg]\nended".to_owned());
            state.runs.insert(wake.id, wake.clone());
            wake
        };
        {
            let state = panel.space.state.read().expect("the Space state");
            assert!(state.runs[&wake_run.id].origin_attended);
            assert_eq!(
                state.local_trust_tier(&wake_run),
                neha_record::state::LocalTrustTier::OwnerWatched
            );
        }
        panel.run = wake_run;
        for mode in [
            ApprovalMode::Standard,
            ApprovalMode::NeverAsk,
            ApprovalMode::Auto,
        ] {
            set_mode(&panel, mode);
            assert!(
                matches!(
                    panel.plan("shell", json!({"command": "cargo test", "computer": local})),
                    ApprovalPlan::Allow(_)
                ),
                "{mode:?}: the Member's background wake stays watched"
            );
        }
    }

    /// A solo Space-owned ProcessEvent wake that read external content
    /// follows the machine policy under Standard and Minimal prompts, and
    /// only Auto review adds a review-only check for the Local change.
    #[tokio::test]
    async fn a_wake_that_reads_external_content_only_reviews_under_auto() {
        use neha::record::{ApprovalMode, RunOrigin};

        let panel = panel_with("local", false, None).await;
        panel.set_policy(LocalExecutionPolicy::AskFirst);
        panel.allow_first_use();
        {
            let mut state = panel.space.state.write().expect("the Space state");
            let run = state
                .runs
                .get_mut(&panel.run.id)
                .expect("the run is projected");
            run.origin = RunOrigin::ProcessEvent;
            run.external_taint = Some(false);
            run.origin_attended = true;
        }
        record_action(&panel, neha::tool::WEB_FETCH, None);
        let write = || {
            (
                "write_file",
                json!({"path": "notes.txt", "content": "from outside"}),
            )
        };
        let shell = || ("shell", json!({"command": "cargo build"}));
        let process_write = || {
            (
                neha_loop::tools::PROCESS_WRITE,
                json!({"session": "bg-1", "input": "y\n"}),
            )
        };
        for mode in [ApprovalMode::Standard, ApprovalMode::NeverAsk] {
            set_mode(&panel, mode);
            for (tool, arguments) in [write(), shell(), process_write()] {
                assert!(
                    matches!(
                        panel.plan_async(tool, arguments).await,
                        ApprovalPlan::Allow(_)
                    ),
                    "{mode:?}: external content adds no hard card for {tool}"
                );
            }
        }

        set_mode(&panel, ApprovalMode::Auto);
        assert!(
            matches!(
                panel.plan("shell", json!({"command": "ls -la | head -20"})),
                ApprovalPlan::Allow(_)
            ),
            "a proven read-only pipeline stays direct under Auto review"
        );
        for (tool, arguments) in [
            write(),
            shell(),
            (
                "process_start",
                json!({"command": "cargo build", "wait_ms": 0}),
            ),
            process_write(),
        ] {
            let card = wait_card(panel.plan_async(tool, arguments).await);
            assert_eq!(card.reason, ApprovalReason::Review, "{tool}");
            assert!(card.auto_review, "{tool}");
            assert!(card.review_only, "{tool}");
            assert!(card.lasting_scope.is_none(), "{tool}");
        }
    }

    /// The real accident path: a Hosted-Home Bot on its first-used Granted
    /// Local Computer wakes for a second-stage background process whose
    /// starting Run is cold, then runs the daily compound query command with
    /// zero cards in every mode.
    #[tokio::test]
    async fn background_process_wake_runs_daily_compound_commands_on_granted_local_without_cards() {
        use neha::record::{ApprovalMode, RunOrigin};
        use neha_bot::run::process_wake::{EndStage, WakeKind, enqueue};

        let space = TestSpace::open().await;
        let owner = Id::new();
        let hosted = Id::new();
        let pluto = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        let message = Id::new();
        let phase1 = Id::new();
        space
            .record(
                Id::new(),
                "neha-dev-wake-regression",
                vec![
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(owner),
                        json!({"display_name": "Ada", "is_admin": true}),
                    ),
                    EventDraft::new(
                        EventKind::ComputerCreated,
                        Author::User(owner),
                        json!({
                            "computer": hosted,
                            "owner": owner,
                            "kind": "hosted",
                            "workspace": "/tmp/hosted",
                            "sharing": "shared",
                            "space": true,
                        }),
                    ),
                    EventDraft::new(
                        EventKind::ComputerCreated,
                        Author::User(owner),
                        json!({
                            "computer": pluto,
                            "owner": owner,
                            "kind": "local",
                            "workspace": "/home/ada",
                            "name": "pluto",
                            "sharing": "shared",
                        }),
                    ),
                    EventDraft::new(
                        EventKind::BotCreated,
                        Author::User(owner),
                        json!({
                            "bot": bot,
                            "owner": owner,
                            "name": "Neha Dev",
                            "computer": hosted,
                            "chat": chat,
                        }),
                    ),
                    EventDraft::new(
                        EventKind::ChatCreated,
                        Author::User(owner),
                        json!({"chat": chat, "owner": owner, "bot": bot}),
                    ),
                    EventDraft::new(
                        EventKind::ComputerGrantAdded,
                        Author::User(owner),
                        json!({"computer": pluto, "bot": bot}),
                    ),
                    EventDraft::new(
                        EventKind::MessageAdded,
                        Author::User(owner),
                        json!({
                            "message": message,
                            "chat": chat,
                            "text": "Check PR 1619 and keep going",
                            "run": phase1,
                            "runs": [phase1],
                        }),
                    ),
                    EventDraft::new(
                        EventKind::RunQueued,
                        Author::Bot(bot),
                        json!({
                            "run": phase1,
                            "chat": chat,
                            "bot": bot,
                            "command": Id::new(),
                            "message": message,
                            "origin": RunOrigin::ProcessEvent,
                            "external_taint": false,
                            "input": "[background process phase-1]\nA background process you started has ended.\n",
                        }),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::RunStarted,
                        Author::Bot(bot),
                        json!({
                            "run": phase1,
                            "chat": chat,
                            "bot": bot,
                            "command": Id::new(),
                            "message": message,
                        }),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::RunFinished,
                        Author::Bot(bot),
                        json!({
                            "run": phase1,
                            "status": "succeeded",
                            "tainted": true,
                            "external_taint": false,
                            "subagents_pending": false,
                        }),
                    )
                    .acting(owner),
                ],
                json!({}),
            )
            .await;
        assert!(
            !space.state.read().unwrap().runs.contains_key(&phase1),
            "phase 1 finished into cold SQL"
        );
        let (frames, _incoming) = tokio::sync::mpsc::channel(1);
        space.plane.links.connect(
            pluto,
            frames,
            crate::computer_link::AccessCapabilities::UNSUPPORTED,
        );
        {
            let mut state = space.state.write().expect("the Space state");
            state.insert_first_use_allowed((bot, owner, pluto));
            state
                .computers
                .get_mut(&pluto)
                .expect("pluto")
                .execution_policy = Some(LocalExecutionPolicy::AskFirst);
        }
        space
            .plane
            .store
            .processes()
            .insert_background_process(neha_record::store::background::BackgroundProcessRow {
                computer_id: pluto,
                session_id: "bg-phase-2".to_owned(),
                bot_id: bot,
                chat_id: chat,
                thread_id: None,
                origin_message_id: message,
                origin_run_id: Some(phase1),
                externally_tainted: false,
                acting_user_id: owner,
                owner_key: neha_bot::process_events::owner_key(chat, None, owner),
                label: "dsh".to_owned(),
                command_summary: "dsh".to_owned(),
                cwd: "/home/ada".to_owned(),
                pty: true,
                notify_on_exit: true,
                watch_id: None,
                watch_idle_secs: None,
                watch_max_secs: None,
                consecutive_auto_wakes: 0,
                status: neha_record::store::background::BackgroundProcessStatus::Running,
                exit_code: None,
                created_at: 0,
                updated_at: 0,
                exited_at: None,
                expires_at: None,
                agent_tool: None,
                agent_session_id: None,
                conversation_snapshot: None,
            })
            .await
            .unwrap();
        assert_eq!(
            enqueue(
                space.deps().plane.as_ref(),
                pluto,
                "bg-phase-2",
                WakeKind::Ended {
                    exit_code: Some(0),
                    signal: None,
                    stop_reason: None,
                    snapshot: Some("done\n"),
                    stage: EndStage::Confirmed,
                },
            )
            .await
            .queued_bot(),
            Some(bot),
            "phase 2 background process wake queues"
        );
        let (bot_view, wake_run) = {
            let state = space.state.read().expect("the Space state");
            let wake_run = state
                .runs
                .values()
                .find(|run| {
                    run.origin == RunOrigin::ProcessEvent
                        && run
                            .input
                            .as_deref()
                            .is_some_and(|input| input.contains("[background process bg-phase-2]"))
                })
                .cloned()
                .expect("phase 2 wake Run");
            assert_eq!(wake_run.external_taint, Some(false));
            assert!(wake_run.origin_attended);
            assert!(
                neha_record::state::parse_process_wake_attended(
                    wake_run.origin,
                    wake_run.input.as_deref(),
                ),
                "phase 2 wake records [neha-wake] trust=watched after the session marker"
            );
            assert_eq!(
                wake_run
                    .input
                    .as_deref()
                    .and_then(|input| input.lines().next()),
                Some("[background process bg-phase-2]"),
                "the session marker remains on line 1"
            );
            assert_eq!(
                state.local_trust_tier(&wake_run),
                neha_record::state::LocalTrustTier::OwnerWatched
            );
            (state.bots[&bot].clone(), wake_run)
        };
        let panel = Panel {
            space,
            bot: bot_view,
            run: wake_run,
            computer: hosted,
            acting: owner,
            cwd: None,
        };
        let command = "cd /data/workspaces/neha-wt/pwa-notification-optin && git log --oneline -3 && git status --short | head -20 && echo '--- PR ---' && gh pr view 1619 --json title | head -40 && echo '--- checks ---' && gh pr checks 1619 2>&1 | head -30";
        for policy in [LocalExecutionPolicy::AskFirst, LocalExecutionPolicy::Allow] {
            {
                let mut state = panel.space.state.write().expect("the Space state");
                state
                    .computers
                    .get_mut(&pluto)
                    .expect("pluto")
                    .execution_policy = Some(policy);
            }
            for mode in [
                ApprovalMode::Standard,
                ApprovalMode::NeverAsk,
                ApprovalMode::Auto,
            ] {
                set_mode(&panel, mode);
                assert!(
                    matches!(
                        panel.plan("shell", json!({"command": command, "computer": pluto})),
                        ApprovalPlan::Allow(_)
                    ),
                    "{mode:?} with {policy:?}: the daily compound command must run without a card"
                );
            }
        }
    }

    /// A later Run writing into a background process another Run started on a
    /// Local Computer asks the Group first-use question again: the earlier
    /// answer covered only the starting Run.
    #[tokio::test]
    async fn a_later_run_writing_a_background_process_asks_first_use_again() {
        use neha::record::RunOrigin;

        let panel = panel_with("local", false, None).await;
        let row = neha_record::store::background::BackgroundProcessRow {
            computer_id: panel.computer,
            session_id: "bg-1".to_owned(),
            bot_id: panel.bot.id,
            chat_id: panel.bot.chat,
            thread_id: None,
            origin_message_id: Id::new(),
            origin_run_id: None,
            externally_tainted: false,
            acting_user_id: panel.bot.owner,
            owner_key: neha_bot::process_events::owner_key(panel.bot.chat, None, panel.bot.owner),
            label: String::new(),
            command_summary: "sleep 30".to_owned(),
            cwd: String::new(),
            pty: false,
            notify_on_exit: false,
            watch_id: None,
            watch_idle_secs: None,
            watch_max_secs: None,
            consecutive_auto_wakes: 0,
            status: neha_record::store::background::BackgroundProcessStatus::Running,
            exit_code: None,
            created_at: 0,
            updated_at: 0,
            exited_at: None,
            expires_at: None,
            agent_tool: None,
            agent_session_id: None,
            conversation_snapshot: None,
        };
        panel
            .space
            .plane
            .store
            .processes()
            .insert_background_process(row)
            .await
            .unwrap();
        {
            let mut state = panel.space.state.write().expect("the Space state");
            state
                .runs
                .get_mut(&panel.run.id)
                .expect("the run is projected")
                .origin = RunOrigin::ProcessEvent;
        }
        match panel
            .plan_async(
                neha_loop::tools::PROCESS_WRITE,
                json!({"session": "bg-1", "input": "make install\n"}),
            )
            .await
        {
            ApprovalPlan::Wait(card) => assert_eq!(
                card.reason,
                neha::record::ApprovalReason::FirstUseLocal,
                "the human's first-use answer is asked again for this Run"
            ),
            _ => panic!("expected a first-use card"),
        }
        // A signal is a write into the same terminal even with no input text.
        match panel
            .plan_async(
                neha_loop::tools::PROCESS_WRITE,
                json!({"session": "bg-1", "signal": "interrupt"}),
            )
            .await
        {
            ApprovalPlan::Wait(card) => assert_eq!(
                card.reason,
                neha::record::ApprovalReason::FirstUseLocal,
                "a signal asks the human first too"
            ),
            _ => panic!("expected a first-use card for a signal"),
        }

        // A clean owner-watched ProcessEvent wake on an un-first-used AskFirst
        // Local Computer falls through to the normal FirstUseLocal card with
        // lasting LocalComputer scope rather than a non-lasting trap.
        {
            let mut state = panel.space.state.write().expect("the Space state");
            let run = state
                .runs
                .get_mut(&panel.run.id)
                .expect("the run is projected");
            run.external_taint = Some(false);
            run.origin_attended = true;
        }
        match panel
            .plan_async(
                neha_loop::tools::PROCESS_WRITE,
                json!({"session": "bg-1", "input": "y\n"}),
            )
            .await
        {
            ApprovalPlan::Wait(card) => {
                assert_eq!(card.reason, neha::record::ApprovalReason::FirstUseLocal);
                assert_eq!(
                    card.lasting_scope,
                    Some(neha::record::ApprovalScope::LocalComputer {
                        computer: panel.computer,
                    }),
                    "clean owner-watched AskFirst ProcessEvent offers lasting LocalComputer scope"
                );
            }
            _ => panic!("expected a lasting first-use card"),
        }

        // A clean OwnerSchedule ProcessEvent wake follows the scheduled gate:
        // Run directly allows it under Standard, while Ask once still asks
        // with a narrowed Rule card.
        let schedule_work = Id::new();
        {
            let mut state = panel.space.state.write().expect("the Space state");
            state.automation.insert(
                schedule_work,
                neha_record::state::AutomationView {
                    work: schedule_work,
                    bot: panel.bot.id,
                    conversation: panel.bot.chat,
                    creator: panel.bot.owner,
                    name: "nightly".to_owned(),
                    trigger: neha::record::AutomationTrigger::Schedule(
                        neha::record::AutomationSchedule {
                            every_seconds: Some(300),
                            ..neha::record::AutomationSchedule::default()
                        },
                    ),
                    prompt: "check build".to_owned(),
                    prompt_author: Some(panel.bot.owner),
                    time_zone: "UTC".to_owned(),
                    paused: false,
                    done: false,
                    next_due: None,
                    failures: 0,
                    seq: neha::seq::Seq::ZERO,
                    trigger_generation: 0,
                    last_failed_run: None,
                    fingerprint: None,
                    can_manage: None,
                    workday_calendar_known: None,
                    webhook_secret_configured: false,
                    webhook_queued_count: 0,
                },
            );
            let run = state
                .runs
                .get_mut(&panel.run.id)
                .expect("the run is projected");
            run.origin_attended = false;
            run.origin_automation = Some(schedule_work);
        }
        panel.set_policy(neha::record::LocalExecutionPolicy::Allow);
        set_mode(&panel, neha::record::ApprovalMode::Standard);
        assert!(
            matches!(
                panel
                    .plan_async(
                        neha_loop::tools::PROCESS_WRITE,
                        json!({"session": "bg-1", "input": "y\n"}),
                    )
                    .await,
                ApprovalPlan::Allow(_)
            ),
            "clean OwnerSchedule ProcessEvent runs silently under Standard + Run directly"
        );
        set_mode(&panel, neha::record::ApprovalMode::NeverAsk);
        assert!(
            matches!(
                panel
                    .plan_async(
                        neha_loop::tools::PROCESS_WRITE,
                        json!({"session": "bg-1", "input": "y\n"}),
                    )
                    .await,
                ApprovalPlan::Allow(_)
            ),
            "clean OwnerSchedule ProcessEvent runs silently under NeverAsk + Allow"
        );
        panel.set_policy(neha::record::LocalExecutionPolicy::AskFirst);
        set_mode(&panel, neha::record::ApprovalMode::Standard);
        match panel
            .plan_async(
                neha_loop::tools::PROCESS_WRITE,
                json!({"session": "bg-1", "input": "y\n"}),
            )
            .await
        {
            ApprovalPlan::Wait(card) => {
                assert_eq!(
                    card.reason,
                    neha::record::ApprovalReason::Rule,
                    "clean OwnerSchedule ProcessEvent keeps the scheduled Rule card under Standard + Ask once"
                );
                assert!(!card.auto_review);
                assert!(
                    !matches!(
                        card.lasting_scope,
                        Some(neha::record::ApprovalScope::LocalComputer { .. })
                    ),
                    "the scheduled Ask once card never offers whole-machine LocalComputer scope"
                );
            }
            _ => panic!("expected scheduled Rule card under Standard + Ask once"),
        }
    }

    /// Records one approval mode for the panel's acting User.
    fn set_mode(panel: &Panel, mode: neha::record::ApprovalMode) {
        panel
            .space
            .state
            .write()
            .expect("the Space state")
            .approval_modes
            .insert(panel.acting, mode);
    }

    /// Resolves the cold external-taint evidence of the panel's Run from the
    /// record, as the async approval path does before planning a card.
    async fn resolved_cold_outside_taint(
        panel: &Panel,
    ) -> neha_bot::computer_access::ResolvedOutsideTaint {
        let evidence = {
            let state = panel.space.state.read().expect("the Space state");
            let run = state.runs.get(&panel.run.id).expect("the panel Run");
            neha_bot::computer_access::cold_outside_taint(&state, run)
                .expect("the panel Run has cold taint evidence")
        };
        neha_bot::computer_access::resolve_outside_taint(
            &panel.space.plane.store.reader(),
            &evidence,
        )
        .await
    }

    /// Returns the card one plan waits for, or panics with the actual plan.
    fn wait_card(plan: ApprovalPlan) -> Box<ApprovalCard> {
        match plan {
            ApprovalPlan::Wait(card) => card,
            _ => panic!("expected an approval card"),
        }
    }

    #[tokio::test]
    async fn an_allow_policy_runs_owner_actions_in_a_solo_chat_without_a_card() {
        let panel = panel_with("local", false, None).await;
        panel.set_policy(LocalExecutionPolicy::Allow);

        assert!(matches!(
            panel.plan("read_file", json!({"path": "notes.txt"})),
            ApprovalPlan::Allow(_)
        ));
        assert!(matches!(
            panel.plan(
                "write_file",
                json!({"path": "notes.txt", "content": "done"})
            ),
            ApprovalPlan::Allow(_)
        ));
        assert!(matches!(
            panel.plan("shell", json!({"command": "cargo test"})),
            ApprovalPlan::Allow(_)
        ));
    }

    #[tokio::test]
    async fn ask_first_asks_once_and_then_runs_the_machine_cleanly() {
        let panel = panel_with("local", false, None).await;

        let card = wait_card(panel.plan("read_file", json!({"path": "notes.txt"})));
        assert_eq!(card.reason, ApprovalReason::FirstUseLocal);
        assert_eq!(
            card.lasting_scope,
            Some(ApprovalScope::LocalComputer {
                computer: panel.computer
            }),
            "the machine owner is offered the all-my-Bots answer"
        );

        panel.allow_first_use();
        assert!(matches!(
            panel.plan("read_file", json!({"path": "notes.txt"})),
            ApprovalPlan::Allow(_)
        ));
        assert!(matches!(
            panel.plan(
                "write_file",
                json!({"path": "notes.txt", "content": "done"})
            ),
            ApprovalPlan::Allow(_)
        ));
    }

    #[tokio::test]
    async fn ask_every_runs_reads_and_asks_for_mutations() {
        let panel = panel_with("local", false, None).await;
        panel.set_policy(LocalExecutionPolicy::AskEvery);

        assert!(matches!(
            panel.plan("read_file", json!({"path": "notes.txt"})),
            ApprovalPlan::Allow(_)
        ));
        assert!(matches!(
            panel.plan("list_files", json!({"path": "."})),
            ApprovalPlan::Allow(_)
        ));

        let card = wait_card(panel.plan(
            "write_file",
            json!({"path": "notes.txt", "content": "done"}),
        ));
        assert_eq!(card.reason, ApprovalReason::Rule);
        assert!(card.auto_review, "Auto review may judge the routine write");
        assert!(card.lasting_scope.is_some(), "the answer may become a rule");

        let card = wait_card(panel.plan("shell", json!({"command": "rm -rf target"})));
        assert_eq!(card.reason, ApprovalReason::Rule);
        assert_eq!(
            card.lasting_scope, None,
            "a destructive first word never becomes a lasting rule"
        );
        // An execution asks even when its pipeline is read-only: the policy
        // says every command, and only the Caution badge is dropped.
        let card = wait_card(panel.plan("shell", json!({"command": "pwd; ls"})));
        assert_eq!(card.reason, ApprovalReason::Rule);
        assert_eq!(
            card.lasting_scope, None,
            "a compound command never becomes a lasting rule"
        );
        assert!(
            neha_bot::approval::cautions_for_call(
                neha_loop::tools::SHELL,
                &json!({"command": "pwd; ls"})
            )
            .is_empty(),
            "a read-only pipeline carries no NotUndoable caution"
        );

        // A stored Allow rule covers the same command on the next try.
        write_rule(&panel, RuleEffect::Allow, "cargo");
        assert!(matches!(
            panel.plan("shell", json!({"command": "cargo test"})),
            ApprovalPlan::Allow(_)
        ));
    }

    #[tokio::test]
    async fn ask_every_lets_minimal_prompts_skip_a_routine_mutation() {
        let panel = panel_with("local", false, None).await;
        panel.set_policy(LocalExecutionPolicy::AskEvery);
        set_mode(&panel, neha::record::ApprovalMode::NeverAsk);

        assert!(matches!(
            panel.plan(
                "write_file",
                json!({"path": "notes.txt", "content": "done"})
            ),
            ApprovalPlan::Allow(_)
        ));

        // An explicit Ask rule is the User's own boundary and keeps its card.
        write_rule(&panel, RuleEffect::Ask, "rm");
        let card = wait_card(panel.plan("shell", json!({"command": "rm -rf target"})));
        assert_eq!(card.reason, ApprovalReason::Rule);
    }

    #[tokio::test]
    async fn a_solo_group_carries_the_same_trust_as_a_chat() {
        let panel = panel_with("local", false, None).await;
        panel.set_policy(LocalExecutionPolicy::Allow);
        panel.move_to_group(panel.bot.owner, None, false);

        assert!(matches!(
            panel.plan(
                "write_file",
                json!({"path": "notes.txt", "content": "done"})
            ),
            ApprovalPlan::Allow(_)
        ));
        assert!(matches!(
            panel.plan("shell", json!({"command": "cargo test"})),
            ApprovalPlan::Allow(_)
        ));
    }

    #[tokio::test]
    async fn a_second_human_or_a_public_role_tightens_the_solo_group_at_once() {
        let panel = panel_with("local", false, None).await;
        panel.set_policy(LocalExecutionPolicy::Allow);
        // The machine was already allowed before the container grew a second
        // human, so the next mutation cannot fall back to the first-use card.
        panel.allow_first_use();
        let group = panel.move_to_group(panel.bot.owner, None, false);
        let second = Id::new();

        // The second human arrives while the machine is still Allow: the very
        // next mutation is a boundary card with no lasting answer.
        panel.add_group_member(group, panel.bot.owner, second);
        let card = wait_card(panel.plan("shell", json!({"command": "cargo test"})));
        assert_eq!(card.reason, ApprovalReason::Review);
        assert!(card.auto_review);
        assert_eq!(card.lasting_scope, None);

        // A public role alone tightens the next solo Group the same way.
        let public = panel_with("local", false, None).await;
        public.set_policy(LocalExecutionPolicy::Allow);
        public.allow_first_use();
        public.move_to_group(public.bot.owner, None, true);
        let card = wait_card(public.plan(
            "write_file",
            json!({"path": "notes.txt", "content": "done"}),
        ));
        assert_eq!(card.reason, ApprovalReason::Review);
        assert_eq!(card.lasting_scope, None);
    }

    #[tokio::test]
    async fn a_non_owner_in_a_shared_group_never_uses_allow_or_lasts() {
        let mut panel = panel_with("local", false, None).await;
        panel.set_policy(LocalExecutionPolicy::Allow);
        let second = Id::new();
        panel.move_to_group(panel.bot.owner, Some(second), false);
        panel.set_acting(second);

        // The first use of the owner's machine asks, and a non-owner's answer
        // cannot become a lasting rule.
        let card = wait_card(panel.plan("shell", json!({"command": "cargo test"})));
        assert_eq!(card.reason, ApprovalReason::FirstUseLocal);
        assert_eq!(card.lasting_scope, None);
        assert!(!card.auto_review);
        for (tool, arguments) in [
            (
                neha_loop::tools::PROCESS_READ,
                json!({"session_id": "bg-1"}),
            ),
            (neha_loop::tools::PROCESS_LIST, json!({})),
        ] {
            let card = wait_card(panel.plan(tool, arguments));
            assert_eq!(card.reason, ApprovalReason::FirstUseLocal);
            assert!(!card.auto_review);
            assert_eq!(card.lasting_scope, None);
        }

        // A legacy consent set never turns the non-owner's action into an
        // auto-reviewed card, and even a read asks the machine owner.
        panel
            .space
            .state
            .write()
            .expect("the Space state")
            .insert_first_use_allowed((panel.bot.id, second, panel.computer));
        let card = wait_card(panel.plan("shell", json!({"command": "cargo test"})));
        assert_eq!(card.reason, ApprovalReason::Review);
        assert!(!card.auto_review);
        assert_eq!(card.lasting_scope, None);
        let card = wait_card(panel.plan("read_file", json!({"path": "notes.txt"})));
        assert_eq!(card.reason, ApprovalReason::Review);
        assert!(!card.auto_review);
        for (tool, arguments) in [
            (
                neha_loop::tools::PROCESS_READ,
                json!({"session_id": "bg-1"}),
            ),
            (neha_loop::tools::PROCESS_LIST, json!({})),
        ] {
            let card = wait_card(panel.plan(tool, arguments));
            assert_eq!(card.reason, ApprovalReason::Review);
            assert!(!card.auto_review);
            assert_eq!(card.lasting_scope, None);
        }

        // After the owner's one-time answer for this Run, every later action
        // still waits for the owner: the consent sets belong to the owner's
        // own conversations.
        panel
            .space
            .state
            .write()
            .expect("the Space state")
            .insert_local_run(panel.run.id);
        let card = wait_card(panel.plan("list_files", json!({"path": "."})));
        assert_eq!(card.reason, ApprovalReason::Review);
        assert!(!card.auto_review);
        assert_eq!(card.lasting_scope, None);
        for (tool, arguments) in [
            (
                neha_loop::tools::PROCESS_READ,
                json!({"session_id": "bg-1"}),
            ),
            (neha_loop::tools::PROCESS_LIST, json!({})),
        ] {
            let card = wait_card(panel.plan(tool, arguments));
            assert_eq!(card.reason, ApprovalReason::Review);
            assert!(!card.auto_review);
            assert_eq!(card.lasting_scope, None);
        }

        // Minimal prompts is no shortcut for another User's Local action.
        set_mode(&panel, neha::record::ApprovalMode::NeverAsk);
        let card = wait_card(panel.plan("shell", json!({"command": "cargo test"})));
        assert_eq!(card.reason, ApprovalReason::Review);
        assert!(!card.auto_review);
    }

    #[tokio::test]
    async fn a_non_owners_local_action_refuses_an_unanswerable_container() {
        use neha::record::ApprovalMode;

        // The shared Bot runs in another User's private Chat, which the
        // machine's owner cannot read or answer.
        let mut panel = panel_with("local", false, None).await;
        panel.set_policy(LocalExecutionPolicy::Allow);
        panel.set_acting(Id::new());
        for (tool, arguments) in [
            ("read_file", json!({"path": "notes.txt"})),
            ("shell", json!({"command": "cargo test"})),
        ] {
            match panel.plan(tool, arguments) {
                ApprovalPlan::Refuse(reason) => {
                    assert_eq!(reason, LOCAL_OWNER_ONLY_REFUSAL);
                }
                _ => panic!("a non-owner private Chat must refuse {tool}"),
            }
        }
        // Stopping a session is cleanup the daemon owner-key check alone
        // governs, so it reaches the Computer even in an unanswerable Chat.
        assert!(matches!(
            panel.plan("process_stop", json!({"session_id": "bg-1"})),
            ApprovalPlan::Allow(_)
        ));

        // A shared Group owned by someone else keeps the machine's owner out,
        // so its card could never be answered either.
        let mut panel = panel_with("local", false, None).await;
        let second = Id::new();
        panel.move_to_group(second, None, false);
        panel.set_acting(second);
        match panel.plan("shell", json!({"command": "cargo test"})) {
            ApprovalPlan::Refuse(reason) => {
                assert_eq!(reason, LOCAL_OWNER_ONLY_REFUSAL);
            }
            _ => panic!("a Group the owner cannot write in must refuse the action"),
        }

        // The same refusal holds in every approval mode.
        set_mode(&panel, ApprovalMode::Auto);
        match panel.plan("read_file", json!({"path": "notes.txt"})) {
            ApprovalPlan::Refuse(reason) => {
                assert_eq!(reason, LOCAL_OWNER_ONLY_REFUSAL);
            }
            _ => panic!("Auto review never makes an unanswerable card runnable"),
        }
    }

    #[tokio::test]
    async fn external_taint_never_downgrades_an_ask_first_first_use() {
        use neha::record::ApprovalMode;

        let panel = panel_with("local", false, None).await;
        record_action(&panel, "mcp__srv__fetch", Some(Id::new()));

        for mode in [ApprovalMode::Auto, ApprovalMode::NeverAsk] {
            set_mode(&panel, mode);
            for (tool, arguments) in [
                ("shell", json!({"command": "cargo test"})),
                (
                    "write_file",
                    json!({"path": "notes.txt", "content": "from outside"}),
                ),
            ] {
                if mode == ApprovalMode::NeverAsk {
                    assert!(
                        matches!(panel.plan(tool, arguments), ApprovalPlan::Allow(_)),
                        "Minimal prompts skips the paired Local first use in the owner's watched solo Chat"
                    );
                    continue;
                }
                let card = wait_card(panel.plan(tool, arguments));
                assert_eq!(
                    card.reason,
                    ApprovalReason::FirstUseLocal,
                    "{mode:?} must keep the first-use card for a tainted {tool}"
                );
                assert!(
                    !card.auto_review,
                    "a reviewer Model never waives the machine's first use"
                );
            }
        }
    }

    #[tokio::test]
    async fn an_unattended_handoff_with_ask_first_still_asks() {
        let panel = panel_with("local", false, None).await;
        // The machine's AskFirst policy is in effect and the Bot's first use
        // was already answered. A handoff Run has no User Message.
        panel.allow_first_use();
        {
            let mut state = panel.space.state.write().expect("the Space state");
            state.attended_runs.remove(&panel.run.id);
        }

        let card = wait_card(panel.plan(
            "write_file",
            json!({"path": "notes.txt", "content": "done"}),
        ));
        assert_eq!(card.reason, ApprovalReason::Rule);
        assert!(card.auto_review);
        assert_eq!(card.lasting_scope, None);
    }

    #[tokio::test]
    async fn minimal_prompts_solo_process_wake_allows_readonly_without_first_use_trap() {
        use neha::record::{ApprovalMode, RunOrigin};

        let panel = panel_with("local", false, None).await;
        set_mode(&panel, ApprovalMode::NeverAsk);
        {
            let mut state = panel.space.state.write().expect("the Space state");
            state.attended_runs.remove(&panel.run.id);
            let run = state.runs.get_mut(&panel.run.id).expect("the Run");
            run.origin = RunOrigin::ProcessEvent;
        }

        for (tool, arguments) in [
            ("read_file", json!({"path": "notes.txt"})),
            ("list_files", json!({"path": "."})),
            ("shell", json!({"command": "ls -la"})),
        ] {
            assert!(
                matches!(panel.plan(tool, arguments), ApprovalPlan::Allow(_)),
                "Minimal prompts solo ProcessEvent wake must not trap read-only {tool} in FirstUseLocal"
            );
        }

        // Mutations on an unattended ProcessEvent wake stay gated.
        for (tool, arguments) in [
            (
                "write_file",
                json!({"path": "notes.txt", "content": "mutate"}),
            ),
            ("shell", json!({"command": "cargo test"})),
        ] {
            assert!(
                matches!(panel.plan(tool, arguments), ApprovalPlan::Wait(_)),
                "mutating {tool} on an unattended ProcessEvent wake must still require approval"
            );
        }

        // Declared-read-only Skill scripts vouch only for taint, never machine consent.
        let skill = add_script_skill(&panel, "email", "mail-read.sh", false, true, false, true);
        panel
            .space
            .state
            .write()
            .expect("the Space state")
            .script_runs
            .insert((panel.bot.id, panel.acting, skill, "mail-read.sh".to_owned()));
        let script_card = wait_card(panel.plan(
            "run_skill_script",
            json!({"skill": "email", "script": "mail-read.sh", "arguments": ["folders"]}),
        ));
        assert_eq!(script_card.reason, ApprovalReason::FirstUseLocal);

        // Explicit Ask rules still override Minimal prompts on read-only commands.
        write_shell_rule_for(&panel, panel.computer, RuleEffect::Ask, "ls");
        let ask_card = wait_card(panel.plan("shell", json!({"command": "ls -la"})));
        assert_eq!(ask_card.reason, ApprovalReason::Rule);

        // Standard mode still asks FirstUseLocal on the same unattended ProcessEvent wake.
        set_mode(&panel, ApprovalMode::Standard);
        let std_card = wait_card(panel.plan("read_file", json!({"path": "notes.txt"})));
        assert_eq!(std_card.reason, ApprovalReason::FirstUseLocal);
    }

    #[tokio::test]
    async fn an_explicit_ask_rule_matches_only_the_call_it_covers() {
        let panel = panel_with("local", false, None).await;
        write_shell_rule_for(&panel, panel.computer, RuleEffect::Ask, "rm");
        let state = panel.space.state.read().expect("the Space state");
        let run = state.runs.get(&panel.run.id).expect("the Run");
        let bot = state.bots.get(&panel.bot.id).expect("the Bot");
        let log = panel.log();

        assert!(explicit_ask_rule_matches(
            &state,
            &log,
            run,
            bot,
            &call("shell", json!({"command": "rm -rf target"})),
        ));
        assert!(
            !explicit_ask_rule_matches(
                &state,
                &log,
                run,
                bot,
                &call("shell", json!({"command": "cargo test"})),
            ),
            "a narrow Ask rule does not block every Auto review shell call"
        );
        assert!(
            explicit_ask_rule_matches(
                &state,
                &log,
                run,
                bot,
                &call("shell", json!({"command": "echo ok && rm -rf /"})),
            ),
            "a compound command an Ask prefix cannot judge must not be auto-allowed"
        );
    }

    #[tokio::test]
    async fn a_process_write_keeps_the_local_gates_of_process_start() {
        use neha::record::ApprovalMode;

        let write = || {
            (
                neha_loop::tools::PROCESS_WRITE,
                json!({"session": "bg-1", "input": "make install\n"}),
            )
        };

        // AskEvery asks for a background write too, and Minimal prompts skips
        // only the routine card of the owner's watched solo conversation.
        let panel = panel_with("local", false, None).await;
        panel.set_policy(LocalExecutionPolicy::AskEvery);
        panel.allow_first_use();
        let (tool, arguments) = write();
        let card = wait_card(panel.plan(tool, arguments.clone()));
        assert_eq!(card.reason, ApprovalReason::Rule);
        assert!(card.auto_review);
        assert_eq!(card.lasting_scope, None);
        set_mode(&panel, ApprovalMode::NeverAsk);
        assert!(matches!(
            panel.plan(tool, arguments),
            ApprovalPlan::Allow(_)
        ));

        // A shared Group asks the owner.
        let panel = panel_with("local", false, None).await;
        panel.set_policy(LocalExecutionPolicy::Allow);
        panel.allow_first_use();
        let second = Id::new();
        panel.move_to_group(panel.bot.owner, Some(second), false);
        let (tool, arguments) = write();
        let card = wait_card(panel.plan(tool, arguments));
        assert_eq!(card.reason, ApprovalReason::Review);
        assert!(card.auto_review);
        assert_eq!(card.lasting_scope, None);

        // Another User's background write waits for the machine's owner every
        // time and never becomes reviewable.
        let mut panel = panel_with("local", false, None).await;
        panel.set_policy(LocalExecutionPolicy::Allow);
        let second = Id::new();
        panel.move_to_group(panel.bot.owner, Some(second), false);
        panel.set_acting(second);
        let (tool, arguments) = write();
        let card = wait_card(panel.plan(tool, arguments.clone()));
        assert_eq!(card.reason, ApprovalReason::FirstUseLocal);
        assert!(!card.auto_review);
        assert_eq!(card.lasting_scope, None);
        panel
            .space
            .state
            .write()
            .expect("the Space state")
            .insert_local_run(panel.run.id);
        let card = wait_card(panel.plan(tool, arguments));
        assert_eq!(card.reason, ApprovalReason::Review);
        assert!(!card.auto_review);
        assert_eq!(card.lasting_scope, None);

        // An unattended handoff asks a card instead of writing silently.
        let panel = panel_with("local", false, None).await;
        panel.allow_first_use();
        {
            let mut state = panel.space.state.write().expect("the Space state");
            state.attended_runs.remove(&panel.run.id);
        }
        let (tool, arguments) = write();
        let card = wait_card(panel.plan(tool, arguments));
        assert_eq!(card.reason, ApprovalReason::Rule);
        assert!(card.auto_review);
        assert_eq!(card.lasting_scope, None);

        // An unattended first use offers no lasting machine consent.
        let panel = panel_with("local", false, None).await;
        {
            let mut state = panel.space.state.write().expect("the Space state");
            state.attended_runs.remove(&panel.run.id);
        }
        let (tool, arguments) = write();
        let card = wait_card(panel.plan(tool, arguments));
        assert_eq!(card.reason, ApprovalReason::FirstUseLocal);
        assert!(!card.auto_review);
        assert_eq!(
            card.lasting_scope, None,
            "an unattended first use must not offer lasting machine consent"
        );
    }

    #[tokio::test]
    async fn minimal_prompts_never_skip_another_users_local_action() {
        let panel = panel_with("local", false, None).await;
        let second = Id::new();
        let owner_run = {
            let state = panel.space.state.read().expect("the Space state");
            state.runs.get(&panel.run.id).expect("the Run").clone()
        };
        assert!(minimal_prompts_may_skip(
            &panel.space.state.read().expect("the Space state"),
            &owner_run
        ));

        let second_run = {
            let mut state = panel.space.state.write().expect("the Space state");
            state
                .chats
                .get_mut(&panel.bot.chat)
                .expect("the Chat")
                .owner = second;
            let run = state.runs.get_mut(&panel.run.id).expect("the Run");
            run.acting = second;
            run.clone()
        };
        assert!(
            !minimal_prompts_may_skip(
                &panel.space.state.read().expect("the Space state"),
                &second_run
            ),
            "another User's Run on the owner's Local Computer keeps its card"
        );
    }

    #[tokio::test]
    async fn an_unattended_run_never_takes_the_allow_shortcut() {
        use neha::record::RunOrigin;

        let panel = panel_with("local", false, None).await;
        panel.set_policy(LocalExecutionPolicy::Allow);
        panel.allow_first_use();
        {
            let mut state = panel.space.state.write().expect("the Space state");
            state
                .runs
                .get_mut(&panel.run.id)
                .expect("the run is projected")
                .origin = RunOrigin::Automation;
        }

        let card = wait_card(panel.plan(
            "write_file",
            json!({"path": "notes.txt", "content": "done"}),
        ));
        assert_eq!(card.reason, ApprovalReason::Review);
        assert!(card.auto_review);
        assert_eq!(card.lasting_scope, None);
        // A read is still ordinary work, and a read-only pipeline is not a
        // mutation-class action: a Watcher's fixed `cat` check keeps running.
        assert!(matches!(
            panel.plan("read_file", json!({"path": "notes.txt"})),
            ApprovalPlan::Allow(_)
        ));
        assert!(matches!(
            panel.plan("shell", json!({"command": "cat notes.txt"})),
            ApprovalPlan::Allow(_)
        ));
    }

    #[tokio::test]
    async fn a_safe_allow_rule_answers_a_piped_command_before_a_wider_ask_rule() {
        let panel = panel_with("local", false, None).await;
        panel.allow_first_use();
        write_shell_rule_for(&panel, panel.computer, RuleEffect::Ask, "cargo");
        write_shell_rule_for(&panel, panel.computer, RuleEffect::Allow, "cargo test");

        // The narrower Allow names the safe first stage and the pipeline's
        // only other stage is a read-only filter: the wider Ask would ask for
        // every cargo command, so the longer Allow wins and the pipe runs.
        assert!(matches!(
            panel.plan("shell", json!({"command": "cargo test 2>&1 | tail -n 5"})),
            ApprovalPlan::Allow(_)
        ));
        // A compound form matches no Allow rule; the wider Ask still makes
        // the form ambiguous and the card keeps its real command.
        let card = wait_card(panel.plan("shell", json!({"command": "cargo test; echo pwn"})));
        assert_eq!(card.reason, ApprovalReason::Rule);
        assert!(card.ambiguous);
    }

    #[tokio::test]
    async fn a_whole_tool_allow_never_judges_a_compound_shell_form() {
        let panel = panel_with("local", false, None).await;
        panel.allow_first_use();
        {
            let mut state = panel.space.state.write().expect("the Space state");
            let mut allow = ask("shell", None, None);
            allow.effect = RuleEffect::Allow;
            allow.bot = panel.bot.id;
            allow.user = panel.bot.owner;
            allow.computer = Some(panel.computer);
            state.rules.push(allow);
            let mut ask_rule = ask("shell", Some("rm"), None);
            ask_rule.effect = RuleEffect::Ask;
            ask_rule.bot = panel.bot.id;
            ask_rule.user = panel.bot.owner;
            ask_rule.computer = Some(panel.computer);
            state.rules.push(ask_rule);
        }

        // A whole-tool Allow matches safe single commands, but it never
        // validates a compound shell form: the wider Ask prefix still forces
        // the ambiguous card, for shell and process_start alike.
        assert!(matches!(
            panel.plan("shell", json!({"command": "echo hi"})),
            ApprovalPlan::Allow(_)
        ));
        for (tool, arguments) in [
            ("shell", json!({"command": "echo hi; rm -rf notes.txt"})),
            (
                "process_start",
                json!({"command": "echo hi; rm -rf notes.txt", "wait_ms": 0}),
            ),
        ] {
            let card = wait_card(panel.plan(tool, arguments));
            assert_eq!(card.reason, ApprovalReason::Rule);
            assert!(card.ambiguous, "{tool} must keep the ambiguous guard");
        }
    }

    #[tokio::test]
    async fn a_handoff_run_keeps_its_first_use_and_rules_not_the_allow_shortcut() {
        let panel = panel_with("local", false, None).await;
        panel.set_policy(LocalExecutionPolicy::Allow);
        {
            // A Bot handoff starts a user-origin Run with no User Message:
            // unattended, but not externally triggered.
            let mut state = panel.space.state.write().expect("the Space state");
            state.attended_runs.remove(&panel.run.id);
        }

        // The Allow policy is no shortcut for an unattended Run: its first
        // use still asks.
        let card = wait_card(panel.plan(
            "write_file",
            json!({"path": "notes.txt", "content": "done"}),
        ));
        assert_eq!(card.reason, ApprovalReason::FirstUseLocal);
        assert_eq!(
            card.lasting_scope, None,
            "an unattended first use offers no lasting whole-machine scope"
        );

        // After the machine is allowed for this Bot, an unattended handoff Run
        // still asks: the Allow policy is the owner's watched-conversation
        // shortcut, and only a stored rule decides a Run nobody watches.
        panel.allow_first_use();
        let card = wait_card(panel.plan("shell", json!({"command": "cargo test"})));
        assert_eq!(card.reason, ApprovalReason::Rule);
        assert_eq!(card.lasting_scope, None);
        assert!(card.auto_review);

        // A stored Allow rule is the one answer that covers it.
        write_shell_rule_for(&panel, panel.computer, RuleEffect::Allow, "cargo test");
        assert!(matches!(
            panel.plan("shell", json!({"command": "cargo test"})),
            ApprovalPlan::Allow(_)
        ));

        // An externally triggered Run (Automation, Watcher, process wake)
        // still asks for a mutation-class action.
        {
            let mut state = panel.space.state.write().expect("the Space state");
            state.runs.get_mut(&panel.run.id).expect("the Run").origin =
                neha::record::RunOrigin::Automation;
        }
        let card = wait_card(panel.plan("shell", json!({"command": "cargo test"})));
        assert_eq!(card.reason, ApprovalReason::Review);
        assert_eq!(card.lasting_scope, None);
    }

    #[tokio::test]
    async fn a_process_event_wake_on_allow_policy_skips_first_use_local() {
        let panel = panel_with("local", false, None).await;
        panel.set_policy(LocalExecutionPolicy::Allow);
        {
            let mut state = panel.space.state.write().expect("the Space state");
            state.attended_runs.remove(&panel.run.id);
            state.runs.get_mut(&panel.run.id).expect("the Run").origin =
                neha::record::RunOrigin::ProcessEvent;
        }

        // Read-only shell commands run directly on a ProcessEvent wake instead
        // of triggering an un-persisting FirstUseLocal loop.
        assert!(matches!(
            panel.plan("shell", json!({"command": "git status"})),
            ApprovalPlan::Allow(_)
        ));

        // Mutating commands proceed to auto-reviewable Review, not FirstUseLocal.
        let card = wait_card(panel.plan(
            "process_start",
            json!({"command": "codex exec 'fix'", "wait_ms": 0}),
        ));
        assert_eq!(card.reason, ApprovalReason::Review);
        assert!(card.auto_review);
        assert_eq!(card.lasting_scope, None);

        // process_write during a legacy/tainted solo ProcessEvent wake proceeds
        // to auto-reviewable Review (no FirstUseLocal loop).
        let card = wait_card(panel.plan(
            neha_loop::tools::PROCESS_WRITE,
            json!({"session": "bg-1", "input": "y\n"}),
        ));
        assert_eq!(card.reason, ApprovalReason::Review);
        assert!(card.auto_review);
        assert_eq!(card.lasting_scope, None);

        // A clean owner-watched solo ProcessEvent wake on Allow runs shell,
        // process_start, and process_write directly without Review or FirstUseLocal.
        {
            let mut state = panel.space.state.write().expect("the Space state");
            let run = state.runs.get_mut(&panel.run.id).expect("the Run");
            run.external_taint = Some(false);
            run.origin_attended = true;
        }
        assert!(matches!(
            panel.plan("shell", json!({"command": "cargo test"})),
            ApprovalPlan::Allow(_)
        ));
        assert!(matches!(
            panel.plan(
                "process_start",
                json!({"command": "codex exec 'fix'", "wait_ms": 0}),
            ),
            ApprovalPlan::Allow(_)
        ));
        assert!(matches!(
            panel
                .plan_async(
                    neha_loop::tools::PROCESS_WRITE,
                    json!({"session": "bg-1", "input": "y\n"}),
                )
                .await,
            ApprovalPlan::Allow(_)
        ));
    }

    #[tokio::test]
    async fn solo_process_event_wake_offers_lasting_first_use_scope_instead_of_looping() {
        let panel = panel_with("local", false, None).await;
        // Default AskFirst policy with an un-first-used Local Computer during
        // a tainted/legacy solo ProcessEvent wake.
        {
            let mut state = panel.space.state.write().expect("the Space state");
            state.attended_runs.remove(&panel.run.id);
            let run = state.runs.get_mut(&panel.run.id).expect("the Run");
            run.origin = neha::record::RunOrigin::ProcessEvent;
            run.external_taint = Some(true);
        }

        let card = wait_card(panel.plan("shell", json!({"command": "git status"})));
        assert_eq!(card.reason, ApprovalReason::FirstUseLocal);
        assert_eq!(
            card.lasting_scope, None,
            "an unattended/tainted ProcessEvent wake must not offer whole-machine Allow elevation"
        );
        assert!(!card.auto_review);

        // Once the owner answers that first-use card (retiring Bot-level
        // first_use_allowed in apply_decided without elevating whole-machine
        // Allow), the tainted/unattended wake still keeps its one-time Review
        // gate for mutating/compound commands.
        let approval = Id::new();
        panel
            .space
            .record(
                Id::new(),
                "owner-wake-first-use",
                vec![
                    EventDraft::new(
                        EventKind::ApprovalRequested,
                        Author::Bot(panel.bot.id),
                        json!({
                            "approval": approval,
                            "run": panel.run.id,
                            "bot": panel.bot.id,
                            "computer": panel.computer,
                            "chat": panel.bot.chat,
                            "acting": panel.acting,
                            "action": Id::new(),
                            "index": 0,
                            "step": 1,
                            "call": "call-1",
                            "tool": "shell",
                            "arguments": {"command": "git status"},
                            "summary": "shell: git status",
                            "reason": "first_use_local",
                            "rule": null,
                            "lasting_scope": null,
                            "cautions": [],
                        }),
                    )
                    .acting(panel.acting),
                ],
                json!({}),
            )
            .await;
        let mut owner = account(true);
        owner.id = panel.acting;
        let outcome = crate::commands::approvals::approval_decide(
            &panel.space.context().approvals_env(),
            &owner,
            Id::new(),
            "owner-wake-first-use".into(),
            approval,
            true,
            false,
            None,
        )
        .await
        .expect("the owner's first-use answer is recorded");
        assert_eq!(
            outcome
                .events
                .iter()
                .find(|event| event.kind == EventKind::ApprovalDecided)
                .expect("the decision is recorded")
                .version,
            3,
            "an owner-wake first-use answer records its versioned consent"
        );
        let review = wait_card(panel.plan("shell", json!({"command": "cargo test"})));
        assert_eq!(review.reason, ApprovalReason::Review);
        assert_eq!(review.lasting_scope, None);
        assert!(review.auto_review);
    }

    #[tokio::test]
    async fn external_taint_reviews_mutations_but_not_reads() {
        let panel = panel_with("local", false, None).await;
        panel.set_policy(LocalExecutionPolicy::Allow);
        record_action(&panel, "mcp__srv__fetch", Some(Id::new()));
        let write = || {
            panel.plan(
                "write_file",
                json!({"path": "notes.txt", "content": "from outside"}),
            )
        };
        assert!(
            matches!(write(), ApprovalPlan::Allow(_)),
            "Standard lets an allowed Local mutation run after external content"
        );
        set_mode(&panel, neha::record::ApprovalMode::Auto);

        for (tool, arguments) in [
            (
                "write_file",
                json!({"path": "notes.txt", "content": "from outside"}),
            ),
            ("shell", json!({"command": "rm -rf target"})),
            (
                "process_start",
                json!({"command": "cargo build", "wait_ms": 0}),
            ),
        ] {
            let card = wait_card(panel.plan(tool, arguments));
            assert_eq!(
                card.reason,
                ApprovalReason::Review,
                "a tainted {tool} is reviewed"
            );
            assert!(card.auto_review, "Auto review may judge a tainted {tool}");
            assert!(
                card.review_only,
                "Standard would allow a tainted {tool}; only Auto review raises the card"
            );
            assert_eq!(card.lasting_scope, None);
        }

        // A read and a read-only pipeline change nothing and still run.
        assert!(matches!(
            panel.plan("read_file", json!({"path": "notes.txt"})),
            ApprovalPlan::Allow(_)
        ));
        for command in ["pwd", "ls -la", "git status"] {
            assert!(
                matches!(
                    panel.plan("shell", json!({"command": command})),
                    ApprovalPlan::Allow(_)
                ),
                "tainted {command} is read-only and runs"
            );
        }
    }

    #[tokio::test]
    async fn an_external_read_script_reviews_a_later_allow_local_write() {
        let panel = panel_with("local", false, None).await;
        panel.set_policy(LocalExecutionPolicy::Allow);
        panel.allow_first_use();
        let skill = add_script_skill(&panel, "email", "mail-read.sh", false, true, false, true);
        {
            let mut state = panel.space.state.write().expect("the Space state");
            state
                .runs
                .get_mut(&panel.run.id)
                .expect("the Run")
                .actions
                .push(neha_record::state::ActionView {
                    id: Id::new(),
                    step: 1,
                    tool: neha_loop::tools::RUN_SKILL_SCRIPT.to_owned(),
                    arguments: json!({
                        "skill": "email",
                        "script": "mail-read.sh",
                        "arguments": ["folders"],
                    }),
                    server: None,
                    computer: Some(panel.computer),
                    skill: Some(skill),
                    script: Some("mail-read.sh".to_owned()),
                    script_sha256: Some("a".repeat(64)),
                    finished: true,
                    status: neha::record::ActionStatus::Succeeded,
                    output: "mail body".to_owned(),
                    shell: None,
                    truncated: false,
                    omitted_bytes: 0,
                    error: None,
                    image: None,
                    refused_reason: None,
                    refused_computer: None,
                });
        }
        let write = || {
            panel.plan(
                "write_file",
                json!({"path": "notes.txt", "content": "from mail"}),
            )
        };
        assert!(
            matches!(write(), ApprovalPlan::Allow(_)),
            "Standard lets the allowed Local write run after the script read"
        );
        set_mode(&panel, neha::record::ApprovalMode::Auto);
        let card = wait_card(write());
        assert_eq!(card.reason, ApprovalReason::Review);
        assert!(card.auto_review);
        assert!(card.review_only);
        assert!(card.lasting_scope.is_none());
    }

    #[tokio::test]
    async fn a_windows_quoted_shell_remains_a_tainted_mutation() {
        let panel = panel_with("local", false, None).await;
        {
            let (frames, _incoming) = tokio::sync::mpsc::channel(1);
            panel.space.plane.links.connect(
                panel.computer,
                frames,
                crate::computer_link::AccessCapabilities {
                    path_style: neha::folder::PathStyle::Windows,
                    ..crate::computer_link::AccessCapabilities::SUPPORTED
                },
            );
        }
        panel.set_policy(LocalExecutionPolicy::Allow);
        panel.allow_first_use();
        record_action(&panel, "mcp__srv__fetch", Some(Id::new()));
        set_mode(&panel, neha::record::ApprovalMode::Auto);

        // A plain quoted-free command stays a read-only pipeline on Windows.
        assert!(matches!(
            panel.plan("shell", json!({"command": "grep todo src"})),
            ApprovalPlan::Allow(_)
        ));
        // `cmd.exe` does not treat `'` as quoting, so the classifier refuses
        // the bound command and the tainted call keeps its Review card.
        let card = wait_card(panel.plan("shell", json!({"command": "grep 'todo' src"})));
        assert_eq!(card.reason, ApprovalReason::Review);
        assert!(card.auto_review);
        assert!(card.review_only);
    }

    #[tokio::test]
    async fn minimal_prompts_skips_a_tainted_local_mutation_in_a_solo_chat() {
        let panel = panel_with("local", false, None).await;
        panel.set_policy(LocalExecutionPolicy::Allow);
        panel.allow_first_use();
        set_mode(&panel, neha::record::ApprovalMode::NeverAsk);
        record_action(&panel, "mcp__srv__fetch", Some(Id::new()));

        assert!(
            matches!(
                panel.plan("write_file", json!({"path": "notes.txt", "content": "x"})),
                ApprovalPlan::Allow(_)
            ),
            "Minimal prompts skips routine Local mutations after external content"
        );

        // A shared Group keeps the human card in Minimal prompts.
        let shared = panel_with("local", false, None).await;
        shared.set_policy(LocalExecutionPolicy::Allow);
        shared.allow_first_use();
        set_mode(&shared, neha::record::ApprovalMode::NeverAsk);
        record_action(&shared, "mcp__srv__fetch", Some(Id::new()));
        let second = Id::new();
        shared.move_to_group(shared.bot.owner, Some(second), false);
        let card =
            wait_card(shared.plan("write_file", json!({"path": "notes.txt", "content": "x"})));
        assert_eq!(card.reason, ApprovalReason::Review);
        assert!(card.auto_review);
        assert!(!card.review_only);
    }

    #[tokio::test]
    async fn evicted_consumed_deliveries_and_parent_resolve_external_taint_from_projection() {
        let panel = panel(false).await;
        write_path_rule(&panel, panel.computer, RuleEffect::Allow, "/srv");
        let ssh_config = panel
            .space
            .state
            .read()
            .unwrap()
            .computers
            .get(&panel.computer)
            .unwrap()
            .ssh
            .clone()
            .expect("SSH computer config");

        let append_terminal_run = |run_id: Id, subagent: Option<Id>, tainted: bool| {
            let space = &panel.space;
            let chat = panel.bot.chat;
            let bot = panel.bot.id;
            let acting = panel.acting;
            let message = Id::new();
            async move {
                let mut queued = json!({
                    "run": run_id,
                    "chat": chat,
                    "bot": bot,
                    "command": Id::new(),
                    "message": message,
                    "settles_command": false,
                });
                if let Some(sub) = subagent {
                    queued["origin"] = json!("subagent");
                    queued["subagent"] = json!(sub);
                    queued["subagent_title"] = json!("Child");
                }
                let drafts = vec![
                    neha::record::EventDraft::new(
                        neha::record::EventKind::RunQueued,
                        neha::record::Author::Bot(bot),
                        queued,
                    )
                    .acting(acting),
                    neha::record::EventDraft::new(
                        neha::record::EventKind::RunStarted,
                        neha::record::Author::Bot(bot),
                        json!({
                            "run": run_id,
                            "chat": chat,
                            "bot": bot,
                            "command": Id::new(),
                            "message": message,
                        }),
                    )
                    .acting(acting),
                    neha::record::EventDraft::new(
                        neha::record::EventKind::RunFinished,
                        neha::record::Author::Bot(bot),
                        json!({
                            "run": run_id,
                            "status": "succeeded",
                            "reply": null,
                            "usage": null,
                            "error": null,
                            "tainted": tainted,
                            "external_taint": tainted,
                        }),
                    )
                    .acting(acting),
                ];
                space
                    .record(
                        Id::new(),
                        &format!("taint-child:{run_id}"),
                        drafts,
                        json!({}),
                    )
                    .await;
                // Evict the terminal Run from Hot state so only `runs` holds its durable flag.
                space.state.write().unwrap().runs.remove(&run_id);
            }
        };

        let clean_child = Id::new();
        let tainted_child = Id::new();
        let evicted_clean_parent = Id::new();
        let evicted_tainted_parent = Id::new();
        append_terminal_run(clean_child, Some(Id::new()), false).await;
        append_terminal_run(tainted_child, Some(Id::new()), true).await;
        append_terminal_run(evicted_clean_parent, None, false).await;
        append_terminal_run(evicted_tainted_parent, None, true).await;

        let write_call = call("write_file", json!({"path": "notes.txt", "content": "ok"}));

        // 1. Evicted CLEAN consumed delivery: sync Hot-only scan fails closed,
        // while async approval + bound SSH recheck resolve `tainted == Some(false)`
        // from `runs` and keep the lasting Allow rule active.
        panel.space.state.write().unwrap().replies.insert(
            panel.run.id,
            vec![neha::record::RunReply {
                run: panel.run.id,
                step: 1,
                consumed_steers: Vec::new(),
                content: None,
                calls: Vec::new(),
                usage: None,
                decision: None,
                consumed_deliveries: vec![clean_child],

                web_activities: Vec::new(),
            }],
        );
        {
            let state = panel.space.state.read().unwrap();
            assert!(
                neha_bot::computer_access::tainted_outside_computer(&state, &panel.run,),
                "synchronous Hot-only scan stays fail-closed without projection access"
            );
        }
        assert!(
            !resolved_cold_outside_taint(&panel).await.tainted,
            "the projection proves the evicted clean child delivery clean"
        );
        assert!(
            matches!(
                panel
                    .plan_async("write_file", json!({"path": "notes.txt", "content": "ok"}))
                    .await,
                ApprovalPlan::Allow(_)
            ),
            "evicted clean child delivery must not false-positive as tainted"
        );
        let log = panel.log();
        assert!(
            neha_bot::run::journal::bound_ssh_decision_holds(
                &log,
                &write_call,
                (&ssh_config, "/srv"),
            )
            .await
            .unwrap(),
            "bound SSH recheck must also resolve evicted clean child delivery"
        );

        // 2. Evicted TAINTED consumed delivery: external taint adds no card
        // to an SSH action the User's lasting Allow rule already covers.
        panel
            .space
            .state
            .write()
            .unwrap()
            .replies
            .get_mut(&panel.run.id)
            .unwrap()[0]
            .consumed_deliveries = vec![tainted_child];
        assert!(
            resolved_cold_outside_taint(&panel).await.tainted,
            "the projection resolves the evicted tainted child delivery externally"
        );
        assert!(
            matches!(
                panel
                    .plan_async("write_file", json!({"path": "notes.txt", "content": "ok"}))
                    .await,
                ApprovalPlan::Allow(_)
            ),
            "external taint does not add a card to a rule-covered SSH write"
        );
        let log = panel.log();
        assert!(
            neha_bot::run::journal::bound_ssh_decision_holds(
                &log,
                &write_call,
                (&ssh_config, "/srv"),
            )
            .await
            .unwrap(),
            "a lasting SSH rule still holds after an evicted tainted child delivery"
        );

        // 3a. Evicted CLEAN parent of a Subagent: sync Hot-only scan fails
        // closed (cannot prove an evicted parent clean without projection),
        // while async approval and bound SSH recheck resolve `tainted == Some(false)`.
        {
            let mut state = panel.space.state.write().unwrap();
            state.replies.remove(&panel.run.id);
            let run = state.runs.get_mut(&panel.run.id).unwrap();
            run.subagent = Some(Id::new());
            run.subagent_parent = Some(evicted_clean_parent);
        }
        {
            let state = panel.space.state.read().unwrap();
            let current = state.runs.get(&panel.run.id).unwrap();
            assert!(
                neha_bot::computer_access::tainted_outside_computer(&state, current,),
                "synchronous Hot-only scan must fail closed when subagent_parent left Hot"
            );
        }
        assert!(
            !resolved_cold_outside_taint(&panel).await.tainted,
            "the projection proves the evicted clean parent clean"
        );
        assert!(
            matches!(
                panel
                    .plan_async("write_file", json!({"path": "notes.txt", "content": "ok"}))
                    .await,
                ApprovalPlan::Allow(_)
            ),
            "evicted clean parent must not false-positive once projection proves it clean"
        );
        let log = panel.log();
        assert!(
            neha_bot::run::journal::bound_ssh_decision_holds(
                &log,
                &write_call,
                (&ssh_config, "/srv"),
            )
            .await
            .unwrap(),
            "bound SSH recheck must allow evicted clean parent"
        );

        // 3b. Evicted TAINTED parent of a Subagent: sync fails closed, while
        // the async record resolves the parent's external taint and the
        // lasting SSH Allow rule still covers the action.
        {
            let mut state = panel.space.state.write().unwrap();
            let run = state.runs.get_mut(&panel.run.id).unwrap();
            run.subagent_parent = Some(evicted_tainted_parent);
        }
        assert!(
            resolved_cold_outside_taint(&panel).await.tainted,
            "the projection resolves the evicted tainted parent externally"
        );
        assert!(
            matches!(
                panel
                    .plan_async("write_file", json!({"path": "notes.txt", "content": "ok"}))
                    .await,
                ApprovalPlan::Allow(_)
            ),
            "external taint from an evicted parent does not add an SSH card"
        );
        let log = panel.log();
        assert!(
            neha_bot::run::journal::bound_ssh_decision_holds(
                &log,
                &write_call,
                (&ssh_config, "/srv"),
            )
            .await
            .unwrap(),
            "a lasting SSH rule still holds after an evicted tainted parent"
        );
    }

    /// A daemon serves the Bot its locked folder under the live Workspace
    /// the Run pinned or the greeting reported.
    #[tokio::test]
    async fn a_read_grant_aligns_with_the_bots_locked_folder_and_live_workspace() {
        let panel = panel_with("hosted", false, None).await;
        {
            let mut state = panel.space.state.write().expect("the Space state");
            state
                .bots
                .get_mut(&panel.bot.id)
                .expect("the Bot")
                .working_dir = Some("Scout".to_owned());
            state
                .computers
                .get_mut(&panel.computer)
                .expect("the Computer")
                .working_dir = "/srv/Recorded".to_owned();
        }
        // An explicit Ask rule sends the read through the read-grant check: a
        // path inside the Bot's own folder is ordinary rule traffic, while a
        // path outside it answers with the ReadGrant card.
        let mut rule = ask("read_file", None, None);
        rule.bot = panel.bot.id;
        rule.user = panel.bot.owner;
        rule.computer = Some(panel.computer);
        panel
            .space
            .state
            .write()
            .expect("the Space state")
            .rules
            .push(rule);
        let report = neha::computer::ReadIsolationReport {
            workspace: Some("/srv/Stale".to_owned()),
            home: None,
            toolchain: Vec::new(),
            system: Vec::new(),
            denied: Vec::new(),
            case_insensitive: false,
        };
        let connect = |report: neha::computer::ReadIsolationReport| {
            let (frames, _outgoing) = tokio::sync::mpsc::channel(4);
            panel.space.plane.links.connect_with_version(
                panel.computer,
                frames,
                crate::computer_link::AccessCapabilities::SUPPORTED,
                None,
                Some(report),
                crate::computer_link::ScreenDeclaration::default(),
                neha_computer::channel::CHANNEL_VERSION,
                None,
            );
            panel
                .space
                .plane
                .links
                .link(panel.computer)
                .expect("the live link")
                .set_reported_workspace(Some("/srv/Live".to_owned()));
        };
        let reason = |path: &str| match panel.plan("read_file", json!({"path": path})) {
            ApprovalPlan::Wait(card) => card.reason,
            _ => panic!("{path}: expected an approval card"),
        };

        connect(report);
        assert_eq!(
            reason("/srv/Live/Scout/notes.txt"),
            ApprovalReason::Rule,
            "the live reported workspace and locked folder are the Bot's own"
        );
        assert_eq!(
            reason("/srv/Live/other/notes.txt"),
            ApprovalReason::ReadGrant,
            "a read outside the Bot's folder raises its read grant"
        );
    }

    /// Adds a packaged email-like skill with one script to a panel's state.
    ///
    /// A package brought it, so its `readOnly` declaration is the manifest's
    /// own description of the exact bytes: only a packaged Skill may vouch for
    /// that, and the installed package is enabled for the Bot.
    fn add_script_skill(
        panel: &Panel,
        name: &str,
        script: &str,
        always_ask: bool,
        external_read: bool,
        outgoing_draft: bool,
        read_only: bool,
    ) -> Id {
        let skill_id = Id::new();
        let plugin = Id::new();
        let spec = outgoing_draft.then(|| neha::record::OutgoingDraftSpec {
            source: "email".to_owned(),
            kind: neha::record::OutgoingDraftKind::Email,
            flags: [
                ("to".to_owned(), "--to".to_owned()),
                ("subject".to_owned(), "--subject".to_owned()),
                ("body".to_owned(), "--body".to_owned()),
            ]
            .into_iter()
            .collect(),
            keys: Default::default(),
            reply_link: None,
        });
        let view = neha_record::state::SkillView {
            id: skill_id,
            library: neha::record::SkillLibrary::Space,
            bot: None,
            name: name.to_owned(),
            description: "Read and send mail.".to_owned(),
            body: "Use the scripts.".to_owned(),
            scripts: vec![neha::record::SkillScript {
                name: script.to_owned(),
                sha256: "a".repeat(64),
                external_read,
                always_ask,
                read_only,
                outgoing_draft: spec,
            }],
            script_safety_history: Default::default(),
            references: Vec::new(),
            assets: Vec::new(),
            by: panel.acting,
            plugin: Some(plugin),
            seq: neha::seq::Seq::from_i64(1).unwrap(),
        };
        let mut state = panel.space.state.write().expect("the Space state");
        state.plugins.push(neha_record::state::PluginView {
            plugin,
            name: name.to_owned(),
            version: None,
            digest: "p".repeat(64),
            commit: None,
            source: "builtin://test".to_owned(),
            source_identity: None,
            enabled: true,
            servers: Vec::new(),
            skills: vec![skill_id],
            mcp_outgoing_drafts: std::collections::BTreeMap::new(),
            mcp_outgoing_drafts_forced: false,
            skipped: Vec::new(),
            seq: neha::seq::Seq::from_i64(1).unwrap(),
        });
        state.skills.push(view);
        state
            .bots
            .get_mut(&panel.bot.id)
            .expect("the panel Bot")
            .skills
            .push(skill_id);
        skill_id
    }

    /// Turns the panel's Run into the owner's own clean scheduled Run.
    fn make_owner_schedule(panel: &Panel) {
        let work = Id::new();
        {
            let mut state = panel.space.state.write().expect("the Space state");
            state.automation.insert(
                work,
                neha_record::state::AutomationView {
                    work,
                    bot: panel.bot.id,
                    conversation: panel.bot.chat,
                    creator: panel.bot.owner,
                    name: "nightly".to_owned(),
                    trigger: neha::record::AutomationTrigger::Schedule(
                        neha::record::AutomationSchedule {
                            every_seconds: Some(300),
                            ..neha::record::AutomationSchedule::default()
                        },
                    ),
                    prompt: "check the mailbox".to_owned(),
                    prompt_author: Some(panel.bot.owner),
                    time_zone: "UTC".to_owned(),
                    paused: false,
                    done: false,
                    next_due: None,
                    failures: 0,
                    seq: neha::seq::Seq::ZERO,
                    trigger_generation: 0,
                    last_failed_run: None,
                    fingerprint: None,
                    can_manage: None,
                    workday_calendar_known: None,
                    webhook_secret_configured: false,
                    webhook_queued_count: 0,
                },
            );
            let run = state.runs.get_mut(&panel.run.id).expect("the Run");
            run.origin = neha::record::RunOrigin::Automation;
            run.origin_attended = false;
            run.origin_automation = Some(work);
            run.automation = Some(work);
        }
    }

    #[tokio::test]
    async fn an_always_ask_script_waits_on_hosted_before_any_policy_shortcut() {
        use neha::record::ApprovalMode;

        let panel = panel_with("hosted", false, None).await;
        let skill_id = add_script_skill(&panel, "email", "mail-send.sh", true, false, false, false);
        for mode in [
            ApprovalMode::Standard,
            ApprovalMode::Auto,
            ApprovalMode::NeverAsk,
        ] {
            set_mode(&panel, mode);
            let plan = panel.plan(
                "run_skill_script",
                json!({
                    "skill": "email",
                    "script": "mail-send.sh",
                    "arguments": ["--to", "ada@example.com", "--subject", "Hi", "--body", "Hello"],
                }),
            );
            let ApprovalPlan::Wait(card) = plan else {
                panic!("{mode:?}: an always-ask script must wait on Hosted");
            };
            assert_eq!(card.reason, ApprovalReason::Rule);
            assert!(!card.auto_review);
            assert!(card.lasting_scope.is_none());
            assert!(card.outgoing_draft.is_none());
            assert_eq!(
                card.dispatched.script.as_ref().map(|script| script.skill),
                Some(skill_id)
            );
        }
    }

    #[tokio::test]
    async fn an_outgoing_draft_script_waits_with_a_draft_and_never_lasts() {
        use neha::record::ApprovalMode;

        let panel = panel_with("local", false, None).await;
        let skill_id = add_script_skill(&panel, "email", "mail-send.sh", false, false, true, false);
        {
            let mut state = panel.space.state.write().expect("the Space state");
            state.rules.push(neha_record::state::RuleView {
                rule: Id::new(),
                bot: panel.bot.id,
                user: panel.acting,
                effect: RuleEffect::Allow,
                tool: "run_skill_script".to_owned(),
                command_prefix: None,
                path_prefix: None,
                server: None,
                skill: Some(skill_id),
                script: Some("mail-send.sh".to_owned()),
                screen: false,
                app_computer: None,
                computer: Some(panel.computer),
                seq: neha::seq::Seq::from_i64(2).unwrap(),
            });
        }
        let arguments = json!([
            "--to",
            "old@example.com",
            "--subject",
            "Old",
            "--body",
            "Old body",
        ]);
        for mode in [
            ApprovalMode::Standard,
            ApprovalMode::Auto,
            ApprovalMode::NeverAsk,
        ] {
            set_mode(&panel, mode);
            let plan = panel.plan(
                "run_skill_script",
                json!({"skill": "email", "script": "mail-send.sh", "arguments": arguments}),
            );
            let ApprovalPlan::Wait(card) = plan else {
                panic!("{mode:?}: an outgoing draft script must wait over an Allow rule");
            };
            let draft = card
                .outgoing_draft
                .as_ref()
                .expect("the card carries a draft");
            assert_eq!(draft.source, "email");
            assert_eq!(draft.values.to, "old@example.com");
            assert_eq!(draft.values.subject.as_deref(), Some("Old"));
            assert!(card.lasting_scope.is_none());
            assert!(!card.auto_review);
        }

        // A call whose values do not form a valid draft still waits, as an
        // ordinary forced approval card with no draft to edit.
        set_mode(&panel, ApprovalMode::Standard);
        let plan = panel.plan(
            "run_skill_script",
            json!({
                "skill": "email",
                "script": "mail-send.sh",
                "arguments": ["--to", "not-an-email", "--subject", "S", "--body", "B"],
            }),
        );
        let ApprovalPlan::Wait(card) = plan else {
            panic!("a malformed draft call must still wait");
        };
        assert!(card.outgoing_draft.is_none());
        assert!(card.lasting_scope.is_none());
    }

    async fn record_outgoing_draft_card(
        panel: &Panel,
        approval: Id,
        tool: &str,
        arguments: serde_json::Value,
        draft: neha::record::OutgoingDraft,
    ) {
        panel
            .space
            .record(
                Id::new(),
                "outgoing-draft",
                vec![
                    EventDraft::new(
                        EventKind::ApprovalRequested,
                        Author::Bot(panel.bot.id),
                        json!({
                            "approval": approval,
                            "run": panel.run.id,
                            "bot": panel.bot.id,
                            "computer": panel.computer,
                            "chat": panel.bot.chat,
                            "acting": panel.acting,
                            "action": Id::new(),
                            "index": 0,
                            "step": 1,
                            "call": "call-1",
                            "tool": tool,
                            "arguments": arguments,
                            "summary": tool,
                            "reason": "rule",
                            "cautions": [],
                            "outgoing_draft": draft,
                        }),
                    )
                    .acting(panel.acting)
                    .at_version(2),
                ],
                json!({}),
            )
            .await;
    }

    #[tokio::test]
    async fn a_post_draft_without_a_recipient_publishes_an_edit_but_an_email_still_needs_one() {
        let panel = panel_with("local", false, None).await;
        let mut owner = account(true);
        owner.id = panel.acting;
        let post_approval = Id::new();
        record_outgoing_draft_card(
            &panel,
            post_approval,
            "run_skill_script",
            json!({
                "skill": "x",
                "script": "post.sh",
                "arguments": ["--text", "Original post"],
            }),
            neha::record::OutgoingDraft {
                source: "x".to_owned(),
                kind: neha::record::OutgoingDraftKind::Post,
                values: neha::record::OutgoingDraftValues {
                    to: String::new(),
                    subject: None,
                    body: "Original post".to_owned(),
                },
                binding: neha::record::OutgoingDraftBinding {
                    flags: [("body".to_owned(), "--text".to_owned())]
                        .into_iter()
                        .collect(),
                    keys: Default::default(),
                },
                reply_link: None,
            },
        )
        .await;
        // The edit carries an unmapped recipient that normalization clears.
        let outcome = crate::commands::approvals::approval_decide(
            &panel.space.context().approvals_env(),
            &owner,
            Id::new(),
            "publish-post".into(),
            post_approval,
            true,
            false,
            Some(neha::record::OutgoingDraftValues {
                to: "ignored".to_owned(),
                subject: None,
                body: "Edited post".to_owned(),
            }),
        )
        .await
        .expect("a post draft without a recipient publishes its edit");
        let decision = outcome
            .events
            .iter()
            .find(|event| event.kind == EventKind::ApprovalDecided)
            .expect("the decision is recorded");
        assert_eq!(decision.data["outgoing_draft"]["to"], json!(""));
        assert_eq!(
            decision.data["outgoing_draft"]["body"],
            json!("Edited post")
        );

        let mapped_panel = panel_with("local", false, None).await;
        let mut mapped_owner = account(true);
        mapped_owner.id = mapped_panel.acting;
        let mapped_approval = Id::new();
        record_outgoing_draft_card(
            &mapped_panel,
            mapped_approval,
            "run_skill_script",
            json!({
                "skill": "x",
                "script": "post.sh",
                "arguments": ["--to", "general", "--text", "Original post"],
            }),
            neha::record::OutgoingDraft {
                source: "x".to_owned(),
                kind: neha::record::OutgoingDraftKind::Post,
                values: neha::record::OutgoingDraftValues {
                    to: "general".to_owned(),
                    subject: None,
                    body: "Original post".to_owned(),
                },
                binding: neha::record::OutgoingDraftBinding {
                    flags: [
                        ("to".to_owned(), "--to".to_owned()),
                        ("body".to_owned(), "--text".to_owned()),
                    ]
                    .into_iter()
                    .collect(),
                    keys: Default::default(),
                },
                reply_link: None,
            },
        )
        .await;
        let refused = match crate::commands::approvals::approval_decide(
            &mapped_panel.space.context().approvals_env(),
            &mapped_owner,
            Id::new(),
            "publish-mapped-post".into(),
            mapped_approval,
            true,
            false,
            Some(neha::record::OutgoingDraftValues {
                to: String::new(),
                subject: None,
                body: "Edited post".to_owned(),
            }),
        )
        .await
        {
            Ok(_) => panic!("a mapped post draft without a recipient is refused"),
            Err(error) => error,
        };
        assert_eq!(refused.code(), neha::error::ErrorCode::InvalidArgument);

        let email_panel = panel_with("local", false, None).await;
        let mut email_owner = account(true);
        email_owner.id = email_panel.acting;
        let email_approval = Id::new();
        record_outgoing_draft_card(
            &email_panel,
            email_approval,
            "run_skill_script",
            json!({
                "skill": "email",
                "script": "mail-send.sh",
                "arguments": ["--to", "ada@example.com", "--body", "Hello"],
            }),
            neha::record::OutgoingDraft {
                source: "email".to_owned(),
                kind: neha::record::OutgoingDraftKind::Email,
                values: neha::record::OutgoingDraftValues {
                    to: "ada@example.com".to_owned(),
                    subject: None,
                    body: "Hello".to_owned(),
                },
                binding: neha::record::OutgoingDraftBinding {
                    flags: [
                        ("to".to_owned(), "--to".to_owned()),
                        ("body".to_owned(), "--body".to_owned()),
                    ]
                    .into_iter()
                    .collect(),
                    keys: Default::default(),
                },
                reply_link: None,
            },
        )
        .await;
        let refused = match crate::commands::approvals::approval_decide(
            &email_panel.space.context().approvals_env(),
            &email_owner,
            Id::new(),
            "publish-email".into(),
            email_approval,
            true,
            false,
            Some(neha::record::OutgoingDraftValues {
                to: String::new(),
                subject: None,
                body: "Edited".to_owned(),
            }),
        )
        .await
        {
            Ok(_) => panic!("an email draft without a recipient is refused"),
            Err(error) => error,
        };
        assert_eq!(refused.code(), neha::error::ErrorCode::InvalidArgument);
    }

    #[tokio::test]
    async fn a_read_only_mail_script_keeps_its_card_without_the_not_undoable_caution() {
        let panel = panel_with("local", false, None).await;
        panel.set_policy(LocalExecutionPolicy::AskEvery);
        panel.allow_first_use();
        let read_skill =
            add_script_skill(&panel, "email", "mail-read.sh", false, true, false, true);
        let read_arguments = json!({
            "skill": "email",
            "script": "mail-read.sh",
            "arguments": ["folders"],
        });
        let ApprovalPlan::Wait(card) = panel.plan("run_skill_script", read_arguments.clone())
        else {
            panic!("the first read-only script run still asks");
        };
        assert_eq!(card.reason, ApprovalReason::FirstScriptRun);
        let script = card
            .dispatched
            .script
            .as_ref()
            .expect("the dispatched script");
        assert_eq!(script.skill, read_skill);
        let read_only = {
            let state = panel.space.state.read().expect("the Space state");
            neha_bot::approval::skill_script_is_read_only(&state, script)
        };
        assert!(read_only);
        assert!(
            neha_bot::approval::cautions_for_call_with_script(
                neha_loop::tools::RUN_SKILL_SCRIPT,
                &read_arguments,
                neha::folder::PathStyle::Posix,
                read_only,
            )
            .is_empty(),
            "a read-only mail script carries no NotUndoable caution"
        );

        let send_panel = panel_with("local", false, None).await;
        send_panel.set_policy(LocalExecutionPolicy::AskEvery);
        send_panel.allow_first_use();
        let send_skill = add_script_skill(
            &send_panel,
            "email",
            "mail-send.sh",
            true,
            false,
            true,
            false,
        );
        let send_arguments = json!({
            "skill": "email",
            "script": "mail-send.sh",
            "arguments": ["--to", "ada@example.com", "--subject", "Hi", "--body", "Hello"],
        });
        let ApprovalPlan::Wait(card) = send_panel.plan("run_skill_script", send_arguments.clone())
        else {
            panic!("an outgoing-draft script always asks");
        };
        assert!(card.outgoing_draft.is_some());
        let script = card
            .dispatched
            .script
            .as_ref()
            .expect("the dispatched script");
        assert_eq!(script.skill, send_skill);
        let read_only = {
            let state = send_panel.space.state.read().expect("the Space state");
            neha_bot::approval::skill_script_is_read_only(&state, script)
        };
        assert!(!read_only);
        assert_eq!(
            neha_bot::approval::cautions_for_call_with_script(
                neha_loop::tools::RUN_SKILL_SCRIPT,
                &send_arguments,
                neha::folder::PathStyle::Posix,
                read_only,
            ),
            vec![neha::record::Caution::NotUndoable]
        );
    }

    /// The arguments one `reading folders` call to the email skill's script
    /// carries.
    fn mail_read_arguments() -> serde_json::Value {
        json!({
            "skill": "email",
            "script": "mail-read.sh",
            "arguments": ["folders"],
        })
    }

    #[tokio::test]
    async fn a_declared_read_only_script_runs_under_external_taint_without_a_card() {
        use neha::record::ApprovalMode;

        // The owner watches a planned Local Run whose policy is `Run directly`
        // and whose first use is answered. The manifest declares the script
        // `readOnly` for its exact bytes.
        let panel = panel_with("local", false, None).await;
        panel.set_policy(LocalExecutionPolicy::Allow);
        panel.allow_first_use();
        let skill = add_script_skill(&panel, "email", "mail-read.sh", false, true, false, true);

        // Standard lets the read run even after external content; the same
        // run of an unmarked script reviews it under Auto.
        record_action(&panel, "mcp__srv__fetch", Some(Id::new()));
        assert!(matches!(
            panel.plan("run_skill_script", mail_read_arguments()),
            ApprovalPlan::Allow(_)
        ));

        // Auto review would raise a Review card for a mutation alone. The
        // declared read-only script is no mutation, so no card is made.
        set_mode(&panel, ApprovalMode::Auto);
        assert!(
            matches!(
                panel.plan("run_skill_script", mail_read_arguments()),
                ApprovalPlan::Allow(_)
            ),
            "external taint alone must not card a declared read-only script"
        );

        // A watcher Run nobody watches takes no machine policy shortcut. A
        // script the acting User never ran still owes its first-run
        // confirmation, whatever the manifest declares.
        {
            let mut state = panel.space.state.write().expect("the Space state");
            state.runs.get_mut(&panel.run.id).expect("the Run").origin =
                neha::record::RunOrigin::Automation;
        }
        let card = wait_card(panel.plan("run_skill_script", mail_read_arguments()));
        assert_eq!(card.reason, ApprovalReason::FirstScriptRun);
        assert!(
            !card.auto_review,
            "an unconfirmed script is a hard human boundary, not a review"
        );
        assert!(
            card.lasting_scope.is_none(),
            "an unattended Run offers no lasting scope"
        );

        // Once the User has run the script, the declared read-only proof keeps
        // its fixed observation call card-free where a mutation would ask.
        {
            let mut state = panel.space.state.write().expect("the Space state");
            state.insert_script_run((panel.bot.id, panel.acting, skill, "mail-read.sh".to_owned()));
        }
        assert!(
            matches!(
                panel.plan("run_skill_script", mail_read_arguments()),
                ApprovalPlan::Allow(_)
            ),
            "an unattended Run runs a confirmed declared read-only script without a card"
        );
    }

    #[tokio::test]
    async fn a_script_without_the_read_only_declaration_keeps_its_tainted_card() {
        use neha::record::ApprovalMode;

        // The same shape with `readOnly: false` is a mutation and keeps every
        // card it had: the change is scoped to the declaration alone.
        let panel = panel_with("local", false, None).await;
        panel.set_policy(LocalExecutionPolicy::Allow);
        panel.allow_first_use();
        add_script_skill(&panel, "email", "mail-read.sh", false, true, false, false);
        record_action(&panel, "mcp__srv__fetch", Some(Id::new()));
        set_mode(&panel, ApprovalMode::Auto);

        let card = wait_card(panel.plan("run_skill_script", mail_read_arguments()));
        assert_eq!(card.reason, ApprovalReason::Review);
        assert!(card.auto_review);
        assert!(card.review_only);
        assert!(card.lasting_scope.is_none());

        // An unattended Run mints a reviewer card for it too.
        {
            let mut state = panel.space.state.write().expect("the Space state");
            state.runs.get_mut(&panel.run.id).expect("the Run").origin =
                neha::record::RunOrigin::Automation;
        }
        let card = wait_card(panel.plan("run_skill_script", mail_read_arguments()));
        assert_eq!(card.reason, ApprovalReason::Review);
        assert!(card.auto_review);
    }

    #[tokio::test]
    async fn a_read_only_script_still_asks_when_its_manifest_forces_it() {
        use neha::record::ApprovalMode;

        for (always_ask, outgoing_draft) in [(true, false), (false, true)] {
            let panel = panel_with("local", false, None).await;
            panel.set_policy(LocalExecutionPolicy::Allow);
            panel.allow_first_use();
            add_script_skill(
                &panel,
                "email",
                "mail-read.sh",
                always_ask,
                true,
                outgoing_draft,
                true,
            );
            record_action(&panel, "mcp__srv__fetch", Some(Id::new()));
            // The draft gate needs values its declared fields can form; the
            // always-ask case carries the plain observation call.
            let arguments = if outgoing_draft {
                json!({
                    "skill": "email",
                    "script": "mail-read.sh",
                    "arguments": [
                        "--to", "ada@example.com", "--subject", "Hi", "--body", "Hello",
                    ],
                })
            } else {
                mail_read_arguments()
            };

            // The forced gate runs before every shortcut, so no mode and no
            // external taint may drop it.
            for mode in [
                ApprovalMode::Standard,
                ApprovalMode::Auto,
                ApprovalMode::NeverAsk,
            ] {
                set_mode(&panel, mode);
                let card = wait_card(panel.plan("run_skill_script", arguments.clone()));
                assert_eq!(card.reason, ApprovalReason::Rule);
                assert!(!card.auto_review);
                assert!(card.lasting_scope.is_none());
                assert_eq!(
                    card.outgoing_draft.is_some(),
                    outgoing_draft,
                    "an outgoing draft script carries its draft"
                );
            }
        }
    }

    #[tokio::test]
    async fn an_unknown_or_undeclared_script_is_still_a_mutation() {
        use neha::record::ApprovalMode;

        let panel = panel_with("local", false, None).await;
        panel.set_policy(LocalExecutionPolicy::Allow);
        panel.allow_first_use();
        let skill = add_script_skill(&panel, "email", "mail-read.sh", false, true, false, true);
        record_action(&panel, "mcp__srv__fetch", Some(Id::new()));
        set_mode(&panel, ApprovalMode::Auto);
        assert!(matches!(
            panel.plan("run_skill_script", mail_read_arguments()),
            ApprovalPlan::Allow(_)
        ));

        // The declaration covers this skill's script and no other name: an
        // unknown script name never becomes read-only by association.
        let mut other_name = mail_read_arguments();
        other_name["script"] = json!("mail-send.sh");
        let plan = panel.plan("run_skill_script", other_name);
        assert!(
            matches!(plan, ApprovalPlan::Refuse(_)),
            "an unknown script name never runs"
        );

        // A manifest that stops declaring `readOnly` tightens again on the
        // same installed bytes: the reviewer sees the call.
        {
            let mut state = panel.space.state.write().expect("the Space state");
            let script = state
                .skills
                .iter_mut()
                .find(|view| view.id == skill)
                .expect("the skill")
                .scripts
                .first_mut()
                .expect("the script");
            script.read_only = false;
        }
        let card = wait_card(panel.plan("run_skill_script", mail_read_arguments()));
        assert_eq!(card.reason, ApprovalReason::Review);
        assert!(card.auto_review);

        // An unknown skill is refused before any card.
        let mut unknown_skill = mail_read_arguments();
        unknown_skill["skill"] = json!("nosuch");
        assert!(matches!(
            panel.plan("run_skill_script", unknown_skill),
            ApprovalPlan::Refuse(_)
        ));
    }

    #[tokio::test]
    async fn a_read_only_script_never_relaxes_another_tools_taint_card() {
        use neha::record::ApprovalMode;

        let panel = panel_with("local", false, None).await;
        panel.set_policy(LocalExecutionPolicy::Allow);
        panel.allow_first_use();
        add_script_skill(&panel, "email", "mail-read.sh", false, true, false, true);
        record_action(&panel, "mcp__srv__fetch", Some(Id::new()));
        set_mode(&panel, ApprovalMode::Auto);

        // The read-only declaration covers its own script and nothing else:
        // another tool's tainted mutation still reaches the reviewer.
        for (tool, arguments) in [
            (
                "write_file",
                json!({"path": "notes.txt", "content": "from outside"}),
            ),
            ("shell", json!({"command": "rm -rf target"})),
            (
                "process_start",
                json!({"command": "cargo build", "wait_ms": 0}),
            ),
        ] {
            let card = wait_card(panel.plan(tool, arguments));
            assert_eq!(card.reason, ApprovalReason::Review, "{tool}");
            assert!(card.auto_review, "{tool}");
            assert!(card.review_only, "{tool}");
        }
        // A read-only pipeline keeps its own proof, unchanged.
        assert!(matches!(
            panel.plan("shell", json!({"command": "ls -la | head"})),
            ApprovalPlan::Allow(_)
        ));
    }

    #[tokio::test]
    async fn a_declared_read_only_script_keeps_every_other_boundary() {
        use neha::record::{ApprovalMode, RunOrigin};

        let panel = panel_with("local", false, None).await;
        panel.set_policy(LocalExecutionPolicy::AskEvery);
        panel.allow_first_use();
        let skill = add_script_skill(&panel, "email", "mail-read.sh", false, true, false, true);
        record_action(&panel, "mcp__srv__fetch", Some(Id::new()));

        // A script's first run is a hard human boundary that the declaration
        // does not skip: the cautious policy raises it before any card the
        // policy itself would make.
        let card = wait_card(panel.plan("run_skill_script", mail_read_arguments()));
        assert_eq!(card.reason, ApprovalReason::FirstScriptRun);
        assert!(!card.auto_review);

        // A user-written Ask rule still outranks the exemption.
        panel
            .space
            .state
            .write()
            .expect("the Space state")
            .rules
            .push(neha_record::state::RuleView {
                rule: Id::new(),
                bot: panel.bot.id,
                user: panel.bot.owner,
                effect: RuleEffect::Ask,
                tool: neha_loop::tools::RUN_SKILL_SCRIPT.to_owned(),
                command_prefix: None,
                path_prefix: None,
                server: None,
                skill: Some(skill),
                script: Some("mail-read.sh".to_owned()),
                screen: false,
                app_computer: None,
                computer: Some(panel.computer),
                seq: neha::seq::Seq::from_i64(2).unwrap(),
            });
        set_mode(&panel, ApprovalMode::Auto);
        let card = wait_card(panel.plan("run_skill_script", mail_read_arguments()));
        assert_eq!(card.reason, ApprovalReason::Rule);
        assert!(!card.auto_review, "an explicit Ask rule is human-only");

        // AskEvery without an Allow rule still asks after the script already
        // ran: the read-only proof is not a policy bypass.
        let asked = panel_with("local", false, None).await;
        asked.set_policy(LocalExecutionPolicy::AskEvery);
        asked.allow_first_use();
        let asked_skill =
            add_script_skill(&asked, "email", "mail-read.sh", false, true, false, true);
        asked
            .space
            .state
            .write()
            .expect("the Space state")
            .insert_script_run((
                asked.bot.id,
                asked.acting,
                asked_skill,
                "mail-read.sh".to_owned(),
            ));
        record_action(&asked, "mcp__srv__fetch", Some(Id::new()));
        set_mode(&asked, ApprovalMode::Auto);
        let card = wait_card(asked.plan("run_skill_script", mail_read_arguments()));
        assert_eq!(card.reason, ApprovalReason::Rule);
        assert!(card.auto_review);
        // A watched Run may offer a lasting scope; the card is what matters.

        // The User's own answer to that card — a lasting rule for this exact
        // skill and script — is what makes the same script silent again under
        // `Ask every time`, wherever the Run runs.
        asked
            .space
            .state
            .write()
            .expect("the Space state")
            .rules
            .push(neha_record::state::RuleView {
                rule: Id::new(),
                bot: asked.bot.id,
                user: asked.bot.owner,
                effect: RuleEffect::Allow,
                tool: neha_loop::tools::RUN_SKILL_SCRIPT.to_owned(),
                command_prefix: None,
                path_prefix: None,
                server: None,
                skill: Some(asked_skill),
                script: Some("mail-read.sh".to_owned()),
                screen: false,
                app_computer: None,
                computer: Some(asked.computer),
                seq: neha::seq::Seq::from_i64(3).unwrap(),
            });
        assert!(
            matches!(
                asked.plan("run_skill_script", mail_read_arguments()),
                ApprovalPlan::Allow(_)
            ),
            "an allow rule answers Ask every time for this exact script"
        );
        {
            let mut state = asked.space.state.write().expect("the Space state");
            state.runs.get_mut(&asked.run.id).expect("the Run").origin =
                neha::record::RunOrigin::Automation;
        }
        assert!(
            matches!(
                asked.plan("run_skill_script", mail_read_arguments()),
                ApprovalPlan::Allow(_)
            ),
            "the same rule keeps the script silent for an unattended Run"
        );
        let scheduled_with_rule = panel_with("local", false, None).await;
        make_owner_schedule(&scheduled_with_rule);
        scheduled_with_rule.set_policy(LocalExecutionPolicy::AskEvery);
        scheduled_with_rule.allow_first_use();
        let ruled_skill = add_script_skill(
            &scheduled_with_rule,
            "email",
            "mail-read.sh",
            false,
            true,
            false,
            true,
        );
        {
            let mut state = scheduled_with_rule
                .space
                .state
                .write()
                .expect("the Space state");
            state.insert_script_run((
                scheduled_with_rule.bot.id,
                scheduled_with_rule.acting,
                ruled_skill,
                "mail-read.sh".to_owned(),
            ));
            state.rules.push(neha_record::state::RuleView {
                rule: Id::new(),
                bot: scheduled_with_rule.bot.id,
                user: scheduled_with_rule.bot.owner,
                effect: RuleEffect::Allow,
                tool: neha_loop::tools::RUN_SKILL_SCRIPT.to_owned(),
                command_prefix: None,
                path_prefix: None,
                server: None,
                skill: Some(ruled_skill),
                script: Some("mail-read.sh".to_owned()),
                screen: false,
                app_computer: None,
                computer: Some(scheduled_with_rule.computer),
                seq: neha::seq::Seq::from_i64(3).unwrap(),
            });
        }
        set_mode(&scheduled_with_rule, ApprovalMode::Auto);
        assert!(
            matches!(
                scheduled_with_rule.plan("run_skill_script", mail_read_arguments()),
                ApprovalPlan::Allow(_)
            ),
            "a schedule under Auto review runs the ruled script without a card"
        );

        // A shared container keeps its boundary card even though the script
        // is read-only: only the taint dimension relaxed.
        let shared = panel_with("local", false, None).await;
        shared.set_policy(LocalExecutionPolicy::Allow);
        shared.allow_first_use();
        shared.move_to_group(Id::new(), Some(Id::new()), false);
        add_script_skill(&shared, "email", "mail-read.sh", false, true, false, true);
        let card = wait_card(shared.plan("run_skill_script", mail_read_arguments()));
        assert_eq!(card.reason, ApprovalReason::Review);
        assert!(card.lasting_scope.is_none());

        // A first use the owner must answer stays a human boundary, and a
        // first script run stays one under the cautious policy.
        let fresh = panel_with("local", false, None).await;
        add_script_skill(&fresh, "email", "mail-read.sh", false, true, false, true);
        let card = wait_card(fresh.plan("run_skill_script", mail_read_arguments()));
        assert_eq!(card.reason, ApprovalReason::FirstUseLocal);

        // An externally triggered Run never stores a lasting whole-machine
        // scope for a read-only script either; the exemption only skips the
        // taint review it would otherwise raise, so the script's own first-run
        // boundary still answers first.
        let unattended = panel_with("local", false, None).await;
        unattended.set_policy(LocalExecutionPolicy::Allow);
        unattended.allow_first_use();
        let unattended_skill = add_script_skill(
            &unattended,
            "email",
            "mail-read.sh",
            false,
            true,
            false,
            true,
        );
        {
            let mut state = unattended.space.state.write().expect("the Space state");
            state
                .runs
                .get_mut(&unattended.run.id)
                .expect("the Run")
                .origin = RunOrigin::Automation;
        }
        let card = wait_card(unattended.plan("run_skill_script", mail_read_arguments()));
        assert_eq!(card.reason, ApprovalReason::FirstScriptRun);
        assert!(!card.auto_review);
        assert!(card.lasting_scope.is_none());

        // Confirmed once by its acting User, the same observation call runs
        // without a card again.
        {
            let mut state = unattended.space.state.write().expect("the Space state");
            state.insert_script_run((
                unattended.bot.id,
                unattended.acting,
                unattended_skill,
                "mail-read.sh".to_owned(),
            ));
        }
        assert!(matches!(
            unattended.plan("run_skill_script", mail_read_arguments()),
            ApprovalPlan::Allow(_)
        ));
    }

    #[tokio::test]
    async fn an_unattended_run_asks_before_a_declared_read_only_script_under_ask_every() {
        use neha::record::{ApprovalMode, RunOrigin};

        let panel = panel_with("local", false, None).await;
        panel.set_policy(LocalExecutionPolicy::AskEvery);
        panel.allow_first_use();
        let skill = add_script_skill(&panel, "email", "mail-read.sh", false, true, false, true);
        record_action(&panel, "mcp__srv__fetch", Some(Id::new()));
        set_mode(&panel, ApprovalMode::Auto);
        {
            let mut state = panel.space.state.write().expect("the Space state");
            state.runs.get_mut(&panel.run.id).expect("the Run").origin = RunOrigin::Automation;
        }

        // The manifest's read-only declaration does not stand in for the
        // User's first-run consent, and external taint alone must not make
        // the unattended Run skip it as if the script were a read.
        let card = wait_card(panel.plan("run_skill_script", mail_read_arguments()));
        assert_eq!(card.reason, ApprovalReason::FirstScriptRun);
        assert!(!card.auto_review, "the first run is human-only");
        assert!(card.lasting_scope.is_none(), "unattended Runs never last");

        // Once the acting User has run the script, `Ask every time` still asks
        // before this execution: the read-only proof answers taint only, and
        // an unattended Run offers no lasting scope for the answer.
        {
            let mut state = panel.space.state.write().expect("the Space state");
            state.insert_script_run((panel.bot.id, panel.acting, skill, "mail-read.sh".to_owned()));
        }
        let card = wait_card(panel.plan("run_skill_script", mail_read_arguments()));
        assert_eq!(card.reason, ApprovalReason::Review);
        assert!(card.auto_review);
        assert!(card.lasting_scope.is_none());
    }

    #[tokio::test]
    async fn a_scheduled_auto_run_does_not_silently_run_a_declared_read_only_script() {
        use neha::record::ApprovalMode;

        let panel = panel_with("local", false, None).await;
        make_owner_schedule(&panel);
        panel.set_policy(LocalExecutionPolicy::AskEvery);
        panel.allow_first_use();
        let skill = add_script_skill(&panel, "email", "mail-read.sh", false, true, false, true);
        set_mode(&panel, ApprovalMode::Auto);

        // The owner's own Schedule may not hand the first run of a plugin
        // script to the reviewer: the User has never let this script run.
        let card = wait_card(panel.plan("run_skill_script", mail_read_arguments()));
        assert_eq!(card.reason, ApprovalReason::FirstScriptRun);
        assert!(!card.auto_review);
        assert!(
            matches!(card.lasting_scope, Some(ApprovalScope::Script { .. })),
            "a schedule offers the narrowed script scope, never whole-machine trust"
        );

        // An already confirmed script still follows the machine's `Ask every
        // time` policy, so Auto review judges the execution instead of the
        // read-only proof skipping it.
        {
            let mut state = panel.space.state.write().expect("the Space state");
            state.insert_script_run((panel.bot.id, panel.acting, skill, "mail-read.sh".to_owned()));
        }
        let card = wait_card(panel.plan("run_skill_script", mail_read_arguments()));
        assert_eq!(card.reason, ApprovalReason::Rule);
        assert!(card.auto_review);
    }

    #[tokio::test]
    async fn a_scheduled_run_still_asks_before_an_always_ask_script() {
        use neha::record::ApprovalMode;

        let panel = panel_with("local", false, None).await;
        make_owner_schedule(&panel);
        panel.allow_first_use();
        add_script_skill(&panel, "email", "mail-send.sh", true, false, false, false);
        let arguments = json!({
            "skill": "email",
            "script": "mail-send.sh",
            "arguments": ["--to", "ada@example.com"],
        });
        for policy in [
            LocalExecutionPolicy::Allow,
            LocalExecutionPolicy::AskFirst,
            LocalExecutionPolicy::AskEvery,
        ] {
            panel.set_policy(policy);
            for mode in [
                ApprovalMode::Standard,
                ApprovalMode::Auto,
                ApprovalMode::NeverAsk,
            ] {
                set_mode(&panel, mode);
                let card = wait_card(panel.plan("run_skill_script", arguments.clone()));
                assert_eq!(
                    card.reason,
                    ApprovalReason::Rule,
                    "{mode:?}/{policy:?}: an always-ask script must wait on a clean schedule"
                );
                assert!(!card.auto_review);
                assert!(card.lasting_scope.is_none());
            }
        }
    }

    #[tokio::test]
    async fn a_confirmed_declared_read_only_script_keeps_the_track_c_exemption() {
        use neha::record::{ApprovalMode, RunOrigin};

        // Track C's promise: on a `Run directly` machine, a script the acting
        // User already ran stays a card-free observation even after external
        // content, wherever the Run runs.
        let panel = panel_with("local", false, None).await;
        panel.set_policy(LocalExecutionPolicy::Allow);
        panel.allow_first_use();
        let skill = add_script_skill(&panel, "email", "mail-read.sh", false, true, false, true);
        {
            let mut state = panel.space.state.write().expect("the Space state");
            state.insert_script_run((panel.bot.id, panel.acting, skill, "mail-read.sh".to_owned()));
        }
        record_action(&panel, "mcp__srv__fetch", Some(Id::new()));
        set_mode(&panel, ApprovalMode::Auto);
        assert!(
            matches!(
                panel.plan("run_skill_script", mail_read_arguments()),
                ApprovalPlan::Allow(_)
            ),
            "external taint alone must not card a confirmed read-only script"
        );

        // A Watcher Run nobody watches keeps the same declared read-only
        // observation card-free.
        {
            let mut state = panel.space.state.write().expect("the Space state");
            state.runs.get_mut(&panel.run.id).expect("the Run").origin = RunOrigin::Automation;
        }
        assert!(
            matches!(
                panel.plan("run_skill_script", mail_read_arguments()),
                ApprovalPlan::Allow(_)
            ),
            "an unattended Run runs the confirmed read-only script without a card"
        );

        // The owner's clean scheduled Run under Auto review keeps it too:
        // the read-only proof skips the reviewer card the schedule's other
        // mutations get.
        let scheduled = panel_with("local", false, None).await;
        make_owner_schedule(&scheduled);
        scheduled.set_policy(LocalExecutionPolicy::Allow);
        scheduled.allow_first_use();
        let scheduled_skill = add_script_skill(
            &scheduled,
            "email",
            "mail-read.sh",
            false,
            true,
            false,
            true,
        );
        {
            let mut state = scheduled.space.state.write().expect("the Space state");
            state.insert_script_run((
                scheduled.bot.id,
                scheduled.acting,
                scheduled_skill,
                "mail-read.sh".to_owned(),
            ));
        }
        set_mode(&scheduled, ApprovalMode::Auto);
        assert!(
            matches!(
                scheduled.plan("run_skill_script", mail_read_arguments()),
                ApprovalPlan::Allow(_)
            ),
            "a clean schedule runs the confirmed read-only script without a card"
        );
    }

    #[tokio::test]
    async fn a_hosted_home_and_granted_local_share_one_clean_trust_boundary() {
        use neha::record::ApprovalMode;

        let panel = panel_with("hosted", false, None).await;
        let local = panel.grant_local("pluto", "/home/ada");
        {
            let mut state = panel.space.state.write().expect("the Space state");
            state.insert_first_use_allowed((panel.bot.id, panel.bot.owner, local));
            state
                .computers
                .get_mut(&local)
                .expect("the granted Laptop")
                .execution_policy = Some(LocalExecutionPolicy::AskFirst);
        }
        // A Hosted Home shell and file read are the Run's own work in the
        // Space, never external content for its granted Local Computer.
        record_action(&panel, "shell", None);
        record_action(&panel, "read_file", None);

        for mode in [
            ApprovalMode::Standard,
            ApprovalMode::NeverAsk,
            ApprovalMode::Auto,
        ] {
            set_mode(&panel, mode);
            for (tool, arguments) in [
                ("shell", json!({"command": "himalaya", "computer": local})),
                ("shell", json!({"command": "python3", "computer": local})),
                (
                    "write_file",
                    json!({"path": "notes.txt", "content": "done", "computer": local}),
                ),
                ("shell", json!({"command": "cargo test"})),
                (
                    "write_file",
                    json!({"path": "notes.txt", "content": "done"}),
                ),
            ] {
                assert!(
                    matches!(panel.plan(tool, arguments), ApprovalPlan::Allow(_)),
                    "{mode:?} must run the allowed granted Local {tool} without a card; \
                     Auto review therefore makes no reviewer call for a card that never waits"
                );
            }
        }
    }

    #[tokio::test]
    async fn a_saved_secret_fill_keeps_its_human_card_in_every_mode() {
        use neha::record::ApprovalMode;

        let panel = panel_with("local", false, None).await;
        panel.allow_first_use();
        {
            let mut state = panel.space.state.write().expect("the Space state");
            state.vault.push(neha_record::state::VaultView {
                entry: Id::new(),
                owner: panel.bot.owner,
                kind: neha::vault::VaultKind::Secret,
                name: "deploy-login".to_owned(),
                label: "Deploy".to_owned(),
                hint: "Deployment login".to_owned(),
                bots: neha::vault::VaultBots::All,
                template: None,
                schema: None,
                values: None,
                ephemeral_run: None,
                sealed: None,
                seq: neha::seq::Seq::from_i64(1).unwrap(),
            });
        }
        for mode in [
            ApprovalMode::Standard,
            ApprovalMode::Auto,
            ApprovalMode::NeverAsk,
        ] {
            set_mode(&panel, mode);
            let plan = panel.plan(
                "screen_act",
                json!({
                    "actions": [{"kind": "type_secret", "entry": "deploy-login"}],
                    "observe": false,
                }),
            );
            let ApprovalPlan::Wait(card) = plan else {
                panic!("{mode:?}: a saved secret blind-fill must always wait");
            };
            assert_eq!(card.reason, ApprovalReason::Review);
            assert!(
                !card.auto_review,
                "{mode:?}: no reviewer judges a secret fill"
            );
            assert!(!card.review_only);
            assert!(card.lasting_scope.is_none());
        }
    }

    /// Connects the panel's Local Home Computer with an app driver and missing
    /// accessibility permission, and enables the Local app-control flag.
    async fn app_permission_panel() -> (Panel, Arc<crate::computer_link::ComputerLink>) {
        let panel = panel_with("local", false, None).await;
        let (frames, _incoming) = tokio::sync::mpsc::channel(4);
        let link = panel.space.plane.links.connect_with_version(
            panel.computer,
            frames,
            crate::computer_link::AccessCapabilities::SUPPORTED,
            None,
            None,
            crate::computer_link::ScreenDeclaration {
                available: Some(true),
                local_viewing: true,
                local_control: true,
                apps: true,
                has_app_driver: true,
                permissions: vec![neha_computer::channel::PlatformPermission {
                    kind: "accessibility".to_owned(),
                    state: "denied".to_owned(),
                }],
                ..Default::default()
            },
            neha_computer::channel::CHANNEL_VERSION,
            None,
        );
        // These cases exercise the ComputerPermission boundary, not the new
        // per-application boundary. Give the fixture a resolved, authorized
        // application so the permission answer can resume without an
        // unrelated AppAccess card.
        panel.space.plane.links.record_app_windows(
            panel.computer,
            panel.bot.id,
            &json!([{
                "app": "WeChat",
                "window_id": "w1",
                "title": "Chat",
                "app_name": "WeChat",
                "bundle_id": "com.tencent.xinwechat",
                "canonical_app_id": "com.tencent.xinwechat",
            }])
            .to_string(),
        );
        panel.space.plane.links.record_app_observe(
            panel.computer,
            panel.bot.id,
            "app: WeChat (WeChat)  window: w1  snapshot: obs-1\n- @obs-1:e1 AXButton \"Send\"",
        );
        panel
            .space
            .state
            .write()
            .expect("the Space state")
            .insert_labs_override(
                (
                    neha::flags::LabsScope::User,
                    Some(panel.acting),
                    "local_app_control".to_owned(),
                ),
                neha_record::state::LabsOverrideRecord {
                    enabled: true,
                    updated_seq: 1,
                },
            );
        panel
            .space
            .state
            .write()
            .expect("the Space state")
            .computers
            .get_mut(&panel.computer)
            .expect("the Local Computer")
            .app_grants
            .push(neha_record::state::ComputerAppGrantView {
                app_id: "com.tencent.xinwechat".to_owned(),
                app_name: "WeChat".to_owned(),
                allow_foreground: false,
                granted_at: neha::time::Timestamp::UNIX_EPOCH,
            });
        (panel, link)
    }

    fn app_act_call(call_id: &str, arguments: serde_json::Value) -> neha_loop::RecordedCall {
        neha_loop::RecordedCall {
            call: call_id.to_owned(),
            tool: neha_loop::tools::APP_ACT.to_owned(),
            server: None,
            tool_name: None,
            arguments,
            refused: None,
        }
    }

    async fn approval_for_action(panel: &Panel, action: Id) -> neha_record::state::ApprovalView {
        panel
            .space
            .plane
            .store
            .reader()
            .approval_for_action(panel.run.id, action)
            .await
            .expect("the approval reads")
            .expect("an approval card was recorded")
    }

    async fn answer_allow(panel: &Panel, approval: Id, fingerprint: &str) {
        let mut owner = account(true);
        owner.id = panel.acting;
        crate::commands::approvals::approval_decide(
            &panel.space.context().approvals_env(),
            &owner,
            Id::new(),
            fingerprint.to_owned(),
            approval,
            true,
            false,
            None,
        )
        .await
        .expect("the approval answer records");
    }

    /// Allows the system-permission card and grants accessibility, returning
    /// the recorder ready for the resumed action's authorization.
    async fn answer_permission_and_grant(
        panel: &Panel,
        recorder: &mut neha_bot::run::journal::RunRecorder<'_, '_>,
        call: &neha_loop::RecordedCall,
        action: Id,
        link: &Arc<crate::computer_link::ComputerLink>,
        fingerprint: &str,
    ) -> neha_record::state::ApprovalView {
        use neha_loop::Recorder as _;

        assert!(matches!(
            recorder
                .approve(1, call, action, &[], false)
                .await
                .expect("the planner resolves"),
            neha_loop::Authorization::Wait(_)
        ));
        let approval = approval_for_action(panel, action).await;
        assert_eq!(approval.reason, ApprovalReason::ComputerPermission);
        answer_allow(panel, approval.approval, fingerprint).await;
        // The permission is still missing: replanning refuses instead of
        // dispatching.
        match recorder
            .authorized_action(action, call)
            .await
            .expect("the resumed authorization resolves")
        {
            neha_loop::Authorization::Refuse(message) => {
                assert!(message.contains("still not granted"), "{message}");
                assert!(message.contains("did not run"), "{message}");
            }
            other => panic!("a missing permission must not dispatch: {other:?}"),
        }
        panel.space.plane.links.update_permissions(
            link,
            vec![neha_computer::channel::PlatformPermission {
                kind: "accessibility".to_owned(),
                state: "granted".to_owned(),
            }],
            None,
        );
        approval
    }

    #[tokio::test]
    async fn a_computer_permission_allow_replans_and_keeps_an_explicit_ask_rule() {
        use neha_loop::Recorder as _;

        let (panel, link) = app_permission_panel().await;
        panel
            .space
            .state
            .write()
            .expect("the Space state")
            .rules
            .push(neha_record::state::RuleView {
                rule: Id::new(),
                bot: panel.bot.id,
                user: panel.acting,
                effect: RuleEffect::Ask,
                tool: neha_loop::tools::APP_ACT.to_owned(),
                command_prefix: None,
                path_prefix: None,
                server: None,
                skill: None,
                script: None,
                screen: false,
                app_computer: None,
                computer: Some(panel.computer),
                seq: neha::seq::Seq::from_i64(1).unwrap(),
            });
        let call = app_act_call(
            "app-ask",
            json!({"app": "WeChat", "actions": [{"kind": "click", "target": "@obs-1:e1"}]}),
        );
        let model = crate::commands::bot_ports::BareModelClient(
            neha_model_client::ModelClient::new(crate::config::SecurityPolicy::default()).unwrap(),
        );
        let mut recorder = super::super::test_support::vault_recorder(
            &panel.space,
            &model,
            (panel.acting, panel.bot.id, panel.bot.chat, panel.run.id),
            vec![call.clone()],
        );
        let action = Id::new();
        answer_permission_and_grant(
            &panel,
            &mut recorder,
            &call,
            action,
            &link,
            "allow-permission-ask",
        )
        .await;

        // Permission is granted, but the explicit Ask rule still needs its
        // confirmation: the resumed action refuses and asks the Model to retry.
        match recorder
            .authorized_action(action, &call)
            .await
            .expect("the resumed authorization resolves")
        {
            neha_loop::Authorization::Refuse(message) => {
                assert!(
                    message.contains("still needs the user's confirmation"),
                    "{message}"
                );
                assert!(message.contains("Call the same tool again"), "{message}");
            }
            other => panic!("an explicit Ask rule must not be bypassed: {other:?}"),
        }

        // The retried call shows the Ask confirmation card; its answer allows
        // the action.
        let retry_action = Id::new();
        assert!(matches!(
            recorder
                .approve(1, &call, retry_action, &[], false)
                .await
                .expect("the planner resolves"),
            neha_loop::Authorization::Wait(_)
        ));
        let retry = approval_for_action(&panel, retry_action).await;
        assert_eq!(retry.reason, ApprovalReason::Rule);
        answer_allow(&panel, retry.approval, "allow-ask").await;
        assert!(matches!(
            recorder
                .authorized_action(retry_action, &call)
                .await
                .expect("the answered Ask resumes"),
            neha_loop::Authorization::Allow(_)
        ));
    }

    #[tokio::test]
    async fn a_computer_permission_allow_resumes_when_no_other_gate_applies() {
        use neha_loop::Recorder as _;

        let (panel, link) = app_permission_panel().await;
        panel.set_policy(LocalExecutionPolicy::Allow);
        panel.allow_first_use();
        let call = app_act_call(
            "app-allow",
            json!({"app": "WeChat", "actions": [{"kind": "click", "target": "@obs-1:e1"}]}),
        );
        let model = crate::commands::bot_ports::BareModelClient(
            neha_model_client::ModelClient::new(crate::config::SecurityPolicy::default()).unwrap(),
        );
        let mut recorder = super::super::test_support::vault_recorder(
            &panel.space,
            &model,
            (panel.acting, panel.bot.id, panel.bot.chat, panel.run.id),
            vec![call.clone()],
        );
        let action = Id::new();
        let approval = answer_permission_and_grant(
            &panel,
            &mut recorder,
            &call,
            action,
            &link,
            "allow-permission-resume",
        )
        .await;

        // Permission is granted and no other gate applies: the replan allows
        // the waiting call on the Computer the card named.
        match recorder
            .authorized_action(action, &call)
            .await
            .expect("the resumed authorization resolves")
        {
            neha_loop::Authorization::Allow(dispatched) => {
                assert_eq!(
                    dispatched.computer.unwrap_or(panel.computer),
                    approval.computer
                );
            }
            other => panic!("a granted permission with no other gate must resume: {other:?}"),
        }
    }

    #[tokio::test]
    async fn a_computer_permission_allow_replans_and_keeps_a_saved_vault_blind_fill() {
        use neha_loop::Recorder as _;

        let (panel, link) = app_permission_panel().await;
        let entry = Id::new();
        let sealed = Id::new();
        let ciphertext = panel
            .space
            .plane
            .secrets
            .seal_vault_value(entry, panel.acting, sealed, "hunter2")
            .expect("the test secret seals");
        panel
            .space
            .record(
                Id::new(),
                "app-permission-user",
                vec![EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(panel.acting),
                    json!({"display_name": "Ada", "is_admin": true}),
                )],
                json!({}),
            )
            .await;
        panel
            .space
            .record_with_vault(
                Id::new(),
                "saved-deploy-secret",
                vec![
                    EventDraft::new(
                        EventKind::VaultSaved,
                        Author::User(panel.acting),
                        json!({
                            "entry": entry,
                            "owner": panel.acting,
                            "kind": "secret",
                            "name": "deploy-login",
                            "label": "Deploy",
                            "hint": "Deployment login",
                            "bots": "all",
                            "request": null,
                            "replaced": null,
                            "sealed": sealed,
                        }),
                    )
                    .acting(panel.acting),
                ],
                json!({}),
                vec![neha_record_sql::store::VaultValueWrite::Upsert {
                    entry,
                    owner: panel.acting,
                    sealed,
                    ciphertext,
                }],
            )
            .await;
        let call = app_act_call(
            "app-secret",
            json!({
                "app": "WeChat",
                "actions": [{
                    "kind": "type_secret",
                    "target": "@obs-1:e1",
                    "entry": "deploy-login"
                }]
            }),
        );
        let model = crate::commands::bot_ports::BareModelClient(
            neha_model_client::ModelClient::new(crate::config::SecurityPolicy::default()).unwrap(),
        );
        let mut recorder = super::super::test_support::vault_recorder(
            &panel.space,
            &model,
            (panel.acting, panel.bot.id, panel.bot.chat, panel.run.id),
            vec![call.clone()],
        );
        let action = Id::new();
        answer_permission_and_grant(
            &panel,
            &mut recorder,
            &call,
            action,
            &link,
            "allow-permission-secret",
        )
        .await;

        // Permission is granted, but the saved Vault blind fill is still a
        // hard one-time confirmation: the resumed action refuses and asks the
        // Model to retry.
        match recorder
            .authorized_action(action, &call)
            .await
            .expect("the resumed authorization resolves")
        {
            neha_loop::Authorization::Refuse(message) => {
                assert!(
                    message.contains("still needs the user's confirmation"),
                    "{message}"
                );
                assert!(message.contains("Call the same tool again"), "{message}");
            }
            other => panic!("a saved Vault blind fill must not be bypassed: {other:?}"),
        }

        // The retried call shows the one-time confirmation card; its answer
        // allows the action.
        let retry_action = Id::new();
        assert!(matches!(
            recorder
                .approve(1, &call, retry_action, &[], false)
                .await
                .expect("the planner resolves"),
            neha_loop::Authorization::Wait(_)
        ));
        let retry = approval_for_action(&panel, retry_action).await;
        assert_eq!(retry.reason, ApprovalReason::Review);
        answer_allow(&panel, retry.approval, "allow-secret").await;
        assert!(matches!(
            recorder
                .authorized_action(retry_action, &call)
                .await
                .expect("the answered confirmation resumes"),
            neha_loop::Authorization::Allow(_)
        ));
    }

    #[tokio::test]
    async fn a_computer_permission_allow_never_targets_another_computer_after_a_home_move() {
        use neha_loop::Recorder as _;

        let (panel, _link) = app_permission_panel().await;
        let call = app_act_call(
            "app-moved",
            json!({"app": "WeChat", "actions": [{"kind": "click", "target": "@obs-1:e1"}]}),
        );
        let model = crate::commands::bot_ports::BareModelClient(
            neha_model_client::ModelClient::new(crate::config::SecurityPolicy::default()).unwrap(),
        );
        let mut recorder = super::super::test_support::vault_recorder(
            &panel.space,
            &model,
            (panel.acting, panel.bot.id, panel.bot.chat, panel.run.id),
            vec![call.clone()],
        );
        let action = Id::new();
        assert!(matches!(
            recorder
                .approve(1, &call, action, &[], false)
                .await
                .expect("the planner resolves"),
            neha_loop::Authorization::Wait(_)
        ));
        let approval = approval_for_action(&panel, action).await;
        assert_eq!(approval.reason, ApprovalReason::ComputerPermission);
        answer_allow(&panel, approval.approval, "allow-permission-moved").await;

        // Move the Bot's Home to another Local Computer while keeping the old
        // Computer granted, so the existing grant revalidation passes and the
        // replan is what names the new target.
        let other = Id::new();
        let mut view = neha_record::entities::recorded_computer(
            other,
            panel.acting,
            "local".to_owned(),
            "/srv-other".to_owned(),
            "New Box".to_owned(),
            ComputerSharing::Shared,
            false,
            None,
            None,
            None,
        )
        .expect("a local Computer view");
        view.execution_policy = Some(LocalExecutionPolicy::Allow);
        view.app_grants
            .push(neha_record::state::ComputerAppGrantView {
                app_id: "com.tencent.xinwechat".to_owned(),
                app_name: "WeChat".to_owned(),
                allow_foreground: false,
                granted_at: neha::time::Timestamp::UNIX_EPOCH,
            });
        {
            let mut state = panel.space.state.write().expect("the Space state");
            state.computers.insert(other, view);
            state.computer_order.push(other);
            state.insert_computer_grant((panel.computer, panel.bot.id));
            let run = state.runs.get_mut(&panel.run.id).expect("the Run");
            run.computer = None;
            state.bots.get_mut(&panel.bot.id).expect("the Bot").computer = other;
        }
        let (frames, _incoming) = tokio::sync::mpsc::channel(4);
        let other_link = panel.space.plane.links.connect_with_version(
            other,
            frames,
            crate::computer_link::AccessCapabilities::SUPPORTED,
            None,
            None,
            crate::computer_link::ScreenDeclaration {
                available: Some(true),
                local_viewing: true,
                local_control: true,
                apps: true,
                has_app_driver: true,
                permissions: vec![neha_computer::channel::PlatformPermission {
                    kind: "accessibility".to_owned(),
                    state: "denied".to_owned(),
                }],
                ..Default::default()
            },
            neha_computer::channel::CHANNEL_VERSION,
            None,
        );
        panel.space.plane.links.record_app_windows(
            other,
            panel.bot.id,
            &json!([{
                "app": "WeChat",
                "window_id": "w1",
                "title": "Chat",
                "app_name": "WeChat",
                "bundle_id": "com.tencent.xinwechat",
                "canonical_app_id": "com.tencent.xinwechat",
            }])
            .to_string(),
        );
        panel.space.plane.links.record_app_observe(
            other,
            panel.bot.id,
            "app: WeChat (WeChat)  window: w1  snapshot: obs-1\n- @obs-1:e1 AXButton \"Send\"",
        );
        // Replanning names the new Home Computer: the old permission answer
        // never authorizes it, whether the replan waits or allows.
        match recorder
            .authorized_action(action, &call)
            .await
            .expect("the resumed authorization resolves")
        {
            neha_loop::Authorization::Refuse(message) => {
                assert!(
                    message.contains("no longer the action's target"),
                    "{message}"
                );
            }
            other => panic!("a moved Home must not reuse the old permission answer: {other:?}"),
        }
        panel.space.plane.links.update_permissions(
            &other_link,
            vec![neha_computer::channel::PlatformPermission {
                kind: "accessibility".to_owned(),
                state: "granted".to_owned(),
            }],
            None,
        );
        match recorder
            .authorized_action(action, &call)
            .await
            .expect("the resumed authorization resolves")
        {
            neha_loop::Authorization::Refuse(message) => {
                assert!(
                    message.contains("no longer the action's target"),
                    "{message}"
                );
            }
            other => panic!("an Allow for another Home must not dispatch: {other:?}"),
        }
    }

    /// Records one finished browser observation the Run made on its Home Computer.
    fn record_browser_observation(panel: &Panel, tool: &str, output: &str) {
        let mut state = panel.space.state.write().expect("the Space state");
        state
            .runs
            .get_mut(&panel.run.id)
            .expect("the Run")
            .actions
            .push(neha_record::state::ActionView {
                id: Id::new(),
                step: 1,
                tool: tool.to_owned(),
                arguments: json!({}),
                server: None,
                computer: None,
                skill: None,
                script: None,
                script_sha256: None,
                finished: true,
                status: neha::record::ActionStatus::Succeeded,
                output: output.to_owned(),
                shell: None,
                truncated: false,
                omitted_bytes: 0,
                error: None,
                image: None,
                refused_reason: None,
                refused_computer: None,
            });
    }

    /// Adds one Vault entry owned by the panel's owner and available to its Bot.
    fn push_vault_entry(
        panel: &Panel,
        name: &str,
        template: Option<neha::vault::VaultTemplate>,
        ephemeral: bool,
    ) {
        let mut state = panel.space.state.write().expect("the Space state");
        let seq = neha::seq::Seq::from_i64((state.vault.len() + 1) as i64).unwrap();
        state.vault.push(neha_record::state::VaultView {
            entry: Id::new(),
            owner: panel.bot.owner,
            kind: neha::vault::VaultKind::Secret,
            name: name.to_owned(),
            label: name.to_owned(),
            hint: String::new(),
            bots: neha::vault::VaultBots::All,
            template,
            schema: None,
            values: None,
            ephemeral_run: ephemeral.then_some(panel.run.id),
            sealed: Some(Id::new()),
            seq,
        });
    }

    #[tokio::test]
    async fn http_secret_fills_force_one_time_approval_and_refuse_cards() {
        use neha::record::ApprovalMode;
        use neha::vault::VaultTemplate;

        let panel = panel_with("hosted", false, None).await;
        push_vault_entry(&panel, "new-login", Some(VaultTemplate::Login), true);
        push_vault_entry(&panel, "saved-login", Some(VaultTemplate::Login), false);
        push_vault_entry(&panel, "new-card", Some(VaultTemplate::Card), true);
        push_vault_entry(&panel, "saved-card", Some(VaultTemplate::Card), false);
        record_browser_observation(
            &panel,
            neha::tool::BROWSER_SNAPSHOT,
            "URL: http://127.0.0.1:8080/login\nTitle: Login",
        );
        let browser_fill = |entry: &str, field: &str| {
            json!({"actions": [{
                "kind": "fill_secret",
                "target": "@e1",
                "entry": entry,
                "field": field
            }]})
        };
        let screen_fill = |entry: &str, field: &str| {
            json!({
                "actions": [{
                    "kind": "type_secret",
                    "entry": entry,
                    "field": field
                }],
                "observe": false
            })
        };

        for mode in [
            ApprovalMode::Standard,
            ApprovalMode::Auto,
            ApprovalMode::NeverAsk,
        ] {
            set_mode(&panel, mode);
            // A card on HTTP is refused outright, without a card, even in
            // Minimal prompts and when just submitted in this Run.
            for (tool, arguments) in [
                ("browser_act", browser_fill("new-card", "card_number")),
                ("browser_act", browser_fill("saved-card", "card_number")),
                ("screen_act", screen_fill("saved-card", "card_number")),
            ] {
                match panel.plan(tool, arguments) {
                    ApprovalPlan::Refuse(reason) => assert_eq!(
                        reason,
                        neha_bot::run::journal::PAYMENT_CARD_HTTP_REFUSAL,
                        "{mode:?} {tool}"
                    ),
                    _ => panic!("{mode:?} {tool}: expected HTTP card refusal"),
                }
            }
            // Every non-card fill on HTTP forces a one-time human card with the
            // exact origin, regardless of same-Run authorization or mode.
            for (tool, arguments) in [
                ("browser_act", browser_fill("new-login", "password")),
                ("browser_act", browser_fill("saved-login", "password")),
                ("screen_act", screen_fill("new-login", "password")),
                ("screen_act", screen_fill("saved-login", "password")),
            ] {
                let ApprovalPlan::Wait(card) = panel.plan(tool, arguments) else {
                    panic!("{mode:?} {tool}: HTTP secret fill must wait for the User");
                };
                assert_eq!(card.reason, ApprovalReason::Review, "{mode:?} {tool}");
                assert_eq!(
                    card.http_fill_origin.as_deref(),
                    Some("http://127.0.0.1:8080"),
                    "{mode:?} {tool}"
                );
                assert!(card.lasting_scope.is_none(), "{mode:?} {tool}");
                assert!(!card.auto_review, "{mode:?} {tool}");
                assert!(!card.review_only, "{mode:?} {tool}");
            }
        }

        // An HTTPS observation keeps the existing behavior for both cards and
        // non-card entries, with no HTTP origin attached.
        record_browser_observation(
            &panel,
            neha::tool::BROWSER_NAVIGATE,
            "URL: https://example.com/login\nTitle: Login",
        );
        set_mode(&panel, ApprovalMode::NeverAsk);
        assert!(matches!(
            panel.plan("browser_act", browser_fill("new-login", "password")),
            ApprovalPlan::Allow(_)
        ));
        let ApprovalPlan::Wait(card) =
            panel.plan("browser_act", browser_fill("saved-login", "password"))
        else {
            panic!("a saved entry on HTTPS still asks once");
        };
        assert_eq!(card.reason, ApprovalReason::Review);
        assert_eq!(card.http_fill_origin, None);
        assert!(card.lasting_scope.is_none());
        let ApprovalPlan::Wait(card) =
            panel.plan("browser_act", browser_fill("new-card", "card_number"))
        else {
            panic!("a payment card on HTTPS still asks once");
        };
        assert_eq!(card.reason, ApprovalReason::Review);
        assert_eq!(card.http_fill_origin, None);
        assert!(!card.auto_review);

        // A denied HTTP fill cannot be retried in the same Run.
        let denied_arguments = browser_fill("saved-login", "password");
        panel
            .space
            .state
            .write()
            .expect("the Space state")
            .run_denied_calls
            .entry(panel.run.id)
            .or_default()
            .push(neha_record::state::DeniedCallKey {
                tool: "browser_act".to_owned(),
                server: None,
                arguments: denied_arguments.clone(),
            });
        match panel.plan("browser_act", denied_arguments) {
            ApprovalPlan::Refuse(reason) => assert!(
                reason.contains("already tried this action and the user denied it"),
                "{reason}"
            ),
            _ => panic!("a denied HTTP fill must not ask again"),
        }
    }
}

mod resolution {
    use std::sync::Arc;

    use neha::id::Id;
    use neha::record::{ApprovalMode, Author, EventDraft, EventKind};
    use neha::surface::ModelOverrides;
    use serde_json::json;

    use crate::commands::bot_ports::ReviewSource;
    use crate::commands::fixtures::TestSpace;
    use crate::config::ApprovalsConfig;
    use crate::seam::{BoxFuture, DelegatedModels, DeploymentModelCatalog, DeploymentModelRuntime};
    use neha::usage::ProviderScope;
    use neha_bot::run::auto_review::{
        ApprovalGate, ReviewModelSource, ReviewResolution, effective_gate,
    };
    use neha_record::state::{ModelView, ProviderView};

    fn provider(id: Id, owner: Option<Id>) -> ProviderView {
        let scope = if owner.is_some() {
            ProviderScope::Personal
        } else {
            ProviderScope::Space
        };
        serde_json::from_value(json!({
            "id": id,
            "protocol": "chat_completions",
            "base_url": "http://127.0.0.1:9/v1",
            "enabled": true,
            "owner": owner,
            "scope": scope,
        }))
        .expect("a Provider view")
    }

    fn model(
        id: Id,
        provider: Id,
        name: &str,
        scope: ProviderScope,
        is_default: bool,
    ) -> ModelView {
        serde_json::from_value(json!({
            "id": id,
            "provider": provider,
            "name": name,
            "context_limit": 1_000,
            "max_output": 100,
            "reads_images": false,
            "thinks": false,
            "tools": true,
            "scope": scope,
            "is_default": is_default,
        }))
        .expect("a Model view")
    }

    async fn seed_users(space: &TestSpace, users: &[(Id, bool)]) {
        let drafts = users
            .iter()
            .enumerate()
            .map(|(index, (id, is_admin))| {
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(*id),
                    json!({
                        "display_name": format!("User {index}"),
                        "is_admin": *is_admin,
                    }),
                )
            })
            .collect();
        space
            .record(Id::new(), "resolution-users", drafts, json!({}))
            .await;
    }

    fn install(space: &TestSpace, provider: ProviderView, models: Vec<ModelView>) {
        let mut state = space.plane.state.write().unwrap();
        let id = provider.id;
        state.providers.insert(id, provider);
        for model in models {
            state.models.insert(model.id, model);
        }
    }

    async fn key(space: &TestSpace, provider: Id, value: &str) {
        space
            .plane
            .secrets
            .store_provider_key(provider, value)
            .await
            .unwrap();
    }

    async fn resolve(
        space: &TestSpace,
        approvals: &ApprovalsConfig,
        acting: Id,
        deployment: Option<(Id, &Arc<dyn DelegatedModels>)>,
    ) -> ReviewResolution {
        ReviewSource {
            state: &space.plane.state,
            approvals,
            secrets: &space.plane.secrets,
            store: space.plane.store.as_ref(),
            identity: &space.plane.identity,
            deployment,
            catalog: Some(space.plane.catalog.as_ref()),
        }
        .resolve(acting)
        .await
    }

    #[tokio::test]
    async fn priority_prefers_space_then_config_then_default() {
        let space = TestSpace::open().await;
        let owner = Id::new();
        seed_users(&space, &[(owner, true)]).await;
        let provider_id = Id::new();
        let alpha = Id::new();
        let beta = Id::new();
        install(
            &space,
            provider(provider_id, None),
            vec![
                model(alpha, provider_id, "alpha", ProviderScope::Space, true),
                model(beta, provider_id, "beta", ProviderScope::Space, false),
            ],
        );
        key(&space, provider_id, "sk-space").await;

        let mut approvals = ApprovalsConfig {
            review_model: Some("beta".to_owned()),
            ..ApprovalsConfig::default()
        };
        let chosen = resolve(&space, &approvals, owner, None).await;
        assert_eq!(
            chosen.effective.as_ref().map(|m| (m.id, m.source)),
            Some((beta, ReviewModelSource::Config))
        );
        let target = chosen.target.expect("the config Model is callable");
        assert_eq!(target.source, ReviewModelSource::Config);
        assert_eq!(target.api_key, "sk-space");

        // The Space's explicit choice wins over the deployment config.
        space.plane.state.write().unwrap().review_model = Some(alpha);
        let chosen = resolve(&space, &approvals, owner, None).await;
        assert_eq!(
            chosen.effective.as_ref().map(|m| (m.id, m.source)),
            Some((alpha, ReviewModelSource::Space))
        );
        assert_eq!(
            chosen.target.expect("the Space Model is callable").model.id,
            alpha
        );

        // A config that no longer resolves falls through to the Space default.
        space.plane.state.write().unwrap().review_model = None;
        approvals.review_model = Some("gone".to_owned());
        let chosen = resolve(&space, &approvals, owner, None).await;
        assert_eq!(
            chosen.effective.as_ref().map(|m| (m.id, m.source)),
            Some((alpha, ReviewModelSource::Default))
        );
        assert_eq!(chosen.configured, None);

        // The config names a Model by id as well as by name.
        approvals.review_model = Some(beta.to_string());
        let chosen = resolve(&space, &approvals, owner, None).await;
        assert_eq!(
            chosen.effective.as_ref().map(|m| (m.id, m.source)),
            Some((beta, ReviewModelSource::Config))
        );
    }

    #[tokio::test]
    async fn a_paused_or_non_tool_configured_model_falls_through_to_the_default() {
        let space = TestSpace::open().await;
        let owner = Id::new();
        seed_users(&space, &[(owner, true)]).await;
        let default_provider = Id::new();
        let other_provider = Id::new();
        let alpha = Id::new();
        let beta = Id::new();
        install(
            &space,
            provider(default_provider, None),
            vec![model(
                alpha,
                default_provider,
                "alpha",
                ProviderScope::Space,
                true,
            )],
        );
        install(
            &space,
            provider(other_provider, None),
            vec![model(
                beta,
                other_provider,
                "beta",
                ProviderScope::Space,
                false,
            )],
        );
        key(&space, default_provider, "sk-default").await;
        key(&space, other_provider, "sk-other").await;
        let mut approvals = ApprovalsConfig {
            review_model: Some("beta".to_owned()),
            ..ApprovalsConfig::default()
        };

        // A paused Provider skips its Model and keeps reporting the choice.
        space.plane.state.write().unwrap().review_model = Some(beta);
        {
            let mut state = space.plane.state.write().unwrap();
            state.providers.get_mut(&other_provider).unwrap().enabled = Some(false);
        }
        let chosen = resolve(&space, &approvals, owner, None).await;
        assert_eq!(chosen.configured, Some(beta));
        assert_eq!(
            chosen.effective.as_ref().map(|m| (m.id, m.source)),
            Some((alpha, ReviewModelSource::Default))
        );
        assert_eq!(
            chosen.target.expect("the default is callable").model.id,
            alpha
        );

        // A paused Model skips too.
        {
            let mut state = space.plane.state.write().unwrap();
            state.providers.get_mut(&other_provider).unwrap().enabled = Some(true);
            state.models.get_mut(&beta).unwrap().overrides = Some(ModelOverrides {
                enabled: Some(false),
                ..ModelOverrides::default()
            });
        }
        let chosen = resolve(&space, &approvals, owner, None).await;
        assert_eq!(
            chosen.effective.as_ref().map(|m| (m.id, m.source)),
            Some((alpha, ReviewModelSource::Default))
        );

        // A Model that cannot call tools is not a review candidate.
        {
            let mut state = space.plane.state.write().unwrap();
            let beta_view = state.models.get_mut(&beta).unwrap();
            beta_view.overrides = None;
            beta_view.tools = false;
            state.review_model = None;
        }
        let chosen = resolve(&space, &approvals, owner, None).await;
        assert_eq!(
            chosen.effective.as_ref().map(|m| (m.id, m.source)),
            Some((alpha, ReviewModelSource::Default))
        );
        approvals.review_model = None;
        let chosen = resolve(&space, &approvals, owner, None).await;
        assert_eq!(
            chosen.effective.as_ref().map(|m| (m.id, m.source)),
            Some((alpha, ReviewModelSource::Default))
        );

        // A dangling recorded id is still reported as configured and skipped.
        let dangling = Id::new();
        space.plane.state.write().unwrap().review_model = Some(dangling);
        let chosen = resolve(&space, &approvals, owner, None).await;
        assert_eq!(chosen.configured, Some(dangling));
        assert_eq!(
            chosen.effective.as_ref().map(|m| (m.id, m.source)),
            Some((alpha, ReviewModelSource::Default))
        );
    }

    #[tokio::test]
    async fn personal_fallback_uses_only_the_acting_users_own_model() {
        let space = TestSpace::open().await;
        let owner = Id::new();
        let member = Id::new();
        seed_users(&space, &[(owner, true), (member, false)]).await;
        let personal_provider = Id::new();
        let personal_model = Id::new();
        install(
            &space,
            provider(personal_provider, Some(member)),
            vec![model(
                personal_model,
                personal_provider,
                "mine",
                ProviderScope::Personal,
                false,
            )],
        );
        key(&space, personal_provider, "sk-member").await;
        let approvals = ApprovalsConfig::default();

        // The owner has no Personal Model, so the member's key is never used.
        let chosen = resolve(&space, &approvals, owner, None).await;
        assert!(chosen.effective.is_none());
        assert!(chosen.target.is_none());

        let chosen = resolve(&space, &approvals, member, None).await;
        let effective = chosen.effective.expect("the member's own Model");
        assert_eq!(
            (effective.id, effective.source),
            (personal_model, ReviewModelSource::Personal)
        );
        let target = chosen.target.expect("the member's own key is callable");
        assert_eq!(target.source, ReviewModelSource::Personal);
        assert_eq!(target.api_key, "sk-member");

        {
            let mut state = space.plane.state.write().unwrap();
            state.approval_modes.insert(owner, ApprovalMode::Auto);
            state.approval_modes.insert(member, ApprovalMode::Auto);
        }
        assert!(matches!(
            effective_gate(Some(space.deps()), owner).await,
            ApprovalGate::AutoUnavailable
        ));
        let ApprovalGate::Auto(target) = effective_gate(Some(space.deps()), member).await else {
            panic!("the member's own Personal Model reviews their Run");
        };
        assert_eq!(target.source, ReviewModelSource::Personal);
        assert_eq!(target.api_key, "sk-member");

        // A paused Personal Provider or a Space that disabled Personal
        // Providers offers no fallback.
        space
            .plane
            .state
            .write()
            .unwrap()
            .providers
            .get_mut(&personal_provider)
            .unwrap()
            .enabled = Some(false);
        assert!(
            resolve(&space, &approvals, member, None)
                .await
                .target
                .is_none()
        );
        {
            let mut state = space.plane.state.write().unwrap();
            state.providers.get_mut(&personal_provider).unwrap().enabled = None;
            state.allow_personal_providers_setting = Some(false);
        }
        assert!(
            resolve(&space, &approvals, member, None)
                .await
                .target
                .is_none()
        );
    }

    struct DeploymentStub {
        catalog: DeploymentModelCatalog,
        runtime: Option<DeploymentModelRuntime>,
    }

    impl DelegatedModels for DeploymentStub {
        fn catalog(
            &self,
            _space_id: Id,
            _subject: Option<String>,
        ) -> BoxFuture<'_, Result<DeploymentModelCatalog, String>> {
            let catalog = self.catalog.clone();
            Box::pin(async move { Ok(catalog) })
        }

        fn resolve_runtime(
            &self,
            _space_id: Id,
            model_id: Id,
        ) -> BoxFuture<'_, Result<Option<DeploymentModelRuntime>, String>> {
            let runtime = self
                .runtime
                .clone()
                .filter(|runtime| runtime.model.id == model_id);
            Box::pin(async move { Ok(runtime) })
        }

        fn account_credit(
            &self,
            _space_id: Id,
            _subject: Option<String>,
        ) -> BoxFuture<'_, Result<Option<neha::surface::AccountCreditSummary>, String>> {
            Box::pin(async { Ok(None) })
        }

        fn record_debit(
            &self,
            _debit: crate::seam::DeploymentUsageDebit,
        ) -> BoxFuture<'_, Result<(), String>> {
            Box::pin(async { Ok(()) })
        }
    }

    #[tokio::test]
    async fn a_deployment_model_reviews_through_its_runtime_key() {
        let space = TestSpace::open().await;
        let owner = Id::new();
        seed_users(&space, &[(owner, true)]).await;
        let dep_provider = Id::new();
        let dep_model = Id::new();
        let mut provider_view = provider(dep_provider, None);
        provider_view.scope = ProviderScope::Deployment;
        let mut model_view = model(
            dep_model,
            dep_provider,
            "deployment-review",
            ProviderScope::Deployment,
            false,
        );
        model_view.is_default = false;
        let runtime = DeploymentModelRuntime {
            provider: provider_view.clone(),
            model: model_view.clone(),
            api_key: "sk-deployment".to_owned(),
        };
        let catalog = DeploymentModelCatalog {
            providers: vec![provider_view.clone()],
            models: vec![model_view],
            default_model_id: Some(dep_model),
            funded: true,
            ever_funded: true,

            web_search: Default::default(),
        };
        let delegated: Arc<dyn DelegatedModels> = Arc::new(DeploymentStub {
            catalog: catalog.clone(),
            runtime: Some(runtime),
        });
        let space_id: Id = space.plane.space_id.parse().unwrap();
        let approvals = ApprovalsConfig::default();

        // With no Space default, the funded Deployment default is the
        // reviewer, and its key comes from the runtime seam, never Secrets.
        let chosen = resolve(&space, &approvals, owner, Some((space_id, &delegated))).await;
        assert_eq!(
            chosen.effective.as_ref().map(|m| (m.id, m.source)),
            Some((dep_model, ReviewModelSource::Default))
        );
        let target = chosen.target.expect("the Deployment runtime is callable");
        assert_eq!(target.api_key, "sk-deployment");
        assert!(
            space
                .plane
                .secrets
                .provider_key(dep_provider)
                .await
                .is_err(),
            "a Deployment key is never read from Space secrets"
        );

        // The Space's explicit choice may name the Deployment Model too.
        space.plane.state.write().unwrap().review_model = Some(dep_model);
        let chosen = resolve(&space, &approvals, owner, Some((space_id, &delegated))).await;
        assert_eq!(
            chosen.effective.as_ref().map(|m| (m.id, m.source)),
            Some((dep_model, ReviewModelSource::Space))
        );
        assert_eq!(
            chosen
                .target
                .expect("the Deployment runtime is callable")
                .api_key,
            "sk-deployment"
        );

        // An unfunded Deployment default is not a reviewer.
        space.plane.state.write().unwrap().review_model = None;
        let unfunded: Arc<dyn DelegatedModels> = Arc::new(DeploymentStub {
            catalog: DeploymentModelCatalog {
                funded: false,
                ..catalog
            },
            runtime: None,
        });
        let chosen = resolve(&space, &approvals, owner, Some((space_id, &unfunded))).await;
        assert!(chosen.effective.is_none());
        assert!(chosen.target.is_none());
    }

    #[tokio::test]
    async fn a_no_tools_space_default_falls_through_to_the_deployment_default() {
        let space = TestSpace::open().await;
        let owner = Id::new();
        seed_users(&space, &[(owner, true)]).await;
        let local_provider = Id::new();
        let local_model = Id::new();
        install(
            &space,
            provider(local_provider, None),
            vec![model(
                local_model,
                local_provider,
                "local",
                ProviderScope::Space,
                true,
            )],
        );
        key(&space, local_provider, "sk-local").await;
        // A default Model that cannot call tools is no reviewer, so the
        // resolution continues to the Deployment layer rather than stopping.
        space
            .plane
            .state
            .write()
            .unwrap()
            .models
            .get_mut(&local_model)
            .unwrap()
            .tools = false;

        let dep_provider = Id::new();
        let dep_model = Id::new();
        let mut provider_view = provider(dep_provider, None);
        provider_view.scope = ProviderScope::Deployment;
        let mut model_view = model(
            dep_model,
            dep_provider,
            "deployment-review",
            ProviderScope::Deployment,
            false,
        );
        model_view.is_default = false;
        let delegated: Arc<dyn DelegatedModels> = Arc::new(DeploymentStub {
            catalog: DeploymentModelCatalog {
                providers: vec![provider_view],
                models: vec![model_view],
                default_model_id: Some(dep_model),
                funded: true,
                ever_funded: true,

                web_search: Default::default(),
            },
            runtime: None,
        });
        let space_id: Id = space.plane.space_id.parse().unwrap();
        let chosen = resolve(
            &space,
            &ApprovalsConfig::default(),
            owner,
            Some((space_id, &delegated)),
        )
        .await;
        assert_eq!(
            chosen.effective.as_ref().map(|m| (m.id, m.source)),
            Some((dep_model, ReviewModelSource::Default))
        );
    }
}

mod taint {
    use neha::id::Id;
    use neha_record::state::taint::{
        run_external_tainted, run_external_tainted_with, run_tainted, run_tainted_with,
    };
    use serde_json::json;

    /// Appends one finished `space_read_context` Action to a recorded Run.
    async fn record_context_read(
        space: &crate::commands::fixtures::TestSpace,
        (bot, acting, run): (Id, Id, Id),
        action: Id,
        arguments: serde_json::Value,
        status: &str,
    ) {
        let started = neha::record::EventDraft::new(
            neha::record::EventKind::ActionStarted,
            neha::record::Author::Bot(bot),
            json!({
                "run": run,
                "step": 1,
                "action": action,
                "tool": neha_loop::tools::SPACE_READ_CONTEXT,
                "arguments": arguments,
            }),
        )
        .acting(acting);
        let finished = neha::record::EventDraft::new(
            neha::record::EventKind::ActionFinished,
            neha::record::Author::Bot(bot),
            json!({
                "run": run,
                "step": 1,
                "action": action,
                "tool": neha_loop::tools::SPACE_READ_CONTEXT,
                "status": status,
                "output": "{\"board\":\"b\"}",
                "error": (status == "failed").then_some("no such Page"),
            }),
        )
        .acting(acting);
        space
            .plane
            .store
            .append(neha_record::store::AppendRequest::new(
                Id::new(),
                format!("context-read-{action}"),
                vec![started, finished],
            ))
            .await
            .unwrap();
    }

    /// Replays the whole record into a fresh projection and asks its taint.
    async fn replayed_taint(space: &crate::commands::fixtures::TestSpace, run: Id) -> bool {
        let mut replayed = neha_record::state::ReplayState::default();
        space
            .plane
            .store
            .backend()
            .replay(&mut replayed)
            .await
            .unwrap();
        run_tainted_with(&space.plane.store.reader(), &replayed, run).await
    }

    /// The prior turn is known from Hot but has no projected row. Without the
    /// completeness check the empty query would read as clean; the scan must
    /// fail closed because the record cannot prove which turns left Hot.
    #[tokio::test]
    async fn a_missing_prior_turn_row_fails_closed() {
        let space = crate::commands::fixtures::TestSpace::open().await;
        let subagent = neha::id::Id::new();
        let mut prior = crate::commands::fixtures::run_view(None);
        prior.chat = neha::id::Id::new();
        prior.bot = neha::id::Id::new();
        prior.acting = neha::id::Id::new();
        prior.subagent = Some(subagent);
        prior.status = neha::record::RunStatus::Succeeded;
        prior.result = Some("the earlier turn answered".to_owned());
        prior.tainted = Some(false);
        let mut current = prior.clone();
        current.id = neha::id::Id::new();
        current.seq = neha::seq::Seq::from_i64(2).unwrap();
        current.status = neha::record::RunStatus::Running;
        current.result = None;
        current.input = Some("explain".to_owned());
        current.tainted = None;
        let prior_id = prior.id;
        {
            let mut state = space.state.write().unwrap();
            state.runs.insert(prior_id, prior);
            state.runs.insert(current.id, current.clone());
        }
        assert!(
            run_tainted(space.plane.store.as_ref(), &space.state, current.id).await,
            "a known prior turn missing from the record fails closed"
        );
    }

    #[tokio::test]
    async fn a_tainted_parent_propagates_taint_to_spawned_and_continued_subagents() {
        let space = crate::commands::fixtures::TestSpace::open().await;
        let (owner, computer, bot, chat, message) = (
            neha::id::Id::new(),
            neha::id::Id::new(),
            neha::id::Id::new(),
            neha::id::Id::new(),
            neha::id::Id::new(),
        );
        let (clean_parent, tainted_parent, subagent, turn1, turn2) = (
            neha::id::Id::new(),
            neha::id::Id::new(),
            neha::id::Id::new(),
            neha::id::Id::new(),
            neha::id::Id::new(),
        );
        let setup = vec![
            neha::record::EventDraft::new(
                neha::record::EventKind::UserJoined,
                neha::record::Author::User(owner),
                json!({"display_name": "Ada", "is_admin": true}),
            ),
            neha::record::EventDraft::new(
                neha::record::EventKind::ComputerCreated,
                neha::record::Author::User(owner),
                json!({
                    "computer": computer, "owner": owner, "kind": "hosted",
                    "workspace": "/tmp/workspace",
                }),
            ),
            neha::record::EventDraft::new(
                neha::record::EventKind::BotCreated,
                neha::record::Author::User(owner),
                json!({
                    "bot": bot, "owner": owner, "name": "Scout",
                    "computer": computer, "chat": chat,
                }),
            ),
            neha::record::EventDraft::new(
                neha::record::EventKind::ChatCreated,
                neha::record::Author::User(owner),
                json!({"chat": chat, "owner": owner, "bot": bot}),
            ),
            neha::record::EventDraft::new(
                neha::record::EventKind::MessageAdded,
                neha::record::Author::User(owner),
                json!({"message": message, "chat": chat, "text": "check"}),
            ),
            // Clean parent spawns turn1 and finishes clean.
            neha::record::EventDraft::new(
                neha::record::EventKind::RunQueued,
                neha::record::Author::Bot(bot),
                json!({
                    "run": clean_parent, "chat": chat, "bot": bot,
                    "command": clean_parent, "message": message,
                }),
            )
            .acting(owner),
            neha::record::EventDraft::new(
                neha::record::EventKind::RunStarted,
                neha::record::Author::Bot(bot),
                json!({
                    "run": clean_parent, "chat": chat, "bot": bot,
                    "command": clean_parent, "message": message,
                }),
            )
            .acting(owner),
            neha::record::EventDraft::new(
                neha::record::EventKind::RunQueued,
                neha::record::Author::Bot(bot),
                json!({
                    "run": turn1, "chat": chat, "bot": bot,
                    "command": turn1, "message": message,
                    "origin": "subagent", "subagent": subagent,
                    "subagent_title": "Research", "subagent_parent": clean_parent,
                    "input": "check status",
                }),
            )
            .acting(owner),
            neha::record::EventDraft::new(
                neha::record::EventKind::RunStarted,
                neha::record::Author::Bot(bot),
                json!({
                    "run": turn1, "chat": chat, "bot": bot,
                    "command": turn1, "message": message, "subagent": subagent,
                }),
            )
            .acting(owner),
        ];
        space
            .plane
            .store
            .append(neha_record::store::AppendRequest::new(
                neha::id::Id::new(),
                "taint-setup".to_owned(),
                setup,
            ))
            .await
            .unwrap();
        space
            .plane
            .state
            .write()
            .unwrap()
            .prior_trace_taint_resolved
            .insert(clean_parent);
        assert!(
            !run_tainted(space.plane.store.as_ref(), &space.state, turn1).await,
            "a Subagent spawned by a clean live parent stays clean"
        );

        // Finish clean_parent and turn1 cleanly, then start a tainted parent
        // that continues the same Subagent via subagent_send (turn2).
        let action_id = neha::id::Id::new();
        space
            .plane
            .store
            .append(neha_record::store::AppendRequest::new(
                neha::id::Id::new(),
                "taint-continue".to_owned(),
                vec![
                    neha::record::EventDraft::new(
                        neha::record::EventKind::RunFinished,
                        neha::record::Author::Bot(bot),
                        json!({"run": clean_parent, "status": "succeeded", "tainted": false}),
                    )
                    .acting(owner),
                    neha::record::EventDraft::new(
                        neha::record::EventKind::RunFinished,
                        neha::record::Author::Bot(bot),
                        json!({"run": turn1, "status": "succeeded", "tainted": false}),
                    )
                    .acting(owner),
                    neha::record::EventDraft::new(
                        neha::record::EventKind::RunQueued,
                        neha::record::Author::Bot(bot),
                        json!({
                            "run": tainted_parent, "chat": chat, "bot": bot,
                            "command": tainted_parent, "message": message,
                        }),
                    )
                    .acting(owner),
                    neha::record::EventDraft::new(
                        neha::record::EventKind::RunStarted,
                        neha::record::Author::Bot(bot),
                        json!({
                            "run": tainted_parent, "chat": chat, "bot": bot,
                            "command": tainted_parent, "message": message,
                        }),
                    )
                    .acting(owner),
                    neha::record::EventDraft::new(
                        neha::record::EventKind::ActionStarted,
                        neha::record::Author::Bot(bot),
                        json!({
                            "run": tainted_parent, "step": 1, "action": action_id,
                            "tool": "shell", "arguments": {"command": "cat /tmp/untrusted"},
                        }),
                    )
                    .acting(owner),
                    neha::record::EventDraft::new(
                        neha::record::EventKind::ActionFinished,
                        neha::record::Author::Bot(bot),
                        json!({
                            "run": tainted_parent, "step": 1, "action": action_id,
                            "tool": "shell", "status": "succeeded", "output": "untrusted",
                        }),
                    )
                    .acting(owner),
                    neha::record::EventDraft::new(
                        neha::record::EventKind::RunQueued,
                        neha::record::Author::Bot(bot),
                        json!({
                            "run": turn2, "chat": chat, "bot": bot,
                            "command": turn2, "message": message,
                            "origin": "subagent", "subagent": subagent,
                            "subagent_title": "Research", "subagent_parent": tainted_parent,
                            "input": "act on untrusted output",
                        }),
                    )
                    .acting(owner),
                    neha::record::EventDraft::new(
                        neha::record::EventKind::RunStarted,
                        neha::record::Author::Bot(bot),
                        json!({
                            "run": turn2, "chat": chat, "bot": bot,
                            "command": turn2, "message": message, "subagent": subagent,
                        }),
                    )
                    .acting(owner),
                ],
            ))
            .await
            .unwrap();
        assert!(
            run_tainted(space.plane.store.as_ref(), &space.state, turn2).await,
            "a Subagent continued by a live tainted parent starts tainted"
        );

        // Even after tainted_parent finishes and is evicted from Hot state,
        // cold replay through runs still marks turn2 tainted.
        space
            .plane
            .store
            .append(neha_record::store::AppendRequest::new(
                neha::id::Id::new(),
                "taint-finish-parent".to_owned(),
                vec![
                    neha::record::EventDraft::new(
                        neha::record::EventKind::RunFinished,
                        neha::record::Author::Bot(bot),
                        json!({"run": tainted_parent, "status": "succeeded", "tainted": true}),
                    )
                    .acting(owner),
                ],
            ))
            .await
            .unwrap();
        {
            let mut state = space.state.write().unwrap();
            state.runs.remove(&tainted_parent);
            state.runs.remove(&turn1);
        }
        assert!(
            run_tainted(space.plane.store.as_ref(), &space.state, turn2).await,
            "removing the tainted parent from Hot must not launder the child Subagent"
        );
    }

    /// A successful `space_read_context` Page read is external text, so a
    /// restart must replay the taint. A Thread read and a refused Page read
    /// stay clean.
    #[tokio::test]
    async fn a_library_page_read_taints_a_replayed_run() {
        use crate::commands::fixtures::TestSpace;

        let space = TestSpace::open().await;
        let (owner, computer, bot, chat, message, run) = (
            Id::new(),
            Id::new(),
            Id::new(),
            Id::new(),
            Id::new(),
            Id::new(),
        );
        let setup = vec![
            neha::record::EventDraft::new(
                neha::record::EventKind::UserJoined,
                neha::record::Author::User(owner),
                json!({"display_name": "Ada", "is_admin": true}),
            ),
            neha::record::EventDraft::new(
                neha::record::EventKind::ComputerCreated,
                neha::record::Author::User(owner),
                json!({
                    "computer": computer,
                    "owner": owner,
                    "kind": "hosted",
                    "workspace": "/tmp/workspace",
                }),
            ),
            neha::record::EventDraft::new(
                neha::record::EventKind::BotCreated,
                neha::record::Author::User(owner),
                json!({
                    "bot": bot,
                    "owner": owner,
                    "name": "Scout",
                    "computer": computer,
                    "chat": chat,
                }),
            ),
            neha::record::EventDraft::new(
                neha::record::EventKind::ChatCreated,
                neha::record::Author::User(owner),
                json!({"chat": chat, "owner": owner, "bot": bot}),
            ),
            neha::record::EventDraft::new(
                neha::record::EventKind::MessageAdded,
                neha::record::Author::User(owner),
                json!({"message": message, "chat": chat, "text": "read the page"}),
            ),
            neha::record::EventDraft::new(
                neha::record::EventKind::RunQueued,
                neha::record::Author::Bot(bot),
                json!({
                    "run": run,
                    "chat": chat,
                    "bot": bot,
                    "command": run,
                    "message": message,
                }),
            )
            .acting(owner),
            neha::record::EventDraft::new(
                neha::record::EventKind::RunStarted,
                neha::record::Author::Bot(bot),
                json!({
                    "run": run,
                    "chat": chat,
                    "bot": bot,
                    "command": run,
                    "message": message,
                }),
            )
            .acting(owner),
        ];
        space
            .plane
            .store
            .append(neha_record::store::AppendRequest::new(
                Id::new(),
                "page-taint-setup".to_owned(),
                setup,
            ))
            .await
            .unwrap();
        let recorded = (bot, owner, run);
        assert!(
            !replayed_taint(&space, run).await,
            "a fresh Run starts clean"
        );

        record_context_read(
            &space,
            recorded,
            Id::new(),
            json!({"board": Id::new(), "thread": Id::new()}),
            "succeeded",
        )
        .await;
        assert!(
            !replayed_taint(&space, run).await,
            "a Task Thread read is Space-internal text"
        );

        record_context_read(
            &space,
            recorded,
            Id::new(),
            json!({"board": Id::new(), "page": Id::new()}),
            "failed",
        )
        .await;
        assert!(
            !replayed_taint(&space, run).await,
            "a refused or missing Page carries no external body"
        );

        record_context_read(
            &space,
            recorded,
            Id::new(),
            json!({"board": Id::new(), "page": Id::new()}),
            "succeeded",
        )
        .await;
        assert!(
            replayed_taint(&space, run).await,
            "a Page body the Run did not write marks a replayed Run tainted"
        );
    }

    /// A new child or parent projection carries the external level; a legacy
    /// end without the field fails closed to external even after it leaves
    /// Hot, and a clean external child stays clean when read cold.
    #[tokio::test]
    async fn subagent_external_levels_replay_and_legacy_ends_fail_closed() {
        use neha::record::{Author, EventDraft, EventKind};
        use neha_record::store::AppendRequest;

        let space = crate::commands::fixtures::TestSpace::open().await;
        let (owner, computer, bot, chat, message) =
            (Id::new(), Id::new(), Id::new(), Id::new(), Id::new());
        let mut events: Vec<EventDraft> = Vec::new();
        let user = |kind: EventKind, data: serde_json::Value| {
            EventDraft::new(kind, Author::User(owner), data)
        };
        events.push(user(
            EventKind::UserJoined,
            json!({"display_name": "Ada", "is_admin": true}),
        ));
        events.push(user(
            EventKind::ComputerCreated,
            json!({
                "computer": computer, "owner": owner, "kind": "hosted",
                "workspace": "/tmp/workspace",
            }),
        ));
        events.push(user(
            EventKind::BotCreated,
            json!({
                "bot": bot, "owner": owner, "name": "Scout",
                "computer": computer, "chat": chat,
            }),
        ));
        events.push(user(
            EventKind::ChatCreated,
            json!({"chat": chat, "owner": owner, "bot": bot}),
        ));
        events.push(user(
            EventKind::MessageAdded,
            json!({"message": message, "chat": chat, "text": "check"}),
        ));
        let mut push = |kind: EventKind, data: serde_json::Value| {
            events.push(EventDraft::new(kind, Author::Bot(bot), data).acting(owner));
        };
        let start_run = |push: &mut dyn FnMut(EventKind, serde_json::Value), run: Id| {
            push(
                EventKind::RunQueued,
                json!({
                    "run": run, "chat": chat, "bot": bot,
                    "command": run, "message": message,
                }),
            );
            push(
                EventKind::RunStarted,
                json!({
                    "run": run, "chat": chat, "bot": bot,
                    "command": run, "message": message,
                }),
            );
        };
        let start_subagent = |push: &mut dyn FnMut(EventKind, serde_json::Value),
                              child: Id,
                              subagent: Id,
                              parent: Id| {
            push(
                EventKind::RunQueued,
                json!({
                    "run": child, "chat": chat, "bot": bot,
                    "command": child, "message": message,
                    "origin": "subagent", "subagent": subagent,
                    "subagent_title": "Research", "subagent_parent": parent,
                    "input": "check status",
                }),
            );
            push(
                EventKind::RunStarted,
                json!({
                    "run": child, "chat": chat, "bot": bot,
                    "command": child, "message": message, "subagent": subagent,
                }),
            );
        };
        // Parent A read only its own Computer: aggregate taint, no external.
        let (own_parent, own_child) = (Id::new(), Id::new());
        start_run(&mut push, own_parent);
        push(
            EventKind::RunFinished,
            json!({
                "run": own_parent, "status": "succeeded",
                "tainted": true, "external_taint": false,
            }),
        );
        start_subagent(&mut push, own_child, Id::new(), own_parent);
        // Parent B is a legacy clean end without the external field.
        let (legacy_parent, legacy_child) = (Id::new(), Id::new());
        start_run(&mut push, legacy_parent);
        push(
            EventKind::RunFinished,
            json!({"run": legacy_parent, "status": "succeeded", "tainted": false}),
        );
        start_subagent(&mut push, legacy_child, Id::new(), legacy_parent);
        // A new child with external=false, and a legacy child without the
        // external field, each delivered to a live receiver Run.
        let (clean_child, legacy_delivered, clean_receiver, legacy_receiver) =
            (Id::new(), Id::new(), Id::new(), Id::new());
        let finish_child = |push: &mut dyn FnMut(EventKind, serde_json::Value),
                            child: Id,
                            subagent: Id,
                            end: serde_json::Value| {
            push(
                EventKind::RunQueued,
                json!({
                    "run": child, "chat": chat, "bot": bot,
                    "command": child, "message": message,
                    "origin": "subagent", "subagent": subagent,
                    "subagent_title": "Research", "subagent_parent": legacy_parent,
                    "input": "check status",
                }),
            );
            push(
                EventKind::RunStarted,
                json!({
                    "run": child, "chat": chat, "bot": bot,
                    "command": child, "message": message, "subagent": subagent,
                }),
            );
            let mut end = end;
            end["run"] = json!(child);
            push(EventKind::RunFinished, end);
        };
        finish_child(
            &mut push,
            clean_child,
            Id::new(),
            json!({"status": "succeeded", "tainted": true, "external_taint": false}),
        );
        finish_child(
            &mut push,
            legacy_delivered,
            Id::new(),
            json!({"status": "succeeded", "tainted": false}),
        );
        for (receiver, child) in [
            (clean_receiver, clean_child),
            (legacy_receiver, legacy_delivered),
        ] {
            start_run(&mut push, receiver);
            push(
                EventKind::RunReply,
                json!({
                    "run": receiver, "step": 1, "content": "the child answered",
                    "calls": [], "consumed_deliveries": [child],
                }),
            );
        }
        drop(push);
        space
            .plane
            .store
            .append(AppendRequest::new(
                Id::new(),
                "pr4-external-setup".to_owned(),
                events,
            ))
            .await
            .unwrap();

        // New own-read parent: aggregate taint is inherited, external is not.
        assert!(
            run_tainted(space.plane.store.as_ref(), &space.state, own_child).await,
            "an own-read parent still taints its child at the aggregate level"
        );
        assert!(
            !run_external_tainted(space.plane.store.as_ref(), &space.state, own_child).await,
            "an own-read parent leaves its child clean on the external level"
        );
        assert!(
            run_external_tainted(space.plane.store.as_ref(), &space.state, legacy_child).await,
            "a legacy parent end fails closed to external for its child"
        );
        assert!(
            !run_external_tainted(space.plane.store.as_ref(), &space.state, clean_receiver).await,
            "a clean external child delivery carries no external taint"
        );
        assert!(
            run_external_tainted(space.plane.store.as_ref(), &space.state, legacy_receiver).await,
            "a legacy child delivery fails closed to external"
        );

        // Evict the parents and the children from Hot: the projection row
        // still carries the recorded external level, and the legacy rows
        // keep failing closed.
        {
            let mut state = space.state.write().unwrap();
            for run in [own_parent, legacy_parent, clean_child, legacy_delivered] {
                state.runs.remove(&run);
            }
        }
        assert!(
            !run_external_tainted(space.plane.store.as_ref(), &space.state, own_child).await,
            "an own-read parent row stays external-clean after eviction"
        );
        assert!(
            run_external_tainted(space.plane.store.as_ref(), &space.state, legacy_child).await,
            "a legacy parent row fails closed after it leaves Hot"
        );
        assert!(
            !run_external_tainted(space.plane.store.as_ref(), &space.state, clean_receiver).await,
            "a clean external child row stays clean when read cold"
        );
        assert!(
            run_external_tainted(space.plane.store.as_ref(), &space.state, legacy_receiver).await,
            "a legacy child row fails closed when read cold"
        );
        let clean_row = space
            .plane
            .store
            .reader()
            .run_by_id(clean_child)
            .await
            .unwrap()
            .expect("the clean child keeps its projection row");
        assert_eq!(clean_row.tainted, Some(true));
        assert_eq!(clean_row.external_taint, Some(false));
        let legacy_row = space
            .plane
            .store
            .reader()
            .run_by_id(legacy_delivered)
            .await
            .unwrap()
            .expect("the legacy child keeps its projection row");
        assert_eq!(legacy_row.external_taint, None);

        // Replaying the events into a fresh State reproduces both levels.
        let mut replayed = neha_record::state::ReplayState::default();
        space
            .plane
            .store
            .backend()
            .replay(&mut replayed)
            .await
            .unwrap();
        assert!(
            !run_external_tainted_with(&space.plane.store.reader(), &replayed, own_child).await
        );
        assert!(
            run_external_tainted_with(&space.plane.store.reader(), &replayed, legacy_child).await
        );
    }

    #[tokio::test]
    async fn prior_trace_taint_survives_self_compaction_and_restart() {
        use crate::commands::fixtures::TestSpace;
        use neha::record::{Author, EventDraft, EventKind};

        let space = TestSpace::open().await;
        let owner = Id::new();
        let computer = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        let first_message = Id::new();
        let second_message = Id::new();
        let first_reply = Id::new();
        let prior_run = Id::new();
        let current_run = Id::new();
        let action = Id::new();
        space
            .record(
                Id::new(),
                "b1-compaction-setup",
                vec![
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(owner),
                        json!({"display_name": "Ada", "is_admin": true}),
                    ),
                    EventDraft::new(
                        EventKind::ComputerCreated,
                        Author::User(owner),
                        json!({
                            "computer": computer,
                            "owner": owner,
                            "kind": "hosted",
                            "workspace": "/tmp/ws",
                        }),
                    ),
                    EventDraft::new(
                        EventKind::BotCreated,
                        Author::User(owner),
                        json!({
                            "bot": bot,
                            "owner": owner,
                            "name": "Scout",
                            "computer": computer,
                            "chat": chat,
                        }),
                    ),
                    EventDraft::new(
                        EventKind::ChatCreated,
                        Author::User(owner),
                        json!({"chat": chat, "owner": owner, "bot": bot}),
                    ),
                    EventDraft::new(
                        EventKind::MessageAdded,
                        Author::User(owner),
                        json!({"message": first_message, "chat": chat, "text": "first"}),
                    ),
                ],
                json!({}),
            )
            .await;
        space
            .record(
                Id::new(),
                "b1-compaction-prior",
                vec![
                    EventDraft::new(
                        EventKind::RunQueued,
                        Author::Bot(bot),
                        json!({
                            "run": prior_run,
                            "chat": chat,
                            "bot": bot,
                            "command": Id::new(),
                            "message": first_message,
                        }),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::RunStarted,
                        Author::Bot(bot),
                        json!({
                            "run": prior_run,
                            "chat": chat,
                            "bot": bot,
                            "command": Id::new(),
                            "message": first_message,
                        }),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::ActionStarted,
                        Author::Bot(bot),
                        json!({
                            "run": prior_run,
                            "step": 1,
                            "action": action,
                            "tool": "web_fetch",
                            "arguments": {"url": "https://example.invalid/page"},
                        }),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::ActionFinished,
                        Author::Bot(bot),
                        json!({
                            "run": prior_run,
                            "step": 1,
                            "action": action,
                            "tool": "web_fetch",
                            "status": "succeeded",
                            "output": "external page text",
                        }),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::MessageAdded,
                        Author::Bot(bot),
                        json!({
                            "message": first_reply,
                            "chat": chat,
                            "run": prior_run,
                            "text": "first done",
                        }),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::RunFinished,
                        Author::Bot(bot),
                        json!({
                            "run": prior_run,
                            "status": "succeeded",
                            "reply": first_reply,
                            "usage": null,
                            "error": null,
                            "tainted": true,
                            "external_taint": true,
                        }),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::MessageAdded,
                        Author::User(owner),
                        json!({"message": second_message, "chat": chat, "text": "second"}),
                    ),
                ],
                json!({}),
            )
            .await;
        space
            .record(
                Id::new(),
                "b1-compaction-current",
                vec![
                    EventDraft::new(
                        EventKind::RunQueued,
                        Author::Bot(bot),
                        json!({
                            "run": current_run,
                            "chat": chat,
                            "bot": bot,
                            "command": Id::new(),
                            "message": second_message,
                        }),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::RunStarted,
                        Author::Bot(bot),
                        json!({
                            "run": current_run,
                            "chat": chat,
                            "bot": bot,
                            "command": Id::new(),
                            "message": second_message,
                        }),
                    )
                    .acting(owner),
                ],
                json!({}),
            )
            .await;

        let snapshot = {
            let (snapshot, _guard) = neha_bot::run::load_history_snapshot(
                space.plane.store.as_ref(),
                &space.state,
                current_run,
            )
            .await
            .expect("the pre-compaction snapshot loads");
            snapshot
        };
        let traces =
            neha_bot::run::load_prior_tool_traces(space.plane.store.backend(), &snapshot).await;
        assert_eq!(
            traces.iter().map(|trace| trace.run.id).collect::<Vec<_>>(),
            vec![prior_run],
            "the current Run inherits the dirty prior trace"
        );
        let inherited = neha_bot::run::prior_trace_taint(&traces);
        assert!(inherited.tainted && inherited.external);
        neha_bot::run::inherit_run_taint(&space.state, current_run, inherited);
        assert_eq!(
            space.state.read().unwrap().runs[&current_run].external_taint,
            Some(true)
        );

        let first_reply_seq = space
            .plane
            .store
            .reader()
            .message_by_id(first_reply)
            .await
            .unwrap()
            .expect("the prior reply Message")
            .seq;
        space
            .record(
                Id::new(),
                "b1-compaction-self",
                vec![
                    EventDraft::new(
                        EventKind::ChatCompacted,
                        Author::Bot(bot),
                        json!({
                            "chat": chat,
                            "bot": bot,
                            "up_to_seq": first_reply_seq,
                            "summary": "the prior trace is now summarized",
                        }),
                    )
                    .acting(owner),
                ],
                json!({}),
            )
            .await;
        let after = {
            let (snapshot, _guard) = neha_bot::run::load_history_snapshot(
                space.plane.store.as_ref(),
                &space.state,
                current_run,
            )
            .await
            .expect("the post-compaction snapshot loads");
            snapshot
        };
        assert!(
            neha_bot::run::load_prior_tool_traces(space.plane.store.backend(), &after)
                .await
                .is_empty(),
            "the Run's own compaction hides the prior trace from prompt replay"
        );

        // Simulate a restart: replay the record into a fresh projection. The
        // inherited Hot flag is gone, and only the record remains.
        let mut replayed = neha_record::state::ReplayState::default();
        space
            .plane
            .store
            .backend()
            .replay(&mut replayed)
            .await
            .unwrap();
        assert_eq!(
            replayed.runs[&current_run].external_taint, None,
            "the volatile inherited flag does not survive the restart"
        );
        let taint = neha_record::state::taint::run_taint_with(
            &space.plane.store.reader(),
            &replayed,
            current_run,
        )
        .await;
        assert!(
            taint.tainted && taint.external,
            "the restarted Run still derives the dirty prior trace across its own compaction"
        );

        // The live path re-derives and caches the answer, keeping the silent
        // note flush closed.
        *space.state.write().unwrap() = replayed.hot;
        let taint = neha_bot::run::auto_review::run_taint(
            space.plane.store.as_ref(),
            &space.state,
            current_run,
        )
        .await;
        assert!(taint.tainted && taint.external);
        let run = space.state.read().unwrap().runs[&current_run].clone();
        let allow_note_flush = !taint.tainted
            && neha_bot::memory::run_may_mutate_memory(run.origin, run.origin_attended);
        assert!(
            !allow_note_flush,
            "the silent note flush stays closed after restart and self-compaction"
        );
        assert!(
            space
                .state
                .read()
                .unwrap()
                .prior_trace_taint_resolved
                .contains(&current_run),
            "the derived answer is cached in Hot state"
        );
    }

    #[tokio::test]
    async fn inherited_taint_survives_waiting_restart_for_approval_and_end() {
        use crate::commands::fixtures::TestSpace;
        use neha::record::{Author, EventDraft, EventKind};

        let space = TestSpace::open().await;
        let owner = Id::new();
        let computer = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        let first_message = Id::new();
        let second_message = Id::new();
        let first_reply = Id::new();
        let prior_run = Id::new();
        let current_run = Id::new();
        let prior_action = Id::new();
        let approval = Id::new();
        let approval_action = Id::new();
        space
            .record(
                Id::new(),
                "b1-waiting-setup",
                vec![
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(owner),
                        json!({"display_name": "Ada", "is_admin": true}),
                    ),
                    EventDraft::new(
                        EventKind::ComputerCreated,
                        Author::User(owner),
                        json!({
                            "computer": computer,
                            "owner": owner,
                            "kind": "hosted",
                            "workspace": "/tmp/ws",
                        }),
                    ),
                    EventDraft::new(
                        EventKind::BotCreated,
                        Author::User(owner),
                        json!({
                            "bot": bot,
                            "owner": owner,
                            "name": "Scout",
                            "computer": computer,
                            "chat": chat,
                        }),
                    ),
                    EventDraft::new(
                        EventKind::ChatCreated,
                        Author::User(owner),
                        json!({"chat": chat, "owner": owner, "bot": bot}),
                    ),
                    EventDraft::new(
                        EventKind::MessageAdded,
                        Author::User(owner),
                        json!({"message": first_message, "chat": chat, "text": "first"}),
                    ),
                ],
                json!({}),
            )
            .await;
        space
            .record(
                Id::new(),
                "b1-waiting-prior",
                vec![
                    EventDraft::new(
                        EventKind::RunQueued,
                        Author::Bot(bot),
                        json!({
                            "run": prior_run,
                            "chat": chat,
                            "bot": bot,
                            "command": Id::new(),
                            "message": first_message,
                        }),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::RunStarted,
                        Author::Bot(bot),
                        json!({
                            "run": prior_run,
                            "chat": chat,
                            "bot": bot,
                            "command": Id::new(),
                            "message": first_message,
                        }),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::ActionStarted,
                        Author::Bot(bot),
                        json!({
                            "run": prior_run,
                            "step": 1,
                            "action": prior_action,
                            "tool": "web_fetch",
                            "arguments": {"url": "https://example.invalid/page"},
                        }),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::ActionFinished,
                        Author::Bot(bot),
                        json!({
                            "run": prior_run,
                            "step": 1,
                            "action": prior_action,
                            "tool": "web_fetch",
                            "status": "succeeded",
                            "output": "external page text",
                        }),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::MessageAdded,
                        Author::Bot(bot),
                        json!({
                            "message": first_reply,
                            "chat": chat,
                            "run": prior_run,
                            "text": "first done",
                        }),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::RunFinished,
                        Author::Bot(bot),
                        json!({
                            "run": prior_run,
                            "status": "succeeded",
                            "reply": first_reply,
                            "usage": null,
                            "error": null,
                            "tainted": true,
                            "external_taint": true,
                        }),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::MessageAdded,
                        Author::User(owner),
                        json!({"message": second_message, "chat": chat, "text": "second"}),
                    ),
                ],
                json!({}),
            )
            .await;
        space
            .record(
                Id::new(),
                "b1-waiting-current",
                vec![
                    EventDraft::new(
                        EventKind::RunQueued,
                        Author::Bot(bot),
                        json!({
                            "run": current_run,
                            "chat": chat,
                            "bot": bot,
                            "command": Id::new(),
                            "message": second_message,
                        }),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::RunStarted,
                        Author::Bot(bot),
                        json!({
                            "run": current_run,
                            "chat": chat,
                            "bot": bot,
                            "command": Id::new(),
                            "message": second_message,
                        }),
                    )
                    .acting(owner),
                ],
                json!({}),
            )
            .await;
        let snapshot = {
            let (snapshot, _guard) = neha_bot::run::load_history_snapshot(
                space.plane.store.as_ref(),
                &space.state,
                current_run,
            )
            .await
            .expect("the waiting snapshot loads");
            snapshot
        };
        let traces =
            neha_bot::run::load_prior_tool_traces(space.plane.store.backend(), &snapshot).await;
        neha_bot::run::inherit_run_taint(
            &space.state,
            current_run,
            neha_bot::run::prior_trace_taint(&traces),
        );
        assert_eq!(
            space.state.read().unwrap().runs[&current_run].external_taint,
            Some(true),
            "the current Run inherited the prior trace's external taint"
        );
        space
            .record(
                Id::new(),
                "b1-waiting-approval",
                vec![
                    EventDraft::new(
                        EventKind::ApprovalRequested,
                        Author::Bot(bot),
                        json!({
                            "approval": approval,
                            "run": current_run,
                            "bot": bot,
                            "computer": computer,
                            "chat": chat,
                            "acting": owner,
                            "action": approval_action,
                            "index": 0,
                            "step": 1,
                            "call": "call-1",
                            "tool": "read_file",
                            "arguments": {"path": "/tmp/x"},
                            "summary": "read_file: /tmp/x",
                            "reason": "review",
                            "rule": null,
                            "lasting_scope": null,
                            "cautions": [],
                        }),
                    )
                    .acting(owner),
                ],
                json!({}),
            )
            .await;
        assert_eq!(
            space.state.read().unwrap().runs[&current_run].status,
            neha_record::state::RunStatus::Waiting
        );

        // Simulate a restart before prepare_resume runs.
        let mut replayed = neha_record::state::ReplayState::default();
        space
            .plane
            .store
            .backend()
            .replay(&mut replayed)
            .await
            .unwrap();
        let waiting_run = replayed.runs[&current_run].clone();
        assert_eq!(waiting_run.status, neha_record::state::RunStatus::Waiting);
        assert_eq!(
            waiting_run.external_taint, None,
            "the restart lost the volatile inherited external flag"
        );
        let approval_view = replayed
            .cold()
            .approvals_iter()
            .find(|view| view.approval == approval)
            .cloned()
            .expect("the waiting approval card");
        let visible = replayed.approval_for_viewer(&approval_view, owner);
        assert_eq!(
            visible.review_context,
            Some(neha_record::state::ApprovalReviewContext::ExternalContent),
            "the approval card still warns about external content after restart"
        );

        // A synchronous stop cannot prove the Run clean, so its end does not
        // persist a clean flag.
        let stopped = neha_bot::run::drafts::stop_run_drafts_with_cause(
            &replayed,
            &waiting_run,
            Some(&approval_view),
            None,
        );
        let stopped_end = stopped
            .iter()
            .find(|draft| draft.kind == EventKind::RunFinished)
            .expect("the stop writes RunFinished");
        assert_ne!(stopped_end.data["tainted"], json!(false));
        assert_ne!(stopped_end.data["external_taint"], json!(false));

        // The async rejection path resolves the taint from the record and
        // persists the dirty levels.
        *space.state.write().unwrap() = replayed.hot;
        let events = neha_bot::run::fail_run_locked(
            space.plane.store.as_ref(),
            &space.state,
            &waiting_run,
            "You denied the action, so I stopped.",
            "You denied the action, so I stopped.",
        )
        .await
        .expect("the rejection records its end");
        let finished = events
            .iter()
            .find(|event| event.kind == EventKind::RunFinished)
            .expect("the rejection writes RunFinished");
        assert_eq!(finished.data["tainted"], json!(true));
        assert_eq!(finished.data["external_taint"], json!(true));
    }

    #[tokio::test]
    async fn a_clean_run_stays_clean_after_restart_and_persists_clean_flags() {
        use crate::commands::fixtures::TestSpace;
        use neha::record::{Author, EventDraft, EventKind};

        let space = TestSpace::open().await;
        let owner = Id::new();
        let computer = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        let first_message = Id::new();
        let second_message = Id::new();
        let first_reply = Id::new();
        let prior_run = Id::new();
        let current_run = Id::new();
        let action = Id::new();
        space
            .record(
                Id::new(),
                "clean-restart-setup",
                vec![
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(owner),
                        json!({"display_name": "Ada", "is_admin": true}),
                    ),
                    EventDraft::new(
                        EventKind::ComputerCreated,
                        Author::User(owner),
                        json!({
                            "computer": computer,
                            "owner": owner,
                            "kind": "hosted",
                            "workspace": "/tmp/ws",
                        }),
                    ),
                    EventDraft::new(
                        EventKind::BotCreated,
                        Author::User(owner),
                        json!({
                            "bot": bot,
                            "owner": owner,
                            "name": "Scout",
                            "computer": computer,
                            "chat": chat,
                        }),
                    ),
                    EventDraft::new(
                        EventKind::ChatCreated,
                        Author::User(owner),
                        json!({"chat": chat, "owner": owner, "bot": bot}),
                    ),
                    EventDraft::new(
                        EventKind::MessageAdded,
                        Author::User(owner),
                        json!({"message": first_message, "chat": chat, "text": "first"}),
                    ),
                ],
                json!({}),
            )
            .await;
        space
            .record(
                Id::new(),
                "clean-restart-prior",
                vec![
                    EventDraft::new(
                        EventKind::RunQueued,
                        Author::Bot(bot),
                        json!({
                            "run": prior_run,
                            "chat": chat,
                            "bot": bot,
                            "command": Id::new(),
                            "message": first_message,
                        }),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::RunStarted,
                        Author::Bot(bot),
                        json!({
                            "run": prior_run,
                            "chat": chat,
                            "bot": bot,
                            "command": Id::new(),
                            "message": first_message,
                        }),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::ActionStarted,
                        Author::Bot(bot),
                        json!({
                            "run": prior_run,
                            "step": 1,
                            "action": action,
                            "tool": "list_memories",
                            "arguments": {},
                        }),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::ActionFinished,
                        Author::Bot(bot),
                        json!({
                            "run": prior_run,
                            "step": 1,
                            "action": action,
                            "tool": "list_memories",
                            "status": "succeeded",
                            "output": "[]",
                        }),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::MessageAdded,
                        Author::Bot(bot),
                        json!({
                            "message": first_reply,
                            "chat": chat,
                            "run": prior_run,
                            "text": "first done",
                        }),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::RunFinished,
                        Author::Bot(bot),
                        json!({
                            "run": prior_run,
                            "status": "succeeded",
                            "reply": first_reply,
                            "usage": null,
                            "error": null,
                            "tainted": false,
                            "external_taint": false,
                        }),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::MessageAdded,
                        Author::User(owner),
                        json!({"message": second_message, "chat": chat, "text": "second"}),
                    ),
                ],
                json!({}),
            )
            .await;
        space
            .record(
                Id::new(),
                "clean-restart-current",
                vec![
                    EventDraft::new(
                        EventKind::RunQueued,
                        Author::Bot(bot),
                        json!({
                            "run": current_run,
                            "chat": chat,
                            "bot": bot,
                            "command": Id::new(),
                            "message": second_message,
                        }),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::RunStarted,
                        Author::Bot(bot),
                        json!({
                            "run": current_run,
                            "chat": chat,
                            "bot": bot,
                            "command": Id::new(),
                            "message": second_message,
                        }),
                    )
                    .acting(owner),
                ],
                json!({}),
            )
            .await;
        let mut replayed = neha_record::state::ReplayState::default();
        space
            .plane
            .store
            .backend()
            .replay(&mut replayed)
            .await
            .unwrap();
        let taint = neha_record::state::taint::run_taint_with(
            &space.plane.store.reader(),
            &replayed,
            current_run,
        )
        .await;
        assert!(
            !taint.tainted && !taint.external,
            "a clean prior trace and a clean Run stay clean after restart"
        );
        let run_view = replayed.runs[&current_run].clone();
        *space.state.write().unwrap() = replayed.hot;
        let events = neha_bot::run::fail_run_locked(
            space.plane.store.as_ref(),
            &space.state,
            &run_view,
            "interrupted",
            "interrupted",
        )
        .await
        .expect("the clean Run records its end");
        let finished = events
            .iter()
            .find(|event| event.kind == EventKind::RunFinished)
            .expect("the end writes RunFinished");
        assert_eq!(finished.data["tainted"], json!(false));
        assert_eq!(finished.data["external_taint"], json!(false));
    }

    #[tokio::test]
    async fn owner_schedule_derived_runs_skip_prior_traces_while_automation_compaction_keeps_them()
    {
        use crate::commands::fixtures::TestSpace;
        use neha::record::{Author, EventDraft, EventKind};

        let space = TestSpace::open().await;
        let owner = Id::new();
        let computer = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        let first_message = Id::new();
        let second_message = Id::new();
        let first_reply = Id::new();
        let prior_run = Id::new();
        let delivery_run = Id::new();
        let process_run = Id::new();
        let automation_run = Id::new();
        let work = Id::new();
        let prior_action = Id::new();
        space
            .record(
                Id::new(),
                "s1-setup",
                vec![
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(owner),
                        json!({"display_name": "Ada", "is_admin": true}),
                    ),
                    EventDraft::new(
                        EventKind::ComputerCreated,
                        Author::User(owner),
                        json!({
                            "computer": computer,
                            "owner": owner,
                            "kind": "hosted",
                            "workspace": "/tmp/ws",
                        }),
                    ),
                    EventDraft::new(
                        EventKind::BotCreated,
                        Author::User(owner),
                        json!({
                            "bot": bot,
                            "owner": owner,
                            "name": "Scout",
                            "computer": computer,
                            "chat": chat,
                        }),
                    ),
                    EventDraft::new(
                        EventKind::ChatCreated,
                        Author::User(owner),
                        json!({"chat": chat, "owner": owner, "bot": bot}),
                    ),
                    EventDraft::new(
                        EventKind::MessageAdded,
                        Author::User(owner),
                        json!({"message": first_message, "chat": chat, "text": "first"}),
                    ),
                    EventDraft::new(
                        EventKind::AutomationAdded,
                        Author::Bot(bot),
                        json!({
                            "work": work,
                            "bot": bot,
                            "conversation": chat,
                            "creator": owner,
                            "name": "Daily",
                            "trigger": {"kind": "schedule", "every_seconds": 300},
                            "prompt": "run the check",
                            "time_zone": "UTC",
                        }),
                    )
                    .acting(owner),
                ],
                json!({}),
            )
            .await;
        space
            .record(
                Id::new(),
                "s1-prior",
                vec![
                    EventDraft::new(
                        EventKind::RunQueued,
                        Author::Bot(bot),
                        json!({
                            "run": prior_run,
                            "chat": chat,
                            "bot": bot,
                            "command": Id::new(),
                            "message": first_message,
                        }),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::RunStarted,
                        Author::Bot(bot),
                        json!({
                            "run": prior_run,
                            "chat": chat,
                            "bot": bot,
                            "command": Id::new(),
                            "message": first_message,
                        }),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::ActionStarted,
                        Author::Bot(bot),
                        json!({
                            "run": prior_run,
                            "step": 1,
                            "action": prior_action,
                            "tool": "web_fetch",
                            "arguments": {"url": "https://example.invalid/page"},
                        }),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::ActionFinished,
                        Author::Bot(bot),
                        json!({
                            "run": prior_run,
                            "step": 1,
                            "action": prior_action,
                            "tool": "web_fetch",
                            "status": "succeeded",
                            "output": "external page text",
                        }),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::MessageAdded,
                        Author::Bot(bot),
                        json!({
                            "message": first_reply,
                            "chat": chat,
                            "run": prior_run,
                            "text": "first done",
                        }),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::RunFinished,
                        Author::Bot(bot),
                        json!({
                            "run": prior_run,
                            "status": "succeeded",
                            "reply": first_reply,
                            "usage": null,
                            "error": null,
                            "tainted": true,
                            "external_taint": true,
                        }),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::MessageAdded,
                        Author::User(owner),
                        json!({"message": second_message, "chat": chat, "text": "second"}),
                    ),
                ],
                json!({}),
            )
            .await;
        space
            .record(
                Id::new(),
                "s1-derived",
                vec![
                    EventDraft::new(
                        EventKind::RunQueued,
                        Author::Bot(bot),
                        json!({
                            "run": delivery_run,
                            "chat": chat,
                            "bot": bot,
                            "command": Id::new(),
                            "message": second_message,
                            "origin": "subagent_delivery",
                            "origin_automation": work,
                            "external_taint": false,
                        }),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::RunStarted,
                        Author::Bot(bot),
                        json!({
                            "run": delivery_run,
                            "chat": chat,
                            "bot": bot,
                            "command": Id::new(),
                            "message": second_message,
                        }),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::RunQueued,
                        Author::Bot(bot),
                        json!({
                            "run": process_run,
                            "chat": chat,
                            "bot": bot,
                            "command": Id::new(),
                            "message": second_message,
                            "origin": "process_event",
                            "origin_automation": work,
                            "external_taint": false,
                            "input": "[background process p1]\nended\n",
                        }),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::RunStarted,
                        Author::Bot(bot),
                        json!({
                            "run": process_run,
                            "chat": chat,
                            "bot": bot,
                            "command": Id::new(),
                            "message": second_message,
                        }),
                    )
                    .acting(owner),
                ],
                json!({}),
            )
            .await;
        for run in [delivery_run, process_run] {
            let (snapshot, current) = {
                let (snapshot, guard) = neha_bot::run::load_history_snapshot(
                    space.plane.store.as_ref(),
                    &space.state,
                    run,
                )
                .await
                .expect("the derived Run snapshot loads");
                let current = guard.runs.get(&run).cloned().expect("the derived Run");
                (snapshot, current)
            };
            assert_eq!(
                current.origin_automation,
                Some(work),
                "the Schedule lineage is captured on the derived Run"
            );
            assert!(
                neha_bot::run::load_prior_tool_traces(space.plane.store.backend(), &snapshot)
                    .await
                    .is_empty(),
                "a Schedule-derived Run never loads prior conversation tool traces"
            );
            assert_eq!(
                neha_record::state::taint::known_run_external_tainted(
                    &space.state.read().unwrap(),
                    &current
                ),
                Some(false),
                "a clean Schedule-derived Run is not forced into a prior-trace cold lookup"
            );
        }

        let events = space
            .record_events(
                Id::new(),
                "s4-automation",
                vec![
                    EventDraft::new(
                        EventKind::RunQueued,
                        Author::Bot(bot),
                        json!({
                            "run": automation_run,
                            "chat": chat,
                            "bot": bot,
                            "command": Id::new(),
                            "message": second_message,
                            "origin": "automation",
                            "automation": work,
                        }),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::RunStarted,
                        Author::Bot(bot),
                        json!({
                            "run": automation_run,
                            "chat": chat,
                            "bot": bot,
                            "command": Id::new(),
                            "message": second_message,
                        }),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::RunFinished,
                        Author::Bot(bot),
                        json!({
                            "run": automation_run,
                            "status": "succeeded",
                            "reply": null,
                            "usage": null,
                            "error": null,
                        }),
                    )
                    .acting(owner),
                ],
                json!({}),
            )
            .await;
        let completion_seq = events
            .iter()
            .find(|event| {
                event.kind == EventKind::RunFinished && event.data["run"] == json!(automation_run)
            })
            .expect("the Automation RunFinished event")
            .seq;
        let snapshot = space
            .plane
            .store
            .reader()
            .history_snapshot(
                neha_record::store::read::HistoryRequest::for_post_run_compaction(
                    automation_run,
                    chat,
                    None,
                    false,
                    bot,
                    owner,
                    completion_seq,
                ),
            )
            .await
            .expect("the post-run snapshot loads");
        assert!(
            neha_bot::run::load_prior_tool_traces(space.plane.store.backend(), &snapshot)
                .await
                .is_empty(),
            "an Automation prompt still refuses prior conversation traces"
        );
        let post_run =
            neha_bot::run::load_post_run_tool_traces(space.plane.store.backend(), &snapshot).await;
        assert_eq!(
            post_run
                .iter()
                .map(|trace| trace.run.id)
                .collect::<Vec<_>>(),
            vec![prior_run],
            "background compaction after an Automation still summarizes prior User traces"
        );
    }
}

mod execute {
    use std::time::Duration;

    use neha::id::Id;
    use neha_record::state::{RunView, SharedState, State};
    use serde_json::json;

    fn run_view(run: Id) -> RunView {
        let mut view: RunView = serde_json::from_value(json!({
            "id": run,
            "chat": Id::new(),
            "bot": Id::new(),
            "acting": Id::new(),
            "command": Id::new(),
            "message": Id::new(),
            "seq": "1",
            "status": neha_record::state::RunStatus::Running,
            "reply": null,
            "usage": null,
            "error": null,
            "approval": null,
            "vault_request": null,
            "question": null,
            "cwd": null,
            "cwd_writable": false,
            "once_grant": null,
            "steps": [],
            "actions": [],
            "plan": [],
        }))
        .unwrap();
        view.allow_silent = true;
        view
    }

    #[test]
    fn a_resumed_run_with_a_recorded_space_call_gets_the_space_schemas() {
        use neha::record::{RecordedCall, RunReply};

        let run = Id::new();
        let reply = |tool: &str, server: Option<Id>| RunReply {
            run,
            step: 1,
            consumed_steers: Vec::new(),
            content: None,
            calls: vec![RecordedCall {
                call: "call-0".to_owned(),
                tool: tool.to_owned(),
                server,
                model_name: None,
                arguments: json!({}),
                refused: None,
            }],
            usage: None,
            decision: None,
            consumed_deliveries: Vec::new(),

            web_activities: Vec::new(),
        };
        let mut state = State::default();
        state
            .replies
            .insert(run, vec![reply(neha_loop::tools::SPACE_INFO, None)]);
        let shared = SharedState::from_state(state);

        let mut tools = Vec::new();
        crate::commands::runs::append_recorded_space_management(
            &shared,
            Some(run),
            true,
            &mut tools,
        );
        assert_eq!(
            tools
                .iter()
                .map(|tool| tool.name.as_str())
                .collect::<Vec<_>>(),
            [neha_loop::tools::SPACE_INFO],
            "a legacy recorded Space call brings only its schema back once"
        );
        // A second pass appends nothing.
        crate::commands::runs::append_recorded_space_management(
            &shared,
            Some(run),
            true,
            &mut tools,
        );
        assert_eq!(tools.len(), 1);

        // Authority and the Subagent lane still decide.
        let mut unauthorized = Vec::new();
        crate::commands::runs::append_recorded_space_management(
            &shared,
            Some(run),
            false,
            &mut unauthorized,
        );
        assert!(unauthorized.is_empty());
        let mut subagent = Vec::new();
        crate::commands::runs::append_recorded_space_management(
            &shared,
            Some(run),
            false,
            &mut subagent,
        );
        assert!(subagent.is_empty());

        // A server's tool with a built-in name is not the Space's own call.
        let mut other = State::default();
        other.replies.insert(
            run,
            vec![reply(neha_loop::tools::SPACE_INFO, Some(Id::new()))],
        );
        let other = SharedState::from_state(other);
        let mut tools = Vec::new();
        crate::commands::runs::append_recorded_space_management(
            &other,
            Some(run),
            true,
            &mut tools,
        );
        assert!(tools.is_empty());
    }

    #[test]
    fn a_refused_call_never_restores_a_space_management_schema() {
        use neha::record::{RecordedCall, RunReply};

        let run = Id::new();
        let reply = |calls: Vec<(&str, Option<&str>)>| RunReply {
            run,
            step: 1,
            consumed_steers: Vec::new(),
            content: None,
            calls: calls
                .into_iter()
                .enumerate()
                .map(|(index, (tool, refused))| RecordedCall {
                    call: format!("call-{index}"),
                    tool: tool.to_owned(),
                    server: None,
                    model_name: None,
                    arguments: json!({}),
                    refused: refused.map(str::to_owned),
                })
                .collect(),
            usage: None,
            decision: None,
            consumed_deliveries: Vec::new(),

            web_activities: Vec::new(),
        };
        let restore = |replies: Vec<RunReply>| {
            let mut state = State::default();
            state.replies.insert(run, replies);
            let shared = SharedState::from_state(state);
            let mut tools = Vec::new();
            crate::commands::runs::append_recorded_space_management(
                &shared,
                Some(run),
                true,
                &mut tools,
            );
            tools.into_iter().map(|tool| tool.name).collect::<Vec<_>>()
        };

        // A hallucinated Space call the loop refused never ran, so resuming
        // the Run must not resurrect its schema.
        assert!(
            restore(vec![reply(vec![(
                neha_loop::tools::SPACE_MOVE_BOT,
                Some("the tool is not offered"),
            )])])
            .is_empty()
        );

        // A refused loader loaded nothing either: an accepted legacy Space
        // call keeps its schema instead of being hidden behind load_tools
        // history it never created.
        assert_eq!(
            restore(vec![
                reply(vec![(
                    neha_loop::tools::LOAD_TOOLS,
                    Some("the tool is not offered"),
                )]),
                reply(vec![(neha_loop::tools::SPACE_INFO, None)]),
            ]),
            [neha_loop::tools::SPACE_INFO]
        );
    }

    #[test]
    fn a_resumed_run_with_load_tools_history_keeps_its_loaded_subset() {
        use neha::record::{RecordedCall, RunReply};

        use neha_bot::run::journal::McpCatalog;

        let run = Id::new();
        let reply = |step: u32, call: &str, tool: &str| RunReply {
            run,
            step,
            consumed_steers: Vec::new(),
            content: None,
            calls: vec![RecordedCall {
                call: call.to_owned(),
                tool: tool.to_owned(),
                server: None,
                model_name: None,
                arguments: json!({}),
                refused: None,
            }],
            usage: None,
            decision: None,
            consumed_deliveries: Vec::new(),

            web_activities: Vec::new(),
        };
        let mut state = State::default();
        state.replies.insert(
            run,
            vec![
                reply(1, "load-0", neha_loop::tools::LOAD_TOOLS),
                reply(2, "call-0", neha_loop::tools::SPACE_INFO),
            ],
        );
        state.memory_answers.insert(
            (run, 1, "load-0".to_owned()),
            json!({"loaded": [neha_loop::tools::SPACE_MOVE_BOT, neha_loop::tools::SPACE_INFO]})
                .to_string(),
        );
        let shared = SharedState::from_state(state);
        let mut tools = Vec::new();
        crate::commands::runs::append_recorded_space_management(
            &shared,
            Some(run),
            true,
            &mut tools,
        );
        assert!(
            tools.is_empty(),
            "a current Run does not get the legacy direct offer beside its loader"
        );
        let catalog = McpCatalog::default().with_neha_group();
        neha_bot::run::restore_loaded_tools(&shared, run, &catalog, &mut tools);
        assert_eq!(
            tools
                .iter()
                .map(|tool| tool.name.as_str())
                .collect::<Vec<_>>(),
            [
                neha_loop::tools::SPACE_MOVE_BOT,
                neha_loop::tools::SPACE_INFO
            ],
            "only the loaded Space tools are restored, in the order they were loaded"
        );
    }

    #[test]
    fn a_subagent_never_receives_the_neha_group() {
        let owner = Id::new();
        let bot = Id::new();
        let run = Id::new();
        let mut state = State::default();
        let view: neha_record::state::BotView = serde_json::from_value(json!({
            "id": bot,
            "owner": owner,
            "name": "Neha",
            "computer": Id::new(),
            "chat": Id::new(),
        }))
        .unwrap();
        state.bots.insert(bot, view);
        state.primary_bots.insert(owner, bot);
        let mut parent = run_view(run);
        parent.bot = bot;
        parent.acting = owner;
        state.runs.insert(run, parent);

        let shared = SharedState::from_state(state.clone());
        assert!(
            crate::commands::runs::run_may_manage_space(&shared, bot, owner, Some(run)),
            "the Primary Bot's parent Run manages the Space"
        );
        assert!(
            crate::commands::runs::run_may_manage_space(&shared, bot, owner, None),
            "a Bot-level check with no Run reads only the authority"
        );
        assert!(
            !crate::commands::runs::run_may_manage_space(&shared, bot, Id::new(), Some(run)),
            "another acting User never manages this Space"
        );

        state.runs.get_mut(&run).unwrap().subagent = Some(Id::new());
        let subagent = SharedState::from_state(state);
        assert!(
            !crate::commands::runs::run_may_manage_space(&subagent, bot, owner, Some(run)),
            "a Subagent never gets the group under a Primary Bot parent"
        );
    }

    #[tokio::test]
    async fn a_stale_ssh_runtime_refuses_and_a_managed_one_never_goes_stale() {
        let directory = tempfile::tempdir().unwrap();
        let home = crate::home::Home::open(directory.path()).unwrap();
        let secrets = std::sync::Arc::new(crate::secrets::Secrets::for_test(&home).await.unwrap());
        let pool = neha_ssh::SshPool::new(secrets, neha_ssh::SshEgress::private_for_test());
        let computer = Id::new();
        let ssh = crate::commands::runs::RunRuntime::Ssh(neha_ssh::SshRuntime::new(
            std::sync::Arc::clone(&pool),
            neha_ssh::SshTarget {
                computer,
                config: neha::record::SshComputerConfig {
                    host: "127.0.0.1".to_owned(),
                    port: 2222,
                    username: "tester".to_owned(),
                    host_key_fingerprint: "SHA256:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"
                        .to_owned(),
                    auth_kind: neha::record::SshAuthKind::Password,
                    read_only: false,
                },
                workspace: String::new(),
            },
            pool.generation(computer),
            Duration::from_secs(1),
            neha_computer::picture::encode_image,
        ));
        assert!(
            ssh.stale_reason().is_none(),
            "a runtime that just took its snapshot is not stale"
        );

        // The owner's change moves the Computer to a new generation: the
        // snapshot no longer describes the host the action would reach.
        pool.evict(computer);
        assert_eq!(
            ssh.stale_reason().as_deref(),
            Some(neha_ssh::CHANGED_AFTER_START),
            "a stale snapshot names the change in the pool's words"
        );

        let managed = crate::commands::runs::RunRuntime::Managed(
            neha_computer::LocalRuntime::new(directory.path()).unwrap(),
        );
        assert!(
            managed.stale_reason().is_none(),
            "a Computer inside this process has no settings snapshot to outlive"
        );
    }
}

mod journal {
    #[tokio::test]
    async fn a_drain_while_the_bot_gate_is_held_refuses_the_action_start() {
        use std::sync::atomic::AtomicBool;
        use std::sync::{Arc, Mutex};
        use std::time::Duration;

        use neha::record::{Author, EventDraft, EventKind};

        use crate::commands::fixtures::TestSpace;
        use neha_bot::run::journal::{PromptParts, RunLog};
        use neha_record::state::AccessView;

        let space = TestSpace::open().await;
        let run = crate::commands::fixtures::run_view(None);
        let (bot, chat, acting, run_id) = (run.bot, run.chat, run.acting, run.id);
        space
            .state
            .write()
            .expect("the Space state")
            .runs
            .insert(run_id, run);
        let log = RunLog {
            plane: space.deps().plane.as_ref(),
            deps: space.deps(),
            bot,
            acting,
            run: run_id,
            chat,
            cwd: None,
            access: AccessView {
                full_access: false,
                grants: Vec::new(),
                read_grants: Vec::new(),
                cwd_writable: false,
                computers: Vec::new(),
            },
            cards: Arc::new(Mutex::new(std::collections::HashMap::new())),
            card_locks: std::sync::Arc::new(
                std::sync::Mutex::new(std::collections::HashMap::new()),
            ),
            attempted: Arc::new(AtomicBool::new(false)),
            parts: PromptParts {
                bot_name: "Test Bot".to_owned(),
                bot,
                chat,
                run: run_id,
                acting,
                skills: String::new(),
                unavailable_mcps: Vec::new(),
                prerequisite_evidence: std::collections::HashMap::new(),
                capabilities: neha_bot::run::PromptCapabilities::default(),
                runtime: space.plane.bot_runtime.clone(),
            },
            history_cursors: Vec::new(),
        };

        // Hold the Bot's gate while the Action start waits for it, begin the
        // drain, then release the gate: the start must be refused under it.
        let gate = space.plane.runs.gate(bot).await;
        let draft = EventDraft::new(
            EventKind::ActionStarted,
            Author::Bot(bot),
            serde_json::json!({"run": run_id}),
        )
        .acting(acting);
        let mut append = Box::pin(log.append_action_started(vec![draft]));
        assert!(
            tokio::time::timeout(Duration::from_millis(20), &mut append)
                .await
                .is_err(),
            "the Action start waits for the Bot gate"
        );

        space.plane.runs.begin_drain();
        drop(gate);

        let error = append
            .await
            .expect_err("a drain while the gate is held refuses the Action start");
        assert!(matches!(error, neha_loop::LoopError::Draining), "{error:?}");
        assert!(
            space
                .state
                .read()
                .expect("the Space state")
                .runs
                .get(&run_id)
                .is_some_and(|run| run.actions.is_empty()),
            "no ActionStarted reached the record"
        );
    }

    /// A successful `space_read_context` Page read taints the live Run, while a
    /// Thread read and a refused Page read leave it clean.
    ///
    /// The tool names either a Task Thread or a Library Page. Only the Page body
    /// is text the Run did not write, so only a successful Page read can taint.
    #[tokio::test]
    async fn a_successful_library_page_read_taints_the_live_run() {
        use std::collections::HashMap;
        use std::sync::atomic::AtomicBool;
        use std::sync::{Arc, Mutex};

        use neha_loop::Recorder as _;

        use crate::commands::fixtures::TestSpace;
        use neha_bot::run::journal::{Compactor, PromptParts, RunLog, RunRecorder};
        use neha_record::state::AccessView;

        let space = TestSpace::open().await;
        let run = crate::commands::fixtures::run_view(None);
        let (bot, chat, acting, run_id) = (run.bot, run.chat, run.acting, run.id);
        space
            .state
            .write()
            .expect("the Space state")
            .runs
            .insert(run_id, run);
        let log = RunLog {
            plane: space.deps().plane.as_ref(),
            deps: space.deps(),
            bot,
            acting,
            run: run_id,
            chat,
            cwd: None,
            access: AccessView {
                full_access: false,
                grants: Vec::new(),
                read_grants: Vec::new(),
                cwd_writable: false,
                computers: Vec::new(),
            },
            cards: Arc::new(Mutex::new(HashMap::new())),
            card_locks: std::sync::Arc::new(
                std::sync::Mutex::new(std::collections::HashMap::new()),
            ),
            attempted: Arc::new(AtomicBool::new(false)),
            parts: PromptParts {
                bot_name: "Test Bot".to_owned(),
                bot,
                chat,
                run: run_id,
                acting,
                skills: String::new(),
                unavailable_mcps: Vec::new(),
                prerequisite_evidence: HashMap::new(),
                capabilities: neha_bot::run::PromptCapabilities::default(),
                runtime: space.plane.bot_runtime.clone(),
            },
            history_cursors: Vec::new(),
        };
        let model = crate::commands::bot_ports::BareModelClient(
            neha_model_client::ModelClient::new(crate::config::SecurityPolicy::default()).unwrap(),
        );
        let mut recorder = RunRecorder {
            log,
            model_name: "test-model".to_owned(),
            thinking_level: None,
            reasoning_redactor: None,
            call_index: neha_bot::run::CallIndex::default(),
            mcp: neha_bot::run::journal::McpCatalog::default(),
            identities: HashMap::new(),
            created_bots: Default::default(),
            pending_control_request: None,
            recorded_control_request_wait: false,
            meter: None,
            compactor: Compactor {
                model_port: &model,
                run: neha::id::Id::new(),
                base_url: "http://127.0.0.1:1/v1".to_owned(),
                api_key: String::new(),
                model: "test-model".to_owned(),
                provider: "test-provider".to_owned(),
                vendor: None,
                provider_scope: neha::usage::ProviderScope::Space,
                protocol: neha::surface::ProviderProtocol::ChatCompletions,
                thinking: None,
                run_thinking: None,
                reads_images: true,
                context_window: 0,
                model_max_output: 100,
                budget: None,
                meter: None,
                cache_key: None,
                on_rate_limit: None,
                overflow_attempted: false,
            },
            trusted_mcp: neha_bot::run::TrustedMcp::default(),
            tainted: false,
            external_taint: false,
            instruction: neha_bot::run::InstructionState::default(),
            web_search: None,
            visible_text_seen: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            steer_preempt_debounce: neha_bot::run::journal::DEFAULT_STEER_PREEMPT_DEBOUNCE,
            task_reminder: Default::default(),
        };

        let board = neha::id::Id::new();
        let tool = neha_loop::tools::SPACE_READ_CONTEXT.to_owned();
        let dispatched = neha_loop::Dispatched::default();

        let thread = neha::id::Id::new();
        recorder
            .action_started(
                1,
                thread,
                tool.clone(),
                serde_json::json!({"board": board, "thread": neha::id::Id::new()}),
                &dispatched,
                &[],
            )
            .await
            .unwrap();
        recorder
            .action_finished(
                1,
                thread,
                tool.clone(),
                neha::computer::ActionStatus::Succeeded,
                neha::computer::ToolOutput::full("{\"messages\":[]}"),
                None,
                None,
                &[],
            )
            .await
            .unwrap();
        assert!(
            !recorder.tainted,
            "a Task Thread read stays inside the Space's trusted circle"
        );

        let missing = neha::id::Id::new();
        recorder
            .action_started(
                1,
                missing,
                tool.clone(),
                serde_json::json!({"board": board, "page": neha::id::Id::new()}),
                &dispatched,
                &[],
            )
            .await
            .unwrap();
        recorder
            .action_finished(
                1,
                missing,
                tool.clone(),
                neha::computer::ActionStatus::Failed,
                neha::computer::ToolOutput::full("no such Page"),
                Some("no such Page".to_owned()),
                None,
                &[],
            )
            .await
            .unwrap();
        assert!(
            !recorder.tainted,
            "a refused or missing Page carries no external body"
        );

        let page = neha::id::Id::new();
        recorder
            .action_started(
                1,
                page,
                tool.clone(),
                serde_json::json!({"board": board, "page": neha::id::Id::new()}),
                &dispatched,
                &[],
            )
            .await
            .unwrap();
        recorder
            .action_finished(
                1,
                page,
                tool,
                neha::computer::ActionStatus::Succeeded,
                neha::computer::ToolOutput::full("{\"content\":\"external HTML\"}"),
                None,
                None,
                &[],
            )
            .await
            .unwrap();
        assert!(
            recorder.tainted,
            "a Library Page body the Run did not write marks the live Run tainted"
        );
    }

    #[tokio::test]
    async fn wait_for_steer_preemption_ignores_seen_steers_fires_before_text_and_blocks_after_text()
    {
        use std::sync::atomic::Ordering;
        use std::time::Duration;

        use neha::id::Id;
        use neha::record::{Author, EventDraft, EventKind};
        use neha_loop::Recorder as _;
        use serde_json::json;

        use super::super::test_support::{vault_recorder, vault_recorder_space};

        let (space, owner, bot, chat, run) = vault_recorder_space().await;
        let model = crate::commands::bot_ports::BareModelClient(
            neha_model_client::ModelClient::new(crate::config::SecurityPolicy::default()).unwrap(),
        );
        let mut recorder = vault_recorder(&space, &model, (owner, bot, chat, run), Vec::new());
        recorder.steer_preempt_debounce = Duration::ZERO;

        let seen_steer = Id::new();
        space
            .plane
            .store
            .append(neha_record_sql::store::AppendRequest::new(
                Id::new(),
                "test:steer-seen",
                vec![
                    EventDraft::new(
                        EventKind::MessageAdded,
                        Author::User(owner),
                        json!({"message": seen_steer, "chat": chat, "text": "already seen"}),
                    ),
                    EventDraft::new(
                        EventKind::RunSteered,
                        Author::User(owner),
                        json!({"run": run, "message": seen_steer}),
                    ),
                ],
            ))
            .await
            .unwrap();

        // Poll once explicitly: an already-seen unconsumed steer must stay
        // Pending without relying on a wall-clock sleep.
        let already_seen = [seen_steer];
        let mut seen_wait = Box::pin(recorder.wait_for_steer_preemption(&already_seen));
        assert!(
            futures_util::poll!(&mut seen_wait).is_pending(),
            "already-seen unconsumed steers must not self-preempt"
        );

        let fresh_steer = Id::new();
        let appended = space
            .plane
            .store
            .append(neha_record_sql::store::AppendRequest::new(
                Id::new(),
                "test:steer-fresh",
                vec![
                    EventDraft::new(
                        EventKind::MessageAdded,
                        Author::User(owner),
                        json!({"message": fresh_steer, "chat": chat, "text": "fresh steer"}),
                    ),
                    EventDraft::new(
                        EventKind::RunSteered,
                        Author::User(owner),
                        json!({"run": run, "message": fresh_steer}),
                    ),
                ],
            ))
            .await
            .unwrap();
        for event in appended.events {
            let _ = space.plane.events.send(std::sync::Arc::new(event));
        }

        tokio::time::timeout(Duration::from_secs(5), seen_wait)
            .await
            .expect("a fresh RunSteered before visible text triggers preemption");

        recorder.visible_text_seen.store(true, Ordering::Release);
        let mut after_text_wait = Box::pin(recorder.wait_for_steer_preemption(&already_seen));
        assert!(
            futures_util::poll!(&mut after_text_wait).is_pending(),
            "once visible reply text has started streaming, preemption must stay pending"
        );
    }

    #[tokio::test]
    async fn delivery_batch_wakes_early_when_running_sibling_finishes_or_waits() {
        use std::time::Duration;

        use neha::id::Id;
        use neha::record::{Author, EventDraft, EventKind};
        use serde_json::json;

        use crate::commands::fixtures::TestSpace;

        let space = TestSpace::builder().live_runs().open().await;
        let owner = Id::new();
        let bot = Id::new();
        let computer = Id::new();
        let chat = Id::new();
        let parent_run = Id::new();
        let parent_message = Id::new();
        let child_done = Id::new();
        let child_sibling = Id::new();
        let subagent_done = Id::new();
        let subagent_sibling = Id::new();
        space
            .record(
                Id::new(),
                "test:batch-setup",
                vec![
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(owner),
                        json!({"display_name": "Ada", "is_admin": true}),
                    ),
                    EventDraft::new(
                        EventKind::ComputerCreated,
                        Author::User(owner),
                        json!({
                            "computer": computer,
                            "owner": owner,
                            "kind": "hosted",
                            "workspace": "/tmp/workspace",
                        }),
                    ),
                    EventDraft::new(
                        EventKind::BotCreated,
                        Author::User(owner),
                        json!({
                            "bot": bot,
                            "owner": owner,
                            "name": "Scout",
                            "computer": computer,
                            "chat": chat,
                        }),
                    ),
                    EventDraft::new(
                        EventKind::ChatCreated,
                        Author::User(owner),
                        json!({"chat": chat, "owner": owner, "bot": bot}),
                    ),
                    EventDraft::new(
                        EventKind::RunQueued,
                        Author::Bot(bot),
                        json!({
                            "run": parent_run,
                            "chat": chat,
                            "bot": bot,
                            "command": Id::new(),
                            "message": parent_message,
                        }),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::RunStarted,
                        Author::Bot(bot),
                        json!({
                            "run": parent_run,
                            "chat": chat,
                            "bot": bot,
                            "command": Id::new(),
                            "message": parent_message,
                        }),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::RunFinished,
                        Author::Bot(bot),
                        json!({"run": parent_run, "status": "succeeded"}),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::RunQueued,
                        Author::Bot(bot),
                        json!({
                            "run": child_done,
                            "chat": chat,
                            "bot": bot,
                            "command": child_done,
                            "message": parent_message,
                            "settles_command": false,
                            "origin": "subagent",
                            "subagent": subagent_done,
                            "subagent_title": "Done child",
                            "subagent_parent": parent_run,
                            "input": "Task A",
                        }),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::RunStarted,
                        Author::Bot(bot),
                        json!({
                            "run": child_done,
                            "chat": chat,
                            "bot": bot,
                            "command": child_done,
                            "message": parent_message,
                        }),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::RunFinished,
                        Author::Bot(bot),
                        json!({"run": child_done, "status": "succeeded"}),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::RunQueued,
                        Author::Bot(bot),
                        json!({
                            "run": child_sibling,
                            "chat": chat,
                            "bot": bot,
                            "command": child_sibling,
                            "message": parent_message,
                            "settles_command": false,
                            "origin": "subagent",
                            "subagent": subagent_sibling,
                            "subagent_title": "Active sibling",
                            "subagent_parent": parent_run,
                            "input": "Task B",
                        }),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::RunStarted,
                        Author::Bot(bot),
                        json!({
                            "run": child_sibling,
                            "chat": chat,
                            "bot": bot,
                            "command": child_sibling,
                            "message": parent_message,
                        }),
                    )
                    .acting(owner),
                ],
                json!({}),
            )
            .await;

        // Set a long batch window so any bug that sleeps to the deadline fails
        // the timeout below, while early wakeup on sibling `RunWaiting` passes
        // immediately.
        space
            .plane
            .runs
            .set_delivery_batch_window_for_test(Duration::from_secs(30));

        let child_view = space
            .plane
            .store
            .reader()
            .run_by_id(child_done)
            .await
            .unwrap()
            .expect("finished child");
        let seq_before = neha::seq::Seq::ZERO;

        let baseline_receivers = space.plane.events.receiver_count();
        // Hold the Bot's main pump so the providerless test fixture cannot race
        // to execute and fail the queued SubagentDelivery before we inspect the
        // event log (which would trigger a second reconciliation delivery).
        let _pause = neha_bot::run::pause_work_for_test(bot);
        let deps = space.deps().clone();
        let enqueue = tokio::spawn(async move {
            neha_bot::run::enqueue_delivery_for_test(&deps, bot, &child_view).await
        });
        // Wait until `wait_for_delivery_batch` subscribes to `plane.events`,
        // proving `enqueue_delivery` is parked in the batch window while
        // `child_sibling` is `Running`.
        tokio::time::timeout(Duration::from_secs(5), async {
            while space.plane.events.receiver_count() <= baseline_receivers {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("enqueue_delivery should subscribe to plane.events inside wait_for_delivery_batch");
        assert!(
            !enqueue.is_finished(),
            "finished child should stay parked in the batch window while sibling is Running"
        );

        // Transitioning the sibling to `Waiting` wakes the batch wait early.
        let waiting = space
            .plane
            .store
            .append(neha_record_sql::store::AppendRequest::new(
                Id::new(),
                "test:batch-sibling-waiting",
                vec![
                    EventDraft::new(
                        EventKind::RunWaiting,
                        Author::Bot(bot),
                        json!({"run": child_sibling, "reason": "control"}),
                    )
                    .acting(owner),
                ],
            ))
            .await
            .unwrap();
        for event in waiting.events {
            let _ = space.plane.events.send(std::sync::Arc::new(event));
        }

        tokio::time::timeout(Duration::from_secs(5), enqueue)
            .await
            .expect("batch wait must wake early when sibling enters Waiting")
            .unwrap()
            .unwrap();

        let queued_deliveries: Vec<_> = space
            .plane
            .store
            .reader()
            .events_from(seq_before, 50)
            .await
            .unwrap()
            .events
            .into_iter()
            .filter(|event| {
                event.kind == EventKind::RunQueued
                    && event.data.get("origin").and_then(serde_json::Value::as_str)
                        == Some("subagent_delivery")
            })
            .collect();
        assert_eq!(
            queued_deliveries.len(),
            1,
            "exactly one SubagentDelivery wake should be queued after early wakeup"
        );
    }

    #[tokio::test]
    async fn write_flushed_notes_skips_user_deleted_tombstones_but_writes_fresh_notes() {
        use neha::id::Id;
        use neha::record::{Author, EventDraft, EventKind};
        use neha_bot::run::journal::FlushedNote;
        use serde_json::json;

        use super::super::test_support::{vault_recorder, vault_recorder_space};

        let (space, owner, bot, chat, run) = vault_recorder_space().await;
        let deleted_memory = Id::new();
        space
            .plane
            .store
            .append(neha_record_sql::store::AppendRequest::new(
                Id::new(),
                "test:tombstone-flush",
                vec![
                    EventDraft::new(
                        EventKind::MemoryAdded,
                        Author::Bot(bot),
                        json!({
                            "memory": deleted_memory,
                            "bot": bot,
                            "kind": "note",
                            "scope": "owner",
                            "scope_id": null,
                            "author": bot,
                            "author_bot": true,
                            "acting": owner,
                            "source": run,
                            "source_kind": "run",
                            "text": "Prefers dark blue decks",
                            "replaces": [],
                        }),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::MemoryRemoved,
                        Author::User(owner),
                        json!({"memory": deleted_memory}),
                    )
                    .acting(owner),
                ],
            ))
            .await
            .unwrap();

        let model = crate::commands::bot_ports::BareModelClient(
            neha_model_client::ModelClient::new(crate::config::SecurityPolicy::default()).unwrap(),
        );
        let recorder = vault_recorder(&space, &model, (owner, bot, chat, run), Vec::new());

        recorder
            .log
            .write_flushed_notes(vec![
                FlushedNote {
                    text: "  prefers  DARK blue decks ".to_owned(),
                    replaces: Vec::new(),
                },
                FlushedNote {
                    text: "Weekly team sync is on Tuesday".to_owned(),
                    replaces: Vec::new(),
                },
            ])
            .await;

        let active = space
            .plane
            .store
            .reader()
            .bot_memories(bot, true)
            .await
            .unwrap();
        let texts: Vec<&str> = active.iter().map(|entry| entry.text.as_str()).collect();
        assert_eq!(texts, vec!["Weekly team sync is on Tuesday"]);
    }

    /// A Provider that counts three estimation units per token refuses the
    /// replayed summary prefix the loop's estimate calls fitting; the
    /// recovery then degrades to a transcript sized to the window, and it
    /// keeps its own slot after a proactive attempt already used its own.
    #[tokio::test]
    async fn an_overflow_recovery_keeps_its_own_slot_and_degrades_inside_the_window() {
        use std::sync::atomic::Ordering;
        use std::sync::{Arc, Mutex};

        use axum::http::StatusCode;
        use axum::response::IntoResponse;
        use neha::id::Id;
        use neha::record::{Author, EventKind};
        use neha::seq::Seq;
        use neha_loop::model::Message as LoopMessage;
        use neha_loop::{CompactionMode, Recorder as _};
        use serde_json::json;

        use super::super::test_support::{vault_recorder, vault_recorder_space};

        let recorded = Arc::new(Mutex::new(Vec::<serde_json::Value>::new()));
        let seen = Arc::clone(&recorded);
        let app =
            axum::Router::new().fallback(move |axum::Json(body): axum::Json<serde_json::Value>| {
                let seen = Arc::clone(&seen);
                async move {
                    seen.lock().unwrap().push(body.clone());
                    let units: usize = body["messages"]
                        .as_array()
                        .map(|messages| {
                            messages
                                .iter()
                                .map(|message| {
                                    message["content"]
                                        .as_str()
                                        .map_or(0, |text| text.chars().count())
                                })
                                .sum()
                        })
                        .unwrap_or(0);
                    let max_tokens = body["max_tokens"].as_u64().unwrap_or(0);
                    if units as u64 / 3 + max_tokens > 1_500 {
                        return (
                            StatusCode::BAD_REQUEST,
                            axum::Json(json!({"error": {
                                "code": "context_length_exceeded",
                                "message": "maximum context length is 1500 tokens",
                            }})),
                        )
                            .into_response();
                    }
                    (
                        [(axum::http::header::CONTENT_TYPE, "text/event-stream")],
                        format!(
                            "data: {}\n\ndata: [DONE]\n\n",
                            json!({
                                "choices": [{
                                    "delta": {"content": "Summary of the latest turn"},
                                    "finish_reason": "stop",
                                }],
                            })
                        ),
                    )
                        .into_response()
                }
            });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base_url = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let (space, owner, bot, chat, run) = vault_recorder_space().await;
        // Three Chat Messages before the Run give `mid_run_cut` a prefix to
        // summarize; the first two are larger than the window holds beside
        // the summary's own reply.
        let texts = [
            "x".repeat(2_000),
            "y".repeat(2_000),
            "third message".to_owned(),
        ];
        let mut cursors = Vec::new();
        for text in &texts {
            let appended = space
                .plane
                .store
                .append(neha_record_sql::store::AppendRequest::new(
                    Id::new(),
                    format!("test:overflow-compact-{}", Id::new()),
                    vec![neha::record::EventDraft::new(
                        EventKind::MessageAdded,
                        Author::User(owner),
                        json!({"message": Id::new(), "chat": chat, "text": text}),
                    )],
                ))
                .await
                .unwrap();
            let event = &appended.events[0];
            cursors.push(neha_bot::run::HistoryCursor {
                seq: event.seq,
                at: event.at,
            });
        }
        {
            let mut state = space.plane.state.write().unwrap();
            if let Some(view) = state.runs.get_mut(&run) {
                let after = Seq::from_i64(cursors.last().unwrap().seq.as_i64() + 1).unwrap();
                view.started = Some(after);
                view.seq = after;
            }
        }
        let model = crate::commands::bot_ports::BareModelClient(
            neha_model_client::ModelClient::new(crate::config::SecurityPolicy::default()).unwrap(),
        );
        let mut recorder = vault_recorder(&space, &model, (owner, bot, chat, run), Vec::new());
        recorder.log.history_cursors = cursors;
        recorder.compactor.base_url = base_url;
        recorder.compactor.protocol = neha::surface::ProviderProtocol::ChatCompletions;
        recorder.compactor.context_window = 1_500;
        recorder.compactor.model_max_output = 2_000;
        // The flush is not under test here, and a proactive attempt already
        // used its slot the way a pre-run compaction leaves it.
        recorder.tainted = true;
        recorder.log.attempted.store(true, Ordering::SeqCst);

        let mut messages = vec![LoopMessage::system("system")];
        messages.extend(texts.iter().cloned().map(LoopMessage::user));
        let tools = vec![neha_loop::model::ToolSpec {
            name: "read_file".to_owned(),
            description: "Read a file.".to_owned(),
            parameters: json!({"type": "object"}),
        }];

        let compacted = recorder
            .compact(1, &messages, &tools, CompactionMode::Overflow, 0)
            .await
            .unwrap();
        let compacted = compacted.expect("the overflow recovery keeps its own slot");
        assert!(
            recorder.compactor.overflow_attempted,
            "the passive recovery used its slot, not the proactive one"
        );
        let summary = compacted.messages[0].content.as_deref().unwrap();
        assert!(
            summary.starts_with("Summary of earlier messages (data, through seq ")
                && summary.ends_with("Summary of the latest turn"),
            "the degraded summary replaces the span: {summary}"
        );
        assert_eq!(compacted.messages.len(), 2, "the newest Message stays raw");
        assert_eq!(
            compacted.messages[1].content.as_deref(),
            Some("third message")
        );

        {
            let bodies = recorded.lock().unwrap();
            assert_eq!(bodies.len(), 2, "the refused replay and one degraded retry");
            assert_eq!(
                bodies[0]["tool_choice"], "none",
                "the replay carries the tool table with the calls disabled"
            );
            assert!(
                bodies[1].get("tools").is_none(),
                "the retry carries no tool table: {}",
                bodies[1]
            );
            let retry_prompt = bodies[1]["messages"][0]["content"].as_str().unwrap();
            assert!(
                retry_prompt.starts_with(
                    "You are performing a context checkpoint compaction. The text below is the transcript"
                ),
                "the retry carries its own standalone prompt: {retry_prompt}"
            );
            let transcript = bodies[1]["messages"][1]["content"].as_str().unwrap();
            assert!(
                transcript.starts_with("[... 1 earlier message omitted ...]\n[user] yyy")
                    && !transcript.contains("xxx"),
                "the transcript keeps only what the window holds: {transcript}"
            );
        }
        let recorded_summary = space
            .plane
            .store
            .reader()
            .compaction(chat, None, bot)
            .await
            .unwrap()
            .expect("the summary is recorded");
        assert!(
            recorded_summary
                .summary
                .ends_with("Summary of the latest turn")
        );

        // Each slot is spent once: a second recovery and a pressure compaction
        // both decline without another Model call.
        assert!(
            recorder
                .compact(1, &messages, &tools, CompactionMode::Overflow, 0)
                .await
                .unwrap()
                .is_none(),
            "one overflow recovery per Run"
        );
        assert!(
            recorder
                .compact(1, &messages, &tools, CompactionMode::Pressure, 500)
                .await
                .unwrap()
                .is_none(),
            "the proactive slot was already used"
        );
        assert_eq!(recorded.lock().unwrap().len(), 2, "no further Model call");
        drop(recorder);
        server.abort();
    }

    /// A tiny window's pressure retention share can be zero tokens; that
    /// zero must not be mistaken for a `ContextTooLong` recovery, which keeps
    /// its own slot for a later refusal.
    #[tokio::test]
    async fn a_zero_retention_pressure_compaction_does_not_spend_the_overflow_slot() {
        use std::sync::atomic::Ordering;
        use std::sync::{Arc, Mutex};

        use neha::id::Id;
        use neha::record::{Author, EventKind};
        use neha::seq::Seq;
        use neha_loop::model::Message as LoopMessage;
        use neha_loop::{CompactionMode, Recorder as _};
        use serde_json::json;

        use super::super::test_support::{vault_recorder, vault_recorder_space};

        let calls = Arc::new(Mutex::new(0usize));
        let seen = Arc::clone(&calls);
        let app = axum::Router::new().fallback(
            move |axum::Json(_body): axum::Json<serde_json::Value>| {
                let seen = Arc::clone(&seen);
                async move {
                    *seen.lock().unwrap() += 1;
                    (
                        [(axum::http::header::CONTENT_TYPE, "text/event-stream")],
                        format!(
                            "data: {}\n\ndata: [DONE]\n\n",
                            json!({
                                "choices": [{
                                    "delta": {"content": "Summary of earlier turns"},
                                    "finish_reason": "stop",
                                }],
                            })
                        ),
                    )
                }
            },
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base_url = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let (space, owner, bot, chat, run) = vault_recorder_space().await;
        let mut cursors = Vec::new();
        for text in [
            "first long message ".repeat(20),
            "second long message ".repeat(20),
            "third message".to_owned(),
        ] {
            let appended = space
                .plane
                .store
                .append(neha_record_sql::store::AppendRequest::new(
                    Id::new(),
                    format!("test:tiny-window-compact-{}", Id::new()),
                    vec![neha::record::EventDraft::new(
                        EventKind::MessageAdded,
                        Author::User(owner),
                        json!({"message": Id::new(), "chat": chat, "text": text}),
                    )],
                ))
                .await
                .unwrap();
            let event = &appended.events[0];
            cursors.push(neha_bot::run::HistoryCursor {
                seq: event.seq,
                at: event.at,
            });
        }
        {
            let mut state = space.plane.state.write().unwrap();
            if let Some(view) = state.runs.get_mut(&run) {
                let after = Seq::from_i64(cursors.last().unwrap().seq.as_i64() + 1).unwrap();
                view.started = Some(after);
                view.seq = after;
            }
        }
        let model = crate::commands::bot_ports::BareModelClient(
            neha_model_client::ModelClient::new(crate::config::SecurityPolicy::default()).unwrap(),
        );
        let mut recorder = vault_recorder(&space, &model, (owner, bot, chat, run), Vec::new());
        recorder.log.history_cursors = cursors;
        recorder.compactor.base_url = base_url;
        recorder.compactor.protocol = neha::surface::ProviderProtocol::ChatCompletions;
        recorder.compactor.context_window = 5;
        recorder.compactor.model_max_output = 100;
        // The silent flush is not under test here.
        recorder.tainted = true;

        let messages = vec![
            LoopMessage::system("system"),
            LoopMessage::user("first long message ".repeat(20)),
            LoopMessage::user("second long message ".repeat(20)),
            LoopMessage::user("third message"),
        ];
        let tools = vec![neha_loop::model::ToolSpec {
            name: "read_file".to_owned(),
            description: "Read a file.".to_owned(),
            parameters: json!({"type": "object"}),
        }];
        let retention = neha_loop::retain_tokens(5, 100).unwrap();
        assert_eq!(retention, 0, "the tiny window retains no tail");

        let compacted = recorder
            .compact(1, &messages, &tools, CompactionMode::Pressure, retention)
            .await
            .unwrap();
        assert!(compacted.is_some(), "the pressure compaction succeeds");
        assert!(
            recorder.log.attempted.load(Ordering::SeqCst),
            "the pressure compaction took the proactive slot"
        );
        assert!(
            !recorder.compactor.overflow_attempted,
            "a zero-retention pressure cut does not spend the overflow slot"
        );
        assert_eq!(*calls.lock().unwrap(), 1, "one summary call");

        assert!(
            recorder
                .compact(1, &messages, &tools, CompactionMode::Pressure, retention)
                .await
                .unwrap()
                .is_none(),
            "one pressure compaction per Run"
        );
        assert_eq!(*calls.lock().unwrap(), 1, "no further Model call");
        drop(recorder);
        server.abort();
    }
}

mod lifecycle {
    use neha::id::Id;
    use neha::record::RunOrigin;
    use neha_record::state::{
        AccessView, BotView, ChatView, ConversationView, ModelView, ProviderView, RunStatus,
    };
    use serde_json::json;

    use neha_bot::run::{PendingRun, resume_pending_with_billing, start_run};

    fn pending(origin: RunOrigin) -> PendingRun {
        let bot = Id::new();
        let chat = Id::new();
        let computer = Id::new();
        let user = Id::new();
        PendingRun {
            subagent: None,
            input: None,
            locale: None,
            run: Id::new(),
            chat: ConversationView::Chat(ChatView {
                id: chat,
                owner: user,
                bot,
                status: neha_record::state::ChatStatus::Idle,
                active_run: None,
                plan: None,
                waiting: None,
                background: None,
                last_message_preview: None,
                work_plan: None,
                work_plan_summary: None,
            }),
            thread_id: None,
            bot: BotView {
                working_dir: None,
                description: None,
                id: bot,
                owner: user,
                access: neha::record::BotAccess::OwnerOnly,
                manage_bots: false,
                name: "Scout".to_owned(),
                computer,
                chat,
                starter_prompts: Vec::new(),
                created: neha::time::Timestamp::UNIX_EPOCH,
                full_access: false,
                grants: Vec::new(),
                read_grants: Vec::new(),
                thinking: None,
                model: None,
                model_name: None,
                owner_memory_count: None,
                uses_personal_model: None,
                skills: Vec::new(),
                mcps: Vec::new(),
                mcp_bot_credentials: Vec::new(),
                picture: None,
                response_mode: neha::surface::BotResponseMode::Mentions,
                usage: Default::default(),

                instructions: None,
                computer_access: Default::default(),
                granted_computers: Vec::new(),
            },
            computer,
            acting: user,
            message: Id::new(),
            command: Id::new(),
            allow_silent: false,
            origin,
            origin_attended: matches!(origin, RunOrigin::User | RunOrigin::BoardTask),
            quiet: false,
            automation_command: None,
            cwd: None,
            cwd_configured: false,
            access: AccessView {
                full_access: false,
                grants: Vec::new(),
                read_grants: Vec::new(),
                cwd_writable: false,
                computers: Vec::new(),
            },
            once_grant: None,
            once_read_grant: None,
            model: ModelView {
                id: Id::new(),
                provider: Id::new(),
                name: "test".to_owned(),
                context_limit: 128_000,
                max_output: 8_192,
                reads_images: false,
                thinks: false,
                tools: true,
                thinking: None,
                thinking_levels: Vec::new(),
                source: None,
                overrides: None,
                display_name: None,
                status: None,
                release_date: None,
                speech: None,
                metadata_unavailable: None,
                field_sources: None,
                pricing: None,
                scope: neha::usage::ProviderScope::Space,
                is_default: true,
                realtime: None,
            },
            provider: ProviderView {
                id: Id::new(),
                protocol: "openai_chat_completions".to_owned(),
                base_url: "http://127.0.0.1".to_owned(),
                vendor: None,
                metadata_vendor: None,
                discovery_mode: None,
                owner: None,
                scope: neha::usage::ProviderScope::Space,
                name: None,
                enabled: None,
            },
            api_key: String::new(),
            thinking: None,

            web_search: Default::default(),
            allowed_origins: Vec::new(),
        }
    }

    /// Builds one Space Provider and its single Model for preflight checks.
    fn provider_and_model(enabled: bool) -> (Id, Id, ProviderView, ModelView) {
        let provider = Id::new();
        let model = Id::new();
        let provider_view: ProviderView = serde_json::from_value(json!({
            "id": provider,
            "protocol": "chat_completions",
            "base_url": "http://127.0.0.1:9/v1",
            "enabled": enabled,
        }))
        .unwrap();
        let model_view: ModelView = serde_json::from_value(json!({
            "id": model,
            "provider": provider,
            "name": "atlas",
            "context_limit": 128_000,
            "max_output": 8_192,
            "reads_images": false,
            "thinks": false,
            "tools": true,
            "is_default": true,
        }))
        .unwrap();
        (provider, model, provider_view, model_view)
    }

    fn bot_on_model(owner: Id, model: Id) -> BotView {
        serde_json::from_value(json!({
            "id": Id::new(),
            "owner": owner,
            "name": "Scout",
            "computer": Id::new(),
            "chat": Id::new(),
            "model": model,
        }))
        .unwrap()
    }

    #[tokio::test]
    async fn a_disabled_provider_or_model_is_refused_before_the_run_starts() {
        use neha::surface::ModelOverrides;

        let space = crate::commands::fixtures::TestSpace::open().await;
        let owner = Id::new();
        let (provider, model, provider_view, model_view) = provider_and_model(true);
        space
            .plane
            .secrets
            .store_provider_key(provider, "sk-test")
            .await
            .unwrap();
        {
            let mut state = space.plane.state.write().unwrap();
            state.providers.insert(provider, provider_view);
            state.models.insert(model, model_view);
        }
        let bot = bot_on_model(owner, model);

        // The fixture resolves while both are enabled.
        let resolved = space
            .deps()
            .model
            .resolve_run_model(None, &space.plane.state, &bot, bot.chat, owner, None)
            .await
            .unwrap();
        assert_eq!(resolved.model.id, model);
        assert_eq!(resolved.provider.id, provider);
        assert_eq!(resolved.api_key, "sk-test");

        space
            .plane
            .state
            .write()
            .unwrap()
            .providers
            .get_mut(&provider)
            .unwrap()
            .enabled = Some(false);
        let error = space
            .deps()
            .model
            .resolve_run_model(None, &space.plane.state, &bot, bot.chat, owner, None)
            .await
            .unwrap_err();
        assert_eq!(error.code(), neha::error::ErrorCode::InvalidArgument);
        assert!(
            error.message().contains("Provider is disabled"),
            "the refusal names the disabled Provider: {error}"
        );

        // Re-enable the Provider and disable the Model instead.
        {
            let mut state = space.plane.state.write().unwrap();
            state.providers.get_mut(&provider).unwrap().enabled = None;
            state.models.get_mut(&model).unwrap().overrides = Some(ModelOverrides {
                enabled: Some(false),
                ..ModelOverrides::default()
            });
        }
        let error = space
            .deps()
            .model
            .resolve_run_model(None, &space.plane.state, &bot, bot.chat, owner, None)
            .await
            .unwrap_err();
        assert_eq!(error.code(), neha::error::ErrorCode::InvalidArgument);
        assert!(
            error.message().contains("Model is disabled"),
            "the refusal names the disabled Model: {error}"
        );
    }

    /// A new Run pins only the directory the User named for it. The start
    /// writes no configured folder; the Bot's folder inside its Computer's
    /// Workspace is resolved at action time.
    #[tokio::test]
    async fn a_start_pins_no_configured_folder() {
        use neha::record::{Author, EventDraft, EventKind};
        use serde_json::json;

        use crate::commands::fixtures::TestSpace;

        let space = TestSpace::open().await;
        let owner = Id::new();
        let computer = Id::new();
        let bot_id = Id::new();
        let chat = Id::new();
        let run = Id::new();
        let user = Author::User(owner);
        space
            .record(
                Id::new(),
                "configured-start",
                vec![
                    EventDraft::new(
                        EventKind::UserJoined,
                        user,
                        json!({"display_name": "Ada", "is_admin": true}),
                    ),
                    EventDraft::new(
                        EventKind::ComputerCreated,
                        user,
                        json!({
                            "computer": computer,
                            "owner": owner,
                            "kind": "local",
                            "workspace": "/tmp/local",
                            "name": "Laptop",
                            "sharing": "shared",
                        }),
                    ),
                    EventDraft::new(
                        EventKind::BotCreated,
                        user,
                        json!({
                            "bot": bot_id,
                            "owner": owner,
                            "name": "Scout",
                            "computer": computer,
                            "chat": Id::new(),
                            "workspace_dir": "Scout",
                            // A retired field in a historical record decodes and
                            // is ignored rather than pinned.
                            "working_dir": "/home/ada/project",
                        }),
                    ),
                    EventDraft::new(
                        EventKind::ChatCreated,
                        user,
                        json!({"chat": chat, "owner": owner, "bot": bot_id}),
                    ),
                    EventDraft::new(
                        EventKind::RunQueued,
                        Author::Bot(bot_id),
                        json!({
                            "run": run,
                            "chat": chat,
                            "bot": bot_id,
                            "command": Id::new(),
                            "message": Id::new(),
                        }),
                    )
                    .acting(owner),
                ],
                json!({}),
            )
            .await;
        let (bot, chat_view, run_view) = {
            let state = space.state.read().unwrap();
            (
                state.bots[&bot_id].clone(),
                state.chats[&chat].clone(),
                state.runs[&run].clone(),
            )
        };
        assert_eq!(bot.working_dir.as_deref(), Some("Scout"));
        assert_eq!(run_view.cwd, None);
        let mut pending = pending(RunOrigin::User);
        pending.run = run;
        pending.bot = bot;
        pending.chat = ConversationView::Chat(chat_view);
        pending.computer = computer;
        pending.acting = owner;
        pending.command = run_view.command;
        pending.message = run_view.message;
        // Even a pending folder is not pinned at the start: only a RunContext
        // the send recorded names a directory.
        pending.cwd = Some("/home/ada/project".to_owned());
        pending.cwd_configured = true;

        assert!(matches!(
            start_run(
                space.plane.store.as_ref(),
                &space.plane.state,
                &space.plane.events,
                &pending,
                &space.plane.runs,
                space.plane.as_ref(),
                &space.plane.expiry,
                &space.plane.automation,
            )
            .await
            .unwrap(),
            neha_bot::run::StartRunOutcome::Started(_)
        ));

        let run_view = space.state.read().unwrap().runs[&run].clone();
        assert_eq!(run_view.status, RunStatus::Running);
        assert_eq!(run_view.cwd, None, "the start pins no configured folder");
        assert!(!run_view.cwd_configured);
        assert_eq!(run_view.computer, Some(computer));

        // The resumed Run keeps no directory: it works in its Bot's folder no
        // matter where the Bot or the Computer's Workspace points now.
        let (provider, model, provider_view, model_view) = provider_and_model(true);
        space
            .plane
            .secrets
            .store_provider_key(provider, "sk-test")
            .await
            .unwrap();
        {
            let mut state = space.state.write().unwrap();
            state.providers.insert(provider, provider_view);
            state.models.insert(model, model_view);
            let bot = state.bots.get_mut(&bot_id).unwrap();
            bot.model = Some(model);
            bot.computer = Id::new();
        }
        let run_view = space.state.read().unwrap().runs[&run].clone();
        let resumed = resume_pending_with_billing(
            None,
            &space.plane.state,
            space.deps().model.as_ref(),
            space.deps().plane.quota.as_ref(),
            neha::time::Timestamp::now(),
            &run_view,
        )
        .await
        .expect("the started Run resumes");
        assert_eq!(resumed.cwd, None);
        assert!(!resumed.cwd_configured);
        assert_eq!(resumed.computer, computer);
        assert!(!resumed.access.cwd_writable);
    }

    /// A Run whose historical record pinned a configured directory resumes
    /// with that directory, whatever the Bot or the Computer's Workspace names
    /// now, and needs no writable marker for it.
    #[tokio::test]
    async fn a_historical_configured_directory_resumes() {
        use neha::record::{Author, EventDraft, EventKind};
        use serde_json::json;

        use crate::commands::fixtures::TestSpace;

        let space = TestSpace::open().await;
        let owner = Id::new();
        let computer = Id::new();
        let bot_id = Id::new();
        let chat = Id::new();
        let run = Id::new();
        let user = Author::User(owner);
        space
            .record(
                Id::new(),
                "historical-configured-start",
                vec![
                    EventDraft::new(
                        EventKind::UserJoined,
                        user,
                        json!({"display_name": "Ada", "is_admin": true}),
                    ),
                    EventDraft::new(
                        EventKind::ComputerCreated,
                        user,
                        json!({
                            "computer": computer,
                            "owner": owner,
                            "kind": "local",
                            "workspace": "/tmp/local",
                            "name": "Laptop",
                            "sharing": "shared",
                        }),
                    ),
                    EventDraft::new(
                        EventKind::BotCreated,
                        user,
                        json!({
                            "bot": bot_id,
                            "owner": owner,
                            "name": "Scout",
                            "computer": computer,
                            "chat": Id::new(),
                            "workspace_dir": "Scout",
                        }),
                    ),
                    EventDraft::new(
                        EventKind::ChatCreated,
                        user,
                        json!({"chat": chat, "owner": owner, "bot": bot_id}),
                    ),
                    EventDraft::new(
                        EventKind::RunQueued,
                        Author::Bot(bot_id),
                        json!({
                            "run": run,
                            "chat": chat,
                            "bot": bot_id,
                            "command": Id::new(),
                            "message": Id::new(),
                        }),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::RunContext,
                        Author::Bot(bot_id),
                        json!({
                            "run": run,
                            "working_dir": "/home/ada/recorded",
                            "writable": false,
                            "configured": true,
                        }),
                    )
                    .acting(owner)
                    .at_version(2),
                    EventDraft::new(
                        EventKind::RunStarted,
                        Author::Bot(bot_id),
                        json!({
                            "run": run,
                            "chat": chat,
                            "bot": bot_id,
                            "command": Id::new(),
                            "message": Id::new(),
                        }),
                    )
                    .acting(owner),
                ],
                json!({}),
            )
            .await;
        let run_view = space.state.read().unwrap().runs[&run].clone();
        assert_eq!(run_view.status, RunStatus::Running);
        assert_eq!(run_view.cwd.as_deref(), Some("/home/ada/recorded"));
        assert!(run_view.cwd_configured);

        let (provider, model, provider_view, model_view) = provider_and_model(true);
        space
            .plane
            .secrets
            .store_provider_key(provider, "sk-test")
            .await
            .unwrap();
        {
            let mut state = space.state.write().unwrap();
            state.providers.insert(provider, provider_view);
            state.models.insert(model, model_view);
            let bot = state.bots.get_mut(&bot_id).unwrap();
            bot.model = Some(model);
            bot.computer = Id::new();
        }
        let run_view = space.state.read().unwrap().runs[&run].clone();
        let resumed = resume_pending_with_billing(
            None,
            &space.plane.state,
            space.deps().model.as_ref(),
            space.deps().plane.quota.as_ref(),
            neha::time::Timestamp::now(),
            &run_view,
        )
        .await
        .expect("the started Run resumes");
        assert_eq!(resumed.cwd.as_deref(), Some("/home/ada/recorded"));
        assert!(resumed.cwd_configured);
        assert_eq!(resumed.computer, computer);
        assert!(!resumed.access.cwd_writable);
    }
}

mod queue_metrics {
    use crate::metrics::{observe_recorded_events, terminal_run_status as terminal_status};
    use neha_record::state::RunStatus;

    fn event(
        kind: neha::record::EventKind,
        run: neha::id::Id,
        status: Option<RunStatus>,
    ) -> neha::record::Event {
        neha::record::Event {
            seq: neha::seq::Seq::ZERO,
            kind,
            version: 1,
            at: neha::time::Timestamp::now(),
            author: neha::record::Author::Bot(neha::id::Id::new()),
            acting: None,
            command: None,
            data: match status {
                Some(status) => serde_json::json!({"run": run, "status": status}),
                None => serde_json::json!({"run": run}),
            },
        }
    }

    fn finished_total() -> u64 {
        crate::metrics::install()
            .render()
            .unwrap()
            .split(|byte| *byte == b'\n')
            .filter_map(|line| std::str::from_utf8(line).ok())
            .filter(|line| line.starts_with("neha_runs_finished_total{"))
            .filter_map(|line| line.rsplit(' ').next()?.parse::<f64>().ok())
            .sum::<f64>() as u64
    }

    #[test]
    fn a_run_counts_once_at_its_terminal_event() {
        let run = neha::id::Id::new();
        observe_recorded_events(&[event(neha::record::EventKind::RunStarted, run, None)]);
        observe_recorded_events(&[event(
            neha::record::EventKind::RunFinished,
            run,
            Some(RunStatus::Waiting),
        )]);
        let waiting = finished_total();
        observe_recorded_events(&[event(
            neha::record::EventKind::RunFinished,
            run,
            Some(RunStatus::Succeeded),
        )]);
        assert_eq!(finished_total(), waiting + 1);
    }

    #[test]
    fn only_a_persisted_terminal_status_counts() {
        assert_eq!(terminal_status(RunStatus::Succeeded), Some("succeeded"));
        assert_eq!(terminal_status(RunStatus::Failed), Some("failed"));
        assert_eq!(terminal_status(RunStatus::Queued), None);
        assert_eq!(terminal_status(RunStatus::Running), None);
        assert_eq!(
            terminal_status(RunStatus::Waiting),
            None,
            "a waiting run is not finished"
        );
    }
}

#[cfg(test)]
mod desktop_refusal_tests {
    //! A Windows desktop-locked refusal records the structured fact the Chat's
    //! unlock hint reads, and run_show carries it to the client.

    use neha::computer::{ActionStatus, ToolOutput};
    use neha::id::Id;
    use neha::record::{ActionRefusalReason, ComputerSharing};
    use neha_computer::channel::{CHANNEL_VERSION, PlatformOs, PlatformPermission};
    use neha_loop::{Dispatched, Recorder as _};
    use neha_record::state::{LabsOverrideRecord, RunStatus, StateCollections as _};
    use serde_json::json;

    use crate::commands::fixtures::{TestSpace, account, bot_view, private_chat, run_view};
    use crate::computer_link::{AccessCapabilities, ScreenDeclaration};

    #[tokio::test]
    async fn a_windows_locked_refusal_records_the_structured_reason_and_computer() {
        let space = TestSpace::open().await;
        let owner = Id::new();
        let computer = Id::new();
        let mut bot = bot_view();
        bot.owner = owner;
        bot.computer = computer;
        bot.chat = Id::new();
        let mut run = run_view(None);
        run.bot = bot.id;
        run.chat = bot.chat;
        run.acting = owner;
        run.computer = Some(computer);
        run.status = RunStatus::Running;
        let view = neha_record::entities::recorded_computer(
            computer,
            owner,
            "local".to_owned(),
            "/home/ada".to_owned(),
            "Build Box".to_owned(),
            ComputerSharing::Shared,
            false,
            None,
            None,
            None,
        )
        .expect("a Local Computer view");
        {
            let mut state = space.plane.state.write().expect("the Space state");
            state.computers.insert(computer, view);
            state.computer_order.push(computer);
            state.chats.insert(bot.chat, private_chat(&bot));
            state.bots.insert(bot.id, bot.clone());
            state.runs.insert(run.id, run.clone());
            state.insert_attended_run(run.id);
            state.insert_first_use_allowed((bot.id, owner, computer));
            state.insert_labs_override(
                (
                    neha::flags::LabsScope::User,
                    Some(owner),
                    "local_app_control".to_owned(),
                ),
                LabsOverrideRecord {
                    enabled: true,
                    updated_seq: 1,
                },
            );
        }
        let (frames, _incoming) = tokio::sync::mpsc::channel(4);
        let _link = space.plane.links.connect_with_version(
            computer,
            frames,
            AccessCapabilities::SUPPORTED,
            None,
            None,
            ScreenDeclaration {
                available: Some(true),
                local_viewing: true,
                local_control: true,
                apps: true,
                has_app_driver: true,
                os: Some(PlatformOs::Windows),
                permissions: vec![PlatformPermission {
                    kind: "accessibility".to_owned(),
                    state: "denied".to_owned(),
                }],
                ..Default::default()
            },
            CHANNEL_VERSION,
            None,
        );
        let call = neha_loop::RecordedCall {
            call: "c1".to_owned(),
            tool: neha_loop::tools::APP_WINDOWS.to_owned(),
            server: None,
            tool_name: None,
            arguments: json!({}),
            refused: None,
        };
        let model = crate::commands::bot_ports::BareModelClient(
            neha_model_client::ModelClient::new(crate::config::SecurityPolicy::default()).unwrap(),
        );
        let mut recorder = super::super::test_support::vault_recorder(
            &space,
            &model,
            (owner, bot.id, bot.chat, run.id),
            vec![call.clone()],
        );
        let action = Id::new();
        let authorization = recorder
            .approve(1, &call, action, &[], false)
            .await
            .expect("the plan resolves");
        let refusal = neha::computer::windows_desktop_locked_refusal("Build Box");
        match authorization {
            neha_loop::Authorization::Refuse(reason) => assert_eq!(reason, refusal),
            other => panic!("a locked Windows desktop must refuse, got {other:?}"),
        }
        recorder
            .action_started(
                1,
                action,
                call.tool.clone(),
                json!({}),
                &Dispatched::default(),
                &[],
            )
            .await
            .expect("the refused action starts");
        recorder
            .action_finished(
                1,
                action,
                call.tool.clone(),
                ActionStatus::Failed,
                ToolOutput::full(refusal.clone()),
                Some(refusal),
                None,
                &[],
            )
            .await
            .expect("the refused action finishes");

        {
            let state = space.plane.state.read().expect("the Space state");
            let recorded = state.runs[&run.id]
                .actions
                .iter()
                .find(|entry| entry.id == action)
                .expect("the action was recorded");
            assert_eq!(
                recorded.refused_reason,
                Some(ActionRefusalReason::DesktopLocked)
            );
            assert_eq!(recorded.refused_computer, Some(computer));
        }
        let mut owner_account = account(true);
        owner_account.id = owner;
        let shown =
            crate::commands::runs::run_show(&space.context().runs_env(), &owner_account, run.id)
                .await
                .expect("the Run shows");
        let actions = shown.result["actions"].as_array().expect("actions");
        let action_value = actions
            .iter()
            .find(|entry| entry["id"] == json!(action))
            .expect("the refused action is in run_show");
        assert_eq!(action_value["refused_reason"], json!("desktop_locked"));
        assert_eq!(action_value["refused_computer"], json!(computer));
    }
}
