# Vault

A Bot can ask you for a credential in a Chat, such as an API key, an SSH key, or a database password. You can also save everyday details a Bot needs, such as a website login or a contact's phone number. Secret values go to the Space's Vault and never enter the Chat or Group, the Record, or the Bot's context. This guide shows how **Settings → Vault** lets you create, find, change, repair, and remove entries, how a Bot asks for one in a Chat, how you grant or revoke a Bot's access, and how MCP server credentials appear there. It follows [Quick start](quickstart.md), so the Space, a Bot, and a Chat already exist.

## What the Vault is

The Vault is the Space's store of credentials and everyday details. Each item is a Vault entry: it has a name, a template or a custom schema, a label, a hint on when to use it, the readable values its fields hold, and the Bots that may use it.

A template gives an entry its fields. [Templates](#templates) lists the built-in templates and the fields a custom entry declares.

A field marked secret is write-only. No client shows it again after you save it, and the Bot never reads it. The other fields are readable values: a Bot that may use the entry reads them, and you can change them later.

A contact entry has no secret value. It records a person or place and how to reach them, and a Bot may read those details.

An entry's name never changes. It derives the environment variables that carry the entry's secret fields, and it is how a Bot names the entry. You can change its label, hint, readable values, and Bots, and replace its secret values.

## Templates

| Template | Fields (`*` required, secret write-only) |
| --- | --- |
| `secret` | `value`* (the API key, token, or single password) |
| `ssh` | `host`*, `port` (default 22), `username`*, `private_key` (multiline secret), `passphrase` (secret), `password` (secret) |
| `login` | `url`*, `username`*, `password`* (secret) |
| `card` | `card_number`* (secret, Luhn-checked), `exp_month`*, `exp_year`*, `cvv` (secret), `cardholder_name`, `billing_street`, `billing_city`, `billing_postal`, `billing_country`, plus Space-derived `brand` and `last4` |
| `database` | `engine`, `host`*, `port`, `database`, `username`, `password`* (secret) |
| `contact` | `contact`* (the person or place), `phone`, `email`, `address` |
| `custom` | The fields a Bot's request, the browser form, or your schema file declares |

A `card` entry is validated locally (Luhn checksum, card network, expiry range, and optional 3–4 digit security code) without contacting any external payment gateway. The Space derives `brand` and `last4` from `card_number`, never injects a payment card into shell or skill-script environments, and always asks for a one-time User confirmation before a Bot blindly fills it into a browser, screen, or desktop app.

An `ssh` entry needs at least one secret value, so a key, a passphrase, or a password alone is enough. The other secret fields may stay empty.

A `contact` entry has no secret field. Its values are public details a Bot may read, and the entry has nothing to replace.

An `ssh` entry in the Vault stores a credential a Bot's shell or skill script uses; the secret reaches the command that needs it and never the Chat. An [SSH Computer](computer.md#add-an-ssh-computer) is a machine the Space signs in to on its own with a credential it seals, not a Vault entry.

A custom schema is a flat JSON Schema object that declares one to twelve fields (see [CONTEXT.md](../CONTEXT.md) for the schema model and [Vault](../specs/vault.md) for the product boundary). The browser's field builder and a custom schema file both allow readable fields alone or a mix of readable and secret fields.

## Open the Vault

Open **Settings → Vault**. The Vault is a section inside the Settings panel. Its list, each entry page, and each form open in that panel.

On a phone, the Settings header names the page that is open, and its **Back** returns to the entry list or to the Settings list. On a wide screen the section list stays visible as you browse entries and forms.

On a wide screen, the Vault toolbar has **Add credential**. On a phone, the Settings header has **Add**. Search starts collapsed.

Plugin-managed MCP credentials appear in their own section below your personal entries and are not counted in the groups. A blank personal list does not mean that no plugin has a credential.

## Browse the list

The Vault shows five groups, even when you have no personal entries. The count next to each group reflects your search text and Bot filter.

- **All** shows all matching personal entries.
- **Logins** shows website logins.
- **Payment** shows payment cards.
- **Contacts** shows contact details.
- **Secrets** shows environment secrets, SSH keys, database accounts, and custom entries.

When **Logins**, **Payment**, or **Contacts** is empty, you can add that type of entry directly from the group. Clear any search text or Bot filter first.

Each row shows the entry's label and a short summary of its readable values. An entry with no readable values names its type. On a wide screen the row also names the Bots that may use it; the entry's own page shows its technical name.

A row whose saved value the Space cannot read shows **Needs attention** instead of the summary. Choose a row to open its entry page.

## Search and narrow the list

Choose **Search Vault** to open the search row. The search matches an entry's label, name, hint, and readable values; it never matches a secret value.

The search row also narrows by Bot: **All Bots**, **No Bot can use it**, or one Bot. The Bot scope combines with the search text and the chosen group.

Choose **Close** or press Escape to clear the search text and Bot filter without changing groups. Opening an entry and returning to the list keeps your filters.

If nothing matches, choose **Clear filters** to see all personal entries again. If a refresh fails, the Vault keeps any entries it already showed. Choose **Try again** to refresh the list.

## Add an entry

Open the add menu and choose **Website login**, **Payment card**, **Contact**, **Environment secret**, **SSH key**, **Database**, or **Custom**.

Everyday entries (**Website login**, **Payment card**, and **Contact**) open directly on their main fields, generate their internal identifier automatically, leave the label and hint optional, and default access to your Primary Bot inside a collapsible access section. Technical entries (**Environment secret**, **SSH key**, **Database**, and **Custom**) show their identifier explicitly, leave the hint optional, and start with no Bot selected until you grant access.

Choose **Add credential** to save the entry; the Vault returns to the list on **All** and clears the search text and the Bot scope. Choose **Cancel** to leave the form without saving; the search text, Bot scope, and group stay as they were. You do not need a Chat or a waiting request to create an entry.

### Add contact details

Choose **Contact** in the add menu. The form asks for the contact's name, phone, email, and address; only the contact name is required. These values are readable, so a Bot you grant access to can read them. A contact entry has no secret value, so it has no **Replace value** action; change its details with **Edit**.

### Create a custom entry

Choose **Custom** in the add menu. Add a row for each field, and name its key, title, and type. Say whether the field is required, and whether it is secret.

A secret field is write-only: it is never shown again. The other fields are readable, so a Bot you grant access to can read them. A long secret such as a government ID number can use the `plain_secret` format so it stays visible while you type and seals on submit. A multiline secret string, for a private key or a certificate, can load its value from a file instead of typing it.

A readable field may offer a list of choices or a default value. The key is lower case with underscores, unique in the entry (see [Vault](../specs/vault.md) for template and schema boundaries).

The form checks the schema before it saves. A refused field says what to fix, and nothing is created.

## Open an entry

Choose an entry in the list to open its page. The page shows the entry's type and label, its readable fields, its hint, the Bots that may use it, when a Bot last used it, and the identifier a Bot uses. A saved secret value never appears on the page.

The page offers **Edit**, a replace action (labeled **Replace value**, or **Replace secret** when the entry needs attention), and **Remove**. The replace action appears only for an entry with a secret field; a contact entry shows **Edit** and **Remove**.

## Change an entry

Choose **Edit** on the entry page. The form holds the label, the hint, the readable fields, and the Bots: choose every Bot, a list of them, or no Bot. The name and the template stay read-only.

Leave a readable field empty to clear an optional one. Choose **Save changes**, and the entry page shows the new values.

If another client changed the entry's Bots before you save, the form refuses the change and offers **Load latest access**. Load it, review the Bots, and save again; the values you typed stay.

## Replace or repair a secret

Choose **Replace value** on the entry page. A single-value entry shows one field that hides the value. A structured entry shows its secret fields, and you fill only the fields you want to change; a blank optional field keeps its stored value.

Choose an optional field's **Clear** box to remove its stored value. A checked box ignores anything typed in that field, and a required secret field has no clear choice.

Choose **Replace**, and the next action that carries the entry gets the new values. The replaced values are overwritten and never shown again.

An entry marked **Needs attention** cannot be read. Open the entry, choose **Replace secret**, enter a new value for every required secret field, and save; the mark clears when the new values are readable. A contact entry has no secret field, so it has nothing to repair or replace; change its details with **Edit**.

## Remove an entry

Open the entry and choose **Remove**. The confirmation names the entry and its saved value, and states that Bots can no longer use it. Choose **Remove entry?** to finish, or **Cancel** to keep the entry.

## MCP server credentials

The Vault shows your plugin-managed MCP credentials read-only. The section lists each server for which you hold a personal credential, with its name and whether it is connected. Each member sees only their own connections; there is no shared Space credential.

The Vault never shows an MCP credential's value, and it never replaces or removes one. **Manage in Plugins** opens [Plugins](plugins.md#in-the-browser-client) on its Added list, where you sign in again, replace a token, or disconnect your credential. [MCP servers](mcp.md#in-the-browser-client) covers the connection.

A server for which you hold no personal credential is absent from the section; a public server needs none.

## Ask for a credential

You can create an entry in Settings → Vault before a Bot needs one. A Bot can also ask in a Chat: when it needs a credential or a one-time verification code, it sends a compact secure-form Card in the conversation stream at that point in the timeline, and the Bot's roster row names the wait.

The Card shows the title, whether it connects to your Vault or is a one-off secure form, and an **Open** action. In a Group it also names the Bot that asked. Choose **Open** to launch the focused secure-form dialog with the Bot's purpose and fields.

The fields come from the request's template or schema, and the form may prefill readable fields such as a site URL, host, or username. Focus starts on the first empty input so you can type straight away.

For a multi-step login, the Bot asks for only the fields of the current step, one step at a time; after an authentication failure, it asks again with `replace: true` and a clear title so you update the existing entry.

### With a new entry

Fill the fields. Password and API key fields mask what you type and offer an eye toggle for the current draft; a multiline secret field also offers loading from a local file; a one-time code field (`one_time_code`) stays visible while you type and hints OS OTP autofill while remaining sealed from the Bot and Record; a `plain_secret` field stays visible while you type so you can check a long number such as a government ID, then seals on submit. A request whose fields are all readable saves those values; the entry then holds no secret.

When the request allows saving, the **Securely save to your Vault** checkbox (or **Save to your Vault** when the form holds readable fields) is on by default. Leave it on to save the entry in the Vault, or turn it off to keep the answer for this Run only: the Vault does not list it, and its values and grant end when the Run finishes. The hint under the checkbox says whether the fields stay encrypted or are readable details.

One-off requests (`ephemeral_only`), such as verification codes, hide Vault branding, reuse tabs, and the save checkbox; their answers are always scoped to the current Run and removed when the Run ends.

Choose **Save and continue** (or **Submit** for one-off answers), and the Bot continues from where it stopped. Closing the dialog with Escape or the close button clears the draft without declining the request.

### With an entry you already hold

When a non-ephemeral request has compatible readable entries in your Vault, the dialog offers **Use an existing entry**. Entries are filtered to compatible shapes and ranked by exact name match, matching site or host, and matching template. When a strong match exists (same name or matching site/host), the dialog opens directly on the reuse tab.

Pick the entry, then choose whether the Bot may use it for this Run only or from now on. A persistent grant adds that Bot to the entry's Bots; a Run-only grant ends with the Run and changes no sharing.

Choose **Grant and continue**, and the Bot continues with the entry's values.

### Decline

Choose **Not now** in the dialog to decline. The Run continues, and the Bot receives a refusal that names the credential. The Bot says what it will do instead, and no entry is created or changed.

Do not paste a credential or verification code into the Chat: the Bot reads that text and keeps it.

## Where the Bot uses a secret value

A single-value `secret` entry's name becomes an environment variable: the name in upper case, with each `-` changed to `_`. An entry named `weather-api-key` reaches the Bot's actions as `WEATHER_API_KEY`.

A structured entry joins the name and each secret field: an entry named `prod-bastion` with a secret field `passphrase` reaches the action as `PROD_BASTION_PASSPHRASE`.

A multiline secret value, such as a private key, is written to a private temporary file for the action: a Hosted Computer writes it inside its sandbox, and a Local Computer writes it with its owner's rights. On Linux and macOS the file is readable only by its owner, with mode 0600. Its variable ends in `_FILE` and holds the file path: `prod-bastion` with a `private_key` field reaches the action as `PROD_BASTION_PRIVATE_KEY_FILE`. The file is removed when the action ends.

A contact entry has no secret value, so it reaches no action environment and records no use. A Bot reads its details from the entry listing.

### Shell and skill scripts

The Space puts the values in the environment of a run's shell and skill-script actions, when the User the Bot acts for owns the entry and the entry lists that Bot. Delivery covers those actions on a Local Computer and a Hosted Computer, and the file tools receive no Vault value.

Saving an entry, or granting, changing, or replacing it, is your approval for delivery: each later shell and skill-script action that may use the entry gets the values, with no separate card for each use.

### Blind screen and app typing

A Bot controlling a Computer screen or Local desktop app can also type a single-line secret field directly into a focused form field (`screen_act` with `type_secret`, or `app_act` with `type_secret` on a Local Computer), or fill one on a Hosted browser page through `browser_act` with `fill_secret` after a `browser_snapshot` (the page must be on HTTPS, or a non-card `http://` page after a one-time unencrypted-page Approval that pins the exact origin; payment cards stay HTTPS-only), without the plaintext ever entering the Bot's context, the Record, or action results. The Space resolves the secret from the Vault, sends it to the Computer daemon, records a `neha.vault.used` audit event, scrubs outputs, and the fill itself returns `"done"` without leaking length; a `screen_act` or `browser_act` batch result never contains the value or its length.

The browser origin check protects against page drift: a page that navigates away, changes origin, or leaves the approved HTTPS or HTTP origin after `browser_snapshot` is refused before the field is filled. It is not a binding between a saved entry and its login URL; the Bot still chooses which saved entry and which control to fill, just as `screen_act` can type an entry into the focused field. A pre-existing saved entry used for a blind fill still asks for a one-time Approval Card naming the entry, field, and target control.

If `browser_act` with `fill_secret` is refused because the page origin changed or a control is no longer valid, the Bot calls `browser_snapshot` to check the page and fills again directly from the existing Vault entry; it re-requests with `replace: true` and a clear title only when authentication truly failed.

- If you submitted or granted that entry during the current Run (including one-off passwords or verification codes), the Bot types it directly without asking a second time.
- If the Bot autofills a pre-existing saved entry from an earlier Run into a screen or app, Neha shows a one-time Approval Card (`Allow once` / `Deny`) naming the entry and field before typing.
- On a `http://` page, any non-card browser or screen secret fill asks a one-time Approval Card naming the unencrypted page origin and warning that others on the network may see the value; it never offers Always allow and skips Auto review. Payment cards cannot be filled on `http://` pages at all, and after a browser observation of an `http://` page the same rule applies to `screen_act` `type_secret`.

You can also fill a field yourself while you hold control of a Screen. The panel's **Vault** button lists your saved logins, payment cards, contacts, and custom entries that have single-line fields, and choosing a field types it on the Screen directly from the Space. This is your own action, not a Bot action: no Approval Card is shown, the value is not returned to your browser, and the fill writes no `neha.vault.used` event, record entry, or log line. The Space accepts only your persistent entries and only single-line text, integer, or number fields; multiline secret and file fields are refused. The Computer must accept composed text.

Neha refuses a name whose variable would replace the environment the Space sets, such as `PATH` or a name starting with `NEHA_` (enforced by Vault name validation; see [Vault](../specs/vault.md)).

A secret is a convenience for a Bot, not a boundary against it: the Bot's shell and screen actions can use the value, and redaction keeps it out of the Bot's context only. Save only values you would let that Bot use unattended.

Use a scoped, revocable key where the service offers one, so you can replace or revoke it without changing other work.

## Answer a request from the CLI

`neha chat send` follows the run. A single-value request asks for the value at a prompt that hides it and submits it. A structured request prints the Card's fields and the command that answers it, and the terminal prints no secret value.

`neha vault requests` lists the requests that wait for you, with each request's id, Bot, Chat or Group, label, and purpose. A structured request also shows its template and defaults. Submit one from another terminal by its id:

```bash
REQUEST_ID="<the request's id>"
neha vault submit "$REQUEST_ID"
```

The command asks for the request's fields. Set a readable field with `--field <field>=<value>` and a secret field with `--secret-file <field>=<path>`, or answer the prompts. A request whose schema has no secret field needs no secret file. The terminal prints no secret value.

To answer with an entry you already hold:

```bash
ENTRY_ID="<the entry's id>"
neha vault submit "$REQUEST_ID" --grant-entry "$ENTRY_ID"
```

Add `--ephemeral` to grant the entry for this Run only. Without it, the Bot keeps the entry from now on. `--persistent` names that default when you also pass `--grant-entry`.

Add `--ephemeral` without `--grant-entry` to keep a newly filled entry for this Run only. A one-off (`ephemeral_only`) request automatically submits ephemerally and refuses `--grant-entry`.

To decline:

```bash
neha vault decline "$REQUEST_ID"
```

The Run continues without the entry, and the Bot receives the refusal. A request that has expired is refused with a message, and its Run has already continued.

## Create an entry from the CLI

You can create an entry without a Chat. The command names the entry's name, label, and hint, and `--template` decides its fields.

A single-value entry reads its value from `NEHA_VAULT_VALUE` or a prompt that hides it. Without `--template`, the command saves the `secret` template:

```bash
NEHA_VAULT_VALUE=… neha vault set weather-api-key \
  --label "Weather API" --hint "Use to read the forecast."
```

An SSH entry names its readable fields with `--field` and its secret fields with `--secret-file`:

```bash
neha vault set prod-bastion \
  --label "Production bastion" --hint "Reach the production host" \
  --template ssh \
  --field host=10.0.1.5 --field username=ubuntu \
  --secret-file private_key="$HOME/.ssh/id_ed25519"
```

The `ssh` schema defaults `port` to 22, so the entry records `22` without `--field port`.

A database or login entry uses the same flags:

```bash
neha vault set acme-db \
  --label "ACME database" --hint "Read the ERP data" \
  --template database \
  --field engine=postgres --field host=db.internal --field port=5432 \
  --field database=erp --field username=readonly \
  --secret-file password=/run/secrets/acme-db
```

A contact entry declares its public fields with `--field`, and needs no secret file:

```bash
neha vault set ada-contact \
  --label "Ada Lovelace" --hint "Reach Ada about the project" \
  --template contact \
  --field contact="Ada Lovelace" --field phone="+15550100" \
  --field email="ada@example.test"
```

A schema without a secret field has nothing for `--secret-file` to fill, and the command refuses the option. Set its fields with `--field` instead.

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
neha vault set acme-custom \
  --label "ACME custom" --hint "Use with the ACME tool" \
  --template custom --schema-file ./acme-schema.json \
  --field region=eu-west --secret-file token=/run/secrets/acme-token
```

A custom schema file may declare public fields alone; then the command saves the values you set with `--field` and needs no secret value.

By default the entry is offered to every Bot that acts for you. `--all-bots` states that explicitly, and a repeated `--bot <id>` offers the entry to those Bots only:

```bash
neha vault set weather-api-key \
  --label "Weather API" --hint "Use to read the forecast." \
  --bot "$BOT_ID"
```

`--no-bots` saves the entry with no Bot, so it stays paused until you grant it to one. It cannot be combined with `--all-bots` or `--bot`:

```bash
neha vault set archive-key \
  --label "Archive key" --hint "Use to read the archive" \
  --no-bots
```

A secret value never comes from an argument. A single-value entry reads `NEHA_VAULT_VALUE`, and every secret field reads a `--secret-file` or a prompt. The CLI asks for a single-line secret at a prompt that hides it, and for a multiline secret it asks for a visible file path and reads the value from that file. `--secret-file` remains the scripted path. The command prints no secret value.

## Reuse an entry

The Card's second mode answers a request with an entry you already hold, for one Run or from now on. From the CLI, `--grant-entry` answers the same way: `--ephemeral` keeps the grant for the Run, and the default keeps it until you revoke it.

A persistent grant adds the Bot to the entry's Bots. A Run-only grant changes no sharing and ends with the Run. Both keep the entry's name, values, and last use.

To grant an entry later, change its Bots in Settings → Vault or grant it from the **Vault** section under **Tools & permissions → Tools & credentials** in the Bot's settings; [Grant or revoke a Bot's access](#grant-or-revoke-a-bots-access) covers both.

## One-off credentials

A one-off credential answers one request for one Run. The Vault does not list it, and its secret values and grant are removed when the Run finishes, in the same transaction that records the Run's end.

The Card saves one when `Save to your Vault` is off, and the CLI saves one with `neha vault submit --ephemeral`.

After the Run, the Space no longer holds the value to scrub it from a later Run's output. Review what the Bot did with the value before the Run ends.

## Grant or revoke a Bot's access

In the add form or the entry's **Edit** page, **All Bots** includes current and future Bots. **Selected Bots** limits access to the Bots you check. Leave them all unchecked to pause the entry without removing it. Same-named Bots show their Home or a short suffix.

**Unavailable Bot** means the entry still names a Bot outside your current list, for example after another Member stops sharing it. This is not the same as an empty grant list. Leave it checked to retain that grant, or uncheck it and choose **Save changes** to remove it.

To grant a Bot an entry you already hold, open the Bot's settings, expand **Tools & permissions**, and choose **Tools & credentials**. In its **Vault** section, choose the entry in **Choose an entry to grant**, then choose **Grant**. The Bot joins the entry's Bots, and the entry's other Bots stay.

The section lists the entries that Bot may use under **Granted access**. **Revoke** appears on any entry whose Bots are a chosen list, asks you to confirm, and then removes this Bot while keeping the entry and its other Bots.

If another change got there first, the section refuses the write, reads the list again, and you can try again.

An entry that every Bot may use shows the marker **All Bots** and no Revoke action. Its hint says: *Every Bot can use this entry. To revoke it for this Bot, change access in Settings → Vault.*

A grant for one Run stays in the Chat's Credential request Card and ends with that Run, so the Bot's Vault section never lists it. Deleting a Bot removes it from every entry that named it; an entry left with no Bot is paused.

## List entries from the CLI

```bash
neha vault list
```

The command prints one row per entry: its id, label, template, name, hint, the Bots that may use it, its readable values, the environment variables that carry its secret values, and when a Bot last used it. It prints the Bots as `bots all`, `bots <ids>`, or `bots none`, so a paused entry reads `bots none`. An entry the Space cannot read is marked `needs attention`.

A variable shown as `env` holds a secret value; a variable shown as `file_env` holds the path of a key file. The command prints no secret value. A contact entry shows no variable, because it has no secret field.

Remove an entry by its id:

```bash
ENTRY_ID="<the entry's id>"
neha vault remove "$ENTRY_ID"
```

## Change an entry from the CLI

An entry's name, kind, and schema never change; the name derives the environment variables of its secret fields and is how the Bot names the entry.

`neha vault edit <entry>` changes one of your entries. Use the id that `neha vault list` prints:

```bash
ENTRY_ID="<the entry's id>"
neha vault edit "$ENTRY_ID" --label "Weather API" --hint "Use to read the forecast."
neha vault edit "$ENTRY_ID" --field host=10.0.2.7
neha vault edit "$ENTRY_ID" --clear-field database
neha vault edit "$ENTRY_ID" --all-bots
neha vault edit "$ENTRY_ID" --bot "$BOT_ID"
neha vault edit "$ENTRY_ID" --no-bots
```

`--all-bots` offers the entry to every Bot, a repeated `--bot` offers it to those Bots only, and `--no-bots` pauses it with no Bot. Without any of them, the Bots do not change. The next action of a Bot that may use a secret entry gets the values under the same variables. The Bot reads the new hint the next time it lists your entries.

`--clear-field <key>` clears an optional readable field, and the option repeats. A required, secret, or unknown field is refused, and the option combines with `--field` to change other fields.

An entry with no Bot is paused rather than removed. Deleting a Bot removes it from every entry that named it.

## Replace secret values from the CLI

You can replace an entry's secret values without changing its name, so its variables and the Bots that may use it stay the same. The replaced values are overwritten, and no client shows them again.

```bash
ENTRY_ID="<the entry's id>"
NEHA_VAULT_VALUE=… neha vault replace "$ENTRY_ID"
```

For a single-value entry, the value comes from `NEHA_VAULT_VALUE`, `--secret-file value=<path>`, or a prompt that hides it. For a structured entry, name each field you want to change with `--secret-file <field>=<path>`, or answer the prompts:

```bash
neha vault replace "$ENTRY_ID" --secret-file password=/run/secrets/new-password
neha vault replace "$ENTRY_ID" --clear-secret passphrase
```

`--clear-secret <key>` clears an optional secret field, and the option repeats. A required, non-secret, or unknown field is refused, and the Space refuses clearing the entry's last secret. The option combines with `--secret-file` to change other fields.

The command prints no secret value. Replacing a value repairs an entry marked `needs attention`. An entry with no secret field, such as a contact entry, has nothing to replace; change its public fields with `neha vault edit`.

### If the Space stops during a replacement

A replacement is safe to interrupt, and the entry is never unavailable. If the Space stops before the transaction commits, the old values remain. If it stops after the transaction commits, the new values are used, because the stored values and the record change committed together.

The entry never holds a half-written value.

## If an entry needs attention

The Space cannot read an entry's value when its stored value is missing or damaged, for example after a restore with a different master key. The Vault shows a **Needs attention** mark on the row and on the entry page, and `neha vault list` marks the entry `needs attention`.

An ordinary Bot action keeps working while an entry needs attention: the Space leaves that entry's variables out, delivers the other entries, and the action runs; no error about the value reaches the Bot.

If the Bot's Computer already received an earlier copy of that entry, a later action's output may repeat the value, so the Space withholds the output. The action still runs and keeps its status, and the Bot gets a neutral note in place of the output that names no entry and no value.

Two paths refuse instead of running with a partial selection: a call to an MCP server whose answer must be scrubbed of the entry, and a recovered action whose output must be scrubbed of it. Their failure names the entry, never the value.

Repair the entry by replacing its secret values from the entry page or with `neha vault replace`; the warning clears when the new values are readable. If you no longer need the entry, remove it instead.

An upgrade from a version that kept Vault values in `secrets/vault-*.key` files does not import them. The Space leaves those files in place and logs one warning; entries created by that version need to be filled again.

## Rotate a value

When a service lets you issue more than one key, create the new key at the service first, then replace the entry's value with it. Once the Space delivers the new value, revoke the old key at the service. The entry keeps its name, so every Bot that may use it moves to the new key without another credential request.

Prefer a key scoped to the work that needs it and revocable on its own. [Where the Bot uses a secret value](#where-the-bot-uses-a-secret-value) covers what a saved value can reach.

## Back up, restore, and recover

A backup of a Space is its home directory with the objects in its File store, and it must include the Vault's master key. The database in the home holds the encrypted Vault values. [Storage](storage.md#backup) covers the backup and the key.

A restore with the same home and master key restores the entries with their values. A master key that changed or was lost leaves the entries in place but makes their sealed values unreadable; to use an entry again, replace its value with a current one from the service.

No command reads a value out, so the Space cannot recover a value its master key cannot open.

## Limits

- Every entry is of kind `secret`; the `key`, `login`, `card`, and `contact` kinds are not available. The `login` and `contact` templates are `secret` entries shaped for a site login and contact details.
- An entry's name is 1 to 64 bytes of lower-case letters, digits, and dashes, and it starts and ends with a letter or a digit.
- An entry lists every Bot, some Bots, or none. Up to 64 Bots may be named, and an entry that names none is paused rather than removed.
- A single-line secret value is at most 16 KiB with no control character. A multiline secret value is at most 64 KiB, may keep line breaks and tabs, and holds no other control character. One entry's secret values total at most 128 KiB.
- A readable string value is at most 512 bytes and holds no control character.
- You can hold at most 1000 entries.
- A saved entry the Space can read is delivered to shell and skill-script actions without a card for each use; blind screen/app autofill of a pre-existing saved entry asks for a one-time Approval (`Allow once` / `Deny`).
- A Bot cannot generate a password or import entries from a password manager.
- The roster's Search does not cover the Vault. The Vault's search matches labels, names, hints, and readable values, never secret values.
