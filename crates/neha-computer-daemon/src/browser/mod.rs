//! Hosted browser semantic tools over the Worker browser's DevTools pipe.
//!
//! The Hosted desktop's Chromium inherits two anonymous pipe descriptors
//! (fd 3/4) from the daemon that spawned it, so no loopback port exists inside
//! the Worker container. A [`BrowserSession`] belongs to one Bot and keeps the
//! pipe connection, the attached page session, and the isolated-world
//! execution context across tool calls, so a snapshot's `@eN` refs remain
//! valid for the next `browser_act`. A navigation, tab switch, page change,
//! or lost connection clears that context and the next action refuses stale
//! refs instead of guessing.

mod cdp;
#[cfg(all(test, unix))]
mod cdp_tests;
mod script;
pub mod snapshot;

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::time::Instant;

use neha::computer::{
    BrowserAction, MAX_BROWSER_KEY_BYTES, MAX_BROWSER_PATH_BYTES, MAX_BROWSER_SELECT_CHARS,
    MAX_BROWSER_TABS, MAX_TYPE_CHARS, ScreenCommand, ScrollDirection, valid_browser_ref,
    validate_browser_url,
};
use serde::Serialize;
use serde_json::{Value, json};
use zeroize::Zeroizing;

pub(crate) use cdp::BrowserPipes;
use cdp::{COMMAND_TIMEOUT, CdpError, CdpPipe, PageTarget};
use snapshot::{FormattedSnapshot, SnapshotData, TabInfo};

/// How long `browser_navigate` waits for a page to reach `complete`.
const NAVIGATE_LOAD_TIMEOUT: Duration = Duration::from_secs(8);

/// How long one `Runtime.evaluate` call may take during navigation.
const NAVIGATE_POLL_TIMEOUT: Duration = Duration::from_secs(2);

/// How often the navigation wait polls the document's readiness.
const LOAD_POLL_INTERVAL: Duration = Duration::from_millis(100);

/// How long a cold-started or repaired browser gets to expose a page target.
///
/// A real Worker Chromium can take several seconds before its DevTools pipe
/// answers; this stays within the 5-8 second bound for cold start and repair.
const TARGET_READY_BUDGET: Duration = Duration::from_secs(8);
/// The first backoff between page-target discovery attempts.
const TARGET_READY_FIRST_DELAY: Duration = Duration::from_millis(100);
/// The longest backoff between page-target discovery attempts.
const TARGET_READY_MAX_DELAY: Duration = Duration::from_millis(800);
/// How long one discovery attempt waits for the browser's target list.
const TARGET_LIST_TIMEOUT: Duration = Duration::from_millis(1200);

/// The main frame identity around one navigation: its loader id and URL.
struct FrameIdentity {
    loader_id: String,
    url: String,
}

/// The isolated world name the browser tools use.
const ISOLATED_WORLD: &str = "neha-browser-tools";

/// What one snapshot leaves valid for the next action.
struct SnapshotState {
    /// The page origin the snapshot was taken on.
    origin: String,
    /// The page URL the snapshot was taken on.
    url: String,
    /// The refs shown for visible controls in that snapshot.
    valid_refs: HashSet<String>,
}

/// One Bot's logical CDP session, kept in the daemon across tool calls.
pub struct BrowserSession {
    client: Option<CdpPipe>,
    /// Whether a pipe was ever attached. A later missing client means the
    /// connection was lost or a cancelled RPC dropped it, so the browser must
    /// be restarted instead of reusing this session.
    had_client: bool,
    target_id: Option<String>,
    /// The page target whose flattened session is attached to `client`.
    attached_target: Option<String>,
    context_id: Option<u64>,
    snapshot: Option<SnapshotState>,
}

impl BrowserSession {
    /// Creates an empty session for one Bot's browser.
    #[must_use]
    pub fn new() -> Self {
        Self {
            client: None,
            had_client: false,
            target_id: None,
            attached_target: None,
            context_id: None,
            snapshot: None,
        }
    }

    /// Attaches the anonymous DevTools pipe of a freshly started browser.
    ///
    /// # Errors
    ///
    /// Returns a readable error when the pipe cannot join the runtime.
    pub(crate) fn attach(&mut self, pipes: BrowserPipes) -> Result<(), String> {
        let client = match pipes.into_pipe() {
            Ok(client) => client,
            Err(error) => {
                // The pipe was taken and cannot be attached: the running
                // Chromium has no usable DevTools connection and must be
                // rebuilt instead of being reused as a zombie browser.
                self.had_client = true;
                self.client = None;
                self.invalidate_page();
                return Err(unavailable(&error));
            }
        };
        self.client = Some(client);
        self.had_client = true;
        self.target_id = None;
        self.attached_target = None;
        self.context_id = None;
        self.snapshot = None;
        Ok(())
    }

    /// Whether the session lost its pipe and needs a fresh browser process.
    pub(crate) fn needs_restart(&self) -> bool {
        self.had_client && self.client.is_none()
    }

    /// One page-target discovery attempt.
    async fn page_targets_once(&mut self) -> Result<Vec<PageTarget>, CdpError> {
        let Some(mut client) = self.client.take() else {
            return Err(CdpError::Transport(
                "the browser DevTools pipe is not attached".to_owned(),
            ));
        };
        let result = client.page_targets(TARGET_LIST_TIMEOUT).await;
        match &result {
            Ok(_) => self.client = Some(client),
            Err(error) if error.is_connection() => {
                self.attached_target = None;
                self.target_id = None;
                self.invalidate_page();
            }
            Err(_) => self.client = Some(client),
        }
        result
    }

    /// Lists the page targets, waiting with bounded exponential backoff for a
    /// cold-started or just-repaired browser to expose its first page.
    async fn page_targets(&mut self) -> Result<Vec<PageTarget>, String> {
        let deadline = Instant::now() + TARGET_READY_BUDGET;
        let mut delay = TARGET_READY_FIRST_DELAY;
        loop {
            match self.page_targets_once().await {
                Ok(pages) if !pages.is_empty() => return Ok(pages),
                Ok(pages) if Instant::now() >= deadline => return Ok(pages),
                Ok(_) => {}
                Err(error) if error.is_connection() => {
                    return Err(unavailable(&error.to_string()));
                }
                Err(error) if Instant::now() >= deadline => {
                    return Err(unavailable(&error.to_string()));
                }
                Err(_) => {}
            }
            tokio::time::sleep(delay).await;
            delay = (delay * 2).min(TARGET_READY_MAX_DELAY);
        }
    }

    /// Attaches one page target's flattened session.
    async fn attach_target(&mut self, target_id: &str) -> Result<(), String> {
        let Some(mut client) = self.client.take() else {
            return Err(unavailable("the browser DevTools pipe is not attached"));
        };
        let result = client.attach_target(target_id, COMMAND_TIMEOUT).await;
        match &result {
            Ok(session) => {
                client.set_session(Some(session.clone()));
                self.client = Some(client);
                self.attached_target = Some(target_id.to_owned());
            }
            Err(error) if error.is_connection() => {
                self.attached_target = None;
                self.target_id = None;
                self.invalidate_page();
            }
            Err(_) => self.client = Some(client),
        }
        result
            .map(|_| ())
            .map_err(|error| unavailable(&error.to_string()))
    }

    /// Detaches the current page session, if one is attached.
    async fn detach_target(&mut self) {
        let Some(mut client) = self.client.take() else {
            return;
        };
        if let Some(session) = client.session_id().map(str::to_owned) {
            let _ = client
                .call_browser(
                    "Target.detachFromTarget",
                    json!({"sessionId": session}),
                    COMMAND_TIMEOUT,
                )
                .await;
        }
        client.set_session(None);
        self.client = Some(client);
        self.attached_target = None;
    }

    /// Ensures a page target and its attached flattened session.
    async fn ensure_target(&mut self) -> Result<(PageTarget, Vec<PageTarget>), String> {
        let pages = self.page_targets().await?;
        if pages.is_empty() {
            self.detach_target().await;
            self.target_id = None;
            self.invalidate_page();
            return Err(no_page_target());
        }
        let previous = self.target_id.clone();
        let index = previous
            .as_deref()
            .and_then(|id| pages.iter().position(|page| page.id == id))
            .unwrap_or(0);
        let target = pages[index].clone();
        if previous.as_deref() != Some(target.id.as_str()) {
            self.detach_target().await;
            self.target_id = Some(target.id.clone());
            self.invalidate_page();
        }
        if self.attached_target.as_deref() != Some(target.id.as_str()) {
            self.invalidate_page();
            self.attach_target(&target.id).await?;
        }
        Ok((target, pages))
    }

    /// Clears the current isolated-world context and snapshot validity.
    fn invalidate_page(&mut self) {
        self.context_id = None;
        self.snapshot = None;
    }

    /// Drops snapshot validity while keeping the page connection and its
    /// isolated world; the next browser command must take a fresh snapshot.
    pub(crate) fn invalidate_snapshot(&mut self) {
        self.snapshot = None;
    }

