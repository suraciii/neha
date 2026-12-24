//! Relay TLS pinning tests: the verifier accepts the pinned CA, rejects a
//! wrong pin, and a self-signed v3 relay with QAD and strict post-quantum key
//! exchange works end to end.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context as _, Result};
use axum::{Router, routing::get};
use iroh::tls::CaTlsConfig;
use neha_p2p::{
    ALPN_PAIR, AdmissionGate, EndpointAddr, EndpointOptions, P2pClient, P2pServer, pair_handler,
    relay::{NehaRelayAccess, spawn_tls},
    relay_entry,
    tls::{PinVerifier, ca_sha256, ca_tls_config_from_pins},
};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{DigitallySignedStruct, Error as RustlsError, SignatureScheme};
use tokio::sync::watch;
use tokio::time::timeout;

#[derive(Debug)]
struct CountingVerifier {
    inner: PinVerifier,
    rejections: Arc<watch::Sender<usize>>,
}

impl ServerCertVerifier for CountingVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, RustlsError> {
        let res = self.inner.verify_server_cert(
            end_entity,
            intermediates,
            server_name,
            ocsp_response,
            now,
        );
        if res.is_err() {
            self.rejections.send_modify(|count| *count += 1);
        }
        res
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, RustlsError> {
        self.inner.verify_tls12_signature(message, cert, dss)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, RustlsError> {
        self.inner.verify_tls13_signature(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.inner.supported_verify_schemes()
    }
}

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
    let (rejections, mut rejected) = watch::channel(0usize);
    let rejections = Arc::new(rejections);
    let wrong_pins = BTreeMap::from([("localhost".to_string(), [0x55; 32])]);
    let wrong_ca = CaTlsConfig::custom_server_cert_verifier(Arc::new({
        let rejections = Arc::clone(&rejections);
        move |provider| {
            Ok(Arc::new(CountingVerifier {
                inner: PinVerifier::new(wrong_pins.clone(), provider)?,
                rejections: Arc::clone(&rejections),
            }))
        }
    }));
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
    let online = wrong.endpoint().online();
    tokio::pin!(online);
    let wait_rejected = async {
        timeout(
            Duration::from_secs(10),
            rejected.wait_for(|count| *count >= 1),
        )
        .await
        .expect("a wrong CA pin must actively reject the relay TLS certificate")
        .expect("rejection counter sender stays alive");
        tokio::time::sleep(Duration::from_millis(250)).await;
    };
    tokio::select! {
        () = &mut online => {
            panic!("a wrong CA pin must not establish a relay TLS connection");
        }
        () = wait_rejected => {}
    }
    assert!(!wrong.endpoint().is_closed());

    wrong.close().await;
    client.close().await;
    server.shutdown().await?;
    relay.shutdown().await?;
    Ok(())
}
