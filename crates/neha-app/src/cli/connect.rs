//! `neha connect-qr`: connect a phone to this Space by scanning a QR code.
//!
//! The command reads the Space's external HTTPS origin from the deployment
//! config and prints a QR code for it. Without `--watch` the phone's code is
//! approved from another signed-in client (`neha device approve`); with
//! `--watch` this terminal shows each scanned phone and asks before approving.
//!
//! A Space that offers direct pairing adds its one-time direct code to the
//! QR link. A Space with no web address at all prints the direct code alone,
//! as a QR the Neha app scans, and `--watch` then reports when the device
//! paired with it.

use std::fmt::Write as _;
use std::io::{IsTerminal as _, Write};
use std::time::Duration;

use anyhow::{Context as _, Result, bail};
use neha_host_api::routes::{ConnectPairResponse, DirectPairResponse};
use qrcodegen::{QrCode, QrCodeEcc};
use reqwest::StatusCode;

use crate::host::{self, HostCredential};

/// How often the watching terminal asks whether a phone arrived.
const WATCH_INTERVAL: Duration = Duration::from_secs(2);

/// The options `neha connect-qr` takes.
#[derive(clap::Args)]
pub(super) struct ConnectQr {
    /// Wait for the phone: report when a direct code is used, or approve or deny it here.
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
    // A direct Space can pair a signed-in phone with a self-hosted code. An
    // older Space, or one not started with `--direct`, answers unavailable
    // and keeps the older QR flow.
    let direct = direct_pair_code(&credential).await?;
    let Some(base) = base else {
        if let Some(pair) = direct {
            print_direct_code(&pair)?;
            if command.watch {
                let mut out = std::io::stdout().lock();
                return watch_direct(&credential, &pair, WATCH_INTERVAL, &mut out).await;
            }
            return Ok(());
        }
        bail!(
            "this Space has no address a phone can reach; start a Local Space with \
             `neha serve --domain <host>` or enable Remote Access in the desktop app"
        );
    };
    let direct_code = direct.as_ref().map(|pair| pair.code.as_str());
    if !command.watch {
        let url = match direct_code {
            Some(code) => direct_connect_url(&base, code),
            None => format!("{}/connect", base.trim_end_matches('/')),
        };
        print_qr(&url)?;
        println!();
        if direct_code.is_some() {
            println!("Scan this code with your phone, or open it in the phone's browser:");
            println!("  {url}");
        } else {
            println!("Scan this code with your phone, or open it in the phone's browser:");
            println!("  {url}");
            println!("Then approve the code it shows with `neha device approve <CODE>`.");
        }
        return Ok(());
    }
    let mut pair = host::create_connect_pair(&credential).await?;
    if let Some(code) = direct_code {
        pair.connect_url = append_direct_code(&pair.connect_url, code);
    }
    watch(credential, pair).await
}

/// Mints a direct connect code for a phone when this Space offers direct
/// pairing.
///
/// An unavailable endpoint keeps the older QR flow; a session the deployment
/// no longer accepts stays an error.
async fn direct_pair_code(credential: &HostCredential) -> Result<Option<DirectPairResponse>> {
    match host::direct_pair(credential, false).await {
        Ok(pair) if !pair.code.trim().is_empty() => Ok(Some(pair)),
        Ok(_) => Ok(None),
        Err(error) => {
            if error
                .downcast_ref::<host::HostRefusal>()
                .is_some_and(|refusal| refusal.status() == StatusCode::UNAUTHORIZED)
            {
                return Err(error.context(
                    "the saved deployment session is no longer valid; run `neha login` again",
                ));
            }
            Ok(None)
        }
    }
}

/// Returns the `/connect` link a phone scans for one direct connect code.
fn direct_connect_url(base: &str, code: &str) -> String {
    format!("{}/connect#p2p={}", base.trim_end_matches('/'), code)
}

