//! Computer updates: geometry, Workspace changes, rename, execution policy,
//! and permission requests.

use neha_space_api::responses::ComputerPermissionRequestResult;

use super::*;

#[cfg(test)]
static GEOMETRY_PRECHECK_PAUSES: neha_record::pause::PauseMap<Id> =
    neha_record::pause::PauseMap::new();

/// Pauses one Computer update after its read-only precheck and before it takes
/// the geometry gate, so a test can interleave a concurrent change.
#[cfg(test)]
pub(crate) fn pause_geometry_precheck_for_test(command: Id) -> neha_record::pause::PauseGuard<Id> {
    GEOMETRY_PRECHECK_PAUSES.arm(command)
}

#[cfg(test)]
async fn pause_geometry_precheck(command: Id) {
    GEOMETRY_PRECHECK_PAUSES.hit(&command).await;
}

/// How long a Local Computer's daemon has to acknowledge a working-directory
/// change.
pub(super) const WORKSPACE_CHANGE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// How long a Local Computer's daemon has to acknowledge a background-process
/// limit change.
pub(super) const BACKGROUND_LIMIT_CHANGE_TIMEOUT: std::time::Duration =
    std::time::Duration::from_secs(10);

/// Validates one requested background-process limit against the shared bounds.
fn validate_background_process_limit(limit: u32) -> Result<(), ApiError> {
    let limit = usize::try_from(limit).unwrap_or(usize::MAX);
    if (neha::computer::MIN_MAX_BACKGROUND_PROCESSES..=neha::computer::MAX_MAX_BACKGROUND_PROCESSES)
        .contains(&limit)
    {
        Ok(())
    } else {
        Err(ApiError::invalid_argument(format!(
            "the background process limit must be between {} and {}",
            neha::computer::MIN_MAX_BACKGROUND_PROCESSES,
            neha::computer::MAX_MAX_BACKGROUND_PROCESSES
        )))
    }
}

/// Checks that one Local Computer's daemon is online and supports live
/// background-process limit changes.
fn local_background_limit_link(
    context: &ComputersEnv<'_>,
    current: &ComputerView,
) -> Result<Arc<ComputerLink>, ApiError> {
    let link = context.computers.links.link(current.id).ok_or_else(|| {
        ApiError::invalid_argument(
            "This computer is offline. Connect it before changing its background process limit.",
        )
    })?;
    if !link.has_capability(neha::computer::MAX_BACKGROUND_PROCESSES_CAPABILITY) {
        return Err(ApiError::invalid_argument(
            neha::computer::feature_unavailable_refusal(
                &current.name,
                neha::computer::ComputerFeature::BackgroundProcessLimit,
            ),
        ));
    }
    Ok(link)
}

/// Closes a Computer's channel unless the size change it carried was recorded.
///
/// A size change that ends without a committed `ComputerUpdated` may have
/// resized the Computer while the record and generations still name the old
/// tier, or may have left a resized desktop behind. Closing the channel makes
/// the Computer reconnect, and the handshake restates the recorded size before
/// the new link can carry an action. The guard is disarmed only after the
/// event is committed and the new generations are queued.
struct GeometryLinkGuard<'a> {
    links: &'a crate::computer_link::ComputerLinks,
    link: Arc<ComputerLink>,
    armed: bool,
}

impl GeometryLinkGuard<'_> {
    fn disarm(mut self) {
        self.armed = false;
    }
}

impl Drop for GeometryLinkGuard<'_> {
    fn drop(&mut self) {
        if self.armed {
            self.links.disconnect(&self.link);
        }
    }
}

