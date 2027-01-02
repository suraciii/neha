//! Bilingual (English and Chinese) user-facing copy for external chat channels.
//!
//! All user-visible strings sent to WeChat and Telegram live here so inbound
//! replies, waiting cards, batches, errors, and summaries follow one consistent
//! locale resolution rule:
//! 1. Persisted User UI locale (`user_locales`, `en-US` / `zh-CN`)
//! 2. Current Run `locale` (when available)
//! 3. Cached inbound BCP-47 `language_code` (e.g. Telegram `from.language_code`)
//! 4. Channel default (`Zh` for WeChat, `En` for Telegram)

use neha::record::{
    ActionTarget, ApprovalScope, BoardOpen, Caution, GroupOpen, OutgoingDraft, PluginsTab,
    SettingsSection,
};
use neha_channel::ChannelKind;
use neha_record::state::ChatStatus;

use super::{one_line, truncate_chars};

/// The supported output languages for external chat channels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ChannelLocale {
    En,
    Zh,
}

impl ChannelLocale {
    /// Parses a BCP-47 language tag (such as `zh-CN`, `zh-hans`, `en-US`, `en`).
    pub(crate) fn from_tag(tag: &str) -> Option<Self> {
        let lower = tag.trim().to_ascii_lowercase();
        if lower == "zh" || lower.starts_with("zh-") || lower.starts_with("zh_") {
            Some(Self::Zh)
        } else if lower == "en" || lower.starts_with("en-") || lower.starts_with("en_") {
            Some(Self::En)
        } else {
            None
        }
    }

    /// Strictly validates one persisted UI locale value (`en-US` or `zh-CN`).
    pub(crate) fn parse_strict(tag: &str) -> Option<&'static str> {
        match tag.trim() {
            "en-US" | "en-us" | "EN-US" => Some("en-US"),
            "zh-CN" | "zh-cn" | "ZH-CN" => Some("zh-CN"),
            _ => None,
        }
    }

    /// Returns the fallback language for one channel kind.
    pub(crate) const fn default_for(kind: ChannelKind) -> Self {
        match kind {
            ChannelKind::Weixin => Self::Zh,
            ChannelKind::Telegram => Self::En,
        }
    }

    /// Resolves the effective language from an optional persisted user locale,
    /// optional Run locale, optional inbound language tag, and channel kind.
    pub(crate) fn resolve_with_user(
        user_locale: Option<&str>,
        run_locale: Option<&str>,
        inbound_language: Option<&str>,
        kind: ChannelKind,
    ) -> Self {
        user_locale
            .and_then(Self::from_tag)
            .or_else(|| run_locale.and_then(Self::from_tag))
            .or_else(|| inbound_language.and_then(Self::from_tag))
            .unwrap_or_else(|| Self::default_for(kind))
    }

    /// Resolves the effective language from an optional Run locale, optional
    /// inbound language tag, and channel kind.
    #[cfg(test)]
    pub(crate) fn resolve(
        run_locale: Option<&str>,
        inbound_language: Option<&str>,
        kind: ChannelKind,
    ) -> Self {
        Self::resolve_with_user(None, run_locale, inbound_language, kind)
    }

    /// Returns the BCP-47 tag recorded on inbound `MessageSend.locale`.
    pub(crate) const fn bcp47(self) -> &'static str {
        match self {
            Self::En => "en-US",
            Self::Zh => "zh-CN",
        }
    }
}

pub(crate) fn telegram_paired_confirmation(
    locale: ChannelLocale,
    bot_name: Option<&str>,
) -> String {
    match (locale, bot_name) {
        (ChannelLocale::Zh, Some(name)) => {
            format!(
                "已连接到 Neha（当前对话 Bot：{name}）。现在可以直接在这里发消息，发送 /help 查看说明。"
            )
        }
        (ChannelLocale::Zh, None) => {
            "已连接到 Neha。现在可以直接在这里发消息，发送 /help 查看说明。".to_owned()
        }
        (ChannelLocale::En, Some(name)) => {
            format!(
                "Connected to Neha (current Bot: {name}). Send a message here anytime, or /help for commands."
            )
        }
        (ChannelLocale::En, None) => {
            "Connected to Neha. Send a message here anytime, or /help for commands.".to_owned()
        }
    }
}

pub(crate) fn no_target_bot(locale: ChannelLocale) -> &'static str {
    match locale {
        ChannelLocale::Zh => "还没有可用的 Bot。创建或启用 Bot 后，这里会自动跟随你的主 Bot。",
        ChannelLocale::En => {
            "No Bot is available yet. Once a Bot is created and enabled, this channel will follow your Primary Bot."
        }
    }
}

pub(crate) fn target_bot_unavailable(locale: ChannelLocale) -> &'static str {
    match locale {
        ChannelLocale::Zh => "当前目标 Bot 暂时不可用，请确认 Bot 已创建并启用。",
        ChannelLocale::En => {
            "The target Bot is currently unavailable. Please check that the Bot exists and is enabled."
        }
    }
}

pub(crate) fn help_text(locale: ChannelLocale, kind: ChannelKind) -> &'static str {
    match (locale, kind) {
        (ChannelLocale::Zh, ChannelKind::Weixin) => {
            "你可以这样回复：
1 #A<n>：允许该操作（同意 / 可以 / 好 也可以）
2 #A<n>：总是允许该操作
0 #A<n>：拒绝该操作（不用 / 取消 也可以）
<回答> #Q<编号>：回答指定提问；/skip #Q<编号> 跳过
0 #V<编号> / #V<编号> 0：拒绝指定凭证请求
0 #T<编号> / #T<编号> 0：暂不控制指定屏幕请求
1 #S<编号> / 0 #S<编号>：保存或取消指定的技能草稿
全部允许：允许当前对话中所有待批操作
直接回复编号或文字：回答提问
/skip：跳过当前提问
/stop：停止当前运行
/status：查看 Bot、聊天与待处理事项
发送图片、文件或语音：保存到聊天
运行完成后 24 小时内，我会把结果推送到这里。"
        }
        (ChannelLocale::En, ChannelKind::Weixin) => {
            "How to reply:
1 #A<n>: Allow once (allow works too)
2 #A<n>: Always allow
0 #A<n>: Deny (deny works too)
<answer> #Q<tag>: Answer a tagged question; /skip #Q<tag> to skip
0 #V<tag> or #V<tag> 0: Decline a tagged credential request
0 #T<tag> or #T<tag> 0: Decline a tagged control request
1 #S<tag> / 0 #S<tag>: Save or dismiss a tagged skill draft
allow all: Allow all pending approvals in this Chat
Reply with a number or text: Answer a single question
/skip: Skip the current question
/stop: Stop the current run
/status: Show current Bot, Chat, and pending items
Send images, files, or voice: Saved to Chat
Results are pushed here within 24 hours of your last message."
        }
        (ChannelLocale::Zh, ChannelKind::Telegram) => {
            "使用说明：
审批、单选提问、控制与凭证请求可直接点击消息下方的按钮处理。
也可以用文字回复：
1 #A<n> / 2 #A<n> / 0 #A<n>：审批指定操作
<回答> #Q<编号> 或 /skip #Q<编号>：回答或跳过指定提问
0 #V<编号> / 0 #T<编号>：拒绝凭证或控制请求
1 #S<编号> / 0 #S<编号>：保存或取消指定的技能草稿
全部允许：允许当前对话中所有待批操作
/stop：停止当前运行
/status：查看 Bot、聊天与待处理事项
发送图片、文件或语音：保存到聊天（凭证密钥仅在 Neha 客户端填写）。"
        }
        (ChannelLocale::En, ChannelKind::Telegram) => {
            "How to use this Bot:
Tap the inline buttons under approval, question, control, or credential cards.
You can also reply with text:
1 #A<n> / 2 #A<n> / 0 #A<n>: Decide a tagged approval
<answer> #Q<tag> or /skip #Q<tag>: Answer or skip a tagged question
0 #V<tag> / 0 #T<tag>: Decline a credential or control request
1 #S<tag> / 0 #S<tag>: Save or dismiss a tagged skill draft
allow all: Allow all pending approvals in this Chat
/stop: Stop the current run
/status: Show current Bot, Chat, and pending items
Send photos, files, or voice notes: Saved to Chat (Vault secrets are entered only in Neha)."
        }
    }
}

pub(crate) fn ambiguous_reply(locale: ChannelLocale) -> &'static str {
    match locale {
        ChannelLocale::Zh => {
            "当前有多条待处理请求，请带编号回复：审批用 1 #A<n> 允许、0 #A<n> 拒绝；提问用 回答内容 #Q<编号> 或 /skip #Q<编号>；凭证用 0 #V<编号>；控制请求用 0 #T<编号>。用 /status 查看全部待处理。"
        }
        ChannelLocale::En => {
            "Multiple requests are waiting. Include a tag: 1 #A<n> / 0 #A<n> for approvals, <answer> #Q<tag> or /skip #Q<tag> for questions, 0 #V<tag> for credentials, 0 #T<tag> for control requests. Send /status to list all."
        }
    }
}

pub(crate) fn status_read_failed(locale: ChannelLocale, error: &impl std::fmt::Display) -> String {
    match locale {
        ChannelLocale::Zh => format!("状态读取失败：{error}"),
        ChannelLocale::En => format!("Could not read status: {error}"),
    }
}