    /// Sends one CDP command with a custom timeout.
    ///
    /// The pipe is taken for the RPC and returned only on a normal completion;
    /// a dropped future (cancellation) closes the pipe so the next call knows
    /// to restart the browser instead of trusting a half-read stream.
    async fn command_raw_timeout(
        &mut self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, CdpError> {
        let Some(mut client) = self.client.take() else {
            return Err(CdpError::Transport(
                "the browser connection is closed".to_owned(),
            ));
        };
        let result = client.call(method, params, timeout).await;
        match &result {
            Ok(_) => self.client = Some(client),
            Err(error) if error.is_connection() => {
                self.attached_target = None;
                self.target_id = None;
                self.invalidate_page();
            }
            Err(_) => self.client = Some(client),
        }
        result
    }

    /// Sends one CDP command, clearing a dead pipe and returning its result.
    async fn command_raw(&mut self, method: &str, params: Value) -> Result<Value, CdpError> {
        self.command_raw_timeout(method, params, COMMAND_TIMEOUT)
            .await
    }

    /// Sends one CDP command with parameters already serialized in a clearing
    /// buffer, so secret material never enters an ordinary `Value`.
    async fn command_raw_serialized(
        &mut self,
        method: &str,
        params: Zeroizing<String>,
    ) -> Result<Value, CdpError> {
        let Some(mut client) = self.client.take() else {
            return Err(CdpError::Transport(
                "the browser connection is closed".to_owned(),
            ));
        };
        let result = client
            .call_serialized(method, params, COMMAND_TIMEOUT)
            .await;
        match &result {
            Ok(_) => self.client = Some(client),
            Err(error) if error.is_connection() => {
                self.attached_target = None;
                self.target_id = None;
                self.invalidate_page();
            }
            Err(_) => self.client = Some(client),
        }
        result
    }

    /// Sends one command and maps its failure to a readable message.
    async fn request(&mut self, method: &str, params: Value) -> Result<Value, String> {
        match self.command_raw(method, params).await {
            Ok(value) => Ok(value),
            Err(error) if error.is_transport() => Err(unavailable(&error.to_string())),
            Err(error) => Err(format!(
                "the browser refused {method}: {}",
                truncate(&error.to_string(), 200)
            )),
        }
    }

    /// Runs an expression in the isolated world, returning its value by value.
    async fn evaluate_isolated(
        &mut self,
        expression: &str,
        context_id: u64,
    ) -> Result<Value, CdpError> {
        self.evaluate_isolated_timeout(expression, context_id, COMMAND_TIMEOUT)
            .await
    }

    /// Runs one expression in the isolated world within one bounded timeout.
    async fn evaluate_isolated_timeout(
        &mut self,
        expression: &str,
        context_id: u64,
        timeout: Duration,
    ) -> Result<Value, CdpError> {
        let result = self
            .command_raw_timeout(
                "Runtime.evaluate",
                json!({
                    "expression": expression,
                    "contextId": context_id,
                    "returnByValue": true,
                    "awaitPromise": false,
                    "userGesture": true
                }),
                timeout,
            )
            .await?;
        Self::evaluation_value(result)
    }

    /// Evaluates one action expression whose source may contain a Vault
    /// secret, serializing the parameters directly into a clearing buffer.
    async fn evaluate_isolated_sensitive(
        &mut self,
        expression: &str,
        context_id: u64,
    ) -> Result<Value, CdpError> {
        #[derive(Serialize)]
        struct EvaluateParams<'a> {
            expression: &'a str,
            #[serde(rename = "contextId")]
            context_id: u64,
            #[serde(rename = "returnByValue")]
            return_by_value: bool,
            #[serde(rename = "awaitPromise")]
            await_promise: bool,
            #[serde(rename = "userGesture")]
            user_gesture: bool,
        }
        let mut bytes = Zeroizing::new(Vec::new());
        serde_json::to_writer(
            &mut *bytes,
            &EvaluateParams {
                expression,
                context_id,
                return_by_value: true,
                await_promise: false,
                user_gesture: true,
            },
        )
        .map_err(|error| CdpError::Transport(error.to_string()))?;
        let params = Zeroizing::new(
            String::from_utf8(std::mem::take(&mut *bytes))
                .map_err(|_| CdpError::Transport("the browser command is not UTF-8".to_owned()))?,
        );
        let result = self
            .command_raw_serialized("Runtime.evaluate", params)
            .await?;
        Self::evaluation_value(result)
    }

    /// Extracts one `Runtime.evaluate` answer value.
    fn evaluation_value(result: Value) -> Result<Value, CdpError> {
        if result.get("exceptionDetails").is_some() {
            return Err(CdpError::Script(
                "the page script could not be evaluated".to_owned(),
            ));
        }
        Ok(result
            .get("result")
            .and_then(|remote| remote.get("value"))
            .cloned()
            .unwrap_or(Value::Null))
    }

    /// Ensures the isolated world exists and has the helper methods installed.
    async fn ensure_isolated_world(&mut self) -> Result<u64, String> {
        self.ensure_isolated_world_until(None).await
    }

    /// Ensures the isolated world exists, bounded by `deadline` when one is
    /// given.
    ///
    /// A timeout means the page is still loading: it is reported as a
    /// retryable error, never as "browser tools are unavailable", so a poll
    /// loop keeps its healthy connection.
    async fn ensure_isolated_world_until(
        &mut self,
        deadline: Option<Instant>,
    ) -> Result<u64, String> {
        if let Some(context_id) = self.context_id {
            return Ok(context_id);
        }
        let budget = || {
            deadline.map_or(COMMAND_TIMEOUT, |deadline| {
                deadline
                    .saturating_duration_since(Instant::now())
                    .min(COMMAND_TIMEOUT)
                    .max(Duration::from_millis(200))
            })
        };
        let tree = self
            .command_raw_timeout("Page.getFrameTree", json!({}), budget())
            .await
            .map_err(|error| self.world_error(error, "Page.getFrameTree"))?;
        let frame_id = tree
            .pointer("/frameTree/frame/id")
            .and_then(Value::as_str)
            .ok_or_else(|| "the browser did not report the page's main frame".to_owned())?
            .to_owned();
        let created = self
            .command_raw_timeout(
                "Page.createIsolatedWorld",
                json!({
                    "frameId": frame_id,
                    "worldName": ISOLATED_WORLD,
                    "grantUniveralAccess": false
                }),
                budget(),
            )
            .await
            .map_err(|error| self.world_error(error, "Page.createIsolatedWorld"))?;
        let context_id = created
            .get("executionContextId")
            .and_then(Value::as_u64)
            .ok_or_else(|| "the browser did not create an isolated world".to_owned())?;
        match self
            .evaluate_isolated_timeout(script::INSTALL, context_id, budget())
            .await
        {
            Ok(Value::Bool(true)) => {}
            Ok(_) => {
                return Err("the browser isolated world did not install its helper".to_owned());
            }
            Err(error) if error.context_lost() => {
                return Err(stale_snapshot(None));
            }
            Err(CdpError::Timeout) => {
                return Err("the browser is still loading the page".to_owned());
            }
            Err(error) if error.is_transport() => {
                return Err(unavailable(&error.to_string()));
            }
            Err(error) => {
                return Err(format!(
                    "the browser isolated world failed: {}",
                    truncate(&error.to_string(), 200)
                ));
            }
        }
        self.context_id = Some(context_id);
        Ok(context_id)
    }

    /// Maps one isolated-world command failure; a timeout is still loading.
    fn world_error(&mut self, error: CdpError, method: &str) -> String {
        if matches!(error, CdpError::Timeout) {
            return "the browser is still loading the page".to_owned();
        }
        if error.is_transport() {
            return unavailable(&error.to_string());
        }
        let message = format!(
            "the browser refused {method}: {}",
            truncate(&error.to_string(), 200)
        );
        self.stale_if_lost(message)
    }

    /// Maps a failed request that may mean the page context is gone.
    fn stale_if_lost(&mut self, error: String) -> String {
        if error.contains("Cannot find context")
            || error.contains("Execution context was destroyed")
            || error.contains("Inspected target navigated")
            || error.contains("Target closed")
        {
            self.invalidate_page();
            stale_snapshot(None)
        } else {
            error
        }
    }

    /// Evaluates one action expression in the current isolated world.
    ///
    /// Returns the script's object value; a lost context clears the snapshot
    /// and becomes a recoverable `STALE_SNAPSHOT` error.
    async fn eval_action(&mut self, expression: &str, sensitive: bool) -> Result<Value, String> {
        let Some(context_id) = self.context_id else {
            self.snapshot = None;
            return Err(stale_snapshot(None));
        };
        let evaluated = if sensitive {
            self.evaluate_isolated_sensitive(expression, context_id)
                .await
        } else {
            self.evaluate_isolated(expression, context_id).await
        };
        match evaluated {
            Ok(value) => Ok(value),
            Err(error) if error.context_lost() => {
                self.invalidate_page();
                Err(stale_snapshot(None))
            }
            Err(error) if error.is_transport() => Err(unavailable(&error.to_string())),
            Err(_) if sensitive => {
                Err(
                    "fill_secret refused: the page did not accept the fill; call browser_snapshot and try again"
                        .to_owned(),
                )
            }
            Err(error) => Err(format!(
                "the browser action failed: {}",
                truncate(&error.to_string(), 200)
            )),
        }
    }

