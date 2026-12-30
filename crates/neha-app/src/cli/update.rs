//! `neha update`: check for, or apply, a Neha release through a paired Space.
//!
//! The command shares the daemon's self-update engine. `--check` reads the
//! manifest and prints what an update would install; nothing is written.
//! Without it the command downloads, verifies, and installs the release, and
//! the daemon confirms it with its next start. The command never replaces the
//! executable under a running daemon: it cannot see the daemon's active Runs,
//! so it refuses and points at the Space's own update instead.

use anyhow::{Result, bail};
use clap::Args;
use neha::computer::{ComputerUpdateCapability, UpdateStage, UpdateUnavailableReason};
use neha_computer_daemon::daemon::{
    self, CheckReport, Progress, ProgressSink, SpaceSource, TrustPolicy, UpdateEngine, UpdateError,
    UpdateRequest,
};
use neha_space_api::endpoints as space_api;

/// The options `neha update` takes.
#[derive(Args, Debug)]
pub(super) struct Update {
    /// The Space URL or stable key; defaults to the only pairing.
    #[arg(long)]
    space: Option<String>,
    /// Only report what an update would install; change nothing.
    #[arg(long)]
    check: bool,
    /// Trust a Space that distributes its own build, pinned by its manifest
    /// digest. Official and operator releases always need a valid signature.
    #[arg(long)]
    trust_space_builds: bool,
}

/// Runs `neha update`.
pub(super) async fn run(command: Update) -> Result<()> {
    let mut configs = crate::computer::update_pairings(command.space.as_deref())?;
    if configs.len() != 1 {
        bail!("this machine is paired with several Spaces; pass --space to choose one");
    }
    let bridges = crate::computer::start_direct_bridges(&mut configs).await?;
    let outcome = run_with_config(command, &configs[0]).await;
    crate::computer::shutdown_bridges(bridges).await;
    outcome
}

async fn run_with_config(command: Update, config: &daemon::Config) -> Result<()> {
    let computer_home = daemon::config_directory()?;
    let trust = TrustPolicy::from_env()
        .with_trust_space_builds(command.trust_space_builds || config.trust_space_builds);
    let trust_space_builds = trust.trust_space_builds;
    let raw_exe = std::env::current_exe()?;
    let current_exe = std::fs::canonicalize(&raw_exe).unwrap_or(raw_exe);
    let engine = UpdateEngine::with(
        SpaceSource::from_config(config),
        current_exe,
        computer_home.clone(),
        crate::TARGET_TRIPLE.to_owned(),
        trust,
        daemon::Limits::default(),
    )?;
    let report = engine
        .check(space_api::COMPUTER_UPDATE_MANIFEST)
        .await
        .map_err(honest)?;
    if command.check {
        print!("{}", check_text(&report, config.display_space_url()));
        return Ok(());
    }
    if !report.update_needed {
        println!(
            "Neha {} is up to date with {} (build {}); nothing to install.",
            report.current_version, report.target_version, report.target_build_id
        );
        return Ok(());
    }
    match daemon::detect_update_capability_with_trust(trust_space_builds) {
        ComputerUpdateCapability::DesktopApp => bail!(
            "this Computer is managed by the Neha Desktop shell, which installs its updates; use the Desktop's update instead"
        ),
        ComputerUpdateCapability::ManualOnly { reason } => bail!("{}", manual(reason)),
        ComputerUpdateCapability::OneClick => {}
    }
    ensure_no_running_daemon(&computer_home)?;
    let request = UpdateRequest::new(
        format!("cli-{:032x}", rand::random::<u128>()),
        report.target_version.clone(),
        Some(report.target_build_id.clone()),
        space_api::COMPUTER_UPDATE_MANIFEST.to_owned(),
        Some(report.artifact_sha256.clone()),
    )?;
    println!(
        "Installing Neha {} (build {}) for {} from {}...",
        report.target_version,
        report.target_build_id,
        report.artifact_key,
        config.display_space_url()
    );
    let prepared = engine
        .prepare(&request, &Terminal, std::future::pending())
        .await
        .map_err(honest)?;
    // Re-check immediately before swapping the executable so a daemon started
    // while the archive was downloading never has its binary replaced under it.
    ensure_no_running_daemon(&computer_home)?;
    let installed = engine.install(prepared, &request).map_err(honest)?;
    println!(
        "Installed Neha {} (build {}); the previous executable is kept as {} until the update is confirmed.",
        report.target_version,
        report.target_build_id,
        installed.backup_path.display()
    );
    println!(
        "Start the Local Computer daemon for {} to finish the update: it confirms with the Space within 30 seconds, or restores the previous executable.",
        config.display_space_url()
    );
    Ok(())
}

