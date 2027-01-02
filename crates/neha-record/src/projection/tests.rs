//! Equivalence of the macro-generated projection row accessors against the
//! Serde serialization of the same rows.

use serde::Serialize;
use serde_json::Value;

use super::*;
use neha::id::Id;
use neha::memory::MemoryScope;
use neha::seq::Seq;

fn sample<T: ProjectionRow + Serialize + 'static>(row: T) -> (Box<dyn ProjectionRow>, Value) {
    let json = serde_json::to_value(&row).expect("sample row serializes");
    (Box::new(row), json)
}

/// One representative row per projection table, with distinct scalar values
/// and both populated and NULL optional columns.
fn sample_rows() -> Vec<(Box<dyn ProjectionRow>, Value)> {
    vec![
        sample(BotRow {
            bot_id: "bot_id-1".to_owned(),
            owner_id: "owner_id-2".to_owned(),
            access_json: "access_json-3".to_owned(),
            manage_bots: 12,
            name: "name-5".to_owned(),
            description: Some("description-6".to_owned()),
            instructions: None,
            workspace_dir: Some("workspace_dir-8".to_owned()),
            computer_id: "computer_id-9".to_owned(),
            chat_id: "chat_id-10".to_owned(),
            created: 33,
            full_access: 36,
            grants_json: "grants_json-13".to_owned(),
            read_grants_json: "read_grants_json-14".to_owned(),
            computer_access_json: "computer_access_json-15".to_owned(),
            thinking: None,
            model_id: Some("model_id-17".to_owned()),
            model_name: None,
            skills_json: "skills_json-19".to_owned(),
            mcps_json: "mcps_json-20".to_owned(),
            picture_json: Some("picture_json-21".to_owned()),
            response_mode: "response_mode-22".to_owned(),
            starter_prompts_json: None,
        }),
        sample(ComputerRow {
            computer_id: "computer_id-24".to_owned(),
            owner_id: "owner_id-25".to_owned(),
            kind: "kind-26".to_owned(),
            workspace: Some("workspace-27".to_owned()),
            name: "name-28".to_owned(),
            sharing: "sharing-29".to_owned(),
            is_space: 90,
            ssh_json: None,
            execution_policy: Some("execution_policy-32".to_owned()),
            screen_geometry: None,
            update_policy: None,
            app_grants_json: Some("app_grants_json-33".to_owned()),
            require_foreground_consent: Some(93),
        }),
        sample(ComputerGrantRow {
            computer_id: "computer_id-34".to_owned(),
            bot_id: "bot_id-35".to_owned(),
        }),
        sample(ChatRow {
            chat_id: "chat_id-36".to_owned(),
            owner_id: "owner_id-37".to_owned(),
            bot_id: "bot_id-38".to_owned(),
            status: "status-39".to_owned(),
            active_run_id: Some("active_run_id-40".to_owned()),
            plan_json: None,
            waiting_json: Some("waiting_json-42".to_owned()),
            failed: 129,
            work_plan_json: None,
            work_plan_updated_at: None,
        }),
        sample(GroupRow {
            group_id: "group_id-44".to_owned(),
            owner_id: "owner_id-45".to_owned(),
            name: "name-46".to_owned(),
            description: None,
            created: 144,
            everyone_role: Some("everyone_role-49".to_owned()),
            status: "status-50".to_owned(),
            active_runs_json: "active_runs_json-51".to_owned(),
            deleted_bots_json: "deleted_bots_json-52".to_owned(),
            board_id: None,
            archived: 0,
            canvas_json: Some("canvas_json-54".to_owned()),
            failed: 165,
        }),
        sample(GroupMemberRow {
            group_id: "group_id-56".to_owned(),
            member_kind: "member_kind-57".to_owned(),
            member_id: "member_id-58".to_owned(),
            role: "role-59".to_owned(),
            added_by: None,
            subscription: Some("subscription-61".to_owned()),
            ordinal: 186,
        }),
        sample(BoardRow {
            board_id: "board_id-63".to_owned(),
            owner_id: "owner_id-64".to_owned(),
            name: "name-65".to_owned(),
            description: None,
            claimants_json: "claimants_json-67".to_owned(),
            tags_json: "tags_json-68".to_owned(),
            created: 207,
            standalone: 210,
            everyone_role: Some("everyone_role-71".to_owned()),
            archived: 216,
            canvas_json: None,
            deleted_bots_json: "deleted_bots_json-74".to_owned(),
            failed: 225,
        }),
        sample(BoardGrantRow {
            board_id: "board_id-76".to_owned(),
            principal_kind: "principal_kind-77".to_owned(),
            principal_id: "principal_id-78".to_owned(),
            role: "role-79".to_owned(),
            added_by: Some("added_by-80".to_owned()),
            subscription: None,
            ordinal: 246,
        }),
        sample(AutomationRow {
            work_id: "work_id-83".to_owned(),
            bot_id: "bot_id-84".to_owned(),
            conversation_id: "conversation_id-85".to_owned(),
            creator_id: "creator_id-86".to_owned(),
            name: "name-87".to_owned(),
            trigger_json: "trigger_json-88".to_owned(),
            prompt: "prompt-89".to_owned(),
            prompt_author_id: Some("prompt_author_id-90".to_owned()),
            time_zone: "time_zone-91".to_owned(),
            paused: 276,
            done: 279,
            next_due: None,
            failures: 285,
            seq: 288,
            trigger_generation: 291,
            last_failed_run_id: Some("last_failed_run_id-98".to_owned()),
            fingerprint: None,
        }),
        sample(SpaceSettingsRow {
            singleton: "singleton-100".to_owned(),
            default_thinking: Some("default_thinking-101".to_owned()),
            review_model_id: None,
            welcome_bot_setting: Some(309),
            automations_paused: 312,
            allow_personal_providers_setting: None,
            web_search_json: None,
            desktop_quotas_json: Some("desktop_quotas_json-106".to_owned()),
            limits_json: Some("limits_json-107".to_owned()),
            user_order_json: "user_order_json-108".to_owned(),
            computer_order_json: "computer_order_json-108".to_owned(),
            group_order_json: "group_order_json-109".to_owned(),
            updated_seq: 330,
        }),
        sample(SpaceUserRow {
            user_id: "user_id-111".to_owned(),
            display_name: "display_name-112".to_owned(),
            role: "role-113".to_owned(),
            authenticator: 342,
            updated_seq: 345,
        }),
        sample(ProviderRow {
            provider_id: "provider_id-116".to_owned(),
            protocol: "protocol-117".to_owned(),
            base_url: "base_url-118".to_owned(),
            vendor: None,
            metadata_vendor: Some("metadata_vendor-120".to_owned()),
            discovery_mode: None,
            owner_id: Some("owner_id-122".to_owned()),
            scope: "scope-123".to_owned(),
            name: None,
            enabled: Some(375),
        }),
        sample(ModelRow {
            model_id: "model_id-126".to_owned(),
            provider_id: "provider_id-127".to_owned(),
            name: "name-128".to_owned(),
            context_limit: 387,
            max_output: 390,
            reads_images: 393,
            thinks: 396,
            tools: 399,
            thinking_json: None,
            thinking_levels_json: "thinking_levels_json-135".to_owned(),
            source_json: Some("source_json-136".to_owned()),
            overrides_json: None,
            display_name: Some("display_name-138".to_owned()),
            status: None,
            release_date: Some("release_date-140".to_owned()),
            metadata_unavailable: None,
            field_sources_json: Some("field_sources_json-142".to_owned()),
            pricing_json: None,
            scope: "scope-144".to_owned(),
            is_default: 435,
        }),
        sample(ApprovalRuleRow {
            rule_id: "rule_id-146".to_owned(),
            bot_id: "bot_id-147".to_owned(),
            user_id: "user_id-148".to_owned(),
            effect: "effect-149".to_owned(),
            tool: "tool-150".to_owned(),
            command_prefix: Some("command_prefix-151".to_owned()),
            path_prefix: None,
            server_id: Some("server_id-153".to_owned()),
            skill_id: None,
            script: Some("script-155".to_owned()),
            screen: 468,
            app_computer_id: None,
            computer_id: Some("computer_id-158".to_owned()),
            seq: 477,
            ordinal: 480,
        }),
        sample(SkillRow {
            skill_id: "skill_id-161".to_owned(),
            library: "library-162".to_owned(),
            bot_id: None,
            name: "name-164".to_owned(),
            description: "description-165".to_owned(),
            body: "body-166".to_owned(),
            scripts_json: "scripts_json-167".to_owned(),
            references_json: "references_json-168".to_owned(),
            assets_json: "assets_json-169".to_owned(),
            by_user_id: "by_user_id-170".to_owned(),
            plugin_id: Some("plugin_id-171".to_owned()),
            seq: 516,
            ordinal: 519,
        }),
        sample(McpRow {
            server_id: "server_id-174".to_owned(),
            name: "name-175".to_owned(),
            url: None,
            command: Some("command-177".to_owned()),
            args_json: "args_json-178".to_owned(),
            env_json: "env_json-179".to_owned(),
            cwd: None,
            data_cwd: 543,
            scope: "scope-182".to_owned(),
            user_id: Some("user_id-183".to_owned()),
            by_user_id: "by_user_id-184".to_owned(),
            plugin_id: None,
            headers_json: "headers_json-186".to_owned(),
            oauth_client_json: Some("oauth_client_json-187".to_owned()),
            user_oauth_clients_json: Some("user_oauth_clients_json-188".to_owned()),
            auth_required: 564,
            seq: 567,
            ordinal: 570,
        }),
        sample(PluginRow {
            plugin_id: "plugin_id-191".to_owned(),
            name: "name-192".to_owned(),
            version: None,
            digest: "digest-194".to_owned(),
            commit_sha: Some("commit_sha-195".to_owned()),
            source: "source-196".to_owned(),
            source_identity: None,
            enabled: 594,
            servers_json: "servers_json-199".to_owned(),
            skills_json: "skills_json-200".to_owned(),
            skipped_json: "skipped_json-201".to_owned(),
            seq: 606,
            ordinal: 609,
        }),
        sample(VaultEntryRow {
            entry_id: "entry_id-204".to_owned(),
            owner_id: "owner_id-205".to_owned(),
            kind: "kind-206".to_owned(),
            name: "name-207".to_owned(),
            label: "label-208".to_owned(),
            hint: "hint-209".to_owned(),
            bots_json: "bots_json-210".to_owned(),
            template: Some("template-211".to_owned()),
            schema_json: None,
            values_json: Some("values_json-213".to_owned()),
            ephemeral_run_id: None,
            sealed_id: Some("sealed_id-215".to_owned()),
            seq: 648,
            ordinal: 651,
            last_used_at: None,
            last_used_by_bot_id: Some("last_used_by_bot_id-219".to_owned()),
        }),
        sample(UserPreferenceRow {
            user_id: "user_id-220".to_owned(),
            in_flight_mode: None,
            approval_mode: Some("approval_mode-222".to_owned()),
            primary_bot_id: None,
            primary_bot_initialized: 672,
            web_search_json: None,
        }),
        sample(NotificationMuteRow {
            user_id: "user_id-225".to_owned(),
            scope_json: "scope_json-226".to_owned(),
            muted: 681,
        }),
        sample(ApprovalExceptionRow {
            user_id: "user_id-228".to_owned(),
            id: "id-229".to_owned(),
            effect: "effect-230".to_owned(),
            text: "text-231".to_owned(),
            enabled: 696,
            created_at: 699,
        }),
        sample(LabsOverrideRow {
            scope: "scope-234".to_owned(),
            user_id: "user_id-235".to_owned(),
            flag_key: "flag_key-236".to_owned(),
            enabled: 711,
            updated_seq: 714,
        }),
        sample(FirstUseConsentRow {
            bot_id: "bot_id-239".to_owned(),
            user_id: "user_id-240".to_owned(),
            computer_id: "computer_id-241".to_owned(),
        }),
        sample(ScriptRunConsentRow {
            bot_id: "bot_id-242".to_owned(),
            user_id: "user_id-243".to_owned(),
            skill_id: "skill_id-244".to_owned(),
            script: "script-245".to_owned(),
        }),
        sample(OwnerComputerConsentRow {
            owner_id: "owner_id-246".to_owned(),
            computer_id: "computer_id-247".to_owned(),
        }),
        sample(ScreenGenerationRow {
            computer_id: "computer_id-248".to_owned(),
            bot_key: "bot_key-249".to_owned(),
            generation: 750,
        }),
        sample(ScreenMoveRow {
            bot_id: "bot_id-251".to_owned(),
            from_computer_id: "from_computer_id-252".to_owned(),
        }),
        sample(ActiveRunRow {
            run_id: "run_id-253".to_owned(),
            chat_id: "chat_id-254".to_owned(),
            bot_id: "bot_id-255".to_owned(),
            status: "status-256".to_owned(),
            state_json: "state_json-257".to_owned(),
        }),
        sample(ActiveRunEntryRow {
            run_id: "run_id-258".to_owned(),
            entry_kind: "entry_kind-259".to_owned(),
            entry_key: "entry_key-260".to_owned(),
            data_json: "data_json-261".to_owned(),
        }),
        sample(MessageRow {
            message_id: "message_id-262".to_owned(),
            chat_id: "chat_id-263".to_owned(),
            thread_id: Some("thread_id-264".to_owned()),
            run_id: None,
            author: "author-266".to_owned(),
            acting_id: Some("acting_id-267".to_owned()),
            text: "text-268".to_owned(),
            text_folded: "text_folded-269".to_owned(),
            file_id: None,
            card_json: Some("card_json-271".to_owned()),
            at: 816,
            seq: 819,
            reply_to_id: None,
            handoff_json: Some("handoff_json-275".to_owned()),
            runs_json: "runs_json-276".to_owned(),
            mentions_json: "mentions_json-277".to_owned(),
            all_bots: 834,
            compacted: 837,
            compacted_summary: None,
            automation_json: Some("automation_json-281".to_owned()),
            bot_id: None,
            files_json: Some("files_json-283".to_owned()),
            source_channel: None,
        }),
        sample(ThreadRow {
            thread_id: "thread_id-284".to_owned(),
            group_id: "group_id-285".to_owned(),
            author: "author-286".to_owned(),
            preview: "preview-287".to_owned(),
            card_kind: None,
            file_id: Some("file_id-289".to_owned()),
            created: 870,
            created_seq: 873,
            reply_count: 876,
            latest_json: None,
            participants_json: "participants_json-294".to_owned(),
            last_activity: 885,
            last_activity_seq: 888,
            last_run_status: "last_run_status-297".to_owned(),
            archived_at: None,
            plan_json: None,
            plan_updated_at: None,
            plan_updated_by: None,
        }),
        sample(FileRow {
            file_id: "file_id-298".to_owned(),
            chat_id: "chat_id-299".to_owned(),
            name: "name-300".to_owned(),
            name_folded: "name_folded-301".to_owned(),
            media_type: "media_type-302".to_owned(),
            sha256: "sha256-303".to_owned(),
            size: 912,
            author: "author-305".to_owned(),
            acting_id: Some("acting_id-306".to_owned()),
            at: 921,
            seq: 924,
        }),
        sample(FileScopeRow {
            chat_id: "chat_id-309".to_owned(),
            file_id: "file_id-310".to_owned(),
            name: "name-311".to_owned(),
            name_folded: "name_folded-312".to_owned(),
            media_type: "media_type-313".to_owned(),
            sha256: "sha256-314".to_owned(),
            size: 945,
            author: "author-316".to_owned(),
            acting_id: None,
            at: 954,
            seq: 957,
        }),
        sample(RunRow {
            run_id: "run_id-320".to_owned(),
            chat_id: "chat_id-321".to_owned(),
            thread_id: Some("thread_id-322".to_owned()),
            bot_id: "bot_id-323".to_owned(),
            acting_id: "acting_id-324".to_owned(),
            command_id: "command_id-325".to_owned(),
            message_id: "message_id-326".to_owned(),
            origin: "origin-327".to_owned(),
            quiet: 984,
            automation_id: None,
            automation_scheduled_at: Some(990),
            automation_command: None,
            automation_interval: Some(996),
            automation_generation: None,
            automation_manual: 1002,
            status: "status-335".to_owned(),
            started_at: Some(1008),
            started_seq: None,
            seq: 1014,
            usage_seq: 1017,
            reply_id: Some("reply_id-340".to_owned()),
            error: None,
            approval_id: Some("approval_id-342".to_owned()),
            vault_request_id: None,
            question_id: Some("question_id-344".to_owned()),
            cwd: None,
            cwd_writable: 1038,
            computer_id: Some("computer_id-347".to_owned()),
            access_json: None,
            usage_uncached_input: 1047,
            usage_cache_read: 1050,
            usage_cache_write: 1053,
            usage_output: 1056,
            usage_reasoning: 1059,
            usage_web_search_requests: 0,
            steps_json: "steps_json-354".to_owned(),
            plan_json: "plan_json-355".to_owned(),
            waiting_json: Some("waiting_json-356".to_owned()),
            subagent: None,
            subagent_title: Some("subagent_title-358".to_owned()),
            subagent_parent: None,
            input: Some("input-360".to_owned()),
            result: None,
            delivered: 1086,
            taint_code: Some(1089),
            finished_at: None,
            origin_automation_id: None,
            queued_at: None,
            locale: None,
        }),
        sample(ActionRow {
            action_id: "action_id-365".to_owned(),
            run_id: "run_id-366".to_owned(),
            step: 1101,
            seq: 1104,
            tool: "tool-369".to_owned(),
            arguments_json: "arguments_json-370".to_owned(),
            server_id: Some("server_id-371".to_owned()),
            computer_id: None,
            skill_id: Some("skill_id-373".to_owned()),
            script: None,
            script_sha256: Some("script_sha256-375".to_owned()),
            finished: 1128,
            status: "status-377".to_owned(),
            output: "output-378".to_owned(),
            shell_json: None,
            truncated: 1140,
            omitted_bytes: 1143,
            error: Some("error-382".to_owned()),
            image_sha256: None,
            screenshot_generation: Some(1152),
        }),
        sample(ApprovalRow {
            approval_id: "approval_id-385".to_owned(),
            run_id: "run_id-386".to_owned(),
            chat_id: "chat_id-387".to_owned(),
            bot_id: "bot_id-388".to_owned(),
            action_id: "action_id-389".to_owned(),
            tool: "tool-390".to_owned(),
            summary: "summary-391".to_owned(),
            reason: "reason-392".to_owned(),
            decided: None,
            expired: 1182,
            expires_at: Some(1185),
            seq: 1188,
            handoff: 1191,
            card_json: "card_json-398".to_owned(),
        }),
        sample(QuestionRow {
            question_id: "question_id-399".to_owned(),
            message_id: None,
            run_id: "run_id-401".to_owned(),
            chat_id: "chat_id-402".to_owned(),
            bot_id: "bot_id-403".to_owned(),
            acting_id: "acting_id-404".to_owned(),
            step: 1215,
            call_index: 1218,
            call: "call-407".to_owned(),
            input_json: "input_json-408".to_owned(),
            decision_json: Some("decision_json-409".to_owned()),
            answer_id: None,
            expired: 1233,
            closed: 1236,
            expires_at: Some(1239),
            seq: 1242,
            answer_app_context_seq: None,
            answer_app_context_json: Some("answer_app_context_json-416".to_owned()),
        }),
        sample(PageRow {
            page_id: "page_id-417".to_owned(),
            chat_id: "chat_id-418".to_owned(),
            owner_id: "owner_id-419".to_owned(),
            bot_id: "bot_id-420".to_owned(),
            title: "title-421".to_owned(),
            access: "access-422".to_owned(),
            read_only: 1269,
            current_version: 1272,
            media_type: "media_type-425".to_owned(),
            size: 1278,
            sha256: "sha256-427".to_owned(),
            created: 1284,
            updated: 1287,
            seq: 1290,
        }),
        sample(PageVersionRow {
            page_id: "page_id-431".to_owned(),
            version: 1296,
            media_type: "media_type-433".to_owned(),
            size: 1302,
            sha256: "sha256-435".to_owned(),
            at: 1308,
            seq: 1311,
        }),
        sample(PagePublicLinkProjectionRow {
            page_id: "page_id-438".to_owned(),
            token_hash: "token_hash-439".to_owned(),
            enabled_at: 1320,
            seq: 1323,
        }),
        sample(BotTemplateLinkProjectionRow {
            bot_id: "bot_id-442".to_owned(),
            token_hash: None,
            published_at: 1332,
            updated_at: 1335,
            revoked_at: Some(1338),
            seq: 1341,
        }),
        sample(CompactionRow {
            chat_id: "chat_id-448".to_owned(),
            thread_id: None,
            thread_key: "thread_key-450".to_owned(),
            bot_id: "bot_id-451".to_owned(),
            up_to_seq: 1356,
            summary: "summary-453".to_owned(),
            seq: 1362,
        }),
        sample(TaskRow {
            task_id: "task_id-455".to_owned(),
            group_id: "group_id-456".to_owned(),
            root_message_id: "root_message_id-457".to_owned(),
            thread_id: "thread_id-458".to_owned(),
            owner_id: "owner_id-459".to_owned(),
            title: Some("title-459".to_owned()),
            assignee_id: Some("assignee_id-460".to_owned()),
            state: "state-461".to_owned(),
            active_run_id: None,
            claimed_by_id: Some("claimed_by_id-463".to_owned()),
            created: 1392,
            changed_seq: 1395,
            tags_json: "tags_json-466".to_owned(),
            needs_json: "needs_json-467".to_owned(),
            external_taint: None,
            origin_message_id: None,
            state_reason: None,
            state_history_json: None,
            archived_at: None,
            state_changed_at: None,
        }),
        sample(AutomationFiringRow {
            work_id: "work_id-468".to_owned(),
            scheduled_at: 1407,
            fired_at: 1410,
            seq: None,
            outcome_json: "outcome_json-472".to_owned(),
            run_id: Some("run_id-473".to_owned()),
            run_status: None,
            run_error: Some("run_error-475".to_owned()),
        }),
        sample(GroupBotActivityRow {
            group_id: "group_id-476".to_owned(),
            bot_id: "bot_id-477".to_owned(),
            last_message_id: "last_message_id-478".to_owned(),
            last_seq: 1437,
        }),
        sample(MemoryRow {
            memory_id: "memory_id-480".to_owned(),
            bot_id: "bot_id-481".to_owned(),
            kind: "kind-482".to_owned(),
            scope: "scope-483".to_owned(),
            scope_id: None,
            author_id: "author_id-485".to_owned(),
            author_bot: 1458,
            acting_id: "acting_id-487".to_owned(),
            source_id: "source_id-488".to_owned(),
            source_kind: "source_kind-489".to_owned(),
            text: "text-490".to_owned(),
            at: 1473,
            seq: 1476,
            superseded: 1479,
            superseded_by: Some("superseded_by-494".to_owned()),
        }),
        sample(VaultRequestRow {
            request_id: "request_id-495".to_owned(),
            run_id: "run_id-496".to_owned(),
            chat_id: "chat_id-497".to_owned(),
            bot_id: "bot_id-498".to_owned(),
            acting_id: "acting_id-499".to_owned(),
            step: 1500,
            call_index: 1503,
            call_id: "call_id-502".to_owned(),
            kind: "kind-503".to_owned(),
            name: "name-504".to_owned(),
            label: "label-505".to_owned(),
            purpose: "purpose-506".to_owned(),
            replace_id: None,
            template: Some("template-508".to_owned()),
            schema_json: None,
            defaults_json: Some("defaults_json-510".to_owned()),
            ephemeral_only: 1533,
            granted_entry_id: None,
            granted_persistent: 1539,
            saved: 1542,
            declined: 1545,
            expired: 1548,
            answered: 1551,
            expires_at: Some(1554),
            seq: 1557,
        }),
        sample(VaultUseRow {
            entry_id: "entry_id-520".to_owned(),
            computer_id: "computer_id-521".to_owned(),
        }),
        sample(MemoryTombstoneRow {
            bot_id: "bot_id-522".to_owned(),
            scope: "group".to_owned(),
            scope_id: "scope_id-524".to_owned(),
            acting_user_id: String::new(),
            match_hash: "a".repeat(64),
            text: "Keep the deploy notes current.".to_owned(),
            removed_seq: 528,
        }),
        sample(RunSteerRow {
            run_id: "run_id-529".to_owned(),
            message_id: "message_id-530".to_owned(),
            seq: 531,
        }),
    ]
}

