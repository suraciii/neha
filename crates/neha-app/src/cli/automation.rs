//! The `neha automation` command family.

use std::io::{Read as _, Write};

use anyhow::{Context as _, Result, bail};
use clap::{Args, Subcommand};
use neha::id::Id;
use neha::record::{
    AutomationDaily, AutomationMonthly, AutomationOutcome, AutomationSchedule,
    AutomationSkipReason, AutomationTrigger, AutomationUpdate, AutomationWatch, AutomationWebhook,
    AutomationWeekday, AutomationWeekly, AutomationWorkdays, WebhookAuthMode,
};
use neha::surface::{
    AutomationCreate, AutomationFire, AutomationWebhookSecretGenerate, CommandCall,
};
use neha::time::Timestamp;
use neha_record::state::{AutomationFireView, AutomationView};
use neha_space_api::responses::{
    AutomationCreateResult, AutomationFireResult, AutomationRemoveResult, AutomationRunResult,
    AutomationUpdateResult, AutomationWebhookSecretResult, BotListEntry,
};

use super::chats::{Progress, reply_text};
use super::resolve::{confirm_destructive, resolve_bot};
use super::{escape_text, waiting_advice};
use crate::client::{self, Credential};

/// Trigger options shared by `automation create` and `automation update`.
#[derive(Args, Default)]
pub(super) struct TriggerArgs {
    /// Run once at this RFC 3339 instant, for example `2026-12-31T09:00:00Z`.
    #[arg(long, value_name = "RFC3339", conflicts_with_all = ["every", "daily", "weekly", "monthly", "workdays", "watch", "watch_every", "webhook"])]
    pub(super) at: Option<String>,
    /// Repeat every interval (at least 5m), for example `15m`, `1h`, or `300s`.
    #[arg(long, value_name = "DURATION", conflicts_with_all = ["at", "daily", "weekly", "monthly", "workdays", "watch", "watch_every", "webhook"])]
    pub(super) every: Option<String>,
    /// Run every day at `HH:MM` in the Automation's time zone.
    #[arg(long, value_name = "HH:MM", conflicts_with_all = ["at", "every", "weekly", "monthly", "workdays", "watch", "watch_every", "webhook"])]
    pub(super) daily: Option<String>,
    /// Run on selected weekdays as `DAYS:HH:MM`, for example `mon,wed,fri:09:00`.
    #[arg(long, value_name = "DAYS:HH:MM", conflicts_with_all = ["at", "every", "daily", "monthly", "workdays", "watch", "watch_every", "webhook"])]
    pub(super) weekly: Option<String>,
    /// Run monthly as `DAY:HH:MM`, for example `1:09:00` or `15:08:30`.
    #[arg(long, value_name = "DAY:HH:MM", conflicts_with_all = ["at", "every", "daily", "weekly", "workdays", "watch", "watch_every", "webhook"])]
    pub(super) monthly: Option<String>,
    /// Run on statutory workdays as `CALENDAR:HH:MM`, for example `CN:07:30`.
    #[arg(long, value_name = "CALENDAR:HH:MM", conflicts_with_all = ["at", "every", "daily", "weekly", "monthly", "watch", "watch_every", "webhook"])]
    pub(super) workdays: Option<String>,
    /// Watch a shell command and trigger only when its output changes.
    #[arg(long, value_name = "COMMAND", conflicts_with_all = ["at", "every", "daily", "weekly", "monthly", "workdays", "webhook"])]
    pub(super) watch: Option<String>,
    /// Interval between Watcher checks (at least 5m, defaults to 5m with --watch).
    #[arg(
        long,
        value_name = "DURATION",
        requires = "watch",
        conflicts_with = "webhook"
    )]
    pub(super) watch_every: Option<String>,
    /// Trigger when an authenticated external request arrives (Webhook).
    #[arg(long, conflicts_with_all = ["at", "every", "daily", "weekly", "monthly", "workdays", "watch", "watch_every"])]
    pub(super) webhook: bool,
    /// Webhook authentication: `bearer` (default) or `standard-webhooks`.
    #[arg(long, value_name = "MODE", requires = "webhook", value_parser = ["bearer", "standard-webhooks"])]
    pub(super) auth: Option<String>,
}

