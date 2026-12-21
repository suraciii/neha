//! The `neha automation` command family, with `standing-work` as its alias.

use std::io::Write;

use anyhow::{Context as _, Result, bail};
use clap::{Args, Subcommand};
use neha::id::Id;
use neha::record::{
    StandingDaily, StandingMonthly, StandingOutcome, StandingSchedule, StandingSkipReason,
    StandingTrigger, StandingWatch, StandingWeekday, StandingWeekly, StandingWorkUpdate,
    StandingWorkdays,
};
use neha::surface::{CommandCall, StandingWorkCreate};
use neha::time::Timestamp;
use neha_record::state::{StandingWorkFireView, StandingWorkView};
use neha_space::commands::responses::{
    BotListEntry, StandingWorkCreateResult, StandingWorkRemoveResult, StandingWorkRunResult,
    StandingWorkUpdateResult,
};

use super::escape_text;
use super::resolve::{confirm_destructive, resolve_bot};
use crate::client::{self, Credential};

/// Trigger options shared by `automation create` and `automation update`.
#[derive(Args, Default)]
pub(super) struct TriggerArgs {
    /// Run once at this RFC 3339 instant, for example `2026-12-31T09:00:00Z`.
    #[arg(long, value_name = "RFC3339", conflicts_with_all = ["every", "daily", "weekly", "monthly", "workdays", "watch", "watch_every"])]
    pub(super) at: Option<String>,
    /// Repeat every interval (at least 5m), for example `15m`, `1h`, or `300s`.
    #[arg(long, value_name = "DURATION", conflicts_with_all = ["at", "daily", "weekly", "monthly", "workdays", "watch", "watch_every"])]
    pub(super) every: Option<String>,
    /// Run every day at `HH:MM` in the Automation's time zone.
    #[arg(long, value_name = "HH:MM", conflicts_with_all = ["at", "every", "weekly", "monthly", "workdays", "watch", "watch_every"])]
    pub(super) daily: Option<String>,
    /// Run on selected weekdays as `DAYS:HH:MM`, for example `mon,wed,fri:09:00`.
    #[arg(long, value_name = "DAYS:HH:MM", conflicts_with_all = ["at", "every", "daily", "monthly", "workdays", "watch", "watch_every"])]
    pub(super) weekly: Option<String>,
    /// Run monthly as `DAY:HH:MM`, for example `1:09:00` or `15:08:30`.
    #[arg(long, value_name = "DAY:HH:MM", conflicts_with_all = ["at", "every", "daily", "weekly", "workdays", "watch", "watch_every"])]
    pub(super) monthly: Option<String>,
    /// Run on statutory workdays as `CALENDAR:HH:MM`, for example `CN:07:30`.
    #[arg(long, value_name = "CALENDAR:HH:MM", conflicts_with_all = ["at", "every", "daily", "weekly", "monthly", "watch", "watch_every"])]
    pub(super) workdays: Option<String>,
    /// Watch a shell command and trigger only when its output changes.
    #[arg(long, value_name = "COMMAND", conflicts_with_all = ["at", "every", "daily", "weekly", "monthly", "workdays"])]
    pub(super) watch: Option<String>,
    /// Interval between Watcher checks (at least 5m, defaults to 5m with --watch).
    #[arg(long, value_name = "DURATION", requires = "watch")]
    pub(super) watch_every: Option<String>,
}

