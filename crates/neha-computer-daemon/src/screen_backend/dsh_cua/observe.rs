//! Application observation, window inventory, scope resolution, and bounded
//! accessibility tree qualification over one helper connection.
//!
//! Action execution lives in [`super::actions`], user-activity gating in
//! [`super::activity`], and screenshot/preview decoding in [`super::preview`].

use std::collections::HashMap;

use neha::computer::{
    APP_NOT_AUTHORIZED_CODE, PROTECTED_APP_REFUSAL, WindowPreview, canonical_app_id_for,
    protected_credential_app,
};
use serde_json::{Map, Value, json};
use tokio::io::{AsyncRead, AsyncWrite};

pub(super) use super::actions::{perform_action, type_secret};
use super::activity::{consume_activity_for_observation, record_activity, refresh_activity};
use super::agent::{
    AppIdentity, BotAppState, Bounds, ElementInfo, MAX_APPS_PER_BOT, Observation, WindowInfo,
    protected_app_identity,
};
use super::connection::SharedConnection;
use super::preview::{capture_preview, decode_screenshot, format_dimension};
use super::protocol::{ClientConfig, MAX_OBSERVE_TEXT_BYTES, NativeError, Platform};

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
pub(super) const MAX_DEPTH: u64 = 25;
/// Default element traversal limit when the Model omits `max_elements`.
const DEFAULT_MAX_ELEMENTS: u32 = 2000;
/// Largest traversal limit one call may request.
pub(super) const MAX_OBSERVE_ELEMENTS: u32 = 5000;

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

pub(super) async fn call<S>(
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

pub(super) fn invalid(message: impl Into<String>) -> NativeError {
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

/// Whether a helper refusal means the tracked application handle is gone, so
/// the daemon should drop that application's cached state at once.
pub(super) fn is_expired_app_error(error: &NativeError) -> bool {
    !error.fatal && matches!(error.code.as_str(), "STALE_APP" | "APP_UNAVAILABLE")
}

/// Returns whether one extracted application identity names a protected
/// credential app or one of Neha's own processes.
///
/// Every executable path and AUMID is checked fail-closed, so a localized or
/// ordinary display name cannot hide a password manager executable. An AUMID
/// may itself be a reverse-domain bundle id, so it is checked in both the
/// bundle and executable slots.
fn protected_identity_reason(name: &str, identity: &AppIdentity) -> Option<&'static str> {
    let bundle = identity.bundle_id.as_deref();
    let selector = identity.selector.as_deref();
    if protected_credential_app(bundle, None, name).is_some()
        || protected_app_identity(name, bundle, None, selector)
    {
        return Some(PROTECTED_APP_REFUSAL);
    }
    for executable in &identity.executables {
        if protected_credential_app(bundle, Some(executable), name).is_some()
            || protected_app_identity(name, bundle, Some(executable), selector)
        {
            return Some(PROTECTED_APP_REFUSAL);
        }
    }
    for aumid in &identity.aumids {
        if protected_credential_app(Some(aumid), Some(aumid), name).is_some()
            || protected_app_identity(name, bundle, Some(aumid), selector)
        {
            return Some(PROTECTED_APP_REFUSAL);
        }
    }
    None
}

/// Returns whether one tracked application is a protected credential app.
fn protected_app_reason(state: &BotAppState, app_ref: &str) -> Option<&'static str> {
    let name = app_name(state, app_ref);
    match state.app_identities.get(app_ref) {
        Some(identity) => protected_identity_reason(&name, identity),
        None if protected_credential_app(None, None, &name).is_some()
            || protected_app_identity(&name, None, None, None) =>
        {
            Some(PROTECTED_APP_REFUSAL)
        }
        None => None,
    }
}

