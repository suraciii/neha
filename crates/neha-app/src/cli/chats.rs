//! The `neha chat`, `neha group`, and `neha file` command families.

use std::collections::HashMap;
use std::io::IsTerminal as _;

use anyhow::{Context as _, Result, anyhow, bail};
use clap::{ArgGroup, Subcommand};
use futures_util::{StreamExt as _, stream::FuturesUnordered};
use neha::id::Id;
use neha::record::InFlightMode;
use neha::record::{
    ACTION_CARD_KIND, ActionCardInput, ActionTarget, Author, BoardOpen, GroupMemberRef, GroupOpen,
    GroupPrincipal, GroupRole, INVITATION_CARD_KIND, InvitationCardReference, PluginsTab,
    SKILL_SAVE_CARD_KIND, SettingsSection, SkillLibrary, SkillSaveCardReference,
    SkillSaveCardState, SkillSaveReason, VIEW_CARD_KIND, ViewCardInput, WIDGET_CARD_KIND,
    WidgetCardInput,
};
use neha::seq::Seq;
use neha::surface::{
    CommandCall, DispatchTarget, GroupCreate, GroupUpdate, MessageSend, MessageSendResult,
};
use neha_record::state::{ChatListEntry, GroupView, MessageView, ThreadSummary, UserView};
use neha_space_api::responses::BotListEntry;
use neha_space_api::responses::{
    ChatOpenResult, GroupArchiveResult, GroupBotSubscribeResult, GroupCanvasSaveResult,
    GroupCreateResult, GroupDeleteResult, GroupGrantRevokeResult, GroupGrantSetResult,
    GroupLeaveResult, GroupMemberResult, GroupUpdateResult, MessagePage, RunShowResult,
    ThreadArchiveResult,
};

use super::resolve::confirm_destructive;
use super::{Follow, escape_text, follow_run, waiting_advice, waiting_question_advice};
use crate::client::{self, Credential};

#[derive(Subcommand)]
pub(super) enum ChatCommand {
    /// List your Chats.
    List {
        /// Print the Chat list as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Send a Message, with an optional File, and wait for the Bot's reply.
    #[command(group(
        ArgGroup::new("payload")
            .required(true)
            .multiple(true)
            .args(["text", "file"])
    ))]
    Send {
        /// The Chat identifier.
        #[arg(long)]
        chat: Option<Id>,
        /// The Bot whose Chat to use, or a Bot to address in a Group. Repeat
        /// this option to address several Bots in a Group.
        #[arg(long)]
        bot: Vec<String>,
        /// The Group to send to instead of a Chat.
        #[arg(long, conflicts_with = "chat")]
        group: Option<Id>,
        /// A User member to notify in a Group; repeat for more than one.
        #[arg(long = "user", value_name = "USER", requires = "group")]
        users: Vec<String>,
        /// Address every Bot member of a Group.
        #[arg(long, requires = "group")]
        all_bots: bool,
        /// The Message in this Group to reply to.
        #[arg(long, requires = "group")]
        reply_to: Option<Id>,
        /// The Message text; leave it out when --file carries the Message.
        text: Option<String>,
        /// A file to upload and send with the Message; repeat for up to 10.
        #[arg(long)]
        file: Vec<std::path::PathBuf>,
        /// The directory this run works in; defaults to the Bot's working directory.
        #[arg(long)]
        cwd: Option<std::path::PathBuf>,
        /// Print the run's steps and actions while it works.
        #[arg(long)]
        follow: bool,
        /// Return as soon as the Space records the Message.
        #[arg(long)]
        no_wait: bool,
        /// How this Message behaves while the Bot is already working.
        #[arg(
            long,
            value_name = "MODE",
            value_parser = ["steer", "queue"],
            conflicts_with_all = ["steer", "queue"]
        )]
        in_flight_mode: Option<String>,
        /// Join the Bot's working Run at its next step.
        #[arg(long)]
        steer: bool,
        /// Queue a new Run behind the Bot's active Runs.
        #[arg(long, conflicts_with = "steer")]
        queue: bool,
        /// Print the Message, Run, and reply as JSON.
        #[arg(long)]
        json: bool,
    },
    /// List a Chat's or Group's Files.
    Files {
        /// The Chat identifier.
        #[arg(long)]
        chat: Option<Id>,
        /// The Group to read instead of a Chat.
        #[arg(long, conflicts_with = "chat")]
        group: Option<Id>,
        /// The Bot whose Chat to use instead of --chat.
        #[arg(long)]
        bot: Option<Id>,
    },
    /// Read a Chat's Messages.
    Read {
        /// The Chat identifier.
        chat: Option<Id>,
        /// The Group to read instead of a Chat.
        #[arg(long, conflicts_with = "chat")]
        group: Option<Id>,
        /// Start after this cursor.
        #[arg(long)]
        from: Option<Seq>,
    },
    /// Export a Chat or readable Group as Markdown.
    Export {
        /// The Chat identifier.
        #[arg(long, conflicts_with_all = ["group", "bot"])]
        chat: Option<Id>,
        /// The Group to export instead of a Chat.
        #[arg(long, conflicts_with_all = ["chat", "bot"])]
        group: Option<Id>,
        /// The Bot whose Chat to export instead of --chat.
        #[arg(long, conflicts_with_all = ["chat", "group"])]
        bot: Option<Id>,
        /// Destination file path (prints to stdout when omitted or `-`).
        #[arg(long)]
        out: Option<std::path::PathBuf>,
    },
}

#[derive(Subcommand)]
pub(super) enum ThreadCommand {
    /// List the latest Threads in a Group or standalone Board.
    List {
        #[arg(conflicts_with_all = ["board", "group_option"])]
        group: Option<Id>,
        /// The Group identifier, when named as a flag instead of positionally.
        #[arg(
            long = "group",
            value_name = "GROUP",
            hide = true,
            conflicts_with_all = ["group", "board"]
        )]
        group_option: Option<Id>,
        #[arg(long)]
        board: Option<Id>,
        /// Filter by archive state: exclude, only, or include (default exclude).
        #[arg(long, value_name = "FILTER", value_parser = super::parse_archive_filter)]
        archived: Option<neha::surface::ArchiveFilter>,
        /// How many Threads to print; a Bot's shell defaults to the newest 20.
        #[arg(long)]
        limit: Option<usize>,
        /// List Threads older than this cursor.
        #[arg(long = "before-seq", value_name = "SEQ")]
        before_seq: Option<Seq>,
        /// The Thread id that breaks a tie at `--before-seq` (from the previous page's last row).
        #[arg(long = "before-thread", value_name = "THREAD", requires = "before_seq")]
        before_thread: Option<Id>,
        /// Print the answer as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Start a Thread, optionally addressing one or more Bots.
    Open {
        #[arg(long, required_unless_present = "board", conflicts_with = "board")]
        group: Option<Id>,
        #[arg(long)]
        board: Option<Id>,
        #[arg(long = "bot")]
        bots: Vec<String>,
        text: String,
    },
    /// Reply to the Root of a Thread.
    Reply {
        thread: Id,
        #[arg(long, conflicts_with = "board")]
        group: Option<Id>,
        #[arg(long)]
        board: Option<Id>,
        #[arg(long = "bot")]
        bots: Vec<String>,
        text: String,
    },
    /// Print one page of the Root and Replies, oldest first.
    Read {
        thread: Id,
        #[arg(long, conflicts_with = "board")]
        group: Option<Id>,
        #[arg(long)]
        board: Option<Id>,
        /// How many Messages to print; a Bot's shell defaults to the newest 20.
        #[arg(long)]
        tail: Option<usize>,
        /// Read Messages before this cursor instead of the newest ones.
        #[arg(long = "before-seq", value_name = "SEQ")]
        before_seq: Option<Seq>,
        /// Print the answer as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Archive a Thread and its bound Task.
    Archive {
        thread: Id,
        #[arg(long, conflicts_with = "board")]
        group: Option<Id>,
        #[arg(long)]
        board: Option<Id>,
    },
    /// Restore an archived Thread and its bound Task.
    Unarchive {
        thread: Id,
        #[arg(long, conflicts_with = "board")]
        group: Option<Id>,
        #[arg(long)]
        board: Option<Id>,
    },
}

async fn thread_container(credential: &Credential, explicit: Option<Id>, thread: Id) -> Result<Id> {
    if let Some(container) = explicit {
        return Ok(container);
    }
    let conversations: Vec<neha_record::state::ConversationView> =
        client::command_typed(credential, CommandCall::ConversationList).await?;
    for view in conversations.iter().filter(|view| view.is_threaded()) {
        let group = view.id();
        // Read the named Thread by id: a long-lived Group's directory is
        // paged, so a scan of its newest page would miss an older Thread.
        let threads: Vec<ThreadSummary> = client::command_typed(
            credential,
            CommandCall::GroupThreadsList {
                group,
                archived: Some(neha::surface::ArchiveFilter::Include),
                limit: None,
                before_seq: None,
                before_thread: None,
                threads: Some(vec![thread]),
            },
        )
        .await?;
        if threads.iter().any(|view| view.thread.id == thread) {
            return Ok(group);
        }
    }
    bail!("no readable Thread {thread}")
}

