//! SSH Computer probe, create, and update commands and their test pauses.

use super::*;
use neha::record::LocalExecutionPolicy;

/// One test's hold on a step of an SSH Computer command.
#[cfg(test)]
pub(super) type SshPause = (
    std::sync::Arc<tokio::sync::Notify>,
    std::sync::Arc<tokio::sync::Notify>,
);

#[cfg(test)]
static SSH_PROBE_PAUSES: std::sync::Mutex<Option<std::collections::HashMap<Id, SshPause>>> =
    std::sync::Mutex::new(None);

#[cfg(test)]
static SSH_UPDATE_PAUSES: std::sync::Mutex<Option<std::collections::HashMap<Id, SshPause>>> =
    std::sync::Mutex::new(None);

/// Pauses one saved Computer's probe after its settings are cloned and before
/// its stored credential is read.
#[cfg(test)]
pub(crate) fn pause_ssh_probe_before_credential_for_test(computer: Id) -> SshPause {
    let pause = (
        std::sync::Arc::new(tokio::sync::Notify::new()),
        std::sync::Arc::new(tokio::sync::Notify::new()),
    );
    SSH_PROBE_PAUSES
        .lock()
        .expect("SSH probe pauses")
        .get_or_insert_with(std::collections::HashMap::new)
        .insert(computer, pause.clone());
    pause
}

#[cfg(test)]
async fn pause_ssh_probe_before_credential(computer: Id) {
    let pause = SSH_PROBE_PAUSES
        .lock()
        .ok()
        .and_then(|mut pauses| pauses.as_mut().and_then(|pauses| pauses.remove(&computer)));
    if let Some((reached, release)) = pause {
        reached.notify_one();
        release.notified().await;
    }
}

/// Pauses one update after its eviction and before its append lands.
#[cfg(test)]
pub(crate) fn pause_ssh_update_before_append_for_test(command: Id) -> SshPause {
    let pause = (
        std::sync::Arc::new(tokio::sync::Notify::new()),
        std::sync::Arc::new(tokio::sync::Notify::new()),
    );
    SSH_UPDATE_PAUSES
        .lock()
        .expect("SSH update pauses")
        .get_or_insert_with(std::collections::HashMap::new)
        .insert(command, pause.clone());
    pause
}

#[cfg(test)]
async fn pause_ssh_update_before_append(command: Id) {
    let pause = SSH_UPDATE_PAUSES
        .lock()
        .ok()
        .and_then(|mut pauses| pauses.as_mut().and_then(|pauses| pauses.remove(&command)));
    if let Some((reached, release)) = pause {
        reached.notify_one();
        release.notified().await;
    }
}