/// Validates one Computer update against the projection and returns its current
/// view and the screen-size change it requests, if any.
///
/// A Local Computer's update changes only its working directory; an SSH
/// Computer changes only its default remote directory here (its connection
/// settings have their own command); a Hosted Computer changes sharing and
/// screen size. The caller runs this read-only pass before taking any lock, so
/// an unknown, foreign, unsupported, or no-change update cannot create or
/// contend a per-Computer screen-geometry gate. It runs the same pass again
/// under the locks, where concurrent changes are handled.
fn validate_computer_update(
    context: &ComputersEnv<'_>,
    account: &Account,
    state: &State,
    arguments: &ComputerUpdate,
) -> Result<(ComputerView, Option<ScreenGeometry>), ApiError> {
    let view = state
        .computers
        .get(&arguments.computer)
        .cloned()
        .ok_or_else(|| ApiError::not_found("no such Computer"))?;
    if view.owner != account.id {
        return Err(ApiError::not_found("no such Computer"));
    }
    if arguments.max_background_processes.is_some() && view.kind != "local" {
        return Err(ApiError::invalid_argument(
            "only a Local Computer's owner changes its background process limit",
        ));
    }
    let sharing = arguments.sharing.unwrap_or(view.sharing);
    match view.kind.as_str() {
        "local" => {
            if arguments.screen_geometry.is_some() {
                return Err(ApiError::invalid_argument(
                    "only a Hosted Computer has a screen resolution",
                ));
            }
            if sharing != ComputerSharing::Shared {
                return Err(ApiError::invalid_argument(
                    "a Local Computer's sharing cannot change; its owner changes only its working directory",
                ));
            }
            if arguments.max_background_processes.is_some() && arguments.working_dir.is_some() {
                return Err(ApiError::invalid_argument(
                    "a Local Computer update changes either its working directory or its background process limit, not both",
                ));
            }
            if let Some(limit) = arguments.max_background_processes {
                validate_background_process_limit(limit)?;
                local_background_limit_link(context, &view)?;
                return Ok((view, None));
            }
            if arguments.working_dir.is_none() {
                return Err(ApiError::invalid_argument(
                    "a Local Computer update needs a working directory change",
                ));
            }
            return Ok((view, None));
        }
        "ssh" => {
            if arguments.working_dir.is_none()
                || arguments.sharing.is_some()
                || arguments.screen_geometry.is_some()
            {
                return Err(ApiError::invalid_argument(
                    "only a Hosted Computer changes its sharing or screen size; an SSH Computer changes its working directory here and its connection settings through its own command",
                ));
            }
            return Ok((view, None));
        }
        "hosted" => {}
        _ => {
            return Err(ApiError::invalid_argument(
                "only a Hosted Computer changes its sharing or screen size, and only a Local or SSH Computer changes its working directory",
            ));
        }
    }
    if arguments.working_dir.is_some() {
        return Err(ApiError::invalid_argument(
            "only a Local or SSH Computer changes its working directory",
        ));
    }
    if arguments.screen_geometry.is_some()
        && !context.computers.links.offers_screen(view.id, &view.kind)
    {
        return Err(ApiError::invalid_argument(
            "this Computer has no screen to resize",
        ));
    }
    if view.space && sharing == ComputerSharing::Exclusive {
        return Err(ApiError::invalid_argument(
            "the Space Computer is shared and stays shared",
        ));
    }
    let geometry_changed = arguments
        .screen_geometry
        .is_some_and(|geometry| geometry != view.screen_geometry.unwrap_or_default());
    if view.sharing == sharing && !geometry_changed {
        return Err(ApiError::invalid_argument(
            if arguments.screen_geometry.is_some() {
                "the Computer already has that screen resolution"
            } else {
                "the Computer already has that sharing"
            },
        ));
    }
    if sharing == ComputerSharing::Exclusive && computer_users(state, view.id).len() > 1 {
        return Err(ApiError::invalid_argument(
            "a shared Computer with more than one Bot cannot become exclusive",
        ));
    }
    let geometry_change = if geometry_changed {
        arguments.screen_geometry
    } else {
        None
    };
    Ok((view, geometry_change))
}

