//! The `neha standing-work` command family.

use std::io::Write;

use anyhow::{Context as _, Result, bail};
use clap::Subcommand;
use neha::id::Id;
use neha::record::StandingWorkUpdate;
use neha::surface::CommandCall;
use neha::time::Timestamp;
use serde_json::Value;

use super::{entity_id, escape_text, find_entity, id_of, text_of};
use crate::client::{self, Credential};

#[derive(Subcommand)]
pub(super) enum StandingWorkCommand {
    /// List Standing Work you may manage.
    List {
        /// Only this Bot's Standing Work.
        #[arg(long)]
        bot: Option<Id>,
    },
    /// Show one Standing Work and its recent 20 Firings.
    Show {
        /// The Standing Work identifier.
        work: Id,
    },
    /// Pause one Standing Work; only its creator or the Bot owner may.
    Pause {
        /// The Standing Work identifier.
        work: Id,
    },
    /// Resume one Standing Work; only its creator or the Bot owner may.
    Resume {
        /// The Standing Work identifier.
        work: Id,
    },
    /// Run one Standing Work now; a Watcher performs one check.
    Run {
        /// The Standing Work identifier.
        work: Id,
    },
    /// Delete one Standing Work; only its creator or the Bot owner may.
    Delete {
        /// The Standing Work identifier.
        work: Id,
    },
}

/// The Bot name a row shows, or its identifier when the Bot is gone.
fn bot_display_name(bots: &Value, bot: Id) -> Result<String> {
    Ok(find_entity(bots, "id", bot)?
        .and_then(|view| view["name"].as_str().map(str::to_owned))
        .unwrap_or_else(|| bot.to_string()))
}

/// The Standing Work and Bot names needed to render one command's answer.
struct StandingWorkDirectory {
    /// Every Standing Work the selected Bots let the caller manage.
    work: Vec<Value>,
    /// The Bots whose names the rows show.
    bots: Value,
}

/// Reads Standing Work for one Bot or every Bot the caller can use.
async fn standing_work_directory(
    credential: &Credential,
    bot: Option<Id>,
) -> Result<StandingWorkDirectory> {
    let bots = client::command(credential, CommandCall::BotList)
        .await
        .context("cannot read the Bots")?;
    let ids = match bot {
        Some(bot) => vec![bot],
        None => bots
            .as_array()
            .context("no Bots in the answer")?
            .iter()
            .map(|bot| id_of(bot, "id"))
            .collect::<Result<Vec<_>>>()?,
    };
    let mut work = Vec::new();
    for bot in ids {
        let listed = client::command(credential, CommandCall::StandingWorkList { bot })
            .await
            .with_context(|| format!("cannot list Standing Work for Bot {bot}"))?;
        work.extend(
            listed
                .as_array()
                .context("no Standing Work in the answer")?
                .iter()
                .cloned(),
        );
    }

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
            let found = find_standing_work(&directory.work, work)?
                .with_context(|| format!("there is no readable Standing Work {work}"))?;
            let history = client::command(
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
                &found,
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
            let result = client::command(&credential, CommandCall::StandingWorkRun { work })
                .await
                .with_context(|| format!("cannot run Standing Work {work} now"))?;
            println!("Ran Standing Work {work}.");
            println!("  original due time = request time ({requested_at})");
            if let Some(outcome) = result.get("outcome").filter(|outcome| !outcome.is_null()) {
                println!("  {}", standing_outcome_text(outcome)?);
            } else if result["status"].as_str() == Some("checking") {
                println!(
                    "  checking run {} (one Watcher check)",
                    id_of(&result, "run")?
                );
            } else {
                bail!("the Space did not say what Standing Work {work} did");
            }
        }
        StandingWorkCommand::Delete { work } => {
            let result = client::command(&credential, CommandCall::StandingWorkRemove { work })
                .await
                .with_context(|| format!("cannot delete Standing Work {work}"))?;
            if result["removed"].as_bool() != Some(true) {
                bail!("the Space did not delete Standing Work {work}");
            }
            println!("Deleted Standing Work {work}.");
        }
    }

    Ok(())
}

/// Pauses or resumes one Standing Work and prints its new next run.
async fn set_standing_work_paused(credential: &Credential, work: Id, paused: bool) -> Result<()> {
    let action = if paused { "pause" } else { "resume" };
    let result = client::command(
        credential,
        CommandCall::StandingWorkUpdate(StandingWorkUpdate {
            work,
            paused: Some(paused),
            ..StandingWorkUpdate::default()
        }),
    )
    .await
    .with_context(|| format!("cannot {action} Standing Work {work}"))?;
    let view = &result["work"];
    let verb = if paused { "Paused" } else { "Resumed" };
    println!(
        "{verb} Standing Work {work} ({}).",
        escape_text(text_of(view, "name")?)
    );
    println!("  next run {}", standing_next_due(view)?);

    Ok(())
}

