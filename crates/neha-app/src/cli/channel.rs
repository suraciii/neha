//! `neha channel`: bind and manage an external chat channel.
//!
//! The command calls the Space's `/api/channels/*` HTTP surface with the same
//! saved credential as every other signed-in command. WeChat (ClawBot) is the
//! only channel today: a later kind adds its spelling to [`ChannelName`] and
//! its own connect flow.

use std::io::IsTerminal as _;
use std::time::Duration;

use anyhow::{Context as _, Result, anyhow, bail};
use clap::Subcommand;
use neha::id::Id;
use neha::surface::CommandCall;
use neha::time::Timestamp;
use neha_space::commands::responses::BotListEntry;
use neha_space_api::channel::{ChannelSummary, ChannelsResponse};
use qrcodegen::{QrCode, QrCodeEcc};

use super::escape_text;
use crate::client::{self, Credential};

/// The channel label the CLI prints.
const CHANNEL_LABEL: &str = "微信（ClawBot）";

/// The sentence `list` and `status` print when nothing is bound.
const NOT_CONNECTED: &str = "未连接微信（ClawBot）。运行 `neha channel connect wechat` 开始绑定。";

/// How often `connect` asks whether the phone finished the login.
const AUTH_POLL_INTERVAL: Duration = Duration::from_secs(2);

/// The external channel kinds this CLI can bind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ChannelName {
    /// WeChat through Tencent's ClawBot.
    Wechat,
}

impl std::str::FromStr for ChannelName {
    type Err = String;