/// Appends one direct connect code to an existing `/connect` link.
fn append_direct_code(connect_url: &str, code: &str) -> String {
    let separator = if !connect_url.contains('#') {
        "#"
    } else if connect_url.ends_with('#') || connect_url.ends_with('&') {
        ""
    } else {
        "&"
    };
    format!("{connect_url}{separator}p2p={code}")
}

/// Prints one direct connect code when the Space has no web address for a QR.
///
/// A terminal shows the code as a compact QR block first, so the Neha app can
/// scan this screen; a pipe receives only the text.
fn print_direct_code(pair: &DirectPairResponse) -> Result<()> {
    let mut out = std::io::stdout().lock();
    let with_qr = out.is_terminal();
    let text = direct_code_text(pair, with_qr)?;
    out.write_all(text.as_bytes())
        .context("cannot write the direct connect code")?;
    out.flush().context("cannot write the direct connect code")
}

/// The text `neha connect-qr` prints for one pure direct code.
///
/// The QR block is a two-space-module rendering of the bare code; the lines
/// below it name the code for a paste and say where it goes.
fn direct_code_text(pair: &DirectPairResponse, with_qr: bool) -> Result<String> {
    let mut out = String::new();
    if with_qr {
        out.push_str(&qr_block(&pair.code)?);
    }
    writeln!(
        out,
        "Direct connect code (expires in {} minutes; works once):",
        pair.expires_in.div_ceil(60).max(1)
    )?;
    writeln!(out, "  {}", pair.code)?;
    writeln!(out)?;
    writeln!(
        out,
        "Scan this code with the Neha app on your phone, or paste it on another computer \
         with `neha login --connect`."
    )?;
    Ok(out)
}

/// Waits for the device that pairs with one pure direct connect code.
///
/// The Space reports `waiting` until a device uses the code, then `paired`;
/// after its lifetime the code is `expired`, and the Space answers 404 once it
/// cleans the code up. The loop follows the browser pairing watch: a lost
/// sign-in or a spent code ends the wait, a transient failure is retried, and
/// the code's own lifetime bounds the deadline so retries never extend it.
async fn watch_direct<W: Write>(
    credential: &HostCredential,
    pair: &DirectPairResponse,
    interval: Duration,
    out: &mut W,
) -> Result<()> {
    writeln!(out, "Waiting for the device... (Ctrl-C to stop)")
        .context("cannot write the waiting notice")?;
    out.flush().context("cannot write the waiting notice")?;
    if pair.pair_id.is_empty() {
        bail!("this Space cannot report when a device connects; pair without `--watch`");
    }
    let deadline = tokio::time::Instant::now() + Duration::from_secs(pair.expires_in);
    loop {
        if tokio::time::Instant::now() >= deadline {
            bail!("the direct connect code expired; run the command again");
        }
        tokio::time::sleep(interval).await;
        if tokio::time::Instant::now() >= deadline {
            bail!("the direct connect code expired; run the command again");
        }
        let state = match host::direct_pair_state(credential, &pair.pair_id).await {
            Ok(state) => state,
            Err(error) => match classify_poll_failure(&error) {
                PollFailure::SignedOut => {
                    return Err(error.context(
                        "the saved deployment session is no longer valid; run `neha login` \
                         again",
                    ));
                }
                PollFailure::PairExpired => {
                    return Err(
                        error.context("the direct connect code expired; run the command again")
                    );
                }
                PollFailure::Transient => {
                    eprintln!("the Space could not be reached; retrying: {error}");
                    continue;
                }
                PollFailure::Refused => return Err(error),
            },
        };
        match state.state.as_str() {
            "paired" => {
                writeln!(out).context("cannot write the connected notice")?;
                writeln!(out, "Connected.").context("cannot write the connected notice")?;
                return Ok(());
            }
            "expired" => bail!("the direct connect code expired; run the command again"),
            _ => {}
        }
    }
}