/// Changes who may use one of the caller's Hosted Computers or the size of its
/// Bot desktops, a Local Computer's working directory, or an SSH Computer's
/// default remote directory.
pub(crate) async fn computer_update(
    context: &ComputersEnv<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    arguments: ComputerUpdate,
) -> Result<Outcome, ApiError> {
    if let Some(outcome) =
        replay_owned_computer(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    // Read-only precheck before any lock. An unknown, foreign, unsupported, or
    // no-change update is refused here, so it never creates a per-Computer
    // gate entry or contends a real Computer's gate, and sharing-only or
    // equal-tier updates never take the geometry gate.
    let precheck = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        validate_computer_update(context, account, &state, &arguments)
    };
    let (precheck_view, geometry_change) = match precheck {
        Ok(found) => found,
        Err(error) => {
            // A duplicate of a command that committed while that read ran is
            // answered with its recorded outcome instead of the stale refusal.
            if let Some(outcome) =
                replay_owned_computer(context.core.store, command_id, &fingerprint, account).await?
            {
                return Ok(outcome);
            }
            return Err(error);
        }
    };
    // A Local Computer's working-directory change goes through its daemon on
    // the machine; an SSH Computer's default remote directory is recorded
    // directly, like its own settings command.
    if precheck_view.kind == "local" {
        if arguments.max_background_processes.is_some() {
            return local_background_limit_update(context, account, arguments, precheck_view).await;
        }
        return local_workspace_update(
            WorkspaceUpdate {
                context,
                account,
                command_id,
                fingerprint,
                arguments,
            },
            precheck_view,
        )
        .await;
    }
    if precheck_view.kind == "ssh" {
        return ssh_workspace_update(WorkspaceUpdate {
            context,
            account,
            command_id,
            fingerprint,
            arguments,
        })
        .await;
    }
    #[cfg(test)]
    pause_geometry_precheck(command_id).await;
    // Only a real geometry change on an authorized Hosted Computer with a
    // screen takes the per-Computer gate. A screen action takes the same gate,
    // so an in-flight action finishes before the resize starts and a waiting
    // action observes the new generation after this update commits. The gate
    // ranks below the Computer-assignment lock, which is taken only after the
    // resize's network acknowledgement: the ten-second RPC must not block every
    // Computer assignment in the Space.
    let _geometry = if geometry_change.is_some() {
        Some(context.core.locks.screen_geometry(arguments.computer).await)
    } else {
        None
    };
    let mut geometry_guard = None;
    let mut resized_geometry = None;
    if _geometry.is_some() {
        // Validate under the per-Computer gate before the RPC. The assignment
        // lock is deliberately not held yet.
        if let Some(outcome) =
            replay_owned_computer(context.core.store, command_id, &fingerprint, account).await?
        {
            return Ok(outcome);
        }
        let (current, pending_geometry) = {
            let state = context
                .core
                .state
                .read()
                .map_err(|_| ApiError::internal("state lock"))?;
            validate_computer_update(context, account, &state, &arguments)?
        };
        // The change is recorded only after the Computer acknowledges that it
        // applied the size: an offline Computer, an older channel that cannot
        // decode the request, a refused resize, or a lost answer all leave the
        // record and every screen's generation as they were.
        if let Some(geometry) = pending_geometry {
            let link = context.computers.links.link(current.id).ok_or_else(|| {
                ApiError::invalid_argument(
                    "this Computer is offline; wake the Computer, then try again to change its screen size",
                )
            })?;
            let link_guard = GeometryLinkGuard {
                links: context.computers.links,
                link: Arc::clone(&link),
                armed: true,
            };
            let request = context.computers.links.next_id();
            let answer = match tokio::time::timeout(
                context.computers.links.screen_geometry_timeout(),
                link.set_screen_geometry(request, geometry),
            )
            .await
            {
                Ok(answer) => answer,
                Err(_) => {
                    return Err(ApiError::unavailable(
                        "the Computer did not answer the screen size change in time; wake the Computer, then try again",
                    ));
                }
            };
            match answer {
                Answer::ScreenGeometryApplied { error: None } => {}
                Answer::ScreenGeometryApplied {
                    error: Some(reason),
                } => {
                    return Err(ApiError::conflict(format!(
                        "the Computer could not change its screen size: {reason}"
                    )));
                }
                Answer::Gone(_) => {
                    return Err(ApiError::invalid_argument(
                        "the Computer went offline before it changed its screen size; wake the Computer, then try again",
                    ));
                }
                Answer::Failed(reason) => {
                    return Err(ApiError::conflict(format!(
                        "the Computer refused the screen size change: {reason}"
                    )));
                }
                _ => {
                    return Err(ApiError::internal(
                        "the Computer answered the screen size change with an unexpected frame",
                    ));
                }
            }
            resized_geometry = Some(geometry);
            geometry_guard = Some(link_guard);
        }
    }
    // The network RPC is done. Briefly take the global assignment lock to
    // validate ownership and any conflict against the current projection, then
    // append the event; the lock never covers the RPC.
    let _assignment = context.core.locks.computer_assignments().await;
    if let Some(outcome) =
        replay_owned_computer(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    let (current, geometry_change) = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        validate_computer_update(context, account, &state, &arguments)?
    };
    let sharing = arguments.sharing.unwrap_or(current.sharing);
    // A concurrent change between the precheck and the locks can turn an
    // equal-tier request into a real change after this call skipped the gate.
    // Refuse it so the retry takes the gate rather than changing geometry
    // ungated.
    if geometry_change.is_some() && _geometry.is_none() {
        return Err(ApiError::conflict(
            "the Computer's screen size changed while this update was waiting; try again",
        ));
    }
    // The acknowledgement names the geometry this update asked for. If the
    // final validation sees a different pending change, refuse rather than
    // record a size the Computer did not acknowledge.
    if let Some(resized) = resized_geometry
        && geometry_change != Some(resized)
    {
        return Err(ApiError::conflict(
            "the Computer's screen size changed while this update was waiting; try again",
        ));
    }
    let mut updated = current.clone();
    updated.sharing = sharing;
    if geometry_change.is_some() {
        updated.screen_geometry = arguments.screen_geometry;
    }
    let result = serde_json::to_value(viewed_computer(
        &updated,
        context.computers.runtime,
        context.computers.links,
        context.computers.ssh,
        context.computers.worker.map(AsRef::as_ref),
        context.computers.compute_meter,
    ))
    .map_err(json_error)?;
    let mut data = json!({"computer": arguments.computer, "sharing": sharing});
    if let Some(geometry) = geometry_change {
        data["screen_geometry"] = json!(geometry);
    }
    // A size update carries the newer payload; a sharing-only update keeps the
    // event at version 1 so an older reader still replays it.
    let draft = EventDraft::new(EventKind::ComputerUpdated, Author::User(account.id), data);
    let draft = if geometry_change.is_some() {
        draft.at_version(2)
    } else {
        draft
    };
    let appended = append(
        context.core.store,
        account.id,
        command_id,
        fingerprint,
        vec![draft],
        Some(result.clone()),
        None,
    )
    .await?;
    if appended.existing {
        if let Some(guard) = geometry_guard.take() {
            guard.disarm();
        }
        return recorded_outcome(context.core.store, command_id).await;
    }
    if geometry_change.is_some() {
        crate::screens::control::notify_screen_generation(
            context.computers.screens,
            context.computers.links,
            context.core.state,
            current.id,
        )
        .await;
    }
    if let Some(guard) = geometry_guard.take() {
        guard.disarm();
    }

    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: Vec::new(),
        events: appended.events,
    })
}