    /// Takes a snapshot in the current isolated world.
    async fn run_snapshot(&mut self, query: Option<&str>) -> Result<SnapshotData, String> {
        let expression = script::snapshot_expression(query);
        for attempt in 0..2 {
            let context_id = match self.ensure_isolated_world().await {
                Ok(context_id) => context_id,
                Err(error) if attempt == 0 && error.starts_with("STALE_SNAPSHOT") => continue,
                Err(error) => return Err(error),
            };
            match self.evaluate_isolated(&expression, context_id).await {
                Ok(value) => {
                    let data: SnapshotData = serde_json::from_value(value)
                        .map_err(|_| "the browser returned an invalid snapshot".to_owned())?;
                    return Ok(data);
                }
                Err(error) if error.context_lost() && attempt == 0 => {
                    self.invalidate_page();
                    continue;
                }
                Err(error) if error.context_lost() => {
                    self.invalidate_page();
                    return Err(stale_snapshot(None));
                }
                Err(error) if error.is_transport() => {
                    return Err(unavailable(&error.to_string()));
                }
                Err(error) => {
                    return Err(format!(
                        "the browser could not read the page: {}",
                        truncate(&error.to_string(), 200)
                    ));
                }
            }
        }
        Err(stale_snapshot(None))
    }
}

impl Default for BrowserSession {
    fn default() -> Self {
        Self::new()
    }
}

/// Runs one browser command against a Bot's session and returns its text result.
///
/// # Errors
///
/// Returns a readable refusal naming stale refs, an invalid URL, a refused
/// secret fill, or unavailable CDP with screenshot/screen_act fallback advice.
pub async fn perform(
    session: &mut BrowserSession,
    bot: &str,
    bot_folder: Option<&str>,
    workspace_root: &Path,
    command: &ScreenCommand,
) -> Result<String, String> {
    match command {
        ScreenCommand::BrowserNavigate { url } => {
            let url = validate_browser_url(url)?;
            session.navigate(&url).await
        }
        ScreenCommand::BrowserSnapshot { query } => {
            if let Some(query) = query {
                if query.trim().is_empty() {
                    return Err("browser_snapshot query is empty".to_owned());
                }
                if query.len() > neha::computer::MAX_BROWSER_QUERY_BYTES {
                    return Err(format!(
                        "a browser_snapshot query is at most {} bytes",
                        neha::computer::MAX_BROWSER_QUERY_BYTES
                    ));
                }
            }
            session.snapshot(query.as_deref()).await
        }
        ScreenCommand::BrowserAct { action } => {
            validate_browser_action(action)?;
            session.act(bot, bot_folder, workspace_root, action).await
        }
        _ => Err("not a Hosted browser command".to_owned()),
    }
}

