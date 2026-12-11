# Vault

A Bot can ask you for a credential in a Chat, such as an API key, an SSH key, or a database password. The secret goes to the Space's Vault and never enters the Chat or Group, the Record, or the Bot's context. This guide shows how a Bot asks, how you answer with a new or saved entry, how to change an entry or replace its values, and how to see, repair, or remove your entries. It follows [Quick start](quickstart.md), so the Space, a Bot, and a Chat already exist.

## What the Vault is

The Vault is the Space's store of credentials. Each item is a Vault entry: it has a name, a template or a custom schema, a label, a hint on when to use it, the readable values its fields hold, and the Bots that may use it.

A template gives an entry its fields. [Templates](#templates) lists the four built-in templates and the fields a custom entry declares.

A field marked secret is write-only. No client shows it again after you save it, and the Bot never reads it. The other fields are readable values: a Bot that may use the entry reads them, and you can change them later.

An entry's name never changes. It derives the environment variables that carry the entry's secret values, and it is how a Bot names the entry. You can change its label, hint, readable values, and Bots, and replace its secret values.

The Vault shows when a Bot last used each entry, or that no Bot has used it yet.

## Templates

| Template | Fields (`*` required, `x-secret` write-only) |
| --- | --- |
| `secret` | `value`* |
| `ssh` | `host`*, `port` (default 22), `username`*, `private_key` (multiline secret), `passphrase` (secret), `password` (secret) |
| `login` | `url`*, `username`*, `password`* (secret) |
| `database` | `engine`, `host`*, `port`, `database`, `username`, `password`* (secret) |
| `custom` | The fields a Bot's request or your schema file declares |

An `ssh` entry needs at least one secret value, so a key, a passphrase, or a password alone is enough. The other secret fields may stay empty.

A custom schema is a flat JSON Schema object that declares one to twelve fields and at least one secret field. [Vault design](../specs/vault/design.md#schema) lists the allowed field types, formats, limits, and the `x-secret` rule.

## Ask for a credential

You do not save the credential in Settings first. Ask the Bot to do the work that needs it. When it needs a credential, the Bot asks in the Chat with a Credential request Card, and the Bot's roster row names the wait.

The Card names the Bot that asked, the entry's label, the Bot's purpose, and the entry's name. The fields come from the request's template or schema, and the Card may start the readable fields with values such as a host or a username.

The Card warns that secret values go to the Vault and are available to the Bot's shell.

### With a new entry

Fill the fields. A secret field hides what you type, and a multiline secret field also offers a file from your machine.

The `Save to your Vault` switch is on by default. Leave it on to save the entry in the Vault. Turn it off to keep the entry for this Run only: the Vault does not list it, and its values and grant end when the Run finishes.

Choose Save and continue, and the Bot continues from where it stopped.

### With an entry you already hold

When you hold a readable entry, the Card offers a second mode. Choose Use an existing entry, pick the entry, then choose whether the Bot may use it for this Run only or from now on.

A persistent grant adds that Bot to the entry's Bots. A Run-only grant ends with the Run and changes no sharing.

Choose Grant and continue, and the Bot continues with the entry's values.

### Decline

Choose Not now to decline. The Run continues, and the Bot receives a refusal that names the credential. The Bot says what it will do instead, and no entry is created or changed.

Do not paste a credential into the Chat: the Bot reads that text and keeps it.

## Where the Bot uses a secret value

A single-value `secret` entry's name becomes an environment variable: the name in upper case, with each `-` changed to `_`. An entry named `weather-api-key` reaches the Bot's actions as `WEATHER_API_KEY`.

A structured entry joins the name and the field: an entry named `prod-bastion` with a secret field `passphrase` reaches the action as `PROD_BASTION_PASSPHRASE`.

A multiline secret value, such as a private key, is written to a private file in the action's sandbox. On Linux and macOS the file is readable only by its owner, with mode 0600. Its variable ends in `_FILE` and holds the file path: `prod-bastion` with a `private_key` field reaches the action as `PROD_BASTION_PRIVATE_KEY_FILE`. The file is removed when the action ends.

The Space puts the values in the environment of every action of a run, when the User the Bot acts for owns the entry and the entry lists that Bot. Commands, file tools, and skill scripts all get them, on a Local Computer and a Hosted Computer.

Saving an entry, or granting, changing, or replacing it, is your approval for delivery: the Space puts the values in the environment of every action that may use the entry, with no separate card for each use.

Neha refuses a name whose variable would replace the environment the Space sets, such as `PATH` or a name starting with `NEHA_`. [Vault design](../specs/vault/design.md#names-and-limits) lists the reserved names.

A secret is a convenience for a Bot, not a boundary against it: the Bot's shell can use the value, and redaction keeps it out of the Bot's context only. Save only values you would let that Bot use unattended.

Use a scoped, revocable key where the service offers one, so you can replace or revoke it without changing other work.

## Answer a request from the CLI

`neha chat send` follows the run. A single-value request asks for the value at a prompt that hides it and submits it. A structured request prints the Card's fields and the command that answers it, and the terminal prints no secret value.

`neha vault requests` lists the requests that wait for you, with each request's id, Bot, Chat or Group, label, and purpose. A structured request also shows its template and defaults. Submit one from another terminal by its id:

```bash
REQUEST_ID="<the request's id>"
target/debug/neha vault submit "$REQUEST_ID"
```

The command asks for the request's fields. Set a readable field with `--field <field>=<value>` and a secret field with `--secret-file <field>=<path>`, or answer the prompts. The terminal prints no secret value.

To answer with an entry you already hold:

```bash
ENTRY_ID="<the entry's id>"
target/debug/neha vault submit "$REQUEST_ID" --grant-entry "$ENTRY_ID"
```

Add `--ephemeral` to grant the entry for this Run only. Without it, the Bot keeps the entry from now on. `--persistent` names that default when you also pass `--grant-entry`.

Add `--ephemeral` without `--grant-entry` to keep a newly filled entry for this Run only.

To decline:

```bash
target/debug/neha vault decline "$REQUEST_ID"
```

The Run continues without the entry, and the Bot receives the refusal. A request that has expired is refused with a message, and its Run has already continued.

## Create an entry from the CLI

You can create an entry without a Chat. The command names the entry's name, label, and hint, and `--template` decides its fields.

A single-value entry reads its value from `NEHA_VAULT_VALUE` or a prompt that hides it. Without `--template`, the command saves the `secret` template:

```bash
NEHA_VAULT_VALUE=… target/debug/neha vault set weather-api-key \
  --label "Weather API" --hint "Use to read the forecast."
```

An SSH entry names its readable fields with `--field` and its secret fields with `--secret-file`:

```bash
target/debug/neha vault set prod-bastion \
  --label "Production bastion" --hint "Reach the production host" \
  --template ssh \
  --field host=10.0.1.5 --field username=ubuntu \
  --secret-file private_key="$HOME/.ssh/id_ed25519"
```

A database or login entry uses the same flags:

```bash
target/debug/neha vault set acme-db \
  --label "ACME database" --hint "Read the ERP data" \
  --template database \
  --field engine=postgres --field host=db.internal --field port=5432 \
  --field database=erp --field username=readonly \
  --secret-file password=/run/secrets/acme-db
```

A custom entry takes its schema from a local JSON file:

```json
{
  "type": "object",
  "fields": [
    { "key": "region", "type": "string", "title": "Region" },
    { "key": "token", "type": "string", "title": "Token", "x-secret": true }
  ],
  "required": ["region", "token"]
}
```

Save that file as `acme-schema.json`, then create the entry:

```bash
target/debug/neha vault set acme-custom \
  --label "ACME custom" --hint "Use with the ACME tool" \
  --template custom --schema-file ./acme-schema.json \
  --field region=eu-west --secret-file token=/run/secrets/acme-token
```

Without `--all-bots` or `--bot`, the entry is offered to every Bot that acts for you. `--all-bots` states that explicitly, and a repeated `--bot <id>` offers the entry to those Bots only:

```bash
target/debug/neha vault set weather-api-key \
  --label "Weather API" --hint "Use to read the forecast." \
  --bot "$BOT_ID"
```

A secret value never comes from an argument. A single-value entry reads `NEHA_VAULT_VALUE`, and every secret field reads a `--secret-file` or a hidden prompt. The command prints no secret value.

The legacy form `neha vault set secret <name>` saves the same single-value entry.

## Reuse an entry

The Card's second mode answers a request with an entry you already hold, for one Run or from now on. From the CLI, `--grant-entry` answers the same way: `--ephemeral` keeps the grant for the Run, and the default keeps it until you revoke it.

A persistent grant adds the Bot to the entry's Bots. A Run-only grant changes no sharing and ends with the Run. Both keep the entry's name, values, and last use.

## One-off credentials

A one-off credential answers one request for one Run. The Vault does not list it, and its secret values and grant are removed when the Run finishes, in the same transaction that records the Run's end.

The Card saves one when `Save to your Vault` is off, and the CLI saves one with `neha vault submit --ephemeral`.

After the Run, the Space no longer holds the value to scrub it from a later Run's output. Review what the Bot did with the value before the Run ends.

## See entries

### In the browser

Settings has a Vault section. Each row shows the entry's label, its template, its hint, its name, the variables its secret values arrive under, the Bots that may use it, and when a Bot last used it.

The section never shows or reads back a secret value.

An entry whose stored value the Space cannot read shows a Needs attention warning. Its other fields still show, and you can replace the value to repair it.

With no entry, the section says that a Bot asks for a credential in a Chat and the entry appears here.

### From the CLI

```bash
target/debug/neha vault list
```

The command prints one row per entry: its id, label, template, name, hint, the Bots that may use it, its readable values, the environment variables that carry its secret values, and when a Bot last used it. An entry the Space cannot read is marked `needs attention`.

A variable shown as `env` holds a secret value; a variable shown as `file_env` holds the path of a key file. The command prints no secret value.

Remove an entry by its id:

```bash
ENTRY_ID="<the entry's id>"
target/debug/neha vault remove "$ENTRY_ID"
```

## Change an entry

An entry's name, kind, and schema never change, because the name derives the environment variables and is how the Bot names the entry.

### In the browser

Settings has an Edit action on each Vault row. The form holds the label, the hint, the readable fields of a structured entry, and the Bots: choose every Bot or a list of them, including no Bot at all.

The readable fields of a structured entry show under Fields; leave a field empty to clear an optional one. Choose Save, and the row shows the new values.

### From the CLI

`neha vault edit <entry>` changes one of your entries. Use the id that `neha vault list` prints:

```bash
ENTRY_ID="<the entry's id>"
target/debug/neha vault edit "$ENTRY_ID" --label "Weather API" --hint "Use to read the forecast."
target/debug/neha vault edit "$ENTRY_ID" --field host=10.0.2.7
target/debug/neha vault edit "$ENTRY_ID" --all-bots
target/debug/neha vault edit "$ENTRY_ID" --bot "$BOT_ID"
```

`--all-bots` offers the entry to every Bot, and a repeated `--bot` offers it to those Bots only. Without either option, the Bots do not change. The next action of a Bot that may use the entry gets the values under the same variables. The Bot reads the new hint the next time it lists your entries.

An entry with no Bot is paused rather than removed. Deleting a Bot removes it from every entry that named it.

## Replace secret values

You can replace an entry's secret values without changing its name, so its variables and the Bots that may use it stay the same. The Vault keeps only the new values, and no client shows either value again.

### In the browser

Choose Replace value on the row in Settings. A single-value entry shows one field that hides the value. A structured entry shows its secret fields, and you fill only the fields you want to change.

Choose Replace, and the next action that carries the entry gets the new values.

### From the CLI

```bash
ENTRY_ID="<the entry's id>"
NEHA_VAULT_VALUE=… target/debug/neha vault replace "$ENTRY_ID"
```

For a single-value entry, the value comes from `NEHA_VAULT_VALUE`, `--secret-file value=<path>`, or a prompt that hides it. For a structured entry, name each field you want to change with `--secret-file <field>=<path>`, or answer the hidden prompts:

```bash
target/debug/neha vault replace "$ENTRY_ID" --secret-file password=/run/secrets/new-password
```

The command prints no secret value. Replacing a value repairs an entry marked `needs attention`.

### If the Space stops during a replacement

A replacement is safe to interrupt, and the entry is never unavailable. If the Space stops before the transaction commits, the old values remain. If it stops after the transaction commits, the new values are used, because the stored values and the record change committed together.

The entry never holds a half-written value.

## If an entry needs attention

The Space cannot read an entry's value when its stored value is missing or damaged, for example after a restore with a different master key. Settings shows a needs-attention warning on the row, and `neha vault list` marks the entry `needs attention`.

An ordinary Bot action keeps working while an entry needs attention: the Space leaves that entry's variables out, delivers the other entries, and the action runs; no error about the value reaches the Bot.

If the Bot's Computer already received an earlier copy of that entry, a later action's output may repeat the value, so the Space withholds the output. The action still runs and keeps its status, and the Bot gets a neutral note in place of the output that names no entry and no value.

Two paths refuse instead of running with a partial selection: a call to an MCP server whose answer must be scrubbed of the entry, and a recovered action whose output must be scrubbed of it. Their failure names the entry, never the value.

Repair the entry by replacing its secret values in Settings or with `neha vault replace`; the warning clears when the new values are readable. If you no longer need the entry, remove it instead.

An upgrade from a version that kept Vault values in `secrets/vault-*.key` files does not import them. The Space leaves those files in place and logs one warning; entries created by that version need to be filled again.

## Rotate a value

When a service lets you issue more than one key, create the new key at the service first, then replace the entry's value with it. Once the Space delivers the new value, revoke the old key at the service. The entry keeps its name, so every Bot that may use it moves to the new key without another credential request.

Prefer a key scoped to the work that needs it and revocable on its own. [Where the Bot uses a secret value](#where-the-bot-uses-a-secret-value) covers what a saved value can reach.

## Back up, restore, and recover

A backup of a Space is its home directory with the objects in its File store, and it must include the Vault's master key. The database in the home holds the encrypted Vault values. [Storage](storage.md#backup) covers the backup and the key.

A restore with the same home and master key restores the entries with their values. A master key that changed or was lost leaves the entries in place but makes their sealed values unreadable; to use an entry again, replace its value with a current one from the service.

No command reads a value out, so the Space cannot recover a value its master key cannot open.

## Limits

- Every entry is of kind `secret`; the `key`, `login`, `card`, and `contact` kinds are not available. The `login` template is a `secret` entry shaped for a site login.
- An entry's name is 1 to 64 bytes of lower-case letters, digits, and dashes, and it starts and ends with a letter or a digit.
- An entry lists every Bot, some Bots, or none. Up to 64 Bots may be named, and an entry that names none is paused rather than removed.
- A single-line secret value is at most 16 KiB with no control character. A multiline secret value is at most 64 KiB, may keep line breaks and tabs, and holds no other control character. One entry's secret values total at most 128 KiB.
- A readable string value is at most 512 bytes and holds no control character.
- You can hold at most 1000 entries.
- A saved entry the Space can read is used without a card for each use.
- A Bot cannot generate a password or import entries from a password manager.
- The Vault is not searched.