/// Returns one manageable Standing Work by identifier.
fn find_standing_work(work: &[Value], wanted: Id) -> Result<Option<Value>> {
    let wanted = wanted.to_string();

    Ok(work
        .iter()
        .find(|view| view["work"].as_str() == Some(wanted.as_str()))
        .cloned())
}

/// Formats one Standing Work as a single line.
fn standing_work_row(view: &Value, bots: &Value) -> Result<String> {
    let bot = entity_id(view, &["bot"])?;

    Ok(format!(
        "{}  {} ({})  {}  {}  next run {}  {}, failures {}",
        entity_id(view, &["work"])?,
        escape_text(&bot_display_name(bots, bot)?),
        bot,
        escape_text(text_of(view, "name")?),
        escape_text(&standing_when_to_run(view)?),
        standing_next_due(view)?,
        standing_work_state(view),
        view["failures"].as_u64().unwrap_or_default(),
    ))
}

/// Prints one Standing Work and its recent Firings.
fn write_standing_work_details(
    out: &mut impl Write,
    view: &Value,
    bots: &Value,
    history: &Value,
) -> Result<()> {
    let work = entity_id(view, &["work"])?;
    let bot = entity_id(view, &["bot"])?;
    let state = standing_work_state(view);
    writeln!(out, "Standing Work {work}: {state}")?;
    writeln!(
        out,
        "  bot {bot} ({})",
        escape_text(&bot_display_name(bots, bot)?)
    )?;
    writeln!(
        out,
        "  conversation {}",
        entity_id(view, &["conversation"])?
    )?;
    writeln!(out, "  name {}", escape_text(text_of(view, "name")?))?;
    writeln!(
        out,
        "  when to run {}",
        escape_text(&standing_when_to_run(view)?)
    )?;
    writeln!(out, "  time zone {}", text_of(view, "time_zone")?)?;
    writeln!(out, "  next run {}", standing_next_due(view)?)?;
    writeln!(out, "  state {state}")?;
    writeln!(
        out,
        "  consecutive failures {}",
        view["failures"].as_u64().unwrap_or_default()
    )?;
    writeln!(out, "  prompt {}", escape_text(text_of(view, "prompt")?))?;
    let firings = history.as_array().context("no Firings in the answer")?;
    writeln!(out, "  recent Firings:")?;
    if firings.is_empty() {
        writeln!(out, "    none")?;
    }
    for firing in firings.iter().take(20) {
        write_standing_firing(out, view, firing)?;
    }

    Ok(())
}

/// Prints one Firing's original time, outcome, and later Run result.
fn write_standing_firing(out: &mut impl Write, view: &Value, firing: &Value) -> Result<()> {
    let zone = text_of(view, "time_zone")?;
    let scheduled = text_of(firing, "scheduled_at")?;
    let fired = text_of(firing, "fired_at")?;
    let outcome = &firing["outcome"];
    let kind = text_of(outcome, "kind")?;
    let mut line = format!(
        "    scheduled {} [{scheduled}]  fired {} [{fired}]  {kind}",
        standing_local_time(scheduled, zone)?,
        standing_local_time(fired, zone)?,
    );
    let mut check = None;
    match kind {
        "started" => {
            line.push_str(&format!("  run {}", id_of(outcome, "run")?));
            if let Some(found) = outcome.get("check").and_then(Value::as_str) {
                check = Some(found);
                line.push_str(&format!("  check {found}"));
            }
        }
        "checked" => line.push_str(&format!("  run {}", id_of(outcome, "run")?)),
        "skipped" => line.push_str(&format!(
            "  {}",
            standing_skip_reason_text(text_of(outcome, "reason")?)?
        )),
        _ => bail!("the Standing Work Firing has unknown outcome {kind:?}"),
    }
    if let Some(status) = firing["run_status"].as_str() {
        line.push_str(&format!("  status {status}"));
    }
    writeln!(out, "{line}")?;
    if kind == "skipped"
        && let Some(detail) = outcome
            .get("detail")
            .and_then(Value::as_str)
            .filter(|detail| !detail.is_empty())
    {
        writeln!(out, "      detail {}", escape_text(detail))?;
    }
    if check.is_some() {
        writeln!(out, "      a check found a change")?;
    }
    if let Some(error) = firing["run_error"]
        .as_str()
        .filter(|error| !error.is_empty())
    {
        writeln!(out, "      error {}", escape_text(error))?;
    }

    Ok(())
}