    fn from_str(value: &str) -> std::result::Result<Self, Self::Err> {
        match value.trim().to_ascii_lowercase().as_str() {
            "wechat" | "weixin" => Ok(Self::Wechat),
            other => Err(format!("只支持 wechat（微信）通道，不支持 {other:?}")),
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
    /// Bind a channel by scanning a QR code in the channel's app.
    Connect {
        /// The channel to bind; only wechat is available now.
        channel: ChannelName,
        /// The Bot the connection posts to, as an identifier or name.
        #[arg(long)]
        bot: Option<String>,
    },
    /// Show the connection state of one channel.
    Status {
        /// The channel to describe; without one every connected channel prints.
        channel: Option<String>,
    },
    /// Change the Bot a connected channel posts to without scanning again.
    Target {
        /// The channel to change; only wechat is available now.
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
        /// The channel to change; only wechat is available now.
        channel: String,
        /// smart syncs all work; wechat-only syncs only WeChat conversations.
        #[arg(long, value_parser = ["smart", "wechat-only"])]
        sync: String,
    },
    /// Disconnect a channel and forget its credentials.
    Disconnect {
        /// The channel to disconnect.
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
        ChannelCommand::Connect { bot, .. } => connect(&credential, bot).await,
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
        // A Space that turned the channel off has no connect action to offer.
        if response.enabled {
            println!("{NOT_CONNECTED}");
        }
        return Ok(());
    }
    for summary in &response.channels {
        println!(
            "{}  {}  目标 Bot {}  {}  24h 窗口 {}",
            kind_label(&summary.kind),
            status_label(summary),
            target_label(summary),
            sync_label(&summary.sync_mode),
            window_label(summary),
        );
    }

    Ok(())
}

/// Shows one connection's state, target, sync mode, and last failure.
///
/// Without a channel, every connection of the signed-in User prints.
async fn status(credential: &Credential, channel: Option<&str>) -> Result<()> {
    if let Some(channel) = channel {
        ensure_channel(channel)?;
    }
    let response = client::channels(credential).await?;
    write_availability(&response);
    let connected: Vec<&ChannelSummary> = response
        .channels
        .iter()
        .filter(|summary| summary.connected)
        .collect();
    let shown: Vec<&ChannelSummary> = match channel {
        Some(_) => connected
            .iter()
            .copied()
            .filter(|summary| matches!(summary.kind.as_str(), "weixin" | "wechat"))
            .collect(),
        None => connected,
    };
    if shown.is_empty() {
        if response.enabled {
            println!("{NOT_CONNECTED}");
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
    println!("{}：{}", kind_label(&summary.kind), status_label(summary));
    println!("  目标 Bot：{}", target_label(summary));
    println!("  同步模式：{}", sync_label(&summary.sync_mode));
    println!("  24h 窗口：{}", window_label(summary));
    if let Some(error) = &summary.last_error {
        println!("  最近错误：{}", escape_text(error));
    }
}

/// Binds one channel by showing its QR login and waiting for the phone.
async fn connect(credential: &Credential, bot: Option<String>) -> Result<()> {
    println!("连接微信（ClawBot）前请确认：");
    println!("  - 微信版本为 8.0.70 或更高，并已在「我 → 设置 → 插件 → 微信ClawBot」中启用");
    println!("  - 消息与文件会经腾讯微信服务器传输");
    println!("  - Vault 中的密钥不会通过微信传输");
    println!();
    let target_bot = match bot {
        Some(bot) => Some(resolve_bot(credential, &bot).await?),
        None => None,
    };
    let started = client::channel_auth_start(credential, target_bot).await?;
    print_qr(&started.qrcode_content)?;
    println!("用微信扫描二维码，或在手机上打开：");
    println!("  {}", started.qrcode_content);
    println!("等待扫码…（按 Ctrl-C 取消）");
    // The Space reports the code's lifetime in seconds; consume that unit and
    // never accept a zero or negative lifetime as an instant expiry.
    let lifetime = qr_lifetime(started.expires_in);
    let deadline = tokio::time::Instant::now() + lifetime;
    // The login state whose sentence was already printed, so a repeated poll
    // does not flood the terminal.
    let mut shown = "wait";
    loop {
        tokio::time::sleep(AUTH_POLL_INTERVAL).await;
        if tokio::time::Instant::now() >= deadline {
            bail!(
                "等待扫码超时（{} 秒）；请重新运行 `neha channel connect wechat`",
                lifetime.as_secs()
            );
        }
        let polled = match client::channel_auth_poll(credential, started.auth_id).await {
            Ok(polled) => polled,
            Err(error) => {
                // iLink may be briefly unreachable while the phone answers;
                // a retry within the deadline is not a failed login.
                eprintln!("无法读取扫码状态，正在重试：{error}");
                continue;
            }
        };
        match polled.status.as_str() {
            "wait" => {}
            "scanned" => {
                if shown != "scanned" {
                    println!("已扫码，请在手机确认…");
                    shown = "scanned";
                }
            }
            "expired" => bail!("二维码已过期，请重新运行 `neha channel connect wechat`"),
            "confirmed" => {
                if let Some(connection) = &polled.connection {
                    println!("目标 Bot：{}", target_label(connection));
                }
                println!("微信已连接。");
                return Ok(());
            }
            other => bail!("Space 返回了未知的扫码状态 {other:?}"),
        }
    }
}

/// Changes the target Bot of a connected channel without a new scan.
async fn target(
    credential: &Credential,
    channel: &str,
    bot: Option<&str>,
    follow: bool,
) -> Result<()> {
    ensure_channel(channel)?;
    if follow {
        let summary = client::channel_patch(credential, None, Some(true), None).await?;
        let shown = summary
            .target_bot_name
            .as_deref()
            .map(escape_text)
            .unwrap_or_else(|| "当前无可用 Bot".to_owned());
        println!("目标 Bot 已恢复跟随主 Bot（{shown}）。");
    } else {
        let bot = bot
            .ok_or_else(|| anyhow!("请传入目标 Bot 的名称或 ID，或用 --follow 恢复跟随主 Bot。"))?;
        let bot = resolve_bot(credential, bot).await?;
        let summary = client::channel_patch(credential, Some(bot), None, None).await?;
        let shown = summary
            .target_bot_name
            .as_deref()
            .map(escape_text)
            .unwrap_or_else(|| bot.to_string());
        println!("目标 Bot 已切换为 {shown}。");
    }

    Ok(())
}

/// Changes the sync mode of a connected channel.
async fn set(credential: &Credential, channel: &str, sync: &str) -> Result<()> {
    ensure_channel(channel)?;
    // The CLI spells the modes with dashes; the HTTP API uses snake_case.
    let mode = match sync {
        "smart" => "smart",
        "wechat-only" => "wechat_only",
        other => bail!("未知的同步模式 {other:?}；使用 smart 或 wechat-only"),
    };
    let summary = client::channel_patch(credential, None, None, Some(mode)).await?;
    println!("同步模式已改为{}。", sync_label(&summary.sync_mode));

    Ok(())
}

/// Disconnects the channel and forgets its credentials.
async fn disconnect(credential: &Credential, channel: &str, yes: bool) -> Result<()> {
    ensure_channel(channel)?;
    if !yes {
        if !std::io::stdin().is_terminal() {
            bail!("断开微信连接需要确认：stdin 不是终端；使用 --yes 可直接断开");
        }
        confirm_disconnect(&mut std::io::stdin().lock(), &mut std::io::stdout())?;
    }
    // Disconnecting a User who has no binding already succeeded.
    client::channel_disconnect(credential).await?;
    println!("已断开微信连接。");

    Ok(())
}

/// Prints what a disconnect removes and accepts only an explicit yes.
pub(super) fn confirm_disconnect(
    input: &mut impl std::io::BufRead,
    output: &mut impl std::io::Write,
) -> Result<()> {
    write!(
        output,
        "断开微信连接会删除连接、令牌与来源记录。继续？[y/N] "
    )?;
    output.flush()?;
    let mut answer = String::new();
    input.read_line(&mut answer)?;
    if matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes") {
        return Ok(());
    }
    bail!("已取消断开微信连接。")
}

/// Rejects a channel kind this CLI does not serve.
fn ensure_channel(channel: &str) -> Result<()> {
    channel
        .parse::<ChannelName>()
        .map(|_| ())
        .map_err(|error| anyhow!("{error}"))
}

/// Resolves the target Bot the channel API takes.
///
/// The HTTP surface takes an identifier only, so a name is read first through
/// the command surface's Bot list; only an unanswered name falls back to the
/// identifier form.
async fn resolve_bot(credential: &Credential, bot: &str) -> Result<Id> {
    match client::command_typed::<Vec<BotListEntry>>(credential, CommandCall::BotList).await {
        Ok(entries) => bot_id_by_name_or_id(&entries, bot),
        // A Bot list that cannot be read leaves the identifier form usable.
        Err(error) => bot
            .trim()
            .parse::<Id>()
            .with_context(|| format!("无法读取 Bot 列表：{error}")),
    }
}

/// Reads one Bot name-or-identifier: a name first, then an identifier.
pub(super) fn bot_id_by_name_or_id(entries: &[BotListEntry], value: &str) -> Result<Id> {
    let wanted = value.trim();
    let mut named = entries.iter().filter(|entry| entry.bot.name == wanted);
    match (named.next(), named.next()) {
        (Some(entry), None) => return Ok(entry.bot.id),
        (Some(_), Some(_)) => bail!("有多个 Bot 都叫 {wanted:?}；请改为传入 Bot ID"),
        (None, _) => {}
    }
    wanted
        .parse::<Id>()
        .map_err(|_| anyhow!("没有名为 {wanted:?} 的 Bot；请传入名称或 Bot ID"))
}

/// Returns the QR lifetime the Space names, in seconds, with a one-second floor.
pub(super) fn qr_lifetime(expires_in: i64) -> Duration {
    Duration::from_secs(u64::try_from(expires_in).unwrap_or(0).max(1))
}

/// Prints the sentence a Space that disabled the channel needs.
fn write_availability(response: &ChannelsResponse) {
    if !response.enabled {
        println!("{CHANNEL_LABEL}通道在此 Space 未启用。");
    }
}

/// Returns the label for one channel kind.
fn kind_label(kind: &str) -> String {
    match kind {
        "weixin" | "wechat" => CHANNEL_LABEL.to_owned(),
        other => escape_text(other),
    }
}

/// Returns the Chinese sentence for one connection state.
pub(super) fn status_label(summary: &ChannelSummary) -> String {
    if !summary.connected {
        return "未连接".to_owned();
    }
    match summary.status.as_str() {
        "active" => "已连接".to_owned(),
        // A paused connection is a delivery interruption, not a closed 24-hour
        // window; the window prints on its own line beside it.
        "paused" => "暂时中断".to_owned(),
        "reauth_required" => "需重新扫码".to_owned(),
        "disabled" => "已禁用".to_owned(),
        other => escape_text(other),
    }
}

/// Returns the Chinese sentence for one sync mode.
fn sync_label(mode: &str) -> String {
    match mode {
        "smart" => "智能同步".to_owned(),
        "wechat_only" => "仅微信对话".to_owned(),
        other => escape_text(other),
    }
}

/// Returns the current target Bot's label.
///
/// A connection that follows the Primary Bot says so beside the current Bot,
/// while an explicit target is named alone. A connection with no usable target
/// keeps the dash the status output already used.
pub(super) fn target_label(summary: &ChannelSummary) -> String {
    let name = summary.target_bot_name.as_deref().map(escape_text);
    if summary.target_follows_primary {
        match name {
            Some(name) => format!("主 Bot（{name}）"),
            None => "主 Bot（当前无可用 Bot）".to_owned(),
        }
    } else {
        name.unwrap_or_else(|| "—".to_owned())
    }
}

/// Returns the 24-hour push window's state and the last inbound instant.
fn window_label(summary: &ChannelSummary) -> String {
    if summary.proactive_window_active {
        return "开放".to_owned();
    }
    match summary
        .last_inbound_at
        .and_then(Timestamp::from_microseconds)
    {
        Some(at) => format!("休眠（最后入站 {at}）"),
        None => "休眠（无入站记录）".to_owned(),
    }
}

/// Prints one QR code as two-space modules with explicit black and white.
///
/// The explicit colors keep the code scannable on any terminal theme; a pipe
/// receives no escape sequences at all, and the caller prints the URL beside
/// the code for a terminal that cannot show it.
fn print_qr(text: &str) -> Result<()> {
    if !std::io::stdout().is_terminal() {
        return Ok(());
    }
    let code = QrCode::encode_text(text, QrCodeEcc::Medium)
        .map_err(|error| anyhow!("二维码无法编码：{error}"))?;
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
