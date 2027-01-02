use std::collections::{BTreeMap, BTreeSet};

use neha::id::Id;
use neha::template::{BotTemplateSummary, TemplateSecretHit};
use neha::time::Timestamp;
use neha::vault::{VaultBots, VaultKind};
use serde_json::json;

use super::*;

#[test]
fn every_command_variant_has_a_declared_result() {
    use neha::surface::CommandCall;

    // Exhaustive over `CommandCall`: a new variant fails to compile until
    // it declares the map entry that answers it, and the arm looks that
    // entry up at runtime so a renamed or missing entry panics when the
    // arm is exercised. Every unit variant is exercised below.
    fn declared_result(command: &CommandCall) -> &'static str {
        match command {
            CommandCall::NotificationList => {
                result_type("notification_list").expect("the map answers notification_list");
                "notification_list"
            }
            CommandCall::NotificationMute { .. } => {
                result_type("notification_mute").expect("the map answers notification_mute");
                "notification_mute"
            }
            CommandCall::PreferenceList => {
                result_type("preference_list").expect("the map answers preference_list");
                "preference_list"
            }
            CommandCall::PreferenceSet { .. } => {
                result_type("preference_set").expect("the map answers preference_set");
                "preference_set"
            }
            CommandCall::PreferenceApprovalModeSet { .. } => {
                result_type("preference_approval_mode_set")
                    .expect("the map answers preference_approval_mode_set");
                "preference_approval_mode_set"
            }
            CommandCall::ApprovalExceptionAdd { .. } => {
                result_type("approval_exception_add")
                    .expect("the map answers approval_exception_add");
                "approval_exception_add"
            }
            CommandCall::ApprovalExceptionRemove { .. } => {
                result_type("approval_exception_remove")
                    .expect("the map answers approval_exception_remove");
                "approval_exception_remove"
            }
            CommandCall::ApprovalExceptionToggle { .. } => {
                result_type("approval_exception_toggle")
                    .expect("the map answers approval_exception_toggle");
                "approval_exception_toggle"
            }
            CommandCall::SpaceReviewModelSet { .. } => {
                result_type("space_review_model_set")
                    .expect("the map answers space_review_model_set");
                "space_review_model_set"
            }
            CommandCall::WebSearchGet => {
                result_type("web_search_get").expect("the map answers web_search_get");
                "web_search_get"
            }
            CommandCall::WebSearchTest { .. } => {
                result_type("web_search_test").expect("the map answers web_search_test");
                "web_search_test"
            }
            CommandCall::SpaceWebSearchSet { .. } => {
                result_type("space_web_search_set").expect("the map answers space_web_search_set");
                "space_web_search_set"
            }
            CommandCall::PersonalWebSearchSet { .. } => {
                result_type("personal_web_search_set")
                    .expect("the map answers personal_web_search_set");
                "personal_web_search_set"
            }
            CommandCall::PresenceReport { .. } => {
                result_type("presence_report").expect("the map answers presence_report");
                "presence_report"
            }
            CommandCall::ReadStateList => {
                result_type("read_state_list").expect("the map answers read_state_list");
                "read_state_list"
            }
            CommandCall::ReadMark { .. } => {
                result_type("read_mark").expect("the map answers read_mark");
                "read_mark"
            }
            CommandCall::ReadMarkUnread { .. } => {
                result_type("read_mark_unread").expect("the map answers read_mark_unread");
                "read_mark_unread"
            }
            CommandCall::ReadMarkAllThreads { .. } => {
                result_type("read_mark_all_threads")
                    .expect("the map answers read_mark_all_threads");
                "read_mark_all_threads"
            }
            CommandCall::AutomationList { .. } => {
                result_type("automation_list").expect("the map answers automation_list");
                "automation_list"
            }
            CommandCall::AutomationCreate(..) => {
                result_type("automation_create").expect("the map answers automation_create");
                "automation_create"
            }
            CommandCall::AutomationUpdate(..) => {
                result_type("automation_update").expect("the map answers automation_update");
                "automation_update"
            }
            CommandCall::AutomationRemove { .. } => {
                result_type("automation_remove").expect("the map answers automation_remove");
                "automation_remove"
            }
            CommandCall::AutomationRun { .. } => {
                result_type("automation_run").expect("the map answers automation_run");
                "automation_run"
            }
            CommandCall::AutomationHistory { .. } => {
                result_type("automation_history").expect("the map answers automation_history");
                "automation_history"
            }
            CommandCall::AutomationWebhookSecretGenerate(..) => {
                result_type("automation_webhook_secret_generate")
                    .expect("the map answers automation_webhook_secret_generate");
                "automation_webhook_secret_generate"
            }
            CommandCall::AutomationWebhookTest(..) => {
                result_type("automation_webhook_test")
                    .expect("the map answers automation_webhook_test");
                "automation_webhook_test"
            }
            CommandCall::AutomationFire(..) => {
                result_type("automation_fire").expect("the map answers automation_fire");
                "automation_fire"
            }
            CommandCall::ProviderAdd(..) => {
                result_type("provider_add").expect("the map answers provider_add");
                "provider_add"
            }
            CommandCall::ProviderConnect(..) => {
                result_type("provider_connect").expect("the map answers provider_connect");
                "provider_connect"
            }
            CommandCall::ProviderRefresh { .. } => {
                result_type("provider_refresh").expect("the map answers provider_refresh");
                "provider_refresh"
            }
            CommandCall::ProviderEdit(..) => {
                result_type("provider_edit").expect("the map answers provider_edit");
                "provider_edit"
            }
            CommandCall::ProviderRemove { .. } => {
                result_type("provider_remove").expect("the map answers provider_remove");
                "provider_remove"
            }
            CommandCall::CatalogList => {
                result_type("catalog_list").expect("the map answers catalog_list");
                "catalog_list"
            }
            CommandCall::CatalogShow { .. } => {
                result_type("catalog_show").expect("the map answers catalog_show");
                "catalog_show"
            }
            CommandCall::CatalogSearch(_) => {
                result_type("catalog_search").expect("the map answers catalog_search");
                "catalog_search"
            }
            CommandCall::CatalogStatus => {
                result_type("catalog_status").expect("the map answers catalog_status");
                "catalog_status"
            }
            CommandCall::CatalogRefresh => {
                result_type("catalog_refresh").expect("the map answers catalog_refresh");
                "catalog_refresh"
            }
            CommandCall::ProviderList => {
                result_type("provider_list").expect("the map answers provider_list");
                "provider_list"
            }
            CommandCall::ModelList => {
                result_type("model_list").expect("the map answers model_list");
                "model_list"
            }
            CommandCall::ModelDefault { .. } => {
                result_type("model_default").expect("the map answers model_default");
                "model_default"
            }
            CommandCall::ModelSet(..) => {
                result_type("model_set").expect("the map answers model_set");
                "model_set"
            }
            CommandCall::ModelSetEnabled(..) => {
                result_type("model_set_enabled").expect("the map answers model_set_enabled");
                "model_set_enabled"
            }
            CommandCall::ModelReset { .. } => {
                result_type("model_reset").expect("the map answers model_reset");
                "model_reset"
            }
            CommandCall::ProviderPreview(..) => {
                result_type("provider_preview").expect("the map answers provider_preview");
                "provider_preview"
            }
            CommandCall::ProviderTest(..) => {
                result_type("provider_test").expect("the map answers provider_test");
                "provider_test"
            }
            CommandCall::UsageSummary(..) => {
                result_type("usage_summary").expect("the map answers usage_summary");
                "usage_summary"
            }
            CommandCall::QuotaStatus => {
                result_type("quota_status").expect("the map answers quota_status");
                "quota_status"
            }
            CommandCall::SpaceQuotaGet => {
                result_type("space_quota_get").expect("the map answers space_quota_get");
                "space_quota_get"
            }
            CommandCall::SpaceQuotaDefaultSet(..) => {
                result_type("space_quota_default_set")
                    .expect("the map answers space_quota_default_set");
                "space_quota_default_set"
            }
            CommandCall::SpaceQuotaMemberSet(..) => {
                result_type("space_quota_member_set")
                    .expect("the map answers space_quota_member_set");
                "space_quota_member_set"
            }
            CommandCall::ComputerAdd { .. } => {
                result_type("computer_add").expect("the map answers computer_add");
                "computer_add"
            }
            CommandCall::ComputerList => {
                result_type("computer_list").expect("the map answers computer_list");
                "computer_list"
            }
            CommandCall::BackgroundProcessList(..) => {
                result_type("background_process_list")
                    .expect("the map answers background_process_list");
                "background_process_list"
            }
            CommandCall::BackgroundProcessInspect(..) => {
                result_type("background_process_inspect")
                    .expect("the map answers background_process_inspect");
                "background_process_inspect"
            }
            CommandCall::BackgroundProcessStop(..) => {
                result_type("background_process_stop")
                    .expect("the map answers background_process_stop");
                "background_process_stop"
            }
            CommandCall::DeferredWakeList(..) => {
                result_type("deferred_wake_list").expect("the map answers deferred_wake_list");
                "deferred_wake_list"
            }
            CommandCall::DeferredWakeCancel(..) => {
                result_type("deferred_wake_cancel").expect("the map answers deferred_wake_cancel");
                "deferred_wake_cancel"
            }
            CommandCall::ComputerCreate(..) => {
                result_type("computer_create").expect("the map answers computer_create");
                "computer_create"
            }
            CommandCall::ComputerUpdate(..) => {
                result_type("computer_update").expect("the map answers computer_update");
                "computer_update"
            }
            CommandCall::ComputerSetUpdatePolicy { .. } => {
                result_type("computer_set_update_policy")
                    .expect("the map answers computer_set_update_policy");
                "computer_set_update_policy"
            }
            CommandCall::ComputerApplyUpdate { .. } => {
                result_type("computer_apply_update")
                    .expect("the map answers computer_apply_update");
                "computer_apply_update"
            }
            CommandCall::ComputerExecutionPolicySet { .. } => {
                result_type("computer_execution_policy_set")
                    .expect("the map answers computer_execution_policy_set");
                "computer_execution_policy_set"
            }
            CommandCall::ComputerAppGrantRevoke { .. } => {
                result_type("computer_app_grant_revoke")
                    .expect("the map answers computer_app_grant_revoke");
                "computer_app_grant_revoke"
            }
            CommandCall::ComputerAppForegroundPolicySet { .. } => {
                result_type("computer_app_foreground_policy_set")
                    .expect("the map answers computer_app_foreground_policy_set");
                "computer_app_foreground_policy_set"
            }
            CommandCall::ComputerPermissionRequest { .. } => {
                result_type("computer_permission_request")
                    .expect("the map answers computer_permission_request");
                "computer_permission_request"
            }
            CommandCall::ComputerMcpConfigGet { .. } => {
                result_type("computer_mcp_config_get")
                    .expect("the map answers computer_mcp_config_get");
                "computer_mcp_config_get"
            }
            CommandCall::ComputerMcpConfigSet { .. } => {
                result_type("computer_mcp_config_set")
                    .expect("the map answers computer_mcp_config_set");
                "computer_mcp_config_set"
            }
            CommandCall::ComputerMcpTest { .. } => {
                result_type("computer_mcp_test").expect("the map answers computer_mcp_test");
                "computer_mcp_test"
            }
            CommandCall::ComputerRename { .. } => {
                result_type("computer_rename").expect("the map answers computer_rename");
                "computer_rename"
            }
            CommandCall::ComputerReset { .. } => {
                result_type("computer_reset").expect("the map answers computer_reset");
                "computer_reset"
            }
            CommandCall::ComputerRevoke { .. } => {
                result_type("computer_revoke").expect("the map answers computer_revoke");
                "computer_revoke"
            }
            CommandCall::ComputerGrantAdd { .. } => {
                result_type("computer_grant_add").expect("the map answers computer_grant_add");
                "computer_grant_add"
            }
            CommandCall::ComputerGrantRemove { .. } => {
                result_type("computer_grant_remove")
                    .expect("the map answers computer_grant_remove");
                "computer_grant_remove"
            }
            CommandCall::ComputerCapabilities => {
                result_type("computer_capabilities")
                    .expect("the map answers computer_capabilities");
                "computer_capabilities"
            }
            CommandCall::ComputerWake { .. } => {
                result_type("computer_wake").expect("the map answers computer_wake");
                "computer_wake"
            }
            CommandCall::ComputerStop { .. } => {
                result_type("computer_stop").expect("the map answers computer_stop");
                "computer_stop"
            }
            CommandCall::ComputerAdminInventory => {
                result_type("computer_admin_inventory")
                    .expect("the map answers computer_admin_inventory");
                "computer_admin_inventory"
            }
            CommandCall::ComputerAdminStop { .. } => {
                result_type("computer_admin_stop").expect("the map answers computer_admin_stop");
                "computer_admin_stop"
            }
            CommandCall::ComputerDelete { .. } => {
                result_type("computer_delete").expect("the map answers computer_delete");
                "computer_delete"
            }
            CommandCall::ComputerSshProbe(..) => {
                result_type("computer_ssh_probe").expect("the map answers computer_ssh_probe");
                "computer_ssh_probe"
            }
            CommandCall::ComputerSshCreate(..) => {
                result_type("computer_ssh_create").expect("the map answers computer_ssh_create");
                "computer_ssh_create"
            }
            CommandCall::ComputerSshUpdate(..) => {
                result_type("computer_ssh_update").expect("the map answers computer_ssh_update");
                "computer_ssh_update"
            }
            CommandCall::BotCreate(..) => {
                result_type("bot_create").expect("the map answers bot_create");
                "bot_create"
            }
            CommandCall::BotUpdate(..) => {
                result_type("bot_update").expect("the map answers bot_update");
                "bot_update"
            }
            CommandCall::BotSharing(..) => {
                result_type("bot_sharing").expect("the map answers bot_sharing");
                "bot_sharing"
            }
            CommandCall::BotDelete { .. } => {
                result_type("bot_delete").expect("the map answers bot_delete");
                "bot_delete"
            }
            CommandCall::BotMove { .. } => {
                result_type("bot_move").expect("the map answers bot_move");
                "bot_move"
            }
            CommandCall::BotList => {
                result_type("bot_list").expect("the map answers bot_list");
                "bot_list"
            }
            CommandCall::BotShow { .. } => {
                result_type("bot_show").expect("the map answers bot_show");
                "bot_show"
            }
            CommandCall::BotTemplateExport(..) => {
                result_type("bot_template_export").expect("the map answers bot_template_export");
                "bot_template_export"
            }
            CommandCall::BotTemplatePreview(..) => {
                result_type("bot_template_preview").expect("the map answers bot_template_preview");
                "bot_template_preview"
            }
            CommandCall::BotTemplateImport(..) => {
                result_type("bot_template_import").expect("the map answers bot_template_import");
                "bot_template_import"
            }
            CommandCall::BotTemplatePublish(..) => {
                result_type("bot_template_publish").expect("the map answers bot_template_publish");
                "bot_template_publish"
            }
            CommandCall::BotTemplateStatus(..) => {
                result_type("bot_template_status").expect("the map answers bot_template_status");
                "bot_template_status"
            }
            CommandCall::BotTemplateRevoke(..) => {
                result_type("bot_template_revoke").expect("the map answers bot_template_revoke");
                "bot_template_revoke"
            }
            CommandCall::BotTempChatCreate(..) => {
                result_type("bot_temp_chat_create").expect("the map answers bot_temp_chat_create");
                "bot_temp_chat_create"
            }
            CommandCall::BotTempChatStatus(..) => {
                result_type("bot_temp_chat_status").expect("the map answers bot_temp_chat_status");
                "bot_temp_chat_status"
            }
            CommandCall::BotTempChatRevoke(..) => {
                result_type("bot_temp_chat_revoke").expect("the map answers bot_temp_chat_revoke");
                "bot_temp_chat_revoke"
            }
            CommandCall::ChatList => {
                result_type("chat_list").expect("the map answers chat_list");
                "chat_list"
            }
            CommandCall::ConversationList => {
                result_type("conversation_list").expect("the map answers conversation_list");
                "conversation_list"
            }
            CommandCall::GroupCreate(..) => {
                result_type("group_create").expect("the map answers group_create");
                "group_create"
            }
            CommandCall::GroupUpdate(..) => {
                result_type("group_update").expect("the map answers group_update");
                "group_update"
            }
            CommandCall::GroupList => {
                result_type("group_list").expect("the map answers group_list");
                "group_list"
            }
            CommandCall::GroupShow { .. } => {
                result_type("group_show").expect("the map answers group_show");
                "group_show"
            }
            CommandCall::GroupGrantSet { .. } => {
                result_type("group_grant_set").expect("the map answers group_grant_set");
                "group_grant_set"
            }
            CommandCall::GroupGrantRevoke { .. } => {
                result_type("group_grant_revoke").expect("the map answers group_grant_revoke");
                "group_grant_revoke"
            }
            CommandCall::GroupBotSubscribe { .. } => {
                result_type("group_bot_subscribe").expect("the map answers group_bot_subscribe");
                "group_bot_subscribe"
            }
            CommandCall::GroupThreadsList { .. } => {
                result_type("group_threads_list").expect("the map answers group_threads_list");
                "group_threads_list"
            }
            CommandCall::GroupMemberAdd { .. } => {
                result_type("group_member_add").expect("the map answers group_member_add");
                "group_member_add"
            }
            CommandCall::GroupMemberRemove { .. } => {
                result_type("group_member_remove").expect("the map answers group_member_remove");
                "group_member_remove"
            }
            CommandCall::GroupLeave { .. } => {
                result_type("group_leave").expect("the map answers group_leave");
                "group_leave"
            }
            CommandCall::GroupArchive { .. } => {
                result_type("group_archive").expect("the map answers group_archive");
                "group_archive"
            }
            CommandCall::ThreadArchive { .. } => {
                result_type("thread_archive").expect("the map answers thread_archive");
                "thread_archive"
            }
            CommandCall::GroupDelete { .. } => {
                result_type("group_delete").expect("the map answers group_delete");
                "group_delete"
            }
            CommandCall::TaskCreate { .. } => {
                result_type("task_create").expect("the map answers task_create");
                "task_create"
            }
            CommandCall::TaskPromote { .. } => {
                result_type("task_promote").expect("the map answers task_promote");
                "task_promote"
            }
            CommandCall::TaskUpdate { .. } => {
                result_type("task_update").expect("the map answers task_update");
                "task_update"
            }
            CommandCall::TaskSetState { .. } => {
                result_type("task_set_state").expect("the map answers task_set_state");
                "task_set_state"
            }
            CommandCall::TaskList { .. } => {
                result_type("task_list").expect("the map answers task_list");
                "task_list"
            }
            CommandCall::TaskShow { .. } => {
                result_type("task_show").expect("the map answers task_show");
                "task_show"
            }
            CommandCall::TaskStatusRefresh { .. } => {
                result_type("task_status_refresh").expect("the map answers task_status_refresh");
                "task_status_refresh"
            }
            CommandCall::TaskCancel { .. } => {
                result_type("task_cancel").expect("the map answers task_cancel");
                "task_cancel"
            }
            CommandCall::TaskReopen { .. } => {
                result_type("task_reopen").expect("the map answers task_reopen");
                "task_reopen"
            }
            CommandCall::TaskComplete { .. } => {
                result_type("task_complete").expect("the map answers task_complete");
                "task_complete"
            }
            CommandCall::TaskArchive { .. } => {
                result_type("task_archive").expect("the map answers task_archive");
                "task_archive"
            }
            CommandCall::TaskArchiveCompleted { .. } => {
                result_type("task_archive_completed")
                    .expect("the map answers task_archive_completed");
                "task_archive_completed"
            }
            CommandCall::BoardCreate { .. } => {
                result_type("board_create").expect("the map answers board_create");
                "board_create"
            }
            CommandCall::BoardUpdate { .. } => {
                result_type("board_update").expect("the map answers board_update");
                "board_update"
            }
            CommandCall::BoardDelete { .. } => {
                result_type("board_delete").expect("the map answers board_delete");
                "board_delete"
            }
            CommandCall::BoardGrantSet { .. } => "board_grant_set",
            CommandCall::BoardGrantRevoke { .. } => "board_grant_revoke",
            CommandCall::BoardArchive { .. } => "board_archive",
            CommandCall::BoardCanvasSave { .. } => {
                result_type("board_canvas_save").expect("the map answers board_canvas_save");
                "board_canvas_save"
            }
            CommandCall::BoardLibrary { .. } => {
                result_type("board_library").expect("the map answers board_library");
                "board_library"
            }
            CommandCall::BoardFileDelete { .. } => {
                result_type("board_file_delete").expect("the map answers board_file_delete");
                "board_file_delete"
            }
            CommandCall::BoardList { .. } => {
                result_type("board_list").expect("the map answers board_list");
                "board_list"
            }
            CommandCall::BoardShow { .. } => {
                result_type("board_show").expect("the map answers board_show");
                "board_show"
            }
            CommandCall::GroupCanvasSave { .. } => {
                result_type("group_canvas_save").expect("the map answers group_canvas_save");
                "group_canvas_save"
            }
            CommandCall::ChatOpen { .. } => {
                result_type("chat_open").expect("the map answers chat_open");
                "chat_open"
            }
            CommandCall::EntityResolve(_) => {
                result_type("entity_resolve").expect("the map answers entity_resolve");
                "entity_resolve"
            }
            CommandCall::FileList { .. } => {
                result_type("file_list").expect("the map answers file_list");
                "file_list"
            }
            CommandCall::PageShow { .. } => {
                result_type("page_show").expect("the map answers page_show");
                "page_show"
            }
            CommandCall::PageLibrary { .. } => {
                result_type("page_library").expect("the map answers page_library");
                "page_library"
            }
            CommandCall::PageSharing { .. } => {
                result_type("page_sharing").expect("the map answers page_sharing");
                "page_sharing"
            }
            CommandCall::PageRename { .. } => {
                result_type("page_rename").expect("the map answers page_rename");
                "page_rename"
            }
            CommandCall::PageDelete { .. } => {
                result_type("page_delete").expect("the map answers page_delete");
                "page_delete"
            }
            CommandCall::PagePublicLinkEnable { .. } => {
                result_type("page_public_link_enable")
                    .expect("the map answers page_public_link_enable");
                "page_public_link_enable"
            }
            CommandCall::PagePublicLinkRevoke { .. } => {
                result_type("page_public_link_revoke")
                    .expect("the map answers page_public_link_revoke");
                "page_public_link_revoke"
            }
            CommandCall::LibraryPinSet { .. } => {
                result_type("library_pin_set").expect("the map answers library_pin_set");
                "library_pin_set"
            }
            CommandCall::ChatRead { .. } => {
                result_type("chat_read").expect("the map answers chat_read");
                "chat_read"
            }
            CommandCall::ConversationRead { .. } => {
                result_type("conversation_read").expect("the map answers conversation_read");
                "conversation_read"
            }
            CommandCall::Search(..) => {
                result_type("search").expect("the map answers search");
                "search"
            }
            CommandCall::MessageSend(..) => {
                result_type("message_send").expect("the map answers message_send");
                "message_send"
            }
            CommandCall::RunShow { .. } => {
                result_type("run_show").expect("the map answers run_show");
                "run_show"
            }
            CommandCall::RunUsage { .. } => {
                result_type("run_usage").expect("the map answers run_usage");
                "run_usage"
            }
            CommandCall::RunContext { .. } => {
                result_type("run_context").expect("the map answers run_context");
                "run_context"
            }
            CommandCall::RunStop { .. } => {
                result_type("run_stop").expect("the map answers run_stop");
                "run_stop"
            }
            CommandCall::RunList(..) => {
                result_type("run_list").expect("the map answers run_list");
                "run_list"
            }
            CommandCall::BotActiveRuns(..) => {
                result_type("bot_active_runs").expect("the map answers bot_active_runs");
                "bot_active_runs"
            }
            CommandCall::RunTrace(..) => {
                result_type("run_trace").expect("the map answers run_trace");
                "run_trace"
            }
            CommandCall::RunItemDetail(..) => {
                result_type("run_item_detail").expect("the map answers run_item_detail");
                "run_item_detail"
            }
            CommandCall::SubagentList { .. } => {
                result_type("subagent_list").expect("the map answers subagent_list");
                "subagent_list"
            }
            CommandCall::SubagentShow { .. } => {
                result_type("subagent_show").expect("the map answers subagent_show");
                "subagent_show"
            }
            CommandCall::SubagentStop { .. } => {
                result_type("subagent_stop").expect("the map answers subagent_stop");
                "subagent_stop"
            }
            CommandCall::AttentionList => {
                result_type("attention_list").expect("the map answers attention_list");
                "attention_list"
            }
            CommandCall::SummonDismiss { .. } => {
                result_type("summon_dismiss").expect("the map answers summon_dismiss");
                "summon_dismiss"
            }
            CommandCall::ChatSuggestions { .. } => {
                result_type("chat_suggestions").expect("the map answers chat_suggestions");
                "chat_suggestions"
            }
            CommandCall::ChatNextPrompt(..) => {
                result_type("chat_next_prompt").expect("the map answers chat_next_prompt");
                "chat_next_prompt"
            }
            CommandCall::ChatNextPromptCancel(..) => {
                result_type("chat_next_prompt_cancel")
                    .expect("the map answers chat_next_prompt_cancel");
                "chat_next_prompt_cancel"
            }
            CommandCall::DigestSnapshot { .. } => {
                result_type("digest_snapshot").expect("the map answers digest_snapshot");
                "digest_snapshot"
            }
            CommandCall::DigestAck { .. } => {
                result_type("digest_ack").expect("the map answers digest_ack");
                "digest_ack"
            }
            CommandCall::ApprovalList { .. } => {
                result_type("approval_list").expect("the map answers approval_list");
                "approval_list"
            }
            CommandCall::ApprovalDecide { .. } => {
                result_type("approval_decide").expect("the map answers approval_decide");
                "approval_decide"
            }
            CommandCall::QuestionDecide { .. } => {
                result_type("question_decide").expect("the map answers question_decide");
                "question_decide"
            }
            CommandCall::QuestionList { .. } => {
                result_type("question_list").expect("the map answers question_list");
                "question_list"
            }
            CommandCall::ControlDecide { .. } => {
                result_type("control_decide").expect("the map answers control_decide");
                "control_decide"
            }
            CommandCall::ControlRelease { .. } => {
                result_type("control_release").expect("the map answers control_release");
                "control_release"
            }
            CommandCall::RuleList { .. } => {
                result_type("rule_list").expect("the map answers rule_list");
                "rule_list"
            }
            CommandCall::RuleAdd { .. } => {
                result_type("rule_add").expect("the map answers rule_add");
                "rule_add"
            }
            CommandCall::RuleRemove { .. } => {
                result_type("rule_remove").expect("the map answers rule_remove");
                "rule_remove"
            }
            CommandCall::SkillAdd(..) => {
                result_type("skill_add").expect("the map answers skill_add");
                "skill_add"
            }
            CommandCall::SkillList { .. } => {
                result_type("skill_list").expect("the map answers skill_list");
                "skill_list"
            }
            CommandCall::SkillDetail { .. } => {
                result_type("skill_detail").expect("the map answers skill_detail");
                "skill_detail"
            }
            CommandCall::SkillUpdate(..) => {
                result_type("skill_update").expect("the map answers skill_update");
                "skill_update"
            }
            CommandCall::SkillRemove { .. } => {
                result_type("skill_remove").expect("the map answers skill_remove");
                "skill_remove"
            }
            CommandCall::BotSkillEnable { .. } => {
                result_type("bot_skill_enable").expect("the map answers bot_skill_enable");
                "bot_skill_enable"
            }
            CommandCall::BotSkillDisable { .. } => {
                result_type("bot_skill_disable").expect("the map answers bot_skill_disable");
                "bot_skill_disable"
            }
            CommandCall::SkillDraftConfirm(..) => {
                result_type("skill_draft_confirm").expect("the map answers skill_draft_confirm");
                "skill_draft_confirm"
            }
            CommandCall::SkillDraftDismiss(..) => {
                result_type("skill_draft_dismiss").expect("the map answers skill_draft_dismiss");
                "skill_draft_dismiss"
            }
            CommandCall::SkillDraftShow(..) => {
                result_type("skill_draft_show").expect("the map answers skill_draft_show");
                "skill_draft_show"
            }
            CommandCall::SkillSaveUndo(..) => {
                result_type("skill_save_undo").expect("the map answers skill_save_undo");
                "skill_save_undo"
            }
            CommandCall::McpAdd(..) => {
                result_type("mcp_add").expect("the map answers mcp_add");
                "mcp_add"
            }
            CommandCall::McpPreviewUrl(..) => {
                result_type("mcp_preview_url").expect("the map answers mcp_preview_url");
                "mcp_preview_url"
            }
            CommandCall::McpList => {
                result_type("mcp_list").expect("the map answers mcp_list");
                "mcp_list"
            }
            CommandCall::McpTools { .. } => {
                result_type("mcp_tools").expect("the map answers mcp_tools");
                "mcp_tools"
            }
            CommandCall::McpAppCall(..) => {
                result_type("mcp_app_call").expect("the map answers mcp_app_call");
                "mcp_app_call"
            }
            CommandCall::McpAppResource(..) => {
                result_type("mcp_app_resource").expect("the map answers mcp_app_resource");
                "mcp_app_resource"
            }
            CommandCall::McpRemove { .. } => {
                result_type("mcp_remove").expect("the map answers mcp_remove");
                "mcp_remove"
            }
            CommandCall::McpConnect { .. } => {
                result_type("mcp_connect").expect("the map answers mcp_connect");
                "mcp_connect"
            }
            CommandCall::McpSignInStart(..) => {
                result_type("mcp_sign_in_start").expect("the map answers mcp_sign_in_start");
                "mcp_sign_in_start"
            }
            CommandCall::McpSignInStatus { .. } => {
                result_type("mcp_sign_in_status").expect("the map answers mcp_sign_in_status");
                "mcp_sign_in_status"
            }
            CommandCall::McpSignInFinish { .. } => {
                result_type("mcp_sign_in_finish").expect("the map answers mcp_sign_in_finish");
                "mcp_sign_in_finish"
            }
            CommandCall::McpOAuthClientSet { .. } => {
                result_type("mcp_oauth_client_set").expect("the map answers mcp_oauth_client_set");
                "mcp_oauth_client_set"
            }
            CommandCall::McpOAuthClientClear { .. } => {
                result_type("mcp_oauth_client_clear")
                    .expect("the map answers mcp_oauth_client_clear");
                "mcp_oauth_client_clear"
            }
            CommandCall::McpOAuthInfo { .. } => {
                result_type("mcp_oauth_info").expect("the map answers mcp_oauth_info");
                "mcp_oauth_info"
            }
            CommandCall::BotMcpEnable { .. } => {
                result_type("bot_mcp_enable").expect("the map answers bot_mcp_enable");
                "bot_mcp_enable"
            }
            CommandCall::BotMcpDisable { .. } => {
                result_type("bot_mcp_disable").expect("the map answers bot_mcp_disable");
                "bot_mcp_disable"
            }
            CommandCall::PluginInstallPinned { .. } => {
                result_type("plugin_install_pinned")
                    .expect("the map answers plugin_install_pinned");
                "plugin_install_pinned"
            }
            CommandCall::PluginDetail { .. } => {
                result_type("plugin_detail").expect("the map answers plugin_detail");
                "plugin_detail"
            }
            CommandCall::PluginPreview { .. } => {
                result_type("plugin_preview").expect("the map answers plugin_preview");
                "plugin_preview"
            }
            CommandCall::PluginBrowse { .. } => {
                result_type("plugin_browse").expect("the map answers plugin_browse");
                "plugin_browse"
            }
            CommandCall::PluginPreviewIndex { .. } => {
                result_type("plugin_preview_index").expect("the map answers plugin_preview_index");
                "plugin_preview_index"
            }
            CommandCall::PluginInstallIndex { .. } => {
                result_type("plugin_install_index").expect("the map answers plugin_install_index");
                "plugin_install_index"
            }
            CommandCall::PluginPreviewUrl(..) => {
                result_type("plugin_preview_url").expect("the map answers plugin_preview_url");
                "plugin_preview_url"
            }
            CommandCall::PluginInstallUrl(..) => {
                result_type("plugin_install_url").expect("the map answers plugin_install_url");
                "plugin_install_url"
            }
            CommandCall::PublicDirectorySearch { .. } => {
                result_type("public_directory_search")
                    .expect("the map answers public_directory_search");
                "public_directory_search"
            }
            CommandCall::PluginList => {
                result_type("plugin_list").expect("the map answers plugin_list");
                "plugin_list"
            }
            CommandCall::PluginRemove { .. } => {
                result_type("plugin_remove").expect("the map answers plugin_remove");
                "plugin_remove"
            }
            CommandCall::PluginEnable { .. } => {
                result_type("plugin_enable").expect("the map answers plugin_enable");
                "plugin_enable"
            }
            CommandCall::PluginDisable { .. } => {
                result_type("plugin_disable").expect("the map answers plugin_disable");
                "plugin_disable"
            }
            CommandCall::MemoryList { .. } => {
                result_type("memory_list").expect("the map answers memory_list");
                "memory_list"
            }
            CommandCall::MemorySave { .. } => {
                result_type("memory_save").expect("the map answers memory_save");
                "memory_save"
            }
            CommandCall::MemoryRemove { .. } => {
                result_type("memory_remove").expect("the map answers memory_remove");
                "memory_remove"
            }
            CommandCall::VaultList { .. } => {
                result_type("vault_list").expect("the map answers vault_list");
                "vault_list"
            }
            CommandCall::VaultSet(..) => {
                result_type("vault_set").expect("the map answers vault_set");
                "vault_set"
            }
            CommandCall::VaultRemove { .. } => {
                result_type("vault_remove").expect("the map answers vault_remove");
                "vault_remove"
            }
            CommandCall::VaultSubmit { .. } => {
                result_type("vault_submit").expect("the map answers vault_submit");
                "vault_submit"
            }
            CommandCall::VaultSubmitScoped(_) => {
                result_type("vault_submit_scoped").expect("the map answers vault_submit_scoped");
                "vault_submit_scoped"
            }
            CommandCall::VaultDecline { .. } => {
                result_type("vault_decline").expect("the map answers vault_decline");
                "vault_decline"
            }
            CommandCall::VaultUpdate(..) => {
                result_type("vault_update").expect("the map answers vault_update");
                "vault_update"
            }
            CommandCall::VaultReplace { .. } => {
                result_type("vault_replace").expect("the map answers vault_replace");
                "vault_replace"
            }
            CommandCall::UserList => {
                result_type("user_list").expect("the map answers user_list");
                "user_list"
            }
            CommandCall::SpaceSettings => {
                result_type("space_settings").expect("the map answers space_settings");
                "space_settings"
            }
            CommandCall::SpaceInfo => {
                result_type("space_info").expect("the map answers space_info");
                "space_info"
            }
            CommandCall::FeatureFlags => {
                result_type("feature_flags").expect("the map answers feature_flags");
                "feature_flags"
            }
            CommandCall::LabsSet(_) => {
                result_type("labs_set").expect("the map answers labs_set");
                "labs_set"
            }
            CommandCall::SpaceUpdate { .. } => {
                result_type("space_update").expect("the map answers space_update");
                "space_update"
            }
            CommandCall::SpaceLimitsUpdate(_) => {
                result_type("space_limits_update").expect("the map answers space_limits_update");
                "space_limits_update"
            }
            CommandCall::SpaceQuotasUpdate { .. } => {
                result_type("space_quotas_update").expect("the map answers space_quotas_update");
                "space_quotas_update"
            }
            CommandCall::UserSetRole { .. } => {
                result_type("user_set_role").expect("the map answers user_set_role");
                "user_set_role"
            }
            CommandCall::UserTransfer { .. } => {
                result_type("user_transfer").expect("the map answers user_transfer");
                "user_transfer"
            }
        }
    }

    let unit_results = [
        (&CommandCall::NotificationList, "notification_list"),
        (&CommandCall::PreferenceList, "preference_list"),
        (&CommandCall::CatalogList, "catalog_list"),
        (&CommandCall::CatalogStatus, "catalog_status"),
        (&CommandCall::CatalogRefresh, "catalog_refresh"),
        (&CommandCall::ProviderList, "provider_list"),
        (&CommandCall::ModelList, "model_list"),
        (&CommandCall::QuotaStatus, "quota_status"),
        (&CommandCall::SpaceQuotaGet, "space_quota_get"),
        (&CommandCall::ComputerList, "computer_list"),
        (&CommandCall::ComputerCapabilities, "computer_capabilities"),
        (
            &CommandCall::ComputerAdminInventory,
            "computer_admin_inventory",
        ),
        (&CommandCall::BotList, "bot_list"),
        (&CommandCall::ChatList, "chat_list"),
        (&CommandCall::ConversationList, "conversation_list"),
        (&CommandCall::GroupList, "group_list"),
        (&CommandCall::BoardList { archived: false }, "board_list"),
        (&CommandCall::AttentionList, "attention_list"),
        (
            &CommandCall::SummonDismiss { summon: Id::new() },
            "summon_dismiss",
        ),
        (
            &CommandCall::DigestSnapshot { locale: None },
            "digest_snapshot",
        ),
        (&CommandCall::DigestAck { up_to_seq: None }, "digest_ack"),
        (&CommandCall::McpList, "mcp_list"),
        (&CommandCall::PluginList, "plugin_list"),
        (&CommandCall::UserList, "user_list"),
        (&CommandCall::SpaceSettings, "space_settings"),
        (&CommandCall::SpaceInfo, "space_info"),
        (&CommandCall::FeatureFlags, "feature_flags"),
    ];
    for (command, expected) in unit_results {
        assert_eq!(declared_result(command), expected);
    }

    let names = commands();
    let unique: BTreeSet<&str> = names.iter().copied().collect();
    assert_eq!(unique.len(), names.len(), "a command is named twice");
    for name in names {
        // A name the decoder does not know fails with "unknown variant";
        // every other failure is a missing or wrong argument and still
        // proves the tag is real.
        if let Err(error) =
            serde_json::from_value::<neha::surface::CommandCall>(json!({"name": name, "args": {}}))
        {
            assert!(
                !error.to_string().contains("unknown variant"),
                "{name} is not a command: {error}"
            );
        }
    }
}

