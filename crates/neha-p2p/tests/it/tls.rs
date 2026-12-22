//! Relay TLS pinning tests: the verifier accepts the pinned CA, rejects a
//! wrong pin, and a self-signed v3 relay with QAD and strict post-quantum key
//! exchange works end to end.

use std::collections::BTreeMap;
use std::time::Duration;

use anyhow::{Context as _, Result};
use axum::{Router, routing::get};
use neha_p2p::{
    ALPN_PAIR, AdmissionGate, EndpointAddr, EndpointOptions, P2pClient, P2pServer, pair_handler,
    relay::{NehaRelayAccess, spawn_tls},
    relay_entry,
    tls::{PinVerifier, ca_sha256, ca_tls_config_from_pins},
};
use rustls::client::danger::ServerCertVerifier as _;
use rustls::pki_types::{ServerName, UnixTime};
use tokio::time::timeout;

use crate::support::{self, identity};

#[test]
fn pin_verifier_accepts_matching_ca_and_rejects_wrong_pin() {
    let chain = support::self_signed_chain(&["localhost", "127.0.0.1"]).unwrap();
    let pin = ca_sha256(chain.ca_der.as_ref());
    let provider = neha_p2p::tls::strict_pq_provider();
    let now = UnixTime::now();
    let server = ServerName::try_from("localhost").unwrap();

    let good = PinVerifier::new(
        BTreeMap::from([("localhost".to_string(), pin)]),
        provider.clone(),
    )
    .unwrap();
    good.verify_server_cert(
        &chain.leaf_der,
        std::slice::from_ref(&chain.ca_der),
        &server,
        &[],
        now,
    )
    .expect("a matching CA pin must verify");

    let bad = PinVerifier::new(
        BTreeMap::from([("localhost".to_string(), [0x55_u8; 32])]),
        provider.clone(),
    )
    .unwrap();
    assert!(
        bad.verify_server_cert(
            &chain.leaf_der,
            std::slice::from_ref(&chain.ca_der),
            &server,
            &[],
            now,
        )
        .is_err(),
        "a wrong CA pin must fail"
    );

    // An unpinned host falls back to the embedded public roots, which reject a
    // private CA.
    let unpinned = PinVerifier::new(BTreeMap::new(), provider).unwrap();
    assert!(
        unpinned
            .verify_server_cert(
                &chain.leaf_der,
                std::slice::from_ref(&chain.ca_der),
                &server,
                &[],
                now,
            )
            .is_err(),
        "an unpinned host must not trust a private CA"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn self_signed_relay_with_ca_pin_qad_and_strict_pq() -> Result<()> {
    let chain = support::self_signed_chain(&["localhost", "127.0.0.1"])?;
    let pin = ca_sha256(chain.ca_der.as_ref());
    let server_config = support::server_tls_config(&chain)?;
    let access = NehaRelayAccess::shared_token(["t1"]);
    let (relay, relay_url) = spawn_tls(access.into_arc(), server_config, "localhost").await?;
    let qad_port = relay
        .quic_addr()
        .context("the relay has no QAD address")?
        .port();

    let ca = ca_tls_config_from_pins(BTreeMap::from([("localhost".to_string(), pin)]));
    let options = EndpointOptions {
        relays: vec![relay_entry(
            relay_url.clone(),
            Some(qad_port),
            Some("t1".into()),
        )],
        loopback_only: true,
        bind_port: None,
        ca_tls_config: Some(ca),
        ..EndpointOptions::default()
    };

    let server = P2pServer::start(
        &identity(51),
        options.clone(),
        Router::new().route("/hello", get(|| async { "hello" })),
        AdmissionGate::allow_all(),
        Some(pair_handler(|_peer, frame| async move {
            Ok(format!("pair-ack:{}", frame.len()).into_bytes())
        })),
    )
    .await?;
    timeout(Duration::from_secs(20), server.endpoint().online())
        .await
        .context("the server did not connect to the TLS relay with a CA pin")?;

    let client = P2pClient::start(&identity(52), options).await?;
    timeout(Duration::from_secs(20), client.endpoint().online())
        .await
        .context("the client did not connect to the TLS relay with a CA pin")?;

    let relay_only = EndpointAddr::new(server.id()).with_relay_url(relay_url.clone());
    let conn = timeout(Duration::from_secs(20), client.dial(relay_only, ALPN_PAIR))
        .await
        .context("relay-only dial timed out")??;
    let (mut send, mut recv) = conn.open_bi().await?;
    send.write_all(b"tls").await?;
    send.finish()?;
    assert_eq!(recv.read_to_end(1024).await?, b"pair-ack:3");
    conn.close(0u32.into(), b"done");

    // With a wrong CA pin the endpoint never becomes online through this relay
    // and stays alive for LAN use.
    let wrong_ca = ca_tls_config_from_pins(BTreeMap::from([("localhost".to_string(), [0x55; 32])]));
    let wrong = P2pClient::start(
        &identity(53),
        EndpointOptions {
            relays: vec![relay_entry(
                relay_url.clone(),
                Some(qad_port),
                Some("t1".into()),
            )],
            loopback_only: true,
            bind_port: None,
            ca_tls_config: Some(wrong_ca),
            ..EndpointOptions::default()
        },
    )
    .await?;
    let online = timeout(Duration::from_secs(3), wrong.endpoint().online()).await;
    assert!(
        online.is_err(),
        "a wrong CA pin must not establish a relay TLS connection"
    );
    assert!(!wrong.endpoint().is_closed());

    wrong.close().await;
    client.close().await;
    server.shutdown().await?;
    relay.shutdown().await?;
    Ok(())
}
