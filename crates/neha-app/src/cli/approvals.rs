//! The `neha approval` and `neha question` command families.

use std::io::Write;
use std::path::PathBuf;

use anyhow::{Context as _, Result, bail};
use clap::Subcommand;
use neha::id::Id;
use neha::record::{OutgoingDraftValues, QuestionAnswer, QuestionDecision, RuleEffect};
use neha::surface::CommandCall;
use neha::time::Timestamp;
use neha_record::state::{
    ApprovalAudienceView, ApprovalExceptionView, ConversationView, QuestionView,
};
use neha_space_api::responses::{
    ApprovalCard as CommandApprovalCard, ApprovalCardFull, ApprovalDecisionResult,
    ApprovalExceptionsResult, BotListEntry, PreferenceListResult, QuestionDecideResult, Rule,
    RuleAddResult, RuleRemoveResult,
};

use super::escape_text;
use crate::client::{self, Credential};

#[derive(Subcommand)]
pub(super) enum ApprovalCommand {
    /// List approvals waiting for you.
    List {
        /// Print the approval list as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Show one approval waiting for you.
    Show {
        /// The approval identifier.
        approval: Id,
        /// Print the approval card as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Allow one approval; the waiting run continues.
    Allow {
        /// The approval identifier.
        approval: Id,
        /// Also allow this kind of action from now on.
        #[arg(long)]
        always: bool,
        /// Override the outgoing draft recipient before sending.
        #[arg(long, value_name = "RECIPIENT")]
        to: Option<String>,
        /// Override the outgoing draft subject before sending.
        #[arg(long, value_name = "TEXT")]
        subject: Option<String>,
        /// Override the outgoing draft body before sending.
        #[arg(long, value_name = "TEXT", conflicts_with = "body_file")]
        body: Option<String>,
        /// Read an override outgoing draft body from a file before sending.
        #[arg(long, value_name = "PATH", conflicts_with = "body")]
        body_file: Option<PathBuf>,
    },
    /// Deny one approval; the run continues without that action.
    Deny {
        /// The approval identifier.
        approval: Id,
    },
    /// List, add, remove, enable, or disable plain-language approval exceptions.
    Exception {
        #[command(subcommand)]
        command: ApprovalExceptionCommand,
    },
    /// Manage approval rules.
    Rule {
        #[command(subcommand)]
        command: RuleCommand,
    },
}

#[derive(Subcommand)]
pub(super) enum ApprovalExceptionCommand {
    /// List your effective approval exceptions.
    List {
        /// Print the answer as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Add a plain-language approval exception for every Bot you own.
    Add {
        /// Whether matching actions ask first or need not ask in Auto review.
        #[arg(long, value_enum)]
        effect: RuleEffectChoice,
        /// The plain-language rule.
        text: String,
        /// Print the answer as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Remove one stored approval exception.
    Remove {
        /// The stored custom exception identifier.
        id: String,
        /// Print the answer as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Enable one approval exception.
    Enable {
        /// The stored exception identifier (for example `builtin:payments` or an exception id).
        id: String,
        /// Print the answer as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Disable one approval exception.
    Disable {
        /// The stored exception identifier (for example `builtin:payments` or an exception id).
        id: String,
        /// Print the answer as JSON.
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand)]
pub(super) enum QuestionCommand {
    /// List Questions waiting for you.
    ///
    /// Without --chat, --group or --board, reads every visible Conversation.
    List {
        /// Only this Chat's Questions.
        #[arg(long, conflicts_with = "group")]
        chat: Option<Id>,
        /// Only this Group's Questions.
        #[arg(long)]
        group: Option<Id>,
        /// Only this Board's Questions.
        #[arg(long, conflicts_with_all = ["chat", "group"])]
        board: Option<Id>,
        /// Print the Question list as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Show one Question and its answer, skip, or expiry state.
    Show {
        /// The Question identifier.
        question: Id,
        /// Print the Question as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Answer one Question; the waiting run continues.
    ///
    /// Give TEXT, --option, or both. --option picks an option of a
    /// single-choice Question; a multiple-choice Question or a 2 to 4 field
    /// form takes TEXT as its answer.
    Answer {
        /// The Question identifier.
        question: Id,
        /// The one-based option number of a single-choice Question, shown by
        /// `question list` or `show`.
        #[arg(long, value_name = "N", value_parser = parse_option_number)]
        option: Option<usize>,
        /// Answer text; quote text that contains spaces.
        #[arg(value_name = "TEXT", required_unless_present = "option")]
        text: Option<String>,
    },
    /// Skip one Question; the waiting run continues without an answer Message.
    Skip {
        /// The Question identifier.
        question: Id,
    },
}

#[derive(Subcommand)]
pub(super) enum RuleCommand {
    /// List rules.
    List {
        /// Only the rules of this Bot.
        #[arg(long, conflicts_with = "all")]
        bot: Option<Id>,
        /// List the rules of every Bot you own, across Bots, MCP servers, and
        /// Computers.
        #[arg(long, conflicts_with = "bot")]
        all: bool,
        /// Print the rule list as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Add a rule that asks before, or allows, matching actions.
    ///
    /// A Computer action is a built-in tool such as shell or write_file, which
    /// only a Bot on a Local Computer can have a rule for. A Space-served call
    /// is a skill's script (--tool run_skill_script with --skill and --script)
    /// or an MCP server's tool (--tool with --server, or --tool alone for every
    /// server that offers that tool name), and a Bot on either Computer can
    /// have a rule for it. A rule names one of these kinds, and its prefixes
    /// fit the tool it names.
    Add {
        /// The Bot the rule applies to.
        #[arg(long)]
        bot: Id,
        /// What the rule does: ask before the action, or allow it.
        #[arg(long, value_enum)]
        effect: RuleEffectChoice,
        /// The tool the rule matches: a built-in tool such as shell or
        /// write_file, run_skill_script with --skill and --script, or the name
        /// of a tool an MCP server lists.
        #[arg(long)]
        tool: String,
        /// Match shell commands that start with this text.
        #[arg(long)]
        command_prefix: Option<String>,
        /// Match file paths that start with this text.
        #[arg(long)]
        path_prefix: Option<String>,
        /// Match a skill's script by the skill's name; with --script.
        #[arg(long, requires = "script")]
        skill: Option<String>,
        /// Match one script of that skill by its file name; with --skill.
        #[arg(long, requires = "skill")]
        script: Option<String>,
        /// Match a tool an MCP server gives, by the server's name; without it
        /// an MCP tool name matches every enabled server that offers it.
        #[arg(long)]
        server: Option<String>,
    },
    /// Remove one rule.
    Remove {
        /// The rule identifier.
        rule: Id,
    },
}

/// The effect a `rule add` asks the Space for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub(super) enum RuleEffectChoice {
    /// Ask before each matching action.
    Ask,
    /// Allow matching actions without asking.
    Allow,
}

impl RuleEffectChoice {
    /// Returns the pinned wire value.
    fn wire(self) -> &'static str {
        match self {
            Self::Ask => "ask",
            Self::Allow => "allow",
        }
    }
}

impl From<RuleEffectChoice> for RuleEffect {
    fn from(choice: RuleEffectChoice) -> Self {
        match choice {
            RuleEffectChoice::Ask => Self::Ask,
            RuleEffectChoice::Allow => Self::Allow,
        }
    }
}

/// Parses the one-based option number a Question answer names.
fn parse_option_number(value: &str) -> Result<usize> {
    let number = value
        .parse::<usize>()
        .with_context(|| format!("{value:?} is not a whole option number"))?;
    if number == 0 {
        bail!("--option starts at 1");
    }

    Ok(number)
}

/// Answers one approval and prints what the Space decided.
async fn decide(
    credential: &Credential,
    approval: Id,
    allow: bool,
    always: bool,
    outgoing_draft: Option<OutgoingDraftValues>,
) -> Result<()> {
    let result: ApprovalDecisionResult = client::command_typed(
        credential,
        CommandCall::ApprovalDecide {
            approval,
            allow,
            lasting: always,
            outgoing_draft,
        },
    )
    .await?;
    println!("{}", approval_decision_line(&result, allow, approval)?);

    Ok(())
}

pub(super) fn approval_decision_line(
    result: &ApprovalDecisionResult,
    allow: bool,
    approval: Id,
) -> Result<String> {
    if result.status == neha_space_api::responses::ApprovalDecisionStatus::Expired {
        bail!("Approval {approval} expired; no action was executed.");
    }
    let run = result.run.to_string();
    Ok(decision_line(allow, approval, Some(&run)))
}

/// The line that reports one answered approval.
pub(super) fn decision_line(allow: bool, approval: Id, run: Option<&str>) -> String {
    let verb = if allow { "Allowed" } else { "Denied" };
    match run {
        Some(run) => format!("{verb} {approval} for run {run}."),
        None => format!("{verb} {approval}."),
    }
}

/// Refuses a recipient override when the draft binding maps no recipient.
pub(super) fn check_outgoing_draft_to_override(
    draft: &neha::record::OutgoingDraft,
    to: Option<&str>,
) -> Result<()> {
    if to.is_some() && !draft.binding.maps("to") {
        bail!("this outgoing draft has no recipient field; omit --to");
    }
    Ok(())
}

/// Lists the approvals waiting for the caller.
pub(super) async fn approval(command: ApprovalCommand) -> Result<()> {
    if let ApprovalCommand::Rule { command } = command {
        return rule(command).await;
    }
    let credential = Credential::load()?;
    match command {
        ApprovalCommand::Rule { .. } => unreachable!("handled above"),
        ApprovalCommand::List { json } => {
            let list: Vec<CommandApprovalCard> =
                client::command_typed(&credential, CommandCall::ApprovalList { chat: None })
                    .await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&list)?);
                return Ok(());
            }
            for row in approval_rows(&list) {
                println!("{row}");
            }
        }
        ApprovalCommand::Show { approval, json } => {
            let list: Vec<CommandApprovalCard> =
                client::command_typed(&credential, CommandCall::ApprovalList { chat: None })
                    .await?;
            let found = find_approval(&list, approval)
                .with_context(|| format!("there is no pending approval {approval}"))?;
            if json {
                println!("{}", serde_json::to_string_pretty(&found)?);
                return Ok(());
            }
            println!("{}", approval_row(found));
            write_approval_details(&mut std::io::stdout().lock(), found)?;
        }
        ApprovalCommand::Allow {
            approval,
            always,
            to,
            subject,
            body,
            body_file,
        } => {
            let has_draft_edit =
                to.is_some() || subject.is_some() || body.is_some() || body_file.is_some();
            let outgoing_draft = if always || has_draft_edit {
                let list: Vec<CommandApprovalCard> =
                    client::command_typed(&credential, CommandCall::ApprovalList { chat: None })
                        .await?;
                let card = find_approval(&list, approval);
                let pending_draft = card.and_then(approval_outgoing_draft);
                if always && pending_draft.is_some() {
                    bail!(
                        "an outgoing draft can only be sent once; omit --always and review the draft first"
                    );
                }
                if has_draft_edit {
                    let (draft, decided) = pending_draft.with_context(|| {
                        format!("approval {approval} does not carry an editable outgoing draft")
                    })?;
                    check_outgoing_draft_to_override(draft, to.as_deref())?;
                    let mut values = decided.unwrap_or(&draft.values).clone();
                    if let Some(to) = to {
                        values.to = to;
                    }
                    if let Some(subject) = subject {
                        values.subject = Some(subject);
                    }
                    if let Some(body) = body {
                        values.body = body;
                    } else if let Some(path) = body_file {
                        values.body = std::fs::read_to_string(&path)
                            .with_context(|| format!("cannot read {}", path.display()))?;
                    }
                    values
                        .validate_for_binding(draft.kind, draft.binding.maps("to"))
                        .map_err(|error| anyhow::anyhow!("{error}"))?;
                    Some(values)
                } else {
                    None
                }
            } else {
                None
            };
            decide(&credential, approval, true, always, outgoing_draft).await?;
        }
        ApprovalCommand::Deny { approval } => {
            decide(&credential, approval, false, false, None).await?;
        }
        ApprovalCommand::Exception { command } => {
            approval_exception(&credential, command).await?;
        }
    }

    Ok(())
}

/// Runs one `neha approval exception` subcommand.
async fn approval_exception(
    credential: &Credential,
    command: ApprovalExceptionCommand,
) -> Result<()> {
    match command {
        ApprovalExceptionCommand::List { json } => {
            let result: PreferenceListResult =
                client::command_typed(credential, CommandCall::PreferenceList).await?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&result.approval_exceptions)?
                );
            } else {
                for row in approval_exception_rows(&result.approval_exceptions) {
                    println!("{row}");
                }
            }
        }
        ApprovalExceptionCommand::Add { effect, text, json } => {
            let result: ApprovalExceptionsResult = client::command_typed(
                credential,
                CommandCall::ApprovalExceptionAdd {
                    effect: effect.into(),
                    text,
                },
            )
            .await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&result)?);
            } else {
                println!(
                    "Added approval exception ({} total).",
                    result.approval_exceptions.len()
                );
                for row in approval_exception_rows(&result.approval_exceptions) {
                    println!("{row}");
                }
            }
        }
        ApprovalExceptionCommand::Remove { id, json } => {
            let result: ApprovalExceptionsResult = client::command_typed(
                credential,
                CommandCall::ApprovalExceptionRemove { id: id.clone() },
            )
            .await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&result)?);
            } else {
                println!("Removed approval exception {}.", escape_text(&id));
            }
        }
        ApprovalExceptionCommand::Enable { id, json } => {
            let result: ApprovalExceptionsResult = client::command_typed(
                credential,
                CommandCall::ApprovalExceptionToggle {
                    id: id.clone(),
                    enabled: true,
                },
            )
            .await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&result)?);
            } else {
                println!("Enabled approval exception {}.", escape_text(&id));
            }
        }
        ApprovalExceptionCommand::Disable { id, json } => {
            let result: ApprovalExceptionsResult = client::command_typed(
                credential,
                CommandCall::ApprovalExceptionToggle {
                    id: id.clone(),
                    enabled: false,
                },
            )
            .await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&result)?);
            } else {
                println!("Disabled approval exception {}.", escape_text(&id));
            }
        }
    }

    Ok(())
}

