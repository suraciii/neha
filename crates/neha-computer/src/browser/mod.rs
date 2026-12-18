//! Hosted browser semantic tools over the Worker browser's loopback CDP port.
//!
//! The Hosted desktop's Chromium listens only on `127.0.0.1:<9220 + display>`
//! inside the Worker container. A [`BrowserSession`] belongs to one Bot and
//! keeps the page WebSocket and isolated-world execution context across tool
//! calls, so a snapshot's `@eN` refs remain valid for the next `browser_act`.
//! A navigation, tab switch, page change, or lost connection clears that
//! context and the next action refuses stale refs instead of guessing.

mod cdp;
#[cfg(test)]
mod cdp_tests;
mod script;
pub mod snapshot;

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use neha::computer::{
    BrowserAction, MAX_BROWSER_KEY_BYTES, MAX_BROWSER_PATH_BYTES, MAX_BROWSER_SELECT_CHARS,
    MAX_BROWSER_TABS, MAX_TYPE_CHARS, ScreenCommand, ScrollDirection, valid_browser_ref,
    validate_browser_url,
};
use serde::Serialize;
use serde_json::{Value, json};
use zeroize::Zeroizing;

use cdp::{COMMAND_TIMEOUT, CdpClient, CdpError, CdpHttp, PageTarget};
use snapshot::{FormattedSnapshot, SnapshotData, TabInfo};

/// How long `browser_navigate` waits for a page to reach `complete`.
const NAVIGATE_LOAD_TIMEOUT: Duration = Duration::from_secs(8);

/// How long one `Runtime.evaluate` call may take during navigation.
const NAVIGATE_POLL_TIMEOUT: Duration = Duration::from_secs(2);

/// How often the navigation wait polls the document's readiness.
const LOAD_POLL_INTERVAL: Duration = Duration::from_millis(100);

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
    port: u16,
    http: Option<CdpHttp>,
    client: Option<CdpClient>,
    target_id: Option<String>,
    context_id: Option<u64>,
    snapshot: Option<SnapshotState>,
}

impl BrowserSession {
    /// Creates a session for one Bot's loopback CDP port.
    #[must_use]
    pub fn new(port: u16) -> Self {
        Self {
            port,
            http: None,
            client: None,
            target_id: None,
            context_id: None,
            snapshot: None,
        }
    }

    /// Resets the session when the desktop moved to another display's port.
    fn reset(&mut self, port: u16) {
        self.port = port;
        self.http = None;
        self.client = None;
        self.target_id = None;
        self.context_id = None;
        self.snapshot = None;
    }

    /// Returns the loopback HTTP endpoint, building it lazily.
    fn http(&mut self) -> Result<CdpHttp, String> {
        if let Some(http) = &self.http {
            return Ok(http.clone());
        }
        let http = CdpHttp::new(self.port).map_err(|error| unavailable(self.port, &error))?;
        self.http = Some(http.clone());
        Ok(http)
    }

    /// Lists the page targets or reports CDP unavailable with fallback advice.
    async fn page_targets(&mut self) -> Result<Vec<PageTarget>, String> {
        let http = self.http()?;
        http.page_targets()
            .await
            .map_err(|error| unavailable(self.port, &error))
    }

    /// Ensures a page target and a live page WebSocket.
    async fn ensure_target(&mut self) -> Result<(PageTarget, Vec<PageTarget>), String> {
        let pages = self.page_targets().await?;
        if pages.is_empty() {
            self.client = None;
            self.context_id = None;
            self.snapshot = None;
            return Err(no_page_target());
        }
        let previous = self.target_id.clone();
        let index = previous
            .as_deref()
            .and_then(|id| pages.iter().position(|page| page.id == id))
            .unwrap_or(0);
        let target = pages[index].clone();
        if previous.as_deref() != Some(target.id.as_str()) {
            self.client = None;
            self.context_id = None;
            self.snapshot = None;
            self.target_id = Some(target.id.clone());
        }
        if self.client.is_none() {
            match CdpClient::connect(self.port, &target.id).await {
                Ok(client) => self.client = Some(client),
                Err(error) => {
                    return Err(unavailable(self.port, &error.to_string()));
                }
            }
        }
        Ok((target, pages))
    }

