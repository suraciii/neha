# Automations

An Automation is work you give a Bot once, to run later or repeat. Create one by telling the Bot what you want in a Chat or Group; there is no manual form. After saving, the Bot confirms the schedule and its next run in the Automation's saved time zone, including the weekday, and ends its turn; it test-runs the work only when you ask. It reports the next run the same way when it lists or changes Automations.

## Choose a trigger

| Trigger | Use it for | What you tell the Bot |
| --- | --- | --- |
| Schedule | One time or a repeating time | "Generate the report every Friday at 15:00." |
| Watcher | A command whose output or exit code matters | "Watch `git status --porcelain` every 15 minutes and tell me when it changes." |

A Schedule can run once, daily, weekly, monthly, or at a custom interval. It keeps the time zone from when you created it, so a repeating local time stays local. Every repeating interval, including a Schedule's custom interval, is at least 5 minutes; a shorter interval is refused and tells you the minimum.

A Schedule can also repeat at a local time on a workday calendar. Ask for a Chinese workday (for example `"每个工作日早上 7:30 提醒我备课"`), and the Bot uses the `CN` calendar: built-in tables cover China's official public holidays and adjusted weekend workdays, and later years follow Monday to Friday until a newer table is added. A Space Operator may add future years with a JSON file named by `NEHA_WORKDAY_CALENDARS`; built-in years cannot be overridden. The row shows the next run and notes when a year falls back to Monday–Friday weekdays.

Each Space node reads `NEHA_WORKDAY_CALENDARS` from its own environment when the Space starts and keeps that table for the life of the process: restart the Space after changing the file, and give every node in a Cluster the same file. A node with a different file or none at all schedules a different time for the same Automation. A file that is malformed or cannot be read is reported in the log at startup and is not used.

A Watcher runs one command on the Bot's Computer. Its first check saves a baseline, unless that first check exits with a non-zero code and starts a normal Run with the output. Later checks compare standard output and the exit code with that baseline.

An unchanged Watcher check starts no Bot work, writes no Message, changes no Working or unread state, sends no Notification, uses no Model, and counts as no failure. When the output or exit code changes, the Bot starts one normal Run and receives the values from before and after the change.

### Choose a Watcher command

Use a command whose result is stable when nothing important changed. Keep it quick and read-only, and avoid output that changes on every run, such as a timestamp.

The command runs on the Bot's Computer, so it can reach what that Computer can reach. Do not put a secret in the command or print one in its output.

The default Watcher interval is 15 minutes.

## Manage Automations

Choose **Workspace → Automations** beside your name in the roster: it is the one management center for every Automation you can read, grouped by Bot. **Filter by Bot** narrows the list to one Bot and **All Bots** clears the filter. The top of the page states whether Automations are running, and an Admin or the Owner gets **Pause all Automations** there; while the Space is paused the page says so and offers **Resume all Automations** instead. A row names the Automation, when it runs, its next run, and its state. **Open Bot** is on every row and opens that Bot's settings on its Automations preview. The view follows the record, so a paused Automation, a one-time Automation that has run, and a Space whose Automations are paused each say so.

The creator and the Bot's owner manage a row; anyone else reads it. Its switch pauses or resumes it, **Run now** performs one Firing immediately (off while the Automation or the whole Space is paused), and the row's menu holds **History**, **Ask Bot to change**, and **Delete**. **History** expands the recent Firings under the row with the outcomes below, **Ask Bot to change** opens the Bot's Chat with "Change the automation “{name}”: " already in the message box, and **Delete** asks for confirmation and cannot be undone.

**New Automation** at the top of the page picks a Bot and opens its Chat with "Set up a schedule to " in the message box; text already there stays above it. The page has no create or edit form, and Neha sends nothing for you: creating or changing an Automation stays a conversation with the Bot, and you finish and send the request.

Elsewhere, Automations only preview. The Chat sidebar's **Automations** card shows a count by state ("{count} active", "paused", "failing", "completed") with **Manage in Automations**; its **New automation** action writes the same opening into the message box, and with no Automations the card reads **Suggestions** and offers that shortcut. The Bot settings page's **Automations** row opens a preview with the same count and each Automation's name and state, plus **Manage in Automations**. Both show the Space-paused note while Automations are paused. A Schedule starts its work; a Watcher runs one check and starts work only if its fingerprint changes. The Firing uses the request time and follows the same limits.

A Firing is one due occurrence. Its history shows what happened:

