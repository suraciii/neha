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
        /// Automation or Automation started the Run.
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
/// Automation or Automation result is pushed however short it ran, because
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
        /// Whether the option list accepts several picked numbers.
        multi: bool,
        /// The 2 to 4 fields of a light form; empty for a single-question card.
        fields: Vec<neha::record::QuestionField>,
        detail: Option<String>,
    },
    /// A credential request; the User answers in the Neha client.
    Credential {
        tag: Option<String>,
        label: String,
        purpose: String,
    },
    /// The Bot asks the User to take control of the screen.
    ControlRequest { tag: Option<String>, text: String },
    /// A pending Skill draft the User saves or dismisses by its `#S<8hex>`
    /// tag; it always names its tag because bare numbers never settle it.
    SkillSave {
        /// The source label inside `[...]`.
        source: String,
        /// The deterministic `#S<8hex>` tag.
        tag: String,
        /// The plain-language title.
        title: String,
        /// The one-line purpose.
        description: String,
        /// The 3-5 plain-language steps.
        summary_steps: Vec<String>,
        /// The library the saved Skill lands in.
        scope: neha::record::SkillLibrary,
        /// The script file names the draft carries.
        script_names: Vec<String>,
        /// Why the draft needs the User's confirmation.
        reasons: Vec<neha::record::SkillSaveReason>,
        /// Whether saving updates an existing Skill.
        updated: bool,
    },
}

/// Renders one waiting card in Chinese (legacy helper preserved for tests).
#[cfg(test)]
pub(crate) fn waiting_text(card: &WaitingCard) -> String {
    waiting_text_for(card, ChannelLocale::Zh)
}