    /// Clears the current isolated-world context and snapshot validity.
    fn invalidate_page(&mut self) {
        self.context_id = None;
        self.snapshot = None;
    }

    /// Sends one CDP command, clearing a dead WebSocket and returning its result.
    async fn command_raw(&mut self, method: &str, params: Value) -> Result<Value, CdpError> {
        let Some(client) = self.client.as_mut() else {
            return Err(CdpError::Transport(
                "the browser connection is closed".to_owned(),
            ));
        };
        let result = client.call(method, params, COMMAND_TIMEOUT).await;
        if matches!(&result, Err(error) if error.is_transport()) {
            self.client = None;
        }
        result
    }

    /// Sends one CDP command with parameters already serialized in a clearing
    /// buffer, so secret material never enters an ordinary `Value`.
    async fn command_raw_serialized(
        &mut self,
        method: &str,
        params: Zeroizing<String>,
    ) -> Result<Value, CdpError> {
        let Some(client) = self.client.as_mut() else {
            return Err(CdpError::Transport(
                "the browser connection is closed".to_owned(),
            ));
        };
        let result = client
            .call_serialized(method, params, COMMAND_TIMEOUT)
            .await;
        if matches!(&result, Err(error) if error.is_transport()) {
            self.client = None;
        }
        result
    }