pub(crate) fn action_not_completed(
    locale: ChannelLocale,
    error: &impl std::fmt::Display,
) -> String {
    match locale {
        ChannelLocale::Zh => format!("操作未完成：{error}"),
        ChannelLocale::En => format!("Action failed: {error}"),
    }
}

pub(crate) fn no_running_task(locale: ChannelLocale) -> &'static str {
    match locale {
        ChannelLocale::Zh => "当前没有正在运行的工作。",
        ChannelLocale::En => "No run is currently active.",
    }
}

pub(crate) fn task_stopped(locale: ChannelLocale) -> &'static str {
    match locale {
        ChannelLocale::Zh => "已停止当前运行。",
        ChannelLocale::En => "Stopped the current run.",
    }
}

pub(crate) fn queued_request_cancelled(locale: ChannelLocale) -> &'static str {
    match locale {
        ChannelLocale::Zh => "已取消排队中的请求。",
        ChannelLocale::En => "Cancelled the queued request.",
    }
}

/// One `/status` line for the Chat's queued main Runs and whether the Bot is
/// busy in other Conversations.
pub(crate) fn queued_status_line(
    locale: ChannelLocale,
    queued: usize,
    busy_elsewhere: bool,
    bot_name: &str,
) -> String {
    match (locale, queued, busy_elsewhere) {
        (ChannelLocale::Zh, 0, _) => "排队中的请求：无".to_owned(),
        (ChannelLocale::Zh, count, true) => {
            format!("排队中的请求：{count} 个（{bot_name} 正在其他对话中运行）")
        }
        (ChannelLocale::Zh, count, false) => format!("排队中的请求：{count} 个"),
        (ChannelLocale::En, 0, _) => "Queued requests: none".to_owned(),
        (ChannelLocale::En, count, true) => {
            format!("Queued requests: {count} ({bot_name} is busy in another conversation)")
        }
        (ChannelLocale::En, count, false) => format!("Queued requests: {count}"),
    }
}

/// The single light notice sent once a channel message has stayed queued for
/// five seconds, naming how to cancel it only when `/stop` would cancel this
/// queued Run itself. No ETA and no exclamation.
pub(crate) fn queued_light_notice(
    locale: ChannelLocale,
    busy_elsewhere: bool,
    position: u32,
    bot_name: &str,
    can_stop_cancel: bool,
) -> String {
    let ahead = position.saturating_sub(1);
    let notice = match (locale, busy_elsewhere) {
        (ChannelLocale::Zh, true) => {
            format!("{bot_name} 正在其他对话中运行，你的消息已排队。")
        }
        (ChannelLocale::En, true) => {
            format!("{bot_name} is busy in another conversation; your message is queued.")
        }
        (ChannelLocale::Zh, false) if ahead == 0 => "你的消息已排队。".to_owned(),
        (ChannelLocale::Zh, false) => format!("前面还有 {ahead} 个请求，你的消息已排队。"),
        (ChannelLocale::En, false) if ahead == 0 => "Your message is queued.".to_owned(),
        (ChannelLocale::En, false) if ahead == 1 => {
            "There is 1 request ahead; your message is queued.".to_owned()
        }
        (ChannelLocale::En, false) => {
            format!("There are {ahead} requests ahead; your message is queued.")
        }
    };
    if !can_stop_cancel {
        return notice;
    }
    match locale {
        ChannelLocale::Zh => format!(
            "{}，发送 /stop 可取消。",
            notice.strip_suffix('。').unwrap_or(&notice)
        ),
        ChannelLocale::En => format!("{notice} Send /stop to cancel."),
    }
}

pub(crate) fn approval_allowed(locale: ChannelLocale) -> &'static str {
    match locale {
        ChannelLocale::Zh => "已允许该操作。",
        ChannelLocale::En => "Allowed once.",
    }
}

pub(crate) fn approval_always_allowed(locale: ChannelLocale) -> &'static str {
    match locale {
        ChannelLocale::Zh => "已总是允许该操作。",
        ChannelLocale::En => "Always allowed.",
    }
}

pub(crate) fn approval_denied(locale: ChannelLocale) -> &'static str {
    match locale {
        ChannelLocale::Zh => "已拒绝该操作。",
        ChannelLocale::En => "Denied.",
    }
}

pub(crate) fn approval_lasting_unsupported(locale: ChannelLocale) -> &'static str {
    match locale {
        ChannelLocale::Zh => "当前操作不支持「总是允许」，请回复 1 允许或 0 拒绝。",
        ChannelLocale::En => {
            "This action does not support \"Always allow\". Reply 1 to allow once or 0 to deny."
        }
    }
}

pub(crate) fn approval_tag_missing(locale: ChannelLocale, tag: &str) -> String {
    match locale {
        ChannelLocale::Zh => format!("没有找到 {tag} 对应的待批操作。"),
        ChannelLocale::En => format!("No pending approval found for {tag}."),
    }
}

pub(crate) fn approval_tag_handled(locale: ChannelLocale, tag: &str) -> String {
    match locale {
        ChannelLocale::Zh => format!("{tag} 对应的操作已处理或已失效。"),
        ChannelLocale::En => format!("Approval {tag} was already decided or expired."),
    }
}

pub(crate) fn question_tag_handled(locale: ChannelLocale, tag: &str) -> String {
    match locale {
        ChannelLocale::Zh => format!("{tag} 对应的提问已处理或已失效。"),
        ChannelLocale::En => format!("Question {tag} was already answered or expired."),
    }
}

pub(crate) fn question_tag_missing(locale: ChannelLocale, tag: &str) -> String {
    match locale {
        ChannelLocale::Zh => format!("没有找到 {tag} 对应的待回答提问。"),
        ChannelLocale::En => format!("No pending question found for {tag}."),
    }
}

pub(crate) fn question_tag_conflict(locale: ChannelLocale, tag: &str) -> String {
    match locale {
        ChannelLocale::Zh => format!("没有找到 {tag} 对应的唯一待回答提问。"),
        ChannelLocale::En => format!("Could not uniquely match question {tag}."),
    }
}

pub(crate) fn vault_tag_missing(locale: ChannelLocale, tag: &str) -> String {
    match locale {
        ChannelLocale::Zh => format!("没有找到 {tag} 对应的待填写凭证请求。"),
        ChannelLocale::En => format!("No pending credential request found for {tag}."),
    }
}

pub(crate) fn vault_tag_handled(locale: ChannelLocale, tag: &str) -> String {
    match locale {
        ChannelLocale::Zh => format!("{tag} 对应的凭证请求已处理或已失效。"),
        ChannelLocale::En => format!("Credential request {tag} was already handled or expired."),
    }
}

pub(crate) fn control_request_tag_missing(locale: ChannelLocale, tag: &str) -> String {
    match locale {
        ChannelLocale::Zh => format!("没有找到 {tag} 对应的待处理控制请求。"),
        ChannelLocale::En => format!("No pending control request found for {tag}."),
    }
}

pub(crate) fn control_request_tag_handled(locale: ChannelLocale, tag: &str) -> String {
    match locale {
        ChannelLocale::Zh => format!("{tag} 对应的控制请求已处理或已失效。"),
        ChannelLocale::En => format!("Control request {tag} was already handled or expired."),
    }
}

pub(crate) fn control_request_declined(locale: ChannelLocale) -> &'static str {
    match locale {
        ChannelLocale::Zh => "已回复不需要你控制屏幕，运行会继续。",
        ChannelLocale::En => "Declined control request; the run will continue.",
    }
}

pub(crate) fn vault_declined(locale: ChannelLocale) -> &'static str {
    match locale {
        ChannelLocale::Zh => "已拒绝该凭证请求。",
        ChannelLocale::En => "Declined the credential request.",
    }
}

pub(crate) fn skill_tag_missing(locale: ChannelLocale, tag: &str) -> String {
    match locale {
        ChannelLocale::Zh => format!("没有找到 {tag} 对应的待确认技能。"),
        ChannelLocale::En => format!("No pending skill draft found for {tag}."),
    }
}

pub(crate) fn skill_tag_handled(locale: ChannelLocale, tag: &str) -> String {
    match locale {
        ChannelLocale::Zh => format!("{tag} 对应的技能已处理或已失效。"),
        ChannelLocale::En => format!("Skill draft {tag} was already handled or expired."),
    }
}

pub(crate) fn skill_draft_saved(locale: ChannelLocale, title: &str) -> String {
    match locale {
        ChannelLocale::Zh => format!("已保存技能：{title}。"),
        ChannelLocale::En => format!("Saved skill: {title}."),
    }
}

pub(crate) fn skill_draft_dismissed(locale: ChannelLocale) -> &'static str {
    match locale {
        ChannelLocale::Zh => "已取消该技能草稿。",
        ChannelLocale::En => "Dismissed the skill draft.",
    }
}

pub(crate) fn question_skipped(locale: ChannelLocale) -> &'static str {
    match locale {
        ChannelLocale::Zh => "已跳过该问题。",
        ChannelLocale::En => "Skipped the question.",
    }
}