pub(super) async fn thread(command: ThreadCommand) -> Result<()> {
    // A Bot's shell has no User credential; `thread list` and `thread read`
    // pull its own Container through the run token instead.
    if let Some(bot) = client::BotSession::from_env()? {
        match command {
            ThreadCommand::List {
                group,
                group_option,
                board,
                archived,
                limit,
                before_seq,
                before_thread,
                json,
            } => {
                if group.is_some() || group_option.is_some() || board.is_some() {
                    bail!(
                        "a Bot's shell reads only its own Container; omit --group and --board, or use the Bot's built-in group_read tool in a 1:1 Chat"
                    );
                }
                if archived.is_some_and(|filter| filter != neha::surface::ArchiveFilter::Exclude) {
                    bail!(
                        "a Bot's shell lists only active Threads; omit --archived or use --archived exclude"
                    );
                }
                if before_thread.is_some() {
                    bail!(
                        "a Bot's shell lists Threads by --before-seq alone; omit --before-thread"
                    );
                }
                let limit = limit.unwrap_or(20).clamp(1, 100);
                let result = bot.thread_list(limit, before_seq).await?;
                if json {
                    println!("{}", serde_json::to_string_pretty(&result)?);
                } else {
                    for entry in &result.threads {
                        println!("{}", bot_thread_row(entry));
                    }
                    if result.has_more {
                        match result.next_before_seq {
                            Some(next) => {
                                println!("more Threads available; pass --before-seq {next}")
                            }
                            None => println!("more Threads available"),
                        }
                    }
                }
                return Ok(());
            }
            ThreadCommand::Read {
                thread,
                group,
                board,
                tail,
                before_seq,
                json,
            } => {
                if group.is_some() || board.is_some() {
                    bail!(
                        "a Bot's shell reads only its own Container; omit --group and --board, or use the Bot's built-in group_read tool in a 1:1 Chat"
                    );
                }
                let tail = tail.unwrap_or(20).clamp(1, 100);
                let result = bot.thread_read(thread, tail, before_seq).await?;
                if json {
                    println!("{}", serde_json::to_string_pretty(&result)?);
                } else {
                    for row in group_read_rows(&result.messages) {
                        println!("{row}");
                    }
                    if let Some(notice) =
                        truncation_notice(result.truncated, result.messages.len(), tail)
                    {
                        println!("{notice}");
                    }
                }
                return Ok(());
            }
            _ => bail!(
                "a Bot's shell runs `neha thread list [--limit N] [--before-seq SEQ] [--json]` or `neha thread read <thread> [--tail N] [--before-seq SEQ] [--json]`; archiving Threads is a User action"
            ),
        }
    }
    let credential = Credential::load()?;
    let (chat, reply_to, text, bots) = match command {
        ThreadCommand::List {
            group,
            group_option,
            board,
            archived,
            limit,
            before_seq,
            before_thread,
            json,
            ..
        } => {
            let group = group
                .or(group_option)
                .or(board)
                .context("choose a Group or --board")?;
            if limit == Some(0) {
                bail!("--limit must be greater than zero");
            }
            if before_seq.is_some() != before_thread.is_some() {
                bail!("--before-seq and --before-thread travel together");
            }
            let threads: Vec<ThreadSummary> = client::command_typed(
                &credential,
                CommandCall::GroupThreadsList {
                    group,
                    archived,
                    limit,
                    before_seq,
                    before_thread,
                    threads: None,
                },
            )
            .await?;
            // The server bounds a page to its maximum even when the caller
            // names no limit, so a full page is measured against that bound.
            let effective_limit = limit
                .unwrap_or(neha::surface::DEFAULT_GROUP_THREAD_LIST_LIMIT)
                .min(neha::surface::MAX_GROUP_THREAD_LIST_LIMIT);
            let page_full = threads.len() >= effective_limit;
            let last = threads.last().map(|entry| {
                (
                    entry.thread.last_activity_seq.to_string(),
                    entry.thread.id.to_string(),
                )
            });
            for entry in threads {
                println!("{}", group_thread_row(&entry));
            }
            if page_full
                && !json
                && let Some((seq, thread)) = last
            {
                println!(
                    "more Threads available; pass --before-seq {seq} --before-thread {thread}"
                );
            }
            return Ok(());
        }
        ThreadCommand::Archive {
            thread,
            group,
            board,
        } => {
            let chat = thread_container(&credential, group.or(board), thread).await?;
            let _: ThreadArchiveResult = client::command_typed(
                &credential,
                CommandCall::ThreadArchive {
                    chat,
                    thread,
                    archived: true,
                },
            )
            .await?;
            println!("Archived Thread {thread} in {chat}.");
            return Ok(());
        }
        ThreadCommand::Unarchive {
            thread,
            group,
            board,
        } => {
            let chat = thread_container(&credential, group.or(board), thread).await?;
            let _: ThreadArchiveResult = client::command_typed(
                &credential,
                CommandCall::ThreadArchive {
                    chat,
                    thread,
                    archived: false,
                },
            )
            .await?;
            println!("Restored Thread {thread} in {chat}.");
            return Ok(());
        }
        ThreadCommand::Read {
            group,
            board,
            thread,
            tail,
            before_seq,
            json,
        } => {
            let conversation = thread_container(&credential, group.or(board), thread).await?;
            let page: MessagePage = client::command_typed(
                &credential,
                CommandCall::ConversationRead {
                    conversation,
                    thread: Some(thread),
                    from: None,
                    before_seq,
                    limit: tail,
                    roots_only: false,
                    message: None,
                },
            )
            .await?;
            let messages = page.messages;
            if json {
                println!("{}", serde_json::to_string_pretty(&messages)?);
            } else {
                for row in group_read_rows(&messages) {
                    println!("{row}");
                }
            }
            return Ok(());
        }
        ThreadCommand::Open {
            group,
            board,
            text,
            bots,
        } => (
            group.or(board).context("choose --group or --board")?,
            None,
            text,
            bots,
        ),
        ThreadCommand::Reply {
            group,
            board,
            thread,
            text,
            bots,
        } => {
            let conversation = thread_container(&credential, group.or(board), thread).await?;
            (conversation, Some(thread), text, bots)
        }
    };
    let (_, mentions) = resolve_group_members(&credential, &[], &bots).await?;
    let result: MessageSendResult = client::command_typed(
        &credential,
        CommandCall::MessageSend(MessageSend {
            chat,
            reply_to,
            text,
            mentions,
            all_bots: false,
            file: None,
            files: Vec::new(),
            cwd: None,
            cwd_writable: None,
            in_flight_mode: None,
            app_context: Vec::new(),
            locale: None,
        }),
    )
    .await?;
    println!("Thread {}", reply_to.unwrap_or(result.message));
    report_send_targets(&result);
    Ok(())
}

#[derive(Subcommand)]
pub(super) enum GroupCommand {
    /// Create a Group with User and Bot members.
    Create {
        /// The Group's name.
        name: String,
        /// A one-line description of what the Group is for.
        #[arg(long, value_name = "TEXT")]
        description: Option<String>,
        /// A User member's identifier or display name; repeat for more.
        #[arg(long = "user", value_name = "USER")]
        users: Vec<String>,
        /// A Bot member's identifier or name; repeat for more.
        #[arg(long = "bot", value_name = "BOT")]
        bots: Vec<String>,
        /// Let every User in the Space read it.
        #[arg(long)]
        public: bool,
    },
    /// Change a Group's name or description.
    Edit {
        /// The Group identifier.
        group: Id,
        /// Its new name.
        #[arg(long)]
        name: Option<String>,
        /// Its new one-line description.
        #[arg(long, value_name = "TEXT", conflicts_with = "clear_description")]
        description: Option<String>,
        /// Remove the Group's description.
        #[arg(long)]
        clear_description: bool,
    },
    /// List your Groups.
    List {
        /// Print the Group list as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Show a Group's owner and members.
    Show {
        /// The Group identifier.
        group: Id,
        /// Print the Group as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Change a Bot's Group behavior.
    Bot {
        #[command(subcommand)]
        command: GroupBotCommand,
    },
    /// Leave a Group you do not own.
    Leave {
        /// The Group identifier.
        group: Id,
    },
    /// Stop active work and make a Group read-only.
    Archive {
        /// The Group identifier.
        group: Id,
    },
    /// Restore an archived Group and resume Ready Tasks.
    Restore {
        /// The Group identifier.
        group: Id,
    },
    /// Delete a Group you own.
    Delete {
        /// The Group identifier.
        group: Id,
        /// Delete without asking for confirmation.
        #[arg(long)]
        yes: bool,
    },
    /// Add or remove one Group member.
    Member {
        #[command(subcommand)]
        command: GroupMemberCommand,
    },
    /// Set or revoke one Group Grant.
    Grant {
        #[command(subcommand)]
        command: GroupGrantCommand,
    },
    /// List the Group's Thread roots.
    Threads {
        /// The Group identifier.
        group: Id,
    },
    /// Read a Group's recent Threads, or one Thread's Messages.
    Read {
        /// The Group identifier.
        group: Id,
        /// One Thread to read; omit to list the Group's recent Threads.
        #[arg(long)]
        thread: Option<Id>,
        /// How many Messages, or Threads, to print.
        #[arg(long)]
        limit: Option<usize>,
    },
    /// Read or write the Group's shared Markdown Canvas.
    Canvas {
        #[command(subcommand)]
        command: GroupCanvasCommand,
    },
}

#[derive(Subcommand)]
pub(super) enum GroupCanvasCommand {
    /// Print the Group's Canvas.
    Read {
        /// The Group identifier.
        group: Id,
        /// Print the Canvas as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Save a file as the Group's Canvas.
    Write {
        /// The Group identifier.
        group: Id,
        /// The Markdown file to save, when not named with --file.
        #[arg(
            required_unless_present = "named",
            conflicts_with = "named",
            value_name = "FILE"
        )]
        file: Option<std::path::PathBuf>,
        /// The Markdown file to save instead of the positional path.
        #[arg(long = "file", value_name = "PATH")]
        named: Option<std::path::PathBuf>,
        /// The revision you read; defaults to the current one.
        #[arg(long)]
        expected_revision: Option<u64>,
    },
}

#[derive(Subcommand)]
pub(super) enum GroupGrantCommand {
    /// Give a User, Bot, or Everyone a role.
    Set {
        /// The Group identifier.
        group: Id,
        /// The User's identifier.
        #[arg(long, conflicts_with_all = ["bot", "everyone"])]
        user: Option<String>,
        /// The Bot's identifier.
        #[arg(long, conflicts_with_all = ["user", "everyone"])]
        bot: Option<String>,
        /// Every User in the Space, but no Bot.
        #[arg(long, conflicts_with_all = ["user", "bot"])]
        everyone: bool,
        /// The role: read, post, or manage.
        #[arg(value_parser = ["read", "post", "manage"])]
        role: String,
    },
    /// Revoke a User's, Bot's, or Everyone's role.
    Revoke {
        /// The Group identifier.
        group: Id,
        /// The User's identifier.
        #[arg(long, conflicts_with_all = ["bot", "everyone"])]
        user: Option<String>,
        /// The Bot's identifier.
        #[arg(long, conflicts_with_all = ["user", "everyone"])]
        bot: Option<String>,
        /// Every User in the Space, but no Bot.
        #[arg(long, conflicts_with_all = ["user", "bot"])]
        everyone: bool,
    },
}

#[derive(Subcommand)]
pub(super) enum GroupBotCommand {
    /// Set how a Bot answers new Threads in a Group.
    Subscribe {
        /// The Group identifier.
        group: Id,
        /// The Bot's identifier or name.
        bot: String,
        /// Answer only addressed Messages, or every new Thread.
        #[arg(value_parser = parse_group_subscription)]
        subscription: neha::record::GroupBotSubscription,
    },
}

#[derive(Subcommand)]
pub(super) enum GroupMemberCommand {
    /// Add one User or Bot to a Group.
    Add {
        /// The Group identifier.
        group: Id,
        /// The User's identifier or display name.
        #[arg(long = "user", value_name = "USER", conflicts_with = "bot")]
        user: Option<String>,
        /// The Bot's identifier or name.
        #[arg(long = "bot", value_name = "BOT", conflicts_with = "user")]
        bot: Option<String>,
    },
    /// Remove one User or Bot from a Group.
    Remove {
        /// The Group identifier.
        group: Id,
        /// The User's identifier or display name.
        #[arg(long = "user", value_name = "USER", conflicts_with = "bot")]
        user: Option<String>,
        /// The Bot's identifier or name.
        #[arg(long = "bot", value_name = "BOT", conflicts_with = "user")]
        bot: Option<String>,
    },
}

#[derive(Subcommand)]
pub(super) enum FileCommand {
    /// Download a File.
    Get {
        /// The File identifier.
        file: Id,
        /// Where to write it (`-` for stdout); an existing directory receives the File under its name.
        #[arg(long)]
        out: Option<std::path::PathBuf>,
    },
    /// Upload a File into the Chat without sending a Message, and print its id
    /// for a Card to reference. Runs in a Bot's shell only.
    Put {
        /// The file to upload.
        path: std::path::PathBuf,
        /// Print the uploaded File as JSON instead of the one-line summary.
        #[arg(long)]
        json: bool,
    },
}

pub(super) async fn chat(command: ChatCommand) -> Result<()> {
    if let Some(bot) = client::BotSession::from_env()? {
        if let ChatCommand::Export {
            chat,
            group,
            bot: named_bot,
            out,
        } = command
        {
            if chat.is_some() || group.is_some() || named_bot.is_some() {
                bail!(
                    "a Bot's shell exports only its own Conversation; omit --chat, --group, and --bot"
                );
            }
            let bytes = bot.export_chat().await?;
            return write_chat_export(&bytes, out.as_deref());
        }
        let ChatCommand::Send {
            chat,
            bot: named,
            group,
            users,
            all_bots,
            reply_to,
            text,
            file,
            cwd,
            follow,
            no_wait,
            in_flight_mode,
            steer,
            queue,
            json,
        } = command
        else {
            bail!(
                "a Bot's shell can run `neha chat send --file <path>` or `neha chat export [--out <path>]`"
            );
        };
        if !named.is_empty() {
            bail!("a Bot's shell names no Bot");
        }
        if group.is_some() || !users.is_empty() || all_bots || reply_to.is_some() {
            bail!("a Bot's shell sends to its own Chat, not a Group");
        }
        if cwd.is_some() {
            bail!("a Bot's shell cannot choose a working directory");
        }
        if follow {
            bail!("a Bot's shell has no run to follow");
        }
        if no_wait || in_flight_mode.is_some() || steer || queue {
            bail!("a Bot's shell does not accept --no-wait, --in-flight-mode, --steer, or --queue");
        }
        if file.len() != 1 {
            bail!("a Bot's shell sends one File with `neha chat send --file`");
        }
        let file = &file[0];
        let chat = bot.chat(chat)?;
        let uploaded = Some(bot.upload(file).await?);
        let post = bot
            .send(chat, text.unwrap_or_default(), uploaded.as_ref())
            .await?;
        if json {
            println!(
                "{}",
                serde_json::to_string_pretty(&serde_json::json!({
                    "message_id": post.message,
                    "run_id": serde_json::Value::Null,
                    "status": "sent",
                    "reply_text": serde_json::Value::Null,
                    "waiting": false,
                    "runs": [],
                    "file": post.file,
                }))?
            );
            return Ok(());
        }
        println!("Sent {} in Chat {chat}.", post.message);
        if let Some(file) = post.file {
            println!("  file {} ({})", file.id, file.name);
        }

        return Ok(());
    }
    let credential = Credential::load()?;
    match command {
        ChatCommand::List { json } => {
            let result: Vec<ChatListEntry> =
                client::command_typed(&credential, CommandCall::ChatList).await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&result)?);
                return Ok(());
            }
            for chat in &result {
                println!("{}", chat_list_row(chat));
            }
        }
        ChatCommand::Send {
            chat,
            bot,
            group,
            users,
            all_bots,
            reply_to,
            text,
            file,
            cwd,
            follow,
            no_wait,
            in_flight_mode,
            steer,
            queue,
            json,
        } => {
            if group.is_some() && cwd.is_some() {
                bail!("a Group send cannot name --cwd yet");
            }
            if !group.is_some() {
                if !users.is_empty() || all_bots || reply_to.is_some() {
                    bail!("--user, --all-bots, and --reply-to require --group");
                }
                if bot.len() > 1 {
                    bail!("a Chat send names one --bot; use --group to address several Bots");
                }
            }
            let group_send = group.is_some();
            let (users, bots) = resolve_group_members(&credential, &users, &bot).await?;
            let conversation = match group {
                Some(group) => group,
                None => resolve_chat(&credential, chat, bots.first().copied()).await?,
            };
            let mentions = if group_send {
                let mut mentions = users;
                mentions.extend(bots);
                mentions
            } else {
                Vec::new()
            };
            if file.len() > neha::record::MAX_MESSAGE_FILES {
                bail!(
                    "a Message carries at most {} files",
                    neha::record::MAX_MESSAGE_FILES
                );
            }
            let mut uploaded = Vec::with_capacity(file.len());
            for path in &file {
                uploaded.push(client::upload_file(&credential, conversation, path).await?);
            }
            // Validate locally, but send the User's raw spelling. The Space
            // owns the target style and must normalize the path exactly once.
            let cwd = cwd.map(|path| checked_cwd(&path)).transpose()?.flatten();
            let command = CommandCall::MessageSend(MessageSend {
                chat: conversation,
                cwd_writable: cwd.is_some().then_some(true),
                cwd,
                text: text.unwrap_or_default(),
                file: uploaded.first().map(|file| file.id),
                files: uploaded.iter().map(|file| file.id).collect(),
                mentions,
                all_bots,
                reply_to,
                in_flight_mode: in_flight_override(in_flight_mode.as_deref(), steer, queue),
                app_context: Vec::new(),
                locale: None,
            });
            let result: MessageSendResult =
                client::command_message_send(&credential, command).await?;
            if json {
                report_chat_send_json(&credential, conversation, &result, group_send, no_wait)
                    .await?;
                return Ok(());
            }
            if no_wait {
                report_send_targets(&result);
                print_uploaded_files(&uploaded);
                return Ok(());
            }
            let conversation = if let Some(group) = group {
                group
            } else {
                conversation
            };
            if group.is_some() {
                follow_group_send(&credential, conversation, result, follow, true).await?;
                print_uploaded_files(&uploaded);
                return Ok(());
            }
            // A send may resume several waiting Runs; follow all of them. A
            // single target keeps the Chat presentation below.
            if result.targets.len() > 1 {
                follow_group_send(&credential, conversation, result, follow, false).await?;
                print_uploaded_files(&uploaded);
                return Ok(());
            }
            let target = result
                .targets
                .first()
                .context("a Chat Message has no target Run")?;
            let run = target.run();
            if let DispatchTarget::Queued { cwd: Some(cwd), .. } = target {
                println!("  cwd {cwd}");
            }
            let mut progress = Progress::new(follow);
            progress.accepted_chat(target);
            let view = match follow_run(&credential, conversation, run, &mut progress, false, true)
                .await?
            {
                Follow::Finished(view) => view,
                Follow::Waiting => return Ok(()),
            };
            let status = view.status;
            if status == neha::record::RunStatus::Succeeded
                && let Some(rendered) = reply_text(&credential, conversation, &view, false).await?
            {
                println!("{rendered}");
            }
            println!("  run {run} ({})", status.as_str());
            print_uploaded_files(&uploaded);
            if status == neha::record::RunStatus::Cancelled {
                println!("The run was stopped before it finished.");
            } else if status != neha::record::RunStatus::Succeeded {
                bail!("{}", view.error.as_deref().unwrap_or("the run failed"));
            }
        }
        ChatCommand::Files { chat, group, bot } => {
            let conversation = match group {
                Some(group) => group,
                None => match (chat, bot) {
                    (Some(chat), _) => chat,
                    (None, Some(bot)) => retained_chat_for_bot(&credential, bot).await?,
                    (None, None) => resolve_chat(&credential, None, None).await?,
                },
            };
            let result: Vec<neha::surface::FileSummary> = client::command_typed(
                &credential,
                CommandCall::FileList {
                    chat: conversation,
                    before_seq: None,
                    limit: None,
                },
            )
            .await?;
            for file in &result {
                println!(
                    "{}  {}  {} bytes  {}",
                    file.id, file.name, file.size, file.media_type
                );
            }
        }
        ChatCommand::Read { chat, group, from } => {
            let page: MessagePage = match (chat, group) {
                (Some(chat), None) => {
                    client::command_typed(
                        &credential,
                        CommandCall::ChatRead {
                            chat,
                            from,
                            before_seq: None,
                            limit: None,
                            message: None,
                        },
                    )
                    .await?
                }
                (None, Some(group)) => {
                    client::command_typed(
                        &credential,
                        CommandCall::ConversationRead {
                            conversation: group,
                            from,
                            thread: None,
                            before_seq: None,
                            limit: None,
                            roots_only: false,
                            message: None,
                        },
                    )
                    .await?
                }
                (None, None) => {
                    let chat = resolve_chat(&credential, None, None).await?;
                    client::command_typed(
                        &credential,
                        CommandCall::ChatRead {
                            chat,
                            from,
                            before_seq: None,
                            limit: None,
                            message: None,
                        },
                    )
                    .await?
                }
                _ => bail!("a Chat read names a Chat or a Group, not both"),
            };
            for row in chat_read_rows(&page.messages) {
                println!("{row}");
            }
        }
        ChatCommand::Export {
            chat,
            group,
            bot,
            out,
        } => {
            let conversation = match group {
                Some(group) => group,
                None => match (chat, bot) {
                    (Some(chat), _) => chat,
                    (None, Some(bot)) => retained_chat_for_bot(&credential, bot).await?,
                    (None, None) => resolve_chat(&credential, None, None).await?,
                },
            };
            let bytes = client::export_chat(&credential, conversation).await?;
            write_chat_export(&bytes, out.as_deref())?;
        }
    }

    Ok(())
}