    /// Sends one command and maps its failure to a readable message.
    async fn request(&mut self, method: &str, params: Value) -> Result<Value, String> {
        match self.command_raw(method, params).await {
            Ok(value) => Ok(value),
            Err(error) if error.is_transport() => Err(unavailable(self.port, &error.to_string())),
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
        let result = self
            .command_raw(
                "Runtime.evaluate",
                json!({
                    "expression": expression,
                    "contextId": context_id,
                    "returnByValue": true,
                    "awaitPromise": false,
                    "userGesture": true
                }),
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
        if let Some(context_id) = self.context_id {
            return Ok(context_id);
        }
        let tree = self
            .request("Page.getFrameTree", json!({}))
            .await
            .map_err(|error| self.stale_if_lost(error))?;
        let frame_id = tree
            .pointer("/frameTree/frame/id")
            .and_then(Value::as_str)
            .ok_or_else(|| "the browser did not report the page's main frame".to_owned())?
            .to_owned();
        let created = self
            .request(
                "Page.createIsolatedWorld",
                json!({
                    "frameId": frame_id,
                    "worldName": ISOLATED_WORLD,
                    "grantUniveralAccess": false
                }),
            )
            .await
            .map_err(|error| self.stale_if_lost(error))?;
        let context_id = created
            .get("executionContextId")
            .and_then(Value::as_u64)
            .ok_or_else(|| "the browser did not create an isolated world".to_owned())?;
        match self.evaluate_isolated(script::INSTALL, context_id).await {
            Ok(Value::Bool(true)) => {}
            Ok(_) => {
                return Err("the browser isolated world did not install its helper".to_owned());
            }
            Err(error) if error.context_lost() => {
                return Err(stale_snapshot(None));
            }
            Err(error) if error.is_transport() => {
                self.client = None;
                return Err(unavailable(self.port, &error.to_string()));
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
            Err(error) if error.is_transport() => Err(unavailable(self.port, &error.to_string())),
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
                    return Err(unavailable(self.port, &error.to_string()));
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
    port: u16,
    command: &ScreenCommand,
) -> Result<String, String> {
    if session.port != port {
        session.reset(port);
    }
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

/// Reads Chromium's `/json/version` answer from a loopback CDP port.
///
/// The desktop integration test and a health probe use this to prove the
/// browser endpoint is listening only on the expected loopback address.
///
/// # Errors
///
/// Returns a readable message when the endpoint does not answer.
pub async fn cdp_version(port: u16) -> Result<Value, String> {
    let http = CdpHttp::new(port).map_err(|error| unavailable(port, &error))?;
    http.version()
        .await
        .map_err(|error| unavailable(port, &error))
}

impl BrowserSession {
    /// Opens one URL, waits for it to settle, and returns its final URL/title.
    async fn navigate(&mut self, url: &str) -> Result<String, String> {
        let _ = self.ensure_target().await?;
        self.invalidate_page();
        let result = match self.command_raw("Page.navigate", json!({"url": url})).await {
            Ok(result) => result,
            Err(error) if error.is_transport() => {
                return Err(unavailable(self.port, &error.to_string()));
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
        let (final_url, title, loaded) = self.wait_for_load().await?;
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

    /// Waits until the document reports `complete` or the bounded timeout ends.
    async fn wait_for_load(&mut self) -> Result<(String, String, bool), String> {
        let deadline = Instant::now() + NAVIGATE_LOAD_TIMEOUT;
        let mut last_error: Option<String>;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            let poll_timeout = remaining
                .min(NAVIGATE_POLL_TIMEOUT)
                .max(Duration::from_millis(200));
            let result = match self.client.as_mut() {
                Some(client) => {
                    client
                        .call(
                            "Runtime.evaluate",
                            json!({
                                "expression": "({ready: document.readyState, url: location.href, title: document.title})",
                                "returnByValue": true,
                                "awaitPromise": false
                            }),
                            poll_timeout,
                        )
                        .await
                }
                None => {
                    return Err(unavailable(
                        self.port,
                        "the browser connection closed while the page loaded",
                    ));
                }
            };
            match result {
                Ok(result) if result.get("exceptionDetails").is_some() => {
                    last_error = Some("the page could not be inspected while loading".to_owned());
                }
                Ok(result) => {
                    let value = result
                        .get("result")
                        .and_then(|remote| remote.get("value"))
                        .cloned()
                        .unwrap_or(Value::Null);
                    let ready = value.get("ready").and_then(Value::as_str).unwrap_or("");
                    let url = value
                        .get("url")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned();
                    let title = value
                        .get("title")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned();
                    if ready == "complete" {
                        return Ok((url, title, true));
                    }
                    if Instant::now() >= deadline {
                        return Ok((url, title, false));
                    }
                    last_error = None;
                }
                Err(error) if error.context_lost() => {
                    if Instant::now() >= deadline {
                        return Err(format!(
                            "the browser opened the page but its document did not settle within {}s",
                            NAVIGATE_LOAD_TIMEOUT.as_secs()
                        ));
                    }
                    tokio::time::sleep(LOAD_POLL_INTERVAL).await;
                    continue;
                }
                Err(error) if error.is_transport() => {
                    self.client = None;
                    return Err(unavailable(self.port, &error.to_string()));
                }
                Err(error) => {
                    last_error = Some(error.to_string());
                }
            }
            if Instant::now() >= deadline {
                return Err(match last_error {
                    Some(detail) => format!(
                        "the page did not finish loading within {}s: {}",
                        NAVIGATE_LOAD_TIMEOUT.as_secs(),
                        truncate(&detail, 160)
                    ),
                    None => format!(
                        "the page did not finish loading within {}s",
                        NAVIGATE_LOAD_TIMEOUT.as_secs()
                    ),
                });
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
            BrowserAction::FillSecret { target, text } => self.fill_secret(target, text).await,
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
                "fill_secret refused: the page is not on a valid HTTPS origin; Vault secrets are filled only into HTTPS pages".to_owned()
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
                        unavailable(self.port, &error.to_string())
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
        let value = self.eval_action(&expression, false).await?;
        Self::script_ok("select", &value, Some(target))?;
        Ok(format!("selected {value:?} on {target}"))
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
                    unavailable(self.port, &error.to_string())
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
        self.request(
            "DOM.setFileInputFiles",
            json!({"files": [file_path], "objectId": object_id}),
        )
        .await
        .map_err(|error| format!("upload failed: {error}"))?;
        // Release the remote file-input object after the upload so a long
        // session does not retain page objects on every upload.
        let _ = self
            .command_raw("Runtime.releaseObject", json!({"objectId": object_id}))
            .await;
        Ok(format!("uploaded {file_name:?} to {target}"))
    }

    /// Blindly fills a Vault secret into an HTTPS control after origin checks.
    async fn fill_secret(&mut self, target: &str, secret: &str) -> Result<String, String> {
        self.require_ref(target)?;
        let (origin, url) = {
            let snapshot = self.require_snapshot()?;
            (snapshot.origin.clone(), snapshot.url.clone())
        };
        if !valid_https_origin(&origin, &url) {
            return Err(Self::script_error("fill_secret", "NOT_HTTPS", Some(target)));
        }
        // The expression, its serialized parameters, and the JSON-RPC request
        // are clearing buffers; no copy of the secret enters a `serde_json`
        // value or an ordinary `String`.
        let expression = script::secret_call_expression(target, &origin, secret);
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
        let client = CdpClient::connect(self.port, &target.id)
            .await
            .map_err(|error| unavailable(self.port, &error.to_string()))?;
        self.client = Some(client);
        self.target_id = Some(target.id.clone());
        self.invalidate_page();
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
        self.invalidate_page();
        self.request("Page.navigateToHistoryEntry", json!({"entryId": entry_id}))
            .await?;
        let (url, title, loaded) = self.wait_for_load().await?;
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
    let parts: Vec<&str> = trimmed.split('+').collect();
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
    let (key, code, key_code, text) = key_properties(key, modifiers)?;
    let mut events = Vec::new();
    if text.is_some() {
        events.push(json!({
            "type": "keyDown",
            "key": key,
            "code": code,
            "windowsVirtualKeyCode": key_code,
            "nativeVirtualKeyCode": key_code,
            "modifiers": modifiers,
            "text": text.unwrap_or_default(),
            "unmodifiedText": text.unwrap_or_default()
        }));
    } else {
        events.push(json!({
            "type": "rawKeyDown",
            "key": key,
            "code": code,
            "windowsVirtualKeyCode": key_code,
            "nativeVirtualKeyCode": key_code,
            "modifiers": modifiers
        }));
    }
    events.push(json!({
        "type": "keyUp",
        "key": key,
        "code": code,
        "windowsVirtualKeyCode": key_code,
        "nativeVirtualKeyCode": key_code,
        "modifiers": modifiers
    }));
    Ok(KeyChord { events })
}

/// Returns `(key, code, virtual-key, optional text)` for one key.
fn key_properties(
    key: &str,
    modifiers: u32,
) -> Result<(&'static str, &'static str, u32, Option<&'static str>), String> {
    let named = match key.to_ascii_lowercase().as_str() {
        "enter" | "return" => Some(("Enter", "Enter", 13, None)),
        "tab" => Some(("Tab", "Tab", 9, None)),
        "escape" | "esc" => Some(("Escape", "Escape", 27, None)),
        "backspace" => Some(("Backspace", "Backspace", 8, None)),
        "delete" => Some(("Delete", "Delete", 46, None)),
        "insert" => Some(("Insert", "Insert", 45, None)),
        "home" => Some(("Home", "Home", 36, None)),
        "end" => Some(("End", "End", 35, None)),
        "pageup" => Some(("PageUp", "PageUp", 33, None)),
        "pagedown" => Some(("PageDown", "PageDown", 34, None)),
        "arrowup" | "up" => Some(("ArrowUp", "ArrowUp", 38, None)),
        "arrowdown" | "down" => Some(("ArrowDown", "ArrowDown", 40, None)),
        "arrowleft" | "left" => Some(("ArrowLeft", "ArrowLeft", 37, None)),
        "arrowright" | "right" => Some(("ArrowRight", "ArrowRight", 39, None)),
        "space" | " " => Some((" ", "Space", 32, Some(" "))),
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
        return Ok((names[index], codes[index], 111 + number, None));
    }
    let mut chars = key.chars();
    let Some(character) = chars.next() else {
        return Err("a key chord needs a key".to_owned());
    };
    if chars.next().is_some() {
        return Err(format!(
            "unsupported key {key:?}; use Enter, Tab, Escape, arrows, F1-F12, or one character"
        ));
    }
    let shift = modifiers & 8 != 0;
    let printable = if shift && character.is_ascii_lowercase() {
        character.to_ascii_uppercase()
    } else {
        character
    };
    let key_text: &'static str = match printable {
        'a'..='z' | 'A'..='Z' => match printable.to_ascii_lowercase() {
            'a' => "a",
            'b' => "b",
            'c' => "c",
            'd' => "d",
            'e' => "e",
            'f' => "f",
            'g' => "g",
            'h' => "h",
            'i' => "i",
            'j' => "j",
            'k' => "k",
            'l' => "l",
            'm' => "m",
            'n' => "n",
            'o' => "o",
            'p' => "p",
            'q' => "q",
            'r' => "r",
            's' => "s",
            't' => "t",
            'u' => "u",
            'v' => "v",
            'w' => "w",
            'x' => "x",
            'y' => "y",
            'z' => "z",
            _ => "",
        },
        '0'..='9' => match printable {
            '0' => "0",
            '1' => "1",
            '2' => "2",
            '3' => "3",
            '4' => "4",
            '5' => "5",
            '6' => "6",
            '7' => "7",
            '8' => "8",
            '9' => "9",
            _ => "",
        },
        ' ' => " ",
        _ => return Err(format!("unsupported key {key:?}")),
    };
    let (code, vk, text) = if key_text.len() == 1
        && key_text
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic())
    {
        let upper = key_text.to_ascii_uppercase();
        let code = match upper.as_str() {
            "A" => "KeyA",
            "B" => "KeyB",
            "C" => "KeyC",
            "D" => "KeyD",
            "E" => "KeyE",
            "F" => "KeyF",
            "G" => "KeyG",
            "H" => "KeyH",
            "I" => "KeyI",
            "J" => "KeyJ",
            "K" => "KeyK",
            "L" => "KeyL",
            "M" => "KeyM",
            "N" => "KeyN",
            "O" => "KeyO",
            "P" => "KeyP",
            "Q" => "KeyQ",
            "R" => "KeyR",
            "S" => "KeyS",
            "T" => "KeyT",
            "U" => "KeyU",
            "V" => "KeyV",
            "W" => "KeyW",
            "X" => "KeyX",
            "Y" => "KeyY",
            "Z" => "KeyZ",
            _ => "",
        };
        let vk = u32::from(upper.as_bytes()[0]);
        (
            code,
            vk,
            if modifiers & 0b1110 == 0 {
                Some(key_text)
            } else {
                None
            },
        )
    } else if key_text.len() == 1 && key_text.chars().next().is_some_and(|c| c.is_ascii_digit()) {
        let code = match key_text {
            "0" => "Digit0",
            "1" => "Digit1",
            "2" => "Digit2",
            "3" => "Digit3",
            "4" => "Digit4",
            "5" => "Digit5",
            "6" => "Digit6",
            "7" => "Digit7",
            "8" => "Digit8",
            "9" => "Digit9",
            _ => "",
        };
        let vk = u32::from(key_text.as_bytes()[0]);
        (
            code,
            vk,
            if modifiers & 0b1110 == 0 {
                Some(key_text)
            } else {
                None
            },
        )
    } else {
        (
            "Space",
            32,
            if modifiers & 0b1110 == 0 {
                Some(" ")
            } else {
                None
            },
        )
    };
    // The key must keep the character the caller pressed when Shift is held.
    let _ = (printable, shift);
    Ok((key_text, code, vk, text))
}

/// Returns the unavailable-CDP error with fallback advice.
fn unavailable(port: u16, detail: &str) -> String {
    format!(
        "browser tools are unavailable: Chromium's loopback CDP endpoint on 127.0.0.1:{port} did not answer ({}); try another available tool or strategy for the page, or ask the User to take over the Screen",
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
        && !url.is_empty()
        && url != "about:blank"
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
        assert_eq!(events[0]["type"], "rawKeyDown");
        assert_eq!(events[0]["key"], "Enter");
        assert_eq!(events[0]["windowsVirtualKeyCode"], 13);
        assert_eq!(events[1]["type"], "keyUp");

        let chord = parse_key_chord("ctrl+a").unwrap();
        let events = chord.events();
        assert_eq!(events[0]["modifiers"], 2);
        assert_eq!(events[0]["key"], "a");
        assert!(events[0].get("text").is_none());
        assert!(parse_key_chord("ctrl+").is_err());
        assert!(parse_key_chord("not-a-key").is_err());
        assert!(parse_key_chord("a b").is_err());
        assert!(parse_key_chord("Enter+Tab").is_err());
    }

    #[test]
    fn upload_paths_stay_inside_the_workspace() {
        let root = tempfile::tempdir().expect("a temporary workspace");
        let bot = root.path().join("bot-1");
        std::fs::create_dir_all(&bot).expect("the Bot folder");
        std::fs::write(bot.join("notes.txt"), b"hello").expect("a file");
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
    }
}