/// Renders one waiting card as plain text in `locale`.
pub(crate) fn waiting_text_for(card: &WaitingCard, locale: ChannelLocale) -> String {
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
            let mut out = match locale {
                ChannelLocale::Zh => format!("[{source}] 审批请求 ({tag})"),
                ChannelLocale::En => format!("[{source}] Approval request ({tag})"),
            };
            if !tool.trim().is_empty() {
                match locale {
                    ChannelLocale::Zh => out.push_str(&format!("\n工具：{}", tool.trim())),
                    ChannelLocale::En => out.push_str(&format!("\nTool: {}", tool.trim())),
                }
            }
            if !summary.trim().is_empty() {
                match locale {
                    ChannelLocale::Zh => out.push_str(&format!("\n内容：{}", summary.trim())),
                    ChannelLocale::En => out.push_str(&format!("\nAction: {}", summary.trim())),
                }
            }
            if let Some(cwd) = cwd.as_deref().map(str::trim).filter(|cwd| !cwd.is_empty()) {
                match locale {
                    ChannelLocale::Zh => out.push_str(&format!("\n运行于 {cwd}")),
                    ChannelLocale::En => out.push_str(&format!("\nDirectory: {cwd}")),
                }
            }
            if !cautions.is_empty() {
                let sep = match locale {
                    ChannelLocale::Zh => "；",
                    ChannelLocale::En => "; ",
                };
                let labels = cautions
                    .iter()
                    .map(|caution| copy::caution_text(locale, *caution))
                    .collect::<Vec<_>>()
                    .join(sep);
                match locale {
                    ChannelLocale::Zh => out.push_str(&format!("\n注意：{labels}")),
                    ChannelLocale::En => out.push_str(&format!("\nCaution: {labels}")),
                }
            }
            if *shared {
                match locale {
                    ChannelLocale::Zh => out.push_str(&format!(
                        "\n请带编号回复：1 {tag} 允许一次、0 {tag} 拒绝；用 /status 查看全部待处理。"
                    )),
                    ChannelLocale::En => out.push_str(&format!(
                        "\nReply with tag: 1 {tag} allow once, 0 {tag} deny. Send /status to list all."
                    )),
                }
            } else if *cross_bot || !*single {
                let lasting = lasting_scope
                    .as_deref()
                    .map(|scope| match locale {
                        ChannelLocale::Zh => format!("、2 {tag} 总是允许（涵盖：{scope}）"),
                        ChannelLocale::En => format!(", 2 {tag} always allow ({scope})"),
                    })
                    .unwrap_or_default();
                if *cross_bot {
                    match locale {
                        ChannelLocale::Zh => out.push_str(&format!(
                            "\n这张卡来自另一个 Bot，请带编号回复：1 {tag} 允许一次{lasting}、0 {tag} 拒绝。不要使用 全部允许。"
                        )),
                        ChannelLocale::En => out.push_str(&format!(
                            "\nFrom another Bot. Reply with tag: 1 {tag} allow once{lasting}, 0 {tag} deny. Do not use allow all."
                        )),
                    }
                } else if *pending > 1 {
                    match locale {
                        ChannelLocale::Zh => out.push_str(&format!(
                            "\n本聊天有 {pending} 条待批操作。请带编号回复：1 {tag} 允许一次{lasting}、0 {tag} 拒绝；或回复 全部允许 一次性允许全部。"
                        )),
                        ChannelLocale::En => out.push_str(&format!(
                            "\n{pending} approvals pending in this Chat. Reply: 1 {tag} allow once{lasting}, 0 {tag} deny, or allow all."
                        )),
                    }
                } else {
                    match locale {
                        ChannelLocale::Zh => out.push_str(&format!(
                            "\n本聊天还有其它待处理事项。请带编号回复：1 {tag} 允许一次{lasting}、0 {tag} 拒绝；用 /status 查看全部待处理。"
                        )),
                        ChannelLocale::En => out.push_str(&format!(
                            "\nOther items are pending in this Chat. Reply: 1 {tag} allow once{lasting}, 0 {tag} deny. Send /status to list all."
                        )),
                    }
                }
            } else if let Some(scope) = lasting_scope {
                match locale {
                    ChannelLocale::Zh => out.push_str(&format!(
                        "\n回复 1 允许一次、2 总是允许（涵盖：{scope}）、0 拒绝。"
                    )),
                    ChannelLocale::En => out.push_str(&format!(
                        "\nReply 1 allow once, 2 always allow ({scope}), 0 deny."
                    )),
                }
            } else {
                match locale {
                    ChannelLocale::Zh => out.push_str("\n回复 1 允许一次、0 拒绝。"),
                    ChannelLocale::En => out.push_str("\nReply 1 allow once, 0 deny."),
                }
            }
            out
        }
        WaitingCard::Question {
            source,
            tag,
            text,
            options,
            multi,
            fields,
            detail,
        } => question_waiting_text(
            source,
            tag.as_deref(),
            text,
            options,
            *multi,
            fields,
            detail.as_deref(),
            locale,
        ),
        WaitingCard::Credential {
            tag,
            label,
            purpose,
        } => {
            let label = label.trim();
            let purpose = purpose.trim();
            let tag_suffix = tag
                .as_deref()
                .map(|t| format!(" ({t})"))
                .unwrap_or_default();
            let mut out = match (locale, label.is_empty()) {
                (ChannelLocale::Zh, true) => format!("凭证请求{tag_suffix}"),
                (ChannelLocale::Zh, false) => format!("凭证请求{tag_suffix}：{label}"),
                (ChannelLocale::En, true) => format!("Credential request{tag_suffix}"),
                (ChannelLocale::En, false) => format!("Credential request{tag_suffix}: {label}"),
            };
            if !purpose.is_empty() {
                match locale {
                    ChannelLocale::Zh => out.push_str(&format!("（{purpose}）")),
                    ChannelLocale::En => out.push_str(&format!(" ({purpose})")),
                }
            }
            match (locale, tag.as_deref()) {
                (ChannelLocale::Zh, Some(t)) => {
                    out.push_str(&format!(
                        "\n请打开 Neha 客户端安全填写，勿在此直接发送密码或验证码；回复 0 {t} 拒绝。"
                    ))
                }
                (ChannelLocale::Zh, None) => {
                    out.push_str(
                        "\n请打开 Neha 客户端安全填写，勿在此直接发送密码或验证码；回复 0 拒绝。",
                    )
                }
                (ChannelLocale::En, Some(t)) => out.push_str(&format!(
                    "\nEnter securely in the Neha client without replying with passwords or codes, or reply 0 {t} to decline."
                )),
                (ChannelLocale::En, None) => out.push_str(
                    "\nEnter securely in the Neha client without replying with passwords or codes, or reply 0 to decline.",
                ),
            }
            out
        }
        WaitingCard::ControlRequest { tag, text } => {
            let text = text.trim();
            let tag_suffix = tag
                .as_deref()
                .map(|t| format!(" ({t})"))
                .unwrap_or_default();
            let decline_hint = match (locale, tag.as_deref()) {
                (ChannelLocale::Zh, Some(t)) => format!("回复 0 {t} 暂不。"),
                (ChannelLocale::Zh, None) => "回复 0 暂不。".to_owned(),
                (ChannelLocale::En, Some(t)) => format!("Reply 0 {t} to decline."),
                (ChannelLocale::En, None) => "Reply 0 to decline.".to_owned(),
            };
            match (locale, text.is_empty()) {
                (ChannelLocale::Zh, true) => format!("请求控制屏幕{tag_suffix}：{decline_hint}"),
                (ChannelLocale::Zh, false) => {
                    format!("请求控制屏幕{tag_suffix}：{text}\n{decline_hint}")
                }
                (ChannelLocale::En, true) => {
                    format!("Control request{tag_suffix}: {decline_hint}")
                }
                (ChannelLocale::En, false) => {
                    format!("Control request{tag_suffix}: {text}\n{decline_hint}")
                }
            }
        }
        WaitingCard::SkillSave {
            source,
            tag,
            title,
            description,
            summary_steps,
            scope,
            script_names,
            reasons,
            updated,
        } => {
            let mut out = match (locale, *updated) {
                (ChannelLocale::Zh, false) => format!("[{source}] 记住这项技能 ({tag})"),
                (ChannelLocale::Zh, true) => format!("[{source}] 更新已有技能 ({tag})"),
                (ChannelLocale::En, false) => {
                    format!("[{source}] Remember this skill ({tag})")
                }
                (ChannelLocale::En, true) => {
                    format!("[{source}] Update an existing skill ({tag})")
                }
            };
            let title = title.trim();
            if !title.is_empty() {
                match locale {
                    ChannelLocale::Zh => out.push_str(&format!("\n标题：{title}")),
                    ChannelLocale::En => out.push_str(&format!("\nTitle: {title}")),
                }
            }
            let description = description.trim();
            if !description.is_empty() {
                match locale {
                    ChannelLocale::Zh => out.push_str(&format!("\n用途：{description}")),
                    ChannelLocale::En => out.push_str(&format!("\nPurpose: {description}")),
                }
            }
            if !summary_steps.is_empty() {
                match locale {
                    ChannelLocale::Zh => out.push_str("\n步骤："),
                    ChannelLocale::En => out.push_str("\nSteps:"),
                }
                for (index, step) in summary_steps.iter().enumerate() {
                    let step = step.trim();
                    if !step.is_empty() {
                        out.push_str(&format!("\n{}. {step}", index + 1));
                    }
                }
            }
            if !script_names.is_empty() {
                let separator = match locale {
                    ChannelLocale::Zh => "、",
                    ChannelLocale::En => ", ",
                };
                let names = script_names
                    .iter()
                    .map(|name| name.trim())
                    .filter(|name| !name.is_empty())
                    .collect::<Vec<_>>()
                    .join(separator);
                match locale {
                    ChannelLocale::Zh => out.push_str(&format!(
                        "\n包含 {} 个脚本（{names}），首次在你的电脑运行时仍会向你确认。",
                        script_names.len()
                    )),
                    ChannelLocale::En => out.push_str(&format!(
                        "\nIncludes {} script(s) ({names}); you will still be asked before they \
                         run on your computer the first time.",
                        script_names.len()
                    )),
                }
            }
            if reasons.contains(&SkillSaveReason::ExternalContent) {
                match locale {
                    ChannelLocale::Zh => {
                        out.push_str("\n本次任务读取了外部内容，请确认步骤无误后再保存。")
                    }
                    ChannelLocale::En => out.push_str(
                        "\nThis task read external content; check the steps before saving.",
                    ),
                }
            }
            match (locale, scope) {
                (ChannelLocale::Zh, SkillLibrary::Space) => out.push_str("\n将保存到当前 Space。"),
                (ChannelLocale::Zh, SkillLibrary::Bot) => out.push_str("\n将保存到当前 Bot。"),
                (ChannelLocale::En, SkillLibrary::Space) => {
                    out.push_str("\nSaves to the current Space.")
                }
                (ChannelLocale::En, SkillLibrary::Bot) => out.push_str("\nSaves to this Bot."),
            }
            match locale {
                ChannelLocale::Zh => {
                    out.push_str(&format!("\n回复 1 {tag} 保存，回复 0 {tag} 取消。"))
                }
                ChannelLocale::En => {
                    out.push_str(&format!("\nReply 1 {tag} to save, 0 {tag} to dismiss."))
                }
            }
            out
        }
    }
}