/// One Run in the structured answer of `neha chat send --json`.
#[derive(serde::Serialize)]
struct ChatSendRunReport {
    run_id: Id,
    bot: Id,
    status: String,
    reply_text: Option<String>,
    waiting: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    approval: Option<Id>,
    #[serde(skip_serializing_if = "Option::is_none")]
    question: Option<Id>,
}

/// The structured answer of `neha chat send --json`.
#[derive(serde::Serialize)]
struct ChatSendReport {
    message_id: Id,
    run_id: Option<Id>,
    status: String,
    reply_text: Option<String>,
    waiting: bool,
    runs: Vec<ChatSendRunReport>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

/// Prints the structured answer of `neha chat send --json`.
async fn report_chat_send_json(
    credential: &Credential,
    conversation: Id,
    result: &MessageSendResult,
    in_group: bool,
    no_wait: bool,
) -> Result<()> {
    let mut runs: Vec<ChatSendRunReport> = Vec::with_capacity(result.targets.len());
    let mut waiting = false;
    let mut failure: Option<anyhow::Error> = None;

    for target in &result.targets {
        let run = target.run();
        let bot = target.bot();
        if no_wait {
            runs.push(ChatSendRunReport {
                run_id: run,
                bot,
                status: dispatch_target_status(target).to_owned(),
                reply_text: None,
                waiting: false,
                error: None,
                approval: None,
                question: None,
            });
            continue;
        }
        let view = match follow_run_json(credential, run).await {
            Ok(view) => view,
            Err(error) => {
                runs.push(ChatSendRunReport {
                    run_id: run,
                    bot,
                    status: "error".to_owned(),
                    reply_text: None,
                    waiting: false,
                    error: Some(format!("{error:#}")),
                    approval: None,
                    question: None,
                });
                if failure.is_none() {
                    failure = Some(error);
                }
                continue;
            }
        };
        let status = view.status;
        let mut entry = ChatSendRunReport {
            run_id: run,
            bot,
            status: status.as_str().to_owned(),
            reply_text: None,
            waiting: status == neha::record::RunStatus::Waiting,
            error: None,
            approval: None,
            question: None,
        };
        match status {
            neha::record::RunStatus::Waiting => {
                waiting = true;
                entry.approval = view.approval;
                entry.question = view.question;
            }
            neha::record::RunStatus::Succeeded => {
                match reply_text(credential, conversation, &view, in_group).await {
                    Ok(Some(text)) => entry.reply_text = Some(text),
                    Ok(None) => {}
                    Err(error) => {
                        entry.error = Some(format!("{error:#}"));
                        if failure.is_none() {
                            failure = Some(error);
                        }
                    }
                }
            }
            neha::record::RunStatus::Failed => {
                entry.error = view.error.clone();
                if failure.is_none() {
                    failure = Some(anyhow!(
                        "{}",
                        view.error.as_deref().unwrap_or("the run failed")
                    ));
                }
            }
            _ => {}
        }
        runs.push(entry);
    }

    let (run_id, status, reply_text) = if runs.len() == 1 {
        let entry = &runs[0];
        (
            Some(entry.run_id),
            entry.status.clone(),
            entry.reply_text.clone(),
        )
    } else if result.targets.is_empty() || no_wait {
        (None, "sent".to_owned(), None)
    } else if failure.is_some() {
        (None, "error".to_owned(), None)
    } else if waiting {
        (None, "waiting".to_owned(), None)
    } else {
        (None, "completed".to_owned(), None)
    };
    let error = failure.as_ref().map(|error| format!("{error:#}"));
    let report = ChatSendReport {
        message_id: result.message,
        run_id,
        status,
        reply_text,
        waiting,
        runs,
        error,
    };
    println!("{}", serde_json::to_string_pretty(&report)?);
    if let Some(error) = failure {
        return Err(error);
    }
    Ok(())
}

/// Follows one Run for `--json` without printing or answering waits.
async fn follow_run_json(credential: &Credential, run: Id) -> Result<RunShowResult> {
    client::wait_for_run_until(credential, run, |_| {}, |_| true).await
}

/// The wire word for the dispatch result of a `--no-wait` target.
fn dispatch_target_status(target: &DispatchTarget) -> &'static str {
    match target {
        DispatchTarget::Queued { .. } => "queued",
        DispatchTarget::Steered { .. } => "steered",
        DispatchTarget::Answered { .. } => "answered",
        DispatchTarget::Expired { .. } => "expired",
    }
}

fn write_chat_export(bytes: &[u8], out: Option<&std::path::Path>) -> Result<()> {
    match out {
        None => {
            use std::io::Write as _;
            let mut stdout = std::io::stdout();
            stdout.write_all(bytes)?;
            stdout.flush()?;
        }
        Some(path) if path == std::path::Path::new("-") => {
            use std::io::Write as _;
            let mut stdout = std::io::stdout();
            stdout.write_all(bytes)?;
            stdout.flush()?;
        }
        Some(path) => {
            if let Some(parent) = path.parent()
                && !parent.as_os_str().is_empty()
            {
                std::fs::create_dir_all(parent)
                    .with_context(|| format!("cannot create directory {}", parent.display()))?;
            }
            std::fs::write(path, bytes)
                .with_context(|| format!("cannot write {}", path.display()))?;
            println!("{}", path.display());
        }
    }
    Ok(())
}

/// Formats one Chat list row, including the retained read-only marker.
pub(super) fn chat_list_row(chat: &ChatListEntry) -> String {
    let mut row = format!("{}  Bot {}", chat.id, chat.bot);
    if !chat.bot_usable {
        row.push_str("  no longer available");
    }
    row
}

/// Checks a CLI working directory without replacing the User's spelling.
fn checked_cwd(path: &std::path::Path) -> Result<Option<String>> {
    let raw = path.to_string_lossy().into_owned();
    let style = neha::folder::path_style_for_input(&raw);
    if style == neha::folder::PathStyle::Posix && raw.trim().is_empty() {
        return Ok(None);
    }
    let trimmed = if style == neha::folder::PathStyle::Posix {
        raw.trim()
    } else {
        raw.as_str()
    };
    neha::folder::normalize_folder_for(trimmed, style).map_err(|error| {
        if error == neha::folder::FolderError::Empty {
            anyhow!("a working directory {}", error.reason())
        } else {
            anyhow!("a working directory {}: {trimmed}", error.reason())
        }
    })?;
    Ok(Some(raw))
}

