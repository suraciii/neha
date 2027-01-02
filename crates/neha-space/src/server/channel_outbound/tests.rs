use super::delivery::*;
use super::keepalive::*;
use super::media::*;
use super::run_result::finished_run;
use super::run_result::*;
use super::terminal::*;
use super::waiting::*;
use super::*;
use neha::clock::Clock as _;
use neha::record::{ApprovalScope, BoardOpen, GroupOpen, PluginsTab, SettingsSection};
use neha_record::state::{
    BoardView, ChatView, ColdAccess as _, ColdSnapshot, GroupView, ReplayState, State,
};

fn smart() -> DeliveryInput {
    DeliveryInput {
        origin: false,
        kind: DeliveryKind::Result {
            long_run: true,
            automation: false,
        },
        suppressed: false,
        muted: false,
        mode: SyncMode::Smart,
        window_open: true,
        active: true,
    }
}

fn short_result(automation: bool) -> DeliveryInput {
    DeliveryInput {
        kind: DeliveryKind::Result {
            long_run: false,
            automation,
        },
        ..smart()
    }
}

#[test]
fn the_delivery_matrix_answers_every_row() {
    // A channel-started Run always answers, even against every
    // suppression at once.
    assert_eq!(
        delivery_decision(DeliveryInput {
            origin: true,
            ..smart()
        }),
        Delivery::Origin
    );
    assert_eq!(
        delivery_decision(DeliveryInput {
            origin: true,
            suppressed: true,
            muted: true,
            mode: SyncMode::WechatOnly,
            window_open: false,
            active: false,
            ..smart()
        }),
        Delivery::Origin
    );
    // A short desktop result never reaches the phone.
    assert_eq!(delivery_decision(short_result(false)), Delivery::Skip);
    // A long one does, while every precondition holds.
    assert_eq!(delivery_decision(smart()), Delivery::Proactive);
    // Each precondition alone skips it.
    assert_eq!(
        delivery_decision(DeliveryInput {
            suppressed: true,
            ..smart()
        }),
        Delivery::Skip
    );
    assert_eq!(
        delivery_decision(DeliveryInput {
            muted: true,
            ..smart()
        }),
        Delivery::Skip
    );
    assert_eq!(
        delivery_decision(DeliveryInput {
            mode: SyncMode::WechatOnly,
            ..smart()
        }),
        Delivery::Skip
    );
    assert_eq!(
        delivery_decision(DeliveryInput {
            window_open: false,
            ..smart()
        }),
        Delivery::Skip
    );
    assert_eq!(
        delivery_decision(DeliveryInput {
            active: false,
            ..smart()
        }),
        Delivery::Skip
    );
    // A waiting card reaches the phone without the two-minute rule.
    assert_eq!(
        delivery_decision(DeliveryInput {
            kind: DeliveryKind::Waiting,
            ..smart()
        }),
        Delivery::Proactive
    );
    assert_eq!(
        delivery_decision(DeliveryInput {
            kind: DeliveryKind::Waiting,
            mode: SyncMode::WechatOnly,
            ..smart()
        }),
        Delivery::Skip
    );
}

#[test]
fn a_short_automation_result_reaches_the_phone() {
    // Automation may finish in seconds; the User was not at the desk,
    // so it is pushed without the two-minute rule.
    assert_eq!(delivery_decision(short_result(true)), Delivery::Proactive);
    // The other smart rules still decide it.
    for input in [
        DeliveryInput {
            suppressed: true,
            ..short_result(true)
        },
        DeliveryInput {
            muted: true,
            ..short_result(true)
        },
        DeliveryInput {
            window_open: false,
            ..short_result(true)
        },
        DeliveryInput {
            active: false,
            ..short_result(true)
        },
        DeliveryInput {
            mode: SyncMode::WechatOnly,
            ..short_result(true)
        },
    ] {
        assert_eq!(delivery_decision(input), Delivery::Skip);
    }
}

#[test]
fn a_proactive_notice_only_uses_a_connection_bound_to_its_bot() {
    let acting = Id::new();
    let origin = Id::new();
    let bot = Id::new();
    let other = Id::new();
    // A Run this channel started answers through its origin connection,
    // even after the target Bot changed.
    assert_eq!(
        reply_connection_id(Some(origin), Some((acting, Some(bot))), bot),
        Some(origin)
    );
    assert_eq!(
        reply_connection_id(Some(origin), Some((acting, Some(other))), bot),
        Some(origin)
    );
    // A Run it did not start needs a connection that targets its Bot.
    assert_eq!(
        reply_connection_id(None, Some((acting, Some(bot))), bot),
        Some(acting)
    );
    assert_eq!(
        reply_connection_id(None, Some((acting, Some(other))), bot),
        None
    );
    assert_eq!(reply_connection_id(None, Some((acting, None)), bot), None);
    assert_eq!(reply_connection_id(None, None, bot), None);
}

#[test]
fn a_cross_bot_reply_is_prefixed_with_the_bots_name() {
    assert_eq!(cross_bot_prefix(Some("Ada")), "[Ada] ");
    assert_eq!(cross_bot_prefix(None), "[Bot] ");
}

#[test]
fn typing_follows_a_running_run_that_came_from_the_channel() {
    let connection = Id::new();
    assert_eq!(
        typing_due(RunStatus::Running, Some(connection)),
        Some(connection)
    );
    assert_eq!(typing_due(RunStatus::Running, None), None);
    assert_eq!(typing_due(RunStatus::Queued, Some(connection)), None);
    assert_eq!(typing_due(RunStatus::Waiting, Some(connection)), None);
    assert_eq!(typing_due(RunStatus::Succeeded, Some(connection)), None);
    assert_eq!(typing_due(RunStatus::Failed, Some(connection)), None);
}

fn approval_card(lasting_scope: Option<&str>, pending: usize) -> WaitingCard {
    WaitingCard::Approval {
        source: "Ada".to_owned(),
        tag: "#A2".to_owned(),
        tool: "shell".to_owned(),
        summary: "run git status".to_owned(),
        cwd: Some("/work/neha".to_owned()),
        cautions: vec![Caution::NotUndoable],
        lasting_scope: lasting_scope.map(str::to_owned),
        pending,
        single: pending == 1,
        cross_bot: false,
        shared: false,
    }
}

#[test]
fn a_cross_bot_or_mixed_approval_never_invites_a_bare_number() {
    let mut cross = approval_card(Some("以“git”开头的 shell 命令"), 1);
    if let WaitingCard::Approval {
        single, cross_bot, ..
    } = &mut cross
    {
        *single = false;
        *cross_bot = true;
    }
    let text = waiting_text(&cross);
    assert!(text.contains("另一个 Bot"));
    assert!(text.contains("1 #A2"));
    assert!(!text.contains("一次性允许全部"));
    assert!(!text.contains("\n回复 1 允许一次、2"));

    let mut mixed = approval_card(Some("以“git”开头的 shell 命令"), 1);
    if let WaitingCard::Approval { single, .. } = &mut mixed {
        *single = false;
    }
    let text = waiting_text(&mixed);
    assert!(text.contains("其它待处理事项"));
    assert!(text.contains("1 #A2"));
    assert!(!text.contains("\n回复 1 允许一次、2"));
}

#[test]
fn an_approval_card_shows_its_fields_and_the_right_answers() {
    let text = waiting_text(&approval_card(Some("以“git”开头的 shell 命令"), 1));
    assert!(text.contains("[Ada] 审批请求 (#A2)"));
    assert!(text.contains("工具：shell"));
    assert!(text.contains("内容：run git status"));
    assert!(text.contains("运行于 /work/neha"));
    assert!(text.contains("注意：此操作无法撤销"));
    assert!(
        text.contains("回复 1 允许一次、2 总是允许（涵盖：以“git”开头的 shell 命令）、0 拒绝。")
    );

    // An Approval that cannot become a lasting rule never offers option 2.
    let text = waiting_text(&approval_card(None, 1));
    assert!(text.contains("回复 1 允许一次、0 拒绝。"));
    assert!(!text.contains("2 总是允许"));
    assert!(!text.contains("总是允许"));

    // Several cards wait, so the reply names the tag or allows all.
    let text = waiting_text(&approval_card(Some("以“git”开头的 shell 命令"), 2));
    assert!(text.contains("本聊天有 2 条待批操作。"));
    assert!(text.contains("1 #A2 允许一次"));
    assert!(text.contains("2 #A2 总是允许（涵盖：以“git”开头的 shell 命令）"));
    assert!(text.contains("0 #A2 拒绝"));
    assert!(text.contains("全部允许"));
}

#[test]
fn a_summary_stops_at_the_card_limit() {
    let long = "审".repeat(600);
    let truncated = truncate_summary(&long);
    assert_eq!(truncated.chars().count(), SUMMARY_TEXT_LIMIT);
    assert!(long.starts_with(&truncated));
    assert_eq!(truncate_summary("run git status"), "run git status");
}

#[test]
fn a_lasting_scope_is_worded_for_the_user() {
    assert_eq!(
        scope_text(&ApprovalScope::Shell {
            prefix: "git".to_owned()
        }),
        "以“git”开头的 shell 命令"
    );
    assert_eq!(
        scope_text(&ApprovalScope::Files {
            path: "logs".to_owned()
        }),
        "“logs”下的文件"
    );
    assert_eq!(
        scope_text(&ApprovalScope::Root {}),
        "工作目录根目录下的文件"
    );
    assert_eq!(
        scope_text(&ApprovalScope::Script {
            skill: "ops".to_owned(),
            script: "deploy.sh".to_owned()
        }),
        "技能“ops”的脚本“deploy.sh”"
    );
    assert_eq!(
        scope_text(&ApprovalScope::Grant {
            folder: "/work".to_owned()
        }),
        "写入 /work"
    );
    assert_eq!(
        scope_text(&ApprovalScope::Legacy("anything old".to_owned())),
        "anything old"
    );
    // Cautions mirror the client's Chinese copy.
    assert_eq!(caution_text(Caution::NotUndoable), "此操作无法撤销");
    assert_eq!(
        caution_text(Caution::ChangesSecurity),
        "这会更改登录或安全设置"
    );
    assert_eq!(
        caution_text(Caution::SharesData),
        "这会把数据发到这个聊天之外"
    );
}

#[test]
fn waiting_cards_number_every_question_option_and_detail() {
    let question = waiting_text(&WaitingCard::Question {
        source: "Ada".to_owned(),
        tag: None,
        text: "Which one?".to_owned(),
        options: vec!["First".to_owned(), "Second".to_owned()],
        multi: false,
        fields: Vec::new(),
        detail: Some("The deploy target".to_owned()),
    });
    assert!(question.contains("提问（2 个选项）"));
    assert!(question.contains("Which one?"));
    assert!(question.contains("说明：The deploy target"));
    assert!(question.contains("1. First"));
    assert!(question.contains("2. Second"));
    assert!(question.contains("回复编号或文字；/skip 跳过。"));

    let open = waiting_text(&WaitingCard::Question {
        source: "Ada".to_owned(),
        tag: None,
        text: "Say something".to_owned(),
        options: Vec::new(),
        multi: false,
        fields: Vec::new(),
        detail: None,
    });
    assert!(open.contains("提问\nSay something"));
    assert!(open.contains("回复文字；/skip 跳过。"));

    // A Credential card names what is asked for and why.
    assert_eq!(
        waiting_text(&WaitingCard::Credential {
            tag: None,
            label: "GitHub token".to_owned(),
            purpose: "push the release branch".to_owned(),
        }),
        "凭证请求：GitHub token（push the release branch）\n\
         请打开 Neha 客户端安全填写，勿在此直接发送密码或验证码；回复 0 拒绝。"
    );
    assert_eq!(
        waiting_text(&WaitingCard::Credential {
            tag: None,
            label: String::new(),
            purpose: String::new(),
        }),
        "凭证请求\n请打开 Neha 客户端安全填写，勿在此直接发送密码或验证码；回复 0 拒绝。"
    );
    assert_eq!(
        waiting_text_for(
            &WaitingCard::Credential {
                tag: Some("#V1a2b3c4d".to_owned()),
                label: "GitHub token".to_owned(),
                purpose: "push the release branch".to_owned(),
            },
            ChannelLocale::Zh
        ),
        "凭证请求 (#V1a2b3c4d)：GitHub token（push the release branch）\n\
         请打开 Neha 客户端安全填写，勿在此直接发送密码或验证码；回复 0 #V1a2b3c4d 拒绝。"
    );
    assert_eq!(
        waiting_text_for(
            &WaitingCard::Credential {
                tag: Some("#V1a2b3c4d".to_owned()),
                label: "GitHub token".to_owned(),
                purpose: "push the release branch".to_owned(),
            },
            ChannelLocale::En
        ),
        "Credential request (#V1a2b3c4d): GitHub token (push the release branch)\n\
         Enter securely in the Neha client without replying with passwords or codes, or reply 0 #V1a2b3c4d to decline."
    );
    assert_eq!(
        waiting_text(&WaitingCard::ControlRequest {
            tag: None,
            text: "请控制屏幕".to_owned()
        }),
        "请求控制屏幕：请控制屏幕\n回复 0 暂不。"
    );
    assert_eq!(
        waiting_text(&WaitingCard::ControlRequest {
            tag: None,
            text: String::new()
        }),
        "请求控制屏幕：回复 0 暂不。"
    );
}

#[test]
fn channel_outbound_copy_never_uses_the_retired_credential_term() {
    // Escaped so this guard itself stays clean for the repository-wide grep.
    let retired = "\u{51ED}\u{636E}";
    for (name, source) in [
        ("delivery.rs", include_str!("delivery.rs")),
        ("waiting.rs", include_str!("waiting.rs")),
        ("tests.rs", include_str!("tests.rs")),
        ("keepalive.rs", include_str!("keepalive.rs")),
        ("media.rs", include_str!("media.rs")),
        ("outbound.rs", include_str!("outbound.rs")),
        ("run_result.rs", include_str!("run_result.rs")),
        ("terminal.rs", include_str!("terminal.rs")),
        (
            "channel_outbound.rs",
            include_str!("../channel_outbound.rs"),
        ),
        ("channel/copy.rs", include_str!("../../channel/copy.rs")),
        (
            "server/channel_inbound.rs",
            include_str!("../channel_inbound.rs"),
        ),
        (
            "voice_session/conversation.rs",
            include_str!("../voice_session/conversation.rs"),
        ),
    ] {
        assert!(
            !source.contains(retired),
            "{name} uses the retired credential term"
        );
    }
}

#[test]
fn waiting_cards_mark_a_multiple_choice_question_in_both_locales() {
    let card = |tag: Option<&str>, locale: ChannelLocale| {
        waiting_text_for(
            &WaitingCard::Question {
                source: "Launch · ship it".to_owned(),
                tag: tag.map(str::to_owned),
                text: "Which regions?".to_owned(),
                options: vec!["EU".to_owned(), "US".to_owned()],
                multi: true,
                fields: Vec::new(),
                detail: Some("Choose any that fit".to_owned()),
            },
            locale,
        )
    };

    let zh = card(None, ChannelLocale::Zh);
    assert!(zh.contains("提问（可多选，2 个选项）"), "{zh}");
    assert!(zh.contains("Which regions?"), "{zh}");
    assert!(zh.contains("说明：Choose any that fit"), "{zh}");
    assert!(zh.contains("1. EU\n2. US\n"), "{zh}");
    assert!(zh.contains("回复编号或文字，可多选；/skip 跳过。"), "{zh}");

    let en = card(None, ChannelLocale::En);
    assert!(en.contains("Question (multi-select, 2 options)"), "{en}");
    assert!(en.contains("Which regions?"), "{en}");
    assert!(en.contains("Detail: Choose any that fit"), "{en}");
    assert!(en.contains("1. EU\n2. US\n"), "{en}");
    assert!(
        en.contains("you can pick more than one"),
        "the multi-select hint names it: {en}"
    );
    assert!(en.contains("or /skip."), "{en}");

    let tagged = card(Some("#Q1a2b3c4d"), ChannelLocale::Zh);
    assert!(
        tagged.contains("[Launch · ship it] 提问 (#Q1a2b3c4d)\n2 个选项，可多选\n"),
        "{tagged}"
    );
    assert!(
        tagged.contains(
            "回复编号或文字，可多选（回答内容后带编号 #Q1a2b3c4d）；/skip #Q1a2b3c4d 跳过。"
        ),
        "{tagged}"
    );
    let tagged_en = card(Some("#Q1a2b3c4d"), ChannelLocale::En);
    assert!(
        tagged_en.contains("[Launch · ship it] Question (#Q1a2b3c4d)\n2 options, multi-select\n"),
        "{tagged_en}"
    );
    assert!(
        tagged_en.contains("Reply <numbers or text> #Q1a2b3c4d (you can pick more than one), or /skip #Q1a2b3c4d to skip."),
        "{tagged_en}"
    );
}

#[test]
fn waiting_cards_render_a_light_form_field_by_field_in_both_locales() {
    use neha::record::{QuestionField, QuestionFieldKind};

    let fields = vec![
        QuestionField {
            id: "destination".to_owned(),
            label: "Destination".to_owned(),
            kind: QuestionFieldKind::Choice {
                options: vec!["Hangzhou".to_owned(), "Chengdu".to_owned()],
            },
        },
        QuestionField {
            id: "activities".to_owned(),
            label: "Activities".to_owned(),
            kind: QuestionFieldKind::MultiChoice {
                options: vec!["Hike".to_owned(), "Food".to_owned()],
            },
        },
        QuestionField {
            id: "budget".to_owned(),
            label: "Budget".to_owned(),
            kind: QuestionFieldKind::Text {
                placeholder: Some("2000 CNY".to_owned()),
            },
        },
        QuestionField {
            id: "pickup".to_owned(),
            label: "Airport pickup".to_owned(),
            kind: QuestionFieldKind::Boolean {
                yes_label: Some("Need it".to_owned()),
                no_label: None,
            },
        },
    ];
    let card = |tag: Option<&str>, locale: ChannelLocale| {
        waiting_text_for(
            &WaitingCard::Question {
                source: "Ada".to_owned(),
                tag: tag.map(str::to_owned),
                text: "Plan the trip".to_owned(),
                options: Vec::new(),
                multi: false,
                fields: fields.clone(),
                detail: Some("This weekend".to_owned()),
            },
            locale,
        )
    };

    let zh = card(None, ChannelLocale::Zh);
    assert!(
        zh.contains("提问（4 项）\nPlan the trip\n说明：This weekend\n"),
        "{zh}"
    );
    assert!(
        zh.contains("1. Destination（单选）\n   1. Hangzhou\n   2. Chengdu\n"),
        "{zh}"
    );
    assert!(
        zh.contains("2. Activities（可多选）\n   1. Hike\n   2. Food\n"),
        "{zh}"
    );
    assert!(zh.contains("3. Budget\n   提示：2000 CNY\n"), "{zh}");
    assert!(zh.contains("4. Airport pickup\n   Need it / 否\n"), "{zh}");
    assert!(
        zh.contains("可只回答其中几项，直接用自然语言回复即可；/skip 跳过。"),
        "{zh}"
    );

    let en = card(None, ChannelLocale::En);
    assert!(
        en.contains("Question (4 items)\nPlan the trip\nDetail: This weekend\n"),
        "{en}"
    );
    assert!(
        en.contains("1. Destination (choose one)\n   1. Hangzhou\n   2. Chengdu\n"),
        "{en}"
    );
    assert!(
        en.contains("2. Activities (multi-select)\n   1. Hike\n   2. Food\n"),
        "{en}"
    );
    assert!(en.contains("3. Budget\n   Hint: 2000 CNY\n"), "{en}");
    assert!(en.contains("4. Airport pickup\n   Need it / No\n"), "{en}");
    assert!(
        en.contains("You can answer just the fields you like in plain language, or /skip."),
        "{en}"
    );

    let tagged = card(Some("#Q1a2b3c4d"), ChannelLocale::Zh);
    assert!(
        tagged.contains("[Ada] 提问 (#Q1a2b3c4d)\n4 项\nPlan the trip\n"),
        "{tagged}"
    );
    assert!(
        tagged.contains(
            "可只回答其中几项，直接用自然语言回复即可（回答后带编号 #Q1a2b3c4d）；/skip #Q1a2b3c4d 跳过。"
        ),
        "{tagged}"
    );
    let tagged_en = card(Some("#Q1a2b3c4d"), ChannelLocale::En);
    assert!(
        tagged_en.contains("[Ada] Question (#Q1a2b3c4d)\n4 items\nPlan the trip\n"),
        "{tagged_en}"
    );
    assert!(
        tagged_en.contains("(include #Q1a2b3c4d), or /skip #Q1a2b3c4d to skip."),
        "{tagged_en}"
    );

    // Default labels and an absent hint stay readable.
    let minimal = vec![
        QuestionField {
            id: "pickup".to_owned(),
            label: "Airport pickup".to_owned(),
            kind: QuestionFieldKind::Boolean {
                yes_label: None,
                no_label: None,
            },
        },
        QuestionField {
            id: "notes".to_owned(),
            label: "Notes".to_owned(),
            kind: QuestionFieldKind::Text { placeholder: None },
        },
    ];
    let zh = waiting_text_for(
        &WaitingCard::Question {
            source: "Ada".to_owned(),
            tag: None,
            text: "Quick check".to_owned(),
            options: Vec::new(),
            multi: false,
            fields: minimal.clone(),
            detail: None,
        },
        ChannelLocale::Zh,
    );
    assert!(zh.contains("1. Airport pickup\n   是 / 否\n"), "{zh}");
    assert!(zh.contains("2. Notes\n   直接填写文字\n"), "{zh}");
    let en = waiting_text_for(
        &WaitingCard::Question {
            source: "Ada".to_owned(),
            tag: None,
            text: "Quick check".to_owned(),
            options: Vec::new(),
            multi: false,
            fields: minimal,
            detail: None,
        },
        ChannelLocale::En,
    );
    assert!(en.contains("1. Airport pickup\n   Yes / No\n"), "{en}");
    assert!(en.contains("2. Notes\n   Write your answer\n"), "{en}");
}

#[test]
fn question_inline_rows_keep_buttons_only_for_single_choice_questions() {
    use neha::record::{QuestionField, QuestionFieldKind};

    let question = Id::new();
    let options = vec!["EU".to_owned(), "US".to_owned()];
    let single = question_inline_rows(question, &options, false, &[], ChannelLocale::Zh);
    assert_eq!(single.len(), 3, "two option rows and one skip row");
    assert_eq!(
        single[0][0].callback_data.as_deref(),
        Some(format!("q:{question}:0").as_str())
    );
    assert_eq!(
        single[1][0].callback_data.as_deref(),
        Some(format!("q:{question}:1").as_str())
    );
    assert_eq!(
        single[2][0].callback_data.as_deref(),
        Some(format!("q:{question}:s").as_str())
    );

    let open = question_inline_rows(question, &[], false, &[], ChannelLocale::En);
    assert_eq!(open.len(), 1, "an open Question keeps its skip button");
    assert_eq!(
        open[0][0].callback_data.as_deref(),
        Some(format!("q:{question}:s").as_str())
    );

    let multi = question_inline_rows(question, &options, true, &[], ChannelLocale::Zh);
    assert!(
        multi.is_empty(),
        "a multiple-choice Question answers by text and offers no inline buttons"
    );
    let fields = vec![QuestionField {
        id: "destination".to_owned(),
        label: "Destination".to_owned(),
        kind: QuestionFieldKind::Choice {
            options: options.clone(),
        },
    }];
    let form = question_inline_rows(question, &[], false, &fields, ChannelLocale::En);
    assert!(
        form.is_empty(),
        "a light form answers by text and offers no inline buttons"
    );
}

