# Space

## Authority

Owned by space. Every other topic depends on a Space to hold its record.

## Laws

1. Every User belongs to a Space.
2. The record lives in the Space and nowhere else.
3. An Admin configures the model providers a Space offers.

## Distribution

| Form | Platforms | Role |
| --- | --- | --- |
| Desktop app | Windows first | Client; starts a Local Space or connects to a Space |
| Android app | Android first, iOS later | A full client; connects to a Space |
| Web | Any browser | A full client, with everything the desktop app does |
| Server | Linux, Windows | Runs a Hosted Space; no interface of its own |
| Hosted Space (Neha-run) | Run by Neha | The same Space, operated by Neha for a User who does not want to run a server |
| CLI | Linux headless and every other platform | Everything the GUI does, for a user or an agent; see [cli](../cli/product.md) |

## Deployment modes

A Space runs as a Local Space or a Hosted Space. The contract is the same.

A Local Space runs on the computer where the desktop app or `neha serve` starts it. It is created on first use, and its first User becomes its Space Owner. Another client, including a phone, reaches it only through an origin that computer exposes and that the other client can reach.

A Hosted Space runs on a server. Its Operator supplies the server and its origin; a Neha-run Hosted Space is the same contract with Neha as Operator. Its Users reach it over the network.

A Hosted Space MAY run in containers. A containerized Hosted Space puts only its TLS proxy on a public port; the Space, its Supervisor, and its Hosted Computer workers run on private Docker networks.

The deployment mode changes where a Hosted Computer runs, not what a User sees: the record, Bots, Chats, Files, and the Computer channel keep the same contract.

A Hosted Computer in a containerized Hosted Space MAY be offline between runs while its worker is asleep; a Message waits for it to wake, as it waits for an offline Local Computer.

A client shows one Space at a time. The desktop app saves several Spaces on this computer and shows the one the User chooses. [Client](../client/product.md#the-desktop-entry) covers that choice.

## Starting

[Client](../client/product.md#the-desktop-entry) states how the desktop app starts a Local Space or connects to a Space.

A Local Space is created on first use; its first User becomes the Space Owner through the invitation page.

One home runs one Space. Starting a second Space in the same home is refused while the first runs.

A new Space has no Provider. Connecting one is the first thing its Admin does, before any Bot can work; see [Model](../model/product.md).

The phone app connects to a Space. A Hosted Space is reachable over the network; a Local Space is reachable when the computer that runs it exposes a reachable origin.

## Closing the desktop app

Closing the desktop app's window keeps its Local Space running in the background. A User can set the app to exit when its window closes.

## Connecting

A User connects to a Space with an invitation link: the first from the Space, the rest from an Admin. [Identity](../identity/product.md) covers invitations, accounts, and sign-in.

A connected client shows the User's Bots, Chats, and Groups, the same on every client.

## Who can read the record

Whoever runs a Space can read its record and what passes through it from a Computer. A Local Space is run by its first User; a Hosted Space is run by its Operator. A Neha-run Hosted Space is run by Neha.

## Users

Users join a Space as [Identity](../identity/product.md) describes.

## Settings

The Space Owner or an Admin changes the Space's settings. Every User reads the settings.

First Bot decides whether a User who joins receives My Bot; it is on by default. [Bot](../bot/product.md#creating-a-bot) covers what a join creates.

The Space's Operator sets the unattended request period in the Space's configuration. It defaults to 30 minutes. [Bot](../bot/product.md#asking-before-an-action) owns which requests use it and what expiry does.

The Space Owner or an Admin sets the Space's Desktop quotas, per User and per Space. The Operator's defaults apply until one does.

## Model providers

An Admin connects the Space's model providers. [Model](../model/product.md) covers connecting one, what a Model can do, and how a Bot chooses.

## Storage

The Space's Operator chooses where it keeps the bytes of its Files, through the Space's configuration.

## Runaway controls

Neha does not meter or bill Model usage. The Operator configures spending and rate limits with each Provider.

Neha bounds unattended work by limiting concurrent Standing Work runs, their frequency, and each Run's wall-clock time and Action count. An Admin can pause all Standing Work, and a bounded Run stops at its next safe point.

The defaults below apply unless the Space's configuration changes them.

| Standing Work control | Default | Behavior at the limit |
| --- | --- | --- |
| Concurrent Standing Work Runs per Space | 3 | The Firing is `skipped` with the reason, starts no Run, and leaves the next run time unchanged |
| Firings per Space per hour | 60 | The Firing is `skipped` with the reason, starts no Run, and leaves the next run time unchanged |
| Wall-clock time per Standing Work Run | 1 hour | The Run stops at its next safe point |
| Actions per Standing Work Run | 200 | The Run stops at its next safe point |

While an Admin's all-Standing-Work pause applies, due Firings are `skipped`. [Bot](../bot/product.md#standing-work) owns the Firing outcomes and the per-Standing-Work protections.

The Space shows each Run's and Bot's token usage. It does not turn that usage into a second budget or cost ledger.

## Notifications

A Space decides whether to deliver each Notification. It applies the User's mutes and evaluates Active leases reported by desktop clients.

[Notification](../messaging/notification/product.md) covers what starts one and how a User controls it.

## Gaps

- Removing a User from a Space, leaving one, and deleting a Space are not yet specified.
