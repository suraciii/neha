//! The in-process relay client a Local single-Space `neha serve` runs.
//!
//! It connects outbound to a relay, reports `Relay status:` lines on stdout so
//! the desktop shell can react, and serves every accepted tunnel stream
//! through the running deployment's external router.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

use axum::Router;
use axum::extract::ConnectInfo;
use hyper_util::rt::TokioIo;
use neha_relay::client::{ClientOptions, ClientStatus, StreamFuture};
use neha_relay::tunnel::TunnelStream;
use tower::ServiceExt as _;
use url::Url;

/// What `neha serve --relay` resolved before hosting started.
pub(crate) struct RelayRuntime {
    /// The relay origin the client dials.
    pub relay_url: Url,
    /// The invite token, when one was configured.
    pub token: Option<String>,
    /// The external HTTPS origin the Local Space serves for this laptop.
    pub external_origin: String,
    /// `$NEHA_HOME/host/relay.key`.
    pub key_path: PathBuf,
}

/// Spawns the outbound relay client as a background task.
pub(crate) fn spawn(router: Router, runtime: RelayRuntime) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let external_origin = runtime.external_origin;
        let on_status: Arc<dyn Fn(ClientStatus) + Send + Sync> = Arc::new(move |status| {
            use std::io::Write as _;
            match status {
                ClientStatus::Connected => {
                    println!("Relay status: connected {external_origin}");
                }
                other => println!("Relay status: {}", other.as_str()),
            }
            let _ = std::io::stdout().flush();
        });
        let on_stream: Arc<dyn Fn(TunnelStream, Option<SocketAddr>) -> StreamFuture + Send + Sync> =
            Arc::new(move |stream, peer| {
                let router = router.clone();
                Box::pin(async move {
                    if let Err(error) = serve_stream(router, stream, peer).await {
                        tracing::debug!(
                            target: "neha::relay",
                            event = "relay.stream_failed",
                            error = %error,
                            "a relayed HTTP connection ended with an error"
                        );
                    }
                })
            });
        let options = ClientOptions {
            relay_url: runtime.relay_url,
            token: runtime.token,
            key_path: runtime.key_path,
            on_status,
            on_stream,
        };
        if let Err(error) = neha_relay::client::run_client(options).await {
            tracing::warn!(
                target: "neha::relay",
                event = "relay.client.failed",
                error = %error,
                "the relay client stopped"
            );
        }
    })
}

/// Serves one Yamux stream as one HTTP/1.1 connection to the local router.
async fn serve_stream(
    router: Router,
    stream: TunnelStream,
    peer: Option<SocketAddr>,
) -> Result<(), hyper::Error> {
    let address = peer.unwrap_or_else(|| SocketAddr::from(([0, 0, 0, 0], 0)));
    let service =
        hyper::service::service_fn(move |request: axum::http::Request<hyper::body::Incoming>| {
            let router = router.clone();
            async move {
                let (mut parts, body) = request.into_parts();
                parts.extensions.insert(ConnectInfo(address));
                let request = axum::http::Request::from_parts(parts, axum::body::Body::new(body));
                let response = router
                    .oneshot(request)
                    .await
                    .unwrap_or_else(|never| match never {});
                Ok::<_, std::convert::Infallible>(response)
            }
        });
    hyper::server::conn::http1::Builder::new()
        .serve_connection(TokioIo::new(stream), service)
        .with_upgrades()
        .await
}