/// Reads the one-shot in-flight mode a send named, if it named one.
fn in_flight_override(mode: Option<&str>, steer: bool, queue: bool) -> Option<InFlightMode> {
    mode.map(|mode| InFlightMode::parse(mode).expect("clap checked the mode"))
        .or_else(|| queue.then_some(InFlightMode::Queue))
        .or_else(|| steer.then_some(InFlightMode::Steer))
}

/// Reports the targets of a `--no-wait` send.
fn report_send_targets(result: &MessageSendResult) {
    let mut stdout = std::io::stdout().lock();
    let _ = write_send_targets(&mut stdout, result);
}

/// Writes the targets of a `--no-wait` send.
fn write_send_targets(
    out: &mut impl std::io::Write,
    result: &MessageSendResult,
) -> std::io::Result<()> {
    if result.targets.is_empty() {
        writeln!(out, "Sent {}.", result.message)?;
    }
    for target in &result.targets {
        match target {
            DispatchTarget::Queued {
                bot,
                run,
                position,
                cwd,
                busy_elsewhere,
            } => {
                write!(out, "queued (position {position}) run {run} bot {bot}")?;
                if busy_elsewhere == &Some(true) {
                    write!(out, " (busy elsewhere)")?;
                }
                if let Some(cwd) = cwd {
                    write!(out, " cwd {cwd}")?;
                }
                writeln!(out)?;
            }
            DispatchTarget::Steered { bot, run } => writeln!(out, "steered run {run} bot {bot}")?,
            DispatchTarget::Answered { bot, run, question } => {
                writeln!(out, "answered Question {question} run {run} bot {bot}")?
            }
            DispatchTarget::Expired { bot, run, question } => {
                writeln!(out, "expired Question {question} run {run} bot {bot}")?
            }
        }
    }
    Ok(())
}

/// Prints every File a send uploaded, in order.
fn print_uploaded_files(uploaded: &[neha::surface::FileSummary]) {
    for file in uploaded {
        println!("  file {} ({})", file.id, file.name);
    }
}

/// Follows every Run in a confirmed Group send, reporting all script waits.
async fn follow_group_send(
    credential: &Credential,
    conversation: Id,
    result: MessageSendResult,
    follow: bool,
    in_group: bool,
) -> Result<()> {
    if result.targets.is_empty() {
        if in_group {
            println!("Sent {} in Group {conversation}.", result.message);
        } else {
            println!("Sent {}.", result.message);
        }
        return Ok(());
    }
    let mut progresses = result
        .targets
        .iter()
        .map(|target| {
            let mut progress = Progress::new(follow);
            progress.accepted_group(target);
            progress
        })
        .collect::<Vec<_>>();
    let terminal = std::io::stdin().is_terminal();
    let outcomes = if !terminal {
        let mut follows = FuturesUnordered::new();
        for (progress, target) in progresses.iter_mut().zip(&result.targets) {
            let run = target.run();
            follows.push(async move {
                (
                    run,
                    follow_run(credential, conversation, run, progress, in_group, false).await,
                )
            });
        }
        let mut outcomes = Vec::with_capacity(result.targets.len());
        while let Some(outcome) = follows.next().await {
            let waiting = matches!(outcome.1, Ok(Follow::Waiting));
            outcomes.push(outcome);
            if waiting {
                break;
            }
        }
        outcomes
    } else {
        let mut outcomes = Vec::with_capacity(result.targets.len());
        for (target, progress) in result.targets.iter().zip(&mut progresses) {
            let run = target.run();
            let outcome = follow_run(credential, conversation, run, progress, in_group, true).await;
            let waiting = matches!(outcome, Ok(Follow::Waiting));
            outcomes.push((run, outcome));
            if waiting {
                break;
            }
        }
        outcomes
    };
    let mut waiting = false;
    let mut failure = None;
    for (run, outcome) in outcomes {
        match outcome {
            Ok(Follow::Finished(view)) => {
                if let Err(error) =
                    report_finished_run(credential, conversation, run, &view, in_group).await
                {
                    failure.get_or_insert(error);
                }
            }
            Ok(Follow::Waiting) => waiting = true,
            Err(error) => {
                failure.get_or_insert(error);
            }
        }
    }
    if waiting && !terminal {
        report_group_waits(credential, conversation, &result.targets, in_group).await?;
    }
    if let Some(failure) = failure {
        return Err(failure);
    }

    Ok(())
}

/// Resolves Group User and Bot addresses, reading identifiers before names.
fn parse_group_subscription(value: &str) -> Result<neha::record::GroupBotSubscription> {
    match value {
        "mentions" => Ok(neha::record::GroupBotSubscription::Mentions),
        "new_threads" => Ok(neha::record::GroupBotSubscription::NewThreads),
        other => Err(anyhow!(
            "unknown Group subscription {other}; use mentions or new_threads"
        )),
    }
}

pub(super) async fn principal_of(
    credential: &Credential,
    user: Option<&str>,
    bot: Option<&str>,
    everyone: bool,
) -> Result<GroupPrincipal> {
    match (user, bot, everyone) {
        (Some(user), None, false) => {
            let (users, _) = resolve_group_members(credential, &[user.to_owned()], &[]).await?;
            Ok(GroupPrincipal::User {
                id: *users.first().context("no User in the answer")?,
            })
        }
        (None, Some(bot), false) => {
            let (_, bots) = resolve_group_members(credential, &[], &[bot.to_owned()]).await?;
            Ok(GroupPrincipal::Bot {
                id: *bots.first().context("no Bot in the answer")?,
            })
        }
        (None, None, true) => Ok(GroupPrincipal::Everyone),
        _ => bail!("a Grant names exactly one --user, --bot, or --everyone"),
    }
}

fn principal_label(principal: GroupPrincipal) -> String {
    match principal {
        GroupPrincipal::User { id } => format!("User {id}"),
        GroupPrincipal::Bot { id } => format!("Bot {id}"),
        GroupPrincipal::Everyone => "Everyone".to_owned(),
    }
}

pub(super) async fn resolve_group_members(
    credential: &Credential,
    users: &[String],
    bots: &[String],
) -> Result<(Vec<Id>, Vec<Id>)> {
    let users = if users.is_empty() {
        Vec::new()
    } else {
        let listed: Vec<UserView> =
            client::command_typed(credential, CommandCall::UserList).await?;
        resolve_user_ids(&listed, users)?
    };
    let bots = if bots.is_empty() {
        Vec::new()
    } else {
        let listed: Vec<BotListEntry> =
            client::command_typed(credential, CommandCall::BotList).await?;
        resolve_bot_ids(&listed, bots)?
    };

    Ok((users, bots))
}

/// Reads an id-or-name User list with the Group picker's identifier-first rule.
fn resolve_user_ids(entries: &[UserView], names: &[String]) -> Result<Vec<Id>> {
    let mut resolved = Vec::with_capacity(names.len());
    for name in names {
        let identified = name
            .parse::<Id>()
            .ok()
            .and_then(|id| entries.iter().find(|entry| entry.id == id));
        let entry = identified.or_else(|| {
            let mut named = entries.iter().filter(|entry| entry.display_name == *name);
            let first = named.next();
            if named.next().is_some() {
                return None;
            }
            first
        });
        let id = entry
            .map(|entry| entry.id)
            .ok_or_else(|| anyhow!("no User is named {name}, or the name is ambiguous"))?;
        if !resolved.contains(&id) {
            resolved.push(id);
        }
    }

    Ok(resolved)
}

/// Reads an id-or-name Bot list with the Group picker's identifier-first rule.
fn resolve_bot_ids(entries: &[BotListEntry], names: &[String]) -> Result<Vec<Id>> {
    let mut resolved = Vec::with_capacity(names.len());
    for name in names {
        let identified = name
            .parse::<Id>()
            .ok()
            .and_then(|id| entries.iter().find(|entry| entry.bot.id == id));
        let entry = identified.or_else(|| {
            let mut named = entries.iter().filter(|entry| entry.bot.name == *name);
            let first = named.next();
            if named.next().is_some() {
                return None;
            }
            first
        });
        let id = entry
            .map(|entry| entry.bot.id)
            .ok_or_else(|| anyhow!("no Bot is named {name}, or the name is ambiguous"))?;
        if !resolved.contains(&id) {
            resolved.push(id);
        }
    }

    Ok(resolved)
}

