//! Application observation and action execution over one helper connection.
//!
//! This module owns the Neha-side element reference map (`@obs-N:e<id>`), fuzzy
//! query filtering, bounded tree qualification and screenshot decoding, and
//! the translation from the normalized [`AppAction`] wire type into the DSH
//! helper's native operations.

use std::collections::HashMap;

use base64::Engine as _;
use neha::computer::{
    APP_NOT_AUTHORIZED_CODE, AppAction, AppModifier, AppMouseButton, AppSelectionType,
    FOREGROUND_NOT_ALLOWED_CODE, MAX_TYPE_CHARS, PROTECTED_APP_REFUSAL, WindowPreview,
    canonical_app_id_for, protected_credential_app,
};
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncWrite};

use super::agent::{
    ActivityMark, ActivityWindow, AppIdentity, BotAppState, Bounds, ElementInfo,
    MAX_ACTIVITY_WINDOWS_PER_APP, MAX_APPS_PER_BOT, Observation, WindowInfo,
    protected_app_identity,
};
use super::connection::SharedConnection;
use super::protocol::{
    ClientConfig, MAX_OBSERVE_TEXT_BYTES, MAX_SCREENSHOT_PNG_BYTES, NativeError, Platform,
};

/// The parameters of one `app_observe` call.
pub(super) struct ObserveRequest<'a> {
    pub app: Option<&'a str>,
    pub window: Option<&'a str>,
    pub query: Option<&'a str>,
    pub show_diff: bool,
    pub include_menus: bool,
    pub screenshot: bool,
    pub preview: bool,
    pub max_elements: Option<u32>,
    pub authorized_app_id: Option<&'a str>,
}

/// Default accessibility depth used for every observation.
const MAX_DEPTH: u64 = 25;
/// Default element traversal limit when the Model omits `max_elements`.
const DEFAULT_MAX_ELEMENTS: u32 = 2000;
/// Largest traversal limit one call may request.
const MAX_OBSERVE_ELEMENTS: u32 = 5000;
/// Largest PNG dimension accepted from a single-window capture.
const MAX_PNG_EDGE: u32 = 16_384;
/// Largest clipboard byte budget passed to macOS `paste`.
const PASTE_MAX_CLIPBOARD_BYTES: u64 = 4 * 1024 * 1024;

/// The preview-only screenshot budget. This is passed directly to the shared
/// connection request; it never changes the helper's global screenshot timeout.
const PREVIEW_TIMEOUT_MS: u64 = 800;

/// One observation's Model output and independent User preview.
#[derive(Debug)]
pub(super) struct ObserveOutput {
    pub text: String,
    pub picture: Option<neha_computer::picture::Picture>,
    pub preview: Option<WindowPreview>,
    /// The preview request lost its shared connection. The agent must forget
    /// that connection so the next `app_windows` reconnects.
    pub connection_failed: bool,
}

/// One successful action's text and independent User preview.
#[derive(Debug)]
pub(super) struct ActionOutput {
    pub text: String,
    pub preview: Option<WindowPreview>,
    /// A preview-only failure must not turn a successful action into an error.
    pub connection_failed: bool,
}

async fn call<S>(
    connection: &SharedConnection<S>,
    config: &ClientConfig,
    method: &str,
    params: Value,
) -> Result<Value, NativeError>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    connection
        .request(method, params, config.request_timeout_ms(method))
        .await
}

fn invalid(message: impl Into<String>) -> NativeError {
    NativeError::refused("INVALID_ARGUMENT", message)
}

fn stale(message: impl Into<String>) -> NativeError {
    NativeError::refused("STALE_SNAPSHOT", message)
}

fn stale_app(message: impl Into<String>) -> NativeError {
    NativeError::refused("STALE_APP", message)
}

/// The refusal when Neha is asked to read or operate a credential application.
fn protected_app_refusal() -> NativeError {
    NativeError::refused("PROTECTED_APP", PROTECTED_APP_REFUSAL)
}

/// Returns whether one tracked application is a protected credential app.
fn protected_app_reason(state: &BotAppState, app_ref: &str) -> Option<&'static str> {
    let identity = state.app_identities.get(app_ref);
    let bundle = identity.and_then(|identity| identity.bundle_id.as_deref());
    let executable = identity.and_then(|identity| identity.executable.as_deref());
    protected_credential_app(bundle, executable, &app_name(state, app_ref))
}

/// Resolves one tracked application's native identity from the helper right
/// now.
///
/// The handle metadata recorded by `app_windows` is a convenience for names
/// and refs, never proof of what a handle points at now. Every authorization
/// and protection check re-reads the helper's identity so a replaced or reused
/// handle cannot inherit the old application's consent.
async fn live_app_identity<S>(
    connection: &SharedConnection<S>,
    state: &BotAppState,
    config: &ClientConfig,
    app_ref: &str,
) -> Result<Option<(Option<String>, String)>, NativeError>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let Some(selector) = state
        .selector_refs
        .iter()
        .find(|(_, reference)| reference.as_str() == app_ref)
        .map(|(selector, _)| selector.clone())
    else {
        return Ok(None);
    };
    let value = match call(connection, config, "getApp", json!({"selector": selector})).await {
        Ok(value) => value,
        Err(error) if error.fatal => return Err(error),
        Err(_) => return Ok(None),
    };
    let Some(object) = value.as_object() else {
        return Ok(None);
    };
    let name = string_field(object, "name")
        .filter(|name| !name.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| app_name(state, app_ref));
    let bundle = string_field(object, "bundleId");
    let executable = string_field(object, "executable").or_else(|| {
        (config.platform == Platform::Windows)
            .then(|| string_field(object, "identity"))
            .flatten()
    });
    let fresh_handle = string_field(object, "appHandle");
    let tracked_handle = state.app_refs.get(app_ref).map(String::as_str);
    if let (Some(fresh), Some(tracked)) = (fresh_handle, tracked_handle)
        && fresh != tracked
    {
        // The helper now names a different native handle for the same
        // selector: the application restarted or was replaced.
        return Err(stale_app(
            "the application handle changed since the observation; observe it again",
        ));
    }
    let canonical = canonical_app_id_for(bundle, executable, &name);
    if protected_credential_app(bundle, executable, &name).is_some() {
        return Err(protected_app_refusal());
    }
    Ok(Some((bundle.map(ToOwned::to_owned), canonical)))
}

/// Verifies one resolved target against the Space's authorization and the
/// credential-app protection rule before any helper call.
async fn authorize_app<S>(
    connection: &SharedConnection<S>,
    state: &BotAppState,
    config: &ClientConfig,
    app_ref: &str,
    authorized_app_id: Option<&str>,
) -> Result<(), NativeError>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    // The recorded metadata is only a fast first refusal; the native helper
    // is asked again for the identity the handle resolves to right now.
    if protected_app_reason(state, app_ref).is_some() {
        return Err(protected_app_refusal());
    }
    let live = live_app_identity(connection, state, config, app_ref).await?;
    let Some((_bundle, actual)) = live else {
        // An old Space sends no authorization and keeps its previous behavior;
        // a current Space requires an identity that can be re-verified.
        return match authorized_app_id {
            None => Ok(()),
            Some(_) => Err(NativeError::refused(
                APP_NOT_AUTHORIZED_CODE,
                "the application identity could not be re-verified at execution time",
            )),
        };
    };
    let Some(expected) = authorized_app_id else {
        return Ok(());
    };
    if actual != expected {
        return Err(NativeError::refused(
            APP_NOT_AUTHORIZED_CODE,
            format!(
                "this action targets application {actual:?}, but the user authorized {expected:?}"
            ),
        ));
    }
    // The identity recorded with the window list is the baseline this live
    // read must still match; a different application now behind the selector
    // is drift, not a new grant.
    if let Some(cached) = state
        .app_identities
        .get(app_ref)
        .map(|identity| identity.canonical_app_id.as_str())
        .filter(|cached| !cached.is_empty())
        && cached != actual
    {
        return Err(stale_app(
            "the application identity changed since the observation; observe it again",
        ));
    }
    Ok(())
}

fn require_object(value: &Value) -> Result<&serde_json::Map<String, Value>, NativeError> {
    value.as_object().ok_or_else(|| {
        NativeError::refused(
            "NATIVE_PROTOCOL",
            "the native helper returned a non-object result",
        )
    })
}

fn string_field<'a>(object: &'a serde_json::Map<String, Value>, key: &str) -> Option<&'a str> {
    object.get(key).and_then(Value::as_str)
}

fn parse_bounds(value: &Value) -> Option<Bounds> {
    let x = value.get("x")?.as_f64()?;
    let y = value.get("y")?.as_f64()?;
    let width = value.get("width")?.as_f64()?;
    let height = value.get("height")?.as_f64()?;
    (width.is_finite() && height.is_finite() && width > 0.0 && height > 0.0).then_some(Bounds {
        x,
        y,
        width,
        height,
    })
}

fn parse_window(value: &Value) -> Option<WindowInfo> {
    let id = value.get("windowId")?.as_str()?.to_owned();
    if id.is_empty() {
        return None;
    }
    let bounds = parse_bounds(value.get("bounds")?)?;
    let title = value
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let cache_only = value
        .get("cacheOnly")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    Some(WindowInfo {
        id,
        title,
        bounds,
        on_screen: value
            .get("isOnScreen")
            .and_then(Value::as_bool)
            .unwrap_or(true),
        on_current_space: value.get("onCurrentSpace").and_then(Value::as_bool),
        cache_only,
    })
}

fn update_window_maps(
    state: &mut BotAppState,
    app_ref: &str,
    windows: &[WindowInfo],
    selected: Option<&str>,
    exhaustive: bool,
) {
    let keep = |window: &WindowInfo| !window.cache_only || Some(window.id.as_str()) == selected;
    if exhaustive {
        let closed: Vec<String> = state
            .windows
            .iter()
            .filter(|(id, owner)| {
                owner.as_str() == app_ref
                    && !windows
                        .iter()
                        .any(|window| &window.id == *id && keep(window))
            })
            .map(|(id, _)| id.clone())
            .collect();
        for window in closed {
            state.windows.remove(&window);
            state.window_titles.remove(&window);
            state.preview_attempts.remove(&window);
        }
    }
    for window in windows.iter().filter(|window| keep(window)) {
        state.windows.insert(window.id.clone(), app_ref.to_owned());
        state.window_titles.insert(
            window.id.clone(),
            (!window.title.is_empty()).then(|| window.title.clone()),
        );
    }
    if !exhaustive {
        return;
    }
    // A window the application no longer reports is closed: its element
    // references and screenshot bindings are gone with it. Activity marks are
    // deliberately kept here: only an observation of the application's scope
    // (or the application itself exiting) consumes them.
    let closed: Vec<String> = state
        .observations
        .iter()
        .filter(|(_, observation)| {
            observation.app_ref == app_ref
                && observation.window_id.as_ref().is_some_and(|window| {
                    !windows
                        .iter()
                        .any(|candidate| &candidate.id == window && keep(candidate))
                })
        })
        .map(|(reference, _)| reference.clone())
        .collect();
    for reference in closed {
        state.observations.remove(&reference);
        state
            .latest_observation
            .retain(|_, latest| latest != &reference);
    }
}

fn geometry(windows: &[WindowInfo]) -> Vec<(String, f64, f64)> {
    windows
        .iter()
        .map(|window| (window.id.clone(), window.bounds.width, window.bounds.height))
        .collect()
}

/// Lists targetable applications and windows into the stable enriched record.
pub(super) async fn list_windows<S>(
    connection: &SharedConnection<S>,
    state: &mut BotAppState,
    config: &ClientConfig,
    query: Option<&str>,
) -> Result<Vec<Value>, NativeError>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let apps = call(connection, config, "listApps", json!({})).await?;
    let apps = apps.as_array().cloned().unwrap_or_default();
    // The running applications name every selector that is still alive.
    // References to applications that exited are forgotten before the
    // inventory is enriched, so an exited application cannot pin memory.
    let mut live_selectors = std::collections::HashSet::new();
    for app_row in &apps {
        let Some(app_object) = app_row.as_object() else {
            continue;
        };
        if app_object.get("isRunning").and_then(Value::as_bool) == Some(false) {
            continue;
        }
        let name = string_field(app_object, "name").unwrap_or_default();
        let id = string_field(app_object, "id");
        let pid = app_object.get("pid").and_then(Value::as_u64);
        if let Some(selector) = match (id, pid, name.is_empty()) {
            (Some(id), _, _) if !id.is_empty() => Some(id.to_owned()),
            (_, Some(pid), _) => Some(pid.to_string()),
            (_, _, false) => Some(name.to_owned()),
            _ => None,
        } {
            live_selectors.insert(selector);
        }
    }
    state.retain_live_apps(&live_selectors);
    // Linux and macOS verify each application by walking its parent chain, so
    // the inventory never takes a full process-table snapshot.
    let processes = crate::screen_backend::local::processes();
    let mut records = Vec::new();
    let mut seen_windows = std::collections::HashSet::new();
    for app_row in &apps {
        let Some(app_object) = app_row.as_object() else {
            continue;
        };
        if app_object.get("isRunning").and_then(Value::as_bool) == Some(false) {
            continue;
        }
        let name = string_field(app_object, "name").unwrap_or_default();
        let bundle_id = string_field(app_object, "bundleId");
        let identity = string_field(app_object, "identity");
        let executable = string_field(app_object, "executable").or_else(|| {
            (config.platform == Platform::Windows)
                .then(|| string_field(app_object, "identity"))
                .flatten()
        });
        let id = string_field(app_object, "id");
        let pid = app_object.get("pid").and_then(Value::as_u64);
        if protected_app_identity(name, bundle_id, identity, id)
            || protected_credential_app(bundle_id, executable, name).is_some()
        {
            continue;
        }
        // `listApps` names no window titles or ids, so a query that may name
        // a window still has to list each targetable application's windows.
        // The final record filter below matches app, window id, title, pid,
        // and bundle id; the inventory itself is still read once and the
        // process table is snapshotted once.
        if let Some(pid) = pid
            && !crate::screen_backend::local::pid_is_targetable_in(
                u32::try_from(pid).unwrap_or(u32::MAX),
                &processes,
            )
        {
            continue;
        }
        let selector = match (id, pid, name.is_empty()) {
            (Some(id), _, _) if !id.is_empty() => id.to_owned(),
            (_, Some(pid), _) => pid.to_string(),
            (_, _, false) => name.to_owned(),
            _ => continue,
        };
        let selected = match call(connection, config, "getApp", json!({"selector": selector})).await
        {
            Ok(value) => value,
            Err(error) if error.fatal => return Err(error),
            Err(error) => {
                tracing::debug!(
                    target: "neha::computer::dsh_cua",
                    code = %error.code,
                    "skipping application whose handle could not be acquired"
                );
                continue;
            }
        };
        let Some(selected_object) = selected.as_object() else {
            continue;
        };
        let Some(app_handle) = string_field(selected_object, "appHandle")
            .filter(|handle| !handle.is_empty())
            .map(ToOwned::to_owned)
        else {
            continue;
        };
        let resolved_name = string_field(selected_object, "name")
            .filter(|value| !value.is_empty())
            .unwrap_or(name)
            .to_owned();
        let resolved_bundle = string_field(selected_object, "bundleId").or(bundle_id);
        let resolved_executable = string_field(selected_object, "executable")
            .or_else(|| {
                (config.platform == Platform::Windows)
                    .then(|| string_field(selected_object, "identity"))
                    .flatten()
            })
            .or(executable);
        let selected_pid = selected_object.get("pid").and_then(Value::as_u64).or(pid);
        if protected_app_identity(&resolved_name, resolved_bundle, identity, Some(&selector))
            || protected_credential_app(resolved_bundle, resolved_executable, &resolved_name)
                .is_some()
        {
            continue;
        }
        if let Some(pid) = selected_pid
            && !crate::screen_backend::local::pid_is_targetable_in(
                u32::try_from(pid).unwrap_or(u32::MAX),
                &processes,
            )
        {
            continue;
        }
        let app_ref = match state.selector_refs.get(&selector) {
            Some(existing) if state.app_refs.contains_key(existing) => existing.clone(),
            _ => {
                if state.app_refs.len() >= MAX_APPS_PER_BOT {
                    return Err(NativeError::refused(
                        "TOO_MANY_APPS",
                        format!(
                            "more than {MAX_APPS_PER_BOT} targetable applications are running; close some and call app_windows again"
                        ),
                    ));
                }
                let number = state.next_app + 1;
                state.next_app = number;
                let reference = format!("app-{number}");
                state
                    .selector_refs
                    .insert(selector.clone(), reference.clone());
                reference
            }
        };
        state.set_app_handle(&app_ref, app_handle.clone());
        state
            .app_names
            .insert(app_ref.clone(), resolved_name.clone());
        let canonical_app_id =
            canonical_app_id_for(resolved_bundle, resolved_executable, &resolved_name);
        state.set_app_identity(
            &app_ref,
            AppIdentity {
                canonical_app_id: canonical_app_id.clone(),
                bundle_id: resolved_bundle.map(ToOwned::to_owned),
                executable: resolved_executable.map(ToOwned::to_owned),
            },
        );
        let windows = match call(
            connection,
            config,
            "listWindows",
            json!({"appHandle": app_handle}),
        )
        .await
        {
            Ok(value) => value,
            Err(error) if error.fatal => return Err(error),
            Err(error) => {
                tracing::debug!(
                    target: "neha::computer::dsh_cua",
                    code = %error.code,
                    "skipping application whose windows could not be listed"
                );
                continue;
            }
        };
        let windows = windows.as_array().cloned().unwrap_or_default();
        let parsed: Vec<WindowInfo> = windows.iter().filter_map(parse_window).collect();
        update_window_maps(state, &app_ref, &parsed, None, true);
        for window in parsed.iter().filter(|window| !window.cache_only) {
            if !seen_windows.insert(window.id.clone()) {
                continue;
            }
            let mut record = window.json(&app_ref, &resolved_name, &canonical_app_id);
            if let Some(object) = record.as_object_mut() {
                object.insert(
                    "bundle_id".to_owned(),
                    resolved_bundle.map_or(Value::Null, |id| json!(id)),
                );
                object.insert(
                    "bundleId".to_owned(),
                    resolved_bundle.map_or(Value::Null, |id| json!(id)),
                );
                object.insert(
                    "pid".to_owned(),
                    selected_pid.map_or(Value::Null, |pid| json!(pid)),
                );
                object.insert("accessible".to_owned(), json!(true));
                object.insert("process_instance".to_owned(), Value::Null);
            }
            records.push(record);
        }
    }
    if let Some(query) = query.map(str::trim).filter(|query| !query.is_empty()) {
        records.retain(|record| super::agent::record_matches_query(record, query));
    }
    Ok(records)
}

fn resolve_app_ref(state: &BotAppState, app: &str) -> Result<(String, String), NativeError> {
    let handle = state.app_refs.get(app).cloned().ok_or_else(|| {
        stale_app(format!(
            "unknown application reference {app:?}; call app_windows again"
        ))
    })?;
    Ok((app.to_owned(), handle))
}

fn app_name(state: &BotAppState, app_ref: &str) -> String {
    state.app_names.get(app_ref).cloned().unwrap_or_default()
}

/// The largest native element id accepted from the helper. macOS uses dense
/// decimal ids; Windows uses opaque slash-separated UIA RuntimeIds such as
/// `42/-7/9`, so this is a bounded opaque token and never parsed as a number.
const MAX_ELEMENT_ID_BYTES: usize = 128;

/// Whether a helper element id is a safe, bounded opaque reference token.
///
/// The id is embedded in `@obs-N:e<id>` targets and inside square brackets in
/// the rendered tree, so whitespace, `:`, `[`, `]`, and `@` stay outside the
/// alphabet while Windows' `/`, `-`, `.` and `_` remain valid.
fn valid_element_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_ELEMENT_ID_BYTES
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'/' | b'-' | b'.' | b'_'))
}

/// Chooses the first targetable owned window for a Windows operation that
/// needs a window scope: an on-screen window on this Space first, then another
/// on this Space, then any non-cache-only owned window. macOS keeps its
/// application-wide scope and does not call this.
fn preferred_window(windows: &[WindowInfo]) -> Option<String> {
    windows
        .iter()
        .find(|window| {
            !window.cache_only && window.on_current_space != Some(false) && window.on_screen
        })
        .or_else(|| {
            windows
                .iter()
                .find(|window| !window.cache_only && window.on_current_space != Some(false))
        })
        .or_else(|| windows.iter().find(|window| !window.cache_only))
        .map(|window| window.id.clone())
}

/// The window of the newest observation for one application, when it had one.
fn latest_observed_window(state: &BotAppState, app_ref: &str) -> Option<String> {
    state
        .observations
        .iter()
        .filter_map(|(reference, observation)| {
            let number = reference.strip_prefix("obs-")?.parse::<u64>().ok()?;
            if observation.app_ref != app_ref {
                return None;
            }
            observation.window_id.clone().map(|window| (number, window))
        })
        .max_by_key(|(number, _)| *number)
        .map(|(_, window)| window)
}

/// Validates one qualified element reference against the current observations.
struct TargetRef {
    app_ref: String,
    app_handle: String,
    snapshot_id: String,
    element_id: String,
    window_id: Option<String>,
    value_writable: Option<bool>,
}

