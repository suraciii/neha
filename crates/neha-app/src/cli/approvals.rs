//! The `neha approval`, `neha question`, and `neha approval-rule` families.

use std::io::Write;

use anyhow::{Context as _, Result, bail};
use clap::Subcommand;
use neha::id::Id;
use neha::record::{ApprovalRuleEffect, QuestionDecision};
use neha::surface::CommandCall;
use neha::time::Timestamp;
use serde_json::Value;

use super::{entity_id, escape_text, find_entity, id_of, text_of};
use crate::client::{self, Credential};

#[derive(Subcommand)]
pub(super) enum ApprovalCommand {
    /// List approvals waiting for you.
    List,
    /// Show one approval waiting for you.
    Show {
        /// The approval identifier.
        approval: Id,
    },
    /// Allow one approval; the waiting run continues.
    Allow {
        /// The approval identifier.
        approval: Id,
        /// Also allow this kind of action from now on.
        #[arg(long)]
        always: bool,
    },
    /// Deny one approval; the waiting run stops.
    Deny {
        /// The approval identifier.
        approval: Id,
    },
}

#[derive(Subcommand)]
pub(super) enum QuestionCommand {
    /// List Questions waiting for you.
    ///
    /// Without --chat or --group, reads every Conversation you can read.
    List {
        /// Only this Chat's Questions.
        #[arg(long, conflicts_with = "group")]
        chat: Option<Id>,
        /// Only this Group's Questions.
        #[arg(long)]
        group: Option<Id>,
    },
    /// Show one Question and its answer, skip, or expiry state.
    Show {
        /// The Question identifier.
        question: Id,
    },
    /// Answer one Question; the waiting run continues.
    ///
    /// Give TEXT, --option, or both.
    Answer {
        /// The Question identifier.
        question: Id,
        /// The one-based option number shown by `question list` or `show`.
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
pub(super) enum ApprovalRuleCommand {
    /// List Approval rules.
    List {
        /// Only the rules of this Bot.
        #[arg(long)]
        bot: Option<Id>,
    },
    /// Add an Approval rule that asks before, or allows, matching actions.
    ///
    /// A Computer action is a built-in tool such as shell or write_file, which
    /// only a Bot on a Local Computer can have an Approval rule for. A Space-served call
    /// is a skill's script (--tool run_skill_script with --skill and --script)
    /// or an MCP server's tool (--tool with --server, or --tool alone for every
    /// server that offers that tool name), and a Bot on either Computer can
    /// have an Approval rule for it. An Approval rule names one of these kinds, and its prefixes
    /// fit the tool it names.
    Add {
        /// The Bot the Approval rule applies to.
        #[arg(long)]
        bot: Id,
        /// What the Approval rule does: ask before the action, or allow it.
        #[arg(long, value_enum)]
        effect: ApprovalRuleEffectChoice,
        /// The tool the Approval rule matches: a built-in tool such as shell or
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
    /// Remove one Approval rule.
    Remove {
        /// The Approval rule identifier.
        rule: Id,
    },
}

/// The effect an `approval-rule add` asks the Space for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub(super) enum ApprovalRuleEffectChoice {
    /// Ask before each matching action.
    Ask,
    /// Allow matching actions without asking.
    Allow,
}

impl ApprovalRuleEffectChoice {
    /// Returns the pinned wire value.
    fn wire(self) -> &'static str {
        match self {
            Self::Ask => "ask",
            Self::Allow => "allow",
        }
    }
}

impl From<ApprovalRuleEffectChoice> for ApprovalRuleEffect {
    fn from(choice: ApprovalRuleEffectChoice) -> Self {
        match choice {
            ApprovalRuleEffectChoice::Ask => Self::Ask,
            ApprovalRuleEffectChoice::Allow => Self::Allow,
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
async fn decide(credential: &Credential, approval: Id, allow: bool, always: bool) -> Result<()> {
    let result = client::command(
        credential,
        CommandCall::ApprovalDecide {
            approval,
            allow,
            lasting: always,
        },
    )
    .await?;
    println!("{}", approval_decision_line(&result, allow, approval)?);

    Ok(())
}

pub(super) fn approval_decision_line(result: &Value, allow: bool, approval: Id) -> Result<String> {
    if result["status"].as_str() == Some("expired") {
        bail!("Approval {approval} expired; no action was executed.");
    }
    let run = result.get("run").and_then(Value::as_str);
    Ok(decision_line(allow, approval, run))
}

/// The line that reports one answered approval.
pub(super) fn decision_line(allow: bool, approval: Id, run: Option<&str>) -> String {
    let verb = if allow { "Allowed" } else { "Denied" };
    match run {
        Some(run) => format!("{verb} {approval} for run {run}."),
        None => format!("{verb} {approval}."),
    }
}

/// Lists the approvals waiting for the caller.
pub(super) async fn approval(command: ApprovalCommand) -> Result<()> {
    let credential = Credential::load()?;
    match command {
        ApprovalCommand::List => {
            let list =
                client::command(&credential, CommandCall::ApprovalList { chat: None }).await?;
            for row in approval_rows(&list)? {
                println!("{row}");
            }
        }
        ApprovalCommand::Show { approval } => {
            let list =
                client::command(&credential, CommandCall::ApprovalList { chat: None }).await?;
            let found = find_entity(&list, "approval", approval)?
                .with_context(|| format!("there is no pending approval {approval}"))?;
            println!("{}", approval_row(&found)?);
            write_approval_details(&mut std::io::stdout().lock(), &found)?;
        }
        ApprovalCommand::Allow { approval, always } => {
            decide(&credential, approval, true, always).await?;
        }
        ApprovalCommand::Deny { approval } => {
            decide(&credential, approval, false, false).await?;
        }
    }

    Ok(())
}

/// The Questions and names needed to render one conversation or all of them.
pub(super) struct QuestionDirectory {
    /// Every Question in the selected Conversations, including decided ones.
    pub(super) questions: Vec<Value>,
    /// The Bots whose names the rows show.
    pub(super) bots: Value,
    /// The Chats and Groups whose names the details show.
    pub(super) conversations: Value,
}

/// Reads Questions from one Conversation or every Conversation the User reads.
pub(super) async fn question_directory(
    credential: &Credential,
    chat: Option<Id>,
    group: Option<Id>,
) -> Result<QuestionDirectory> {
    let conversations = client::command(credential, CommandCall::ConversationList).await?;
    let ids = match (chat, group) {
        (Some(chat), None) => vec![chat],
        (None, Some(group)) => vec![group],
        (None, None) => conversations
            .as_array()
            .context("no Conversations in the answer")?
            .iter()
            .map(|conversation| id_of(conversation, "id"))
            .collect::<Result<Vec<_>>>()?,
        (Some(_), Some(_)) => bail!("a Question read names either --chat or --group"),
    };
    let mut questions = Vec::new();
    for conversation in ids {
        let listed =
            client::command(credential, CommandCall::QuestionList { conversation }).await?;
        questions.extend(
            listed
                .as_array()
                .context("no Questions in the answer")?
                .iter()
                .cloned(),
        );
    }
    let bots = client::command(credential, CommandCall::BotList).await?;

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
        QuestionCommand::List { chat, group } => {
            let directory = question_directory(&credential, chat, group).await?;
            for view in directory
                .questions
                .iter()
                .filter(|view| pending_question_for(view, credential.account.id))
            {
                let run = entity_id(view, &["run"])?;
                let shown = client::command(&credential, CommandCall::RunShow { run }).await?;
                if shown["status"].as_str() == Some("waiting")
                    && shown["question"].as_str() == view["question"].as_str()
                {
                    println!("{}", question_row(view, &directory.bots)?);
                }
            }
        }
        QuestionCommand::Show { question } => {
            let directory = question_directory(&credential, None, None).await?;
            let found = find_question(&directory.questions, question)?
                .with_context(|| format!("there is no readable Question {question}"))?;
            write_question_details(
                &mut std::io::stdout().lock(),
                &found,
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
            let found = find_question(&directory.questions, question)?
                .with_context(|| format!("there is no readable Question {question}"))?;
            let decision = question_answer(&found, option, text)?;
            let result = client::command(
                &credential,
                CommandCall::QuestionDecide { question, decision },
            )
            .await?;
            print_question_decision(&result, question, false)?;
        }
        QuestionCommand::Skip { question } => {
            let result = client::command(
                &credential,
                CommandCall::QuestionDecide {
                    question,
                    decision: QuestionDecision::Skipped,
                },
            )
            .await?;
            print_question_decision(&result, question, true)?;
        }
    }

    Ok(())
}

/// Prints a recorded Question decision, or fails when the request expired.
pub(super) fn print_question_decision(result: &Value, question: Id, skipped: bool) -> Result<()> {
    if result["status"].as_str() == Some("expired") {
        bail!("Question {question} expired; no answer was recorded.");
    }
    if skipped {
        println!("Skipped {question} for run {}.", id_of(result, "run")?);
    } else {
        println!("Answered {question} for run {}.", id_of(result, "run")?);
    }
    Ok(())
}

/// Returns one readable Question by identifier.
pub(super) fn find_question(questions: &[Value], question: Id) -> Result<Option<Value>> {
    let wanted = question.to_string();

    Ok(questions
        .iter()
        .find(|view| view["question"].as_str() == Some(wanted.as_str()))
        .cloned())
}

/// Returns whether one Question still waits for this User.
pub(super) fn pending_question_for(view: &Value, user: Id) -> bool {
    view["acting"].as_str() == Some(user.to_string().as_str())
        && view["decision"].is_null()
        && !view["expired"].as_bool().unwrap_or(false)
        && !view["closed"].as_bool().unwrap_or(false)
}

/// The Bot name a row shows, or its identifier when the Bot is gone.
fn question_bot_name(bots: &Value, bot: Id) -> Result<String> {
    Ok(find_entity(bots, "id", bot)?
        .and_then(|view| view["name"].as_str().map(str::to_owned))
        .unwrap_or_else(|| bot.to_string()))
}

/// The Chat or Group label a Question's details show.
fn question_conversation(conversations: &Value, chat: Id) -> Result<String> {
    let Some(conversation) = find_entity(conversations, "id", chat)? else {
        return Ok(format!("chat {chat}"));
    };
    if conversation["kind"].as_str() == Some("group") {
        let name = conversation["name"].as_str().unwrap_or_default();
        return Ok(format!("group {chat} ({})", escape_text(name)));
    }

    Ok(format!("chat {chat}"))
}

/// Formats one waiting Question as a single line.
pub(super) fn question_row(question: &Value, bots: &Value) -> Result<String> {
    let bot = entity_id(question, &["bot"])?;
    let options = question["input"]["options"]
        .as_array()
        .map(|options| {
            options
                .iter()
                .enumerate()
                .map(|(index, option)| {
                    format!(
                        "  {}. {}",
                        index + 1,
                        escape_text(option.as_str().unwrap_or_default())
                    )
                })
                .collect::<String>()
        })
        .unwrap_or_default();
    let expiry = question["expires_at"]
        .as_str()
        .and_then(|expires| remaining_minutes(expires, Timestamp::now()))
        .map(|minutes| {
            format!(
                "  expires in {minutes} minute{}",
                if minutes == 1 { "" } else { "s" }
            )
        })
        .unwrap_or_default();

    Ok(format!(
        "{}  {}  {} ({})  {}{options}{expiry}",
        entity_id(question, &["question"])?,
        entity_id(question, &["run"])?,
        escape_text(&question_bot_name(bots, bot)?),
        bot,
        escape_text(text_of(&question["input"], "text")?),
    ))
}

/// The state a Question's details show.
pub(super) fn question_state(question: &Value) -> &'static str {
    if question["closed"].as_bool().unwrap_or(false) {
        "closed"
    } else if question["expired"].as_bool().unwrap_or(false) {
        "expired"
    } else {
        match question["decision"]["kind"].as_str() {
            Some("answered") => "answered",
            Some("skipped") => "skipped",
            _ => "waiting",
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
    question: &Value,
    option: Option<usize>,
    text: Option<String>,
) -> Result<QuestionDecision> {
    let Some(option) = option else {
        let text = text.unwrap_or_default();
        if text.trim().is_empty() {
            bail!("a Question answer needs text or --option");
        }
        return Ok(QuestionDecision::Answered {
            text: text.trim().to_owned(),
            option: None,
        });
    };
    let options = question["input"]["options"]
        .as_array()
        .context("this Question has no options")?;
    let chosen = options
        .get(option.checked_sub(1).context("--option starts at 1")?)
        .and_then(Value::as_str)
        .with_context(|| format!("--option {option} is not offered by this Question"))?
        .to_owned();
    let typed = text.unwrap_or_default();
    let typed = typed.trim();
    let text = if typed.is_empty() {
        chosen
    } else {
        format!("{chosen}\n{typed}")
    };

    Ok(QuestionDecision::Answered {
        text,
        option: Some(option - 1),
    })
}

/// Prints one Question, its Conversation, and its current state.
pub(super) fn write_question_details(
    out: &mut impl Write,
    question: &Value,
    bots: &Value,
    conversations: &Value,
) -> Result<()> {
    let id = entity_id(question, &["question"])?;
    let run = entity_id(question, &["run"])?;
    let bot = entity_id(question, &["bot"])?;
    let chat = entity_id(question, &["chat"])?;
    writeln!(out, "Question {id}: {}", question_state(question))?;
    writeln!(out, "  run {run}")?;
    writeln!(
        out,
        "  bot {bot} ({})",
        escape_text(&question_bot_name(bots, bot)?)
    )?;
    writeln!(out, "  {}", question_conversation(conversations, chat)?)?;
    writeln!(
        out,
        "  step {}",
        question["step"].as_u64().unwrap_or_default()
    )?;
    writeln!(
        out,
        "  index {}",
        question["index"].as_u64().unwrap_or_default()
    )?;
    writeln!(
        out,
        "  question {}",
        escape_text(text_of(&question["input"], "text")?)
    )?;
    if let Some(detail) = question["input"]["detail"]
        .as_str()
        .filter(|detail| !detail.is_empty())
    {
        writeln!(out, "  detail {}", escape_text(detail))?;
    }
    if let Some(options) = question["input"]["options"].as_array() {
        for (index, option) in options.iter().enumerate() {
            writeln!(
                out,
                "  option {} {}",
                index + 1,
                escape_text(option.as_str().unwrap_or_default())
            )?;
        }
    }
    if let Some(answer) = question["answer"].as_str() {
        writeln!(out, "  answer {answer}")?;
    }
    if let Some(text) = question["decision"]["text"].as_str() {
        writeln!(out, "  answer text {}", escape_text(text))?;
    }
    if let Some(expires) = question["expires_at"].as_str() {
        match remaining_minutes(expires, Timestamp::now()) {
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
fn approval_rows(list: &Value) -> Result<Vec<String>> {
    list.as_array()
        .context("no approvals in the answer")?
        .iter()
        .map(approval_row)
        .collect()
}

/// Formats one pending approval as a single line.
pub(super) fn approval_row(approval: &Value) -> Result<String> {
    if let Some(conversation) = approval["conversation"].as_str() {
        return Ok(format!(
            "{}  {}  {}  {}  waiting for {}",
            entity_id(approval, &["approval"])?,
            conversation,
            entity_id(approval, &["bot"])?,
            escape_text(text_of(approval, "tool")?),
            escape_text(text_of(approval, "waiting_on")?),
        ));
    }
    Ok(format!(
        "{}  {}  {}  {}  {}  {}",
        entity_id(approval, &["approval"])?,
        entity_id(approval, &["run"])?,
        entity_id(approval, &["bot"])?,
        escape_text(text_of(approval, "tool")?),
        text_of(approval, "reason")?,
        escape_text(approval["summary"].as_str().unwrap_or_default())
    ))
}

/// Prints where one approval sits in its run.
pub(super) fn write_approval_details(out: &mut impl Write, approval: &Value) -> Result<()> {
    if let Some(conversation) = approval["conversation"].as_str() {
        writeln!(out, "  conversation {conversation}")?;
        writeln!(
            out,
            "  waiting for {}",
            escape_text(text_of(approval, "waiting_on")?)
        )?;
        writeln!(
            out,
            "  can answer {}",
            approval["can_answer"].as_bool().unwrap_or(false)
        )?;
        return Ok(());
    }
    if let Some(step) = approval["step"].as_u64() {
        writeln!(out, "  step {step}")?;
    }
    if let Some(index) = approval["index"].as_u64() {
        writeln!(out, "  index {index}")?;
    }
    if let Some(action) = approval["action"].as_str() {
        writeln!(out, "  action {action}")?;
    }
    if let Some(chat) = approval["chat"].as_str() {
        writeln!(out, "  chat {chat}")?;
    }
    if let Some(rule) = approval["rule"].as_str() {
        writeln!(out, "  Approval rule {rule}")?;
    }
    // The directory the run works in, when it named one: the action lands
    // there, so the User reads it before answering.
    if let Some(cwd) = approval["cwd"].as_str() {
        writeln!(out, "  cwd {}", escape_text(cwd))?;
    }
    // An ambiguous approval cannot name one Approval rule; saying so lets the User
    // know the answer may create a different lasting rule than expected.
    let ambiguous = approval["ambiguous"].as_bool().unwrap_or(false);
    writeln!(out, "  ambiguous {ambiguous}")?;
    if let Some(arguments) = approval.get("arguments") {
        // The whole action, escaped and never clipped, so the User can check
        // exactly what the approval will run.
        let arguments =
            serde_json::to_string(arguments).context("the approval arguments are not JSON")?;
        writeln!(out, "  arguments {}", escape_text(&arguments))?;
    }

    Ok(())
}

/// Adds or removes approval rules.
pub(super) async fn approval_rule(command: ApprovalRuleCommand) -> Result<()> {
    let credential = Credential::load()?;
    match command {
        ApprovalRuleCommand::List { bot } => {
            let list = client::command(&credential, CommandCall::ApprovalRuleList { bot }).await?;
            for row in rule_rows(&list)? {
                println!("{row}");
            }
        }
        ApprovalRuleCommand::Add {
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
            let result = client::command(
                &credential,
                CommandCall::ApprovalRuleAdd {
                    bot,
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
                )?
            );
        }
        ApprovalRuleCommand::Remove { rule } => {
            let result =
                client::command(&credential, CommandCall::ApprovalRuleRemove { rule }).await?;
            let shown = result
                .get("rule")
                .and_then(Value::as_str)
                .map_or_else(|| rule.to_string(), str::to_owned);
            println!("Removed Approval rule {shown}.");
        }
    }

    Ok(())
}

/// One row per rule: rule, bot, effect, tool, and the matching prefix.
pub(super) fn rule_rows(list: &Value) -> Result<Vec<String>> {
    list.as_array()
        .context("no Approval rules in the answer")?
        .iter()
        .map(rule_row)
        .collect()
}

/// Formats one rule as a single line.
fn rule_row(rule: &Value) -> Result<String> {
    let mut row = format!(
        "{}  {}  {}  {}",
        entity_id(rule, &["rule", "id"])?,
        entity_id(rule, &["bot"])?,
        text_of(rule, "effect")?,
        text_of(rule, "tool")?
    );
    if let Some(prefix) = rule["command_prefix"].as_str() {
        row.push_str(&format!("  command-prefix {prefix}"));
    }
    if let Some(prefix) = rule["path_prefix"].as_str() {
        row.push_str(&format!("  path-prefix {prefix}"));
    }
    if let Some(server) = rule["server"].as_str() {
        let shown = rule["server_name"].as_str().unwrap_or(server);
        row.push_str(&format!("  server {shown}"));
    }
    if let Some(script) = rule["script"].as_str() {
        let skill = rule["skill_name"]
            .as_str()
            .or_else(|| rule["skill"].as_str())
            .unwrap_or_default();
        row.push_str(&format!("  skill {skill}  script {script}"));
    }

    Ok(row)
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
    let mut line = format!("Added Approval rule {rule} for Bot {bot}: {effect} {tool}");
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
    result: &Value,
    bot: Id,
    effect: &str,
    tool: &str,
    command_prefix: Option<&str>,
    path_prefix: Option<&str>,
    skill: Option<&str>,
    script: Option<&str>,
    server: Option<&str>,
) -> Result<String> {
    let rule = entity_id(result, &["rule", "id"])?;
    let command_prefix = result.get("command_prefix").map_or_else(
        || command_prefix.map(str::to_owned),
        |value| value.as_str().map(str::to_owned),
    );
    let path_prefix = result.get("path_prefix").map_or_else(
        || path_prefix.map(str::to_owned),
        |value| value.as_str().map(str::to_owned),
    );

    // The answer names the server when the rule was about one; the typed
    // name is the fallback for an answer that predates the field.
    let server = result.get("server_name").and_then(Value::as_str).or(server);

    Ok(rule_add_line(
        rule,
        bot,
        effect,
        tool,
        command_prefix.as_deref(),
        path_prefix.as_deref(),
        skill,
        script,
        server,
    ))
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
        bail!("an MCP server Approval rule names a server's tool, not a Skill's script");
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
        if !matches!(tool, "read_file" | "write_file" | "list_files") {
            bail!(
                "--path-prefix matches file actions (read_file, write_file, list_files); \
                 {tool} is not one"
            );
        }
        if prefix.trim().is_empty() {
            bail!("--path-prefix must not be empty");
        }
    }

    Ok(())
}
