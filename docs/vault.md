# Vault

A Bot can ask you for a credential in a Chat, such as an API key, an SSH key, or a database password. The secret goes to the Space's Vault and never enters the Chat or Group, the Record, or the Bot's context. This guide shows how **Settings → Personal → Vault** lets you create, find, change, repair, and remove entries, how a Bot asks for one in a Chat, how you grant or revoke a Bot's access, and how MCP server credentials appear there. It follows [Quick start](quickstart.md), so the Space, a Bot, and a Chat already exist.

## What the Vault is

The Vault is the Space's store of credentials. Each item is a Vault entry: it has a name, a template or a custom schema, a label, a hint on when to use it, the readable values its fields hold, and the Bots that may use it.

A template gives an entry its fields. [Templates](#templates) lists the four built-in templates and the fields a custom entry declares.

A field marked secret is write-only. No client shows it again after you save it, and the Bot never reads it. The other fields are readable values: a Bot that may use the entry reads them, and you can change them later.

An entry's name never changes. It derives the environment variables that carry the entry's secret values, and it is how a Bot names the entry. You can change its label, hint, readable values, and Bots, and replace its secret values.

Each row's expansion shows when a Bot last used the entry, or that no Bot has used it yet.

## Templates

| Template | Fields (`*` required, `x-secret` write-only) |
| --- | --- |
| `secret` | `value`* |
| `ssh` | `host`*, `port` (default 22), `username`*, `private_key` (multiline secret), `passphrase` (secret), `password` (secret) |
| `login` | `url`*, `username`*, `password`* (secret) |
| `database` | `engine`, `host`*, `port`, `database`, `username`, `password`* (secret) |
| `custom` | The fields a Bot's request or your schema file declares |

An `ssh` entry needs at least one secret value, so a key, a passphrase, or a password alone is enough. The other secret fields may stay empty.

An `ssh` entry in the Vault stores a credential a Bot's shell or skill script uses; the secret reaches the command that needs it and never the Chat. An [SSH Computer](computer.md#add-an-ssh-computer) is a machine the Space signs in to on its own with a credential it seals, not a Vault entry.

A custom schema is a flat JSON Schema object that declares one to twelve fields and at least one secret field. [Vault design](../specs/vault/design.md#schema) lists the allowed field types, formats, limits, and the `x-secret` rule.

## Open the Vault

Open **Settings → Personal → Vault**. The section reads and changes your entries directly; it opens no separate page and does not return you to the main area.

On a phone, the section opens in place of the Settings list. The header's **Back** returns to that list.

The section header holds **Add credential**. With no entry, it also offers each template: **API key**, **SSH key**, **Website login**, **Database**, and **Custom**. Choosing one opens **Add credential** with that template selected. A Bot can also ask for a credential in a Chat.

With an entry, the section shows a search field and **Filters**. Choose **Filters** to expand the **Type** list, the **Bot** list, and the **Needs attention** switch. The control shows how many filters are active, and the search text does not count.

The section shows how many entries match only while a filter or the search narrows the list.

**MCP credentials** appears below when an MCP server holds a credential.

Each row shows the entry's template icon, label, template type, and the Bots that may use it. A **Needs attention** mark shows on every row whose value the Space cannot read.

Choose a row to expand it. The expansion shows its hint, name, readable values, variables, and last use. A secret value never shows.

A row's **…** menu holds **Edit**, **Replace value**, and **Remove**. **Remove** names the entry by its unique name and asks you to confirm; choose **Remove entry?** to finish, or **Cancel** to keep the entry.

**Add credential**, **Edit**, and **Replace value** open a form that slides in from the right on a wide screen and covers the screen on a phone. Closing the form returns to the same Settings section.

If nothing matches, choose **Clear filters** to see all your entries. A failed read keeps the rows the section already showed and offers Retry.

## Create an entry in the browser

Choose **Add credential** in Settings → Personal → Vault. The **Template** list offers **API key** (the default), **SSH key**, **Website login**, **Database**, and **Custom**.

The form takes a required label and hint, the template's fields, and the Bots that may use the entry. The name field starts from the label and updates with it until you change the name; the name derives the environment variables. The name and the template never change after you save.

Save the entry, and the section lists it. You do not need a Chat or a waiting request to create an entry.

New entries default to **All current and future Bots**. Clear that checkbox to choose individual Bots. On a new entry the list starts empty; when editing, the list starts with the Bots that already have access. An empty list pauses access until you grant it later.

### Create a custom entry

Choose **Custom** to declare the entry's fields yourself: add a row for each field, and name its key, title, and type. Say whether the field is required, and whether it is secret.

A secret field is write-only: it is never shown again, and the entry needs at least one. A secret string may be multiline, for a private key or a certificate; you can load its value from a file instead of typing it.

A readable field may offer a list of choices or a default value. The key is lower case with underscores, unique in the entry. [Vault design](../specs/vault/design.md#schema) lists the field types, limits, and the `x-secret` rule.

The form checks the schema before it saves. A refused field says what to fix, and nothing is created.

## Find and filter entries

The search field matches an entry's label, name, hint, and readable values; a secret value never matches.

**Filters** expands the **Type** list, the **Bot** list, and the **Needs attention** switch. The filters combine, and the control shows the number of active filters; search text does not count.

A Bot filter shows the entries that Bot may use. A Type filter shows one template. **Needs attention** shows the entries whose stored value the Space cannot read.

Choose **All types** or **All Bots**, turn the switch off, or clear the search to widen the list. **Clear filters** clears the search and every filter.

## MCP server credentials

The Vault shows MCP server credentials read-only. The section lists each server that holds a credential, with its name, who connected it, whether the server serves the Space or one User, where its credential is held, and whether it is connected.

The Vault never shows an MCP credential's value, and it never replaces or removes one. **Manage in Plugins** opens [Plugins](plugins.md#in-the-browser-client) on its Added list, which connects, replaces, and removes them. [MCP servers](mcp.md#in-the-browser-client) covers the connection.

A server with no credential is absent from the section; a public server needs none.

## Ask for a credential

You can create an entry in Settings → Personal → Vault before a Bot needs one. A Bot can also ask in a Chat: when it needs a credential, it asks with a Credential request Card, and the Bot's roster row names the wait.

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

The Space puts the values in the environment of a run's shell and skill-script actions, when the User the Bot acts for owns the entry and the entry lists that Bot. Delivery covers those actions on a Local Computer and a Hosted Computer, and the file tools receive no Vault value.

Saving an entry, or granting, changing, or replacing it, is your approval for delivery: each later shell and skill-script action that may use the entry gets the values, with no separate card for each use.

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

The `ssh` schema defaults `port` to 22, so the entry records `22` without `--field port`.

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

By default the entry is offered to every Bot that acts for you. `--all-bots` states that explicitly, and a repeated `--bot <id>` offers the entry to those Bots only:

```bash
target/debug/neha vault set weather-api-key \
  --label "Weather API" --hint "Use to read the forecast." \
  --bot "$BOT_ID"
```

`--no-bots` saves the entry with no Bot, so it stays paused until you grant it to one. It cannot be combined with `--all-bots` or `--bot`:

```bash
target/debug/neha vault set archive-key \
  --label "Archive key" --hint "Use to read the archive" \
  --no-bots
```

A secret value never comes from an argument. A single-value entry reads `NEHA_VAULT_VALUE`, and every secret field reads a `--secret-file` or a prompt. The CLI asks for a single-line secret at a prompt that hides it, and for a multiline secret it asks for a visible file path and reads the value from that file. `--secret-file` remains the scripted path. The command prints no secret value.

The legacy form `neha vault set secret <name>` saves the same single-value entry.

## Reuse an entry

The Card's second mode answers a request with an entry you already hold, for one Run or from now on. From the CLI, `--grant-entry` answers the same way: `--ephemeral` keeps the grant for the Run, and the default keeps it until you revoke it.

A persistent grant adds the Bot to the entry's Bots. A Run-only grant changes no sharing and ends with the Run. Both keep the entry's name, values, and last use.

To grant an entry later, change its Bots in Settings → Personal → Vault or grant it from the Bot's Vault tab; [Grant or revoke a Bot's access](#grant-or-revoke-a-bots-access) covers both.

## One-off credentials

A one-off credential answers one request for one Run. The Vault does not list it, and its secret values and grant are removed when the Run finishes, in the same transaction that records the Run's end.

The Card saves one when `Save to your Vault` is off, and the CLI saves one with `neha vault submit --ephemeral`.

After the Run, the Space no longer holds the value to scrub it from a later Run's output. Review what the Bot did with the value before the Run ends.

## Grant or revoke a Bot's access

An entry's Bots decide which Bots may use it. Change them in the Add credential or Edit form in Settings → Personal → Vault: choose every Bot, the Bots you pick, or no Bot. An entry with no Bot is paused, not removed.

To grant a Bot an entry you already hold, open the Bot's details panel from its Chat header and choose its **Vault** tab. Under **Granted access**, choose the entry in **Choose an existing entry**, then choose **Add**. The Bot joins the entry's Bots, and the entry's other Bots stay.

The tab lists the entries that Bot may use. **Revoke** appears on any entry whose Bots are a chosen list, asks you to confirm, and then removes this Bot while keeping the entry and its other Bots.

If another change got there first, the tab refuses the write, reads the list again, and you can try again.

An entry that every Bot may use shows the marker **All Bots** and no Revoke action. Its hint says: *Every Bot can use this entry. To revoke it for this Bot, change access in Settings → Vault.*

A grant for one Run stays in the Chat's Credential request Card and ends with that Run, so the Bot's Vault tab never lists it. Deleting a Bot removes it from every entry that named it; an entry left with no Bot is paused.

## List entries from the CLI

```bash
target/debug/neha vault list
```

The command prints one row per entry: its id, label, template, name, hint, the Bots that may use it, its readable values, the environment variables that carry its secret values, and when a Bot last used it. It prints the Bots as `bots all`, `bots <ids>`, or `bots none`, so a paused entry reads `bots none`. An entry the Space cannot read is marked `needs attention`.

A variable shown as `env` holds a secret value; a variable shown as `file_env` holds the path of a key file. The command prints no secret value.

Remove an entry by its id:

```bash
ENTRY_ID="<the entry's id>"
target/debug/neha vault remove "$ENTRY_ID"
```

## Change an entry

An entry's name, kind, and schema never change, because the name derives the environment variables and is how the Bot names the entry.

### In the browser

Choose **Edit** in the row's **…** menu. Its form holds the label, the hint, the readable fields of a structured entry, and the Bots: choose every Bot, a list of them, or no Bot at all. The name and the template stay read-only.

The readable fields of a structured entry show under Fields; leave a field empty to clear an optional one. Choose **Save changes**, and the expanded row shows the new values.

### From the CLI

`neha vault edit <entry>` changes one of your entries. Use the id that `neha vault list` prints:

```bash
ENTRY_ID="<the entry's id>"
target/debug/neha vault edit "$ENTRY_ID" --label "Weather API" --hint "Use to read the forecast."
target/debug/neha vault edit "$ENTRY_ID" --field host=10.0.2.7
target/debug/neha vault edit "$ENTRY_ID" --clear-field database
target/debug/neha vault edit "$ENTRY_ID" --all-bots
target/debug/neha vault edit "$ENTRY_ID" --bot "$BOT_ID"
target/debug/neha vault edit "$ENTRY_ID" --no-bots
```

`--all-bots` offers the entry to every Bot, a repeated `--bot` offers it to those Bots only, and `--no-bots` pauses it with no Bot. Without any of them, the Bots do not change. The next action of a Bot that may use the entry gets the values under the same variables. The Bot reads the new hint the next time it lists your entries.

`--clear-field <key>` clears an optional readable field, and the option repeats. A required, secret, or unknown field is refused, and the option combines with `--field` to change other fields.

An entry with no Bot is paused rather than removed. Deleting a Bot removes it from every entry that named it.

## Replace secret values

You can replace an entry's secret values without changing its name, so its variables and the Bots that may use it stay the same. The Vault keeps only the new values, and no client shows either value again.

### In the browser

Choose **Replace value** in the row's **…** menu. A single-value entry shows one field that hides the value. A structured entry shows its secret fields, and you fill only the fields you want to change; a blank optional field keeps its stored value.

Choose an optional field's **Clear** box to remove its stored value. A checked box ignores anything typed in that field, and a required secret field has no clear choice.

Choose Replace, and the next action that carries the entry gets the new values.

### From the CLI

```bash
ENTRY_ID="<the entry's id>"
NEHA_VAULT_VALUE=… target/debug/neha vault replace "$ENTRY_ID"
```

For a single-value entry, the value comes from `NEHA_VAULT_VALUE`, `--secret-file value=<path>`, or a prompt that hides it. For a structured entry, name each field you want to change with `--secret-file <field>=<path>`, or answer the prompts:

```bash
target/debug/neha vault replace "$ENTRY_ID" --secret-file password=/run/secrets/new-password
target/debug/neha vault replace "$ENTRY_ID" --clear-secret passphrase
```

`--clear-secret <key>` clears an optional secret field, and the option repeats. A required, non-secret, or unknown field is refused, and the Space refuses clearing the entry's last secret. The option combines with `--secret-file` to change other fields.

The command prints no secret value. Replacing a value repairs an entry marked `needs attention`.

### If the Space stops during a replacement

A replacement is safe to interrupt, and the entry is never unavailable. If the Space stops before the transaction commits, the old values remain. If it stops after the transaction commits, the new values are used, because the stored values and the record change committed together.

The entry never holds a half-written value.

## If an entry needs attention

The Space cannot read an entry's value when its stored value is missing or damaged, for example after a restore with a different master key. The Vault shows a **Needs attention** mark on the row, and `neha vault list` marks the entry `needs attention`.

An ordinary Bot action keeps working while an entry needs attention: the Space leaves that entry's variables out, delivers the other entries, and the action runs; no error about the value reaches the Bot.

If the Bot's Computer already received an earlier copy of that entry, a later action's output may repeat the value, so the Space withholds the output. The action still runs and keeps its status, and the Bot gets a neutral note in place of the output that names no entry and no value.

Two paths refuse instead of running with a partial selection: a call to an MCP server whose answer must be scrubbed of the entry, and a recovered action whose output must be scrubbed of it. Their failure names the entry, never the value.

Repair the entry by replacing its secret values in Settings → Personal → Vault or with `neha vault replace`; the warning clears when the new values are readable. If you no longer need the entry, remove it instead.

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
- The roster's Search does not cover the Vault. The Vault's search matches labels, names, hints, and readable values, never secret values.