fn resolve_target(
    state: &BotAppState,
    target: &str,
    app_context: Option<&str>,
    window_context: Option<&str>,
) -> Result<TargetRef, NativeError> {
    let Some(rest) = target.strip_prefix('@') else {
        return Err(invalid(
            "an element target must be an @obs-N:e<id> reference returned by app_observe",
        ));
    };
    let Some((observation, element)) = rest.split_once(':') else {
        return Err(invalid(
            "an element target must be an @obs-N:e<id> reference returned by app_observe",
        ));
    };
    let Some(element_id) = element.strip_prefix('e').filter(|id| valid_element_id(id)) else {
        return Err(invalid(
            "an element target must be an @obs-N:e<id> reference returned by app_observe",
        ));
    };
    let Some(found) = state.observations.get(observation) else {
        return Err(stale(format!(
            "element reference {target} belongs to an replaced observation; call app_observe again"
        )));
    };
    if let Some(app) = app_context
        && app != found.app_ref
    {
        return Err(invalid(format!(
            "element reference {target} belongs to application {}",
            found.app_ref
        )));
    }
    if let Some(window) = window_context {
        if let Some(observed) = &found.window_id
            && observed != window
        {
            return Err(stale(format!(
                "element reference {target} belongs to window {observed}"
            )));
        }
        if !found.window_id.is_some()
            && !state.windows.is_empty()
            && !state.windows.contains_key(window)
        {
            return Err(NativeError::refused(
                "WINDOW_UNAVAILABLE",
                format!("unknown window {window:?}; call app_windows again"),
            ));
        }
    }
    let info = if found.complete_elements {
        Some(found.elements.get(element_id).ok_or_else(|| {
            stale(format!(
                "element reference {target} is not part of the latest observation; call app_observe again"
            ))
        })?)
    } else {
        None
    };
    let effective_window = window_context
        .map(ToOwned::to_owned)
        .or_else(|| found.window_id.clone());
    Ok(TargetRef {
        app_ref: found.app_ref.clone(),
        app_handle: found.app_handle.clone(),
        snapshot_id: found.snapshot_id.clone(),
        element_id: element_id.to_owned(),
        window_id: effective_window,
        value_writable: info.and_then(|info| info.value_writable),
    })
}

/// Resolves one target and records the app/window scope it belongs to, so a
/// trailing `app_act(observe:true)` observation can follow the batch's own
/// targets instead of an unrelated application observed earlier.
fn resolve_target_scope(
    state: &mut BotAppState,
    target: &str,
    app_context: Option<&str>,
    window_context: Option<&str>,
) -> Result<TargetRef, NativeError> {
    let resolved = resolve_target(state, target, app_context, window_context)?;
    if let Some(reference) = target
        .strip_prefix('@')
        .and_then(|rest| rest.split_once(':'))
        .map(|(reference, _)| reference)
    {
        state.touch_observation(reference);
    }
    state.last_scope = Some((resolved.app_ref.clone(), resolved.window_id.clone()));
    Ok(resolved)
}

async fn refresh_windows<S>(
    connection: &SharedConnection<S>,
    state: &mut BotAppState,
    config: &ClientConfig,
    app_ref: &str,
    app_handle: &str,
) -> Result<Vec<WindowInfo>, NativeError>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let value = call(
        connection,
        config,
        "listWindows",
        json!({"appHandle": app_handle}),
    )
    .await?;
    let windows: Vec<WindowInfo> = value
        .as_array()
        .map(|rows| rows.iter().filter_map(parse_window).collect())
        .unwrap_or_default();
    update_window_maps(state, app_ref, &windows, None, true);
    Ok(windows)
}

/// Resolves the application reference and handle for one action.
fn resolve_app_identity(
    state: &BotAppState,
    app_context: Option<&str>,
    window_context: Option<&str>,
) -> Result<(String, String), NativeError> {
    match (app_context, window_context) {
        (Some(app), _) => resolve_app_ref(state, app),
        (None, Some(window)) => {
            let app_ref = state.windows.get(window).cloned().ok_or_else(|| {
                NativeError::refused(
                    "WINDOW_UNAVAILABLE",
                    format!("unknown window {window:?}; call app_windows again"),
                )
            })?;
            let handle = state.app_refs.get(&app_ref).cloned().ok_or_else(|| {
                stale_app("the application handle expired; call app_windows again")
            })?;
            Ok((app_ref, handle))
        }
        (None, None) => {
            let app_ref = state.latest_app.clone().ok_or_else(|| {
                invalid("app_act needs app or window from app_windows before this action")
            })?;
            resolve_app_ref(state, &app_ref)
        }
    }
}

/// Resolves the application scope for app-level actions (typing, keys,
/// paste, show, activate).
///
/// Windows requires a window id for typing, key presses, and other window
/// operations, so a call that names only an application uses the window of
/// its newest observation or the first targetable owned window; macOS keeps
/// the application-wide scope.
async fn resolve_app_scope<S>(
    connection: &SharedConnection<S>,
    state: &mut BotAppState,
    config: &ClientConfig,
    app_context: Option<&str>,
    window_context: Option<&str>,
) -> Result<(String, String, Option<String>), NativeError>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let (app_ref, app_handle) = resolve_app_identity(state, app_context, window_context)?;
    let window = match window_context {
        Some(window) => {
            if let Some(owner) = state.windows.get(window)
                && owner != &app_ref
            {
                return Err(invalid(format!(
                    "window {window:?} belongs to another application"
                )));
            }
            if !state.windows.contains_key(window) {
                let windows =
                    refresh_windows(connection, state, config, &app_ref, &app_handle).await?;
                if !windows.iter().any(|candidate| candidate.id == window) {
                    return Err(NativeError::refused(
                        "WINDOW_UNAVAILABLE",
                        format!("window {window:?} is no longer open; call app_windows again"),
                    ));
                }
            }
            Some(window.to_owned())
        }
        None if config.platform == Platform::Windows => {
            if let Some(window) = latest_observed_window(state, &app_ref)
                && state.windows.get(&window) == Some(&app_ref)
            {
                Some(window)
            } else {
                let windows =
                    refresh_windows(connection, state, config, &app_ref, &app_handle).await?;
                Some(preferred_window(&windows).ok_or_else(|| {
                    NativeError::refused(
                        "WINDOW_UNAVAILABLE",
                        format!(
                            "Windows application actions need a window, and application {app_ref:?} has no targetable window; open one and call app_windows again"
                        ),
                    )
                })?)
            }
        }
        None => None,
    };
    Ok((app_ref, app_handle, window))
}

/// Resolves a coordinate action's `(application, window)` target.
async fn resolve_point_scope<S>(
    connection: &SharedConnection<S>,
    state: &mut BotAppState,
    config: &ClientConfig,
    app_context: Option<&str>,
    window_context: Option<&str>,
) -> Result<(String, String, String), NativeError>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    if let Some(window) = window_context {
        match app_context {
            Some(app) => {
                let (app_ref, app_handle) = resolve_app_ref(state, app)?;
                if let Some(owner) = state.windows.get(window)
                    && owner != &app_ref
                {
                    return Err(invalid(format!(
                        "window {window:?} belongs to application {owner}"
                    )));
                }
                if !state.windows.contains_key(window) {
                    let windows =
                        refresh_windows(connection, state, config, &app_ref, &app_handle).await?;
                    if !windows.iter().any(|candidate| candidate.id == window) {
                        return Err(NativeError::refused(
                            "WINDOW_UNAVAILABLE",
                            format!(
                                "window {window:?} is not open in application {app:?}; call app_windows again"
                            ),
                        ));
                    }
                }
                Ok((app_ref, app_handle, window.to_owned()))
            }
            None => {
                let app_ref = state.windows.get(window).cloned().ok_or_else(|| {
                    NativeError::refused(
                        "WINDOW_UNAVAILABLE",
                        format!("unknown window {window:?}; call app_windows again"),
                    )
                })?;
                let handle = state.app_refs.get(&app_ref).cloned().ok_or_else(|| {
                    stale_app("the application handle expired; call app_windows again")
                })?;
                Ok((app_ref, handle, window.to_owned()))
            }
        }
    } else {
        let (app_ref, app_handle) = match app_context {
            Some(app) => resolve_app_ref(state, app)?,
            None => {
                let latest = state.latest_app.clone().ok_or_else(|| {
                    invalid("a coordinate action needs app or window from app_windows")
                })?;
                resolve_app_ref(state, &latest)?
            }
        };
        let mut candidates: Vec<String> = state
            .windows
            .iter()
            .filter(|(_, owner)| **owner == app_ref)
            .map(|(window, _)| window.clone())
            .collect();
        candidates.sort();
        if candidates.len() != 1 {
            let refreshed =
                refresh_windows(connection, state, config, &app_ref, &app_handle).await?;
            candidates = refreshed
                .iter()
                .filter(|window| !window.cache_only)
                .map(|window| window.id.clone())
                .collect();
            candidates.sort();
        }
        match candidates.len() {
            0 => Err(NativeError::refused(
                "WINDOW_UNAVAILABLE",
                "the application has no targetable window; call app_windows again",
            )),
            1 => Ok((app_ref, app_handle, candidates.remove(0))),
            count => Err(invalid(format!(
                "the application has {count} windows; pass window from app_windows (for example {})",
                candidates
                    .iter()
                    .take(5)
                    .map(|window| format!("{window:?}"))
                    .collect::<Vec<_>>()
                    .join(", ")
            ))),
        }
    }
}

fn modifier_name(modifier: AppModifier) -> &'static str {
    match modifier {
        AppModifier::Command => "command",
        AppModifier::Control => "control",
        AppModifier::Ctrl => "ctrl",
        AppModifier::Option => "option",
        AppModifier::Alt => "alt",
        AppModifier::Shift => "shift",
        AppModifier::Win => "win",
        AppModifier::Fn => "fn",
    }
}

fn mouse_button_name(button: AppMouseButton) -> &'static str {
    match button {
        AppMouseButton::Left => "left",
        AppMouseButton::Right => "right",
        AppMouseButton::Middle => "middle",
    }
}

fn selection_type_name(selection: AppSelectionType) -> &'static str {
    match selection {
        AppSelectionType::Text => "text",
        AppSelectionType::CursorBefore => "cursor_before",
        AppSelectionType::CursorAfter => "cursor_after",
    }
}

fn modifiers_json(modifiers: &[AppModifier]) -> Value {
    Value::Array(
        modifiers
            .iter()
            .map(|modifier| json!(modifier_name(*modifier)))
            .collect(),
    )
}

fn element_params(target: &TargetRef) -> serde_json::Map<String, Value> {
    let mut params = serde_json::Map::new();
    params.insert("appHandle".to_owned(), json!(target.app_handle));
    params.insert("snapshotId".to_owned(), json!(target.snapshot_id));
    params.insert("elementId".to_owned(), json!(target.element_id));
    if let Some(window) = &target.window_id {
        params.insert("windowId".to_owned(), json!(window));
    }
    params
}

fn expect_dispatched(result: &Value, method: &str) -> Result<(), NativeError> {
    match result.get("dispatched").and_then(Value::as_bool) {
        Some(true) | None => Ok(()),
        Some(false) => Err(NativeError::refused(
            "UNSUPPORTED",
            format!("the native helper reported that {method} was not dispatched"),
        )),
    }
}

fn activity_refusal(windows: &[String], external: bool) -> NativeError {
    let actor = if external {
        "a user"
    } else {
        "another program or agent"
    };
    let named = if windows.is_empty() {
        "a window".to_owned()
    } else {
        format!("window(s) {}", windows.join(", "))
    };
    NativeError::refused(
        neha::computer::USER_ACTIVE_ERROR_CODE,
        format!(
            "{actor} interacted with {named} since your last observation; call app_observe again before acting"
        ),
    )
}

/// Drains the helper's pending window-activity rows into this Bot's queue.
///
/// `takeWindowActivity` is destructive on the helper side, so every drained
/// row becomes a sequence-numbered mark in [`BotAppState::activity`] until an
/// observation covers its own application and window. Draining never discards
/// marks for other windows.
async fn refresh_activity<S>(
    connection: &SharedConnection<S>,
    config: &ClientConfig,
    state: &mut BotAppState,
) -> Result<(), NativeError>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let value = call(connection, config, "takeWindowActivity", json!({})).await?;
    if let Some(rows) = value.as_array() {
        record_activity(state, rows);
    }
    Ok(())
}

/// Records drained activity rows into the Bot's bounded mark table.
fn record_activity(state: &mut BotAppState, rows: &[Value]) {
    for row in rows {
        let Some(app_handle) = row.get("appHandle").and_then(Value::as_str) else {
            continue;
        };
        let window = match row
            .get("windowId")
            .and_then(Value::as_str)
            .filter(|window| !window.is_empty())
        {
            Some(window) => ActivityWindow::Id(window.to_owned()),
            None => ActivityWindow::None,
        };
        state.next_activity_seq += 1;
        let sequence = state.next_activity_seq;
        let external = row.get("source").and_then(Value::as_str) == Some("external-input");
        let mark = state
            .activity
            .entry((app_handle.to_owned(), window))
            .or_default();
        if external {
            mark.external_seq = mark.external_seq.max(sequence);
        } else {
            mark.other_seq = mark.other_seq.max(sequence);
        }
        fold_activity_windows(state, app_handle);
    }
}

/// Folds one application's marks fail-closed into [`ActivityWindow::Any`]
/// once it tracks more windows than [`MAX_ACTIVITY_WINDOWS_PER_APP`].
///
/// The folded mark keeps the largest sequence number of every folded mark, so
/// an observation boundary can still tell which activity predates it.
fn fold_activity_windows(state: &mut BotAppState, app_handle: &str) {
    let tracked = state
        .activity
        .keys()
        .filter(|(handle, window)| handle == app_handle && !matches!(window, ActivityWindow::Any))
        .count();
    if tracked <= MAX_ACTIVITY_WINDOWS_PER_APP {
        return;
    }
    let mut folded = state
        .activity
        .remove(&(app_handle.to_owned(), ActivityWindow::Any))
        .unwrap_or_default();
    let keys: Vec<(String, ActivityWindow)> = state
        .activity
        .keys()
        .filter(|(handle, window)| handle == app_handle && !matches!(window, ActivityWindow::Any))
        .cloned()
        .collect();
    for key in keys {
        if let Some(mark) = state.activity.remove(&key) {
            folded.external_seq = folded.external_seq.max(mark.external_seq);
            folded.other_seq = folded.other_seq.max(mark.other_seq);
        }
    }
    state
        .activity
        .insert((app_handle.to_owned(), ActivityWindow::Any), folded);
}

/// The windows and whether a User produced the pending activity blocking one
/// action scope.
///
/// A window-less scope (a macOS application-wide observation) matches every
/// window of that application. Activity in unrelated windows never blocks an
/// action aimed at another window. A folded [`ActivityWindow::Any`] mark names
/// no window, so it blocks every action aimed at its application.
fn pending_activity(
    state: &BotAppState,
    app_handle: &str,
    window: Option<&str>,
) -> Option<(Vec<String>, bool)> {
    let mut windows = Vec::new();
    let mut external = false;
    let mut pending = false;
    for ((handle, scope), mark) in &state.activity {
        if handle != app_handle || (mark.external_seq == 0 && mark.other_seq == 0) {
            continue;
        }
        let matches = match (window, scope) {
            (Some(window), ActivityWindow::Id(activity_window)) => activity_window == window,
            (Some(_), ActivityWindow::Any) => true,
            (Some(_), ActivityWindow::None) => false,
            (None, _) => true,
        };
        if !matches {
            continue;
        }
        pending = true;
        external |= mark.external_seq > 0;
        if let ActivityWindow::Id(activity_window) = scope
            && !windows.iter().any(|existing| existing == activity_window)
        {
            windows.push(activity_window.clone());
        }
    }
    pending.then(|| {
        windows.sort();
        (windows, external)
    })
}

/// Consumes every pending mark at or before one observation's boundary.
///
/// On macOS, a window-scoped observation covers only its own window, keeping
/// other windows' marks and the fail-closed [`ActivityWindow::Any`] bucket; an
/// application-wide observation covers every mark of the application, including
/// the folded bucket.
///
/// On Windows, `getState` is always window-scoped, so an application-wide
/// observation does not exist. When a Windows application's marks have folded
/// into [`ActivityWindow::Any`] (or arrived without a window id), observing one
/// window clears the pre-boundary portion for that window and re-attaches it
/// fail-closed to every other currently open window of the application so the
/// observed window is never permanently wedged while unobserved open windows
/// stay blocked.
fn consume_activity_for_observation(
    state: &mut BotAppState,
    app_handle: &str,
    platform: Platform,
    window: Option<&str>,
    open_windows: &[WindowInfo],
    boundary: u64,
) {
    if platform == Platform::Windows
        && let Some(observed_window) = window
    {
        consume_activity(state, app_handle, Some(observed_window), boundary);
        // Clear any windowless pre-boundary mark on Windows so it cannot linger
        // forever without an application-wide observation.
        let none_key = (app_handle.to_owned(), ActivityWindow::None);
        if let Some(mark) = state.activity.get_mut(&none_key) {
            if mark.external_seq <= boundary {
                mark.external_seq = 0;
            }
            if mark.other_seq <= boundary {
                mark.other_seq = 0;
            }
            if mark.external_seq == 0 && mark.other_seq == 0 {
                state.activity.remove(&none_key);
            }
        }
        // Clear the pre-boundary portion of a folded `Any` mark for the
        // observed window and re-attach it fail-closed to unobserved open
        // sibling windows within the per-app cap (never re-folding into `Any`,
        // which would re-wedge the window that was just observed).
        let mut spilled_external = 0u64;
        let mut spilled_other = 0u64;
        let any_key = (app_handle.to_owned(), ActivityWindow::Any);
        if let Some(mark) = state.activity.get_mut(&any_key) {
            if mark.external_seq > 0 && mark.external_seq <= boundary {
                spilled_external = mark.external_seq;
                mark.external_seq = 0;
            }
            if mark.other_seq > 0 && mark.other_seq <= boundary {
                spilled_other = mark.other_seq;
                mark.other_seq = 0;
            }
            if mark.external_seq == 0 && mark.other_seq == 0 {
                state.activity.remove(&any_key);
            }
        }
        if spilled_external > 0 || spilled_other > 0 {
            let current_tracked = state
                .activity
                .keys()
                .filter(|(handle, scope)| {
                    handle == app_handle && !matches!(scope, ActivityWindow::Any)
                })
                .count();
            let mut remaining_budget = MAX_ACTIVITY_WINDOWS_PER_APP.saturating_sub(current_tracked);
            for candidate in open_windows {
                if candidate.cache_only || candidate.id == observed_window {
                    continue;
                }
                let key = (
                    app_handle.to_owned(),
                    ActivityWindow::Id(candidate.id.clone()),
                );
                if let Some(entry) = state.activity.get_mut(&key) {
                    entry.external_seq = entry.external_seq.max(spilled_external);
                    entry.other_seq = entry.other_seq.max(spilled_other);
                } else if remaining_budget > 0 {
                    remaining_budget -= 1;
                    state.activity.insert(
                        key,
                        ActivityMark {
                            external_seq: spilled_external,
                            other_seq: spilled_other,
                        },
                    );
                }
            }
        }
        return;
    }
    consume_activity(state, app_handle, window, boundary);
}

fn consume_activity(
    state: &mut BotAppState,
    app_handle: &str,
    window: Option<&str>,
    boundary: u64,
) {
    state.activity.retain(|(handle, scope), mark| {
        if handle != app_handle {
            return true;
        }
        let covered = match (window, scope) {
            (Some(window), ActivityWindow::Id(activity_window)) => activity_window == window,
            (None, _) => true,
            (Some(_), _) => false,
        };
        if covered {
            if mark.external_seq <= boundary {
                mark.external_seq = 0;
            }
            if mark.other_seq <= boundary {
                mark.other_seq = 0;
            }
        }
        mark.external_seq > 0 || mark.other_seq > 0
    });
}

fn ensure_no_activity(
    state: &BotAppState,
    app_handle: &str,
    window: Option<&str>,
) -> Result<(), NativeError> {
    match pending_activity(state, app_handle, window) {
        Some((windows, external)) => Err(activity_refusal(&windows, external)),
        None => Ok(()),
    }
}

fn validate_chars(value: &str, limit: usize, what: &str) -> Result<(), NativeError> {
    if value.chars().count() > limit {
        return Err(invalid(format!("{what} is too long")));
    }
    Ok(())
}

/// Normalizes newlines for the Windows text route: the helper posts each
/// character as WM_CHAR, where a bare LF does not start a new line.
fn normalize_windows_newlines(text: &str) -> String {
    text.replace("\r\n", "\r").replace('\n', "\r")
}

async fn click_element<S>(
    connection: &SharedConnection<S>,
    config: &ClientConfig,
    target: &TargetRef,
    button: AppMouseButton,
    count: u8,
    modifiers: &[AppModifier],
) -> Result<(), NativeError>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    if !(1..=2).contains(&count) {
        return Err(invalid("click count must be 1 or 2"));
    }
    if count == 2 && button != AppMouseButton::Left {
        return Err(invalid("only a left click supports double click"));
    }
    let mut params = element_params(target);
    params.insert("mouseButton".to_owned(), json!(mouse_button_name(button)));
    params.insert("clickCount".to_owned(), json!(count));
    if !modifiers.is_empty() {
        params.insert("modifiers".to_owned(), modifiers_json(modifiers));
    }
    let result = call(connection, config, "click", Value::Object(params)).await?;
    expect_dispatched(&result, "click")
}

#[allow(clippy::too_many_arguments)]
async fn click_point<S>(
    connection: &SharedConnection<S>,
    state: &mut BotAppState,
    config: &ClientConfig,
    app_context: Option<&str>,
    window_context: Option<&str>,
    x: u32,
    y: u32,
    relative: bool,
    button: AppMouseButton,
    count: u8,
    modifiers: &[AppModifier],
    authorized_app_id: Option<&str>,
) -> Result<(), NativeError>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    if !(1..=2).contains(&count) {
        return Err(invalid("click count must be 1 or 2"));
    }
    if count == 2 && button != AppMouseButton::Left {
        return Err(invalid("only a left click supports double click"));
    }
    let (app_ref, app_handle, window) =
        resolve_point_scope(connection, state, config, app_context, window_context).await?;
    authorize_app(connection, state, config, &app_ref, authorized_app_id).await?;
    ensure_no_activity(state, &app_handle, Some(&window))?;
    let (px, py) = state
        .coordinates
        .convert(&app_handle, &window, x, y, relative)?;
    let mut params = json!({
        "appHandle": app_handle,
        "windowId": window,
        "x": px,
        "y": py,
        "mouseButton": mouse_button_name(button),
        "clickCount": count,
    });
    if !modifiers.is_empty()
        && let Some(object) = params.as_object_mut()
    {
        object.insert("modifiers".to_owned(), modifiers_json(modifiers));
    }
    let result = call(connection, config, "click", params).await?;
    expect_dispatched(&result, "click")
}