/// Changes a Local Computer's background-process limit through its daemon.
///
/// The daemon validates, persists, and applies the new value without stopping
/// running processes. The Space records no event and writes no SQL: the limit
/// is a runtime fact the daemon reports in its greeting and acknowledges here.
async fn local_background_limit_update(
    context: &ComputersEnv<'_>,
    account: &Account,
    arguments: ComputerUpdate,
    current: ComputerView,
) -> Result<Outcome, ApiError> {
    let limit = arguments
        .max_background_processes
        .ok_or_else(|| ApiError::internal("a Local Computer limit update names a limit"))?;
    validate_background_process_limit(limit)?;
    let limit = usize::try_from(limit)
        .map_err(|_| ApiError::invalid_argument("the background process limit is out of range"))?;
    // Reuse the per-Computer control gate so a limit change and a workspace
    // change for the same Computer serialize without blocking other Computers.
    let _change = context.core.locks.workspace_change(current.id).await;
    let (current, _) = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        validate_computer_update(context, account, &state, &arguments)?
    };
    let link = local_background_limit_link(context, &current)?;
    let request = context.computers.links.next_id();
    let answer = match tokio::time::timeout(
        BACKGROUND_LIMIT_CHANGE_TIMEOUT,
        link.set_max_background_processes(request, limit),
    )
    .await
    {
        Ok(answer) => answer,
        Err(_) => {
            return Err(ApiError::unavailable(
                "the Computer did not answer the background process limit change in time; check that it is still connected, then try again",
            ));
        }
    };
    let applied = match answer {
        Answer::MaxBackgroundProcessesUpdated {
            limit: Some(applied),
            error: None,
        } => {
            if applied != limit {
                return Err(ApiError::internal(
                    "the Computer applied a different background process limit than requested",
                ));
            }
            applied
        }
        Answer::MaxBackgroundProcessesUpdated {
            error: Some(reason),
            ..
        } => return Err(ApiError::invalid_argument(reason)),
        Answer::MaxBackgroundProcessesUpdated {
            limit: None,
            error: None,
        } => {
            return Err(ApiError::internal(
                "the Computer answered the background process limit change with neither a limit nor a reason",
            ));
        }
        Answer::Gone(_) => {
            return Err(ApiError::invalid_argument(
                "This computer went offline before it changed its background process limit. Connect it, then try again.",
            ));
        }
        Answer::Failed(reason) => {
            return Err(ApiError::internal(format!(
                "the Computer refused the background process limit change: {reason}"
            )));
        }
        _ => {
            return Err(ApiError::internal(
                "the Computer answered the background process limit change with an unexpected frame",
            ));
        }
    };
    context
        .computers
        .links
        .set_max_background_processes(current.id, applied);
    let mut updated = current.clone();
    updated.max_background_processes = u32::try_from(applied).ok();
    let result = serde_json::to_value(viewed_computer(
        &updated,
        context.computers.runtime,
        context.computers.links,
        context.computers.ssh,
        context.computers.worker.map(AsRef::as_ref),
        context.computers.compute_meter,
    ))
    .map_err(json_error)?;
    Outcome::read(result)
}

