//! The running Space and its background task lifecycle.

use std::future::Future;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

use crate::config::Storage;
use crate::server::{ServerError, SpaceServer};

/// A server listening on a bound address.
pub struct Running {
    /// The address the server listens on.
    pub addr: SocketAddr,
    /// The invitation URL, when the Space has no Admin yet.
    pub invite: Option<String>,
    /// The local ticket `neha computer pair` reads, when the Space has an Admin.
    pub local_ticket: Option<PathBuf>,
    /// The per-Space hostname the browser client uses.
    pub browser_host: String,
    pub(crate) home_root: PathBuf,
    storage: Storage,
    pub(crate) server: Arc<SpaceServer>,
    tasks: RuntimeTasks,
}

/// The listener and background tasks one normal shutdown already owns.
#[derive(Clone, Default)]
struct RuntimeTasks(Arc<Mutex<Vec<JoinHandle<()>>>>);

impl RuntimeTasks {
    fn track(&self, task: JoinHandle<()>) {
        self.0.lock().expect("runtime tasks").push(task);
    }

    fn spawn(&self, future: impl Future<Output = ()> + Send + 'static) {
        self.track(tokio::spawn(future));
    }

    fn abort_all(&self) {
        let tasks = self.0.lock().expect("runtime tasks");
        for task in tasks.iter() {
            task.abort();
        }
    }

    async fn shutdown(&self) {
        let tasks = std::mem::take(&mut *self.0.lock().expect("runtime tasks"));
        for task in tasks {
            task.abort();
            let _ = task.await;
        }
    }
}

impl Running {
    /// Returns how many listener/background tasks are still running.
    #[cfg(feature = "test-support")]
    pub fn background_tasks_running_for_test(&self) -> usize {
        self.tasks
            .0
            .lock()
            .expect("runtime tasks")
            .iter()
            .filter(|task| !task.is_finished())
            .count()
    }

    /// Joins listener/background tasks without aborting them again.
    #[cfg(feature = "test-support")]
    pub async fn join_background_tasks_for_test(&self) {
        let tasks = std::mem::take(&mut *self.tasks.0.lock().expect("runtime tasks"));
        for task in tasks {
            let _ = task.await;
        }
    }