async fn type_text<S>(
    connection: &SharedConnection<S>,
    config: &ClientConfig,
    app_handle: &str,
    window: Option<&str>,
    text: &str,
) -> Result<(), NativeError>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let mut params = json!({"appHandle": app_handle, "text": text});
    // macOS RequestAdmission.swift refuses `windowId` on typeText, pressKey,
    // sendKeyEvent, and paste: keyboard input follows application focus and
    // windowId is only admitted on Windows.
    if config.platform == Platform::Windows
        && let Some(window) = window
        && let Some(object) = params.as_object_mut()
    {
        object.insert("windowId".to_owned(), json!(window));
    }
    let result = call(connection, config, "typeText", params).await?;
    expect_dispatched(&result, "typeText")
}

#[allow(clippy::too_many_arguments)]
async fn hover_target<S>(
    connection: &SharedConnection<S>,
    state: &mut BotAppState,
    config: &ClientConfig,
    target: &Option<String>,
    x: Option<u32>,
    y: Option<u32>,
    relative: bool,
    app_context: Option<&str>,
    window_context: Option<&str>,
    authorized_app_id: Option<&str>,
) -> Result<(), NativeError>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    match target {
        Some(target) => {
            if x.is_some() || y.is_some() {
                return Err(invalid("hover takes either target or x and y, not both"));
            }
            let target = resolve_target_scope(state, target, app_context, window_context)?;
            authorize_app(
                connection,
                state,
                config,
                &target.app_ref,
                authorized_app_id,
            )
            .await?;
            ensure_no_activity(state, &target.app_handle, target.window_id.as_deref())?;
            let params = Value::Object(element_params(&target));
            let result = call(connection, config, "mouseMove", params).await?;
            expect_dispatched(&result, "mouseMove")
        }
        None => {
            let (x, y) = match (x, y) {
                (Some(x), Some(y)) => (x, y),
                _ => return Err(invalid("hover needs target or x and y")),
            };
            let (app_ref, app_handle, window) =
                resolve_point_scope(connection, state, config, app_context, window_context).await?;
            authorize_app(connection, state, config, &app_ref, authorized_app_id).await?;
            ensure_no_activity(state, &app_handle, Some(&window))?;
            let (px, py) = state
                .coordinates
                .convert(&app_handle, &window, x, y, relative)?;
            let result = call(
                connection,
                config,
                "mouseMove",
                json!({"appHandle": app_handle, "windowId": window, "x": px, "y": py}),
            )
            .await?;
            expect_dispatched(&result, "mouseMove")
        }
    }
}

/// Runs one `AppAction` and returns its concise result text.
#[allow(clippy::too_many_arguments)]
pub(super) async fn perform_action<S>(
    connection: &SharedConnection<S>,
    state: &mut BotAppState,
    config: &ClientConfig,
    app_context: Option<&str>,
    window_context: Option<&str>,
    action: &AppAction,
    authorized_app_id: Option<&str>,
    allow_foreground: bool,
    preview: bool,
) -> Result<ActionOutput, NativeError>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    if let AppAction::Wait { ms } = action {
        if !(1..=25_000).contains(ms) {
            return Err(invalid("wait must be 1 to 25000 milliseconds"));
        }
        tokio::time::sleep(std::time::Duration::from_millis(*ms)).await;
        return Ok(ActionOutput {
            text: "done".to_owned(),
            preview: None,
            connection_failed: false,
        });
    }
    // A non-wait action starts a new scope; targeted steps record their own
    // app/window below. Drain new activity into the queue and compare only
    // rows belonging to this action's own target window; rows for other
    // windows stay queued for their own checks and observations.
    state.last_scope = None;
    refresh_activity(connection, config, state).await?;
    let mut completion_note = None;
    match action {
        AppAction::Click {
            target,
            x,
            y,
            relative,
            button,
            count,
            modifiers,
        } => match target {
            Some(target) => {
                if x.is_some() || y.is_some() {
                    return Err(invalid("click takes either target or x and y, not both"));
                }
                let target = resolve_target_scope(state, target, app_context, window_context)?;
                authorize_app(
                    connection,
                    state,
                    config,
                    &target.app_ref,
                    authorized_app_id,
                )
                .await?;
                ensure_no_activity(state, &target.app_handle, target.window_id.as_deref())?;
                click_element(connection, config, &target, *button, *count, modifiers).await?;
            }
            None => {
                let (x, y) = match (x, y) {
                    (Some(x), Some(y)) => (*x, *y),
                    _ => return Err(invalid("click needs target or x and y")),
                };
                click_point(
                    connection,
                    state,
                    config,
                    app_context,
                    window_context,
                    x,
                    y,
                    *relative,
                    *button,
                    *count,
                    modifiers,
                    authorized_app_id,
                )
                .await?;
            }
        },
        AppAction::Hover {
            target,
            x,
            y,
            relative,
        } => {
            hover_target(
                connection,
                state,
                config,
                target,
                *x,
                *y,
                *relative,
                app_context,
                window_context,
                authorized_app_id,
            )
            .await?;
        }
        AppAction::Drag {
            from_x,
            from_y,
            to_x,
            to_y,
            relative,
            button,
            modifiers,
        } => {
            let (app_ref, app_handle, window) =
                resolve_point_scope(connection, state, config, app_context, window_context).await?;
            authorize_app(connection, state, config, &app_ref, authorized_app_id).await?;
            ensure_no_activity(state, &app_handle, Some(&window))?;
            let (fx, fy) =
                state
                    .coordinates
                    .convert(&app_handle, &window, *from_x, *from_y, *relative)?;
            let (tx, ty) =
                state
                    .coordinates
                    .convert(&app_handle, &window, *to_x, *to_y, *relative)?;
            let mut params = json!({
                "appHandle": app_handle,
                "windowId": window,
                "fromX": fx,
                "fromY": fy,
                "toX": tx,
                "toY": ty,
                "durationMs": 400,
                "steps": 20,
                "mouseButton": mouse_button_name(*button),
            });
            if !modifiers.is_empty()
                && let Some(object) = params.as_object_mut()
            {
                object.insert("modifiers".to_owned(), modifiers_json(modifiers));
            }
            let result = call(connection, config, "drag", params).await?;
            expect_dispatched(&result, "drag")?;
        }
        AppAction::Scroll {
            target,
            x,
            y,
            relative,
            delta_x,
            delta_y,
        } => {
            if !(-10..=10).contains(delta_x) || !(-10..=10).contains(delta_y) {
                return Err(invalid("scroll deltas must be integers from -10 to 10"));
            }
            if *delta_x == 0 && *delta_y == 0 {
                return Err(invalid("scroll needs a non-zero delta_x or delta_y"));
            }
            let (app_handle, window, x, y) = match target {
                Some(target) => {
                    if x.is_some() || y.is_some() {
                        return Err(invalid("scroll takes either target or x and y, not both"));
                    }
                    let target = resolve_target_scope(state, target, app_context, window_context)?;
                    authorize_app(
                        connection,
                        state,
                        config,
                        &target.app_ref,
                        authorized_app_id,
                    )
                    .await?;
                    ensure_no_activity(state, &target.app_handle, target.window_id.as_deref())?;
                    // The DSH helper's scroll is a window-point pointer action;
                    // it has no element-scoped scroll operation.
                    return Err(NativeError::refused(
                        "UNSUPPORTED",
                        "the DSH CUA helper scrolls at a window point; pass x and y (or use the legacy agent-desktop driver for an element target)",
                    ));
                }
                None => {
                    let (x, y) = match (x, y) {
                        (Some(x), Some(y)) => (*x, *y),
                        _ => return Err(invalid("scroll needs target or x and y")),
                    };
                    let (app_ref, app_handle, window) =
                        resolve_point_scope(connection, state, config, app_context, window_context)
                            .await?;
                    authorize_app(connection, state, config, &app_ref, authorized_app_id).await?;
                    ensure_no_activity(state, &app_handle, Some(&window))?;
                    (app_handle, window, x, y)
                }
            };
            let (px, py) = state
                .coordinates
                .convert(&app_handle, &window, x, y, *relative)?;
            let result = call(
                connection,
                config,
                "scroll",
                json!({
                    "appHandle": app_handle,
                    "windowId": window,
                    "x": px,
                    "y": py,
                    "deltaLinesX": delta_x,
                    "deltaLinesY": delta_y,
                }),
            )
            .await?;
            expect_dispatched(&result, "scroll")?;
        }
        AppAction::Type { target, text } => {
            validate_chars(text, MAX_TYPE_CHARS, "type text")?;
            let (app_handle, window) = match target {
                Some(target) => {
                    let target = resolve_target_scope(state, target, app_context, window_context)?;
                    authorize_app(
                        connection,
                        state,
                        config,
                        &target.app_ref,
                        authorized_app_id,
                    )
                    .await?;
                    ensure_no_activity(state, &target.app_handle, target.window_id.as_deref())?;
                    // Typing into a specific element must focus it first;
                    // otherwise the text lands on whatever else has focus.
                    click_element(connection, config, &target, AppMouseButton::Left, 1, &[])
                        .await?;
                    (target.app_handle, target.window_id)
                }
                None => {
                    let (app_ref, handle, window) =
                        resolve_app_scope(connection, state, config, app_context, window_context)
                            .await?;
                    authorize_app(connection, state, config, &app_ref, authorized_app_id).await?;
                    ensure_no_activity(state, &handle, window.as_deref())?;
                    (handle, window)
                }
            };
            type_text(connection, config, &app_handle, window.as_deref(), text).await?;
        }
        AppAction::SetValue { target, value } => {
            validate_chars(value, MAX_TYPE_CHARS, "set_value value")?;
            let target = resolve_target_scope(state, target, app_context, window_context)?;
            authorize_app(
                connection,
                state,
                config,
                &target.app_ref,
                authorized_app_id,
            )
            .await?;
            ensure_no_activity(state, &target.app_handle, target.window_id.as_deref())?;
            if target.value_writable == Some(false) {
                return Err(invalid(
                    "this element does not accept set_value; click it and type, or use select_text",
                ));
            }
            let mut params = element_params(&target);
            params.insert("value".to_owned(), json!(value));
            let result = call(connection, config, "setValue", Value::Object(params)).await?;
            expect_dispatched(&result, "setValue")?;
        }
        AppAction::SelectText {
            target,
            text,
            prefix,
            suffix,
            selection_type,
        } => {
            if text.is_empty() {
                return Err(invalid("select_text needs non-empty text"));
            }
            validate_chars(text, MAX_TYPE_CHARS, "select_text text")?;
            if let Some(prefix) = prefix {
                validate_chars(prefix, MAX_TYPE_CHARS, "select_text prefix")?;
            }
            if let Some(suffix) = suffix {
                validate_chars(suffix, MAX_TYPE_CHARS, "select_text suffix")?;
            }
            let target = resolve_target_scope(state, target, app_context, window_context)?;
            authorize_app(
                connection,
                state,
                config,
                &target.app_ref,
                authorized_app_id,
            )
            .await?;
            ensure_no_activity(state, &target.app_handle, target.window_id.as_deref())?;
            let mut params = element_params(&target);
            params.insert("text".to_owned(), json!(text));
            if let Some(prefix) = prefix {
                params.insert("prefix".to_owned(), json!(prefix));
            }
            if let Some(suffix) = suffix {
                params.insert("suffix".to_owned(), json!(suffix));
            }
            params.insert(
                "selectionType".to_owned(),
                json!(selection_type_name(*selection_type)),
            );
            let result = call(connection, config, "selectText", Value::Object(params)).await?;
            expect_dispatched(&result, "selectText")?;
        }
        AppAction::Key { key, modifiers } => {
            if key.is_empty() || key.len() > 64 || key.chars().any(char::is_control) {
                return Err(invalid(
                    "key must be a non-empty key name of at most 64 bytes",
                ));
            }
            let (app_ref, app_handle, window) =
                resolve_app_scope(connection, state, config, app_context, window_context).await?;
            authorize_app(connection, state, config, &app_ref, authorized_app_id).await?;
            ensure_no_activity(state, &app_handle, window.as_deref())?;
            let mut params = json!({"appHandle": app_handle, "key": key});
            if !modifiers.is_empty()
                && let Some(object) = params.as_object_mut()
            {
                object.insert("modifiers".to_owned(), modifiers_json(modifiers));
            }
            if config.platform == Platform::Windows
                && let Some(window) = window
                && let Some(object) = params.as_object_mut()
            {
                object.insert("windowId".to_owned(), json!(window));
            }
            let result = call(connection, config, "pressKey", params).await?;
            expect_dispatched(&result, "pressKey")?;
        }
        AppAction::Paste { target, text } => {
            validate_chars(text, MAX_TYPE_CHARS, "paste text")?;
            let (app_handle, window) = match target {
                Some(target) => {
                    let target = resolve_target_scope(state, target, app_context, window_context)?;
                    authorize_app(
                        connection,
                        state,
                        config,
                        &target.app_ref,
                        authorized_app_id,
                    )
                    .await?;
                    ensure_no_activity(state, &target.app_handle, target.window_id.as_deref())?;
                    // Pasting into a specific element focuses it first.
                    click_element(connection, config, &target, AppMouseButton::Left, 1, &[])
                        .await?;
                    (target.app_handle, target.window_id)
                }
                None => {
                    let (app_ref, handle, window) =
                        resolve_app_scope(connection, state, config, app_context, window_context)
                            .await?;
                    authorize_app(connection, state, config, &app_ref, authorized_app_id).await?;
                    ensure_no_activity(state, &handle, window.as_deref())?;
                    (handle, window)
                }
            };
            if config.platform == Platform::Windows {
                // Windows paste would overwrite the User's clipboard; type the
                // text instead through the same bounded keyboard route. The
                // Windows text route posts WM_CHAR characters, where a bare
                // line feed does not start a new line; normalize newlines to
                // carriage returns so multi-line paste works.
                let text = normalize_windows_newlines(text);
                type_text(connection, config, &app_handle, window.as_deref(), &text).await?;
            } else {
                let mut params = json!({
                    "appHandle": app_handle,
                    "text": text,
                    "maxClipboardBytes": PASTE_MAX_CLIPBOARD_BYTES,
                    "pasteReadTimeoutMs": 1000,
                    "maxElements": MAX_OBSERVE_ELEMENTS,
                    "maxDepth": MAX_DEPTH,
                });
                if config.platform == Platform::Windows
                    && let Some(window) = window
                    && let Some(object) = params.as_object_mut()
                {
                    object.insert("windowId".to_owned(), json!(window));
                }
                let result = call(connection, config, "paste", params).await?;
                expect_dispatched(&result, "paste")?;
            }
        }
        AppAction::Invoke { target } => {
            let target = resolve_target_scope(state, target, app_context, window_context)?;
            authorize_app(
                connection,
                state,
                config,
                &target.app_ref,
                authorized_app_id,
            )
            .await?;
            ensure_no_activity(state, &target.app_handle, target.window_id.as_deref())?;
            let result = call(
                connection,
                config,
                "invoke",
                Value::Object(element_params(&target)),
            )
            .await?;
            if result.get("dispatched").and_then(Value::as_bool) == Some(false) {
                return Err(NativeError::refused(
                    "UNSUPPORTED",
                    "the element has no default accessibility action; use perform_action or click",
                ));
            }
        }
        AppAction::PerformAction {
            target,
            action,
            argument,
        } => {
            if action.is_empty() || action.len() > 128 || action.chars().any(char::is_control) {
                return Err(invalid(
                    "perform_action needs an action name of at most 128 bytes",
                ));
            }
            let argument = match argument {
                Some(argument) => Some(
                    serde_json::from_str::<Value>(argument)
                        .map_err(|_| invalid("perform_action argument must be valid JSON"))?,
                ),
                None => None,
            };
            let target = resolve_target_scope(state, target, app_context, window_context)?;
            authorize_app(
                connection,
                state,
                config,
                &target.app_ref,
                authorized_app_id,
            )
            .await?;
            ensure_no_activity(state, &target.app_handle, target.window_id.as_deref())?;
            let mut params = element_params(&target);
            params.insert("action".to_owned(), json!(action));
            if let Some(argument) = &argument {
                params.insert("argument".to_owned(), argument.clone());
            }
            let method_params = Value::Object(params.clone());
            match call(connection, config, "performAction", method_params).await {
                Ok(result) => {
                    if result.get("dispatched").and_then(Value::as_bool) == Some(false) {
                        return Err(NativeError::refused(
                            "UNSUPPORTED",
                            format!("the native action {action:?} was not dispatched"),
                        ));
                    }
                }
                Err(error)
                    if !error.fatal
                        && matches!(error.code.as_str(), "UNSUPPORTED" | "INVALID_ARGUMENT") =>
                {
                    // Name the actions this element does advertise so the next
                    // attempt can pick one without guessing.
                    let mut list_params = element_params(&target);
                    list_params.remove("elementId");
                    list_params.insert("elementId".to_owned(), json!(target.element_id));
                    let available = match call(
                        connection,
                        config,
                        "listActions",
                        Value::Object(list_params),
                    )
                    .await
                    {
                        Ok(Value::Array(actions)) => actions
                            .iter()
                            .filter_map(Value::as_str)
                            .take(16)
                            .collect::<Vec<_>>()
                            .join(", "),
                        _ => String::new(),
                    };
                    let suffix = if available.is_empty() {
                        String::new()
                    } else {
                        format!("; available actions: {available}")
                    };
                    return Err(NativeError::refused(
                        error.code,
                        format!("{}{suffix}", error.message),
                    ));
                }
                Err(error) => return Err(error),
            }
        }
        AppAction::Show => {
            let (app_ref, app_handle, window) =
                resolve_app_scope(connection, state, config, app_context, window_context).await?;
            authorize_app(connection, state, config, &app_ref, authorized_app_id).await?;
            ensure_no_activity(state, &app_handle, window.as_deref())?;
            let mut params = json!({"appHandle": app_handle});
            if let Some(window) = window
                && let Some(object) = params.as_object_mut()
            {
                object.insert("windowId".to_owned(), json!(window));
            }
            let result = call(connection, config, "show", params).await?;
            if result.get("foregroundChanged").and_then(Value::as_bool) == Some(true) {
                completion_note = Some("done (foreground changed)".to_owned());
            }
        }
        AppAction::Activate => {
            // Windows' activate chooses its own foreground target, so it needs
            // only the application identity and no window scope.
            let (app_ref, app_handle) = resolve_app_identity(state, app_context, window_context)?;
            authorize_app(connection, state, config, &app_ref, authorized_app_id).await?;
            if authorized_app_id.is_some() && !allow_foreground {
                return Err(NativeError::refused(
                    FOREGROUND_NOT_ALLOWED_CODE,
                    "bringing an application to the foreground needs the user's permission",
                ));
            }
            ensure_no_activity(state, &app_handle, window_context)?;
            let result = call(
                connection,
                config,
                "activate",
                json!({"appHandle": app_handle}),
            )
            .await?;
            if result.get("foregroundChanged").and_then(Value::as_bool) == Some(true) {
                completion_note = Some("done (foreground changed)".to_owned());
            }
        }
        AppAction::Wait { .. } => unreachable!("wait handled before activity check"),
    }
    let text = completion_note.unwrap_or_else(|| "done".to_owned());
    let mut ui_preview = None;
    let mut connection_failed = false;
    if preview && authorized_app_id.is_some() {
        let scope = match action {
            AppAction::Click {
                target: Some(target),
                ..
            }
            | AppAction::Hover {
                target: Some(target),
                ..
            }
            | AppAction::Scroll {
                target: Some(target),
                ..
            }
            | AppAction::Type {
                target: Some(target),
                ..
            }
            | AppAction::Paste {
                target: Some(target),
                ..
            }
            | AppAction::SetValue { target, .. }
            | AppAction::SelectText { target, .. }
            | AppAction::Invoke { target }
            | AppAction::PerformAction { target, .. } => {
                resolve_target_scope(state, target, app_context, window_context)
                    .map(|target| (target.app_ref, target.app_handle, target.window_id))
            }
            AppAction::Click { target: None, .. }
            | AppAction::Hover { target: None, .. }
            | AppAction::Scroll { target: None, .. }
            | AppAction::Drag { .. } => {
                resolve_point_scope(connection, state, config, app_context, window_context)
                    .await
                    .map(|(app, handle, window)| (app, handle, Some(window)))
            }
            AppAction::Type { target: None, .. }
            | AppAction::Paste { target: None, .. }
            | AppAction::Key { .. }
            | AppAction::Show
            | AppAction::Activate => {
                resolve_app_scope(connection, state, config, app_context, window_context).await
            }
            AppAction::Wait { .. } => unreachable!("wait handled before activity check"),
        };
        if let Ok((app_ref, app_handle, window)) = scope {
            let (captured, failed) = capture_preview(
                connection,
                state,
                &app_ref,
                &app_handle,
                window.as_deref(),
                true,
            )
            .await;
            ui_preview = captured;
            connection_failed = failed;
        }
    } else if !matches!(action, AppAction::Wait { .. }) {
        // An action without an inline preview (such as a step before a trailing
        // `observe: true`) changed the window; clear its throttle so the next
        // observation immediately captures the post-action state.
        if let Some((app_ref, window)) = state.last_scope.clone() {
            state.invalidate_preview_throttle(&app_ref, window.as_deref());
        } else if let Some(app_ref) = app_context {
            state.invalidate_preview_throttle(app_ref, window_context);
        } else if let Some(window) = window_context
            && let Some(app_ref) = state.windows.get(window).cloned()
        {
            state.invalidate_preview_throttle(&app_ref, Some(window));
        }
    }
    Ok(ActionOutput {
        text,
        preview: ui_preview,
        connection_failed,
    })
}