/// Verifies one resolved target against the Space's authorization and the
/// credential-app protection rule before any helper call.
///
/// The check is local and zero-RTT: `app_windows` recorded the trusted
/// identity from the native helper, and the helper itself rejects a stale
/// handle at each execution point, so no `getApp` re-read is needed.
pub(super) fn authorize_app(
    state: &BotAppState,
    app_ref: &str,
    expected_handle: Option<&str>,
    authorized_app_id: Option<&str>,
) -> Result<(), NativeError> {
    // The application handle is still tracked and matches the target.
    let Some(tracked_handle) = state.app_refs.get(app_ref) else {
        return Err(stale_app(
            "unknown application reference; call app_windows again",
        ));
    };
    if let Some(expected) = expected_handle
        && expected != tracked_handle
    {
        return Err(stale_app(
            "the application handle expired; call app_windows again",
        ));
    }
    // Credential apps and Neha's own processes stay refused even when an
    // older Space sends no authorization.
    if protected_app_reason(state, app_ref).is_some() {
        return Err(protected_app_refusal());
    }
    // An older Space sends no authorization and keeps its previous behavior;
    // a current Space requires the recorded canonical identity to match.
    let Some(expected) = authorized_app_id else {
        return Ok(());
    };
    let Some(identity) = state
        .app_identities
        .get(app_ref)
        .filter(|identity| !identity.canonical_app_id.is_empty())
    else {
        return Err(NativeError::refused(
            APP_NOT_AUTHORIZED_CODE,
            "the application identity could not be verified at execution time; call app_windows again",
        ));
    };
    if identity.canonical_app_id != expected {
        return Err(NativeError::refused(
            APP_NOT_AUTHORIZED_CODE,
            format!(
                "this action targets application {:?}, but the user authorized {expected:?}",
                identity.canonical_app_id
            ),
        ));
    }
    Ok(())
}

fn require_object(value: &Value) -> Result<&Map<String, Value>, NativeError> {
    value.as_object().ok_or_else(|| {
        NativeError::refused(
            "NATIVE_PROTOCOL",
            "the native helper returned a non-object result",
        )
    })
}

fn string_field<'a>(object: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    object.get(key).and_then(Value::as_str)
}

fn non_empty_field<'a>(object: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    string_field(object, key).filter(|value| !value.trim().is_empty())
}

fn nested<'a>(object: &'a Map<String, Value>, keys: &[&str]) -> Option<&'a Value> {
    let mut value = object.get(*keys.first()?)?;
    for key in &keys[1..] {
        value = value.get(*key)?;
    }
    Some(value)
}

fn push_unique(values: &mut Vec<String>, value: &str) {
    if value.trim().is_empty() || values.iter().any(|existing| existing == value) {
        return;
    }
    values.push(value.to_owned());
}

fn push_string_array(values: &mut Vec<String>, value: Option<&Value>) {
    let Some(rows) = value.and_then(Value::as_array) else {
        return;
    };
    for row in rows {
        if let Some(item) = row.as_str() {
            push_unique(values, item);
        }
    }
}

/// Whether a selector is an absolute Windows path, independent of the host OS
/// so Linux unit tests exercise the same classification.
fn is_windows_absolute_path(value: &str) -> bool {
    let bytes = value.as_bytes();
    let drive_absolute = bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'\\' | b'/');
    drive_absolute || value.starts_with("\\\\") || value.starts_with("//")
}

