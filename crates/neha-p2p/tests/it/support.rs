//! Shared fixtures for the integration tests.

use std::time::Duration;

use anyhow::{Context as _, Result};
use iroh::endpoint::ConnectionError;
use neha_p2p::{EndpointAddr, P2pIdentity};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use tokio::time::timeout;

/// A deterministic test identity.
pub fn identity(seed: u8) -> P2pIdentity {
    P2pIdentity::from_bytes([seed; 32])
}

/// Lowercase hex, used to compare the peer marker's raw endpoint key.
pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Polls `condition` until it holds or `limit` elapses.
pub async fn wait_until<F: Fn() -> bool>(limit: Duration, condition: F) -> Result<()> {
    let started = tokio::time::Instant::now();
    while !condition() {
        if started.elapsed() > limit {
            anyhow::bail!("condition was not met within {limit:?}");
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    Ok(())
}

/// Asserts that the peer closed the connection with application code 403.
pub async fn expect_closed_403(conn: &iroh::endpoint::Connection) -> Result<()> {
    match timeout(Duration::from_secs(5), conn.closed())
        .await
        .context("the connection was not closed in time")?
    {
        ConnectionError::ApplicationClosed(close) => {
            assert_eq!(
                close.error_code.into_inner(),
                403,
                "expected the connection to be closed with 403"
            );
            Ok(())
        }
        other => anyhow::bail!("expected an application close with 403, got {other:?}"),
    }
}

/// Keeps only the IP transports of an address, for direct LAN dials.
pub fn direct_addr(addr: &EndpointAddr) -> EndpointAddr {
    EndpointAddr::from_parts(
        addr.id,
        addr.addrs
            .iter()
            .filter(|transport| transport.is_ip())
            .cloned(),
    )
}

/// A self-signed CA and a leaf certificate for the given subject names.
pub struct TestChain {
    pub ca_der: CertificateDer<'static>,
    pub leaf_der: CertificateDer<'static>,
    pub key_der: Vec<u8>,
    pub ca_pem: String,
    pub leaf_pem: String,
    pub key_pem: String,
}

pub fn self_signed_chain(hosts: &[&str]) -> Result<TestChain> {
    use rcgen::{
        BasicConstraints, CertificateParams, DistinguishedName, ExtendedKeyUsagePurpose, IsCa,
        Issuer, KeyPair, KeyUsagePurpose, PKCS_ECDSA_P256_SHA256,
    };

    let ca_key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256)?;
    let mut ca_params = CertificateParams::default();
    ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    ca_params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
    let ca_cert = ca_params.self_signed(&ca_key)?;
    let issuer = Issuer::new(ca_params, &ca_key);

    let leaf_key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256)?;
    let mut leaf_params = CertificateParams::new(
        hosts
            .iter()
            .map(|host| (*host).to_string())
            .collect::<Vec<_>>(),
    )?;
    leaf_params.distinguished_name = DistinguishedName::new();
    leaf_params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
    let leaf_cert = leaf_params.signed_by(&leaf_key, &issuer)?;

    Ok(TestChain {
        ca_der: CertificateDer::from(ca_cert.der().to_vec()),
        leaf_der: CertificateDer::from(leaf_cert.der().to_vec()),
        key_der: leaf_key.serialize_der(),
        ca_pem: ca_cert.pem(),
        leaf_pem: leaf_cert.pem(),
        key_pem: leaf_key.serialize_pem(),
    })
}

/// Builds the relay's TLS server config from a test chain.
pub fn server_tls_config(chain: &TestChain) -> Result<rustls::ServerConfig> {
    let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(chain.key_der.clone()));
    neha_p2p::relay::tls_server_config(vec![chain.leaf_der.clone(), chain.ca_der.clone()], key)
        .map_err(|error| anyhow::anyhow!("{error}"))
}
