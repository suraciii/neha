//! The delivery matrix and the copy it renders: finished-Run decisions,
//! approval/waiting cards, and their bounded summaries.

use super::*;

/// The kind of outbound notice one Record event asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DeliveryKind {
    /// A finished Run's result; a long desktop Run or any Automation result
    /// reaches the phone.
    Result {
        /// The Run took longer than two minutes.
        long_run: bool,
        /// Standing Work or Automation started the Run.
        automation: bool,
    },
    /// A card that waits for the User's answer.
    Waiting,
}

/// What the delivery matrix decides for one notice.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Delivery {
    /// Answer the conversation that started the Run with the live token.
    Origin,
    /// Proactive delivery admitted by the smart rules.
    Proactive,
    /// Nothing is sent.
    Skip,
}

/// Every input the delivery matrix reads.
///
/// The pure function keeps the matrix testable: the caller computes each field
/// from the connection, the live state, presence, and the store.
#[derive(Clone, Copy, Debug)]
pub(crate) struct DeliveryInput {
    /// The Run was started by this channel.
    pub origin: bool,
    /// The notice kind and the result's duration.
    pub kind: DeliveryKind,
    /// A live desktop lease covers the notice.
    pub suppressed: bool,
    /// The User muted this Bot or the Space.
    pub muted: bool,
    /// The connection's sync mode.
    pub mode: SyncMode,
    /// The connection may deliver a proactive message.
    pub window_open: bool,
    /// The connection is polling.
    pub active: bool,
}

/// Decides whether one notice reaches the phone.
///
/// A Run this channel started always answers. A desktop or Automation notice
/// needs the smart mode, polling, an open 24-hour window, no presence lease,
/// and no mute. A desktop result also needs a Run longer than two minutes; an
/// Automation or Standing Work result is pushed however short it ran, because
/// the User was not at the desk when it started. A waiting card needs no
/// duration: the User must answer it.
pub(crate) fn delivery_decision(input: DeliveryInput) -> Delivery {
    if input.origin {
        return Delivery::Origin;
    }
    if !input.active || input.mode == SyncMode::WechatOnly {
        return Delivery::Skip;
    }
    if input.suppressed || input.muted || !input.window_open {
        return Delivery::Skip;
    }
    match input.kind {
        DeliveryKind::Waiting => Delivery::Proactive,
        DeliveryKind::Result { long_run: true, .. } => Delivery::Proactive,
        DeliveryKind::Result {
            long_run: false,
            automation: true,
        } => Delivery::Proactive,
        DeliveryKind::Result { .. } => Delivery::Skip,
    }
}

/// Returns whether a Run should report the typing indicator now.
///
/// Only a working Run this channel started types; a finished or waiting Run
/// stops. `origin` is the connection the Run came from, when it came from one.
pub(crate) fn typing_due(status: RunStatus, origin: Option<Id>) -> Option<Id> {
    (status == RunStatus::Running).then_some(origin).flatten()
}

/// One card that asks the User to answer from the phone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum WaitingCard {
    /// An action waits for allow or deny.
    Approval {
        /// The source label inside `[...]`: the Bot's name in a Chat, or
        /// `Board · Task` / `Group · topic` in a shared container.
        source: String,
        /// The card's short number, such as `#A2`.
        tag: String,
        /// The tool that asks.
        tool: String,
        /// The short text the User reads.
        summary: String,
        /// The directory the Run works in, when it named one.
        cwd: Option<String>,
        /// The risks the User reads before allowing the action.
        cautions: Vec<Caution>,
        /// What a lasting allow would cover, worded for the User, when the
        /// current approval supports one.
        lasting_scope: Option<String>,
        /// How many Approvals this Chat waits on at delivery time.
        pending: usize,
        /// Exactly one item of any kind waits in this Chat.
        single: bool,
        /// The reply comes from a connection whose target Bot changed.
        cross_bot: bool,
        /// The card lives in a shared Group or Board, so every reply must name
        /// its tag and a lasting answer is never offered.
        shared: bool,
    },
    /// A Question with its optional numbered choices and supporting detail.
    Question {
        /// The source label shown before the title when the card is tagged.
        source: String,
        /// The deterministic `#Q<8hex>` tag; absent on an untagged Chat card.
        tag: Option<String>,
        text: String,
        options: Vec<String>,
        detail: Option<String>,
    },
    /// A credential request; the User answers in the Neha client.
    Credential { label: String, purpose: String },
    /// The Bot asks the User to take the screen.
    Takeover { text: String },
}