/// Formats effective approval exceptions one per line.
pub(super) fn approval_exception_rows(exceptions: &[ApprovalExceptionView]) -> Vec<String> {
    exceptions
        .iter()
        .map(|entry| {
            let effect = match entry.effect {
                RuleEffect::Ask => "ask",
                RuleEffect::Allow => "allow",
            };
            let state = if entry.enabled { "enabled" } else { "disabled" };
            let text = if entry.text.is_empty() {
                "(built-in)".to_owned()
            } else {
                escape_text(&entry.text)
            };
            format!("{}  {effect}  {state}  {text}", escape_text(&entry.id))
        })
        .collect()
}

/// Returns one pending Approval, when the answer carries it.
fn find_approval(list: &[CommandApprovalCard], approval: Id) -> Option<&CommandApprovalCard> {
    list.iter().find(|card| match card {
        CommandApprovalCard::Full(full) => full.approval == approval,
        CommandApprovalCard::Audience(audience) => audience.approval == approval,
    })
}

/// The Questions and names needed to render one conversation or all of them.
pub(super) struct QuestionDirectory {
    /// Every Question in the selected Conversations, including decided ones.
    pub(super) questions: Vec<QuestionView>,
    /// The Bots whose names the rows show.
    pub(super) bots: Vec<BotListEntry>,
    /// The Chats and Groups whose names the details show.
    pub(super) conversations: Vec<ConversationView>,
}