impl TriggerArgs {
    pub(super) fn into_trigger(self) -> Result<Option<AutomationTrigger>> {
        if self.webhook {
            let auth_mode = match self.auth.as_deref() {
                None | Some("bearer") => WebhookAuthMode::Bearer,
                Some("standard-webhooks") => WebhookAuthMode::StandardWebhooks,
                Some(other) => {
                    bail!("unknown Webhook auth mode {other:?}; use bearer or standard-webhooks")
                }
            };
            let trigger = AutomationTrigger::Webhook(AutomationWebhook { auth_mode });
            trigger.validate().map_err(|e| anyhow::anyhow!("{e}"))?;
            return Ok(Some(trigger));
        }
        if let Some(at) = self.at {
            let instant: Timestamp = at
                .trim()
                .parse()
                .with_context(|| format!("{at:?} is not an RFC 3339 timestamp"))?;
            let trigger = AutomationTrigger::Schedule(AutomationSchedule {
                at: Some(instant),
                ..AutomationSchedule::default()
            });
            trigger.validate().map_err(|e| anyhow::anyhow!("{e}"))?;
            return Ok(Some(trigger));
        }
        if let Some(every) = self.every {
            let seconds = parse_interval_seconds(&every)?;
            let trigger = AutomationTrigger::Schedule(AutomationSchedule {
                every_seconds: Some(seconds),
                ..AutomationSchedule::default()
            });
            trigger.validate().map_err(|e| anyhow::anyhow!("{e}"))?;
            return Ok(Some(trigger));
        }
        if let Some(daily) = self.daily {
            let time = daily.trim().to_owned();
            let trigger = AutomationTrigger::Schedule(AutomationSchedule {
                daily: Some(AutomationDaily { time }),
                ..AutomationSchedule::default()
            });
            trigger.validate().map_err(|e| anyhow::anyhow!("{e}"))?;
            return Ok(Some(trigger));
        }
        if let Some(weekly) = self.weekly {
            let weekly = parse_weekly(&weekly)?;
            let trigger = AutomationTrigger::Schedule(AutomationSchedule {
                weekly: Some(weekly),
                ..AutomationSchedule::default()
            });
            trigger.validate().map_err(|e| anyhow::anyhow!("{e}"))?;
            return Ok(Some(trigger));
        }
        if let Some(monthly) = self.monthly {
            let monthly = parse_monthly(&monthly)?;
            let trigger = AutomationTrigger::Schedule(AutomationSchedule {
                monthly: Some(monthly),
                ..AutomationSchedule::default()
            });
            trigger.validate().map_err(|e| anyhow::anyhow!("{e}"))?;
            return Ok(Some(trigger));
        }
        if let Some(workdays) = self.workdays {
            let workdays = parse_workdays(&workdays)?;
            let trigger = AutomationTrigger::Schedule(AutomationSchedule {
                workdays: Some(workdays),
                ..AutomationSchedule::default()
            });
            trigger.validate().map_err(|e| anyhow::anyhow!("{e}"))?;
            return Ok(Some(trigger));
        }
        if let Some(command) = self.watch {
            let every_seconds = match self.watch_every {
                Some(raw) => parse_interval_seconds(&raw)?,
                None => neha::record::MIN_AUTOMATION_INTERVAL_SECONDS,
            };
            let trigger = AutomationTrigger::Watch(AutomationWatch {
                command,
                every_seconds,
            });
            trigger.validate().map_err(|e| anyhow::anyhow!("{e}"))?;
            return Ok(Some(trigger));
        }
        Ok(None)
    }
}