/// Renders one waiting card as the plain text WeChat shows.
pub(crate) fn waiting_text(card: &WaitingCard) -> String {
    match card {
        WaitingCard::Approval {
            source,
            tag,
            tool,
            summary,
            cwd,
            cautions,
            lasting_scope,
            pending,
            single,
            cross_bot,
            shared,
        } => {
            let mut out = format!("[{source}] 审批请求 ({tag})");
            if !tool.trim().is_empty() {
                out.push_str(&format!("\n工具：{}", tool.trim()));
            }
            if !summary.trim().is_empty() {
                out.push_str(&format!("\n内容：{}", summary.trim()));
            }
            if let Some(cwd) = cwd.as_deref().map(str::trim).filter(|cwd| !cwd.is_empty()) {
                out.push_str(&format!("\n运行于 {cwd}"));
            }
            if !cautions.is_empty() {
                let labels = cautions
                    .iter()
                    .map(|caution| caution_text(*caution))
                    .collect::<Vec<_>>()
                    .join("；");
                out.push_str(&format!("\n注意：{labels}"));
            }
            if *shared {
                // A Group or Board card never invites a bare number or a
                // Chat-wide allow-all, and never offers a lasting rule.
                out.push_str(&format!(
                    "\n请带编号回复：1 {tag} 允许一次、0 {tag} 拒绝；用 /status 查看全部待处理。"
                ));
            } else if *cross_bot || !*single {
                // A bare number or 全部允许 would be read against the current
                // target Bot, not this card's Bot; the tag is the only safe
                // address. A mixed waiting set is the same: do not let a bare
                // number answer a Question while this Approval waits.
                let lasting = lasting_scope
                    .as_deref()
                    .map(|scope| format!("、2 {tag} 总是允许（涵盖：{scope}）"))
                    .unwrap_or_default();
                if *cross_bot {
                    out.push_str(&format!(
                        "\n这张卡来自另一个 Bot，请带编号回复：1 {tag} 允许一次{lasting}、0 {tag} 拒绝。不要使用 全部允许。"
                    ));
                } else if *pending > 1 {
                    out.push_str(&format!(
                        "\n本 Chat 有 {pending} 条待批操作。请带编号回复：1 {tag} 允许一次{lasting}、0 {tag} 拒绝；或回复 全部允许 一次性允许全部。"
                    ));
                } else {
                    out.push_str(&format!(
                        "\n本 Chat 还有其它待处理事项。请带编号回复：1 {tag} 允许一次{lasting}、0 {tag} 拒绝；用 /status 查看全部待处理。"
                    ));
                }
            } else if let Some(scope) = lasting_scope {
                out.push_str(&format!(
                    "\n回复 1 允许一次、2 总是允许（涵盖：{scope}）、0 拒绝。"
                ));
            } else {
                // The approval cannot become a lasting rule, so option 2 is
                // never offered.
                out.push_str("\n回复 1 允许一次、0 拒绝。");
            }
            out
        }
        WaitingCard::Question {
            source,
            tag,
            text,
            options,
            detail,
        } => {
            let mut out = String::new();
            if let Some(tag) = tag {
                out.push_str(&format!("[{source}] 提问 ({tag})\n"));
            }
            if options.is_empty() {
                if tag.is_none() {
                    out.push_str("提问\n");
                }
                out.push_str(text.trim());
                if let Some(detail) = detail
                    .as_deref()
                    .map(str::trim)
                    .filter(|text| !text.is_empty())
                {
                    out.push_str(&format!("\n说明：{detail}"));
                }
                match tag {
                    Some(tag) => out.push_str(&format!("\n回复回答内容 {tag}；/skip {tag} 跳过。")),
                    None => out.push_str("\n回复文字；/skip 跳过。"),
                }
            } else {
                if tag.is_none() {
                    out.push_str(&format!("提问（{} 个选项）\n", options.len()));
                } else {
                    out.push_str(&format!("{} 个选项\n", options.len()));
                }
                out.push_str(text.trim());
                if let Some(detail) = detail
                    .as_deref()
                    .map(str::trim)
                    .filter(|text| !text.is_empty())
                {
                    out.push_str(&format!("\n说明：{detail}"));
                }
                out.push('\n');
                for (index, option) in options.iter().enumerate() {
                    out.push_str(&format!("{}. {option}\n", index + 1));
                }
                match tag {
                    Some(tag) => {
                        out.push_str(&format!("回复编号或回答内容 {tag}；/skip {tag} 跳过。"))
                    }
                    None => out.push_str("回复编号或文字；/skip 跳过。"),
                }
            }
            out
        }
        WaitingCard::Credential { label, purpose } => {
            let label = label.trim();
            let purpose = purpose.trim();
            let mut out = if label.is_empty() {
                "凭据请求".to_owned()
            } else {
                format!("凭据请求：{label}")
            };
            if !purpose.is_empty() {
                out.push_str(&format!("（{purpose}）"));
            }
            out.push_str("\n请打开 Neha 客户端安全填写；回复 0 拒绝。");
            out
        }
        WaitingCard::Takeover { text } => {
            let text = text.trim();
            if text.is_empty() {
                "请求接管运行：回复 0 暂不。".to_owned()
            } else {
                format!("请求接管运行：{text}\n回复 0 暂不。")
            }
        }
    }
}