/// The command, account, and arguments one Workspace change carries.
struct WorkspaceUpdate<'a, 'ctx> {
    context: &'a ComputersEnv<'ctx>,
    account: &'a Account,
    command_id: Id,
    fingerprint: String,
    arguments: ComputerUpdate,
}

/// Changes a Local Computer's working directory through its daemon.
///
/// The owner's chosen path is checked against the Local Computer's path style
/// first, then the daemon on the machine validates, creates, and persists the
/// directory and answers with its canonical path. The Space records the change
/// only after that answer, so a refusal or a lost answer leaves the record
/// untouched. The Computer-assignment lock is held across the bounded
/// ten-second request, so two concurrent updates cannot record different
/// directories.
async fn local_workspace_update(
    update: WorkspaceUpdate<'_, '_>,
    current: ComputerView,
) -> Result<Outcome, ApiError> {
    let WorkspaceUpdate {
        context,
        account,
        command_id,
        fingerprint,
        arguments,
    } = update;
    let path = arguments
        .working_dir
        .as_deref()
        .ok_or_else(|| ApiError::internal("a Local Computer update names a working directory"))?;
    let style = neha_bot::computer_access::computer_path_style(
        &current,
        None,
        context.computers.links.declared_path_style(current.id),
    );
    let normalized = neha::folder::normalize_workspace_for(path, style).map_err(|error| {
        ApiError::invalid_argument(format!("a working directory {}", error.reason()))
    })?;
    // One Local Computer changes its working directory at a time. The gate is
    // per Computer, so the slow daemon round trip never blocks another
    // Computer's changes or assignments; the global assignment lock is taken
    // only after the acknowledgement for the final check and append.
    let _change = context.core.locks.workspace_change(current.id).await;
    if let Some(outcome) =
        replay_owned_computer(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    // Re-validate under the per-Computer gate: ownership, kind, and any
    // concurrent workspace change.
    let (current, _) = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        validate_computer_update(context, account, &state, &arguments)?
    };
    let old_workspace = current.working_dir.clone();
    let link = context.computers.links.link(current.id).ok_or_else(|| {
        ApiError::invalid_argument(
            "This computer is offline. Connect it before changing its working directory.",
        )
    })?;
    if !link.has_capability(neha::computer::WORKSPACE_MANAGEMENT_CAPABILITY) {
        return Err(ApiError::invalid_argument(
            neha::computer::feature_unavailable_refusal(
                &current.name,
                neha::computer::ComputerFeature::WorkspaceManagement,
            ),
        ));
    }
    let request = context.computers.links.next_id();
    let answer = match tokio::time::timeout(
        WORKSPACE_CHANGE_TIMEOUT,
        link.set_workspace(request, normalized),
    )
    .await
    {
        Ok(answer) => answer,
        Err(_) => {
            return Err(ApiError::unavailable(
                "the Computer did not answer the working directory change in time; check that it is still connected, then try again",
            ));
        }
    };
    let canonical = match answer {
        Answer::WorkspaceUpdated { workspace, error } => match (workspace, error) {
            (Some(canonical), None) => canonical,
            (_, Some(reason)) => return Err(ApiError::invalid_argument(reason)),
            _ => {
                return Err(ApiError::internal(
                    "the Computer answered the working directory change with neither a directory nor a reason",
                ));
            }
        },
        Answer::Gone(_) => {
            return Err(ApiError::invalid_argument(
                "This computer went offline before it changed its working directory. Connect it, then try again.",
            ));
        }
        Answer::Failed(reason) => {
            return Err(ApiError::internal(format!(
                "the Computer refused the working directory change: {reason}"
            )));
        }
        _ => {
            return Err(ApiError::internal(
                "the Computer answered the working directory change with an unexpected frame",
            ));
        }
    };
    if canonical.trim().is_empty() {
        return Err(ApiError::internal(
            "the Computer named an empty working directory",
        ));
    }
    let mut canonical = canonical;
    if style == neha::folder::PathStyle::Windows
        && let Some(stripped) = canonical.strip_prefix(r"\\?\")
    {
        canonical = stripped.to_owned();
    }
    // The daemon acknowledged a path; only a canonical recorded workspace may
    // reach the record. Refuse an unusable answer and put the daemon back on
    // the recorded directory (or drop its channel) rather than publish it.
    let canonical = match neha::folder::normalize_recorded_workspace_for(&canonical, style) {
        Ok(canonical) => canonical,
        Err(error) => {
            rollback_workspace_change(context, &link, &old_workspace).await;
            return Err(ApiError::invalid_argument(format!(
                "the Computer named an unusable working directory: {}",
                error.reason()
            )));
        }
    };

    // Record the change under the short global lock. The daemon already
    // serves `canonical`; if the record cannot follow, put the daemon back on
    // the recorded directory (or close its channel) before answering an error,
    // and publish the new reported directory only after the record commits.
    let _assignment = context.core.locks.computer_assignments().await;
    let replayed =
        match replay_owned_computer(context.core.store, command_id, &fingerprint, account).await {
            Ok(outcome) => outcome,
            Err(error) => {
                drop(_assignment);
                rollback_workspace_change(context, &link, &old_workspace).await;
                return Err(error);
            }
        };
    if let Some(outcome) = replayed {
        drop(_assignment);
        rollback_workspace_change(context, &link, &old_workspace).await;
        return Ok(outcome);
    }
    let validated = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        validate_computer_update(context, account, &state, &arguments)
    };
    let (current, _) = match validated {
        Ok(found) => found,
        Err(error) => {
            drop(_assignment);
            rollback_workspace_change(context, &link, &old_workspace).await;
            return Err(error);
        }
    };
    let mut updated = current.clone();
    updated.working_dir = canonical.clone();
    let mut result = serde_json::to_value(viewed_computer(
        &updated,
        context.computers.runtime,
        context.computers.links,
        context.computers.ssh,
        context.computers.worker.map(AsRef::as_ref),
        context.computers.compute_meter,
    ))
    .map_err(json_error)?;
    // `viewed_computer` overlays a Local Computer's last reported directory,
    // which is still the old one until the record commits; this outcome names
    // the canonical directory the daemon acknowledged.
    result["working_dir"] = json!(canonical);
    let data = json!({
        "computer": current.id,
        "sharing": current.sharing,
        "workspace": canonical,
    });
    let draft =
        EventDraft::new(EventKind::ComputerUpdated, Author::User(account.id), data).at_version(2);
    let appended = match append(
        context.core.store,
        update.account.id,
        command_id,
        fingerprint,
        vec![draft],
        Some(result.clone()),
        None,
    )
    .await
    {
        Ok(appended) => appended,
        Err(error) => {
            drop(_assignment);
            rollback_workspace_change(context, &link, &old_workspace).await;
            return Err(error);
        }
    };
    if appended.existing {
        drop(_assignment);
        rollback_workspace_change(context, &link, &old_workspace).await;
        return recorded_outcome(context.core.store, command_id).await;
    }
    context
        .computers
        .links
        .set_reported_workspace(&link, Some(canonical));
    drop(_assignment);

    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: Vec::new(),
        events: appended.events,
    })
}