impl TriggerArgs {
    pub(super) fn into_trigger(self) -> Result<Option<StandingTrigger>> {
        if let Some(at) = self.at {
            let instant: Timestamp = at
                .trim()
                .parse()
                .with_context(|| format!("{at:?} is not an RFC 3339 timestamp"))?;
            let trigger = StandingTrigger::Schedule(StandingSchedule {
                at: Some(instant),
                ..StandingSchedule::default()
            });
            trigger.validate().map_err(|e| anyhow::anyhow!("{e}"))?;
            return Ok(Some(trigger));
        }
        if let Some(every) = self.every {
            let seconds = parse_interval_seconds(&every)?;
            let trigger = StandingTrigger::Schedule(StandingSchedule {
                every_seconds: Some(seconds),
                ..StandingSchedule::default()
            });
            trigger.validate().map_err(|e| anyhow::anyhow!("{e}"))?;
            return Ok(Some(trigger));
        }
        if let Some(daily) = self.daily {
            let time = daily.trim().to_owned();
            let trigger = StandingTrigger::Schedule(StandingSchedule {
                daily: Some(StandingDaily { time }),
                ..StandingSchedule::default()
            });
            trigger.validate().map_err(|e| anyhow::anyhow!("{e}"))?;
            return Ok(Some(trigger));
        }
        if let Some(weekly) = self.weekly {
            let weekly = parse_weekly(&weekly)?;
            let trigger = StandingTrigger::Schedule(StandingSchedule {
                weekly: Some(weekly),
                ..StandingSchedule::default()
            });
            trigger.validate().map_err(|e| anyhow::anyhow!("{e}"))?;
            return Ok(Some(trigger));
        }
        if let Some(monthly) = self.monthly {
            let monthly = parse_monthly(&monthly)?;
            let trigger = StandingTrigger::Schedule(StandingSchedule {
                monthly: Some(monthly),
                ..StandingSchedule::default()
            });
            trigger.validate().map_err(|e| anyhow::anyhow!("{e}"))?;
            return Ok(Some(trigger));
        }
        if let Some(workdays) = self.workdays {
            let workdays = parse_workdays(&workdays)?;
            let trigger = StandingTrigger::Schedule(StandingSchedule {
                workdays: Some(workdays),
                ..StandingSchedule::default()
            });
            trigger.validate().map_err(|e| anyhow::anyhow!("{e}"))?;
            return Ok(Some(trigger));
        }
        if let Some(command) = self.watch {
            let every_seconds = match self.watch_every {
                Some(raw) => parse_interval_seconds(&raw)?,
                None => neha::record::MIN_STANDING_INTERVAL_SECONDS,
            };
            let trigger = StandingTrigger::Watch(StandingWatch {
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
pub(super) enum StandingWorkCommand {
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
    /// Create a scheduled or Watcher Automation for a Bot.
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
    /// Change an Automation's name, prompt, or schedule/Watcher trigger.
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
}

/// The Bot name a row shows, or its identifier when the Bot is gone.
fn bot_display_name(bots: &[BotListEntry], bot: Id) -> String {
    bots.iter()
        .find(|entry| entry.bot.id == bot)
        .map(|entry| entry.bot.name.clone())
        .unwrap_or_else(|| bot.to_string())
}

/// The Automations and Bot names needed to render one command's answer.
struct StandingWorkDirectory {
    /// Every Automation the selected Bots let the caller manage.
    work: Vec<StandingWorkView>,
    /// The Bots whose names the rows show.
    bots: Vec<BotListEntry>,
}

/// Reads Automations for one Bot or every Bot the caller can use.
async fn standing_work_directory(
    credential: &Credential,
    bot: Option<Id>,
) -> Result<StandingWorkDirectory> {
    let bots: Vec<BotListEntry> = client::command_typed(credential, CommandCall::BotList)
        .await
        .context("cannot read the Bots")?;
    let work: Vec<StandingWorkView> =
        client::command_typed(credential, CommandCall::StandingWorkList { bot })
            .await
            .context("cannot list Automations")?;

    Ok(StandingWorkDirectory { work, bots })
}

/// Runs one Automation command.
pub(super) async fn standing_work(command: StandingWorkCommand) -> Result<()> {
    let credential = Credential::load()?;
    match command {
        StandingWorkCommand::List { bot, json } => {
            let bot_id = match bot {
                Some(raw) => Some(resolve_bot(&credential, &raw).await?),
                None => None,
            };
            let directory = standing_work_directory(&credential, bot_id).await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&directory.work)?);
                return Ok(());
            }
            for view in &directory.work {
                println!("{}", standing_work_row(view, &directory.bots)?);
            }
        }
        StandingWorkCommand::Show { work, json } => {
            let directory = standing_work_directory(&credential, None).await?;
            let found = find_standing_work(&directory.work, work)
                .with_context(|| format!("there is no readable Automation {work}"))?;
            let history: Vec<StandingWorkFireView> = client::command_typed(
                &credential,
                CommandCall::StandingWorkHistory {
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
            write_standing_work_details(
                &mut std::io::stdout().lock(),
                found,
                &directory.bots,
                &history,
            )?;
        }
        StandingWorkCommand::Create {
            bot,
            conversation,
            name,
            prompt,
            time_zone,
            trigger,
            json,
        } => {
            let trigger = trigger.into_trigger()?.context(
                "specify a trigger with --at, --every, --daily, --weekly, --monthly, --workdays, or --watch",
            )?;
            let bot = resolve_bot(&credential, &bot).await?;
            let zone = time_zone.unwrap_or_else(|| "UTC".to_owned());
            let result: StandingWorkCreateResult = client::command_typed(
                &credential,
                CommandCall::StandingWorkCreate(StandingWorkCreate {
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
                escape_text(&standing_trigger_text(&trigger, &zone)?)
            );
            match result.next_due {
                Some(next) => println!(
                    "  next run {}",
                    standing_local_time(&next.to_string(), &zone)?
                ),
                None => println!("  next run none"),
            }
            if result.space_paused == Some(true) {
                println!("  note: Automations are currently paused in this Space");
            }
            if let Some(notice) = result.notice.as_deref() {
                println!("  note: {}", escape_text(notice));
            }
        }
        StandingWorkCommand::Pause { work } => {
            set_standing_work_paused(&credential, work, true).await?;
        }
        StandingWorkCommand::Resume { work } => {
            set_standing_work_paused(&credential, work, false).await?;
        }
        StandingWorkCommand::Run { work } => {
            let requested_at = Timestamp::now();
            let result: StandingWorkRunResult =
                client::command_typed(&credential, CommandCall::StandingWorkRun { work })
                    .await
                    .with_context(|| format!("cannot run Automation {work} now"))?;
            println!("Ran Automation {work}.");
            println!("  original due time = request time ({requested_at})");
            match result {
                StandingWorkRunResult::Fired { outcome, .. } => {
                    println!("  {}", standing_outcome_text(&outcome));
                }
                StandingWorkRunResult::Checking { run, .. } => {
                    println!("  checking run {run} (one Watcher check)");
                }
            }
        }
        StandingWorkCommand::Delete { work, yes } => {
            confirm_destructive(yes, &format!("Delete Automation {work}?"))?;
            let result: StandingWorkRemoveResult =
                client::command_typed(&credential, CommandCall::StandingWorkRemove { work })
                    .await
                    .with_context(|| format!("cannot delete Automation {work}"))?;
            if !result.removed {
                bail!("the Space did not delete Automation {work}");
            }
            println!("Deleted Automation {work}.");
        }
        StandingWorkCommand::Update {
            work,
            name,
            prompt,
            trigger,
            json,
        } => {
            let trigger = trigger.into_trigger()?;
            let change = StandingWorkUpdate {
                work,
                name,
                trigger,
                prompt,
                paused: None,
            };
            change
                .validate()
                .map_err(|error| anyhow::anyhow!("{error}"))?;
            let result: StandingWorkUpdateResult =
                client::command_typed(&credential, CommandCall::StandingWorkUpdate(change))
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
                escape_text(&standing_trigger_text(&view.trigger, &view.time_zone)?)
            );
            println!("  next run {}", standing_next_due(view)?);
        }
    }

    Ok(())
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
pub(super) fn parse_weekly(raw: &str) -> Result<StandingWeekly> {
    let (days_raw, time) = raw
        .split_once(':')
        .with_context(|| format!("{raw:?} is not DAYS:HH:MM, for example mon,wed,fri:09:00"))?;
    let time = time.trim();
    if neha::record::parse_standing_time(time).is_none() {
        bail!("{raw:?} is not DAYS:HH:MM, for example mon,wed,fri:09:00");
    }
    let mut weekdays = Vec::new();
    for part in days_raw.split(',') {
        let day = match part.trim().to_ascii_lowercase().as_str() {
            "mon" | "monday" => StandingWeekday::Mon,
            "tue" | "tues" | "tuesday" => StandingWeekday::Tue,
            "wed" | "wednesday" => StandingWeekday::Wed,
            "thu" | "thur" | "thurs" | "thursday" => StandingWeekday::Thu,
            "fri" | "friday" => StandingWeekday::Fri,
            "sat" | "saturday" => StandingWeekday::Sat,
            "sun" | "sunday" => StandingWeekday::Sun,
            other => bail!("unknown weekday {other:?}; use mon, tue, wed, thu, fri, sat, or sun"),
        };
        weekdays.push(day);
    }
    let weekly = StandingWeekly {
        weekdays,
        time: time.to_owned(),
    };
    StandingTrigger::Schedule(StandingSchedule {
        weekly: Some(weekly.clone()),
        ..StandingSchedule::default()
    })
    .validate()
    .map_err(|error| anyhow::anyhow!("{error}"))?;
    Ok(weekly)
}

/// Parses `DAY:HH:MM`, for example `1:09:00` or `15:08:30`.
pub(super) fn parse_monthly(raw: &str) -> Result<StandingMonthly> {
    let (day_raw, time) = raw
        .split_once(':')
        .with_context(|| format!("{raw:?} is not DAY:HH:MM, for example 1:09:00"))?;
    let day = day_raw
        .trim()
        .parse::<u8>()
        .with_context(|| format!("{raw:?} is not DAY:HH:MM, for example 1:09:00"))?;
    let time = time.trim();
    if neha::record::parse_standing_time(time).is_none() {
        bail!("{raw:?} is not DAY:HH:MM, for example 1:09:00");
    }
    let monthly = StandingMonthly {
        day,
        time: time.to_owned(),
    };
    StandingTrigger::Schedule(StandingSchedule {
        monthly: Some(monthly.clone()),
        ..StandingSchedule::default()
    })
    .validate()
    .map_err(|error| anyhow::anyhow!("{error}"))?;
    Ok(monthly)
}

/// Parses `CALENDAR:HH:MM` into the record's workday schedule value.
pub(super) fn parse_workdays(raw: &str) -> Result<StandingWorkdays> {
    let (calendar, time) = raw
        .split_once(':')
        .with_context(|| format!("{raw:?} is not CALENDAR:HH:MM, for example CN:07:30"))?;
    let calendar = calendar.trim();
    let time = time.trim();
    if calendar.is_empty() || neha::record::parse_standing_time(time).is_none() {
        bail!("{raw:?} is not CALENDAR:HH:MM, for example CN:07:30");
    }
    let workdays = StandingWorkdays {
        calendar: calendar.to_owned(),
        time: time.to_owned(),
    };
    // The record owner validates the calendar name and time together.
    StandingTrigger::Schedule(StandingSchedule {
        workdays: Some(workdays.clone()),
        ..StandingSchedule::default()
    })
    .validate()
    .map_err(|error| anyhow::anyhow!("{error}"))?;
    Ok(workdays)
}

/// Pauses or resumes one Automation and prints its new next run.
async fn set_standing_work_paused(credential: &Credential, work: Id, paused: bool) -> Result<()> {
    let action = if paused { "pause" } else { "resume" };
    let result: StandingWorkUpdateResult = client::command_typed(
        credential,
        CommandCall::StandingWorkUpdate(StandingWorkUpdate {
            work,
            paused: Some(paused),
            ..StandingWorkUpdate::default()
        }),
    )
    .await
    .with_context(|| format!("cannot {action} Automation {work}"))?;
    let view = &result.work;
    let verb = if paused { "Paused" } else { "Resumed" };
    println!("{verb} Automation {work} ({}).", escape_text(&view.name));
    println!("  next run {}", standing_next_due(view)?);

    Ok(())
}

/// Returns one manageable Automation by identifier.
fn find_standing_work(work: &[StandingWorkView], wanted: Id) -> Option<&StandingWorkView> {
    work.iter().find(|view| view.work == wanted)
}

/// Formats one Automation as a single line.
fn standing_work_row(view: &StandingWorkView, bots: &[BotListEntry]) -> Result<String> {
    let bot = view.bot;

    Ok(format!(
        "{}  {} ({})  {}  {}  next run {}  {}, failures {}",
        view.work,
        escape_text(&bot_display_name(bots, bot)),
        bot,
        escape_text(&view.name),
        escape_text(&standing_when_to_run(view)?),
        standing_next_due(view)?,
        standing_work_state(view),
        view.failures,
    ))
}

/// Prints one Automation and its recent Firings.
fn write_standing_work_details(
    out: &mut impl Write,
    view: &StandingWorkView,
    bots: &[BotListEntry],
    history: &[StandingWorkFireView],
) -> Result<()> {
    let work = view.work;
    let bot = view.bot;
    let state = standing_work_state(view);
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
        escape_text(&standing_when_to_run(view)?)
    )?;
    writeln!(out, "  time zone {}", view.time_zone)?;
    writeln!(out, "  next run {}", standing_next_due(view)?)?;
    writeln!(out, "  state {state}")?;
    writeln!(out, "  consecutive failures {}", view.failures)?;
    writeln!(out, "  prompt {}", escape_text(&view.prompt))?;
    writeln!(out, "  recent Firings:")?;
    if history.is_empty() {
        writeln!(out, "    none")?;
    }
    for firing in history.iter().take(20) {
        write_standing_firing(out, view, firing)?;
    }

    Ok(())
}

/// Prints one Firing's original time, outcome, and later Run result.
fn write_standing_firing(
    out: &mut impl Write,
    view: &StandingWorkView,
    firing: &StandingWorkFireView,
) -> Result<()> {
    let zone = &view.time_zone;
    let scheduled = firing.scheduled_at.to_string();
    let fired = firing.fired_at.to_string();
    let kind = match firing.outcome {
        StandingOutcome::Started { .. } => "started",
        StandingOutcome::Checked { .. } => "checked",
        StandingOutcome::Skipped { .. } => "skipped",
    };
    let mut line = format!(
        "    scheduled {} [{scheduled}]  fired {} [{fired}]  {kind}",
        standing_local_time(&scheduled, zone)?,
        standing_local_time(&fired, zone)?,
    );
    let mut check = false;
    match &firing.outcome {
        StandingOutcome::Started { run, check: found } => {
            line.push_str(&format!("  run {run}"));
            if let Some(found) = found {
                check = true;
                line.push_str(&format!("  check {found}"));
            }
        }
        StandingOutcome::Checked { run } => line.push_str(&format!("  run {run}")),
        StandingOutcome::Skipped { reason, .. } => {
            line.push_str(&format!("  {}", standing_skip_reason_text(*reason)));
        }
    }
    if let Some(status) = firing.run_status {
        line.push_str(&format!("  status {}", status.as_str()));
    }
    writeln!(out, "{line}")?;
    if let StandingOutcome::Skipped { detail, .. } = &firing.outcome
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
fn standing_work_state(view: &StandingWorkView) -> &'static str {
    if view.done {
        "done"
    } else if view.paused {
        "paused"
    } else {
        "active"
    }
}

/// The next due instant in the Automation's saved time zone.
fn standing_next_due(view: &StandingWorkView) -> Result<String> {
    match view.next_due {
        Some(next) => standing_local_time(&next.to_string(), &view.time_zone),
        None => Ok("none".to_owned()),
    }
}

/// The human sentence under `When to run`.
fn standing_when_to_run(view: &StandingWorkView) -> Result<String> {
    standing_trigger_text(&view.trigger, &view.time_zone)
}

/// The human sentence for one trigger in one saved time zone.
pub(super) fn standing_trigger_text(trigger: &StandingTrigger, zone: &str) -> Result<String> {
    match trigger {
        StandingTrigger::Schedule(schedule) => {
            if let Some(at) = schedule.at {
                return Ok(format!(
                    "Once at {}",
                    standing_local_time(&at.to_string(), zone)?
                ));
            }
            if let Some(seconds) = schedule.every_seconds {
                return Ok(format!("Every {}", standing_interval(seconds)));
            }
            if let Some(daily) = &schedule.daily {
                return Ok(format!("Every day at {}", daily.time));
            }
            if let Some(weekly) = &schedule.weekly {
                let weekdays = weekly
                    .weekdays
                    .iter()
                    .map(|day| standing_weekday_name(*day))
                    .collect::<Vec<_>>();
                return Ok(format!(
                    "Every {} at {}",
                    standing_join_words(&weekdays),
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
        StandingTrigger::Watch(watch) => Ok(format!(
            "Every {}, watching {}",
            standing_interval(watch.every_seconds),
            watch.command
        )),
    }
}

/// A repeating interval in the largest whole unit that fits it.
fn standing_interval(seconds: u64) -> String {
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
fn standing_weekday_name(weekday: StandingWeekday) -> &'static str {
    match weekday {
        StandingWeekday::Mon => "Monday",
        StandingWeekday::Tue => "Tuesday",
        StandingWeekday::Wed => "Wednesday",
        StandingWeekday::Thu => "Thursday",
        StandingWeekday::Fri => "Friday",
        StandingWeekday::Sat => "Saturday",
        StandingWeekday::Sun => "Sunday",
    }
}

/// Joins weekday names as one English list.
fn standing_join_words(words: &[&str]) -> String {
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
pub(super) fn standing_local_time(instant: &str, zone_name: &str) -> Result<String> {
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
pub(super) fn standing_skip_reason_text(reason: StandingSkipReason) -> &'static str {
    match reason {
        StandingSkipReason::Active => "the previous run is still active",
        StandingSkipReason::Paused => "the Automation is paused",
        StandingSkipReason::Stale => "the missed Firing is more than 24 hours old",
        StandingSkipReason::Throttled => "the Space's concurrency or hourly limit is reached",
        StandingSkipReason::AccountDisabled => "the creator's Account is disabled",
        StandingSkipReason::BotUnavailable => "the creator can no longer use the Bot",
        StandingSkipReason::QuotaExceeded => "the monthly quota or Space credit limit is reached",
    }
}

/// The one-line result of a manual Automation run.
fn standing_outcome_text(outcome: &StandingOutcome) -> String {
    match outcome {
        StandingOutcome::Started { run, check } => {
            if check.is_some() {
                format!("started run {run}; a check found a change")
            } else {
                format!("started run {run}")
            }
        }
        StandingOutcome::Checked { run } => format!("checked run {run}"),
        StandingOutcome::Skipped { reason, detail } => {
            let base = standing_skip_reason_text(*reason);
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
                StandingWeekday::Mon,
                StandingWeekday::Wed,
                StandingWeekday::Fri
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
            StandingTrigger::Watch(StandingWatch {
                command: "git status".to_owned(),
                every_seconds: 600,
            })
        );
    }
}