impl BrowserSession {
    /// Opens one URL, waits for it to settle, and returns its final URL/title.
    async fn navigate(&mut self, url: &str) -> Result<String, String> {
        let _ = self.ensure_target().await?;
        // Record the document identity before navigating: a stale page that
        // already reports `complete` must never be mistaken for the new one.
        let before = self.main_frame_identity().await;
        self.invalidate_page();
        let result = match self.command_raw("Page.navigate", json!({"url": url})).await {
            Ok(result) => result,
            Err(error) if error.is_transport() => {
                return Err(unavailable(&error.to_string()));
            }
            Err(error) => {
                return Err(format!(
                    "the browser could not open {url}: {}",
                    truncate(&error.to_string(), 200)
                ));
            }
        };
        if let Some(error_text) = result
            .get("errorText")
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())
        {
            return Err(format!(
                "the browser could not open {}: {}",
                truncated_url(url),
                truncate(error_text, 160)
            ));
        }
        let (final_url, title, loaded) = self.wait_for_load(before).await?;
        let final_url = if final_url.is_empty() {
            truncated_url(url)
        } else {
            final_url
        };
        let title = clean_line(&title, 160);
        let status = if loaded {
            "loaded".to_owned()
        } else {
            format!(
                "still loading after {}s; call browser_snapshot to inspect the page",
                NAVIGATE_LOAD_TIMEOUT.as_secs()
            )
        };
        Ok(format!(
            "URL: {}\nTitle: {}\nStatus: {status}\nNext: call browser_snapshot to read the page controls.",
            clean_line(&final_url, 512),
            if title.is_empty() {
                "(untitled)"
            } else {
                &title
            }
        ))
    }

    /// Reads the main frame's loader id and URL from `Page.getFrameTree`.
    async fn main_frame_identity(&mut self) -> Option<FrameIdentity> {
        let tree = self
            .command_raw("Page.getFrameTree", json!({}))
            .await
            .ok()?;
        let frame = tree.pointer("/frameTree/frame")?;
        Some(FrameIdentity {
            loader_id: frame
                .get("loaderId")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            url: frame
                .get("url")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
        })
    }

    /// Waits until the new document reports `complete` in the isolated world
    /// or the bounded timeout ends.
    ///
    /// A loader-id or URL change proves the old `complete` document was
    /// replaced. A poll timeout is not a broken pipe: it leaves the connection
    /// in place and reports `still loading`.
    async fn wait_for_load(
        &mut self,
        before: Option<FrameIdentity>,
    ) -> Result<(String, String, bool), String> {
        let deadline = Instant::now() + NAVIGATE_LOAD_TIMEOUT;
        let mut last_url = String::new();
        let mut last_title = String::new();
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            let poll_timeout = remaining
                .min(NAVIGATE_POLL_TIMEOUT)
                .max(Duration::from_millis(200));
            // Track the main frame's loader id/URL so a stale document that
            // still reports `complete` cannot satisfy the wait.
            let frame = match self
                .command_raw_timeout("Page.getFrameTree", json!({}), poll_timeout)
                .await
            {
                Ok(tree) => tree.pointer("/frameTree/frame").cloned(),
                Err(error) if error.is_connection() => {
                    return Err(unavailable(&error.to_string()));
                }
                // A timeout or a transient command failure is still loading:
                // retry until the bounded deadline.
                Err(_) => None,
            };
            let changed = match (&before, &frame) {
                (None, _) => true,
                (Some(before), Some(frame)) => {
                    let loader = frame.get("loaderId").and_then(Value::as_str).unwrap_or("");
                    let url = frame.get("url").and_then(Value::as_str).unwrap_or("");
                    (!before.loader_id.is_empty() && loader != before.loader_id)
                        || (!url.is_empty() && url != before.url)
                }
                (Some(_), None) => false,
            };
            if changed {
                if let Some(frame) = &frame
                    && let Some(url) = frame.get("url").and_then(Value::as_str)
                    && !url.is_empty()
                {
                    last_url = url.to_owned();
                }
                // The isolated world is destroyed by navigation, so create a
                // fresh one for the new document's readiness and title.
                // Give one world-creation attempt only the current poll
                // budget, so a timeout while the frame is still changing
                // leaves room to retry before the overall deadline.
                match self
                    .ensure_isolated_world_until(Some(Instant::now() + poll_timeout))
                    .await
                {
                    Ok(context_id) => {
                        match self
                            .evaluate_isolated_timeout(
                                "({ready: document.readyState, url: location.href, title: document.title})",
                                context_id,
                                poll_timeout,
                            )
                            .await
                        {
                            Ok(value) => {
                                let ready =
                                    value.get("ready").and_then(Value::as_str).unwrap_or("");
                                let url = value.get("url").and_then(Value::as_str).unwrap_or("");
                                let title =
                                    value.get("title").and_then(Value::as_str).unwrap_or("");
                                if !url.is_empty() {
                                    last_url = url.to_owned();
                                }
                                if !title.is_empty() {
                                    last_title = title.to_owned();
                                }
                                if ready == "complete" {
                                    return Ok((last_url, last_title, true));
                                }
                            }
                            Err(error) if error.context_lost() => {
                                self.invalidate_page();
                            }
                            Err(error) if error.is_connection() => {
                                return Err(unavailable(&error.to_string()));
                            }
                            // A timeout leaves the pipe open; keep polling.
                            Err(_) => {}
                        }
                    }
                    Err(error) if error.starts_with("browser tools are unavailable") => {
                        return Err(error);
                    }
                    // A context lost while the new world was being installed
                    // or a transient refusal: retry until the deadline.
                    Err(_) => {}
                }
            }
            if Instant::now() >= deadline {
                return Ok((last_url, last_title, false));
            }
            tokio::time::sleep(LOAD_POLL_INTERVAL).await;
        }
    }

    /// Reads a bounded semantic snapshot and records the refs it leaves valid.
    async fn snapshot(&mut self, query: Option<&str>) -> Result<String, String> {
        let (target, pages) = self.ensure_target().await?;
        let tabs = tab_infos(&pages, &target.id);
        let data = match self.run_snapshot(query).await {
            Ok(data) => data,
            Err(error) => {
                if error.starts_with("STALE_SNAPSHOT") {
                    // A fresh snapshot starts a new world; let the next call
                    // report the connection problem if CDP is gone.
                    self.invalidate_page();
                }
                return Err(error);
            }
        };
        let formatted: FormattedSnapshot = snapshot::format_snapshot(&data, &tabs, query);
        self.snapshot = Some(SnapshotState {
            origin: formatted.origin.clone(),
            url: formatted.url.clone(),
            valid_refs: formatted.valid_refs.clone(),
        });
        Ok(formatted.text)
    }

    /// Runs one browser action against the latest snapshot.
    async fn act(
        &mut self,
        bot: &str,
        bot_folder: Option<&str>,
        workspace_root: &Path,
        action: &BrowserAction,
    ) -> Result<String, String> {
        let _ = self.ensure_target().await?;
        if self.snapshot.is_none() || self.context_id.is_none() {
            return Err(
                "no current browser snapshot: call browser_snapshot before browser_act".to_owned(),
            );
        }
        match action {
            BrowserAction::SwitchTab { index } => self.switch_tab(*index).await,
            BrowserAction::Back => self.back().await,
            BrowserAction::Click { target } => self.click(target).await,
            BrowserAction::Fill { target, text } => self.fill(target, text).await,
            BrowserAction::Type { target, text } => self.type_text(target.as_deref(), text).await,
            BrowserAction::Select { target, value } => self.select(target, value).await,
            BrowserAction::Press { key } => self.press(key).await,
            BrowserAction::Scroll {
                direction,
                amount,
                target,
            } => self.scroll(*direction, *amount, target.as_deref()).await,
            BrowserAction::Upload { target, path } => {
                self.upload(bot, bot_folder, workspace_root, target, path)
                    .await
            }
            BrowserAction::FillSecret {
                target,
                text,
                allow_http,
                expected_origin,
            } => {
                self.fill_secret(target, text, *allow_http, expected_origin.as_deref())
                    .await
            }
        }
    }

    /// Verifies that a ref belongs to the latest snapshot's visible controls.
    fn require_ref(&self, target: &str) -> Result<(), String> {
        let Some(snapshot) = &self.snapshot else {
            return Err(
                "no current browser snapshot: call browser_snapshot before browser_act".to_owned(),
            );
        };
        if snapshot.valid_refs.contains(target) {
            return Ok(());
        }
        Err(stale_snapshot(Some(target)))
    }

    /// Returns the current snapshot origin and URL, requiring a snapshot.
    fn require_snapshot(&self) -> Result<&SnapshotState, String> {
        self.snapshot.as_ref().ok_or_else(|| {
            "no current browser snapshot: call browser_snapshot before browser_act".to_owned()
        })
    }

    /// Validates a ref and maps the script's error codes to readable failures.
    fn script_error(action: &str, code: &str, target: Option<&str>) -> String {
        match code {
            "STALE_SNAPSHOT" => stale_snapshot(target),
            "NOT_EDITABLE" => format!(
                "{action} refused: {} is not an editable visible control",
                target.unwrap_or("the control")
            ),
            "NOT_VISIBLE" => format!(
                "{action} refused: {} is not visible on the page; call browser_snapshot again",
                target.unwrap_or("the control")
            ),
            "NOT_CLICKABLE" => format!(
                "click refused: {} has no visible point that reaches it (it may be covered or off-screen)",
                target.unwrap_or("the control")
            ),
            "DISABLED" => format!(
                "{action} refused: {} is disabled",
                target.unwrap_or("the control")
            ),
            "NOT_SELECT" => format!(
                "{action} refused: {} is not a select control",
                target.unwrap_or("the control")
            ),
            "NO_OPTION" => format!(
                "{action} refused: the select control has no matching option; call browser_snapshot to see its options"
            ),
            "NOT_FILE_INPUT" => format!(
                "{action} refused: {} is not a file input",
                target.unwrap_or("the control")
            ),
            "NOT_HTTPS" => {
                "fill_secret refused: the page is not on a valid HTTPS or approved HTTP origin; Vault secrets are filled only into HTTPS pages or an approved non-card HTTP page".to_owned()
            }
            "ORIGIN_CHANGED" => {
                "fill_secret refused: the page origin changed since the snapshot; call browser_snapshot again before filling".to_owned()
            }
            "NOT_HTTPS_FRAME" => {
                "fill_secret refused: the control's frame is not an HTTPS origin".to_owned()
            }
            _ => format!("{action} failed: the page rejected the action"),
        }
    }

    /// Reads the action object from a script answer.
    fn script_ok(action: &str, value: &Value, target: Option<&str>) -> Result<(), String> {
        if value.get("ok").and_then(Value::as_bool) == Some(true) {
            return Ok(());
        }
        let code = value
            .get("code")
            .and_then(Value::as_str)
            .unwrap_or("FAILED");
        Err(Self::script_error(action, code, target))
    }

    /// Clicks one control with trusted mouse input at its viewport centre.
    async fn click(&mut self, target: &str) -> Result<String, String> {
        self.require_ref(target)?;
        let expression = script::call_expression("clickPoint", &[script::json_string(target)]);
        let value = self.eval_action(&expression, false).await?;
        Self::script_ok("click", &value, Some(target))?;
        let x = value.get("x").and_then(Value::as_f64).unwrap_or(0.0);
        let y = value.get("y").and_then(Value::as_f64).unwrap_or(0.0);
        for event in [
            json!({"type": "mouseMoved", "x": x, "y": y, "button": "none", "buttons": 0}),
            json!({"type": "mousePressed", "x": x, "y": y, "button": "left", "buttons": 1, "clickCount": 1}),
            json!({"type": "mouseReleased", "x": x, "y": y, "button": "left", "buttons": 0, "clickCount": 1}),
        ] {
            if let Err(error) = self.request("Input.dispatchMouseEvent", event).await {
                if error.starts_with("browser tools are unavailable") {
                    return Err(error);
                }
                return Err(format!("click failed: {error}"));
            }
        }
        Ok(format!("clicked {target}"))
    }

    /// Fills a text control with native value assignment and input/change events.
    async fn fill(&mut self, target: &str, text: &str) -> Result<String, String> {
        self.require_ref(target)?;
        let expression = script::call_expression(
            "fill",
            &[script::json_string(target), script::json_string(text)],
        );
        let value = self.eval_action(&expression, false).await?;
        Self::script_ok("fill", &value, Some(target))?;
        Ok(format!("filled {target}"))
    }

    /// Focuses an optional control and inserts text as a real text input.
    async fn type_text(&mut self, target: Option<&str>, text: &str) -> Result<String, String> {
        if let Some(target) = target {
            self.require_ref(target)?;
            let expression = script::call_expression("focus", &[script::json_string(target)]);
            let value = self.eval_action(&expression, false).await?;
            Self::script_ok("type", &value, Some(target))?;
        }
        if !text.is_empty() {
            let result = self
                .command_raw("Input.insertText", json!({"text": text}))
                .await
                .map_err(|error| {
                    if error.is_transport() {
                        unavailable(&error.to_string())
                    } else {
                        format!("type failed: {}", truncate(&error.to_string(), 160))
                    }
                })?;
            let _ = result;
        }
        Ok(match target {
            Some(target) => format!("typed into {target}"),
            None => "typed".to_owned(),
        })
    }

    /// Selects an option on a `<select>` control.
    async fn select(&mut self, target: &str, value: &str) -> Result<String, String> {
        self.require_ref(target)?;
        let expression = script::call_expression(
            "select",
            &[script::json_string(target), script::json_string(value)],
        );
        let result = self.eval_action(&expression, false).await?;
        Self::script_ok("select", &result, Some(target))?;
        let label = result
            .get("label")
            .and_then(Value::as_str)
            .map(|label| clean_line(label, 80))
            .filter(|label| !label.is_empty())
            .unwrap_or_else(|| value.to_owned());
        Ok(format!("selected {label:?} on {target}"))
    }

    /// Presses one key or chord through CDP key events.
    async fn press(&mut self, key: &str) -> Result<String, String> {
        let chord = parse_key_chord(key)?;
        for event in chord.events() {
            self.request("Input.dispatchKeyEvent", event)
                .await
                .map_err(|error| format!("press failed: {error}"))?;
        }
        Ok(format!("pressed {key}"))
    }

    /// Scrolls the viewport or a control with a real mouse wheel event.
    async fn scroll(
        &mut self,
        direction: ScrollDirection,
        amount: u8,
        target: Option<&str>,
    ) -> Result<String, String> {
        if let Some(target) = target {
            self.require_ref(target)?;
        }
        let target_json = target.map_or_else(|| "null".to_owned(), script::json_string);
        let expression = script::call_expression("scrollPoint", &[target_json]);
        let value = self.eval_action(&expression, false).await?;
        Self::script_ok("scroll", &value, target)?;
        let x = value.get("x").and_then(Value::as_f64).unwrap_or(0.0);
        let y = value.get("y").and_then(Value::as_f64).unwrap_or(0.0);
        let steps = f64::from(amount.clamp(1, 10)) * 120.0;
        let (dx, dy) = match direction {
            ScrollDirection::Up => (0.0, -steps),
            ScrollDirection::Down => (0.0, steps),
            ScrollDirection::Left => (-steps, 0.0),
            ScrollDirection::Right => (steps, 0.0),
        };
        self.request(
            "Input.dispatchMouseEvent",
            json!({
                "type": "mouseWheel",
                "x": x,
                "y": y,
                "deltaX": dx,
                "deltaY": dy
            }),
        )
        .await
        .map_err(|error| format!("scroll failed: {error}"))?;
        Ok(format!("scrolled {direction:?}").to_lowercase())
    }

    /// Uploads one Workspace file into a file input.
    async fn upload(
        &mut self,
        bot: &str,
        bot_folder: Option<&str>,
        workspace_root: &Path,
        target: &str,
        path: &str,
    ) -> Result<String, String> {
        self.require_ref(target)?;
        let resolved = resolve_upload_path(workspace_root, bot, bot_folder, path)?;
        let file_name = resolved
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("file")
            .to_owned();
        let check = script::call_expression("uploadCheck", &[script::json_string(target)]);
        let value = self.eval_action(&check, false).await?;
        Self::script_ok("upload", &value, Some(target))?;
        let Some(context_id) = self.context_id else {
            return Err(stale_snapshot(Some(target)));
        };
        let lookup = self
            .command_raw(
                "Runtime.evaluate",
                json!({
                    "expression": script::ref_object_expression(target),
                    "contextId": context_id,
                    "returnByValue": false
                }),
            )
            .await
            .map_err(|error| {
                if error.context_lost() {
                    stale_snapshot(Some(target))
                } else if error.is_transport() {
                    unavailable(&error.to_string())
                } else {
                    format!("upload failed: {}", truncate(&error.to_string(), 160))
                }
            })?;
        let object_id = lookup
            .pointer("/result/objectId")
            .and_then(Value::as_str)
            .ok_or_else(|| stale_snapshot(Some(target)))?
            .to_owned();
        let file_path = resolved.to_string_lossy().into_owned();
        let uploaded = self
            .request(
                "DOM.setFileInputFiles",
                json!({"files": [file_path], "objectId": object_id}),
            )
            .await;
        // Release the remote file-input object after the upload so a long
        // session does not retain page objects on every upload, including a
        // failed one.
        let _ = self
            .command_raw("Runtime.releaseObject", json!({"objectId": object_id}))
            .await;
        uploaded.map_err(|error| format!("upload failed: {error}"))?;
        Ok(format!("uploaded {file_name:?} to {target}"))
    }

    /// Blindly fills a Vault secret into an HTTPS control, or an approved
    /// non-card HTTP control, after origin checks.
    async fn fill_secret(
        &mut self,
        target: &str,
        secret: &str,
        allow_http: bool,
        expected_origin: Option<&str>,
    ) -> Result<String, String> {
        self.require_ref(target)?;
        let (origin, url) = {
            let snapshot = self.require_snapshot()?;
            (snapshot.origin.clone(), snapshot.url.clone())
        };
        if allow_http {
            if !valid_http_or_https_origin(&origin, &url) {
                return Err(Self::script_error("fill_secret", "NOT_HTTPS", Some(target)));
            }
            if !valid_https_origin(&origin, &url) {
                // An HTTP allowance is only meaningful with a pinned, valid
                // `http://` origin. Never trust the Space to always pair the
                // two fields: a missing or malformed origin is refused before
                // any secret reaches the page.
                let Some(expected) = expected_origin.filter(|expected| valid_http_origin(expected))
                else {
                    return Err(Self::script_error("fill_secret", "NOT_HTTPS", Some(target)));
                };
                if origin != expected {
                    return Err(Self::script_error(
                        "fill_secret",
                        "ORIGIN_CHANGED",
                        Some(target),
                    ));
                }
            } else if let Some(expected) = expected_origin
                && origin != expected
            {
                return Err(Self::script_error(
                    "fill_secret",
                    "ORIGIN_CHANGED",
                    Some(target),
                ));
            }
        } else if !valid_https_origin(&origin, &url) {
            return Err(Self::script_error("fill_secret", "NOT_HTTPS", Some(target)));
        }
        // The expression, its serialized parameters, and the JSON-RPC request
        // are clearing buffers; no copy of the secret enters a `serde_json`
        // value or an ordinary `String`.
        let expected = expected_origin.unwrap_or(&origin);
        let expression = script::secret_call_expression(target, expected, secret, allow_http);
        let value = self.eval_action(&expression, true).await?;
        // The script returns fixed object fields only; never read or echo any
        // value or length from the page.
        Self::script_ok("fill_secret", &value, Some(target))?;
        Ok("done".to_owned())
    }

    /// Switches the session to another open page tab and invalidates refs.
    async fn switch_tab(&mut self, index: u32) -> Result<String, String> {
        let pages = self.page_targets().await?;
        let Some(target) = pages.get(index as usize).cloned() else {
            return Err(format!(
                "tab index {index} is out of range; call browser_snapshot to see the current tabs"
            ));
        };
        if self.target_id.as_deref() == Some(target.id.as_str()) {
            return Ok(format!(
                "already on tab {index}: {} ({})",
                clean_line(&target.title, 120),
                clean_line(&target.url, 300)
            ));
        }
        self.detach_target().await;
        self.target_id = Some(target.id.clone());
        self.attached_target = None;
        self.invalidate_page();
        self.attach_target(&target.id).await?;
        // Bring the tab forward for the visible desktop viewer; a target that
        // already answers this call stays usable if bringToFront is refused.
        let _ = self
            .request("Page.bringToFront", Value::Object(Default::default()))
            .await;
        let title = clean_line(&target.title, 120);
        let url = clean_line(&target.url, 300);
        Ok(format!(
            "Switched to tab {index}: {} ({}). Call browser_snapshot to read its controls.",
            if title.is_empty() {
                "(untitled)"
            } else {
                &title
            },
            if url.is_empty() { "about:blank" } else { &url }
        ))
    }

    /// Navigates back one entry in the tab's history and waits for the load.
    async fn back(&mut self) -> Result<String, String> {
        let history = self
            .request(
                "Page.getNavigationHistory",
                Value::Object(Default::default()),
            )
            .await?;
        let current = history
            .get("currentIndex")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        if current == 0 {
            return Err("there is no previous page in this tab's history".to_owned());
        }
        let entries = history
            .get("entries")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let Some(entry_id) = entries
            .get((current - 1) as usize)
            .and_then(|entry| entry.get("id"))
            .and_then(Value::as_u64)
        else {
            return Err("there is no previous page in this tab's history".to_owned());
        };
        // Clear the old isolated world; the navigation replaces the document.
        let before = self.main_frame_identity().await;
        self.invalidate_page();
        self.request("Page.navigateToHistoryEntry", json!({"entryId": entry_id}))
            .await?;
        let (url, title, loaded) = self.wait_for_load(before).await?;
        let title = clean_line(&title, 160);
        let status = if loaded {
            "loaded".to_owned()
        } else {
            format!("still loading after {}s", NAVIGATE_LOAD_TIMEOUT.as_secs())
        };
        Ok(format!(
            "Went back to {}\nTitle: {}\nStatus: {status}\nNext: call browser_snapshot to read the page controls.",
            clean_line(&url, 512),
            if title.is_empty() {
                "(untitled)"
            } else {
                &title
            }
        ))
    }
}