/// Reads Questions from one Conversation or every Conversation the User reads.
pub(super) async fn question_directory(
    credential: &Credential,
    chat: Option<Id>,
    group: Option<Id>,
) -> Result<QuestionDirectory> {
    let conversations: Vec<ConversationView> =
        client::command_typed(credential, CommandCall::ConversationList).await?;
    let ids = match (chat, group) {
        (Some(chat), None) => vec![chat],
        (None, Some(group)) => vec![group],
        (None, None) => conversations.iter().map(ConversationView::id).collect(),
        (Some(_), Some(_)) => bail!("a Question read names either --chat or --group"),
    };
    let mut questions = Vec::new();
    for conversation in ids {
        let listed: Vec<QuestionView> =
            client::command_typed(credential, CommandCall::QuestionList { conversation }).await?;
        questions.extend(listed);
    }
    let bots: Vec<BotListEntry> = client::command_typed(credential, CommandCall::BotList).await?;

    Ok(QuestionDirectory {
        questions,
        bots,
        conversations,
    })
}

/// Runs one Question command.
pub(super) async fn question(command: QuestionCommand) -> Result<()> {
    let credential = Credential::load()?;
    match command {
        QuestionCommand::List {
            chat,
            group,
            board,
            json,
        } => {
            let directory = question_directory(&credential, chat, group.or(board)).await?;
            let mut waiting = Vec::new();
            for view in directory
                .questions
                .iter()
                .filter(|view| pending_question_for(view, credential.account.id))
            {
                let run = view.run;
                let shown: neha_space_api::responses::RunShowResult =
                    client::command_typed(&credential, CommandCall::RunShow { run }).await?;
                if shown.status == neha::record::RunStatus::Waiting
                    && shown.question == Some(view.question)
                {
                    waiting.push(view);
                }
            }
            if json {
                println!("{}", serde_json::to_string_pretty(&waiting)?);
                return Ok(());
            }
            for view in waiting {
                println!("{}", question_row(view, &directory.bots)?);
            }
        }
        QuestionCommand::Show { question, json } => {
            let directory = question_directory(&credential, None, None).await?;
            let found = find_question(&directory.questions, question)
                .with_context(|| format!("there is no readable Question {question}"))?;
            if json {
                println!("{}", serde_json::to_string_pretty(&found)?);
                return Ok(());
            }
            write_question_details(
                &mut std::io::stdout().lock(),
                found,
                &directory.bots,
                &directory.conversations,
            )?;
        }
        QuestionCommand::Answer {
            question,
            option,
            text,
        } => {
            let directory = question_directory(&credential, None, None).await?;
            let found = find_question(&directory.questions, question)
                .with_context(|| format!("there is no readable Question {question}"))?;
            let decision = question_answer(found, option, text)?;
            let result: QuestionDecideResult = client::command_typed(
                &credential,
                CommandCall::QuestionDecide { question, decision },
            )
            .await?;
            print_question_decision(&result, question, false)?;
        }
        QuestionCommand::Skip { question } => {
            let result: QuestionDecideResult = client::command_typed(
                &credential,
                CommandCall::QuestionDecide {
                    question,
                    decision: QuestionAnswer::Skipped,
                },
            )
            .await?;
            print_question_decision(&result, question, true)?;
        }
    }

    Ok(())
}