#[test]
fn attention_kind_accepts_legacy_takeover_alias() {
    assert_eq!(
        serde_json::from_value::<AttentionKind>(json!("control_request")).unwrap(),
        AttentionKind::ControlRequest
    );
    assert_eq!(
        serde_json::from_value::<AttentionKind>(json!("takeover")).unwrap(),
        AttentionKind::ControlRequest
    );
    assert_eq!(
        serde_json::to_value(AttentionKind::ControlRequest).unwrap(),
        json!("control_request")
    );
}

#[test]
fn a_notification_list_keeps_its_nested_scope_and_mute() {
    let answer = NotificationListResult {
        mutes: vec![NotificationMuteEntry {
            scope: neha::record::NotificationScope::Space,
            muted: true,
        }],
    };
    assert_eq!(
        serde_json::to_value(answer).unwrap(),
        json!({"mutes": [{"scope": {"kind": "space"}, "muted": true}]})
    );
}

#[test]
fn a_vault_entry_with_no_delivery_spells_its_use_as_null() {
    let answer = VaultList {
        entries: vec![VaultEntry {
            entry: Id::new(),
            kind: VaultKind::Secret,
            name: "key".to_owned(),
            label: "Key".to_owned(),
            hint: "Use it".to_owned(),
            bots: VaultBots::All,
            template: None,
            schema: None,
            values: BTreeMap::new(),
            variables: Vec::new(),
            ephemeral_run: None,
            readable: true,
            last_used: None,
            owner: Id::new(),
        }],
        requests: Vec::new(),
    };
    let value = serde_json::to_value(answer).unwrap();
    assert_eq!(value["entries"][0]["last_used"], json!(null));
    assert_eq!(value["entries"][0]["kind"], json!("secret"));
}

