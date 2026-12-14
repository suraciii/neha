# Usage, billing, and quotas

Neha records normalized token Usage, cost, and cache savings for every Model call, attributed to each Run's Acting User. It records the awake time and charge of every worker-backed Hosted Computer, attributed to the Computer's owner.

## Three Provider scopes

Every Provider belongs to one of three scopes:

- **Personal**: configured under Settings → Space → Models → My models for your own private Bots. You pay for these calls. They are invisible to other Members and Admins and exempt from Space quotas.
- **Space**: configured by an Admin under Settings → Space → Models for everyone in the Space. Subject to Space monthly Member quotas.
- **Deployment**: configured by a multi-Space Deployment Operator in `/console/admin` and funded per Space through a dollar credit balance. Subject to both the Space's Deployment credit balance and Space monthly Member quotas.

## See your Usage and cost

Open **Settings → Personal → Usage**. Choose the period beside the title. Today and This month start at midnight UTC on the first day of the period. The 7-day and 30-day options count back from now. The monthly limit always refers to the current UTC month, regardless of the selected period.

Check the total against its sources. The price already reflects cache savings; do not subtract them again. One Run can make several Model calls. Switch the breakdown by Bot, Model, call type or Computer, then open a row for its counts. **Usage details** shows the period's token counts and cache savings. You can also run `neha usage me` in the CLI.

When Providers offer Models with the same name, check the source in the Model picker. The usage report keeps separate charges for each Provider, even if their display names match. Each charge keeps the Provider name recorded at the time of the call, so an older name can still appear after a rename or removal.

Select a Run's live activity row to see token counters. For both cost and token counts, open Run details or **Advanced settings → Usage & runs** in the Bot's settings.

Costs for Personal and Space Providers are estimates derived from the built-in Catalog price table, explicit Model overrides, or native cost values reported by compatible gateways. Deployment hosted Model charges are authoritative debits against the Space's credit balance.

Models without a Catalog price or manual override are marked unpriced: their tokens are still counted, while their monetary amount is reported separately rather than treated as `$0.00`.

A total that only covers unpriced calls shows Unknown. A total that mixes priced and unpriced calls shows the recorded amount with a plus suffix and keeps the unpriced call count beside it.

## Run activity

While a Run works, the Chat shows its current activity above the message field. Select the row when it shows an arrow to open the live plan, actions, Files, and Usage as they become available.

After a Run makes external calls and finishes, hover over the reply or last Bot Message, or use Tab, to reveal **Copy message** and **Run details**. On a touch screen or in a narrow window, tap **…** beside the reply for the same actions. Choose **Run details** to open a summary such as `3 actions · Shell command ×2, report.md` and the list of calls. The count covers every external call, but the list can be shorter. Its last line says how many calls it left out, such as `+76 calls`.

With the **Run details** preference enabled, choose **View process** instead. Only this opt-in reader requests reasoning text and each call's input and output.

## Space Member quotas

In multi-Member Spaces, the Space Owner and Admins manage team spend in **Settings → Space → Usage & Limits** (or with `neha quota`). The Member breakdown includes charges from the selected period even after a Member leaves. Former Members' charges appear together, without a limit to edit. Personal Providers are outside this report.

- **Default monthly limit**: the Space Owner can edit the dollar amount inherited by Members without an override. Entering `0` gives them a zero allowance. To remove the cap, explicitly choose unlimited and confirm. Clearing the amount does not remove the cap.
- **Per-Member overrides**: the Space Owner may customize any User's monthly limit (`custom`, `$0`, or `unlimited`); an Admin may customize Members.
- **Scope**: Member limits govern all Space-provided Models (Space and Deployment) and the Hosted Compute their own Computers consume, and never block Personal Models.
- **Enforcement**: Neha checks quotas before a Run starts, before every subsequent Model step, and before a Hosted Computer wakes. Automations skip due Firings with `quota_exceeded` instead of triggering failure auto-pause, and Board Tasks mark `failed` instead of looping.

If the Space has unpriced Space Models while a Member quota is active, Settings → Space → Usage & Limits warns Admins so they can configure prices or mark those Models free (`$0`).

## Deployment hosted credits

In a multi-Space Deployment, the Operator configures Deployment Providers, published Models, and authoritative prices in `/console/admin` (or with `neha operator`).

Each Space has a single dollar credit balance (`granted`, `spent`, `remaining`) for Deployment Models and Hosted Compute. The Operator can grant or revoke credits with an audit note, suspend a Space's hosted access, set a one-time default initial credit per Account, pause all Deployment hosted Models globally, or pause Hosted Compute.

## Hosted Compute

A worker-backed Hosted Computer runs on the deployment's infrastructure and is billed for the time it is awake. A Local Computer and a process-local Hosted Computer are never billed.

On a Hosted deployment, the Operator sets one hourly rate for every Space, and a rate of `$0` means Free. A single-Space deployment sets it with `neha operator compute price`; a multi-Space deployment sets it in `/console/admin → Credits` or with the same command. `NEHA_HOSTED_COMPUTE_RATE_USD_PER_HOUR` supplies the default when the Control Plane names no rate.

The effective rate appears in **Settings → Space → Space Computers**, in **Settings → Personal → Personal Computers**, and under **Activity → Computer** in the Chat overview. A Local Deployment shows runtime without a rate.

Billing starts when the Computer wakes and stops when it sleeps. Awake time includes Runs, Automations, Watch, Take control, and the idle countdown; image downloads and cold-start failures are not billed. Usage settles every minute at the rate in force.

Open **Settings → Personal → Personal Computers**, or the Chat overview's **Activity** tab, and choose **Stop** to stop paying for a Computer you are not using. A Space Owner or Admin can also stop any Hosted Computer in **Settings → Space → Space Computers**.

On a multi-Space deployment, one Deployment credit balance per Space and one monthly limit per Member cover Models and Hosted Computers together. A single-Space Hosted deployment keeps no credit balance, so the Member limit alone bounds it. When either runs out, the Computer refuses new work and stops within 60 seconds, and its Workspace and files stay. Add credit or raise the limit, then send a Message to wake it again.

Pausing Hosted Compute stops every Hosted Computer the same way. Pausing Deployment hosted Models is a separate switch: it refuses Model calls and leaves Computers running. When the Space has no credit, a Local Computer and a Bot with its own model key still work.

## Run limits

Every Run stops before its next Action when it reaches its wall-clock or Action limit. The source Chat or Group states which limit applied, the observed value, and the configured limit.

| Limit | Every Run default | Automation default |
| --- | --- | --- |
| Wall-clock time | 24 hours | 1 hour |
| Actions | 2,000 | 200 |

Automations use tighter defaults. The Operator sets all values in the [limits configuration](deploying.md#work-limits).

An Admin can pause all Automations in Settings → Space → General. Due Firings are skipped while paused, and resuming schedules from the resume time without replaying missed Firings.