#[test]
fn batch_waiting_text_tags_vault_and_takeover_and_supports_english() {
    let cards = vec![
        BatchCard::Approval {
            source: "Scout".to_owned(),
            tag: "#A1".to_owned(),
            tool: "shell".to_owned(),
            summary: "run build".to_owned(),
            cautions: vec![Caution::NotUndoable],
            cross_bot: false,
        },
        BatchCard::Credential {
            source: "Scout".to_owned(),
            tag: "#V1a2b3c4d".to_owned(),
            label: "API Key".to_owned(),
            cross_bot: false,
        },
        BatchCard::ControlRequest {
            source: "Scout".to_owned(),
            tag: "#Tdeadbeef".to_owned(),
            text: "Solve 2FA".to_owned(),
            cross_bot: false,
        },
    ];
    let zh = batch_waiting_text_for(&cards, ChannelLocale::Zh);
    assert!(
        zh.contains("#V1a2b3c4d") && zh.contains("0 #V1a2b3c4d"),
        "{zh}"
    );
    assert!(
        zh.contains("[Scout] 凭证请求 (#V1a2b3c4d)：API Key"),
        "{zh}"
    );
    assert!(
        zh.contains("凭证：请打开 Neha 客户端填写；回复 0 #V1a2b3c4d 拒绝"),
        "{zh}"
    );
    assert!(
        zh.contains("#Tdeadbeef") && zh.contains("0 #Tdeadbeef"),
        "{zh}"
    );

    let en = batch_waiting_text_for(&cards, ChannelLocale::En);
    assert!(en.contains("3 pending requests:"), "{en}");
    assert!(
        en.contains("[Scout] Credential (#V1a2b3c4d): API Key"),
        "{en}"
    );
    assert!(en.contains("0 #V1a2b3c4d to decline"), "{en}");
    assert!(
        en.contains("Credential: enter in Neha, or reply 0 #V1a2b3c4d to decline"),
        "{en}"
    );
    assert!(en.contains("0 #Tdeadbeef to decline"), "{en}");

    let cross_zh = batch_waiting_text_for(
        &[BatchCard::Credential {
            source: "Scout".to_owned(),
            tag: "#Vdeadbeef".to_owned(),
            label: "API Key".to_owned(),
            cross_bot: true,
        }],
        ChannelLocale::Zh,
    );
    assert!(
        cross_zh.contains("[Scout] 凭证请求 (#Vdeadbeef) 请在 Neha 客户端查看并填写"),
        "{cross_zh}"
    );
    assert!(
        cross_zh.contains("凭证：请打开 Neha 客户端填写；回复 0 #Vdeadbeef 拒绝"),
        "{cross_zh}"
    );
    let cross_en = batch_waiting_text_for(
        &[BatchCard::Credential {
            source: "Scout".to_owned(),
            tag: "#Vdeadbeef".to_owned(),
            label: "API Key".to_owned(),
            cross_bot: true,
        }],
        ChannelLocale::En,
    );
    assert!(
        cross_en.contains("[Scout] Credential (#Vdeadbeef) Open Neha to enter securely"),
        "{cross_en}"
    );
}

#[test]
fn run_card_scan_captures_unattached_app_card_and_intermediate_files() {
    let run_id = Id::new();
    let bot = Id::new();
    let user = Id::new();
    let chat = Id::new();
    let file_a = Id::new();
    let file_b = Id::new();
    let app_file = Id::new();

    let intermediate = MessageView {
        task_status: None,
        id: Id::new(),
        chat,
        author: Author::Bot(bot),
        acting: Some(user),
        text: "attached report".to_owned(),
        file: Some(file_a),
        files: vec![file_a, file_b],
        card: None,
        app_context: Vec::new(),
        at: Timestamp::UNIX_EPOCH,
        seq: Seq::from_i64(2).unwrap(),
        run: Some(run_id),
        runs: Vec::new(),
        mentions: Vec::new(),
        all_bots: false,
        reply_to: None,
        thread_id: None,
        handoff: None,
        compacted: None,
        compacted_summary: None,
        run_summary: None,
        automation: None,
        source_channel: None,
    };
    let app_card_msg = MessageView {
        task_status: None,
        id: Id::new(),
        chat,
        author: Author::Bot(bot),
        acting: Some(user),
        text: "Budget Planner".to_owned(),
        file: None,
        files: Vec::new(),
        card: Some(neha::record::CardData {
            kind: APP_CARD_KIND.to_owned(),
            file: Some(app_file),
            input: None,
            result: None,
            csp: None,
            server: None,
            permissions: None,
            question: None,
        }),
        app_context: Vec::new(),
        at: Timestamp::UNIX_EPOCH,
        seq: Seq::from_i64(3).unwrap(),
        // MCP App Cards are written with run: None!
        run: None,
        runs: Vec::new(),
        mentions: Vec::new(),
        all_bots: false,
        reply_to: None,
        thread_id: None,
        handoff: None,
        compacted: None,
        compacted_summary: None,
        run_summary: None,
        automation: None,
        source_channel: None,
    };

    let mut scan = media::RunCardScan::default();
    scan.observe_for_run(&intermediate, run_id, Some(bot), Some(user));
    scan.observe_for_run(&app_card_msg, run_id, Some(bot), Some(user));
    assert_eq!(scan.files.len(), 2);
    assert_eq!(scan.app_cards.len(), 1);
    assert_eq!(scan.app_cards[0].1.title, "Budget Planner");

    let composed_en = run_result::compose_finished_reply_text_for(
        Some("Done"),
        &[],
        &[scan.app_cards[0].1.clone()],
        Some("https://neha.example"),
        ChannelLocale::En,
    );
    assert!(
        composed_en.contains("Interactive app card: Budget Planner"),
        "{composed_en}"
    );
    assert!(
        composed_en.contains("https://neha.example"),
        "{composed_en}"
    );
}

#[test]
fn keepalive_has_work_includes_active_watchers() {
    let mut state = neha_record::state::State::default();
    let user = Id::new();
    let work_id = Id::new();
    let watch = neha_record::state::AutomationView {
        work: work_id,
        bot: Id::new(),
        conversation: Id::new(),
        creator: user,
        name: "PR Watcher".to_owned(),
        trigger: AutomationTrigger::Watch(neha::record::AutomationWatch {
            command: "gh pr list".to_owned(),
            every_seconds: 300,
        }),
        prompt: "Watch PRs".to_owned(),
        prompt_author: Some(user),
        time_zone: "UTC".to_owned(),
        paused: false,
        done: false,
        next_due: None,
        failures: 0,
        seq: Seq::from_i64(1).unwrap(),
        trigger_generation: 1,
        last_failed_run: None,
        fingerprint: None,
        can_manage: None,
        workday_calendar_known: None,
        webhook_secret_configured: false,
        webhook_queued_count: 0,
    };
    state.automation.insert(work_id, watch);
    assert!(keepalive::keepalive_has_work(&state, user, 1_000_000));
    state.automation.get_mut(&work_id).unwrap().paused = true;
    assert!(!keepalive::keepalive_has_work(&state, user, 1_000_000));
}

#[test]
fn only_an_https_public_origin_reaches_the_phone() {
    assert_eq!(
        phone_origin("https://neha.example.com"),
        Some("https://neha.example.com".to_owned())
    );
    assert_eq!(phone_origin("http://neha.example.com"), None);
    assert_eq!(phone_origin("https://localhost"), None);
    assert_eq!(phone_origin("https://localhost:8443"), None);
    assert_eq!(phone_origin("https://space.localhost"), None);
    assert_eq!(phone_origin("https://127.0.0.1"), None);
    assert_eq!(phone_origin("https://127.0.1.1:8443"), None);
    assert_eq!(phone_origin("https://[::1]"), None);
    assert_eq!(phone_origin("https://[::1]:8443"), None);
    assert_eq!(phone_origin("https://[::ffff:127.0.0.1]:8443"), None);
    assert_eq!(phone_origin("https://user@neha.example.com"), None);
    assert_eq!(
        phone_origin("https://neha.example.com/path"),
        Some("https://neha.example.com/path".to_owned())
    );
    assert_eq!(
        phone_origin("https://[2001:db8::1]:8443"),
        Some("https://[2001:db8::1]:8443".to_owned())
    );
}

#[test]
fn control_request_wait_pending_ignores_answered_or_control_waits() {
    use neha::record::ControlAnswer;
    use neha_record::state::RunWaitView;

    let answered = RunWaitView {
        reason: RunWaitReason::ControlRequest,
        request: Some(Id::new()),
        text: Some("help".to_owned()),
        answer: Some(ControlAnswer::NotNow),
        computer: None,
    };
    let control = RunWaitView {
        reason: RunWaitReason::ControlRequest,
        request: None,
        text: None,
        answer: None,
        computer: None,
    };
    let pending = RunWaitView {
        reason: RunWaitReason::ControlRequest,
        request: Some(Id::new()),
        text: Some("help".to_owned()),
        answer: None,
        computer: None,
    };
    assert!(!control_request_wait_pending(&answered));
    assert!(!control_request_wait_pending(&control));
    assert!(control_request_wait_pending(&pending));
}

#[test]
fn a_failure_text_stops_at_the_channel_limit() {
    assert_eq!(truncate_error("backend exploded"), "backend exploded");
    assert_eq!(truncate_error("   "), "未知原因");
    let long = "错".repeat(600);
    let truncated = truncate_error(&long);
    assert_eq!(truncated.chars().count(), copy::ERROR_TEXT_LIMIT);
    assert!(long.starts_with(&truncated));
}

#[test]
fn channel_outbound_localizes_truncated_and_empty_reply_in_zh_and_en() {
    let cases = [
        (
            Some("truncated"),
            "I could not answer: the Provider cut the reply at its output limit",
        ),
        (Some("empty_reply"), "The Model returned an empty reply."),
        (
            Some("rate_limited"),
            "the Provider rate-limited the call (HTTP 429): slow down",
        ),
        (Some("quota_exceeded"), "the monthly quota is used up"),
        (
            Some("context_too_long"),
            "the request is larger than the Model's context",
        ),
    ];
    for (code, raw) in cases {
        for locale in [ChannelLocale::Zh, ChannelLocale::En] {
            let text = copy::localized_run_failure(locale, code, raw);
            assert!(
                !text.contains("I could not answer:"),
                "the raw English failure must not leak: {text}"
            );
            assert!(
                !text.contains("The Model returned an empty reply"),
                "the raw empty-reply sentence must not leak: {text}"
            );
            assert!(
                text.starts_with(match locale {
                    ChannelLocale::Zh => "运行失败：",
                    ChannelLocale::En => "Run failed: ",
                }),
                "failure prefix stays localized: {text}"
            );
        }
    }
    // Plain-text channels have no Continue/Retry buttons or threads: guide the
    // User to reply in words instead of tapping UI controls.
    for locale in [ChannelLocale::Zh, ChannelLocale::En] {
        let truncated = copy::localized_run_failure(
            locale,
            Some("truncated"),
            "I could not answer: the Provider cut the reply at its output limit",
        );
        assert!(
            !truncated.contains("点「接着写」") && !truncated.contains("Tap \"Continue\""),
            "truncated copy must not point at a nonexistent button: {truncated}"
        );
        let empty = copy::localized_run_failure(
            locale,
            Some("empty_reply"),
            "The Model returned an empty reply.",
        );
        assert!(
            !empty.contains("点「重试」") && !empty.contains("Tap \"Retry\""),
            "empty-reply copy must not point at a nonexistent button: {empty}"
        );
        let too_long = copy::localized_run_failure(
            locale,
            Some("context_too_long"),
            "the request is larger than the Model's context",
        );
        assert!(
            !too_long.contains("new thread"),
            "1:1 channel copy must not mention threads: {too_long}"
        );
    }
    assert!(
        copy::localized_run_failure(
            ChannelLocale::Zh,
            Some("truncated"),
            "I could not answer: the Provider cut the reply at its output limit"
        )
        .contains("回复「继续」")
    );
    assert!(
        copy::localized_run_failure(
            ChannelLocale::En,
            Some("truncated"),
            "I could not answer: the Provider cut the reply at its output limit"
        )
        .contains("Reply \"continue\"")
    );
    // Legacy raw error text without an error_code resolves through
    // `legacy_error_code` before calling the localized copy helper.
    let raw = "I could not answer: the Provider cut the reply at its output limit";
    let legacy_code = neha_record::state::runs::legacy_error_code(raw);
    let legacy = copy::localized_run_failure(ChannelLocale::Zh, legacy_code, raw);
    assert!(!legacy.contains("I could not answer:"), "{legacy}");
}

#[test]
fn channel_outbound_localizes_interrupted_runs_in_zh_and_en() {
    let raw = "the Space stopped before the run finished: step 35's shell action never returned and cannot be verified";
    let legacy = neha_record::state::runs::legacy_error_code(raw);
    assert_eq!(legacy, Some("interrupted"));

    let zh = copy::localized_run_failure(ChannelLocale::Zh, Some("interrupted"), raw);
    assert_eq!(
        zh,
        "运行失败：服务刚刚重启，上一步操作的结果无法确认，已暂停。回复「继续」让我检查状态后接着处理。"
    );
    assert!(!zh.contains("the Space stopped before the run finished"));

    let en = copy::localized_run_failure(ChannelLocale::En, Some("interrupted"), raw);
    assert_eq!(
        en,
        "Run failed: The service restarted before the last action could be confirmed, so I paused here. Reply \"continue\" for me to check the state and pick up."
    );
    assert!(!en.contains("the Space stopped before the run finished"));

    let legacy_zh = copy::localized_run_failure(ChannelLocale::Zh, legacy, raw);
    assert_eq!(legacy_zh, zh);
}

#[test]
fn a_media_type_picks_the_channel_kind() {
    assert_eq!(media_kind("image/png"), MediaKind::Image);
    assert_eq!(media_kind("audio/silk"), MediaKind::Voice);
    assert_eq!(media_kind("video/mp4"), MediaKind::Video);
    assert_eq!(media_kind("application/pdf"), MediaKind::File);
    assert_eq!(media_kind("IMAGE/JPEG"), MediaKind::Image);
}

#[test]
fn only_a_private_chat_reaches_the_channel() {
    let owner = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let group = Id::new();
    let board = Id::new();
    let mut state = State::default();
    state.chats.insert(
        chat,
        ChatView {
            id: chat,
            owner,
            bot,
            status: neha_record::state::ChatStatus::Idle,
            active_run: None,
            plan: None,
            waiting: None,
            background: None,
            last_message_preview: None,
            work_plan: None,
            work_plan_summary: None,
        },
    );
    state.groups.insert(
        group,
        GroupView {
            description: None,
            id: group,
            owner,
            name: "Team".to_owned(),
            created: Timestamp::UNIX_EPOCH,
            members: Vec::new(),
            everyone: None,
            status: neha_record::state::ChatStatus::Idle,
            active_runs: Vec::new(),
            deleted_bots: Vec::new(),
            board_id: None,
            archived: false,
            background: None,
            canvas: None,
            canvas_present: None,
            last_message_preview: None,

            has_archived_tasks: None,
        },
    );
    state.boards.insert(
        board,
        BoardView {
            description: None,
            board,
            owner,
            name: "Launch".to_owned(),
            claimants: Vec::new(),
            tags: Vec::new(),
            created: Timestamp::UNIX_EPOCH,
            standalone: true,
            members: Vec::new(),
            everyone: None,
            archived: false,
            canvas: None,
            canvas_present: Some(false),
            deleted_bots: Vec::new(),

            has_archived_tasks: None,
        },
    );
    assert!(private_chat(&state, chat));
    assert!(
        !private_chat(&state, group),
        "a Group never reaches the phone"
    );
    assert!(
        !private_chat(&state, board),
        "a Board never reaches the phone"
    );
    assert!(!private_chat(&state, Id::new()));
}

fn card_approval(shared: bool, lasting_scope: Option<&str>) -> WaitingCard {
    WaitingCard::Approval {
        source: if shared {
            "Launch · ship it".to_owned()
        } else {
            "Ada".to_owned()
        },
        tag: "#A2".to_owned(),
        tool: "shell".to_owned(),
        summary: "run git status".to_owned(),
        cwd: Some("/work/neha".to_owned()),
        cautions: vec![Caution::NotUndoable],
        lasting_scope: lasting_scope.map(str::to_owned),
        pending: 1,
        single: !shared,
        cross_bot: false,
        shared,
    }
}

#[test]
fn a_board_or_group_approval_always_requires_its_tag() {
    let text = waiting_text(&card_approval(true, Some("以“git”开头的 shell 命令")));
    assert!(text.contains("[Launch · ship it] 审批请求 (#A2)"));
    assert!(text.contains("1 #A2 允许一次"));
    assert!(text.contains("0 #A2 拒绝"));
    assert!(!text.contains("本聊天"));
    assert!(!text.contains("总是允许"));
    assert!(!text.contains("全部允许"));
    assert!(!text.contains("回复 1 允许一次"));
}

#[test]
fn a_board_or_group_question_shows_its_deterministic_tag() {
    let text = waiting_text(&WaitingCard::Question {
        source: "Launch · ship it".to_owned(),
        tag: Some("#Q1a2b3c4d".to_owned()),
        text: "Which region?".to_owned(),
        options: vec!["EU".to_owned(), "US".to_owned()],
        multi: false,
        fields: Vec::new(),
        detail: None,
    });
    assert!(text.contains("[Launch · ship it] 提问 (#Q1a2b3c4d)"));
    assert!(text.contains("回复编号或回答内容 #Q1a2b3c4d；/skip #Q1a2b3c4d 跳过。"));
    assert!(!text.contains("提问（2 个选项）"));
}

#[test]
fn a_merged_batch_lists_every_card_and_one_reply_guide() {
    let text = batch_waiting_text(&[
        BatchCard::Approval {
            source: "Launch · ship it".to_owned(),
            tag: "#A1".to_owned(),
            tool: "shell".to_owned(),
            summary: "run git status".to_owned(),
            cautions: vec![Caution::NotUndoable],
            cross_bot: false,
        },
        BatchCard::Question {
            source: "Team · deploy".to_owned(),
            tag: "#Q1a2b3c4d".to_owned(),
            text: "Which region?".to_owned(),
            cross_bot: false,
        },
        BatchCard::Approval {
            source: "Ada".to_owned(),
            tag: "#A9".to_owned(),
            tool: "write_file".to_owned(),
            summary: "x".repeat(200),
            cautions: Vec::new(),
            cross_bot: true,
        },
    ]);
    assert!(text.starts_with("有 3 条待处理请求："));
    assert!(text.contains("[Launch · ship it] 审批 (#A1) 工具：shell 摘要：run git status"));
    assert!(
        text.contains("注意：不可撤销"),
        "a merged approval keeps its cautions"
    );
    assert!(text.contains("[Team · deploy] 提问 (#Q1a2b3c4d) Which region?"));
    assert!(text.contains("[Ada] 审批 (#A9)"));
    // Long summaries are capped in a batch line.
    assert!(text.chars().count() < 700);
    assert!(text.contains("审批：1 #A1 允许一次，0 #A1 拒绝"));
    assert!(text.contains("审批：1 #A9 允许一次，0 #A9 拒绝"));
    assert!(text.contains("提问：回答内容 #Q1a2b3c4d，或 /skip #Q1a2b3c4d 跳过"));
    assert!(!text.contains("全部允许"));
    assert!(!text.contains("本聊天"));
}

#[test]
fn a_large_waiting_burst_stays_one_bounded_message() {
    let cards = (0..20)
        .map(|index| BatchCard::Approval {
            source: format!("Board · Task {index}"),
            tag: format!("#A{}", index + 1),
            tool: "shell".to_owned(),
            summary: "run a command".to_owned(),
            cautions: vec![Caution::NotUndoable],
            cross_bot: false,
        })
        .collect::<Vec<_>>();
    let text = batch_waiting_text(&cards);
    assert!(text.starts_with("有 20 条待处理请求（先列前 8 条）："));
    assert!(text.contains("另有 12 项待处理，请发送 /status 查看。"));
    assert!(text.chars().count() <= TERMINAL_FALLBACK_LIMIT);
    assert!(!text.contains("#A9"));
    assert!(text.contains("#A8"));
}

struct PermissionFixture {
    state: ReplayState,
    owner: Id,
    post: Id,
    read: Id,
    outsider: Id,
    bot: Id,
    board: Id,
    group: Id,
    board_run: Id,
    board_approval: Id,
    group_run: Id,
    group_approval: Id,
    question_run: Id,
    question: Id,
}

fn group_member(
    id: Id,
    role: neha::record::GroupRole,
    bot: bool,
) -> neha_record::state::GroupMemberView {
    neha_record::state::GroupMemberView {
        member: if bot {
            neha::record::GroupMemberRef::Bot { id }
        } else {
            neha::record::GroupMemberRef::User { id }
        },
        added_by: None,
        role,
        subscription: None,
    }
}

fn approval_view(
    approval: Id,
    run: Id,
    chat: Id,
    bot: Id,
    acting: Id,
    summary: &str,
) -> neha_record::state::ApprovalView {
    neha_record::state::ApprovalView {
        approval,
        run,
        bot,
        computer: Id::new(),
        transfer_from: None,
        chat,
        thread: None,
        subagent_title: None,
        acting,
        action: Id::new(),
        index: 0,
        step: 1,
        call: "call-1".to_owned(),
        tool: "shell".to_owned(),
        arguments: serde_json::json!({"command": "ls"}),
        summary: summary.to_owned(),
        reason: ApprovalReason::Rule,
        ambiguous: false,
        rule: None,
        lasting_scope: Some(ApprovalScope::Shell {
            prefix: "git".to_owned(),
        }),
        lasting_scope_display: Some(ApprovalScope::Shell {
            prefix: "git".to_owned(),
        }),
        server: None,
        skill: None,
        script: None,
        script_sha256: None,
        grant_folder: None,
        read_grant_folder: None,
        cwd: Some("/secret/board".to_owned()),
        path_style: Some(neha::folder::PathStyle::Posix),
        ssh_settings: None,
        transfer_from_settings: None,
        ssh_host_key_fingerprint: None,
        mcp_url_plan: None,
        cautions: vec![Caution::NotUndoable],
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
        seq: Seq::from_i64(1).unwrap(),
    }
}