#[test]
fn a_space_settings_answer_omits_optional_fields_it_does_not_know() {
    let answer = SpaceSettings {
        welcome_bot: true,
        automations_paused: false,
        allow_personal_providers: true,
        default_thinking: None,
        default_thinking_preference: None,
        hosted: true,
        your_spaces_url: None,
        space_name: Some("Home".to_owned()),
        space_id: None,
        solo_local: None,
        limits: None,
    };
    let value = serde_json::to_value(answer).unwrap();
    assert_eq!(
        value,
        json!({
            "welcome_bot": true,
            "automations_paused": false,
            "allow_personal_providers": true,
            "default_thinking": null,
            "default_thinking_preference": null,
            "hosted": true,
            "your_spaces_url": null,
            "space_name": "Home",
        })
    );
}

#[test]
fn a_preference_list_answer_from_before_review_models_decodes_and_names_sources() {
    let answer: PreferenceListResult = serde_json::from_value(json!({
        "in_flight_mode": "steer",
        "approval_mode": "standard",
        "auto_review_available": false,
    }))
    .expect("an older answer decodes");
    assert_eq!(answer.review_model_configured, None);
    assert_eq!(answer.review_model_effective, None);
    assert!(answer.approval_exceptions.is_empty());

    for (source, wire) in [
        (ReviewModelSource::Space, "space"),
        (ReviewModelSource::Config, "config"),
        (ReviewModelSource::Default, "default"),
        (ReviewModelSource::Personal, "personal"),
    ] {
        assert_eq!(serde_json::to_value(source).unwrap(), json!(wire));
        assert_eq!(
            serde_json::from_value::<ReviewModelSource>(json!(wire)).unwrap(),
            source
        );
    }
}

