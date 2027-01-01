//! Remote updates of one Local Computer: the owner's update policy, a
//! one-click apply, and the idle Auto scheduler that applies through the same
//! path.
//!
//! The Space never replaces a Computer's binary itself. It resolves the
//! release its distributor can serve for the machine's platform, hands the
//! daemon the manifest path and the digest to pin, and then follows the
//! stages the daemon reports. Who may ask for that, and when the Space may do
//! it unasked, is decided here; the channel plumbing lives in
//! [`crate::computer_link`].

use neha::computer::{ComputerUpdateCapability, ComputerUpdateStatus, UpdateUnavailableReason};
use neha::record::ComputerUpdatePolicy;

use crate::computer_channel::UpdateRequest;

use super::*;

/// How long a Computer must stay eligible before Auto applies its update.
///
/// Long enough that an owner who just paired a machine, or just switched the
/// policy on, sees it coming and can turn the policy off again.
pub(crate) const AUTO_UPDATE_DEBOUNCE: Duration = Duration::from_secs(60);

/// How often the Auto scheduler looks at every Local Computer.
pub(crate) const AUTO_UPDATE_TICK: Duration = Duration::from_secs(30);

/// How long a Bot tool call follows a dispatched update before it reports
/// that the update is still running.
pub(crate) const BOT_UPDATE_WATCH: Duration = Duration::from_secs(120);