/// The state a Standing Work row shows.
fn standing_work_state(view: &Value) -> &'static str {
    if view["done"].as_bool().unwrap_or(false) {
        "done"
    } else if view["paused"].as_bool().unwrap_or(false) {
        "paused"
    } else {
        "active"
    }
}

/// The next due instant in the Standing Work's saved time zone.
fn standing_next_due(view: &Value) -> Result<String> {
    match view["next_due"].as_str() {
        Some(next) => standing_local_time(next, text_of(view, "time_zone")?),
        None => Ok("none".to_owned()),
    }
}

/// The human sentence under `When to run`.
pub(super) fn standing_when_to_run(view: &Value) -> Result<String> {
    let trigger = &view["trigger"];
    let zone = text_of(view, "time_zone")?;
    match text_of(trigger, "kind")? {
        "schedule" => {
            if let Some(at) = trigger["at"].as_str() {
                return Ok(format!("Once at {}", standing_local_time(at, zone)?));
            }
            if let Some(seconds) = trigger["every_seconds"].as_u64() {
                return Ok(format!("Every {}", standing_interval(seconds)));
            }
            if let Some(daily) = trigger.get("daily") {
                return Ok(format!("Every day at {}", text_of(daily, "time")?));
            }
            if let Some(weekly) = trigger.get("weekly") {
                let weekdays = weekly["weekdays"]
                    .as_array()
                    .context("the weekly Standing Work has no weekdays")?
                    .iter()
                    .map(|day| {
                        standing_weekday_name(day.as_str().context("a weekday is not text")?)
                    })
                    .collect::<Result<Vec<_>>>()?;
                return Ok(format!(
                    "Every {} at {}",
                    standing_join_words(&weekdays),
                    text_of(weekly, "time")?
                ));
            }
            if let Some(monthly) = trigger.get("monthly") {
                return Ok(format!(
                    "Every month on day {} at {}",
                    monthly["day"]
                        .as_u64()
                        .context("the monthly day is not a number")?,
                    text_of(monthly, "time")?
                ));
            }
            bail!("the Standing Work schedule has no supported trigger")
        }
        "watch" => Ok(format!(
            "Every {}, watching {}",
            standing_interval(
                trigger["every_seconds"]
                    .as_u64()
                    .context("the Watcher interval is not a number")?,
            ),
            text_of(trigger, "command")?
        )),
        kind => bail!("the Standing Work trigger has unknown kind {kind:?}"),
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
fn standing_weekday_name(weekday: &str) -> Result<&'static str> {
    match weekday {
        "mon" => Ok("Monday"),
        "tue" => Ok("Tuesday"),
        "wed" => Ok("Wednesday"),
        "thu" => Ok("Thursday"),
        "fri" => Ok("Friday"),
        "sat" => Ok("Saturday"),
        "sun" => Ok("Sunday"),
        _ => bail!("the Standing Work weekday {weekday:?} is unknown"),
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
pub(super) fn standing_skip_reason_text(reason: &str) -> Result<&'static str> {
    match reason {
        "active" => Ok("the previous run is still active"),
        "paused" => Ok("the Standing Work is paused"),
        "stale" => Ok("the missed Firing is more than 24 hours old"),
        "throttled" => Ok("the Space's concurrency or hourly limit is reached"),
        "account_disabled" => Ok("the creator's Account is disabled"),
        "bot_unavailable" => Ok("the creator can no longer use the Bot"),
        "quota_exceeded" => Ok("the monthly quota or Space credit limit is reached"),
        _ => bail!("the Standing Work skip reason {reason:?} is unknown"),
    }
}

/// The one-line result of a manual Standing Work run.
fn standing_outcome_text(outcome: &Value) -> Result<String> {
    match text_of(outcome, "kind")? {
        "started" => {
            let run = id_of(outcome, "run")?;
            Ok(if outcome["check"].is_string() {
                format!("started run {run}; a check found a change")
            } else {
                format!("started run {run}")
            })
        }
        "checked" => Ok(format!("checked run {}", id_of(outcome, "run")?)),
        "skipped" => {
            let base = standing_skip_reason_text(text_of(outcome, "reason")?)?;
            match outcome
                .get("detail")
                .and_then(Value::as_str)
                .filter(|detail| !detail.is_empty())
            {
                Some(detail) => Ok(format!("skipped: {base} ({})", escape_text(detail))),
                None => Ok(format!("skipped: {base}")),
            }
        }
        kind => bail!("the Standing Work outcome {kind:?} is unknown"),
    }
}