#[derive(Subcommand)]
pub(super) enum AutomationCommand {
    /// List Automations you may manage.
    List {
        /// Only this Bot's Automations (id or exact name).
        #[arg(long)]
        bot: Option<String>,
        /// Print the answer as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Show one Automation and its recent 20 Firings.
    Show {
        /// The Automation identifier.
        work: Id,
        /// Print the answer as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Create a scheduled, Watcher, or Webhook Automation for a Bot.
    Create {
        /// The Bot that runs the Automation (id or exact name).
        #[arg(long)]
        bot: String,
        /// Target Chat or Group id; defaults to your direct Chat with the Bot.
        #[arg(long, visible_aliases = ["chat", "group"])]
        conversation: Option<Id>,
        /// Short display name for the Automation.
        #[arg(long)]
        name: String,
        /// Instruction the Bot receives when the Automation fires.
        #[arg(long)]
        prompt: String,
        /// IANA time zone for local schedules (for example `Asia/Shanghai`); defaults to UTC.
        #[arg(long = "time-zone", visible_alias = "tz")]
        time_zone: Option<String>,
        #[command(flatten)]
        trigger: TriggerArgs,
        /// Print the answer as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Pause one Automation; only its creator or the Bot owner may.
    Pause {
        /// The Automation identifier.
        work: Id,
    },
    /// Resume one Automation; only its creator or the Bot owner may.
    Resume {
        /// The Automation identifier.
        work: Id,
    },
    /// Run one Automation now; a Watcher performs one check.
    Run {
        /// The Automation identifier.
        work: Id,
    },
    /// Delete one Automation; only its creator or the Bot owner may.
    Delete {
        /// The Automation identifier.
        work: Id,
        /// Delete without asking for confirmation.
        #[arg(long)]
        yes: bool,
    },
    /// Change an Automation's name, prompt, or schedule/Watcher/Webhook trigger.
    Update {
        /// The Automation identifier.
        work: Id,
        /// New display name.
        #[arg(long)]
        name: Option<String>,
        /// New instruction prompt.
        #[arg(long)]
        prompt: Option<String>,
        #[command(flatten)]
        trigger: TriggerArgs,
        /// Print the answer as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Generate or rotate the one-time access secret of a Webhook Automation.
    Webhook {
        #[command(subcommand)]
        command: WebhookCommand,
    },
    /// Fire a Webhook Automation from this signed-in CLI.
    Fire {
        /// The Automation identifier.
        work: Id,
        /// The request body as text.
        #[arg(long, value_name = "TEXT", conflicts_with_all = ["payload_file", "stdin"])]
        text: Option<String>,
        /// Read the request body from a file.
        #[arg(long, value_name = "PATH", conflicts_with_all = ["text", "stdin"])]
        payload_file: Option<std::path::PathBuf>,
        /// Read the request body from standard input.
        #[arg(long, conflicts_with_all = ["text", "payload_file"])]
        stdin: bool,
        /// The body media type: `text/plain` (default) or `application/json`.
        #[arg(long, value_name = "TYPE")]
        content_type: Option<String>,
        /// Suppress duplicate firings for 24 hours with this key.
        #[arg(long, value_name = "KEY")]
        idempotency_key: Option<String>,
        /// Wait for the firing's Run to end and print its reply.
        #[arg(long)]
        wait: bool,
        /// Print the answer as JSON.
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand)]
pub(super) enum WebhookCommand {
    /// Generate or rotate a Webhook Automation's one-time access secret.
    Secret {
        /// The Webhook Automation identifier.
        work: Id,
        /// Replace an existing secret; the old secret stops working immediately.
        #[arg(long)]
        rotate: bool,
        /// Print the answer as JSON.
        #[arg(long)]
        json: bool,
    },
}

/// The Bot name a row shows, or its identifier when the Bot is gone.
fn bot_display_name(bots: &[BotListEntry], bot: Id) -> String {
    bots.iter()
        .find(|entry| entry.bot.id == bot)
        .map(|entry| entry.bot.name.clone())
        .unwrap_or_else(|| bot.to_string())
}

/// The Automations and Bot names needed to render one command's answer.
struct AutomationDirectory {
    /// Every Automation the selected Bots let the caller manage.
    work: Vec<AutomationView>,
    /// The Bots whose names the rows show.
    bots: Vec<BotListEntry>,
}

/// Reads Automations for one Bot or every Bot the caller can use.
async fn automation_directory(
    credential: &Credential,
    bot: Option<Id>,
) -> Result<AutomationDirectory> {
    let bots: Vec<BotListEntry> = client::command_typed(credential, CommandCall::BotList)
        .await
        .context("cannot read the Bots")?;
    let work: Vec<AutomationView> =
        client::command_typed(credential, CommandCall::AutomationList { bot })
            .await
            .context("cannot list Automations")?;

    Ok(AutomationDirectory { work, bots })
}

/// Runs one Automation command.
pub(super) async fn automation(command: AutomationCommand) -> Result<()> {
    let credential = Credential::load()?;
    match command {
        AutomationCommand::List { bot, json } => {
            let bot_id = match bot {
                Some(raw) => Some(resolve_bot(&credential, &raw).await?),
                None => None,
            };
            let directory = automation_directory(&credential, bot_id).await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&directory.work)?);
                return Ok(());
            }
            for view in &directory.work {
                println!("{}", automation_row(view, &directory.bots)?);
            }
        }
        AutomationCommand::Show { work, json } => {
            let directory = automation_directory(&credential, None).await?;
            let found = find_automation(&directory.work, work)
                .with_context(|| format!("there is no readable Automation {work}"))?;
            let history: Vec<AutomationFireView> = client::command_typed(
                &credential,
                CommandCall::AutomationHistory {
                    work,
                    limit: Some(20),
                },
            )
            .await
            .with_context(|| format!("cannot read the Firings of Automation {work}"))?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "automation": found,
                        "history": history,
                    }))?
                );
                return Ok(());
            }
            write_automation_details(
                &mut std::io::stdout().lock(),
                found,
                &directory.bots,
                &history,
            )?;
        }
        AutomationCommand::Create {
            bot,
            conversation,
            name,
            prompt,
            time_zone,
            trigger,
            json,
        } => {
            let trigger = trigger.into_trigger()?.context(
                "specify a trigger with --at, --every, --daily, --weekly, --monthly, --workdays, --watch, or --webhook",
            )?;
            let bot = resolve_bot(&credential, &bot).await?;
            let zone = time_zone.unwrap_or_else(|| "UTC".to_owned());
            let result: AutomationCreateResult = client::command_typed(
                &credential,
                CommandCall::AutomationCreate(AutomationCreate {
                    bot,
                    conversation,
                    name: name.clone(),
                    trigger: trigger.clone(),
                    prompt,
                    time_zone: Some(zone.clone()),
                }),
            )
            .await
            .context("cannot create Automation")?;
            if json {
                println!("{}", serde_json::to_string_pretty(&result)?);
                return Ok(());
            }
            println!(
                "Created Automation {} ({}).",
                result.work,
                escape_text(&name)
            );
            println!(
                "  when to run {}",
                escape_text(&automation_trigger_text(&trigger, &zone)?)
            );
            match result.next_due {
                Some(next) => println!(
                    "  next run {}",
                    automation_local_time(&next.to_string(), &zone)?
                ),
                None => println!("  next run none"),
            }
            if matches!(trigger, AutomationTrigger::Webhook(_)) {
                if let Some(auth_mode) = result.auth_mode {
                    println!("  auth {}", webhook_auth_mode_wire(auth_mode));
                }
                match result.secret_configured {
                    Some(true) => println!("  secret configured"),
                    Some(false) => println!(
                        "  secret not configured: generate one with `neha automation webhook secret {}`",
                        result.work
                    ),
                    None => {}
                }
            }
            if result.space_paused == Some(true) {
                println!("  note: Automations are currently paused in this Space");
            }
            if let Some(notice) = result.notice.as_deref() {
                println!("  note: {}", escape_text(notice));
            }
        }
        AutomationCommand::Pause { work } => {
            set_automations_paused(&credential, work, true).await?;
        }
        AutomationCommand::Resume { work } => {
            set_automations_paused(&credential, work, false).await?;
        }
        AutomationCommand::Run { work } => {
            let requested_at = Timestamp::now();
            let result: AutomationRunResult =
                client::command_typed(&credential, CommandCall::AutomationRun { work })
                    .await
                    .with_context(|| format!("cannot run Automation {work} now"))?;
            println!("Ran Automation {work}.");
            println!("  original due time = request time ({requested_at})");
            match result {
                AutomationRunResult::Fired { outcome, .. } => {
                    println!("  {}", automation_outcome_text(&outcome));
                }
                AutomationRunResult::Checking { run, .. } => {
                    println!("  checking run {run} (one Watcher check)");
                }
            }
        }
        AutomationCommand::Delete { work, yes } => {
            confirm_destructive(yes, &format!("Delete Automation {work}?"))?;
            let result: AutomationRemoveResult =
                client::command_typed(&credential, CommandCall::AutomationRemove { work })
                    .await
                    .with_context(|| format!("cannot delete Automation {work}"))?;
            if !result.removed {
                bail!("the Space did not delete Automation {work}");
            }
            println!("Deleted Automation {work}.");
        }
        AutomationCommand::Update {
            work,
            name,
            prompt,
            trigger,
            json,
        } => {
            let trigger = trigger.into_trigger()?;
            let change = AutomationUpdate {
                work,
                name,
                trigger,
                prompt,
                paused: None,
            };
            change
                .validate()
                .map_err(|error| anyhow::anyhow!("{error}"))?;
            let result: AutomationUpdateResult =
                client::command_typed(&credential, CommandCall::AutomationUpdate(change))
                    .await
                    .with_context(|| format!("cannot update Automation {work}"))?;
            if json {
                println!("{}", serde_json::to_string_pretty(&result)?);
                return Ok(());
            }
            let view = &result.work;
            println!("Updated Automation {work} ({}).", escape_text(&view.name));
            println!(
                "  when to run {}",
                escape_text(&automation_trigger_text(&view.trigger, &view.time_zone)?)
            );
            println!("  next run {}", automation_next_due(view)?);
        }
        AutomationCommand::Webhook {
            command: WebhookCommand::Secret { work, rotate, json },
        } => {
            let result: AutomationWebhookSecretResult = client::command_typed(
                &credential,
                CommandCall::AutomationWebhookSecretGenerate(AutomationWebhookSecretGenerate {
                    work,
                    rotate,
                }),
            )
            .await
            .with_context(|| format!("cannot generate the Webhook secret of Automation {work}"))?;
            if json {
                println!("{}", serde_json::to_string_pretty(&result)?);
                return Ok(());
            }
            println!(
                "Webhook secret for Automation {work} ({}):",
                webhook_auth_mode_label(result.auth_mode)
            );
            // The secret is shown exactly once and is never stored or logged
            // by the CLI; print it verbatim so it can be copied.
            println!("  secret {}", result.secret);
            if rotate {
                println!(
                    "  This secret is shown only once; the previous secret stopped working immediately."
                );
            } else {
                println!("  This secret is shown only once and cannot be read again.");
            }
            println!("  auth {}", webhook_auth_mode_wire(result.auth_mode));
            match result.endpoint_url.as_deref() {
                Some(endpoint) => println!("  endpoint {}", escape_text(endpoint)),
                None => {
                    println!("  endpoint not available: this Space has no public address");
                    println!("  fire it on this computer with `neha automation fire {work}`");
                    println!("  or enable Remote Access so external services can reach it");
                }
            }
        }
        AutomationCommand::Fire {
            work,
            text,
            payload_file,
            stdin,
            content_type,
            idempotency_key,
            wait,
            json,
        } => {
            let (payload, inferred_json) = fire_payload(text, payload_file, stdin)?;
            let content_type = fire_content_type(content_type, payload.as_deref(), inferred_json);
            let result: AutomationFireResult = client::command_typed(
                &credential,
                CommandCall::AutomationFire(AutomationFire {
                    work,
                    payload,
                    content_type,
                    idempotency_key,
                }),
            )
            .await
            .with_context(|| format!("cannot fire Automation {work}"))?;
            report_fire(&credential, work, result, wait, json).await?;
        }
    }

    Ok(())
}

