//! Three-ALPN echo tests: pair frames, HTTP peer transport, computer
//! admission, kick and pair rejection paths.

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::Duration;

use anyhow::{Context as _, Result};
use axum::{Router, extract::Extension, routing::get};
use neha_p2p::{
    ALPN_COMPUTER, ALPN_HTTP, ALPN_PAIR, AdmissionGate, EndpointOptions, P2pClient, P2pServer,
    PairHandler, PeerTransport, pair_handler,
};
use tokio::{
    io::{AsyncReadExt as _, AsyncWriteExt as _},
    time::timeout,
};

use crate::support::{expect_closed_403, hex, identity, wait_until};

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

    // neha-pair/1: one bounded request frame, answered by the handler.
    let pair_conn = client.dial(addr.clone(), ALPN_PAIR).await?;
    assert_eq!(pair_conn.alpn(), ALPN_PAIR);
    let (mut send, mut recv) = pair_conn.open_bi().await?;
    send.write_all(b"hello-pair").await?;
    send.finish()?;
    assert_eq!(recv.read_to_end(1024).await?, b"pair-ack:10");
    wait_until(Duration::from_secs(5), || {
        server.registry().active_for(client.id()) >= 1
    })
    .await
    .context("the pair connection was not registered")?;

    // Revocation closes the peer's active connection with code 403.
    assert_eq!(server.kick(client.id()), 1);
    expect_closed_403(&pair_conn).await?;
    wait_until(Duration::from_secs(5), || {
        server.registry().active_for(client.id()) == 0
    })
    .await
    .context("the kicked connection stayed registered")?;

    // neha-computer/1 goes through the same router, but the admission closure
    // sees its ALPN and keeps it closed until the computer gate opens.
    if let Ok(conn) = timeout(
        Duration::from_secs(5),
        client.dial(addr.clone(), ALPN_COMPUTER),
    )
    .await?
    {
        expect_closed_403(&conn).await?;
    }
    computer_open.store(true, Ordering::Release);
    let response = get_hello(&client, &addr, ALPN_COMPUTER).await?;
    assert!(response.starts_with("HTTP/1.1 200"), "{response}");
    assert!(
        response.contains(&format!("hello {}", hex(&client_identity.public_bytes()))),
        "PeerTransport extension missing from computer ALPN: {response}"
    );

    // neha-http/1 serves the same router and injects the raw peer key.
    let response = get_hello(&client, &addr, ALPN_HTTP).await?;
    assert!(response.starts_with("HTTP/1.1 200"), "{response}");
    assert!(
        response.contains(&format!("hello {}", hex(&client_identity.public_bytes()))),
        "PeerTransport extension missing from HTTP ALPN: {response}"
    );

    // Closing the whole gate rejects new pair connections with 403; reopening
    // admits them again.
    open.store(false, Ordering::Release);
    if let Ok(conn) = timeout(Duration::from_secs(5), client.dial(addr.clone(), ALPN_PAIR)).await? {
        expect_closed_403(&conn).await?;
    }
    open.store(true, Ordering::Release);
    // `open_bi` evicts a cached connection that the server just rejected and
    // dials once more, so reopening the gate is enough to succeed.
    let (mut send, mut recv) = client.open_bi(addr.clone(), ALPN_PAIR).await?;
    send.write_all(b"again").await?;
    send.finish()?;
    assert_eq!(recv.read_to_end(1024).await?, b"pair-ack:5");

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
    expect_closed_403(&conn).await?;

    // Handler returns a response larger than the 16 KiB frame limit: 403.
    let conn = client.dial(addr.clone(), ALPN_PAIR).await?;
    let (mut send, _recv) = conn.open_bi().await?;
    send.write_all(b"oversize").await?;
    send.finish()?;
    expect_closed_403(&conn).await?;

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
        Ok(Ok(conn)) => expect_closed_403(&conn).await?,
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
