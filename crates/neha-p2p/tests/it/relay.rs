//! Self-hosted relay tests: protocol v3, token and signed-ticket admission,
//! relay-only dialing, park-relay behaviour, and the TOML-config driven TLS
//! relay. All listeners are loopback.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context as _, Result};
use axum::{Router, routing::get};
use bytes::Bytes;
use http_body_util::{BodyExt as _, Full};
use hyper_util::rt::TokioIo;
use neha_p2p::{
    ALPN_HTTP, ALPN_PAIR, AdminBootstrapTicket, AdmissionGate, EndpointAddr, EndpointOptions,
    P2pClient, P2pServer,
    bridge::BiStream,
    pair_handler,
    relay::{NehaRelayAccess, RelayFileConfig, spawn_plain, spawn_relay},
    relay_entry,
};
use tokio::time::timeout;

use crate::support::{self, direct_addr, identity};

fn unix_now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

fn app() -> Router {
    Router::new().route("/hello", get(|| async { "hello" }))
}

fn ack_handler() -> neha_p2p::PairHandler {
    pair_handler(|_peer, frame| async move { Ok(format!("pair-ack:{}", frame.len()).into_bytes()) })
}

async fn pair_roundtrip(conn: &iroh::endpoint::Connection, message: &[u8]) -> Result<Vec<u8>> {
    let (mut send, mut recv) = conn.open_bi().await?;
    send.write_all(message).await?;
    send.finish()?;
    Ok(recv.read_to_end(1024).await?)
}

async fn http_hello(
    sender: &mut hyper::client::conn::http1::SendRequest<Full<Bytes>>,
) -> Result<String> {
    timeout(Duration::from_secs(10), sender.ready())
        .await
        .context("HTTP/1.1 sender did not become ready")??;
    let request = hyper::Request::builder()
        .uri("/hello")
        .header("host", "peer.test")
        .body(Full::new(Bytes::new()))?;
    let response = timeout(Duration::from_secs(10), sender.send_request(request))
        .await
        .context("HTTP/1.1 request timed out")??;
    assert_eq!(response.status(), 200);
    let body = timeout(Duration::from_secs(10), response.into_body().collect())
        .await
        .context("HTTP/1.1 response body timed out")??
        .to_bytes();
    Ok(String::from_utf8_lossy(&body).to_string())
}