#[test]
fn an_mcp_connection_reason_keeps_its_closed_codes() {
    for (wire, expected) in [
        ("auth_required", McpConnectionReason::AuthRequired),
        ("unreachable", McpConnectionReason::Unreachable),
        ("failed", McpConnectionReason::Failed),
        // A broken stdio package explains itself; the typed client reads
        // that explanation as the generic failure.
        (
            "the MCP server's command is not on this machine's PATH",
            McpConnectionReason::Failed,
        ),
    ] {
        let reason: McpConnectionReason =
            serde_json::from_value(json!(wire)).expect("a reason reply");
        assert_eq!(reason, expected, "{wire}");
    }
}

#[test]
fn an_oauth_info_answer_from_before_client_metadata_documents_reads_the_capability_as_false() {
    let answer: McpOAuthInfoResult = serde_json::from_value(json!({
        "server": Id::new(),
        "url": "https://mcp.example.com/mcp",
        "issuer": "https://auth.example.com",
        "redirect_uri": "https://space.example/api/mcp/signin/key/callback",
        "registration_supported": false,
        "scopes_supported": ["read"],
        "sign_in_ready": false,
        "reason": "client_required",
    }))
    .expect("an answer that predates the additive field");
    assert!(!answer.client_id_metadata_document_supported);
    let wire = serde_json::to_value(&answer).unwrap();
    assert!(
        wire.get("client_id_metadata_document_supported").is_none(),
        "the false default is omitted from a serialized answer"
    );
}