fn permission_fixture() -> PermissionFixture {
    use crate::commands::fixtures::{bot_view, run_view};
    use neha::record::QuestionInput;
    use neha_record::state::{QuestionView, UserView};
    let owner = Id::new();
    let post = Id::new();
    let read = Id::new();
    let outsider = Id::new();
    let bot = Id::new();
    let board = Id::new();
    let group = Id::new();
    let board_run = Id::new();
    let board_approval = Id::new();
    let group_run = Id::new();
    let group_approval = Id::new();
    let question_run = Id::new();
    let question = Id::new();
    let mut state = State::default();
    let mut cold = ColdSnapshot::default();
    for user in [owner, post, read, outsider] {
        state.users.insert(
            user,
            UserView {
                id: user,
                display_name: format!("User {user}"),
                role: neha::role::Role::Member,
                authenticator: false,
            },
        );
    }
    let mut bot_view = bot_view();
    bot_view.id = bot;
    bot_view.owner = owner;
    bot_view.name = "Scout".to_owned();
    state.bots.insert(bot, bot_view);
    let members = vec![
        group_member(post, neha::record::GroupRole::Post, false),
        group_member(read, neha::record::GroupRole::Read, false),
        group_member(bot, neha::record::GroupRole::Post, true),
    ];
    state.boards.insert(
        board,
        BoardView {
            description: None,
            board,
            owner,
            name: "Launch".to_owned(),
            claimants: vec![bot],
            tags: Vec::new(),
            created: Timestamp::UNIX_EPOCH,
            standalone: true,
            members: members.clone(),
            everyone: None,
            archived: false,
            canvas: None,
            canvas_present: Some(false),
            deleted_bots: Vec::new(),

            has_archived_tasks: None,
        },
    );
    state.groups.insert(
        group,
        GroupView {
            description: None,
            id: group,
            owner,
            name: "Team".to_owned(),
            created: Timestamp::UNIX_EPOCH,
            members,
            everyone: None,
            status: neha_record::state::ChatStatus::Idle,
            active_runs: Vec::new(),
            deleted_bots: Vec::new(),
            board_id: None,
            archived: false,
            background: None,
            canvas: None,
            canvas_present: None,
            last_message_preview: None,

            has_archived_tasks: None,
        },
    );
    for (run, chat, approval) in [
        (board_run, board, Some(board_approval)),
        (group_run, group, Some(group_approval)),
        (question_run, board, None),
    ] {
        let mut view = run_view(None);
        view.id = run;
        view.chat = chat;
        view.bot = bot;
        view.acting = owner;
        view.status = RunStatus::Waiting;
        view.approval = approval;
        view.question = (run == question_run).then_some(question);
        state.runs.insert(run, view);
    }
    cold.approvals.insert(
        board_approval,
        approval_view(
            board_approval,
            board_run,
            board,
            bot,
            owner,
            "shell: cd /secret/board",
        ),
    );
    cold.approvals.insert(
        group_approval,
        approval_view(
            group_approval,
            group_run,
            group,
            bot,
            owner,
            "shell: cd /secret/board",
        ),
    );
    state.questions.insert(
        question,
        QuestionView {
            question,
            message: Id::new(),
            run: question_run,
            chat: board,
            bot,
            acting: owner,
            step: 1,
            index: 0,
            call: "call-q".to_owned(),
            input: QuestionInput {
                text: "Which region?".to_owned(),
                options: Some(vec!["EU".to_owned(), "US".to_owned()]),
                multi: None,
                fields: None,
                detail: None,
            },
            decision: None,
            answer: None,
            expired: false,
            closed: false,
            expires_at: None,
            seq: Seq::from_i64(2).unwrap(),
        },
    );
    PermissionFixture {
        state: ReplayState::from_snapshot(state, cold),
        owner,
        post,
        read,
        outsider,
        bot,
        board,
        group,
        board_run,
        board_approval,
        group_run,
        group_approval,
        question_run,
        question,
    }
}

fn approval_payload(run: Id, chat: Id, bot: Id, acting: Id, approval: Id) -> WaitingPayload {
    WaitingPayload {
        run,
        chat,
        thread: None,
        bot,
        acting,
        source: "Launch · ship it".to_owned(),
        card: PendingCard::Approval {
            approval,
            tool: "shell".to_owned(),
            summary: "shell: cd /secret/board".to_owned(),
            cwd: Some("/secret/board".to_owned()),
            cautions: vec![Caution::NotUndoable],
            lasting_scope: Some(neha::record::ApprovalScope::Shell {
                prefix: "git".to_owned(),
            }),
            outgoing_draft: None,
        },
    }
}

fn question_payload(run: Id, chat: Id, bot: Id, acting: Id, question: Id) -> WaitingPayload {
    WaitingPayload {
        run,
        chat,
        thread: None,
        bot,
        acting,
        source: "Launch · ship it".to_owned(),
        card: PendingCard::Question {
            question,
            text: "Which region?".to_owned(),
            options: vec!["EU".to_owned(), "US".to_owned()],
            multi: false,
            fields: Vec::new(),
            detail: None,
        },
    }
}

#[test]
fn board_and_group_approvals_reach_only_their_direct_responder() {
    let fixture = permission_fixture();
    let board_payload = approval_payload(
        fixture.board_run,
        fixture.board,
        fixture.bot,
        fixture.owner,
        fixture.board_approval,
    );
    let board = waiting_recipients(&fixture.state, &board_payload)
        .into_iter()
        .collect::<HashSet<_>>();
    assert_eq!(board, HashSet::from([fixture.owner]));
    assert!(!board.contains(&fixture.post));
    assert!(!board.contains(&fixture.read));
    assert!(!board.contains(&fixture.outsider));

    let group_payload = approval_payload(
        fixture.group_run,
        fixture.group,
        fixture.bot,
        fixture.owner,
        fixture.group_approval,
    );
    let group = waiting_recipients(&fixture.state, &group_payload)
        .into_iter()
        .collect::<HashSet<_>>();
    assert_eq!(group, HashSet::from([fixture.owner]));
    assert!(!group.contains(&fixture.post));
    assert!(!group.contains(&fixture.read));
    assert!(!group.contains(&fixture.outsider));
}

#[test]
fn a_board_question_reaches_its_direct_responder_and_hides_from_others() {
    let fixture = permission_fixture();
    let payload = question_payload(
        fixture.question_run,
        fixture.board,
        fixture.bot,
        fixture.owner,
        fixture.question,
    );
    let recipients = waiting_recipients(&fixture.state, &payload)
        .into_iter()
        .collect::<HashSet<_>>();
    assert_eq!(recipients, HashSet::from([fixture.owner]));
    assert!(!recipients.contains(&fixture.post));
    assert!(!recipients.contains(&fixture.read));
    assert!(!recipients.contains(&fixture.outsider));
}

#[test]
fn a_ready_question_card_carries_its_multi_flag_and_fields() {
    use neha::record::{QuestionField, QuestionFieldKind, QuestionInput};

    let mut fixture = permission_fixture();
    let payload = question_payload(
        fixture.question_run,
        fixture.board,
        fixture.bot,
        fixture.owner,
        fixture.question,
    );
    let fields = vec![
        QuestionField {
            id: "destination".to_owned(),
            label: "Destination".to_owned(),
            kind: QuestionFieldKind::Choice {
                options: vec!["Hangzhou".to_owned(), "Chengdu".to_owned()],
            },
        },
        QuestionField {
            id: "pickup".to_owned(),
            label: "Airport pickup".to_owned(),
            kind: QuestionFieldKind::Boolean {
                yes_label: None,
                no_label: None,
            },
        },
    ];
    fixture
        .state
        .questions
        .get_mut(&fixture.question)
        .unwrap()
        .input = QuestionInput {
        text: "Plan the trip".to_owned(),
        options: None,
        multi: None,
        fields: Some(fields.clone()),
        detail: Some("This weekend".to_owned()),
    };
    let ready = ready_waiting(
        &fixture.state,
        &payload,
        fixture.owner,
        ContainerKind::Board,
        Some(fixture.bot),
        &card_facts_from_state(&fixture.state, &payload.card),
    )
    .expect("the owner may answer the form");
    let PendingCard::Question {
        multi,
        fields: carried,
        detail,
        ..
    } = ready.card
    else {
        panic!("a Question card");
    };
    assert!(!multi);
    assert_eq!(carried, fields);
    assert_eq!(detail.as_deref(), Some("This weekend"));

    fixture
        .state
        .questions
        .get_mut(&fixture.question)
        .unwrap()
        .input = QuestionInput {
        text: "Which regions?".to_owned(),
        options: Some(vec!["EU".to_owned(), "US".to_owned()]),
        multi: Some(true),
        fields: None,
        detail: None,
    };
    let ready = ready_waiting(
        &fixture.state,
        &payload,
        fixture.owner,
        ContainerKind::Board,
        Some(fixture.bot),
        &card_facts_from_state(&fixture.state, &payload.card),
    )
    .expect("the owner may answer the multiple-choice question");
    let PendingCard::Question {
        multi,
        fields: carried,
        options,
        ..
    } = ready.card
    else {
        panic!("a Question card");
    };
    assert!(multi);
    assert!(carried.is_empty());
    assert_eq!(options, vec!["EU".to_owned(), "US".to_owned()]);
}

#[test]
fn an_answered_or_expired_card_drops_from_the_permission_gate() {
    let mut fixture = permission_fixture();
    let payload = approval_payload(
        fixture.board_run,
        fixture.board,
        fixture.bot,
        fixture.owner,
        fixture.board_approval,
    );
    assert!(!waiting_recipients(&fixture.state, &payload).is_empty());
    {
        if let neha_record::state::Lookup::Loaded(view) = fixture
            .state
            .cold_mut()
            .approval_mut(&fixture.board_approval)
        {
            view.decided = Some(true);
        }
    }
    assert!(waiting_recipients(&fixture.state, &payload).is_empty());
    assert!(
        ready_waiting(
            &fixture.state,
            &payload,
            fixture.owner,
            ContainerKind::Board,
            Some(fixture.bot),
            &card_facts_from_state(&fixture.state, &payload.card),
        )
        .is_none(),
        "a flush drops a card decided while it waited"
    );
    {
        if let neha_record::state::Lookup::Loaded(view) = fixture
            .state
            .cold_mut()
            .approval_mut(&fixture.board_approval)
        {
            view.decided = None;
            view.expired = true;
        }
    }
    assert!(waiting_recipients(&fixture.state, &payload).is_empty());

    let question = question_payload(
        fixture.question_run,
        fixture.board,
        fixture.bot,
        fixture.owner,
        fixture.question,
    );
    assert!(!waiting_recipients(&fixture.state, &question).is_empty());
    fixture
        .state
        .questions
        .get_mut(&fixture.question)
        .unwrap()
        .decision = Some(neha::record::QuestionDecision::Skipped);
    assert!(waiting_recipients(&fixture.state, &question).is_empty());
    assert!(
        ready_waiting(
            &fixture.state,
            &question,
            fixture.owner,
            ContainerKind::Board,
            Some(fixture.bot),
            &card_facts_from_state(&fixture.state, &question.card),
        )
        .is_none()
    );
}

#[test]
fn a_non_direct_board_card_never_reaches_a_channel_and_the_owner_offers_no_always() {
    let fixture = permission_fixture();
    let payload = approval_payload(
        fixture.board_run,
        fixture.board,
        fixture.bot,
        fixture.owner,
        fixture.board_approval,
    );
    assert!(
        ready_waiting(
            &fixture.state,
            &payload,
            fixture.post,
            ContainerKind::Board,
            Some(fixture.bot),
            &card_facts_from_state(&fixture.state, &payload.card),
        )
        .is_none(),
        "a Post member who may only cover the acting User's card is L2"
    );

    let owner_card = ready_waiting(
        &fixture.state,
        &payload,
        fixture.owner,
        ContainerKind::Board,
        Some(fixture.bot),
        &card_facts_from_state(&fixture.state, &payload.card),
    )
    .expect("the owner is a recipient");
    let PendingCard::Approval { lasting_scope, .. } = owner_card.card else {
        panic!("an approval card");
    };
    assert_eq!(
        lasting_scope, None,
        "a Board card never offers a lasting answer"
    );
}

#[test]
fn credential_and_takeover_cards_never_extend_to_shared_containers() {
    let fixture = permission_fixture();
    for (chat, run) in [
        (fixture.board, fixture.board_run),
        (fixture.group, fixture.group_run),
    ] {
        let credential = WaitingPayload {
            run,
            chat,
            thread: None,
            bot: fixture.bot,
            acting: fixture.owner,
            source: String::new(),
            card: PendingCard::Credential {
                request: Id::new(),
                label: "Deploy key".to_owned(),
                purpose: "release".to_owned(),
            },
        };
        assert!(waiting_recipients(&fixture.state, &credential).is_empty());
        let takeover = WaitingPayload {
            run,
            chat,
            thread: None,
            bot: fixture.bot,
            acting: fixture.owner,
            source: String::new(),
            card: PendingCard::ControlRequest {
                request: Id::new(),
                text: "Sign in".to_owned(),
            },
        };
        assert!(waiting_recipients(&fixture.state, &takeover).is_empty());
    }
}

#[test]
fn a_chat_card_reaches_only_its_acting_user() {
    use crate::commands::fixtures::{bot_view, run_view};
    let owner = Id::new();
    let other = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let run = Id::new();
    let question = Id::new();
    let mut state = ReplayState::default();
    for user in [owner, other] {
        state.users.insert(
            user,
            neha_record::state::UserView {
                id: user,
                display_name: format!("User {user}"),
                role: neha::role::Role::Member,
                authenticator: false,
            },
        );
    }
    let mut bot_view = bot_view();
    bot_view.id = bot;
    bot_view.owner = owner;
    state.bots.insert(bot, bot_view);
    state.chats.insert(
        chat,
        ChatView {
            id: chat,
            owner,
            bot,
            status: neha_record::state::ChatStatus::Idle,
            active_run: None,
            plan: None,
            waiting: None,
            background: None,
            last_message_preview: None,
            work_plan: None,
            work_plan_summary: None,
        },
    );
    let mut view = run_view(None);
    view.id = run;
    view.chat = chat;
    view.bot = bot;
    view.acting = owner;
    view.status = RunStatus::Waiting;
    view.question = Some(question);
    state.runs.insert(run, view);
    state.questions.insert(
        question,
        neha_record::state::QuestionView {
            question,
            message: Id::new(),
            run,
            chat,
            bot,
            acting: owner,
            step: 1,
            index: 0,
            call: "call-q".to_owned(),
            input: neha::record::QuestionInput {
                text: "Approve?".to_owned(),
                options: None,
                multi: None,
                fields: None,
                detail: None,
            },
            decision: None,
            answer: None,
            expired: false,
            closed: false,
            expires_at: None,
            seq: Seq::from_i64(3).unwrap(),
        },
    );
    let payload = question_payload(run, chat, bot, owner, question);
    assert_eq!(waiting_recipients(&state, &payload), vec![owner]);
}

#[test]
fn a_terminal_result_text_names_the_outcome_and_reason() {
    let entry = |outcome, reason: Option<&str>| TerminalEntry {
        board: Id::new(),
        board_name: "Launch".to_owned(),
        task: Id::new(),
        title: "Ship v1".to_owned(),
        outcome,
        reason: reason.map(str::to_owned),
        bot: None,
        transition_seq: 0,
    };
    assert_eq!(
        terminal_single_text(&entry(TerminalOutcome::Completed, None)),
        "「完成」Launch · Ship v1"
    );
    assert_eq!(
        terminal_single_text(&entry(TerminalOutcome::Failed, Some("tests failed"))),
        "「失败」Launch · Ship v1：tests failed"
    );
    assert_eq!(
        terminal_single_text(&entry(TerminalOutcome::Failed, None)),
        "「失败」Launch · Ship v1"
    );
}

#[test]
fn completed_board_tasks_stay_silent_on_external_channels_while_failures_still_notify() {
    assert_eq!(terminal_outcome(TaskState::Completed), None);
    assert_eq!(terminal_outcome(TaskState::Canceled), None);
    assert_eq!(terminal_outcome(TaskState::Blocked), None);
    assert_eq!(
        terminal_outcome(TaskState::Failed),
        Some(TerminalOutcome::Failed)
    );
}

#[tokio::test]
async fn enqueue_terminal_notifies_on_failure_and_stays_silent_on_completion() {
    use neha::record::{Author, EventDraft, EventKind};
    use neha_record_sql::store::AppendRequest;

    let directory = tempfile::tempdir().unwrap();
    let home = crate::home::Home::open(directory.path()).unwrap();
    let running = crate::space::start::start_with_clock(
        home,
        0,
        std::sync::Arc::new(neha_record::clock::ManualClock::default()),
    )
    .await
    .unwrap();
    let server = crate::server::test_support::server_for_test(&running);
    let owner = Id::new();
    let computer = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let board = Id::new();
    let root = Id::new();
    let completed_task = Id::new();
    let failed_task = Id::new();
    let connection = crate::server::test_support::seed_channel_connection_for_test(
        &running,
        owner,
        "telegram",
        Some(bot),
        "https://api.telegram.org".to_owned(),
        "998877",
        "tg-token",
    )
    .await;
    let task_drafts = |task: Id| {
        let run = Id::new();
        [
            EventDraft::new(
                EventKind::TaskCreated,
                Author::User(owner),
                serde_json::json!({
                    "task": task,
                    "group": board,
                    "root_message": root,
                    "title": "Ship v1",
                    "owner": owner,
                    "state": "ready",
                    "tags": [],
                    "needs": [],
                }),
            )
            .at_version(2),
            EventDraft::new(
                EventKind::TaskStateChanged,
                Author::User(owner),
                serde_json::json!({
                    "task": task,
                    "state": "claimed",
                    "run": run,
                    "bot": bot,
                    "by": owner,
                }),
            ),
        ]
    };
    let mut drafts = vec![
        EventDraft::new(
            EventKind::UserJoined,
            Author::User(owner),
            serde_json::json!({"display_name": "Ada", "is_admin": true}),
        ),
        EventDraft::new(
            EventKind::ComputerCreated,
            Author::User(owner),
            serde_json::json!({
                "computer": computer,
                "owner": owner,
                "kind": "hosted",
                "workspace": "/tmp/ws",
            }),
        ),
        EventDraft::new(
            EventKind::BotCreated,
            Author::User(owner),
            serde_json::json!({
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
            serde_json::json!({"chat": chat, "owner": owner, "bot": bot}),
        ),
        EventDraft::new(
            EventKind::BoardCreated,
            Author::User(owner),
            serde_json::json!({
                "board": board,
                "owner": owner,
                "name": "Roadmap",
                "standalone": true,
                "claimants": [bot],
                "tags": [],
            }),
        ),
        EventDraft::new(
            EventKind::MessageAdded,
            Author::User(owner),
            serde_json::json!({
                "message": root,
                "chat": board,
                "text": "Ship v1",
                "mentions": [],
                "all_bots": false,
            }),
        ),
    ];
    drafts.extend(task_drafts(completed_task));
    drafts.extend(task_drafts(failed_task));
    drafts.push(EventDraft::new(
        EventKind::TaskStateChanged,
        Author::User(owner),
        serde_json::json!({
            "task": completed_task,
            "state": "completed",
            "by": owner,
        }),
    ));
    drafts.push(EventDraft::new(
        EventKind::TaskStateChanged,
        Author::User(owner),
        serde_json::json!({
            "task": failed_task,
            "state": "failed",
            "by": owner,
            "reason": "tests failed",
        }),
    ));
    let appended = server
        .plane
        .store
        .append(AppendRequest::new(
            Id::new(),
            "channel-terminal-state-events".to_owned(),
            drafts,
        ))
        .await
        .expect("the Task state transitions are recorded");
    let state_event = |task: Id, state: &str| {
        appended
            .events
            .iter()
            .find(|event| {
                event.kind == EventKind::TaskStateChanged
                    && event.data.get("task") == Some(&serde_json::json!(task))
                    && event.data.get("state") == Some(&serde_json::json!(state))
            })
            .expect("the Task state transition is recorded")
    };

    let mut batch = TerminalBatch::default();
    enqueue_terminal(server, state_event(completed_task, "completed"), &mut batch).await;
    assert!(
        batch.drain_all().is_empty(),
        "a Completed Task stays silent on external channels"
    );

    enqueue_terminal(server, state_event(failed_task, "failed"), &mut batch).await;
    let drained = batch.drain_all();
    assert_eq!(drained.len(), 1, "the Failed Task reaches its connection");
    let (connection_id, entries) = &drained[0];
    assert_eq!(*connection_id, connection);
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].board, board);
    assert_eq!(entries[0].board_name, "Roadmap");
    assert_eq!(entries[0].task, failed_task);
    assert_eq!(entries[0].outcome, TerminalOutcome::Failed);
    assert_eq!(entries[0].reason.as_deref(), Some("tests failed"));

    running.shutdown().await;
}

#[test]
fn the_terminal_assist_input_carries_only_redacted_task_fields() {
    let entries = vec![
        TerminalEntry {
            board: Id::new(),
            board_name: "Launch".to_owned(),
            task: Id::new(),
            title: "Ship v1".to_owned(),
            outcome: TerminalOutcome::Completed,
            reason: None,
            bot: None,
            transition_seq: 0,
        },
        TerminalEntry {
            board: Id::new(),
            board_name: "Launch".to_owned(),
            task: Id::new(),
            title: "Ship v2".to_owned(),
            outcome: TerminalOutcome::Failed,
            reason: Some("tests failed".to_owned()),
            bot: None,
            transition_seq: 0,
        },
    ];
    let input: serde_json::Value = serde_json::from_str(&terminal_assist_input(&entries)).unwrap();
    let items = input.as_array().unwrap();
    assert_eq!(items.len(), 2);
    assert_eq!(items[0]["board"], "Launch");
    assert_eq!(items[0]["task"], "Ship v1");
    assert_eq!(items[0]["state"], "completed");
    assert!(items[0].get("reason").is_none());
    assert_eq!(items[1]["state"], "failed");
    assert!(
        items[1].get("reason").is_none(),
        "a free-text failure reason never reaches the assist Model"
    );
    assert!(!input.to_string().contains("tests failed"));
    for item in items {
        let keys = item
            .as_object()
            .unwrap()
            .keys()
            .cloned()
            .collect::<HashSet<_>>();
        assert!(
            keys.iter()
                .all(|key| matches!(key.as_str(), "board" | "task" | "state"))
        );
    }
}

#[test]
fn a_merged_summary_is_attributed_only_when_one_bot_owns_every_entry() {
    let entry = |bot: Option<Id>| TerminalEntry {
        board: Id::new(),
        board_name: "Launch".to_owned(),
        task: Id::new(),
        title: "Ship v1".to_owned(),
        outcome: TerminalOutcome::Completed,
        reason: None,
        bot,
        transition_seq: 0,
    };
    let first = Id::new();
    let second = Id::new();
    assert_eq!(
        terminal_attribution_bot(&[entry(Some(first)), entry(Some(first))]),
        Some(first),
        "one Bot owns every named entry"
    );
    assert_eq!(
        terminal_attribution_bot(&[entry(Some(first)), entry(Some(second))]),
        None,
        "a mixed batch keeps the default attribution"
    );
    assert_eq!(terminal_attribution_bot(&[entry(None), entry(None)]), None);
    assert_eq!(
        terminal_attribution_bot(&[entry(Some(first)), entry(None)]),
        None,
        "an entry with an unknown Bot keeps the default attribution"
    );
}