/// Sets whether the Space may update one of the caller's Local Computers
/// without asking.
///
/// Only the owner of a Local Computer has an update policy; another Member,
/// including an Admin, is refused as if the Computer did not exist. The
/// answer is the Computer as its owner now reads it.
pub(crate) async fn computer_set_update_policy(
    context: &ComputersEnv<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    computer: Id,
    policy: ComputerUpdatePolicy,
) -> Result<Outcome, ApiError> {
    if let Some(outcome) =
        replay_owned_computer(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    let current = owned_local_computer(context, account, computer)?;
    let mut updated = current.clone();
    updated.update_policy = Some(policy);
    let result = serde_json::to_value(viewed_computer(
        &updated,
        context.computers.runtime,
        context.computers.links,
        context.computers.ssh,
        context.computers.worker.map(AsRef::as_ref),
        context.computers.compute_meter,
    ))
    .map_err(json_error)?;
    // The payload carries the policy alone, so the event takes version 3: a
    // reader that predates the setting refuses it instead of silently keeping
    // the machine on its old policy.
    let draft = EventDraft::new(
        EventKind::ComputerUpdated,
        Author::User(account.id),
        json!({
            "computer": computer,
            "sharing": current.sharing,
            "update_policy": policy,
        }),
    )
    .at_version(3);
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

/// Starts updating one of the caller's Local Computers to the Space's target
/// version.
///
/// The command answers once the update is on its way, not when it finishes:
/// the returned view says the Computer is updating, and a client follows its
/// progress until a terminal stage. Nothing is recorded, so a repeated call
/// is refused while an update is in flight rather than dispatched twice.
pub(crate) async fn computer_apply_update(
    context: &ComputersEnv<'_>,
    account: &Account,
    computer: Id,
) -> Result<Outcome, ApiError> {
    owned_local_computer(context, account, computer)?;
    let view = apply_update(context, computer).await?;
    Outcome::read(view)
}

/// Returns the caller's Local Computer, refusing any other Computer as if it
/// did not exist.
fn owned_local_computer(
    context: &ComputersEnv<'_>,
    account: &Account,
    computer: Id,
) -> Result<ComputerView, ApiError> {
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
    if view.kind != "local" {
        return Err(ApiError::invalid_argument(
            "only a Local Computer updates through the Space",
        ));
    }
    Ok(view)
}

fn update_in_progress() -> ApiError {
    ApiError::invalid_argument("an update is already in progress on this Computer")
}

/// The update the Space hands one Computer's daemon.
struct ResolvedUpdate {
    target_version: String,
    target_build_id: Option<String>,
    expected_sha256: Option<String>,
    desktop_feed_ticket: Option<String>,
}

/// Resolves and dispatches one Computer's update and returns the Computer as
/// its owner reads it now.
///
/// Every refusal names the fact that blocks the update: the Computer is
/// offline or already current, its daemon can only be updated by hand, the
/// Space has no package for the machine's platform, or the package is still
/// being prepared. An update already in flight is refused rather than queued
/// twice.
pub(crate) async fn apply_update(
    context: &ComputersEnv<'_>,
    computer: Id,
) -> Result<ComputerView, ApiError> {
    let recorded = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        state
            .computers
            .get(&computer)
            .cloned()
            .ok_or_else(|| ApiError::not_found("no such Computer"))?
    };
    if recorded.kind != "local" {
        return Err(ApiError::invalid_argument(
            "only a Local Computer updates through the Space",
        ));
    }
    if context
        .computers
        .links
        .tracked_update(computer)
        .is_some_and(|tracked| !tracked.is_settled())
    {
        return Err(update_in_progress());
    }
    let live = viewed_computer(
        &recorded,
        context.computers.runtime,
        context.computers.links,
        context.computers.ssh,
        context.computers.worker.map(AsRef::as_ref),
        context.computers.compute_meter,
    );
    let status = live.update_status.ok_or_else(|| {
        ApiError::unavailable(
            "this Local Computer is offline; open Neha on the machine, keep it connected, then try again",
        )
    })?;
    match status {
        ComputerUpdateStatus::Updating => return Err(update_in_progress()),
        ComputerUpdateStatus::UpToDate => {
            return Err(ApiError::invalid_argument(
                "this Computer already runs the Space's version",
            ));
        }
        ComputerUpdateStatus::SpaceOutdated => {
            return Err(ApiError::invalid_argument(
                "this Computer runs a newer Neha than this Space; update this Space instead",
            ));
        }
        ComputerUpdateStatus::UpdateAvailable | ComputerUpdateStatus::UpdateRequired => {}
    }
    let target_triple = context
        .computers
        .links
        .link(computer)
        .and_then(|channel| channel.target_triple().map(str::to_owned))
        .or_else(|| {
            context
                .computers
                .links
                .maintenance_link(computer)
                .and_then(|channel| channel.target_triple().map(str::to_owned))
        })
        .filter(|triple| !triple.trim().is_empty());
    // The Desktop download ticket is bound to this exact request, so mint the
    // id before resolving either kind of release and reuse it in the frame.
    let request_id = format!("{:032x}", rand::random::<u128>());
    let resolved = match live.update_capability.clone() {
        Some(ComputerUpdateCapability::OneClick) => {
            let distributor = context.computers.updates.ok_or_else(|| {
                ApiError::invalid_argument("this Space has no update distribution source")
            })?;
            let triple = target_triple.ok_or_else(|| {
                ApiError::invalid_argument(
                    "the Computer did not report its platform, so the Space cannot pick a package for it",
                )
            })?;
            let release = distributor
                .resolve_cli(&triple)
                .await
                .map_err(update_source_refusal)?;
            ResolvedUpdate {
                target_version: release.envelope.manifest.version.clone(),
                target_build_id: Some(release.envelope.manifest.build_id.clone()),
                expected_sha256: Some(release.sha256.clone()),
                desktop_feed_ticket: None,
            }
        }
        Some(ComputerUpdateCapability::DesktopApp) => {
            let distributor = context.computers.updates.ok_or_else(|| {
                ApiError::invalid_argument("this Space has no update distribution source")
            })?;
            let release = distributor
                .resolve_desktop(&request_id, target_triple.as_deref())
                .await
                .map_err(update_source_refusal)?;
            ResolvedUpdate {
                target_version: release.envelope.manifest.version.clone(),
                target_build_id: Some(release.envelope.manifest.build_id.clone()),
                // Never send an unbound Desktop package: the digest pins the
                // exact artifact named by the request-bound download ticket.
                expected_sha256: Some(release.sha256.clone()),
                desktop_feed_ticket: Some(release.ticket.clone()),
            }
        }
        Some(ComputerUpdateCapability::ManualOnly { reason }) => {
            return Err(ApiError::invalid_argument(manual_only_reason(reason)));
        }
        None => {
            return Err(ApiError::unavailable(
                "this Local Computer is offline; open Neha on the machine, keep it connected, then try again",
            ));
        }
    };
    let ResolvedUpdate {
        target_version,
        target_build_id,
        expected_sha256,
        desktop_feed_ticket,
    } = resolved;
    context.computers.links
        .apply_update(
            computer,
            UpdateRequest {
                request_id,
                target_version,
                target_build_id,
                expected_sha256,
                desktop_feed_ticket,
            },
        )
        .map_err(|refusal| match refusal {
            crate::computer_link::UpdateDispatchRefusal::Offline => ApiError::unavailable(
                "this Local Computer is offline; open Neha on the machine, keep it connected, then try again",
            ),
            crate::computer_link::UpdateDispatchRefusal::DaemonTooOld => ApiError::invalid_argument(
                "this Computer's Neha is too old to receive an update from the Space; update it by hand, then reconnect it",
            ),
            crate::computer_link::UpdateDispatchRefusal::NotAnUpdate => {
                ApiError::internal("the update frame was not an update")
            }
            crate::computer_link::UpdateDispatchRefusal::InFlight => update_in_progress(),
        })?;
    Ok(viewed_computer(
        &recorded,
        context.computers.runtime,
        context.computers.links,
        context.computers.ssh,
        context.computers.worker.map(AsRef::as_ref),
        context.computers.compute_meter,
    ))
}

/// Words the reason a Computer can only be updated by hand.
pub(crate) fn manual_only_reason(reason: UpdateUnavailableReason) -> String {
    match reason {
        UpdateUnavailableReason::PackageManager => {
            "this Computer's Neha was installed by a package manager; update it with that package manager, then reconnect it"
        }
        UpdateUnavailableReason::ReadOnlyBinary => {
            "this Computer's Neha sits in a folder its daemon cannot write; update it by hand, then reconnect it"
        }
        UpdateUnavailableReason::DevBuild => {
            "this Computer runs a development build; replace it by hand, then reconnect it"
        }
        UpdateUnavailableReason::UnsupportedPlatform => {
            "this Computer's platform has no self-update path; update it by hand, then reconnect it"
        }
        UpdateUnavailableReason::LegacyDaemon => {
            "this Computer's Neha is too old to receive an update from the Space; update it by hand, then reconnect it"
        }
    }
    .to_owned()
}

/// Words a distributor refusal for the owner without leaking its internals.
fn update_source_refusal(error: crate::computer_updates::UpdateError) -> ApiError {
    use crate::computer_updates::UpdateError;
    match error {
        UpdateError::NoArtifact { target, .. } => ApiError::invalid_argument(format!(
            "this Space has no update package for this Computer's platform ({target})"
        )),
        UpdateError::Preparing => ApiError::unavailable(
            "the Space is still preparing this Computer's update package; try again shortly",
        ),
        UpdateError::NoSource => {
            ApiError::invalid_argument("this Space has no update distribution source")
        }
        UpdateError::Source(_) | UpdateError::Upstream(_) => ApiError::unavailable(
            "the Space could not read its update release; check the Space's update source configuration",
        ),
    }
}

/// The facts about one Local Computer the Auto scheduler reads besides its
/// live view.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct AutoUpdateFacts {
    /// Whether the Space's distributor can serve a package for the machine.
    pub source_available: bool,
    /// Whether any active Run currently touches this Computer.
    pub active_run: bool,
    /// Whether this Computer's last update to the same target failed.
    pub failed_before: bool,
}

