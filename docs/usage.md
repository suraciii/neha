# Usage, billing, and quotas

Neha records normalized token Usage, cost, and cache savings for every Model call, attributed to each Run's Acting User. It records the awake time and charge of every worker-backed Hosted Computer, attributed to the Computer's owner.

## Three Provider scopes

Every Provider belongs to one of three scopes:

- **Personal**: configured under Settings → Models → My models for your own private Bots. You pay for these calls. They are invisible to other Members and Admins and exempt from Space quotas.
- **Space**: configured by an Admin under Settings → Models on the Space scope for everyone in the Space. Subject to Space monthly Member quotas.
- **Deployment**: configured by a multi-Space Deployment Operator in `/console/admin` and funded per Account through a currency-free **Credits** balance that follows the User across every Space they use. Subject to the paying User's Account Credits and never counted against Space monthly Member quotas.

## See your Usage and cost

For Model costs only, open **Settings → Models → Usage & costs**. Choose a period and open a Model to see its recorded charges and current price. Back returns to the Models you were viewing. The amount excludes Hosted Compute; a monthly Space limit can still cover both Models and Hosted Compute.

For the full report, open **Settings → Usage**. It starts on **My usage**.

Choose the period beside the title. Today and This month start at midnight UTC on the first day of the period. The 7-day and 30-day options count back from now. The monthly limit always refers to the current UTC month, regardless of the selected period.

Check the total against its sources. The price already reflects cache savings; do not subtract them again. One Run can make several Model calls. Switch the breakdown by Bot, Model, call type or Computer, then open a row for its counts. **Usage details** shows the period's token counts and cache savings. You can also run `neha usage me` in the CLI.

When Providers offer Models with the same name, check the source in the Model picker. The usage report keeps separate charges for each Provider, even if their display names match. Each charge keeps the Provider name recorded at the time of the call, so an older name can still appear after a rename or removal.