#[test]
fn a_generated_terminal_summary_must_be_plain_and_short() {
    assert_eq!(
        valid_terminal_summary("  看板任务都已完成。 "),
        Some("看板任务都已完成。".to_owned())
    );
    assert_eq!(valid_terminal_summary("   "), None);
    assert_eq!(valid_terminal_summary("```\ncode\n```"), None);
    assert_eq!(valid_terminal_summary(&"字".repeat(501)), None);
    assert!(valid_terminal_summary(&"字".repeat(500)).is_some());
}

#[test]
fn a_merged_terminal_batch_uses_a_valid_summary_or_the_fallback_list() {
    let entries = vec![
        TerminalEntry {
            board: Id::new(),
            board_name: "Launch".to_owned(),
            task: Id::new(),
            title: "Ship v1".to_owned(),
            outcome: TerminalOutcome::Completed,
            reason: None,
            bot: None,
            transition_seq: 0,
        },
        TerminalEntry {
            board: Id::new(),
            board_name: "Ops".to_owned(),
            task: Id::new(),
            title: "Rotate key".to_owned(),
            outcome: TerminalOutcome::Failed,
            reason: Some("denied".to_owned()),
            bot: None,
            transition_seq: 0,
        },
    ];
    assert_eq!(
        terminal_summary_result(Some("两个看板任务已有结果。"), &entries),
        "两个看板任务已有结果。"
    );
    let fallback = "Launch：Ship v1（完成）\nOps：Rotate key（失败）";
    assert_eq!(terminal_summary_result(None, &entries), fallback);
    assert_eq!(terminal_summary_result(Some(""), &entries), fallback);
    assert_eq!(
        terminal_summary_result(Some("```\ncode\n```"), &entries),
        fallback
    );
}

#[test]
fn the_terminal_fallback_groups_by_board_and_stays_bounded() {
    let entries = vec![
        TerminalEntry {
            board: Id::new(),
            board_name: "Launch".to_owned(),
            task: Id::new(),
            title: "Ship v1".to_owned(),
            outcome: TerminalOutcome::Completed,
            reason: None,
            bot: None,
            transition_seq: 0,
        },
        TerminalEntry {
            board: Id::new(),
            board_name: "Ops".to_owned(),
            task: Id::new(),
            title: "Rotate key".to_owned(),
            outcome: TerminalOutcome::Failed,
            reason: Some("denied".to_owned()),
            bot: None,
            transition_seq: 0,
        },
        TerminalEntry {
            board: Id::new(),
            board_name: "Launch".to_owned(),
            task: Id::new(),
            title: "Ship v2".to_owned(),
            outcome: TerminalOutcome::Failed,
            reason: None,
            bot: None,
            transition_seq: 0,
        },
    ];
    let text = terminal_fallback_text(&entries);
    assert_eq!(
        text,
        "Launch：Ship v1（完成）\nLaunch：Ship v2（失败）\nOps：Rotate key（失败）"
    );
    let many = (0..300)
        .map(|index| TerminalEntry {
            board: Id::new(),
            board_name: "Launch".to_owned(),
            task: Id::new(),
            title: format!("Task {index} {}", "x".repeat(20)),
            outcome: TerminalOutcome::Completed,
            reason: None,
            bot: None,
            transition_seq: 0,
        })
        .collect::<Vec<_>>();
    let bounded = terminal_fallback_text(&many);
    assert!(bounded.chars().count() <= TERMINAL_FALLBACK_LIMIT);
    assert!(
        bounded.contains("另有 ") && bounded.contains(" 项未列出"),
        "the fallback tells the User how many Tasks it could not list"
    );
}

#[test]
fn a_window_reminder_is_due_only_in_the_last_two_hours() {
    let last = 1_000_000_000_000_i64;
    let deadline = last + PROACTIVE_WINDOW_US;
    assert!(!keepalive_window_due(
        deadline - 150 * 60 * 1_000_000 - 1,
        Some(last)
    ));
    assert!(keepalive_window_due(
        deadline - 150 * 60 * 1_000_000,
        Some(last)
    ));
    assert!(keepalive_window_due(
        deadline - 90 * 60 * 1_000_000,
        Some(last)
    ));
    assert!(!keepalive_window_due(
        deadline - 90 * 60 * 1_000_000 + 1,
        Some(last)
    ));
    assert!(!keepalive_window_due(deadline + 1, Some(last)));
    assert!(!keepalive_window_due(last, None));
    let text = KEEPALIVE_TEXT;
    assert!(text.contains("约 2 小时"));
    assert!(text.contains("回复任意消息"));
    assert!(!text.contains('!'));
    assert!(!text.contains('！'));
}

#[test]
fn viewed_boards_and_muted_boards_drop_from_a_terminal_batch() {
    let fixture = permission_fixture();
    let clock = std::sync::Arc::new(neha_record::clock::ManualClock::default());
    let presence = crate::presence::Presence::with_clock(clock);
    let connection = Id::new();
    presence.connect(fixture.owner, Id::new(), connection, None);
    let board_task = Id::new();
    let group_task = Id::new();
    let transition = 7_i64;
    let mut state = fixture.state;
    for (task, group) in [(board_task, fixture.board), (group_task, fixture.group)] {
        state.cold_mut().insert_task(
            task,
            neha_record::state::TaskView {
                task,
                group,
                root_message: Id::new(),
                origin_message: None,
                external_taint: None,
                thread: Id::new(),
                title: None,
                owner: fixture.owner,
                assignee: None,
                tags: Vec::new(),
                needs: Vec::new(),
                state: TaskState::Completed,
                active_run: None,
                claimed_by: None,
                created: Timestamp::UNIX_EPOCH,
                // A later non-state edit advances changed_seq; the notice
                // must still follow the Task's current terminal state.
                changed_seq: Seq::from_i64(transition + 1).unwrap(),
                state_reason: None,
                state_history: None,

                archived_at: None,
                state_changed_at: None,
                work_plan_summary: None,
            },
        );
    }
    let entry = |board: Id, board_name: &str, task: Id| TerminalEntry {
        board,
        board_name: board_name.to_owned(),
        task,
        title: "Ship".to_owned(),
        outcome: TerminalOutcome::Completed,
        reason: None,
        bot: Some(fixture.bot),
        transition_seq: transition,
    };
    let entries = || {
        vec![
            entry(fixture.board, "Launch", board_task),
            entry(fixture.group, "Team", group_task),
        ]
    };
    // Viewing a Board suppresses every entry of that Board.
    presence.report(fixture.owner, connection, true, Some(fixture.board));
    let live = live_terminal_entries(&state, &presence, fixture.owner, entries());
    assert_eq!(
        live.iter().map(|entry| entry.board).collect::<Vec<_>>(),
        vec![fixture.group]
    );

    // A Board mute suppresses its entries even without a viewing lease.
    presence.report(fixture.owner, connection, false, None);
    let mut muted = state;
    muted.notification_mutes.insert(
        (
            fixture.owner,
            NotificationScope::Board {
                board: fixture.board,
            },
        ),
        true,
    );
    let live = live_terminal_entries(&muted, &presence, fixture.owner, entries());
    assert_eq!(
        live.iter().map(|entry| entry.board).collect::<Vec<_>>(),
        vec![fixture.group]
    );
}

#[test]
fn a_completed_task_keeps_its_notice_after_a_non_state_edit_and_uses_the_latest_transition() {
    let fixture = permission_fixture();
    let mut state = fixture.state;
    let task = Id::new();
    state.cold_mut().insert_task(
        task,
        neha_record::state::TaskView {
            task,
            group: fixture.board,
            root_message: Id::new(),
            origin_message: None,
            external_taint: None,
            thread: Id::new(),
            title: None,
            owner: fixture.owner,
            assignee: None,
            tags: Vec::new(),
            needs: Vec::new(),
            state: TaskState::Completed,
            active_run: None,
            claimed_by: None,
            created: Timestamp::UNIX_EPOCH,
            changed_seq: Seq::from_i64(50).unwrap(),
            state_reason: None,
            state_history: None,

            archived_at: None,
            state_changed_at: None,
            work_plan_summary: None,
        },
    );
    let presence = crate::presence::Presence::default();
    let entry = |transition_seq: i64| TerminalEntry {
        board: fixture.board,
        board_name: "Launch".to_owned(),
        task,
        title: "Ship".to_owned(),
        outcome: TerminalOutcome::Completed,
        reason: None,
        bot: Some(fixture.bot),
        transition_seq,
    };
    // changed_seq is 50 while the completion is 7: a title/tag edit after
    // completion must not suppress the notice.
    assert_eq!(
        live_terminal_entries(&state, &presence, fixture.owner, vec![entry(7)]).len(),
        1
    );
    // If the Task completed twice, only the newest terminal transition is
    // reported.
    let live = live_terminal_entries(&state, &presence, fixture.owner, vec![entry(7), entry(10)]);
    assert_eq!(
        live.iter()
            .map(|entry| entry.transition_seq)
            .collect::<Vec<_>>(),
        vec![10]
    );
    // A reopened Task suppresses both stale terminal transitions.
    state.cold_mut().task_mut(&task).loaded().unwrap().state = TaskState::Claimed;
    assert!(
        live_terminal_entries(&state, &presence, fixture.owner, vec![entry(7), entry(10)],)
            .is_empty()
    );
}

#[test]
fn a_reminder_is_sent_once_per_twenty_four_hour_window() {
    let connection = Id::new();
    let last = 42;
    let mut reminded = HashMap::new();
    assert!(!keepalive_already_reminded(&reminded, connection, last));
    reminded.insert(connection, last);
    assert!(keepalive_already_reminded(&reminded, connection, last));
    // A new inbound Message starts a new window and may remind again.
    assert!(!keepalive_already_reminded(&reminded, connection, last + 1));
    // A different connection is independent.
    assert!(!keepalive_already_reminded(&reminded, Id::new(), last));
}

#[test]
fn a_reminder_needs_the_users_own_active_or_scheduled_work() {
    let fixture = permission_fixture();
    let now = 1_700_000_000_000_000;
    assert!(keepalive_has_work(&fixture.state, fixture.owner, now));
    assert!(!keepalive_has_work(&fixture.state, fixture.outsider, now));
}

#[test]
fn a_reminder_needs_an_active_run_or_an_upcoming_schedule() {
    let now = 1_000_000_000;
    assert!(keepalive_run_qualifies(
        RunStatus::Running,
        Some(now - LONG_RUN_US - 1),
        false,
        now
    ));
    assert!(!keepalive_run_qualifies(
        RunStatus::Running,
        Some(now - LONG_RUN_US),
        false,
        now
    ));
    assert!(keepalive_run_qualifies(
        RunStatus::Queued,
        Some(now),
        true,
        now
    ));
    assert!(keepalive_run_qualifies(
        RunStatus::Waiting,
        Some(now),
        true,
        now
    ));
    assert!(!keepalive_run_qualifies(
        RunStatus::Succeeded,
        Some(now - LONG_RUN_US - 1),
        true,
        now
    ));
    assert!(keepalive_schedule_qualifies(
        true,
        false,
        false,
        true,
        Some(now),
        now
    ));
    assert!(keepalive_schedule_qualifies(
        true,
        false,
        false,
        true,
        Some(now + PROACTIVE_WINDOW_US),
        now
    ));
    assert!(!keepalive_schedule_qualifies(
        true,
        false,
        false,
        true,
        Some(now - 1),
        now
    ));
    assert!(!keepalive_schedule_qualifies(
        true,
        false,
        false,
        true,
        Some(now + PROACTIVE_WINDOW_US + 1),
        now
    ));
    assert!(!keepalive_schedule_qualifies(
        true,
        true,
        false,
        true,
        Some(now),
        now
    ));
    assert!(!keepalive_schedule_qualifies(
        true,
        false,
        true,
        true,
        Some(now),
        now
    ));
    assert!(!keepalive_schedule_qualifies(
        true,
        false,
        false,
        false,
        Some(now),
        now
    ));
    assert!(!keepalive_schedule_qualifies(
        false,
        false,
        false,
        true,
        Some(now),
        now
    ));
}

#[test]
fn a_html_page_summary_strips_tags_scripts_and_styles() {
    let html = "<html><head><style>body { color: red; }</style>\
        <script>alert('x')</script></head>\
        <body><h1>Deploy &amp; report</h1><p>All   green   today.</p>\
        <!-- secret comment --></body></html>";
    assert_eq!(
        html_summary(html, 80),
        Some("Deploy & report All green today.".to_owned())
    );
    assert!(!html_summary(html, 80).unwrap().contains("alert"));
    assert!(!html_summary(html, 80).unwrap().contains("color"));
    assert!(!html_summary(html, 80).unwrap().contains("secret"));
    assert_eq!(html_summary("<style>only style</style>", 80), None);
    // A closing `</script>` tag never starts a second script scan that
    // would swallow every word after the script body.
    assert_eq!(
        html_summary("<p>before</p><script>alert(1)</script><p>after</p>", 80),
        Some("before after".to_owned())
    );
    let long = format!("<p>{}</p>", "字".repeat(100));
    assert_eq!(html_summary(&long, 80).unwrap().chars().count(), 80);
}

#[test]
fn a_page_link_and_fallback_line_name_the_title_and_version() {
    let page = FinishedRunPage {
        page: Id::from_deterministic(1, &[b"page"]),
        title: "Weekly report".to_owned(),
        version: 3,
    };
    let link = page_link_text("https://neha.example.com/", &page);
    assert!(link.starts_with("页面：Weekly report\nhttps://neha.example.com/api/pages/"));
    assert!(link.ends_with("/content?v=3"));
    assert_eq!(
        page_fallback_text("Weekly report", Some("All green")),
        "已生成页面：Weekly report（All green），请打开 Neha 客户端查看。"
    );
    assert_eq!(
        page_fallback_text("Weekly report", None),
        "已生成页面：Weekly report，请打开 Neha 客户端查看。"
    );
}

#[test]
fn only_a_page_card_yields_a_page_reference() {
    let page = Id::new();
    let message = |kind: &str, input| MessageView {
        task_status: None,
        id: Id::new(),
        chat: Id::new(),
        author: neha::record::Author::Bot(Id::new()),
        acting: Some(Id::new()),
        text: String::new(),
        file: None,
        files: Vec::new(),
        card: Some(neha::record::CardData {
            kind: kind.to_owned(),
            file: None,
            input: Some(input),
            result: None,
            csp: None,
            server: None,
            permissions: None,
            question: None,
        }),
        app_context: Vec::new(),
        at: Timestamp::UNIX_EPOCH,
        seq: Seq::from_i64(1).unwrap(),
        run: None,
        runs: Vec::new(),
        mentions: Vec::new(),
        all_bots: false,
        thread_id: None,
        reply_to: None,
        handoff: None,
        compacted: None,
        compacted_summary: None,
        run_summary: None,
        automation: None,
        source_channel: None,
    };
    assert_eq!(
        page_card_reference(&message(
            PAGE_CARD_KIND,
            serde_json::json!({"page": page, "version": 4})
        )),
        Some(PageCardReference { page, version: 4 })
    );
    assert_eq!(
        page_card_reference(&message("app", serde_json::json!({"x": 1}))),
        None
    );
    assert_eq!(
        page_card_reference(&message(PAGE_CARD_KIND, serde_json::json!({"page": page}))),
        None
    );
}

#[test]
fn an_action_card_renders_a_hosted_link_or_an_honest_local_hint() {
    let models = ActionTarget::Settings {
        section: SettingsSection::Models,
        add: false,
        computer_id: None,
    };
    assert_eq!(
        action_delivery_text(Some("https://neha.example.com/"), &models),
        "点开可在 Neha 中打开对应入口：https://neha.example.com/?action=settings%3Amodels"
    );
    assert_eq!(
        action_guidance_text(&models),
        "请在电脑上的 Neha 中打开「设置 → 模型」"
    );
    assert_eq!(
        action_delivery_text(None, &models),
        "请在电脑上的 Neha 中打开「设置 → 模型」",
        "without a public HTTPS origin the phone never claims a direct link"
    );
    let add_url = ActionTarget::PluginAddUrl {
        add_url: "https://api.alphapilot.tech/mcp".to_owned(),
        name: Some("AlphaPilot".to_owned()),
    };
    let delivered = action_delivery_text(Some("https://neha.example.com/"), &add_url);
    assert!(
        delivered.contains("https://api.alphapilot.tech/mcp"),
        "{delivered}"
    );
    assert!(
        !delivered.contains("neha.example.com"),
        "an Add URL card shows the destination instead of a deep link: {delivered}"
    );
    assert_eq!(
        action_guidance_text(&ActionTarget::Settings {
            section: SettingsSection::Computers,
            add: true,
            computer_id: None,
        }),
        "请在电脑上的 Neha 中打开「设置 → 个人电脑 → 添加电脑」"
    );
    assert_eq!(
        action_guidance_text(&ActionTarget::Settings {
            section: SettingsSection::Account,
            add: false,
            computer_id: None,
        }),
        "请在电脑上的 Neha 中打开「设置 → 账号与安全」"
    );
    assert_eq!(
        action_guidance_text(&ActionTarget::RemoteAccess),
        "请在电脑上的 Neha 桌面端中打开「远程访问」设置"
    );
    assert_eq!(
        action_guidance_text(&ActionTarget::PluginsTab {
            tab: PluginsTab::Discover,
        }),
        "请在电脑上的 Neha 中打开「插件 → 发现」"
    );
    assert_eq!(
        action_guidance_text(&ActionTarget::Plugin {
            plugin: "linear".to_owned(),
        }),
        "请在电脑上的 Neha 中打开「插件 → linear」"
    );
    assert_eq!(
        action_guidance_text(&ActionTarget::Automations),
        "请在电脑上的 Neha 中打开「自动化」"
    );
    let board = Id::new();
    let group = Id::new();
    assert!(
        action_guidance_text(&ActionTarget::Board {
            board_id: board,
            open: BoardOpen::Share,
        })
        .contains("看板设置")
    );
    assert!(
        action_guidance_text(&ActionTarget::Group {
            group_id: group,
            open: GroupOpen::Members,
        })
        .contains("成员")
    );
    let link = action_link_text(
        "https://origin.example/",
        &ActionTarget::Board {
            board_id: board,
            open: BoardOpen::Share,
        },
    );
    assert!(
        link.contains(&format!(
            "https://origin.example/?action=board%3A{board}%3Ashare"
        )),
        "{link}"
    );
    let plugin = action_link_text(
        "https://origin.example",
        &ActionTarget::Plugin {
            plugin: "linear".to_owned(),
        },
    );
    assert!(plugin.ends_with("/?action=plugin%3Alinear"), "{plugin}");
}

#[test]
fn an_invitation_link_is_sent_once_and_formats_without_extra_fields() {
    let invitation = Id::new();
    let mut delivery = ResultDelivery {
        origin: None,
        run: Id::new(),
        acting: Id::new(),
        bot: Id::new(),
        chat: Id::new(),
        long_run: false,
        automation: false,
        locale: None,
        text: String::new(),
        files: Vec::new(),
        page: None,
        invitation: Some(invitation),
    };
    assert_eq!(take_invitation_id(&mut delivery), Some(invitation));
    assert_eq!(
        take_invitation_id(&mut delivery),
        None,
        "one finished Run's delivery sends its invitation link at most once"
    );
    assert_eq!(
        invitation_delivery_text("https://neha.example/space-invite#secret"),
        "Space 邀请链接：https://neha.example/space-invite#secret"
    );
}

/// A minimal directory seam returning one fixed invitation link.
struct LinkDirectory {
    url: String,
}

impl crate::seam::SpaceDirectory for LinkDirectory {
    fn space_members<'a>(
        &'a self,
        _space_id: &'a str,
        _caller_session: Id,
    ) -> crate::seam::BoxFuture<
        'a,
        Result<
            Vec<neha_space_api::directory::SpaceDirectoryMember>,
            crate::seam::SpaceDirectoryError,
        >,
    > {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn remove_impact<'a>(
        &'a self,
        _space_id: &'a str,
        _caller_session: Id,
        _local_user_id: Id,
    ) -> crate::seam::BoxFuture<
        'a,
        Result<neha_space_api::directory::DepartureImpact, crate::seam::SpaceDirectoryError>,
    > {
        Box::pin(async { Err(crate::seam::SpaceDirectoryError::not_found("unused")) })
    }

    fn remove_member<'a>(
        &'a self,
        _space_id: &'a str,
        _caller_session: Id,
        _local_user_id: Id,
    ) -> crate::seam::BoxFuture<'a, Result<(), crate::seam::SpaceDirectoryError>> {
        Box::pin(async { Ok(()) })
    }

    fn leave_impact<'a>(
        &'a self,
        _space_id: &'a str,
        _caller_session: Id,
    ) -> crate::seam::BoxFuture<
        'a,
        Result<neha_space_api::directory::DepartureImpact, crate::seam::SpaceDirectoryError>,
    > {
        Box::pin(async { Err(crate::seam::SpaceDirectoryError::not_found("unused")) })
    }

    fn leave_space<'a>(
        &'a self,
        _space_id: &'a str,
        _caller_session: Id,
    ) -> crate::seam::BoxFuture<'a, Result<(), crate::seam::SpaceDirectoryError>> {
        Box::pin(async { Ok(()) })
    }

    fn invitations<'a>(
        &'a self,
        _space_id: &'a str,
        _caller_session: Id,
    ) -> crate::seam::BoxFuture<
        'a,
        Result<
            Vec<neha_space_api::directory::SpaceDirectoryInvitation>,
            crate::seam::SpaceDirectoryError,
        >,
    > {
        Box::pin(async { Ok(Vec::new()) })
    }

    #[allow(clippy::too_many_arguments)]
    fn create_invitation<'a>(
        &'a self,
        _space_id: &'a str,
        _caller_session: Id,
        _label: Option<&'a str>,
        _max_uses: u32,
        _recipient: Option<&'a str>,
        _landing_kind: Option<&'a str>,
        _landing_id: Option<Id>,
        _request_id: Option<&'a str>,
    ) -> crate::seam::BoxFuture<
        'a,
        Result<
            neha_space_api::directory::SpaceDirectoryInvitationCreated,
            crate::seam::SpaceDirectoryError,
        >,
    > {
        Box::pin(async { Err(crate::seam::SpaceDirectoryError::not_found("unused")) })
    }

    fn invitation_url_for_subject<'a>(
        &'a self,
        _space_id: &'a str,
        _caller_subject: &'a str,
        _invitation_id: Id,
    ) -> crate::seam::BoxFuture<'a, Result<String, crate::seam::SpaceDirectoryError>> {
        let url = self.url.clone();
        Box::pin(async move {
            if _caller_subject == "subject-1" {
                Ok(url)
            } else {
                Err(crate::seam::SpaceDirectoryError::forbidden(
                    "unexpected subject",
                ))
            }
        })
    }

    fn revoke_invitation<'a>(
        &'a self,
        _space_id: &'a str,
        _caller_session: Id,
        _invitation_id: Id,
    ) -> crate::seam::BoxFuture<'a, Result<(), crate::seam::SpaceDirectoryError>> {
        Box::pin(async { Ok(()) })
    }

    fn sync_record_directory<'a>(
        &'a self,
        _space_id: &'a str,
    ) -> crate::seam::BoxFuture<'a, Result<(), crate::seam::SpaceDirectoryError>> {
        Box::pin(async { Ok(()) })
    }
}