/// Blindly types a Vault secret into one observed element.
///
/// The helper receives the plaintext once (as a `setValue` for a writable
/// value or as a click then `typeText`). Errors are scrubbed so neither the
/// value nor its length can return to the Model, and the working copy is
/// zeroized before returning.
pub(super) async fn type_secret<S>(
    connection: &SharedConnection<S>,
    state: &mut BotAppState,
    config: &ClientConfig,
    target: &str,
    text: &str,
    authorized_app_id: Option<&str>,
) -> Result<(), NativeError>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let target_ref = resolve_target_scope(state, target, None, None)?;
    authorize_app(
        connection,
        state,
        config,
        &target_ref.app_ref,
        authorized_app_id,
    )
    .await?;
    if text.chars().count() > MAX_TYPE_CHARS {
        return Err(invalid("the secret exceeds the blind-typing limit"));
    }
    refresh_activity(connection, config, state).await?;
    ensure_no_activity(
        state,
        &target_ref.app_handle,
        target_ref.window_id.as_deref(),
    )?;
    let mut secret = text.to_owned();
    let result = async {
        if target_ref.value_writable == Some(true) {
            let mut params = element_params(&target_ref);
            params.insert("value".to_owned(), json!(secret.as_str()));
            let result = call(connection, config, "setValue", Value::Object(params)).await;
            match result {
                Ok(value) => {
                    expect_dispatched(&value, "setValue")?;
                    return Ok(());
                }
                Err(error)
                    if !error.fatal
                        && matches!(error.code.as_str(), "UNSUPPORTED" | "INVALID_ARGUMENT") =>
                {
                    // A refused write changed nothing; fall through to focus
                    // and type instead.
                }
                Err(error) => return Err(error),
            }
        }
        click_element(
            connection,
            config,
            &target_ref,
            AppMouseButton::Left,
            1,
            &[],
        )
        .await?;
        type_text(
            connection,
            config,
            &target_ref.app_handle,
            target_ref.window_id.as_deref(),
            &secret,
        )
        .await
    }
    .await;
    let result = result.map_err(|error| {
        let message = if secret.is_empty() {
            error.message.clone()
        } else {
            error.message.replace(secret.as_str(), "[redacted]")
        };
        NativeError {
            code: error.code,
            message,
            fatal: error.fatal,
        }
    });
    {
        use zeroize::Zeroize as _;
        secret.zeroize();
    }
    result
}

/// Lists applications and windows with the helper, then qualifies the
/// returned accessibility tree for the Model.
pub(super) async fn observe<S>(
    connection: &SharedConnection<S>,
    state: &mut BotAppState,
    config: &ClientConfig,
    request: ObserveRequest<'_>,
) -> Result<ObserveOutput, NativeError>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let query = match request.query {
        Some(query) => {
            let query = query.trim();
            if query.is_empty() || query.chars().count() > 200 || query.contains('\0') {
                return Err(invalid("query must be 1 to 200 characters"));
            }
            Some(query.to_owned())
        }
        None => None,
    };
    let max_elements = match request.max_elements {
        Some(0) => {
            return Err(invalid(format!(
                "max_elements must be between 1 and {MAX_OBSERVE_ELEMENTS}"
            )));
        }
        Some(n) if n > MAX_OBSERVE_ELEMENTS => {
            return Err(invalid(format!(
                "max_elements must be between 1 and {MAX_OBSERVE_ELEMENTS}"
            )));
        }
        Some(n) => n,
        None => DEFAULT_MAX_ELEMENTS,
    };
    // A batch's trailing observation with no app or window follows the
    // app/window scope of the batch's own element targets first; only when no
    // target named a live observation does it fall back to the newest
    // application/window this Bot observed.
    let derived_scope = if request.app.is_none() && request.window.is_none() {
        state
            .last_scope
            .clone()
            .filter(|(app_ref, _)| state.app_refs.contains_key(app_ref))
    } else {
        None
    };
    let has_derived_scope = derived_scope.is_some();
    let (app_ref, app_handle, derived_window) = match (request.app, request.window) {
        (Some(app), _) => {
            let (app_ref, handle) = resolve_app_ref(state, app)?;
            (app_ref, handle, None)
        }
        (None, Some(window)) => {
            let app_ref = state.windows.get(window).cloned().ok_or_else(|| {
                NativeError::refused(
                    "WINDOW_UNAVAILABLE",
                    format!("unknown window {window:?}; call app_windows again"),
                )
            })?;
            let handle = state.app_refs.get(&app_ref).cloned().ok_or_else(|| {
                stale_app("the application handle expired; call app_windows again")
            })?;
            (app_ref, handle, None)
        }
        (None, None) => {
            if let Some((app_ref, window)) = derived_scope {
                let handle = state.app_refs.get(&app_ref).cloned().ok_or_else(|| {
                    stale_app("the application handle expired; call app_windows again")
                })?;
                (app_ref, handle, window)
            } else {
                // A batch's trailing observation may omit both when every step
                // used an element ref: continue with the newest application
                // this Bot observed, and its newest observed window.
                let app_ref = state
                    .latest_app
                    .clone()
                    .or_else(|| {
                        state
                            .observations
                            .iter()
                            .filter_map(|(reference, observation)| {
                                let number = reference.strip_prefix("obs-")?.parse::<u64>().ok()?;
                                Some((number, observation.app_ref.clone()))
                            })
                            .max_by_key(|(number, _)| *number)
                            .map(|(_, app_ref)| app_ref)
                    })
                    .ok_or_else(|| {
                        invalid("app_observe needs an app or window from app_windows")
                    })?;
                let handle = state.app_refs.get(&app_ref).cloned().ok_or_else(|| {
                    stale_app("the application handle expired; call app_windows again")
                })?;
                (app_ref, handle, None)
            }
        }
    };
    authorize_app(
        connection,
        state,
        config,
        &app_ref,
        request.authorized_app_id,
    )
    .await?;
    let mut requested_window = request.window.map(ToOwned::to_owned).or_else(|| {
        if request.app.is_none() && request.window.is_none() {
            if has_derived_scope {
                derived_window
            } else {
                latest_observed_window(state, &app_ref)
            }
        } else {
            None
        }
    });
    if let Some(window) = &requested_window
        && let Some(owner) = state.windows.get(window)
        && owner != &app_ref
    {
        return Err(invalid(format!(
            "window {window:?} belongs to application {owner}"
        )));
    }

    // A fresh listWindows refreshes window geometry and validates the target
    // window before the accessibility read.
    let listed = call(
        connection,
        config,
        "listWindows",
        json!({"appHandle": app_handle}),
    )
    .await?;
    let listed_windows: Vec<WindowInfo> = listed
        .as_array()
        .map(|rows| rows.iter().filter_map(parse_window).collect())
        .unwrap_or_default();
    let mut auto_scoped = false;
    if let Some(window) = &requested_window
        && !listed_windows
            .iter()
            .any(|candidate| &candidate.id == window)
    {
        // A derived newest window that has closed falls back to the normal
        // observation scope instead of failing the trailing observation.
        if request.window.is_none() {
            requested_window = None;
        }
    }
    let selected_window = match requested_window {
        Some(window) => {
            if !listed_windows
                .iter()
                .any(|candidate| candidate.id == window)
            {
                return Err(NativeError::refused(
                    "WINDOW_UNAVAILABLE",
                    format!(
                        "window {window:?} is not open in application {app_ref:?}; call app_windows again"
                    ),
                ));
            }
            Some(window)
        }
        None if config.platform == Platform::Windows => {
            let window = preferred_window(&listed_windows).ok_or_else(|| {
                NativeError::refused(
                    "WINDOW_UNAVAILABLE",
                    format!(
                        "Windows application observation needs a window, and application {app_ref:?} has no targetable window; open one and call app_windows again"
                    ),
                )
            })?;
            auto_scoped = true;
            Some(window)
        }
        None => None,
    };
    update_window_maps(
        state,
        &app_ref,
        &listed_windows,
        selected_window.as_deref(),
        true,
    );
    state
        .coordinates
        .observe(&app_handle, &geometry(&listed_windows), None);

    // A new read (or a failed one) invalidates the previous snapshot for this
    // exact app/window scope.
    let scope_key = (app_ref.clone(), selected_window.clone());
    if let Some(previous) = state.latest_observation.remove(&scope_key) {
        state.observations.remove(&previous);
    }

    let mut params = json!({
        "appHandle": app_handle,
        "maxElements": max_elements,
        "maxDepth": MAX_DEPTH,
        "includeMenus": request.include_menus,
        "showDiff": request.show_diff,
    });
    if let Some(window) = &selected_window
        && let Some(object) = params.as_object_mut()
    {
        object.insert("windowId".to_owned(), json!(window));
    }
    // Drain rows that existed before this observation and remember where the
    // pre-observation queue ends. The observation covers the observed scope's
    // rows up to this boundary; rows captured after the read are new activity
    // and stay queued for the next action.
    refresh_activity(connection, config, state).await?;
    let activity_boundary = state.next_activity_seq;
    let state_result = call(connection, config, "getState", params).await?;
    let object = require_object(&state_result)?;
    if string_field(object, "appHandle") != Some(app_handle.as_str()) {
        return Err(NativeError::refused(
            "NATIVE_PROTOCOL",
            "the native observation belongs to another application",
        ));
    }
    let observed_window = object.get("windowId").and_then(Value::as_str);
    if observed_window != selected_window.as_deref() {
        return Err(NativeError::refused(
            "NATIVE_PROTOCOL",
            "the native observation belongs to another window",
        ));
    }
    let Some(snapshot_id) = string_field(object, "snapshotId")
        .filter(|snapshot| !snapshot.is_empty())
        .map(ToOwned::to_owned)
    else {
        return Err(NativeError::refused(
            "NATIVE_PROTOCOL",
            "the native observation carries no snapshot identity",
        ));
    };
    let tree = string_field(object, "tree").unwrap_or_default().to_owned();
    let truncated = object
        .get("truncated")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let has_unreadable = object
        .get("hasUnreadableElements")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let state_windows: Vec<WindowInfo> = object
        .get("windows")
        .and_then(Value::as_array)
        .map(|rows| rows.iter().filter_map(parse_window).collect())
        .unwrap_or_default();
    update_window_maps(
        state,
        &app_ref,
        &state_windows,
        selected_window.as_deref(),
        selected_window.is_none(),
    );
    state.coordinates.observe(
        &app_handle,
        &geometry(&state_windows),
        selected_window.as_deref(),
    );

    // Rows that arrive while the tree is read are kept: the returned tree may
    // not reflect them yet, so the next action on this scope must re-observe.
    match call(connection, config, "takeWindowActivity", json!({})).await {
        Ok(value) => {
            if let Some(rows) = value.as_array() {
                record_activity(state, rows);
            }
        }
        Err(error) if error.fatal => return Err(error),
        Err(error) => tracing::debug!(
            target: "neha::computer::dsh_cua",
            code = %error.code,
            "draining window activity after observation failed"
        ),
    }
    // Consume only the pre-observation marks belonging to the observed
    // application/window. Other windows' activity, and anything that arrived
    // during the read, stays pending.
    consume_activity_for_observation(
        state,
        &app_handle,
        config.platform,
        selected_window.as_deref(),
        &listed_windows,
        activity_boundary,
    );

    let mut elements = HashMap::new();
    let mut complete_elements = false;
    if let Some(rows) = object.get("elements").and_then(Value::as_array) {
        complete_elements = true;
        for row in rows {
            let Some(element_id) = row.get("elementId").and_then(Value::as_str) else {
                continue;
            };
            if !valid_element_id(element_id) {
                continue;
            }
            elements.insert(
                element_id.to_owned(),
                ElementInfo {
                    value_writable: row.get("valueWritable").and_then(Value::as_bool),
                },
            );
        }
    }

    let number = state.next_obs + 1;
    state.next_obs = number;
    let observation = format!("obs-{number}");
    state.insert_observation(
        observation.clone(),
        Observation {
            app_ref: app_ref.clone(),
            app_handle: app_handle.clone(),
            window_id: selected_window.clone(),
            snapshot_id,
            elements,
            complete_elements,
            last_used: 0,
        },
    );
    state
        .latest_observation
        .insert(scope_key, observation.clone());
    state.latest_app = Some(app_ref.clone());
    state.last_scope = None;

    let qualified = qualify_tree(&tree, &observation);
    let mut body = String::new();
    let mut note = String::new();
    if auto_scoped {
        note.push_str(
            "Windows needs a window scope: observed the first targetable window. Pass this window to app_act for the same scope.\n",
        );
    }
    if let Some(query) = &query {
        let (filtered, matches, kept) = filter_tree(&qualified, query);
        note.push_str(&format!(
            "Filtered by query {query:?}: {matches} matching line(s), {kept} line(s) kept with ancestor context.\n"
        ));
        if matches == 0 {
            body.push_str(&format!(
                "No accessibility elements matched query {query:?}.\n"
            ));
        } else {
            body.push_str(&filtered);
        }
    } else {
        body.push_str(&qualified);
    }
    if !body.ends_with('\n') && !body.is_empty() {
        body.push('\n');
    }
    if truncated {
        body.push_str(
            "Observation truncated by maxElements/maxDepth; narrow with query or select one window.\n",
        );
    }
    if has_unreadable {
        body.push_str(
            "Some accessibility elements could not be read; [One child could not be read.] and [Child list incomplete.] markers are kept in place.\n",
        );
    }

    let mut text = format!(
        "app: {app_ref} ({})  window: {}  snapshot: {observation}\nElement refs: @{observation}:e<id> are valid until the next app_observe for this app/window.\n{note}",
        app_name(state, &app_ref),
        selected_window.as_deref().unwrap_or("application-wide"),
    );
    text.push_str(&body);

    let mut picture = None;
    let mut preview = None;
    let mut connection_failed = false;
    let wants_preview = request.preview && request.authorized_app_id.is_some();
    if request.screenshot {
        let chosen_window = match &selected_window {
            Some(window) => Some(window.clone()),
            None => object
                .get("focusedWindowId")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned)
                .filter(|window| {
                    state_windows
                        .iter()
                        .any(|candidate| &candidate.id == window)
                })
                .or_else(|| preferred_window(&state_windows)),
        };
        match chosen_window {
            None => {
                text.push_str("Screenshot skipped: no targetable window was observed.\n");
            }
            Some(window) => {
                let include_preview =
                    wants_preview && state.begin_preview(&window, std::time::Instant::now());
                match call(
                    connection,
                    config,
                    "screenshot",
                    json!({"appHandle": app_handle, "windowId": window}),
                )
                .await
                {
                    Err(error) if error.fatal => return Err(error),
                    Err(error) => {
                        text.push_str(&format!("Screenshot failed: {}\n", error.to_message()));
                    }
                    Ok(value) => match decode_screenshot(&value, &window, include_preview).await {
                        Ok(decoded) => {
                            state.coordinates.screenshot(
                                &app_handle,
                                &window,
                                decoded.bounds_width,
                                decoded.bounds_height,
                                decoded.picture.width,
                                decoded.picture.height,
                            )?;
                            text.push_str(&format!(
                                "Screenshot: window {window} ({}x{} image of {}x{} native units; absolute pixel coordinates refer to this image).\n",
                                decoded.picture.width,
                                decoded.picture.height,
                                format_dimension(decoded.bounds_width),
                                format_dimension(decoded.bounds_height),
                            ));
                            picture = Some(decoded.picture);
                            if include_preview {
                                preview = decoded.preview.map(|picture| WindowPreview {
                                    window_id: window.clone(),
                                    app_name: app_name(state, &app_ref),
                                    window_title: state
                                        .window_titles
                                        .get(&window)
                                        .cloned()
                                        .flatten(),
                                    picture: neha_computer::picture::wire_picture(&picture),
                                });
                            }
                        }
                        Err(error) => {
                            text.push_str(&format!("Screenshot failed: {}\n", error.to_message()));
                        }
                    },
                }
            }
        }
    }

    if !request.screenshot && wants_preview {
        let window = selected_window
            .clone()
            .or_else(|| {
                object
                    .get("focusedWindowId")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned)
                    .filter(|window| {
                        state_windows
                            .iter()
                            .any(|candidate| &candidate.id == window)
                    })
            })
            .or_else(|| preferred_window(&state_windows));
        if let Some(window) = window {
            let (captured, failed) = capture_preview(
                connection,
                state,
                &app_ref,
                &app_handle,
                Some(&window),
                false,
            )
            .await;
            preview = captured;
            connection_failed = failed;
        }
    }

    truncate_text(&mut text, MAX_OBSERVE_TEXT_BYTES);
    Ok(ObserveOutput {
        text,
        picture,
        preview,
        connection_failed,
    })
}

fn format_dimension(value: f64) -> String {
    if (value - value.round()).abs() < f64::EPSILON {
        format!("{}", value.round() as i64)
    } else {
        format!("{value:.1}")
    }
}

struct DecodedScreenshot {
    picture: neha_computer::picture::Picture,
    preview: Option<neha_computer::picture::Picture>,
    bounds_width: f64,
    bounds_height: f64,
}

/// One validated screenshot answer whose pixels are still encoded.
struct ScreenshotAnswer {
    data: String,
    pixel_width: u32,
    pixel_height: u32,
    bounds: Bounds,
}

fn validate_screenshot(
    value: &Value,
    expected_window: &str,
) -> Result<ScreenshotAnswer, NativeError> {
    let Some(object) = value.as_object() else {
        return Err(NativeError::refused(
            "NATIVE_PROTOCOL",
            "the native screenshot answer is not an object",
        ));
    };
    if object.get("windowId").and_then(Value::as_str) != Some(expected_window) {
        return Err(NativeError::refused(
            "NATIVE_PROTOCOL",
            "the native screenshot belongs to another window",
        ));
    }
    if object.get("mimeType").and_then(Value::as_str) != Some("image/png") {
        return Err(NativeError::refused(
            "NATIVE_PROTOCOL",
            "the native screenshot is not a PNG",
        ));
    }
    let pixel_width = object
        .get("pixelWidth")
        .and_then(Value::as_u64)
        .and_then(|value| u32::try_from(value).ok())
        .filter(|width| (1..=MAX_PNG_EDGE).contains(width))
        .ok_or_else(|| {
            NativeError::refused(
                "NATIVE_PROTOCOL",
                "the native screenshot has an invalid width",
            )
        })?;
    let pixel_height = object
        .get("pixelHeight")
        .and_then(Value::as_u64)
        .and_then(|value| u32::try_from(value).ok())
        .filter(|height| (1..=MAX_PNG_EDGE).contains(height))
        .ok_or_else(|| {
            NativeError::refused(
                "NATIVE_PROTOCOL",
                "the native screenshot has an invalid height",
            )
        })?;
    let Some(bounds) = object.get("bounds").and_then(parse_bounds) else {
        return Err(NativeError::refused(
            "NATIVE_PROTOCOL",
            "the native screenshot carries invalid window bounds",
        ));
    };
    let Some(data) = object.get("data").and_then(Value::as_str) else {
        return Err(NativeError::refused(
            "NATIVE_PROTOCOL",
            "the native screenshot carries no image data",
        ));
    };
    Ok(ScreenshotAnswer {
        data: data.to_owned(),
        pixel_width,
        pixel_height,
        bounds,
    })
}

/// Captures one preview without allowing a failure to change the action's
/// result. A fatal request failure is reported so the agent drops the shared
/// connection; its late reply then cannot enter a later request's stream.
async fn capture_preview<S>(
    connection: &SharedConnection<S>,
    state: &mut BotAppState,
    app_ref: &str,
    app_handle: &str,
    window: Option<&str>,
    force: bool,
) -> (Option<WindowPreview>, bool)
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let owned_window = match window {
        Some(window) => Some(window.to_owned()),
        None => {
            let mut known: Vec<String> = state
                .windows
                .iter()
                .filter(|(_, owner)| owner.as_str() == app_ref)
                .map(|(window, _)| window.clone())
                .collect();
            known.sort();
            if let Some(window) =
                latest_observed_window(state, app_ref).or_else(|| known.first().cloned())
            {
                Some(window)
            } else {
                // Never issue an unbounded window-list request from the
                // preview path: the action must stay inside the preview
                // budget, so an unknown window simply has no preview.
                return (None, false);
            }
        }
    };
    let Some(window) = owned_window else {
        return (None, false);
    };
    let now = std::time::Instant::now();
    if force {
        state.record_preview_attempt(&window, now);
    } else if !state.begin_preview(&window, now) {
        return (None, false);
    }
    let result = connection
        .request_best_effort(
            "screenshot",
            json!({"appHandle": app_handle, "windowId": window}),
            PREVIEW_TIMEOUT_MS,
        )
        .await;
    match result {
        Ok(value) => match decode_preview_only(&value, &window).await {
            Ok(picture) => (
                Some(WindowPreview {
                    window_title: state.window_titles.get(&window).cloned().flatten(),
                    app_name: app_name(state, app_ref),
                    window_id: window,
                    picture: neha_computer::picture::wire_picture(&picture),
                }),
                false,
            ),
            Err(_) => (None, false),
        },
        Err(error) => (None, error.fatal),
    }
}

/// Decodes a validated PNG screenshot into raw RGB bytes after checking bounds.
fn decode_png_rgb(
    data: &str,
    pixel_width: u32,
    pixel_height: u32,
) -> Result<image::RgbImage, NativeError> {
    let max_base64 = MAX_SCREENSHOT_PNG_BYTES.div_ceil(3) * 4;
    if data.len() > max_base64 {
        return Err(NativeError::refused(
            "NATIVE_RESPONSE_LIMIT",
            "the native screenshot exceeded its size limit",
        ));
    }
    let png = base64::engine::general_purpose::STANDARD
        .decode(data)
        .map_err(|_| {
            NativeError::refused(
                "NATIVE_PROTOCOL",
                "the native screenshot is not valid base64",
            )
        })?;
    if png.len() > MAX_SCREENSHOT_PNG_BYTES {
        return Err(NativeError::refused(
            "NATIVE_RESPONSE_LIMIT",
            "the native screenshot exceeded its size limit",
        ));
    }
    let mut reader =
        image::ImageReader::with_format(std::io::Cursor::new(&png), image::ImageFormat::Png);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_PNG_EDGE);
    limits.max_image_height = Some(MAX_PNG_EDGE);
    limits.max_alloc = Some(512 * 1024 * 1024);
    reader.limits(limits);
    let decoded = reader.decode().map_err(|_| {
        NativeError::refused(
            "NATIVE_PROTOCOL",
            "the native screenshot could not be decoded",
        )
    })?;
    if decoded.width() != pixel_width || decoded.height() != pixel_height {
        return Err(NativeError::refused(
            "NATIVE_PROTOCOL",
            "the native screenshot dimensions disagree with its pixels",
        ));
    }
    Ok(decoded.to_rgb8())
}

