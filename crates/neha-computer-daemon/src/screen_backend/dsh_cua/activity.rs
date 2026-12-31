//! Per-window user/external activity tracking for DSH CUA operations.
//!
//! `takeWindowActivity` is destructive on the helper side, so every drained
//! row becomes a sequence-numbered mark in [`BotAppState::activity`] until an
//! observation covers its own application and window.

use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncWrite};

use super::agent::{
    ActivityMark, ActivityWindow, BotAppState, MAX_ACTIVITY_WINDOWS_PER_APP, WindowInfo,
};
use super::connection::SharedConnection;
use super::observe::call;
use super::protocol::{ClientConfig, NativeError, Platform};

pub(super) fn activity_refusal(windows: &[String], external: bool) -> NativeError {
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
pub(super) async fn refresh_activity<S>(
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
pub(super) fn record_activity(state: &mut BotAppState, rows: &[Value]) {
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
pub(super) fn pending_activity(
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
pub(super) fn consume_activity_for_observation(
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

pub(super) fn consume_activity(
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

pub(super) fn ensure_no_activity(
    state: &BotAppState,
    app_handle: &str,
    window: Option<&str>,
) -> Result<(), NativeError> {
    match pending_activity(state, app_handle, window) {
        Some((windows, external)) => Err(activity_refusal(&windows, external)),
        None => Ok(()),
    }
}
