//! `neha connect-qr`: connect a phone to this Space by scanning a QR code.
//!
//! The command reads the Space's external HTTPS origin from the deployment
//! config and prints a QR code for it. Without `--watch` the phone's code is
//! approved from another signed-in client (`neha device approve`); with
//! `--watch` this terminal shows each scanned phone and asks before approving.

use std::io::{IsTerminal as _, Write};
use std::time::Duration;

use anyhow::{Context as _, Result, bail};
use qrcodegen::{QrCode, QrCodeEcc};

use crate::host::{self, HostCredential};

/// How often the watching terminal asks whether a phone arrived.
const WATCH_INTERVAL: Duration = Duration::from_secs(2);

/// The options `neha connect-qr` takes.
#[derive(clap::Args)]
pub(super) struct ConnectQr {
    /// Wait for a phone and approve or deny it in this terminal.
    #[arg(long)]
    pub watch: bool,
}

/// Runs `neha connect-qr`.
pub(super) async fn run(command: ConnectQr) -> Result<()> {
    let credential = HostCredential::load()?;
    let config = host::config(&credential.url).await?;
    // A Local Space names its external origin; a Hosted single-Space
    // deployment serves its public origin. Either way the QR must point at the
    // origin the phone can reach.
    let base = config
        .external_origin
        .as_deref()
        .map(str::trim)
        .filter(|origin| !origin.is_empty())
        .map(str::to_owned)
        .or_else(|| {
            (config.connect_enabled == Some(true) && config.root_origin.starts_with("https://"))
                .then(|| config.root_origin.trim_end_matches('/').to_owned())
        });
    let Some(base) = base else {
        bail!(
            "this Space has no address a phone can reach; start a Local Space with \
             `neha serve --domain <host>` or enable Remote Access in the desktop app"
        );
    };
    if !command.watch {
        let url = format!("{}/connect", base.trim_end_matches('/'));
        print_qr(&url)?;
        println!();
        println!("Scan this code with your phone, or open it in the phone's browser:");
        println!("  {url}");
        println!("Then approve the code it shows with `neha device approve <CODE>`.");
        return Ok(());
    }
    let _ = base;
    watch(credential).await
}

/// Shows each scanned phone and asks the terminal to approve it.
async fn watch(credential: HostCredential) -> Result<()> {
    let pair = host::create_connect_pair(&credential).await?;
    print_qr(&pair.connect_url)?;
    println!();
    println!("Scan this code with your phone, or open it there:");
    println!("  {}", pair.connect_url);
    println!("Waiting for a phone... (Ctrl-C to stop)");
    let mut remaining = pair.expires_in;
    loop {
        if remaining == 0 {
            bail!("the QR code expired; run the command again");
        }
        tokio::time::sleep(WATCH_INTERVAL).await;
        remaining = remaining.saturating_sub(WATCH_INTERVAL.as_secs());
        let state = match host::connect_pair_state(&credential, &pair.nonce).await {
            Ok(state) => state,
            Err(error) => {
                eprintln!("the Space could not be reached; retrying: {error}");
                continue;
            }
        };
        match state.state.as_str() {
            "waiting" => {
                let Some(code) = state.code.as_deref() else {
                    continue;
                };
                let client = state.client.as_deref().unwrap_or("a phone");
                println!();
                println!("{client} wants to connect, and shows the code {code}.");
                print!("Approve {client} ({code})? [y/N] ");
                std::io::stdout()
                    .flush()
                    .context("cannot write the prompt")?;
                let mut line = String::new();
                std::io::stdin()
                    .read_line(&mut line)
                    .context("cannot read the answer")?;
                let answer = line.trim();
                if answer.eq_ignore_ascii_case("y") || answer.eq_ignore_ascii_case("yes") {
                    let result = host::approve_device(&credential, code).await?;
                    println!(
                        "Connected {}. The phone is signed in as {}.",
                        client, result.account.display_name
                    );
                } else {
                    host::deny_device(&credential, code).await?;
                    println!("Declined. The phone was not signed in.");
                }
                return Ok(());
            }
            "approved" => {
                println!();
                println!("Connected. The phone is signed in.");
                return Ok(());
            }
            "denied" => {
                println!();
                println!("Declined. The phone was not signed in.");
                return Ok(());
            }
            "expired" => bail!("the QR code expired; run the command again"),
            _ => {}
        }
    }
}

/// Prints one QR code as two-space modules with explicit black and white.
///
/// The explicit colors keep the code scannable on any terminal theme; a
/// terminal that cannot show them still reads the URL printed beside it.
fn print_qr(text: &str) -> Result<()> {
    if !std::io::stdout().is_terminal() {
        return Ok(());
    }
    let code = QrCode::encode_text(text, QrCodeEcc::Medium)
        .map_err(|error| anyhow::anyhow!("the QR code cannot be encoded: {error}"))?;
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