/// The human name of one Webhook authentication mode.
fn webhook_auth_mode_label(mode: WebhookAuthMode) -> &'static str {
    match mode {
        WebhookAuthMode::Bearer => "Bearer token",
        WebhookAuthMode::StandardWebhooks => "Standard Webhooks (HMAC-SHA256)",
    }
}

/// The wire name of one Webhook authentication mode.
fn webhook_auth_mode_wire(mode: WebhookAuthMode) -> &'static str {
    match mode {
        WebhookAuthMode::Bearer => "bearer",
        WebhookAuthMode::StandardWebhooks => "standard_webhooks",
    }
}

/// Reads the body of `automation fire` from `--text`, `--payload-file`, or
/// `--stdin`.
///
/// The bool says whether a payload file names a JSON body by its extension.
/// Empty input is a pure signal, so it carries no body.
fn fire_payload(
    text: Option<String>,
    payload_file: Option<std::path::PathBuf>,
    stdin: bool,
) -> Result<(Option<String>, bool)> {
    if let Some(text) = text {
        return Ok(((!text.is_empty()).then_some(text), false));
    }
    if let Some(path) = payload_file {
        let bytes = std::fs::read(&path)
            .with_context(|| format!("cannot read payload file {}", path.display()))?;
        let text = String::from_utf8(bytes)
            .with_context(|| format!("payload file {} is not UTF-8", path.display()))?;
        let json = path
            .extension()
            .and_then(|extension| extension.to_str())
            .is_some_and(|extension| extension.eq_ignore_ascii_case("json"));
        return Ok(((!text.is_empty()).then_some(text), json));
    }
    if stdin {
        let mut text = String::new();
        std::io::stdin()
            .read_to_string(&mut text)
            .context("cannot read the payload from standard input")?;
        return Ok(((!text.is_empty()).then_some(text), false));
    }

    Ok((None, false))
}

/// Chooses the body media type for `automation fire`.
///
/// An explicit `--content-type` always wins. A non-empty body otherwise
/// defaults to `text/plain`, or to `application/json` when it was read from a
/// `.json` file. A pure signal carries no media type.
fn fire_content_type(
    explicit: Option<String>,
    payload: Option<&str>,
    inferred_json: bool,
) -> Option<String> {
    match explicit {
        Some(value) => Some(value),
        None if payload.is_none() => None,
        None if inferred_json => Some("application/json".to_owned()),
        None => Some("text/plain".to_owned()),
    }
}

/// Reports what one `automation fire` did, waiting for its Run when asked.
async fn report_fire(
    credential: &Credential,
    work: Id,
    result: AutomationFireResult,
    wait: bool,
    json: bool,
) -> Result<()> {
    if json && !wait {
        println!("{}", serde_json::to_string_pretty(&result)?);
        return Ok(());
    }
    match &result {
        AutomationFireResult::Fired { outcome, .. } => {
            let run = match outcome {
                AutomationOutcome::Started { run, .. } | AutomationOutcome::Checked { run } => {
                    Some(*run)
                }
                AutomationOutcome::Skipped { .. } => None,
            };
            if json {
                return match run {
                    Some(run) => wait_for_firing_run(credential, work, run, true).await,
                    None => {
                        let value =
                            firing_wait_json(work, None, None, "skipped", None, false, None);
                        println!("{}", serde_json::to_string_pretty(&value)?);
                        Ok(())
                    }
                };
            }
            println!("Fired Automation {work}.");
            println!("  {}", automation_outcome_text(outcome));
            match run {
                Some(run) if wait => wait_for_firing_run(credential, work, run, false).await,
                _ => Ok(()),
            }
        }
        AutomationFireResult::Queued { firing_id, .. } => {
            if json {
                let value =
                    firing_wait_json(work, Some(*firing_id), None, "queued", None, false, None);
                println!("{}", serde_json::to_string_pretty(&value)?);
                return Ok(());
            }
            println!("Queued firing {firing_id} for Automation {work}.");
            println!("  follow it with `neha run show {firing_id}`");
            Ok(())
        }
        AutomationFireResult::Deduplicated { firing_id, .. } => {
            if json {
                let value = firing_wait_json(
                    work,
                    Some(*firing_id),
                    None,
                    "deduplicated",
                    None,
                    false,
                    None,
                );
                println!("{}", serde_json::to_string_pretty(&value)?);
                return Ok(());
            }
            println!("Deduplicated firing {firing_id} for Automation {work}.");
            println!("  follow it with `neha run show {firing_id}`");
            Ok(())
        }
    }
}