#[tokio::test]
async fn an_invitation_url_resolves_through_the_acting_subject() {
    use neha::role::Role;

    let directory = tempfile::tempdir().unwrap();
    let home = crate::home::Home::open(directory.path()).unwrap();
    let identity = crate::identity::Identity::open(&home).await.unwrap();
    let account = identity
        .create_delegated_account(
            crate::seam::DELEGATED_ISSUER,
            "subject-1",
            "Ada",
            Role::Owner,
        )
        .await
        .unwrap();
    let directory_seam = LinkDirectory {
        url: "https://neha.example/space-invite#secret".to_owned(),
    };
    let invitation = Id::new();
    assert_eq!(
        resolve_invitation_url(
            &identity,
            &directory_seam,
            "space-1",
            account.id,
            invitation,
        )
        .await
        .as_deref(),
        Some("https://neha.example/space-invite#secret")
    );
    assert!(
        resolve_invitation_url(&identity, &directory_seam, "space-1", Id::new(), invitation,)
            .await
            .is_none(),
        "an acting User with no delegated subject resolves no link"
    );
}

#[test]
fn finished_run_cards_collects_view_cards_in_order_for_plain_text_delivery() {
    let run = Id::new();
    let other_run = Id::new();
    let chat = Id::new();
    let bot = Id::new();
    let make_card = |title: &str, value: &str| neha::record::CardData {
        kind: VIEW_CARD_KIND.to_owned(),
        file: None,
        input: Some(serde_json::json!({
            "title": title,
            "body": [{"kind": "detail", "label": "Status", "value": value}],
        })),
        result: None,
        csp: None,
        server: None,
        permissions: None,
        question: None,
    };
    let msg = |seq: i64, run_id: Id, card: neha::record::CardData| MessageView {
        task_status: None,
        id: Id::new(),
        chat,
        author: Author::Bot(bot),
        acting: None,
        text: String::new(),
        file: None,
        files: Vec::new(),
        card: Some(card),
        app_context: Vec::new(),
        at: Timestamp::from_microseconds(seq).unwrap(),
        seq: Seq::from_i64(seq).unwrap(),
        run: Some(run_id),
        runs: Vec::new(),
        mentions: Vec::new(),
        all_bots: false,
        thread_id: None,
        reply_to: None,
        handoff: None,
        compacted: None,
        compacted_summary: None,
        run_summary: None,
        automation: None,
        source_channel: None,
    };
    let messages = vec![
        msg(1, other_run, make_card("Other Run", "skip")),
        msg(2, run, make_card("First Card", "Ready")),
        msg(3, run, make_card("Second Card", "Done")),
    ];

    let mut scan = RunCardScan::default();
    for message in &messages {
        scan.observe(message, run);
    }
    scan.view_cards.sort_by_key(|(seq, _)| *seq);
    let view_cards: Vec<ViewCardInput> =
        scan.view_cards.into_iter().map(|(_, card)| card).collect();
    assert_eq!(view_cards.len(), 2);
    assert_eq!(
        compose_finished_reply_text(None, &view_cards),
        "First Card\n- Status: Ready\n\nSecond Card\n- Status: Done"
    );
    assert_eq!(
        compose_finished_reply_text(Some("Summary:"), &view_cards),
        "Summary:\n\nFirst Card\n- Status: Ready\n\nSecond Card\n- Status: Done"
    );
}

#[test]
fn view_card_link_actions_travel_as_text_instead_of_an_interactive_hint() {
    let card = |actions: serde_json::Value| {
        ViewCardInput::from_json_value(&serde_json::json!({
            "title": "Today's Hacker News",
            "body": [{
                "kind": "detail",
                "label": "Story",
                "value": "Rust 2.0",
                "url": "https://example.com/story",
            }],
            "actions": actions,
        }))
        .unwrap()
    };
    let link_only = card(serde_json::json!([
        {"kind": "link", "label": "Open home", "url": "https://news.ycombinator.com"}
    ]));
    assert!(!view_card_is_interactive(&link_only));
    assert!(view_card_is_interactive(&card(serde_json::json!([
        {"kind": "prompt", "text": "Summarize"}
    ]))));
    assert!(view_card_is_interactive(&card(serde_json::json!([
        {"kind": "copy", "label": "Copy", "text": "x"}
    ]))));
    // Tabs and folds render as their plain text; only footer actions need the client.
    let tabs = ViewCardInput::from_json_value(&serde_json::json!({
        "title": "Tabs",
        "body": [{
            "kind": "tabs",
            "items": [
                {"label": "One", "body": [{"kind": "text", "text": "first"}]},
                {"label": "Two", "body": [{"kind": "text", "text": "second"}]},
            ],
        }],
    }))
    .unwrap();
    assert!(!view_card_is_interactive(&tabs));

    let composed = compose_finished_reply_text_for(
        None,
        &[link_only.clone(), link_only],
        &[],
        Some("https://neha.example"),
        ChannelLocale::En,
    );
    assert_eq!(
        composed,
        "Today's Hacker News\n- Story: Rust 2.0 — https://example.com/story\n\n\
         Today's Hacker News\n- Story: Rust 2.0 — https://example.com/story\n\n\
         Open home: https://news.ycombinator.com"
    );
    assert!(
        !composed.contains("Open in Neha"),
        "a link-only Card adds no interactive hint: {composed}"
    );

    let prompted = compose_finished_reply_text_for(
        None,
        &[card(serde_json::json!([
            {"kind": "prompt", "text": "Summarize"}
        ]))],
        &[],
        Some("https://neha.example"),
        ChannelLocale::En,
    );
    assert!(
        prompted.contains("Open in Neha for interactive actions: https://neha.example"),
        "{prompted}"
    );
}

#[tokio::test]
async fn finished_run_merges_conversation_scoped_view_card_images_into_reply_files() {
    use neha::record::{Author, EventDraft, EventKind, RunFinished, VIEW_CARD_KIND};
    use neha_record_sql::store::AppendRequest;

    let directory = tempfile::tempdir().unwrap();
    let home = crate::home::Home::open(directory.path()).unwrap();
    let running = crate::space::start::start_with_clock(
        home,
        0,
        std::sync::Arc::new(neha_record::clock::ManualClock::default()),
    )
    .await
    .unwrap();
    let server = crate::server::test_support::server_for_test(&running);
    let owner = Id::new();
    let computer = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let board = Id::new();
    let trigger = Id::new();
    let run = Id::new();
    let reply = Id::new();
    let command = Id::new();
    let card_png = Id::new();
    let card_png2 = Id::new();
    let card_png3 = Id::new();
    let card_svg = Id::new();
    let foreign_png = Id::new();
    let message_files: Vec<Id> = (0..8).map(|_| Id::new()).collect();
    let file_added = |file: Id, chat: Id, name: &str, media_type: &str| {
        EventDraft::new(
            EventKind::FileAdded,
            Author::User(owner),
            serde_json::json!({
                "file": file,
                "chat": chat,
                "name": name,
                "media_type": media_type,
                "size": 12,
                "sha256": "a".repeat(64),
            }),
        )
    };
    let card_message = |body: serde_json::Value| {
        EventDraft::new(
            EventKind::MessageAdded,
            Author::Bot(bot),
            serde_json::json!({
                "message": Id::new(),
                "chat": chat,
                "text": "",
                "run": run,
                "card": {
                    "kind": VIEW_CARD_KIND,
                    "input": {"title": "Checkout", "body": body},
                },
            }),
        )
        .acting(owner)
    };
    let mut drafts = vec![
        EventDraft::new(
            EventKind::UserJoined,
            Author::User(owner),
            serde_json::json!({"display_name": "Ada", "is_admin": true}),
        ),
        EventDraft::new(
            EventKind::ComputerCreated,
            Author::User(owner),
            serde_json::json!({
                "computer": computer,
                "owner": owner,
                "kind": "hosted",
                "workspace": "/tmp/ws",
            }),
        ),
        EventDraft::new(
            EventKind::BotCreated,
            Author::User(owner),
            serde_json::json!({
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
            serde_json::json!({"chat": chat, "owner": owner, "bot": bot}),
        ),
        EventDraft::new(
            EventKind::BoardCreated,
            Author::User(owner),
            serde_json::json!({
                "board": board,
                "owner": owner,
                "name": "Roadmap",
                "standalone": true,
                "claimants": [],
                "tags": [],
            }),
        ),
    ];
    for file in &message_files {
        drafts.push(file_added(*file, chat, "report.txt", "text/plain"));
    }
    drafts.push(file_added(card_png, chat, "checkout.png", "image/png"));
    drafts.push(file_added(
        card_png2,
        chat,
        "order.png",
        "IMAGE/PNG; charset=binary",
    ));
    drafts.push(file_added(card_png3, chat, "cart.png", "image/png"));
    drafts.push(file_added(card_svg, chat, "diagram.svg", "image/svg+xml"));
    drafts.push(file_added(foreign_png, board, "board.png", "image/png"));
    let mut reply_file_ids = message_files.clone();
    reply_file_ids.push(card_png);
    drafts.extend([
        EventDraft::new(
            EventKind::MessageAdded,
            Author::User(owner),
            serde_json::json!({"message": trigger, "chat": chat, "text": "check the order"}),
        ),
        EventDraft::new(
            EventKind::RunQueued,
            Author::Bot(bot),
            serde_json::json!({
                "run": run,
                "chat": chat,
                "bot": bot,
                "command": command,
                "message": trigger,
            }),
        )
        .acting(owner),
        EventDraft::new(
            EventKind::RunStarted,
            Author::Bot(bot),
            serde_json::json!({
                "run": run,
                "chat": chat,
                "bot": bot,
                "command": command,
                "message": trigger,
            }),
        )
        .acting(owner),
        EventDraft::new(
            EventKind::MessageAdded,
            Author::Bot(bot),
            serde_json::json!({
                "message": reply,
                "chat": chat,
                "text": "Done",
                "run": run,
                "files": reply_file_ids,
            }),
        )
        .acting(owner)
        .at_version(5),
        // The cap (10) is already reached after the first embedded image; the
        // SVG is refused by type, the Board File by scope, and `card_png` is
        // already on the reply, so only the first two card images can join.
        card_message(serde_json::json!([
            {"kind": "image", "file_id": card_png2},
            {"kind": "image", "file_id": card_svg},
            {"kind": "image", "file_id": foreign_png},
        ])),
        card_message(serde_json::json!([
            {"kind": "image", "file_id": card_png},
            {"kind": "image", "file_id": card_png3},
        ])),
        EventDraft::new(
            EventKind::RunFinished,
            Author::Bot(bot),
            serde_json::json!({"run": run, "status": "succeeded", "reply": reply}),
        )
        .acting(owner),
    ]);
    server
        .plane
        .store
        .append(AppendRequest::new(
            Id::new(),
            format!("channel-view-card-images-{run}"),
            drafts,
        ))
        .await
        .expect("append the Run with embedded view Card images");

    let finished: RunFinished =
        serde_json::from_value(serde_json::json!({"run": run, "status": "succeeded"})).unwrap();
    let finished = finished_run(server, &finished, None)
        .await
        .expect("the Run has a reply");
    let mut expected = message_files.clone();
    expected.extend([card_png, card_png2]);
    assert_eq!(
        finished
            .reply_files
            .iter()
            .map(|file| file.id)
            .collect::<Vec<_>>(),
        expected,
        "only safe raster images of the Run's own Conversation join the reply Files, \
         deduplicated and within the message File cap"
    );
    assert!(
        finished
            .reply_files
            .iter()
            .all(|file| file.id != card_svg && file.id != foreign_png && file.id != card_png3),
        "SVG, foreign-conversation, and over-cap images stay out"
    );

    running.shutdown().await;
}

struct FinishedAutomationRun<'a> {
    run: Id,
    status: &'a str,
    error: Option<&'a str>,
    reply: Option<(Id, &'a str)>,
}

async fn append_finished_automation_run(
    server: &crate::server::SpaceServer,
    owner: Id,
    bot: Id,
    chat: Id,
    trigger: Id,
    finished_run: FinishedAutomationRun<'_>,
) {
    use neha::record::{Author, EventDraft, EventKind, RunOrigin};
    use neha_record_sql::store::AppendRequest;

    let FinishedAutomationRun {
        run,
        status,
        error,
        reply,
    } = finished_run;
    let command = Id::new();
    let mut drafts = vec![
        EventDraft::new(
            EventKind::RunQueued,
            Author::Bot(bot),
            serde_json::json!({
                "run": run,
                "chat": chat,
                "bot": bot,
                "command": command,
                "message": trigger,
                "origin": RunOrigin::Automation,
                "allow_silent": true,
            }),
        )
        .acting(owner),
        EventDraft::new(
            EventKind::RunStarted,
            Author::Bot(bot),
            serde_json::json!({
                "run": run,
                "chat": chat,
                "bot": bot,
                "command": command,
                "message": trigger,
            }),
        )
        .acting(owner),
    ];
    if let Some((reply, text)) = reply {
        drafts.push(
            EventDraft::new(
                EventKind::MessageAdded,
                Author::Bot(bot),
                serde_json::json!({
                    "message": reply,
                    "chat": chat,
                    "text": text,
                    "run": run,
                    "mentions": [],
                }),
            )
            .acting(owner),
        );
    }
    let mut finished = serde_json::json!({"run": run, "status": status});
    if let Some((reply, _)) = reply {
        finished["reply"] = serde_json::json!(reply);
    }
    if let Some(error) = error {
        finished["error"] = serde_json::json!(error);
    }
    drafts.push(EventDraft::new(EventKind::RunFinished, Author::Bot(bot), finished).acting(owner));
    server
        .plane
        .store
        .append(AppendRequest::new(
            Id::new(),
            format!("channel-run-{run}"),
            drafts,
        ))
        .await
        .expect("append the finished run");
}

#[tokio::test]
async fn a_silent_automation_run_sends_no_channel_message() {
    use neha::record::{Author, EventDraft, EventKind, RunFinished};
    use neha_record_sql::store::AppendRequest;

    let directory = tempfile::tempdir().unwrap();
    let home = crate::home::Home::open(directory.path()).unwrap();
    let running = crate::space::start::start_with_clock(
        home,
        0,
        std::sync::Arc::new(neha_record::clock::ManualClock::default()),
    )
    .await
    .unwrap();
    let server = crate::server::test_support::server_for_test(&running);
    let owner = Id::new();
    let computer = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let trigger = Id::new();
    server
        .plane
        .store
        .append(AppendRequest::new(
            Id::new(),
            "channel-silent-automation-setup".to_owned(),
            vec![
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(owner),
                    serde_json::json!({"display_name": "Ada", "is_admin": true}),
                ),
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(owner),
                    serde_json::json!({
                        "computer": computer,
                        "owner": owner,
                        "kind": "hosted",
                        "workspace": "/tmp/ws",
                    }),
                ),
                EventDraft::new(
                    EventKind::BotCreated,
                    Author::User(owner),
                    serde_json::json!({
                        "bot": bot,
                        "owner": owner,
                        "name": "Watcher",
                        "computer": computer,
                        "chat": chat,
                    }),
                ),
                EventDraft::new(
                    EventKind::ChatCreated,
                    Author::User(owner),
                    serde_json::json!({"chat": chat, "owner": owner, "bot": bot}),
                ),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    serde_json::json!({"message": trigger, "chat": chat, "text": "daily check"}),
                ),
            ],
        ))
        .await
        .expect("seed the Chat");

    let silent_run = Id::new();
    append_finished_automation_run(
        server,
        owner,
        bot,
        chat,
        trigger,
        FinishedAutomationRun {
            run: silent_run,
            status: "succeeded",
            error: None,
            reply: None,
        },
    )
    .await;
    let silent: RunFinished =
        serde_json::from_value(serde_json::json!({"run": silent_run, "status": "succeeded"}))
            .unwrap();
    assert!(
        finished_run(server, &silent, None).await.is_none(),
        "a silent Automation Run has nothing to send to the phone"
    );

    let failed_run = Id::new();
    append_finished_automation_run(
        server,
        owner,
        bot,
        chat,
        trigger,
        FinishedAutomationRun {
            run: failed_run,
            status: "failed",
            error: Some("boom"),
            reply: None,
        },
    )
    .await;
    let failed: RunFinished = serde_json::from_value(
        serde_json::json!({"run": failed_run, "status": "failed", "error": "boom"}),
    )
    .unwrap();
    let failed = finished_run(server, &failed, None)
        .await
        .expect("a failed Automation Run still reaches the phone");
    assert_eq!((failed.chat, failed.bot), (chat, bot));

    let answered_run = Id::new();
    let reply = Id::new();
    append_finished_automation_run(
        server,
        owner,
        bot,
        chat,
        trigger,
        FinishedAutomationRun {
            run: answered_run,
            status: "succeeded",
            error: None,
            reply: Some((reply, "all clear")),
        },
    )
    .await;
    let answered: RunFinished = serde_json::from_value(
        serde_json::json!({"run": answered_run, "status": "succeeded", "reply": reply}),
    )
    .unwrap();
    let answered = finished_run(server, &answered, None)
        .await
        .expect("an answered Automation Run reaches the phone");
    assert_eq!((answered.chat, answered.bot), (chat, bot));

    running.shutdown().await;
}

fn skill_save_waiting_card(updated: bool) -> WaitingCard {
    WaitingCard::SkillSave {
        source: "Ada".to_owned(),
        tag: "#S1a2b3c4d".to_owned(),
        title: "整理 RAW 照片".to_owned(),
        description: "按日期整理相机文件夹。".to_owned(),
        summary_steps: vec!["读取相机文件夹".to_owned(), "按日期归档照片".to_owned()],
        scope: SkillLibrary::Space,
        script_names: vec!["sort.py".to_owned()],
        reasons: vec![
            neha::record::SkillSaveReason::Scripts,
            neha::record::SkillSaveReason::ExternalContent,
        ],
        updated,
    }
}

#[test]
fn a_pending_skill_draft_renders_its_steps_reminders_scope_and_tag_commands() {
    let zh = waiting_text(&skill_save_waiting_card(false));
    for expected in [
        "[Ada] 记住这项技能 (#S1a2b3c4d)",
        "标题：整理 RAW 照片",
        "用途：按日期整理相机文件夹。",
        "步骤：",
        "1. 读取相机文件夹",
        "2. 按日期归档照片",
        "包含 1 个脚本（sort.py），首次在你的电脑运行时仍会向你确认。",
        "本次任务读取了外部内容，请确认步骤无误后再保存。",
        "将保存到当前 Space。",
        "回复 1 #S1a2b3c4d 保存，回复 0 #S1a2b3c4d 取消。",
    ] {
        assert!(zh.contains(expected), "missing {expected:?} in:\n{zh}");
    }
    for jargon in ["SKILL.md", "YAML", "frontmatter", "slug"] {
        assert!(
            !zh.contains(jargon),
            "unexpected jargon {jargon:?} in:\n{zh}"
        );
    }

    let en = waiting_text_for(&skill_save_waiting_card(false), ChannelLocale::En);
    for expected in [
        "[Ada] Remember this skill (#S1a2b3c4d)",
        "Title: 整理 RAW 照片",
        "Purpose: 按日期整理相机文件夹。",
        "Steps:",
        "1. 读取相机文件夹",
        "Includes 1 script(s) (sort.py); you will still be asked before they run on your computer the first time.",
        "This task read external content; check the steps before saving.",
        "Saves to the current Space.",
        "Reply 1 #S1a2b3c4d to save, 0 #S1a2b3c4d to dismiss.",
    ] {
        assert!(en.contains(expected), "missing {expected:?} in:\n{en}");
    }

    let updated = waiting_text(&skill_save_waiting_card(true));
    assert!(
        updated.contains("[Ada] 更新已有技能 (#S1a2b3c4d)"),
        "{updated}"
    );

    let bot_scope = waiting_text(&WaitingCard::SkillSave {
        source: "Ada".to_owned(),
        tag: "#Sdeadbeef".to_owned(),
        title: "周报".to_owned(),
        description: "每周整理进展。".to_owned(),
        summary_steps: vec!["收集进展".to_owned(), "生成周报".to_owned()],
        scope: SkillLibrary::Bot,
        script_names: Vec::new(),
        reasons: vec![neha::record::SkillSaveReason::ExternalContent],
        updated: false,
    });
    assert!(bot_scope.contains("将保存到当前 Bot。"), "{bot_scope}");
    assert!(!bot_scope.contains("脚本"), "{bot_scope}");
}

#[test]
fn a_merged_batch_lists_a_skill_draft_with_its_tag_guide() {
    let cards = [
        BatchCard::SkillSave {
            source: "Ada".to_owned(),
            tag: "#S1a2b3c4d".to_owned(),
            title: "整理 RAW 照片".to_owned(),
            scripts: 1,
            updated: false,
            cross_bot: false,
        },
        BatchCard::SkillSave {
            source: "Ada".to_owned(),
            tag: "#Sdeadbeef".to_owned(),
            title: "周报".to_owned(),
            scripts: 0,
            updated: true,
            cross_bot: false,
        },
    ];
    let zh = batch_waiting_text_for(&cards, ChannelLocale::Zh);
    assert!(
        zh.contains("[Ada] 待确认技能 (#S1a2b3c4d) 整理 RAW 照片 含 1 个脚本"),
        "{zh}"
    );
    assert!(
        zh.contains("[Ada] 待确认技能 (#Sdeadbeef) 周报（更新已有技能）"),
        "{zh}"
    );
    assert!(
        zh.contains("技能：回复 1 #S1a2b3c4d 保存，0 #S1a2b3c4d 取消"),
        "{zh}"
    );
    assert!(
        zh.contains("技能：回复 1 #Sdeadbeef 保存，0 #Sdeadbeef 取消"),
        "{zh}"
    );

    let en = batch_waiting_text_for(&cards, ChannelLocale::En);
    assert!(
        en.contains("[Ada] Skill (#S1a2b3c4d) 整理 RAW 照片 1 script(s)"),
        "{en}"
    );
    assert!(
        en.contains("Skill: reply 1 #S1a2b3c4d to save, 0 #S1a2b3c4d to dismiss"),
        "{en}"
    );
}