/// Prints a recorded Question decision, or fails when the request expired.
pub(super) fn print_question_decision(
    result: &QuestionDecideResult,
    question: Id,
    skipped: bool,
) -> Result<()> {
    if result.status == Some(neha_space_api::responses::QuestionDecideStatus::Expired) {
        bail!("Question {question} expired; no answer was recorded.");
    }
    match (skipped, result.run) {
        (true, Some(run)) => println!("Skipped {question} for run {run}."),
        (false, Some(run)) => println!("Answered {question} for run {run}."),
        (true, None) | (false, None) => bail!("the answer has no run"),
    }
    Ok(())
}

/// Returns one readable Question by identifier.
pub(super) fn find_question(questions: &[QuestionView], question: Id) -> Option<&QuestionView> {
    questions.iter().find(|view| view.question == question)
}

/// Returns whether one Question still waits for this User.
pub(super) fn pending_question_for(view: &QuestionView, user: Id) -> bool {
    view.acting == user && view.pending()
}

/// The Bot name a row shows, or its identifier when the Bot is gone.
fn question_bot_name(bots: &[BotListEntry], bot: Id) -> String {
    bots.iter()
        .find(|entry| entry.bot.id == bot)
        .map(|entry| entry.bot.name.clone())
        .unwrap_or_else(|| bot.to_string())
}

/// The Chat or Group label a Question's details show.
fn question_conversation(conversations: &[ConversationView], chat: Id) -> String {
    let Some(conversation) = conversations
        .iter()
        .find(|conversation| conversation.id() == chat)
    else {
        return format!("chat {chat}");
    };
    match conversation {
        ConversationView::Group(group) => format!("group {chat} ({})", escape_text(&group.name)),
        ConversationView::Board(board) => format!("board {chat} ({})", escape_text(&board.name)),
        ConversationView::Chat(_) => format!("chat {chat}"),
    }
}

/// Formats one waiting Question as a single line.
pub(super) fn question_row(question: &QuestionView, bots: &[BotListEntry]) -> Result<String> {
    let bot = question.bot;
    let details = question_summary(&question.input);
    let expiry = question
        .expires_at
        .and_then(|expires| remaining_minutes(&expires.to_string(), Timestamp::now()))
        .map(|minutes| {
            format!(
                "  expires in {minutes} minute{}",
                if minutes == 1 { "" } else { "s" }
            )
        })
        .unwrap_or_default();

    Ok(format!(
        "{}  {}  {} ({})  {}{details}{expiry}",
        question.question,
        question.run,
        escape_text(&question_bot_name(bots, bot)),
        bot,
        escape_text(&question.input.text),
    ))
}