    /// Starts the background tasks and the listener for an opened Space.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn spawn(
        server: Arc<SpaceServer>,
        listener: TcpListener,
        addr: SocketAddr,
        router: Router,
        push_cursor: neha::seq::Seq,
        local_ticket: Option<PathBuf>,
        storage: Storage,
        home_root: PathBuf,
    ) -> Result<Self, ServerError> {
        let tasks = RuntimeTasks::default();
        server.store.add_fatal_handler({
            let tasks = tasks.clone();
            Arc::new(move || tasks.abort_all())
        });
        // Start after recovery so the follower catches up through the ordered store
        // and can notify the runs recovery just failed. `wake_all` runs after this
        // spawn, and the task's catch-up covers the window before its subscription.
        tasks.track(crate::push::spawn(Arc::clone(&server), push_cursor));
        let expiry_task = crate::expiry::spawn(Arc::clone(&server))
            .await
            .map_err(ServerError::Expiry)?;
        tasks.track(expiry_task);
        let automation_task = crate::automation::spawn(Arc::clone(&server))
            .await
            .map_err(ServerError::Automation)?;
        tasks.track(automation_task);
        if let Some(runtime) = server.worker_runtime.clone() {
            tasks.track(crate::workers::spawn(Arc::clone(&server), runtime));
        }
        let fencing_server = Arc::clone(&server);
        tasks.spawn(async move {
            loop {
                if fencing_server.fence_local().await {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
        });
        server.runs.wake_all_deps(&server.run_deps());
        let invite_base = server
            .public_url
            .clone()
            .unwrap_or_else(|| format!("http://{addr}"));
        let invite = server
            .invite_secret()
            .map(|secret| format!("{invite_base}/invite#{secret}"));
        tasks.spawn(async move {
            let _ = axum::serve(
                listener,
                router.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .await;
        });

        Ok(Self {
            addr,
            invite,
            local_ticket,
            browser_host: server.browser_host.clone(),
            home_root,
            storage,
            server,
            tasks,
        })
    }

    /// Returns the base URL.
    #[must_use]
    pub fn url(&self) -> String {
        format!("http://{}", self.addr)
    }

    /// Returns the URL the browser client uses.
    #[must_use]
    pub fn browser_url(&self) -> String {
        self.server
            .public_url
            .clone()
            .unwrap_or_else(|| format!("http://{}:{}", self.browser_host, self.addr.port()))
    }

    /// Returns the public HTTPS origin, when the Space serves one.
    #[must_use]
    pub fn public_url(&self) -> Option<String> {
        self.server.public_url.clone()
    }

    /// Returns the browser invitation, when the Space has no Admin yet.
    #[must_use]
    pub fn browser_invite(&self) -> Option<String> {
        self.invite
            .as_ref()
            .map(|_| format!("{}/invite#{}", self.browser_url(), self.invite_secret()))
    }

    fn invite_secret(&self) -> String {
        self.invite
            .as_deref()
            .and_then(|invite| invite.split_once('#').map(|(_, secret)| secret.to_owned()))
            .unwrap_or_default()
    }

    /// Returns the Space's home.
    #[must_use]
    pub fn server_home(&self) -> PathBuf {
        self.home_root.clone()
    }

    /// Returns where the bytes of Files are stored.
    #[must_use]
    pub fn storage(&self) -> &Storage {
        &self.storage
    }

    /// Stops the server.
    ///
    /// It refuses new work first, then stops the queues, so a command that
    /// arrives during the stop cannot start a run. A run still working is
    /// abandoned the way it was before a stop. Accepted sockets are told to
    /// end; the stop waits for their handlers to return (bounded), then briefly
    /// for other in-flight requests, so the home becomes available again
    /// without racing the previous Space's teardown. A handler that is still
    /// running after the deadline is logged and the stop returns anyway: the OS
    /// releases the lock when the process exits.
    pub async fn shutdown(self) {
        self.server.begin_drain().await;
        self.server.close();
        self.server.runs.shutdown().await;
        self.tasks.shutdown().await;
        self.server.wait_for_accepted_sockets().await;
        // Other request handlers (a streaming response, an HTTP call in flight)
        // hold a server handle without being counted above: give them the old
        // budget once the sockets are gone.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while Arc::strong_count(&self.server) > 1 && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        if let Err(error) = self.server.store.checkpoint().await {
            tracing::warn!(
                target: "neha::space",
                event = "space.shutdown.checkpoint_failed",
                error = %error,
                "the Space checkpoint did not commit"
            );
        }
    }

    /// Waits until the runtime closes itself or a fatal projection fault fires.
    pub async fn wait_closed(&self) {
        let mut stopping = self.server.subscribe_stopping();
        if self.server.is_closed() {
            return;
        }
        let _ = stopping.recv().await;
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        // A dropped Running stops its work even when the caller did not wait
        // for `shutdown`. The push task holds the server, so leaving it alive
        // would also keep the record's event sender open.
        self.server.close();
        self.tasks.abort_all();
    }
}

/// The command context an integration test executes commands through.
///
/// It is not part of the Space's API: only a test build or the integration
/// tests' `test-support` feature sees it.
#[cfg(any(test, feature = "test-support"))]
impl Running {
    /// Returns the command context a test executes commands through.
    pub fn command_context(&self) -> crate::commands::CommandContext<'_> {
        self.server.command_context()
    }

    /// Appends through the production projection, State, wakeup, and publish path.
    #[cfg(feature = "test-support")]
    pub async fn append_for_test(
        &self,
        request: crate::store::AppendRequest,
    ) -> Result<crate::store::AppendResult, crate::store::StoreError> {
        self.server.plane.store.append(request).await
    }
}