/// Runs one Group management command.
pub(super) async fn group(command: GroupCommand) -> Result<()> {
    let credential = Credential::load()?;
    match command {
        GroupCommand::Create {
            name,
            description,
            users,
            bots,
            public,
        } => {
            let (users, bots) = resolve_group_members(&credential, &users, &bots).await?;
            let result: GroupCreateResult = client::command_typed(
                &credential,
                CommandCall::GroupCreate(GroupCreate {
                    description,
                    name: name.clone(),
                    users,
                    bots,
                    public,
                }),
            )
            .await?;
            println!("Created Group {} ({}).", result.group, escape_text(&name));
        }
        GroupCommand::Edit {
            group,
            name,
            description,
            clear_description,
        } => {
            if name.is_none() && description.is_none() && !clear_description {
                bail!("a Group update names --name, --description, or --clear-description");
            }
            let result: GroupUpdateResult = client::command_typed(
                &credential,
                CommandCall::GroupUpdate(GroupUpdate {
                    group,
                    name,
                    description,
                    clear_description,
                }),
            )
            .await?;
            println!("Updated Group {}.", result.group);
        }
        GroupCommand::List { json } => {
            let result: Vec<GroupView> =
                client::command_typed(&credential, CommandCall::GroupList).await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&result)?);
                return Ok(());
            }
            for group in &result {
                println!(
                    "{}  {}  owner {}{}",
                    group.id,
                    escape_text(&group.name),
                    group.owner,
                    group
                        .description
                        .as_deref()
                        .map_or_else(String::new, |description| format!(
                            "  {}",
                            escape_text(description)
                        ))
                );
            }
        }
        GroupCommand::Show { group, json } => {
            let result: GroupView =
                client::command_typed(&credential, CommandCall::GroupShow { group }).await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&result)?);
                return Ok(());
            }
            println!("Group {}: {}", result.id, escape_text(&result.name));
            println!("  owner {}", result.owner);
            if let Some(description) = &result.description {
                println!("  description: {}", escape_text(description));
            }
            let users: Vec<UserView> =
                client::command_typed(&credential, CommandCall::UserList).await?;
            let bots: Vec<BotListEntry> =
                client::command_typed(&credential, CommandCall::BotList).await?;
            for member in &result.members {
                let (kind, id, shown) = match member.member {
                    GroupMemberRef::Bot { id } => (
                        "bot",
                        id,
                        bots.iter()
                            .find(|entry| entry.bot.id == id)
                            .map(|entry| entry.bot.name.clone())
                            .unwrap_or_else(|| "-".to_owned()),
                    ),
                    GroupMemberRef::User { id } => (
                        "user",
                        id,
                        users
                            .iter()
                            .find(|entry| entry.id == id)
                            .map(|entry| entry.display_name.clone())
                            .unwrap_or_else(|| "-".to_owned()),
                    ),
                };
                println!("  {kind} {id}  {}", escape_text(&shown));
            }
        }
        GroupCommand::Bot {
            command:
                GroupBotCommand::Subscribe {
                    group,
                    bot,
                    subscription,
                },
        } => {
            let shown: GroupView =
                client::command_typed(&credential, CommandCall::GroupShow { group }).await?;
            let direct = bot.parse::<Id>().ok().filter(|id| {
                shown
                    .members
                    .iter()
                    .any(|member| member.member == GroupMemberRef::Bot { id: *id })
            });
            let bot = match direct {
                Some(id) => id,
                None => {
                    let (_, bots) = resolve_group_members(&credential, &[], &[bot]).await?;
                    *bots.first().context("no Bot in the answer")?
                }
            };
            let _: GroupBotSubscribeResult = client::command_typed(
                &credential,
                CommandCall::GroupBotSubscribe {
                    group,
                    bot,
                    subscription,
                },
            )
            .await?;
            let subscription = match subscription {
                neha::record::GroupBotSubscription::Mentions => "mentions",
                neha::record::GroupBotSubscription::NewThreads => "new_threads",
            };
            println!("Bot {bot} in Group {group} answers {subscription}.");
        }
        GroupCommand::Leave { group } => {
            let _: GroupLeaveResult =
                client::command_typed(&credential, CommandCall::GroupLeave { group }).await?;
            println!("Left Group {group}.");
        }
        GroupCommand::Archive { group } => {
            let _: GroupArchiveResult = client::command_typed(
                &credential,
                CommandCall::GroupArchive {
                    group,
                    archived: true,
                },
            )
            .await?;
            println!("Archived Group {group}.");
        }
        GroupCommand::Restore { group } => {
            let _: GroupArchiveResult = client::command_typed(
                &credential,
                CommandCall::GroupArchive {
                    group,
                    archived: false,
                },
            )
            .await?;
            println!("Restored Group {group}.");
        }
        GroupCommand::Delete { group, yes } => {
            confirm_destructive(yes, &format!("Delete Group {group}?"))?;
            let _: GroupDeleteResult =
                client::command_typed(&credential, CommandCall::GroupDelete { group }).await?;
            println!("Deleted Group {group}.");
        }
        GroupCommand::Member { command } => {
            let (group, user, bot, add) = match command {
                GroupMemberCommand::Add { group, user, bot } => (group, user, bot, true),
                GroupMemberCommand::Remove { group, user, bot } => (group, user, bot, false),
            };
            let users = user.as_slice();
            let bots = bot.as_slice();
            let (users, bots) = resolve_group_members(&credential, users, bots).await?;
            let member = match (users.first(), bots.first()) {
                (Some(id), None) => GroupMemberRef::User { id: *id },
                (None, Some(id)) => GroupMemberRef::Bot { id: *id },
                _ => bail!("a Group member command names exactly one --user or --bot"),
            };
            let call = if add {
                CommandCall::GroupMemberAdd { group, member }
            } else {
                CommandCall::GroupMemberRemove { group, member }
            };
            let _: GroupMemberResult = client::command_typed(&credential, call).await?;
            let kind = match member {
                GroupMemberRef::User { .. } => "User",
                GroupMemberRef::Bot { .. } => "Bot",
            };
            println!(
                "{} {kind} {} {} Group {group}.",
                if add { "Added" } else { "Removed" },
                member.id(),
                if add { "to" } else { "from" }
            );
        }
        GroupCommand::Grant { command } => {
            let (group, principal, role) = match command {
                GroupGrantCommand::Set {
                    group,
                    user,
                    bot,
                    everyone,
                    role,
                } => {
                    let principal =
                        principal_of(&credential, user.as_deref(), bot.as_deref(), everyone)
                            .await?;
                    let role = match role.as_str() {
                        "read" => GroupRole::Read,
                        "post" => GroupRole::Post,
                        "manage" => GroupRole::Manage,
                        _ => bail!("a Group role is read, post, or manage"),
                    };
                    if principal == GroupPrincipal::Everyone && role == GroupRole::Manage {
                        bail!("Everyone cannot manage a Group");
                    }
                    if matches!(principal, GroupPrincipal::Bot { .. }) && role != GroupRole::Post {
                        bail!("a Bot's Group Grant is always post");
                    }
                    (group, principal, Some(role))
                }
                GroupGrantCommand::Revoke {
                    group,
                    user,
                    bot,
                    everyone,
                } => (
                    group,
                    principal_of(&credential, user.as_deref(), bot.as_deref(), everyone).await?,
                    None,
                ),
            };
            let call = match role {
                Some(role) => CommandCall::GroupGrantSet {
                    group,
                    principal,
                    role,
                },
                None => CommandCall::GroupGrantRevoke { group, principal },
            };
            if role.is_some() {
                let _: GroupGrantSetResult = client::command_typed(&credential, call).await?;
            } else {
                let _: GroupGrantRevokeResult = client::command_typed(&credential, call).await?;
            }
            println!(
                "{} {} on Group {group}.",
                if role.is_some() { "Set" } else { "Revoked" },
                principal_label(principal)
            );
        }
        GroupCommand::Threads { group } => {
            let result: Vec<ThreadSummary> = client::command_typed(
                &credential,
                CommandCall::GroupThreadsList {
                    group,
                    archived: None,
                    limit: None,
                    before_seq: None,
                    before_thread: None,
                    threads: None,
                },
            )
            .await?;
            for thread in &result {
                println!(
                    "{}  {}",
                    thread.thread.id,
                    escape_text(&thread.thread.preview)
                );
            }
            if result.len() >= neha::surface::MAX_GROUP_THREAD_LIST_LIMIT
                && let Some(last) = result.last()
            {
                println!(
                    "[more Threads available; pass --before-seq {} --before-thread {} to `neha thread list`]",
                    last.thread.last_activity_seq, last.thread.id
                );
            }
        }
        GroupCommand::Read {
            group,
            thread,
            limit,
        } => {
            if let Some(thread) = thread {
                let page: MessagePage = client::command_typed(
                    &credential,
                    CommandCall::ConversationRead {
                        conversation: group,
                        from: None,
                        thread: Some(thread),
                        before_seq: None,
                        limit,
                        roots_only: false,
                        message: None,
                    },
                )
                .await?;
                if page.has_more {
                    println!("[earlier Messages omitted; raise --limit to read more]");
                }
                for row in group_read_rows(&page.messages) {
                    println!("{row}");
                }
            } else {
                let shown = limit.unwrap_or(20);
                if shown == 0 {
                    bail!("--limit must be greater than zero");
                }
                let effective = shown.min(neha::surface::MAX_GROUP_THREAD_LIST_LIMIT);
                let threads: Vec<ThreadSummary> = client::command_typed(
                    &credential,
                    CommandCall::GroupThreadsList {
                        group,
                        archived: None,
                        limit: Some(effective),
                        before_seq: None,
                        before_thread: None,
                        threads: None,
                    },
                )
                .await?;
                for thread in threads.iter().take(shown) {
                    println!("{}", group_thread_row(thread));
                }
                if threads.len() >= effective
                    && let Some(last) = threads.last()
                {
                    if effective < neha::surface::MAX_GROUP_THREAD_LIST_LIMIT {
                        println!("[more Threads; raise --limit to read more]");
                    } else {
                        println!(
                            "[more Threads available; pass --before-seq {} --before-thread {} to `neha thread list`]",
                            last.thread.last_activity_seq, last.thread.id
                        );
                    }
                }
            }
        }
        GroupCommand::Canvas { command } => match command {
            GroupCanvasCommand::Read { group, json } => {
                let shown: GroupView =
                    client::command_typed(&credential, CommandCall::GroupShow { group }).await?;
                if json {
                    // An unsaved Canvas reads as the empty first revision the
                    // write command expects.
                    let canvas = match &shown.canvas {
                        Some(canvas) => serde_json::to_value(canvas)?,
                        None => serde_json::json!({"revision": 0, "content": ""}),
                    };
                    println!("{}", serde_json::to_string(&canvas)?);
                } else if let Some(content) = shown.canvas.as_ref().map(|canvas| &canvas.content) {
                    // A terminal escapes member-controlled Markdown; a pipe
                    // receives the bytes unchanged so a User can save or
                    // process the document. An empty Canvas prints nothing.
                    print!(
                        "{}",
                        canvas_read_text(content, std::io::stdout().is_terminal())
                    );
                }
            }
            GroupCanvasCommand::Write {
                group,
                file,
                named,
                expected_revision,
            } => {
                let file = file.or(named).context(
                    "a Canvas write needs a Markdown file: --file <path> or one positional path",
                )?;
                let content = std::fs::read_to_string(&file)
                    .with_context(|| format!("cannot read {}", file.display()))?;
                let expected_revision = match expected_revision {
                    Some(revision) => revision,
                    None => {
                        let shown: GroupView =
                            client::command_typed(&credential, CommandCall::GroupShow { group })
                                .await?;
                        shown.canvas.as_ref().map_or(0, |canvas| canvas.revision)
                    }
                };
                let result: GroupCanvasSaveResult = client::command_typed(
                    &credential,
                    CommandCall::GroupCanvasSave {
                        group,
                        expected_revision,
                        content,
                    },
                )
                .await?;
                println!("Saved Canvas at revision {}.", result.canvas.revision);
            }
        },
    }

    Ok(())
}

/// Prints one finished Run's reply and final status.
async fn report_finished_run(
    credential: &Credential,
    conversation: Id,
    run: Id,
    view: &RunShowResult,
    in_group: bool,
) -> Result<()> {
    let status = view.status;
    if status == neha::record::RunStatus::Succeeded
        && let Some(rendered) = reply_text(credential, conversation, view, in_group).await?
    {
        println!("{rendered}");
    }
    println!("  run {run} ({})", status.as_str());
    if status == neha::record::RunStatus::Cancelled {
        println!("The run was stopped before it finished.");
        return Ok(());
    }
    if status != neha::record::RunStatus::Succeeded {
        bail!("{}", view.error.as_deref().unwrap_or("the run failed"));
    }

    Ok(())
}

/// Reports every Run a non-interactive Group send started and its current wait.
async fn report_group_waits(
    credential: &Credential,
    conversation: Id,
    targets: &[DispatchTarget],
    in_group: bool,
) -> Result<()> {
    for target in targets {
        let run = target.run();
        let view: RunShowResult =
            client::command_typed(credential, CommandCall::RunShow { run }).await?;
        match view.status {
            neha::record::RunStatus::Waiting => {
                if let Some(question) = view.question {
                    println!(
                        "{}",
                        waiting_question_advice(run, question, conversation, in_group)
                    );
                } else if let Some(approval) = view.approval {
                    println!("{}", waiting_advice(run, approval));
                } else {
                    println!("run {run} is waiting; answer it in the web app");
                }
            }
            status => println!("run {run} ({})", status.as_str()),
        }
    }

    Ok(())
}

/// The line that says a later request reads the Chat's earlier span through a
/// summary.
const COMPACTED_MARKER: &str = "  (earlier Messages were compacted)";

/// Formats `chat read`: one line per Message, its File, and its compaction
/// marker.
///
/// The record keeps every Message; a compaction's summary is not one of them,
/// so the marker only says where the summarized span ends. The summary text is
/// never printed.
pub(super) fn chat_read_rows(result: &[MessageView]) -> Vec<String> {
    read_rows(result, false)
}

/// Formats `neha group read --thread`: one Message per line, its File, and its
/// compaction marker, with every field a User or a Bot wrote escaped so it
/// cannot change the terminal's state.
pub(super) fn group_read_rows(result: &[MessageView]) -> Vec<String> {
    read_rows(result, true)
}

/// The notice a Bot shell prints when a pull answer dropped part of a Thread.
///
/// The Space keeps the newest `tail` Messages before it applies the answer's
/// byte bound, so an answer that still holds exactly `tail` Messages left out
/// older Messages by count, while a shorter answer was cut by the byte bound.
/// The byte bound cannot be escaped by raising `--tail`, so its notice offers
/// `--before-seq` instead; a single oversized newest Message is reported as an
/// omitted-history case because the answer cannot tell the two apart.
pub(super) fn truncation_notice(truncated: bool, kept: usize, tail: usize) -> Option<&'static str> {
    if !truncated {
        return None;
    }
    Some(if kept < tail {
        "(the answer hit its byte bound: some Messages were shortened or dropped; read an earlier stretch with `neha thread read --before-seq <seq>`)"
    } else if tail >= 100 {
        "(older Messages omitted; read them with `neha thread read --before-seq <seq>`)"
    } else {
        "(older Messages omitted; raise --tail, or read them with `neha thread read --before-seq <seq>`)"
    })
}

/// The text `neha group canvas read` prints for one Canvas.
///
/// A terminal escapes the control characters that could change its state but
/// keeps Markdown's line breaks and tabs; a pipe receives the bytes unchanged
/// so a User can save or process the document.
pub(super) fn canvas_read_text(content: &str, terminal: bool) -> String {
    if !terminal {
        return content.to_owned();
    }
    let mut text = String::with_capacity(content.len());
    for character in content.chars() {
        match character {
            '\n' | '\t' => text.push(character),
            control if control.is_control() => {
                use std::fmt::Write as _;
                let _ = write!(text, "\\u{{{:04x}}}", control as u32);
            }
            other => text.push(other),
        }
    }

    text
}

