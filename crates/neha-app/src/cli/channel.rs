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
use neha::time::Timestamp;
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

/// How long `connect` waits for the phone before it gives up.
const AUTH_TIMEOUT: Duration = Duration::from_secs(5 * 60);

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
        /// The channel to describe; defaults to wechat.
        #[arg(default_value = "wechat")]
        channel: String,
    },
    /// Change the Bot a connected channel posts to without scanning again.
    Target {
        /// The channel to change; only wechat is available now.
        channel: String,
        /// The new target Bot, as an identifier or name.
        bot: String,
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
        /// The channel to disconnect; defaults to wechat.
        #[arg(default_value = "wechat")]
        channel: String,
    },
}

/// Runs `neha channel`.
pub(super) async fn run(command: ChannelCommand) -> Result<()> {
    let credential = Credential::load()?;
    match command {
        ChannelCommand::List { json } => list(&credential, json).await,
        ChannelCommand::Connect { bot, .. } => connect(&credential, bot).await,
        ChannelCommand::Status { channel } => status(&credential, &channel).await,
        ChannelCommand::Target { channel, bot } => target(&credential, &channel, &bot).await,
        ChannelCommand::Set { channel, sync } => set(&credential, &channel, &sync).await,
        ChannelCommand::Disconnect { channel } => disconnect(&credential, &channel).await,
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
        println!("{NOT_CONNECTED}");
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
async fn status(credential: &Credential, channel: &str) -> Result<()> {
    ensure_channel(channel)?;
    let response = client::channels(credential).await?;
    write_availability(&response);
    let Some(summary) = response
        .channels
        .iter()
        .find(|summary| matches!(summary.kind.as_str(), "weixin" | "wechat"))
    else {
        println!("{NOT_CONNECTED}");
        return Ok(());
    };
    println!("{}：{}", kind_label(&summary.kind), status_label(summary));
    println!("  目标 Bot：{}", target_label(summary));
    println!("  同步模式：{}", sync_label(&summary.sync_mode));
    println!("  24h 窗口：{}", window_label(summary));
    if let Some(error) = &summary.last_error {
        println!("  最近错误：{}", escape_text(error));
    }

    Ok(())
}

/// Binds one channel by showing its QR login and waiting for the phone.
async fn connect(credential: &Credential, bot: Option<String>) -> Result<()> {
    println!("连接微信（ClawBot）前请确认：");
    println!("  - 微信版本为 8.0.70 或更高，并已在微信中开启 ClawBot");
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
    let deadline = tokio::time::Instant::now() + AUTH_TIMEOUT;
    // The login state whose sentence was already printed, so a repeated poll
    // does not flood the terminal.
    let mut shown = "wait";
    loop {
        tokio::time::sleep(AUTH_POLL_INTERVAL).await;
        if tokio::time::Instant::now() >= deadline {
            bail!("等待扫码超时（5 分钟）；请重新运行 `neha channel connect wechat`");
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
async fn target(credential: &Credential, channel: &str, bot: &str) -> Result<()> {
    ensure_channel(channel)?;
    let bot = resolve_bot(credential, bot).await?;
    let summary = client::channel_patch(credential, Some(bot), None).await?;
    let shown = summary
        .target_bot_name
        .as_deref()
        .map(escape_text)
        .unwrap_or_else(|| bot.to_string());
    println!("目标 Bot 已切换为 {shown}。");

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
    let summary = client::channel_patch(credential, None, Some(mode)).await?;
    println!("同步模式已改为{}。", sync_label(&summary.sync_mode));

    Ok(())
}

/// Disconnects the channel and forgets its credentials.
async fn disconnect(credential: &Credential, channel: &str) -> Result<()> {
    ensure_channel(channel)?;
    // Disconnecting a User who has no binding already succeeded.
    client::channel_disconnect(credential).await?;
    println!("已断开微信连接。");

    Ok(())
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
/// The HTTP surface takes an identifier only, so a name is resolved through
/// the command surface's Bot list, the same id-or-name rule other commands
/// use.
async fn resolve_bot(credential: &Credential, bot: &str) -> Result<Id> {
    if let Ok(id) = bot.trim().parse::<Id>() {
        return Ok(id);
    }
    let named = [bot.to_owned()];
    let (_, bots) = super::chats::resolve_group_members(credential, &[], &named)
        .await
        .with_context(|| format!("无法把 {bot:?} 解析为 Bot；请改为传入 Bot ID"))?;
    bots.first()
        .copied()
        .context("Space 没有返回目标 Bot；请改为传入 Bot ID")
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
fn status_label(summary: &ChannelSummary) -> String {
    if !summary.connected {
        return "未连接".to_owned();
    }
    match summary.status.as_str() {
        "active" => "已连接".to_owned(),
        "paused" => "主动推送休眠".to_owned(),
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

/// Returns the target Bot's name, or a dash when the connection names none.
fn target_label(summary: &ChannelSummary) -> String {
    summary
        .target_bot_name
        .as_deref()
        .map(escape_text)
        .unwrap_or_else(|| "—".to_owned())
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
