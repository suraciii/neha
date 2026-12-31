//! Deployment Space lifecycle and selection commands.

use std::io::{BufRead, IsTerminal as _, Write};
use std::path::{Path, PathBuf};

use crate::host::{self, HostCredential};
use anyhow::{Context as _, Result, bail, ensure};
use clap::Subcommand;
use neha::id::Id;
use neha::surface::{CommandCall, SpaceLimitPatch, SpaceLimitsUpdate};
use neha_host::{SpaceStatus, SpaceView};
use neha_space::transfer::{SpaceExportMeta, export_sqlite_snapshot};
use neha_space_api::responses::{
    ComputerCapability, PreferenceListResult, SpaceInfoResult, SpaceLimitEntry,
    SpaceLimitsUpdateResult, SpaceLimitsView, SpaceQuotasUpdateResult, SpaceReviewModelSetResult,
    SpaceSettings, SpaceUpdateResult,
};

use crate::client::{self, Credential};

#[derive(Subcommand)]
pub(super) enum SpaceCommand {
    /// List the Deployment's Spaces and mark the selected one.
    List {
        /// Print the Space list as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Create a Space and make its owner Membership.
    Create {
        /// The name people read.
        name: String,
        /// The address prefix; leave it out to let the deployment choose.
        #[arg(long)]
        address: Option<String>,
        /// An optional Operator-configured custom HTTPS hostname for this Space.
        #[arg(long, value_name = "HOST")]
        domain: Option<String>,
    },
    /// Select a saved Space, or open one from the Deployment directory.
    Use {
        /// The address, identifier, URL, or name from `neha space list`.
        space: String,
    },
    /// Rename a Space; its address stays.
    Rename {
        /// The address, identifier, or name from `neha space list`.
        space: String,
        /// The new name.
        name: String,
    },
    /// Leave a Space you joined; the Space Owner cannot leave.
    Leave {
        /// The address or identifier from `neha space list`.
        space: String,
        /// Leave without asking for confirmation.
        #[arg(long)]
        yes: bool,
    },
    /// Delete a Space you own; its address stays permanently reserved.
    Delete {
        /// The address or identifier from `neha space list`.
        space: String,
        /// The exact Space name; a terminal prompts when this is omitted.
        #[arg(long)]
        name: Option<String>,
    },
    /// Show the selected Space's name, origin, and Computer support.
    Info {
        /// Print the answer as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Make an invitation link (or direct email invite) for the selected Space; a link appears once.
    #[command(hide = true)]
    Invite {
        /// Land the new Member on this Board, which you manage;
        /// `neha board list` prints identifiers.
        #[arg(long, value_name = "ID", conflicts_with_all = ["group", "bot", "to"])]
        board: Option<Id>,
        /// Land the new Member on this Group, which you manage.
        #[arg(long, value_name = "ID", conflicts_with_all = ["bot", "to"])]
        group: Option<Id>,
        /// Land the new Member on this Bot, which you own.
        #[arg(long, value_name = "ID", conflicts_with = "to")]
        bot: Option<Id>,
        /// A short label naming who the invitation is for, shown by
        /// `neha invitation list`.
        #[arg(long, visible_alias = "for")]
        label: Option<String>,
        /// Send a one-Account invitation to this email address (Hosted deployments only).
        #[arg(long, value_name = "EMAIL", conflicts_with_all = ["board", "group", "bot", "max_uses"])]
        to: Option<String>,
        /// Maximum Accounts this link may admit (`0` for unlimited, up to 10000).
        /// A direct invitation admits one Account, so it takes no `--max-uses`.
        #[arg(long, default_value_t = 1, conflicts_with = "to")]
        max_uses: u32,
        /// Print the invitation metadata as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Export the Space's data and Files to a portable `.tar.gz` archive.
    ///
    /// By default, downloads a live export from the selected Space over HTTP.
    /// Pass `--offline` (or `--data <ROOT>`) to export a stopped Local Space
    /// directly from disk.
    Export {
        /// Where to write the `.tar.gz` archive.
        #[arg(long, value_name = "PATH")]
        to: PathBuf,
        /// Export a stopped Local Space directly from disk instead of calling
        /// the running Space's `/api/space/export` endpoint.
        #[arg(long)]
        offline: bool,
        /// The Space id when an offline Local deployment holds more than one Space.
        #[arg(long, value_name = "ID")]
        space: Option<Id>,
        /// The Local deployment's data root for offline export (defaults to NEHA_HOME when `--offline` is set).
        #[arg(long, value_name = "ROOT")]
        data: Option<PathBuf>,
    },
    /// Show the Space's policy: personal Models, paused Automations, and
    /// the review Model.
    Settings {
        #[command(subcommand)]
        command: Option<SpaceSettingsCommand>,
    },
    /// Show the Space's Hosted Computer limits.
    Quotas {
        #[command(subcommand)]
        command: Option<SpaceQuotasCommand>,
    },
    /// Show the Space's concurrency limits, or change them.
    Limits {
        #[command(subcommand)]
        command: Option<SpaceLimitsCommand>,
        /// Print the answer as JSON.
        #[arg(long, global = true)]
        json: bool,
    },
    /// Show the Model the Space's Auto review calls.
    ReviewModel {
        #[command(subcommand)]
        command: Option<SpaceReviewModelCommand>,
    },
}

/// Changes the Space's policy; only the Space Owner or an Admin may.
#[derive(Subcommand)]
pub(super) enum SpaceSettingsCommand {
    /// Change the Space's policy. Each flag left out keeps its value.
    #[command(group(
        clap::ArgGroup::new("space_settings_change")
            .args(["allow_personal_providers", "pause_automations"])
            .required(true)
            .multiple(true)
    ))]
    Set {
        /// Let Members connect their own Personal Providers.
        #[arg(long, value_name = "true|false")]
        allow_personal_providers: Option<bool>,
        /// Pause every Automation in the Space, or let them run again.
        #[arg(long, value_name = "true|false")]
        pause_automations: Option<bool>,
    },
}

/// Changes the Space's Hosted Computer limits; only the Space Owner or an
/// Admin may.
#[derive(Subcommand)]
pub(super) enum SpaceQuotasCommand {
    /// Change how many Hosted Computers one User and the whole Space hold.
    Set {
        /// How many Hosted Computers one User may hold.
        #[arg(
            long,
            value_name = "N",
            value_parser = clap::value_parser!(u32).range(1..)
        )]
        per_user: u32,
        /// How many Hosted Computers the whole Space may hold.
        #[arg(
            long,
            value_name = "N",
            value_parser = clap::value_parser!(u32).range(1..)
        )]
        per_space: u32,
    },
}

/// Changes the Space's concurrency limits; only the Space Owner or an Admin
/// may.
#[derive(Subcommand)]
pub(super) enum SpaceLimitsCommand {
    /// Change one or more Space concurrency limits; `default` clears the
    /// Space override and inherits the configured baseline.
    #[command(group(
        clap::ArgGroup::new("space_limits_change")
            .args([
                "max_concurrent_runs",
                "max_concurrent_subagents",
                "automations_concurrent"
            ])
            .required(true)
            .multiple(true)
    ))]
    Set {
        /// Per-Bot Main-lane concurrent Runs: 1-64, or `default`.
        #[arg(long, value_name = "N|default", value_parser = parse_space_limit_patch)]
        max_concurrent_runs: Option<SpaceLimitPatch>,
        /// Per-Bot concurrent Subagents: 1-64, or `default`.
        #[arg(long, value_name = "N|default", value_parser = parse_space_limit_patch)]
        max_concurrent_subagents: Option<SpaceLimitPatch>,
        /// Space-wide concurrent Automations: 1-100, or `default`.
        #[arg(long, value_name = "N|default", value_parser = parse_space_limit_patch)]
        automations_concurrent: Option<SpaceLimitPatch>,
    },
}

fn parse_space_limit_patch(text: &str) -> Result<SpaceLimitPatch, String> {
    if text == "default" {
        return Ok(SpaceLimitPatch::Reset);
    }
    let value = text
        .parse::<u32>()
        .map_err(|_| format!("expected a positive integer or `default`, got {text:?}"))?;
    if value == 0 {
        return Err("expected an integer of at least 1 or `default`".to_owned());
    }
    Ok(SpaceLimitPatch::Set(value))
}

/// Changes the Model the Space's Auto review calls; only the Space Owner or
/// an Admin may.
#[derive(Subcommand)]
pub(super) enum SpaceReviewModelCommand {
    /// Choose a Space or deployment Model; `neha model list` prints them.
    Set {
        /// The Model identifier.
        #[arg(value_name = "MODEL_ID")]
        model: Id,
    },
    /// Follow the automatic choice again.
    Clear,
}