/// Formats one read answer, escaping the fields a User or a Bot wrote when the
/// caller prints a Group's history, which another member may control.
fn read_rows(messages: &[MessageView], escape: bool) -> Vec<String> {
    let mut rows = Vec::with_capacity(messages.len());
    for message in messages {
        let author = match message.author {
            Author::Bot(_) => "Bot",
            Author::User(_) => "User",
        };
        let text = if escape {
            escape_text(&message.text)
        } else {
            message.text.clone()
        };
        let seq = message.seq.to_string();
        let seq = if escape { escape_text(&seq) } else { seq };
        // A File alone is a Message, so the line can end at the colon.
        rows.push(if text.is_empty() {
            format!("[{seq}] {author}:")
        } else {
            format!("[{seq}] {author}: {text}")
        });
        for file in message.file_ids() {
            let file = file.to_string();
            let file = if escape { escape_text(&file) } else { file };
            rows.push(format!("  file {file}"));
        }
        // A Page save posts an empty Message whose Card names the Page: a
        // Group reader must see the deliverable, not an empty reply.
        if escape && let Some((page, version)) = page_card(message) {
            rows.push(format!(
                "  [Page id={} version={version}]",
                escape_text(&page)
            ));
        }
        // An action or invitation Card is a step or invitation the reader
        // must see, whichever path prints the rows.
        rows.extend(card_rows(message, escape));
        if message.compacted.unwrap_or(false) {
            rows.push(COMPACTED_MARKER.to_owned());
        }
    }

    rows
}

/// Returns the Page and version one Page Card names.
fn page_card(message: &MessageView) -> Option<(String, u64)> {
    let card = message.card.as_ref()?;
    if card.kind != neha::record::PAGE_CARD_KIND {
        return None;
    }
    // A Card's input is the tool's arbitrary JSON; a Page Card names the Page
    // and its version there.
    let input = card.input.as_ref()?;
    Some((
        input.get("page")?.as_str()?.to_owned(),
        input.get("version")?.as_u64()?,
    ))
}

/// The lines a Message's action or invitation Card adds under its text, so a
/// terminal reader sees the step or invitation the app draws as a Card.
///
/// Both Cards are strict JSON; one that does not parse adds nothing rather
/// than failing the read. Neither Card carries a link or token, so the lines
/// name the commands that reach the same place instead.
fn card_rows(message: &MessageView, escape: bool) -> Vec<String> {
    let Some(card) = message.card.as_ref() else {
        return Vec::new();
    };
    let Some(input) = card.input.as_ref() else {
        return Vec::new();
    };
    let show = |text: &str| {
        if escape {
            escape_text(text)
        } else {
            text.to_owned()
        }
    };
    match card.kind.as_str() {
        ACTION_CARD_KIND => serde_json::from_value::<ActionCardInput>(input.clone())
            .ok()
            .map(|action| vec![format!("  Action: {}", action_hint(&action, &show))])
            .unwrap_or_default(),
        INVITATION_CARD_KIND => serde_json::from_value::<InvitationCardReference>(input.clone())
            .ok()
            .map(|invitation| vec![format!("  {}", invitation_hint(&invitation, &show))])
            .unwrap_or_default(),
        VIEW_CARD_KIND => ViewCardInput::from_json_value(input)
            .ok()
            .map(|view| {
                view.plain_text()
                    .lines()
                    .map(|line| format!("  {}", show(line)))
                    .collect()
            })
            .unwrap_or_default(),
        WIDGET_CARD_KIND => WidgetCardInput::from_json_value(input)
            .ok()
            .map(|widget| {
                let mut rows = vec![format!("  Interactive view: {}", show(&widget.title))];
                if let Some(description) = widget.description.as_deref() {
                    for line in description.lines() {
                        rows.push(format!("  {}", show(line)));
                    }
                }
                rows
            })
            .unwrap_or_default(),
        SKILL_SAVE_CARD_KIND => SkillSaveCardReference::from_json_value(input)
            .ok()
            .map(|reference| skill_save_card_rows(&reference, &show))
            .unwrap_or_default(),
        _ => Vec::new(),
    }
}

/// The lines a `skill_save` Card adds under its Message: a pending draft with
/// its plain-language summary and the commands that settle it, a quiet saved
/// line with its undo command, or the quiet line of a terminal state.
fn skill_save_card_rows(
    card: &SkillSaveCardReference,
    show: &dyn Fn(&str) -> String,
) -> Vec<String> {
    match card.state {
        SkillSaveCardState::Pending => {
            let mut rows = vec![
                format!("  Skill draft to confirm: {}", show(&card.title)),
                format!("  Purpose: {}", show(&card.description)),
            ];
            if !card.summary_steps.is_empty() {
                rows.push("  Steps:".to_owned());
                for (index, step) in card.summary_steps.iter().enumerate() {
                    rows.push(format!("    {}. {}", index + 1, show(step)));
                }
            }
            if !card.script_names.is_empty() {
                let names = card
                    .script_names
                    .iter()
                    .map(|name| show(name))
                    .collect::<Vec<_>>()
                    .join(", ");
                rows.push(format!(
                    "  Includes {} script(s) ({names}); you will still be asked before they run \
                     on your computer the first time.",
                    card.script_names.len()
                ));
            }
            if card.reasons.contains(&SkillSaveReason::ExternalContent) {
                rows.push(
                    "  This task read external content; check the steps before saving.".to_owned(),
                );
            }
            match card.scope {
                SkillLibrary::Bot => rows.push("  Saves to: this Bot.".to_owned()),
                SkillLibrary::Space => rows.push("  Saves to: the current Space.".to_owned()),
            }
            rows.push(format!(
                "  Confirm with: neha skill draft confirm {}",
                show(&card.draft)
            ));
            rows.push(format!(
                "  Dismiss with: neha skill draft dismiss {}",
                show(&card.draft)
            ));
            rows.push(format!(
                "  Show the full text with: neha skill draft show {}",
                show(&card.draft)
            ));
            rows
        }
        SkillSaveCardState::Saved => {
            let verb = if card.updated { "Updated" } else { "Saved" };
            let mut rows = vec![format!("  {verb} skill: {}", show(&card.title))];
            if let Some(snapshot) = card.snapshot.as_deref() {
                rows.push(format!("  Undo with: neha skill undo {}", show(snapshot)));
            }
            if let Some(skill) = card.skill {
                rows.push(format!("  Show details with: neha skill show {skill}"));
            }
            rows
        }
        SkillSaveCardState::Replaced => {
            vec!["  Replaced by a newer skill draft.".to_owned()]
        }
        SkillSaveCardState::Dismissed => vec!["  Skill draft dismissed.".to_owned()],
        SkillSaveCardState::Undone => {
            vec![format!("  Skill change undone: {}", show(&card.title))]
        }
    }
}

/// One action Card as the step it hands back: its label, where to open in the
/// app, and the CLI commands that reach the same place.
pub(super) fn action_hint(action: &ActionCardInput, show: &dyn Fn(&str) -> String) -> String {
    let label = show(action.label.trim());
    let label = match action
        .description
        .as_deref()
        .map(str::trim)
        .filter(|description| !description.is_empty())
    {
        Some(description) => format!("{label} ({})", show(description)),
        None => label,
    };
    let (place, commands) = action_place(&action.target, show);
    if commands.is_empty() {
        format!("{label} — {place}.")
    } else {
        format!("{label} — {place}, or run: {commands}")
    }
}

/// Where one action target opens in the app, and the CLI commands that reach
/// the same place. Every command named here exists; a target the CLI cannot
/// reach names the app alone.
fn action_place(target: &ActionTarget, show: &dyn Fn(&str) -> String) -> (String, String) {
    match target {
        ActionTarget::Settings { section, add, .. } => match section {
            SettingsSection::Preferences => (
                "open Settings → Preferences in Neha".to_owned(),
                "neha preference show".to_owned(),
            ),
            SettingsSection::Models => (
                "open Settings → Models in Neha".to_owned(),
                "neha provider list / neha model list".to_owned(),
            ),
            SettingsSection::Computers if *add => (
                "add a Computer under Settings → Computers in Neha".to_owned(),
                "neha computer pair (this machine) / neha computer add <code>".to_owned(),
            ),
            SettingsSection::Computers => (
                "open Settings → Computers in Neha".to_owned(),
                "neha computer pair (this machine) / neha computer add <code>".to_owned(),
            ),
            SettingsSection::Channels => (
                "open Settings → Channels in Neha".to_owned(),
                "neha channel list / neha channel connect".to_owned(),
            ),
            SettingsSection::Approvals => (
                "open Settings → Approvals in Neha".to_owned(),
                "neha approval list / neha approval rule list".to_owned(),
            ),
            SettingsSection::Usage => (
                "open Settings → Usage in Neha".to_owned(),
                "neha usage me".to_owned(),
            ),
            SettingsSection::Vault => (
                "open Settings → Vault in Neha".to_owned(),
                "neha vault list".to_owned(),
            ),
            SettingsSection::Account => (
                "open Account & security in Neha (Hosted: the Console at /console/account)"
                    .to_owned(),
                "neha whoami".to_owned(),
            ),
            SettingsSection::General => (
                "open Settings → Members in Neha (the retired General section lands \
                 there; a personal Local Space opens Preferences)"
                    .to_owned(),
                "neha space settings".to_owned(),
            ),
            SettingsSection::Members => (
                "open Settings → Members in Neha".to_owned(),
                "neha user list / neha invitation list".to_owned(),
            ),
            SettingsSection::Labs => (
                "open Settings → Experimental features in Neha".to_owned(),
                "neha feature list / neha feature enable <key>".to_owned(),
            ),
        },
        ActionTarget::RemoteAccess => (
            "open Remote access in the Neha desktop app; the CLI cannot".to_owned(),
            String::new(),
        ),
        ActionTarget::PluginsTab { tab } => match tab {
            PluginsTab::Discover => (
                "open Plugins → Discover in Neha".to_owned(),
                "neha plugin browse".to_owned(),
            ),
            PluginsTab::Added => (
                "open Plugins → Added in Neha".to_owned(),
                "neha plugin list".to_owned(),
            ),
        },
        ActionTarget::Plugin { plugin } => {
            let plugin = show(plugin);
            (
                format!("open the Plugin {plugin} in Neha"),
                format!("neha plugin show {plugin}"),
            )
        }
        ActionTarget::PluginAddUrl { add_url, name } => {
            let url = show(add_url);
            let place = match name {
                Some(name) => format!(
                    "open Plugins → Discover (Add URL) for {url} as {} in Neha; the CLI cannot",
                    show(name)
                ),
                None => {
                    format!("open Plugins → Discover (Add URL) for {url} in Neha; the CLI cannot")
                }
            };
            (place, String::new())
        }
        ActionTarget::Automations => (
            "open Automations in Neha".to_owned(),
            "neha automation list".to_owned(),
        ),
        ActionTarget::Board { board_id, open } => match open {
            BoardOpen::View => (
                format!("open Board {board_id} in Neha"),
                format!("neha board show {board_id} / neha task list --board {board_id}"),
            ),
            BoardOpen::Share => (
                format!("open Board {board_id} sharing in Neha"),
                format!("neha board grant list {board_id}"),
            ),
        },
        ActionTarget::Group { group_id, open } => match open {
            GroupOpen::View => (
                format!("open Group {group_id} in Neha"),
                format!("neha group read {group_id}"),
            ),
            GroupOpen::Members => (
                format!("open the members of Group {group_id} in Neha"),
                format!("neha group show {group_id}"),
            ),
        },
    }
}

/// One invitation Card as the invitation it names and the commands that
/// manage it; the Card carries no link, so the line shows none.
fn invitation_hint(invitation: &InvitationCardReference, show: &dyn Fn(&str) -> String) -> String {
    let id = invitation.invitation_id;
    let target = match (&invitation.landing_kind, &invitation.landing_title) {
        (Some(kind), Some(title)) => {
            let kind = match kind.as_str() {
                "board" => "Board".to_owned(),
                "group" => "Group".to_owned(),
                "bot" => "Bot".to_owned(),
                other => show(other),
            };
            format!("for {kind} \"{}\"", show(title))
        }
        (Some(kind), None) => {
            let target = invitation
                .landing_id
                .map(|id| format!(" {id}"))
                .unwrap_or_default();
            format!("for {}{target}", show(kind))
        }
        (None, _) => "to join this Space".to_owned(),
    };
    let label = invitation
        .label
        .as_deref()
        .map(|label| format!(", label \"{}\"", show(label)))
        .unwrap_or_default();
    let expires = neha::time::Timestamp::from_microseconds(invitation.expires_at)
        .map_or_else(|| "unknown".to_owned(), |at| at.to_string());
    format!(
        "Invitation {id} {target}{label}, expires {expires} — manage with: neha invitation list / neha invitation link {id} / neha invitation revoke {id}"
    )
}

