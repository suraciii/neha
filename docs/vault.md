# Vault

A Bot can ask you for a credential in a Chat, such as an API key. The value goes to the Space's Vault and never enters the conversation, the record, or the Bot's context. This guide shows how a Bot asks, how you answer, how to change an entry or replace its value, and how to see and remove your Vault entries. It follows [Quick start](quickstart.md), so the Space, a Bot, and a Chat already exist.

## What the Vault is

The Vault is the Space's store of passwords and keys. Each item is a Vault entry: it has a kind, a name, a label, a hint on when to use it, and the Bots that may use it. A value is sealed on disk, and no client shows it again after you save it.

An entry's name never changes: it becomes the environment variable and is how the Bot names the entry. You can change its label, hint, and Bots, and replace its value.

A Bot never reads a value from the Vault. It reads the entry's name, kind, and hint, and the Space puts a `secret` entry's value into the environment of the Bot's actions. The Space then scrubs the value from the result of every action, so what the Bot reads back holds no value.

Only `secret` entries are available. [Limits](#limits) lists what is not available.

## Ask for a credential

You do not save the credential in Settings first. Ask the Bot to do the work that needs it. When it needs a credential, the Bot asks in the Chat with a Credential request Card, and the Bot's roster row names the wait.

The Card shows the label the Bot gives the entry, what the Bot needs it for, and the entry's name. Type the value into the field; it hides what you type. Choose Save to store the value in the Vault, and the Bot continues from where it stopped. Choose Not now to decline, and the run ends; the Bot says that it stopped.

The value is in the entry, not in the conversation. The Chat, the record, and every client show the request and never its value. Do not paste a credential into the Chat: the Bot reads that text and keeps it.

## Where the Bot uses a secret

A `secret` entry's name becomes an environment variable: the name in upper case, with each `-` changed to `_`. An entry named `weather-api-key` reaches the Bot's actions as `WEATHER_API_KEY`.

The Space puts the value in the environment of every action of a run, when the User the Bot acts for owns the entry and the entry lists that Bot. Commands, file tools, and skill scripts all get it, on a Local Computer and a Hosted Computer.

Saving an entry, or changing or replacing it, is your approval for delivery: the Space puts the value in the environment of every action that may use the entry, with no separate card for each use.

Neha refuses a name whose variable would replace the environment the Space sets, such as `PATH` or a name starting with `NEHA_`. [Bot design](../specs/bot/design.md#credentials) lists them all.

A secret is a convenience for a Bot, not a boundary against it: the Bot's shell can use the value, and redaction keeps it out of the Bot's context only. Save only values you would let that Bot use unattended.

Use a scoped, revocable key where the service offers one, so you can replace or revoke it without changing other work.

## Answer a waiting request

### In the browser

The Credential request Card is in the Chat where the Bot asked, and the roster row and the Chat header name the wait. Type the value in the Card and choose Save, or choose Not now to decline.

### From the CLI

`neha chat send` follows the run and asks for the value at a prompt that hides it. The terminal prints no value.

`neha vault requests` lists the requests that wait for you, with each request's id, Bot, Chat, label, and purpose. Submit one from another terminal by its id:

```bash
REQUEST_ID="<the request's id>"
target/debug/neha vault submit "$REQUEST_ID"
```

The command asks for the value at a prompt that hides it.

## See and remove entries

### In the browser

Settings has a Vault section. It lists your entries, with each entry's label, kind, hint, and the Bots that may use it. Choose Remove twice: the first press asks, and the second deletes the entry. The section never shows or reads back a value.

With no entry, the section says that a Bot asks for a credential in a Chat and the entry appears here.

### From the CLI

```bash
target/debug/neha vault list
```

The command prints each entry's id, label, kind, hint, and the Bots that may use it. Remove one by its id:

```bash
ENTRY_ID="<the entry's id>"
target/debug/neha vault remove "$ENTRY_ID"
```

Neither command prints a value.

## Change an entry

An entry's name never changes, because the name becomes the environment variable and is how the Bot names the entry. You can change the label, the hint, and the Bots that may use it.

### In the browser

Settings has an Edit action on each Vault row. The form holds the label, the hint, and the Bots: choose every Bot or a list of them. Choose Save, and the row shows the new values.

### From the CLI

`neha vault edit <entry>` changes one of your entries. Use the id that `neha vault list` prints:

```bash
ENTRY_ID="<the entry's id>"
target/debug/neha vault edit "$ENTRY_ID" --label "Weather API" --hint "Use to read the forecast."
target/debug/neha vault edit "$ENTRY_ID" --all-bots
target/debug/neha vault edit "$ENTRY_ID" --bot "$BOT_ID"
```

`--all-bots` offers the entry to every Bot, and a repeated `--bot` offers it to those Bots only. Without either option, the Bots do not change. The next action of a Bot that may use the entry gets the value under the same name. The Bot sees the new hint the next time it lists your entries.

## Replace its value

You can put a new value into an entry without changing its name, so its environment variable and the Bots that may use it stay the same. The Vault keeps the new value only, and no client shows either value again.

### In the browser

Choose Replace value on the row in Settings. The form has one field that hides the value. Type the new value and choose Replace; the next action that carries the entry gets it.

### From the CLI

```bash
ENTRY_ID="<the entry's id>"
NEHA_VAULT_VALUE=… target/debug/neha vault replace "$ENTRY_ID"
```

The value comes from `NEHA_VAULT_VALUE` or a prompt that hides it, never from the command line. The command prints no value.

### If the Space stops during a replacement

A replacement is safe to interrupt, and the entry is never unavailable. If the Space stops before the change reaches the record, the old value remains. If the Space stops after the change reaches the record, the new value is used, because its bytes were already sealed on disk.

The entry never holds a half-written value.

## Save a credential from the CLI

You can create a `secret` entry without a Chat. The value comes from `NEHA_VAULT_VALUE` or a prompt that hides it, never from the command line:

```bash
NEHA_VAULT_VALUE=… target/debug/neha vault set secret weather-api-key \
  --label "Weather API" --hint "Use to read the forecast."
```

The entry is offered to every Bot that acts for you. An entry a Bot asked for is offered only to the Bot that asked.

## Backups

A backup of the Space restores the Vault only with the Vault's master key. [Storage](storage.md#backup) covers backups and the key.

## Limits

- Only `secret` entries can be created; `key`, `login`, `card`, and `contact` entries are not available.
- A saved entry is used whenever a Bot that may use it runs; there is no card that asks before each use.
- A value is at most 16 KiB, and you can hold at most 1000 entries.
- A Bot cannot generate a password, import entries from a password manager, or keep an entry for a single run.
- The Vault is not searched.