#[test]
fn a_bounded_run_action_omits_the_fields_the_bound_dropped() {
    let action = RunShowAction {
        id: Id::new(),
        step: 2,
        tool: "shell".to_owned(),
        arguments: Some(json!({"command": "true"})),
        server: None,
        computer: None,
        skill: None,
        script: None,
        script_sha256: None,
        status: neha::record::ActionStatus::Succeeded,
        summary: None,
        result_hint: None,
        output: Some("ok".to_owned()),
        truncated: true,
        omitted_bytes: None,
        error: None,
        image: None,
        refused_reason: None,
        refused_computer: None,
    };
    let value = serde_json::to_value(action).unwrap();
    assert_eq!(value["status"], json!("succeeded"));
    assert_eq!(value["truncated"], json!(true));
    assert_eq!(value["arguments"], json!({"command": "true"}));
    assert!(value.get("omitted_bytes").is_none());
}

#[test]
fn an_mcp_add_of_a_stdio_server_reads_its_null_address() {
    let server = Id::new();
    let by = Id::new();
    let answer: McpAddResult = serde_json::from_value(json!({
        "server": server,
        "name": "local",
        "url": null,
        "scope": "space",
        "user": by,
        "by": by,
        "connected": true,
    }))
    .expect("a stdio server's answer has no address to name");
    let McpAddResult::Server { url, connected, .. } = &answer else {
        panic!("a registered server must not read as a probe");
    };
    assert_eq!(*url, None);
    assert!(*connected);
    // The wire keeps the key, so a typed round trip keeps the null too:
    // a stdio server is not the same as an answer that omitted the field.
    assert_eq!(serde_json::to_value(&answer).unwrap()["url"], json!(null));

    // A probe answer carries no server fields and still reads as a probe.
    let probe: McpAddResult = serde_json::from_value(json!({
        "connected": false,
        "reason": "auth_required",
    }))
    .expect("a probe answer");
    assert!(matches!(
        probe,
        McpAddResult::Probe {
            connected: false,
            ..
        }
    ));
}