/// Renders one Question card as plain text for a channel that answers by
/// message: a single-question card with numbered options, a multiple-choice
/// card, an open text Question, or a 2 to 4 field light form.
#[allow(clippy::too_many_arguments)]
fn question_waiting_text(
    source: &str,
    tag: Option<&str>,
    text: &str,
    options: &[String],
    multi: bool,
    fields: &[neha::record::QuestionField],
    detail: Option<&str>,
    locale: ChannelLocale,
) -> String {
    let mut out = String::new();
    if let Some(tag) = tag {
        match locale {
            ChannelLocale::Zh => out.push_str(&format!("[{source}] 提问 ({tag})\n")),
            ChannelLocale::En => out.push_str(&format!("[{source}] Question ({tag})\n")),
        }
    }
    let detail = detail.map(str::trim).filter(|text| !text.is_empty());
    if !fields.is_empty() {
        match (locale, tag) {
            (ChannelLocale::Zh, Some(_)) => {
                out.push_str(&format!("{} 项\n", fields.len()));
            }
            (ChannelLocale::Zh, None) => {
                out.push_str(&format!("提问（{} 项）\n", fields.len()));
            }
            (ChannelLocale::En, Some(_)) => {
                out.push_str(&format!("{} items\n", fields.len()));
            }
            (ChannelLocale::En, None) => {
                out.push_str(&format!("Question ({} items)\n", fields.len()));
            }
        }
        out.push_str(text.trim());
        if let Some(detail) = detail {
            match locale {
                ChannelLocale::Zh => out.push_str(&format!("\n说明：{detail}")),
                ChannelLocale::En => out.push_str(&format!("\nDetail: {detail}")),
            }
        }
        out.push('\n');
        for (field_index, field) in fields.iter().enumerate() {
            let label = field.label.trim();
            let kind_note = match (&field.kind, locale) {
                (neha::record::QuestionFieldKind::Choice { .. }, ChannelLocale::Zh) => "（单选）",
                (neha::record::QuestionFieldKind::Choice { .. }, ChannelLocale::En) => {
                    " (choose one)"
                }
                (neha::record::QuestionFieldKind::MultiChoice { .. }, ChannelLocale::Zh) => {
                    "（可多选）"
                }
                (neha::record::QuestionFieldKind::MultiChoice { .. }, ChannelLocale::En) => {
                    " (multi-select)"
                }
                _ => "",
            };
            out.push_str(&format!("{}. {label}{kind_note}\n", field_index + 1));
            match &field.kind {
                neha::record::QuestionFieldKind::Choice { options }
                | neha::record::QuestionFieldKind::MultiChoice { options } => {
                    for (option_index, option) in options.iter().enumerate() {
                        out.push_str(&format!("   {}. {}\n", option_index + 1, option.trim()));
                    }
                }
                neha::record::QuestionFieldKind::Text { placeholder } => {
                    match (
                        placeholder
                            .as_deref()
                            .map(str::trim)
                            .filter(|hint| !hint.is_empty()),
                        locale,
                    ) {
                        (Some(hint), ChannelLocale::Zh) => {
                            out.push_str(&format!("   提示：{hint}\n"));
                        }
                        (Some(hint), ChannelLocale::En) => {
                            out.push_str(&format!("   Hint: {hint}\n"));
                        }
                        (None, ChannelLocale::Zh) => out.push_str("   直接填写文字\n"),
                        (None, ChannelLocale::En) => out.push_str("   Write your answer\n"),
                    }
                }
                neha::record::QuestionFieldKind::Boolean {
                    yes_label,
                    no_label,
                } => {
                    let (default_yes, default_no) = match locale {
                        ChannelLocale::Zh => ("是", "否"),
                        ChannelLocale::En => ("Yes", "No"),
                    };
                    let yes = yes_label
                        .as_deref()
                        .map(str::trim)
                        .filter(|label| !label.is_empty())
                        .unwrap_or(default_yes);
                    let no = no_label
                        .as_deref()
                        .map(str::trim)
                        .filter(|label| !label.is_empty())
                        .unwrap_or(default_no);
                    out.push_str(&format!("   {yes} / {no}\n"));
                }
            }
        }
        match (locale, tag) {
            (ChannelLocale::Zh, Some(tag)) => out.push_str(&format!(
                "可只回答其中几项，直接用自然语言回复即可（回答后带编号 {tag}）；/skip {tag} 跳过。"
            )),
            (ChannelLocale::Zh, None) => {
                out.push_str("可只回答其中几项，直接用自然语言回复即可；/skip 跳过。")
            }
            (ChannelLocale::En, Some(tag)) => out.push_str(&format!(
                "You can answer just the fields you like in plain language (include {tag}), or \
                 /skip {tag} to skip."
            )),
            (ChannelLocale::En, None) => {
                out.push_str("You can answer just the fields you like in plain language, or /skip.")
            }
        }
        return out;
    }
    if options.is_empty() {
        if tag.is_none() {
            match locale {
                ChannelLocale::Zh => out.push_str("提问\n"),
                ChannelLocale::En => out.push_str("Question\n"),
            }
        }
        out.push_str(text.trim());
        if let Some(detail) = detail {
            match locale {
                ChannelLocale::Zh => out.push_str(&format!("\n说明：{detail}")),
                ChannelLocale::En => out.push_str(&format!("\nDetail: {detail}")),
            }
        }
        match (locale, tag) {
            (ChannelLocale::Zh, Some(tag)) => {
                out.push_str(&format!("\n回复回答内容 {tag}；/skip {tag} 跳过。"))
            }
            (ChannelLocale::Zh, None) => out.push_str("\n回复文字；/skip 跳过。"),
            (ChannelLocale::En, Some(tag)) => {
                out.push_str(&format!("\nReply <answer> {tag}, or /skip {tag} to skip."))
            }
            (ChannelLocale::En, None) => out.push_str("\nReply with text, or /skip."),
        }
        return out;
    }
    if multi {
        match (locale, tag) {
            (ChannelLocale::Zh, Some(_)) => {
                out.push_str(&format!("{} 个选项，可多选\n", options.len()));
            }
            (ChannelLocale::Zh, None) => {
                out.push_str(&format!("提问（可多选，{} 个选项）\n", options.len()));
            }
            (ChannelLocale::En, Some(_)) => {
                out.push_str(&format!("{} options, multi-select\n", options.len()));
            }
            (ChannelLocale::En, None) => {
                out.push_str(&format!(
                    "Question (multi-select, {} options)\n",
                    options.len()
                ));
            }
        }
    } else if tag.is_none() {
        match locale {
            ChannelLocale::Zh => out.push_str(&format!("提问（{} 个选项）\n", options.len())),
            ChannelLocale::En => out.push_str(&format!("Question ({} options)\n", options.len())),
        }
    } else {
        match locale {
            ChannelLocale::Zh => out.push_str(&format!("{} 个选项\n", options.len())),
            ChannelLocale::En => out.push_str(&format!("{} options\n", options.len())),
        }
    }
    out.push_str(text.trim());
    if let Some(detail) = detail {
        match locale {
            ChannelLocale::Zh => out.push_str(&format!("\n说明：{detail}")),
            ChannelLocale::En => out.push_str(&format!("\nDetail: {detail}")),
        }
    }
    out.push('\n');
    for (index, option) in options.iter().enumerate() {
        out.push_str(&format!("{}. {option}\n", index + 1));
    }
    match (locale, tag, multi) {
        (ChannelLocale::Zh, Some(tag), false) => {
            out.push_str(&format!("回复编号或回答内容 {tag}；/skip {tag} 跳过。"))
        }
        (ChannelLocale::Zh, None, false) => out.push_str("回复编号或文字；/skip 跳过。"),
        (ChannelLocale::Zh, Some(tag), true) => out.push_str(&format!(
            "回复编号或文字，可多选（回答内容后带编号 {tag}）；/skip {tag} 跳过。"
        )),
        (ChannelLocale::Zh, None, true) => out.push_str("回复编号或文字，可多选；/skip 跳过。"),
        (ChannelLocale::En, Some(tag), false) => out.push_str(&format!(
            "Reply <number or text> {tag}, or /skip {tag} to skip."
        )),
        (ChannelLocale::En, None, false) => {
            out.push_str("Reply with option number or text, or /skip.")
        }
        (ChannelLocale::En, Some(tag), true) => out.push_str(&format!(
            "Reply <numbers or text> {tag} (you can pick more than one), or /skip {tag} to skip."
        )),
        (ChannelLocale::En, None, true) => out
            .push_str("Reply with option numbers or text (you can pick more than one), or /skip."),
    }
    out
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
    /// A credential request (Chat only), carrying its deterministic `#V<8hex>` tag.
    Credential {
        source: String,
        tag: String,
        label: String,
        cross_bot: bool,
    },
    /// A control request (Chat only), carrying its deterministic `#T<8hex>` tag.
    ControlRequest {
        source: String,
        tag: String,
        text: String,
        cross_bot: bool,
    },
    /// A pending Skill draft, carrying its deterministic `#S<8hex>` tag.
    SkillSave {
        source: String,
        tag: String,
        title: String,
        scripts: usize,
        updated: bool,
        cross_bot: bool,
    },
}