/// What the Auto scheduler decided about one Local Computer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AutoUpdateDecision {
    /// Apply the update now.
    Apply,
    /// The Computer needs no update or may not have one unasked; nothing to
    /// do.
    NotEligible,
    /// The Computer may be updated but a Run is still active; look again
    /// later.
    WaitingForIdle,
}

/// Decides whether the Space may update a Local Computer without asking.
///
/// Every condition of the owner's standing choice must hold at once: the
/// machine is a Local Computer set to Auto, it trails the Space, its daemon
/// can replace itself, the Space can serve its platform, nothing failed on
/// this target before, and no active Run touches this Computer. A machine
/// that is updating, current, ahead of the Space, or offline needs nothing.
pub(crate) fn auto_update_decision(
    view: &ComputerView,
    facts: &AutoUpdateFacts,
) -> AutoUpdateDecision {
    if view.kind != "local" || view.update_policy != Some(ComputerUpdatePolicy::Auto) {
        return AutoUpdateDecision::NotEligible;
    }
    let updateable = matches!(
        view.update_status,
        Some(ComputerUpdateStatus::UpdateAvailable | ComputerUpdateStatus::UpdateRequired)
    );
    if !updateable {
        return AutoUpdateDecision::NotEligible;
    }
    if view.update_capability != Some(ComputerUpdateCapability::OneClick) {
        return AutoUpdateDecision::NotEligible;
    }
    if !facts.source_available || facts.failed_before {
        return AutoUpdateDecision::NotEligible;
    }
    if facts.active_run {
        return AutoUpdateDecision::WaitingForIdle;
    }
    AutoUpdateDecision::Apply
}

