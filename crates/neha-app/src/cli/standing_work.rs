//! The `neha automation` command family, with `standing-work` as its alias.
//!
//! The record calls an Automation "Standing Work", and the printed lines keep
//! that word so scripts that read them stay unchanged.

use std::io::Write;

use anyhow::{Context as _, Result, bail};
use clap::Subcommand;
use neha::id::Id;
use neha::record::{
    StandingOutcome, StandingSchedule, StandingSkipReason, StandingTrigger, StandingWeekday,
    StandingWorkUpdate, StandingWorkdays,
};
use neha::surface::CommandCall;
use neha::time::Timestamp;
use neha_record::state::{StandingWorkFireView, StandingWorkView};
use neha_space::commands::responses::{
    BotListEntry, StandingWorkRemoveResult, StandingWorkRunResult, StandingWorkUpdateResult,
};

use super::escape_text;
use crate::client::{self, Credential};

#[derive(Subcommand)]
pub(super) enum StandingWorkCommand {
    /// List Automations you may manage.
    List {
        /// Only this Bot's Automations.
        #[arg(long)]
        bot: Option<Id>,
    },
    /// Show one Automation and its recent 20 Firings.
    Show {
        /// The Automation identifier.
        work: Id,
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
    },
    /// Change one Automation to a workday calendar schedule.
    Update {
        /// The Automation identifier.
        work: Id,
        /// A workday schedule as `CALENDAR:HH:MM`, for example `CN:07:30`.
        #[arg(long)]
        workdays: String,
    },
}

/// The Bot name a row shows, or its identifier when the Bot is gone.
fn bot_display_name(bots: &[BotListEntry], bot: Id) -> String {
    bots.iter()
        .find(|entry| entry.bot.id == bot)
        .map(|entry| entry.bot.name.clone())
        .unwrap_or_else(|| bot.to_string())
}

/// The Standing Work and Bot names needed to render one command's answer.
struct StandingWorkDirectory {
    /// Every Standing Work the selected Bots let the caller manage.
    work: Vec<StandingWorkView>,
    /// The Bots whose names the rows show.
    bots: Vec<BotListEntry>,
}

/// Reads Standing Work for one Bot or every Bot the caller can use.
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
            .context("cannot list Standing Work")?;

    Ok(StandingWorkDirectory { work, bots })
}

/// Runs one Standing Work command.
pub(super) async fn standing_work(command: StandingWorkCommand) -> Result<()> {
    let credential = Credential::load()?;
    match command {
        StandingWorkCommand::List { bot } => {
            let directory = standing_work_directory(&credential, bot).await?;
            for view in &directory.work {
                println!("{}", standing_work_row(view, &directory.bots)?);
            }
        }
        StandingWorkCommand::Show { work } => {
            let directory = standing_work_directory(&credential, None).await?;
            let found = find_standing_work(&directory.work, work)
                .with_context(|| format!("there is no readable Standing Work {work}"))?;
            let history: Vec<StandingWorkFireView> = client::command_typed(
                &credential,
                CommandCall::StandingWorkHistory {
                    work,
                    limit: Some(20),
                },
            )
            .await
            .with_context(|| format!("cannot read the Firings of Standing Work {work}"))?;
            write_standing_work_details(
                &mut std::io::stdout().lock(),
                found,
                &directory.bots,
                &history,
            )?;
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
                    .with_context(|| format!("cannot run Standing Work {work} now"))?;
            println!("Ran Standing Work {work}.");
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
        StandingWorkCommand::Delete { work } => {
            let result: StandingWorkRemoveResult =
                client::command_typed(&credential, CommandCall::StandingWorkRemove { work })
                    .await
                    .with_context(|| format!("cannot delete Standing Work {work}"))?;
            if !result.removed {
                bail!("the Space did not delete Standing Work {work}");
            }
            println!("Deleted Standing Work {work}.");
        }
        StandingWorkCommand::Update { work, workdays } => {
            let workdays = parse_workdays(&workdays)?;
            let trigger = StandingTrigger::Schedule(StandingSchedule {
                workdays: Some(workdays),
                ..StandingSchedule::default()
            });
            let change = StandingWorkUpdate {
                work,
                trigger: Some(trigger),
                ..StandingWorkUpdate::default()
            };
            change
                .validate()
                .map_err(|error| anyhow::anyhow!("{error}"))?;
            let result: StandingWorkUpdateResult =
                client::command_typed(&credential, CommandCall::StandingWorkUpdate(change))
                    .await
                    .with_context(|| format!("cannot update Standing Work {work}"))?;
            let view = &result.work;
            println!(
                "Updated Standing Work {work} ({}).",
                escape_text(&view.name)
            );
            println!(
                "  when to run {}",
                escape_text(&standing_trigger_text(&view.trigger, &view.time_zone)?)
            );
            println!("  next run {}", standing_next_due(view)?);
        }
    }

    Ok(())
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

/// Pauses or resumes one Standing Work and prints its new next run.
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
    .with_context(|| format!("cannot {action} Standing Work {work}"))?;
    let view = &result.work;
    let verb = if paused { "Paused" } else { "Resumed" };
    println!("{verb} Standing Work {work} ({}).", escape_text(&view.name));
    println!("  next run {}", standing_next_due(view)?);

    Ok(())
}

/// Returns one manageable Standing Work by identifier.
fn find_standing_work(work: &[StandingWorkView], wanted: Id) -> Option<&StandingWorkView> {
    work.iter().find(|view| view.work == wanted)
}

/// Formats one Standing Work as a single line.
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

/// Prints one Standing Work and its recent Firings.
fn write_standing_work_details(
    out: &mut impl Write,
    view: &StandingWorkView,
    bots: &[BotListEntry],
    history: &[StandingWorkFireView],
) -> Result<()> {
    let work = view.work;
    let bot = view.bot;
    let state = standing_work_state(view);
    writeln!(out, "Standing Work {work}: {state}")?;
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

/// The state a Standing Work row shows.
fn standing_work_state(view: &StandingWorkView) -> &'static str {
    if view.done {
        "done"
    } else if view.paused {
        "paused"
    } else {
        "active"
    }
}

/// The next due instant in the Standing Work's saved time zone.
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
            bail!("the Standing Work schedule has no supported trigger")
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
        .with_context(|| format!("{instant:?} is not a Standing Work time"))?;
    let instant = jiff::Timestamp::from_microsecond(instant.as_microseconds())
        .context("the Standing Work time is outside the display range")?;
    let zone = neha::time::time_zone(zone_name)
        .with_context(|| format!("the Standing Work time zone {zone_name:?} is unavailable"))?;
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
        StandingSkipReason::Paused => "the Standing Work is paused",
        StandingSkipReason::Stale => "the missed Firing is more than 24 hours old",
        StandingSkipReason::Throttled => "the Space's concurrency or hourly limit is reached",
        StandingSkipReason::AccountDisabled => "the creator's Account is disabled",
        StandingSkipReason::BotUnavailable => "the creator can no longer use the Bot",
        StandingSkipReason::QuotaExceeded => "the monthly quota or Space credit limit is reached",
    }
}

/// The one-line result of a manual Standing Work run.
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