/// The compact choices or fields `question list` appends to a Question row.
fn question_summary(input: &neha::record::QuestionInput) -> String {
    let mut out = String::new();
    let multi = input.multi == Some(true);
    if let Some(fields) = input.fields.as_deref().filter(|fields| !fields.is_empty()) {
        out.push_str(&format!("  [{} fields]", fields.len()));
        for (index, field) in fields.iter().enumerate() {
            out.push_str(&format!(
                "  {}. {}",
                index + 1,
                escape_text(field.label.trim())
            ));
            match &field.kind {
                neha::record::QuestionFieldKind::Choice { options } => {
                    out.push_str(&format!(": {}", option_list(options)));
                }
                neha::record::QuestionFieldKind::MultiChoice { options } => {
                    out.push_str(&format!(": multi-select {}", option_list(options)));
                }
                neha::record::QuestionFieldKind::Text { placeholder } => {
                    match placeholder
                        .as_deref()
                        .map(str::trim)
                        .filter(|hint| !hint.is_empty())
                    {
                        Some(hint) => {
                            out.push_str(&format!(": placeholder {}", escape_text(hint)));
                        }
                        None => out.push_str(": text"),
                    }
                }
                neha::record::QuestionFieldKind::Boolean {
                    yes_label,
                    no_label,
                } => {
                    let (yes, no) = boolean_labels(yes_label.as_deref(), no_label.as_deref());
                    out.push_str(&format!(": {} / {}", escape_text(&yes), escape_text(&no)));
                }
            }
        }
        return out;
    }
    if multi {
        out.push_str("  [multi-select]");
    }
    if let Some(options) = input.options.as_deref() {
        for (index, option) in options.iter().enumerate() {
            out.push_str(&format!("  {}. {}", index + 1, escape_text(option)));
        }
    }
    out
}

/// One field's numbered options as `1. A, 2. B`.
fn option_list(options: &[String]) -> String {
    options
        .iter()
        .enumerate()
        .map(|(index, option)| format!("{}. {}", index + 1, escape_text(option)))
        .collect::<Vec<_>>()
        .join(", ")
}

/// Returns the two labels a boolean field shows, with English defaults.
fn boolean_labels(yes: Option<&str>, no: Option<&str>) -> (String, String) {
    let yes = yes
        .map(str::trim)
        .filter(|label| !label.is_empty())
        .unwrap_or("Yes");
    let no = no
        .map(str::trim)
        .filter(|label| !label.is_empty())
        .unwrap_or("No");
    (yes.to_owned(), no.to_owned())
}

/// The state a Question's details show.
pub(super) fn question_state(question: &QuestionView) -> &'static str {
    if question.closed {
        "closed"
    } else if question.expired {
        "expired"
    } else {
        match question.decision {
            Some(QuestionDecision::Answered { .. }) => "answered",
            Some(QuestionDecision::Skipped) => "skipped",
            None => "waiting",
        }
    }
}

/// Whole minutes until a deadline, rounded up; zero when it has passed.
pub(super) fn remaining_minutes(expires_at: &str, now: Timestamp) -> Option<u64> {
    let expires = expires_at.parse::<Timestamp>().ok()?;
    let micros = i128::from(expires.as_microseconds()) - i128::from(now.as_microseconds());
    let minute = 60_000_000;
    Some(if micros <= 0 {
        0
    } else {
        ((micros + minute - 1) / minute) as u64
    })
}

/// Builds the decision `question answer` sends from its option and text.
pub(super) fn question_answer(
    question: &QuestionView,
    option: Option<usize>,
    text: Option<String>,
) -> Result<QuestionAnswer> {
    let multi = question.input.multi == Some(true);
    let form = question.input.fields.is_some();
    if option.is_some() && (multi || form) {
        bail!(
            "--option picks one option of a single-choice Question; \
             pass the answer as the TEXT argument for a multiple-choice Question or a form"
        );
    }
    let Some(option) = option else {
        let text = text.unwrap_or_default();
        if text.trim().is_empty() {
            bail!("a Question answer needs text or --option");
        }
        return Ok(QuestionAnswer::Answered {
            text: text.trim().to_owned(),
            option: None,
            options: None,
            answers: None,
        });
    };
    let options = question
        .input
        .options
        .as_ref()
        .context("this Question has no options")?;
    let chosen = options
        .get(option.checked_sub(1).context("--option starts at 1")?)
        .with_context(|| format!("--option {option} is not offered by this Question"))?
        .to_owned();
    let typed = text.unwrap_or_default();
    let typed = typed.trim();
    let text = if typed.is_empty() {
        chosen
    } else {
        format!("{chosen}\n{typed}")
    };

    Ok(QuestionAnswer::Answered {
        text,
        option: Some(option - 1),
        options: None,
        answers: None,
    })
}

