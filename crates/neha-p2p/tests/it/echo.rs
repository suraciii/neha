//! Three-ALPN echo tests: pair frames, HTTP peer transport, computer
//! admission, kick and pair rejection paths, the pairing window's concurrency
//! limit, frame deadline and connection release, and per-ALPN routers.

use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};
use std::time::Duration;

use anyhow::{Context as _, Result};
use axum::{Router, extract::Extension, routing::get};
use neha_p2p::{
    ALPN_COMPUTER, ALPN_HTTP, ALPN_PAIR, AdmissionGate, EndpointOptions, P2pClient, P2pServer,
    PairHandler, PeerTransport, pair_handler,
    server::{MAX_PAIR_CONCURRENT, PairOptions},
};
use tokio::{
    io::{AsyncReadExt as _, AsyncWriteExt as _},
    sync::oneshot,
    time::{Instant, timeout},
};

use crate::support::{expect_closed, expect_refused, hex, identity, wait_until};

const PAIR_FRAME_LIMIT: usize = 16 * 1024;

fn app() -> Router {
    Router::new().route("/hello", get(hello))
}

async fn hello(Extension(peer): Extension<PeerTransport>) -> String {
    format!("hello {}", hex(&peer.endpoint_id))
}

fn ack_handler() -> PairHandler {
    pair_handler(|_peer, frame| async move {
        if frame == b"reject" {
            return Err("rejected by the test handler".to_string());
        }
        if frame == b"oversize" {
            return Ok(vec![b'x'; PAIR_FRAME_LIMIT + 1]);
        }
        Ok(format!("pair-ack:{}", frame.len()).into_bytes())
    })
}

fn loopback_options() -> EndpointOptions {
    EndpointOptions {
        loopback_only: true,
        bind_port: None,
        ..EndpointOptions::default()
    }
}

async fn get_hello(
    client: &P2pClient,
    addr: &neha_p2p::EndpointAddr,
    alpn: &[u8],
) -> Result<String> {
    let (send, recv) = client.open_bi(addr.clone(), alpn).await?;
    let mut stream = neha_p2p::bridge::BiStream::new(send, recv);
    stream
        .write_all(b"GET /hello HTTP/1.1\r\nHost: test\r\nConnection: close\r\n\r\n")
        .await?;
    let mut response = Vec::new();
    stream.read_to_end(&mut response).await?;
    Ok(String::from_utf8_lossy(&response).into_owned())
}

/// Sends one `neha-pair/1` frame on a fresh pairing stream and returns the
/// handler's response.
async fn pair_roundtrip(
    client: &P2pClient,
    addr: &neha_p2p::EndpointAddr,
    message: &[u8],
) -> Result<Vec<u8>> {
    let (mut send, mut recv) = client.open_bi(addr.clone(), ALPN_PAIR).await?;
    send.write_all(message).await?;
    send.finish()?;
    Ok(recv.read_to_end(1024).await?)
}