pub(crate) fn question_choice_submitted(locale: ChannelLocale) -> &'static str {
    match locale {
        ChannelLocale::Zh => "已提交你的选择。",
        ChannelLocale::En => "Submitted your choice.",
    }
}

pub(crate) fn question_answer_submitted(locale: ChannelLocale) -> &'static str {
    match locale {
        ChannelLocale::Zh => "已提交你的回答。",
        ChannelLocale::En => "Submitted your answer.",
    }
}

pub(crate) fn allow_all_drafts_only(locale: ChannelLocale) -> &'static str {
    match locale {
        ChannelLocale::Zh => "当前有待发送的外发草稿，请按卡片编号回复 1 发送原稿或 0 拒绝。",
        ChannelLocale::En => {
            "Outgoing drafts require individual confirmation. Reply 1 #A<n> to send or 0 #A<n> to deny."
        }
    }
}

pub(crate) fn allow_all_none(locale: ChannelLocale) -> &'static str {
    match locale {
        ChannelLocale::Zh => "当前没有待批操作。",
        ChannelLocale::En => "No pending approvals right now.",
    }
}

pub(crate) fn allow_all_result(
    locale: ChannelLocale,
    allowed: usize,
    failed: usize,
    drafts: usize,
) -> String {
    let mut text = match (locale, failed) {
        (ChannelLocale::Zh, 0) => format!("已一次性允许 {allowed} 项待批操作。"),
        (ChannelLocale::Zh, _) => {
            format!("已一次性允许 {allowed} 项待批操作，{failed} 项未能完成。")
        }
        (ChannelLocale::En, 0) => format!("Allowed {allowed} pending approval(s)."),
        (ChannelLocale::En, _) => {
            format!("Allowed {allowed} pending approval(s); {failed} could not be completed.")
        }
    };
    if drafts > 0 {
        match locale {
            ChannelLocale::Zh => {
                text.push_str(&format!("另有 {drafts} 份外发草稿需按编号逐条确认。"))
            }
            ChannelLocale::En => text.push_str(&format!(
                " {drafts} outgoing draft(s) still need individual confirmation."
            )),
        }
    }
    text
}

pub(crate) fn chat_status_label(locale: ChannelLocale, status: ChatStatus) -> &'static str {
    match (locale, status) {
        (ChannelLocale::Zh, ChatStatus::Idle) => "空闲",
        (ChannelLocale::Zh, ChatStatus::Working) => "运行中",
        (ChannelLocale::Zh, ChatStatus::Waiting) => "等待你处理",
        (ChannelLocale::Zh, ChatStatus::Failed) => "上次运行失败",
        (ChannelLocale::En, ChatStatus::Idle) => "Idle",
        (ChannelLocale::En, ChatStatus::Working) => "Working",
        (ChannelLocale::En, ChatStatus::Waiting) => "Waiting for you",
        (ChannelLocale::En, ChatStatus::Failed) => "Last run failed",
    }
}

pub(crate) fn quote_prefix(locale: ChannelLocale, quoted: &str, body: &str) -> String {
    match locale {
        ChannelLocale::Zh => format!("> 引用：{quoted}\n\n{body}"),
        ChannelLocale::En => format!("> Quote: {quoted}\n\n{body}"),
    }
}

pub(crate) fn file_receive_failed(
    locale: ChannelLocale,
    error: Option<&dyn std::fmt::Display>,
) -> String {
    match (locale, error) {
        (ChannelLocale::Zh, Some(e)) => format!("文件接收失败：{e}"),
        (ChannelLocale::Zh, None) => "文件接收失败。".to_owned(),
        (ChannelLocale::En, Some(e)) => format!("Could not receive file: {e}"),
        (ChannelLocale::En, None) => "Could not receive file.".to_owned(),
    }
}

pub(crate) fn file_save_failed(locale: ChannelLocale, error: &impl std::fmt::Display) -> String {
    match locale {
        ChannelLocale::Zh => format!("文件保存失败：{error}"),
        ChannelLocale::En => format!("Could not save file: {error}"),
    }
}

pub(crate) fn message_send_failed(locale: ChannelLocale, error: &impl std::fmt::Display) -> String {
    match locale {
        ChannelLocale::Zh => format!("消息发送失败：{error}"),
        ChannelLocale::En => format!("Could not send message: {error}"),
    }
}

pub(crate) fn voice_saved_echo(
    locale: ChannelLocale,
    kind: ChannelKind,
    duration_secs: Option<u32>,
) -> String {
    match (locale, kind, duration_secs) {
        (ChannelLocale::Zh, ChannelKind::Weixin, None) => "（语音消息，已保存为文件）".to_owned(),
        (ChannelLocale::Zh, _, Some(secs)) => {
            format!("已收到语音（{secs} 秒），已作为音频文件交由 Bot 处理。")
        }
        (ChannelLocale::Zh, _, None) => "已收到语音，已作为音频文件交由 Bot 处理。".to_owned(),
        (ChannelLocale::En, _, Some(secs)) => {
            format!("Voice message received ({secs}s) and saved as an audio file for the Bot.")
        }
        (ChannelLocale::En, _, None) => {
            "Voice message received and saved as an audio file for the Bot.".to_owned()
        }
    }
}

pub(crate) fn run_failed(locale: ChannelLocale, error: &str) -> String {
    match locale {
        ChannelLocale::Zh => format!("运行失败：{error}"),
        ChannelLocale::En => format!("Run failed: {error}"),
    }
}

/// The longest failure excerpt a channel message carries.
pub(crate) const ERROR_TEXT_LIMIT: usize = 500;

/// The fixed reason a repeated-restart storm pause records in the Run error.
pub(crate) const RESTART_STORM_PAUSE_REASON: &str = "the service restarted several times in a row";

/// The fixed reason a stale-outage pause records in the Run error.
pub(crate) const RESTART_STALE_PAUSE_REASON: &str = "the service was offline for a while";

/// The fixed prefix a Run error gets when the Space stopped before it finished.
pub(crate) const RESTART_STOPPED_PREFIX: &str = "the Space stopped before the run finished: ";

/// The full Run error a repeated-restart storm pause records.
pub(crate) const RESTART_STORM_PAUSE_FAILURE: &str =
    "the Space stopped before the run finished: the service restarted several times in a row";

/// The full Run error a stale-outage pause records.
pub(crate) const RESTART_STALE_PAUSE_FAILURE: &str =
    "the Space stopped before the run finished: the service was offline for a while";

/// Builds the fixed Run error for a stopped-before-finish interruption.
pub(crate) fn stopped_before_finish_error(reason: &str) -> String {
    format!("{RESTART_STOPPED_PREFIX}{reason}")
}

/// Renders a finished-Run failure as a natural sentence in the channel's
/// locale. Known failure classes map to fixed localized copy; an unknown class
/// falls back to the truncated raw error text.
pub(crate) fn localized_run_failure(
    locale: ChannelLocale,
    error_code: Option<&str>,
    raw_error: &str,
) -> String {
    let known = match error_code {
        Some("truncated") => Some((
            "这次内容太长，没能一次写完。回复「继续」让我接着写，或者先说想看哪一部分。",
            "This reply was too long to finish in one go. Reply \"continue\" to pick up where I stopped, or let me know which part to start with.",
        )),
        Some("empty_reply") => Some((
            "这次没有生成回复，请重试，或换个说法试试。",
            "I couldn't generate a reply this time. Try again, or rephrase what you need.",
        )),
        Some("rate_limited") => Some((
            "模型服务暂时繁忙，请稍后重试。",
            "The model service is temporarily busy. Please try again shortly.",
        )),
        Some("provider_unavailable") => Some((
            "模型服务暂时不可用，请稍后重试。",
            "The model service is temporarily unavailable. Please try again shortly.",
        )),
        Some("stream_ended") => Some((
            "回复在完成前中断了，请重试。",
            "The reply stopped before it finished. Please try again.",
        )),
        Some("filtered") => Some((
            "这次内容被模型服务拦截了，请换个说法再试。",
            "The model service filtered this reply. Try rephrasing it.",
        )),
        Some("context_too_long") => Some((
            "这次对话内容太长了，请先说重点或开启新一轮。",
            "This conversation is too long for the model. Try starting with the key point.",
        )),
        Some("auth_failed") => Some((
            "模型凭证未通过验证，请检查设置。",
            "The model credential was rejected. Check your settings.",
        )),
        Some("request_rejected") => Some((
            "模型服务拒绝了这次请求，请稍后重试。",
            "The model service rejected this request. Please try again.",
        )),
        Some("budget_exceeded") => Some((
            "这次运行达到了用量上限。",
            "This run reached its usage limit.",
        )),
        Some("quota_exceeded") => Some((
            "当前限额已用完，请稍后再试。",
            "Your quota is used up. Please try again later.",
        )),
        Some("interrupted") => Some(interrupted_run_failure(raw_error)),
        _ => None,
    };
    if let Some((zh, en)) = known {
        let body = match locale {
            ChannelLocale::Zh => zh,
            ChannelLocale::En => en,
        };
        return run_failed(locale, body);
    }
    let fallback = raw_error.trim();
    if fallback.is_empty() {
        return run_failed(locale, unknown_reason(locale));
    }
    let clipped: String = fallback.chars().take(ERROR_TEXT_LIMIT).collect();
    run_failed(locale, &clipped)
}

