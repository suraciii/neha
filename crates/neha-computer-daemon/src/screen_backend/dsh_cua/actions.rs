//! Translation and execution of [`AppAction`] and blind secret typing over one
//! DSH CUA helper connection.

use neha::computer::{
    AppAction, AppModifier, AppMouseButton, AppSelectionType, FOREGROUND_NOT_ALLOWED_CODE,
    MAX_TYPE_CHARS, WindowPreview,
};
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncWrite};

use super::activity::{ensure_no_activity, refresh_activity};
use super::agent::BotAppState;
use super::connection::SharedConnection;
use super::observe::{
    MAX_DEPTH, MAX_OBSERVE_ELEMENTS, TargetRef, authorize_app, call, invalid, is_expired_app_error,
    resolve_app_identity, resolve_app_scope, resolve_point_scope, resolve_target_scope,
};
use super::preview::capture_preview;
use super::protocol::{ClientConfig, NativeError, Platform};

/// Largest clipboard byte budget passed to macOS `paste`.
const PASTE_MAX_CLIPBOARD_BYTES: u64 = 4 * 1024 * 1024;

/// One successful action's text and independent User preview.
#[derive(Debug)]
pub(super) struct ActionOutput {
    pub text: String,
    pub preview: Option<WindowPreview>,
    /// A preview-only failure must not turn a successful action into an error.
    pub connection_failed: bool,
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
) -> Result<(String, String, String), NativeError>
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
    authorize_app(state, &app_ref, Some(&app_handle), authorized_app_id)?;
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
    let result = call(connection, config, "click", params).await;
    if let Err(error) = &result
        && is_expired_app_error(error)
    {
        state.forget_app(&app_ref);
    }
    let result = result?;
    expect_dispatched(&result, "click")?;
    Ok((app_ref, app_handle, window))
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
) -> Result<(String, String, Option<String>), NativeError>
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
                state,
                &target.app_ref,
                Some(&target.app_handle),
                authorized_app_id,
            )?;
            ensure_no_activity(state, &target.app_handle, target.window_id.as_deref())?;
            let params = Value::Object(element_params(&target));
            let result = call(connection, config, "mouseMove", params).await;
            if let Err(error) = &result
                && is_expired_app_error(error)
            {
                state.forget_app(&target.app_ref);
            }
            let result = result?;
            expect_dispatched(&result, "mouseMove")?;
            Ok((target.app_ref, target.app_handle, target.window_id))
        }
        None => {
            let (x, y) = match (x, y) {
                (Some(x), Some(y)) => (x, y),
                _ => return Err(invalid("hover needs target or x and y")),
            };
            let (app_ref, app_handle, window) =
                resolve_point_scope(connection, state, config, app_context, window_context).await?;
            authorize_app(state, &app_ref, Some(&app_handle), authorized_app_id)?;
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
            .await;
            if let Err(error) = &result
                && is_expired_app_error(error)
            {
                state.forget_app(&app_ref);
            }
            let result = result?;
            expect_dispatched(&result, "mouseMove")?;
            Ok((app_ref, app_handle, Some(window)))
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
    let mut expired_app_ref = None;
    let result = perform_action_inner(
        connection,
        state,
        config,
        app_context,
        window_context,
        action,
        authorized_app_id,
        allow_foreground,
        preview,
        &mut expired_app_ref,
    )
    .await;
    if let Err(error) = &result
        && is_expired_app_error(error)
        && let Some(app_ref) = expired_app_ref.as_deref()
    {
        state.forget_app(app_ref);
    }
    result
}