fn scalar_matches_json(value: &ProjectionValue, json: &Value, column: &str) {
    match value {
        ProjectionValue::Text(text) => {
            assert_eq!(
                json,
                &Value::String(text.clone()),
                "column {column} is not the serialized text"
            );
        }
        ProjectionValue::Integer(integer) => {
            assert_eq!(
                json.as_i64(),
                Some(*integer),
                "column {column} is not the serialized integer"
            );
        }
        ProjectionValue::Null => assert!(json.is_null(), "column {column} should be NULL"),
        ProjectionValue::NullInteger => {
            assert!(json.is_null(), "column {column} should be NULL integer")
        }
    }
}

#[test]
fn every_projection_row_matches_its_serialized_fields_and_primary_key() {
    let rows = sample_rows();
    let mut sampled_tables = std::collections::BTreeSet::new();
    for (row, json) in &rows {
        let table = row.table();
        assert!(
            sampled_tables.insert(table),
            "the sample catalog repeats {table:?}"
        );
        let object = json
            .as_object()
            .expect("a projection row serializes to an object");
        let columns = row.columns();
        assert_eq!(
            object.len(),
            columns.len(),
            "{table:?} columns must match the serialized fields"
        );
        let values = row.values();
        assert_eq!(values.len(), columns.len(), "{table:?} values width");
        for (column, value) in columns.iter().zip(&values) {
            let field = object
                .get(*column)
                .unwrap_or_else(|| panic!("{table:?} serialized no {column}"));
            scalar_matches_json(value, field, column);
            let integer = matches!(
                value,
                ProjectionValue::Integer(_) | ProjectionValue::NullInteger
            );
            assert_eq!(
                integer,
                table.is_integer_column(column),
                "{table:?}.{column} scalar kind must match the column catalog"
            );
        }
        let key = row.key();
        assert_eq!(key.table, table);
        let expected_parts = table
            .primary_key()
            .iter()
            .map(|column| {
                let field = object
                    .get(*column)
                    .unwrap_or_else(|| panic!("{table:?} serialized no primary key {column}"));
                if table.is_integer_column(column) {
                    ProjectionKey::Integer(field.as_i64().expect("integer primary key"))
                } else {
                    ProjectionKey::Text(field.as_str().expect("text primary key").to_owned())
                }
            })
            .collect::<Vec<_>>();
        assert_eq!(key.parts, expected_parts, "{table:?} primary key");
        let mutation = row.mutation();
        assert_eq!(mutation.table(), table, "{table:?} mutation table");
        assert_eq!(mutation.key(), key, "{table:?} mutation key");
        assert!(
            !mutation.is_delete(),
            "{table:?} sample mutation must upsert"
        );
    }
    assert_eq!(
        sampled_tables.into_iter().collect::<Vec<_>>(),
        ProjectionTable::ALL
            .iter()
            .copied()
            .filter(|table| !matches!(
                table,
                ProjectionTable::BotUsageTotals
                    | ProjectionTable::BotUsageCostTotals
                    | ProjectionTable::BotWorkspaceDirReservations
            ))
            .collect::<Vec<_>>(),
        "every row-backed projection table needs a sample row"
    );
}

