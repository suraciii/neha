//! Relay TLS pinning and the strict post-quantum crypto provider.
//!
//! A self-hosted relay may use a private or self-signed CA. [`PinVerifier`] is
//! a custom `rustls` server-certificate verifier that, for a pinned host,
//! requires the SHA-256 of the last certificate in the presented chain (the
//! CA) to match the pin and then delegates WebPKI validation to a root store
//! containing only that CA. Hosts without a pin fall back to the embedded
//! public roots. TLS 1.2 signatures are refused, so a relay connection cannot
//! be downgraded below TLS 1.3.
//!
//! [`strict_pq_provider`] is the crypto provider used by every P2P endpoint:
//! it keeps iroh's default TLS provider but restricts key exchange to
//! X25519MLKEM768, so no classical-only key exchange is negotiated.

use std::collections::BTreeMap;
use std::io;
use std::sync::Arc;

use iroh::tls::CaTlsConfig;
use rustls::{
    DigitallySignedStruct, Error as RustlsError, RootCertStore, SignatureScheme,
    client::WebPkiServerVerifier,
    client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    crypto::CryptoProvider,
    pki_types::{CertificateDer, ServerName, UnixTime},
};
use sha2::{Digest as _, Sha256};

/// Returns the TLS provider used by Neha endpoints: the default aws-lc-rs
/// provider with X25519MLKEM768 as the only key-exchange group.
#[must_use]
pub fn strict_pq_provider() -> Arc<CryptoProvider> {
    let base = iroh::tls::default_provider();
    let provider = CryptoProvider {
        kx_groups: vec![rustls::crypto::aws_lc_rs::kx_group::X25519MLKEM768],
        ..(*base).clone()
    };
    Arc::new(provider)
}

/// SHA-256 of an X.509 certificate's DER encoding, used as a CA pin.
#[must_use]
pub fn ca_sha256(cert_der: &[u8]) -> [u8; 32] {
    Sha256::digest(cert_der).into()
}

/// Pins relay hosts to CA certificate SHA-256 digests.
///
/// Keys are normalized host names (`localhost`, `relay.example.com`) or
/// canonical IP strings (`10.0.0.5`, `::1`).
#[derive(Debug)]
pub struct PinVerifier {
    pins: BTreeMap<String, [u8; 32]>,
    provider: Arc<CryptoProvider>,
    fallback: Arc<dyn ServerCertVerifier>,
}

impl PinVerifier {
    /// Builds a verifier from `host -> sha256(ca_der)` pins.
    ///
    /// Unpinned hosts are verified against iroh's embedded public roots.
    pub fn new(
        pins: BTreeMap<String, [u8; 32]>,
        provider: Arc<CryptoProvider>,
    ) -> io::Result<Self> {
        let fallback = CaTlsConfig::embedded().server_cert_verifier(provider.clone())?;
        Ok(Self {
            pins,
            provider,
            fallback,
        })
    }

    fn host_key(server: &ServerName<'_>) -> Option<String> {
        match server {
            ServerName::DnsName(name) => {
                Some(name.as_ref().trim_end_matches('.').to_ascii_lowercase())
            }
            ServerName::IpAddress(ip) => {
                Some(std::net::IpAddr::from(*ip).to_canonical().to_string())
            }
            _ => None,
        }
    }

    fn verify_pin(
        &self,
        leaf: &CertificateDer<'_>,
        chain: &[CertificateDer<'_>],
        server: &ServerName<'_>,
        ocsp: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, RustlsError> {
        let Some(pin) = Self::host_key(server).and_then(|host| self.pins.get(&host).copied())
        else {
            return self
                .fallback
                .verify_server_cert(leaf, chain, server, ocsp, now);
        };
        let Some((ca, rest)) = chain.split_last() else {
            return Err(RustlsError::InvalidCertificate(
                rustls::CertificateError::UnknownIssuer,
            ));
        };
        if ca_sha256(ca.as_ref()) != pin {
            return Err(RustlsError::InvalidCertificate(
                rustls::CertificateError::UnknownIssuer,
            ));
        }
        let mut roots = RootCertStore::empty();
        roots.add(ca.clone().into_owned())?;
        let verifier =
            WebPkiServerVerifier::builder_with_provider(Arc::new(roots), self.provider.clone())
                .build()
                .map_err(|_| {
                    RustlsError::InvalidCertificate(rustls::CertificateError::UnknownIssuer)
                })?;
        verifier.verify_server_cert(leaf, rest, server, ocsp, now)
    }
}

impl ServerCertVerifier for PinVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, RustlsError> {
        self.verify_pin(end_entity, intermediates, server_name, ocsp_response, now)
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, RustlsError> {
        // Neha relays are TLS 1.3 only; refusing TLS 1.2 avoids a downgrade.
        Err(RustlsError::General("TLS 1.3 is required".into()))
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, RustlsError> {
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

/// Builds the [`CaTlsConfig`] to pass to `Endpoint::builder(...).ca_tls_config`.
#[must_use]
pub fn ca_tls_config_from_pins(pins: BTreeMap<String, [u8; 32]>) -> CaTlsConfig {
    CaTlsConfig::custom_server_cert_verifier(Arc::new(move |provider| {
        Ok(Arc::new(PinVerifier::new(pins.clone(), provider)?))
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strict_pq_provider_offers_only_x25519_mlkem768() {
        let provider = strict_pq_provider();
        assert_eq!(provider.kx_groups.len(), 1);
        assert_eq!(
            provider.kx_groups[0].name(),
            rustls::crypto::aws_lc_rs::kx_group::X25519MLKEM768.name()
        );
    }

    #[test]
    fn ca_sha256_is_the_sha256_of_the_der_bytes() {
        let der = b"not a real certificate";
        let expected: [u8; 32] = Sha256::digest(der).into();
        assert_eq!(ca_sha256(der), expected);
    }
}