/// Prints one Question, its Conversation, and its current state.
pub(super) fn write_question_details(
    out: &mut impl Write,
    question: &QuestionView,
    bots: &[BotListEntry],
    conversations: &[ConversationView],
) -> Result<()> {
    let id = question.question;
    let run = question.run;
    let bot = question.bot;
    let chat = question.chat;
    writeln!(out, "Question {id}: {}", question_state(question))?;
    writeln!(out, "  run {run}")?;
    writeln!(
        out,
        "  bot {bot} ({})",
        escape_text(&question_bot_name(bots, bot))
    )?;
    writeln!(out, "  {}", question_conversation(conversations, chat))?;
    writeln!(out, "  step {}", question.step)?;
    writeln!(out, "  index {}", question.index)?;
    writeln!(out, "  question {}", escape_text(&question.input.text))?;
    if let Some(detail) = question
        .input
        .detail
        .as_deref()
        .filter(|detail| !detail.is_empty())
    {
        writeln!(out, "  detail {}", escape_text(detail))?;
    }
    if question.input.multi == Some(true) {
        writeln!(out, "  multi-select")?;
    }
    if let Some(options) = question.input.options.as_ref() {
        for (index, option) in options.iter().enumerate() {
            writeln!(out, "  option {} {}", index + 1, escape_text(option))?;
        }
    }
    if let Some(fields) = question.input.fields.as_ref() {
        for (field_index, field) in fields.iter().enumerate() {
            writeln!(
                out,
                "  field {} {}",
                field_index + 1,
                escape_text(field.label.trim())
            )?;
            match &field.kind {
                neha::record::QuestionFieldKind::Choice { options } => {
                    for (index, option) in options.iter().enumerate() {
                        writeln!(out, "    option {} {}", index + 1, escape_text(option))?;
                    }
                }
                neha::record::QuestionFieldKind::MultiChoice { options } => {
                    writeln!(out, "    multi-select")?;
                    for (index, option) in options.iter().enumerate() {
                        writeln!(out, "    option {} {}", index + 1, escape_text(option))?;
                    }
                }
                neha::record::QuestionFieldKind::Text { placeholder } => {
                    match placeholder
                        .as_deref()
                        .map(str::trim)
                        .filter(|hint| !hint.is_empty())
                    {
                        Some(hint) => writeln!(out, "    placeholder {}", escape_text(hint))?,
                        None => writeln!(out, "    text")?,
                    }
                }
                neha::record::QuestionFieldKind::Boolean {
                    yes_label,
                    no_label,
                } => {
                    let (yes, no) = boolean_labels(yes_label.as_deref(), no_label.as_deref());
                    writeln!(out, "    yes {}", escape_text(&yes))?;
                    writeln!(out, "    no {}", escape_text(&no))?;
                }
            }
        }
    }
    if let Some(answer) = question.answer {
        writeln!(out, "  answer {answer}")?;
    }
    if let Some(QuestionDecision::Answered { text, .. }) = &question.decision {
        writeln!(out, "  answer text {}", escape_text(text))?;
    }
    if let Some(expires) = question.expires_at {
        let expires = expires.to_string();
        match remaining_minutes(&expires, Timestamp::now()) {
            Some(minutes) if question_state(question) == "waiting" => writeln!(
                out,
                "  expires {expires} ({minutes} minute{} remaining)",
                if minutes == 1 { "" } else { "s" }
            )?,
            _ => writeln!(out, "  expires {expires}")?,
        }
    }

    Ok(())
}

/// One row per pending approval: approval, run, bot, tool, reason, summary.
fn approval_rows(list: &[CommandApprovalCard]) -> Vec<String> {
    list.iter().map(approval_row).collect()
}

/// Formats one pending approval as a single line.
pub(super) fn approval_row(approval: &CommandApprovalCard) -> String {
    let row = match approval {
        CommandApprovalCard::Audience(audience) => format!(
            "{}  {}  {}  {}  waiting for {}",
            audience.approval,
            audience.conversation,
            audience.bot,
            escape_text(&audience.tool),
            audience.waiting_on,
        ),
        CommandApprovalCard::Full(full) => format!(
            "{}  {}  {}  {}  {}  {}",
            full.approval,
            full.run,
            full.bot,
            escape_text(&full.tool),
            full.reason.as_str(),
            escape_text(&full.summary)
        ),
    };
    match approval_outgoing_draft(approval) {
        Some((draft, _)) if draft.binding.maps("to") => format!(
            "{row}  [{source} draft to {to}]",
            source = escape_text(&draft.source),
            to = escape_text(&draft.values.to),
        ),
        Some((draft, _)) => format!(
            "{row}  [{source} draft]",
            source = escape_text(&draft.source),
        ),
        None => row,
    }
}

/// Prints where one approval sits in its run.
pub(super) fn write_approval_details(
    out: &mut impl Write,
    approval: &CommandApprovalCard,
) -> Result<()> {
    match approval {
        CommandApprovalCard::Audience(audience) => {
            write_audience_details(out, audience)?;
        }
        CommandApprovalCard::Full(full) => {
            write_full_details(out, full)?;
        }
    }

    Ok(())
}

/// Prints the audience projection's details.
fn write_audience_details(out: &mut impl Write, approval: &ApprovalAudienceView) -> Result<()> {
    if let Some(reason) = approval.review_reason.as_deref() {
        writeln!(out, "  review {}", escape_text(reason))?;
    }
    writeln!(out, "  conversation {}", approval.conversation)?;
    writeln!(out, "  waiting for {}", approval.waiting_on)?;
    writeln!(out, "  can answer {}", approval.can_answer)?;
    if let Some(draft) = approval.outgoing_draft.as_ref() {
        write_outgoing_draft(out, "  ", draft, approval.decided_outgoing_draft.as_ref())?;
    }
    Ok(())
}