fn interrupted_run_failure(raw_error: &str) -> (&'static str, &'static str) {
    let error = raw_error.trim_end();
    if error == RESTART_STORM_PAUSE_FAILURE {
        (
            "服务短时间内多次重启，已暂停自动继续。回复「继续」让我检查状态后接着处理。",
            "The service restarted several times in a row, so I paused automatic recovery. Reply \"continue\" for me to check the state and pick up.",
        )
    } else if error == RESTART_STALE_PAUSE_FAILURE {
        (
            "服务离线较久后恢复，已暂停自动继续。回复「继续」让我检查状态后接着处理。",
            "The service was offline for a while, so I paused automatic recovery. Reply \"continue\" for me to check the state and pick up.",
        )
    } else {
        (
            "服务刚刚重启，上一步操作的结果无法确认，已暂停。回复「继续」让我检查状态后接着处理。",
            "The service restarted before the last action could be confirmed, so I paused here. Reply \"continue\" for me to check the state and pick up.",
        )
    }
}

pub(crate) fn run_completed_fallback(locale: ChannelLocale) -> &'static str {
    match locale {
        ChannelLocale::Zh => "运行已完成。",
        ChannelLocale::En => "Run completed.",
    }
}

pub(crate) fn unknown_reason(locale: ChannelLocale) -> &'static str {
    match locale {
        ChannelLocale::Zh => "未知原因",
        ChannelLocale::En => "Unknown error",
    }
}

pub(crate) fn file_too_large(locale: ChannelLocale, name: &str, max_mib: u64) -> String {
    match locale {
        ChannelLocale::Zh => format!("文件「{name}」超过 {max_mib} MiB，请打开 Neha 客户端查看。"),
        ChannelLocale::En => {
            format!("File \"{name}\" exceeds {max_mib} MiB. Open the Neha client to view it.")
        }
    }
}

pub(crate) fn page_link(
    locale: ChannelLocale,
    origin: &str,
    title: &str,
    page: neha::id::Id,
    version: u32,
) -> String {
    let url = format!(
        "{}/api/pages/{}/content?v={}",
        origin.trim_end_matches('/'),
        page,
        version
    );
    match locale {
        ChannelLocale::Zh => format!("页面：{title}\n{url}"),
        ChannelLocale::En => format!("Page: {title}\n{url}"),
    }
}

pub(crate) fn page_fallback(locale: ChannelLocale, title: &str, summary: Option<&str>) -> String {
    match (locale, summary.map(str::trim).filter(|s| !s.is_empty())) {
        (ChannelLocale::Zh, Some(summary)) => {
            format!("已生成页面：{title}（{summary}），请打开 Neha 客户端查看。")
        }
        (ChannelLocale::Zh, None) => format!("已生成页面：{title}，请打开 Neha 客户端查看。"),
        (ChannelLocale::En, Some(summary)) => {
            format!("Page created: {title} ({summary}). Open the Neha client to view it.")
        }
        (ChannelLocale::En, None) => {
            format!("Page created: {title}. Open the Neha client to view it.")
        }
    }
}

pub(crate) fn app_card_summary(locale: ChannelLocale, title: &str, origin: Option<&str>) -> String {
    match (locale, origin) {
        (ChannelLocale::Zh, Some(origin)) => {
            format!(
                "交互应用卡片：{title}\n请在 Neha 客户端打开查看：{}",
                origin.trim_end_matches('/')
            )
        }
        (ChannelLocale::Zh, None) => {
            format!("交互应用卡片：{title}（请在 Neha 客户端查看交互卡片）")
        }
        (ChannelLocale::En, Some(origin)) => {
            format!(
                "Interactive app card: {title}\nOpen in Neha: {}",
                origin.trim_end_matches('/')
            )
        }
        (ChannelLocale::En, None) => {
            format!("Interactive app card: {title} (open Neha to interact with this card)")
        }
    }
}

pub(crate) fn widget_card_summary(
    locale: ChannelLocale,
    title: &str,
    description: Option<&str>,
    origin: Option<&str>,
) -> String {
    let body = match description.map(str::trim).filter(|text| !text.is_empty()) {
        Some(description) => format!("{title}\n{description}"),
        None => title.to_owned(),
    };
    match (locale, origin) {
        (ChannelLocale::Zh, Some(origin)) => {
            format!(
                "交互组件：{body}\n请在 Neha 客户端打开查看：{}",
                origin.trim_end_matches('/')
            )
        }
        (ChannelLocale::Zh, None) => {
            format!("交互组件：{body}（请在 Neha 客户端打开查看）")
        }
        (ChannelLocale::En, Some(origin)) => {
            format!(
                "Interactive widget: {body}\nOpen in Neha: {}",
                origin.trim_end_matches('/')
            )
        }
        (ChannelLocale::En, None) => {
            format!("Interactive widget: {body} (open Neha to interact)")
        }
    }
}

pub(crate) fn interactive_view_card_hint(locale: ChannelLocale, origin: Option<&str>) -> String {
    match (locale, origin) {
        (ChannelLocale::Zh, Some(origin)) => {
            format!(
                "此卡片含交互操作，请在 Neha 客户端查看：{}",
                origin.trim_end_matches('/')
            )
        }
        (ChannelLocale::Zh, None) => "请在 Neha 客户端查看交互卡片。".to_owned(),
        (ChannelLocale::En, Some(origin)) => {
            format!(
                "Open in Neha for interactive actions: {}",
                origin.trim_end_matches('/')
            )
        }
        (ChannelLocale::En, None) => "Open Neha to view and interact with this card.".to_owned(),
    }
}

pub(crate) fn invitation_link(locale: ChannelLocale, url: &str) -> String {
    match locale {
        ChannelLocale::Zh => format!("Space 邀请链接：{url}"),
        ChannelLocale::En => format!("Space invitation link: {url}"),
    }
}

pub(crate) fn action_guidance(locale: ChannelLocale, target: &ActionTarget) -> String {
    match locale {
        ChannelLocale::Zh => {
            let path = match target {
                ActionTarget::PluginAddUrl { add_url, .. } => {
                    return format!(
                        "请在电脑上的 Neha 中打开「插件 → 发现」，手动预览并添加这个地址：{add_url}"
                    );
                }
                ActionTarget::Settings { section, add, .. } => {
                    let label = match section {
                        SettingsSection::Preferences => "偏好设置",
                        SettingsSection::Models => "模型",
                        SettingsSection::Computers => "个人电脑",
                        SettingsSection::Channels => "消息通道",
                        SettingsSection::Approvals => "审批",
                        SettingsSection::Usage => "我的用量",
                        SettingsSection::Vault => "凭证库",
                        SettingsSection::Account => "账号与安全",
                        SettingsSection::General => "常规",
                        SettingsSection::Members => "成员",
                        SettingsSection::Labs => "实验性功能",
                    };
                    if *section == SettingsSection::Computers && *add {
                        format!("设置 → {label} → 添加电脑")
                    } else {
                        format!("设置 → {label}")
                    }
                }
                ActionTarget::RemoteAccess => {
                    return "请在电脑上的 Neha 桌面端中打开「远程访问」设置".to_owned();
                }
                ActionTarget::PluginsTab { tab } => format!(
                    "插件 → {}",
                    match tab {
                        PluginsTab::Discover => "发现",
                        PluginsTab::Added => "已添加",
                    }
                ),
                ActionTarget::Plugin { plugin } => format!("插件 → {plugin}"),
                ActionTarget::Automations => "自动化".to_owned(),
                ActionTarget::Board { board_id, open } => match open {
                    BoardOpen::View => format!("看板 {board_id}"),
                    BoardOpen::Share => format!("看板 {board_id} 的看板设置"),
                },
                ActionTarget::Group { group_id, open } => match open {
                    GroupOpen::View => format!("群组 {group_id}"),
                    GroupOpen::Members => format!("群组 {group_id} 的成员"),
                },
            };
            format!("请在电脑上的 Neha 中打开「{path}」")
        }
        ChannelLocale::En => {
            let path = match target {
                ActionTarget::PluginAddUrl { add_url, .. } => {
                    return format!(
                        "Open Plugins -> Discover in Neha on your computer, then preview and add this address: {add_url}"
                    );
                }
                ActionTarget::Settings { section, add, .. } => {
                    let label = match section {
                        SettingsSection::Preferences => "Preferences",
                        SettingsSection::Models => "Models",
                        SettingsSection::Computers => "Personal computers",
                        SettingsSection::Channels => "Channels",
                        SettingsSection::Approvals => "Approvals",
                        SettingsSection::Usage => "Usage",
                        SettingsSection::Vault => "Vault",
                        SettingsSection::Account => "Account & security",
                        SettingsSection::General => "General",
                        SettingsSection::Members => "Members",
                        SettingsSection::Labs => "Experimental features",
                    };
                    if *section == SettingsSection::Computers && *add {
                        format!("Settings -> {label} -> Add computer")
                    } else {
                        format!("Settings -> {label}")
                    }
                }
                ActionTarget::RemoteAccess => {
                    return "Open Remote Access settings in the Neha desktop app.".to_owned();
                }
                ActionTarget::PluginsTab { tab } => format!(
                    "Plugins -> {}",
                    match tab {
                        PluginsTab::Discover => "Discover",
                        PluginsTab::Added => "Added",
                    }
                ),
                ActionTarget::Plugin { plugin } => format!("Plugins -> {plugin}"),
                ActionTarget::Automations => "Automations".to_owned(),
                ActionTarget::Board { board_id, open } => match open {
                    BoardOpen::View => format!("Board {board_id}"),
                    BoardOpen::Share => format!("Board {board_id} settings"),
                },
                ActionTarget::Group { group_id, open } => match open {
                    GroupOpen::View => format!("Group {group_id}"),
                    GroupOpen::Members => format!("Group {group_id} members"),
                },
            };
            format!("Open \"{path}\" in Neha on your computer.")
        }
    }
}

