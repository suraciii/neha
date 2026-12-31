//! `neha channel`: bind and manage external chat channels (WeChat and Telegram).
//!
//! The command calls the Space's `/api/channels/*` HTTP surface with the same
//! saved credential as every other signed-in command.

use std::io::{IsTerminal as _, Write as _};
use std::time::Duration;

use anyhow::{Context as _, Result, anyhow, bail};
use clap::Subcommand;
use neha::id::Id;
use neha::surface::CommandCall;
use neha::time::Timestamp;
use neha_space_api::channel::{ChannelSummary, ChannelsResponse};
use neha_space_api::responses::BotListEntry;
use qrcodegen::{QrCode, QrCodeEcc};

use super::escape_text;
use crate::client::{self, Credential};

/// How often `connect` polls whether the external login or pairing confirmed.
const AUTH_POLL_INTERVAL: Duration = Duration::from_secs(2);

/// The external channel kinds this CLI can bind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ChannelName {
    /// WeChat through Tencent's ClawBot.
    Wechat,
    /// Telegram through the Bot API (`getUpdates` long polling).
    Telegram,
}

impl ChannelName {
    /// Returns the Space API path/wire spelling.
    pub(super) const fn api_kind(self) -> &'static str {
        match self {
            Self::Wechat => "weixin",
            Self::Telegram => "telegram",
        }
    }

    /// Returns the human-readable display name.
    pub(super) const fn label(self) -> &'static str {
        match self {
            Self::Wechat => "WeChat (ClawBot)",
            Self::Telegram => "Telegram",
        }
    }
}

impl std::str::FromStr for ChannelName {
    type Err = String;

    fn from_str(value: &str) -> std::result::Result<Self, Self::Err> {
        match value.trim().to_ascii_lowercase().as_str() {
            "wechat" | "weixin" => Ok(Self::Wechat),
            "telegram" | "tg" => Ok(Self::Telegram),
            other => Err(format!(
                "unsupported channel {other:?}; expected wechat or telegram"
            )),
        }
    }
}