/// Dials an SSH host once and reports what it learned.
pub(crate) async fn computer_ssh_probe(
    context: &ComputersEnv<'_>,
    account: &Account,
    arguments: ComputerSshProbe,
) -> Result<Outcome, ApiError> {
    let ComputerSshProbe {
        computer,
        mut host,
        mut port,
        mut username,
        auth,
        mut host_key_fingerprint,
    } = arguments;
    let provided = match auth {
        Some(auth) => Some(neha_ssh::secret_from_input(&auth).map_err(ApiError::invalid_argument)?),
        None => None,
    };
    let mut expected_generation = None;
    let secret = if let Some(computer) = computer {
        // The recorded settings and the stored credential are one snapshot,
        // read under the pool's change barrier. Without it an update could
        // land between the two reads, and this probe would dial the old host
        // with the new password. The generation comes back with the snapshot
        // so a result that arrives after a change never overwrites the newer
        // status.
        let use_stored = provided.is_none();
        let ((recorded, stored), generation) = context
            .computers
            .ssh
            .consistent(computer, || async {
                let recorded = {
                    let state = context
                        .core
                        .state
                        .read()
                        .map_err(|_| "the Space state is locked".to_owned())?;
                    let view = state.computers.get(&computer).ok_or_else(|| {
                        "the Computer is not one of your SSH Computers".to_owned()
                    })?;
                    if view.owner != account.id || view.kind != "ssh" {
                        return Err("the Computer is not one of your SSH Computers".to_owned());
                    }
                    view.ssh.clone().ok_or_else(|| {
                        "an SSH Computer records its connection settings".to_owned()
                    })?
                };
                // A test pauses here, after the settings are cloned and
                // before the credential is read, to interleave a change.
                #[cfg(test)]
                pause_ssh_probe_before_credential(computer).await;
                let stored = if use_stored {
                    Some(
                        context
                            .secrets
                            .provider_keys
                            .ssh_credential(computer)
                            .await
                            .map_err(|_| "cannot read the SSH credential".to_owned())?
                            .ok_or_else(|| {
                                "this SSH Computer has no stored credential".to_owned()
                            })?,
                    )
                } else {
                    None
                };

                Ok((recorded, stored))
            })
            .await
            .map_err(ApiError::invalid_argument)?;
        expected_generation = Some(generation);
        // A saved Computer is always tested against its recorded host key: a
        // caller cannot point a stored credential at a host that presents
        // another key.
        if host_key_fingerprint
            .as_deref()
            .is_some_and(|requested| requested != recorded.host_key_fingerprint.as_str())
        {
            return Err(ApiError::invalid_argument(
                "re-testing a saved SSH Computer uses its saved host key fingerprint",
            ));
        }
        // Re-testing a recorded Computer reads what the record holds: the
        // caller does not have to repeat the endpoint, the pin, or the
        // credential.
        host = recorded.host.clone();
        port = recorded.port;
        username = recorded.username.clone();
        host_key_fingerprint = Some(recorded.host_key_fingerprint.clone());
        provided.or(stored)
    } else {
        provided
    };
    if let Some(fingerprint) = host_key_fingerprint.as_deref() {
        neha_ssh::validate_settings(&host, port, &username, fingerprint)
            .map_err(ApiError::invalid_argument)?;
    }
    let result = context
        .computers
        .ssh
        .probe(
            computer,
            expected_generation,
            SshProbeInput {
                host: &host,
                port,
                username: &username,
                auth: secret.as_ref(),
                host_key_fingerprint: host_key_fingerprint.as_deref(),
            },
        )
        .await
        .map_err(ApiError::invalid_argument)?;
    // The answer carries what this process last observed of the Computer, so
    // an open view refreshes now instead of at its next poll.
    if let Some(computer) = computer {
        context.computers.links.notify_change(computer);
    }

    Outcome::read(result)
}

/// The most SSH Computers one User may own.
const MAX_SSH_COMPUTERS_PER_USER: usize = 20;

/// Returns which credential signs in to a Computer.
fn ssh_auth_kind(secret: &SshSecret) -> SshAuthKind {
    match secret {
        SshSecret::PrivateKey { .. } => SshAuthKind::PrivateKey,
        SshSecret::Password { .. } => SshAuthKind::Password,
    }
}

/// Completes a handshake with a host and confirms it presents the pinned key.
///
/// A create and a changed endpoint pass this check before anything is
/// recorded. It sends no credential, so a host that presents another key never
/// sees one. An unreachable host and a different key are both refused.
async fn confirm_host_key(
    context: &ComputersEnv<'_>,
    host: &str,
    port: u16,
    username: &str,
    host_key_fingerprint: &str,
) -> Result<(), ApiError> {
    let result = context
        .computers
        .ssh
        .probe(
            None,
            None,
            SshProbeInput {
                host,
                port,
                username,
                auth: None,
                host_key_fingerprint: Some(host_key_fingerprint),
            },
        )
        .await
        .map_err(ApiError::invalid_argument)?;
    if !result.reachable {
        return Err(ApiError::invalid_argument(
            result
                .error
                .unwrap_or_else(|| format!("cannot reach {host}")),
        ));
    }
    if let Some(reason) = result.error {
        // The observed fingerprint is the one that was pinned whenever the
        // handshake succeeded: the failure came later, while asking for the
        // sign-in methods or their SFTP check. Reporting it as a mismatch would
        // claim the host presented another key, so the original reason stands.
        return Err(ApiError::invalid_argument(
            match result.host_key_fingerprint {
                Some(actual) if actual != host_key_fingerprint => {
                    format!("the host presented {actual}, not the confirmed {host_key_fingerprint}")
                }
                _ => reason,
            },
        ));
    }

    Ok(())
}

/// Creates an SSH Computer and seals its credential beside the Record.
pub(crate) async fn computer_ssh_create(
    context: &ComputersEnv<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    arguments: ComputerSshCreate,
) -> Result<Outcome, ApiError> {
    computer_ssh_create_inner(
        context,
        account,
        command_id,
        fingerprint,
        arguments,
        None,
        true,
    )
    .await
}