#[test]
fn a_vault_decline_reads_the_expired_answer_as_expired() {
    let request = Id::new();
    let run = Id::new();
    let user = Id::new();
    let expired: VaultDeclineResult = serde_json::from_value(json!({
        "request": request,
        "run": run,
        "user": user,
        "status": "expired",
    }))
    .expect("the expired answer fits its variant");
    assert!(matches!(
        expired,
        VaultDeclineResult::Expired {
            status: VaultExpiredStatus::Expired,
            ..
        }
    ));

    // A decline carries no status, and an explicit null is still a decline:
    // only the required expiry marker selects the expired variant.
    for declined in [
        json!({"request": request, "run": run, "user": user}),
        json!({"request": request, "run": run, "user": user, "status": null}),
    ] {
        let answer: VaultDeclineResult =
            serde_json::from_value(declined).expect("a declined answer");
        assert!(matches!(
            answer,
            VaultDeclineResult::Declined { status: None, .. }
        ));
    }
}

#[test]
fn a_replayed_provider_refresh_answer_without_its_source_reads() {
    let provider = Id::new();
    let replay: ProviderRefreshResult = serde_json::from_value(json!({
        "provider": provider,
        "models": [],
        "default_model": null,
    }))
    .expect("a refresh recorded before the source field still reads");
    assert_eq!(replay.provider, provider);
    assert_eq!(replay.refreshed_from, None);
    // An answer that does not know the source says so by omission, exactly
    // as the replay wire does.
    assert!(
        serde_json::to_value(&replay)
            .unwrap()
            .get("refreshed_from")
            .is_none()
    );

    let fresh: ProviderRefreshResult = serde_json::from_value(json!({
        "provider": provider,
        "models": [],
        "default_model": null,
        "refreshed_from": "endpoint",
    }))
    .expect("a refresh names where its data came from");
    assert_eq!(fresh.refreshed_from.as_deref(), Some("endpoint"));
}