fn skill_save_event(
    state: SkillSaveCardState,
    author: Author,
    acting: Option<Id>,
    run: Option<Id>,
) -> Event {
    let chat = Id::new();
    let message = Id::new();
    let reference = SkillSaveCardReference {
        state,
        draft: "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef".to_owned(),
        name: "sort-raw-photos".to_owned(),
        title: "Sort RAW photos".to_owned(),
        description: "Sort a camera folder by date.".to_owned(),
        summary_steps: vec!["Read the folder".to_owned(), "Move photos".to_owned()],
        scope: SkillLibrary::Bot,
        script_names: vec!["sort.py".to_owned()],
        reasons: vec![neha::record::SkillSaveReason::Scripts],
        skill: matches!(
            state,
            SkillSaveCardState::Saved | SkillSaveCardState::Undone
        )
        .then(Id::new),
        updated: false,
        snapshot: matches!(state, SkillSaveCardState::Saved)
            .then(|| "fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210".to_owned()),
    };
    let mut data = serde_json::json!({
        "message": message,
        "chat": chat,
        "text": "",
        "card": {
            "kind": SKILL_SAVE_CARD_KIND,
            "input": serde_json::to_value(&reference).unwrap(),
        },
    });
    if let Some(run) = run {
        data["run"] = serde_json::json!(run);
    }
    Event {
        seq: Seq::from_i64(7).unwrap(),
        kind: EventKind::MessageAdded,
        version: 1,
        at: Timestamp::UNIX_EPOCH,
        author,
        acting,
        command: None,
        data,
    }
}

#[test]
fn a_message_event_stages_a_pending_skill_draft_for_the_waiting_queue() {
    let bot = Id::new();
    let owner = Id::new();
    let run = Id::new();
    let event = skill_save_event(
        SkillSaveCardState::Pending,
        Author::Bot(bot),
        Some(owner),
        Some(run),
    );
    assert!(is_pending_skill_save_event(&event));
    let payload = skill_save_pending_event(&event).expect("the pending Card waits");
    assert_eq!(payload.bot, bot);
    assert_eq!(payload.acting, owner);
    assert_eq!(payload.run, run);
    let key = payload.key();
    match payload.card {
        PendingCard::SkillSave {
            message,
            acting,
            draft,
            title,
            summary_steps,
            scope,
            script_names,
            reasons,
            updated,
            ..
        } => {
            assert_eq!(key, message, "the Card Message deduplicates the wait");
            assert_eq!(acting, owner);
            assert_eq!(draft.len(), 64);
            assert_eq!(title, "Sort RAW photos");
            assert_eq!(summary_steps.len(), 2);
            assert_eq!(scope, SkillLibrary::Bot);
            assert_eq!(script_names, vec!["sort.py".to_owned()]);
            assert_eq!(reasons, vec![neha::record::SkillSaveReason::Scripts]);
            assert!(!updated);
        }
        _ => panic!("a MessageAdded skill_save Card must parse as a SkillSave wait"),
    }

    // A terminal state Card never joins the waiting queue, and a plain Message
    // without a Card never reaches the probe.
    for state in [
        SkillSaveCardState::Saved,
        SkillSaveCardState::Replaced,
        SkillSaveCardState::Dismissed,
        SkillSaveCardState::Undone,
    ] {
        let terminal = skill_save_event(state, Author::Bot(bot), Some(owner), Some(run));
        assert!(!is_pending_skill_save_event(&terminal), "{state:?}");
        assert!(skill_save_pending_event(&terminal).is_none(), "{state:?}");
    }
    let no_run = skill_save_event(
        SkillSaveCardState::Pending,
        Author::Bot(bot),
        Some(owner),
        None,
    );
    assert!(skill_save_pending_event(&no_run).is_none());
    let user_authored = skill_save_event(
        SkillSaveCardState::Pending,
        Author::User(owner),
        Some(owner),
        Some(run),
    );
    assert!(skill_save_pending_event(&user_authored).is_none());
    let plain = Event {
        seq: Seq::from_i64(8).unwrap(),
        kind: EventKind::MessageAdded,
        version: 1,
        at: Timestamp::UNIX_EPOCH,
        author: Author::Bot(bot),
        acting: Some(owner),
        command: None,
        data: serde_json::json!({"message": Id::new(), "chat": Id::new(), "text": "hi"}),
    };
    assert!(!is_pending_skill_save_event(&plain));
    assert!(skill_save_pending_event(&plain).is_none());
}

fn skill_save_payload(run: Id, chat: Id, bot: Id, acting: Id, message: Id) -> WaitingPayload {
    WaitingPayload {
        run,
        chat,
        thread: None,
        bot,
        acting,
        source: "Ada".to_owned(),
        card: PendingCard::SkillSave {
            message,
            acting,
            draft: "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef".to_owned(),
            title: "Sort RAW photos".to_owned(),
            description: "Sort a camera folder by date.".to_owned(),
            summary_steps: vec!["Read the folder".to_owned(), "Move photos".to_owned()],
            scope: SkillLibrary::Bot,
            script_names: vec!["sort.py".to_owned()],
            reasons: vec![neha::record::SkillSaveReason::Scripts],
            updated: false,
        },
    }
}

#[test]
fn a_pending_skill_draft_reaches_only_its_chat_owner_and_never_a_shared_container() {
    use crate::commands::fixtures::{bot_view, run_view};
    let owner = Id::new();
    let other = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let run = Id::new();
    let message = Id::new();
    let mut state = State::default();
    for user in [owner, other] {
        state.users.insert(
            user,
            neha_record::state::UserView {
                id: user,
                display_name: format!("User {user}"),
                role: neha::role::Role::Member,
                authenticator: false,
            },
        );
    }
    let mut bot_view = bot_view();
    bot_view.id = bot;
    bot_view.owner = owner;
    state.bots.insert(bot, bot_view);
    state.chats.insert(
        chat,
        ChatView {
            id: chat,
            owner,
            bot,
            status: neha_record::state::ChatStatus::Idle,
            active_run: None,
            plan: None,
            waiting: None,
            background: None,
            last_message_preview: None,
            work_plan: None,
            work_plan_summary: None,
        },
    );
    let mut run_view = run_view(None);
    run_view.id = run;
    run_view.chat = chat;
    run_view.bot = bot;
    run_view.acting = owner;
    state.runs.insert(run, run_view);

    let payload = skill_save_payload(run, chat, bot, owner, message);
    let pending = CardFacts {
        skill_save_pending: true,
        ..CardFacts::default()
    };
    assert_eq!(
        waiting_recipients_with(&state, &payload, &pending),
        vec![owner]
    );
    // The latest recorded Card for the draft is no longer pending.
    assert!(
        waiting_recipients_with(&state, &payload, &CardFacts::default()).is_empty(),
        "a settled or unreadable draft is not delivered"
    );
    // Another User in the same 1:1 Chat is never the recipient.
    let mut wrong_owner = payload.clone();
    wrong_owner.acting = other;
    assert!(waiting_recipients_with(&state, &wrong_owner, &pending).is_empty());

    // A flush re-checks both the owner and the latest state.
    assert!(
        ready_waiting(
            &state,
            &payload,
            other,
            ContainerKind::Chat,
            Some(bot),
            &pending,
        )
        .is_none()
    );
    assert!(
        ready_waiting(
            &state,
            &payload,
            owner,
            ContainerKind::Chat,
            Some(bot),
            &CardFacts::default(),
        )
        .is_none()
    );
    let ready = ready_waiting(
        &state,
        &payload,
        owner,
        ContainerKind::Chat,
        Some(bot),
        &pending,
    )
    .expect("the owner may answer the pending draft");
    assert!(matches!(ready.card, PendingCard::SkillSave { .. }));

    // A Group or Board never receives a Skill draft, whatever the author.
    let fixture = permission_fixture();
    for shared in [fixture.board, fixture.group] {
        let payload = skill_save_payload(
            fixture.board_run,
            shared,
            fixture.bot,
            fixture.owner,
            Id::new(),
        );
        assert!(
            waiting_recipients_with(fixture.state.hot(), &payload, &pending).is_empty(),
            "a Skill draft never reaches a shared container"
        );
        assert!(
            ready_waiting(
                fixture.state.hot(),
                &payload,
                fixture.owner,
                ContainerKind::Board,
                Some(fixture.bot),
                &pending,
            )
            .is_none()
        );
    }
}
#[test]
fn a_waiting_card_follows_the_users_attention() {
    // A channel-started Run always answers on its own connection, unless the
    // User already took it over in Neha and watches that Chat.
    assert_eq!(
        waiting_route(true, false, false, false, false),
        WaitingRoute::Origin
    );
    assert_eq!(
        waiting_route(true, true, false, true, false),
        WaitingRoute::Origin,
        "a takeover with the User elsewhere still reaches the channel"
    );
    assert_eq!(
        waiting_route(true, true, true, true, false),
        WaitingRoute::Suppressed,
        "a channel Run the User answers in Neha stays quiet"
    );
    // A proactive card is dropped while the User looks at its Conversation,
    // held for the escalation window while a lease elsewhere is fresh, and
    // batched ordinarily once the User has left.
    assert_eq!(
        waiting_route(false, false, true, true, false),
        WaitingRoute::Suppressed
    );
    assert_eq!(
        waiting_route(false, false, false, true, false),
        WaitingRoute::Escalating,
        "a desktop that lost focus holds the card for the escalation window"
    );
    assert_eq!(
        waiting_route(false, false, false, false, false),
        WaitingRoute::Immediate
    );
    assert_eq!(
        waiting_route(false, false, false, false, true),
        WaitingRoute::Escalating,
        "a startup scan holds a proactive card for the desktop to reconnect"
    );
    // A takeover alone never suppresses a proactive card: only the Run the
    // channel started remembers that marker.
    assert_eq!(
        waiting_route(false, true, false, false, false),
        WaitingRoute::Immediate
    );
}

#[test]
fn a_waiting_card_in_a_thread_is_suppressed_only_while_that_thread_is_viewed() {
    let fixture = permission_fixture();
    let thread2 = Id::new();
    let mut payload = question_payload(
        fixture.question_run,
        fixture.board,
        fixture.bot,
        fixture.owner,
        fixture.question,
    );
    payload.thread = Some(thread2);
    let ready = ready_waiting(
        fixture.state.hot(),
        &payload,
        fixture.owner,
        ContainerKind::Board,
        Some(fixture.bot),
        &card_facts_from_state(&fixture.state, &payload.card),
    )
    .expect("the owner may answer the Board Question");
    let chat = ready.chat;
    let resolved_thread = ready.thread.expect("the waiting entry keeps its Thread");
    assert_eq!(
        resolved_thread, thread2,
        "the resolved waiting entry keeps its Thread"
    );

    let presence = crate::presence::Presence::default();
    let connection = Id::new();
    presence.connect(fixture.owner, Id::new(), connection, None);
    // Viewing Thread 1 neither covers Thread 2 nor its waiting card.
    let thread1 = Id::new();
    presence.report_thread(fixture.owner, connection, true, Some(chat), Some(thread1));
    assert!(waiting_presence_viewing(
        &presence,
        fixture.owner,
        chat,
        Some(thread1)
    ));
    assert!(!waiting_presence_viewing(
        &presence,
        fixture.owner,
        chat,
        Some(resolved_thread)
    ));
    assert!(!waiting_presence_suppressed(
        &presence,
        fixture.owner,
        chat,
        Some(resolved_thread)
    ));
    // Viewing the Group main stream does not count as viewing Thread 2.
    presence.report_thread(fixture.owner, connection, true, Some(chat), None);
    let viewing = waiting_presence_viewing(&presence, fixture.owner, chat, Some(resolved_thread));
    let suppressed =
        waiting_presence_suppressed(&presence, fixture.owner, chat, Some(resolved_thread));
    assert!(!viewing);
    assert!(!suppressed);
    assert_eq!(
        waiting_route(
            false,
            false,
            viewing,
            presence.has_active_lease(fixture.owner),
            false
        ),
        WaitingRoute::Escalating,
        "a fresh lease elsewhere holds the Thread card instead of suppressing it"
    );
    assert_eq!(
        delivery_decision(DeliveryInput {
            origin: false,
            kind: DeliveryKind::Waiting,
            suppressed,
            muted: false,
            mode: SyncMode::Smart,
            window_open: true,
            active: true,
        }),
        Delivery::Proactive,
        "the Thread card is still delivered when the User watches the main stream"
    );

    // Viewing Thread 2 itself suppresses its waiting card.
    presence.report_thread(
        fixture.owner,
        connection,
        true,
        Some(chat),
        Some(resolved_thread),
    );
    let viewing = waiting_presence_viewing(&presence, fixture.owner, chat, Some(resolved_thread));
    let suppressed =
        waiting_presence_suppressed(&presence, fixture.owner, chat, Some(resolved_thread));
    assert!(viewing);
    assert!(suppressed);
    assert_eq!(
        waiting_route(false, false, viewing, true, false),
        WaitingRoute::Suppressed
    );
    assert_eq!(
        delivery_decision(DeliveryInput {
            origin: false,
            kind: DeliveryKind::Waiting,
            suppressed,
            muted: false,
            mode: SyncMode::Smart,
            window_open: true,
            active: true,
        }),
        Delivery::Skip
    );
}