/// Formats one `neha group read` Thread row, falling back to the Thread id
/// when the answer omits a field.
pub(super) fn group_thread_row(entry: &ThreadSummary) -> String {
    let thread = &entry.thread;
    let id = thread.id.to_string();
    let at = thread.created.to_string();
    let author = match thread.author {
        Author::User(who) => format!("user {who}"),
        Author::Bot(who) => format!("bot {who}"),
    };
    let preview = thread.preview.as_str();
    let replies = thread.reply_count;

    // A Thread's writer, title, and dates come from a Group member's own
    // Message, so every one of them is escaped before it reaches a terminal.
    format!(
        "{} [{}] {}: {} ({} replies)",
        escape_text(&id),
        escape_text(&at),
        escape_text(&author),
        escape_text(preview),
        replies
    )
}

/// Formats one Thread row a Bot's shell pulled with `neha thread list`.
fn bot_thread_row(entry: &neha_space_api::responses::BotThreadSummary) -> String {
    let mut row = format!(
        "{}  {} replies  author {}",
        entry.thread,
        entry.reply_count,
        entry
            .author_name
            .as_deref()
            .map(escape_text)
            .unwrap_or_else(|| "-".to_owned())
    );
    if let Some(task) = entry.task {
        row.push_str(&format!("  task {task}"));
        if let Some(state) = entry.task_state {
            row.push_str(&format!(" ({})", state.as_str()));
        }
        if let Some(title) = entry.task_title.as_deref() {
            row.push_str(&format!(" {}", escape_text(title)));
        }
    }
    row.push_str(&format!("  {}", escape_text(&entry.preview)));
    row
}

/// Returns the Chat a command acts on: the one named, the Bot's, or the only one.
async fn resolve_chat(credential: &Credential, chat: Option<Id>, bot: Option<Id>) -> Result<Id> {
    match (chat, bot) {
        (Some(chat), _) => Ok(chat),
        (None, Some(bot)) => {
            // Opening the Chat makes one for a User who has none yet, so a
            // User the Bot allows may write to it before its owner does.
            let opened: ChatOpenResult =
                client::command_typed(credential, CommandCall::ChatOpen { bot }).await?;
            Ok(opened.chat.id)
        }
        (None, None) => {
            // The Primary Bot is the User's default entry point. A Space with
            // one needs no identifier; the older single-Chat rule still covers
            // a User who never chose.
            let bots: Vec<BotListEntry> =
                client::command_typed(credential, CommandCall::BotList).await?;
            if let Some(bot) = bots.iter().find(|bot| bot.primary == Some(true)) {
                if let Some(chat) = bot.viewer_chat {
                    return Ok(chat);
                }
                let opened: ChatOpenResult =
                    client::command_typed(credential, CommandCall::ChatOpen { bot: bot.bot.id })
                        .await?;
                return Ok(opened.chat.id);
            }
            let chats: Vec<ChatListEntry> =
                client::command_typed(credential, CommandCall::ChatList).await?;
            match chats.as_slice() {
                [chat] => Ok(chat.id),
                [] => bail!("this Space has no Chat; create a Bot first"),
                _ => bail!("pass --chat or --bot; this Space has several Chats"),
            }
        }
    }
}

/// Returns the caller's existing Chat with a Bot without creating one.
async fn retained_chat_for_bot(credential: &Credential, bot: Id) -> Result<Id> {
    let chats: Vec<ChatListEntry> =
        client::command_typed(credential, CommandCall::ChatList).await?;
    chats
        .iter()
        .find(|chat| chat.bot == bot)
        .map(|chat| chat.id)
        .ok_or_else(|| anyhow!("this Space has no Chat with Bot {bot}"))
}

/// Writes one downloaded File to the destination a `file get` named.
pub(super) fn write_downloaded(
    name: Option<String>,
    bytes: Vec<u8>,
    out: Option<std::path::PathBuf>,
    implicit_dir: Option<std::path::PathBuf>,
) -> Result<()> {
    let path = match &out {
        Some(path) if !path.is_dir() => path.clone(),
        Some(directory) => directory.join(space_file_name(name.as_deref())?),
        None => {
            let name = space_file_name(name.as_deref())?;
            match implicit_dir {
                Some(directory) => directory.join(name),
                None => std::path::PathBuf::from(name),
            }
        }
    };
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("cannot create {}", parent.display()))?;
    }
    if out.is_none() && path.exists() {
        bail!(
            "{} already exists; pass --out with the path you want",
            path.display()
        );
    }
    std::fs::write(&path, &bytes).with_context(|| format!("cannot write {}", path.display()))?;
    let shown = std::fs::canonicalize(&path).unwrap_or(path);
    println!("Wrote {} ({} bytes).", shown.display(), bytes.len());

    Ok(())
}

/// Returns the Bot's default Workspace directory for implicit downloads.
///
/// Prefers non-empty `NEHA_WORKING_DIR` (or legacy `NEHA_WORKSPACE`), which
/// points at the Bot's Workspace even when `HOME` is the machine user's own
/// home directory, falling back to `HOME` when both are unset or empty.
pub(super) fn bot_workspace_dir() -> Result<std::path::PathBuf> {
    bot_workspace_dir_from_lookup(|name| std::env::var_os(name))
}

fn bot_workspace_dir_from_lookup(
    mut lookup: impl FnMut(&str) -> Option<std::ffi::OsString>,
) -> Result<std::path::PathBuf> {
    let workspace = lookup("NEHA_WORKING_DIR")
        .filter(|value| !value.is_empty())
        .or_else(|| lookup("NEHA_WORKSPACE").filter(|value| !value.is_empty()));
    bot_workspace_dir_from(workspace, lookup("HOME"))
}

fn bot_workspace_dir_from(
    workspace: Option<std::ffi::OsString>,
    home: Option<std::ffi::OsString>,
) -> Result<std::path::PathBuf> {
    workspace
        .filter(|value| !value.is_empty())
        .map(std::path::PathBuf::from)
        .filter(|path| path.is_dir())
        .or_else(|| {
            home.filter(|value| !value.is_empty())
                .map(std::path::PathBuf::from)
                .filter(|path| path.is_dir())
        })
        .context("a Bot's shell has no NEHA_WORKING_DIR or HOME folder")
}

pub(super) async fn file(command: FileCommand) -> Result<()> {
    if let Some(bot) = client::BotSession::from_env()? {
        match command {
            FileCommand::Get { file, out } => {
                let (name, response) = bot.download(file).await?;
                let workspace = if out.is_none() {
                    Some(bot_workspace_dir()?)
                } else {
                    None
                };
                neha_computer_daemon::daemon::bot::write_response_stream(
                    response,
                    name.as_deref(),
                    out.as_deref(),
                    workspace,
                )
                .await?;
            }
            // The upload alone reaches the Space: no Message follows it, so a
            // Card can show the File without a second bare copy in the Chat.
            FileCommand::Put { path, json } => {
                let uploaded = bot.upload(&path).await?;
                neha_computer_daemon::daemon::bot::print_file_put(&uploaded, json)?;
            }
        }

        return Ok(());
    }
    let FileCommand::Get { file, out } = command else {
        bail!(
            "`neha file put` runs in a Bot's shell; a User sends a File with `neha chat send --file <path>`"
        );
    };
    let credential = Credential::load()?;
    let (name, response) = client::download_file(&credential, file).await?;
    neha_computer_daemon::daemon::bot::write_response_stream(
        response,
        name.as_deref(),
        out.as_deref(),
        None,
    )
    .await?;

    Ok(())
}

/// Reads the name the Space gave a File, as one path component.
///
/// Only an implicit destination, or a `--out` directory, needs this name.
pub(super) fn space_file_name(name: Option<&str>) -> Result<String> {
    let Some(name) = name else {
        bail!("the Space did not name the File; pass --out with the path you want");
    };
    if !is_one_component(name) {
        bail!(
            "the Space named the File {name:?}, which is not a file name; pass --out with the path you want"
        );
    }

    Ok(name.to_owned())
}

/// Whether a name can be one path component, wherever this CLI runs.
fn is_one_component(name: &str) -> bool {
    !name.is_empty() && name != "." && name != ".." && !name.contains(['/', '\\', '\0'])
}

/// Reads the text of the Message a finished run replied with, together with
/// any Cards the Run staged (including card-only Runs whose `reply` is `None`).
pub(super) async fn reply_text(
    credential: &Credential,
    chat: Id,
    run: &RunShowResult,
    group: bool,
) -> Result<Option<String>> {
    let mut card_blocks = Vec::new();
    for staged in run_card_messages(credential, chat, run, group).await? {
        let rows = card_rows(&staged, false);
        if !rows.is_empty() {
            card_blocks.push(rows.join("\n"));
        }
    }
    let Some(reply) = run.reply else {
        return Ok((!card_blocks.is_empty()).then(|| card_blocks.join("\n\n")));
    };
    let page: MessagePage = if group {
        client::command_typed(
            credential,
            CommandCall::ConversationRead {
                conversation: chat,
                from: None,
                thread: None,
                before_seq: None,
                limit: None,
                roots_only: false,
                message: Some(reply),
            },
        )
        .await?
    } else {
        client::command_typed(
            credential,
            CommandCall::ChatRead {
                chat,
                from: None,
                before_seq: None,
                limit: None,
                message: Some(reply),
            },
        )
        .await?
    };
    let message = page
        .messages
        .iter()
        .find(|message| message.id == reply)
        .with_context(|| format!("the reply Message {reply} is not in the Chat"))?;
    let reply_cards = card_rows(message, false);
    if !reply_cards.is_empty() {
        card_blocks.push(reply_cards.join("\n"));
    }
    if card_blocks.is_empty() {
        return Ok(Some(message.text.clone()));
    }
    let text = message.text.trim_end();
    let cards = card_blocks.join("\n\n");
    Ok(Some(if text.is_empty() {
        cards
    } else {
        format!("{text}\n{cards}")
    }))
}

/// The Messages carrying a Card that one Run wrote before its reply, in
/// order: read from the Run's start cursor within one page, so a Run whose
/// own Messages fall outside that page lists no Card.
async fn run_card_messages(
    credential: &Credential,
    chat: Id,
    run: &RunShowResult,
    group: bool,
) -> Result<Vec<MessageView>> {
    let limit = Some(neha::surface::MAX_MESSAGE_PAGE_LIMIT);
    let page: MessagePage = if group {
        client::command_typed(
            credential,
            CommandCall::ConversationRead {
                conversation: chat,
                from: Some(run.seq),
                thread: run.thread_id,
                before_seq: None,
                limit,
                roots_only: false,
                message: None,
            },
        )
        .await?
    } else {
        client::command_typed(
            credential,
            CommandCall::ChatRead {
                chat,
                from: Some(run.seq),
                before_seq: None,
                limit,
                message: None,
            },
        )
        .await?
    };
    Ok(page
        .messages
        .into_iter()
        .filter(|message| {
            message.run == Some(run.id) && Some(message.id) != run.reply && message.card.is_some()
        })
        .collect())
}

/// Prints a run's progress while the CLI waits for it to end.
pub(super) struct Progress {
    /// Whether to print the run's steps and actions as they appear.
    follow: bool,
    /// The queue place printed last, if the run was queued.
    queued: Option<u64>,
    /// Whether the start of the run was printed.
    running: bool,
    /// How many steps were printed.
    steps: usize,
    /// The status printed last for each action.
    actions: HashMap<String, String>,
}

impl Progress {
    pub(super) fn new(follow: bool) -> Self {
        Self {
            follow,
            queued: None,
            running: false,
            steps: 0,
            actions: HashMap::new(),
        }
    }

    /// Prints what a Group command's own result says about the run.
    fn accepted_group(&mut self, target: &DispatchTarget) {
        match target {
            DispatchTarget::Queued { position, .. } => {
                println!("queued (position {position})");
                self.queued = Some(u64::from(*position));
            }
            DispatchTarget::Steered { .. } => println!("steered"),
            DispatchTarget::Answered { .. } => println!("answered"),
            DispatchTarget::Expired { .. } => println!("expired"),
        }
    }