/// The `neha channel` subcommands.
#[derive(Subcommand)]
pub(super) enum ChannelCommand {
    /// List the channel connections bound to the selected Space.
    List {
        /// Print the Space's answer as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Bind a channel (WeChat QR scan or Telegram BotFather token + one-time link).
    Connect {
        /// The channel to bind: wechat or telegram.
        channel: ChannelName,
        /// The Bot the connection posts to, as an identifier or name.
        #[arg(long)]
        bot: Option<String>,
    },
    /// Show the connection state of one or all channels.
    Status {
        /// The channel to describe (wechat or telegram); omit for all connected channels.
        channel: Option<String>,
    },
    /// Change the Bot a connected channel posts to without re-authenticating.
    Target {
        /// The channel to change: wechat or telegram.
        channel: String,
        /// The new target Bot, as an identifier or name; omit it with --follow
        /// to follow the Primary Bot again.
        #[arg(required_unless_present = "follow", conflicts_with = "follow")]
        bot: Option<String>,
        /// Follow the Primary Bot again instead of a fixed target.
        #[arg(long)]
        follow: bool,
    },
    /// Change how a connected channel syncs work.
    Set {
        /// The channel to change: wechat or telegram.
        channel: String,
        /// smart syncs all qualifying work; channel-only (or wechat-only) syncs only channel-started chats.
        #[arg(long, value_parser = ["smart", "channel-only", "wechat-only"])]
        sync: String,
    },
    /// Disconnect a channel and forget its credentials.
    Disconnect {
        /// The channel to disconnect: wechat or telegram.
        channel: String,
        /// Disconnect without asking for confirmation.
        #[arg(long)]
        yes: bool,
    },
}

/// Runs `neha channel`.
pub(super) async fn run(command: ChannelCommand) -> Result<()> {
    let credential = Credential::load()?;
    match command {
        ChannelCommand::List { json } => list(&credential, json).await,
        ChannelCommand::Connect { channel, bot } => match channel {
            ChannelName::Wechat => connect_wechat(&credential, bot).await,
            ChannelName::Telegram => connect_telegram(&credential, bot).await,
        },
        ChannelCommand::Status { channel } => status(&credential, channel.as_deref()).await,
        ChannelCommand::Target {
            channel,
            bot,
            follow,
        } => target(&credential, &channel, bot.as_deref(), follow).await,
        ChannelCommand::Set { channel, sync } => set(&credential, &channel, &sync).await,
        ChannelCommand::Disconnect { channel, yes } => disconnect(&credential, &channel, yes).await,
    }
}

/// Lists the User's channel bindings, or the Space's whole answer as JSON.
async fn list(credential: &Credential, json: bool) -> Result<()> {
    let response = client::channels(credential).await?;
    if json {
        println!("{}", serde_json::to_string_pretty(&response)?);
        return Ok(());
    }
    write_availability(&response);
    if response.channels.is_empty() {
        if response.enabled {
            println!(
                "No channels connected. Run `neha channel connect wechat` or `neha channel connect telegram` to bind one."
            );
        }
        return Ok(());
    }
    for summary in &response.channels {
        let mut line = format!(
            "{}  {}  target {}  {}",
            kind_label(summary),
            status_label(summary),
            target_label(summary),
            sync_label(&summary.sync_mode),
        );
        if summary.kind == "weixin" {
            line.push_str(&format!("  24h window {}", window_label(summary)));
        }
        println!("{line}");
    }
    Ok(())
}

/// Shows one connection's state, target, sync mode, and last failure.
async fn status(credential: &Credential, channel: Option<&str>) -> Result<()> {
    let filter = match channel {
        Some(raw) => Some(parse_channel(raw)?),
        None => None,
    };
    let response = client::channels(credential).await?;
    write_availability(&response);
    let connected: Vec<&ChannelSummary> = response
        .channels
        .iter()
        .filter(|summary| summary.connected)
        .collect();
    let shown: Vec<&ChannelSummary> = match filter {
        Some(name) => connected
            .iter()
            .copied()
            .filter(|summary| summary.kind == name.api_kind())
            .collect(),
        None => connected,
    };
    if shown.is_empty() {
        if response.enabled {
            match filter {
                Some(ChannelName::Telegram) => {
                    println!(
                        "Telegram is not connected. Run `neha channel connect telegram` to bind it."
                    );
                }
                Some(ChannelName::Wechat) => {
                    println!(
                        "WeChat is not connected. Run `neha channel connect wechat` to bind it."
                    );
                }
                None => {
                    println!(
                        "No channels connected. Run `neha channel connect wechat` or `neha channel connect telegram` to bind one."
                    );
                }
            }
        }
        return Ok(());
    }
    for (index, summary) in shown.iter().enumerate() {
        if index > 0 {
            println!();
        }
        write_status(summary);
    }
    Ok(())
}

/// Prints one connection's detail block.
fn write_status(summary: &ChannelSummary) {
    let _ = write_status_to(&mut std::io::stdout().lock(), summary);
}

/// Formats one connection's detail block to `out`.
pub(super) fn write_status_to(
    out: &mut impl std::io::Write,
    summary: &ChannelSummary,
) -> std::io::Result<()> {
    writeln!(out, "{}: {}", kind_label(summary), status_label(summary))?;
    writeln!(out, "  Target Bot: {}", target_label(summary))?;
    writeln!(out, "  Sync mode:  {}", sync_label(&summary.sync_mode))?;
    if summary.kind == "weixin" {
        writeln!(out, "  24h window: {}", window_label(summary))?;
    }
    if let Some(error) = summary
        .last_error
        .as_deref()
        .map(str::trim)
        .filter(|error| !error.is_empty())
    {
        writeln!(out, "  Last error: {}", escape_text(error))?;
    }
    Ok(())
}

/// Binds WeChat by showing its QR login and waiting for the phone.
async fn connect_wechat(credential: &Credential, bot: Option<String>) -> Result<()> {
    println!("Before connecting WeChat (ClawBot):");
    println!("  - Ensure WeChat is 8.0.70+ with ClawBot enabled under Me -> Settings -> Plugins");
    println!("  - Messages and files transit Tencent WeChat servers");
    println!("  - Vault secrets are never sent over WeChat");
    println!();
    let target_bot = match bot {
        Some(bot) => Some(resolve_bot(credential, &bot).await?),
        None => None,
    };
    let started = client::channel_auth_start(credential, target_bot).await?;
    print_qr(&started.qrcode_content)?;
    println!("Scan the QR code in WeChat, or open on your phone:");
    println!("  {}", started.qrcode_content);
    println!("Waiting for scan... (press Ctrl-C to cancel)");
    let lifetime = qr_lifetime(started.expires_in);
    let deadline = tokio::time::Instant::now() + lifetime;
    let mut shown = "wait";
    loop {
        tokio::time::sleep(AUTH_POLL_INTERVAL).await;
        if tokio::time::Instant::now() >= deadline {
            bail!(
                "QR login timed out after {} seconds; run `neha channel connect wechat` again",
                lifetime.as_secs()
            );
        }
        let polled = match client::channel_auth_poll(credential, started.auth_id).await {
            Ok(polled) => polled,
            Err(error) => {
                eprintln!("Could not check scan status, retrying: {error}");
                continue;
            }
        };
        match polled.status.as_str() {
            "wait" => {}
            "scanned" => {
                if shown != "scanned" {
                    println!("QR code scanned; confirm on your phone...");
                    shown = "scanned";
                }
            }
            "expired" => bail!("QR code expired; run `neha channel connect wechat` again"),
            "confirmed" => {
                if let Some(connection) = &polled.connection {
                    println!("Target Bot: {}", target_label(connection));
                }
                println!("WeChat connected.");
                return Ok(());
            }
            other => bail!("Space returned unknown login status {other:?}"),
        }
    }
}

/// Binds Telegram by reading a BotFather token from `NEHA_TELEGRAM_BOT_TOKEN`
/// or stdin (never a CLI flag) and waiting for the 1:1 `/start <code>` link.
async fn connect_telegram(credential: &Credential, bot: Option<String>) -> Result<()> {
    println!("Before connecting Telegram:");
    println!("  - Create a bot via @BotFather and copy its Bot Token");
    println!("  - Messages and files transit Telegram servers");
    println!("  - Vault secrets are never sent or entered over Telegram");
    println!();
    let token = read_telegram_token()?;
    let target_bot = match bot {
        Some(bot) => Some(resolve_bot(credential, &bot).await?),
        None => None,
    };
    let started = client::channel_telegram_auth_start(credential, &token, target_bot).await?;
    println!(
        "Verified Telegram bot: @{}",
        escape_text(&started.bot_username)
    );
    print_qr(&started.deep_link)?;
    println!("Open this one-time link in Telegram and tap Start:");
    println!("  {}", started.deep_link);
    println!("Waiting for private chat confirmation... (press Ctrl-C to cancel)");
    let lifetime = qr_lifetime(started.expires_in);
    let deadline = tokio::time::Instant::now() + lifetime;
    loop {
        tokio::time::sleep(AUTH_POLL_INTERVAL).await;
        if tokio::time::Instant::now() >= deadline {
            bail!(
                "Telegram pairing timed out after {} seconds; run `neha channel connect telegram` again",
                lifetime.as_secs()
            );
        }
        let polled = match client::channel_telegram_auth_poll(credential, started.auth_id).await {
            Ok(polled) => polled,
            Err(error) => {
                eprintln!("Could not check pairing status, retrying: {error}");
                continue;
            }
        };
        match polled.status.as_str() {
            "wait" | "scanned" => {}
            "expired" => bail!("Pairing link expired; run `neha channel connect telegram` again"),
            "confirmed" => {
                if let Some(connection) = &polled.connection {
                    println!("Target Bot: {}", target_label(connection));
                }
                println!(
                    "Telegram connected (@{}).",
                    escape_text(&started.bot_username)
                );
                return Ok(());
            }
            other => bail!("Space returned unknown pairing status {other:?}"),
        }
    }
}

fn read_telegram_token() -> Result<String> {
    if let Ok(token) = std::env::var("NEHA_TELEGRAM_BOT_TOKEN") {
        let trimmed = token.trim();
        if !trimmed.is_empty() {
            return Ok(trimmed.to_owned());
        }
    }
    if std::io::stdin().is_terminal() {
        print!("Paste Telegram Bot Token from @BotFather: ");
        std::io::stdout().flush()?;
    }
    let mut line = String::new();
    std::io::stdin().read_line(&mut line)?;
    let trimmed = line.trim();
    if trimmed.is_empty() {
        bail!("Telegram Bot Token is required (paste at prompt or set NEHA_TELEGRAM_BOT_TOKEN)");
    }
    Ok(trimmed.to_owned())
}

/// Changes the target Bot of a connected channel without re-authenticating.
async fn target(
    credential: &Credential,
    channel: &str,
    bot: Option<&str>,
    follow: bool,
) -> Result<()> {
    let channel = parse_channel(channel)?;
    if follow {
        let summary =
            client::channel_patch(credential, channel.api_kind(), None, Some(true), None).await?;
        let shown = summary
            .target_bot_name
            .as_deref()
            .map(escape_text)
            .unwrap_or_else(|| "no Bot available".to_owned());
        println!(
            "{} now follows your Primary Bot ({shown}).",
            channel.label()
        );
    } else {
        let bot = bot.ok_or_else(|| {
            anyhow!("pass a Bot name or ID, or use --follow to follow your Primary Bot")
        })?;
        let bot = resolve_bot(credential, bot).await?;
        let summary =
            client::channel_patch(credential, channel.api_kind(), Some(bot), None, None).await?;
        let shown = summary
            .target_bot_name
            .as_deref()
            .map(escape_text)
            .unwrap_or_else(|| bot.to_string());
        println!("{} target Bot set to {shown}.", channel.label());
    }
    Ok(())
}

/// Changes the sync mode of a connected channel.
async fn set(credential: &Credential, channel: &str, sync: &str) -> Result<()> {
    let channel = parse_channel(channel)?;
    let mode = match sync {
        "smart" => "smart",
        "channel-only" => "channel_only",
        "wechat-only" => "wechat_only",
        other => bail!("unknown sync mode {other:?}; use smart or channel-only"),
    };
    let summary =
        client::channel_patch(credential, channel.api_kind(), None, None, Some(mode)).await?;
    println!(
        "{} sync mode set to {}.",
        channel.label(),
        sync_label(&summary.sync_mode)
    );
    Ok(())
}

/// Disconnects the channel and forgets its credentials.
async fn disconnect(credential: &Credential, channel: &str, yes: bool) -> Result<()> {
    let channel = parse_channel(channel)?;
    if !yes {
        if !std::io::stdin().is_terminal() {
            bail!(
                "disconnecting {} requires confirmation; stdin is not a terminal (pass --yes to confirm)",
                channel.label()
            );
        }
        confirm_disconnect(&mut std::io::stdin().lock(), &mut std::io::stdout())?;
    }
    client::channel_disconnect(credential, channel.api_kind()).await?;
    println!("Disconnected {}.", channel.label());
    Ok(())
}

/// Prints what a disconnect removes and accepts only an explicit yes.
pub(super) fn confirm_disconnect(
    input: &mut impl std::io::BufRead,
    output: &mut impl std::io::Write,
) -> Result<()> {
    write!(
        output,
        "Disconnecting removes the channel binding, sealed token, and origin records. Continue? [y/N] "
    )?;
    output.flush()?;
    let mut answer = String::new();
    input.read_line(&mut answer)?;
    if matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes") {
        return Ok(());
    }
    bail!("disconnect cancelled")
}