/// Creates an SSH Computer after the caller already probed and confirmed the
/// pinned host key.
///
/// The management tool performs its policy, address, and credential probes
/// before taking the global locks; this entry point keeps only the local
/// validation and the atomic append under them. When `drop_credential` names
/// a one-off Vault entry, the Computer and the `VaultRemoved` event commit
/// together with the sealed SSH credential and the deletion of the Vault value
/// row: a failed append leaves neither a Computer nor a deleted one-off entry
/// behind, and a success leaves no ephemeral credential or sealed row for the
/// Run to clean up.
pub(crate) async fn computer_ssh_create_after_probe(
    context: &ComputersEnv<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    arguments: ComputerSshCreate,
    drop_credential: Option<Id>,
) -> Result<Outcome, ApiError> {
    computer_ssh_create_inner(
        context,
        account,
        command_id,
        fingerprint,
        arguments,
        drop_credential,
        false,
    )
    .await
}

/// Creates an SSH Computer, optionally removing the one-off Vault entry it
/// imported from in the same transaction.
async fn computer_ssh_create_inner(
    context: &ComputersEnv<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    arguments: ComputerSshCreate,
    drop_credential: Option<Id>,
    verify_network: bool,
) -> Result<Outcome, ApiError> {
    if let Some(outcome) =
        replay_owned_computer(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    // Serialize with Bot creation and moves, so the quota count and the new
    // Computer cannot race another one.
    let _assignment = context.core.locks.computer_assignments().await;
    if let Some(outcome) =
        replay_owned_computer(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    let ComputerSshCreate {
        name,
        host,
        port,
        username,
        auth,
        host_key_fingerprint,
        working_dir: workspace,
        sharing,
        read_only,
    } = arguments;
    let name = name.trim().to_owned();
    if name.is_empty() {
        return Err(ApiError::invalid_argument("a Computer needs a name"));
    }
    if name.chars().count() > 64 {
        return Err(ApiError::invalid_argument(
            "a Computer name is at most 64 characters",
        ));
    }
    let host = host.trim().to_owned();
    let username = username.trim().to_owned();
    let workspace = normalize_ssh_workspace(&workspace.unwrap_or_default())?;
    neha_ssh::validate_settings(&host, port, &username, &host_key_fingerprint)
        .map_err(ApiError::invalid_argument)?;
    let owned = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        state
            .computers
            .values()
            .filter(|computer| computer.owner == account.id && computer.kind == "ssh")
            .count()
    };
    if owned >= MAX_SSH_COMPUTERS_PER_USER {
        return Err(ApiError::quota(format!(
            "this User may have {MAX_SSH_COMPUTERS_PER_USER} SSH Computers"
        )));
    }
    // A Deployment that delegates tenant egress to a proxy can never dial an
    // SSH host, and one whose policy names no reachable address for it would
    // record a Computer every action refuses. Both are answered before the
    // record names one.
    if let Some(refusal) = context.computers.ssh.dial_refusal() {
        return Err(ApiError::invalid_argument(refusal));
    }
    if verify_network {
        let security = &context.core.config.policy.security;
        crate::net::resolve_outbound_tcp(
            &host,
            port,
            security.allow_private_endpoints,
            &security.outbound_allowlist,
        )
        .await
        .map_err(|error| ApiError::invalid_argument(error.to_string()))?;
        // The record may only name a host that presents the confirmed key, so
        // the handshake is checked before anything is written. It sends no
        // credential. The management path already did this probe outside its
        // global locks and passes `verify_network = false`.
        confirm_host_key(context, &host, port, &username, &host_key_fingerprint).await?;
    }
    let secret = neha_ssh::secret_from_input(&auth).map_err(ApiError::invalid_argument)?;
    let config = SshComputerConfig {
        host,
        port,
        username,
        host_key_fingerprint,
        auth_kind: ssh_auth_kind(&secret),
        read_only,
    };
    let computer = Id::new();
    let view = neha_record::entities::recorded_computer(
        computer,
        account.id,
        "ssh".to_owned(),
        workspace,
        name,
        sharing,
        false,
        Some(config),
        None,
        None,
    )
    .map_err(ApiError::invalid_argument)?;
    let result = serde_json::to_value(viewed_computer(
        &view,
        context.computers.runtime,
        context.computers.links,
        context.computers.ssh,
        context.computers.worker.map(AsRef::as_ref),
        context.computers.compute_meter,
    ))
    .map_err(json_error)?;
    let draft = EventDraft::new(
        EventKind::ComputerCreated,
        Author::User(account.id),
        json!({
            "computer": view.id,
            "owner": view.owner,
            "kind": "ssh",
            "workspace": view.working_dir,
            "name": view.name,
            "sharing": view.sharing,
            "space": false,
            "ssh": view.ssh,
        }),
    );
    // The credential is sealed into the same transaction as the event: a
    // failed append leaves neither behind.
    let secret_write = context
        .secrets
        .provider_keys
        .seal_ssh_credential_write(computer, &secret)
        .map_err(|_| ApiError::internal("cannot seal the SSH credential"))?;
    let mut drafts = vec![draft];
    let mut vault_writes = Vec::new();
    if let Some(entry) = drop_credential {
        drafts.push(
            EventDraft::new(
                EventKind::VaultRemoved,
                Author::User(account.id),
                json!({"entry": entry}),
            )
            .acting(account.id),
        );
        vault_writes.push(neha_record_sql::store::VaultValueWrite::Delete { entry });
    }
    let request =
        neha_record_sql::store::AppendRequest::new(command_id, fingerprint.clone(), drafts)
            .with_actor(account.id)
            .with_result(result.clone())
            .with_secret_writes(vec![secret_write])
            .with_vault_writes(vault_writes);
    let appended = crate::commands::append_request(context.core.store, request).await?;
    if appended.existing {
        return replay_owned_computer(context.core.store, command_id, &fingerprint, account)
            .await?
            .ok_or_else(|| ApiError::not_found("no such Computer"));
    }

    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: Vec::new(),
        events: appended.events,
    })
}