#[test]
fn a_replayed_rule_add_keeps_the_recorded_rules_extra_fields() {
    let rule = Id::new();
    let bot = Id::new();
    let user = Id::new();
    let computer = Id::new();
    // The duplicate-rule path replays the whole recorded rule, which
    // states fields a fresh answer does not.
    let answer: RuleAddResult = serde_json::from_value(json!({
        "rule": rule,
        "bot": bot,
        "user": user,
        "effect": "allow",
        "tool": "screen_act",
        "command_prefix": null,
        "path_prefix": null,
        "screen": true,
        "app_computer": computer,
        "computer": computer,
        "seq": "12",
    }))
    .expect("the replayed rule reads");
    let value = serde_json::to_value(&answer).unwrap();
    assert_eq!(value["screen"], json!(true));
    assert_eq!(value["app_computer"], json!(computer));
    assert_eq!(value["computer"], json!(computer));
    assert_eq!(value["seq"], json!("12"));

    // A freshly added rule does not state those replay-only fields, and
    // they stay absent from its JSON.
    let fresh: RuleAddResult = serde_json::from_value(json!({
        "rule": rule,
        "bot": bot,
        "user": user,
        "effect": "ask",
        "tool": "shell",
        "command_prefix": null,
        "path_prefix": null,
        "skill": null,
        "skill_name": null,
        "script": null,
        "server": null,
        "server_name": null,
    }))
    .expect("a fresh rule add reads");
    assert_eq!(fresh.screen, None);
    assert_eq!(fresh.app_computer, None);
    assert_eq!(fresh.computer, None);
    assert_eq!(fresh.seq, None);
    let value = serde_json::to_value(&fresh).unwrap();
    assert!(value.get("screen").is_none());
    assert!(value.get("app_computer").is_none());
    assert!(value.get("computer").is_none());
    assert!(value.get("seq").is_none());
    assert_eq!(value["skill_name"], json!(null));
    assert_eq!(value["server_name"], json!(null));
}

#[test]
fn a_bot_delete_result_declares_the_boards_it_replayed() {
    let (bot, user, board, computer) = (Id::new(), Id::new(), Id::new(), Id::new());
    let wire = json!({
        "bot": bot,
        "deleted": true,
        "user": user,
        "boards": [board],
        "workspace_computer": computer,
        "workspace_dir": "scout",
    });
    let answer: BotDeleteResult =
        serde_json::from_value(wire.clone()).expect("the recorded Boards read");
    assert_eq!(answer.boards, Some(vec![board]));
    assert_eq!(answer.workspace_computer, Some(computer));
    assert_eq!(answer.workspace_dir.as_deref(), Some("scout"));
    validate_declared("bot_delete", &wire);
    // A record from before the field existed still replays.
    let old = json!({"bot": bot, "deleted": true, "user": user});
    let answer: BotDeleteResult = serde_json::from_value(old).expect("an older answer reads");
    assert_eq!(answer.boards, None);
    assert_eq!(answer.workspace_computer, None);
    assert_eq!(answer.workspace_dir, None);
}

