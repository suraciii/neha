//! Loopback TCP forwarding helpers for integration and chaos tests.

use std::net::SocketAddr;
use std::sync::{Arc, RwLock};

use tokio::net::{TcpListener, TcpStream};

/// Binds an ephemeral port on both IPv6 `[::1]` and IPv4 `127.0.0.1` loopback
/// interfaces when IPv6 loopback is available, or IPv4 loopback alone otherwise.
pub async fn bind_loopback_listeners() -> (u16, Vec<TcpListener>) {
    for _ in 0..128 {
        match TcpListener::bind("[::1]:0").await {
            Ok(ipv6) => {
                let port = ipv6.local_addr().expect("a local IPv6 address").port();
                if let Ok(ipv4) = TcpListener::bind(("127.0.0.1", port)).await {
                    return (port, vec![ipv6, ipv4]);
                }
            }
            Err(_) => {
                let ipv4 = TcpListener::bind("127.0.0.1:0")
                    .await
                    .expect("a local IPv4 listener");
                let port = ipv4.local_addr().expect("a local IPv4 address").port();
                return (port, vec![ipv4]);
            }
        }
    }
    panic!("no port is free on both loopback address families")
}

/// Keeps one loopback port bound across server restarts, forwarding TCP
/// connections to whichever backend address is currently configured.
pub struct LoopbackForwarder {
    port: u16,
    target: Arc<RwLock<Option<SocketAddr>>>,
    tasks: Vec<tokio::task::JoinHandle<()>>,
}

impl LoopbackForwarder {
    /// Binds a fresh loopback port with no active backend target yet.
    pub async fn bind() -> Self {
        let (port, listeners) = bind_loopback_listeners().await;
        Self::from_listeners(port, listeners, None)
    }

    /// Starts forwarding already-bound loopback `listeners` to a fixed `target`.
    #[must_use]
    pub fn start(listeners: Vec<TcpListener>, target: SocketAddr) -> Self {
        let port = listeners
            .first()
            .and_then(|listener| listener.local_addr().ok())
            .map_or(0, |addr| addr.port());
        Self::from_listeners(port, listeners, Some(target))
    }

    fn from_listeners(
        port: u16,
        listeners: Vec<TcpListener>,
        initial_target: Option<SocketAddr>,
    ) -> Self {
        let target = Arc::new(RwLock::new(initial_target));
        let tasks = listeners
            .into_iter()
            .map(|listener| {
                let target = Arc::clone(&target);
                tokio::spawn(async move {
                    loop {
                        let Ok((mut client, _)) = listener.accept().await else {
                            break;
                        };
                        let backend_addr = *target.read().expect("forwarder target");
                        if let Some(backend_addr) = backend_addr {
                            tokio::spawn(async move {
                                if let Ok(mut backend) = TcpStream::connect(backend_addr).await {
                                    let _ =
                                        tokio::io::copy_bidirectional(&mut client, &mut backend)
                                            .await;
                                }
                            });
                        }
                    }
                })
            })
            .collect();
        Self {
            port,
            target,
            tasks,
        }
    }

    /// Returns the bound loopback port.
    #[must_use]
    pub fn port(&self) -> u16 {
        self.port
    }

    /// Returns `http://localhost:<port>`.
    #[must_use]
    pub fn origin(&self) -> String {
        format!("http://localhost:{}", self.port)
    }

    /// Updates (or clears) the backend address new connections forward to.
    pub fn set_target(&self, addr: Option<SocketAddr>) {
        *self.target.write().expect("forwarder target") = addr;
    }
}

impl Drop for LoopbackForwarder {
    fn drop(&mut self) {
        for task in &self.tasks {
            task.abort();
        }
    }
}