#[tokio::test]
async fn waiting_payload_reads_the_runs_thread() {
    use neha::record::{Author, EventDraft, EventKind};
    use neha_record_sql::store::AppendRequest;

    let directory = tempfile::tempdir().unwrap();
    let home = crate::home::Home::open(directory.path()).unwrap();
    let running = crate::space::start::start_with_clock(
        home,
        0,
        std::sync::Arc::new(neha_record::clock::ManualClock::default()),
    )
    .await
    .unwrap();
    let server = crate::server::test_support::server_for_test(&running);
    let owner = Id::new();
    let computer = Id::new();
    let bot = Id::new();
    let group = Id::new();
    let root = Id::new();
    let reply = Id::new();
    let run = Id::new();
    let card = Id::new();
    let question = Id::new();
    let appended = server
        .plane
        .store
        .append(AppendRequest::new(
            Id::new(),
            "waiting-payload-thread".to_owned(),
            vec![
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(owner),
                    serde_json::json!({"display_name": "Ada", "is_admin": true}),
                ),
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(owner),
                    serde_json::json!({
                        "computer": computer,
                        "owner": owner,
                        "kind": "hosted",
                        "workspace": "/tmp/ws",
                    }),
                ),
                EventDraft::new(
                    EventKind::BotCreated,
                    Author::User(owner),
                    serde_json::json!({
                        "bot": bot,
                        "owner": owner,
                        "name": "Scout",
                        "computer": computer,
                        "chat": Id::new(),
                    }),
                ),
                EventDraft::new(
                    EventKind::GroupCreated,
                    Author::User(owner),
                    serde_json::json!({"group": group, "owner": owner, "name": "Team"}),
                ),
                EventDraft::new(
                    EventKind::GroupGrantSet,
                    Author::User(owner),
                    serde_json::json!({
                        "group": group,
                        "principal": {"kind": "bot", "id": bot},
                        "role": "post",
                    }),
                ),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    serde_json::json!({"message": root, "chat": group, "text": "thread root"}),
                ),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    serde_json::json!({
                        "message": reply,
                        "chat": group,
                        "text": "work in thread 2",
                        "reply_to": root,
                    }),
                ),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    serde_json::json!({
                        "run": run,
                        "chat": group,
                        "bot": bot,
                        "command": Id::new(),
                        "message": reply,
                        "settles_command": false,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    serde_json::json!({
                        "run": run,
                        "chat": group,
                        "bot": bot,
                        "command": Id::new(),
                        "message": reply,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::Bot(bot),
                    serde_json::json!({
                        "message": card,
                        "chat": group,
                        "text": "Pick a time",
                        "run": run,
                        "reply_to": root,
                        "card": {
                            "kind": "question",
                            "question": question,
                            "input": {"text": "Pick a time"},
                        },
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::QuestionRequested,
                    Author::Bot(bot),
                    serde_json::json!({
                        "question": question,
                        "message": card,
                        "run": run,
                        "chat": group,
                        "bot": bot,
                        "acting": owner,
                        "step": 1,
                        "index": 0,
                        "call": "ask",
                        "input": {"text": "Pick a time"},
                    }),
                )
                .acting(owner),
            ],
        ))
        .await
        .expect("seed the threaded Question");
    let event = appended
        .events
        .iter()
        .find(|event| event.kind == EventKind::QuestionRequested)
        .expect("the QuestionRequested event")
        .clone();
    let payload = waiting_payload(server, &event)
        .await
        .expect("the pending Question parses");
    assert_eq!(
        payload.thread,
        Some(root),
        "the waiting payload names the Run's Thread"
    );
    running.shutdown().await;
}

#[tokio::test]
async fn restart_pending_scan_keeps_a_thread_card_scoped_to_its_thread() {
    use crate::channel::batch::{WAITING_BATCH_WINDOW_US, WAITING_ESCALATION_WINDOW_US};
    use neha::record::{Author, EventDraft, EventKind};
    use neha_record_sql::store::AppendRequest;

    let directory = tempfile::tempdir().unwrap();
    let home = crate::home::Home::open(directory.path()).unwrap();
    let clock = std::sync::Arc::new(neha::clock::ManualClock::default());
    let mut options = crate::server::SpaceOptions::from_env(home).unwrap();
    options.clock = clock;
    options.fast_sqlite_for_test = true;
    options.workers = crate::config::WorkerPlan::LocalOnly;
    let server = Arc::new(
        crate::server::SpaceServer::open_with(options)
            .await
            .unwrap(),
    );
    let owner = Id::new();
    let computer = Id::new();
    let bot = Id::new();
    let group = Id::new();
    let root = Id::new();
    let reply = Id::new();
    let run = Id::new();
    let card = Id::new();
    let question = Id::new();
    server
        .plane
        .store
        .append(AppendRequest::new(
            Id::new(),
            "pending-thread-scan",
            vec![
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(owner),
                    serde_json::json!({"display_name": "Ada", "is_admin": true}),
                ),
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(owner),
                    serde_json::json!({
                        "computer": computer,
                        "owner": owner,
                        "kind": "hosted",
                        "workspace": "/tmp/ws",
                    }),
                ),
                EventDraft::new(
                    EventKind::BotCreated,
                    Author::User(owner),
                    serde_json::json!({
                        "bot": bot,
                        "owner": owner,
                        "name": "Scout",
                        "computer": computer,
                        "chat": Id::new(),
                    }),
                ),
                EventDraft::new(
                    EventKind::GroupCreated,
                    Author::User(owner),
                    serde_json::json!({"group": group, "owner": owner, "name": "Team"}),
                ),
                EventDraft::new(
                    EventKind::GroupGrantSet,
                    Author::User(owner),
                    serde_json::json!({
                        "group": group,
                        "principal": {"kind": "bot", "id": bot},
                        "role": "post",
                    }),
                ),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    serde_json::json!({"message": root, "chat": group, "text": "thread root"}),
                ),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    serde_json::json!({
                        "message": reply,
                        "chat": group,
                        "text": "work in thread",
                        "reply_to": root,
                    }),
                ),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    serde_json::json!({
                        "run": run,
                        "chat": group,
                        "bot": bot,
                        "command": Id::new(),
                        "message": reply,
                        "settles_command": false,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    serde_json::json!({
                        "run": run,
                        "chat": group,
                        "bot": bot,
                        "command": Id::new(),
                        "message": reply,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::Bot(bot),
                    serde_json::json!({
                        "message": card,
                        "chat": group,
                        "text": "Pick a time",
                        "run": run,
                        "reply_to": root,
                        "card": {
                            "kind": "question",
                            "question": question,
                            "input": {"text": "Pick a time"},
                        },
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::QuestionRequested,
                    Author::Bot(bot),
                    serde_json::json!({
                        "question": question,
                        "message": card,
                        "run": run,
                        "chat": group,
                        "bot": bot,
                        "acting": owner,
                        "step": 1,
                        "index": 0,
                        "call": "ask",
                        "input": {"text": "Pick a time"},
                    }),
                )
                .acting(owner),
            ],
        ))
        .await
        .unwrap();
    let connection = seed_connection_on(
        &server,
        owner,
        Some(bot),
        "weixin",
        "http://127.0.0.1:9".to_owned(),
        "wx-user",
        "token-1",
    )
    .await;
    server.channels.ensure_loaded().await.unwrap();
    server
        .channels
        .refresh_connection(connection)
        .await
        .unwrap();

    // Viewing another Thread keeps the card eligible; only viewing the card's
    // exact Thread suppresses it, proving the startup scan filled its Thread.
    let other_thread = Id::new();
    server
        .presence
        .report_thread(owner, Id::new(), true, Some(group), Some(other_thread));
    let mut waiting = WaitingBatch::new(WAITING_BATCH_WINDOW_US);
    let mut escalating = WaitingBatch::new(WAITING_ESCALATION_WINDOW_US);
    enqueue_pending_cards(&server, &mut waiting, &mut escalating).await;
    assert_eq!(
        waiting.len(),
        0,
        "a startup-scanned card enters the escalation window"
    );
    assert_eq!(
        escalating.len(),
        1,
        "viewing another Thread must not suppress the card"
    );

    server
        .presence
        .report_thread(owner, Id::new(), true, Some(group), Some(root));
    let mut waiting = WaitingBatch::new(WAITING_BATCH_WINDOW_US);
    let mut escalating = WaitingBatch::new(WAITING_ESCALATION_WINDOW_US);
    enqueue_pending_cards(&server, &mut waiting, &mut escalating).await;
    assert_eq!(waiting.len(), 0);
    assert_eq!(
        escalating.len(),
        0,
        "viewing the card's exact Thread suppresses it"
    );
    server.close();
    server.store.checkpoint().await.unwrap();
}

#[tokio::test]
async fn delivery_pool_caps_in_flight_tasks_and_stops_interrupting_backpressure() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    use tokio::sync::broadcast;

    let (stopping, _) = broadcast::channel::<()>(4);
    let mut pool = super::DeliveryPool::new(stopping.subscribe());
    let mut releases = Vec::new();
    let completed = Arc::new(AtomicUsize::new(0));
    for _ in 0..super::MAX_IN_FLIGHT_DELIVERIES {
        let (release, wait) = tokio::sync::oneshot::channel::<()>();
        releases.push(release);
        let completed = Arc::clone(&completed);
        pool.spawn(async move {
            let _ = wait.await;
            completed.fetch_add(1, Ordering::SeqCst);
        })
        .await;
    }
    assert_eq!(pool.set.len(), super::MAX_IN_FLIGHT_DELIVERIES);

    let ran = Arc::new(AtomicUsize::new(0));
    {
        let ran = Arc::clone(&ran);
        let mut spawn = Box::pin(pool.spawn(async move {
            ran.fetch_add(1, Ordering::SeqCst);
        }));
        assert!(
            tokio::time::timeout(Duration::from_millis(20), &mut spawn)
                .await
                .is_err(),
            "a delivery at the cap waits for a slot instead of spawning unbounded work"
        );
    }

    releases.remove(0).send(()).unwrap();
    while completed.load(Ordering::SeqCst) == 0 {
        tokio::task::yield_now().await;
    }
    {
        let ran = Arc::clone(&ran);
        pool.spawn(async move {
            ran.fetch_add(1, Ordering::SeqCst);
        })
        .await;
    }
    while ran.load(Ordering::SeqCst) == 0 {
        tokio::task::yield_now().await;
    }
    assert_eq!(ran.load(Ordering::SeqCst), 1);
    assert_eq!(pool.set.len(), super::MAX_IN_FLIGHT_DELIVERIES);

    // Shutdown interrupts the backpressure wait and refuses new work.
    let (release, wait) = tokio::sync::oneshot::channel::<()>();
    releases.push(release);
    pool.spawn(async move {
        let _ = wait.await;
    })
    .await;
    assert_eq!(pool.set.len(), super::MAX_IN_FLIGHT_DELIVERIES);
    let _ = stopping.send(());
    {
        let ran = Arc::clone(&ran);
        tokio::time::timeout(
            Duration::from_millis(20),
            pool.spawn(async move {
                ran.fetch_add(1, Ordering::SeqCst);
            }),
        )
        .await
        .expect("the stop signal interrupts a saturated pool");
    }
    assert!(pool.stopped);
    assert_eq!(ran.load(Ordering::SeqCst), 1);
}

#[test]
fn typing_flights_are_single_flight_per_connection() {
    let connection = Id::new();
    let first = super::keepalive::TypingFlightGuard::acquire(connection)
        .expect("the first typing request owns the connection");
    assert!(
        super::keepalive::TypingFlightGuard::acquire(connection).is_none(),
        "a second typing request on the same connection is skipped"
    );
    let other = super::keepalive::TypingFlightGuard::acquire(Id::new())
        .expect("another connection keeps its own flight");
    drop(first);
    let again = super::keepalive::TypingFlightGuard::acquire(connection)
        .expect("the connection is free after the first flight ends");
    drop(again);
    drop(other);
}

#[test]
fn task_status_cards_degrade_to_plain_text_without_ids_or_entity_uris() {
    use neha::record::{
        TaskCardReference, TaskDetailCardInput, TaskDetailCompletedItem, TaskDetailFailure,
        TaskDetailLink, TaskDetailNextStep, TaskDetailNextStepOwner, TaskListCardInput,
        TaskListCardItem, TaskListCardItemKind, TaskState,
    };
    use neha::surface::{
        LiveActivity, TaskStatusEntryHydration, TaskStatusHydration, TaskStatusTargetKind,
    };

    let task = Id::new();
    let task2 = Id::new();
    let task3 = Id::new();
    let group = Id::new();
    let thread = Id::new();
    let page = Id::new();
    let now = Timestamp::now();
    let last = Timestamp::from_microseconds(now.as_microseconds() - 40 * 60_000_000).unwrap();
    let link = |label: &str, url: String| TaskDetailLink {
        label: label.to_owned(),
        url,
    };
    let entry = |task: Option<Id>, title: &str| TaskStatusEntryHydration {
        kind: if task.is_some() {
            TaskStatusTargetKind::Task
        } else {
            TaskStatusTargetKind::Thread
        },
        task,
        group,
        thread,
        title: title.to_owned(),
        group_name: "Launch".to_owned(),
        group_bot_count: 2,
        state: Some(TaskState::InProgress),
        activity: LiveActivity::Idle,
        active_wait: None,
        last_activity: None,
        state_reason: None,
        waiting_on_title: None,
        waiting_on_count: None,
        assignee_id: None,
        assignee_name: None,
        no_replies_yet: None,
        archived: false,
        next_wake_at: None,
        has_active_summon: false,
    };

    let reference = TaskCardReference {
        task,
        group,
        thread,
        title: "Update image".to_owned(),
        state: TaskState::Ready,
    };
    let ref_card = FinishedTaskStatusCard::Ref {
        reference: reference.clone(),
        hydration: Some(TaskStatusEntryHydration {
            state: Some(TaskState::Blocked),
            state_reason: Some("Tests passed".to_owned()),
            ..entry(Some(task), "Update image")
        }),
    };
    assert_eq!(
        compose_finished_reply_text_with_widgets(
            None,
            &[],
            std::slice::from_ref(&ref_card),
            &[],
            &[],
            None,
            ChannelLocale::Zh,
        ),
        "Update image（等你处理）\nTests passed"
    );
    assert_eq!(
        compose_finished_reply_text_with_widgets(
            None,
            &[],
            std::slice::from_ref(&ref_card),
            &[],
            &[],
            None,
            ChannelLocale::En,
        ),
        "Update image (Needs you)\nTests passed"
    );

    let items: Vec<TaskListCardItem> = (0..10)
        .map(|index| {
            let id = match index {
                0 => task,
                1 => task2,
                2 => task3,
                _ => Id::new(),
            };
            TaskListCardItem {
                kind: TaskListCardItemKind::Task,
                task: Some(id),
                group,
                thread,
                title: format!("Task {index}"),
                state: Some(TaskState::InProgress),
                note: None,
                note_state: None,
            }
        })
        .collect();
    let mut list_items = items.clone();
    list_items[0].note = Some("Tests passed, waiting for your confirmation".to_owned());
    list_items[0].note_state = Some(TaskState::Blocked);
    list_items[1].note = Some("Still need to check offline delivery".to_owned());
    list_items[1].note_state = Some(TaskState::InProgress);
    let list_input = TaskListCardInput {
        title: "Daily task summary".to_owned(),
        items: list_items,
        preserve_order: false,
        total_count: Some(12),
        summary_bar: false,
    };
    let mut hydration_items = vec![
        TaskStatusEntryHydration {
            state: Some(TaskState::Blocked),
            ..entry(Some(task), "Task 0")
        },
        TaskStatusEntryHydration {
            last_activity: Some(last),
            ..entry(Some(task2), "Task 1")
        },
        TaskStatusEntryHydration {
            activity: LiveActivity::Running,
            ..entry(Some(task3), "Task 2")
        },
    ];
    for (index, item) in items.iter().enumerate().skip(3) {
        hydration_items.push(entry(Some(item.task.unwrap()), &format!("Task {index}")));
    }
    let list_card = FinishedTaskStatusCard::List {
        input: list_input.clone(),
        hydration: Some(TaskStatusHydration {
            items: hydration_items.clone(),
            hidden: false,
        }),
    };
    let zh = compose_finished_reply_text_with_widgets(
        None,
        &[],
        std::slice::from_ref(&list_card),
        &[],
        &[],
        None,
        ChannelLocale::Zh,
    );
    assert!(
        zh.starts_with(
            "Daily task summary\n- Task 0（等你处理）：Tests passed, waiting for your confirmation"
        ),
        "{zh}"
    );
    assert!(
        zh.contains("- Task 1（未运行 · 40分钟前）：Still need to check offline delivery"),
        "{zh}"
    );
    assert!(zh.contains("- Task 2（正在处理）"), "{zh}");
    assert!(zh.contains("其余 4 项请在 Neha 查看"), "{zh}");
    assert_eq!(zh.lines().filter(|line| line.starts_with("- ")).count(), 8);
    let en = compose_finished_reply_text_with_widgets(
        None,
        &[],
        std::slice::from_ref(&list_card),
        &[],
        &[],
        None,
        ChannelLocale::En,
    );
    assert!(
        en.starts_with(
            "Daily task summary\n- Task 0 (Needs you): Tests passed, waiting for your confirmation"
        ),
        "{en}"
    );
    assert!(
        en.contains("- Task 1 (Not running · 40m ago): Still need to check offline delivery"),
        "{en}"
    );
    assert!(en.contains("- Task 2 (Working)"), "{en}");
    assert!(en.contains("View 4 more in Neha"), "{en}");

    let hidden = FinishedTaskStatusCard::List {
        input: list_input.clone(),
        hydration: Some(TaskStatusHydration {
            items: Vec::new(),
            hidden: true,
        }),
    };
    assert_eq!(
        compose_finished_reply_text_with_widgets(
            Some("Done"),
            &[],
            &[hidden],
            &[],
            &[],
            None,
            ChannelLocale::En,
        ),
        "Done"
    );

    let detail_input = TaskDetailCardInput {
        task,
        group,
        thread,
        state: TaskState::Blocked,
        completed: vec![
            TaskDetailCompletedItem {
                text: "Merged the action bar".to_owned(),
                link: Some(link(
                    "PR #1785",
                    "https://github.com/example/repo/pull/1785".to_owned(),
                )),
            },
            TaskDetailCompletedItem {
                text: "Fixed the accidental tap".to_owned(),
                link: Some(link("Acceptance page", format!("neha:page/{page}"))),
            },
        ],
        next_steps: vec![
            TaskDetailNextStep {
                owner: TaskDetailNextStepOwner::User,
                text: "Confirm the shortcut change".to_owned(),
                link: Some(link(
                    "PR #1792",
                    "https://github.com/example/repo/pull/1792".to_owned(),
                )),
            },
            TaskDetailNextStep {
                owner: TaskDetailNextStepOwner::Bot,
                text: "Watch CI".to_owned(),
                link: None,
            },
        ],
        failure: None,
    };
    let detail_card = FinishedTaskStatusCard::Detail {
        input: detail_input,
        hydration: Some(TaskStatusEntryHydration {
            state: Some(TaskState::Blocked),
            ..entry(Some(task), "Update image")
        }),
    };
    let detail_zh = compose_finished_reply_text_with_widgets(
        None,
        &[],
        &[detail_card],
        &[],
        &[],
        None,
        ChannelLocale::Zh,
    );
    assert!(
        detail_zh.starts_with(
            "[Update image · Launch]\n状态：等你处理\n已完成：\n- Merged the action bar（PR #1785: https://github.com/example/repo/pull/1785）"
        ),
        "{detail_zh}"
    );
    assert!(
        detail_zh.contains("- Fixed the accidental tap（Acceptance page）"),
        "{detail_zh}"
    );
    assert!(detail_zh.contains("- 等你：Confirm the shortcut change（PR #1792: https://github.com/example/repo/pull/1792）"), "{detail_zh}");
    assert!(
        !detail_zh.contains("Watch CI"),
        "blocked detail filters Bot next steps: {detail_zh}"
    );

    let failed_card = FinishedTaskStatusCard::Detail {
        input: TaskDetailCardInput {
            task,
            group,
            thread,
            state: TaskState::Failed,
            completed: vec![
                TaskDetailCompletedItem {
                    text: "One fact".to_owned(),
                    link: None,
                },
                TaskDetailCompletedItem {
                    text: "Two fact".to_owned(),
                    link: None,
                },
            ],
            next_steps: vec![],
            failure: Some(TaskDetailFailure {
                reason: "Tests failed".to_owned(),
                link: Some(link("Logs", "https://example.com/logs".to_owned())),
            }),
        },
        hydration: None,
    };
    let failed_en = compose_finished_reply_text_with_widgets(
        None,
        &[],
        &[failed_card],
        &[],
        &[],
        None,
        ChannelLocale::En,
    );
    assert!(
        failed_en
            .starts_with("Status: Failed\nFailed: Tests failed (Logs: https://example.com/logs)"),
        "{failed_en}"
    );
    assert!(!failed_en.contains("Next steps"), "{failed_en}");

    let completed_card = FinishedTaskStatusCard::Detail {
        input: TaskDetailCardInput {
            task,
            group,
            thread,
            state: TaskState::Completed,
            completed: vec![
                TaskDetailCompletedItem {
                    text: "One fact".to_owned(),
                    link: None,
                },
                TaskDetailCompletedItem {
                    text: "Two fact".to_owned(),
                    link: None,
                },
            ],
            next_steps: vec![TaskDetailNextStep {
                owner: TaskDetailNextStepOwner::User,
                text: "Should hide".to_owned(),
                link: None,
            }],
            failure: None,
        },
        hydration: None,
    };
    let completed_en = compose_finished_reply_text_with_widgets(
        None,
        &[],
        &[completed_card],
        &[],
        &[],
        None,
        ChannelLocale::En,
    );
    assert!(
        completed_en.starts_with("Status: Completed\nCompleted:"),
        "{completed_en}"
    );
    assert!(!completed_en.contains("Should hide"), "{completed_en}");

    for (title, group_name, expected_prefix) in [
        ("Only title", "", "[Only title]\nStatus: "),
        ("", "Only group", "[Only group]\nStatus: "),
        ("", "", "Status: "),
    ] {
        let header_card = FinishedTaskStatusCard::Detail {
            input: TaskDetailCardInput {
                task,
                group,
                thread,
                state: TaskState::Blocked,
                completed: vec![
                    TaskDetailCompletedItem {
                        text: "One fact".to_owned(),
                        link: None,
                    },
                    TaskDetailCompletedItem {
                        text: "Two fact".to_owned(),
                        link: None,
                    },
                ],
                next_steps: vec![],
                failure: None,
            },
            hydration: Some(TaskStatusEntryHydration {
                title: title.to_owned(),
                group_name: group_name.to_owned(),
                ..entry(Some(task), "Update image")
            }),
        };
        let header_en = compose_finished_reply_text_with_widgets(
            None,
            &[],
            &[header_card],
            &[],
            &[],
            None,
            ChannelLocale::En,
        );
        assert!(
            header_en.starts_with(expected_prefix),
            "{title:?}/{group_name:?}: {header_en}"
        );
    }

    let pruned_list = FinishedTaskStatusCard::List {
        input: TaskListCardInput {
            title: "Pruned list".to_owned(),
            items: items[..3].to_vec(),
            preserve_order: false,
            total_count: Some(12),
            summary_bar: false,
        },
        hydration: Some(TaskStatusHydration {
            items: hydration_items[..2].to_vec(),
            hidden: false,
        }),
    };
    let pruned_en = compose_finished_reply_text_with_widgets(
        None,
        &[],
        &[pruned_list],
        &[],
        &[],
        None,
        ChannelLocale::En,
    );
    assert!(
        pruned_en.starts_with("Pruned list\n- Task 0"),
        "{pruned_en}"
    );
    assert!(!pruned_en.contains("View "), "{pruned_en}");
    assert!(!pruned_en.contains("Task 2"), "{pruned_en}");

    // summary_bar prepends one compact line of non-zero buckets in fixed order;
    // drafts and canceled rows stay outside the five buckets.
    let summary_tasks: Vec<Id> = (0..7).map(|_| Id::new()).collect();
    let summary_items: Vec<TaskListCardItem> = summary_tasks
        .iter()
        .enumerate()
        .map(|(index, task)| TaskListCardItem {
            kind: TaskListCardItemKind::Task,
            task: Some(*task),
            group,
            thread,
            title: format!("Summary {index}"),
            state: Some(TaskState::InProgress),
            note: None,
            note_state: None,
        })
        .collect();
    let summary_hydration: Vec<TaskStatusEntryHydration> = summary_tasks
        .iter()
        .enumerate()
        .map(|(index, task)| {
            let mut entry = entry(Some(*task), &format!("Summary {index}"));
            entry.state = Some(match index {
                0 => TaskState::Blocked,
                1 => TaskState::Failed,
                2 => TaskState::InProgress,
                3 => TaskState::Ready,
                4 => TaskState::Completed,
                5 => TaskState::Draft,
                6 => TaskState::Canceled,
                _ => unreachable!(),
            });
            entry
        })
        .collect();
    let quiet_items = summary_items[5..].to_vec();
    let quiet_hydration = summary_hydration[5..].to_vec();
    let summary_card = FinishedTaskStatusCard::List {
        input: TaskListCardInput {
            title: "Board overview".to_owned(),
            items: summary_items,
            preserve_order: true,
            total_count: None,
            summary_bar: true,
        },
        hydration: Some(TaskStatusHydration {
            items: summary_hydration,
            hidden: false,
        }),
    };
    let summary_zh = compose_finished_reply_text_with_widgets(
        None,
        &[],
        std::slice::from_ref(&summary_card),
        &[],
        &[],
        None,
        ChannelLocale::Zh,
    );
    assert_eq!(
        summary_zh.lines().next(),
        Some("等你处理 1 · 失败 1 · 进行中 1 · 待开始 1 · 已完成 1"),
        "{summary_zh}"
    );
    assert_eq!(summary_zh.lines().nth(1), Some("Board overview"));
    let summary_en = compose_finished_reply_text_with_widgets(
        None,
        &[],
        std::slice::from_ref(&summary_card),
        &[],
        &[],
        None,
        ChannelLocale::En,
    );
    assert_eq!(
        summary_en.lines().next(),
        Some("Needs you 1 · Failed 1 · In progress 1 · To start 1 · Completed 1"),
        "{summary_en}"
    );
    assert_eq!(summary_en.lines().nth(1), Some("Board overview"));

    let quiet_card = FinishedTaskStatusCard::List {
        input: TaskListCardInput {
            title: "Quiet board".to_owned(),
            items: quiet_items,
            preserve_order: true,
            total_count: None,
            summary_bar: true,
        },
        hydration: Some(TaskStatusHydration {
            items: quiet_hydration,
            hidden: false,
        }),
    };
    let quiet_zh = compose_finished_reply_text_with_widgets(
        None,
        &[],
        std::slice::from_ref(&quiet_card),
        &[],
        &[],
        None,
        ChannelLocale::Zh,
    );
    assert_eq!(
        quiet_zh.lines().next(),
        Some("Quiet board"),
        "drafts and canceled rows emit no count line: {quiet_zh}"
    );
    assert!(quiet_zh.contains("- Summary 5（草稿）"), "{quiet_zh}");
    assert!(quiet_zh.contains("- Summary 6（已取消）"), "{quiet_zh}");

    for text in [zh, en, detail_zh, failed_en, completed_en] {
        assert!(!text.contains("neha:"), "internal URI leaked: {text}");
        assert!(!text.contains(&task.to_string()), "task id leaked: {text}");
        assert!(
            !text.contains(&group.to_string()),
            "group id leaked: {text}"
        );
        assert!(
            !text.contains(&thread.to_string()),
            "thread id leaked: {text}"
        );
        assert!(!text.contains(&page.to_string()), "page id leaked: {text}");
    }
}

#[tokio::test]
async fn finished_run_cards_hydrates_task_status_cards_for_plain_text_delivery() {
    use neha::record::{Author, EventDraft, EventKind, TaskState};
    use neha_record_sql::store::AppendRequest;

    let directory = tempfile::tempdir().unwrap();
    let home = crate::home::Home::open(directory.path()).unwrap();
    let running = crate::space::start::start_with_clock(
        home,
        0,
        std::sync::Arc::new(neha_record::clock::ManualClock::default()),
    )
    .await
    .unwrap();
    let server = crate::server::test_support::server_for_test(&running);
    let owner = Id::new();
    let other = Id::new();
    let computer = Id::new();
    let bot = Id::new();
    let group = Id::new();
    let hidden_group = Id::new();
    let root = Id::new();
    let hidden_root = Id::new();
    let task = Id::new();
    let hidden_task = Id::new();
    let run = Id::new();
    let card_message = Id::new();
    let pruned_list_message = Id::new();
    let hidden_list_message = Id::new();
    let by = Author::User(owner);
    let other_by = Author::User(other);
    server
        .plane
        .store
        .append(AppendRequest::new(
            Id::new(),
            "channel-task-status-hydration",
            vec![
                EventDraft::new(
                    EventKind::UserJoined,
                    by,
                    serde_json::json!({"display_name": "Ada", "is_admin": true}),
                ),
                EventDraft::new(
                    EventKind::UserJoined,
                    other_by,
                    serde_json::json!({"display_name": "Grace", "is_admin": false}),
                ),
                EventDraft::new(
                    EventKind::ComputerCreated,
                    by,
                    serde_json::json!({
                        "computer": computer, "owner": owner, "kind": "hosted",
                        "workspace": "/tmp/ws",
                    }),
                ),
                EventDraft::new(
                    EventKind::BotCreated,
                    by,
                    serde_json::json!({
                        "bot": bot, "owner": owner, "name": "Scout",
                        "computer": computer, "chat": Id::new(),
                    }),
                ),
                EventDraft::new(
                    EventKind::GroupCreated,
                    by,
                    serde_json::json!({"group": group, "owner": owner, "name": "Launch"}),
                ),
                EventDraft::new(
                    EventKind::GroupGrantSet,
                    by,
                    serde_json::json!({
                        "group": group, "principal": {"kind": "bot", "id": bot}, "role": "post",
                    }),
                ),
                EventDraft::new(
                    EventKind::GroupCreated,
                    other_by,
                    serde_json::json!({
                        "group": hidden_group, "owner": other, "name": "Secret",
                    }),
                ),
                EventDraft::new(
                    EventKind::MessageAdded,
                    by,
                    serde_json::json!({"message": root, "chat": group, "text": "Ship login"}),
                ),
                EventDraft::new(
                    EventKind::MessageAdded,
                    other_by,
                    serde_json::json!({
                        "message": hidden_root, "chat": hidden_group, "text": "Secret thread",
                    }),
                ),
                EventDraft::new(
                    EventKind::TaskCreated,
                    by,
                    serde_json::json!({
                        "task": task, "group": group, "root_message": root,
                        "title": "Ship login", "owner": owner, "assignee": bot,
                        "tags": [], "needs": [], "state": "in_progress",
                    }),
                )
                .at_version(2),
                EventDraft::new(
                    EventKind::TaskCreated,
                    other_by,
                    serde_json::json!({
                        "task": hidden_task, "group": hidden_group, "root_message": hidden_root,
                        "title": "Secret task", "owner": other, "assignee": bot,
                        "tags": [], "needs": [], "state": "in_progress",
                    }),
                )
                .at_version(2),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    serde_json::json!({
                        "run": run, "chat": group, "bot": bot, "command": run,
                        "message": root, "settles_command": false, "origin": "board_task",
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    serde_json::json!({
                        "run": run, "chat": group, "bot": bot, "command": run,
                        "message": root,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::Bot(bot),
                    serde_json::json!({
                        "message": card_message, "chat": group, "text": "", "run": run,
                        "card": {
                            "kind": "task_ref",
                            "input": {
                                "task": task, "group": group, "thread": root,
                                "title": "Snapshot title", "state": "ready",
                            },
                        },
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::Bot(bot),
                    serde_json::json!({
                        "message": pruned_list_message, "chat": group, "text": "", "run": run,
                        "card": {
                            "kind": "task_list",
                            "input": {
                                "title": "Launch plan",
                                "items": [
                                    {
                                        "kind": "task", "task": task, "group": group,
                                        "thread": root, "title": "Ship login",
                                        "state": "in_progress",
                                    },
                                    {
                                        "kind": "task", "task": hidden_task,
                                        "group": hidden_group, "thread": hidden_root,
                                        "title": "Secret task", "state": "in_progress",
                                    },
                                ],
                                "preserve_order": true,
                            },
                        },
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::Bot(bot),
                    serde_json::json!({
                        "message": hidden_list_message, "chat": group, "text": "", "run": run,
                        "card": {
                            "kind": "task_list",
                            "input": {
                                "title": "Only secret",
                                "items": [
                                    {
                                        "kind": "task", "task": hidden_task,
                                        "group": hidden_group, "thread": hidden_root,
                                        "title": "Secret task", "state": "in_progress",
                                    },
                                    {
                                        "kind": "thread", "group": hidden_group,
                                        "thread": hidden_root, "title": "Secret thread",
                                    },
                                ],
                                "preserve_order": true,
                            },
                        },
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    serde_json::json!({"run": run, "status": "succeeded"}),
                )
                .acting(owner),
            ],
        ))
        .await
        .expect("append the finished Run with a Task Status Card");
    let run_view = server
        .plane
        .store
        .reader()
        .run_by_id(run)
        .await
        .unwrap()
        .expect("the finished Run is projected");
    let cards = finished_run_cards(server, &run_view, None).await;
    assert_eq!(cards.task_status_cards.len(), 2);
    let mut list_hydration = None;
    for card in &cards.task_status_cards {
        match card {
            FinishedTaskStatusCard::Ref {
                hydration: Some(hydration),
                ..
            } => {
                assert_eq!(hydration.title, "Ship login");
                assert_eq!(hydration.state, Some(TaskState::InProgress));
            }
            FinishedTaskStatusCard::List { input, hydration } => {
                assert_eq!(input.title, "Launch plan");
                assert_eq!(input.items.len(), 2);
                let hydration = hydration.as_ref().expect("list hydration");
                assert!(!hydration.hidden);
                assert_eq!(hydration.items.len(), 1);
                assert_eq!(hydration.items[0].title, "Ship login");
                list_hydration = Some(hydration);
            }
            other => panic!("expected hydrated task_ref and pruned task_list, got {other:?}"),
        }
    }
    assert!(list_hydration.is_some());
    let rendered = compose_finished_reply_text_with_widgets(
        None,
        &[],
        &cards.task_status_cards,
        &[],
        &[],
        None,
        ChannelLocale::En,
    );
    assert!(rendered.contains("Ship login"), "{rendered}");
    assert!(!rendered.contains("Secret task"), "{rendered}");
    assert!(!rendered.contains("Only secret"), "{rendered}");
    assert!(!rendered.contains("View "), "{rendered}");
    running.shutdown().await;
}

async fn seed_connection_on(
    server: &Arc<SpaceServer>,
    owner: Id,
    bot: Option<Id>,
    kind: &str,
    base_url: String,
    external_user_id: &str,
    token: &str,
) -> Id {
    let id = Id::new();
    let now = crate::channel::now_micros();
    let row = neha_record_sql::store::StoredChannelConnection {
        id,
        user_id: owner,
        channel_kind: kind.to_owned(),
        target_bot_id: bot,
        external_bot_id: "bot@external.example".to_owned(),
        external_user_id: external_user_id.to_owned(),
        base_url,
        sync_cursor: String::new(),
        last_context_token: "ctx".to_owned(),
        last_inbound_at: Some(now),
        sync_mode: "smart".to_owned(),
        status: "active".to_owned(),
        token_generation: 1,
        paused_until: None,
        last_error: None,
        poller_pod_id: None,
        poller_lease_until: None,
        created_at: now,
        updated_at: now,
    };
    let secret = crate::channel::secret_name_for(kind, id);
    let sealed = server
        .secrets
        .seal_named_secret(&secret, token.as_bytes())
        .expect("the channel token seals");
    server
        .store
        .record()
        .save_channel_connection_with_secret(row, secret, sealed)
        .await
        .expect("the channel connection is stored");
    id
}

fn chat_base_drafts(
    owner: Id,
    computer: Id,
    bot: Id,
    chat: Id,
    messages_and_runs: &[(Id, Id)],
) -> Vec<neha::record::EventDraft> {
    use neha::record::{Author, EventDraft, EventKind};

    let mut drafts = vec![
        EventDraft::new(
            EventKind::UserJoined,
            Author::User(owner),
            serde_json::json!({"display_name": "Ada", "is_admin": true}),
        ),
        EventDraft::new(
            EventKind::ComputerCreated,
            Author::User(owner),
            serde_json::json!({
                "computer": computer,
                "owner": owner,
                "kind": "local",
                "workspace": "/tmp/ws",
            }),
        ),
        EventDraft::new(
            EventKind::BotCreated,
            Author::User(owner),
            serde_json::json!({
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
            serde_json::json!({"chat": chat, "owner": owner, "bot": bot}),
        ),
    ];
    for (message, run) in messages_and_runs {
        let command = Id::new();
        drafts.push(EventDraft::new(
            EventKind::MessageAdded,
            Author::User(owner),
            serde_json::json!({
                "message": message,
                "chat": chat,
                "text": "hello",
                "run": run,
                "runs": [run],
            }),
        ));
        drafts.push(
            EventDraft::new(
                EventKind::RunQueued,
                Author::Bot(bot),
                serde_json::json!({
                    "run": run,
                    "chat": chat,
                    "bot": bot,
                    "command": command,
                    "message": message,
                    "settles_command": false,
                }),
            )
            .acting(owner),
        );
        drafts.push(
            EventDraft::new(
                EventKind::RunStarted,
                Author::Bot(bot),
                serde_json::json!({
                    "run": run,
                    "chat": chat,
                    "bot": bot,
                    "command": command,
                    "message": message,
                }),
            )
            .acting(owner),
        );
    }
    drafts
}

fn approval_draft(
    owner: Id,
    computer: Id,
    bot: Id,
    chat: Id,
    run: Id,
    approval: Id,
    summary: &str,
) -> neha::record::EventDraft {
    use neha::record::{Author, EventDraft, EventKind};

    EventDraft::new(
        EventKind::ApprovalRequested,
        Author::Bot(bot),
        serde_json::json!({
            "approval": approval,
            "run": run,
            "bot": bot,
            "computer": computer,
            "chat": chat,
            "acting": owner,
            "action": Id::new(),
            "index": 0,
            "step": 1,
            "call": "call",
            "tool": "shell",
            "arguments": {"command": "true"},
            "summary": summary,
            "reason": "rule",
            "ambiguous": false,
            "rule": null,
            "lasting_scope": null,
            "grant_folder": null,
            "cautions": ["not_undoable"],
            "handoff": false,
        }),
    )
    .acting(owner)
}

#[tokio::test]
async fn settle_delivered_cards_keeps_a_row_when_the_telegram_edit_fails() {
    use crate::server::test_support::channel_mock::MockChannel;
    use crate::server::test_support::start_with_clock;
    use neha_record_sql::store::StoredChannelDeliveredCard;

    let directory = tempfile::tempdir().unwrap();
    let home = crate::home::Home::open(directory.path()).unwrap();
    let clock = std::sync::Arc::new(neha::clock::ManualClock::default());
    let running = start_with_clock(home, 0, clock).await.unwrap();
    let (mock, base, mock_task) = MockChannel::start().await;
    let server = crate::server::test_support::server_for_test(&running);
    let owner = Id::new();
    let connection = crate::server::test_support::seed_channel_connection_for_test(
        &running, owner, "telegram", None, base, "998877", "tg-token",
    )
    .await;
    let card_id = Id::new();
    let chat_id = Id::new();
    server
        .store
        .channels()
        .save_channel_delivered_cards(vec![StoredChannelDeliveredCard {
            connection_id: connection,
            card_kind: "approval".to_owned(),
            card_id,
            chat_id,
            external_message_id: Some("42".to_owned()),
            created_at: 100,
        }])
        .await
        .unwrap();
    let (stopping, _) = tokio::sync::broadcast::channel(4);
    let mut pool = DeliveryPool::new(stopping.subscribe());

    mock.fail_telegram_edit(true);
    super::outbound::settle_delivered_cards(
        server,
        DeliveredCardKind::Approval,
        card_id,
        &mut pool,
        |_| "settled".to_owned(),
    )
    .await;
    pool.drain().await;
    assert_eq!(
        server
            .channels
            .delivered_cards_for_card(DeliveredCardKind::Approval, card_id)
            .await
            .len(),
        1,
        "a failed edit keeps the delivered-card row for a later retry"
    );
    assert_eq!(mock.telegram_edit_count(), 0);

    mock.fail_telegram_edit(false);
    super::outbound::settle_delivered_cards(
        server,
        DeliveredCardKind::Approval,
        card_id,
        &mut pool,
        |_| "settled".to_owned(),
    )
    .await;
    pool.drain().await;
    assert!(
        server
            .channels
            .delivered_cards_for_card(DeliveredCardKind::Approval, card_id)
            .await
            .is_empty(),
        "a successful edit removes the row"
    );
    assert_eq!(mock.telegram_edit_count(), 1);

    // A temporarily paused Telegram connection keeps the row so a later
    // settle can still clear the Inline Keyboard once the pause ends.
    let paused_card = Id::new();
    server
        .store
        .channels()
        .save_channel_delivered_cards(vec![StoredChannelDeliveredCard {
            connection_id: connection,
            card_kind: "approval".to_owned(),
            card_id: paused_card,
            chat_id,
            external_message_id: Some("43".to_owned()),
            created_at: 100,
        }])
        .await
        .unwrap();
    let generation = server
        .channels
        .connection(connection)
        .expect("the seeded connection is loaded")
        .token_generation;
    assert!(
        server
            .channels
            .mark_paused(
                connection,
                generation,
                "rate limited",
                crate::channel::now_micros() + 60_000_000,
            )
            .await
    );
    super::outbound::settle_delivered_cards(
        server,
        DeliveredCardKind::Approval,
        paused_card,
        &mut pool,
        |_| "settled".to_owned(),
    )
    .await;
    pool.drain().await;
    assert_eq!(
        server
            .channels
            .delivered_cards_for_card(DeliveredCardKind::Approval, paused_card)
            .await
            .len(),
        1,
        "a paused connection keeps its delivered-card row for retry"
    );
    assert_eq!(mock.telegram_edit_count(), 1);

    mock_task.abort();
    running.shutdown().await;
}

#[tokio::test]
async fn restart_replays_a_recent_pending_wait_and_recent_terminal_reply_only() {
    use crate::server::test_support::channel_mock::MockChannel;
    use crate::server::test_support::start_with_clock;
    use neha::record::{Author, EventDraft, EventKind};
    use neha_record_sql::store::AppendRequest;

    let directory = tempfile::tempdir().unwrap();
    let clock = std::sync::Arc::new(neha::clock::ManualClock::default());
    let (mock, base, mock_task) = MockChannel::start().await;
    let computer = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let run_pending = Id::new();
    let run_decided = Id::new();
    let run_finished = Id::new();
    let run_delivered = Id::new();
    let message_pending = Id::new();
    let message_decided = Id::new();
    let message_finished = Id::new();
    let message_delivered = Id::new();
    let reply_finished = Id::new();
    let approval_pending = Id::new();
    let approval_decided = Id::new();
    let approval_delivered = Id::new();

    // Seed the state and connection without background tasks, then stop this
    // handle and restart the same home with the real outbound task.
    let (baseline_seq, backlog_seq) = {
        let home = crate::home::Home::open(directory.path()).unwrap();
        let mut options = crate::server::SpaceOptions::from_env(home).unwrap();
        options.clock = clock.clone();
        options.fast_sqlite_for_test = true;
        options.workers = crate::config::WorkerPlan::LocalOnly;
        let server = Arc::new(
            crate::server::SpaceServer::open_with(options)
                .await
                .unwrap(),
        );
        let owner = server
            .identity
            .create_delegated_account("neha-host", "test:owner", "Ada", neha::role::Role::Owner)
            .await
            .unwrap()
            .id;
        let connection = seed_connection_on(
            &server,
            owner,
            Some(bot),
            "weixin",
            base.clone(),
            "wx-user",
            "token-1",
        )
        .await;
        let baseline_at =
            Timestamp::from_microseconds(clock.now().as_microseconds() - 5 * 60 * 1_000_000)
                .unwrap();
        let baseline = server
            .store
            .append(
                AppendRequest::new(
                    Id::new(),
                    "restart-baseline",
                    chat_base_drafts(
                        owner,
                        computer,
                        bot,
                        chat,
                        &[
                            (message_pending, run_pending),
                            (message_decided, run_decided),
                            (message_finished, run_finished),
                            (message_delivered, run_delivered),
                        ],
                    ),
                )
                .with_at(baseline_at),
            )
            .await
            .unwrap();
        let baseline_seq = baseline.last_seq;
        let now = clock.now();
        let backlog = vec![
            approval_draft(
                owner,
                computer,
                bot,
                chat,
                run_pending,
                approval_pending,
                "Approve this",
            ),
            approval_draft(
                owner,
                computer,
                bot,
                chat,
                run_decided,
                approval_decided,
                "Already decided",
            ),
            approval_draft(
                owner,
                computer,
                bot,
                chat,
                run_delivered,
                approval_delivered,
                "Already delivered",
            ),
            EventDraft::new(
                EventKind::ApprovalDecided,
                Author::User(owner),
                serde_json::json!({
                    "approval": approval_decided,
                    "run": run_decided,
                    "allow": true,
                    "lasting": false,
                    "user": owner,
                }),
            )
            .acting(owner),
            EventDraft::new(
                EventKind::MessageAdded,
                Author::Bot(bot),
                serde_json::json!({
                    "message": reply_finished,
                    "chat": chat,
                    "text": "finished reply",
                    "run": run_finished,
                    "reply_to": message_finished,
                }),
            )
            .acting(owner),
            EventDraft::new(
                EventKind::RunFinished,
                Author::Bot(bot),
                serde_json::json!({
                    "run": run_finished,
                    "status": "succeeded",
                    "reply": reply_finished,
                }),
            )
            .acting(owner),
        ];
        let backlog = server
            .store
            .append(AppendRequest::new(Id::new(), "restart-backlog", backlog).with_at(now))
            .await
            .unwrap();
        server
            .store
            .channels()
            .save_channel_delivered_cards(vec![
                neha_record_sql::store::StoredChannelDeliveredCard {
                    connection_id: connection,
                    card_kind: "approval".to_owned(),
                    card_id: approval_delivered,
                    chat_id: chat,
                    external_message_id: None,
                    created_at: 100,
                },
            ])
            .await
            .unwrap();
        server
            .store
            .set_follower_cursor(FOLLOWER_NAME, baseline_seq)
            .await
            .unwrap();
        server.store.checkpoint().await.unwrap();
        server.close();
        (baseline_seq, backlog.last_seq)
    };
    assert!(backlog_seq > baseline_seq);

    let home = crate::home::Home::open(directory.path()).unwrap();
    let running = start_with_clock(home, 0, clock.clone()).await.unwrap();
    let server = crate::server::test_support::server_for_test(&running);
    server
        .channels
        .set_waiting_batch_window_for_test(std::time::Duration::from_millis(1));
    let recent = mock
        .wait_for_text(std::time::Duration::from_secs(5), |text| {
            text.contains("finished reply")
        })
        .await;
    assert_eq!(
        recent
            .iter()
            .filter(|text| text.contains("finished reply"))
            .count(),
        1,
        "the recent terminal reply is replayed once: {recent:?}"
    );
    // The startup scan holds the pending card for the escalation window; once
    // the Space stops with no desktop lease, the card flushes.
    server.stop_channel_outbound();
    server
        .wait_for_outbound_flush(std::time::Duration::from_secs(2))
        .await;
    let sent = mock
        .wait_for_text(std::time::Duration::from_secs(5), |text| {
            text.contains("Approve this")
        })
        .await;
    assert_eq!(
        sent.iter()
            .filter(|text| text.contains("Approve this"))
            .count(),
        1,
        "the pending card is sent once: {sent:?}"
    );
    assert_eq!(
        sent.iter()
            .filter(|text| text.contains("finished reply"))
            .count(),
        1,
        "the recent terminal reply is replayed once: {sent:?}"
    );
    assert!(
        sent.iter().all(|text| !text.contains("Already decided")),
        "a decided card is never replayed: {sent:?}"
    );
    assert!(
        sent.iter().all(|text| !text.contains("Already delivered")),
        "a card already recorded in channel_delivered_cards is not re-sent: {sent:?}"
    );
    mock_task.abort();
    running.shutdown().await;
}

#[tokio::test]
async fn restart_skips_a_stale_terminal_reply_backlog() {
    use crate::server::test_support::channel_mock::MockChannel;
    use crate::server::test_support::start_with_clock;
    use neha::record::{Author, EventDraft, EventKind};
    use neha_record_sql::store::AppendRequest;

    let directory = tempfile::tempdir().unwrap();
    let clock = std::sync::Arc::new(neha::clock::ManualClock::default());
    let (mock, base, mock_task) = MockChannel::start().await;
    let computer = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let run = Id::new();
    let message = Id::new();
    let reply = Id::new();

    let (baseline_seq, old_seq) = {
        let home = crate::home::Home::open(directory.path()).unwrap();
        let mut options = crate::server::SpaceOptions::from_env(home).unwrap();
        options.clock = clock.clone();
        options.fast_sqlite_for_test = true;
        options.workers = crate::config::WorkerPlan::LocalOnly;
        let server = Arc::new(
            crate::server::SpaceServer::open_with(options)
                .await
                .unwrap(),
        );
        let owner = server
            .identity
            .create_delegated_account("neha-host", "test:owner", "Ada", neha::role::Role::Owner)
            .await
            .unwrap()
            .id;
        seed_connection_on(
            &server,
            owner,
            Some(bot),
            "weixin",
            base.clone(),
            "wx-user",
            "token-1",
        )
        .await;
        let baseline_at =
            Timestamp::from_microseconds(clock.now().as_microseconds() - 15 * 60 * 1_000_000)
                .unwrap();
        let baseline = server
            .store
            .append(
                AppendRequest::new(
                    Id::new(),
                    "stale-baseline",
                    chat_base_drafts(owner, computer, bot, chat, &[(message, run)]),
                )
                .with_at(baseline_at),
            )
            .await
            .unwrap();
        let old_at =
            Timestamp::from_microseconds(clock.now().as_microseconds() - 10 * 60 * 1_000_000)
                .unwrap();
        let old = server
            .store
            .append(
                AppendRequest::new(
                    Id::new(),
                    "stale-finished",
                    vec![
                        EventDraft::new(
                            EventKind::MessageAdded,
                            Author::Bot(bot),
                            serde_json::json!({
                                "message": reply,
                                "chat": chat,
                                "text": "stale reply",
                                "run": run,
                                "reply_to": message,
                            }),
                        )
                        .acting(owner),
                        EventDraft::new(
                            EventKind::RunFinished,
                            Author::Bot(bot),
                            serde_json::json!({
                                "run": run,
                                "status": "succeeded",
                                "reply": reply,
                            }),
                        )
                        .acting(owner),
                    ],
                )
                .with_at(old_at),
            )
            .await
            .unwrap();
        server
            .store
            .set_follower_cursor(FOLLOWER_NAME, baseline.last_seq)
            .await
            .unwrap();
        server.store.checkpoint().await.unwrap();
        server.close();
        (baseline.last_seq, old.last_seq)
    };
    assert!(baseline_seq > Seq::ZERO);

    let home = crate::home::Home::open(directory.path()).unwrap();
    let running = start_with_clock(home, 0, clock.clone()).await.unwrap();
    let server = crate::server::test_support::server_for_test(&running);
    server
        .channels
        .set_waiting_batch_window_for_test(std::time::Duration::from_millis(1));
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        loop {
            let processed = server
                .store
                .follower_cursor(FOLLOWER_NAME)
                .await
                .ok()
                .flatten()
                .is_some_and(|cursor| cursor >= old_seq);
            if processed {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the outbound follower caught up to the stale backlog tail");
    server.stop_channel_outbound();
    server
        .wait_for_outbound_flush(std::time::Duration::from_secs(2))
        .await;
    assert!(
        mock.sent_texts().is_empty(),
        "an old terminal reply must not replay after restart: {:?}",
        mock.sent_texts()
    );
    mock_task.abort();
    running.shutdown().await;
}

#[tokio::test]
async fn an_escalating_card_skipped_at_shutdown_escalates_after_restart() {
    use crate::server::test_support::channel_mock::MockChannel;
    use crate::server::test_support::start_with_clock;
    use neha_record_sql::store::AppendRequest;

    let directory = tempfile::tempdir().unwrap();
    let clock = std::sync::Arc::new(neha::clock::ManualClock::default());
    let (mock, base, mock_task) = MockChannel::start().await;
    let computer = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let run = Id::new();
    let message = Id::new();
    let approval = Id::new();
    {
        let home = crate::home::Home::open(directory.path()).unwrap();
        let running = start_with_clock(home, 0, clock.clone()).await.unwrap();
        let server = crate::server::test_support::server_for_test(&running);
        let owner = server
            .identity
            .create_delegated_account("neha-host", "test:owner", "Ada", neha::role::Role::Owner)
            .await
            .unwrap()
            .id;
        let connection = seed_connection_on(
            server,
            owner,
            Some(bot),
            "weixin",
            base.clone(),
            "wx-user",
            "token-1",
        )
        .await;
        server
            .channels
            .refresh_connection(connection)
            .await
            .unwrap();
        server
            .store
            .append(AppendRequest::new(
                Id::new(),
                "escalating-baseline",
                chat_base_drafts(owner, computer, bot, chat, &[(message, run)]),
            ))
            .await
            .unwrap();
        // The User is at the desktop but not viewing this Chat, so the card is
        // held in the 60-second escalation window instead of sent now.
        server
            .presence
            .report(owner, Id::new(), true, Some(Id::new()));
        let approval_event = server
            .store
            .append(AppendRequest::new(
                Id::new(),
                "escalating-approval",
                vec![approval_draft(
                    owner,
                    computer,
                    bot,
                    chat,
                    run,
                    approval,
                    "Escalate after leave",
                )],
            ))
            .await
            .unwrap()
            .events
            .into_iter()
            .next()
            .unwrap();
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(3);
        loop {
            let processed = server
                .store
                .follower_cursor(FOLLOWER_NAME)
                .await
                .ok()
                .flatten()
                .is_some_and(|cursor| cursor >= approval_event.seq);
            if processed {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "the outbound follower did not process the approval event"
            );
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        server.stop_channel_outbound();
        server
            .wait_for_outbound_flush(std::time::Duration::from_secs(2))
            .await;
        assert!(
            mock.sent_texts().is_empty(),
            "the active desktop lease holds the escalating card at shutdown: {:?}",
            mock.sent_texts()
        );
        running.shutdown().await;
    }

    let home = crate::home::Home::open(directory.path()).unwrap();
    let running = start_with_clock(home, 0, clock.clone()).await.unwrap();
    let server = crate::server::test_support::server_for_test(&running);
    server
        .channels
        .set_waiting_batch_window_for_test(std::time::Duration::from_millis(1));
    // The startup scan puts a non-origin pending card in the escalation window
    // rather than the four-second batch: a cold Presence cannot tell a desktop
    // whose WebSocket is still reconnecting from an absent one.
    tokio::time::sleep(std::time::Duration::from_millis(1_200)).await;
    assert!(
        mock.sent_texts().is_empty(),
        "a startup-scanned card waits in the escalation window while Presence is cold: {:?}",
        mock.sent_texts()
    );
    // Once the Space stops with no desktop lease, the re-enqueued card flushes.
    server.stop_channel_outbound();
    server
        .wait_for_outbound_flush(std::time::Duration::from_secs(2))
        .await;
    let sent = mock
        .wait_for_text(std::time::Duration::from_secs(5), |text| {
            text.contains("Escalate after leave")
        })
        .await;
    assert!(
        sent.iter()
            .any(|text| text.contains("Escalate after leave")),
        "the pending card escalates after restart when the User left: {sent:?}"
    );
    mock_task.abort();
    running.shutdown().await;
}