#[tokio::test(flavor = "multi_thread")]
async fn three_alpns_peer_transport_kick_and_dynamic_admission() -> Result<()> {
    let server_identity = identity(7);
    let open = Arc::new(AtomicBool::new(true));
    let computer_open = Arc::new(AtomicBool::new(false));
    let gate_open = Arc::clone(&open);
    let gate_computer = Arc::clone(&computer_open);
    let admission = AdmissionGate::new(move |alpn, _peer| {
        if !gate_open.load(Ordering::Acquire) {
            return false;
        }
        if alpn == ALPN_COMPUTER {
            gate_computer.load(Ordering::Acquire)
        } else {
            true
        }
    });
    let options = loopback_options();
    let server = P2pServer::start(
        &server_identity,
        options.clone(),
        app(),
        admission,
        Some(ack_handler()),
    )
    .await?;
    assert_eq!(server.id(), server_identity.endpoint_id());
    assert!(server.pair_available());

    let client_identity = identity(8);
    let client = P2pClient::start(&client_identity, options).await?;
    let addr = server.addr();

    // neha-http/1 serves the router and injects the raw peer key. Its
    // connection outlives the response, so revocation is exercised here: the
    // server releases a served pairing connection itself (see
    // `a_served_pair_connection_is_released_after_the_grace_period`).
    let response = get_hello(&client, &addr, ALPN_HTTP).await?;
    assert!(response.starts_with("HTTP/1.1 200"), "{response}");
    assert!(
        response.contains(&format!("hello {}", hex(&client_identity.public_bytes()))),
        "PeerTransport extension missing from HTTP ALPN: {response}"
    );
    let http_conn = client.dial(addr.clone(), ALPN_HTTP).await?;
    wait_until(Duration::from_secs(5), || {
        server.registry().active_for(client.id()) == 1
    })
    .await
    .context("the HTTP connection was not registered")?;

    // Revocation closes the peer's active connection with code 403.
    assert_eq!(server.kick(client.id()), 1);
    expect_closed(&http_conn, 403).await?;
    wait_until(Duration::from_secs(5), || {
        server.registry().active_for(client.id()) == 0
    })
    .await
    .context("the kicked connection stayed registered")?;

    // neha-pair/1: one bounded request frame, answered by the handler.
    let pair_conn = client.dial(addr.clone(), ALPN_PAIR).await?;
    assert_eq!(pair_conn.alpn(), ALPN_PAIR);
    let (mut send, mut recv) = pair_conn.open_bi().await?;
    send.write_all(b"hello-pair").await?;
    send.finish()?;
    assert_eq!(recv.read_to_end(1024).await?, b"pair-ack:10");
    pair_conn.close(0u32.into(), b"done");

    // neha-computer/1 goes through the same router, but the admission closure
    // sees its ALPN and keeps it closed until the computer gate opens.
    if let Ok(conn) = timeout(
        Duration::from_secs(5),
        client.dial(addr.clone(), ALPN_COMPUTER),
    )
    .await
    .context("computer ALPN dial timed out")?
    {
        expect_closed(&conn, 403).await?;
    }
    computer_open.store(true, Ordering::Release);
    let response = get_hello(&client, &addr, ALPN_COMPUTER).await?;
    assert!(response.starts_with("HTTP/1.1 200"), "{response}");
    assert!(
        response.contains(&format!("hello {}", hex(&client_identity.public_bytes()))),
        "PeerTransport extension missing from computer ALPN: {response}"
    );

    // Closing the whole gate rejects new pair connections with 403; reopening
    // admits them again.
    open.store(false, Ordering::Release);
    if let Ok(conn) = timeout(Duration::from_secs(5), client.dial(addr.clone(), ALPN_PAIR))
        .await
        .context("pair ALPN dial timed out")?
    {
        expect_closed(&conn, 403).await?;
    }
    open.store(true, Ordering::Release);
    // `open_bi` evicts a cached connection that the server just rejected and
    // dials once more, so reopening the gate is enough to succeed.
    assert_eq!(
        pair_roundtrip(&client, &addr, b"again").await?,
        b"pair-ack:5"
    );

    client.close().await;
    server.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn pair_handler_rejections_and_a_disabled_pairer_close_with_403() -> Result<()> {
    let options = loopback_options();
    let server = P2pServer::start(
        &identity(11),
        options.clone(),
        app(),
        AdmissionGate::allow_all(),
        Some(ack_handler()),
    )
    .await?;
    let client = P2pClient::start(&identity(12), options.clone()).await?;
    let addr = server.addr();

    // Handler returns Err: the server closes with 403.
    let conn = client.dial(addr.clone(), ALPN_PAIR).await?;
    let (mut send, _recv) = conn.open_bi().await?;
    send.write_all(b"reject").await?;
    send.finish()?;
    expect_closed(&conn, 403).await?;

    // Handler returns a response larger than the 16 KiB frame limit: 403.
    let conn = client.dial(addr.clone(), ALPN_PAIR).await?;
    let (mut send, _recv) = conn.open_bi().await?;
    send.write_all(b"oversize").await?;
    send.finish()?;
    expect_closed(&conn, 403).await?;

    // The accepted path still works after the rejections.
    let conn = client.dial(addr.clone(), ALPN_PAIR).await?;
    let (mut send, mut recv) = conn.open_bi().await?;
    send.write_all(b"ok").await?;
    send.finish()?;
    assert_eq!(recv.read_to_end(1024).await?, b"pair-ack:2");
    conn.close(0u32.into(), b"done");
    client.close().await;
    server.shutdown().await?;

    // Without a pair handler, neha-pair/1 is rejected immediately.
    let server = P2pServer::start(
        &identity(13),
        options.clone(),
        app(),
        AdmissionGate::allow_all(),
        None,
    )
    .await?;
    assert!(!server.pair_available());
    let client = P2pClient::start(&identity(14), options).await?;
    let addr = server.addr();
    match timeout(Duration::from_secs(5), client.dial(addr, ALPN_PAIR)).await {
        Ok(Ok(conn)) => {
            expect_closed(&conn, 403).await?;
        }
        Ok(Err(_)) => {}
        Err(error) => return Err(error).context("pairing without a handler hangs"),
    }
    wait_until(Duration::from_secs(5), || {
        server.registry().active_for(client.id()) == 0
    })
    .await?;
    client.close().await;
    server.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn the_pair_connection_over_the_concurrency_limit_is_refused_with_429() -> Result<()> {
    let options = loopback_options();
    let server = P2pServer::start(
        &identity(21),
        options.clone(),
        app(),
        AdmissionGate::allow_all(),
        Some(ack_handler()),
    )
    .await?;
    let client = P2pClient::start(&identity(22), options).await?;
    let addr = server.addr();

    // Pairing connections that never open a stream hold every slot until
    // their frame deadline.
    let mut idle = Vec::with_capacity(MAX_PAIR_CONCURRENT);
    for _ in 0..MAX_PAIR_CONCURRENT {
        idle.push(client.endpoint().connect(addr.clone(), ALPN_PAIR).await?);
    }
    wait_until(Duration::from_secs(5), || {
        server.pair_in_flight() == MAX_PAIR_CONCURRENT
    })
    .await
    .context("the idle pairing connections were not all accepted")?;

    // The next one is refused at once instead of queueing behind them.
    expect_refused(
        client.endpoint().connect(addr.clone(), ALPN_PAIR).await,
        429,
    )
    .await?;

    // A slot frees as soon as a pairing connection ends, and pairing
    // works again.
    drop(idle);
    wait_until(Duration::from_secs(5), || server.pair_in_flight() == 0).await?;
    assert_eq!(
        pair_roundtrip(&client, &addr, b"after").await?,
        b"pair-ack:5"
    );

    client.close().await;
    server.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_served_pair_connection_is_released_after_the_grace_period() -> Result<()> {
    let options = loopback_options();
    let (handler_done_tx, handler_done_rx) = oneshot::channel::<Instant>();
    let handler_done_tx = Arc::new(Mutex::new(Some(handler_done_tx)));
    let handler = pair_handler(move |_peer, frame| {
        let handler_done_tx = Arc::clone(&handler_done_tx);
        async move {
            let reply = format!("pair-ack:{}", frame.len()).into_bytes();
            if let Some(tx) = handler_done_tx.lock().unwrap().take() {
                let _ = tx.send(Instant::now());
            }
            Ok(reply)
        }
    });
    let close_grace = Duration::from_millis(200);
    let server = P2pServer::start_with_pair_options(
        &identity(31),
        options.clone(),
        app(),
        AdmissionGate::allow_all(),
        Some(handler),
        PairOptions {
            close_grace,
            ..PairOptions::default()
        },
    )
    .await?;
    let client = P2pClient::start(&identity(32), options).await?;
    let conn = client.dial(server.addr(), ALPN_PAIR).await?;
    let (mut send, mut recv) = conn.open_bi().await?;
    send.write_all(b"keep-open").await?;
    send.finish()?;
    assert_eq!(recv.read_to_end(1024).await?, b"pair-ack:9");

    // The client keeps its side open. The server must keep the connection alive
    // for at least the grace period (so a slow peer can still collect its
    // response) and then close it well before the 30s transport idle timeout.
    let close = timeout(close_grace + Duration::from_secs(5), conn.closed())
        .await
        .context("the server kept the served pairing connection open")?;
    let handler_done_at = handler_done_rx
        .await
        .context("pair handler did not report completion")?;
    let elapsed = handler_done_at.elapsed();
    assert!(
        elapsed >= close_grace,
        "the server closed the pairing connection before the grace period ({elapsed:?} < {close_grace:?})"
    );
    let close = crate::support::expect_application_close(close, 0)?;
    assert_eq!(close.reason.as_ref(), b"pair complete");
    wait_until(Duration::from_secs(5), || {
        server.registry().active_for(client.id()) == 0
    })
    .await
    .context("the released pairing connection stayed registered")?;

    client.close().await;
    server.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn start_routed_serves_each_http_alpn_from_its_own_router() -> Result<()> {
    let options = loopback_options();
    let server = P2pServer::start_routed(
        &identity(41),
        options.clone(),
        Router::new().route("/hello", get(|| async { "http-router" })),
        Router::new().route("/hello", get(|| async { "computer-router" })),
        AdmissionGate::allow_all(),
        None,
    )
    .await?;
    let client = P2pClient::start(&identity(42), options).await?;
    let addr = server.addr();
    assert!(
        get_hello(&client, &addr, ALPN_HTTP)
            .await?
            .ends_with("http-router")
    );
    assert!(
        get_hello(&client, &addr, ALPN_COMPUTER)
            .await?
            .ends_with("computer-router")
    );
    // A route only the HTTP router knows stays unknown to computer peers.
    let (send, recv) = client.open_bi(addr.clone(), ALPN_COMPUTER).await?;
    let mut stream = neha_p2p::bridge::BiStream::new(send, recv);
    stream
        .write_all(b"GET /only-http HTTP/1.1\r\nHost: test\r\nConnection: close\r\n\r\n")
        .await?;
    let mut response = Vec::new();
    stream.read_to_end(&mut response).await?;
    let response = String::from_utf8_lossy(&response);
    assert!(response.starts_with("HTTP/1.1 404"), "{response}");

    client.close().await;
    server.shutdown().await?;
    Ok(())
}