/// Changes one SSH Computer's connection settings.
pub(crate) async fn computer_ssh_update(
    context: &ComputersEnv<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    arguments: ComputerSshUpdate,
) -> Result<Outcome, ApiError> {
    if let Some(outcome) =
        replay_owned_computer(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    let _assignment = context.core.locks.computer_assignments().await;
    if let Some(outcome) =
        replay_owned_computer(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    let (current, current_policy) = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let view = state
            .computers
            .get(&arguments.computer)
            .cloned()
            .ok_or_else(|| ApiError::not_found("no such Computer"))?;
        if view.owner != account.id {
            return Err(ApiError::not_found("no such Computer"));
        }
        if view.kind != "ssh" {
            return Err(ApiError::invalid_argument(
                "only an SSH Computer changes its SSH settings",
            ));
        }
        let policy = state.effective_local_execution_policy(&view);
        (view, policy)
    };
    let recorded = current
        .ssh
        .clone()
        .ok_or_else(|| ApiError::internal("an SSH Computer records its connection settings"))?;
    // The default directory is checked before the new endpoint is confirmed,
    // so a bad path never makes the Space dial a host.
    let workspace = match arguments.working_dir {
        Some(workspace) => normalize_ssh_workspace(&workspace)?,
        None => current.working_dir.clone(),
    };
    let name = match arguments.name {
        Some(name) => {
            let name = name.trim().to_owned();
            if name.is_empty() {
                return Err(ApiError::invalid_argument("a Computer needs a name"));
            }
            if name.chars().count() > 64 {
                return Err(ApiError::invalid_argument(
                    "a Computer name is at most 64 characters",
                ));
            }
            name
        }
        None => current.name.clone(),
    };
    let host = arguments
        .host
        .map_or_else(|| recorded.host.clone(), |host| host.trim().to_owned());
    let port = arguments.port.unwrap_or(recorded.port);
    let username = arguments.username.map_or_else(
        || recorded.username.clone(),
        |username| username.trim().to_owned(),
    );
    let pinned = arguments.host_key_fingerprint.is_some();
    let host_key_fingerprint = arguments
        .host_key_fingerprint
        .unwrap_or_else(|| recorded.host_key_fingerprint.clone());
    let host_changed = host != recorded.host || port != recorded.port;
    if host_changed && !pinned {
        return Err(ApiError::invalid_argument(
            "the host or port changed; confirm the new host key fingerprint",
        ));
    }
    neha_ssh::validate_settings(&host, port, &username, &host_key_fingerprint)
        .map_err(ApiError::invalid_argument)?;
    if host != recorded.host {
        if let Some(refusal) = context.computers.ssh.dial_refusal() {
            return Err(ApiError::invalid_argument(refusal));
        }
        let security = &context.core.config.policy.security;
        crate::net::resolve_outbound_tcp(
            &host,
            port,
            security.allow_private_endpoints,
            &security.outbound_allowlist,
        )
        .await
        .map_err(|error| ApiError::invalid_argument(error.to_string()))?;
    }
    // A new endpoint or a new pin is confirmed the same way a new Computer is:
    // the handshake must present the confirmed key before the change is
    // recorded, and this check sends no credential.
    if host_changed || host_key_fingerprint != recorded.host_key_fingerprint {
        confirm_host_key(context, &host, port, &username, &host_key_fingerprint).await?;
    }
    let secret = arguments
        .auth
        .as_ref()
        .map(neha_ssh::secret_from_input)
        .transpose()
        .map_err(ApiError::invalid_argument)?;
    let config = SshComputerConfig {
        host,
        port,
        username,
        host_key_fingerprint,
        auth_kind: secret.as_ref().map_or(recorded.auth_kind, ssh_auth_kind),
        read_only: arguments.read_only.unwrap_or(recorded.read_only),
    };
    let sharing = arguments.sharing.unwrap_or(current.sharing);
    let settings_changed = config != recorded;
    // Moving to another endpoint, account, or host key invalidates the trust
    // the old one held: the owner must confirm the new host again on the next
    // execution. An SSH Computer without a policy already asks every time.
    let endpoint_changed = config.host != recorded.host
        || config.port != recorded.port
        || config.username != recorded.username
        || config.host_key_fingerprint != recorded.host_key_fingerprint;
    let reset_policy = endpoint_changed && current_policy != LocalExecutionPolicy::AskEvery;
    let workspace_changed = workspace != current.working_dir;
    let sharing_changed = sharing != current.sharing;
    let renamed = name != current.name;
    if !settings_changed && !workspace_changed && !sharing_changed && !renamed && secret.is_none() {
        return Err(ApiError::invalid_argument(
            "the SSH Computer already has those settings",
        ));
    }
    if sharing_changed && sharing == ComputerSharing::Exclusive {
        let users = {
            let state = context
                .core
                .state
                .read()
                .map_err(|_| ApiError::internal("state lock"))?;
            computer_users(&state, current.id).len()
        };
        if users > 1 {
            return Err(ApiError::invalid_argument(
                "a shared Computer with more than one Bot cannot become exclusive",
            ));
        }
    }
    let mut drafts = Vec::new();
    if renamed {
        drafts.push(EventDraft::new(
            EventKind::ComputerRenamed,
            Author::User(account.id),
            json!({"computer": current.id, "name": name}),
        ));
    }
    if settings_changed || workspace_changed || sharing_changed || secret.is_some() {
        let mut data = json!({"computer": current.id, "sharing": sharing});
        if settings_changed {
            data["ssh"] = json!(config);
        }
        if workspace_changed {
            data["workspace"] = json!(workspace);
        }
        drafts.push(EventDraft::new(
            EventKind::ComputerUpdated,
            Author::User(account.id),
            data,
        ));
    }
    if reset_policy {
        drafts.push(EventDraft::new(
            EventKind::LocalExecutionPolicySet,
            Author::User(account.id),
            json!({"computer": current.id, "policy": LocalExecutionPolicy::AskEvery}),
        ));
    }
    // The change barrier is held from before the eviction until the append has
    // landed (successfully or not): a probe or runtime snapshot taken meanwhile
    // waits, so it never pairs the evicted settings with the next generation,
    // nor the old settings with the credential this command is about to store.
    let _changing = context.computers.ssh.changing(current.id).await;
    // Forget the cached connection before the update is appended, so the pool
    // never hands an action a connection made with the settings this command
    // is about to replace; a failed append costs only a redial. The recorded
    // answer then reports the state the next action will find.
    context.computers.ssh.evict(current.id);
    let mut answered = current.clone();
    answered.name = name;
    answered.sharing = sharing;
    answered.working_dir = workspace;
    answered.ssh = Some(config);
    if reset_policy {
        answered.execution_policy = Some(LocalExecutionPolicy::AskEvery);
    }
    let result = serde_json::to_value(viewed_computer(
        &answered,
        context.computers.runtime,
        context.computers.links,
        context.computers.ssh,
        context.computers.worker.map(AsRef::as_ref),
        context.computers.compute_meter,
    ))
    .map_err(json_error)?;
    let mut secret_writes = Vec::new();
    if let Some(secret) = &secret {
        secret_writes.push(
            context
                .secrets
                .provider_keys
                .seal_ssh_credential_write(current.id, secret)
                .map_err(|_| ApiError::internal("cannot seal the SSH credential"))?,
        );
    }
    // A test pauses here, with the connection evicted and the barrier held, to
    // interleave a snapshot read with the `[evict, append]` window.
    #[cfg(test)]
    pause_ssh_update_before_append(command_id).await;
    let appended = append_with_secrets(
        context.core.store,
        account.id,
        command_id,
        fingerprint,
        drafts,
        Some(result.clone()),
        secret_writes,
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