/// Waits for one firing's Run to end and reports its reply or wait.
async fn wait_for_firing_run(credential: &Credential, work: Id, run: Id, json: bool) -> Result<()> {
    let mut progress = (!json).then_some(Progress::new(false));
    let waited = client::wait_for_run_until(
        credential,
        run,
        |view| {
            if let Some(progress) = progress.as_mut() {
                progress.observed(view);
            }
        },
        |_| true,
    )
    .await;
    let view = match waited {
        Ok(view) => view,
        Err(error) => {
            if json {
                let value = firing_wait_json(
                    work,
                    Some(run),
                    Some(run),
                    "error",
                    None,
                    false,
                    Some(&format!("{error:#}")),
                );
                println!("{}", serde_json::to_string_pretty(&value)?);
            }
            return Err(error);
        }
    };
    let status = view.status;
    if status == neha::record::RunStatus::Waiting {
        if json {
            let value = firing_wait_json(work, Some(run), Some(run), "waiting", None, true, None);
            println!("{}", serde_json::to_string_pretty(&value)?);
        } else if let Some(approval) = view.approval {
            println!("{}", waiting_advice(run, approval));
        } else if let Some(question) = view.question {
            println!(
                "run {run} is waiting for question {question}; follow it with `neha run show {run}`"
            );
        } else {
            println!("run {run} is waiting; follow it with `neha run show {run}`");
        }
        return Ok(());
    }
    let reply = if status == neha::record::RunStatus::Succeeded {
        match reply_text(credential, view.chat, &view, true).await {
            Ok(reply) => reply,
            Err(error) => {
                if json {
                    let value = firing_wait_json(
                        work,
                        Some(run),
                        Some(run),
                        "succeeded",
                        None,
                        false,
                        Some(&format!("{error:#}")),
                    );
                    println!("{}", serde_json::to_string_pretty(&value)?);
                }
                return Err(error);
            }
        }
    } else {
        None
    };
    if json {
        let value = firing_wait_json(
            work,
            Some(run),
            Some(run),
            status.as_str(),
            reply.as_deref(),
            false,
            view.error.as_deref(),
        );
        println!("{}", serde_json::to_string_pretty(&value)?);
    } else {
        if let Some(reply) = reply.as_deref() {
            println!("{reply}");
        }
        println!("  run {run} ({})", status.as_str());
        if status == neha::record::RunStatus::Cancelled {
            println!("The run was stopped before it finished.");
        }
    }
    if status == neha::record::RunStatus::Failed {
        bail!("{}", view.error.as_deref().unwrap_or("the run failed"));
    }
    Ok(())
}

/// The structured answer of `automation fire --wait --json`.
#[derive(serde::Serialize)]
struct FireWaitReport {
    work: Id,
    firing_id: Option<Id>,
    run: Option<Id>,
    status: String,
    reply_text: Option<String>,
    waiting: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

/// Builds the structured answer of `automation fire --wait --json`.
fn firing_wait_json(
    work: Id,
    firing_id: Option<Id>,
    run: Option<Id>,
    status: &str,
    reply_text: Option<&str>,
    waiting: bool,
    error: Option<&str>,
) -> FireWaitReport {
    FireWaitReport {
        work,
        firing_id,
        run,
        status: status.to_owned(),
        reply_text: reply_text.map(str::to_owned),
        waiting,
        error: error.map(str::to_owned),
    }
}

/// Parses a human interval such as `300`, `300s`, `15m`, `2h`, or `1d` into seconds.
pub(super) fn parse_interval_seconds(raw: &str) -> Result<u64> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        bail!("interval cannot be empty; use e.g. 5m, 1h, or 300s");
    }
    let (digits, multiplier) = match trimmed.as_bytes().last().copied() {
        Some(b's' | b'S') => (&trimmed[..trimmed.len() - 1], 1_u64),
        Some(b'm' | b'M') => (&trimmed[..trimmed.len() - 1], 60_u64),
        Some(b'h' | b'H') => (&trimmed[..trimmed.len() - 1], 3_600_u64),
        Some(b'd' | b'D') => (&trimmed[..trimmed.len() - 1], 86_400_u64),
        _ => (trimmed, 1_u64),
    };
    let amount = digits
        .trim()
        .parse::<u64>()
        .with_context(|| format!("{raw:?} is not a valid interval, for example 5m, 1h, or 300s"))?;
    amount
        .checked_mul(multiplier)
        .with_context(|| format!("interval {raw:?} is too large"))
}