/// Decodes a native screenshot directly into a bounded UI preview JPEG without
/// cloning pixels or encoding a throwaway Model image.
fn decode_preview_png(
    data: &str,
    pixel_width: u32,
    pixel_height: u32,
) -> Result<neha_computer::picture::Picture, NativeError> {
    let rgb = decode_png_rgb(data, pixel_width, pixel_height)?;
    neha_computer::picture::encode_preview_picture_owned(rgb.into_raw(), pixel_width, pixel_height)
        .map_err(|error| {
            NativeError::refused(
                "SCREENSHOT_IMAGE_FAILED",
                format!("the native preview could not be encoded: {error}"),
            )
        })
}

async fn decode_preview_only(
    value: &Value,
    expected_window: &str,
) -> Result<neha_computer::picture::Picture, NativeError> {
    let ScreenshotAnswer {
        data,
        pixel_width,
        pixel_height,
        ..
    } = validate_screenshot(value, expected_window)?;
    tokio::task::spawn_blocking(move || decode_preview_png(&data, pixel_width, pixel_height))
        .await
        .map_err(|error| {
            NativeError::refused(
                "SCREENSHOT_IMAGE_FAILED",
                format!("the native preview decoder did not finish: {error}"),
            )
        })?
}

/// Decodes the native screenshot's PNG bytes and encodes the bounded picture.
///
/// Runs on the blocking pool: decoding a screenshot and encoding a JPEG are
/// CPU-bound and must not hold a Tokio worker.
fn decode_screenshot_png(
    data: &str,
    pixel_width: u32,
    pixel_height: u32,
    include_preview: bool,
) -> Result<
    (
        neha_computer::picture::Picture,
        Option<neha_computer::picture::Picture>,
    ),
    NativeError,
> {
    let rgb = decode_png_rgb(data, pixel_width, pixel_height)?;
    let encode_model = |rgb: image::RgbImage| {
        neha_computer::picture::encode_picture_owned(rgb.into_raw(), pixel_width, pixel_height)
            .map_err(|error| {
                NativeError::refused(
                    "SCREENSHOT_IMAGE_FAILED",
                    format!("the native screenshot could not be encoded: {error}"),
                )
            })
    };
    if include_preview {
        let picture = encode_model(rgb.clone())?;
        // Preview encoding is best-effort: a preview codec failure must never
        // discard the Model picture that already succeeded.
        let preview = neha_computer::picture::encode_preview_picture_owned(
            rgb.into_raw(),
            pixel_width,
            pixel_height,
        )
        .ok();
        Ok((picture, preview))
    } else {
        Ok((encode_model(rgb)?, None))
    }
}

async fn decode_screenshot(
    value: &Value,
    expected_window: &str,
    include_preview: bool,
) -> Result<DecodedScreenshot, NativeError> {
    let ScreenshotAnswer {
        data,
        pixel_width,
        pixel_height,
        bounds,
    } = validate_screenshot(value, expected_window)?;
    let picture = tokio::task::spawn_blocking(move || {
        decode_screenshot_png(&data, pixel_width, pixel_height, include_preview)
    })
    .await
    .map_err(|error| {
        NativeError::refused(
            "SCREENSHOT_IMAGE_FAILED",
            format!("the native screenshot decoder did not finish: {error}"),
        )
    })??;
    Ok(DecodedScreenshot {
        picture: picture.0,
        preview: picture.1,
        bounds_width: bounds.width,
        bounds_height: bounds.height,
    })
}

/// Replaces the helper's element ids with this observation's qualified
/// `@obs-N:e<id>` references.
///
/// macOS renders dense decimal ids in `- [id]` rows, tab-indented diff rows,
/// and `>id` anchors; Windows renders opaque UIA RuntimeIds (such as
/// `42/-7/9`) inside `- [id]` rows and UIA notification lines, and names a
/// removed element's previous id in parentheses. The token is bounded and
/// opaque on both platforms.
fn qualify_tree(tree: &str, observation: &str) -> String {
    let mut out = String::with_capacity(tree.len());
    for (index, line) in tree.split('\n').enumerate() {
        if index > 0 {
            out.push('\n');
        }
        out.push_str(&qualify_line(line, observation));
    }
    out
}

/// The leading bounded element-id token of a macOS diff line, followed by the
/// remainder (usually a space, `>anchor`, or `^anchor`).
fn leading_element_id(text: &str) -> Option<(&str, &str)> {
    let length = text
        .bytes()
        .take_while(|byte| !byte.is_ascii_whitespace() && !matches!(byte, b'>' | b'^'))
        .count();
    if length == 0 || !valid_element_id(&text[..length]) {
        return None;
    }
    Some((&text[..length], &text[length..]))
}

/// The leading decimal element id of a macOS numbered/diff root line.
fn leading_numeric_id(text: &str) -> Option<(&str, &str)> {
    let (id, tail) = leading_element_id(text)?;
    id.bytes()
        .all(|byte| byte.is_ascii_digit())
        .then_some((id, tail))
}

/// Whether one bracketed token has the UIA RuntimeId shape DSH emits:
/// integer parts joined by `/` (for example `42/-7/9`) or a dense decimal
/// macOS id. Ordinary bracket text such as `[One child could not be read.]`
/// or an actions list never matches.
fn valid_runtime_id(id: &str) -> bool {
    valid_element_id(id)
        && id.split('/').all(|part| {
            let digits = part.strip_prefix('-').unwrap_or(part);
            !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit())
        })
}

/// Replaces the leading `[<opaque id>]` token of one Windows tree row or
/// UIA notification with `@obs-N:e<id>`.
///
/// Windows full-tree rows look like `- [42/-7/9] Button`, while UIA
/// notifications from `NotificationBuffer.Format` look like
/// `PropertyChanged [42/-7/9] Button "Save"`: the explicit event name replaces
/// the row's `- ` prefix. Only that leading identity is qualified; a bracketed
/// number inside a title, value, or property must stay literal text.
fn qualify_bracket_refs(line: &str, observation: &str) -> Option<String> {
    const EVENTS: [&str; 9] = [
        "PropertyChanged",
        "ChildAdded",
        "ChildRemoved",
        "ChildrenBulkAdded",
        "ChildrenBulkRemoved",
        "ChildrenReordered",
        "ChildrenInvalidated",
        "TextChanged",
        "TextSelectionChanged",
    ];
    let trimmed_start = line.len() - line.trim_start_matches([' ', '\t']).len();
    let trimmed = &line[trimmed_start..];
    let open = if let Some(after) = ["- ", "+ ", "~ "]
        .into_iter()
        .find_map(|prefix| trimmed.strip_prefix(prefix))
    {
        if !after.starts_with('[') {
            return None;
        }
        trimmed_start + 2
    } else {
        let (event_len, _) = EVENTS.into_iter().find_map(|event| {
            let rest = trimmed.strip_prefix(event)?;
            let rest = rest.strip_prefix(' ')?;
            rest.starts_with('[').then_some((event.len(), rest))
        })?;
        trimmed_start + event_len + 1
    };
    let after_open = &line[open + 1..];
    let close = after_open.find(']')?;
    let id = &after_open[..close];
    if !valid_runtime_id(id) {
        return None;
    }
    Some(format!(
        "{}@{}:e{}{}",
        &line[..open],
        observation,
        id,
        &after_open[close + 1..]
    ))
}

/// Qualifies a Windows `ChildRemoved (previous ID <id>)` notification.
fn qualify_previous_id(line: &str, observation: &str) -> Option<String> {
    const MARKER: &str = "(previous ID ";
    let start = line.find(MARKER)?;
    let after = &line[start + MARKER.len()..];
    let close = after.find(')')?;
    let id = &after[..close];
    if !valid_element_id(id) {
        return None;
    }
    Some(format!(
        "{}@{observation}:e{id}{}",
        &line[..start + MARKER.len()],
        &after[close..]
    ))
}

fn qualify_line(line: &str, observation: &str) -> String {
    if let Some(qualified) = qualify_bracket_refs(line, observation) {
        return qualified;
    }
    if let Some(qualified) = qualify_previous_id(line, observation) {
        return qualified;
    }
    if let Some(rest) = line.strip_prefix('>') {
        // A moved row is `>id` followed by an optional anchor `>sibling` or
        // `^parent`; both ids are element identities the Model must see
        // qualified.
        if let Some((id, tail)) = leading_element_id(rest) {
            let mut out = format!(">@{observation}:e{id}");
            let mut tail = tail;
            while let Some(anchor) = tail.strip_prefix(|c: char| c == '>' || c == '^') {
                let marker = tail.chars().next().unwrap_or('>');
                if let Some(after_root) = anchor.strip_prefix("root") {
                    out.push(marker);
                    out.push_str("root");
                    tail = after_root;
                    continue;
                }
                if let Some((id, after)) = leading_numeric_id(anchor) {
                    out.push(marker);
                    out.push('@');
                    out.push_str(observation);
                    out.push_str(":e");
                    out.push_str(id);
                    tail = after;
                    continue;
                }
                break;
            }
            out.push_str(tail);
            return out;
        }
        return line.to_owned();
    }
    let (marker, rest) = if let Some(rest) = line.strip_prefix('+') {
        ("+", rest)
    } else if let Some(rest) = line.strip_prefix('~') {
        ("~", rest)
    } else {
        ("", line)
    };
    let tabs = rest.len() - rest.trim_start_matches('\t').len();
    let after_tabs = &rest[tabs..];
    // Numbered legacy rows are tab-indented; macOS AXTreeDifference root rows
    // have depth 0 (`0 AXWindow`, `+0^root AXWindow`, `~0 AXWindow`). Both
    // carry a decimal id and possibly an anchor.
    if let Some((id, tail)) = leading_numeric_id(after_tabs)
        && (tail.is_empty()
            || tail.starts_with(' ')
            || tail.starts_with('>')
            || tail.starts_with('^'))
    {
        let mut out = format!("{marker}{}@{observation}:e{id}", &rest[..tabs]);
        let mut tail = tail;
        while let Some(anchor) = tail.strip_prefix(|c: char| c == '>' || c == '^') {
            let marker = tail.chars().next().unwrap_or('>');
            if let Some(after_root) = anchor.strip_prefix("root") {
                out.push(marker);
                out.push_str("root");
                tail = after_root;
                continue;
            }
            if let Some((anchor_id, after)) = leading_numeric_id(anchor) {
                out.push(marker);
                out.push('@');
                out.push_str(observation);
                out.push_str(":e");
                out.push_str(anchor_id);
                tail = after;
                continue;
            }
            break;
        }
        out.push_str(tail);
        return out;
    }
    if let Some(rest) = line.strip_prefix("The focused UI element is ")
        && let Some((id, tail)) = leading_element_id(rest)
    {
        return format!("The focused UI element is @{observation}:e{id}{tail}");
    }
    line.to_owned()
}

/// Keeps lines matching `query` plus their indented ancestors, bounded to 400
/// lines so a broad query cannot flood the Model with the whole tree.
fn filter_tree(text: &str, query: &str) -> (String, usize, usize) {
    const MAX_FILTERED_LINES: usize = 400;
    let needle = query.to_ascii_lowercase();
    let lines: Vec<&str> = text.lines().collect();
    let mut selected = vec![false; lines.len()];
    let mut stack: Vec<(usize, usize)> = Vec::new();
    let mut matches = 0usize;
    for (index, line) in lines.iter().enumerate() {
        // A diff row starts with `+` or `~` before its tab/space indentation;
        // count the indentation after the marker so its ancestors stay in the
        // query's context stack.
        let indentation = line
            .strip_prefix('+')
            .or_else(|| line.strip_prefix('~'))
            .unwrap_or(line);
        let indent = indentation
            .chars()
            .take_while(|character| *character == ' ' || *character == '\t')
            .count();
        while stack.last().is_some_and(|(depth, _)| *depth >= indent) {
            stack.pop();
        }
        if line.to_ascii_lowercase().contains(&needle) {
            matches += 1;
            for (_, ancestor) in &stack {
                selected[*ancestor] = true;
            }
            selected[index] = true;
        }
        stack.push((indent, index));
    }
    let mut out = String::new();
    let mut kept = 0usize;
    for (index, line) in lines.iter().enumerate() {
        if selected[index] {
            if kept >= MAX_FILTERED_LINES {
                out.push_str("[query output truncated]\n");
                break;
            }
            out.push_str(line);
            out.push('\n');
            kept += 1;
        }
    }
    (out, matches, kept)
}

fn truncate_text(text: &mut String, limit: usize) {
    if text.len() <= limit {
        return;
    }
    let mut end = limit;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text.truncate(end);
    text.push_str("\n[observation text truncated]\n");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_and_diff_trees_are_qualified_with_the_observation_token() {
        let full = "AX scope=window\n  - [0] AXWindow\n    - [3] AXButton \"Save\" actions=[\"Press\"]\n    [One child could not be read.]";
        assert_eq!(
            qualify_tree(full, "obs-2"),
            "AX scope=window\n  - @obs-2:e0 AXWindow\n    - @obs-2:e3 AXButton \"Save\" actions=[\"Press\"]\n    [One child could not be read.]"
        );
        let numbered = "\t0 AXWindow\n\t\t5 AXButton\n";
        assert_eq!(
            qualify_tree(numbered, "obs-1"),
            "\t@obs-1:e0 AXWindow\n\t\t@obs-1:e5 AXButton\n"
        );
        let diff =
            "+\t\t7 AXButton\n~\t\t8 AXTextField\n>9>7\nThe focused UI element is 8 AXTextField";
        assert_eq!(
            qualify_tree(diff, "obs-1"),
            "+\t\t@obs-1:e7 AXButton\n~\t\t@obs-1:e8 AXTextField\n>@obs-1:e9>@obs-1:e7\nThe focused UI element is @obs-1:e8 AXTextField"
        );
        // AXTreeDifference root rows have depth 0: numbered roots, inserted
        // rows with an anchor (`^root` or `^parent`), changed rows, and moved
        // rows whose second anchor is also an element identity.
        let roots = "0 AXWindow \"Doc\"\n+0^root AXWindow \"Doc\"\n~0 AXWindow \"Doc\"\n+3^12 AXButton \"Save\"\n+7>9 AXButton \"Cancel\"\n>7>9\n>8^root";
        assert_eq!(
            qualify_tree(roots, "obs-4"),
            "@obs-4:e0 AXWindow \"Doc\"\n+@obs-4:e0^root AXWindow \"Doc\"\n~@obs-4:e0 AXWindow \"Doc\"\n+@obs-4:e3^@obs-4:e12 AXButton \"Save\"\n+@obs-4:e7>@obs-4:e9 AXButton \"Cancel\"\n>@obs-4:e7>@obs-4:e9\n>@obs-4:e8^root"
        );
        // A non-numeric header line is never mistaken for a numbered row.
        assert_eq!(qualify_tree("AX scope=window", "obs-1"), "AX scope=window");
    }

    #[test]
    fn a_tree_query_keeps_ancestor_structure_and_points_at_matches() {
        let tree = "- @obs-1:e0 AXWindow\n  - @obs-1:e1 AXGroup\n    - @obs-1:e2 AXButton \"Save\"\n    - @obs-1:e3 AXButton \"Cancel\"\n  - @obs-1:e4 AXMenu";
        let (filtered, matches, kept) = filter_tree(tree, "save");
        assert_eq!(matches, 1);
        assert_eq!(kept, 3);
        assert_eq!(
            filtered,
            "- @obs-1:e0 AXWindow\n  - @obs-1:e1 AXGroup\n    - @obs-1:e2 AXButton \"Save\"\n"
        );
        let (empty, matches, _) = filter_tree(tree, "missing");
        assert_eq!(matches, 0);
        assert!(empty.is_empty());
        // Long outputs stay bounded.
        let long = (0..1000)
            .map(|index| format!("- @obs-1:e{index} AXButton \"save {index}\""))
            .collect::<Vec<_>>()
            .join("\n");
        let (filtered, _, _) = filter_tree(&long, "save");
        assert!(filtered.len() < long.len());
        assert!(filtered.contains("[query output truncated]"));
        // A `+`/`~` diff row is indented after its marker, so its ancestors
        // stay in the query's context stack.
        let diff = "\t@obs-1:e0 AXWindow\n\t\t@obs-1:e1 AXButton \"Cancel\"\n+\t\t@obs-1:e2 AXButton \"Save\"\n~\t\t@obs-1:e3 AXButton \"Other\"";
        let (filtered, matches, kept) = filter_tree(diff, "Save");
        assert_eq!(matches, 1);
        assert_eq!(kept, 2);
        assert_eq!(
            filtered,
            "\t@obs-1:e0 AXWindow\n+\t\t@obs-1:e2 AXButton \"Save\"\n"
        );
    }

    #[test]
    fn text_truncation_stays_on_a_character_boundary() {
        let mut text = "é".repeat(100);
        truncate_text(&mut text, 11);
        assert!(text.starts_with(&"é".repeat(5)));
        assert!(text.ends_with("[observation text truncated]\n"));
    }

    fn activity_value(app: &str, window: Option<&str>, source: &str) -> Value {
        let mut row = json!({"appHandle": app, "source": source});
        if let Some(window) = window {
            row["windowId"] = json!(window);
        }
        row
    }

    fn window_info(id: &str) -> WindowInfo {
        WindowInfo {
            id: id.to_owned(),
            title: String::new(),
            bounds: Bounds {
                x: 0.0,
                y: 0.0,
                width: 100.0,
                height: 100.0,
            },
            on_screen: true,
            on_current_space: Some(true),
            cache_only: false,
        }
    }

    #[test]
    fn observations_consume_only_activity_at_or_before_their_boundary() {
        let mut state = BotAppState::default();
        let old = activity_value("h1", Some("w1"), "external-input");
        record_activity(&mut state, std::slice::from_ref(&old));
        let boundary = state.next_activity_seq;
        let new = activity_value("h1", Some("w1"), "external-input");
        record_activity(&mut state, &[new]);
        consume_activity(&mut state, "h1", Some("w1"), boundary);
        assert_eq!(
            pending_activity(&state, "h1", Some("w1")),
            Some((vec!["w1".to_owned()], true)),
            "activity captured after the boundary stays pending"
        );
        let boundary = state.next_activity_seq;
        consume_activity(&mut state, "h1", Some("w1"), boundary);
        assert_eq!(pending_activity(&state, "h1", Some("w1")), None);
        assert!(state.activity.is_empty());
    }

    #[test]
    fn a_busy_application_folds_its_activity_into_a_fail_closed_bucket() {
        let mut state = BotAppState::default();
        let rows: Vec<Value> = (0..=MAX_ACTIVITY_WINDOWS_PER_APP)
            .map(|index| {
                let window = format!("w{index}");
                activity_value("h1", Some(&window), "external-input")
            })
            .collect();
        record_activity(&mut state, &rows);
        assert_eq!(
            state.activity.len(),
            1,
            "the per-window marks folded into one bucket"
        );
        let folded = state
            .activity
            .get(&("h1".to_owned(), ActivityWindow::Any))
            .copied()
            .expect("the fold keeps an Any mark");
        assert_eq!(
            folded.external_seq, state.next_activity_seq,
            "the fold preserves the largest sequence"
        );
        assert!(ensure_no_activity(&state, "h1", Some("w0")).is_err());
        assert!(ensure_no_activity(&state, "h1", Some("w128")).is_err());
        assert!(ensure_no_activity(&state, "h1", None).is_err());
        // A window-scoped observation does not consume the folded bucket.
        let boundary = state.next_activity_seq;
        consume_activity(&mut state, "h1", Some("w0"), boundary);
        assert!(ensure_no_activity(&state, "h1", Some("w0")).is_err());
        // An application-wide observation does, at its own boundary.
        consume_activity(&mut state, "h1", None, boundary);
        assert!(state.activity.is_empty());
    }

    #[test]
    fn a_closed_window_drops_its_observations_but_never_its_activity() {
        let mut state = BotAppState::default();
        state
            .selector_refs
            .insert("sel-1".to_owned(), "app-1".to_owned());
        state.app_refs.insert("app-1".to_owned(), "h1".to_owned());
        for window in ["w1", "w2"] {
            state.windows.insert(window.to_owned(), "app-1".to_owned());
            state.insert_observation(
                format!("obs-{window}"),
                Observation {
                    app_ref: "app-1".to_owned(),
                    app_handle: "h1".to_owned(),
                    window_id: Some(window.to_owned()),
                    snapshot_id: "snap".to_owned(),
                    elements: HashMap::new(),
                    complete_elements: true,
                    last_used: 0,
                },
            );
            state.latest_observation.insert(
                ("app-1".to_owned(), Some(window.to_owned())),
                format!("obs-{window}"),
            );
        }
        record_activity(
            &mut state,
            &[
                activity_value("h1", Some("w1"), "external-input"),
                activity_value("h1", Some("w2"), "external-input"),
            ],
        );
        update_window_maps(&mut state, "app-1", &[window_info("w2")], None, true);
        assert!(!state.windows.contains_key("w1"));
        assert!(state.observations.contains_key("obs-w2"));
        assert!(
            !state.observations.contains_key("obs-w1"),
            "a closed window's element references are dropped"
        );
        assert!(
            !state
                .latest_observation
                .contains_key(&("app-1".to_owned(), Some("w1".to_owned()))),
            "a closed window's latest observation is dropped"
        );
        assert!(
            ensure_no_activity(&state, "h1", Some("w1")).is_err(),
            "closing a window never discards its pending activity"
        );
        assert!(ensure_no_activity(&state, "h1", Some("w2")).is_err());
    }

    #[test]
    fn windows_observation_clears_folded_activity_for_observed_window_and_keeps_siblings_blocked() {
        let mut state = BotAppState::default();
        let rows: Vec<Value> = (0..=MAX_ACTIVITY_WINDOWS_PER_APP)
            .map(|index| {
                let window = format!("w{index}");
                activity_value("h1", Some(&window), "external-input")
            })
            .collect();
        record_activity(&mut state, &rows);
        let boundary = state.next_activity_seq;
        // Activity that arrives on the observed window during getState must
        // survive consumption even as the pre-boundary folded bucket clears.
        record_activity(&mut state, &[activity_value("h1", Some("w1"), "other")]);
        let open = vec![window_info("w1"), window_info("w2")];
        consume_activity_for_observation(
            &mut state,
            "h1",
            Platform::Windows,
            Some("w1"),
            &open,
            boundary,
        );
        // The mid-read activity stays pending and still blocks w1, and w2 stays
        // fail-closed from the spilled pre-boundary folded mark.
        assert!(ensure_no_activity(&state, "h1", Some("w1")).is_err());
        assert!(ensure_no_activity(&state, "h1", Some("w2")).is_err());

        // Observing w1 again after the mid-read mark unblocks w1 while keeping
        // the unobserved sibling w2 fail-closed.
        let boundary_two = state.next_activity_seq;
        consume_activity_for_observation(
            &mut state,
            "h1",
            Platform::Windows,
            Some("w1"),
            &open,
            boundary_two,
        );
        assert!(
            ensure_no_activity(&state, "h1", Some("w1")).is_ok(),
            "observing w1 on Windows must clear the folded bucket for w1"
        );
        assert!(
            ensure_no_activity(&state, "h1", Some("w2")).is_err(),
            "unobserved open sibling w2 must stay blocked until it is observed"
        );
        // Observing w2 clears the final remaining mark cleanly.
        let boundary_three = state.next_activity_seq;
        consume_activity_for_observation(
            &mut state,
            "h1",
            Platform::Windows,
            Some("w2"),
            &open,
            boundary_three,
        );
        assert!(state.activity.is_empty());
    }

    #[test]
    fn non_exhaustive_window_update_preserves_sibling_observations() {
        let mut state = BotAppState::default();
        state.windows.insert("w1".to_owned(), "app-1".to_owned());
        state.windows.insert("w2".to_owned(), "app-1".to_owned());
        state.insert_observation(
            "obs-w1".to_owned(),
            Observation {
                app_ref: "app-1".to_owned(),
                app_handle: "h1".to_owned(),
                window_id: Some("w1".to_owned()),
                snapshot_id: "s1".to_owned(),
                elements: HashMap::new(),
                complete_elements: true,
                last_used: 0,
            },
        );
        state.insert_observation(
            "obs-w2".to_owned(),
            Observation {
                app_ref: "app-1".to_owned(),
                app_handle: "h1".to_owned(),
                window_id: Some("w2".to_owned()),
                snapshot_id: "s2".to_owned(),
                elements: HashMap::new(),
                complete_elements: true,
                last_used: 0,
            },
        );
        update_window_maps(&mut state, "app-1", &[window_info("w1")], Some("w1"), false);
        assert!(state.windows.contains_key("w2"));
        assert!(state.observations.contains_key("obs-w2"));
    }
}