/// Validates one wire browser action again on the daemon side.
///
/// Parsing in the loop already checked these bounds; the daemon repeats them
/// so a replayed or crafted frame cannot bypass the contract.
fn validate_browser_action(action: &BrowserAction) -> Result<(), String> {
    let check_ref = |target: &str| {
        if target.len() <= 16 && valid_browser_ref(target) {
            Ok(())
        } else {
            Err("a browser target must be a control ref such as @e1".to_owned())
        }
    };
    match action {
        BrowserAction::Click { target } | BrowserAction::FillSecret { target, .. } => {
            check_ref(target)?;
        }
        BrowserAction::Fill { target, text } => {
            check_ref(target)?;
            if text.chars().count() > MAX_TYPE_CHARS {
                return Err(format!(
                    "browser text is longer than {MAX_TYPE_CHARS} characters"
                ));
            }
        }
        BrowserAction::Type { target, text } => {
            if let Some(target) = target {
                check_ref(target)?;
            }
            if text.chars().count() > MAX_TYPE_CHARS {
                return Err(format!(
                    "browser text is longer than {MAX_TYPE_CHARS} characters"
                ));
            }
        }
        BrowserAction::Select { target, value } => {
            check_ref(target)?;
            if value.is_empty() || value.chars().count() > MAX_BROWSER_SELECT_CHARS {
                return Err(format!(
                    "a select value is 1 through {MAX_BROWSER_SELECT_CHARS} characters"
                ));
            }
        }
        BrowserAction::Press { key } => {
            if key.is_empty()
                || key.len() > MAX_BROWSER_KEY_BYTES
                || key.chars().any(char::is_whitespace)
            {
                return Err("a key chord is 1 through 64 bytes without whitespace".to_owned());
            }
        }
        BrowserAction::Scroll { amount, target, .. } => {
            if !(1..=10).contains(amount) {
                return Err("scroll amount must be 1 through 10".to_owned());
            }
            if let Some(target) = target {
                check_ref(target)?;
            }
        }
        BrowserAction::Upload { target, path } => {
            check_ref(target)?;
            if path.is_empty()
                || path.len() > MAX_BROWSER_PATH_BYTES
                || path.chars().any(char::is_control)
            {
                return Err(
                    "an upload path must be 1 through 4096 bytes without control characters"
                        .to_owned(),
                );
            }
        }
        BrowserAction::SwitchTab { index } => {
            if *index >= MAX_BROWSER_TABS as u32 {
                return Err(format!(
                    "a tab index must be 0 through {}",
                    MAX_BROWSER_TABS - 1
                ));
            }
        }
        BrowserAction::Back => {}
    }
    Ok(())
}