/// Parses `DAYS:HH:MM`, for example `mon,wed,fri:09:00`.
pub(super) fn parse_weekly(raw: &str) -> Result<AutomationWeekly> {
    let (days_raw, time) = raw
        .split_once(':')
        .with_context(|| format!("{raw:?} is not DAYS:HH:MM, for example mon,wed,fri:09:00"))?;
    let time = time.trim();
    if neha::record::parse_automation_time(time).is_none() {
        bail!("{raw:?} is not DAYS:HH:MM, for example mon,wed,fri:09:00");
    }
    let mut weekdays = Vec::new();
    for part in days_raw.split(',') {
        let day = match part.trim().to_ascii_lowercase().as_str() {
            "mon" | "monday" => AutomationWeekday::Mon,
            "tue" | "tues" | "tuesday" => AutomationWeekday::Tue,
            "wed" | "wednesday" => AutomationWeekday::Wed,
            "thu" | "thur" | "thurs" | "thursday" => AutomationWeekday::Thu,
            "fri" | "friday" => AutomationWeekday::Fri,
            "sat" | "saturday" => AutomationWeekday::Sat,
            "sun" | "sunday" => AutomationWeekday::Sun,
            other => bail!("unknown weekday {other:?}; use mon, tue, wed, thu, fri, sat, or sun"),
        };
        weekdays.push(day);
    }
    let weekly = AutomationWeekly {
        weekdays,
        time: time.to_owned(),
    };
    AutomationTrigger::Schedule(AutomationSchedule {
        weekly: Some(weekly.clone()),
        ..AutomationSchedule::default()
    })
    .validate()
    .map_err(|error| anyhow::anyhow!("{error}"))?;
    Ok(weekly)
}

/// Parses `DAY:HH:MM`, for example `1:09:00` or `15:08:30`.
pub(super) fn parse_monthly(raw: &str) -> Result<AutomationMonthly> {
    let (day_raw, time) = raw
        .split_once(':')
        .with_context(|| format!("{raw:?} is not DAY:HH:MM, for example 1:09:00"))?;
    let day = day_raw
        .trim()
        .parse::<u8>()
        .with_context(|| format!("{raw:?} is not DAY:HH:MM, for example 1:09:00"))?;
    let time = time.trim();
    if neha::record::parse_automation_time(time).is_none() {
        bail!("{raw:?} is not DAY:HH:MM, for example 1:09:00");
    }
    let monthly = AutomationMonthly {
        day,
        time: time.to_owned(),
    };
    AutomationTrigger::Schedule(AutomationSchedule {
        monthly: Some(monthly.clone()),
        ..AutomationSchedule::default()
    })
    .validate()
    .map_err(|error| anyhow::anyhow!("{error}"))?;
    Ok(monthly)
}

/// Parses `CALENDAR:HH:MM` into the record's workday schedule value.
pub(super) fn parse_workdays(raw: &str) -> Result<AutomationWorkdays> {
    let (calendar, time) = raw
        .split_once(':')
        .with_context(|| format!("{raw:?} is not CALENDAR:HH:MM, for example CN:07:30"))?;
    let calendar = calendar.trim();
    let time = time.trim();
    if calendar.is_empty() || neha::record::parse_automation_time(time).is_none() {
        bail!("{raw:?} is not CALENDAR:HH:MM, for example CN:07:30");
    }
    let workdays = AutomationWorkdays {
        calendar: calendar.to_owned(),
        time: time.to_owned(),
    };
    // The record owner validates the calendar name and time together.
    AutomationTrigger::Schedule(AutomationSchedule {
        workdays: Some(workdays.clone()),
        ..AutomationSchedule::default()
    })
    .validate()
    .map_err(|error| anyhow::anyhow!("{error}"))?;
    Ok(workdays)
}

/// Pauses or resumes one Automation and prints its new next run.
async fn set_automations_paused(credential: &Credential, work: Id, paused: bool) -> Result<()> {
    let action = if paused { "pause" } else { "resume" };
    let result: AutomationUpdateResult = client::command_typed(
        credential,
        CommandCall::AutomationUpdate(AutomationUpdate {
            work,
            paused: Some(paused),
            ..AutomationUpdate::default()
        }),
    )
    .await
    .with_context(|| format!("cannot {action} Automation {work}"))?;
    let view = &result.work;
    let verb = if paused { "Paused" } else { "Resumed" };
    println!("{verb} Automation {work} ({}).", escape_text(&view.name));
    println!("  next run {}", automation_next_due(view)?);

    Ok(())
}

/// Returns one manageable Automation by identifier.
fn find_automation(work: &[AutomationView], wanted: Id) -> Option<&AutomationView> {
    work.iter().find(|view| view.work == wanted)
}

/// Formats one Automation as a single line.
fn automation_row(view: &AutomationView, bots: &[BotListEntry]) -> Result<String> {
    let bot = view.bot;

    Ok(format!(
        "{}  {} ({})  {}  {}  next run {}  {}, failures {}",
        view.work,
        escape_text(&bot_display_name(bots, bot)),
        bot,
        escape_text(&view.name),
        escape_text(&automation_when_to_run(view)?),
        automation_next_due(view)?,
        automation_state(view),
        view.failures,
    ))
}

/// Prints one Automation and its recent Firings.
fn write_automation_details(
    out: &mut impl Write,
    view: &AutomationView,
    bots: &[BotListEntry],
    history: &[AutomationFireView],
) -> Result<()> {
    let work = view.work;
    let bot = view.bot;
    let state = automation_state(view);
    writeln!(out, "Automation {work}: {state}")?;
    writeln!(
        out,
        "  bot {bot} ({})",
        escape_text(&bot_display_name(bots, bot))
    )?;
    writeln!(out, "  conversation {}", view.conversation)?;
    writeln!(out, "  name {}", escape_text(&view.name))?;
    writeln!(
        out,
        "  when to run {}",
        escape_text(&automation_when_to_run(view)?)
    )?;
    writeln!(out, "  time zone {}", view.time_zone)?;
    writeln!(out, "  next run {}", automation_next_due(view)?)?;
    writeln!(out, "  state {state}")?;
    writeln!(out, "  consecutive failures {}", view.failures)?;
    writeln!(out, "  prompt {}", escape_text(&view.prompt))?;
    writeln!(out, "  recent Firings:")?;
    if history.is_empty() {
        writeln!(out, "    none")?;
    }
    for firing in history.iter().take(20) {
        write_automation_firing(out, view, firing)?;
    }

    Ok(())
}