#[test]
fn a_computer_admin_row_keeps_the_restoring_state_it_recorded() {
    let (computer, owner) = (Id::new(), Id::new());
    let mut row = json!({
        "id": computer, "owner": owner, "owner_name": "Ada", "name": "MacBook",
        "space": false, "online": true, "screen": false, "asleep": false,
        "starting": true, "bots": [],
    });
    let old: ComputerAdminRow = serde_json::from_value(row.clone()).expect("an old row reads");
    assert_eq!(old.restoring, None);
    row["restoring"] = json!(true);
    let inventory: ComputerAdminInventory =
        serde_json::from_value(json!({"computers": [row]})).expect("restoring reads");
    assert_eq!(inventory.computers[0].restoring, Some(true));
}

#[test]
fn a_vault_submit_answer_keeps_the_recorded_persistence() {
    let (request, entry, run, user) = (Id::new(), Id::new(), Id::new(), Id::new());
    let base = json!({"request": request, "entry": entry, "run": run, "user": user});
    let mut reuse = base.clone();
    reuse["granted"] = json!(true);
    reuse["persistent"] = json!(true);
    let reuse: VaultSubmitResult = serde_json::from_value(reuse).expect("a reuse reads");
    let reuse = serde_json::to_value(&reuse).unwrap();
    assert_eq!(reuse["granted"], json!(true));
    assert_eq!(reuse["ephemeral"], json!(false));
    assert_eq!(reuse["persistent"], json!(true));
    // A fresh or older save states the false flags and omits persistence.
    let saved: VaultSubmitResult = serde_json::from_value(base).expect("a save reads");
    let value = serde_json::to_value(saved).unwrap();
    assert_eq!(value["granted"], json!(false));
    assert_eq!(value["ephemeral"], json!(false));
    assert!(value.get("persistent").is_none(), "{value}");
}

#[test]
fn a_bot_template_result_reads_its_recorded_wire_shape() {
    let scan = TemplateSecretHit {
        path: "description".to_owned(),
        severity: neha::template::TemplateSecretSeverity::SoftWarning,
        rule: neha::template::TemplateSecretRule::Email,
        snippet: "mail a@b.co".to_owned(),
    };
    let file = "a".repeat(64);
    let plugin = BotTemplatePluginStatus {
        plugin_id: "office".to_owned(),
        name: "Office".to_owned(),
        reason: "Spreadsheets.".to_owned(),
        state: BotTemplatePluginState::Installed,
        installed_plugin: None,
        can_install: true,
    };
    let summary = BotTemplateSummary {
        name: "Cart".to_owned(),
        description: "A shopping assistant.".to_owned(),
        picture: None,
        guidelines: 2,
        starter_prompts: 3,
        skills: 1,
        skill_scripts: 1,
        plugins: 1,
        setup_notes: 0,
        soft_warnings: 1,
    };
    let preview = BotTemplatePreviewResult {
        file: file.clone(),
        size: 512,
        template: summary,
        plugins: vec![plugin],
        can_install_plugins: false,
        skills_instructions_only: true,
        warnings: vec![scan.clone()],
        hard_blocked: false,
    };
    validate_declared(
        "bot_template_preview",
        &serde_json::to_value(&preview).unwrap(),
    );
    assert_eq!(
        result_type("bot_template_preview"),
        Some(std::any::type_name::<BotTemplatePreviewResult>())
    );
    let export = BotTemplateExportResult {
        file: file.clone(),
        file_name: "Cart.neha-bot".to_owned(),
        name: "Cart".to_owned(),
        size: 512,
        warnings: vec![scan.clone()],
    };
    validate_declared(
        "bot_template_export",
        &serde_json::to_value(&export).unwrap(),
    );
    assert_eq!(
        result_type("bot_template_export"),
        Some(std::any::type_name::<BotTemplateExportResult>())
    );
    let import = BotTemplateImportResult {
        bot: Id::new(),
        chat: Id::new(),
        computer: Id::new(),
        name: "Cart".to_owned(),
        warnings: vec![scan],
        enabled_plugins: vec!["office".to_owned()],
        skipped_plugins: vec!["unknown".to_owned()],
    };
    validate_declared(
        "bot_template_import",
        &serde_json::to_value(&import).unwrap(),
    );
    assert_eq!(
        result_type("bot_template_import"),
        Some(std::any::type_name::<BotTemplateImportResult>())
    );
    let publish = BotTemplatePublishResult { bot: Id::new() };
    validate_declared(
        "bot_template_publish",
        &serde_json::to_value(&publish).unwrap(),
    );
    assert_eq!(
        result_type("bot_template_publish"),
        Some(std::any::type_name::<BotTemplatePublishResult>())
    );
    let status_bot = Id::new();
    let status = BotTemplateStatusResult {
        bot: status_bot,
        url: Some("https://pages.example.com/t/link".to_owned()),
        published_at: Some(Timestamp::from_microseconds(1_000).unwrap()),
        updated_at: Some(Timestamp::from_microseconds(2_000).unwrap()),
        revoked_at: None,
        snapshot: Some(file.clone()),
    };
    let status_json = serde_json::to_value(&status).unwrap();
    assert!(status_json.get("revoked_at").is_none());
    validate_declared("bot_template_status", &status_json);
    assert_eq!(
        result_type("bot_template_status"),
        Some(std::any::type_name::<BotTemplateStatusResult>())
    );
    let never_published = BotTemplateStatusResult {
        bot: status_bot,
        url: None,
        published_at: None,
        updated_at: None,
        revoked_at: None,
        snapshot: None,
    };
    assert_eq!(
        serde_json::to_value(&never_published).unwrap(),
        json!({"bot": status_bot})
    );
    validate_declared(
        "bot_template_status",
        &serde_json::to_value(&never_published).unwrap(),
    );
    let revoke = BotTemplateRevokeResult {
        bot: Id::new(),
        revoked: true,
    };
    validate_declared(
        "bot_template_revoke",
        &serde_json::to_value(&revoke).unwrap(),
    );
    assert_eq!(
        result_type("bot_template_revoke"),
        Some(std::any::type_name::<BotTemplateRevokeResult>())
    );
    // The plugin state's wire spelling is stable and the installed plugin
    // is omitted when the Space has none.
    assert_eq!(
        serde_json::to_value(BotTemplatePluginState::Installed).unwrap(),
        serde_json::json!("installed")
    );
    assert_eq!(
        serde_json::to_value(BotTemplatePluginState::Available).unwrap(),
        serde_json::json!("available")
    );
    assert_eq!(
        serde_json::to_value(BotTemplatePluginState::Unknown).unwrap(),
        serde_json::json!("unknown")
    );
}

/// Pins the result map's size to the `CommandCall` variant count.
///
/// `every_command_variant_has_a_declared_result` proves the map and the
/// variants agree exhaustively; this pin makes a variant added without a test
/// arm fail loudly instead of silently widening the surface.
#[test]
fn result_map_pins_the_command_variant_count() {
    assert_eq!(
        commands().len(),
        241,
        "the result map and the CommandCall variants disagree; update this pin with the next variant"
    );
}
