# Vault

A Bot can ask you for a credential in a Chat, such as an API key. The value goes to the Space's Vault and never enters the conversation, the record, or the Bot's context. This guide shows how a Bot asks, how you answer, and how to see and remove your Vault entries. It follows [Quick start](quickstart.md), so the Space, a Bot, and a Chat already exist.

## What the Vault is

The Vault is the Space's store of passwords and keys. Each item is a Vault entry: it has a kind, a name, a label, a hint on when to use it, and the Bots that may use it. A value is sealed on disk, and no client shows it again after you save it.

A Bot never reads a value from the Vault. It reads the entry's name, kind, and hint, and the Space puts a `secret` entry's value into the environment of the Bot's actions. The Space then scrubs the value from the result of every action, so what the Bot reads back holds no value.

Only `secret` entries are available. [Limits](#limits) lists what is not available.

## Ask for a credential

You do not save the credential in Settings first. Ask the Bot to do the work that needs it. When it needs a credential, the Bot asks in the Chat with a Credential request Card, and the Bot's roster row names the wait.

The Card shows the label the Bot gives the entry, what the Bot needs it for, and the entry's name. Type the value into the field; it hides what you type. Choose Save to store the value in the Vault, and the Bot continues from where it stopped. Choose Not now to decline, and the run ends; the Bot says that it stopped.

The value is in the entry, not in the conversation. The Chat, the record, and every client show the request and never its value. Do not paste a credential into the Chat: the Bot reads that text and keeps it.

## Where the Bot uses a secret

A `secret` entry's name becomes an environment variable: the name in upper case, with each `-` changed to `_`. An entry named `weather-api-key` reaches the Bot's actions as `WEATHER_API_KEY`.

The Space puts the value in the environment of every action of a run, when the User the Bot acts for owns the entry and the entry lists that Bot. Commands, file tools, and skill scripts all get it, on a Local Computer and a Hosted Computer.

Neha refuses a name whose variable would replace the environment the Space sets, such as `PATH` or a name starting with `NEHA_`. [Bot design](../specs/bot/design.md#credentials) lists them all.

A secret is a convenience for a Bot, not a boundary against it: the Bot's shell can use the value, and redaction keeps it out of the Bot's context only. Save only values you would let that Bot use unattended.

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

Settings has a Vault section. It lists your entries, with each entry's label, kind, hint, and the Bots that may use it. Choose Remove and confirm to delete an entry. The section never shows or reads back a value.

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
- You cannot change an entry's label, hint, or Bots after saving it. Remove the entry and ask the Bot again.
- You cannot change a value from Settings or the CLI. A Bot replaces it by asking for the same name again.
- A value is at most 16 KiB, and you can hold at most 1000 entries.
- A Bot cannot generate a password, import entries from a password manager, or keep an entry for a single run.
- The Vault is not searched.