/// The two schema 69 usage summary tables and the schema 70 folder reservation
/// table are maintained by dedicated statements rather than whole-row upserts,
/// so they have no sample row. Their catalog metadata still has to match the
/// stored columns: the reset loop names them, and the read paths decode every
/// integer column.
#[test]
fn usage_summary_tables_carry_their_stored_catalog() {
    assert_eq!(ProjectionTable::ALL.len(), 53);
    assert_eq!(ProjectionTable::BotUsageTotals.name(), "bot_usage_totals");
    assert_eq!(
        ProjectionTable::BotUsageCostTotals.name(),
        "bot_usage_cost_totals"
    );
    assert_eq!(ProjectionTable::BotUsageTotals.primary_key(), &["bot_id"]);
    assert_eq!(
        ProjectionTable::BotUsageCostTotals.primary_key(),
        &["acting_user_id", "bot_id"]
    );
    for column in [
        "since_started_at",
        "uncached_input_hi",
        "uncached_input_lo",
        "cache_read_hi",
        "cache_read_lo",
        "cache_write_hi",
        "cache_write_lo",
        "output_hi",
        "output_lo",
        "reasoning_hi",
        "reasoning_lo",
        "web_search_requests_hi",
        "web_search_requests_lo",
    ] {
        assert!(
            ProjectionTable::BotUsageTotals.is_integer_column(column),
            "bot_usage_totals.{column} is an INTEGER column"
        );
    }
    assert!(!ProjectionTable::BotUsageTotals.is_integer_column("bot_id"));
    for column in [
        "total_cost_hi",
        "total_cost_lo",
        "cache_savings_hi",
        "cache_savings_lo",
    ] {
        assert!(
            ProjectionTable::BotUsageCostTotals.is_integer_column(column),
            "bot_usage_cost_totals.{column} is an INTEGER column"
        );
    }
    assert!(
        !ProjectionTable::BotUsageCostTotals.is_integer_column("acting_user_id")
            && !ProjectionTable::BotUsageCostTotals.is_integer_column("bot_id")
    );
    assert_eq!(
        ProjectionTable::BotWorkspaceDirReservations.name(),
        "bot_workspace_dir_reservations"
    );
    assert_eq!(
        ProjectionTable::BotWorkspaceDirReservations.primary_key(),
        &["computer_id", "folder_name"]
    );
    assert!(
        !ProjectionTable::BotWorkspaceDirReservations.is_integer_column("computer_id")
            && !ProjectionTable::BotWorkspaceDirReservations.is_integer_column("folder_name")
            && !ProjectionTable::BotWorkspaceDirReservations.is_integer_column("owner_bot_id")
    );
    assert_eq!(
        ProjectionTable::MemoryTombstones.name(),
        "memory_tombstones"
    );
    assert_eq!(
        ProjectionTable::MemoryTombstones.primary_key(),
        &[
            "bot_id",
            "scope",
            "scope_id",
            "acting_user_id",
            "match_hash"
        ]
    );
    assert!(ProjectionTable::MemoryTombstones.is_integer_column("removed_seq"));
    for column in ["bot_id", "scope", "scope_id", "acting_user_id", "text"] {
        assert!(
            !ProjectionTable::MemoryTombstones.is_integer_column(column),
            "memory_tombstones.{column} is a TEXT column"
        );
    }
    assert_eq!(ProjectionTable::RunSteers.name(), "run_steers");
    assert_eq!(
        ProjectionTable::RunSteers.primary_key(),
        &["run_id", "message_id"]
    );
    assert!(ProjectionTable::RunSteers.is_integer_column("seq"));
    for column in ["run_id", "message_id"] {
        assert!(
            !ProjectionTable::RunSteers.is_integer_column(column),
            "run_steers.{column} is a TEXT column"
        );
    }
}