pub(super) async fn run(command: SpaceCommand) -> Result<()> {
    match command {
        SpaceCommand::List { json } => list(json).await,
        SpaceCommand::Create {
            name,
            address,
            domain,
        } => create(&name, address.as_deref(), domain.as_deref()).await,
        SpaceCommand::Use { space } => open(&space).await,
        SpaceCommand::Rename { space, name } => rename(&space, &name).await,
        SpaceCommand::Leave { space, yes } => leave(&space, yes).await,
        SpaceCommand::Delete { space, name } => delete(&space, name.as_deref()).await,
        SpaceCommand::Info { json } => info(json).await,
        SpaceCommand::Invite {
            board,
            group,
            bot,
            label,
            to,
            max_uses,
            json,
        } => {
            super::account::create_space_invitation_cmd(
                label.as_deref(),
                to.as_deref(),
                board,
                group,
                bot,
                max_uses,
                json,
            )
            .await
        }
        SpaceCommand::Export {
            to,
            offline,
            space,
            data,
        } => {
            if offline || data.is_some() {
                let resolved_data =
                    data.or_else(|| std::env::var_os("NEHA_HOME").map(PathBuf::from));
                export_space(&to, space, resolved_data.as_deref()).await
            } else {
                export_space_online(&to).await
            }
        }
        SpaceCommand::Settings { command } => settings(command).await,
        SpaceCommand::Quotas { command } => quotas(command).await,
        SpaceCommand::Limits { command, json } => limits(command, json).await,
        SpaceCommand::ReviewModel { command } => review_model(command).await,
    }
}

/// Shows the Space's policy, or changes it.
///
/// A change sends only the flags it names. The Space treats each policy as a
/// patch, so two Admins changing different policies never overwrite each
/// other.
async fn settings(command: Option<SpaceSettingsCommand>) -> Result<()> {
    let credential = Credential::load()?;
    let Some(SpaceSettingsCommand::Set {
        allow_personal_providers,
        pause_automations,
    }) = command
    else {
        let space: SpaceSettings =
            client::command_typed(&credential, CommandCall::SpaceSettings).await?;
        let review: PreferenceListResult =
            client::command_typed(&credential, CommandCall::PreferenceList).await?;
        let mut output = std::io::stdout().lock();
        write_space_settings(
            &mut output,
            space.allow_personal_providers,
            space.automations_paused,
        )?;
        return write_review_model(&mut output, &review, "  ");
    };
    let result: SpaceUpdateResult = client::command_typed(
        &credential,
        CommandCall::SpaceUpdate {
            // Retired on the wire; an absent field keeps the recorded true.
            welcome_bot: None,
            automations_paused: pause_automations,
            allow_personal_providers,
        },
    )
    .await?;
    let mut output = std::io::stdout().lock();
    write_space_settings(
        &mut output,
        result.allow_personal_providers,
        result.automations_paused,
    )
}

/// Writes the Space's policy in the CLI's stable human format.
pub(super) fn write_space_settings(
    output: &mut impl Write,
    allow_personal_providers: bool,
    automations_paused: bool,
) -> Result<()> {
    writeln!(output, "Space settings:")?;
    writeln!(
        output,
        "  allow personal models: {}",
        yes_no(allow_personal_providers)
    )?;
    writeln!(
        output,
        "  automations paused: {}",
        yes_no(automations_paused)
    )?;

    Ok(())
}

/// The CLI's word for a boolean policy.
fn yes_no(value: bool) -> &'static str {
    if value { "yes" } else { "no" }
}

/// Shows the Space's Hosted Computer limits, or changes them.
async fn quotas(command: Option<SpaceQuotasCommand>) -> Result<()> {
    let credential = Credential::load()?;
    match command {
        None => {
            let capability: ComputerCapability =
                client::command_typed(&credential, CommandCall::ComputerCapabilities).await?;
            let mut output = std::io::stdout().lock();
            write_space_quotas(&mut output, &capability)
        }
        Some(SpaceQuotasCommand::Set {
            per_user,
            per_space,
        }) => {
            let result: SpaceQuotasUpdateResult = client::command_typed(
                &credential,
                CommandCall::SpaceQuotasUpdate {
                    hosted_computers_per_user: per_user,
                    hosted_computers_per_space: per_space,
                },
            )
            .await?;
            let mut output = std::io::stdout().lock();
            writeln!(output, "Hosted Computer limits saved.")?;
            writeln!(output, "  per User: {}", result.hosted_computers_per_user)?;
            writeln!(output, "  per Space: {}", result.hosted_computers_per_space)?;
            write_desktop_limit_ceilings(
                &mut output,
                result.max_hosted_computers_per_user,
                result.max_hosted_computers_per_space,
            )?;
            Ok(())
        }
    }
}

/// Writes the Hosted Computer limits the caller's capabilities report.
///
/// A Space without a worker runs no Desktop, so its limits read as zero and
/// nothing counts against one; the line says so instead of printing a
/// misleading zero.
pub(super) fn write_space_quotas(
    output: &mut impl Write,
    capability: &ComputerCapability,
) -> Result<()> {
    writeln!(output, "Space quotas:")?;
    if !capability.hosted_computers {
        writeln!(
            output,
            "  Hosted Computers: this Space runs none, so no limit applies"
        )?;
        return Ok(());
    }
    writeln!(
        output,
        "  Hosted Computers per User: {} ({} used)",
        capability.limit, capability.used
    )?;
    writeln!(
        output,
        "  Hosted Computers per Space: {} ({} used)",
        capability.space_limit, capability.space_used
    )?;
    write_desktop_limit_ceilings(
        output,
        capability.max_hosted_computers_per_user,
        capability.max_hosted_computers_per_space,
    )?;

    Ok(())
}

/// Writes the deployment's optional Desktop ceilings without changing the
/// longstanding quota lines when none are configured.
fn write_desktop_limit_ceilings(
    output: &mut impl Write,
    per_user: Option<u32>,
    per_space: Option<u32>,
) -> Result<()> {
    if let Some(max) = per_user {
        writeln!(output, "  Platform limit per User: {max}")?;
    }
    if let Some(max) = per_space {
        writeln!(output, "  Platform limit per Space: {max}")?;
    }
    Ok(())
}

/// Shows the Space's concurrency limits, or changes them.
async fn limits(command: Option<SpaceLimitsCommand>, json: bool) -> Result<()> {
    let credential = Credential::load()?;
    match command {
        None => {
            let space: SpaceSettings =
                client::command_typed(&credential, CommandCall::SpaceSettings).await?;
            let Some(limits) = space.limits else {
                bail!("this Space does not report concurrency limits");
            };
            if json {
                println!("{}", serde_json::to_string_pretty(&limits)?);
                return Ok(());
            }
            let mut output = std::io::stdout().lock();
            write_space_limits(&mut output, &limits)
        }
        Some(SpaceLimitsCommand::Set {
            max_concurrent_runs,
            max_concurrent_subagents,
            automations_concurrent,
        }) => {
            let result: SpaceLimitsUpdateResult = client::command_typed(
                &credential,
                CommandCall::SpaceLimitsUpdate(SpaceLimitsUpdate {
                    max_concurrent_runs_per_bot: max_concurrent_runs.unwrap_or_default(),
                    max_concurrent_subagents: max_concurrent_subagents.unwrap_or_default(),
                    automations_concurrent: automations_concurrent.unwrap_or_default(),
                }),
            )
            .await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&result)?);
                return Ok(());
            }
            let mut output = std::io::stdout().lock();
            writeln!(output, "Concurrency limits saved.")?;
            write_space_limits(&mut output, &result.limits)?;
            if result.active_above_limit {
                writeln!(
                    output,
                    "  Active work above the new limit will finish; the new limit applies to later requests."
                )?;
            }
            Ok(())
        }
    }
}

fn space_limit_source_label(entry: &SpaceLimitEntry) -> &'static str {
    use neha_space_api::responses::SpaceLimitSource;
    match entry.source {
        SpaceLimitSource::Default => "default",
        SpaceLimitSource::Config => "config",
        SpaceLimitSource::Space => "space",
    }
}

/// Writes one concurrency limit line with its bounds and provenance.
fn write_space_limit_entry(
    output: &mut impl Write,
    label: &str,
    entry: &SpaceLimitEntry,
    hard_max: u32,
) -> Result<()> {
    write!(
        output,
        "  {label}: {} (default {}, source {}",
        entry.value,
        entry.default,
        space_limit_source_label(entry)
    )?;
    if entry.ceiling < hard_max {
        write!(output, ", platform limit {}", entry.ceiling)?;
    }
    if entry.clamped {
        write!(output, ", clamped by platform limit")?;
    }
    writeln!(output, ")")?;
    Ok(())
}

/// Writes the Space's concurrency limits and, when present, live occupancy.
pub(super) fn write_space_limits(output: &mut impl Write, limits: &SpaceLimitsView) -> Result<()> {
    writeln!(output, "Concurrency limits:")?;
    write_space_limit_entry(
        output,
        "max concurrent runs per bot",
        &limits.max_concurrent_runs_per_bot,
        neha::config::MAX_CONCURRENT_RUNS_PER_BOT_HARD_MAX,
    )?;
    write_space_limit_entry(
        output,
        "max concurrent subagents",
        &limits.max_concurrent_subagents,
        neha::config::MAX_CONCURRENT_SUBAGENTS_HARD_MAX,
    )?;
    write_space_limit_entry(
        output,
        "max concurrent automations",
        &limits.automations_concurrent,
        neha::config::AUTOMATIONS_CONCURRENT_HARD_MAX,
    )?;
    if let Some(usage) = &limits.usage {
        writeln!(
            output,
            "  active: {} running main, {} queued main; {} running subagents, {} queued subagents; {} active automations",
            usage.running_main,
            usage.queued_main,
            usage.running_subagents,
            usage.queued_subagents,
            usage.active_automations
        )?;
    }
    Ok(())
}