/// Prints one Firing's original time, outcome, and later Run result.
fn write_automation_firing(
    out: &mut impl Write,
    view: &AutomationView,
    firing: &AutomationFireView,
) -> Result<()> {
    let zone = &view.time_zone;
    let scheduled = firing.scheduled_at.to_string();
    let fired = firing.fired_at.to_string();
    let kind = match firing.outcome {
        AutomationOutcome::Started { .. } => "started",
        AutomationOutcome::Checked { .. } => "checked",
        AutomationOutcome::Skipped { .. } => "skipped",
    };
    let mut line = format!(
        "    scheduled {} [{scheduled}]  fired {} [{fired}]  {kind}",
        automation_local_time(&scheduled, zone)?,
        automation_local_time(&fired, zone)?,
    );
    let mut check = false;
    match &firing.outcome {
        AutomationOutcome::Started { run, check: found } => {
            line.push_str(&format!("  run {run}"));
            if let Some(found) = found {
                check = true;
                line.push_str(&format!("  check {found}"));
            }
        }
        AutomationOutcome::Checked { run } => line.push_str(&format!("  run {run}")),
        AutomationOutcome::Skipped { reason, .. } => {
            line.push_str(&format!("  {}", automation_skip_reason_text(*reason)));
        }
    }
    if let Some(status) = firing.run_status {
        line.push_str(&format!("  status {}", status.as_str()));
    }
    writeln!(out, "{line}")?;
    if let AutomationOutcome::Skipped { detail, .. } = &firing.outcome
        && let Some(detail) = detail.as_deref().filter(|detail| !detail.is_empty())
    {
        writeln!(out, "      detail {}", escape_text(detail))?;
    }
    if check {
        writeln!(out, "      a check found a change")?;
    }
    if let Some(error) = firing
        .run_error
        .as_deref()
        .filter(|error| !error.is_empty())
    {
        writeln!(out, "      error {}", escape_text(error))?;
    }

    Ok(())
}

/// The state an Automation row shows.
fn automation_state(view: &AutomationView) -> &'static str {
    if view.done {
        "done"
    } else if view.paused {
        "paused"
    } else {
        "active"
    }
}

/// The next due instant in the Automation's saved time zone.
fn automation_next_due(view: &AutomationView) -> Result<String> {
    match view.next_due {
        Some(next) => automation_local_time(&next.to_string(), &view.time_zone),
        None => Ok("none".to_owned()),
    }
}

/// The human sentence under `When to run`.
fn automation_when_to_run(view: &AutomationView) -> Result<String> {
    automation_trigger_text(&view.trigger, &view.time_zone)
}

/// The human sentence for one trigger in one saved time zone.
pub(super) fn automation_trigger_text(trigger: &AutomationTrigger, zone: &str) -> Result<String> {
    match trigger {
        AutomationTrigger::Schedule(schedule) => {
            if let Some(at) = schedule.at {
                return Ok(format!(
                    "Once at {}",
                    automation_local_time(&at.to_string(), zone)?
                ));
            }
            if let Some(seconds) = schedule.every_seconds {
                return Ok(format!("Every {}", automation_interval(seconds)));
            }
            if let Some(daily) = &schedule.daily {
                return Ok(format!("Every day at {}", daily.time));
            }
            if let Some(weekly) = &schedule.weekly {
                let weekdays = weekly
                    .weekdays
                    .iter()
                    .map(|day| automation_weekday_name(*day))
                    .collect::<Vec<_>>();
                return Ok(format!(
                    "Every {} at {}",
                    automation_join_words(&weekdays),
                    weekly.time
                ));
            }
            if let Some(monthly) = &schedule.monthly {
                return Ok(format!(
                    "Every month on day {} at {}",
                    monthly.day, monthly.time
                ));
            }
            if let Some(workdays) = &schedule.workdays {
                return Ok(match workdays.calendar.as_str() {
                    "CN" => format!(
                        "Chinese workdays at {} (with adjusted weekends)",
                        workdays.time
                    ),
                    other => format!("Workdays of calendar {other} at {}", workdays.time),
                });
            }
            bail!("the Automation schedule has no supported trigger")
        }
        AutomationTrigger::Watch(watch) => Ok(format!(
            "Every {}, watching {}",
            automation_interval(watch.every_seconds),
            watch.command
        )),
        AutomationTrigger::Webhook(webhook) => Ok(match webhook.auth_mode {
            WebhookAuthMode::Bearer => {
                "When an external request carries its Bearer token".to_owned()
            }
            WebhookAuthMode::StandardWebhooks => {
                "When an external request carries a valid Standard Webhooks signature".to_owned()
            }
        }),
    }
}

/// A repeating interval in the largest whole unit that fits it.
fn automation_interval(seconds: u64) -> String {
    for (unit, singular, plural) in [
        (86_400, "day", "days"),
        (3_600, "hour", "hours"),
        (60, "minute", "minutes"),
        (1, "second", "seconds"),
    ] {
        if seconds.is_multiple_of(unit) {
            let amount = seconds / unit;
            return if amount == 1 {
                format!("{amount} {singular}")
            } else {
                format!("{amount} {plural}")
            };
        }
    }

    unreachable!("one is a unit")
}

/// The English name of one recorded weekday.
fn automation_weekday_name(weekday: AutomationWeekday) -> &'static str {
    match weekday {
        AutomationWeekday::Mon => "Monday",
        AutomationWeekday::Tue => "Tuesday",
        AutomationWeekday::Wed => "Wednesday",
        AutomationWeekday::Thu => "Thursday",
        AutomationWeekday::Fri => "Friday",
        AutomationWeekday::Sat => "Saturday",
        AutomationWeekday::Sun => "Sunday",
    }
}

/// Joins weekday names as one English list.
fn automation_join_words(words: &[&str]) -> String {
    match words {
        [] => String::new(),
        [one] => (*one).to_owned(),
        [one, two] => format!("{one} and {two}"),
        _ => format!(
            "{}, and {}",
            words[..words.len() - 1].join(", "),
            words[words.len() - 1]
        ),
    }
}