/// Rejects a channel kind this CLI does not serve.
fn parse_channel(channel: &str) -> Result<ChannelName> {
    channel
        .parse::<ChannelName>()
        .map_err(|error| anyhow!("{error}"))
}

/// Resolves the target Bot the channel API takes.
async fn resolve_bot(credential: &Credential, bot: &str) -> Result<Id> {
    match client::command_typed::<Vec<BotListEntry>>(credential, CommandCall::BotList).await {
        Ok(entries) => bot_id_by_name_or_id(&entries, bot),
        Err(error) => bot
            .trim()
            .parse::<Id>()
            .with_context(|| format!("could not read Bot list: {error}")),
    }
}

/// Reads one Bot name-or-identifier: a name first, then an identifier.
pub(super) fn bot_id_by_name_or_id(entries: &[BotListEntry], value: &str) -> Result<Id> {
    let wanted = value.trim();
    let mut named = entries.iter().filter(|entry| entry.bot.name == wanted);
    match (named.next(), named.next()) {
        (Some(entry), None) => return Ok(entry.bot.id),
        (Some(_), Some(_)) => bail!("multiple Bots are named {wanted:?}; pass the Bot ID instead"),
        (None, _) => {}
    }
    wanted
        .parse::<Id>()
        .map_err(|_| anyhow!("no Bot named {wanted:?}; pass a Bot name or ID"))
}