#[test]
fn memory_tombstone_rows_canonicalize_scope_and_hash_normalized_text() {
    let bot = Id::new();
    let actor = Id::new();
    let board = Id::new();
    let seq = Seq::from_i64(7).unwrap();
    let row = MemoryTombstoneRow::new(
        bot,
        MemoryScope::Board,
        Some(board),
        actor,
        "  Keep   THE deploy notes. ",
        seq,
    )
    .unwrap();
    assert_eq!(row.scope, "board");
    assert_eq!(row.scope_id, board.to_string());
    assert!(
        row.acting_user_id.is_empty(),
        "a shared Board stores no acting User"
    );
    assert_eq!(row.text, "  Keep   THE deploy notes. ");
    assert_eq!(row.removed_seq, 7);
    assert_eq!(
        row.match_hash,
        "497452ad6c23cb8877955d06b07d363c29b2e34675d1c2f609a3cc05bdb3c86a"
    );
    let delete = crate::projection::ProjectionMutation::MemoryTombstoneDelete {
        bot_id: bot,
        scope: MemoryScope::Board,
        scope_id: row.scope_id.clone(),
        acting_user_id: row.acting_user_id.clone(),
        match_hash: row.match_hash.clone(),
    };
    assert_eq!(delete.table(), ProjectionTable::MemoryTombstones);
    assert!(delete.is_delete());
    assert!(delete.row().is_none());
    assert_eq!(delete.key(), super::ProjectionRow::key(&row));

    let private = MemoryTombstoneRow::new(bot, MemoryScope::Owner, None, actor, "x", seq).unwrap();
    assert!(private.scope_id.is_empty());
    assert_eq!(private.acting_user_id, actor.to_string());
    assert!(
        MemoryTombstoneRow::new(bot, MemoryScope::Owner, None, actor, " \n ", seq).is_none(),
        "an empty normalized text names no tombstone"
    );
}