fn ensure_no_running_daemon(computer_home: &std::path::Path) -> Result<()> {
    if daemon::any_daemon_is_serving(computer_home) {
        bail!(
            "a Local Computer daemon is running on this machine and may have a Run in progress; \
             update it from the Space's Computers page, or stop every daemon and run this again"
        );
    }
    Ok(())
}

/// What `--check` reports, one fact per line.
fn check_text(report: &CheckReport, space_url: &str) -> String {
    let mut text = format!("Space: {space_url}\n");
    text.push_str(&format!("Current version: {}\n", report.current_version));
    if let Some(build) = &report.current_build_id {
        text.push_str(&format!("Current build: {build}\n"));
    }
    text.push_str(&format!("Available version: {}\n", report.target_version));
    text.push_str(&format!("Available build: {}\n", report.target_build_id));
    text.push_str(&format!("Source: {}\n", source_kind(report)));
    text.push_str(&format!(
        "Artifact: {} ({} bytes)\n",
        report.artifact_key, report.artifact_size
    ));
    text.push_str(&format!("SHA-256: {}\n", report.artifact_sha256));
    if report.update_needed {
        text.push_str("An update is available; run `neha update` to install it.\n");
    } else {
        text.push_str("This Neha is up to date.\n");
    }
    text
}

fn source_kind(report: &CheckReport) -> &'static str {
    use neha_crypto::release_manifest::UpdateSourceKind;
    match report.source_kind {
        UpdateSourceKind::Official => "official release",
        UpdateSourceKind::Operator => "operator-managed release",
        UpdateSourceKind::TrustedSpaceBuild => "the Space's own build",
    }
}

/// The sentence a `ManualOnly` capability reports for `reason`.
fn manual(reason: UpdateUnavailableReason) -> String {
    let why = match reason {
        UpdateUnavailableReason::PackageManager => {
            "Neha was installed by a package manager, which must update it"
        }
        UpdateUnavailableReason::ReadOnlyBinary => {
            "the directory holding the Neha executable is not writable"
        }
        UpdateUnavailableReason::DevBuild => {
            "this is a development build, which its owner replaces"
        }
        UpdateUnavailableReason::UnsupportedPlatform => "this platform has no self-update path",
        UpdateUnavailableReason::LegacyDaemon => {
            "this daemon is too old to receive a remote update"
        }
    };
    format!("this Computer cannot update itself: {why}")
}

/// Wraps an engine failure as the command's error; its message never carries
/// a URL, a token, or a ticket.
fn honest(error: UpdateError) -> anyhow::Error {
    anyhow::Error::new(error)
}

/// Reports progress as one line per stage on standard error.
struct Terminal;

impl ProgressSink for Terminal {
    fn progress(&self, progress: Progress) {
        let percent = progress
            .progress_pct
            .map(|pct| format!(" {pct}%"))
            .unwrap_or_default();
        if let Some(message) = progress.message {
            eprintln!("{}: {message}", stage_word(progress.stage));
        } else {
            eprintln!("{}{percent}", stage_word(progress.stage));
        }
    }
}