pub(crate) fn action_link(locale: ChannelLocale, origin: &str, encoded_dsl: &str) -> String {
    let url = format!("{}/?action={encoded_dsl}", origin.trim_end_matches('/'));
    match locale {
        ChannelLocale::Zh => format!("点开可在 Neha 中打开对应入口：{url}"),
        ChannelLocale::En => format!("Open in Neha: {url}"),
    }
}

pub(crate) fn caution_text(locale: ChannelLocale, caution: Caution) -> &'static str {
    match (locale, caution) {
        (ChannelLocale::Zh, Caution::NotUndoable) => "此操作无法撤销",
        (ChannelLocale::Zh, Caution::ChangesSecurity) => "这会更改登录或安全设置",
        (ChannelLocale::Zh, Caution::SharesData) => "这会把数据发到这个聊天之外",
        (ChannelLocale::En, Caution::NotUndoable) => "Cannot be undone",
        (ChannelLocale::En, Caution::ChangesSecurity) => "Changes sign-in or security settings",
        (ChannelLocale::En, Caution::SharesData) => "Shares data outside this Chat",
    }
}

pub(crate) fn caution_short(locale: ChannelLocale, caution: Caution) -> &'static str {
    match (locale, caution) {
        (ChannelLocale::Zh, Caution::NotUndoable) => "不可撤销",
        (ChannelLocale::Zh, Caution::ChangesSecurity) => "更改安全设置",
        (ChannelLocale::Zh, Caution::SharesData) => "数据外发",
        (ChannelLocale::En, Caution::NotUndoable) => "not undoable",
        (ChannelLocale::En, Caution::ChangesSecurity) => "security change",
        (ChannelLocale::En, Caution::SharesData) => "shares data",
    }
}

pub(crate) fn scope_text(locale: ChannelLocale, scope: &ApprovalScope) -> String {
    match locale {
        ChannelLocale::Zh => match scope {
            ApprovalScope::Shell { prefix } => format!("以“{prefix}”开头的 shell 命令"),
            ApprovalScope::Files { path } => format!("“{path}”下的文件"),
            ApprovalScope::Root {} => "工作目录根目录下的文件".to_owned(),
            ApprovalScope::Tool { tool } => format!("{tool} 这个工具的所有动作"),
            ApprovalScope::Script { skill, script } => format!("技能“{skill}”的脚本“{script}”"),
            ApprovalScope::Server { server } => {
                format!("MCP 服务器 {server} 的这个工具（适用于你所有启用它的 Bot）")
            }
            ApprovalScope::Screen {} => "这个 Bot 屏幕上的所有动作".to_owned(),
            ApprovalScope::LocalComputer { .. } => "你在这台本地电脑上的所有 Bot".to_owned(),
            ApprovalScope::AppControl { .. } => "这台本地电脑的应用控制".to_owned(),
            ApprovalScope::AppGrant {
                app_name,
                allow_foreground,
                ..
            } => {
                if *allow_foreground {
                    format!("允许查看、操作 {app_name} 并切到前台")
                } else {
                    format!("允许查看和操作 {app_name}")
                }
            }
            ApprovalScope::ComputerUpdate { .. } => "以后自动更新这台本地电脑".to_owned(),
            ApprovalScope::Grant { folder } => format!("写入 {folder}"),
            ApprovalScope::ReadGrant { folder } => format!("读取 {folder} 下的文件"),
            ApprovalScope::Legacy(said) => said.clone(),
        },
        ChannelLocale::En => match scope {
            ApprovalScope::Shell { prefix } => format!("shell commands starting with \"{prefix}\""),
            ApprovalScope::Files { path } => format!("files under \"{path}\""),
            ApprovalScope::Root {} => "files in the working directory root".to_owned(),
            ApprovalScope::Tool { tool } => format!("all actions of tool {tool}"),
            ApprovalScope::Script { skill, script } => {
                format!("script \"{script}\" in skill \"{skill}\"")
            }
            ApprovalScope::Server { server } => {
                format!("this tool on MCP server {server} (for all your Bots using it)")
            }
            ApprovalScope::Screen {} => "all actions on this Bot's screen".to_owned(),
            ApprovalScope::LocalComputer { .. } => {
                "all your Bots on this local computer".to_owned()
            }
            ApprovalScope::AppControl { .. } => "app control on this local computer".to_owned(),
            ApprovalScope::AppGrant {
                app_name,
                allow_foreground,
                ..
            } => {
                if *allow_foreground {
                    format!("viewing, operating, and foregrounding {app_name}")
                } else {
                    format!("viewing and operating {app_name}")
                }
            }
            ApprovalScope::ComputerUpdate { .. } => {
                "automatic updates of this local computer from now on".to_owned()
            }
            ApprovalScope::Grant { folder } => format!("writing to {folder}"),
            ApprovalScope::ReadGrant { folder } => format!("reading files in {folder}"),
            ApprovalScope::Legacy(said) => said.clone(),
        },
    }
}

pub(crate) fn outgoing_draft_text(locale: ChannelLocale, draft: &OutgoingDraft) -> String {
    let values = &draft.values;
    let source = one_line(&draft.source);
    let mut out = match locale {
        ChannelLocale::Zh => format!("外发草稿（{source}）"),
        ChannelLocale::En => format!("Outgoing draft ({source})"),
    };
    if draft.binding.maps("to") {
        let to = one_line(&values.to);
        match locale {
            ChannelLocale::Zh => out.push_str(&format!("\n收件人：{to}")),
            ChannelLocale::En => out.push_str(&format!("\nTo: {to}")),
        }
    }
    if let Some(subject) = values
        .subject
        .as_deref()
        .map(one_line)
        .filter(|s| !s.is_empty())
    {
        let subject = truncate_chars(&subject, 200);
        match locale {
            ChannelLocale::Zh => out.push_str(&format!("\n主题：{subject}")),
            ChannelLocale::En => out.push_str(&format!("\nSubject: {subject}")),
        }
    }
    if !values.body.trim().is_empty() {
        let body = truncate_chars(&one_line(&values.body), 300);
        match locale {
            ChannelLocale::Zh => out.push_str(&format!("\n正文：{body}")),
            ChannelLocale::En => out.push_str(&format!("\nBody: {body}")),
        }
    }
    out
}

pub(crate) fn keepalive_text(locale: ChannelLocale) -> &'static str {
    match locale {
        ChannelLocale::Zh => "微信主动推送窗口约 2 小时后到期；回复任意消息即可再延长 24 小时。",
        ChannelLocale::En => {
            "Your WeChat 24-hour notification window expires in about 2 hours. Reply with any message to extend it by 24 hours."
        }
    }
}

pub(crate) fn terminal_assist_system(locale: ChannelLocale) -> &'static str {
    match locale {
        ChannelLocale::Zh => {
            "用中文 1-2 句人话汇报这些看板任务结果，无 Markdown、无内部黑话、不编造。"
        }
        ChannelLocale::En => {
            "Summarize these Board Task outcomes in 1-2 plain English sentences. No Markdown, no internal jargon, do not invent facts."
        }
    }
}

pub(crate) fn button_allow_once(locale: ChannelLocale) -> &'static str {
    match locale {
        ChannelLocale::Zh => "允许一次",
        ChannelLocale::En => "Allow once",
    }
}

pub(crate) fn button_always_allow(locale: ChannelLocale) -> &'static str {
    match locale {
        ChannelLocale::Zh => "总是允许",
        ChannelLocale::En => "Always allow",
    }
}

pub(crate) fn button_deny(locale: ChannelLocale) -> &'static str {
    match locale {
        ChannelLocale::Zh => "拒绝",
        ChannelLocale::En => "Deny",
    }
}

pub(crate) fn button_skip(locale: ChannelLocale) -> &'static str {
    match locale {
        ChannelLocale::Zh => "跳过",
        ChannelLocale::En => "Skip",
    }
}

pub(crate) fn button_decline(locale: ChannelLocale) -> &'static str {
    match locale {
        ChannelLocale::Zh => "暂不",
        ChannelLocale::En => "Not now",
    }
}

pub(crate) fn button_open_control_request(locale: ChannelLocale) -> &'static str {
    match locale {
        ChannelLocale::Zh => "控制屏幕",
        ChannelLocale::En => "Take control",
    }
}

pub(crate) fn button_open_vault(locale: ChannelLocale) -> &'static str {
    match locale {
        ChannelLocale::Zh => "安全填写",
        ChannelLocale::En => "Enter securely",
    }
}