/// Prints the full card's details.
fn write_full_details(out: &mut impl Write, approval: &ApprovalCardFull) -> Result<()> {
    if let Some(reason) = approval.review_reason.as_deref() {
        writeln!(out, "  review {}", escape_text(reason))?;
    }
    writeln!(out, "  step {}", approval.step)?;
    if let Some(index) = approval.index {
        writeln!(out, "  index {index}")?;
    }
    writeln!(out, "  action {}", approval.action)?;
    writeln!(out, "  chat {}", approval.chat)?;
    if let Some(rule) = approval.rule {
        writeln!(out, "  rule {rule}")?;
    }
    // The directory the run works in, when it named one: the action lands
    // there, so the User reads it before answering.
    if let Some(cwd) = approval.cwd.as_deref() {
        writeln!(out, "  cwd {}", escape_text(cwd))?;
    }
    // An ambiguous approval cannot name one rule; saying so lets the User
    // know the answer may create a different lasting rule than expected.
    let ambiguous = approval.ambiguous.unwrap_or(false);
    writeln!(out, "  ambiguous {ambiguous}")?;
    if let Some(cautions) = approval.cautions.as_deref() {
        for &caution in cautions {
            writeln!(out, "  caution {}", super::caution_text(caution))?;
        }
    }
    if let Some(arguments) = approval.arguments.as_ref() {
        // The whole action, escaped and never clipped, so the User can check
        // exactly what the approval will run.
        let arguments =
            serde_json::to_string(arguments).context("the approval arguments are not JSON")?;
        writeln!(out, "  arguments {}", escape_text(&arguments))?;
    }
    if let Some(draft) = approval.outgoing_draft.as_ref() {
        write_outgoing_draft(out, "  ", draft, approval.decided_outgoing_draft.as_ref())?;
    }

    Ok(())
}

/// Returns the outgoing draft a card asks about and its final sent values.
fn approval_outgoing_draft(
    card: &CommandApprovalCard,
) -> Option<(
    &neha::record::OutgoingDraft,
    Option<&neha::record::OutgoingDraftValues>,
)> {
    match card {
        CommandApprovalCard::Full(full) => full
            .outgoing_draft
            .as_ref()
            .map(|draft| (draft, full.decided_outgoing_draft.as_ref())),
        CommandApprovalCard::Audience(audience) => audience
            .outgoing_draft
            .as_ref()
            .map(|draft| (draft, audience.decided_outgoing_draft.as_ref())),
    }
}

/// Prints the source, recipient, subject, and body of an outgoing draft.
///
/// The CLI cannot edit a draft in place; it shows the whole text so a User
/// answering `--allow` sends exactly the original draft, and it never offers a
/// lasting answer for these cards.
fn write_outgoing_draft(
    out: &mut impl Write,
    indent: &str,
    draft: &neha::record::OutgoingDraft,
    final_values: Option<&neha::record::OutgoingDraftValues>,
) -> Result<()> {
    writeln!(
        out,
        "{indent}outgoing draft {} ({})",
        escape_text(&draft.source),
        draft.kind.as_str()
    )?;
    let values = final_values.unwrap_or(&draft.values);
    if draft.binding.maps("to") {
        writeln!(out, "{indent}to {}", escape_text(&values.to))?;
    }
    if let Some(subject) = values.subject.as_deref() {
        writeln!(out, "{indent}subject {}", escape_text(subject))?;
    }
    writeln!(out, "{indent}body {}", escape_text(&values.body))?;
    if final_values.is_some() {
        writeln!(out, "{indent}send approved; the Run reports the result")?;
    }
    Ok(())
}

/// Adds or removes approval rules.
pub(super) async fn rule(command: RuleCommand) -> Result<()> {
    let credential = Credential::load()?;
    match command {
        RuleCommand::List { bot, all, json } => {
            let bot = if all { None } else { bot };
            let list: Vec<Rule> =
                client::command_typed(&credential, CommandCall::RuleList { bot }).await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&list)?);
                return Ok(());
            }
            for row in rule_rows(&list) {
                println!("{row}");
            }
        }
        RuleCommand::Add {
            bot,
            effect,
            tool,
            command_prefix,
            path_prefix,
            skill,
            script,
            server,
        } => {
            validate_rule_arguments(
                &tool,
                command_prefix.as_deref(),
                path_prefix.as_deref(),
                skill.as_deref(),
                script.as_deref(),
                server.as_deref(),
            )?;
            let result: RuleAddResult = client::command_typed(
                &credential,
                CommandCall::RuleAdd {
                    bot,
                    computer: None,
                    effect: effect.into(),
                    tool: tool.clone(),
                    command_prefix: command_prefix.clone(),
                    path_prefix: path_prefix.clone(),
                    skill: skill.clone(),
                    script: script.clone(),
                    server: server.clone(),
                },
            )
            .await?;
            println!(
                "{}",
                rule_add_report(
                    &result,
                    bot,
                    effect.wire(),
                    &tool,
                    command_prefix.as_deref(),
                    path_prefix.as_deref(),
                    skill.as_deref(),
                    script.as_deref(),
                    server.as_deref()
                )
            );
        }
        RuleCommand::Remove { rule } => {
            let result: RuleRemoveResult =
                client::command_typed(&credential, CommandCall::RuleRemove { rule }).await?;
            println!("Removed rule {}.", result.rule);
        }
    }

    Ok(())
}

/// One row per rule: rule, bot, effect, tool, and the matching prefix.
pub(super) fn rule_rows(list: &[Rule]) -> Vec<String> {
    list.iter().map(rule_row).collect()
}