/// Shows each scanned phone and asks the terminal to approve it.
async fn watch(credential: HostCredential, pair: ConnectPairResponse) -> Result<()> {
    print_qr(&pair.connect_url)?;
    println!();
    println!("Scan this code with your phone, or open it there:");
    println!("  {}", pair.connect_url);
    println!("Waiting for a phone... (Ctrl-C to stop)");
    // A monotonic deadline keeps retries from extending the pairing's own
    // lifetime.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(pair.expires_in);
    loop {
        if tokio::time::Instant::now() >= deadline {
            bail!("the QR code expired; run the command again");
        }
        tokio::time::sleep(WATCH_INTERVAL).await;
        if tokio::time::Instant::now() >= deadline {
            bail!("the QR code expired; run the command again");
        }
        let state = match host::connect_pair_state(&credential, &pair.nonce).await {
            Ok(state) => state,
            Err(error) => match classify_poll_failure(&error) {
                PollFailure::SignedOut => {
                    return Err(error.context(
                        "the saved deployment session is no longer valid; run `neha login` \
                             again",
                    ));
                }
                PollFailure::PairExpired => {
                    return Err(error.context("the pairing expired; run the command again"));
                }
                PollFailure::Transient => {
                    eprintln!("the Space could not be reached; retrying: {error}");
                    continue;
                }
                PollFailure::Refused => return Err(error),
            },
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

/// What one failed pairing poll means for a watching terminal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PollFailure {
    /// The saved sign-in is no longer accepted; stop at once.
    SignedOut,
    /// The pairing nonce is unknown or expired; stop at once.
    PairExpired,
    /// Another refusal that retrying cannot clear.
    Refused,
    /// The network or the deployment may recover.
    Transient,
}

/// Classifies one failed poll so only a transient failure is retried.
fn classify_poll_failure(error: &anyhow::Error) -> PollFailure {
    if let Some(refusal) = error.downcast_ref::<host::HostRefusal>() {
        return match refusal.status() {
            StatusCode::UNAUTHORIZED => PollFailure::SignedOut,
            StatusCode::NOT_FOUND => PollFailure::PairExpired,
            status if status.is_server_error() => PollFailure::Transient,
            _ => PollFailure::Refused,
        };
    }
    // A transport failure may recover. A malformed answer (a decode or body
    // shape error) and every other protocol failure will not.
    let transport = error.chain().any(|cause| {
        cause
            .downcast_ref::<reqwest::Error>()
            .is_some_and(|error| !error.is_decode() && !error.is_builder())
    });
    if transport {
        PollFailure::Transient
    } else {
        PollFailure::Refused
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
    print!("{}", qr_block(text)?);
    Ok(())
}

/// Renders one QR code as two-space modules with explicit black and white.
fn qr_block(text: &str) -> Result<String> {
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
    Ok(out)
}

#[cfg(test)]
mod tests {
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    };
    use std::time::Duration;

    use super::{
        PollFailure, append_direct_code, classify_poll_failure, direct_code_text,
        direct_connect_url, direct_pair_code, qr_block, watch_direct,
    };
    use crate::host::{HostCredential, HostCredentialKind, HostRefusal};
    use axum::{extract::State, http::HeaderMap, routing::get};
    use neha_host_api::routes::DirectPairResponse;
    use reqwest::StatusCode;
    use serde_json::{Value, json};

    fn refusal(status: StatusCode) -> anyhow::Error {
        anyhow::Error::new(HostRefusal::for_test(status))
    }

    fn credential(url: &str) -> HostCredential {
        HostCredential {
            version: 1,
            kind: HostCredentialKind::Host,
            url: url.to_owned(),
            token: "session-token".to_owned(),
            account: neha_host_api::HostAccount {
                id: neha::id::Id::new(),
                email: None,
                username: None,
                email_verified: false,
                display_name: "Ada".to_owned(),
                is_operator: false,
                space_quota: 0,
                status: "active".to_owned(),
                created_at: 0,
            },
            space_id: None,
            direct: None,
            spaces: Vec::new(),
        }
    }

    fn direct_pair(pair_id: &str, expires_in: u64) -> DirectPairResponse {
        DirectPairResponse {
            code: "neha-connect/1:abc-def_ghi".to_owned(),
            expires_in,
            pair_id: pair_id.to_owned(),
        }
    }

    /// A Space that answers the direct pairing poll from a script, one answer
    /// per request, and remembers each request's pair id and bearer token.
    #[derive(Clone)]
    struct ScriptedSpace {
        script: Arc<Vec<(StatusCode, Value)>>,
        hits: Arc<AtomicUsize>,
        seen: Arc<Mutex<Vec<String>>>,
    }

    async fn pair_state(
        State(space): State<ScriptedSpace>,
        axum::extract::Path(id): axum::extract::Path<String>,
        headers: HeaderMap,
    ) -> (StatusCode, axum::Json<Value>) {
        let index = space.hits.fetch_add(1, Ordering::SeqCst);
        let bearer = headers
            .get(axum::http::header::AUTHORIZATION)
            .and_then(|value| value.to_str().ok())
            .unwrap_or("");
        space.seen.lock().unwrap().push(format!("{id} {bearer}"));
        let (status, body) = space.script.get(index).cloned().unwrap_or_else(|| {
            (
                StatusCode::NOT_FOUND,
                json!({"code": "not_found", "message": "no such pair"}),
            )
        });
        (status, axum::Json(body))
    }

    async fn scripted_space(
        script: Vec<(StatusCode, Value)>,
    ) -> (HostCredential, ScriptedSpace, tokio::task::JoinHandle<()>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("a listener");
        let base = format!("http://{}", listener.local_addr().expect("an address"));
        let space = ScriptedSpace {
            script: Arc::new(script),
            hits: Arc::new(AtomicUsize::new(0)),
            seen: Arc::new(Mutex::new(Vec::new())),
        };
        let app = axum::Router::new()
            .route("/api/host/direct/pair/{id}", get(pair_state))
            .with_state(space.clone());
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        (credential(&base), space, server)
    }

    fn waiting() -> (StatusCode, Value) {
        (
            StatusCode::OK,
            json!({"state": "waiting", "expires_in": 500}),
        )
    }

    fn paired() -> (StatusCode, Value) {
        (
            StatusCode::OK,
            json!({"state": "paired", "expires_in": 500}),
        )
    }

    #[test]
    fn a_direct_code_prints_its_qr_above_the_exact_copy() {
        let pair = direct_pair("pair-1", 600);
        let qr = qr_block(&pair.code).unwrap();
        let terminal = direct_code_text(&pair, true).unwrap();
        assert!(terminal.starts_with(&qr), "{terminal}");
        assert!(
            terminal.contains(
                "Direct connect code (expires in 10 minutes; works once):\n  neha-connect/1:abc-def_ghi\n\n"
            ),
            "{terminal}"
        );
        assert!(
            terminal.ends_with(
                "Scan this code with the Neha app on your phone, or paste it on another computer \
                 with `neha login --connect`.\n"
            ),
            "{terminal}"
        );
        // A pipe receives the same words without the QR or its colors.
        let piped = direct_code_text(&pair, false).unwrap();
        assert!(!piped.contains('\x1b'), "{piped}");
        assert_eq!(piped, terminal[qr.len()..]);
        // A shorter lifetime still names at least one minute.
        assert!(
            direct_code_text(&direct_pair("pair-1", 1), false)
                .unwrap()
                .contains("expires in 1 minute")
        );
    }

    #[tokio::test]
    async fn a_direct_watch_reports_the_connected_device() {
        let (credential, space, server) =
            scripted_space(vec![waiting(), waiting(), paired()]).await;
        let mut out = Vec::new();
        watch_direct(
            &credential,
            &direct_pair("pair-7", 600),
            Duration::from_millis(1),
            &mut out,
        )
        .await
        .unwrap();
        let out = String::from_utf8(out).unwrap();
        assert!(
            out.starts_with("Waiting for the device... (Ctrl-C to stop)\n"),
            "{out}"
        );
        assert!(out.ends_with("\nConnected.\n"), "{out}");
        let seen = space.seen.lock().unwrap().clone();
        assert_eq!(seen, vec!["pair-7 Bearer session-token".to_owned(); 3]);
        server.abort();
    }

    #[tokio::test]
    async fn a_direct_watch_ends_when_the_code_expires_or_the_space_forgets_it() {
        let (credential, _, server) = scripted_space(vec![(
            StatusCode::OK,
            json!({"state": "expired", "expires_in": 0}),
        )])
        .await;
        let error = watch_direct(
            &credential,
            &direct_pair("pair-8", 600),
            Duration::from_millis(1),
            &mut Vec::new(),
        )
        .await
        .expect_err("an expired code ends the watch");
        assert!(
            format!("{error:#}").contains("the direct connect code expired"),
            "{error:#}"
        );
        server.abort();

        // A code the Space already cleaned up answers 404, like a spent nonce.
        let (credential, _, server) = scripted_space(Vec::new()).await;
        let error = watch_direct(
            &credential,
            &direct_pair("pair-9", 600),
            Duration::from_millis(1),
            &mut Vec::new(),
        )
        .await
        .expect_err("a forgotten code ends the watch");
        assert!(
            format!("{error:#}").contains("the direct connect code expired"),
            "{error:#}"
        );
        server.abort();
    }

    #[tokio::test]
    async fn a_direct_watch_stops_at_the_code_deadline_without_asking() {
        let (credential, space, server) = scripted_space(vec![paired()]).await;
        let error = watch_direct(
            &credential,
            &direct_pair("pair-10", 0),
            Duration::from_millis(1),
            &mut Vec::new(),
        )
        .await
        .expect_err("a spent lifetime ends the watch at once");
        assert!(
            format!("{error:#}").contains("the direct connect code expired"),
            "{error:#}"
        );
        assert_eq!(space.hits.load(Ordering::SeqCst), 0);
        server.abort();
    }

    #[tokio::test]
    async fn a_direct_watch_without_a_status_handle_says_so() {
        let (credential, space, server) = scripted_space(vec![paired()]).await;
        let mut out = Vec::new();
        let error = watch_direct(
            &credential,
            &direct_pair("", 600),
            Duration::from_millis(1),
            &mut out,
        )
        .await
        .expect_err("an older Space cannot be watched");
        assert!(
            format!("{error:#}").contains("cannot report when a device connects"),
            "{error:#}"
        );
        assert_eq!(space.hits.load(Ordering::SeqCst), 0);
        assert!(
            String::from_utf8(out)
                .unwrap()
                .starts_with("Waiting for the device")
        );
        server.abort();
    }

    #[tokio::test]
    async fn a_direct_watch_stops_on_a_lost_sign_in() {
        let (credential, space, server) = scripted_space(vec![(
            StatusCode::UNAUTHORIZED,
            json!({"code": "unauthorized", "message": "sign in again"}),
        )])
        .await;
        let error = watch_direct(
            &credential,
            &direct_pair("pair-11", 600),
            Duration::from_millis(1),
            &mut Vec::new(),
        )
        .await
        .expect_err("a lost sign-in ends the watch");
        assert!(
            format!("{error:#}").contains("run `neha login` again"),
            "{error:#}"
        );
        assert_eq!(space.hits.load(Ordering::SeqCst), 1);
        server.abort();
    }

    #[test]
    fn a_direct_code_rides_the_connect_link_fragment() {
        let code = "neha-connect/1:abc-def_ghi";
        let link = direct_connect_url("https://space.example.com/", code);
        assert_eq!(
            link,
            format!("https://space.example.com/connect#p2p={code}")
        );
        assert_eq!(
            crate::direct::extract_connect_code(&link).as_deref(),
            Some(code)
        );

        let watched = append_direct_code("https://space.example.com/connect?pair=nonce", code);
        assert_eq!(
            watched,
            format!("https://space.example.com/connect?pair=nonce#p2p={code}")
        );
        assert_eq!(
            crate::direct::extract_connect_code(&watched).as_deref(),
            Some(code)
        );
        assert_eq!(
            append_direct_code("https://space.example.com/connect#p2p=old", code),
            format!("https://space.example.com/connect#p2p=old&p2p={code}")
        );
        assert_eq!(
            append_direct_code("https://space.example.com/connect#", code),
            format!("https://space.example.com/connect#p2p={code}")
        );
    }

    #[tokio::test]
    async fn a_space_without_direct_access_keeps_the_older_connect_flow() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("a listener");
        let base = format!("http://{}", listener.local_addr().expect("an address"));
        let app = axum::Router::new().route(
            "/api/host/direct/pair",
            axum::routing::post(|| async {
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    axum::Json(serde_json::json!({
                        "code": "internal",
                        "message": "the Space could not be opened",
                    })),
                )
            }),
        );
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        assert!(
            direct_pair_code(&credential(&base))
                .await
                .expect("an unavailable endpoint is not a failure")
                .is_none()
        );
        server.abort();
    }

    #[test]
    fn a_watch_stops_on_a_refused_sign_in_or_a_spent_pairing() {
        assert_eq!(
            classify_poll_failure(&refusal(StatusCode::UNAUTHORIZED)),
            PollFailure::SignedOut
        );
        assert_eq!(
            classify_poll_failure(&refusal(StatusCode::NOT_FOUND)),
            PollFailure::PairExpired
        );
    }

    #[test]
    fn a_watch_retries_a_server_error_but_not_another_refusal() {
        assert_eq!(
            classify_poll_failure(&refusal(StatusCode::BAD_GATEWAY)),
            PollFailure::Transient
        );
        assert_eq!(
            classify_poll_failure(&refusal(StatusCode::SERVICE_UNAVAILABLE)),
            PollFailure::Transient
        );
        assert_eq!(
            classify_poll_failure(&refusal(StatusCode::FORBIDDEN)),
            PollFailure::Refused
        );
        assert_eq!(
            classify_poll_failure(&refusal(StatusCode::TOO_MANY_REQUESTS)),
            PollFailure::Refused
        );
    }

    #[test]
    fn a_watch_does_not_retry_a_malformed_answer() {
        let malformed = serde_json::from_str::<serde_json::Value>("{").expect_err("malformed JSON");
        let error =
            anyhow::Error::new(malformed).context("the deployment did not answer with JSON");
        assert_eq!(classify_poll_failure(&error), PollFailure::Refused);
    }

    #[tokio::test]
    async fn a_watch_retries_a_transport_failure() {
        let error = reqwest::Client::new()
            .get("http://127.0.0.1:0/")
            .send()
            .await
            .expect_err("port zero cannot be connected");
        let error = anyhow::Error::new(error).context("the deployment could not be reached");
        assert_eq!(classify_poll_failure(&error), PollFailure::Transient);
    }

    #[tokio::test]
    async fn a_watch_does_not_retry_a_malformed_success_answer() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("a listener");
        let address = listener.local_addr().expect("an address");
        let server = tokio::spawn(async move {
            let app = axum::Router::new().route("/", axum::routing::get(|| async { "not json" }));
            let _ = axum::serve(listener, app).await;
        });
        let error = reqwest::Client::new()
            .get(format!("http://{address}/"))
            .send()
            .await
            .expect("a response")
            .json::<serde_json::Value>()
            .await
            .expect_err("the body is not JSON");
        server.abort();
        let error = anyhow::Error::new(error).context("the deployment did not answer with JSON");
        assert_eq!(classify_poll_failure(&error), PollFailure::Refused);
    }
}