/// One card inside a merged four-second batch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum BatchCard {
    /// An Approval waiting with its persisted tag.
    Approval {
        source: String,
        tag: String,
        tool: String,
        summary: String,
        cautions: Vec<Caution>,
        cross_bot: bool,
    },
    /// A Question waiting with its deterministic tag.
    Question {
        source: String,
        tag: String,
        text: String,
        cross_bot: bool,
    },
    /// A credential request (Chat only).
    Credential {
        source: String,
        label: String,
        cross_bot: bool,
    },
    /// A takeover request (Chat only).
    Takeover {
        source: String,
        text: String,
        cross_bot: bool,
    },
}

/// Collapses whitespace in one Card or summary line.
pub(crate) fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Truncates one collapsed field to `limit` characters.
pub(crate) fn truncate_chars(text: &str, limit: usize) -> String {
    text.chars().take(limit).collect()
}

/// Returns one collapsed field capped at `limit` characters, or `None` when
/// the field is empty.
pub(crate) fn short_field(text: &str, limit: usize) -> Option<String> {
    let collapsed = one_line(text);
    if collapsed.is_empty() {
        None
    } else {
        Some(truncate_chars(&collapsed, limit))
    }
}

/// Renders several blocking cards that arrived in one connection's four-second
/// window as one WeChat message.
pub(crate) fn batch_waiting_text(cards: &[BatchCard]) -> String {
    let total = cards.len();
    // One burst must stay one WeChat message: list the first cards and point
    // the User at /status for the rest instead of paginating a flood.
    let cards = &cards[..total.min(MAX_MERGED_WAITING_CARDS)];
    let mut out = if total > cards.len() {
        format!("有 {total} 条待处理请求（先列前 {} 条）：", cards.len())
    } else {
        format!("有 {total} 条待处理请求：")
    };
    let mut approvals = Vec::new();
    let mut questions = Vec::new();
    let mut credential = false;
    let mut takeover = false;
    for card in cards {
        match card {
            BatchCard::Approval {
                source,
                tag,
                tool,
                summary,
                cautions,
                cross_bot,
            } => {
                approvals.push(tag.clone());
                let tool = short_field(tool, BATCH_TOOL_LIMIT).unwrap_or_default();
                let summary = short_field(summary, BATCH_SUMMARY_LIMIT).unwrap_or_default();
                let mut line = format!("[{source}] 审批 ({tag})");
                if !tool.is_empty() {
                    line.push_str(&format!(" 工具：{tool}"));
                }
                if !summary.is_empty() {
                    line.push_str(&format!(" 摘要：{summary}"));
                }
                if !cautions.is_empty() {
                    let labels = cautions
                        .iter()
                        .map(|caution| caution_short(*caution))
                        .collect::<Vec<_>>()
                        .join("、");
                    line.push_str(&format!(" 注意：{labels}"));
                }
                if *cross_bot {
                    line.push_str("（来自另一个 Bot，请带编号回复）");
                }
                out.push('\n');
                out.push_str(&line);
            }
            BatchCard::Question {
                source,
                tag,
                text,
                cross_bot,
            } => {
                questions.push(tag.clone());
                out.push('\n');
                if *cross_bot {
                    out.push_str(&format!(
                        "[{source}] 提问 ({tag}) 请在 Neha 客户端查看并回答"
                    ));
                } else {
                    let text = short_field(text, BATCH_SUMMARY_LIMIT).unwrap_or_default();
                    out.push_str(&format!("[{source}] 提问 ({tag})"));
                    if !text.is_empty() {
                        out.push_str(&format!(" {text}"));
                    }
                }
            }
            BatchCard::Credential {
                source,
                label,
                cross_bot,
            } => {
                credential |= !*cross_bot;
                out.push('\n');
                if *cross_bot {
                    out.push_str(&format!("[{source}] 凭据请求 请在 Neha 客户端查看并填写"));
                } else {
                    let label = short_field(label, BATCH_SUMMARY_LIMIT).unwrap_or_default();
                    out.push_str(&format!("[{source}] 凭据请求"));
                    if !label.is_empty() {
                        out.push_str(&format!("：{label}"));
                    }
                }
            }
            BatchCard::Takeover {
                source,
                text,
                cross_bot,
            } => {
                takeover |= !*cross_bot;
                out.push('\n');
                if *cross_bot {
                    out.push_str(&format!("[{source}] 接管请求 请在 Neha 客户端查看并处理"));
                } else {
                    let text = short_field(text, BATCH_SUMMARY_LIMIT).unwrap_or_default();
                    out.push_str(&format!("[{source}] 接管请求"));
                    if !text.is_empty() {
                        out.push_str(&format!("：{text}"));
                    }
                }
            }
        }
    }
    let mut guide = Vec::new();
    for tag in approvals {
        guide.push(format!("审批：1 {tag} 允许一次，0 {tag} 拒绝"));
    }
    for tag in questions {
        guide.push(format!("提问：回答内容 {tag}，或 /skip {tag} 跳过"));
    }
    if credential {
        guide.push("凭据：请打开 Neha 客户端填写；回复 0 拒绝".to_owned());
    }
    if takeover {
        guide.push("接管：回复 0 暂不".to_owned());
    }
    if !guide.is_empty() {
        out.push_str("\n回复指引：");
        for line in guide {
            out.push('\n');
            out.push_str(&line);
        }
    }
    if total > cards.len() {
        out.push_str(&format!(
            "\n另有 {} 项待处理，请发送 /status 查看。",
            total - cards.len()
        ));
    }
    out
}