For both cost and token counts, open [Work details](#work-activity) or **Usage & runs** in the Bot's settings. In Work details, open **Usage** below the steps; **Model and usage** shows the five counters and **Current context**. Usage attributes background work to **Background work** in the source breakdown.

Costs for Personal and Space Providers are USD estimates derived from the built-in Catalog price table, explicit Model overrides, or native cost values reported by compatible gateways. Deployment hosted Model, hosted web search, and multi-Space Hosted Compute charges are authoritative debits in currency-free **Credits** against the paying User's Account, kept separate from Personal and Space USD estimates rather than added into one total.

A missing price is not `$0.00`. Unpriced calls still count toward token totals. Choose **View source** to locate an unpriced Model. Open its row to see the current rate and, if you manage that source, set or edit its price. New prices apply to future calls; they do not recalculate earlier charges.

A total that only covers unpriced calls shows Unknown. A total that mixes priced and unpriced calls shows the recorded amount with a plus suffix and keeps the unpriced call count beside it.

## Work activity

The activity line above the message field tells you what the Bot is doing. In a single Chat with **Join the current work** selected, the empty message field ends in a **Stop** square while the main work runs. Text or a File turns it into a send arrow. Pressing Enter in an empty field never stops the work. When a reply finishes while background work continues, a work row above the message field shows **Working…**, **Waiting**, or **Queued** with **Stop**; it ends only the work that already existed in this Chat or Thread when you pressed it. If background work needs your approval, the row becomes **Approval needed** and opens the waiting Card. A Group keeps **Stop** in the Chat header for its main work. To keep a draft, select **Stop** on the work row or in Work details instead of sending.

If the Bot has a plan, select the live activity line in your single Chat or open the Bot's overview, select **Activity**, and select its **Current work** card. The card shows completed steps, the current step, and what comes next. Choose **View full process** for Work details. Close the card to return to the same Chat or overview with your draft intact.

To see actions inline, select **View details** beside the plan. Without a plan, select the arrow on the live activity line instead. Groups also keep their activity inline. Earlier actions fold behind `Completed N earlier steps` and consecutive successes of the same tool appear as `×N`. You can also see produced Files, and Work details groups background work under **Background work**. When background work asks for approval, its Card names the purpose when known.

Select an action in the inline process to open Work details at that action, or choose **View full process →** for the whole Run. A failed Run opens its reason by itself; a Run you stop leaves one quiet **Paused · Work record kept** row, with **Continue** in a one-to-one Chat or an open Thread when the Bot is known. If the inline process is open when a Run finishes normally, it stays open as completed until you collapse it or send the next Message.

Completed work leaves no open panel. After a Run makes external calls and finishes, hover over the reply or last Bot Message, or use Tab, to reveal **Copy message** and **View process**. On a touch screen or in a narrow window, tap **…** beside the reply for the same actions; the menu names the action count, such as `View process · 3 actions`. **View process** opens Work details as a card over the conversation with the whole trace: every step starts folded so the card first shows human-readable action summaries and result cues (for example `exit 2` or `5 entries`), and selecting a step shows its input, output, and any failure. Model reasoning arrives when the Model supplies it. There is no separate Work details preference: reasoning and each call's input and output are available on demand to every reader who can read the Run.

Open **Usage & runs** in the Bot's settings for the Bot's Activity page. It has three sections:

- **Current work** shows **Status**, **Computer**, a folded **Plan**, **Why it failed** when a Run failed, and a folded **Tools** list. It shows **Concurrency** while the Bot is busy, or an **Active** row with waiting, running, and queued counts when other Runs are active; select the row for the Active work list.
- **Recent work** starts with the six latest Runs. **Load more** reveals more and reads older Runs, and selecting a Run opens Work details.
- **Usage** groups the five token counters and cost under **All retained Runs**, **Last 7 days**, and **Last 30 days**. Open a group for its counters; when its total is 1,000 tokens or more, **Show exact counts** switches to exact values.

## Run context

Open **Usage** at the end of Work details; **Model and usage** shows the Run's five token counters, cache hit rate, and **Current context**. **Current context** shows the percentage of the Model's context window in use; expand it to see `{used} of {limit} used` and four parts: **Fixed instructions and tools**, **Memory**, **Conversation and files**, and **Action results**. The percentage compares the latest Step that reported input usage with the Model's context limit, and the four parts are estimates scaled to that measured total. When a complete breakdown is not available, the section is hidden.

`neha run context <run-id>` prints the same percentage, used and limit, the Step, and the four part counts; add `--json` for a script. When the Space cannot determine the breakdown, it prints `context unavailable`. The CLI labels the third part `Conversation and attachments`. `neha run diag <run-id>` also reports the four parts ([Diagnose a Run or Chat](diagnostics.md#diagnose-a-run-or-chat)).

## Space Member quotas

In multi-Member Spaces, the Space Owner and Admins manage team spend by choosing **Space usage & limits** at the top of **Settings → Usage** (or with `neha quota`). The Member breakdown includes charges from the selected period even after a Member leaves. Former Members' charges appear together, without a limit to edit. Personal Providers are outside this report.

- **Default monthly limit**: the Space Owner can edit the dollar amount inherited by Members without an override. Entering `0` gives them a zero allowance. To remove the cap, explicitly choose unlimited and confirm. Clearing the amount does not remove the cap.
- **Per-Member overrides**: the Space Owner may customize any User's monthly limit (`custom`, `$0`, or `unlimited`); an Admin may customize Members.
- **Scope**: Member limits govern Space Providers (and Hosted Compute on single-Space Hosted Deployments, which carry no Credits). Personal Models and Account Credit-funded Deployment Models, Deployment web search, and multi-Space Hosted Compute never count against Space Member limits.
- **Enforcement**: Neha checks quotas before a Run starts, before every subsequent Model step, and before a Hosted Computer wakes. Automations skip due Firings with `quota_exceeded` instead of triggering failure auto-pause, and Board Tasks mark `failed` instead of looping.

If the Space has unpriced Space Models while a Member quota is active, **Settings → Usage → Space usage & limits** warns Admins so they can configure prices or mark those Models free (`$0`).

## Account Credits

In a multi-Space Deployment, the Operator configures Deployment Providers, published Models, and authoritative Credit rates in `/console/admin` (or with `neha operator`). Deployment Providers support both built-in Catalog vendors and custom endpoints, including model discovery, protocol and metadata vendor overrides, connection testing, model refresh, and manual model management. Because built-in Catalog reference prices are recorded in USD while Account Credits are currency-free whole numbers, the Operator sets the Deployment's **Catalog Credit scale** (Credits per `$1` of Catalog reference price) in `/console/admin → Models`, with `neha operator credit scale`, or via `NEHA_CATALOG_CREDITS_PER_USD`. When unconfigured it defaults to `1,000` (`$1 = 1,000` Credits); for RMB-oriented operations, `720` (`¥1 ≈ 100` Credits, where dropping two zeros reads RMB and routine calls stay clean integers) or `7,200` (`¥1 ≈ 1,000` Credits) are first-class presets, and Operators can optionally reset existing catalog-matched Model prices to the new scale (overwriting manual edits on catalog Models while leaving uncatalogued custom Models and historical ledgers unchanged). Priced Models can be published immediately on connect (with the first tool-capable Model set as the default), and the Operator can adjust any rate freely or mark a Model `0` (Free). Published Free Models remain usable even when an Account holds `0` Credits, unless Deployment Models are paused globally or the Account is suspended.

Each Account has a single currency-free **Credits** balance (`granted`, `spent`, `remaining`) for Deployment Models, Deployment hosted web search, and Hosted Compute across every Space the Account owns or joins. Real-money currency applies only outside the ledger when an external storefront or subscription issues Credits. Models and web search debit the Acting User's Account; Hosted Compute debits the Computer owner's Account. Users view their balance, cross-Space Credit usage, and grant history in the Console's **Credits** page (`/console/billing`) or with `neha account credits` (alias `neha account billing`), and see a read-only summary in **Settings → Usage → My usage**. The Operator can grant or revoke Credits with an audit note, suspend an Account's hosted access, set a one-time default initial Credit grant per Account (granted automatically once eligible without waiting for a Space), pause all Deployment hosted Models globally, or pause Hosted Compute.

## Deployment safety limits

An Operator can set optional deployment-wide safety limits without changing
the defaults for self-hosted installations:

- `NEHA_MAX_HOSTED_COMPUTERS_PER_USER` and `NEHA_MAX_HOSTED_COMPUTERS_PER_SPACE` cap the Hosted
  Computer quotas an Admin may assign. Unset ceilings preserve the existing
  behavior; the default quotas (`NEHA_HOSTED_COMPUTERS_PER_USER`, default `3`, and
  `NEHA_HOSTED_COMPUTERS_PER_SPACE`, default `10`) must not exceed their ceilings.
  Lowering a ceiling blocks new allocations above it without deleting an
  existing Computer.
- `NEHA_MAX_SPACE_FILE_BYTES` caps the File bytes a running Space writes for
  one Space, counting deduplicated content at the `files` level. Unset or `0`
  means unlimited; a nonzero value must be at least 32 MiB (for example
  `10737418240` for 10 GiB). The remaining quota can be smaller than the
  100 MB per-File limit. At the limit, new File writes return a quota
  error; existing Files and workspaces stay intact. Operator Space import is
  governed by the archive limits (1 GiB per blob, 16 GiB compressed, 64 GiB
  expanded) and does not consult this cap, so imported content can exceed it
  until new writes are refused.
- `NEHA_BILLING_SUPPORT_URL` publishes an optional support or credit top-up
  link to clients for hosted quota errors. The Host accepts only an `https://`
  URL without userinfo or a `mailto:` URL. Leave it unset to keep the existing
  wording and omit the link.

For Kubernetes, set the Computer and File limits on `neha-space`, and set the
support URL on `neha-host`. The File limit can instead be configured as
`max_space_file_bytes` in the shared Cluster `[limits]` table; see
[Cluster operations](cluster.md#external-sign-in).

## Hosted Compute

A worker-backed Hosted Computer runs on the deployment's infrastructure and is billed for the time it is awake. A Local Computer and a process-local Hosted Computer are never billed.

On a Hosted deployment, the Operator sets one hourly rate for every Space, and a rate of `0` means Free. A multi-Space deployment prices Hosted Compute in **Credits / hr** in `/console/admin → Credits` or with `neha operator compute price` (`NEHA_HOSTED_COMPUTE_RATE_CREDITS_PER_HOUR`, falling back to `NEHA_HOSTED_COMPUTE_RATE_USD_PER_HOUR` scaled by the Deployment's Catalog Credit scale, supplies the default when the Control Plane names no rate). A single-Space Hosted deployment keeps no Credits balance and prices Hosted Compute in **USD / hr** with `neha operator compute price` (or `NEHA_HOSTED_COMPUTE_RATE_USD_PER_HOUR`) so it shares the Space Member monthly limit cleanly.

The effective rate appears on the Computer's row under **My computers** or **Hosted Computers** in **Settings → Computers**, and under **Activity → Computer** in the Chat overview. A Local Deployment shows runtime without a rate.

Billing starts when the Computer wakes and stops when it sleeps. Awake time includes Runs, Automations, Watch, Take control, and the idle countdown; image downloads and cold-start failures are not billed. Usage settles every minute at the rate in force.

Open **Settings → Computers**, or the Chat overview's **Activity** tab, and choose **Stop** to stop paying for a Computer you are not using. A Space Owner or Admin can switch to **Hosted Computers** at the top of **Settings → Computers** to stop any Hosted Computer.

On a multi-Space deployment, each Account's Credits balance covers that User's Deployment Models, Deployment hosted web search, and Hosted Computers across every Space they use. A single-Space Hosted deployment keeps no Credits balance, so the Space Member limit bounds Hosted Compute there. When the applicable balance or limit runs out, the Computer refuses new work and stops within 60 seconds, and its working directory and files stay. Add Credits or raise the limit, then send a Message to wake it again.

Pausing Hosted Compute stops every Hosted Computer the same way. Pausing Deployment hosted Models is a separate switch: it refuses Model calls and leaves Computers running. When an Account has no credit, a Local Computer and a Bot with a Space or Personal model key still work.

## Run limits

Every Run stops before its next Action when it reaches its wall-clock or Action limit. The source Chat or Group states which limit applied, the observed value, and the configured limit.

| Limit | Every Run default | Automation default | Background work default |
| --- | --- | --- | --- |
| Wall-clock time | 24 hours | 1 hour | 24 hours |
| Actions | 2,000 | 200 | 1,000 |

Automations and background work use tighter defaults. Background work derived from an Automation is also capped by the Automation limits (default 1 hour and 200 Actions). A Bot runs at most 4 background tasks at once and background tasks do not nest; extra spawns wait in the queue. Up to 8 background delivery wakes may reach the parent between User Messages. Settings → Preferences shows the two limits for concurrent chats per Bot and concurrent Automations in this Space. The deployment-level limits for background work and the remaining limits are configured with `neha space limits` or in the [limits configuration](deploying.md#work-limits); a Space Owner or Admin can apply changes without restarting the Space.

An Admin can pause all Automations from the Automations page or with `neha space settings set --pause-automations true`. No Firing starts while paused, and resuming schedules from the resume time without replaying missed Firings.