/// Extracts the authoritative application identity from one helper response.
///
/// The DSH helper reports stable authorization attributes differently per
/// platform: macOS carries `authorization.executablePath`; Windows carries
/// `authorization.attributes["windows.aumid"]` and
/// `authorization.attributes["windows.executablePath"]` with no top-level
/// `bundleId`, `executable`, or `identity`. Legacy mocks and older helpers
/// reported top-level fields instead, so those stay supported as fallbacks.
pub(super) fn extract_app_identity(
    platform: Platform,
    list_row: Option<&Map<String, Value>>,
    get_app: &Map<String, Value>,
    selector: &str,
    fallback_name: &str,
) -> AppIdentity {
    let authorization_id = nested(get_app, &["authorization", "id"])
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .map(ToOwned::to_owned);
    let bundle_id = non_empty_field(get_app, "bundleId")
        .or_else(|| list_row.and_then(|row| non_empty_field(row, "bundleId")))
        .map(ToOwned::to_owned);
    let list_identity = if platform == Platform::MacOs {
        list_row
            .and_then(|row| non_empty_field(row, "identity"))
            .map(ToOwned::to_owned)
    } else {
        None
    };
    let selector_is_id = list_row
        .and_then(|row| non_empty_field(row, "id"))
        .or_else(|| non_empty_field(get_app, "id"))
        .is_some_and(|id| id == selector);
    let mut executables = Vec::new();
    push_unique(
        &mut executables,
        nested(get_app, &["authorization", "executablePath"])
            .and_then(Value::as_str)
            .unwrap_or_default(),
    );
    push_string_array(
        &mut executables,
        nested(
            get_app,
            &["authorization", "attributes", "windows.executablePath"],
        ),
    );
    if platform == Platform::Windows && selector_is_id && is_windows_absolute_path(selector) {
        push_unique(&mut executables, selector);
    }
    push_unique(
        &mut executables,
        non_empty_field(get_app, "executable").unwrap_or_default(),
    );
    if let Some(row) = list_row {
        push_unique(
            &mut executables,
            non_empty_field(row, "executable").unwrap_or_default(),
        );
    }
    if platform == Platform::Windows {
        push_unique(
            &mut executables,
            non_empty_field(get_app, "identity").unwrap_or_default(),
        );
        if let Some(row) = list_row {
            push_unique(
                &mut executables,
                non_empty_field(row, "identity").unwrap_or_default(),
            );
        }
    }
    let mut aumids = Vec::new();
    push_string_array(
        &mut aumids,
        nested(get_app, &["authorization", "attributes", "windows.aumid"]),
    );
    if platform == Platform::Windows
        && selector_is_id
        && !selector.is_empty()
        && !is_windows_absolute_path(selector)
    {
        push_unique(&mut aumids, selector);
    }
    let canonical_app_id = if platform == Platform::Windows {
        if let Some(bundle) = bundle_id.as_deref() {
            canonical_app_id_for(Some(bundle), None, fallback_name)
        } else if selector_is_id && is_windows_absolute_path(selector) {
            canonical_app_id_for(None, Some(selector), fallback_name)
        } else if selector_is_id && !selector.is_empty() {
            canonical_app_id_for(
                Some(&format!("aumid:{}", selector.trim())),
                None,
                fallback_name,
            )
        } else if let Some(executable) = executables.first() {
            canonical_app_id_for(None, Some(executable), fallback_name)
        } else {
            canonical_app_id_for(None, None, fallback_name)
        }
    } else {
        canonical_app_id_for(
            bundle_id.as_deref(),
            executables.first().map(String::as_str),
            fallback_name,
        )
    };
    AppIdentity {
        canonical_app_id,
        authorization_id,
        bundle_id,
        list_identity,
        executables,
        aumids,
        selector: (!selector.is_empty()).then(|| selector.to_owned()),
    }
}

/// Returns the `listApps` selector for one running application row.
fn app_selector(object: &Map<String, Value>) -> Option<String> {
    let name = string_field(object, "name").unwrap_or_default();
    let id = string_field(object, "id");
    let pid = object.get("pid").and_then(Value::as_u64);
    match (id, pid, name.is_empty()) {
        (Some(id), _, _) if !id.is_empty() => Some(id.to_owned()),
        (_, Some(pid), _) => Some(pid.to_string()),
        (_, _, false) => Some(name.to_owned()),
        _ => None,
    }
}

/// Applies the protected-app rule to one `listApps` row before any `getApp`
/// call, covering the legacy top-level fields and every extracted attribute.
fn list_row_protected(
    platform: Platform,
    object: &Map<String, Value>,
    selector: &str,
    name: &str,
) -> bool {
    let bundle_id = non_empty_field(object, "bundleId");
    let identity = non_empty_field(object, "identity");
    let executable = non_empty_field(object, "executable");
    let quick = extract_app_identity(platform, Some(object), object, selector, name);
    protected_app_identity(name, bundle_id, identity, Some(selector))
        || protected_credential_app(bundle_id, executable, name).is_some()
        || protected_identity_reason(name, &quick).is_some()
}

/// Whether the live `listApps` row now names a different identity than the
/// one recorded when the application handle was acquired.
///
/// Only positive evidence of drift triggers a re-acquire: a changed bundle id
/// or authorization id, or a changed macOS canonical bundle path compared
/// directly against the recorded `listApps.identity`.
fn list_row_identity_drifted(
    platform: Platform,
    object: &Map<String, Value>,
    identity: &AppIdentity,
) -> bool {
    if let Some(authorization_id) = nested(object, &["authorization", "id"])
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
        && identity.authorization_id.as_deref() != Some(authorization_id)
    {
        return true;
    }
    if let Some(bundle_id) = non_empty_field(object, "bundleId")
        && identity
            .bundle_id
            .as_deref()
            .is_none_or(|stored| !stored.trim().eq_ignore_ascii_case(bundle_id.trim()))
    {
        return true;
    }
    if platform == Platform::MacOs {
        let normalize = |value: &str| value.trim().trim_end_matches('/').to_ascii_lowercase();
        let live_identity = non_empty_field(object, "identity").map(normalize);
        let recorded_identity = identity.list_identity.as_deref().map(normalize);
        if live_identity != recorded_identity {
            return true;
        }
    }
    false
}