pub(crate) fn callback_already_settled(locale: ChannelLocale) -> &'static str {
    match locale {
        ChannelLocale::Zh => "该请求已处理或已失效。",
        ChannelLocale::En => "This request was already handled or expired.",
    }
}

pub(crate) fn settled_approval_elsewhere(
    locale: ChannelLocale,
    allow: bool,
    lasting: bool,
) -> &'static str {
    match (locale, allow, lasting) {
        (ChannelLocale::Zh, true, true) => "已在 Neha 客户端总是允许。",
        (ChannelLocale::Zh, true, false) => "已在 Neha 客户端允许本次操作。",
        (ChannelLocale::Zh, false, _) => "已在 Neha 客户端拒绝。",
        (ChannelLocale::En, true, true) => "Always allowed in Neha.",
        (ChannelLocale::En, true, false) => "Allowed once in Neha.",
        (ChannelLocale::En, false, _) => "Denied in Neha.",
    }
}

pub(crate) fn settled_expired(locale: ChannelLocale) -> &'static str {
    match locale {
        ChannelLocale::Zh => "该请求已过期。",
        ChannelLocale::En => "This request expired.",
    }
}

pub(crate) fn settled_question_elsewhere(
    locale: ChannelLocale,
    skipped: bool,
    answer: Option<&str>,
) -> String {
    match (
        locale,
        skipped,
        answer.map(str::trim).filter(|s| !s.is_empty()),
    ) {
        (ChannelLocale::Zh, true, _) => "已在 Neha 客户端跳过该提问。".to_owned(),
        (ChannelLocale::En, true, _) => "Skipped in Neha.".to_owned(),
        (ChannelLocale::Zh, false, Some(text)) => format!("已在 Neha 客户端回答：{text}"),
        (ChannelLocale::En, false, Some(text)) => format!("Answered in Neha: {text}"),
        (ChannelLocale::Zh, false, None) => "已在 Neha 客户端回答该提问。".to_owned(),
        (ChannelLocale::En, false, None) => "Answered in Neha.".to_owned(),
    }
}

pub(crate) fn settled_vault_elsewhere(locale: ChannelLocale, saved: bool) -> &'static str {
    match (locale, saved) {
        (ChannelLocale::Zh, true) => "凭证已在 Neha 客户端安全提交。",
        (ChannelLocale::Zh, false) => "凭证请求已在 Neha 客户端拒绝。",
        (ChannelLocale::En, true) => "Credential submitted securely in Neha.",
        (ChannelLocale::En, false) => "Credential request declined in Neha.",
    }
}

pub(crate) fn settled_control_request_elsewhere(
    locale: ChannelLocale,
    taken: bool,
) -> &'static str {
    match (locale, taken) {
        (ChannelLocale::Zh, true) => "已在 Neha 客户端控制屏幕。",
        (ChannelLocale::Zh, false) => "控制请求已在 Neha 客户端暂不处理。",
        (ChannelLocale::En, true) => "Screen control started in Neha.",
        (ChannelLocale::En, false) => "Screen control request declined in Neha.",
    }
}

