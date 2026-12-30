//! Relative Space paths shared by server registration, clients and `neha-wire`.

/// Pass every Space route to a consumer. Parameters are listed in path order.
#[macro_export]
macro_rules! with_space_endpoints {
    ($consumer:ident) => {
        $consumer! {
            BOT_TEMPLATE_FILES => "/api/bot-template/files";
            BOT_TEMPLATE_FILES_BY_DIGEST, bot_template_files_by_digest(digest) => "/api/bot-template/files/{digest}";
            BOT_AUDIO_TRANSCRIBE => "/api/bot/audio/transcribe";
            BOT_BOARD => "/api/bot/board";
            BOT_EXPORT => "/api/bot/export";
            BOT_FILES => "/api/bot/files";
            BOT_FILES_BY_ID, bot_files_by_id(id) => "/api/bot/files/{id}";
            BOT_LIBRARY => "/api/bot/library";
            BOT_MESSAGES => "/api/bot/messages";
            BOT_PAGES => "/api/bot/pages";
            BOT_PAGES_BY_PAGE, bot_pages_by_page(page) => "/api/bot/pages/{page}";
            BOT_TASKS => "/api/bot/tasks";
            BOT_TASKS_BY_TASK, bot_tasks_by_task(task) => "/api/bot/tasks/{task}";
            BOT_THREADS_BY_THREAD, bot_threads_by_thread(thread) => "/api/bot/threads/{thread}";
            CHANNELS => "/api/channels";
            CHANNELS_TELEGRAM_AUTH_START => "/api/channels/telegram/auth/start";
            CHANNELS_TELEGRAM_AUTH_BY_AUTH, channels_telegram_auth_by_auth(auth) => "/api/channels/telegram/auth/{auth}";
            CHANNELS_WEIXIN_AUTH_START => "/api/channels/weixin/auth/start";
            CHANNELS_WEIXIN_AUTH_BY_AUTH, channels_weixin_auth_by_auth(auth) => "/api/channels/weixin/auth/{auth}";
            CHANNELS_BY_KIND, channels_by_kind(kind) => "/api/channels/{kind}";
            CHATS_BY_CHAT_EXPORT, chats_by_chat_export(chat) => "/api/chats/{chat}/export";
            CHATS_BY_CHAT_FILES, chats_by_chat_files(chat) => "/api/chats/{chat}/files";
            COMPUTER_PAIR => "/api/computer/pair";
            COMPUTER_PAIR_TOKEN => "/api/computer/pair-token";
            COMPUTER_SCREEN => "/api/computer/screen";
            COMPUTER_SOCKET => "/api/computer/socket";
            COMPUTER_TICKET => "/api/computer/ticket";
            COMPUTER_UPDATE_ARTIFACT_BY_TARGET_BY_KIND, computer_update_artifact_by_target_by_kind(target, kind) => "/api/computer/update/artifact/{target}/{kind}";
            COMPUTER_UPDATE_DESKTOP_BY_FILENAME, computer_update_desktop_by_filename(filename) => "/api/computer/update/desktop/{filename}";
            COMPUTER_UPDATE_MANIFEST => "/api/computer/update/manifest";
            COMPUTERS_PAIR => "/api/computers/pair";
            COMPUTERS_PAIR_TOKEN => "/api/computers/pair-token";
            COMPUTERS_PAIR_BY_DEVICE, computers_pair_by_device(device) => "/api/computers/pair/{device}";
            COMPUTERS_BY_COMPUTER_SSH_UPGRADE, computers_by_computer_ssh_upgrade(computer) => "/api/computers/{computer}/ssh-upgrade";
            COMPUTERS_BY_COMPUTER_SSH_UPGRADE_BY_JOB, computers_by_computer_ssh_upgrade_by_job(computer, job) => "/api/computers/{computer}/ssh-upgrade/{job}";
            DIAGNOSTICS => "/api/diagnostics";
            FILES_BY_ID, files_by_id(id) => "/api/files/{id}";
            FILES_BY_ID_PREVIEW, files_by_id_preview(id) => "/api/files/{id}/preview";
            HOOKS_BY_AUTOMATION_ID, hooks_by_automation_id(automation_id) => "/hooks/v1/{automation_id}";
            LOGOUT => "/api/logout";
            LOGOUT_SPACE => "/api/logout/space";
            MCP_CARD_SANDBOX => "/api/mcp/card/sandbox";
            MCP_SIGNIN => "/api/mcp/signin";
            MCP_SIGNIN_BIND => "/api/mcp/signin/bind";
            MCP_SIGNIN_BY_KEY_CALLBACK, mcp_signin_by_key_callback(key) => "/api/mcp/signin/{key}/callback";
            ME => "/api/me";
            ME_LOCALE => "/api/me/locale";
            PAGE_PREVIEWS_PENDING => "/api/page-previews/pending";
            PAGE_PREVIEWS_BY_PAGE, page_previews_by_page(page) => "/api/page-previews/{page}";
            PAGES_BY_PAGE_CONTENT, pages_by_page_content(page) => "/api/pages/{page}/content";
            PAGES_BY_PAGE_DOWNLOAD, pages_by_page_download(page) => "/api/pages/{page}/download";
            PAGES_BY_PAGE_PRINT, pages_by_page_print(page) => "/api/pages/{page}/print";
            PUSH => "/api/push";
            PUSH_SUBSCRIPTIONS => "/api/push/subscriptions";
            RUNS_BY_RUN_ACTIONS_BY_ACTION_IMAGE, runs_by_run_actions_by_action_image(run, action) => "/api/runs/{run}/actions/{action}/image";
            SCREENS_BY_BOT, screens_by_bot(bot) => "/api/screens/{bot}";
            SHELL => "/api/shell";
            SOCKET => "/api/socket";
            SPACE_ATTENTION => "/api/space/attention";
            SPACE_BOOTSTRAP => "/api/space/bootstrap";
            SPACE_EXPORT => "/api/space/export";
            SPACE_INVITATIONS => "/api/space/invitations";
            SPACE_INVITATIONS_RECEIVED_COUNT => "/api/space/invitations/received-count";
            SPACE_INVITATIONS_BY_INVITATION_ID, space_invitations_by_invitation_id(invitation_id) => "/api/space/invitations/{invitation_id}";
            SPACE_INVITATIONS_BY_INVITATION_ID_REVOKE, space_invitations_by_invitation_id_revoke(invitation_id) => "/api/space/invitations/{invitation_id}/revoke";
            SPACE_INVITATIONS_BY_INVITATION_ID_URL, space_invitations_by_invitation_id_url(invitation_id) => "/api/space/invitations/{invitation_id}/url";
            SPACE_LEAVE => "/api/space/leave";
            SPACE_LEAVE_IMPACT => "/api/space/leave-impact";
            SPACE_MEMBERS => "/api/space/members";
            SPACE_MEMBERS_BY_LOCAL_USER_ID_REMOVE, space_members_by_local_user_id_remove(local_user_id) => "/api/space/members/{local_user_id}/remove";
            SPACE_MEMBERS_BY_LOCAL_USER_ID_REMOVE_IMPACT, space_members_by_local_user_id_remove_impact(local_user_id) => "/api/space/members/{local_user_id}/remove-impact";
            SPACE_NAME => "/api/space/name";
            VOICE_CONFIG => "/api/voice/config";
            VOICE_DICTATE => "/api/voice/dictate";
            VOICE_SESSION => "/api/voice/session";
            VOICE_SPEECH => "/api/voice/speech";
            VOICE_TRANSCRIBE => "/api/voice/transcribe";
            WIDGETS_ASSETS_BY_NAME, widgets_assets_by_name(name) => "/api/widgets/assets/{name}";
            WIDGETS_SANDBOX => "/api/widgets/sandbox";
            WIDGETS_BY_FILE_ID_CONTENT, widgets_by_file_id_content(file_id) => "/api/widgets/{file_id}/content";
            WIDGETS_BY_MESSAGE_ID_PROMOTE, widgets_by_message_id_promote(message_id) => "/api/widgets/{message_id}/promote";
        }
    };
}

use neha::define_api_endpoints;
with_space_endpoints!(define_api_endpoints);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn route_parameters_stay_in_their_own_segment() {
        assert_eq!(
            computer_update_artifact_by_target_by_kind("a/b?x", "文 #100%"),
            "/api/computer/update/artifact/a%2Fb%3Fx/%E6%96%87%20%23100%25"
        );
    }
}