/// Shows the review Model, chooses it, or follows the automatic choice again.
async fn review_model(command: Option<SpaceReviewModelCommand>) -> Result<()> {
    let credential = Credential::load()?;
    match command {
        None => {
            let review: PreferenceListResult =
                client::command_typed(&credential, CommandCall::PreferenceList).await?;
            let mut output = std::io::stdout().lock();
            write_review_model(&mut output, &review, "  ")
        }
        Some(SpaceReviewModelCommand::Set { model }) => {
            set_review_model(&credential, Some(model)).await
        }
        Some(SpaceReviewModelCommand::Clear) => set_review_model(&credential, None).await,
    }
}

/// Chooses the Model the Space's Auto review calls and prints the choice.
///
/// `neha space review-model`
/// share this one write.
pub(super) async fn set_review_model(credential: &Credential, model: Option<Id>) -> Result<()> {
    let result: SpaceReviewModelSetResult =
        client::command_typed(credential, CommandCall::SpaceReviewModelSet { model }).await?;
    match result.model {
        Some(model) => println!("review model: {model}"),
        None => println!("review model: follow automatic"),
    }

    Ok(())
}

/// Writes the review Model the caller's preferences report: what the Space
/// chose, and what Auto review resolves for this caller.
pub(super) fn write_review_model(
    output: &mut impl Write,
    review: &PreferenceListResult,
    indent: &str,
) -> Result<()> {
    match review.review_model_configured {
        Some(model) => writeln!(output, "{indent}review model: {model}")?,
        None => writeln!(output, "{indent}review model: follow automatic")?,
    }
    match &review.review_model_effective {
        Some(effective) => writeln!(
            output,
            "{indent}review model effective: {} ({})",
            crate::cli::escape_text(&effective.name),
            super::preferences::review_source(effective.source)
        )?,
        None => writeln!(output, "{indent}review model effective: none")?,
    }

    Ok(())
}

/// The Local Space an offline export reads.
#[derive(Debug)]
struct LocalSpaceTarget {
    /// The Space home holding `db/neha.sqlite3` and `blobs/`.
    home: PathBuf,
    /// The Space's persistent identity.
    space_id: Id,
    /// The name the Host records, when one is readable.
    name: String,
    /// The address the Host records, when one is readable.
    address: String,
}

/// Streams a live Space export over HTTP to a portable archive.
async fn export_space_online(to: &Path) -> Result<()> {
    let credential = Credential::load()?;
    client::export_space(&credential, to).await?;
    println!("Exported Space to {}.", to.display());
    Ok(())
}

/// Exports one stopped Local Space to a verified archive.
async fn export_space(to: &Path, space: Option<Id>, data: Option<&Path>) -> Result<()> {
    let root = data
        .context("pass --data <path> or set NEHA_HOME to the Local deployment's data directory")?;
    let target = resolve_local_space(root, space).await?;
    ensure_export_stopped(&target)?;
    let meta = SpaceExportMeta {
        space_id: target.space_id,
        name: target.name.clone(),
        address: target.address.clone(),
        schema_version: neha_space::SCHEMA_VERSION,
        host_schema_version: neha_host::HOST_SCHEMA_VERSION,
    };
    let db_path = target.home.join("db").join(neha_space::SPACE_DATABASE_FILE);
    let _summary = export_sqlite_snapshot(&db_path, &target.home.join("blobs"), &meta, to)
        .await
        .map_err(|error| anyhow::anyhow!(error).context("the Space could not be exported"))?;
    println!("Exported Space {} to {}.", target.space_id, to.display());
    Ok(())
}

/// Resolves the Local Space an offline export names.
///
/// A Local deployment root holds `spaces/<id>/` with each Space's own database
/// and blobs; a legacy single-Space root holds `db/neha.sqlite3` directly. A
/// bare single Space selects itself, while several Spaces need `--space`.
async fn resolve_local_space(root: &Path, requested: Option<Id>) -> Result<LocalSpaceTarget> {
    let root = std::fs::canonicalize(root)
        .with_context(|| format!("cannot read the Local deployment root {}", root.display()))?;
    ensure!(root.is_dir(), "{} is not a directory", root.display());
    let database = root.join("db").join(neha_space::SPACE_DATABASE_FILE);
    if database.is_file() {
        let space_id = read_space_scope(&database).await?;
        if let Some(requested) = requested
            && requested != space_id
        {
            bail!(
                "this Local Space is {space_id}, not {requested}; leave --space out for a single-Space root"
            );
        }
        return Ok(LocalSpaceTarget {
            home: root,
            space_id,
            name: String::new(),
            address: String::new(),
        });
    }
    let spaces_root = root.join("spaces");
    ensure!(
        spaces_root.is_dir(),
        "{} is not a Local deployment data root: it has neither `spaces/` nor `db/{}`",
        root.display(),
        neha_space::SPACE_DATABASE_FILE
    );
    let mut candidates: Vec<(Id, PathBuf)> = Vec::new();
    for entry in std::fs::read_dir(&spaces_root)
        .with_context(|| format!("cannot read {}", spaces_root.display()))?
    {
        let entry = entry.context("cannot inspect a Local deployment Space")?;
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        let Ok(id) = name.parse::<Id>() else {
            continue;
        };
        let path = entry.path();
        if !path
            .join("db")
            .join(neha_space::SPACE_DATABASE_FILE)
            .is_file()
        {
            continue;
        }
        candidates.push((id, path));
    }
    candidates.sort_by_key(|(id, _)| *id);
    if candidates.is_empty() {
        bail!("no Space found under {}", spaces_root.display());
    }
    let (space_id, home) = match requested {
        Some(id) => candidates
            .into_iter()
            .find(|(candidate, _)| *candidate == id)
            .with_context(|| format!("this Local deployment holds no Space with id {id}"))?,
        None => match candidates.as_slice() {
            [(id, path)] => (*id, path.clone()),
            many => {
                let ids = many
                    .iter()
                    .map(|(id, _)| id.to_string())
                    .collect::<Vec<_>>()
                    .join(", ");
                bail!(
                    "this Local deployment holds {} Spaces; pass --space <id> to choose one (ids: {ids})",
                    many.len()
                );
            }
        },
    };
    let mut name = String::new();
    let mut address = String::new();
    if let Ok(store) = neha_host::HostStore::open_offline(&root).await
        && let Ok(spaces) = store.all_spaces().await
        && let Some(row) = spaces.into_iter().find(|row| row.id == space_id)
    {
        name = row.name;
        address = row.address;
    }
    Ok(LocalSpaceTarget {
        home,
        space_id,
        name,
        address,
    })
}

/// Reads the persistent `space_scope` marker from one Space database.
async fn read_space_scope(db_path: &Path) -> Result<Id> {
    let scope = neha_record_sql::offline::read_sqlite_space_scope(db_path)
        .await
        .map_err(|error| match error {
            neha_record_sql::offline::SpaceScopeError::Open(error) => anyhow::anyhow!(error)
                .context(format!(
                    "cannot open the Space database {}",
                    db_path.display()
                )),
            neha_record_sql::offline::SpaceScopeError::Query(error) => {
                anyhow::anyhow!(error).context("cannot read the Space identity")
            }
        })?;
    let scope = scope.context(
        "the Space database has no space_scope marker; this is not a complete Local Space",
    )?;
    scope
        .parse::<Id>()
        .context("the Space database's space_scope is not a Space id")
}

/// Refuses to export while a Space serves this home.
///
/// The export itself reads a single SQLite snapshot and is safe beside a
/// running writer, but an offline CLI export should not race a live Space's
/// writes: a running Space is told to stop, or the user exports from the
/// desktop app, whose route takes the same read-only snapshot.
fn ensure_export_stopped(target: &LocalSpaceTarget) -> Result<()> {
    let running = neha_space::home::home_lock_held(&target.home)
        .map_err(|error| anyhow::anyhow!("cannot check whether the Space is running: {error}"))?;
    if running {
        bail!(
            "Space {} is running; stop the Space before running `neha space export --offline`, or run `neha space export --to <path>` without `--offline` to export online",
            target.space_id
        );
    }
    Ok(())
}

/// Shows the selected Space's name, origin, and Computer support.
async fn info(json: bool) -> Result<()> {
    let credential = Credential::load()?;
    let info: SpaceInfoResult = client::command_typed(&credential, CommandCall::SpaceInfo).await?;
    if json {
        println!("{}", serde_json::to_string_pretty(&info)?);
        return Ok(());
    }
    let mut output = std::io::stdout().lock();
    write_space_info(&mut output, &info)
}

/// Writes one Space summary in the CLI's stable human format.
fn write_space_info(output: &mut impl Write, info: &SpaceInfoResult) -> Result<()> {
    let name = info
        .name
        .as_deref()
        .map_or_else(|| "(unnamed Space)".to_owned(), crate::cli::escape_text);
    writeln!(output, "Space: {name}")?;
    writeln!(output, "Origin: {}", crate::cli::escape_text(&info.origin))?;
    writeln!(output, "Computers:")?;
    writeln!(
        output,
        "  Hosted: {}",
        if info.computers.hosted { "yes" } else { "no" }
    )?;
    writeln!(
        output,
        "  Local: {}",
        if info.computers.local { "yes" } else { "no" }
    )?;
    let ssh = &info.computers.ssh;
    write!(
        output,
        "  SSH: {}",
        if ssh.available { "yes" } else { "no" }
    )?;
    let mut notes = Vec::new();
    if ssh.public_hosts_only {
        notes.push("public hosts only".to_owned());
    }
    if let Some(reason) = &ssh.refusal_reason {
        notes.push(crate::cli::escape_text(reason));
    }
    if !notes.is_empty() {
        write!(output, " ({})", notes.join("; "))?;
    }
    writeln!(output)?;
    Ok(())
}