/// Resolves one upload path inside the Hosted Workspace.
///
/// Relative paths resolve under the Bot's folder inside the Workspace (its
/// locked `bot_folder` when one is given, otherwise its identifier); an
/// absolute path is accepted only when its canonical file remains inside the
/// Workspace root. Symlinks that point outside are refused.
fn resolve_upload_path(
    workspace_root: &Path,
    bot: &str,
    bot_folder: Option<&str>,
    path: &str,
) -> Result<PathBuf, String> {
    if path.is_empty() || path.len() > MAX_BROWSER_PATH_BYTES || path.chars().any(char::is_control)
    {
        return Err(
            "an upload path must be 1 through 4096 bytes without control characters".to_owned(),
        );
    }
    let raw = Path::new(path);
    let candidate = if raw.is_absolute() {
        raw.to_path_buf()
    } else {
        workspace_root.join(bot_folder.unwrap_or(bot)).join(raw)
    };
    let canonical_root = std::fs::canonicalize(workspace_root)
        .map_err(|_| "the Hosted Workspace root is unavailable".to_owned())?;
    let canonical = std::fs::canonicalize(&candidate).map_err(|_| {
        format!(
            "upload refused: {:?} does not exist in the Hosted Workspace",
            clean_line(path, 120)
        )
    })?;
    if !canonical.starts_with(&canonical_root) {
        return Err(format!(
            "upload refused: {:?} is outside the Hosted Workspace",
            clean_line(path, 120)
        ));
    }
    // The browser profile holds cookies, tokens, and saved logins. A Bot must
    // not read a credential file into a page by uploading it.
    if canonical
        .strip_prefix(&canonical_root)
        .is_ok_and(|relative| {
            relative
                .components()
                .any(|component| component.as_os_str() == ".browser")
        })
    {
        return Err(format!(
            "upload refused: {:?} is inside a browser profile directory",
            clean_line(path, 120)
        ));
    }
    let metadata = std::fs::metadata(&canonical)
        .map_err(|_| format!("upload refused: {:?} cannot be read", clean_line(path, 120)))?;
    if !metadata.is_file() {
        return Err(format!(
            "upload refused: {:?} is not a regular file",
            clean_line(path, 120)
        ));
    }
    Ok(canonical)
}

/// Builds the tab list a snapshot header shows.
fn tab_infos(pages: &[PageTarget], current_id: &str) -> Vec<TabInfo> {
    pages
        .iter()
        .enumerate()
        .map(|(index, page)| TabInfo {
            index,
            title: page.title.clone(),
            url: page.url.clone(),
            current: page.id == current_id,
        })
        .collect()
}

/// One key chord split into CDP key events.
struct KeyChord {
    events: Vec<Value>,
}

impl KeyChord {
    fn events(&self) -> Vec<Value> {
        self.events.clone()
    }
}

/// Parses a key or chord such as `Enter`, `ctrl+a`, or `Meta+L`.
fn parse_key_chord(input: &str) -> Result<KeyChord, String> {
    let trimmed = input.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_BROWSER_KEY_BYTES {
        return Err("a key chord is 1 through 64 bytes".to_owned());
    }
    // Keep a literal `+` key unambiguous: `"+"` is the key itself, and
    // `"Ctrl++"` ends in that key rather than in an empty modifier part.
    let parts: Vec<&str> = if trimmed == "+" {
        vec!["+"]
    } else if let Some(modifiers) = trimmed.strip_suffix("++") {
        modifiers
            .split('+')
            .map(str::trim)
            .chain(std::iter::once("+"))
            .collect()
    } else {
        trimmed.split('+').map(str::trim).collect()
    };
    if parts.iter().any(|part| part.is_empty()) {
        return Err(format!("invalid key chord {input:?}"));
    }
    let mut modifiers = 0u32;
    let mut key_name = None;
    for (index, part) in parts.iter().enumerate() {
        let lower = part.to_ascii_lowercase();
        let modifier = match lower.as_str() {
            "alt" | "option" => Some(1),
            "ctrl" | "control" => Some(2),
            "meta" | "cmd" | "command" | "super" => Some(4),
            "shift" => Some(8),
            _ => None,
        };
        match modifier {
            Some(bit) if index + 1 < parts.len() => modifiers |= bit,
            Some(_) => {
                return Err(format!(
                    "invalid key chord {input:?}: a modifier needs a key after it"
                ));
            }
            None if index + 1 == parts.len() => key_name = Some(*part),
            None => {
                return Err(format!(
                    "invalid key chord {input:?}: only the last part is a key"
                ));
            }
        }
    }
    let key = key_name.ok_or_else(|| format!("invalid key chord {input:?}"))?;
    let spec = key_properties(key, modifiers)?;
    let mut events = Vec::new();
    if let (Some(text), Some(unmodified_text)) = (spec.text, spec.unmodified_text) {
        events.push(json!({
            "type": "keyDown",
            "key": spec.key,
            "code": spec.code,
            "windowsVirtualKeyCode": spec.key_code,
            "nativeVirtualKeyCode": spec.key_code,
            "modifiers": modifiers,
            "text": text,
            "unmodifiedText": unmodified_text
        }));
    } else {
        events.push(json!({
            "type": "rawKeyDown",
            "key": spec.key,
            "code": spec.code,
            "windowsVirtualKeyCode": spec.key_code,
            "nativeVirtualKeyCode": spec.key_code,
            "modifiers": modifiers
        }));
    }
    events.push(json!({
        "type": "keyUp",
        "key": spec.key,
        "code": spec.code,
        "windowsVirtualKeyCode": spec.key_code,
        "nativeVirtualKeyCode": spec.key_code,
        "modifiers": modifiers
    }));
    Ok(KeyChord { events })
}

/// One key's CDP event properties.
struct KeySpec {
    key: &'static str,
    code: &'static str,
    key_code: u32,
    text: Option<&'static str>,
    unmodified_text: Option<&'static str>,
}