    /// Prints what a Chat command's target says about the Run.
    fn accepted_chat(&mut self, target: &DispatchTarget) {
        match target {
            DispatchTarget::Queued { position, .. } => {
                println!("queued (position {position})");
                self.queued = Some(u64::from(*position));
            }
            DispatchTarget::Steered { .. } => {
                println!("steered");
                self.running = true;
            }
            DispatchTarget::Answered { .. } => println!("answered"),
            DispatchTarget::Expired { .. } => println!("expired"),
        }
    }

    /// Prints what a poll of the run shows that the CLI has not shown yet.
    pub(super) fn observed(&mut self, view: &RunShowResult) {
        match view.status {
            neha::record::RunStatus::Queued => {
                let position = view
                    .position
                    .map_or_else(|| self.queued.unwrap_or(1), u64::from);
                if self.queued != Some(position) {
                    println!("waiting (position {position})");
                    self.queued = Some(position);
                }
            }
            neha::record::RunStatus::Running if !self.running => {
                println!("running");
                self.running = true;
            }
            _ => {}
        }
        if self.follow {
            self.show_progress(view);
        }
    }

    /// Prints the steps and actions the run recorded since the last poll.
    fn show_progress(&mut self, view: &RunShowResult) {
        for step in view.steps.iter().skip(self.steps) {
            eprintln!("  step {}: {} tool call(s)", step.index, step.tool_calls);
        }
        self.steps = view.steps.len();
        for action in &view.actions {
            let id = action.id.to_string();
            let status = action.status.as_str();
            if self.actions.get(&id).is_some_and(|shown| shown == status) {
                continue;
            }
            // An action is still running until its final status is known.
            let shown = if status == "unknown" {
                "running"
            } else {
                status
            };
            eprintln!("  action {} (step {}): {shown}", action.tool, action.step);
            if let Some(image) = action.image.as_deref() {
                eprintln!("    image {image}");
            }
            self.actions.insert(id, status.to_owned());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{bot_workspace_dir_from, checked_cwd};

    #[test]
    fn a_windows_drive_root_is_not_a_working_directory() {
        let error = checked_cwd(std::path::Path::new(r"C:\"))
            .unwrap_err()
            .to_string();
        assert_eq!(error, r"a working directory cannot be a drive root: C:\");
    }

    #[test]
    fn bot_workspace_dir_prefers_non_empty_neha_workspace_over_home() {
        let workspace = tempfile::tempdir().unwrap();
        let home = tempfile::tempdir().unwrap();
        assert_eq!(
            bot_workspace_dir_from(
                Some(workspace.path().as_os_str().to_os_string()),
                Some(home.path().as_os_str().to_os_string()),
            )
            .unwrap(),
            workspace.path()
        );
        assert_eq!(
            bot_workspace_dir_from(
                Some(std::ffi::OsString::new()),
                Some(home.path().as_os_str().to_os_string()),
            )
            .unwrap(),
            home.path()
        );
        assert_eq!(
            bot_workspace_dir_from(None, Some(home.path().as_os_str().to_os_string())).unwrap(),
            home.path()
        );
        assert!(bot_workspace_dir_from(None, None).is_err());

        // Legacy `NEHA_WORKSPACE` is honored when `NEHA_WORKING_DIR` is unset.
        let legacy = super::bot_workspace_dir_from_lookup(|name| match name {
            "NEHA_WORKSPACE" => Some(workspace.path().as_os_str().to_os_string()),
            "HOME" => Some(home.path().as_os_str().to_os_string()),
            _ => None,
        })
        .unwrap();
        assert_eq!(legacy, workspace.path());
    }

    #[test]
    fn no_wait_targets_and_legacy_replay_format_as_expected() {
        use clap::Parser as _;
        use neha::id::Id;
        use neha::surface::{DispatchTarget, MessageSendResult};

        let chat = Id::new();
        let parsed = crate::cli::Cli::try_parse_from([
            "neha",
            "chat",
            "send",
            "--no-wait",
            "--chat",
            &chat.to_string(),
            "hello",
        ])
        .unwrap();
        assert!(matches!(
            parsed.command,
            crate::cli::Top::Chat {
                command: super::ChatCommand::Send {
                    chat: Some(shown),
                    no_wait: true,
                    text: Some(text),
                    ..
                },
            } if shown == chat && text == "hello"
        ));

        let message = Id::new();
        let sender = Id::new();
        let bot = Id::new();
        let run = Id::new();
        let question = Id::new();

        let mut out = Vec::new();
        super::write_send_targets(
            &mut out,
            &MessageSendResult {
                message,
                sender,
                targets: vec![
                    DispatchTarget::Queued {
                        bot,
                        run,
                        position: 2,
                        cwd: Some("/work".to_owned()),
                        busy_elsewhere: None,
                    },
                    DispatchTarget::Steered { bot, run },
                    DispatchTarget::Answered { bot, run, question },
                    DispatchTarget::Expired { bot, run, question },
                ],
            },
        )
        .unwrap();
        let rendered = String::from_utf8(out).unwrap();
        assert!(
            rendered.contains(&format!(
                "queued (position 2) run {run} bot {bot} cwd /work\n"
            )),
            "{rendered}"
        );
        assert!(
            rendered.contains(&format!("steered run {run} bot {bot}\n")),
            "{rendered}"
        );
        assert!(
            rendered.contains(&format!(
                "answered Question {question} run {run} bot {bot}\n"
            )),
            "{rendered}"
        );
        assert!(
            rendered.contains(&format!(
                "expired Question {question} run {run} bot {bot}\n"
            )),
            "{rendered}"
        );

        let mut empty = Vec::new();
        super::write_send_targets(
            &mut empty,
            &MessageSendResult {
                message,
                sender,
                targets: Vec::new(),
            },
        )
        .unwrap();
        assert_eq!(
            String::from_utf8(empty).unwrap(),
            format!("Sent {message}.\n")
        );
    }

    #[test]
    fn view_card_rows_render_plain_text_and_escape_control_bytes() {
        use super::MessageView;
        use neha::id::Id;
        use neha::record::{Author, CardData, VIEW_CARD_KIND};
        use neha::seq::Seq;
        use neha::time::Timestamp;

        let message = MessageView {
            task_status: None,
            id: Id::new(),
            chat: Id::new(),
            author: Author::Bot(Id::new()),
            acting: None,
            text: String::new(),
            file: None,
            files: Vec::new(),
            card: Some(CardData {
                kind: VIEW_CARD_KIND.to_owned(),
                file: None,
                input: Some(serde_json::json!({
                    "title": "Latency Report",
                    "subtitle": "p99",
                    "body": [
                        {"kind": "metric", "label": "API", "value": "42ms", "note": "-8ms"}
                    ]
                })),
                result: None,
                csp: None,
                server: None,
                permissions: None,
                question: None,
            }),
            app_context: Vec::new(),
            at: Timestamp::from_microseconds(1).unwrap(),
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

        let rows = super::card_rows(&message, true);
        assert_eq!(
            rows,
            vec!["  Latency Report", "  p99", "  - API: 42ms (-8ms)"]
        );
    }

    fn skill_save_message(
        reference: &neha::record::SkillSaveCardReference,
    ) -> neha_record::state::MessageView {
        use neha::id::Id;
        use neha::record::{Author, CardData, SKILL_SAVE_CARD_KIND};
        use neha::seq::Seq;
        use neha::time::Timestamp;

        neha_record::state::MessageView {
            task_status: None,
            id: Id::new(),
            chat: Id::new(),
            author: Author::Bot(Id::new()),
            acting: None,
            text: String::new(),
            file: None,
            files: Vec::new(),
            card: Some(CardData {
                kind: SKILL_SAVE_CARD_KIND.to_owned(),
                file: None,
                input: Some(serde_json::to_value(reference).unwrap()),
                result: None,
                csp: None,
                server: None,
                permissions: None,
                question: None,
            }),
            app_context: Vec::new(),
            at: Timestamp::from_microseconds(1).unwrap(),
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
        }
    }

    fn skill_save_reference() -> neha::record::SkillSaveCardReference {
        use neha::record::{
            SkillLibrary, SkillSaveCardReference, SkillSaveCardState, SkillSaveReason,
        };

        SkillSaveCardReference {
            state: SkillSaveCardState::Pending,
            draft: "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef".to_owned(),
            name: "sort-raw-photos".to_owned(),
            title: "Sort RAW photos".to_owned(),
            description: "Sort a camera folder by date.".to_owned(),
            summary_steps: vec![
                "Read the camera folder".to_owned(),
                "Move photos into date folders".to_owned(),
            ],
            scope: SkillLibrary::Space,
            script_names: vec!["sort.py".to_owned()],
            reasons: vec![
                SkillSaveReason::Scripts,
                SkillSaveReason::ExternalContent,
                SkillSaveReason::Space,
            ],
            skill: None,
            updated: false,
            snapshot: None,
        }
    }

    #[test]
    fn pending_skill_save_card_rows_explain_the_draft_and_name_its_commands() {
        let reference = skill_save_reference();
        let rows = super::card_rows(&skill_save_message(&reference), false);
        let text = rows.join("\n");
        for expected in [
            "Skill draft to confirm: Sort RAW photos",
            "Purpose: Sort a camera folder by date.",
            "    1. Read the camera folder",
            "    2. Move photos into date folders",
            "Includes 1 script(s) (sort.py)",
            "you will still be asked before they run on your computer",
            "This task read external content; check the steps before saving.",
            "Saves to: the current Space.",
            "Confirm with: neha skill draft confirm 0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
            "Dismiss with: neha skill draft dismiss 0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
            "Show the full text with: neha skill draft show 0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
        ] {
            assert!(text.contains(expected), "missing {expected:?} in:\n{text}");
        }
        for jargon in ["SKILL.md", "YAML", "frontmatter", "slug"] {
            assert!(
                !text.contains(jargon),
                "unexpected jargon {jargon:?} in:\n{text}"
            );
        }
    }

    #[test]
    fn saved_and_terminal_skill_save_cards_render_quiet_rows_with_recovery_commands() {
        use neha::id::Id;
        use neha::record::{SkillLibrary, SkillSaveCardState};

        let mut saved = skill_save_reference();
        saved.state = SkillSaveCardState::Saved;
        saved.scope = SkillLibrary::Bot;
        saved.reasons = vec![neha::record::SkillSaveReason::Scripts];
        saved.skill = Some(Id::new());
        saved.snapshot =
            Some("fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210".to_owned());
        let skill = saved.skill.unwrap().to_string();
        let rows = super::card_rows(&skill_save_message(&saved), false);
        assert_eq!(
            rows,
            vec![
                "  Saved skill: Sort RAW photos".to_owned(),
                "  Undo with: neha skill undo \
                  fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210"
                    .to_owned(),
                format!("  Show details with: neha skill show {skill}"),
            ]
        );

        let mut updated = saved.clone();
        updated.updated = true;
        assert_eq!(
            super::card_rows(&skill_save_message(&updated), false)[0],
            "  Updated skill: Sort RAW photos"
        );

        for (state, expected) in [
            (
                SkillSaveCardState::Replaced,
                "  Replaced by a newer skill draft.",
            ),
            (SkillSaveCardState::Dismissed, "  Skill draft dismissed."),
            (
                SkillSaveCardState::Undone,
                "  Skill change undone: Sort RAW photos",
            ),
        ] {
            let mut terminal = skill_save_reference();
            terminal.state = state;
            terminal.reasons = vec![];
            if state == SkillSaveCardState::Undone {
                terminal.skill = Some(Id::new());
            }
            assert_eq!(
                super::card_rows(&skill_save_message(&terminal), false),
                vec![expected.to_owned()]
            );
        }
    }

    #[test]
    fn chat_export_cli_rejects_conflicting_conversation_selectors() {
        use clap::Parser as _;
        use neha::id::Id;

        #[derive(clap::Parser)]
        struct Wrapper {
            #[command(subcommand)]
            cmd: super::ChatCommand,
        }

        let id_a = Id::new().to_string();
        let id_b = Id::new().to_string();
        assert!(Wrapper::try_parse_from(["chat", "export", "--out", "out/chat.md"]).is_ok());
        assert!(Wrapper::try_parse_from(["chat", "export", "--group", &id_a]).is_ok());
        assert!(
            Wrapper::try_parse_from(["chat", "export", "--group", &id_a, "--bot", &id_b]).is_err()
        );
        assert!(
            Wrapper::try_parse_from(["chat", "export", "--chat", &id_a, "--bot", &id_b]).is_err()
        );
        assert!(
            Wrapper::try_parse_from(["chat", "export", "--chat", &id_a, "--group", &id_b]).is_err()
        );
    }
}