fn stage_word(stage: UpdateStage) -> &'static str {
    match stage {
        UpdateStage::Queued => "Queued",
        UpdateStage::WaitingForIdle => "Waiting for the current work to finish",
        UpdateStage::Downloading => "Downloading",
        UpdateStage::Verifying => "Verifying",
        UpdateStage::Installing => "Installing",
        UpdateStage::Restarting => "Restarting",
        UpdateStage::Succeeded => "Succeeded",
        UpdateStage::RolledBack => "Rolled back",
        UpdateStage::Failed => "Failed",
    }
}

#[cfg(test)]
mod tests {
    use clap::Parser;

    use super::{check_text, manual, source_kind};
    use crate::cli::Cli;
    use neha::computer::UpdateUnavailableReason;
    use neha_computer_daemon::daemon::CheckReport;
    use neha_crypto::release_manifest::UpdateSourceKind;

    fn report(source_kind: UpdateSourceKind, update_needed: bool) -> CheckReport {
        CheckReport {
            current_version: "2026.12.1".to_owned(),
            current_build_id: Some("abc123".to_owned()),
            target_version: "2027.1.1".to_owned(),
            target_build_id: "def456".to_owned(),
            source_kind,
            artifact_key: "x86_64-unknown-linux-gnu/cli".to_owned(),
            artifact_sha256: "ab".repeat(32),
            artifact_size: 31_457_280,
            update_needed,
        }
    }

    #[test]
    fn update_parses_its_flags() {
        let cli = Cli::try_parse_from(["neha", "update", "--check"]).unwrap();
        let crate::cli::Top::Update(update) = cli.command else {
            panic!("`neha update` parses");
        };
        assert!(update.check);
        assert!(!update.trust_space_builds);
        assert_eq!(update.space, None);

        let cli = Cli::try_parse_from([
            "neha",
            "update",
            "--space",
            "https://space.example",
            "--trust-space-builds",
        ])
        .unwrap();
        let crate::cli::Top::Update(update) = cli.command else {
            panic!("`neha update` parses");
        };
        assert_eq!(update.space.as_deref(), Some("https://space.example"));
        assert!(update.trust_space_builds);
        assert!(!update.check);
    }

    #[test]
    fn check_output_names_every_fact_and_the_next_step() {
        let text = check_text(
            &report(UpdateSourceKind::Official, true),
            "https://space.example",
        );
        for expected in [
            "Space: https://space.example",
            "Current version: 2026.12.1",
            "Current build: abc123",
            "Available version: 2027.1.1",
            "Available build: def456",
            "Source: official release",
            "Artifact: x86_64-unknown-linux-gnu/cli (31457280 bytes)",
            "SHA-256: abababab",
            "An update is available; run `neha update` to install it.",
        ] {
            assert!(
                text.contains(expected),
                "{expected:?} missing from:\n{text}"
            );
        }
        let text = check_text(
            &report(UpdateSourceKind::TrustedSpaceBuild, false),
            "http://127.0.0.1:7337",
        );
        assert!(text.contains("Source: the Space's own build"), "{text}");
        assert!(text.contains("This Neha is up to date."), "{text}");
        assert_eq!(
            source_kind(&report(UpdateSourceKind::Operator, true)),
            "operator-managed release"
        );
    }

    #[test]
    fn every_manual_reason_is_a_sentence() {
        assert_eq!(
            manual(UpdateUnavailableReason::DevBuild),
            "this Computer cannot update itself: this is a development build, which its owner replaces"
        );
        assert!(
            manual(UpdateUnavailableReason::PackageManager)
                .starts_with("this Computer cannot update itself: ")
        );
    }

    #[test]
    fn running_daemon_guard_refuses_install_when_a_daemon_lock_is_held() {
        let home = tempfile::tempdir().unwrap();
        super::ensure_no_running_daemon(home.path()).unwrap();
        let lock =
            neha_computer_daemon::daemon::DaemonLock::acquire(home.path(), "https://space.example")
                .expect("acquires daemon lock");
        let error = super::ensure_no_running_daemon(home.path())
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("Local Computer daemon is running"),
            "{error}"
        );
        drop(lock);
        super::ensure_no_running_daemon(home.path()).unwrap();
    }
}
