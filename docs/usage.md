# Usage and Run limits

Neha records the token counts a Provider reports. It shows those counts as Usage, not as an amount of money.

## See Usage

Open a Bot's details panel and choose **Activity**. Expand a Run in its Chat to see that Run's Usage.

The Bot's Activity tab shows three groups:

| Group | Runs included |
| --- | --- |
| All retained Runs | Every Run for the Bot still in the Space's Record |
| Last 7 days | Retained Runs that started in the last seven days |
| Last 30 days | Retained Runs that started in the last thirty days |

Each group uses the same five counters:

| Counter | What it counts |
| --- | --- |
| Uncached input | Input tokens that were not cached |
| Cache read | Input tokens read from the Provider's cache |
| Cache write | Input tokens written to the Provider's cache |
| Output | Output tokens |
| Reasoning | Output tokens reported as reasoning |

These are token counts. For one Run, the Usage section appears only when at least one counter is nonzero. When all five are zero, the section is absent.

Totals cover only Runs still retained in the Space's Record. The Activity tab shows `Coverage since <time>` from the earliest retained Run for the Bot. With no retained Run, the Usage area is empty.

Conversation compaction changes what the Model reads. It does not delete Runs or their Usage.

## Why there is no amount

Neha stores no Model price table and estimates no amount. Read actual charges in the Provider's invoice or dashboard.

## Provider costs and limits

Open the Provider's dashboard or administration console to configure spending limits, budget alerts, and rate limits. For a custom endpoint, ask the operator of that endpoint.

Settings → Model links to this section and provides no controls for these Provider settings. Neha sets no per-User Model quota and does not proxy Provider rate limits.

## Run limits

Every Run stops before its next Action when it reaches either limit. The source Conversation states which limit applied, the observed value, and the configured limit. Other Runs continue.

A Standing Work Watcher's check is the exception: it stays silent, so the reason appears on the Run and in the Standing Work history instead of a Message.

| Limit | Every Run default | Standing Work default |
| --- | --- | --- |
| Wall-clock time | 24 hours | 1 hour |
| Actions | 2,000 | 200 |

Standing Work uses the same controls with tighter defaults. The Operator sets all values in the [limits configuration](deploying.md#work-limits).

An Admin can pause all Standing Work in Settings. Due Firings are skipped with the reason while paused. Resuming schedules from the resume time and does not replay missed Firings in a burst.