/// Tries to put the daemon back on the directory the record kept after the
/// Space failed to record a change the daemon already applied.
///
/// A record with no directory has no old path to restore, and a daemon that
/// refuses the restore may still serve the refused change: closing its channel
/// makes the next greeting and bind use the record again.
async fn rollback_workspace_change(
    context: &ComputersEnv<'_>,
    link: &Arc<crate::computer_link::ComputerLink>,
    old_workspace: &str,
) {
    if old_workspace.trim().is_empty() {
        context.computers.links.disconnect(link);
        return;
    }
    let request = context.computers.links.next_id();
    let restored = matches!(
        tokio::time::timeout(
            WORKSPACE_CHANGE_TIMEOUT,
            link.set_workspace(request, old_workspace.to_owned()),
        )
        .await,
        Ok(Answer::WorkspaceUpdated {
            workspace: Some(ref workspace),
            error: None,
        }) if workspace == old_workspace
    );
    if !restored {
        context.computers.links.disconnect(link);
    }
}

/// Changes an SSH Computer's default remote directory.
///
/// An SSH Computer is dialed by the Space itself, so no daemon round trip is
/// needed; the path follows the same rules as `computer ssh update`, and the
/// cached connection is evicted so the next action dials with the new base
/// directory.
async fn ssh_workspace_update(update: WorkspaceUpdate<'_, '_>) -> Result<Outcome, ApiError> {
    let WorkspaceUpdate {
        context,
        account,
        command_id,
        fingerprint,
        arguments,
    } = update;
    let raw = arguments
        .working_dir
        .as_deref()
        .ok_or_else(|| ApiError::internal("an SSH Computer update names a working directory"))?;
    let workspace = normalize_ssh_workspace(raw)?;
    let _assignment = context.core.locks.computer_assignments().await;
    if let Some(outcome) =
        replay_owned_computer(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    let (current, _) = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        validate_computer_update(context, account, &state, &arguments)?
    };
    if workspace == current.working_dir {
        return Err(ApiError::invalid_argument(
            "the Computer already has that working directory",
        ));
    }
    let mut updated = current.clone();
    updated.working_dir = workspace.clone();
    let result = serde_json::to_value(viewed_computer(
        &updated,
        context.computers.runtime,
        context.computers.links,
        context.computers.ssh,
        context.computers.worker.map(AsRef::as_ref),
        context.computers.compute_meter,
    ))
    .map_err(json_error)?;
    let data = json!({
        "computer": current.id,
        "sharing": current.sharing,
        "workspace": workspace,
    });
    // The change barrier is held from before the eviction until the append has
    // landed, so a runtime snapshot never pairs the old connection with the
    // new directory.
    let _changing = context.computers.ssh.changing(current.id).await;
    context.computers.ssh.evict(current.id);
    let draft = EventDraft::new(EventKind::ComputerUpdated, Author::User(account.id), data);
    let appended = append(
        context.core.store,
        update.account.id,
        command_id,
        fingerprint,
        vec![draft],
        Some(result.clone()),
        None,
    )
    .await?;
    if appended.existing {
        return recorded_outcome(context.core.store, command_id).await;
    }
    context.computers.links.notify_change(current.id);

    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: Vec::new(),
        events: appended.events,
    })
}