/// Executes one resolved action, recording its application reference so a
/// stale-handle refusal can drop that application's cached state.
#[allow(clippy::too_many_arguments)]
async fn perform_action_inner<S>(
    connection: &SharedConnection<S>,
    state: &mut BotAppState,
    config: &ClientConfig,
    app_context: Option<&str>,
    window_context: Option<&str>,
    action: &AppAction,
    authorized_app_id: Option<&str>,
    allow_foreground: bool,
    preview: bool,
    expired_app_ref: &mut Option<String>,
) -> Result<ActionOutput, NativeError>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let mut completion_note = None;
    let resolved_scope: (String, String, Option<String>) = match action {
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
                *expired_app_ref = Some(target.app_ref.clone());
                authorize_app(
                    state,
                    &target.app_ref,
                    Some(&target.app_handle),
                    authorized_app_id,
                )?;
                ensure_no_activity(state, &target.app_handle, target.window_id.as_deref())?;
                click_element(connection, config, &target, *button, *count, modifiers).await?;
                (target.app_ref, target.app_handle, target.window_id)
            }
            None => {
                let (x, y) = match (x, y) {
                    (Some(x), Some(y)) => (*x, *y),
                    _ => return Err(invalid("click needs target or x and y")),
                };
                let (app_ref, app_handle, window) = click_point(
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
                (app_ref, app_handle, Some(window))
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
            .await?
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
            *expired_app_ref = Some(app_ref.clone());
            authorize_app(state, &app_ref, Some(&app_handle), authorized_app_id)?;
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
            (app_ref, app_handle, Some(window))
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
            let (app_ref, app_handle, window, x, y) = match target {
                Some(target) => {
                    if x.is_some() || y.is_some() {
                        return Err(invalid("scroll takes either target or x and y, not both"));
                    }
                    let target = resolve_target_scope(state, target, app_context, window_context)?;
                    *expired_app_ref = Some(target.app_ref.clone());
                    authorize_app(
                        state,
                        &target.app_ref,
                        Some(&target.app_handle),
                        authorized_app_id,
                    )?;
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
                    *expired_app_ref = Some(app_ref.clone());
                    authorize_app(state, &app_ref, Some(&app_handle), authorized_app_id)?;
                    ensure_no_activity(state, &app_handle, Some(&window))?;
                    (app_ref, app_handle, window, x, y)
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
            (app_ref, app_handle, Some(window))
        }
        AppAction::Type { target, text } => {
            validate_chars(text, MAX_TYPE_CHARS, "type text")?;
            let (app_ref, app_handle, window) = match target {
                Some(target) => {
                    let target = resolve_target_scope(state, target, app_context, window_context)?;
                    *expired_app_ref = Some(target.app_ref.clone());
                    authorize_app(
                        state,
                        &target.app_ref,
                        Some(&target.app_handle),
                        authorized_app_id,
                    )?;
                    ensure_no_activity(state, &target.app_handle, target.window_id.as_deref())?;
                    // Typing into a specific element must focus it first;
                    // otherwise the text lands on whatever else has focus.
                    click_element(connection, config, &target, AppMouseButton::Left, 1, &[])
                        .await?;
                    (target.app_ref, target.app_handle, target.window_id)
                }
                None => {
                    let (app_ref, handle, window) =
                        resolve_app_scope(connection, state, config, app_context, window_context)
                            .await?;
                    *expired_app_ref = Some(app_ref.clone());
                    authorize_app(state, &app_ref, Some(&handle), authorized_app_id)?;
                    ensure_no_activity(state, &handle, window.as_deref())?;
                    (app_ref, handle, window)
                }
            };
            type_text(connection, config, &app_handle, window.as_deref(), text).await?;
            (app_ref, app_handle, window)
        }
        AppAction::SetValue { target, value } => {
            validate_chars(value, MAX_TYPE_CHARS, "set_value value")?;
            let target = resolve_target_scope(state, target, app_context, window_context)?;
            *expired_app_ref = Some(target.app_ref.clone());
            authorize_app(
                state,
                &target.app_ref,
                Some(&target.app_handle),
                authorized_app_id,
            )?;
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
            (target.app_ref, target.app_handle, target.window_id)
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
            *expired_app_ref = Some(target.app_ref.clone());
            authorize_app(
                state,
                &target.app_ref,
                Some(&target.app_handle),
                authorized_app_id,
            )?;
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
            (target.app_ref, target.app_handle, target.window_id)
        }
        AppAction::Key { key, modifiers } => {
            if key.is_empty() || key.len() > 64 || key.chars().any(char::is_control) {
                return Err(invalid(
                    "key must be a non-empty key name of at most 64 bytes",
                ));
            }
            let (app_ref, app_handle, window) =
                resolve_app_scope(connection, state, config, app_context, window_context).await?;
            *expired_app_ref = Some(app_ref.clone());
            authorize_app(state, &app_ref, Some(&app_handle), authorized_app_id)?;
            ensure_no_activity(state, &app_handle, window.as_deref())?;
            let mut params = json!({"appHandle": app_handle, "key": key});
            if !modifiers.is_empty()
                && let Some(object) = params.as_object_mut()
            {
                object.insert("modifiers".to_owned(), modifiers_json(modifiers));
            }
            if config.platform == Platform::Windows
                && let Some(window) = &window
                && let Some(object) = params.as_object_mut()
            {
                object.insert("windowId".to_owned(), json!(window));
            }
            let result = call(connection, config, "pressKey", params).await?;
            expect_dispatched(&result, "pressKey")?;
            (app_ref, app_handle, window)
        }
        AppAction::Paste { target, text } => {
            validate_chars(text, MAX_TYPE_CHARS, "paste text")?;
            let (app_ref, app_handle, window) = match target {
                Some(target) => {
                    let target = resolve_target_scope(state, target, app_context, window_context)?;
                    *expired_app_ref = Some(target.app_ref.clone());
                    authorize_app(
                        state,
                        &target.app_ref,
                        Some(&target.app_handle),
                        authorized_app_id,
                    )?;
                    ensure_no_activity(state, &target.app_handle, target.window_id.as_deref())?;
                    // Pasting into a specific element focuses it first.
                    click_element(connection, config, &target, AppMouseButton::Left, 1, &[])
                        .await?;
                    (target.app_ref, target.app_handle, target.window_id)
                }
                None => {
                    let (app_ref, handle, window) =
                        resolve_app_scope(connection, state, config, app_context, window_context)
                            .await?;
                    *expired_app_ref = Some(app_ref.clone());
                    authorize_app(state, &app_ref, Some(&handle), authorized_app_id)?;
                    ensure_no_activity(state, &handle, window.as_deref())?;
                    (app_ref, handle, window)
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
                    && let Some(window) = &window
                    && let Some(object) = params.as_object_mut()
                {
                    object.insert("windowId".to_owned(), json!(window));
                }
                let result = call(connection, config, "paste", params).await?;
                expect_dispatched(&result, "paste")?;
            }
            (app_ref, app_handle, window)
        }
        AppAction::Invoke { target } => {
            let target = resolve_target_scope(state, target, app_context, window_context)?;
            *expired_app_ref = Some(target.app_ref.clone());
            authorize_app(
                state,
                &target.app_ref,
                Some(&target.app_handle),
                authorized_app_id,
            )?;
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
            (target.app_ref, target.app_handle, target.window_id)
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
            *expired_app_ref = Some(target.app_ref.clone());
            authorize_app(
                state,
                &target.app_ref,
                Some(&target.app_handle),
                authorized_app_id,
            )?;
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
            (target.app_ref, target.app_handle, target.window_id)
        }
        AppAction::Show => {
            let (app_ref, app_handle, window) =
                resolve_app_scope(connection, state, config, app_context, window_context).await?;
            *expired_app_ref = Some(app_ref.clone());
            authorize_app(state, &app_ref, Some(&app_handle), authorized_app_id)?;
            ensure_no_activity(state, &app_handle, window.as_deref())?;
            let mut params = json!({"appHandle": app_handle});
            if let Some(window) = &window
                && let Some(object) = params.as_object_mut()
            {
                object.insert("windowId".to_owned(), json!(window));
            }
            let result = call(connection, config, "show", params).await?;
            if result.get("foregroundChanged").and_then(Value::as_bool) == Some(true) {
                completion_note = Some("done (foreground changed)".to_owned());
            }
            (app_ref, app_handle, window)
        }
        AppAction::Activate => {
            // Windows' activate chooses its own foreground target, so it needs
            // only the application identity and no window scope.
            let (app_ref, app_handle) = resolve_app_identity(state, app_context, window_context)?;
            *expired_app_ref = Some(app_ref.clone());
            authorize_app(state, &app_ref, Some(&app_handle), authorized_app_id)?;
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
            (app_ref, app_handle, window_context.map(ToOwned::to_owned))
        }
        AppAction::Wait { .. } => unreachable!("wait handled before activity check"),
    };
    let text = completion_note.unwrap_or_else(|| "done".to_owned());
    let mut ui_preview = None;
    let mut connection_failed = false;
    let (app_ref, app_handle, window) = resolved_scope;
    if preview && authorized_app_id.is_some() {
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
    } else {
        // An action without an inline preview (such as a step before a trailing
        // `observe: true`) changed the window; clear its throttle so the next
        // observation immediately captures the post-action state.
        state.invalidate_preview_throttle(&app_ref, window.as_deref());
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
        state,
        &target_ref.app_ref,
        Some(&target_ref.app_handle),
        authorized_app_id,
    )?;
    if text.chars().count() > MAX_TYPE_CHARS {
        return Err(invalid("the secret exceeds the blind-typing limit"));
    }
    let mut secret = text.to_owned();
    let result: Result<(), NativeError> = async {
        refresh_activity(connection, config, state).await?;
        ensure_no_activity(
            state,
            &target_ref.app_handle,
            target_ref.window_id.as_deref(),
        )?;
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
    if let Err(error) = &result
        && is_expired_app_error(error)
    {
        state.forget_app(&target_ref.app_ref);
    }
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