/// Words one approval caution as the User reads it, mirroring the client.
pub(super) fn caution_text(caution: Caution) -> &'static str {
    match caution {
        Caution::NotUndoable => "此操作无法撤销",
        Caution::ChangesSecurity => "这会更改登录或安全设置",
        Caution::SharesData => "这会把数据发到这个聊天之外",
    }
}

/// The compact caution marker a merged batch line carries.
fn caution_short(caution: Caution) -> &'static str {
    match caution {
        Caution::NotUndoable => "不可撤销",
        Caution::ChangesSecurity => "更改安全设置",
        Caution::SharesData => "数据外发",
    }
}

/// Words the reach of an "always allow" as the User reads it, mirroring the
/// client's `approval.scope.*` copy.
pub(crate) fn scope_text(scope: &ApprovalScope) -> String {
    match scope {
        ApprovalScope::Shell { prefix } => format!("以“{prefix}”开头的 shell 命令"),
        ApprovalScope::Files { path } => format!("“{path}”下的文件"),
        ApprovalScope::Root {} => "Workspace 根目录下的文件".to_owned(),
        ApprovalScope::Tool { tool } => format!("{tool} 这个工具的所有动作"),
        ApprovalScope::Script { skill, script } => {
            format!("技能“{skill}”的脚本“{script}”")
        }
        ApprovalScope::Server { server } => {
            format!("MCP 服务器 {server} 的这个工具（适用于你所有启用它的 Bot）")
        }
        ApprovalScope::Screen {} => "这个 Bot 屏幕上的所有动作".to_owned(),
        ApprovalScope::LocalComputer { .. } => "你在这台本地电脑上的所有 Bot".to_owned(),
        ApprovalScope::AppControl { .. } => "这台本地电脑的应用控制".to_owned(),
        ApprovalScope::Grant { folder } => format!("写入 {folder}"),
        ApprovalScope::ReadGrant { folder } => format!("读取 {folder} 下的文件"),
        ApprovalScope::Legacy(said) => said.clone(),
    }
}