async fn list(json: bool) -> Result<()> {
    let mut credential = HostCredential::load()?;
    let selected = credential.space_id.clone();
    match refresh_spaces(&mut credential).await {
        Ok(_) => {
            credential.save()?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "selected": selected,
                        "spaces": credential.spaces,
                    }))?
                );
            } else {
                print_spaces(&credential.spaces, selected.as_deref());
            }
        }
        Err(error) if credential.spaces.is_empty() => return Err(error),
        Err(error)
            if error
                .downcast_ref::<host::HostRefusal>()
                .is_some_and(host::HostRefusal::is_unauthorized) =>
        {
            return Err(error).context("the saved deployment session is no longer valid; run `neha login --url <root>` again");
        }
        Err(error) => {
            eprintln!("warning: the deployment's Spaces could not be listed: {error:#}");
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "selected": selected,
                        "spaces": credential.spaces,
                    }))?
                );
            } else {
                print_spaces(&credential.spaces, selected.as_deref());
            }
        }
    }
    Ok(())
}

fn print_spaces(spaces: &[host::SavedSpace], selected: Option<&str>) {
    if spaces.is_empty() {
        println!("No Spaces yet. Run `neha space create <name>`.");
        return;
    }
    println!("{:<40} {:<24} NAME", "SPACE", "ADDRESS");
    for space in spaces {
        println!(
            "{} {:<40} {:<24} {}",
            if selected == Some(space.id.as_str()) {
                "*"
            } else {
                " "
            },
            space.id,
            space.address,
            crate::cli::escape_text(&space.name)
        );
    }
}

async fn create(name: &str, address: Option<&str>, domain: Option<&str>) -> Result<()> {
    let mut credential = HostCredential::load()?;
    let space = host::create(&credential, name, address, domain).await?;
    let _ = refresh_spaces(&mut credential).await?;
    credential.save()?;
    if let Some(custom_host) = space.custom_host.as_deref() {
        println!(
            "Created {} at {} (domain: {}).\nOpen it with `neha space use {}`.",
            space.name, space.address, custom_host, space.address
        );
    } else {
        println!(
            "Created {} at {}.\nOpen it with `neha space use {}`.",
            space.name, space.address, space.address
        );
    }
    Ok(())
}

async fn open(target: &str) -> Result<()> {
    let mut credential = HostCredential::load()?;
    if let Some(saved) = credential.space(target).cloned() {
        let selected = host::space_credential(
            &credential,
            saved.id.parse().context("the saved Space id is invalid")?,
            &saved.address,
        )
        .await?;
        if let Some(entry) = credential
            .spaces
            .iter_mut()
            .find(|entry| entry.id == saved.id)
        {
            entry.url = selected.url.clone();
            entry.local_user_id = Some(selected.account.id.to_string());
        }
        credential.select_saved_space(&saved.id)?;
        let selected = credential
            .selected_space()
            .context("the selected Space is missing")?;
        println!("Now using {} ({}).", selected.name, selected.address);
        return Ok(());
    }
    let spaces = refresh_spaces(&mut credential).await?;
    let space = pick_from(&spaces, target)?;
    if space.space.status != SpaceStatus::Active {
        bail!(
            "{} is not active yet; try again in a moment",
            space.space.address
        );
    }
    let selected =
        host::space_credential(&credential, space.space.id, &space.space.address).await?;
    if let Some(saved) = credential
        .spaces
        .iter_mut()
        .find(|saved| saved.id == space.space.id.to_string())
    {
        saved.local_user_id = Some(selected.account.id.to_string());
    }
    credential.space_id = Some(space.space.id.to_string());
    credential.save()?;
    println!("Now using {} ({}).", space.space.name, space.space.address);
    Ok(())
}

async fn refresh_spaces(credential: &mut HostCredential) -> Result<Vec<SpaceView>> {
    let spaces = host::spaces(credential).await?;
    if spaces.iter().all(|space| !space.url.is_empty()) {
        host::populate_known_spaces(credential, &spaces);
        return Ok(spaces);
    }
    let config = host::config(&credential.url).await?;
    host::populate_spaces(credential, &config, &spaces)?;
    Ok(spaces)
}

async fn rename(target: &str, name: &str) -> Result<()> {
    let mut credential = HostCredential::load()?;
    let spaces = refresh_spaces(&mut credential).await?;
    let space = pick_from(&spaces, target)?;
    host::rename(&credential, &space.space.id.to_string(), name).await?;
    if let Some(saved) = credential
        .spaces
        .iter_mut()
        .find(|saved| saved.id == space.space.id.to_string())
    {
        saved.name = name.trim().to_owned();
    }
    credential.save()?;
    println!("Renamed {} to {}.", space.space.address, name.trim());
    Ok(())
}

async fn leave(target: &str, yes: bool) -> Result<()> {
    require_leave_confirmation(yes, std::io::stdin().is_terminal())?;
    let mut credential = HostCredential::load()?;
    let spaces = refresh_spaces(&mut credential).await?;
    let space = pick_from(&spaces, target)?;
    if space.space.owner_account_id == credential.account.id {
        bail!(
            "the Space Owner cannot leave {} ({})",
            crate::cli::escape_text(&space.space.name),
            crate::cli::escape_text(&space.space.address)
        );
    }
    let impact = host::leave_impact(&credential, &space.space.id.to_string())
        .await
        .ok();
    {
        let stdout = std::io::stdout();
        let mut output = stdout.lock();
        match impact {
            Some(impact) => write_departure_impact(&mut output, &impact)?,
            None => writeln!(
                output,
                "Departure impact is unavailable; the affected resource counts are unknown."
            )?,
        }
        if !yes {
            let stdin = std::io::stdin();
            let mut input = stdin.lock();
            confirm_space_leave(
                &space.space.name,
                &space.space.address,
                &mut input,
                &mut output,
            )?;
        }
    }
    let cleanup_pending = host::leave_space(&credential, &space.space.id.to_string()).await?;
    credential
        .spaces
        .retain(|saved| saved.id != space.space.id.to_string());
    if credential.space_id.as_deref() == Some(space.space.id.to_string().as_str()) {
        credential.space_id = None;
    }
    credential.save()?;
    println!(
        "Left {} ({}).",
        crate::cli::escape_text(&space.space.name),
        crate::cli::escape_text(&space.space.address)
    );
    println!("Your access and sessions in that Space have ended; your other Spaces are unchanged.");
    if cleanup_pending {
        println!("Left the Space; resource cleanup will complete in the background.");
        return Ok(());
    }
    println!(
        "Your Bots, Automations, Vault entries, personal MCP credentials, and Computers were cleaned up."
    );
    println!("Groups chose in-Group successors.");
    println!("Shared Pages moved to the Space Owner as read-only; private Pages were deleted.");
    println!("Returning requires a new invitation.");
    Ok(())
}

async fn delete(target: &str, name: Option<&str>) -> Result<()> {
    require_delete_confirmation(name, std::io::stdin().is_terminal())?;
    let mut credential = HostCredential::load()?;
    let spaces = refresh_spaces(&mut credential).await?;
    let space = pick_from(&spaces, target)?;
    if space.space.owner_account_id != credential.account.id {
        bail!(
            "only the Owner can delete {} ({}); this Account is not its Owner",
            crate::cli::escape_text(&space.space.name),
            crate::cli::escape_text(&space.space.address)
        );
    }
    match name {
        Some(name) => confirm_space_name(name, &space.space.name)?,
        None => {
            let stdin = std::io::stdin();
            let mut input = stdin.lock();
            let stdout = std::io::stdout();
            let mut output = stdout.lock();
            confirm_space_delete(
                &space.space.name,
                &space.space.address,
                &mut input,
                &mut output,
            )?;
        }
    }
    host::delete_space(&credential, &space.space.id.to_string(), &space.space.name).await?;
    credential
        .spaces
        .retain(|saved| saved.id != space.space.id.to_string());
    if credential.space_id.as_deref() == Some(space.space.id.to_string().as_str()) {
        credential.space_id = None;
    }
    credential.save()?;
    println!(
        "Deleted {} ({}).",
        crate::cli::escape_text(&space.space.name),
        crate::cli::escape_text(&space.space.address)
    );
    println!("Its Space quota was released.");
    println!("Its data will be permanently removed after 7 days.");
    println!(
        "Its address {} is permanently sealed and cannot be reused.",
        crate::cli::escape_text(&space.space.address)
    );
    Ok(())
}

fn pick_from<'a>(spaces: &'a [SpaceView], target: &str) -> Result<&'a SpaceView> {
    let target = target.trim();
    let trimmed_url = target.trim_end_matches('/');
    if let Some(space) = spaces.iter().find(|space| {
        space.space.id.to_string() == target
            || space.space.address == target
            || space
                .space
                .custom_host
                .as_deref()
                .is_some_and(|host| host.eq_ignore_ascii_case(target))
            || space.url.trim_end_matches('/') == trimmed_url
    }) {
        return Ok(space);
    }
    let named: Vec<_> = spaces
        .iter()
        .filter(|space| space.space.name == target)
        .collect();
    match named.as_slice() {
        [space] => return Ok(space),
        [] => {}
        _ => bail!("more than one Space is named {target}; use its address"),
    }
    let names = spaces
        .iter()
        .map(|space| space.space.address.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    bail!("no Space named {target}; choose one of: {names}")
}