/// What became of a dispatched update, for a caller following it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum UpdateOutcome {
    /// The Computer reconnected on the target version, or said so.
    Succeeded,
    /// The new executable failed and the previous one came back.
    RolledBack(Option<String>),
    /// The update stopped before replacing the executable.
    Failed(Option<String>),
    /// The Desktop shell owns completion; the Space does not guess an outcome.
    HandedOff(Option<String>),
}

/// Reads the outcome of a dispatched update, when it has one.
///
/// A success leaves no trace behind once the replacement channel greets at
/// the target version, so an online and current Computer counts as one.
pub(crate) fn update_outcome(links: &ComputerLinks, computer: Id) -> Option<UpdateOutcome> {
    use neha::computer::UpdateStage;
    if let Some(tracked) = links.tracked_update(computer)
        && tracked.is_settled()
    {
        if tracked.handed_off {
            return Some(UpdateOutcome::HandedOff(tracked.progress.message));
        }
        return match tracked.progress.stage {
            UpdateStage::Succeeded => Some(UpdateOutcome::Succeeded),
            UpdateStage::RolledBack => Some(UpdateOutcome::RolledBack(tracked.progress.message)),
            UpdateStage::Failed => Some(UpdateOutcome::Failed(tracked.progress.message)),
            _ => None,
        };
    }
    (links.update_info(computer).map(|info| info.status) == Some(ComputerUpdateStatus::UpToDate))
        .then_some(UpdateOutcome::Succeeded)
}