#[cfg(all(test, unix))]
mod helper_tests {
    use std::sync::{Arc, Mutex};

    use super::super::agent::{BotAppState, protected_app_identity};
    use super::super::protocol::ClientConfig;
    use super::super::test_support::FakeHelper;
    use super::*;

    const WINDOW: &str = r#"{"windowId":"w1","appName":"Notes","title":"Doc","bounds":{"x":10.0,"y":20.0,"width":1000.0,"height":500.0},"isOnScreen":true,"onCurrentSpace":true}"#;

    fn tiny_png() -> (Vec<u8>, String) {
        use image::ImageEncoder as _;
        let mut bytes = Vec::new();
        let encoder = image::codecs::png::PngEncoder::new(&mut bytes);
        encoder
            .write_image(
                &[10, 20, 30, 200, 100, 50, 1, 2, 3, 4, 5, 6],
                2,
                2,
                image::ExtendedColorType::Rgb8,
            )
            .unwrap();
        let encoded = base64::engine::general_purpose::STANDARD.encode(&bytes);
        (bytes, encoded)
    }

    fn base_handler(
        windows: Arc<Mutex<Vec<Value>>>,
        activity: Arc<Mutex<Vec<Value>>>,
    ) -> impl Fn(&str, &Value) -> Result<Value, (String, String)> + Send + Sync + 'static {
        let (_, png) = tiny_png();
        move |method, params| match method {
            "listApps" => Ok(json!([{
                "id": "app-id-1",
                "name": "Notes",
                "identity": "/Applications/Notes.app",
                "isRunning": true,
            }])),
            "getApp" => Ok(json!({
                "appHandle": "h1",
                "name": "Notes",
                "bundleId": "com.apple.Notes",
                "running": true,
            })),
            "listWindows" => Ok(Value::Array(windows.lock().unwrap().clone())),
            "getState" => {
                let window = windows.lock().unwrap()[0].clone();
                Ok(json!({
                    "appHandle": "h1",
                    "windowId": params.get("windowId").cloned().unwrap_or(Value::Null),
                    "snapshotId": "snap-1",
                    "tree": "AX scope=window\n  - [0] AXWindow \"Doc\"\n    - [4] AXButton \"Save\"\n    - [5] AXButton \"Cancel\"\n    - [One child could not be read.]",
                    "windows": [window],
                    "elements": [
                        {"elementId": "0", "role": "AXWindow", "valueWritable": false},
                        {"elementId": "4", "role": "AXButton", "actions": ["AXPress"], "valueWritable": false},
                        {"elementId": "5", "role": "AXButton", "actions": ["AXPress"], "valueWritable": true}
                    ],
                    "truncated": false,
                    "hasUnreadableElements": true,
                    "focusedWindowId": "w1",
                }))
            }
            "screenshot" => Ok(json!({
                "mimeType": "image/png",
                "data": png,
                "pixelWidth": 2,
                "pixelHeight": 2,
                "bounds": {"x": 10.0, "y": 20.0, "width": 1000.0, "height": 500.0},
                "windowId": "w1",
                "coordinateSpace": "window-points",
            })),
            "takeWindowActivity" => Ok(Value::Array(activity.lock().unwrap().clone())),
            "click" | "typeText" | "setValue" | "pressKey" | "invoke" | "mouseMove" | "drag"
            | "scroll" | "paste" | "show" | "activate" | "selectText" => {
                Ok(json!({"dispatched": true, "foregroundChanged": false}))
            }
            "performAction" => Ok(json!({"dispatched": true})),
            _ => Err(("UNSUPPORTED".to_owned(), method.to_owned())),
        }
    }

    fn window_value() -> Value {
        serde_json::from_str(WINDOW).unwrap()
    }

    fn scripted_activity<F>(
        base: F,
        batches: Vec<Vec<Value>>,
    ) -> impl Fn(&str, &Value) -> Result<Value, (String, String)> + Send + Sync + 'static
    where
        F: Fn(&str, &Value) -> Result<Value, (String, String)> + Send + Sync + 'static,
    {
        let queue = Arc::new(Mutex::new(std::collections::VecDeque::from(batches)));
        move |method, params| {
            if method == "takeWindowActivity" {
                return Ok(Value::Array(
                    queue.lock().unwrap().pop_front().unwrap_or_default(),
                ));
            }
            base(method, params)
        }
    }

    fn activity_row(window: &str) -> Value {
        json!({
            "appHandle": "h1",
            "windowId": window,
            "source": "external-input",
        })
    }

    fn observe_request<'a>(query: Option<&'a str>, screenshot: bool) -> ObserveRequest<'a> {
        ObserveRequest {
            app: Some("app-1"),
            window: Some("w1"),
            query,
            show_diff: false,
            include_menus: false,
            screenshot,
            max_elements: Some(100),
            authorized_app_id: None,
            preview: false,
        }
    }

    fn observe_scope_request<'a>(app: &'a str, window: &'a str) -> ObserveRequest<'a> {
        ObserveRequest {
            app: Some(app),
            window: Some(window),
            query: None,
            show_diff: false,
            include_menus: false,
            screenshot: false,
            max_elements: Some(100),
            authorized_app_id: None,
            preview: false,
        }
    }

    fn click_target(target: &str) -> AppAction {
        AppAction::Click {
            target: Some(target.to_owned()),
            x: None,
            y: None,
            relative: false,
            button: AppMouseButton::Left,
            count: 1,
            modifiers: Vec::new(),
        }
    }

    #[tokio::test]
    async fn a_preview_only_observe_keeps_the_model_picture_empty() {
        let windows = Arc::new(Mutex::new(vec![window_value()]));
        let activity = Arc::new(Mutex::new(Vec::new()));
        let helper = FakeHelper::start(base_handler(windows, activity)).await;
        let connection = helper.connect().await;
        let config = ClientConfig::platform();
        let mut state = BotAppState::default();
        list_windows(&connection, &mut state, &config, None)
            .await
            .unwrap();

        let output = observe(
            &connection,
            &mut state,
            &config,
            ObserveRequest {
                preview: true,
                authorized_app_id: Some("com.apple.notes"),
                ..observe_request(None, false)
            },
        )
        .await
        .unwrap();
        assert!(output.picture.is_none());
        let preview = output.preview.expect("a preview-only capture");
        assert_eq!(preview.window_id, "w1");
        assert_eq!(preview.app_name, "Notes");
        assert_eq!(preview.window_title.as_deref(), Some("Doc"));
        assert!(preview.picture.width <= 640 && preview.picture.height <= 640);
        assert_eq!(
            helper
                .requests()
                .iter()
                .filter(|(method, _)| method == "screenshot")
                .count(),
            1
        );
    }

    #[tokio::test]
    async fn a_failed_model_screenshot_never_causes_a_second_preview_capture() {
        let windows = Arc::new(Mutex::new(vec![window_value()]));
        let activity = Arc::new(Mutex::new(Vec::new()));
        let base = base_handler(Arc::clone(&windows), Arc::clone(&activity));
        let helper = FakeHelper::start(move |method, params| {
            if method == "screenshot" {
                return Err((
                    "NATIVE_OPERATION".to_owned(),
                    "the window could not be captured".to_owned(),
                ));
            }
            base(method, params)
        })
        .await;
        let connection = helper.connect().await;
        let config = ClientConfig::platform();
        let mut state = BotAppState::default();
        list_windows(&connection, &mut state, &config, None)
            .await
            .unwrap();

        let output = observe(
            &connection,
            &mut state,
            &config,
            ObserveRequest {
                preview: true,
                authorized_app_id: Some("com.apple.notes"),
                ..observe_request(None, true)
            },
        )
        .await
        .unwrap();
        assert!(
            output.text.contains("Screenshot failed:"),
            "{}",
            output.text
        );
        assert!(output.picture.is_none());
        assert!(output.preview.is_none());
        assert_eq!(
            helper
                .requests()
                .iter()
                .filter(|(method, _)| method == "screenshot")
                .count(),
            1,
            "a failed model capture is not retried for a preview"
        );
    }

    #[tokio::test]
    async fn waits_user_activity_and_action_errors_never_capture_a_preview() {
        let windows = Arc::new(Mutex::new(vec![window_value()]));
        let activity = Arc::new(Mutex::new(Vec::new()));
        let helper = FakeHelper::start(scripted_activity(
            base_handler(Arc::clone(&windows), Arc::clone(&activity)),
            vec![vec![], vec![], vec![activity_row("w1")]],
        ))
        .await;
        let connection = helper.connect().await;
        let config = ClientConfig::platform();
        let mut state = BotAppState::default();
        list_windows(&connection, &mut state, &config, None)
            .await
            .unwrap();
        observe(
            &connection,
            &mut state,
            &config,
            observe_request(None, false),
        )
        .await
        .unwrap();

        let error = perform_action(
            &connection,
            &mut state,
            &config,
            Some("app-1"),
            Some("w1"),
            &click_target("@obs-1:e4"),
            Some("com.apple.notes"),
            false,
            true,
        )
        .await
        .unwrap_err();
        assert_eq!(error.code, "USER_ACTIVE");
        let error = perform_action(
            &connection,
            &mut state,
            &config,
            Some("app-1"),
            Some("w1"),
            &click_target("@obs-1:e9"),
            Some("com.apple.notes"),
            false,
            true,
        )
        .await
        .unwrap_err();
        assert_eq!(error.code, "STALE_SNAPSHOT");
        let waited = perform_action(
            &connection,
            &mut state,
            &config,
            None,
            None,
            &AppAction::Wait { ms: 1 },
            Some("com.apple.notes"),
            false,
            true,
        )
        .await
        .unwrap();
        assert!(waited.preview.is_none());
        assert!(
            !helper
                .requests()
                .iter()
                .any(|(method, _)| method == "screenshot"),
            "neither USER_ACTIVE nor another error captures pixels"
        );
    }

    #[test]
    fn closing_a_window_forgets_its_preview_throttle_and_title() {
        let mut state = BotAppState::default();
        update_window_maps(
            &mut state,
            "app-1",
            &[WindowInfo {
                id: "w1".to_owned(),
                title: "Doc".to_owned(),
                bounds: Bounds {
                    x: 0.0,
                    y: 0.0,
                    width: 800.0,
                    height: 600.0,
                },
                on_screen: true,
                on_current_space: Some(true),
                cache_only: false,
            }],
            None,
            true,
        );
        assert!(state.begin_preview("w1", std::time::Instant::now()));
        assert_eq!(state.window_titles.get("w1"), Some(&Some("Doc".to_owned())));

        update_window_maps(&mut state, "app-1", &[], None, true);
        assert!(!state.windows.contains_key("w1"));
        assert!(!state.preview_attempts.contains_key("w1"));
        assert!(!state.window_titles.contains_key("w1"));
    }

    #[tokio::test]
    async fn list_observe_and_act_round_trip_through_the_helper_protocol() {
        let windows = Arc::new(Mutex::new(vec![window_value()]));
        let activity = Arc::new(Mutex::new(Vec::new()));
        let handler = base_handler(Arc::clone(&windows), Arc::clone(&activity));
        let helper = FakeHelper::start(handler).await;
        let connection = helper.connect().await;
        let config = ClientConfig::platform();
        let mut state = BotAppState::default();

        let records = list_windows(&connection, &mut state, &config, None)
            .await
            .unwrap();
        let record = &records[0];
        assert_eq!(record["app"], "app-1");
        assert_eq!(record["window_id"], "w1");
        assert_eq!(record["id"], "w1");
        assert_eq!(record["title"], "Doc");
        assert_eq!(record["app_name"], "Notes");
        assert_eq!(record["bundle_id"], "com.apple.Notes");
        assert_eq!(record["pid"], Value::Null);
        assert_eq!(record["accessible"], true);
        assert_eq!(record["is_on_screen"], true);

        let output = observe(
            &connection,
            &mut state,
            &config,
            observe_request(None, true),
        )
        .await
        .unwrap();
        let text = output.text;
        let picture = output.picture;
        assert!(
            text.contains("app: app-1 (Notes)  window: w1  snapshot: obs-1"),
            "{text}"
        );
        assert!(text.contains("- @obs-1:e0 AXWindow \"Doc\""), "{text}");
        assert!(text.contains("- @obs-1:e4 AXButton \"Save\""), "{text}");
        assert!(text.contains("[One child could not be read.]"), "{text}");
        assert!(text.contains("Screenshot: window w1 (2x2 image of 1000x500 native units"));
        let picture = picture.expect("same-call screenshot");
        assert!(picture.width <= 1280 && picture.height <= 1280);
        assert!(picture.bytes.starts_with(&[0xFF, 0xD8]), "JPEG encoded");
        // Absolute model pixels refer to the delivered JPEG; relative uses
        // thousandths of the native window size.
        assert_eq!(
            state.coordinates.convert("h1", "w1", 1, 1, false).unwrap(),
            (500.0, 250.0)
        );
        assert_eq!(
            state
                .coordinates
                .convert("h1", "w1", 500, 500, true)
                .unwrap(),
            (500.0, 250.0)
        );

        assert_eq!(
            perform_action(
                &connection,
                &mut state,
                &config,
                Some("app-1"),
                Some("w1"),
                &click_target("@obs-1:e4"),
                None,
                false,
                false,
            )
            .await
            .unwrap()
            .text,
            "done"
        );
        assert_eq!(
            perform_action(
                &connection,
                &mut state,
                &config,
                None,
                Some("w1"),
                &AppAction::Click {
                    target: None,
                    x: Some(1),
                    y: Some(1),
                    relative: false,
                    button: AppMouseButton::Left,
                    count: 1,
                    modifiers: Vec::new(),
                },
                None,
                false,
                false,
            )
            .await
            .unwrap()
            .text,
            "done"
        );
        let requests = helper.requests();
        let clicks: Vec<&Value> = requests
            .iter()
            .filter(|(method, _)| method == "click")
            .map(|(_, params)| params)
            .collect();
        assert_eq!(clicks.len(), 2);
        assert_eq!(clicks[0]["snapshotId"], "snap-1");
        assert_eq!(clicks[0]["elementId"], "4");
        assert_eq!(clicks[0]["appHandle"], "h1");
        assert_eq!(clicks[0]["windowId"], "w1");
        assert_eq!(clicks[0]["mouseButton"], "left");
        assert_eq!(clicks[0]["clickCount"], 1);
        assert_eq!(clicks[1]["windowId"], "w1");
        assert_eq!(clicks[1]["x"], 500.0);
        assert_eq!(clicks[1]["y"], 250.0);
        assert_eq!(
            requests
                .iter()
                .filter(|(method, _)| method == "takeWindowActivity")
                .count(),
            4,
            "two drains around the observation and one check before each of the two actions"
        );
        // The PNG was never sent anywhere else; only the JPEG result exists.
        let _ = picture;
    }

    #[tokio::test]
    async fn query_filtering_keeps_ancestors_and_a_new_observation_expires_old_refs() {
        let windows = Arc::new(Mutex::new(vec![window_value()]));
        let activity = Arc::new(Mutex::new(Vec::new()));
        let helper = FakeHelper::start(base_handler(windows, activity)).await;
        let connection = helper.connect().await;
        let config = ClientConfig::platform();
        let mut state = BotAppState::default();
        list_windows(&connection, &mut state, &config, None)
            .await
            .unwrap();
        let output = observe(
            &connection,
            &mut state,
            &config,
            observe_request(Some("Save"), false),
        )
        .await
        .unwrap();
        let filtered = output.text;
        let picture = output.picture;
        assert!(picture.is_none());
        assert!(
            filtered.contains("@obs-1:e0 AXWindow \"Doc\""),
            "{filtered}"
        );
        assert!(
            filtered.contains("@obs-1:e4 AXButton \"Save\""),
            "{filtered}"
        );
        assert!(!filtered.contains("Cancel"), "{filtered}");
        assert!(
            filtered.contains("Filtered by query \"Save\": 1 matching line(s), 3 line(s) kept"),
            "{filtered}"
        );

        // A second observation for the same scope replaces obs-1.
        let output = observe(
            &connection,
            &mut state,
            &config,
            observe_request(None, false),
        )
        .await
        .unwrap();
        assert!(output.text.contains("snapshot: obs-2"), "{}", output.text);
        let error = perform_action(
            &connection,
            &mut state,
            &config,
            Some("app-1"),
            Some("w1"),
            &click_target("@obs-1:e4"),
            None,
            false,
            false,
        )
        .await
        .unwrap_err();
        assert_eq!(error.code, "STALE_SNAPSHOT");
        assert!(error.message.contains("app_observe"), "{}", error.message);
        // An element that was not in the observation is refused before the
        // helper sees it.
        let error = perform_action(
            &connection,
            &mut state,
            &config,
            Some("app-1"),
            Some("w1"),
            &click_target("@obs-2:e99"),
            None,
            false,
            false,
        )
        .await
        .unwrap_err();
        assert_eq!(error.code, "STALE_SNAPSHOT");
        assert!(
            !helper
                .requests()
                .iter()
                .any(|(method, _)| method == "click"),
            "a stale ref never reaches the helper"
        );
    }

    #[tokio::test]
    async fn user_activity_during_or_after_observation_blocks_until_reobserved() {
        let windows = Arc::new(Mutex::new(vec![window_value()]));
        let activity = Arc::new(Mutex::new(Vec::new()));
        let handler = base_handler(windows, activity);
        // pre-observe, during-observe, action check, re-observe pre/post, action check
        let helper = FakeHelper::start(scripted_activity(
            handler,
            vec![
                vec![],
                vec![activity_row("w1")],
                vec![],
                vec![],
                vec![],
                vec![],
            ],
        ))
        .await;
        let connection = helper.connect().await;
        let config = ClientConfig::platform();
        let mut state = BotAppState::default();
        list_windows(&connection, &mut state, &config, None)
            .await
            .unwrap();
        observe(
            &connection,
            &mut state,
            &config,
            observe_request(None, false),
        )
        .await
        .unwrap();
        assert_eq!(state.activity.len(), 1, "activity during the read is kept");
        let error = perform_action(
            &connection,
            &mut state,
            &config,
            Some("app-1"),
            Some("w1"),
            &click_target("@obs-1:e4"),
            None,
            false,
            false,
        )
        .await
        .unwrap_err();
        assert_eq!(error.code, "USER_ACTIVE");
        assert!(error.message.contains("window(s) w1"), "{}", error.message);
        let error = type_secret(
            &connection,
            &mut state,
            &config,
            "@obs-1:e5",
            "secret-value",
            None,
        )
        .await
        .unwrap_err();
        assert_eq!(error.code, "USER_ACTIVE");
        assert!(
            !helper
                .requests()
                .iter()
                .any(|(method, _)| matches!(method.as_str(), "setValue" | "click")),
            "activity blocks input before anything reaches the helper"
        );
        // A wait does not touch the desktop and is not blocked.
        assert_eq!(
            perform_action(
                &connection,
                &mut state,
                &config,
                None,
                None,
                &AppAction::Wait { ms: 1 },
                None,
                false,
                false,
            )
            .await
            .unwrap()
            .text,
            "done"
        );
        // A new observation covers the target window's retained row.
        observe(
            &connection,
            &mut state,
            &config,
            observe_request(None, false),
        )
        .await
        .unwrap();
        assert!(state.activity.is_empty());
        assert_eq!(
            perform_action(
                &connection,
                &mut state,
                &config,
                Some("app-1"),
                Some("w1"),
                &click_target("@obs-2:e4"),
                None,
                false,
                false,
            )
            .await
            .unwrap()
            .text,
            "done"
        );
    }

    #[tokio::test]
    async fn activity_after_observation_reaches_the_next_action_check() {
        let windows = Arc::new(Mutex::new(vec![window_value()]));
        let activity = Arc::new(Mutex::new(Vec::new()));
        let handler = base_handler(windows, activity);
        // observe pre, observe post, action check (activity arrives now), re-observe pre/post
        let helper = FakeHelper::start(scripted_activity(
            handler,
            vec![vec![], vec![], vec![activity_row("w1")], vec![], vec![]],
        ))
        .await;
        let connection = helper.connect().await;
        let config = ClientConfig::platform();
        let mut state = BotAppState::default();
        list_windows(&connection, &mut state, &config, None)
            .await
            .unwrap();
        observe(
            &connection,
            &mut state,
            &config,
            observe_request(None, false),
        )
        .await
        .unwrap();
        let error = perform_action(
            &connection,
            &mut state,
            &config,
            Some("app-1"),
            Some("w1"),
            &click_target("@obs-1:e4"),
            None,
            false,
            false,
        )
        .await
        .unwrap_err();
        assert_eq!(error.code, "USER_ACTIVE");
        assert!(
            !helper
                .requests()
                .iter()
                .any(|(method, _)| method == "click")
        );
    }

    #[tokio::test]
    async fn a_window_size_change_drops_the_screenshot_mapping() {
        let first = window_value();
        let mut resized = window_value();
        resized["bounds"]["width"] = json!(1200.0);
        let windows = Arc::new(Mutex::new(vec![first]));
        let activity = Arc::new(Mutex::new(Vec::new()));
        let helper = FakeHelper::start(base_handler(Arc::clone(&windows), activity)).await;
        let connection = helper.connect().await;
        let config = ClientConfig::platform();
        let mut state = BotAppState::default();
        list_windows(&connection, &mut state, &config, None)
            .await
            .unwrap();
        observe(
            &connection,
            &mut state,
            &config,
            observe_request(None, true),
        )
        .await
        .unwrap();
        assert!(state.coordinates.convert("h1", "w1", 1, 1, false).is_ok());
        // The next observation reports a resize; the old absolute pixel
        // binding must not be scaled silently.
        *windows.lock().unwrap() = vec![resized];
        observe(
            &connection,
            &mut state,
            &config,
            observe_request(None, false),
        )
        .await
        .unwrap();
        let error = state
            .coordinates
            .convert("h1", "w1", 1, 1, false)
            .unwrap_err();
        assert_eq!(error.code, "SCREENSHOT_REQUIRED");
        assert_eq!(
            state
                .coordinates
                .convert("h1", "w1", 500, 500, true)
                .unwrap(),
            (600.0, 250.0)
        );
    }

    #[tokio::test]
    async fn type_secret_prefers_set_value_and_never_echoes_the_secret() {
        let windows = Arc::new(Mutex::new(vec![window_value()]));
        let activity = Arc::new(Mutex::new(Vec::new()));
        let secret = "Vault-Secret-42!";
        let handler = base_handler(windows, activity);
        let helper = FakeHelper::start(move |method, params| {
            if method == "setValue" && params.get("value").and_then(Value::as_str) == Some(secret) {
                return Err((
                    "NATIVE_OPERATION".to_owned(),
                    format!("native write failed for {secret}"),
                ));
            }
            handler(method, params)
        })
        .await;
        let connection = helper.connect().await;
        let config = ClientConfig::platform();
        let mut state = BotAppState::default();
        list_windows(&connection, &mut state, &config, None)
            .await
            .unwrap();
        observe(
            &connection,
            &mut state,
            &config,
            observe_request(None, false),
        )
        .await
        .unwrap();
        // Element 5 is valueWritable; setValue is attempted and its error is
        // scrubbed before returning.
        let error = type_secret(&connection, &mut state, &config, "@obs-1:e5", secret, None)
            .await
            .unwrap_err();
        assert!(!error.message.contains(secret), "{}", error.message);
        assert!(error.message.contains("[redacted]"), "{}", error.message);
        // Element 4 is not valueWritable: click then typeText carries the
        // secret once and reports success without echoing it.
        type_secret(&connection, &mut state, &config, "@obs-1:e4", secret, None)
            .await
            .unwrap();
        let requests = helper.requests();
        let value_request = requests
            .iter()
            .find(|(method, _)| method == "setValue")
            .expect("setValue attempted");
        assert_eq!(value_request.1["value"], secret);
        assert_eq!(value_request.1["elementId"], "5");
        let typed = requests
            .iter()
            .find(|(method, _)| method == "typeText")
            .expect("typeText after click");
        assert_eq!(typed.1["text"], secret);
        // A stale target is refused before any secret leaves the daemon.
        let error = type_secret(&connection, &mut state, &config, "@obs-1:e9", secret, None)
            .await
            .unwrap_err();
        assert_eq!(error.code, "STALE_SNAPSHOT");
    }

    #[test]
    fn protected_filter_never_hides_unrelated_apps() {
        assert!(protected_app_identity("Neha", None, None, None));
        assert!(!protected_app_identity(
            "Notes",
            Some("com.apple.Notes"),
            None,
            None
        ));
    }

    #[test]
    fn windows_opaque_runtime_ids_are_qualified_as_bounded_tokens() {
        let tree = "AX scope=window\n  - [42/-7/9] Pane \"Doc\"\n    - [42/-7/8] Button \"Save\"\n  - [One child could not be read.]";
        assert_eq!(
            qualify_tree(tree, "obs-3"),
            "AX scope=window\n  - @obs-3:e42/-7/9 Pane \"Doc\"\n    - @obs-3:e42/-7/8 Button \"Save\"\n  - [One child could not be read.]"
        );
        // Real DSH NotificationBuffer.Format output: the event name replaces
        // a row's `- ` prefix (`PropertyChanged [42/-7/9] ...`), never
        // `PropertyChanged - [42/-7/9]`.
        let diff = "PropertyChanged [42/-7/9] Button \"Save\"\nTextChanged [42/-7/8] Edit = \"draft\"\nChildRemoved (previous ID 42/-7/10)\nNo UIA notifications received.\nDiff too large. Showing the current tree instead.\n- [42/-7/9] Pane";
        assert_eq!(
            qualify_tree(diff, "obs-1"),
            "PropertyChanged @obs-1:e42/-7/9 Button \"Save\"\nTextChanged @obs-1:e42/-7/8 Edit = \"draft\"\nChildRemoved (previous ID @obs-1:e42/-7/10)\nNo UIA notifications received.\nDiff too large. Showing the current tree instead.\n- @obs-1:e42/-7/9 Pane"
        );
        // Only the leading identity is qualified; bracketed text inside a
        // title, value, or property stays literal.
        let values = "PropertyChanged [42/-7/9] Edit = \"[42/-7/8]\"\n- [42/-7/9] Button \"Open [456]\"\nChildAdded Button \"[42/-7/9]\"";
        assert_eq!(
            qualify_tree(values, "obs-1"),
            "PropertyChanged @obs-1:e42/-7/9 Edit = \"[42/-7/8]\"\n- @obs-1:e42/-7/9 Button \"Open [456]\"\nChildAdded Button \"[42/-7/9]\""
        );
        // The two bulk-children UIA notifications DSH emits keep the same
        // leading identity qualification as the other event prefixes.
        let bulk = "ChildrenBulkAdded [42/-7/9] Pane\nChildrenBulkRemoved [42/-7/8] Button";
        assert_eq!(
            qualify_tree(bulk, "obs-2"),
            "ChildrenBulkAdded @obs-2:e42/-7/9 Pane\nChildrenBulkRemoved @obs-2:e42/-7/8 Button"
        );
        // A malformed or oversized id stays untouched and is refused later.
        assert_eq!(
            qualify_tree("- [42/-7/9 stray] Button", "obs-1"),
            "- [42/-7/9 stray] Button"
        );
        assert!(!valid_element_id(&"a".repeat(MAX_ELEMENT_ID_BYTES + 1)));
        assert!(!valid_element_id("42:7"));
        assert!(!valid_element_id(""));
        assert!(valid_element_id("42/-7/9"));
        assert!(valid_runtime_id("42/-7/9"));
        assert!(valid_runtime_id("0"));
        assert!(!valid_runtime_id("AXPress"));
        assert!(!valid_runtime_id("42/-7/9 stray"));
    }

    #[tokio::test]
    async fn windows_observe_and_act_keep_their_window_scope_and_opaque_element_ids() {
        use super::super::test_support::FakeHelper;

        let windows = json!([
            {
                "windowId": "w-cache",
                "title": "Hidden",
                "bounds": {"x": 0.0, "y": 0.0, "width": 10.0, "height": 10.0},
                "isOnScreen": true,
                "onCurrentSpace": null,
                "cacheOnly": true,
            },
            {
                "windowId": "w1",
                "title": "Doc",
                "bounds": {"x": 0.0, "y": 0.0, "width": 800.0, "height": 600.0},
                "isOnScreen": true,
                "onCurrentSpace": null,
            },
            {
                "windowId": "w2",
                "title": "Other",
                "bounds": {"x": 0.0, "y": 0.0, "width": 800.0, "height": 600.0},
                "isOnScreen": false,
                "onCurrentSpace": null,
            }
        ]);
        let listed = windows.clone();
        let helper = FakeHelper::start(move |method, params| match method {
            "listApps" => Ok(json!([{
                "id": "app-id-1",
                "name": "Notes",
                "identity": "C:\\Program Files\\Notes\\Notes.exe",
                "isRunning": true,
            }])),
            "getApp" => Ok(json!({
                "appHandle": "h1",
                "name": "Notes",
                "bundleId": "notes.exe",
                "running": true,
            })),
            "listWindows" => Ok(listed.clone()),
            "getState" => {
                if params.get("windowId").and_then(Value::as_str) != Some("w1") {
                    return Err((
                        "UNSUPPORTED".to_owned(),
                        "Windows getState requires the selected windowId".to_owned(),
                    ));
                }
                Ok(json!({
                    "appHandle": "h1",
                    "windowId": "w1",
                    "focusedWindowId": "w1",
                    "snapshotId": "snap-win",
                    "tree": "AX scope=window\n  - [42/-7/9] Pane \"Doc\"\n    - [42/-7/8] Button \"Save\"",
                    "windows": [listed[1], listed[2]],
                    "truncated": false,
                    "hasUnreadableElements": false,
                }))
            }
            "takeWindowActivity" => Ok(json!([])),
            "click" => {
                if params.get("windowId").and_then(Value::as_str) != Some("w1")
                    || !matches!(
                        params.get("elementId").and_then(Value::as_str),
                        Some("42/-7/9" | "42/-7/8")
                    )
                {
                    return Err((
                        "UNSUPPORTED".to_owned(),
                        "Windows element click needs the window and opaque RuntimeId".to_owned(),
                    ));
                }
                Ok(json!({"dispatched": true}))
            }
            "typeText" | "pressKey" => {
                if params.get("windowId").and_then(Value::as_str) != Some("w1") {
                    return Err((
                        "UNSUPPORTED".to_owned(),
                        "Windows input requires the selected windowId".to_owned(),
                    ));
                }
                Ok(json!({"dispatched": true}))
            }
            _ => Err(("UNSUPPORTED".to_owned(), method.to_owned())),
        })
        .await;
        let connection = helper.connect().await;
        let mut config = ClientConfig::platform();
        config.platform = Platform::Windows;
        let mut state = BotAppState::default();
        let records = list_windows(&connection, &mut state, &config, None)
            .await
            .unwrap();
        let listed_ids: Vec<&str> = records
            .iter()
            .filter_map(|record| record["window_id"].as_str())
            .collect();
        assert_eq!(listed_ids, ["w1", "w2"], "cache-only windows stay private");
        assert_eq!(state.windows.get("w-cache"), None);

        let output = observe(
            &connection,
            &mut state,
            &config,
            ObserveRequest {
                app: Some("app-1"),
                window: None,
                query: None,
                show_diff: false,
                include_menus: false,
                screenshot: false,
                max_elements: Some(100),
                authorized_app_id: None,
                preview: false,
            },
        )
        .await
        .unwrap();
        let text = output.text;
        let picture = output.picture;
        assert!(picture.is_none());
        assert!(text.contains("window: w1"), "{text}");
        assert!(text.contains("Windows needs a window scope"), "{text}");
        assert!(text.contains("@obs-1:e42/-7/9"), "{text}");
        assert!(!text.contains("w-cache"), "{text}");
        assert!(!text.contains("w2"), "{text}");

        perform_action(
            &connection,
            &mut state,
            &config,
            Some("app-1"),
            None,
            &click_target("@obs-1:e42/-7/9"),
            None,
            false,
            false,
        )
        .await
        .unwrap();
        perform_action(
            &connection,
            &mut state,
            &config,
            Some("app-1"),
            None,
            &AppAction::Type {
                target: None,
                text: "hello".to_owned(),
            },
            None,
            false,
            false,
        )
        .await
        .unwrap();
        perform_action(
            &connection,
            &mut state,
            &config,
            Some("app-1"),
            None,
            &AppAction::Key {
                key: "s".to_owned(),
                modifiers: vec![AppModifier::Control],
            },
            None,
            false,
            false,
        )
        .await
        .unwrap();
        perform_action(
            &connection,
            &mut state,
            &config,
            Some("app-1"),
            None,
            &AppAction::Paste {
                target: None,
                text: "line one\nline two".to_owned(),
            },
            None,
            false,
            false,
        )
        .await
        .unwrap();
        let secret = "Vault-Window-Secret!";
        type_secret(
            &connection,
            &mut state,
            &config,
            "@obs-1:e42/-7/8",
            secret,
            None,
        )
        .await
        .unwrap();
        // An opaque malformed reference is refused before reaching the helper.
        let invalid = perform_action(
            &connection,
            &mut state,
            &config,
            Some("app-1"),
            None,
            &click_target("@obs-1:e42/-7/9]"),
            None,
            false,
            false,
        )
        .await
        .unwrap_err();
        assert_eq!(invalid.code, "INVALID_ARGUMENT", "{}", invalid.message);
        assert!(
            invalid.message.contains("@obs-N:e<id>"),
            "{}",
            invalid.message
        );

        let requests = helper.requests();
        for (method, params) in &requests {
            if matches!(
                method.as_str(),
                "getState" | "typeText" | "pressKey" | "click"
            ) {
                assert_eq!(
                    params["windowId"], "w1",
                    "{method} must carry the Windows window scope: {params}"
                );
            }
        }
        let clicks: Vec<&Value> = requests
            .iter()
            .filter(|(method, _)| method == "click")
            .map(|(_, params)| params)
            .collect();
        assert_eq!(
            clicks.len(),
            2,
            "one explicit click and one from type_secret"
        );
        assert_eq!(clicks[0]["elementId"], "42/-7/9");
        assert_eq!(clicks[0]["snapshotId"], "snap-win");
        assert_eq!(clicks[1]["elementId"], "42/-7/8");
        assert!(
            requests.iter().any(|(method, params)| method == "typeText"
                && params["text"] == "hello"
                && params["windowId"] == "w1"),
            "{requests:?}"
        );
        assert!(
            requests.iter().any(|(method, params)| method == "typeText"
                && params["text"] == secret
                && params["windowId"] == "w1"),
            "{requests:?}"
        );
        assert!(requests.iter().any(|(method, params)| method == "pressKey"
            && params["key"] == "s"
            && params["windowId"] == "w1"));
        assert!(
            requests.iter().any(|(method, params)| method == "typeText"
                && params["text"] == "line one\rline two"
                && params["windowId"] == "w1"),
            "Windows paste covers newlines with carriage returns: {requests:?}"
        );
    }

    #[tokio::test]
    async fn windows_observe_and_act_without_a_targetable_window_explain_the_window_requirement() {
        use super::super::test_support::FakeHelper;

        let helper = FakeHelper::start(|method, _params| match method {
            "listApps" => Ok(json!([{
                "id": "app-id-1",
                "name": "Notes",
                "identity": "C:\\Program Files\\Notes\\Notes.exe",
                "isRunning": true,
            }])),
            "getApp" => Ok(json!({
                "appHandle": "h1",
                "name": "Notes",
                "bundleId": "notes.exe",
                "running": true,
            })),
            "listWindows" => Ok(json!([])),
            "takeWindowActivity" => Ok(json!([])),
            _ => Err(("UNSUPPORTED".to_owned(), method.to_owned())),
        })
        .await;
        let connection = helper.connect().await;
        let mut config = ClientConfig::platform();
        config.platform = Platform::Windows;
        let mut state = BotAppState::default();
        list_windows(&connection, &mut state, &config, None)
            .await
            .unwrap();
        let error = observe(
            &connection,
            &mut state,
            &config,
            ObserveRequest {
                app: Some("app-1"),
                window: None,
                query: None,
                show_diff: false,
                include_menus: false,
                screenshot: false,
                max_elements: Some(100),
                authorized_app_id: None,
                preview: false,
            },
        )
        .await
        .unwrap_err();
        assert_eq!(error.code, "WINDOW_UNAVAILABLE");
        assert!(
            error.message.contains("needs a window"),
            "{}",
            error.message
        );
        let error = perform_action(
            &connection,
            &mut state,
            &config,
            Some("app-1"),
            None,
            &AppAction::Type {
                target: None,
                text: "hello".to_owned(),
            },
            None,
            false,
            false,
        )
        .await
        .unwrap_err();
        assert_eq!(error.code, "WINDOW_UNAVAILABLE");
        assert!(error.message.contains("need a window"), "{}", error.message);
        assert!(
            !helper
                .requests()
                .iter()
                .any(|(method, _)| method == "getState"),
            "no windowless getState reaches the Windows helper"
        );
    }

    #[tokio::test]
    async fn macos_keyboard_requests_never_carry_window_id_and_targets_focus_first() {
        let windows = Arc::new(Mutex::new(vec![window_value()]));
        let activity = Arc::new(Mutex::new(Vec::new()));
        let helper = FakeHelper::start(base_handler(windows, activity)).await;
        let connection = helper.connect().await;
        let mut config = ClientConfig::platform();
        config.platform = Platform::MacOs;
        let mut state = BotAppState::default();
        list_windows(&connection, &mut state, &config, None)
            .await
            .unwrap();
        observe(
            &connection,
            &mut state,
            &config,
            observe_request(None, false),
        )
        .await
        .unwrap();

        perform_action(
            &connection,
            &mut state,
            &config,
            Some("app-1"),
            Some("w1"),
            &AppAction::Type {
                target: Some("@obs-1:e4".to_owned()),
                text: "hello".to_owned(),
            },
            None,
            false,
            false,
        )
        .await
        .unwrap();
        perform_action(
            &connection,
            &mut state,
            &config,
            Some("app-1"),
            Some("w1"),
            &AppAction::Type {
                target: None,
                text: "world".to_owned(),
            },
            None,
            false,
            false,
        )
        .await
        .unwrap();
        perform_action(
            &connection,
            &mut state,
            &config,
            Some("app-1"),
            Some("w1"),
            &AppAction::Key {
                key: "s".to_owned(),
                modifiers: vec![AppModifier::Command],
            },
            None,
            false,
            false,
        )
        .await
        .unwrap();
        perform_action(
            &connection,
            &mut state,
            &config,
            Some("app-1"),
            Some("w1"),
            &AppAction::Paste {
                target: Some("@obs-1:e5".to_owned()),
                text: "pasted".to_owned(),
            },
            None,
            false,
            false,
        )
        .await
        .unwrap();
        let error = perform_action(
            &connection,
            &mut state,
            &config,
            Some("app-1"),
            Some("w1"),
            &AppAction::Scroll {
                target: Some("@obs-1:e4".to_owned()),
                x: None,
                y: None,
                relative: false,
                delta_x: 0,
                delta_y: 2,
            },
            None,
            false,
            false,
        )
        .await
        .unwrap_err();
        assert_eq!(error.code, "UNSUPPORTED", "{}", error.message);

        let requests = helper.requests();
        for method in ["typeText", "pressKey", "paste"] {
            let matching: Vec<&Value> = requests
                .iter()
                .filter(|(name, _)| name == method)
                .map(|(_, params)| params)
                .collect();
            assert!(!matching.is_empty(), "{method} was sent");
            for params in matching {
                assert!(
                    params.get("windowId").is_none(),
                    "macOS {method} must omit windowId: {params}"
                );
            }
        }
        let clicks: Vec<&Value> = requests
            .iter()
            .filter(|(name, _)| name == "click")
            .map(|(_, params)| params)
            .collect();
        assert_eq!(clicks.len(), 2, "type and paste each focus their target");
        assert_eq!(clicks[0]["elementId"], "4");
        assert_eq!(clicks[1]["elementId"], "5");
        assert!(requests.iter().any(|(method, params)| method == "typeText"
            && params["text"] == "hello"
            && params["appHandle"] == "h1"));
        fetch_paste_check(&requests);
    }

    fn fetch_paste_check(requests: &[(String, Value)]) {
        let paste = requests
            .iter()
            .find(|(method, _)| method == "paste")
            .expect("paste was sent");
        assert_eq!(paste.1["text"], "pasted");
        assert_eq!(paste.1["appHandle"], "h1");
    }

    #[tokio::test]
    async fn app_windows_query_matches_app_name_window_id_and_title() {
        let windows = Arc::new(Mutex::new(Vec::new()));
        let activity = Arc::new(Mutex::new(Vec::new()));
        let handler = base_handler(windows, activity);
        let helper = FakeHelper::start(move |method, params| match method {
            "listApps" => Ok(json!([
                {"id": "app-id-1", "name": "Notes", "identity": "/Applications/Notes.app", "isRunning": true},
                {"id": "app-id-2", "name": "Terminal", "identity": "/Applications/Terminal.app", "isRunning": true},
            ])),
            "getApp" => match params["selector"].as_str() {
                Some("app-id-1") => Ok(json!({"appHandle": "h1", "name": "Notes", "bundleId": "com.apple.Notes", "running": true})),
                Some("app-id-2") => Ok(json!({"appHandle": "h2", "name": "Terminal", "bundleId": "com.apple.Terminal", "running": true})),
                _ => Err(("UNSUPPORTED".to_owned(), "unknown selector".to_owned())),
            },
            "listWindows" => match params["appHandle"].as_str() {
                Some("h1") => Ok(json!([{
                    "windowId": "w1", "appName": "Notes", "title": "Doc",
                    "bounds": {"x": 0.0, "y": 0.0, "width": 800.0, "height": 600.0},
                    "isOnScreen": true, "onCurrentSpace": true,
                }])),
                Some("h2") => Ok(json!([{
                    "windowId": "w2", "appName": "Terminal", "title": "Shell",
                    "bounds": {"x": 0.0, "y": 0.0, "width": 800.0, "height": 600.0},
                    "isOnScreen": true, "onCurrentSpace": true,
                }])),
                _ => Err(("UNSUPPORTED".to_owned(), "unknown handle".to_owned())),
            },
            _ => handler(method, params),
        })
        .await;
        let connection = helper.connect().await;
        let config = ClientConfig::platform();
        let mut state = BotAppState::default();
        for (query, expected) in [
            ("notes", "w1"),
            ("terminal", "w2"),
            ("w2", "w2"),
            ("shell", "w2"),
            ("doc", "w1"),
        ] {
            let records = list_windows(&connection, &mut state, &config, Some(query))
                .await
                .unwrap();
            assert_eq!(records.len(), 1, "query {query:?}: {records:?}");
            assert_eq!(records[0]["window_id"], expected, "query {query:?}");
        }
        let requests = helper.requests();
        let get_apps: Vec<&Value> = requests
            .iter()
            .filter(|(method, _)| method == "getApp")
            .map(|(_, params)| params)
            .collect();
        assert!(
            get_apps
                .iter()
                .any(|params| params["selector"] == "app-id-1")
                && get_apps
                    .iter()
                    .any(|params| params["selector"] == "app-id-2"),
            "window-title queries still acquire every targetable app's windows"
        );
        assert_eq!(
            requests
                .iter()
                .filter(|(method, _)| method == "listApps")
                .count(),
            5,
            "the app inventory is read once per call"
        );
    }

    #[tokio::test]
    async fn target_observation_consumes_its_own_activity_and_preserves_other_windows() {
        let windows = Arc::new(Mutex::new(vec![window_value()]));
        let activity = Arc::new(Mutex::new(Vec::new()));
        let handler = base_handler(windows, activity);
        // pre-observe has rows for both windows, during-observe has none, action checks have none
        let helper = FakeHelper::start(scripted_activity(
            handler,
            vec![
                vec![activity_row("w1"), activity_row("w2")],
                vec![],
                vec![],
                vec![],
            ],
        ))
        .await;
        let connection = helper.connect().await;
        let config = ClientConfig::platform();
        let mut state = BotAppState::default();
        list_windows(&connection, &mut state, &config, None)
            .await
            .unwrap();
        observe(
            &connection,
            &mut state,
            &config,
            observe_request(None, false),
        )
        .await
        .unwrap();
        let queued: Vec<&str> = state
            .activity
            .keys()
            .filter(|(handle, _)| handle == "h1")
            .filter_map(|(_, window)| match window {
                ActivityWindow::Id(window) => Some(window.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(
            queued,
            vec!["w2"],
            "the observed window's old row is consumed while another window's row is kept"
        );
        assert!(ensure_no_activity(&state, "h1", Some("w2")).is_err());
        assert!(ensure_no_activity(&state, "h1", Some("w1")).is_ok());
        assert_eq!(
            perform_action(
                &connection,
                &mut state,
                &config,
                Some("app-1"),
                Some("w1"),
                &click_target("@obs-1:e4"),
                None,
                false,
                false,
            )
            .await
            .unwrap()
            .text,
            "done"
        );
        let queued: Vec<&str> = state
            .activity
            .keys()
            .filter(|(handle, _)| handle == "h1")
            .filter_map(|(_, window)| match window {
                ActivityWindow::Id(window) => Some(window.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(
            queued,
            vec!["w2"],
            "acting on w1 never throws away w2's activity"
        );
    }

    #[tokio::test]
    async fn a_multi_app_batch_trailing_observe_follows_its_step_target() {
        let w1 = json!({
            "windowId": "w1", "appName": "Notes", "title": "Doc",
            "bounds": {"x": 0.0, "y": 0.0, "width": 800.0, "height": 600.0},
            "isOnScreen": true, "onCurrentSpace": true,
        });
        let w2 = json!({
            "windowId": "w2", "appName": "Terminal", "title": "Shell",
            "bounds": {"x": 0.0, "y": 0.0, "width": 800.0, "height": 600.0},
            "isOnScreen": true, "onCurrentSpace": true,
        });
        let w1_clone = w1.clone();
        let w2_clone = w2.clone();
        let helper = FakeHelper::start(move |method, params| match method {
            "listApps" => Ok(json!([
                {"id": "app-id-1", "name": "Notes", "identity": "/Applications/Notes.app", "isRunning": true},
                {"id": "app-id-2", "name": "Terminal", "identity": "/Applications/Terminal.app", "isRunning": true},
            ])),
            "getApp" => match params["selector"].as_str() {
                Some("app-id-1") => Ok(json!({"appHandle": "h1", "name": "Notes", "bundleId": "com.apple.Notes", "running": true})),
                Some("app-id-2") => Ok(json!({"appHandle": "h2", "name": "Terminal", "bundleId": "com.apple.Terminal", "running": true})),
                _ => Err(("UNSUPPORTED".to_owned(), "unknown selector".to_owned())),
            },
            "listWindows" => match params["appHandle"].as_str() {
                Some("h1") => Ok(json!([w1_clone])),
                Some("h2") => Ok(json!([w2_clone])),
                _ => Err(("UNSUPPORTED".to_owned(), "unknown handle".to_owned())),
            },
            "getState" => {
                let app = params["appHandle"].as_str().unwrap_or_default();
                let (window, snapshot, title) = if app == "h1" {
                    (w1.clone(), "snap-notes", "Notes")
                } else {
                    (w2.clone(), "snap-terminal", "Terminal")
                };
                Ok(json!({
                    "appHandle": app,
                    "windowId": params.get("windowId").cloned().unwrap_or(Value::Null),
                    "snapshotId": snapshot,
                    "tree": format!("AX scope=window\n  - [0] AXWindow \"{title}\"\n    - [4] AXButton \"Save\""),
                    "windows": [window],
                    "elements": [
                        {"elementId": "0", "role": "AXWindow", "valueWritable": false},
                        {"elementId": "4", "role": "AXButton", "actions": ["AXPress"], "valueWritable": false},
                    ],
                    "truncated": false,
                    "hasUnreadableElements": false,
                }))
            }
            "takeWindowActivity" => Ok(json!([])),
            "click" => Ok(json!({"dispatched": true})),
            _ => Err(("UNSUPPORTED".to_owned(), method.to_owned())),
        })
        .await;
        let connection = helper.connect().await;
        let config = ClientConfig::platform();
        let mut state = BotAppState::default();
        list_windows(&connection, &mut state, &config, None)
            .await
            .unwrap();
        observe(
            &connection,
            &mut state,
            &config,
            observe_scope_request("app-1", "w1"),
        )
        .await
        .unwrap();
        observe(
            &connection,
            &mut state,
            &config,
            observe_scope_request("app-2", "w2"),
        )
        .await
        .unwrap();
        assert_eq!(state.latest_app.as_deref(), Some("app-2"));
        // The batch names no top-level app/window; its click targets obs-1
        // from Notes while the newest observation is Terminal.
        perform_action(
            &connection,
            &mut state,
            &config,
            None,
            None,
            &click_target("@obs-1:e4"),
            None,
            false,
            false,
        )
        .await
        .unwrap();
        let trailing = || ObserveRequest {
            app: None,
            window: None,
            query: None,
            show_diff: false,
            include_menus: false,
            screenshot: false,
            max_elements: Some(100),
            authorized_app_id: None,
            preview: false,
        };
        let output = observe(&connection, &mut state, &config, trailing())
            .await
            .unwrap();
        let first = output.text;
        assert!(
            first.contains("app: app-1") && first.contains("AXWindow \"Notes\""),
            "the trailing observation follows the step target: {first}"
        );
        // The reverse direction: a target from Terminal wins over Notes.
        perform_action(
            &connection,
            &mut state,
            &config,
            None,
            None,
            &click_target("@obs-2:e4"),
            None,
            false,
            false,
        )
        .await
        .unwrap();
        let output = observe(&connection, &mut state, &config, trailing())
            .await
            .unwrap();
        let second = output.text;
        assert!(
            second.contains("app: app-2") && second.contains("AXWindow \"Terminal\""),
            "the trailing observation follows the target's own app: {second}"
        );
    }

    #[tokio::test]
    async fn bare_app_windows_does_not_unlock_relative_coordinates() {
        let windows = Arc::new(Mutex::new(vec![window_value()]));
        let activity = Arc::new(Mutex::new(Vec::new()));
        let helper = FakeHelper::start(base_handler(windows, activity)).await;
        let connection = helper.connect().await;
        let config = ClientConfig::platform();
        let mut state = BotAppState::default();
        list_windows(&connection, &mut state, &config, None)
            .await
            .unwrap();
        let error = perform_action(
            &connection,
            &mut state,
            &config,
            Some("app-1"),
            Some("w1"),
            &AppAction::Click {
                target: None,
                x: Some(500),
                y: Some(500),
                relative: true,
                button: AppMouseButton::Left,
                count: 1,
                modifiers: Vec::new(),
            },
            None,
            false,
            false,
        )
        .await
        .unwrap_err();
        assert_eq!(
            error.code, "STALE_SNAPSHOT",
            "relative coordinates need app_observe first: {}",
            error.message
        );
        assert!(
            !helper
                .requests()
                .iter()
                .any(|(method, _)| method == "click"),
            "no coordinate click reached the helper"
        );
    }

    #[tokio::test]
    async fn a_trailing_observe_without_app_or_window_uses_the_latest_observation() {
        let windows = Arc::new(Mutex::new(vec![window_value()]));
        let activity = Arc::new(Mutex::new(Vec::new()));
        let helper = FakeHelper::start(base_handler(windows, activity)).await;
        let connection = helper.connect().await;
        let config = ClientConfig::platform();
        let mut state = BotAppState::default();
        list_windows(&connection, &mut state, &config, None)
            .await
            .unwrap();
        observe(
            &connection,
            &mut state,
            &config,
            observe_request(None, false),
        )
        .await
        .unwrap();
        let output = observe(
            &connection,
            &mut state,
            &config,
            ObserveRequest {
                app: None,
                window: None,
                query: None,
                show_diff: false,
                include_menus: false,
                screenshot: false,
                max_elements: Some(100),
                authorized_app_id: None,
                preview: false,
            },
        )
        .await
        .unwrap();
        let text = output.text;
        assert!(text.contains("app: app-1"), "{text}");
        assert!(text.contains("window: w1"), "{text}");
        assert!(text.contains("snapshot: obs-2"), "{text}");
    }

    #[tokio::test]
    async fn list_windows_reports_canonical_ids_and_skips_credential_apps() {
        let windows = Arc::new(Mutex::new(vec![window_value()]));
        let activity = Arc::new(Mutex::new(Vec::new()));
        let base = base_handler(Arc::clone(&windows), Arc::clone(&activity));
        let helper = FakeHelper::start(move |method, params| {
            if method == "listApps" {
                return Ok(json!([
                    {
                        "id": "app-id-1",
                        "name": "Notes",
                        "identity": "/Applications/Notes.app",
                        "isRunning": true,
                    },
                    {
                        "id": "app-id-2",
                        "name": "1Password",
                        "bundleId": "com.1password.1password",
                        "identity": "/Applications/1Password.app",
                        "isRunning": true,
                    },
                    {
                        "id": "app-id-3",
                        "name": "Vault",
                        "bundleId": "com.bitwarden.desktop",
                        "isRunning": true,
                    }
                ]));
            }
            if method == "getApp" && params["selector"] != "app-id-1" {
                panic!("a protected application must never be opened: {params}");
            }
            base(method, params)
        })
        .await;
        let connection = helper.connect().await;
        let config = ClientConfig::platform();
        let mut state = BotAppState::default();
        let records = list_windows(&connection, &mut state, &config, None)
            .await
            .unwrap();
        assert_eq!(records.len(), 1, "only Notes is listed: {records:?}");
        assert_eq!(records[0]["app"], "app-1");
        assert_eq!(records[0]["app_name"], "Notes");
        assert_eq!(records[0]["canonical_app_id"], "com.apple.notes");
        assert!(
            !helper
                .requests()
                .iter()
                .any(|(method, params)| method == "getApp" && params["selector"] != "app-id-1"),
            "a protected application is skipped before any handle is opened"
        );
    }

    #[tokio::test]
    async fn the_space_authorized_identity_and_foreground_consent_are_rechecked_before_native_calls()
     {
        let windows = Arc::new(Mutex::new(vec![window_value()]));
        let activity = Arc::new(Mutex::new(Vec::new()));
        let helper = FakeHelper::start(base_handler(windows, activity)).await;
        let connection = helper.connect().await;
        let config = ClientConfig::platform();
        let mut state = BotAppState::default();
        list_windows(&connection, &mut state, &config, None)
            .await
            .unwrap();
        observe(
            &connection,
            &mut state,
            &config,
            observe_request(None, false),
        )
        .await
        .unwrap();
        let authorized_observe = |authorized: Option<&'static str>| ObserveRequest {
            app: Some("app-1"),
            window: Some("w1"),
            query: None,
            show_diff: false,
            include_menus: false,
            screenshot: false,
            max_elements: Some(100),
            authorized_app_id: authorized,
            preview: false,
        };
        let states_before = helper
            .requests()
            .iter()
            .filter(|(method, _)| method == "getState")
            .count();
        let error = observe(
            &connection,
            &mut state,
            &config,
            authorized_observe(Some("name:other")),
        )
        .await
        .unwrap_err();
        assert_eq!(error.code, APP_NOT_AUTHORIZED_CODE);
        assert!(
            !error.fatal,
            "an authorization mismatch leaves the connection usable"
        );
        assert_eq!(
            helper
                .requests()
                .iter()
                .filter(|(method, _)| method == "getState")
                .count(),
            states_before,
            "a mismatched observation never reads the UI"
        );
        observe(
            &connection,
            &mut state,
            &config,
            authorized_observe(Some("com.apple.notes")),
        )
        .await
        .unwrap();

        let clicks_before = helper
            .requests()
            .iter()
            .filter(|(method, _)| method == "click")
            .count();
        let error = perform_action(
            &connection,
            &mut state,
            &config,
            Some("app-1"),
            Some("w1"),
            &click_target("@obs-2:e4"),
            Some("name:other"),
            false,
            false,
        )
        .await
        .unwrap_err();
        assert_eq!(error.code, APP_NOT_AUTHORIZED_CODE);
        assert_eq!(
            helper
                .requests()
                .iter()
                .filter(|(method, _)| method == "click")
                .count(),
            clicks_before,
            "a mismatched action never clicks"
        );
        perform_action(
            &connection,
            &mut state,
            &config,
            Some("app-1"),
            Some("w1"),
            &click_target("@obs-2:e4"),
            Some("com.apple.notes"),
            false,
            false,
        )
        .await
        .unwrap();

        let secret = type_secret(
            &connection,
            &mut state,
            &config,
            "@obs-2:e5",
            "secret-value",
            Some("name:other"),
        )
        .await
        .unwrap_err();
        assert_eq!(secret.code, APP_NOT_AUTHORIZED_CODE);
        assert!(
            !helper
                .requests()
                .iter()
                .any(|(method, params)| method == "setValue" && params["value"] == "secret-value"),
            "a mismatched secret never reaches the helper"
        );
        type_secret(
            &connection,
            &mut state,
            &config,
            "@obs-2:e5",
            "secret-value",
            Some("com.apple.notes"),
        )
        .await
        .unwrap();

        let activates_before = helper
            .requests()
            .iter()
            .filter(|(method, _)| method == "activate")
            .count();
        let error = perform_action(
            &connection,
            &mut state,
            &config,
            Some("app-1"),
            None,
            &AppAction::Activate,
            Some("com.apple.notes"),
            false,
            false,
        )
        .await
        .unwrap_err();
        assert_eq!(error.code, FOREGROUND_NOT_ALLOWED_CODE);
        assert_eq!(
            helper
                .requests()
                .iter()
                .filter(|(method, _)| method == "activate")
                .count(),
            activates_before,
            "a refused foreground activation never reaches the helper"
        );
        perform_action(
            &connection,
            &mut state,
            &config,
            Some("app-1"),
            None,
            &AppAction::Activate,
            Some("com.apple.notes"),
            true,
            false,
        )
        .await
        .unwrap();
        // An older Space sends no authorization field: activation stays
        // allowed exactly as before.
        perform_action(
            &connection,
            &mut state,
            &config,
            Some("app-1"),
            None,
            &AppAction::Activate,
            None,
            false,
            false,
        )
        .await
        .unwrap();
        assert_eq!(
            helper
                .requests()
                .iter()
                .filter(|(method, _)| method == "activate")
                .count(),
            activates_before + 2
        );
    }

    #[tokio::test]
    async fn a_handle_that_now_resolves_to_another_application_is_refused() {
        let windows = Arc::new(Mutex::new(vec![window_value()]));
        let activity = Arc::new(Mutex::new(Vec::new()));
        // 0: the original Notes identity; 1: the same handle now names another
        // app; 2: the selector resolves to a replacement handle; 3: the handle
        // now names a credential app.
        let drift = Arc::new(std::sync::atomic::AtomicU8::new(0));
        let handler_drift = drift.clone();
        let helper = FakeHelper::start(move |method, params| {
            if method == "getApp" {
                match handler_drift.load(std::sync::atomic::Ordering::SeqCst) {
                    1 => {
                        return Ok(json!({
                            "appHandle": "h1",
                            "name": "Other",
                            "bundleId": "com.example.other",
                            "running": true,
                        }));
                    }
                    2 => {
                        return Ok(json!({
                            "appHandle": "h2",
                            "name": "Notes",
                            "bundleId": "com.apple.Notes",
                            "running": true,
                        }));
                    }
                    3 => {
                        return Ok(json!({
                            "appHandle": "h1",
                            "name": "1Password",
                            "bundleId": "com.1password.1password",
                            "running": true,
                        }));
                    }
                    _ => {}
                }
            }
            base_handler(windows.clone(), activity.clone())(method, params)
        })
        .await;
        let connection = helper.connect().await;
        let config = ClientConfig::platform();
        let mut state = BotAppState::default();
        list_windows(&connection, &mut state, &config, None)
            .await
            .unwrap();
        observe(
            &connection,
            &mut state,
            &config,
            observe_request(None, false),
        )
        .await
        .unwrap();
        let authorized = || ObserveRequest {
            app: Some("app-1"),
            window: Some("w1"),
            query: None,
            show_diff: false,
            include_menus: false,
            screenshot: false,
            max_elements: Some(100),
            authorized_app_id: Some("com.apple.notes"),
            preview: false,
        };
        let states_before = helper
            .requests()
            .iter()
            .filter(|(method, _)| method == "getState")
            .count();

        drift.store(1, std::sync::atomic::Ordering::SeqCst);
        let error = observe(&connection, &mut state, &config, authorized())
            .await
            .unwrap_err();
        assert_eq!(error.code, APP_NOT_AUTHORIZED_CODE);
        assert!(!error.fatal, "identity drift leaves the connection usable");

        drift.store(2, std::sync::atomic::Ordering::SeqCst);
        let error = observe(&connection, &mut state, &config, authorized())
            .await
            .unwrap_err();
        assert_eq!(
            error.code, "STALE_APP",
            "a replaced native handle must be observed again"
        );

        drift.store(3, std::sync::atomic::Ordering::SeqCst);
        let error = observe(&connection, &mut state, &config, authorized())
            .await
            .unwrap_err();
        assert_eq!(error.code, "PROTECTED_APP");

        assert_eq!(
            helper
                .requests()
                .iter()
                .filter(|(method, _)| method == "getState")
                .count(),
            states_before,
            "identity drift is refused before the helper reads the UI"
        );
    }

    #[tokio::test]
    async fn protected_credential_targets_are_refused_before_reading_or_acting() {
        let windows = Arc::new(Mutex::new(vec![window_value()]));
        let activity = Arc::new(Mutex::new(Vec::new()));
        let helper = FakeHelper::start(base_handler(windows, activity)).await;
        let connection = helper.connect().await;
        let config = ClientConfig::platform();
        let mut state = BotAppState::default();
        state.app_refs.insert("app-1".to_owned(), "h1".to_owned());
        state
            .app_names
            .insert("app-1".to_owned(), "1Password".to_owned());
        state.app_identities.insert(
            "app-1".to_owned(),
            AppIdentity {
                canonical_app_id: "com.1password.1password".to_owned(),
                bundle_id: Some("com.1password.1password".to_owned()),
                executable: None,
            },
        );
        state.insert_observation(
            "obs-1".to_owned(),
            Observation {
                app_ref: "app-1".to_owned(),
                app_handle: "h1".to_owned(),
                window_id: Some("w1".to_owned()),
                snapshot_id: "snap-1".to_owned(),
                elements: HashMap::from([(
                    "4".to_owned(),
                    ElementInfo {
                        value_writable: Some(true),
                    },
                )]),
                complete_elements: true,
                last_used: 0,
            },
        );
        let observe_request = ObserveRequest {
            app: Some("app-1"),
            window: Some("w1"),
            query: None,
            show_diff: false,
            include_menus: false,
            screenshot: true,
            max_elements: Some(100),
            authorized_app_id: None,
            preview: false,
        };
        let error = observe(&connection, &mut state, &config, observe_request)
            .await
            .unwrap_err();
        assert_eq!(error.code, "PROTECTED_APP");
        assert_eq!(error.message, PROTECTED_APP_REFUSAL);
        let error = perform_action(
            &connection,
            &mut state,
            &config,
            Some("app-1"),
            Some("w1"),
            &click_target("@obs-1:e4"),
            None,
            false,
            false,
        )
        .await
        .unwrap_err();
        assert_eq!(error.code, "PROTECTED_APP");
        let error = type_secret(
            &connection,
            &mut state,
            &config,
            "@obs-1:e4",
            "secret-value",
            None,
        )
        .await
        .unwrap_err();
        assert_eq!(error.code, "PROTECTED_APP");
        let error = perform_action(
            &connection,
            &mut state,
            &config,
            Some("app-1"),
            None,
            &AppAction::Activate,
            None,
            false,
            false,
        )
        .await
        .unwrap_err();
        assert_eq!(error.code, "PROTECTED_APP");
        assert!(
            !helper.requests().iter().any(|(method, _)| matches!(
                method.as_str(),
                "getState" | "screenshot" | "click" | "typeText" | "setValue" | "activate"
            )),
            "a protected application never reaches its UI or input path"
        );
    }
}