/// Returns the QR/pairing lifetime the Space names, in seconds, with a 1s floor.
pub(super) fn qr_lifetime(expires_in: i64) -> Duration {
    Duration::from_secs(u64::try_from(expires_in).unwrap_or(0).max(1))
}

/// Prints a note when channels are disabled on this Space.
fn write_availability(response: &ChannelsResponse) {
    if !response.enabled {
        println!("External chat channels are disabled on this Space.");
    }
}

/// Returns the display label for one channel connection.
fn kind_label(summary: &ChannelSummary) -> String {
    match summary.kind.as_str() {
        "weixin" | "wechat" => "WeChat (ClawBot)".to_owned(),
        "telegram" => match summary.external_bot_username.as_deref() {
            Some(username) if !username.is_empty() => {
                format!("Telegram (@{})", escape_text(username))
            }
            _ => "Telegram".to_owned(),
        },
        other => escape_text(other),
    }
}

/// Returns the English label for one connection state.
pub(super) fn status_label(summary: &ChannelSummary) -> String {
    if !summary.connected {
        return "disconnected".to_owned();
    }
    match summary.status.as_str() {
        "active" => {
            if summary
                .last_error
                .as_deref()
                .is_some_and(|error| !error.trim().is_empty())
            {
                "paused".to_owned()
            } else {
                "connected".to_owned()
            }
        }
        "paused" => "paused".to_owned(),
        "reauth_required" => "reauth required".to_owned(),
        "disabled" => "disabled".to_owned(),
        other => escape_text(other),
    }
}