/// Returns the CDP key properties for one key.
///
/// Text is produced only when Alt, Ctrl, and Meta are all absent: Shift keeps
/// its uppercase letter or shifted punctuation instead of suppressing input.
fn key_properties(key: &str, modifiers: u32) -> Result<KeySpec, String> {
    let printable = modifiers & 0b0111 == 0;
    let shift = modifiers & 8 != 0;
    let simple = |key: &'static str, code: &'static str, key_code: u32| KeySpec {
        key,
        code,
        key_code,
        text: None,
        unmodified_text: None,
    };
    let named = match key.to_ascii_lowercase().as_str() {
        "enter" | "return" => Some(KeySpec {
            key: "Enter",
            code: "Enter",
            key_code: 13,
            text: printable.then_some("\r"),
            unmodified_text: printable.then_some("\r"),
        }),
        "tab" => Some(simple("Tab", "Tab", 9)),
        "escape" | "esc" => Some(simple("Escape", "Escape", 27)),
        "backspace" => Some(simple("Backspace", "Backspace", 8)),
        "delete" => Some(simple("Delete", "Delete", 46)),
        "insert" => Some(simple("Insert", "Insert", 45)),
        "home" => Some(simple("Home", "Home", 36)),
        "end" => Some(simple("End", "End", 35)),
        "pageup" => Some(simple("PageUp", "PageUp", 33)),
        "pagedown" => Some(simple("PageDown", "PageDown", 34)),
        "arrowup" | "up" => Some(simple("ArrowUp", "ArrowUp", 38)),
        "arrowdown" | "down" => Some(simple("ArrowDown", "ArrowDown", 40)),
        "arrowleft" | "left" => Some(simple("ArrowLeft", "ArrowLeft", 37)),
        "arrowright" | "right" => Some(simple("ArrowRight", "ArrowRight", 39)),
        "space" | " " => Some(KeySpec {
            key: " ",
            code: "Space",
            key_code: 32,
            text: printable.then_some(" "),
            unmodified_text: printable.then_some(" "),
        }),
        _ => None,
    };
    if let Some(found) = named {
        return Ok(found);
    }
    if key.len() >= 2
        && key.len() <= 3
        && (key.starts_with('f') || key.starts_with('F'))
        && let Ok(number) = key[1..].parse::<u32>()
        && (1..=12).contains(&number)
    {
        let names = [
            "F1", "F2", "F3", "F4", "F5", "F6", "F7", "F8", "F9", "F10", "F11", "F12",
        ];
        let codes = [
            "F1", "F2", "F3", "F4", "F5", "F6", "F7", "F8", "F9", "F10", "F11", "F12",
        ];
        let index = (number - 1) as usize;
        return Ok(simple(names[index], codes[index], 111 + number));
    }
    let mut chars = key.chars();
    let Some(character) = chars.next() else {
        return Err("a key chord needs a key".to_owned());
    };
    if chars.next().is_some() {
        return Err(format!(
            "unsupported key {key:?}; use Enter, Tab, Escape, arrows, F1-F12, or one printable ASCII character"
        ));
    }
    if character == ' ' {
        return Ok(KeySpec {
            key: " ",
            code: "Space",
            key_code: 32,
            text: printable.then_some(" "),
            unmodified_text: printable.then_some(" "),
        });
    }
    if character.is_ascii_alphabetic() {
        let (upper, lower, code, key_code) = letter_properties(character.to_ascii_uppercase())?;
        let key_character = if shift || character.is_ascii_uppercase() {
            upper
        } else {
            lower
        };
        let text = printable.then_some(key_character);
        return Ok(KeySpec {
            key: key_character,
            code,
            key_code,
            text,
            unmodified_text: text.map(|_| lower),
        });
    }
    if let Some((base, shifted, code, key_code)) = symbol_properties(character) {
        let key_character = if shift || shifted.starts_with(character) {
            shifted
        } else {
            base
        };
        let text = printable.then_some(key_character);
        return Ok(KeySpec {
            key: key_character,
            code,
            key_code,
            text,
            unmodified_text: text.map(|_| base),
        });
    }
    Err(format!(
        "unsupported key {key:?}; use Enter, Tab, Escape, arrows, F1-F12, or one printable ASCII character"
    ))
}

/// Returns `(uppercase, lowercase, code, virtual-key)` for one ASCII letter.
fn letter_properties(
    upper: char,
) -> Result<(&'static str, &'static str, &'static str, u32), String> {
    Ok(match upper {
        'A' => ("A", "a", "KeyA", 65),
        'B' => ("B", "b", "KeyB", 66),
        'C' => ("C", "c", "KeyC", 67),
        'D' => ("D", "d", "KeyD", 68),
        'E' => ("E", "e", "KeyE", 69),
        'F' => ("F", "f", "KeyF", 70),
        'G' => ("G", "g", "KeyG", 71),
        'H' => ("H", "h", "KeyH", 72),
        'I' => ("I", "i", "KeyI", 73),
        'J' => ("J", "j", "KeyJ", 74),
        'K' => ("K", "k", "KeyK", 75),
        'L' => ("L", "l", "KeyL", 76),
        'M' => ("M", "m", "KeyM", 77),
        'N' => ("N", "n", "KeyN", 78),
        'O' => ("O", "o", "KeyO", 79),
        'P' => ("P", "p", "KeyP", 80),
        'Q' => ("Q", "q", "KeyQ", 81),
        'R' => ("R", "r", "KeyR", 82),
        'S' => ("S", "s", "KeyS", 83),
        'T' => ("T", "t", "KeyT", 84),
        'U' => ("U", "u", "KeyU", 85),
        'V' => ("V", "v", "KeyV", 86),
        'W' => ("W", "w", "KeyW", 87),
        'X' => ("X", "x", "KeyX", 88),
        'Y' => ("Y", "y", "KeyY", 89),
        'Z' => ("Z", "z", "KeyZ", 90),
        _ => return Err(format!("unsupported key {upper:?}")),
    })
}

/// Returns `(unshifted, shifted, code, virtual-key)` for one US-layout digit
/// or punctuation key.
fn symbol_properties(character: char) -> Option<(&'static str, &'static str, &'static str, u32)> {
    Some(match character {
        '0' | ')' => ("0", ")", "Digit0", 48),
        '1' | '!' => ("1", "!", "Digit1", 49),
        '2' | '@' => ("2", "@", "Digit2", 50),
        '3' | '#' => ("3", "#", "Digit3", 51),
        '4' | '$' => ("4", "$", "Digit4", 52),
        '5' | '%' => ("5", "%", "Digit5", 53),
        '6' | '^' => ("6", "^", "Digit6", 54),
        '7' | '&' => ("7", "&", "Digit7", 55),
        '8' | '*' => ("8", "*", "Digit8", 56),
        '9' | '(' => ("9", "(", "Digit9", 57),
        '`' | '~' => ("`", "~", "Backquote", 192),
        '-' | '_' => ("-", "_", "Minus", 189),
        '=' | '+' => ("=", "+", "Equal", 187),
        '[' | '{' => ("[", "{", "BracketLeft", 219),
        ']' | '}' => ("]", "}", "BracketRight", 221),
        '\\' | '|' => ("\\", "|", "Backslash", 220),
        ';' | ':' => (";", ":", "Semicolon", 186),
        '\'' | '"' => ("'", "\"", "Quote", 222),
        ',' | '<' => (",", "<", "Comma", 188),
        '.' | '>' => (".", ">", "Period", 190),
        '/' | '?' => ("/", "?", "Slash", 191),
        _ => return None,
    })
}

/// Returns the unavailable-CDP error with fallback advice.
fn unavailable(detail: &str) -> String {
    format!(
        "browser tools are unavailable: Chromium's DevTools pipe did not answer ({}); try another available tool or strategy for the page, or ask the User to take control of the Screen",
        truncate(detail, 160)
    )
}

/// Returns the no-page-target error with fallback advice.
fn no_page_target() -> String {
    "browser tools are unavailable: the Hosted browser has no open page target (it may have crashed or closed); try another available tool or ask the User to reopen the browser".to_owned()
}

/// Returns whether a snapshot origin and URL are a valid HTTPS page for a
/// Vault fill.
fn valid_https_origin(origin: &str, url: &str) -> bool {
    origin.starts_with("https://")
        && origin != "https://"
        && origin != "null"
        && url.starts_with("https://")
}

/// Returns whether a snapshot origin and URL are a valid HTTPS page or a valid
/// `http://` page for an approved non-card Vault fill.
fn valid_http_or_https_origin(origin: &str, url: &str) -> bool {
    if origin == "null" || origin.is_empty() {
        return false;
    }
    let https =
        origin.starts_with("https://") && origin != "https://" && url.starts_with("https://");
    let http = origin.starts_with("http://") && origin != "http://" && url.starts_with("http://");
    https || http
}

/// Returns whether an expected origin is a usable `http://` origin.
fn valid_http_origin(origin: &str) -> bool {
    origin.starts_with("http://")
        && origin != "http://"
        && !origin
            .chars()
            .any(|character| character.is_whitespace() || character.is_control())
}

/// Returns the recoverable stale-snapshot error.
fn stale_snapshot(target: Option<&str>) -> String {
    match target {
        Some(target) => format!(
            "STALE_SNAPSHOT: {target} is not in the latest browser snapshot; call browser_snapshot again because the page may have changed"
        ),
        None => {
            "STALE_SNAPSHOT: the page context is gone; call browser_snapshot again before acting"
                .to_owned()
        }
    }
}

/// Truncates text to a bounded single-line message.
fn truncate(text: &str, max_chars: usize) -> String {
    let single = text.replace(['\n', '\r'], " ");
    let trimmed = single.trim();
    if trimmed.chars().count() <= max_chars {
        trimmed.to_owned()
    } else {
        let mut output: String = trimmed.chars().take(max_chars.saturating_sub(1)).collect();
        output.push('…');
        output
    }
}

/// Sanitizes one display field in an error or result line.
fn clean_line(text: &str, max_chars: usize) -> String {
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    truncate(&collapsed, max_chars)
}