#[cfg(test)]
pub(crate) fn batch_waiting_text(cards: &[BatchCard]) -> String {
    batch_waiting_text_for(cards, ChannelLocale::Zh)
}

/// Renders several blocking cards that arrived in one connection's four-second
/// window as one plain-text message in `locale`, attaching `#A`/`#Q`/`#V`/`#T`
/// tags so no card ever hits a bare-reply deadlock.
pub(crate) fn batch_waiting_text_for(cards: &[BatchCard], locale: ChannelLocale) -> String {
    let total = cards.len();
    let cards = &cards[..total.min(MAX_MERGED_WAITING_CARDS)];
    let mut out = match (locale, total > cards.len()) {
        (ChannelLocale::Zh, true) => {
            format!("有 {total} 条待处理请求（先列前 {} 条）：", cards.len())
        }
        (ChannelLocale::Zh, false) => format!("有 {total} 条待处理请求："),
        (ChannelLocale::En, true) => {
            format!("{total} pending requests (showing first {}):", cards.len())
        }
        (ChannelLocale::En, false) => format!("{total} pending requests:"),
    };
    let mut approvals = Vec::new();
    let mut questions = Vec::new();
    let mut credentials = Vec::new();
    let mut takeovers = Vec::new();
    let mut skills = Vec::new();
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
                let mut line = match locale {
                    ChannelLocale::Zh => format!("[{source}] 审批 ({tag})"),
                    ChannelLocale::En => format!("[{source}] Approval ({tag})"),
                };
                if !tool.is_empty() {
                    match locale {
                        ChannelLocale::Zh => line.push_str(&format!(" 工具：{tool}")),
                        ChannelLocale::En => line.push_str(&format!(" Tool: {tool}")),
                    }
                }
                if !summary.is_empty() {
                    match locale {
                        ChannelLocale::Zh => line.push_str(&format!(" 摘要：{summary}")),
                        ChannelLocale::En => line.push_str(&format!(" Summary: {summary}")),
                    }
                }
                if !cautions.is_empty() {
                    let sep = match locale {
                        ChannelLocale::Zh => "、",
                        ChannelLocale::En => ", ",
                    };
                    let labels = cautions
                        .iter()
                        .map(|caution| copy::caution_short(locale, *caution))
                        .collect::<Vec<_>>()
                        .join(sep);
                    match locale {
                        ChannelLocale::Zh => line.push_str(&format!(" 注意：{labels}")),
                        ChannelLocale::En => line.push_str(&format!(" Caution: {labels}")),
                    }
                }
                if *cross_bot {
                    match locale {
                        ChannelLocale::Zh => line.push_str("（来自另一个 Bot，请带编号回复）"),
                        ChannelLocale::En => line.push_str(" (another Bot; include tag)"),
                    }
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
                    match locale {
                        ChannelLocale::Zh => out.push_str(&format!(
                            "[{source}] 提问 ({tag}) 请在 Neha 客户端查看并回答"
                        )),
                        ChannelLocale::En => out.push_str(&format!(
                            "[{source}] Question ({tag}) Open Neha to view and answer"
                        )),
                    }
                } else {
                    let text = short_field(text, BATCH_SUMMARY_LIMIT).unwrap_or_default();
                    match locale {
                        ChannelLocale::Zh => out.push_str(&format!("[{source}] 提问 ({tag})")),
                        ChannelLocale::En => out.push_str(&format!("[{source}] Question ({tag})")),
                    }
                    if !text.is_empty() {
                        out.push_str(&format!(" {text}"));
                    }
                }
            }
            BatchCard::Credential {
                source,
                tag,
                label,
                cross_bot,
            } => {
                credentials.push(tag.clone());
                out.push('\n');
                if *cross_bot {
                    match locale {
                        ChannelLocale::Zh => out.push_str(&format!(
                            "[{source}] 凭证请求 ({tag}) 请在 Neha 客户端查看并填写"
                        )),
                        ChannelLocale::En => out.push_str(&format!(
                            "[{source}] Credential ({tag}) Open Neha to enter securely"
                        )),
                    }
                } else {
                    let label = short_field(label, BATCH_SUMMARY_LIMIT).unwrap_or_default();
                    match locale {
                        ChannelLocale::Zh => out.push_str(&format!("[{source}] 凭证请求 ({tag})")),
                        ChannelLocale::En => {
                            out.push_str(&format!("[{source}] Credential ({tag})"))
                        }
                    }
                    if !label.is_empty() {
                        match locale {
                            ChannelLocale::Zh => out.push_str(&format!("：{label}")),
                            ChannelLocale::En => out.push_str(&format!(": {label}")),
                        }
                    }
                }
            }
            BatchCard::ControlRequest {
                source,
                tag,
                text,
                cross_bot,
            } => {
                takeovers.push(tag.clone());
                out.push('\n');
                if *cross_bot {
                    match locale {
                        ChannelLocale::Zh => out.push_str(&format!(
                            "[{source}] 控制请求 ({tag}) 请在 Neha 客户端查看并处理"
                        )),
                        ChannelLocale::En => out.push_str(&format!(
                            "[{source}] Control request ({tag}) Open Neha to take control"
                        )),
                    }
                } else {
                    let text = short_field(text, BATCH_SUMMARY_LIMIT).unwrap_or_default();
                    match locale {
                        ChannelLocale::Zh => out.push_str(&format!("[{source}] 控制请求 ({tag})")),
                        ChannelLocale::En => {
                            out.push_str(&format!("[{source}] Control request ({tag})"))
                        }
                    }
                    if !text.is_empty() {
                        match locale {
                            ChannelLocale::Zh => out.push_str(&format!("：{text}")),
                            ChannelLocale::En => out.push_str(&format!(": {text}")),
                        }
                    }
                }
            }
            BatchCard::SkillSave {
                source,
                tag,
                title,
                scripts,
                updated,
                cross_bot,
            } => {
                skills.push(tag.clone());
                out.push('\n');
                let title = short_field(title, BATCH_SUMMARY_LIMIT).unwrap_or_default();
                match locale {
                    ChannelLocale::Zh => {
                        out.push_str(&format!("[{source}] 待确认技能 ({tag})"));
                    }
                    ChannelLocale::En => {
                        out.push_str(&format!("[{source}] Skill ({tag})"));
                    }
                }
                if !title.is_empty() {
                    out.push_str(&format!(" {title}"));
                }
                if *updated {
                    match locale {
                        ChannelLocale::Zh => out.push_str("（更新已有技能）"),
                        ChannelLocale::En => out.push_str(" (update)"),
                    }
                }
                if *scripts > 0 {
                    match locale {
                        ChannelLocale::Zh => out.push_str(&format!(" 含 {scripts} 个脚本")),
                        ChannelLocale::En => out.push_str(&format!(" {scripts} script(s)")),
                    }
                }
                if *cross_bot {
                    match locale {
                        ChannelLocale::Zh => out.push_str("（来自另一个 Bot，请带编号回复）"),
                        ChannelLocale::En => out.push_str(" (another Bot; include tag)"),
                    }
                }
            }
        }
    }
    let mut guide = Vec::new();
    for tag in approvals {
        match locale {
            ChannelLocale::Zh => guide.push(format!("审批：1 {tag} 允许一次，0 {tag} 拒绝")),
            ChannelLocale::En => guide.push(format!("Approval: 1 {tag} allow once, 0 {tag} deny")),
        }
    }
    for tag in questions {
        match locale {
            ChannelLocale::Zh => guide.push(format!("提问：回答内容 {tag}，或 /skip {tag} 跳过")),
            ChannelLocale::En => {
                guide.push(format!("Question: <answer> {tag}, or /skip {tag} to skip"))
            }
        }
    }
    for tag in credentials {
        match locale {
            ChannelLocale::Zh => {
                guide.push(format!("凭证：请打开 Neha 客户端填写；回复 0 {tag} 拒绝"))
            }
            ChannelLocale::En => guide.push(format!(
                "Credential: enter in Neha, or reply 0 {tag} to decline"
            )),
        }
    }
    for tag in takeovers {
        match locale {
            ChannelLocale::Zh => guide.push(format!("控制屏幕：回复 0 {tag} 暂不")),
            ChannelLocale::En => guide.push(format!("Control request: reply 0 {tag} to decline")),
        }
    }
    for tag in skills {
        match locale {
            ChannelLocale::Zh => guide.push(format!("技能：回复 1 {tag} 保存，0 {tag} 取消")),
            ChannelLocale::En => {
                guide.push(format!("Skill: reply 1 {tag} to save, 0 {tag} to dismiss"))
            }
        }
    }
    if !guide.is_empty() {
        match locale {
            ChannelLocale::Zh => out.push_str("\n回复指引："),
            ChannelLocale::En => out.push_str("\nHow to reply:"),
        }
        for line in guide {
            out.push('\n');
            out.push_str(&line);
        }
    }
    if total > cards.len() {
        match locale {
            ChannelLocale::Zh => out.push_str(&format!(
                "\n另有 {} 项待处理，请发送 /status 查看。",
                total - cards.len()
            )),
            ChannelLocale::En => out.push_str(&format!(
                "\n{} more pending; send /status to view all.",
                total - cards.len()
            )),
        }
    }
    out
}

