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

The Space Owner or an Admin sets the Space's Desktop quotas, per User and per Space. The Operator's defaults apply until one does.

## Model providers

An Admin connects the Space's model providers. [Model](../model/product.md) covers connecting one, what a Model can do, and how a Bot chooses.

## Storage

The Space's Operator chooses where it keeps the bytes of its Files, through the Space's configuration.

## Usage budget

An Admin sets a usage budget for the Space or for one Bot, over a day, a month, or no period. Setting a budget is not yet available; the Space counts each run's usage.

A budget counts normalized tokens: uncached input, cache reads, cache writes, and output. [Model](../model/design.md) covers the one normalized form of usage.

A Space budget and a Bot budget both apply, and the stricter one stops work.

When the budget is reached, no new run starts, and a run in progress stops between two actions. The Bot says so as a Message.

A Space with no budget set places no limit.

## Notifications

A Space delivers Notifications to a User's clients. [Notification](../messaging/notification/product.md) covers what starts one and how a User controls it.

## Gaps

- Removing a User from a Space, leaving one, and deleting a Space are not yet specified.
- Exporting the Space's record, for backup, is not yet specified.
- Reaching Neha from outside its apps, by sharing into it from any app or calling it with a global shortcut, is not yet specified and comes after the CLI.