/// Formats one rule as a single line.
fn rule_row(rule: &Rule) -> String {
    let view = &rule.rule;
    let mut row = format!(
        "{}  {}  {}  {}",
        view.rule,
        view.bot,
        view.effect.as_str(),
        view.tool
    );
    if let Some(prefix) = view.command_prefix.as_deref() {
        row.push_str(&format!("  command-prefix {prefix}"));
    }
    if let Some(prefix) = view.path_prefix.as_deref() {
        row.push_str(&format!("  path-prefix {prefix}"));
    }
    if let Some(server) = view.server {
        let server = server.to_string();
        let shown = rule.server_name.as_deref().unwrap_or(&server);
        row.push_str(&format!("  server {shown}"));
    }
    if let Some(script) = view.script.as_deref() {
        let skill = rule
            .skill_name
            .clone()
            .or_else(|| view.skill.map(|skill| skill.to_string()))
            .unwrap_or_default();
        row.push_str(&format!("  skill {skill}  script {script}"));
    }

    row
}

/// The line that reports one added rule.
#[allow(clippy::too_many_arguments)]
pub(super) fn rule_add_line(
    rule: Id,
    bot: Id,
    effect: &str,
    tool: &str,
    command_prefix: Option<&str>,
    path_prefix: Option<&str>,
    skill: Option<&str>,
    script: Option<&str>,
    server: Option<&str>,
) -> String {
    let mut line = format!("Added rule {rule} for Bot {bot}: {effect} {tool}");
    if let Some(prefix) = command_prefix {
        line.push_str(&format!(" (command-prefix {prefix:?})"));
    }
    if let Some(prefix) = path_prefix {
        line.push_str(&format!(" (path-prefix {prefix:?})"));
    }
    if let (Some(skill), Some(script)) = (skill, script) {
        line.push_str(&format!(" (skill {skill:?}, script {script:?})"));
    }
    if let Some(server) = server {
        line.push_str(&format!(" (server {server:?})"));
    }

    line
}

/// The line that reports one added rule with the values the Space stored.
///
/// The Space normalizes a prefix before it records the rule; printing what the
/// Space returned shows the rule that actually exists, not the text typed.
#[allow(clippy::too_many_arguments)]
pub(super) fn rule_add_report(
    result: &RuleAddResult,
    bot: Id,
    effect: &str,
    tool: &str,
    command_prefix: Option<&str>,
    path_prefix: Option<&str>,
    skill: Option<&str>,
    script: Option<&str>,
    server: Option<&str>,
) -> String {
    let rule = result.rule;
    let command_prefix = result
        .command_prefix
        .clone()
        .or_else(|| command_prefix.map(str::to_owned));
    let path_prefix = result
        .path_prefix
        .clone()
        .or_else(|| path_prefix.map(str::to_owned));

    // The answer names the server when the rule was about one; the typed
    // name is the fallback for an answer that predates the field.
    let server = result.server_name.as_deref().or(server);

    rule_add_line(
        rule,
        bot,
        effect,
        tool,
        command_prefix.as_deref(),
        path_prefix.as_deref(),
        skill,
        script,
        server,
    )
}

/// Refuses a prefix that cannot match the tool it names.
///
/// The Space validates the rule too; this check turns the refusal into a
/// local error before a request is sent, because a prefix on the wrong tool
/// can only ever match nothing.
pub(super) fn validate_rule_arguments(
    tool: &str,
    command_prefix: Option<&str>,
    path_prefix: Option<&str>,
    skill: Option<&str>,
    script: Option<&str>,
    server: Option<&str>,
) -> Result<()> {
    if command_prefix.is_some() && path_prefix.is_some() {
        bail!("pass at most one of --command-prefix and --path-prefix");
    }
    if let Some(server) = server {
        // A server's tool rule names the server and the tool and carries no
        // prefix, so a prefix with --server can only ever match nothing.
        if command_prefix.is_some() || path_prefix.is_some() {
            bail!("--server names a server's tool and takes no --command-prefix or --path-prefix");
        }
        if server.trim().is_empty() {
            bail!("--server must not be empty");
        }
    }
    let tool = tool.trim();
    if tool.is_empty() {
        bail!("--tool must not be empty");
    }
    let script_rule = skill.is_some() || script.is_some();
    if script_rule && tool != "run_skill_script" {
        bail!("--skill and --script match a skill's script; {tool} is not run_skill_script");
    }
    // A server's tool may be named anything, a built-in spelling included;
    // the server's id tells it from the built-in.
    if server.is_none() && tool == "run_skill_script" && !script_rule {
        bail!("--tool run_skill_script needs --skill and --script");
    }
    if server.is_some() && script_rule {
        bail!("a server rule names a server's tool, not a skill's script");
    }
    if script_rule && (command_prefix.is_some() || path_prefix.is_some()) {
        bail!("--skill and --script take no command or path prefix");
    }
    if let Some(prefix) = command_prefix {
        if tool != "shell" {
            bail!("--command-prefix matches shell actions; {tool} is not shell");
        }
        if prefix.trim().is_empty() {
            bail!("--command-prefix must not be empty");
        }
    }
    if let Some(prefix) = path_prefix {
        if tool == "shell" {
            bail!("--path-prefix matches file actions; shell uses --command-prefix");
        }
        if !matches!(
            tool,
            "read_file" | "write_file" | "edit_file" | "list_files"
        ) {
            bail!(
                "--path-prefix matches file actions (read_file, write_file, edit_file, list_files); \
                 {tool} is not one"
            );
        }
        if prefix.trim().is_empty() {
            bail!("--path-prefix must not be empty");
        }
    }

    Ok(())
}