/// Formats an RFC 3339 instant in a saved IANA time zone.
pub(super) fn automation_local_time(instant: &str, zone_name: &str) -> Result<String> {
    let instant: Timestamp = instant
        .parse()
        .with_context(|| format!("{instant:?} is not an Automation time"))?;
    let instant = jiff::Timestamp::from_microsecond(instant.as_microseconds())
        .context("the Automation time is outside the display range")?;
    let zone = neha::time::time_zone(zone_name)
        .with_context(|| format!("the Automation time zone {zone_name:?} is unavailable"))?;
    let local = instant.to_zoned_datetime(zone);

    Ok(format!(
        "{} ({zone_name})",
        local.strftime("%Y-%m-%d %H:%M:%S %:z")
    ))
}

/// The human reason one Firing did not start a Run.
pub(super) fn automation_skip_reason_text(reason: AutomationSkipReason) -> &'static str {
    match reason {
        AutomationSkipReason::Active => "the previous run is still active",
        AutomationSkipReason::Paused => "the Automation is paused",
        AutomationSkipReason::Stale => "the missed Firing is more than 24 hours old",
        AutomationSkipReason::Throttled => "the Space's concurrency or hourly limit is reached",
        AutomationSkipReason::AccountDisabled => "the creator's Account is disabled",
        AutomationSkipReason::BotUnavailable => "the creator can no longer use the Bot",
        AutomationSkipReason::QuotaExceeded => "the monthly quota or Space credit limit is reached",
    }
}

/// The one-line result of a manual Automation run.
fn automation_outcome_text(outcome: &AutomationOutcome) -> String {
    match outcome {
        AutomationOutcome::Started { run, check } => {
            if check.is_some() {
                format!("started run {run}; a check found a change")
            } else {
                format!("started run {run}")
            }
        }
        AutomationOutcome::Checked { run } => format!("checked run {run}"),
        AutomationOutcome::Skipped { reason, detail } => {
            let base = automation_skip_reason_text(*reason);
            match detail.as_deref().filter(|detail| !detail.is_empty()) {
                Some(detail) => format!("skipped: {base} ({})", escape_text(detail)),
                None => format!("skipped: {base}"),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trigger_parsers_handle_intervals_weekly_monthly_and_watch() {
        assert_eq!(parse_interval_seconds("5m").unwrap(), 300);
        assert_eq!(parse_interval_seconds("2h").unwrap(), 7200);
        assert_eq!(parse_interval_seconds("1d").unwrap(), 86400);
        assert_eq!(parse_interval_seconds("600s").unwrap(), 600);
        assert_eq!(parse_interval_seconds("600").unwrap(), 600);
        assert!(parse_interval_seconds("abc").is_err());

        let weekly = parse_weekly("mon,wed,fri:09:30").unwrap();
        assert_eq!(
            weekly.weekdays,
            vec![
                AutomationWeekday::Mon,
                AutomationWeekday::Wed,
                AutomationWeekday::Fri
            ]
        );
        assert_eq!(weekly.time, "09:30");
        assert!(parse_weekly("mon,mon:09:30").is_err());

        let monthly = parse_monthly("15:08:30").unwrap();
        assert_eq!(monthly.day, 15);
        assert_eq!(monthly.time, "08:30");
        assert!(parse_monthly("32:08:30").is_err());

        let watch = TriggerArgs {
            watch: Some("git status".to_owned()),
            watch_every: Some("10m".to_owned()),
            ..TriggerArgs::default()
        }
        .into_trigger()
        .unwrap()
        .unwrap();
        assert_eq!(
            watch,
            AutomationTrigger::Watch(AutomationWatch {
                command: "git status".to_owned(),
                every_seconds: 600,
            })
        );
    }

    #[test]
    fn webhook_trigger_parses_bearer_and_standard_webhooks() {
        let bearer = TriggerArgs {
            webhook: true,
            ..TriggerArgs::default()
        }
        .into_trigger()
        .unwrap()
        .unwrap();
        assert_eq!(
            bearer,
            AutomationTrigger::Webhook(AutomationWebhook {
                auth_mode: WebhookAuthMode::Bearer,
            })
        );

        let standard = TriggerArgs {
            webhook: true,
            auth: Some("standard-webhooks".to_owned()),
            ..TriggerArgs::default()
        }
        .into_trigger()
        .unwrap()
        .unwrap();
        assert_eq!(
            standard,
            AutomationTrigger::Webhook(AutomationWebhook {
                auth_mode: WebhookAuthMode::StandardWebhooks,
            })
        );

        assert!(TriggerArgs::default().into_trigger().unwrap().is_none());
    }

    #[test]
    fn fire_payload_reads_files_and_defaults_the_media_type() {
        let (payload, inferred) = fire_payload(Some(String::new()), None, false).unwrap();
        assert_eq!((payload, inferred), (None, false));
        assert_eq!(fire_content_type(None, None, false), None);
        assert_eq!(
            fire_content_type(None, Some("hello"), false),
            Some("text/plain".to_owned())
        );
        assert_eq!(
            fire_content_type(None, Some("{}"), true),
            Some("application/json".to_owned())
        );
        assert_eq!(
            fire_content_type(Some("text/plain".to_owned()), Some("{}"), true),
            Some("text/plain".to_owned())
        );

        let directory = tempfile::tempdir().unwrap();
        let payload_file = directory.path().join("payload.json");
        std::fs::write(&payload_file, "{\"release\":42}").unwrap();
        let (payload, inferred) = fire_payload(None, Some(payload_file), false).unwrap();
        assert_eq!(payload.as_deref(), Some("{\"release\":42}"));
        assert!(inferred);

        let error =
            fire_payload(None, Some(directory.path().join("missing.json")), false).unwrap_err();
        assert!(
            error.to_string().contains("cannot read payload file"),
            "{error}"
        );
    }
}