/// Prints only aggregate counts; departure previews never carry resource names.
pub(super) fn write_departure_impact(
    output: &mut impl Write,
    impact: &host::DepartureImpact,
) -> Result<()> {
    writeln!(output, "Departure impact:")?;
    write_departure_count(output, impact.owned_bots, "Owned Bot", "Owned Bots")?;
    write_departure_count(
        output,
        impact.shared_bots,
        "Shared Bot other Members use",
        "Shared Bots other Members use",
    )?;
    write_departure_count(
        output,
        impact.affected_other_automations,
        "Automation other Members created on those Bots affected",
        "Automations other Members created on those Bots affected",
    )?;
    write_departure_count(
        output,
        impact.shared_pages_to_archive,
        "Shared Page to archive as read-only",
        "Shared Pages to archive as read-only",
    )?;
    write_departure_count(
        output,
        impact.private_pages_deleted,
        "Private Page to delete",
        "Private Pages to delete",
    )?;
    write_departure_count(
        output,
        impact.groups_needing_successor,
        "Group needing an in-Group successor",
        "Groups needing an in-Group successor",
    )?;
    write_departure_count(
        output,
        impact.open_tasks_to_cancel.unwrap_or(0),
        "Unfinished Task to cancel",
        "Unfinished Tasks to cancel",
    )
}

fn write_departure_count(
    output: &mut impl Write,
    count: usize,
    singular: &str,
    plural: &str,
) -> Result<()> {
    writeln!(
        output,
        "  {}: {count}",
        if count == 1 { singular } else { plural }
    )?;
    Ok(())
}

/// Prints what leaving removes and accepts only an explicit confirmation.
fn confirm_space_leave(
    name: &str,
    address: &str,
    input: &mut impl BufRead,
    output: &mut impl Write,
) -> Result<()> {
    writeln!(
        output,
        "Leave {} ({})?",
        crate::cli::escape_text(name),
        crate::cli::escape_text(address)
    )?;
    writeln!(
        output,
        "Your access and sessions end immediately. Your Bots, Automations, Vault entries, personal MCP credentials, and Computers are cleaned up; Groups choose successors."
    )?;
    writeln!(
        output,
        "Shared Pages move to the Space Owner as read-only; private Pages are deleted. Returning requires a new invitation."
    )?;
    write!(output, "Type the Space name or yes to confirm: ")?;
    output.flush()?;
    let mut answer = String::new();
    if input.read_line(&mut answer)? == 0 {
        bail!("Space leaving is not confirmed: no answer was entered");
    }
    let answer = answer.strip_suffix('\n').unwrap_or(&answer);
    let answer = answer.strip_suffix('\r').unwrap_or(answer);
    if answer != name && !answer.eq_ignore_ascii_case("yes") {
        bail!("Space leaving is not confirmed: answer yes or type the exact Space name");
    }
    Ok(())
}

/// Prints what deletion removes and asks for the exact Space name.
fn confirm_space_delete(
    name: &str,
    address: &str,
    input: &mut impl BufRead,
    output: &mut impl Write,
) -> Result<()> {
    writeln!(
        output,
        "Delete {} ({})?",
        crate::cli::escape_text(name),
        crate::cli::escape_text(address)
    )?;
    writeln!(
        output,
        "Its quota is released immediately, its data is permanently removed after 7 days, and its address stays sealed."
    )?;
    write!(output, "Type the Space name to confirm: ")?;
    output.flush()?;
    let mut answer = String::new();
    if input.read_line(&mut answer)? == 0 {
        bail!("Space deletion is not confirmed: no Space name was entered");
    }
    let answer = answer.strip_suffix('\n').unwrap_or(&answer);
    let answer = answer.strip_suffix('\r').unwrap_or(answer);
    confirm_space_name(answer, name)
}

/// Refuses a non-interactive `space leave` that omitted `--yes`.
fn require_leave_confirmation(yes: bool, interactive: bool) -> Result<()> {
    if !yes && !interactive {
        bail!(
            "Space leaving is not confirmed: stdin is not a terminal; pass --yes to leave without a prompt"
        );
    }
    Ok(())
}

/// Refuses a non-interactive `space delete` that omitted `--name`.
fn require_delete_confirmation(name: Option<&str>, interactive: bool) -> Result<()> {
    if name.is_none() && !interactive {
        bail!(
            "Space deletion is not confirmed: stdin is not a terminal; pass --name <space-name> to delete without a prompt"
        );
    }
    Ok(())
}