/// Shortens one URL in an error message.
fn truncated_url(url: &str) -> String {
    truncate(url, 120)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_chords_become_cdp_key_events() {
        let enter = parse_key_chord("Enter").unwrap();
        let events = enter.events();
        assert_eq!(events.len(), 2);
        assert_eq!(events[0]["type"], "keyDown");
        assert_eq!(events[0]["key"], "Enter");
        assert_eq!(events[0]["windowsVirtualKeyCode"], 13);
        assert_eq!(events[0]["text"], "\r");
        assert_eq!(events[0]["unmodifiedText"], "\r");
        assert_eq!(events[1]["type"], "keyUp");

        let chord = parse_key_chord("ctrl+a").unwrap();
        let events = chord.events();
        assert_eq!(events[0]["type"], "rawKeyDown");
        assert_eq!(events[0]["modifiers"], 2);
        assert_eq!(events[0]["key"], "a");
        assert!(events[0].get("text").is_none());

        // Shift keeps the shifted character instead of suppressing input.
        for (input, key, code, vk, text, unmodified) in [
            ("Shift+A", "A", "KeyA", 65, "A", "a"),
            ("shift+a", "A", "KeyA", 65, "A", "a"),
            ("a", "a", "KeyA", 65, "a", "a"),
            ("Shift+1", "!", "Digit1", 49, "!", "1"),
            ("?", "?", "Slash", 191, "?", "/"),
        ] {
            let chord = parse_key_chord(input).unwrap();
            let events = chord.events();
            assert_eq!(events[0]["type"], "keyDown", "{input}");
            assert_eq!(events[0]["key"], key, "{input}");
            assert_eq!(events[0]["code"], code, "{input}");
            assert_eq!(events[0]["windowsVirtualKeyCode"], vk, "{input}");
            assert_eq!(events[0]["text"], text, "{input}");
            assert_eq!(events[0]["unmodifiedText"], unmodified, "{input}");
        }
        let shifted = parse_key_chord("Shift+A").unwrap().events();
        assert_eq!(shifted[0]["modifiers"], 8);
        let ctrl_shift = parse_key_chord("ctrl+shift+a").unwrap().events();
        assert_eq!(ctrl_shift[0]["type"], "rawKeyDown");
        assert!(ctrl_shift[0].get("text").is_none());

        // A literal plus key is unambiguous both alone and as a chord tail.
        let plus = parse_key_chord("+").unwrap().events();
        assert_eq!(plus[0]["key"], "+");
        assert_eq!(plus[0]["code"], "Equal");
        assert_eq!(plus[0]["text"], "+");
        let ctrl_plus = parse_key_chord("Ctrl++").unwrap().events();
        assert_eq!(ctrl_plus[0]["type"], "rawKeyDown");
        assert_eq!(ctrl_plus[0]["modifiers"], 2);
        assert_eq!(ctrl_plus[0]["key"], "+");
        assert!(ctrl_plus[0].get("text").is_none());

        assert!(parse_key_chord("ctrl+").is_err());
        assert!(parse_key_chord("not-a-key").is_err());
        assert!(parse_key_chord("a b").is_err());
        assert!(parse_key_chord("Enter+Tab").is_err());
        assert!(parse_key_chord("\u{00e9}").is_err());
    }

    #[test]
    fn upload_paths_stay_inside_the_workspace() {
        let root = tempfile::tempdir().expect("a temporary workspace");
        let bot = root.path().join("bot-1");
        std::fs::create_dir_all(&bot).expect("the Bot folder");
        std::fs::write(bot.join("notes.txt"), b"hello").expect("a file");
        let profile = bot.join(".browser");
        std::fs::create_dir_all(&profile).expect("the browser profile folder");
        std::fs::write(profile.join("Cookies"), b"session cookie").expect("a profile file");
        let outside = tempfile::tempdir().expect("another folder");
        std::fs::write(outside.path().join("private.txt"), b"secret").expect("an outside file");
        assert_eq!(
            resolve_upload_path(root.path(), "bot-1", None, "notes.txt").unwrap(),
            std::fs::canonicalize(bot.join("notes.txt")).unwrap()
        );
        assert_eq!(
            resolve_upload_path(
                root.path(),
                "bot-1",
                None,
                bot.join("notes.txt").to_str().unwrap()
            )
            .unwrap(),
            std::fs::canonicalize(bot.join("notes.txt")).unwrap()
        );
        let outside_path = outside.path().join("private.txt");
        assert!(
            resolve_upload_path(root.path(), "bot-1", None, outside_path.to_str().unwrap())
                .unwrap_err()
                .contains("outside the Hosted Workspace")
        );
        assert!(resolve_upload_path(root.path(), "bot-1", None, "../bot-2/x").is_err());
        assert!(resolve_upload_path(root.path(), "bot-1", None, "missing.txt").is_err());
        let refused =
            resolve_upload_path(root.path(), "bot-1", None, ".browser/Cookies").unwrap_err();
        assert!(
            refused.contains("browser profile"),
            "the browser profile must never be uploaded: {refused}"
        );
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&outside_path, bot.join("link.txt")).expect("a symlink");
            assert!(resolve_upload_path(root.path(), "bot-1", None, "link.txt").is_err());
        }
    }

    #[test]
    fn a_relative_upload_uses_the_bots_locked_folder() {
        let root = tempfile::tempdir().expect("a temporary workspace");
        let scout = root.path().join("Scout");
        std::fs::create_dir_all(&scout).expect("the Bot folder");
        std::fs::write(scout.join("report.pdf"), b"%PDF-1.7").expect("a file");
        let bot = "01890a5d-ac96-774b-bcce-b302099a8057";

        assert_eq!(
            resolve_upload_path(root.path(), bot, Some("Scout"), "report.pdf").unwrap(),
            std::fs::canonicalize(scout.join("report.pdf")).unwrap()
        );
        // A file that exists only under the Bot's UUID folder is not found
        // once the locked folder names the Bot's directory.
        let uuid_folder = root.path().join(bot);
        std::fs::create_dir_all(&uuid_folder).expect("the UUID folder");
        std::fs::write(uuid_folder.join("uuid-only.pdf"), b"x").expect("a UUID file");
        assert!(resolve_upload_path(root.path(), bot, Some("Scout"), "uuid-only.pdf").is_err());
        assert!(resolve_upload_path(root.path(), bot, Some("Scout"), "missing.pdf").is_err());
    }

    #[test]
    fn the_action_validator_refuses_out_of_bounds_fields() {
        assert!(validate_browser_action(&BrowserAction::Back).is_ok());
        assert!(
            validate_browser_action(&BrowserAction::Click {
                target: "@e1".to_owned()
            })
            .is_ok()
        );
        assert!(
            validate_browser_action(&BrowserAction::Click {
                target: "not-a-ref".to_owned()
            })
            .is_err()
        );
        assert!(
            validate_browser_action(&BrowserAction::Scroll {
                direction: ScrollDirection::Down,
                amount: 0,
                target: None,
            })
            .is_err()
        );
        assert!(
            validate_browser_action(&BrowserAction::Scroll {
                direction: ScrollDirection::Down,
                amount: 11,
                target: Some("@e1".to_owned()),
            })
            .is_err()
        );
        assert!(
            validate_browser_action(&BrowserAction::Fill {
                target: "@e1".to_owned(),
                text: "x".repeat(MAX_TYPE_CHARS + 1),
            })
            .is_err()
        );
        assert!(
            validate_browser_action(&BrowserAction::SwitchTab {
                index: MAX_BROWSER_TABS as u32
            })
            .is_err()
        );
    }

    #[test]
    fn a_vault_fill_requires_a_real_https_page_origin() {
        assert!(valid_https_origin(
            "https://bank.example",
            "https://bank.example/login"
        ));
        assert!(!valid_https_origin(
            "http://bank.example",
            "http://bank.example/login"
        ));
        assert!(!valid_https_origin("https://", "https://"));
        assert!(!valid_https_origin("null", "about:blank"));
        assert!(!valid_https_origin("https://bank.example", "about:blank"));
        assert!(
            !valid_https_origin("https://bank.example", "blob:https://bank.example/id"),
            "a blob URL is not a valid HTTPS page for a Vault fill"
        );
        assert!(!valid_https_origin(
            "https://bank.example",
            "http://bank.example/x"
        ));
    }

    #[test]
    fn an_approved_http_fill_accepts_only_real_http_or_https_pages() {
        assert!(valid_http_or_https_origin(
            "https://bank.example",
            "https://bank.example/login"
        ));
        assert!(valid_http_or_https_origin(
            "http://127.0.0.1:8080",
            "http://127.0.0.1:8080/login"
        ));
        assert!(valid_http_or_https_origin(
            "http://clinic.example",
            "http://clinic.example/visit"
        ));
        assert!(valid_http_origin("http://127.0.0.1:8080"));
        assert!(!valid_http_origin("http://"));
        assert!(!valid_http_origin("https://bank.example"));
        assert!(!valid_http_origin("http://bad host"));
        for (origin, url) in [
            ("http://", "http://"),
            ("https://", "https://"),
            ("null", "about:blank"),
            ("null", "file:///tmp/secret.html"),
            ("null", "data:text/html,hi"),
            ("null", "blob:http://example.com/id"),
            ("null", "javascript:alert(1)"),
            ("", "http://example.com"),
            ("http://example.com", "https://example.com"),
            ("https://example.com", "http://example.com"),
            ("http://example.com", "about:blank"),
            ("https://example.com", "file:///tmp/secret.html"),
        ] {
            assert!(
                !valid_http_or_https_origin(origin, url),
                "{origin} / {url} must not be a valid fill page"
            );
        }
    }
}
