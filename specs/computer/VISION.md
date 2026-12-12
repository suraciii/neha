# Computer

## Why

A User works across a laptop, a desktop PC, and remote servers. They want a Bot on each machine that knows its files, logins, and installed software, reachable from any client including the phone in their pocket.

A Bot runs its actions on a Hosted Computer, a Local Computer the User controls, or an SSH Computer they hold an account on. The User reaches every Computer from any client, watches or takes control of its Screen in Chat, and lets work continue after closing the app.

## Why this way

- **Zero setup by default**: every new Bot starts on its owner's Default Computer and can move to another Computer whenever the work lives there.
- **Outbound Local processes**: running Neha on a User's machine and connecting out to the Space keeps the machine reachable without accepting inbound connections.
- **Agentless SSH reach**: connecting over SSH lets Bots reach remote hosts without installing a Neha process there.
- **Honest shared Computers and Grants**: Bots on one Computer share its environment cleanly, while Computer Grants let a Bot reach another Local or SSH Computer without moving home.
- **Screen inside Chat**: watching a Bot work builds trust, and taking control lets the User step in whenever a site or application needs human help.

## Principles

- **Default Computer out of the box**: a new Bot starts on its owner's Default Computer unless created on another owned Computer.
- **Local Computers connect out**: a User's machine connects to the Space without opening inbound ports and stays reachable from any client.
- **One Home Computer, shared or granted when wanted**: a Bot's capabilities match its machine, several Bots can share a Computer, and Grants add bounded reach.
- **Screen as a live panel**: a User can watch a Bot work, take control, and hand back directly inside Chat.

## User stories

- [S4 · A Bot on every machine I own](../USER-STORIES.md#s4--a-bot-on-every-machine-i-own)
- [S6 · A Bot that starts working on this PC](../USER-STORIES.md#s6--a-bot-that-starts-working-on-this-pc)
- [S7 · Build a product through your Bot](../USER-STORIES.md#s7--build-a-product-through-your-bot)