| Outcome | What it means |
| --- | --- |
| `started` | The Firing started an Unattended Run; the row names that Run, says when a Watcher check found the change, and shows the Run's later result, including `failed` |
| `skipped` | No Run started; the row gives the reason |
| `checked` | A Watcher saved its baseline or found no change; no Bot work, Message, Working or unread state, Notification, Model use, or failure followed |

A Firing is `skipped` when an earlier Run is still active, the Automation is paused, all Automations are paused, the miss is older than 24 hours, or the Space's concurrency or hourly Firing limit is reached.

## Where results go

Every started Firing runs as the User who created the Automation. Its result returns to the Chat or Group where you created it, and its Notification goes to you.

A Bot Message that reports an Automation's result carries one quiet line above its bubble, `Automation · <name>`. Every reader of the Chat or Group sees the line. It names the Automation as the Message recorded it, so renaming or deleting the Automation changes no Message already written.

A Run that finds nothing the User needs to know replies with `NO_REPLY` and ends silently: no Bot Message appears, no Notification or channel push is sent, and the Firing history still records the Run as succeeded. A failed Run always reports its failure.

These Runs are Unattended Runs. An Approval, Question, or Credential request expires after 30 minutes by default; the Space's Operator can change that period. See [Approvals](approvals.md#if-nobody-answers).

## Missed times and failures

If the Space was off or the Bot's Computer was offline, each Automation runs only its latest missed Firing. The Bot receives the original due time and the current time.

The default catch-up window is 24 hours. An older miss does not run and does not count as a failure; it stays in the Firing history as `skipped`.

After five consecutive failed Runs, the Automation pauses itself. The source Chat or Group tells you why, and the row shows the paused state.

A one-time Automation becomes `done` after its Run ends. It stays in the list until you delete it.

## Limits

The default values can be changed by the Space's configuration. The repeating-interval minimum stays at 5 minutes. Automations use the same per-Run limits as every other Run, with the tighter defaults below; see [Usage and Run limits](usage.md#run-limits).

| Control | Default |
| --- | --- |
| Repeating interval minimum | 5 minutes |
| Watcher default interval | 15 minutes |
| Active Automations per Bot | 50 |
| Concurrent Automation Runs per Space | 3 |
| Firings per Space per hour | 60 |
| Time per Automation Run | 1 hour |
| Actions per Automation Run | 200 |

An Automation never starts a second Run while its earlier Run is active. The later Firing is `skipped` and stays in history.

At the Space's concurrency or hourly limit, the Firing is `skipped` with the reason and starts no Run. Its next run time does not change.

An Admin can pause all Automations from the Automations page, with **Pause all Automations**, or with `neha space settings set --pause-automations true`; `neha space settings` shows the current state. No Firing starts and none is recorded as skipped while that pause applies. **Run now** is off meanwhile, on the Automations page and in the Bot's **Automations** settings, and an Automation the Bot creates while paused is saved but runs only after you resume. Resuming (`--pause-automations false`) schedules future Firings from the resume time and does not replay missed Firings in a burst.

## Use the CLI

List Automations, optionally narrowed to one Bot. `neha automation` manages Automations. Add `--json` on `list`, `show`, `create`, or `update` for machine-readable output:

```bash
neha automation list
neha automation list --bot "$BOT_ID" --json
```

Create an Automation directly from the CLI with a schedule (`--at`, `--every`, `--daily`, `--weekly`, `--monthly`, `--workdays`) or Watcher (`--watch` with optional `--watch-every`):

```bash
neha automation create \
  --bot "$BOT_ID" \
  --name "Daily brief" \
  --daily 09:00 \
  --time-zone Asia/Shanghai \
  --prompt "Summarize overnight updates."

neha automation create \
  --bot "$BOT_ID" \
  --name "Git watch" \
  --watch "git status --porcelain" \
  --watch-every 15m \
  --prompt "Report changed files."
```

Show one Automation and its recent Firings, then update or manage it by id:

```bash
AUTOMATION_ID="<the Automation's id>"
neha automation show "$AUTOMATION_ID"
neha automation update "$AUTOMATION_ID" --name "Weekday brief" --workdays CN:07:30
neha automation update "$AUTOMATION_ID" --weekly mon,wed,fri:09:00 --prompt "Check progress."
neha automation pause "$AUTOMATION_ID"
neha automation resume "$AUTOMATION_ID"
neha automation run "$AUTOMATION_ID"
neha automation delete "$AUTOMATION_ID"
```

## Not included

- Cron and RRULE expressions.
- Event triggers from webhooks, email, or Slack.
- A Watcher that asks the Model to judge command output.
- A visual workflow editor.