/// Words the reach of an "always allow" in Chinese (legacy test helper).
#[cfg(test)]
pub(crate) fn scope_text(scope: &neha::record::ApprovalScope) -> String {
    copy::scope_text(ChannelLocale::Zh, scope)
}

/// Words one approval caution in Chinese (legacy test helper).
#[cfg(test)]
pub(super) fn caution_text(caution: Caution) -> &'static str {
    copy::caution_text(ChannelLocale::Zh, caution)
}

/// Returns the structured lasting scope one Approval offers, when it may offer one.
pub(crate) fn lasting_scope_display_for(
    data: &ApprovalRequested,
) -> Option<neha::record::ApprovalScope> {
    lasting_scope_display_parts(
        data.reason,
        &data.tool,
        &data.arguments,
        data.lasting_scope.as_ref(),
        data.lasting_scope_display.as_ref(),
        data.path_style,
    )
}

/// Returns the structured lasting scope one pending Approval view offers.
pub(crate) fn lasting_scope_display_for_view(
    view: &neha_record::state::ApprovalView,
) -> Option<neha::record::ApprovalScope> {
    lasting_scope_display_parts(
        view.reason,
        &view.tool,
        &view.arguments,
        view.lasting_scope.as_ref(),
        view.lasting_scope_display.as_ref(),
        view.path_style,
    )
}