pub(super) fn parse_bounds(value: &Value) -> Option<Bounds> {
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
        if let Some(selector) = app_selector(app_object) {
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
        let row_name = string_field(app_object, "name").unwrap_or_default();
        let pid = app_object.get("pid").and_then(Value::as_u64);
        let Some(selector) = app_selector(app_object) else {
            continue;
        };
        if list_row_protected(config.platform, app_object, &selector, row_name) {
            if let Some(existing) = state.selector_refs.get(&selector).cloned() {
                state.forget_app(&existing);
            }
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
            if let Some(existing) = state.selector_refs.get(&selector).cloned() {
                state.forget_app(&existing);
            }
            continue;
        }
        // A tracked application keeps its existing helper handle: the helper
        // validates handle liveness at every call, and re-acquiring would
        // allocate a new handle on Windows, leaking helper state and clearing
        // observations, coordinates, preview throttles, and pending activity.
        let existing_ref = state
            .selector_refs
            .get(&selector)
            .filter(|reference| state.app_refs.contains_key(*reference))
            .cloned();
        let mut reused = false;
        if let Some(existing_ref) = existing_ref {
            let existing_handle = state.app_refs.get(&existing_ref).cloned();
            let existing_identity = state.app_identities.get(&existing_ref).cloned();
            match (existing_handle, existing_identity) {
                (Some(handle), Some(identity))
                    if !identity.canonical_app_id.is_empty()
                        && !list_row_identity_drifted(config.platform, app_object, &identity) =>
                {
                    match call(
                        connection,
                        config,
                        "listWindows",
                        json!({"appHandle": handle}),
                    )
                    .await
                    {
                        Ok(value) => {
                            let resolved_name = if row_name.is_empty() {
                                state
                                    .app_names
                                    .get(&existing_ref)
                                    .cloned()
                                    .unwrap_or_default()
                            } else {
                                row_name.to_owned()
                            };
                            state
                                .app_names
                                .insert(existing_ref.clone(), resolved_name.clone());
                            let windows = value.as_array().cloned().unwrap_or_default();
                            let parsed: Vec<WindowInfo> =
                                windows.iter().filter_map(parse_window).collect();
                            update_window_maps(state, &existing_ref, &parsed, None, true);
                            for window in parsed.iter().filter(|window| !window.cache_only) {
                                if !seen_windows.insert(window.id.clone()) {
                                    continue;
                                }
                                let mut record = window.json(
                                    &existing_ref,
                                    &resolved_name,
                                    &identity.canonical_app_id,
                                );
                                if let Some(object) = record.as_object_mut() {
                                    object.insert(
                                        "bundle_id".to_owned(),
                                        identity
                                            .bundle_id
                                            .as_ref()
                                            .map_or(Value::Null, |id| json!(id)),
                                    );
                                    object.insert(
                                        "bundleId".to_owned(),
                                        identity
                                            .bundle_id
                                            .as_ref()
                                            .map_or(Value::Null, |id| json!(id)),
                                    );
                                    object.insert(
                                        "pid".to_owned(),
                                        pid.map_or(Value::Null, |pid| json!(pid)),
                                    );
                                    object.insert("accessible".to_owned(), json!(true));
                                    object.insert("process_instance".to_owned(), Value::Null);
                                }
                                records.push(record);
                            }
                            reused = true;
                        }
                        Err(error) if error.fatal => return Err(error),
                        Err(error) if is_expired_app_error(&error) => {
                            state.forget_app(&existing_ref);
                        }
                        Err(error) => {
                            tracing::debug!(
                                target: "neha::computer::dsh_cua",
                                code = %error.code,
                                "skipping application whose windows could not be listed"
                            );
                            reused = true;
                        }
                    }
                }
                _ => state.forget_app(&existing_ref),
            }
        }
        if reused {
            continue;
        }
        // First acquisition, or re-acquisition after the previous handle
        // expired: getApp, extract the full identity, apply the protected-app
        // hard refusal before writing any state, then list its windows.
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
            .unwrap_or(row_name)
            .to_owned();
        let identity = extract_app_identity(
            config.platform,
            Some(app_object),
            selected_object,
            &selector,
            &resolved_name,
        );
        if protected_identity_reason(&resolved_name, &identity).is_some() {
            continue;
        }
        let selected_pid = selected_object.get("pid").and_then(Value::as_u64).or(pid);
        if let Some(pid) = selected_pid
            && !crate::screen_backend::local::pid_is_targetable_in(
                u32::try_from(pid).unwrap_or(u32::MAX),
                &processes,
            )
        {
            continue;
        }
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
        let app_ref = format!("app-{number}");
        state
            .selector_refs
            .insert(selector.clone(), app_ref.clone());
        state.set_app_handle(&app_ref, app_handle.clone());
        state
            .app_names
            .insert(app_ref.clone(), resolved_name.clone());
        state.set_app_identity(&app_ref, identity.clone());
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
            Err(error) if is_expired_app_error(&error) => {
                state.forget_app(&app_ref);
                continue;
            }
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
            let mut record = window.json(&app_ref, &resolved_name, &identity.canonical_app_id);
            if let Some(object) = record.as_object_mut() {
                object.insert(
                    "bundle_id".to_owned(),
                    identity
                        .bundle_id
                        .as_ref()
                        .map_or(Value::Null, |id| json!(id)),
                );
                object.insert(
                    "bundleId".to_owned(),
                    identity
                        .bundle_id
                        .as_ref()
                        .map_or(Value::Null, |id| json!(id)),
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

pub(super) fn app_name(state: &BotAppState, app_ref: &str) -> String {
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

/// Selects the window to capture for a screenshot or preview after `getState`,
/// preferring an explicit/auto-scoped selection, then the helper's reported
/// `focusedWindowId` (if still present in `state_windows`), then
/// [`preferred_window`].
fn select_capture_window(
    selected_window: Option<&str>,
    state_object: &serde_json::Map<String, Value>,
    state_windows: &[WindowInfo],
) -> Option<String> {
    selected_window
        .map(ToOwned::to_owned)
        .or_else(|| {
            state_object
                .get("focusedWindowId")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned)
                .filter(|window| {
                    state_windows
                        .iter()
                        .any(|candidate| &candidate.id == window)
                })
        })
        .or_else(|| preferred_window(state_windows))
}

/// The window of the newest observation for one application, when it had one.
pub(super) fn latest_observed_window(state: &BotAppState, app_ref: &str) -> Option<String> {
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
pub(super) struct TargetRef {
    pub app_ref: String,
    pub app_handle: String,
    pub snapshot_id: String,
    pub element_id: String,
    pub window_id: Option<String>,
    pub value_writable: Option<bool>,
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
pub(super) fn resolve_target_scope(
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
    let value = match call(
        connection,
        config,
        "listWindows",
        json!({"appHandle": app_handle}),
    )
    .await
    {
        Ok(value) => value,
        Err(error) => {
            if is_expired_app_error(&error) {
                state.forget_app(app_ref);
            }
            return Err(error);
        }
    };
    let windows: Vec<WindowInfo> = value
        .as_array()
        .map(|rows| rows.iter().filter_map(parse_window).collect())
        .unwrap_or_default();
    update_window_maps(state, app_ref, &windows, None, true);
    Ok(windows)
}

/// Resolves the application reference and handle for one action.
pub(super) fn resolve_app_identity(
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
pub(super) async fn resolve_app_scope<S>(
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
pub(super) async fn resolve_point_scope<S>(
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
        state,
        &app_ref,
        Some(&app_handle),
        request.authorized_app_id,
    )?;
    let result = observe_resolved(
        connection,
        state,
        config,
        &request,
        app_ref.clone(),
        app_handle,
        derived_window,
        has_derived_scope,
        query,
        max_elements,
    )
    .await;
    if let Err(error) = &result
        && is_expired_app_error(error)
    {
        state.forget_app(&app_ref);
    }
    result
}

/// Qualifies one already-resolved application observation.
#[allow(clippy::too_many_arguments)]
async fn observe_resolved<S>(
    connection: &SharedConnection<S>,
    state: &mut BotAppState,
    config: &ClientConfig,
    request: &ObserveRequest<'_>,
    app_ref: String,
    app_handle: String,
    derived_window: Option<String>,
    has_derived_scope: bool,
    query: Option<String>,
    max_elements: u32,
) -> Result<ObserveOutput, NativeError>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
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
        let chosen_window =
            select_capture_window(selected_window.as_deref(), object, &state_windows);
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

    if !request.screenshot
        && wants_preview
        && let Some(window) =
            select_capture_window(selected_window.as_deref(), object, &state_windows)
    {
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

    truncate_text(&mut text, MAX_OBSERVE_TEXT_BYTES);
    Ok(ObserveOutput {
        text,
        picture,
        preview,
        connection_failed,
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

#[cfg(all(test, unix))]
mod helper_tests;
#[cfg(test)]
mod tests;