/// Renames one of the caller's Computers.
pub(crate) async fn computer_rename(
    context: &ComputersEnv<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    computer: Id,
    name: String,
) -> Result<Outcome, ApiError> {
    if let Some(outcome) =
        replay_owned_computer(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    let name = name.trim().to_owned();
    if name.is_empty() {
        return Err(ApiError::invalid_argument("a Computer needs a name"));
    }
    if name.chars().count() > 64 {
        return Err(ApiError::invalid_argument(
            "a Computer name is at most 64 characters",
        ));
    }
    let current = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let view = state
            .computers
            .get(&computer)
            .cloned()
            .ok_or_else(|| ApiError::not_found("no such Computer"))?;
        if view.owner != account.id {
            return Err(ApiError::not_found("no such Computer"));
        }
        if !matches!(view.kind.as_str(), "hosted" | "local") {
            return Err(ApiError::invalid_argument(
                "only a Hosted or Local Computer can be renamed",
            ));
        }
        if view.space && view.kind == "hosted" {
            return Err(ApiError::invalid_argument(
                "the Space Computer cannot be renamed",
            ));
        }
        view
    };
    let mut updated = current.clone();
    updated.name = name.clone();
    let result = serde_json::to_value(viewed_computer(
        &updated,
        context.computers.runtime,
        context.computers.links,
        context.computers.ssh,
        context.computers.worker.map(AsRef::as_ref),
        context.computers.compute_meter,
    ))
    .map_err(json_error)?;
    let draft = EventDraft::new(
        EventKind::ComputerRenamed,
        Author::User(account.id),
        json!({"computer": computer, "name": name}),
    );
    let appended = append(
        context.core.store,
        account.id,
        command_id,
        fingerprint,
        vec![draft],
        Some(result.clone()),
        None,
    )
    .await?;
    if appended.existing {
        return recorded_outcome(context.core.store, command_id).await;
    }

    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: Vec::new(),
        events: appended.events,
    })
}