fn lasting_scope_display_parts(
    reason: ApprovalReason,
    tool: &str,
    arguments: &serde_json::Value,
    lasting_scope: Option<&neha::record::ApprovalScope>,
    lasting_scope_display: Option<&neha::record::ApprovalScope>,
    path_style: Option<neha::folder::PathStyle>,
) -> Option<neha::record::ApprovalScope> {
    lasting_scope?;
    let display = lasting_scope_display?;
    path_style?;
    if reason == ApprovalReason::SpaceManagement {
        let offers = neha_loop::tools::space_management_call(tool, arguments)
            .ok()
            .and_then(|call| neha_loop::tools::space_management_lasting_scope(&call))
            .is_some();
        if !offers {
            return None;
        }
    }
    Some(display.clone())
}

/// Summarises an outgoing draft for a plain-text channel card.
pub(crate) fn outgoing_draft_text_for(
    draft: &neha::record::OutgoingDraft,
    locale: ChannelLocale,
) -> String {
    copy::outgoing_draft_text(locale, draft)
}

/// Truncates one approval summary to the length a channel card carries.
pub(crate) fn truncate_summary(summary: &str) -> String {
    summary.chars().take(SUMMARY_TEXT_LIMIT).collect()
}

#[cfg(test)]
pub(crate) fn truncate_error(error: &str) -> String {
    truncate_error_for(error, ChannelLocale::Zh)
}

/// Truncates one failure text to the length a channel message carries.
#[cfg(test)]
pub(crate) fn truncate_error_for(error: &str, locale: ChannelLocale) -> String {
    if error.trim().is_empty() {
        return copy::unknown_reason(locale).to_owned();
    }
    error.chars().take(copy::ERROR_TEXT_LIMIT).collect()
}