/// Returns the lasting reach one Approval offers, when it may offer one.
///
/// An approval supports a lasting answer only when it recorded a legal scope
/// and the reader-safe copy of it; a card written before either existed, and a
/// Space management action whose current policy allows itself once, offer
/// none, so the card never shows option 2 for them.
pub(crate) fn lasting_scope_text(data: &ApprovalRequested) -> Option<String> {
    // Both the recorded scope and its reader-safe copy must exist: an answer
    // that lasted would be refused without either.
    data.lasting_scope.as_ref()?;
    let display = data.lasting_scope_display.as_ref()?;
    data.path_style?;
    if data.reason == ApprovalReason::SpaceManagement {
        // The card's arguments are decoded exactly as the write would decode
        // them; a representation today's policy refuses offers no lasting
        // answer.
        let offers = neha_loop::tools::space_management_call(&data.tool, &data.arguments)
            .ok()
            .and_then(|call| neha_loop::tools::space_management_lasting_scope(&call))
            .is_some();
        if !offers {
            return None;
        }
    }
    Some(scope_text(display))
}

/// Summarises an outgoing draft for a plain-text channel card.
pub(crate) fn outgoing_draft_text(draft: &neha::record::OutgoingDraft) -> String {
    let values = &draft.values;
    let mut out = format!("外发草稿（{}）", one_line(&draft.source));
    out.push_str(&format!("\n收件人：{}", one_line(&values.to)));
    if let Some(subject) = values
        .subject
        .as_deref()
        .map(one_line)
        .filter(|s| !s.is_empty())
    {
        out.push_str(&format!("\n主题：{}", truncate_chars(&subject, 200)));
    }
    if !values.body.trim().is_empty() {
        out.push_str(&format!(
            "\n正文：{}",
            truncate_chars(&one_line(&values.body), 300)
        ));
    }
    out
}

/// Truncates one approval summary to the length a channel card carries.
pub(crate) fn truncate_summary(summary: &str) -> String {
    summary.chars().take(SUMMARY_TEXT_LIMIT).collect()
}

/// Truncates one failure text to the length a channel message carries.
pub(crate) fn truncate_error(error: &str) -> String {
    if error.trim().is_empty() {
        return "未知原因".to_owned();
    }
    error.chars().take(ERROR_TEXT_LIMIT).collect()
}