/// Returns the English label for one sync mode.
fn sync_label(mode: &str) -> String {
    match mode {
        "smart" => "smart sync".to_owned(),
        "wechat_only" | "channel_only" => "channel only".to_owned(),
        other => escape_text(other),
    }
}

/// Returns the current target Bot's label.
pub(super) fn target_label(summary: &ChannelSummary) -> String {
    let name = summary.target_bot_name.as_deref().map(escape_text);
    if summary.target_follows_primary {
        match name {
            Some(name) => format!("Primary Bot ({name})"),
            None => "Primary Bot (none available)".to_owned(),
        }
    } else {
        name.unwrap_or_else(|| "—".to_owned())
    }
}

/// Returns the WeChat 24-hour push window's state and the last inbound instant.
fn window_label(summary: &ChannelSummary) -> String {
    if summary.proactive_window_active {
        return "open".to_owned();
    }
    match summary
        .last_inbound_at
        .and_then(Timestamp::from_microseconds)
    {
        Some(at) => format!("closed (last inbound {at})"),
        None => "closed (no inbound yet)".to_owned(),
    }
}

/// Prints one QR code as two-space modules with explicit black and white.
fn print_qr(text: &str) -> Result<()> {
    if !std::io::stdout().is_terminal() {
        return Ok(());
    }
    let code = QrCode::encode_text(text, QrCodeEcc::Medium)
        .map_err(|error| anyhow!("could not encode QR code: {error}"))?;
    const QUIET: i32 = 2;
    let size = code.size();
    let mut out = String::new();
    for y in -QUIET..size + QUIET {
        for x in -QUIET..size + QUIET {
            let dark = x >= 0 && y >= 0 && x < size && y < size && code.get_module(x, y);
            out.push_str(if dark { "\x1b[40m  " } else { "\x1b[47m  " });
        }
        out.push_str("\x1b[0m\n");
    }
    print!("{out}");
    Ok(())
}