#[tokio::test(flavor = "multi_thread")]
async fn plain_relay_v3_shared_token_park_semantics_and_bad_token() -> Result<()> {
    let access = Arc::new(NehaRelayAccess::shared_token(["t1"]));
    let (relay_server, relay_url) = spawn_plain(access.clone()).await?;
    let relay_options = EndpointOptions {
        relays: vec![relay_entry(relay_url.clone(), None, Some("t1".into()))],
        loopback_only: true,
        bind_port: None,
        ..EndpointOptions::default()
    };
    let server_identity = identity(21);
    let server = P2pServer::start(
        &server_identity,
        relay_options.clone(),
        app(),
        AdmissionGate::allow_all(),
        Some(ack_handler()),
    )
    .await?;
    timeout(Duration::from_secs(20), server.endpoint().online())
        .await
        .context("server did not connect to the relay")?;

    let client = P2pClient::start(&identity(22), relay_options).await?;
    timeout(Duration::from_secs(20), client.endpoint().online())
        .await
        .context("client did not connect to the relay")?;

    // Relay-only addressing proves traffic went through the self-hosted relay.
    let relay_only = EndpointAddr::new(server.id()).with_relay_url(relay_url.clone());
    let conn = timeout(
        Duration::from_secs(20),
        client.dial(relay_only.clone(), ALPN_PAIR),
    )
    .await
    .context("relay-only dial timed out")??;
    assert_eq!(pair_roundtrip(&conn, b"via-relay").await?, b"pair-ack:9");
    conn.close(0u32.into(), b"done");

    // A wrong token is denied by the relay, yet direct LAN connections keep
    // working and the endpoint stays open (park-relay semantics).
    let bad_client = P2pClient::start(
        &identity(23),
        EndpointOptions {
            relays: vec![relay_entry(relay_url.clone(), None, Some("bad".into()))],
            loopback_only: true,
            bind_port: None,
            ..EndpointOptions::default()
        },
    )
    .await?;
    {
        let bad_dial = bad_client.dial(relay_only.clone(), ALPN_PAIR);
        tokio::pin!(bad_dial);
        let wait_denied = async {
            #[cfg(feature = "test-support")]
            {
                timeout(Duration::from_secs(10), access.wait_for_denial(1))
                    .await
                    .expect("the relay must actively deny the wrong token");
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
            #[cfg(not(feature = "test-support"))]
            tokio::time::sleep(Duration::from_secs(4)).await;
        };
        tokio::select! {
            res = &mut bad_dial => {
                assert!(
                    res.is_err(),
                    "a wrong relay token must not establish a relay-only connection"
                );
            }
            () = wait_denied => {}
        }
    }
    assert!(!bad_client.endpoint().is_closed());

    let direct = direct_addr(&server.addr());
    let lan_conn = timeout(
        Duration::from_secs(10),
        bad_client.dial(direct.clone(), ALPN_PAIR),
    )
    .await
    .context("LAN dial with a denied relay timed out")??;
    assert_eq!(pair_roundtrip(&lan_conn, b"lan-only").await?, b"pair-ack:8");
    lan_conn.close(0u32.into(), b"done");

    // An existing direct HTTP/1.1 connection and new LAN dials survive the
    // relay shutting down.
    let http_conn = timeout(
        Duration::from_secs(10),
        client.dial(direct.clone(), ALPN_HTTP),
    )
    .await
    .context("direct HTTP dial timed out")??;
    // `client` previously reached `server` via the relay, so iroh retains the
    // relay path and may win the QUIC Initial race over it before the 5s
    // holepunch cooldown upgrades to UDP. Wait until a direct IP path is
    // selected before running the first request and shutting the relay down.
    let mut paths = http_conn.paths_stream();
    timeout(
        Duration::from_secs(15),
        paths.wait_any(|path| path.is_selected() && path.is_ip()),
    )
    .await
    .context("HTTP connection did not switch to a direct IP path before relay shutdown")?
    .context("HTTP connection closed before selecting a direct IP path")?;
    let (send, recv) = http_conn.open_bi().await?;
    let (mut sender, driver) =
        hyper::client::conn::http1::handshake(TokioIo::new(BiStream::new(send, recv))).await?;
    let driver = tokio::spawn(driver);
    assert_eq!(http_hello(&mut sender).await?, "hello");

    relay_server.shutdown().await?;
    assert_eq!(http_hello(&mut sender).await?, "hello");
    assert!(!server.endpoint().is_closed());

    let conn = timeout(Duration::from_secs(10), client.dial(direct, ALPN_PAIR))
        .await
        .context("new LAN dial after relay shutdown timed out")??;
    assert_eq!(pair_roundtrip(&conn, b"after").await?, b"pair-ack:5");
    conn.close(0u32.into(), b"done");

    driver.abort();
    bad_client.close().await;
    client.close().await;
    server.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn signed_bootstrap_ticket_admits_once_and_replay_is_denied() -> Result<()> {
    let space = identity(41);
    let access = Arc::new(NehaRelayAccess::signed_ticket([space.endpoint_id()]));
    let (relay_server, relay_url) = spawn_plain(access.clone()).await?;

    let now = unix_now_secs();
    let server_ticket = AdminBootstrapTicket::issue(&space.secret_key(), now);
    let server = P2pServer::start(
        &space,
        EndpointOptions {
            relays: vec![relay_entry(
                relay_url.clone(),
                None,
                Some(server_ticket.encode_token()),
            )],
            loopback_only: true,
            bind_port: None,
            ..EndpointOptions::default()
        },
        app(),
        AdmissionGate::allow_all(),
        Some(ack_handler()),
    )
    .await?;
    timeout(Duration::from_secs(20), server.endpoint().online())
        .await
        .context("the server's bootstrap ticket was not admitted")?;

    let client_ticket = AdminBootstrapTicket::issue(&space.secret_key(), now);
    let client = P2pClient::start(
        &identity(42),
        EndpointOptions {
            relays: vec![relay_entry(
                relay_url.clone(),
                None,
                Some(client_ticket.encode_token()),
            )],
            loopback_only: true,
            bind_port: None,
            ..EndpointOptions::default()
        },
    )
    .await?;
    timeout(Duration::from_secs(20), client.endpoint().online())
        .await
        .context("the client's bootstrap ticket was not admitted")?;

    let relay_only = EndpointAddr::new(server.id()).with_relay_url(relay_url.clone());
    let conn = timeout(
        Duration::from_secs(20),
        client.dial(relay_only.clone(), ALPN_PAIR),
    )
    .await
    .context("relay-only dial timed out")??;
    assert_eq!(pair_roundtrip(&conn, b"ticket").await?, b"pair-ack:6");
    conn.close(0u32.into(), b"done");

    // Replaying the already-used client ticket from a fresh endpoint is denied.
    let replay = P2pClient::start(
        &identity(43),
        EndpointOptions {
            relays: vec![relay_entry(
                relay_url.clone(),
                None,
                Some(client_ticket.encode_token()),
            )],
            loopback_only: true,
            bind_port: None,
            ..EndpointOptions::default()
        },
    )
    .await?;
    let target = EndpointAddr::new(server.id()).with_relay_url(relay_url.clone());
    {
        let replay_dial = replay.dial(target, ALPN_PAIR);
        tokio::pin!(replay_dial);
        let wait_denied = async {
            #[cfg(feature = "test-support")]
            {
                timeout(Duration::from_secs(10), access.wait_for_denial(1))
                    .await
                    .expect("the relay must actively deny the replayed bootstrap ticket");
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
            #[cfg(not(feature = "test-support"))]
            tokio::time::sleep(Duration::from_secs(4)).await;
        };
        tokio::select! {
            res = &mut replay_dial => {
                assert!(
                    res.is_err(),
                    "a used bootstrap ticket must not be admitted twice"
                );
            }
            () = wait_denied => {}
        }
    }
    assert!(!replay.endpoint().is_closed());

    replay.close().await;
    client.close().await;
    server.shutdown().await?;
    relay_server.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn relay_config_file_with_manual_tls_starts_a_v3_token_relay() -> Result<()> {
    let chain = support::self_signed_chain(&["localhost"])?;
    let dir = tempfile::tempdir()?;
    let cert_path = dir.path().join("fullchain.pem");
    let key_path = dir.path().join("privkey.pem");
    std::fs::write(&cert_path, format!("{}{}", chain.leaf_pem, chain.ca_pem))?;
    std::fs::write(&key_path, &chain.key_pem)?;

    // Bind an OS-assigned loopback port directly so parallel tests never race
    // on a probe-and-rebind port; production uses fixed configured ports.
    let config_path = dir.path().join("relay.toml");
    std::fs::write(
        &config_path,
        r#"
http_bind_addr = "127.0.0.1:0"
relay_urls = ["https://localhost"]
min_protocol_version = "iroh-relay-v3"
enable_metrics = false

[tls]
https_bind_addr = "127.0.0.1:0"
cert_path = "fullchain.pem"
key_path = "privkey.pem"

[access]
mode = "token"
tokens = ["cfg-token"]
"#,
    )?;
    let config = RelayFileConfig::load(&config_path)?;
    let (relay_server, relay_urls) = spawn_relay(&config).await?;
    assert_eq!(relay_urls, vec!["https://localhost".parse()?]);
    let port = relay_server
        .https_addr()
        .context("TLS relay did not bind an HTTPS listener")?
        .port();
    assert_ne!(port, 0);
    let dial_url: iroh::RelayUrl = format!("https://localhost:{port}").parse()?;
    relay_server
        .relay_service()
        .context("TLS relay did not start its relay service")?
        .set_relay_urls(iroh_relay::server::RelayUrls::new([dial_url.clone()])?);

    let pin = neha_p2p::tls::ca_sha256(chain.ca_der.as_ref());
    let ca =
        neha_p2p::tls::ca_tls_config_from_pins(BTreeMap::from([("localhost".to_string(), pin)]));
    let client = P2pClient::start(
        &identity(31),
        EndpointOptions {
            relays: vec![relay_entry(dial_url, None, Some("cfg-token".into()))],
            loopback_only: true,
            bind_port: None,
            ca_tls_config: Some(ca),
            ..EndpointOptions::default()
        },
    )
    .await?;
    timeout(Duration::from_secs(20), client.endpoint().online())
        .await
        .context("client did not connect to the configured TLS relay")?;
    assert!(!client.endpoint().is_closed());

    client.close().await;
    relay_server.shutdown().await?;
    Ok(())
}