/// Chooses how much a Local or SSH Computer's owner lets their Bots do there.
///
/// The machine runs actions natively as its own user, so the policy is the
/// owner's standing consent for it. Only the owner records one, and only for a
/// Local or SSH Computer: a Hosted Computer is fenced by its container. An SSH
/// Computer offers asking every time or running directly; it has no first-use
/// question, so it refuses the Local-only ask-once policy.
pub(crate) async fn computer_execution_policy_set(
    context: &ComputersEnv<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    computer: Id,
    policy: neha::record::LocalExecutionPolicy,
) -> Result<Outcome, ApiError> {
    if let Some(outcome) =
        replay_owned_computer(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    let current = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let view = state
            .computers
            .get(&computer)
            .cloned()
            .ok_or_else(|| ApiError::not_found("no such Computer"))?;
        if view.owner != account.id {
            return Err(ApiError::not_found("no such Computer"));
        }
        if !matches!(view.kind.as_str(), "local" | "ssh") {
            return Err(ApiError::invalid_argument(
                "only a Local or SSH Computer has an execution policy",
            ));
        }
        view
    };
    if policy == neha::record::LocalExecutionPolicy::Disabled {
        return Err(ApiError::invalid_argument(if current.kind == "ssh" {
            "the Paused execution policy was removed; use allow or ask_every"
        } else {
            "the Paused execution policy was removed; use allow, ask_first, or ask_every"
        }));
    }
    if current.kind == "ssh" && policy == neha::record::LocalExecutionPolicy::AskFirst {
        return Err(ApiError::invalid_argument(
            "an SSH Computer cannot use ask_first; use allow or ask_every",
        ));
    }
    let mut updated = current;
    updated.execution_policy = Some(policy);
    let result = serde_json::to_value(viewed_computer(
        &updated,
        context.computers.runtime,
        context.computers.links,
        context.computers.ssh,
        context.computers.worker.map(AsRef::as_ref),
        context.computers.compute_meter,
    ))
    .map_err(json_error)?;
    let draft = EventDraft::new(
        EventKind::LocalExecutionPolicySet,
        Author::User(account.id),
        json!({"computer": computer, "policy": policy}),
    );
    let appended = append(
        context.core.store,
        account.id,
        command_id,
        fingerprint,
        vec![draft],
        Some(result.clone()),
        None,
    )
    .await?;
    if appended.existing {
        return recorded_outcome(context.core.store, command_id).await;
    }
    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: Vec::new(),
        events: appended.events,
    })
}

/// Asks one Local Computer's daemon to show the native permission guide or
/// open the operating system's permission settings for one denied permission.
///
/// The command is owner-only and takes effect on the connected daemon only;
/// it appends no record event. An offline Computer or a driver without a
/// permission guide answers a clear refusal instead of silently doing nothing.
pub(crate) async fn computer_permission_request(
    context: &ComputersEnv<'_>,
    account: &Account,
    computer: Id,
    permission: String,
    open_settings: bool,
) -> Result<Outcome, ApiError> {
    if !matches!(permission.as_str(), "accessibility" | "screen_recording") {
        return Err(ApiError::invalid_argument(
            "a permission guide covers accessibility or screen_recording",
        ));
    }
    {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let view = state
            .computers
            .get(&computer)
            .ok_or_else(|| ApiError::not_found("no such Computer"))?;
        if view.owner != account.id {
            return Err(ApiError::not_found("no such Computer"));
        }
        if view.kind != "local" {
            return Err(ApiError::invalid_argument(
                "only a Local Computer has a native permission guide",
            ));
        }
    }
    let channel = context.computers.links.channel(computer).ok_or_else(|| {
        ApiError::unavailable(
            "this Local Computer is offline; open it on the machine, keep it connected, then try again",
        )
    })?;
    let Some(answer) = channel.request_permission(&permission, open_settings).await else {
        return Err(ApiError::unavailable(
            "the Local Computer did not answer the permission request in time; check that it is still connected, then try again",
        ));
    };
    let message = match answer {
        Answer::ActionResult { result, .. }
            if result.status == neha::computer::ActionStatus::Succeeded =>
        {
            let message = result.output.text.trim().to_owned();
            if message.is_empty() {
                "the Local Computer opened its permission guidance".to_owned()
            } else {
                message
            }
        }
        Answer::ActionResult { result, .. } => {
            let reason = result
                .error
                .or_else(|| {
                    let text = result.output.text.trim().to_owned();
                    (!text.is_empty()).then_some(text)
                })
                .unwrap_or_else(|| "the Local Computer refused the permission request".to_owned());
            return Err(ApiError::invalid_argument(reason));
        }
        Answer::Failed(reason) => return Err(ApiError::invalid_argument(reason)),
        Answer::Gone(reason) => {
            return Err(ApiError::unavailable(format!(
                "the Local Computer went offline before answering the permission request: {reason}"
            )));
        }
        _ => {
            return Err(ApiError::internal(
                "the Local Computer answered the permission request unexpectedly",
            ));
        }
    };
    Outcome::read(ComputerPermissionRequestResult { message })
}