/// Follows a dispatched update for at most [`BOT_UPDATE_WATCH`], then reports
/// honestly whether it finished or is still running.
pub(crate) async fn watch_update(links: &ComputerLinks, computer: Id) -> Option<UpdateOutcome> {
    let deadline = tokio::time::Instant::now() + BOT_UPDATE_WATCH;
    loop {
        if let Some(outcome) = update_outcome(links, computer) {
            return Some(outcome);
        }
        if tokio::time::Instant::now() >= deadline {
            return None;
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn local_computer(policy: Option<ComputerUpdatePolicy>) -> ComputerView {
        let mut view = neha_record::entities::recorded_computer(
            Id::new(),
            Id::new(),
            "local".to_owned(),
            String::new(),
            "Laptop".to_owned(),
            neha::record::ComputerSharing::Shared,
            true,
            None,
            None,
            None,
        )
        .unwrap();
        view.update_policy = policy;
        view
    }

    fn eligible_facts() -> AutoUpdateFacts {
        AutoUpdateFacts {
            source_available: true,
            active_run: false,
            failed_before: false,
        }
    }

    #[test]
    fn a_remote_install_desktop_reporting_failure_settles_as_failed() {
        use neha::computer::{ComputerUpdateCapability, ComputerUpdateProgress, UpdateStage};

        let links = crate::computer_link::ComputerLinks::new();
        let computer = Id::new();
        let (frames, _outgoing) = tokio::sync::mpsc::channel(8);
        let _link = links.connect_with_hello(
            computer,
            frames,
            crate::computer_link::AccessCapabilities::SUPPORTED,
            None,
            None,
            crate::computer_link::ScreenDeclaration::default(),
            neha_computer::channel::CHANNEL_VERSION,
            None,
            crate::computer_link::HelloMetadata {
                app_version: Some("2026.11.1".to_owned()),
                target_triple: Some(env!("NEHA_TARGET_TRIPLE").to_owned()),
                update_capability: Some(ComputerUpdateCapability::DesktopApp),
                capabilities: vec![neha::computer::DESKTOP_REMOTE_INSTALL_CAPABILITY.to_owned()],
                ..crate::computer_link::HelloMetadata::default()
            },
        );
        links
            .apply_update(
                computer,
                UpdateRequest {
                    request_id: "remote-fail".to_owned(),
                    target_version: "2027.1.1".to_owned(),
                    target_build_id: None,
                    expected_sha256: None,
                    desktop_feed_ticket: None,
                },
            )
            .expect("the Desktop link accepts the update");
        let tracked = links
            .tracked_update(computer)
            .expect("the update is tracked");
        assert!(tracked.remote_install && !tracked.handed_off);

        links.report_update_progress(
            computer,
            "remote-fail",
            ComputerUpdateProgress {
                stage: UpdateStage::Failed,
                progress_pct: None,
                message: Some(
                    "installation directory requires administrator permission".to_owned(),
                ),
            },
        );
        let tracked = links
            .tracked_update(computer)
            .expect("the update is tracked");
        assert!(
            !tracked.handed_off,
            "a remote-install Desktop shell is never handed off on failure"
        );
        assert!(tracked.is_settled());
        assert_eq!(
            update_outcome(&links, computer),
            Some(UpdateOutcome::Failed(Some(
                "installation directory requires administrator permission".to_owned()
            )))
        );
    }

    #[test]
    fn auto_updates_only_an_idle_owned_machine_set_to_auto_that_can_update_itself() {
        let mut view = local_computer(Some(ComputerUpdatePolicy::Auto));
        view.online = true;
        view.update_status = Some(ComputerUpdateStatus::UpdateAvailable);
        view.update_capability = Some(ComputerUpdateCapability::OneClick);
        assert_eq!(
            auto_update_decision(&view, &eligible_facts()),
            AutoUpdateDecision::Apply
        );
        view.update_status = Some(ComputerUpdateStatus::UpdateRequired);
        assert_eq!(
            auto_update_decision(&view, &eligible_facts()),
            AutoUpdateDecision::Apply,
            "a machine blocked on an update is still updated unasked"
        );

        // The owner's choice is the first gate.
        let mut ask = local_computer(Some(ComputerUpdatePolicy::Ask));
        ask.update_status = Some(ComputerUpdateStatus::UpdateAvailable);
        ask.update_capability = Some(ComputerUpdateCapability::OneClick);
        assert_eq!(
            auto_update_decision(&ask, &eligible_facts()),
            AutoUpdateDecision::NotEligible
        );
        assert_eq!(
            auto_update_decision(&local_computer(None), &eligible_facts()),
            AutoUpdateDecision::NotEligible,
            "a record written before the policy existed asks"
        );

        // Nothing to do for a machine that is current, ahead, updating, or
        // offline, or for one that cannot replace itself.
        for status in [
            ComputerUpdateStatus::UpToDate,
            ComputerUpdateStatus::SpaceOutdated,
            ComputerUpdateStatus::Updating,
        ] {
            view.update_status = Some(status);
            assert_eq!(
                auto_update_decision(&view, &eligible_facts()),
                AutoUpdateDecision::NotEligible,
                "{status:?}"
            );
        }
        view.update_status = Some(ComputerUpdateStatus::UpdateAvailable);
        view.update_status = None;
        assert_eq!(
            auto_update_decision(&view, &eligible_facts()),
            AutoUpdateDecision::NotEligible
        );
        view.update_status = Some(ComputerUpdateStatus::UpdateAvailable);
        view.update_capability = Some(ComputerUpdateCapability::ManualOnly {
            reason: UpdateUnavailableReason::PackageManager,
        });
        assert_eq!(
            auto_update_decision(&view, &eligible_facts()),
            AutoUpdateDecision::NotEligible
        );
        view.update_capability = Some(ComputerUpdateCapability::DesktopApp);
        assert_eq!(
            auto_update_decision(&view, &eligible_facts()),
            AutoUpdateDecision::NotEligible,
            "a Desktop-managed machine updates through its shell, only on request"
        );
    }

    #[test]
    fn auto_updates_wait_for_idle_and_never_retry_a_failed_target() {
        let mut view = local_computer(Some(ComputerUpdatePolicy::Auto));
        view.online = true;
        view.update_status = Some(ComputerUpdateStatus::UpdateAvailable);
        view.update_capability = Some(ComputerUpdateCapability::OneClick);

        let mut facts = eligible_facts();
        facts.active_run = true;
        assert_eq!(
            auto_update_decision(&view, &facts),
            AutoUpdateDecision::WaitingForIdle
        );

        facts = eligible_facts();
        facts.failed_before = true;
        assert_eq!(
            auto_update_decision(&view, &facts),
            AutoUpdateDecision::NotEligible,
            "one failure on a target hands the machine back to its owner"
        );

        facts = eligible_facts();
        facts.source_available = false;
        assert_eq!(
            auto_update_decision(&view, &facts),
            AutoUpdateDecision::NotEligible,
            "no package for the platform means nothing to install"
        );
    }
}