/// Accepts only the Space's exact name as confirmation.
fn confirm_space_name(name: &str, space_name: &str) -> Result<()> {
    if name != space_name {
        bail!(
            "the name {} does not exactly match {}; the Space was not deleted",
            crate::cli::escape_text(name),
            crate::cli::escape_text(space_name)
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use clap::Parser as _;

    use super::{
        SpaceCommand, SpaceLimitsCommand, SpaceQuotasCommand, SpaceReviewModelCommand,
        SpaceSettingsCommand, confirm_space_delete, confirm_space_leave, confirm_space_name,
        write_review_model, write_space_info, write_space_limits, write_space_quotas,
        write_space_settings,
    };
    use crate::cli::{Cli, Top};
    use neha::surface::SpaceLimitPatch;
    use neha_space_api::responses::{
        ComputerCapability, EffectiveReviewModel, PreferenceListResult, ReviewModelSource,
        SpaceInfoComputers, SpaceInfoResult, SpaceInfoSsh, SpaceQuotasUpdateResult,
    };

    /// The name and address the confirmations read.
    const NAME: &str = "Work";
    const ADDRESS: &str = "work";
    /// One Board and one Group identifier an invitation can land on.
    const BOARD: &str = "01890a5d-ac96-774b-bcce-b302099a805d";
    const GROUP: &str = "01890a5d-ac96-774b-bcce-b302099a805e";

    #[test]
    fn space_lifecycle_commands_parse_without_the_retired_aliases() {
        let command = Cli::try_parse_from(["neha", "space", "delete", "work", "--name", "Work"])
            .unwrap()
            .command;
        assert!(matches!(
            command,
            Top::Space {
                command: SpaceCommand::Delete { space, name }
            } if space == "work" && name.as_deref() == Some("Work")
        ));
        for retired in ["members", "member", "accept", "register", "logout"] {
            assert!(
                Cli::try_parse_from(["neha", "space", retired]).is_err(),
                "{retired} is retired"
            );
        }
        let command = Cli::try_parse_from(["neha", "space", "info", "--json"])
            .unwrap()
            .command;
        assert!(matches!(
            command,
            Top::Space {
                command: SpaceCommand::Info { json: true }
            }
        ));
        let command = Cli::try_parse_from(["neha", "space", "info"])
            .unwrap()
            .command;
        assert!(matches!(
            command,
            Top::Space {
                command: SpaceCommand::Info { json: false }
            }
        ));
    }

    #[test]
    fn space_invite_parses_one_landing_and_bounded_uses() {
        let invite = |arguments: &[&str]| {
            let mut argv = vec!["neha", "space", "invite"];
            argv.extend(arguments);
            let command = Cli::try_parse_from(argv).unwrap().command;
            let Top::Space {
                command:
                    SpaceCommand::Invite {
                        board,
                        group,
                        bot,
                        label,
                        to,
                        max_uses,
                        json,
                    },
            } = command
            else {
                panic!("`neha space invite` is the Invite command");
            };
            (board, group, bot, label, to, max_uses, json)
        };
        let board: neha::id::Id = BOARD.parse().unwrap();
        let group: neha::id::Id = GROUP.parse().unwrap();
        // Bare, the link admits one Account and lands on nothing.
        assert_eq!(invite(&[]), (None, None, None, None, None, 1, false));
        assert_eq!(
            invite(&["--board", BOARD]),
            (Some(board), None, None, None, None, 1, false)
        );
        assert_eq!(
            invite(&["--bot", BOARD]),
            (None, None, Some(board), None, None, 1, false)
        );
        assert_eq!(
            invite(&["--group", GROUP, "--max-uses", "10", "--label", " Ada "]),
            (
                None,
                Some(group),
                None,
                Some(" Ada ".to_owned()),
                None,
                10,
                false
            )
        );
        assert_eq!(
            invite(&["--max-uses", "0"]),
            (None, None, None, None, None, 0, false)
        );
        assert_eq!(
            invite(&["--to", "ada@example.com", "--json"]),
            (
                None,
                None,
                None,
                None,
                Some("ada@example.com".to_owned()),
                1,
                true
            )
        );
        for refused in [
            vec!["--board", BOARD, "--group", GROUP],
            vec!["--board", BOARD, "--bot", GROUP],
            vec!["--group", GROUP, "--bot", BOARD],
            vec!["--bot", BOARD, "--to", "ada@example.com"],
            vec!["--board", BOARD, "--to", "ada@example.com"],
            vec!["--board", "not-an-id"],
            vec!["--board", "01890A5D-AC96-774B-BCCE-B302099A805D"],
        ] {
            let mut argv = vec!["neha", "space", "invite"];
            argv.extend(refused.iter().copied());
            assert!(
                Cli::try_parse_from(argv).is_err(),
                "{refused:?} must not parse"
            );
        }
    }

    fn info(
        name: Option<&str>,
        hosted: bool,
        available: bool,
        public_hosts_only: bool,
        refusal_reason: Option<&str>,
    ) -> SpaceInfoResult {
        SpaceInfoResult {
            name: name.map(str::to_owned),
            origin: "https://work.example.com".to_owned(),
            computers: SpaceInfoComputers {
                hosted,
                local: true,
                ssh: SpaceInfoSsh {
                    available,
                    public_hosts_only,
                    refusal_reason: refusal_reason.map(str::to_owned),
                },
            },
            deployment_mode: None,
            solo_local: false,
        }
    }

    #[test]
    fn space_info_prints_the_supported_computer_kinds() {
        let render = |info: &SpaceInfoResult| {
            let mut output = Vec::new();
            write_space_info(&mut output, info).unwrap();
            String::from_utf8(output).unwrap()
        };
        assert_eq!(
            render(&info(Some("Work"), true, true, false, None)),
            concat!(
                "Space: Work\n",
                "Origin: https://work.example.com\n",
                "Computers:\n",
                "  Hosted: yes\n",
                "  Local: yes\n",
                "  SSH: yes\n",
            )
        );
        assert_eq!(
            render(&info(None, false, true, true, None)),
            concat!(
                "Space: (unnamed Space)\n",
                "Origin: https://work.example.com\n",
                "Computers:\n",
                "  Hosted: no\n",
                "  Local: yes\n",
                "  SSH: yes (public hosts only)\n",
            )
        );
        // A refusal explains itself even when the deployment also limits hosts.
        assert_eq!(
            render(&info(
                Some("Work"),
                true,
                false,
                true,
                Some("this deployment routes tenant egress through an HTTP proxy")
            ))
            .lines()
            .last(),
            Some(
                "  SSH: no (public hosts only; this deployment routes tenant egress through an HTTP proxy)"
            )
        );
    }

    #[test]
    fn interactive_space_delete_requires_the_exact_name() {
        let mut output = Vec::new();
        confirm_space_delete(NAME, ADDRESS, &mut "Work\r\n".as_bytes(), &mut output).unwrap();
        let prompted = String::from_utf8(output).unwrap();
        assert!(
            prompted.contains("Type the Space name to confirm"),
            "{prompted}"
        );
        assert!(prompted.contains("7 days"), "{prompted}");
        assert!(prompted.contains("address stays sealed"), "{prompted}");
        for answer in ["work\n", " Work \n", "yes\n", ""] {
            assert!(
                confirm_space_delete(NAME, ADDRESS, &mut answer.as_bytes(), &mut Vec::new())
                    .is_err(),
                "{answer:?} must not confirm deletion"
            );
        }
    }

    #[test]
    fn interactive_space_leave_requires_an_explicit_answer() {
        for answer in ["Work\n", "yes\n", "YES\r\n"] {
            let mut output = Vec::new();
            confirm_space_leave(NAME, ADDRESS, &mut answer.as_bytes(), &mut output).unwrap();
            let prompted = String::from_utf8(output).unwrap();
            assert!(
                prompted.contains("Type the Space name or yes to confirm"),
                "{prompted}"
            );
            assert!(prompted.contains("Shared Pages"), "{prompted}");
            assert!(prompted.contains("new invitation"), "{prompted}");
        }
        for answer in ["work\n", " Work \n", "no\n", "\n", ""] {
            assert!(
                confirm_space_leave(NAME, ADDRESS, &mut answer.as_bytes(), &mut Vec::new())
                    .is_err(),
                "{answer:?} must not confirm leaving"
            );
        }
    }

    #[test]
    fn departure_impact_output_covers_every_count() {
        let impact = crate::host::DepartureImpact {
            owned_bots: 1,
            shared_bots: 2,
            affected_other_automations: 0,
            shared_pages_to_archive: 1,
            private_pages_deleted: 3,
            groups_needing_successor: 1,
            open_tasks_to_cancel: Some(2),
        };
        let mut output = Vec::new();
        super::write_departure_impact(&mut output, &impact).unwrap();
        assert_eq!(
            String::from_utf8(output).unwrap(),
            concat!(
                "Departure impact:\n",
                "  Owned Bot: 1\n",
                "  Shared Bots other Members use: 2\n",
                "  Automations other Members created on those Bots affected: 0\n",
                "  Shared Page to archive as read-only: 1\n",
                "  Private Pages to delete: 3\n",
                "  Group needing an in-Group successor: 1\n",
                "  Unfinished Tasks to cancel: 2\n",
            )
        );
    }

    #[test]
    fn exact_space_name_is_the_deletion_confirmation() {
        assert!(confirm_space_name("Work", NAME).is_ok());
        for wrong in ["work", " Work", "Work "] {
            let error = confirm_space_name(wrong, NAME).unwrap_err().to_string();
            assert!(
                error.contains("does not exactly match Work"),
                "{wrong:?}: {error}"
            );
            assert!(
                error.contains("the Space was not deleted"),
                "{wrong:?}: {error}"
            );
        }
    }

    #[test]
    fn non_terminal_space_delete_and_leave_require_explicit_flags() {
        let delete_err = super::require_delete_confirmation(None, false)
            .unwrap_err()
            .to_string();
        assert!(
            delete_err.contains("stdin is not a terminal"),
            "{delete_err}"
        );
        assert!(delete_err.contains("--name <space-name>"), "{delete_err}");
        super::require_delete_confirmation(Some("Work"), false).unwrap();
        super::require_delete_confirmation(None, true).unwrap();

        let leave_err = super::require_leave_confirmation(false, false)
            .unwrap_err()
            .to_string();
        assert!(leave_err.contains("stdin is not a terminal"), "{leave_err}");
        assert!(leave_err.contains("--yes"), "{leave_err}");
        super::require_leave_confirmation(true, false).unwrap();
        super::require_leave_confirmation(false, true).unwrap();
    }

    use std::path::{Path, PathBuf};

    use super::{export_space, read_space_scope, resolve_local_space};
    use neha::id::Id;
    use sqlx::Connection as _;
    use sqlx::sqlite::{SqliteConnectOptions, SqliteConnection};

    fn space_export_command(arguments: &[&str]) -> (PathBuf, bool, Option<Id>, Option<PathBuf>) {
        let mut argv = vec!["neha", "space", "export"];
        argv.extend(arguments.iter().copied());
        let Top::Space {
            command:
                SpaceCommand::Export {
                    to,
                    offline,
                    space,
                    data,
                },
        } = Cli::try_parse_from(argv).unwrap().command
        else {
            panic!("`neha space export` is the Export command");
        };
        (to, offline, space, data)
    }

    #[test]
    fn space_export_parses_its_destination_and_optional_root_and_selection() {
        let id = Id::new();
        let (to, offline, space, data) = space_export_command(&["--to", "space.tar.gz"]);
        assert_eq!(to, PathBuf::from("space.tar.gz"));
        assert!(!offline);
        assert_eq!(space, None);
        assert_eq!(data, None);

        let (to, offline, space, data) = space_export_command(&[
            "--to",
            "space.tar.gz",
            "--offline",
            "--data",
            "/tmp/neha-root",
        ]);
        assert_eq!(to, PathBuf::from("space.tar.gz"));
        assert!(offline);
        assert_eq!(space, None);
        assert_eq!(data, Some(PathBuf::from("/tmp/neha-root")));

        let (_, _, space, _) = space_export_command(&[
            "--to",
            "out.tar.gz",
            "--space",
            &id.to_string(),
            "--data",
            "/tmp/neha-root",
        ]);
        assert_eq!(space, Some(id));

        assert!(Cli::try_parse_from(["neha", "space", "export"]).is_err());
        assert!(
            Cli::try_parse_from([
                "neha",
                "space",
                "export",
                "--to",
                "out.tar.gz",
                "--space",
                "nope"
            ])
            .is_err()
        );
    }

    async fn direct_space_home(id: Id) -> tempfile::TempDir {
        let directory = tempfile::tempdir().unwrap();
        let db = directory
            .path()
            .join("db")
            .join(neha_space::SPACE_DATABASE_FILE);
        std::fs::create_dir_all(db.parent().unwrap()).unwrap();
        let options = SqliteConnectOptions::new()
            .filename(&db)
            .create_if_missing(true);
        let mut connection = SqliteConnection::connect_with(&options).await.unwrap();
        sqlx::query("CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL)")
            .execute(&mut connection)
            .await
            .unwrap();
        sqlx::query("INSERT INTO meta (key, value) VALUES ('space_scope', ?)")
            .bind(id.to_string())
            .execute(&mut connection)
            .await
            .unwrap();
        connection.close().await.unwrap();
        directory
    }

    #[tokio::test]
    async fn a_direct_space_home_reads_its_scope_marker() {
        let id = Id::new();
        let home = direct_space_home(id).await;
        assert_eq!(
            read_space_scope(&home.path().join("db/neha.sqlite3"))
                .await
                .unwrap(),
            id
        );

        let target = resolve_local_space(home.path(), None).await.unwrap();
        assert_eq!(target.space_id, id);
        assert_eq!(target.home, home.path().canonicalize().unwrap());

        let error = resolve_local_space(home.path(), Some(Id::new()))
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("not"), "{error}");
    }

    #[tokio::test]
    async fn a_local_deployment_auto_selects_one_space_and_requires_space_for_several() {
        let root = tempfile::tempdir().unwrap();
        let first = Id::new();
        let second = Id::new();
        for id in [first, second] {
            let db = root
                .path()
                .join("spaces")
                .join(id.to_string())
                .join("db")
                .join(neha_space::SPACE_DATABASE_FILE);
            std::fs::create_dir_all(db.parent().unwrap()).unwrap();
            std::fs::write(&db, b"").unwrap();
        }

        let error = resolve_local_space(root.path(), None)
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("holds 2 Spaces"), "{error}");
        assert!(error.contains(&first.to_string()), "{error}");
        assert!(error.contains(&second.to_string()), "{error}");
        assert!(error.contains("--space"), "{error}");

        let target = resolve_local_space(root.path(), Some(first)).await.unwrap();
        assert_eq!(target.space_id, first);
        assert_eq!(
            target.home,
            root.path()
                .canonicalize()
                .unwrap()
                .join("spaces")
                .join(first.to_string())
        );

        let missing = Id::new();
        let error = resolve_local_space(root.path(), Some(missing))
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("no Space with id"), "{error}");

        // Removing the second Space leaves a single Space that selects itself.
        std::fs::remove_dir_all(root.path().join("spaces").join(second.to_string())).unwrap();
        let target = resolve_local_space(root.path(), None).await.unwrap();
        assert_eq!(target.space_id, first);
    }

    #[tokio::test]
    async fn export_requires_a_root_and_refuses_a_running_space() {
        let error = export_space(Path::new("out.tar.gz"), None, None)
            .await
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("--data") && error.contains("NEHA_HOME"),
            "{error}"
        );

        let id = Id::new();
        let home = direct_space_home(id).await;
        let lock = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(home.path().join("space.lock"))
            .unwrap();
        lock.try_lock().unwrap();
        let to = home.path().join("out.tar.gz");
        let error = export_space(&to, None, Some(home.path()))
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("is running"), "{error}");
        assert!(error.contains("stop the Space"), "{error}");
        assert!(!to.exists(), "a refused export writes nothing");
        drop(lock);
    }

    #[test]
    fn space_settings_parse_as_a_patch_of_only_the_named_policies() {
        let settings = |arguments: &[&str]| {
            let mut argv = vec!["neha", "space", "settings"];
            argv.extend(arguments.iter().copied());
            let Top::Space { command } = Cli::try_parse_from(argv).unwrap().command else {
                panic!("`neha space settings` is a Space command");
            };
            command
        };
        assert!(matches!(
            settings(&[]),
            SpaceCommand::Settings { command: None }
        ));
        match settings(&["set", "--pause-automations", "true"]) {
            SpaceCommand::Settings {
                command:
                    Some(SpaceSettingsCommand::Set {
                        allow_personal_providers: None,
                        pause_automations: Some(true),
                    }),
            } => {}
            _ => panic!("a pause-only change names only the pause"),
        }
        match settings(&["set", "--allow-personal-providers", "false"]) {
            SpaceCommand::Settings {
                command:
                    Some(SpaceSettingsCommand::Set {
                        allow_personal_providers: Some(false),
                        pause_automations: None,
                    }),
            } => {}
            _ => panic!("a personal-models change names only that policy"),
        }
        match settings(&[
            "set",
            "--allow-personal-providers",
            "true",
            "--pause-automations",
            "false",
        ]) {
            SpaceCommand::Settings {
                command:
                    Some(SpaceSettingsCommand::Set {
                        allow_personal_providers: Some(true),
                        pause_automations: Some(false),
                    }),
            } => {}
            _ => panic!("both policies parse together"),
        }
        for refused in [
            vec!["set"],
            vec!["set", "--pause-automations", "yes"],
            vec!["set", "--allow-personal-providers", "1"],
        ] {
            let mut argv = vec!["neha", "space", "settings"];
            argv.extend(refused.iter().copied());
            assert!(
                Cli::try_parse_from(argv).is_err(),
                "{refused:?} must not parse"
            );
        }
    }

    #[test]
    fn space_quotas_require_both_limits_of_at_least_one() {
        let quotas = |arguments: &[&str]| {
            let mut argv = vec!["neha", "space", "quotas"];
            argv.extend(arguments.iter().copied());
            let Top::Space { command } = Cli::try_parse_from(argv).unwrap().command else {
                panic!("`neha space quotas` is a Space command");
            };
            command
        };
        assert!(matches!(
            quotas(&[]),
            SpaceCommand::Quotas { command: None }
        ));
        match quotas(&["set", "--per-user", "2", "--per-space", "5"]) {
            SpaceCommand::Quotas {
                command:
                    Some(SpaceQuotasCommand::Set {
                        per_user: 2,
                        per_space: 5,
                    }),
            } => {}
            _ => panic!("both limits parse"),
        }
        for refused in [
            vec!["set", "--per-user", "2"],
            vec!["set", "--per-space", "5"],
            vec!["set", "--per-user", "0", "--per-space", "5"],
            vec!["set", "--per-user", "2", "--per-space", "0"],
            vec!["set", "--per-user", "many", "--per-space", "5"],
        ] {
            let mut argv = vec!["neha", "space", "quotas"];
            argv.extend(refused.iter().copied());
            assert!(
                Cli::try_parse_from(argv).is_err(),
                "{refused:?} must not parse"
            );
        }
    }

    #[test]
    fn space_review_model_shows_sets_or_clears() {
        let review = |arguments: &[&str]| {
            let mut argv = vec!["neha", "space", "review-model"];
            argv.extend(arguments.iter().copied());
            let Top::Space { command } = Cli::try_parse_from(argv).unwrap().command else {
                panic!("`neha space review-model` is a Space command");
            };
            command
        };
        assert!(matches!(
            review(&[]),
            SpaceCommand::ReviewModel { command: None }
        ));
        let model = Id::new();
        match review(&["set", &model.to_string()]) {
            SpaceCommand::ReviewModel {
                command: Some(SpaceReviewModelCommand::Set { model: asked }),
            } => assert_eq!(asked, model),
            _ => panic!("set names one Model"),
        }
        assert!(matches!(
            review(&["clear"]),
            SpaceCommand::ReviewModel {
                command: Some(SpaceReviewModelCommand::Clear)
            }
        ));
        assert!(
            Cli::try_parse_from(["neha", "space", "review-model", "set", "not-an-id"]).is_err(),
            "set takes a Model identifier"
        );
    }

    #[test]
    fn space_policy_and_quota_lines_stay_stable() {
        let mut output = Vec::new();
        write_space_settings(&mut output, true, false).unwrap();
        assert_eq!(
            String::from_utf8(output).unwrap(),
            concat!(
                "Space settings:\n",
                "  allow personal models: yes\n",
                "  automations paused: no\n",
            )
        );
        let mut output = Vec::new();
        write_space_settings(&mut output, false, true).unwrap();
        assert!(
            String::from_utf8(output)
                .unwrap()
                .contains("  automations paused: yes")
        );

        let capability = |hosted_computers: bool| ComputerCapability {
            hosted_computers,
            limit: 3,
            used: 1,
            space_limit: 10,
            space_used: 4,
            always_on: false,
            max_hosted_computers_per_user: None,
            max_hosted_computers_per_space: None,
            compute_supported: None,
            compute_rate_micro_usd_per_hour: None,
            compute_billed_in_credits: None,
            compute_paused: None,
        };
        let mut output = Vec::new();
        write_space_quotas(&mut output, &capability(true)).unwrap();
        assert_eq!(
            String::from_utf8(output).unwrap(),
            concat!(
                "Space quotas:\n",
                "  Hosted Computers per User: 3 (1 used)\n",
                "  Hosted Computers per Space: 10 (4 used)\n",
            )
        );
        // A Space with no worker applies no limit, and the line says so
        // instead of printing the zero the capabilities report.
        let mut output = Vec::new();
        write_space_quotas(&mut output, &capability(false)).unwrap();
        assert_eq!(
            String::from_utf8(output).unwrap(),
            concat!(
                "Space quotas:\n",
                "  Hosted Computers: this Space runs none, so no limit applies\n",
            )
        );

        let mut capped = capability(true);
        capped.max_hosted_computers_per_user = Some(2);
        capped.max_hosted_computers_per_space = Some(5);
        let mut output = Vec::new();
        write_space_quotas(&mut output, &capped).unwrap();
        assert_eq!(
            String::from_utf8(output).unwrap(),
            concat!(
                "Space quotas:\n",
                "  Hosted Computers per User: 3 (1 used)\n",
                "  Hosted Computers per Space: 10 (4 used)\n",
                "  Platform limit per User: 2\n",
                "  Platform limit per Space: 5\n",
            )
        );
    }

    #[test]
    fn quota_responses_keep_platform_ceilings_optional_for_older_servers() {
        let capability: ComputerCapability = serde_json::from_value(serde_json::json!({
            "desktops": true,
            "limit": 3,
            "used": 1,
            "space_limit": 10,
            "space_used": 4,
            "always_on": false,
        }))
        .unwrap();
        assert_eq!(capability.max_hosted_computers_per_user, None);
        assert_eq!(capability.max_hosted_computers_per_space, None);
        let serialized = serde_json::to_value(&capability).unwrap();
        let object = serialized.as_object().expect("a capability object");
        assert!(!object.contains_key("max_hosted_computers_per_user"));
        assert!(!object.contains_key("max_hosted_computers_per_space"));

        let updated: SpaceQuotasUpdateResult = serde_json::from_value(serde_json::json!({
            "hosted_computers_per_user": 2,
            "hosted_computers_per_space": 5,
            "user": Id::new(),
        }))
        .unwrap();
        assert_eq!(updated.max_hosted_computers_per_user, None);
        assert_eq!(updated.max_hosted_computers_per_space, None);
        let serialized = serde_json::to_value(&updated).unwrap();
        let object = serialized.as_object().expect("an update object");
        assert!(!object.contains_key("max_hosted_computers_per_user"));
        assert!(!object.contains_key("max_hosted_computers_per_space"));

        // Legacy N-1 desktop quota and platform ceiling field names still decode.
        let legacy_capability: ComputerCapability = serde_json::from_value(serde_json::json!({
            "desktops": true,
            "limit": 3,
            "used": 1,
            "space_limit": 10,
            "space_used": 4,
            "max_desktops_per_user": 5,
            "max_desktops_per_space": 20,
            "always_on": false,
        }))
        .unwrap();
        assert!(legacy_capability.hosted_computers);
        assert_eq!(legacy_capability.max_hosted_computers_per_user, Some(5));
        assert_eq!(legacy_capability.max_hosted_computers_per_space, Some(20));

        let legacy_updated: SpaceQuotasUpdateResult = serde_json::from_value(serde_json::json!({
            "desktops_per_user": 2,
            "desktops_per_space": 6,
            "max_desktops_per_user": 4,
            "max_desktops_per_space": 12,
            "user": Id::new(),
        }))
        .unwrap();
        assert_eq!(legacy_updated.hosted_computers_per_user, 2);
        assert_eq!(legacy_updated.hosted_computers_per_space, 6);
        assert_eq!(legacy_updated.max_hosted_computers_per_user, Some(4));
        assert_eq!(legacy_updated.max_hosted_computers_per_space, Some(12));
    }

    #[test]
    fn review_model_lines_name_the_choice_and_its_source() {
        let review = |configured: Option<Id>, effective: Option<EffectiveReviewModel>| {
            PreferenceListResult {
                in_flight_mode: neha::record::InFlightMode::Steer,
                approval_mode: neha::record::ApprovalMode::Standard,
                auto_review_available: effective.is_some(),
                review_model_configured: configured,
                review_model_effective: effective,
                approval_exceptions: Vec::new(),
            }
        };
        let chosen = Id::new();
        let mut output = Vec::new();
        write_review_model(
            &mut output,
            &review(
                Some(chosen),
                Some(EffectiveReviewModel {
                    id: chosen,
                    name: "Review\nModel".to_owned(),
                    source: ReviewModelSource::Space,
                }),
            ),
            "  ",
        )
        .unwrap();
        assert_eq!(
            String::from_utf8(output).unwrap(),
            format!("  review model: {chosen}\n  review model effective: Review\\nModel (space)\n"),
            "a Model name is escaped like every other name the CLI prints"
        );
        let mut output = Vec::new();
        write_review_model(&mut output, &review(None, None), "  ").unwrap();
        assert_eq!(
            String::from_utf8(output).unwrap(),
            "  review model: follow automatic\n  review model effective: none\n"
        );
    }
    #[test]
    fn space_limits_parse_read_and_set_flags() {
        let limits = |arguments: &[&str]| {
            let mut argv = vec!["neha", "space", "limits"];
            argv.extend(arguments.iter().copied());
            let Top::Space { command } = Cli::try_parse_from(argv).unwrap().command else {
                panic!("`neha space limits` is a Space command");
            };
            command
        };
        assert!(matches!(
            limits(&[]),
            SpaceCommand::Limits {
                command: None,
                json: false
            }
        ));
        assert!(matches!(
            limits(&["--json"]),
            SpaceCommand::Limits {
                command: None,
                json: true
            }
        ));
        match limits(&[
            "set",
            "--max-concurrent-runs",
            "4",
            "--max-concurrent-subagents",
            "default",
            "--automations-concurrent",
            "5",
            "--json",
        ]) {
            SpaceCommand::Limits {
                command:
                    Some(SpaceLimitsCommand::Set {
                        max_concurrent_runs,
                        max_concurrent_subagents,
                        automations_concurrent,
                    }),
                json: true,
            } => {
                assert_eq!(max_concurrent_runs, Some(SpaceLimitPatch::Set(4)));
                assert_eq!(max_concurrent_subagents, Some(SpaceLimitPatch::Reset));
                assert_eq!(automations_concurrent, Some(SpaceLimitPatch::Set(5)));
            }
            _ => panic!("all concurrency limit flags parse"),
        }
        match limits(&["set", "--automations-concurrent", "7"]) {
            SpaceCommand::Limits {
                command:
                    Some(SpaceLimitsCommand::Set {
                        max_concurrent_runs,
                        max_concurrent_subagents,
                        automations_concurrent,
                    }),
                json: false,
            } => {
                assert_eq!(max_concurrent_runs, None);
                assert_eq!(max_concurrent_subagents, None);
                assert_eq!(automations_concurrent, Some(SpaceLimitPatch::Set(7)));
            }
            _ => panic!("a single concurrency limit flag parses as a patch"),
        }
        for refused in [
            vec!["set"],
            vec!["set", "--max-concurrent-runs", "0"],
            vec!["set", "--max-concurrent-runs", "many"],
        ] {
            let mut argv = vec!["neha", "space", "limits"];
            argv.extend(refused.iter().copied());
            assert!(
                Cli::try_parse_from(argv).is_err(),
                "{refused:?} must not parse"
            );
        }
    }

    #[test]
    fn space_limits_output_lists_bounds_and_usage() {
        use neha_space_api::responses::{
            SpaceConcurrencyUsage, SpaceLimitEntry, SpaceLimitSource, SpaceLimitsView,
        };
        let entry = |value: u32, source: SpaceLimitSource| SpaceLimitEntry {
            value,
            default: 3,
            ceiling: 5,
            source,
            clamped: false,
        };
        let view = SpaceLimitsView {
            max_concurrent_runs_per_bot: entry(4, SpaceLimitSource::Space),
            max_concurrent_subagents: entry(4, SpaceLimitSource::Default),
            automations_concurrent: entry(3, SpaceLimitSource::Config),
            usage: Some(SpaceConcurrencyUsage {
                running_main: 2,
                queued_main: 1,
                running_subagents: 1,
                queued_subagents: 0,
                active_automations: 1,
            }),
        };
        let mut output = Vec::new();
        write_space_limits(&mut output, &view).unwrap();
        let text = String::from_utf8(output).unwrap();
        assert!(text.contains("max concurrent runs per bot: 4"));
        assert!(text.contains("source space"));
        assert!(text.contains("platform limit 5"));
        assert!(text.contains("2 running main, 1 queued main"));

        let clamped = SpaceLimitsView {
            max_concurrent_runs_per_bot: SpaceLimitEntry {
                clamped: true,
                ..view.max_concurrent_runs_per_bot.clone()
            },
            usage: None,
            ..view
        };
        let mut output = Vec::new();
        write_space_limits(&mut output, &clamped).unwrap();
        let text = String::from_utf8(output).unwrap();
        assert!(text.contains("clamped by platform limit"), "{text}");
        assert!(
            !text.contains("active:"),
            "a member view without usage omits live occupancy: {text}"
        );
    }

    #[test]
    fn space_limits_output_omits_platform_limit_at_hard_max() {
        use neha_space_api::responses::{SpaceLimitEntry, SpaceLimitSource, SpaceLimitsView};
        let runs_max = neha::config::MAX_CONCURRENT_RUNS_PER_BOT_HARD_MAX;
        let automations_max = neha::config::AUTOMATIONS_CONCURRENT_HARD_MAX;
        let entry = |value: u32, ceiling: u32| SpaceLimitEntry {
            value,
            default: 3,
            ceiling,
            source: SpaceLimitSource::Default,
            clamped: false,
        };
        let view = SpaceLimitsView {
            max_concurrent_runs_per_bot: entry(runs_max, runs_max),
            max_concurrent_subagents: entry(4, 5),
            automations_concurrent: entry(automations_max, automations_max),
            usage: None,
        };
        let mut output = Vec::new();
        write_space_limits(&mut output, &view).unwrap();
        let text = String::from_utf8(output).unwrap();
        let line = |label: &str| {
            text.lines()
                .find(|line| line.contains(label))
                .unwrap_or_else(|| panic!("missing {label} line: {text}"))
        };
        assert!(
            !line("max concurrent runs per bot").contains("platform limit"),
            "an uncapped runs ceiling at the hard max omits platform limit: {text}"
        );
        assert!(
            !line("max concurrent automations").contains("platform limit"),
            "an uncapped automations ceiling at the hard max omits platform limit: {text}"
        );
        assert!(
            line("max concurrent subagents").contains("platform limit 5"),
            "a capped subagents ceiling still prints its platform limit: {text}"
        );
    }
}