pub(crate) fn missed_notices_digest(locale: ChannelLocale, summaries: &[String]) -> String {
    let count = summaries.len();
    let header = match locale {
        ChannelLocale::Zh => format!("你离开期间有 {count} 条未送达动态："),
        ChannelLocale::En if count == 1 => {
            "While your WeChat push window was closed, 1 update arrived:".to_owned()
        }
        ChannelLocale::En => {
            format!("While your WeChat push window was closed, {count} updates arrived:")
        }
    };
    let mut lines = Vec::with_capacity(count + 1);
    lines.push(header);
    for summary in summaries {
        let trimmed = summary.trim();
        if !trimmed.is_empty() {
            lines.push(format!("• {trimmed}"));
        }
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn approval_app_grant_scope_reads_in_both_languages() {
        let scope = ApprovalScope::AppGrant {
            computer: neha::id::Id::new(),
            app_id: "com.example.notes".to_owned(),
            app_name: "Notes".to_owned(),
            allow_foreground: false,
            also_allow_local: false,
        };
        assert_eq!(
            scope_text(ChannelLocale::Zh, &scope),
            "允许查看和操作 Notes"
        );
        assert_eq!(
            scope_text(ChannelLocale::En, &scope),
            "viewing and operating Notes"
        );
        let foreground = ApprovalScope::AppGrant {
            computer: neha::id::Id::new(),
            app_id: "com.example.notes".to_owned(),
            app_name: "Notes".to_owned(),
            allow_foreground: true,
            also_allow_local: false,
        };
        assert_eq!(
            scope_text(ChannelLocale::Zh, &foreground),
            "允许查看、操作 Notes 并切到前台"
        );
        assert_eq!(
            scope_text(ChannelLocale::En, &foreground),
            "viewing, operating, and foregrounding Notes"
        );
    }

    #[test]
    fn plugin_add_url_guidance_names_the_destination_in_both_languages() {
        let target = ActionTarget::PluginAddUrl {
            add_url: "https://api.alphapilot.tech/mcp".to_owned(),
            name: Some("AlphaPilot".to_owned()),
        };
        for (locale, plugins) in [(ChannelLocale::Zh, "插件"), (ChannelLocale::En, "Plugins")] {
            let guidance = action_guidance(locale, &target);
            assert!(
                guidance.contains("https://api.alphapilot.tech/mcp"),
                "{guidance}"
            );
            assert!(guidance.contains(plugins), "{guidance}");
        }
    }

    #[test]
    fn a_post_outgoing_draft_without_a_recipient_omits_the_recipient_line() {
        let draft = OutgoingDraft {
            source: "x".to_owned(),
            kind: neha::record::OutgoingDraftKind::Post,
            values: neha::record::OutgoingDraftValues {
                to: String::new(),
                subject: None,
                body: "正文".to_owned(),
            },
            binding: neha::record::OutgoingDraftBinding {
                flags: Default::default(),
                keys: [("body".to_owned(), "text".to_owned())]
                    .into_iter()
                    .collect(),
            },
            reply_link: None,
        };
        assert_eq!(
            outgoing_draft_text(ChannelLocale::Zh, &draft),
            "外发草稿（x）\n正文：正文"
        );
        assert_eq!(
            outgoing_draft_text(ChannelLocale::En, &draft),
            "Outgoing draft (x)\nBody: 正文"
        );
        let mapped = OutgoingDraft {
            source: "community".to_owned(),
            kind: neha::record::OutgoingDraftKind::Post,
            values: neha::record::OutgoingDraftValues {
                to: "general".to_owned(),
                subject: None,
                body: "正文".to_owned(),
            },
            binding: neha::record::OutgoingDraftBinding {
                flags: Default::default(),
                keys: [
                    ("to".to_owned(), "channel".to_owned()),
                    ("body".to_owned(), "text".to_owned()),
                ]
                .into_iter()
                .collect(),
            },
            reply_link: None,
        };
        assert_eq!(
            outgoing_draft_text(ChannelLocale::Zh, &mapped),
            "外发草稿（community）\n收件人：general\n正文：正文"
        );
        assert_eq!(
            outgoing_draft_text(ChannelLocale::En, &mapped),
            "Outgoing draft (community)\nTo: general\nBody: 正文"
        );
    }

    #[test]
    fn locale_resolution_follows_priority_and_channel_default() {
        assert_eq!(
            ChannelLocale::resolve_with_user(
                Some("zh-CN"),
                Some("en-US"),
                Some("en"),
                ChannelKind::Telegram
            ),
            ChannelLocale::Zh
        );
        assert_eq!(
            ChannelLocale::resolve_with_user(
                Some("en-US"),
                Some("zh-CN"),
                Some("zh"),
                ChannelKind::Weixin
            ),
            ChannelLocale::En
        );
        assert_eq!(
            ChannelLocale::resolve(Some("en-US"), Some("zh-hans"), ChannelKind::Weixin),
            ChannelLocale::En
        );
        assert_eq!(
            ChannelLocale::resolve(None, Some("zh-hans"), ChannelKind::Telegram),
            ChannelLocale::Zh
        );
        assert_eq!(
            ChannelLocale::resolve(None, Some("fr-FR"), ChannelKind::Telegram),
            ChannelLocale::En
        );
        assert_eq!(
            ChannelLocale::resolve(None, None, ChannelKind::Weixin),
            ChannelLocale::Zh
        );
        assert_eq!(
            ChannelLocale::resolve(None, None, ChannelKind::Telegram),
            ChannelLocale::En
        );
        assert_eq!(ChannelLocale::parse_strict("en-US"), Some("en-US"));
        assert_eq!(ChannelLocale::parse_strict("zh-CN"), Some("zh-CN"));
        assert_eq!(ChannelLocale::parse_strict("fr-FR"), None);
    }

    #[test]
    fn queued_channel_copy_is_bilingual_and_never_uses_exclamation() {
        for locale in [ChannelLocale::Zh, ChannelLocale::En] {
            assert!(!queued_request_cancelled(locale).contains('!'));
            for queued in [0, 1] {
                for busy in [false, true] {
                    assert!(!queued_status_line(locale, queued, busy, "Scout").contains('!'));
                }
            }
            for busy in [false, true] {
                for position in [1, 2] {
                    for can_stop_cancel in [false, true] {
                        let notice =
                            queued_light_notice(locale, busy, position, "Scout", can_stop_cancel);
                        assert!(!notice.contains('!'), "{notice}");
                        assert_eq!(notice.contains("/stop"), can_stop_cancel, "{notice}");
                    }
                }
            }
        }
        assert!(
            queued_light_notice(ChannelLocale::Zh, true, 1, "Scout", true)
                .contains("正在其他对话中运行")
        );
        assert!(
            queued_light_notice(ChannelLocale::Zh, false, 2, "Scout", true)
                .contains("前面还有 1 个请求")
        );
        assert!(
            !queued_light_notice(ChannelLocale::Zh, false, 2, "Scout", true)
                .contains("正在其他对话中运行")
        );
        assert_eq!(
            queued_request_cancelled(ChannelLocale::Zh),
            "已取消排队中的请求。"
        );
        assert_eq!(
            queued_request_cancelled(ChannelLocale::En),
            "Cancelled the queued request."
        );
    }

    #[test]
    fn queued_light_notice_offers_stop_only_when_it_would_cancel_the_queued_run() {
        for locale in [ChannelLocale::Zh, ChannelLocale::En] {
            for busy in [false, true] {
                for position in [1, 2, 3] {
                    let offered = queued_light_notice(locale, busy, position, "Scout", true);
                    assert!(offered.contains("/stop"), "{offered}");
                    let plain = queued_light_notice(locale, busy, position, "Scout", false);
                    assert!(!plain.contains("/stop"), "{plain}");
                    assert!(!plain.contains('!'), "{plain}");
                }
            }
        }
        assert_eq!(
            queued_light_notice(ChannelLocale::Zh, false, 2, "Scout", false),
            "前面还有 1 个请求，你的消息已排队。"
        );
        assert_eq!(
            queued_light_notice(ChannelLocale::Zh, true, 1, "Scout", false),
            "Scout 正在其他对话中运行，你的消息已排队。"
        );
        assert_eq!(
            queued_light_notice(ChannelLocale::En, false, 1, "Scout", false),
            "Your message is queued."
        );
        assert_eq!(
            queued_light_notice(ChannelLocale::En, true, 1, "Scout", false),
            "Scout is busy in another conversation; your message is queued."
        );
        assert_eq!(
            queued_light_notice(ChannelLocale::En, false, 2, "Scout", true),
            "There is 1 request ahead; your message is queued. Send /stop to cancel."
        );
    }

    #[test]
    fn localized_run_failure_distinguishes_repeated_and_stale_interruptions() {
        let repeated = "the Space stopped before the run finished: the service restarted several times in a row";
        let stale =
            "the Space stopped before the run finished: the service was offline for a while";
        let generic = "the Space stopped before the run finished: step 1's shell action never returned and cannot be verified";
        assert_eq!(
            RESTART_STORM_PAUSE_FAILURE,
            format!("{RESTART_STOPPED_PREFIX}{RESTART_STORM_PAUSE_REASON}")
        );
        assert_eq!(
            RESTART_STALE_PAUSE_FAILURE,
            format!("{RESTART_STOPPED_PREFIX}{RESTART_STALE_PAUSE_REASON}")
        );

        assert_eq!(
            localized_run_failure(ChannelLocale::Zh, Some("interrupted"), repeated),
            "运行失败：服务短时间内多次重启，已暂停自动继续。回复「继续」让我检查状态后接着处理。"
        );
        assert_eq!(
            localized_run_failure(ChannelLocale::En, Some("interrupted"), repeated),
            "Run failed: The service restarted several times in a row, so I paused automatic recovery. Reply \"continue\" for me to check the state and pick up."
        );
        assert_eq!(
            localized_run_failure(ChannelLocale::Zh, Some("interrupted"), stale),
            "运行失败：服务离线较久后恢复，已暂停自动继续。回复「继续」让我检查状态后接着处理。"
        );
        assert_eq!(
            localized_run_failure(ChannelLocale::En, Some("interrupted"), stale),
            "Run failed: The service was offline for a while, so I paused automatic recovery. Reply \"continue\" for me to check the state and pick up."
        );
        assert_eq!(
            localized_run_failure(
                ChannelLocale::En,
                Some("interrupted"),
                &format!("{repeated}\n")
            ),
            "Run failed: The service restarted several times in a row, so I paused automatic recovery. Reply \"continue\" for me to check the state and pick up."
        );
        assert_eq!(
            localized_run_failure(ChannelLocale::Zh, Some("interrupted"), generic),
            "运行失败：服务刚刚重启，上一步操作的结果无法确认，已暂停。回复「继续」让我检查状态后接着处理。"
        );
        assert_eq!(
            localized_run_failure(
                ChannelLocale::En,
                Some("interrupted"),
                "the Space stopped before the run finished: the service was offline for a while and then more",
            ),
            "Run failed: The service restarted before the last action could be confirmed, so I paused here. Reply \"continue\" for me to check the state and pick up."
        );
        let generic_zh = "运行失败：服务刚刚重启，上一步操作的结果无法确认，已暂停。回复「继续」让我检查状态后接着处理。";
        let generic_en = "Run failed: The service restarted before the last action could be confirmed, so I paused here. Reply \"continue\" for me to check the state and pick up.";
        for raw in [
            RESTART_STORM_PAUSE_REASON,
            RESTART_STALE_PAUSE_REASON,
            "Earlier the Space stopped before the run finished: the service restarted several times in a row",
            "I could not continue after the interruption: the service restarted several times in a row.",
            "I could not continue after the interruption: the service was offline for a while.",
        ] {
            assert_eq!(
                localized_run_failure(ChannelLocale::Zh, Some("interrupted"), raw),
                generic_zh,
                "{raw}"
            );
            assert_eq!(
                localized_run_failure(ChannelLocale::En, Some("interrupted"), raw),
                generic_en,
                "{raw}"
            );
        }
        for locale in [ChannelLocale::Zh, ChannelLocale::En] {
            for raw in [repeated, stale] {
                assert!(!localized_run_failure(locale, Some("interrupted"), raw).contains('!'));
            }
        }
    }

    #[test]
    fn terminology_hygiene() {
        use neha::record::{OutgoingDraftKind, OutgoingDraftValues};

        let forbidden = [
            "流程草稿",
            "待确认流程",
            "已保存流程",
            "空间邀请",
            "保存到 Chat",
            "Bot、Chat",
            "\u{51ED}\u{636E}",
            "接管",
            "子智能体",
            "流程",
            "群聊",
            "额度",
            "任务失败",
            "任务已完成",
        ];
        let mut outputs = vec![
            telegram_paired_confirmation(ChannelLocale::Zh, Some("Ada")),
            telegram_paired_confirmation(ChannelLocale::Zh, None),
            no_target_bot(ChannelLocale::Zh).to_owned(),
            target_bot_unavailable(ChannelLocale::Zh).to_owned(),
            help_text(ChannelLocale::Zh, ChannelKind::Weixin).to_owned(),
            help_text(ChannelLocale::Zh, ChannelKind::Telegram).to_owned(),
            ambiguous_reply(ChannelLocale::Zh).to_owned(),
            status_read_failed(ChannelLocale::Zh, &"timeout"),
            action_not_completed(ChannelLocale::Zh, &"timeout"),
            no_running_task(ChannelLocale::Zh).to_owned(),
            task_stopped(ChannelLocale::Zh).to_owned(),
            queued_request_cancelled(ChannelLocale::Zh).to_owned(),
            queued_status_line(ChannelLocale::Zh, 0, false, "Ada"),
            queued_status_line(ChannelLocale::Zh, 1, true, "Ada"),
            queued_status_line(ChannelLocale::Zh, 1, false, "Ada"),
            queued_light_notice(ChannelLocale::Zh, true, 1, "Ada", true),
            queued_light_notice(ChannelLocale::Zh, false, 1, "Ada", true),
            queued_light_notice(ChannelLocale::Zh, false, 2, "Ada", true),
            queued_light_notice(ChannelLocale::Zh, true, 1, "Ada", false),
            queued_light_notice(ChannelLocale::Zh, false, 1, "Ada", false),
            queued_light_notice(ChannelLocale::Zh, false, 2, "Ada", false),
            approval_allowed(ChannelLocale::Zh).to_owned(),
            approval_always_allowed(ChannelLocale::Zh).to_owned(),
            approval_denied(ChannelLocale::Zh).to_owned(),
            approval_lasting_unsupported(ChannelLocale::Zh).to_owned(),
            approval_tag_missing(ChannelLocale::Zh, "#A1"),
            approval_tag_handled(ChannelLocale::Zh, "#A1"),
            question_tag_handled(ChannelLocale::Zh, "#Q1"),
            question_tag_missing(ChannelLocale::Zh, "#Q1"),
            question_tag_conflict(ChannelLocale::Zh, "#Q1"),
            vault_tag_missing(ChannelLocale::Zh, "#V1"),
            vault_tag_handled(ChannelLocale::Zh, "#V1"),
            control_request_tag_missing(ChannelLocale::Zh, "#T1"),
            control_request_tag_handled(ChannelLocale::Zh, "#T1"),
            control_request_declined(ChannelLocale::Zh).to_owned(),
            vault_declined(ChannelLocale::Zh).to_owned(),
            skill_tag_missing(ChannelLocale::Zh, "#S1"),
            skill_tag_handled(ChannelLocale::Zh, "#S1"),
            skill_draft_saved(ChannelLocale::Zh, "整理照片"),
            skill_draft_dismissed(ChannelLocale::Zh).to_owned(),
            question_skipped(ChannelLocale::Zh).to_owned(),
            question_choice_submitted(ChannelLocale::Zh).to_owned(),
            question_answer_submitted(ChannelLocale::Zh).to_owned(),
            allow_all_drafts_only(ChannelLocale::Zh).to_owned(),
            allow_all_none(ChannelLocale::Zh).to_owned(),
            allow_all_result(ChannelLocale::Zh, 1, 0, 0),
            allow_all_result(ChannelLocale::Zh, 1, 1, 2),
            chat_status_label(ChannelLocale::Zh, ChatStatus::Idle).to_owned(),
            chat_status_label(ChannelLocale::Zh, ChatStatus::Working).to_owned(),
            chat_status_label(ChannelLocale::Zh, ChatStatus::Waiting).to_owned(),
            chat_status_label(ChannelLocale::Zh, ChatStatus::Failed).to_owned(),
            quote_prefix(ChannelLocale::Zh, "问", "答"),
            file_receive_failed(ChannelLocale::Zh, Some(&"timeout")),
            file_receive_failed(ChannelLocale::Zh, None),
            file_save_failed(ChannelLocale::Zh, &"timeout"),
            message_send_failed(ChannelLocale::Zh, &"timeout"),
            voice_saved_echo(ChannelLocale::Zh, ChannelKind::Weixin, None),
            voice_saved_echo(ChannelLocale::Zh, ChannelKind::Telegram, Some(3)),
            voice_saved_echo(ChannelLocale::Zh, ChannelKind::Telegram, None),
            run_failed(ChannelLocale::Zh, "boom"),
            run_completed_fallback(ChannelLocale::Zh).to_owned(),
            unknown_reason(ChannelLocale::Zh).to_owned(),
            file_too_large(ChannelLocale::Zh, "a.bin", 5),
            page_link(
                ChannelLocale::Zh,
                "https://x.test",
                "标题",
                neha::id::Id::new(),
                1,
            ),
            page_fallback(ChannelLocale::Zh, "标题", Some("摘要")),
            page_fallback(ChannelLocale::Zh, "标题", None),
            app_card_summary(ChannelLocale::Zh, "标题", Some("https://x.test")),
            app_card_summary(ChannelLocale::Zh, "标题", None),
            widget_card_summary(
                ChannelLocale::Zh,
                "标题",
                Some("说明"),
                Some("https://x.test"),
            ),
            widget_card_summary(ChannelLocale::Zh, "标题", None, None),
            interactive_view_card_hint(ChannelLocale::Zh, Some("https://x.test")),
            interactive_view_card_hint(ChannelLocale::Zh, None),
            invitation_link(ChannelLocale::Zh, "https://x.test"),
            action_link(ChannelLocale::Zh, "https://x.test", "dsl"),
            keepalive_text(ChannelLocale::Zh).to_owned(),
            terminal_assist_system(ChannelLocale::Zh).to_owned(),
            button_allow_once(ChannelLocale::Zh).to_owned(),
            button_always_allow(ChannelLocale::Zh).to_owned(),
            button_deny(ChannelLocale::Zh).to_owned(),
            button_skip(ChannelLocale::Zh).to_owned(),
            button_decline(ChannelLocale::Zh).to_owned(),
            button_open_control_request(ChannelLocale::Zh).to_owned(),
            button_open_vault(ChannelLocale::Zh).to_owned(),
            callback_already_settled(ChannelLocale::Zh).to_owned(),
            settled_expired(ChannelLocale::Zh).to_owned(),
            settled_question_elsewhere(ChannelLocale::Zh, true, None),
            settled_question_elsewhere(ChannelLocale::Zh, false, Some("答")),
            settled_question_elsewhere(ChannelLocale::Zh, false, None),
            settled_vault_elsewhere(ChannelLocale::Zh, true).to_owned(),
            settled_vault_elsewhere(ChannelLocale::Zh, false).to_owned(),
            settled_control_request_elsewhere(ChannelLocale::Zh, true).to_owned(),
            settled_control_request_elsewhere(ChannelLocale::Zh, false).to_owned(),
            missed_notices_digest(ChannelLocale::Zh, &["动态".to_owned()]),
        ];
        for (allow, lasting) in [(true, true), (true, false), (false, false)] {
            outputs.push(settled_approval_elsewhere(ChannelLocale::Zh, allow, lasting).to_owned());
        }
        for caution in [
            Caution::NotUndoable,
            Caution::ChangesSecurity,
            Caution::SharesData,
        ] {
            outputs.push(caution_text(ChannelLocale::Zh, caution).to_owned());
            outputs.push(caution_short(ChannelLocale::Zh, caution).to_owned());
        }
        for code in [
            "truncated",
            "empty_reply",
            "rate_limited",
            "provider_unavailable",
            "stream_ended",
            "filtered",
            "context_too_long",
            "auth_failed",
            "request_rejected",
            "budget_exceeded",
            "quota_exceeded",
            "interrupted",
        ] {
            outputs.push(localized_run_failure(ChannelLocale::Zh, Some(code), "raw"));
        }
        outputs.push(localized_run_failure(ChannelLocale::Zh, None, "raw"));
        outputs.push(localized_run_failure(ChannelLocale::Zh, None, ""));
        let id = neha::id::Id::new();
        let settings = [
            SettingsSection::Preferences,
            SettingsSection::Models,
            SettingsSection::Computers,
            SettingsSection::Channels,
            SettingsSection::Approvals,
            SettingsSection::Usage,
            SettingsSection::Vault,
            SettingsSection::Account,
            SettingsSection::General,
            SettingsSection::Members,
            SettingsSection::Labs,
        ];
        let mut targets = vec![
            ActionTarget::RemoteAccess,
            ActionTarget::PluginAddUrl {
                add_url: "https://mcp.test".to_owned(),
                name: Some("MCP".to_owned()),
            },
            ActionTarget::PluginsTab {
                tab: PluginsTab::Discover,
            },
            ActionTarget::PluginsTab {
                tab: PluginsTab::Added,
            },
            ActionTarget::Plugin {
                plugin: "office".to_owned(),
            },
            ActionTarget::Automations,
            ActionTarget::Board {
                board_id: id,
                open: BoardOpen::View,
            },
            ActionTarget::Board {
                board_id: id,
                open: BoardOpen::Share,
            },
            ActionTarget::Group {
                group_id: id,
                open: GroupOpen::View,
            },
            ActionTarget::Group {
                group_id: id,
                open: GroupOpen::Members,
            },
        ];
        for section in settings {
            for add in [false, true] {
                targets.push(ActionTarget::Settings {
                    section,
                    add,
                    computer_id: None,
                });
            }
        }
        for target in &targets {
            outputs.push(action_guidance(ChannelLocale::Zh, target));
        }
        let scopes = vec![
            ApprovalScope::Shell {
                prefix: "ls".to_owned(),
            },
            ApprovalScope::Files {
                path: "/tmp".to_owned(),
            },
            ApprovalScope::Root {},
            ApprovalScope::Tool {
                tool: "shell".to_owned(),
            },
            ApprovalScope::Script {
                skill: "整理".to_owned(),
                script: "run.py".to_owned(),
            },
            ApprovalScope::Server {
                server: "docs".to_owned(),
            },
            ApprovalScope::Screen {},
            ApprovalScope::LocalComputer { computer: id },
            ApprovalScope::AppControl { computer: id },
            ApprovalScope::AppGrant {
                computer: id,
                app_id: "app".to_owned(),
                app_name: "Notes".to_owned(),
                allow_foreground: false,
                also_allow_local: false,
            },
            ApprovalScope::AppGrant {
                computer: id,
                app_id: "app".to_owned(),
                app_name: "Notes".to_owned(),
                allow_foreground: true,
                also_allow_local: false,
            },
            ApprovalScope::ComputerUpdate { computer: id },
            ApprovalScope::Grant {
                folder: "/tmp".to_owned(),
            },
            ApprovalScope::ReadGrant {
                folder: "/tmp".to_owned(),
            },
            ApprovalScope::Legacy("旧范围".to_owned()),
        ];
        for scope in &scopes {
            outputs.push(scope_text(ChannelLocale::Zh, scope));
        }
        let draft = OutgoingDraft {
            source: "mail".to_owned(),
            kind: OutgoingDraftKind::Email,
            values: OutgoingDraftValues {
                to: "ada@example.com".to_owned(),
                subject: Some("主题".to_owned()),
                body: "正文".to_owned(),
            },
            binding: neha::record::OutgoingDraftBinding {
                flags: [("to".to_owned(), "--to".to_owned())].into_iter().collect(),
                keys: Default::default(),
            },
            reply_link: None,
        };
        outputs.push(outgoing_draft_text(ChannelLocale::Zh, &draft));
        for output in &outputs {
            for term in forbidden {
                assert!(!output.contains(term), "{term} in {output}");
            }
        }
    }
}
