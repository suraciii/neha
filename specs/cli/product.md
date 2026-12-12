# CLI

## Authority

Owned by cli. The CLI depends on every topic for its behavior. No topic depends on the CLI for its behavior; every topic is reached through it.

## Laws

1. Whatever a user can do in the GUI, a user or an agent can do from the CLI.
2. A Bot is a CLI user: it reads, posts, replies, schedules, and watches through the CLI, as a user does.
3. The GUI, the CLI, and a Bot all speak to one Space and see the same record.

## Users of the CLI

| User | How it reaches the CLI |
| --- | --- |
| A user at a terminal | Types commands |
| A user in an app | The app issues commands on the user's behalf |
| A Bot | Its loop issues commands as the Bot |

A Bot posting a File into a Group is a Bot posting a Message that carries the File, through the CLI.

A Bot's shell runs the same CLI with a short-lived run token instead of a sign-in. `neha file get <id>` brings a File into the Workspace. `neha chat send --file <path>` sends one to the Chat as the Bot.

## Running a Space

`neha serve` starts one Deployment: one Control Plane and one or more Spaces. A single-Space Deployment prints its origin and one-time setup link; the first User completes setup to become Space Owner and Operator.

`neha serve --multi-space --domain <domain>` runs a multi-Space Deployment. It prints the root address and the one-time Operator token's file. The root creates the first Operator Account and every Space answers on its own address.

On a Local Deployment, `neha serve --domain <host>` keeps the loopback origin and adds the external HTTPS origin `https://<host>`. `NEHA_PUBLIC_URL=https://<host>` does the same through the environment. Startup prints both addresses, and an invalid or duplicate external origin refuses startup.

A Hosted Deployment serves its configured public origin alone. `--domain`, `NEHA_DOMAIN`, or `NEHA_PUBLIC_URL` name that origin, as [Space](../space/design.md#dual-origin) states.

A Deployment that keeps its state on disk uses `$NEHA_HOME/host/` for Control Plane state and `$NEHA_HOME/spaces/<space_id>/` for each Space. An old flat single-Space home is refused with an error that names the required layout. `NEHA_MASTER_KEY` is not read.

Cluster `neha serve --role host|space|all` reads `NEHA_HOST_KEY`; a missing or empty key refuses startup instead of creating a Pod-local key. Every Cluster Space-owning process also declares its Worker subsystem with exactly one of `NEHA_WORKER_SUPERVISOR_URL` or `NEHA_WORKERS_DISABLED=true`.

The Host role is exempt, never calls the Supervisor, and delegates Worker cleanup to a Space Pod. Local and Standalone deployments keep the Supervisor optional.

## Browser connect

`neha connect-qr` reads the selected Deployment's configuration and prints the `/connect` URL a phone can reach as a QR code and as text. A Local Space uses its external origin; a Hosted single-Space Deployment uses its public origin. A Deployment that names no such origin refuses the command and names `neha serve --domain <host>`.

Without `--watch`, the command tells the operator to approve the phone's code with `neha device approve <code>`. With `--watch`, it waits for a phone, then asks `Approve <client> (CODE)? [y/N]` in the terminal; `y` approves and any other answer denies.

`neha device approve <code>` signs in a browser connect request through the same path it signs in a terminal. [Identity](../identity/product.md#browser-connect) owns the ceremony.

## Users and invitations

The CLI keeps one credential model. A versioned `HostCredential` holds the root URL, Host Session token, Account, reachable Space metadata, and the selected Space id. It never keeps a second standalone-Space credential.

Every sign-in saves a `HostCredential`. The same Host Session token authenticates Control Plane requests and commands in every Space the Account belongs to, in both SingleOrigin and Subdomain Deployments. Browser Subdomain sessions still use `/__auth`; the CLI does not.

| Command group | Commands | Authority |
| --- | --- | --- |
| Account | `neha login [--url ROOT] [--name IDENTIFIER] [--password] [--device-code] [--code CODE]`, `neha join <link> [--email EMAIL] [--name DISPLAY_NAME]`, `neha logout [--all]`, `neha whoami` | Control Plane |
| Account security | `neha session list\|revoke`, `neha authenticator setup\|confirm\|remove`, `neha password [reset]`, `neha email verify`, `neha email change <new-email>`, `neha account identities list\|unlink`, `neha device approve` | Control Plane |
| Browser connect | `neha connect-qr [--watch]` | Selected Deployment |
| Space Members and invitations | `neha user list\|role\|transfer\|remove`, `neha invitation create [--for LABEL]\|list\|revoke` | Selected Space, or `--target` |
| Space lifecycle | `neha space list\|create\|use\|rename\|leave\|delete` | Selected Space or deployment directory |
| Operator | `neha operator *`, including `neha operator account reset-authenticator <account>` | Control Plane Operator |

| Commands the CLI does not offer |
| --- |
| `neha space invite` |
| `neha space members` |
| `neha space member` |
| `neha space accept` |
| `neha space register` |
| `neha space logout` |

The CLI provides no alias for a command in this table.

`neha user list` prints each User's role, display name, and Space User identifier. Every signed-in User MAY run it.

`neha whoami` asks the Control Plane which Account the Host Session signs in as and asks the selected Space for its current Membership. It shows live Account and Space roles rather than roles saved at sign-in.

A command that names a `<user>` reads a display name first. If the argument is also another listed User's identifier, the command refuses and asks for `--id`; otherwise a name no User has is read as an identifier.

`neha user role <user> admin|member` changes a User's role, and `neha user transfer <user>` makes that User the Space Owner and the caller an Admin. Only the Space Owner MAY run either, and a role change never names `owner`.

`neha user remove <user>` ends another Account's Membership after confirmation and an impact preview. A Space Owner MAY remove an Admin or Member; an Admin MAY remove only a Member, and no one MAY remove the Space Owner.

`neha invitation create [--for <label>]` prints a Space invitation link once. `neha invitation list` prints each pending Space invitation and its expiry, and `neha invitation revoke <invitation>` revokes one. Only the Space Owner and Admins MAY run these commands.

`neha login [--url ROOT]` reads `/api/host/config` and prompts for the Deployment's identifier and password.

When that configuration turns password sign-in off, the command MUST NOT prompt for either. It refuses and exits non-zero.

The refusal names `neha login --device-code --url ROOT` as the way in, because an external identity signs in only in a browser. In a Local Deployment, `--name` reads the username; Hosted Deployments use an email identifier. `--password` selects the default password flow, and `--code` supplies a current Authenticator code when the prompt cannot.

`neha login --device-code [--url ROOT]` signs in a terminal that cannot prompt for one in every Deployment. It prints the code on one line and the authentication origin's `/device?code=<code>` link on the next, each with a fixed prefix, then one sentence naming what to do and the code's limits.

The command then waits. While stdout is a terminal it reports the remaining lifetime once a minute; when piped it stays silent until the outcome. On approval it says it is signing in, then prints the sign-in.

A User allows it in the browser at that link, or by entering the code at `/device`, or runs `neha device approve <code>` on a signed-in terminal. A User who declines the sign-in ends the wait at once: the command says the sign-in was declined and exits without saving a credential.

The terminal saves its session credential only after the approved token works for an authenticated command; a failed or cancelled sign-in leaves any saved session credential unchanged.

`neha session list` prints each client signed in as the saved account: its identifier, kind, name, sign-in time, last activity, and which is the current client. `neha session revoke <session>` ends one of them.

`neha logout` ends the Host Session and removes the unified `HostCredential`. `neha logout --all` ends every Host Session of the Account.

`neha password` reads the current and new passwords without echoing them, changes the password, and keeps this client signed in while the Account's other clients are signed out. `neha password reset [--email <email>] [--server URL]` requests a reset code and sets a new password when email delivery is available.

`neha email verify` verifies a Hosted Account's email. `neha authenticator setup` starts Authenticator enrollment, `confirm` enables it, and `remove` removes the caller's Authenticator with a current code.

`neha email change <new-email>` changes a Hosted Account's sign-in address. It MUST confirm the current password when the Account has a password, and a current Authenticator code when the Account has an Authenticator.

A Deployment that delivers email sends a six-digit code to the new address. Every change ends the Account's other Host Sessions, and a Deployment that cannot deliver email refuses a verified address while moving an unverified one directly. A Local Deployment has no email to change.

`neha account identities list` prints one line per external identity linked to the signed-in Account: its identifier, the provider's display name, the address the provider reported, and when the Account linked it. A provider that reported no address contributes no address column. An Account with none prints that this Account has no linked external identities.

`neha account identities list --json` prints the Control Plane's answer instead, as an object whose `identities` each carry `id`, `provider_id`, `kind`, `display_name`, `email`, and `created_at`.

`neha account identities unlink <id>` removes one linked external identity after confirmation. `--yes` is the explicit answer for a script, and a terminal MUST type `yes`. A command whose standard input is not a terminal without `--yes` refuses and changes nothing.

Both commands use the saved deployment sign-in and need no selected Space.

| The Control Plane's answer | Meaning | The command |
| --- | --- | --- |
| `204` | The identity is gone | Prints one confirmation sentence and exits zero |
| `400 last_sign_in_method` | The Account would keep no usable sign-in method | Refuses and exits non-zero; says to add another sign-in method in the browser. It names `neha password` and a passkey when the Deployment admits password sign-in, and only a passkey or another provider when it does not |
| `404 not_found` | No such identity belongs to the signed-in Account | Refuses and exits non-zero; says the identity does not exist or does not belong to this Account |

## Multiple Spaces

`neha login` selects the only active Space when the Account belongs to exactly one. With several Spaces, it leaves the existing selection when that Space is still available and otherwise asks the User to select one.

`neha join <link>` handles a setup link, Space invitation, or Account invitation. A new Local User registers with a username and password; a new Hosted User registers with email and a password. An existing Account signs in and accepts the invitation.

| Command | What it does |
| --- | --- |
| `neha space list` | Prints every saved Space for the signed-in Deployments and marks the selected one |
| `neha space create <name> [--address <prefix>]` | Creates a Space and makes the caller its Space Owner |
| `neha space use <address or URL>` | Selects a saved Space without signing in again; opens and saves a deployment Space that is not saved yet |
| `neha space rename <address> <name>` | Changes the name; the address stays |
| `neha space leave <address>` | Leaves a joined Space after confirmation and an impact preview; the Space Owner cannot leave |
| `neha space delete <address> --name <name>` | Deletes an owned Space after an exact-name check |

Every password or device-code sign-in saves one `HostCredential` and its reachable Spaces. A saved legacy Hosted credential decodes into this shape; a retired Local Space credential asks the User to sign in again. Sign-out ends the Host Session and removes the unified credential.

`neha space list` prints every reachable Space and marks the selected one. `neha space use <address or URL>` selects one without signing in again, and `--url` or the saved root origin names the Deployment rather than assuming localhost. `--target` or `NEHA_TARGET` uses one for a single command without changing the selection.

When a command cannot reach the selected Space, the error names that Space and its Account and says how to list and select again.

A CLI session's name is the machine name and the terminal or process name the CLI could read, so the Sessions list tells terminals on one machine apart.

`neha logout` needs no selected Space. Every Space command uses the selected Space unless `--target` or `NEHA_TARGET` names another for that command.

## Providers

`neha provider connect <vendor>` connects a vendor the catalog knows, with the vendor's address, protocol, and Models.

```bash
NEHA_PROVIDER_KEY=... neha provider connect openai
```

`neha provider connect <vendor> [--personal] [--name <name>] [--base-url <url>] [--protocol <protocol>] [--thinking <level>]` overrides the preset. `--personal` adds a Personal Provider for the signed-in User when allowed by Space policy. `--name` sets the friendly name the Provider list shows.

The Models inherit the vendor's catalog metadata and pricing.

`neha provider add [--personal] [--name <name>]` connects a custom endpoint and its Models. The key comes from `NEHA_PROVIDER_KEY` or the terminal prompt, never from the command line.

```bash
NEHA_PROVIDER_KEY=... neha provider add --base-url https://api.example.com/v1 \
  --protocol chat-completions --metadata-vendor openai \
  --model example-chat --model example-reasoner
```

`--model <name>` repeats for a named Model list and is required unless `--discover` is present. `--discover` reads the endpoint's `/models` answer instead. `--select <name>` repeats to keep only named discovered Models; it requires `--discover`.

`--metadata-vendor <vendor>` explicitly borrows that catalog vendor's metadata. The command does not infer a vendor from the URL or from a Model name.

`--default-model <name>` chooses the default Model. Without it, the Space applies the Provider's default-model rule in [Model](../model/product.md).

`--protocol` is `chat-completions` (the default), `openai-responses`, or `anthropic-messages`. `--thinking off|minimal|low|medium|high|max` sets the Space's default thinking level; without it the default is `medium`.

Each named Model is a sparse declaration. An omitted field inherits the explicit catalog vendor's metadata, discovery metadata, or the conservative fallback. The command sends no capability defaults.

The capability flags remain accepted but are deprecated:

| Flag | Explicit override |
| --- | --- |
| `--context-limit <tokens>` | `context_limit` |
| `--max-output <tokens>` | `max_output` |
| `--no-images` | `reads_images = false` |
| `--no-tools` | `tools = false` |
| `--thinks` | The protocol's default thinking mapping |

Their help says `deprecated; prefers catalog metadata`. A new edit uses `neha model set` after the Provider is connected.

`neha provider preview` resolves a custom endpoint without connecting it:

```bash
neha provider preview --base-url https://api.example.com/v1 \
  --metadata-vendor openai --model example-chat

neha provider preview --base-url https://api.example.com/v1 --discover
```

`--model <name>` repeats and is required unless `--discover` is present. `--protocol`, `--metadata-vendor`, and `--default-thinking` are optional. `NEHA_PROVIDER_KEY` supplies a key for one discovery request; an endpoint that needs no key works without it.

The preview prints the protocol, base URL, metadata vendor, discovery mode, default Model, and each Model's resolved summary. `--default-thinking <level>` prints the default Model's closest effective level.

The preview writes nothing, enters no `command_log`, and neither saves nor logs the key. A named preview does not contact the endpoint. A discovery preview contacts only the Model-list endpoint.

`neha provider refresh <provider>` applies the Provider's refresh mode:

| Mode | Refresh behavior |
| --- | --- |
| Catalog | Rereads the catalog |
| Discover | Rereads `/models` |
| Named | Does not call `/models` |

A Model whose name is unchanged keeps its identity and overrides. A removed Model is retired.

Catalog and Named refreshes read local metadata and print that they did; only a Discover refresh contacts the endpoint.

`neha provider enable <provider>` and `neha provider disable <provider>` resume or pause a Provider. A paused Provider keeps its Models and key, and a Run that would use one fails with that reason. The Provider holding the Space default Model cannot be paused.

`neha provider edit <provider> [--name <name>] [--base-url <url>] [--protocol <protocol>] [--metadata-vendor <vendor>]` changes only the fields it names. An empty `--name` or `--metadata-vendor` clears it.

`neha provider edit <provider> [--add-model <name>]... [--remove-model <name>]...` changes a custom Provider's Model list in place. A kept Model keeps its identity and overrides.

The Space default Model MUST NOT be removed, and the Provider MUST keep at least one Model. A Model edit and a field edit stay separate commands.

`neha provider test <provider> [--model <name>]` probes the saved Provider's Model-list endpoint without changing anything. It prints the status, latency, HTTP status when one was answered, the Model count, whether `--model` is listed, and any suggested `/v1` base URL.

A failed test exits non-zero and never clears the saved key.

Changing the protocol is refused while a Model keeps thinking values the new protocol cannot read; reset those thinking overrides first. A changed metadata vendor applies to the Models on their next refresh.

`neha provider list` prints each Provider's identifier, friendly name (`-` when absent), vendor, protocol, and address. A paused Provider adds the stable marker `paused`.

`neha provider remove <provider>` removes the Provider, its Models, and its saved key. A Bot that chose one of its Models keeps that choice and fails on its next Run with the reason.

### Models

`neha model list` prints a header and one row per Model. The header names the default Model, the Space's default thinking preference, and the level the default Model actually uses.

Each row prints the Model identifier, name, context limit, output limit, image support, thinking mapping, tools, and source. The source is `catalog`, `discovered`, `fallback`, or `legacy`.

A row adds these stable markers when they apply:

| Marker | Meaning |
| --- | --- |
| `custom` | The Model has a resolved override other than the pause switch |
| `disabled` | The Model is paused; a Bot cannot choose it and a Run refuses it |
| `deprecated` | The catalog marks the Model deprecated |
| `metadata unavailable` | The Model uses fallback metadata |
| `display_name <name>` | The display name differs from the request name |
| `default` | The Model is the Space default |

`neha model default <name-or-id>` sets the Space's default Model, as [Settings](../client/product.md#settings) does in the browser. A valid identifier is used directly. Otherwise the name MUST match exactly one Model.

An ambiguous name is refused with the candidate Model identifiers. A name no Model holds is refused. The command prints the selected identifier and name.

Only an Admin sets the default, and every Bot without its own Model uses it.

Every Model command that accepts `<name-or-id>` uses the same exact-name resolution and ambiguity errors.

`neha model enable <name-or-id>...` and `neha model disable <name-or-id>...` resume or pause Models in one write per Provider. A paused Model leaves Settings pickers, and a Run that would use it fails with that reason. The default Model stays enabled and the command prints it when a batch pause skipped it.

`neha model set <name-or-id>` changes only the fields it names:

| Flag | Override |
| --- | --- |
| `--context-limit <tokens>` | `context_limit` |
| `--max-output <tokens>` | `max_output` |
| `--images` or `--no-images` | `reads_images` |
| `--tools` or `--no-tools` | `tools` |
| `--level <LEVEL[=API]>` | One entry in a replacement thinking mapping; repeatable |
| `--no-thinking` | `ThinkingOverride::Disabled` |
| `--input-price <usd>` | Input rate in USD per 1M tokens |
| `--output-price <usd>` | Output rate in USD per 1M tokens |
| `--cache-read-price <usd>` | Optional cache read rate in USD per 1M tokens |
| `--cache-write-price <usd>` | Optional cache write rate in USD per 1M tokens |
| `--free` | Explicit `$0` free pricing (`input = 0`, `output = 0`) |

The command requires at least one field. It accepts catalog Models and keeps every unstated field inherited. `--level` and `--no-thinking` conflict, and `--free` conflicts with explicit price flags.

`neha model reset <name-or-id> [--field <field>]...` clears only the named overrides. The fields are `context_limit`, `max_output`, `reads_images`, `tools`, `thinking`, and `pricing`. With no fields, it clears every override.

An Admin changes Space Models, and a User changes their own Personal Models. The default Model cannot be changed to `tools = false`. An invalid thinking mapping is refused without changing the Model or any Bot selection.

`neha model thinking set <name-or-id> --level <LEVEL[=API]>...` replaces the complete thinking mapping: a level the command does not name is removed.

`--level high=xhigh` sends `xhigh` for High, `--level high=` sends no reasoning control, and `off` carries no value. `neha model thinking reset <name-or-id>` clears a catalog Model's thinking override. On a manual Model with a mapping, it restores the protocol's defaults.

A rejection names what to fix: the same level twice, a value on `off`, a value Anthropic Messages cannot read as a token budget, or a Bot left with a level the edit drops. A mapping needs a level other than `off`.

## Catalog

`neha catalog list` prints every vendor in the catalog, its protocol, Model count, and whether Neha can connect it. A vendor Neha cannot connect prints `(not connectable)`; an unsupported protocol is one reason.

`neha catalog show <vendor> [--protocol <protocol>]` prints the vendor's base URL, protocol, default Model, and resolved Model summaries without writing. Each summary includes context, output, source, display name, and deprecation state. The command needs no API key and makes no network request.

`neha catalog status` prints whether the built-in snapshot or the cache is in use, its age, and whether it is stale. `neha catalog refresh` fetches the catalog again; a failed fetch keeps the last known good copy.

Only an Admin refreshes the catalog. The other catalog commands are reads.

## Plugins and tools

`neha mcp add <name> <url>` adds an MCP server under a name that follows the [Plugin](../plugin/design.md#tools) naming rule. `--scope user` adds it for the signed-in User alone; the default adds it for the Space, which only an Admin MAY do.

A public HTTP server needs no credential.

`neha mcp add <name>` without an address attaches the Space's credential to an existing Plugin `stdio` server of that name, which only an Admin MAY do.

The credential, when one is needed, comes from `NEHA_MCP_TOKEN` or a sign-in the command opens in the browser, never from the command line. `neha mcp list` prints each server, its scope, who connected it, and whether it is connected.

`neha plugin show <identifier>` prints an installed Plugin's details and changes nothing. Any signed-in User MAY run it.

`neha plugin show <source>` reads a source as an install would read it. Only an Admin MAY run it.

`neha plugin install <source>[@<commit>]` prints that report before it installs. Only an Admin MAY run it. The Space refuses a Plugin outside the Neha versions it supports and reports the range.

A Plugin that changed between the report and the install is refused, and an install that brings a different set than the report showed states the difference.

`neha plugin list` prints each Plugin, its commit, and what it brought. Any signed-in User MAY run it.

These commands operate a Space; the CLI provides no Plugin authoring or publishing commands.

`neha skill add <path> [--bot <bot>]` adds a skill for the Space or for a Bot. `neha bot mcp enable <bot> <server>` and `neha bot skill enable <bot> <skill>` give a Bot a server or a skill; `disable` takes it away.

## Computers

A Local Computer runs the CLI. `neha computer pair` joins a Local Computer to the Space.

On the Space's own machine it uses the ticket the Space wrote. On another machine it takes `--space <https origin>`, starts a pairing, prints the Space origin and a pairing code, and waits until a signed-in User enters that code in an app or a browser. A local ticket and a saved session are never sent to that origin.

On the Space's own machine it finds the startup ticket under Neha's configuration directory; on another machine `--space` names the Space and the code the machine prints admits it. Either way it pairs the Space the ticket or code names.

`--ticket-file` names another file. `neha computer run` starts the machine again after a stop.

`neha computer list` shows the Computers the User owns, Local, Hosted, and SSH. On a worker-backed Space it includes the Default Computer, whose line carries `[default]`.

A worker-backed Hosted Computer shows `awake 14m`, `asleep`, or `starting` and a `draining` mark, with the rate when it is above zero. A process-local Hosted Computer shows `online` and carries no `[default]` mark.

An SSH Computer shows `user@host:port` and its connection state: `Ready`, `Connected`, or `Unreachable` with the Space's reason. A read-only SSH Computer carries `[read-only]`.

A Computer with Bots shows a `home:` line listing the Bots that live there, and a `granted:` line listing the Bots a Computer Grant lets use it. A line with no Bots is omitted. Only the Computer's owner reads either line.

`neha computer reset <computer>` clears a Hosted Computer's Workspace: every Bot's directory and every file inside it are deleted, and the Workspace root stays.

Only the Computer's owner resets it, and only a Hosted Computer is reset. A Computer with a Bot whose run is queued, running, or waiting refuses a reset until that run ends, and a second reset of an empty Workspace succeeds.

`neha computer revoke <computer>` withdraws a Local Computer's credential and disconnects its Computer process. Only the Computer's owner revokes it, and a Hosted Computer is withdrawn by its Worker instead. The record stays listed offline, and pairing the machine again creates a new Computer.

`neha computer delete <computer>` removes a Hosted or SSH Computer that has no Bots. The Space's Default Computer cannot be deleted.

An SSH Computer also waits until no Bot Grant and no Run names it, and its stored key goes with it. The Space's refusal reason prints on standard error.

`neha computer grant <computer> <bot>` lets one of the User's own Bots use one of their own Local or SSH Computers beside its Home Computer, and `neha computer ungrant <computer> <bot>` revokes that use. Both are idempotent and name only the caller's Computer and Bot.

Neither command changes the Computer's credential. A grant that would put a second Bot on an exclusive Computer is refused with the reason, and a revoke takes effect at the next action that names that Computer.

`neha computer create` makes a Hosted Computer. `--name` names it, and `--shared` or `--exclusive` chooses who MAY use it; exclusive is the default. `neha computer update <computer> --shared` makes an exclusive Computer shared; `--exclusive` is refused while more than one Bot uses it.

An SSH Computer is a host the Space reaches over SSH, with no agent installed on it.

`neha computer ssh probe <target>` checks an SSH host without recording it. It prints the host key fingerprint, the key type, and the sign-in methods the host offers. `--computer <computer>` re-tests an SSH Computer with its stored key and fingerprint.

`<target>` is `user@host`, `user@host:port`, or `user@[ipv6]:port`; the port defaults to 22. With a credential and `--fingerprint`, the command tests the sign-in and prints the SFTP and default directory results.

Without `--fingerprint`, a named credential asks `Trust this host key and continue? [y/N]` on a terminal.

A non-interactive run fails and names the `--fingerprint` value to pass. A probe with no credential and no `--fingerprint` stops after the host key.

A probe that cannot reach the host or sign in exits with a nonzero status and prints the Space's reason on standard error.

An SSH credential comes from `--key-file`, `--password-file`, or a prompt that hides the input. An explicit option wins over an environment variable.

`NEHA_SSH_KEY_FILE` names the key file when no option names one, `NEHA_SSH_PASSPHRASE` holds its passphrase, and `NEHA_SSH_PASSWORD` holds the password. A private key, passphrase, or password never comes from a command argument.

`neha computer ssh add <target> --name <name>` adds an SSH Computer. The command tests the host key and the credential before it records the Computer.

Without `--fingerprint` it prints the fingerprint and asks `Trust this host key and continue? [y/N]` on a terminal. A non-interactive run fails and names the `--fingerprint` value to pass instead.

`--workspace` sets the default remote directory for relative paths. A non-empty value MUST be an absolute path such as `/srv/app`. An empty value uses the login directory.

`--read-only` refuses every action that runs or writes there, and `--shared` or `--exclusive` chooses who MAY use it. Shared is the default.

`neha computer ssh update <computer>` changes one of the User's SSH Computers. `--name`, `--host`, `--port`, `--username`, `--key-file`, `--workspace`, `--read-only on|off`, `--shared`, and `--exclusive` each change their field.

`--password` or `--password-file` replaces the stored key with a password. Only one of the two MAY be given.

A change to `--host` or `--port` needs `--fingerprint` with the new host key. An empty `--workspace` uses the login directory.

`neha computer wake <computer>` wakes a worker-backed Hosted Computer, and `neha computer stop <computer>` stops one. Both work on the Default Computer, and a Space refusal prints the reason on standard error and exits with status 2; another failure exits with status 1.

`neha bot create --computer` takes one of these:

| Value | What happens |
| --- | --- |
| `local` | The owner's Local Computer; with several, the earliest one recorded |
| `hosted` | A new exclusive Hosted Computer, one for the Bot |
| A Computer id | The Computer with that id, when the owner owns it |

Without the option, a new Bot starts on its owner's Default Computer. A machine where a Hosted Computer cannot start fails the command and names `--computer local` as the alternative. `neha bot move` moves a Bot to another Computer its owner owns.

`neha bot access <bot>` shows a Bot's file access: `full access: on` or `full access: off`, then one `grant <path>` line per granted folder, or `grants: none`. A User the Bot is shared with reads `file access: the owner's` instead: the owner's file access belongs to the owner, and the Space never sends it to another User.

`neha bot show` prints the same lines for the owner and `file access: the owner's` for another User. It also prints the Bot's [sharing](#sharing-a-bot), its own Model and thinking level when set, its instructions when set, and `manage Bots, Groups, and Boards: on` or `off`.

A Bot on a Hosted Computer has no file access to change: it starts in its own directory inside its Computer's Workspace, and that Workspace is the place where its shell writes persistent files.

`neha bot grant`, `neha bot revoke`, and `neha bot full-access` take `--computer <computer>` to change the access of a Computer the Bot has a Grant for. Without it they change the Home Computer.

`neha bot access` and `neha bot show` print one block per Computer when the Bot has a Grant: the Home Computer first, then each granted Computer. A grant, a read-only grant, and full access on one Computer mean nothing on another.

A Bot cannot be created on, or changed to, a paused Model or a Model from a paused Provider.

`neha bot create --model <model>` chooses the Bot's Model, `--thinking off|minimal|low|medium|high|max` its level, and `--instructions <text>` its lasting instructions. Without them the Bot follows the Space's default and starts without instructions. `neha model list` shows the Models and their levels.

`neha bot set <bot> --model <model> --thinking <level>` changes the Bot's Model or level. A Model that cannot call tools is refused, and a level the Model does not accept is refused.

`neha bot set <bot> --reset-model` puts the Bot back on the Space's default Model, and `--reset-thinking` puts it back on the Space's default level; the command prints `Space default` for each.

`neha bot set <bot> --manage-bots on|off` changes the owner's [Space management capability](../bot/product.md#managing-bots-groups-and-boards). It starts off, the initial Neha Bot starts on, and a Bot created by a management tool stays off until its owner changes it. The command prints `manage Bots, Groups, and Boards: on` or `off`.

`neha bot set <bot> --instructions <text>` replaces the Bot's instructions, and `--clear-instructions` removes them. Empty instructions are refused; clear them instead.

A reset names no value: giving `--model` with `--reset-model`, or `--thinking` with `--reset-thinking`, is refused. The browser's [Bot details panel](../client/product.md#bots) does the same.

`neha bot rename <bot> <name>` changes the Bot's name; the browser's [Bot details panel](../client/product.md#bots) does the same.

The access commands below change file access for a Bot on a Local Computer. Only the Bot's owner can change it, and the next Run uses the new access. A Bot on a Hosted or SSH Computer refuses a file-access change.

`neha bot grant <bot> <path>` adds write access to one folder, and `neha bot revoke <bot> <path>` takes that access away. The folder MUST exist on the Local Computer, which resolves the absolute path when it opens the write root; the client that grants it does not need to hold that folder.

`--read-only` names the read-only level instead: `neha bot grant <bot> <path> --read-only` records a read-only grant, and `neha bot revoke <bot> <path> --read-only` removes it without touching a write grant for the same folder.

`neha bot access <bot>` prints the write grants and the read-only grants separately.

A revoke matches the path `neha bot access` shows, so it also removes a grant whose folder is gone.

A revoke compares the path exactly as the owner spelled it first: a name that ends in a space takes the grant for that name.

Only the Bot's owner can change a Bot's file access. A run uses the file access recorded when it starts, so a change made during a run applies to the next one.

`neha bot full-access <bot> on` gives the Bot the machine user's own file rights and starts no sandbox for it; `neha bot full-access <bot> off` restores the granted folders fence. The `on` command sends the current consent version with the owner's answer.

`on` prints the risk, which names the configuration directory the Bot can then read, and asks for confirmation at a terminal. Without a terminal it needs `--yes`, and `off` asks for no confirmation.

`neha chat send --cwd <path>` starts that run's actions in the named directory on a Local or SSH Computer. Without it they start in the Bot's own directory inside its Computer's Workspace.

A Hosted Computer starts the run in that directory and refuses `--cwd`; its shell can reach the rest of the Computer's Workspace. An SSH Computer starts the run in its default remote directory, or in the login directory when it names none.

The directory is that run's write root, is recorded with the run and shown on an approval card, and grants nothing to a later run. A path that is not absolute is refused.

The directory MUST exist and be a folder. In granted mode a directory inside a hidden root, or one that holds a hidden path, is refused. The shell mounts an external write root read-write only when its tree holds no link or special file and stays inside the Computer's scan limits; the file tools check every write path.

## Sharing a Bot

A Bot's Grant says who MAY use it: the owner alone, every User of the Space, or named Users. [Bot](../bot/product.md#access) owns the modes and who changes them, and only the Bot's owner runs the commands here.

`neha bot share <bot> --everyone` lets every User of the Space use the Bot. `neha bot share <bot> --user <name|id>` names the Users who MAY use it, and the option repeats for more than one.

`neha bot unshare <bot>` puts the Bot back to its owner alone. `neha bot unshare <bot> --user <name|id>` takes named Users out of a named list. A Bot shared with everyone has no named list to take from, so `unshare --user` refuses it; naming who MAY use it is a new `share --user` list.

A `--user` value reads a listed identifier first, so a User is never read as a name. Otherwise it reads a display name that exactly one User holds, and a name several Users share is refused with their identifiers. This is the `--user` reading, not the `<user>` reading of [Users and invitations](#users-and-invitations).

`neha bot show <bot>` prints the Bot's sharing after the lines `neha bot access` shows: `sharing: owner only`, `sharing: everyone`, or `sharing: <name>, <name>` for the Users it names. `neha bot list` prints each Bot's id, name, its sharing, and the id of the caller's Chat with that Bot, or `-` when the caller has none.

A Bot with management on ends its list line with `manage`, after any `primary` marker.

These commands are not `neha bot access`, which shows and changes the folders a Bot on a Local Computer MAY write.

## Primary Bot

`neha bot primary` prints the caller's Primary Bot, or `No Primary Bot.` when the caller owns no Bot. The slot is the User's own, and only a Bot the caller owns MAY fill it. `neha bot list` marks the Primary Bot's line with `primary`.

`neha bot primary set <bot>` makes one of the caller's Bots primary and replaces the earlier choice. No command empties the slot: a User who owns a Bot always has a Primary Bot, and [Primary Bot](../bot/product.md#primary-bot) owns the rule.

## Runs

`neha run list [--bot <id>] [--chat <id> | --group <id> | --board <id>] [--limit <N>] [--json]` lists the Runs the caller acts for, newest first. `--bot` narrows the list to one Bot.

The default page holds 20 Runs. `--limit` accepts 1 through 50. `--bot`, `--chat`, `--group`, and `--board` are mutually exclusive.

`--chat`, `--group`, and `--board` each select one conversation container. A Group or Board identifier names its container.

Each line has the Run identifier, status, origin, UTC start time, duration, external call count, and total tokens:

```text
<run>  <status>  <origin>  <started>  <duration>  <N> calls  <tokens> tokens
```

`origin` is `user`, `standing_work`, `board_task`, `subagent`, or `subagent_delivery`. A Run without elapsed time omits the duration.

A non-empty error follows the line as ` — <summary>`. Line breaks and control characters in the summary print escaped. An empty list prints `No runs.`.

`neha run list --json` prints the Space's answer as JSON, including `next_cursor` when the Space supplies one.

`neha run show <run> [--step <N>] [--reasoning] [--raw] [--json]` reads a Run's trace. The first line is `Run <run>: <status>`.

The header prints `position` for a queued Run, `approval` or `question` for a waiting Run, and `reply` when present.

An action that ran on a granted Computer prints its Computer id after the tool name (`shell on <computer>`). An action on the Home Computer keeps the line it always had.

The next lines show the working directory when set, then the duration and total tokens:

```text
Run <run>: <status>
  cwd <path>
  1.2s  ·  12480 tokens
  step 1: 8231 tokens
    shell (succeeded)  printf hello
      arguments {"command":"printf hello"}
      output hello
  error <summary>
```

The CLI reads every Step page and every call page. The default view shows external actions, the first argument line, and at most eight output lines per action. It reads a call in full when the trace page carried only its size.

`--step <N>` prints only that Step. A missing Step prints `Run <run> has no step N.` and exits non-zero.

`--raw` includes internal actions. It prints arguments as compact JSON and the full stored output.

`--json` prints one object with `run`, `steps`, and `subagents`. It reads every Step page and fills non-inlined action arguments and output before printing.

`--step` also limits the Steps in JSON output. Flags MAY be combined.

The default view prints a reasoning preview when the Provider returned text, and `reasoning: not provided by the Provider` when it only reported tokens. `--reasoning` loads and prints the full reasoning text of every Step, one line under the Step.

`neha run stop <run>` stops a Run that works or waits for the User, and prints the Run and that it stopped. It refuses a Run that already ended, and a Run that only waits in the queue.

Sending the same stop again answers the stopped Run, so the command runs once. A `chat send` without a terminal names the Run when it waits for an Approval, and when the Run ends.

It also names the Run for a Credential answer or a Question. While the Run only works, another client shows the id, so a caller stops a working Run by that id.

A User whose Grant the owner took away MAY still stop their own Run, and the Bot's owner MAY stop it once the Grant no longer covers that User.

`neha run plan <run>` prints the Run's [Plan](../bot/product.md#plan) and changes nothing.

```text
Plan for run <id>: 3 of 7 done
  [done] Read last year's receipts
  [done] Find the conference page
  [done] Collect the travel dates
  [doing] Buy the ticket
  [pending] Email finance
  [pending] File the receipt
  [pending] Update the calendar
```

Each entry prints its state in brackets before its title, and a line break or a control character in a title prints escaped. A Run with no Plan prints `Plan for run <id>: no plan`.

## Subagents

A Subagent belongs to a Chat, Group Thread, or Board Task Thread and to the parent Bot. The CLI reads and stops it; the User never sends work to a Subagent directly.

| Command | What it does |
| --- | --- |
| `neha subagent list` | Lists one Chat's, Group's, or Board's Subagents with their status, Run count, and title |
| `neha subagent show <id>` | Prints one Subagent's title, status, latest Run, start time, Plan and step counts, and, for its Acting User, its output or failure |
| `neha subagent stop <id>` | Ends the Subagent's active Run; the parent stays responsive |

`list` reads `--chat <id>`, `--bot <name|id>`, `--group <name|id>`, or `--board <name|id>`, and those four options are mutually exclusive. Without one it reads the Primary Bot's Chat, or the caller's only Chat as `neha chat read` does; a Bot the caller has no Chat with has no Subagents.

Each list line is the Subagent's identifier, its status, its Run count, and its title:

```text
<subagent>  succeeded  2 runs  Research the three options
```

A Chat, Group, or Board with no Subagents prints `No Subagents.`

`neha subagent show <id>` prints the Subagent's title, status, Acting User, Chat, Group, or Board, latest Run, when that Run started, its Plan and step counts, and, for its Acting User, its latest output or its failure:

```text
Subagent <subagent>: failed
  title Research the three options
  acting <user>
  chat <chat>
  run <run>
  started_at <timestamp>
  plan 2 entries
  steps 3
  error the Provider rejected the request: ...
```

A line break or control character in a title, output, or error prints escaped. The Run identifier lets the caller read the same work's steps and actions with `neha run show <run>`.

`neha subagent list --json` and `neha subagent show --json` print the Space's answer as JSON instead of that text. The list answers `{"subagents": [...]}` with each item's `subagent`, `title`, `status`, and `runs`; the show answers the object holding `subagent`, `title`, `status`, `acting`, `chat`, `run`, `started_at`, `plan`, `steps`, `output`, and `error`.

`neha subagent show` never prints the raw output or failure to a reader other than the Subagent's Acting User; that reader gets the summary, with `output` and `error` null. Stopping a Subagent does not stop the parent Bot.

## Chat

`neha chat read <chat>` prints the Chat's Messages oldest first. Where a compacted span ends, it marks that earlier Messages were compacted and prints no summary.

`neha chat list` prints `no longer available` for a Chat whose Bot the caller can no longer use.

Without a Chat or `--group`, `neha chat read` reads the Primary Bot's Chat, or the caller's only Chat.

`neha chat read --group <group>` prints the Group's Messages oldest first.

`neha group read <group>` prints the Group's Threads, newest activity first. `--thread <id>` prints one Thread's Messages oldest first, including a Board Task's work log, and `--limit <n>` bounds the printed rows.

`neha group canvas read <group>` prints the Group's Canvas Markdown; `--json` prints its revision, last writer, and content. `neha group canvas write <group> --file <path> [--expected-revision <n>]` saves that file and prints the new revision.

`neha chat files --group <group>` prints the Group's Files in record order. `neha search <query> --group <group>` narrows Search to that Group's Messages and Files.

`neha group leave <group>` leaves a private Group the caller does not own. A public Group refuses Leave because `Everyone` keeps its Read Grant. `neha group delete <group>` deletes a Group the caller owns.

`neha group grant set <group> --user <id-or-name> <read|post|manage>` sets a User Grant. `neha group grant set <group> --bot <id-or-name>` sets a Bot's fixed Post Grant. `neha group grant set <group> --everyone <read|post>` sets the User-wide Grant.

`neha group grant revoke <group> --user <id-or-name>`, `--bot <id-or-name>`, or `--everyone` revokes one Grant. The Group Owner's implicit Manage Grant cannot be revoked.

`neha group grant list <group>` prints each principal and role. `neha group bot subscribe <group> <bot> mentions|new_threads` sets one Bot's Group subscription.

`neha bot delete <bot>` deletes a Bot after confirmation. It stops the Bot's Runs, removes its private Chats and details, deletes its Pages, and leaves deleted-name tombstones in Groups and Boards.

`neha chat send --bot <bot>` sends to that Bot, and it opens the caller's Chat with the Bot when the caller has none. `neha chat files --bot <bot>` reads the Files of that same Chat. [Chat](../messaging/chat/product.md#opening-a-chat) owns when a Chat is created.

`neha chat send` and `neha chat files` without `--chat` or `--bot` use the caller's Primary Bot. Without one they read the caller's only Chat, and a Space with several Chats is refused.

| Command | What it does |
| --- | --- |
| `neha group create <name> [--public] --user <id-or-name>... --bot <id-or-name>...` | Creates a Group |
| `neha group list` | Lists the caller's Groups |
| `neha group show <group>` | Prints the Group's Grants and Bot subscriptions |
| `neha group read <group> [--thread <id>] [--limit <n>]` | Prints the Group's Threads, or one Thread's Messages |
| `neha group canvas read <group> [--json]` | Prints the Group's Canvas |
| `neha group canvas write <group> --file <path> [--expected-revision <n>]` | Saves the Group's Canvas |
| `neha group leave <group>` | Leaves a private Group the caller does not own |
| `neha group delete <group>` | Deletes a Group the caller owns |

`neha chat send --group <group> [--thread <id>]` sends to a Group. Without `--thread`, it starts a new Thread.

`--bot <id-or-name>` repeats for explicit Bot addresses, `--user <id-or-name>` names a User, and `--all-bots` names every explicitly added Bot. `--reply-to <message>` supplies a Reply within that Group.

A Group send accepts `--file` and refuses `--cwd`; Group working directories are not available yet.

`neha chat send` follows its Run and prints the Bot's reply. A Run that waits for the User's screen keeps the command following until the User acts, even when no terminal can answer it.

A Group send follows every Run it started. Without a terminal, a waiting Approval or Question prints all Run ids and the waiting request ids, then exits while the Runs continue. With a terminal, it handles each waiting Approval in turn.

A waiting Question prints its Card and the commands that answer or skip it.

A `neha chat send` while the Bot works joins that Run as a steer, using the caller's recorded preference. `--in-flight-mode queue`, or `--queue`, starts a new Run behind the active Runs instead; `--steer` names steer for one send. The existing Run continues either way, and the command prints `steered` or its Run's queue place and the Bot's reply.

A Message that arrives while the Run waits for an Approval or Credential answer queues, because only the working Run can be steered. A Message that answers an open Question settles it instead, and the same Run continues.

`neha preference show` prints the caller's in-flight and approval modes. When Auto review is selected but the Space has no active review Model, it also prints that Auto review is unavailable and standard rules apply.

A command waiting on a Run prints `The run was stopped before it finished.` only when the User stops that Run, and exits normally. A send joins the queue behind earlier requests and prints its place.

A `neha chat send` that meets a waiting Credential request asks for the value with a prompt that hides it and submits it.

## Threads

`neha thread list <group> | --board <board>` prints a Group's or Board's Threads by latest activity. `neha thread open <group> | --board <board> ...` starts a Thread, and `neha thread reply <thread-id> ...` adds a single-level Reply to its Root.

`neha thread read <thread-id>` prints the Root and its Replies oldest first. A Chat id is refused because a Chat has no Threads.

## Tasks

`neha task create <board> "<text>" [--assignee <bot>] [--tag <t>...] [--needs <id>...]` creates a Task on an active Board. `neha task promote <root-msg-id> --board <board>` promotes a Group Root onto an active Board, seeding a new Board Task and Board Thread with a read-only back-reference.

`neha task list [--board <b>] [--state <s..>] [--tag <t..>] [--assignee <bot>]` lists readable Tasks. `neha task show <id>` prints one Task and its `active_run`.

`neha task assign <id> --bot <bot>` changes the assignee. `neha task cancel <id>` cancels a Task, and `neha task reopen <id>` moves a completed Task to ready. Task commands refuse a Chat id.

## Boards

`neha board create <name> [--public] [--user <id-or-name>...] [--bot <id-or-name>...] [--claimant <bot>...]` creates a standalone solo or shared Board. `neha board list [--archived]` lists readable Boards, and `neha board show <id>` prints one Board's Grants, claimants, Canvas documents, and Task counts.

`neha board grant set <board> --user <id-or-name> <read|post|manage>`, `--bot <id-or-name>`, or `--everyone <read|post>` sets a Board Grant. `neha board grant revoke <board> --user|--bot|--everyone` revokes one, and `neha board grant list <board>` prints each principal and role.

`neha board update <id> [--name <name>] [--claimant <bot>...]` updates a Board, `neha board archive <id>` and `neha board restore <id>` change its lifecycle, and `neha board delete <id>` deletes a Board the caller owns.

`neha board canvas read <board> [--doc <name>] [--list] [--json]` and `neha board canvas write <board> [--doc <name>] --file <path> [--expected-revision <n>]` read and update a Board's Canvas documents. `neha board outputs <board>` lists the Board's Pages and delivered Files.

Board scheduling uses only Bots on Neha's built-in loop.

## Pages

A Bot's shell saves a Page with `neha page save --file <path> --title <title>`; the Page belongs to the User the run acts for. `--page <id>` appends a version to the Bot's Page and takes no title. Only a Bot's run token creates or updates Page content.

A User's credential reads and manages Pages:

| Command | What it does |
| --- | --- |
| `neha page show <id>` | Prints the Page's metadata |
| `neha page list --bot <id>` | Prints the Bot's Pages and delivered Files |
| `neha page rename <id> <title>` | Renames the Page; owner only |
| `neha page share <id> --people <ids>…` | Shares with named Users; owner only |
| `neha page share <id> --space` | Shares with the Space; owner only |
| `neha page share <id> --group <group>` | Shares with Users who have Group `Read`; owner only |
| `neha page share <id> --board <board>` | Shares with Users who have Board `Read`; owner only |
| `neha page share <id>` | Makes the Page private; owner only |
| `neha page delete <id>` | Deletes the Page; owner only |

A shared Page is readable through `page show` and in its viewer, not only through its source Chat, Group, or Board. [Library](../library/product.md#reading-and-sharing) owns access and versions.

## Search

`neha search <query>` prints the matches the caller can read, grouped by kind. Each match prints where it is, who wrote it, when the record holds it, and the words that matched.

`--chat <chat>`, `--group <group>`, or `--board <board>` narrows the search to that container's Messages, Files, and Canvas. `--bot <bot>` narrows it to that Bot's Chat and to the Bot itself. `--file` narrows it to Messages carrying a File and their Files.

`--since <time>` and `--until <time>` narrow the search to a time range, as RFC 3339 instants. `--older` widens the search to older matches.

The command searches the same record the browser client does. Another User's Chats, the Vault, and a Bot's memory are never searched.

## Memory

The Bot's owner and a User allowed to use the Bot read its memory from the CLI. [Bot](../bot/product.md#memory) owns what a Memory entry is, its kinds and scopes, and who reads and clears one.

`neha bot memory <bot>` prints the Memory entries the User reads. Each entry prints its id, kind, scope, author, source, size, and content. The owner also sees every entry the owner does not read, with its metadata only.

The command prints the current scope's used size and each kind's limit. With no entry, it says to ask the Bot in a Chat to remember something.

`neha bot memory add <bot> --kind rule|note [--group <group> | --board <board>] <text>` saves an entry. Without `--group` or `--board`, the owner writes `owner` and another User writes `user`; `--group` or `--board` writes that container's scope when the User MAY post and the Bot belongs there.

`neha bot memory edit <bot> <entry> <text>` replaces one entry the User can clear, keeping its kind and scope. A new entry uses `add`; `edit` takes the id the listing prints.

`neha bot memory remove <bot> <entry>` removes the entry with that id when the User can clear it, and refuses one the User cannot clear.

## Vault

`neha vault` manages the signed-in User's entries and the Credential requests that wait for them. [Vault](../vault/product.md) states the entry and its grants, and [Bot](../bot/product.md#credentials) states the request.

| Command | What it does |
| --- | --- |
| `neha vault list` | Prints each entry's id, label, template, name, hint, Bots as `bots all`, `bots <ids>`, or `bots none`, non-secret values, delivery variables, and last use |
| `neha vault requests` | Prints the requests that wait for the User, with each request's id, Bot, Chat, label, purpose, template, and defaults |
| `neha vault set <name> --label <L> --hint <H>` | Saves an entry from a template or from `--field`, `--secret-file`, and `--schema-file` values, offered to Bots by `--all-bots`, `--bot`, or `--no-bots` |
| `neha vault edit <entry>` | Changes the label with `--label`, the hint with `--hint`, non-secret fields with `--field` or `--clear-field`, and the Bots with `--all-bots`, `--bot`, or `--no-bots` |
| `neha vault replace <entry>` | Replaces secret values from `--secret-file`, clears optional ones with `--clear-secret`, or answers prompts |
| `neha vault remove <entry>` | Removes one of the User's entries |
| `neha vault submit <request>` | Answers a waiting request with `--field` and `--secret-file` values, or with an entry the User already holds |
| `neha vault decline <request>` | Declines a waiting request, and the Run continues |

A secret value never comes from the command line. `neha vault set` reads a single-value entry from `NEHA_VAULT_VALUE` or a prompt that hides it, and a structured entry reads each secret field from `--secret-file <field>=<path>` or a prompt.

A command that prompts for a `multiline` secret field asks for a file path instead of the value.

`--template` names `secret`, `ssh`, `login`, `database`, or `custom` and defaults to `secret`. A `custom` entry takes its schema from a local JSON file named by `--schema-file <path>`. Non-secret fields come from repeated `--field <key>=<value>` options, and a field left out takes its `default`; an `ssh` save without `--field port` records `22`.

`--all-bots` offers the entry to every Bot, and one or more `--bot <id>` options offer it to those Bots. Without any of them, `neha vault set` offers the entry to every Bot, and `neha vault edit` keeps the recorded list.

`--no-bots` saves or edits the entry with no Bot, so it stays paused until a Bot is granted it. Giving `--no-bots` with `--all-bots` or `--bot` is refused, because they set the same Bot list.

The legacy form `neha vault set secret <name>` saves the same entry as `neha vault set <name>`. [Vault](../vault/product.md#creating-an-entry) states the entry a save creates.

`neha vault submit` fills the request's fields from `--field`, `--secret-file`, and prompts, or grants an existing entry with `--grant-entry <entry>`. A grant lasts for one Run with `--ephemeral` and beyond it otherwise. A newly saved entry joins the Vault unless `--ephemeral` keeps it for the Run alone.

A field a submit leaves out takes its `default`, and the saved entry records that value.

`neha vault decline <request>` declines the request without ending the Run, and no entry is created or changed. [Bot](../bot/product.md#credentials) states the refusal the Bot receives.

`neha vault edit <entry>` changes the label, the hint, the non-secret fields, or the Bots, and an edit that names no change is refused. The entry's name never changes.

`neha vault edit --clear-field <key>` clears an optional non-secret field, and the option repeats. The edit refuses a required, unknown, or secret field, and combines `--clear-field` with `--field` for other keys.

`neha vault replace <entry>` replaces one or more secret values. A structured entry names only the secret fields the User changed, and a single-value entry reads `NEHA_VAULT_VALUE`, `--secret-file value=<path>`, or a hidden prompt. Replacing a value repairs an entry marked `needs attention`.

`neha vault replace --clear-secret <key>` clears an optional secret field, and the option repeats. The command refuses a required, unknown, or non-secret field, and the Space refuses clearing the entry's last secret. It combines `--clear-secret` with `--secret-file` for other fields.

An entry whose value cannot be read is marked `needs attention`; its other fields still print. A structured entry prints its template and its non-secret values as a summary, and no command prints a secret value.

A row ends with `last used <timestamp> by <bot>` when a Bot used the entry, and with `never used` otherwise. The browser's [Vault settings](../client/product.md#vault) list the same entries.

The Bots column prints `bots all`, `bots <ids>`, or `bots none`, so a paused entry reads `bots none`.

## Approvals

`neha approval list` shows the Approvals that wait for the User. Each row names ids, Runs, Bots, tools, reasons, and summaries.

A reason is the first use of a Local Computer, an MCP write the User has not allowed for good, a Skill's first script run, an Approval rule, an ungranted folder, or a Space management write.

A record written before the current policy can still name the first use of a Screen or the first call of a server's tool.

`neha approval show <id>` prints the Action's step, call index, Action, Chat, whether the form was ambiguous, the Ask rule when the Approval names one, the reviewer's reason when Auto review asked, and full arguments.

`neha approval allow <id>` or `neha approval deny <id>` answers one; `neha approval allow <id> --always` also makes a lasting Allow rule when the Action can make one. When the Action cannot make a lasting Allow rule, `--always` is refused. A Deny rejects that one Action and the Run continues without it.

`neha rule list`, `neha rule add`, and `neha rule remove` manage lasting Approval rules. An Approval rule names a built-in Computer tool (`shell`, `read_file`, `write_file`, or `list_files`), a Skill's script, or an MCP server's tool. One that names a Record operation, such as a memory tool or `plan`, or an unknown tool is refused.

A Space management tool MAY be named. An Allow rule about deleting a Bot or Board, changing a Group or Board Grant, changing a Bot's instructions, Model, or thinking level, or adding or removing another User is refused.

An Approval rule naming a tool outside the loop MUST be offered by an MCP server enabled for the Bot and reachable by the Acting User (the named server, when the Approval rule names one). A name no such server lists is refused as unknown, so a misspelling is never recorded.

An Approval rule that names no server matches that tool on every server that offers it. One that names a server matches only that server's tool.

An Approval rule for a Computer Action applies to any Computer kind; on a Hosted Computer an Ask rule makes that action wait. An Approval rule for `run_skill_script` or an MCP server's tool belongs to a Bot on any Computer.

A shell Approval rule can name how the command starts. A file tool with a path, such as `read_file`, `write_file`, or `list_files`, can name a path prefix.

A `run_skill_script` Approval rule names the Skill and the script it matches. An MCP server tool Approval rule names the server with `--server` and the tool with `--tool`, or names the tool alone to match every server that offers it.

`neha rule list` and the line `neha rule add` prints distinguish those identities. A server's Approval rule shows the server's name. A Skill's script Approval rule shows the Skill's name and the script's file name.

At a terminal, `neha chat send` shows a waiting Approval with the cautions the Space records and, when the Card offers it, what Always allow covers for an Approval rule.

An ambiguous form gives the reason `a form no rule can judge`, not an Approval rule the User set. When the Action cannot make a lasting Approval rule, the Card shows no Always allow and no scope.

It offers Allow, Always allow, Deny, or leaving it waiting; without a terminal it prints the run and approval ids and exits, for `neha approval allow` to answer. A Group or Board Approval offers no Always allow.

## Questions

[Bot](../bot/product.md#questions) owns what a Question asks and how its answer resumes a Run. The CLI shows the same Questions and sends the same answers as the browser Card.

| Command | What it does |
| --- | --- |
| `neha question list [--chat <id> \| --group <id> \| --board <id>]` | Lists the Questions that wait for the signed-in User |
| `neha question show <id>` | Prints one readable Question and its state |
| `neha question answer <id> [--option <n>] [text]` | Answers one Question |
| `neha question skip <id>` | Skips one Question without writing an answer Message |

`neha question list` reads every Chat, Group, and Board the User can read. `--chat`, `--group`, and `--board` narrow it to one container and MUST NOT appear together. Each row identifies the Question and its Run.

It names the Bot and shows the Question text with numbered options. A row with an expiry also shows the remaining minutes.

`neha question show <id>` prints the Question and its supporting text. It lists the options and identifies the Chat, Group, or Board and Run. It also names the Bot.

The step and call index follow. An answered Question also prints its answer Message and text.

| State | What `question show` reports |
| --- | --- |
| `waiting` | No authorized User has answered |
| `answered` | The recorded answer and its Message |
| `skipped` | The Question was skipped and has no answer Message |
| `expired` | The unattended request reached its expiry |
| `closed` | The Run ended before the Question was answered |

`neha question answer <id>` MUST name `--option` or `text`. Option numbers start at one and follow the order `question list` and `question show` print. An option without text sends the option's text; text with an option follows it on a new line, as the browser Card does.

At a terminal, `neha chat send` prints a waiting Question and says that a new `neha chat send` in the same Chat, Group, or Board Thread answers it. It also prints the `neha question skip` command. Without a terminal, it prints the Run and Question ids and exits while the Run waits.

## Attention

`neha attention` lists every request that waits for the signed-in User in the selected Space: Approvals, Questions, Credential requests, and screen takeover requests, in Chats as well as Groups. It reads `attention_list`, the same authoritative projection the browser client uses for its roster rows, cross-Space count, and window title.

Each row names the request id, its kind, the Bot, the Chat or Group, the waiting Run, and a one-line summary. Rows appear oldest first, ordered by `(created_at, id)`. A request with an unattended expiry also shows the remaining minutes.

| Kind | What waits |
| --- | --- |
| `approval` | An Allow or Deny that resumes the Run |
| `question` | An answer or a skip |
| `credential` | A saved Vault value or a decline |
| `takeover` | Take control or Not now |

`neha attention --json` prints the typed `attention_list` answer as JSON, including each item's payload (the Approval card, Question, credential request, or Run wait), so a script reads the same shape the browser client receives.

Only requests the User MAY answer appear. A Chat request belongs to its acting User. A Group Approval or Question appears for a member with `Post`, except a Space management Approval, which only the acting User or the Bot's owner answers.

A Credential request and a takeover request stay private to the acting User even in a Group.

A lost Conversation or Bot access removes the item. A lost `Post` role removes an ordinary Group Approval or Question; a Space management Approval keeps the acting-User-or-owner rule.

The list is live: answering, skipping, an expiry, or a Run ending removes the item from the next read, and no command records attention state.

## Chat channels

[Chat channel](../channel/product.md) owns what a bound WeChat account does in a Chat. The CLI connects, inspects, retargets, and disconnects the signed-in User's connection.

| Command | What it does |
| --- | --- |
| `neha channel list` | Prints each channel kind, whether the caller is connected, its state, sync mode, target Bot, and whether the proactive window is open |
| `neha channel connect wechat [--bot <bot>]` | Starts a QR login and waits for the scan; `--bot` names the target |
| `neha channel status [wechat]` | Prints one connection's state, target Bot, and last error; without a kind it prints every connected channel |
| `neha channel target wechat <bot>` | Sets the target Bot without a new scan |
| `neha channel set wechat --sync smart\|wechat-only` | Sets the sync mode, where `smart` is the default |
| `neha channel disconnect wechat [--yes]` | Removes the connection and its sealed token after confirmation; `--yes` skips the prompt |

A `<bot>` reads a Bot name first, then an id the caller MAY use, and `--bot` accepts the same value.

`neha channel connect wechat` prints the WeChat 8.0.70 and ClawBot path requirement, the QR code, and the `qrcode_content` as text. It then waits until the scan confirms, the code expires, or the `expires_in` lifetime in seconds passes.

The command prints the connection's state and target when it confirms. A refused scan or an expired code exits non-zero and changes no connection.

`neha channel status wechat` reads `GET /api/channels`; without a kind it prints every connected channel of the selected Space. A `paused` connection prints as `暂时中断`, apart from the 24-hour window line.

`neha channel list` prints `enabled: off` when the Operator turned the channel off and offers no connect hint; `neha channel status` MAY still read the stored connection. Connect, target, set, and disconnect refuse because the channel is unavailable.

A disconnect names the connected kind and asks for confirmation; `--yes` skips the prompt for a script. `neha channel disconnect wechat` removes the connection, its token, and its record of which Runs came from WeChat.

## Automations

[Bot](../bot/product.md#automations) owns what an Automation does and who MAY manage it. The CLI lists and manages the same Automations as the Bot's details panel.

| Command | What it does |
| --- | --- |
| `neha standing-work list [--bot <id>]` | Lists the Automations the caller can read; `--bot` narrows it to one Bot |
| `neha standing-work show <id>` | Prints one Automation and its recent 20 Firings, with `started`, `skipped`, or `checked` outcomes |
| `neha standing-work pause <id>` | Pauses one Automation |
| `neha standing-work resume <id>` | Resumes one Automation |
| `neha standing-work run <id>` | Records one Firing now in the source Chat or Group, with the request time as its original due time |
| `neha standing-work delete <id>` | Deletes one Automation |

`neha standing-work run` on a Watcher performs one check. No change records `checked`; a change records `started` and begins the Bot's work.

Only the creator and the Bot's owner MAY pause, resume, run, or delete an Automation. No command creates or directly edits one; the User asks the Bot in a Chat or Group.

`neha email verify` sends a code to the signed-in deployment Account's email and verifies it. `neha password reset --email <email> [--server <root>]` requests a password-reset code and sets a new password. It removes the unified credential because every Session ends.

`neha email change <new-email>` reads the current password and Authenticator code when the Account has them. With email delivery it sends a six-digit code to the new address, and it prints `Changed the email to <address>.` after the Deployment accepts the change.

Before `user remove` or `space leave` confirmation, the CLI prints aggregate counts of the affected Bots, shared Bots, other Members' Automations, shared and private Pages, and Groups needing a successor. A failed preview says the impact is unknown and does not block the action. `--yes` prints the same counts without prompting.

A `503 cleanup_pending` answer is a successful leave: the CLI removes the saved Space and prints “你已离开，清理将在后台完成”.

`neha deployment backup --data <root> --to <snapshot>` snapshots an offline deployment: the Hosting root, host database, every Space Home, and a manifest of sizes, modes, and SHA-256 digests. It refuses a missing host database, a non-empty destination, a destination inside the source, a symbolic link in the tree, or a Space whose lock is held.

A deployment with no Spaces cannot be detected, so stopping the service remains the Operator's responsibility.

`neha deployment verify --from <snapshot>` checks a snapshot's manifest and every digest without restoring it.

`neha deployment restore --from <snapshot> --data <root> [--force]` verifies every digest and requires an empty target, or moves it aside with `--force`.

It then clears Host and Space sessions, Account and Space invitations, handoffs, Operator tokens, email codes, sealed Worker tokens, and Local Computer pairing tokens.

Every Local Computer MUST pair again. External File-store bytes and Worker containers are handled separately.

`neha deployment reset-password --account <username-or-email> [--data <root>] [--password-stdin]` replaces a locked-out Account's password on a stopped deployment. It reads the new password without echo, or from standard input. The command never accepts a password argument.

`neha deployment reset-authenticator --account <username-or-email> [--data <root>]` removes that Account's Authenticator on a stopped deployment.

Both commands open an existing host database without creating or migrating it, refuse a newer schema, and clear the Account's Host Sessions, Space sessions, and handoffs in the same transaction. With `NEHA_DATABASE_URL`, they recover a PostgreSQL deployment instead; the running service MUST restart or close its WebSocket sessions before the change applies.

## Database migration

`neha migrate-schema --expand|--contract` runs the PostgreSQL expand-and-contract rollout for a Cluster release. Exactly one phase is required. The command reads `NEHA_PG_INIT_DATABASE_URL` or `NEHA_DATABASE_URL` as the schema owner, reads `NEHA_PG_RUNTIME_ROLE` for the configured runtime role's grants, and holds the migration advisory lock.

`--expand` MUST add only backward-compatible objects. It MUST leave each physical schema version unchanged.

Expand MUST preserve every global and per-Space minimum reader version. The [Space design](../space/design.md#postgresql-expand-and-contract) owns the independent Space and Host version gates.

Expand MUST create the owner-owned `SECURITY DEFINER` guard that deletes an expired Space's events and grant its EXECUTE to the configured runtime role. It MUST NOT revoke that role's direct `UPDATE` or `DELETE` on `events`: the N-1 binary still purges an expired Space with a direct `DELETE` during the expanded window, and a rolled-back binary MUST keep serving.

For Space schema 40, expand MUST accept Space versions 38 through 40 and Host versions 10 through 12. It MUST install any missing schema 37, schema 38, schema 40, and Host schema 11 and 12 objects. It MUST preserve existing Spaces, rows, and any pre-contract retired Space tables (`space_snapshots` and the 7 retired Space-local identity tables) until contract.

| Space state before expand | `--expand` result | Schema 40 startup | Schema 39 rollback |
| --- | --- | --- | --- |
| 38/38, with or without schema 40 objects | Install missing objects; keep 38/38 | Accept only with schema 37, 38, and 40 objects | Accept after expand |
| 39/39, with or without schema 40 objects | Install missing objects; keep 39/39 | Accept only with schema 37, 38, and 40 objects | Accept |
| 40/40 | Install missing objects; keep 40/40 | Accept only with schema 37, 38, and 40 objects | Refuse as too new |

A fresh PostgreSQL baseline MUST use Space version 40 and minimum reader version 40. A schema 40 Pod MUST refuse missing schema 37, schema 38, or schema 40 objects and name `migrate-schema --expand`. It MUST refuse a Space baseline older than 38 or a Host baseline older than 10 without rebasing it.

`--contract` MUST accept each dimension only in a supported expanded or contracted state with all schema 37, schema 38, schema 40, and Host schema 11 and 12 objects present. It MUST refuse an older physical version, missing expanded objects, or any other minimum reader version.

For a gate refusal, the error MUST name the found Space and Host versions when either physical version is too old. For any other gate refusal, it MUST name `migrate-schema --expand` as the required phase.

Contract that advances an expanded dimension MUST refuse while an active N-1 Space Pod heartbeats. The refusal MUST name the active N-1 Cluster Pods. Host Pods do not register in `cluster_nodes`, so the Operator MUST complete their rollout before contract.

Once its N-1 Pod gate passes, contract MUST revoke the runtime role's direct `UPDATE` and `DELETE` on `events`, leaving the guard as the only event-deletion path. `migrate-db --resume` clears a target Space's events through that guard under its explicit migration-resume scope.

Contract MUST refuse when `NEHA_PG_RUNTIME_ROLE` is missing: it cannot revoke that role's direct event privileges and MUST NOT report a finalized rollout.

Because an N-1 binary shares the expanded physical version, expand, startup, and a repeated expand MUST NOT infer finalization from the physical version or the guard alone. Finalization MUST be recorded durably and set only by a fresh baseline or contract.

After the checks pass, contract MUST drop the 7 retired Space-local identity tables (`tokens`, `sessions`, `device_logins`, `invitations`, `invitation_notices`, `authenticators`, `passkeys`) and any lingering transitional `space_snapshots` table, then advance each expanded dimension and minimum reader version to its target. It MUST align each Space's `meta.min_reader_version`. When already at target versions, contract MUST drop any remaining retired tables and succeed idempotently.

`neha migrate-db --data <root> [--dry-run] [--resume]` migrates a stopped SQLite Deployment with `host/` and `spaces/<space_id>/` to PostgreSQL. It MUST refuse an old flat single-Space home and MUST NOT adopt that layout.

The server build MUST include the `postgres` feature. The command MUST refuse a Space whose `space.lock` is held and MUST name the required stop action.

The command reads `NEHA_PG_INIT_DATABASE_URL` for the schema owner, `NEHA_DATABASE_URL` for the restricted runtime connection, and `NEHA_PG_RUNTIME_ROLE` for that connection's role. It MUST NOT use the owner connection for migrated row writes. It reads `NEHA_PG_CATALOG_DATABASE_URL` for the read-only target Space catalog.

Each Space MUST migrate in one PostgreSQL transaction. The command MUST preserve its `meta.space_scope`, event sequence, explicit row identifiers, and ciphertext.

For a single Space, the command MUST write the source identity to `state/postgres-space-id`.

After replay, the command MUST rebuild `space_next_wakeups` from the projected Automations, queued Automation Runs, and pending expiries. A Space with no due work MUST have no row.

The target MUST be Space 40/min40 or expanded Space 39/min39 with the schema 37, schema 38, and schema 40 objects. The Host dimension MUST be fresh Host 13/min13, expanded Host 12/min12 with the Host schema 13 objects, or expanded Host 11/min11 with both the Host schema 12 and 13 objects. Any other matrix MUST be refused before row migration.

If the source Host contains any confirmed Authenticator, the target Host MUST
be fresh 13/13. Dry-run, migration, and resume MUST refuse an expanded Host
11/11 or 12/12 target before any target write, so an older Host binary cannot
serve the copied seed with password-only sign-in.

The command MUST preserve the accepted Host physical version and minimum reader. Each Space's `meta.min_reader_version` MUST match the target Space matrix.

It MUST copy `space_master_keys` under the same KEK, or reseal the same master key under a different target KEK with the same associated data. When the target has no KEK, it MUST write the unchanged master key to an owner-only `secrets/master.key`. It MUST NOT generate a replacement master key or store plaintext in PostgreSQL.

Migration MUST tighten an existing `secrets/master.key` to owner-only permissions. A dry run MUST leave those permissions unchanged.

The command MUST skip transitional `space_snapshots`, ephemeral `space_leases`, and the 7 retired Space-local identity tables (`tokens`, `sessions`, `device_logins`, `invitations`, `invitation_notices`, `authenticators`, `passkeys`); replay rebuilds projections, runtime startup creates ownership state, and retired Space identity tables are not copied. Except for the FTS names below, it MUST reject an unknown source table instead of skipping it.

The command MUST accept a Space source at schema 39 or 40. A schema 38 or older source MUST be refused.

A schema 39 or 40 source MUST copy `space_entities`, the 13 core projection tables, `proj_file_scopes`, `proj_message_cursors`, the schema 38 auxiliary/billing tables, and the schema 40 Hosted Compute ledger. A schema 39 source without the Hosted Compute ledger is accepted, and the target starts that ledger empty.

The command MUST verify sorted SHA-256 checksums for `space_entities` and every projection table before commit, including `proj_file_scopes` and `proj_message_cursors`. A rebuilt projection MUST be checked against the source's replayed projection.

It MUST report source and target checksums. Text key ordering MUST use equivalent binary collation on both backends.

The command MUST skip `proj_messages_fts` and every `proj_messages_fts*` shadow table. New business tables MUST keep the standard rowid and the portable column types stated in the [Space design](../space/design.md#entity-and-projection-tables).

The command MUST report source and target row counts for every migrated table, each Space's maximum event sequence, and a full projection comparison. A mismatch MUST return a nonzero exit status.

`--dry-run` MUST NOT write database rows or key files. It MUST hold the same source Home locks as a migration. A non-empty target MUST be refused unless `--resume` replaces the Host tables and the same source Spaces in their transactions.

## Usage and quotas

`neha usage me [--period today|7d|month|30d|all] [--kind all|model|compute] [--json]` prints the signed-in User's total cost, cache savings, tokens, Run count, and Hosted Compute runtime and sessions. The status line gives the merged monthly limit, the total splits Models and Computers, and the breakdowns cover Model, Bot, call kind, and Computer.

`neha usage space [--period today|7d|month|30d|all] [--kind all|model|compute] [--json]` prints Space spend split into Deployment Models, Space Models, and Hosted Computers, and only an Admin MAY run it.

It also gives the Deployment credit status split by Models and Computers, unpriced Space Model warnings, and Member, Model, Bot, call-kind, and Computer breakdowns; each Computer row names its owner.

`--kind compute` reports Hosted Compute alone, `--kind model` reports Model usage alone, and the default `all` reports both.

The figures come from [Billing](../billing/product.md)'s ledgers and limits.

`neha quota show [--json]` prints the Space's monthly Member quota policy and usage for Admins, or the caller's own monthly quota status for Members.

`neha quota default set --limit <usd>` and `neha quota default clear` configure the Space's default monthly Member limit. Only the Space Owner MAY run them.

`neha quota member set <user> --limit <usd>|--unlimited|--default` configures one User's monthly override. The Space Owner MAY set any User; an Admin MAY set Members only.

## Operator invitations

On a multi-Space Deployment, `neha operator invite [--quota N]` makes an Account invitation with a Space quota. `neha operator invitations` lists the deployment's Account invitations.

`neha operator revoke <id>` revokes a pending one. `neha operator accept <link-or-token>` accepts one as the signed-in Account. Only an Operator MAY run the first three.

`neha operator accounts` and `neha operator spaces` list deployment metadata. `neha operator account disable|resume <id-or-email>` and `neha operator space disable|resume <id-or-address>` disable or resume one. Only an Operator MAY run these.

`neha operator account reset-authenticator <account>` removes another Account's Authenticator without a code. Only an Operator MAY run it, and an Operator cannot reset their own Authenticator.

`neha operator space restore <id-or-address>` restores a Space deleted within the seven-day retention and ends its old credentials. `neha operator address release <address>` releases a sealed address; a retained Space still holds it until purge. Only an Operator MAY run these.

`neha operator provider connect|add|list|remove` and `neha operator model list|publish|unpublish|price|default` manage Deployment hosted Providers and authoritative Model prices.

`neha operator credit list|show|grant|revoke|suspend|resume|default-initial|pause|unpause` manages per-Space dollar credit balances, audit notes, one-time Account initial credit, and the global hosted-Model pause switch.

`neha operator compute show` prints the hourly rate, the pause state, and the Deployment's Hosted Compute spend and runtime. `neha operator compute price --per-hour <usd>` sets the rate, where `0` is Free; `neha operator compute pause|unpause` toggles the deployment-wide switch.

A single-Space Hosted Deployment sets the same rate and pause with `neha operator compute`. The `NEHA_HOSTED_COMPUTE_RATE_USD_PER_HOUR` environment setting supplies the rate when the Control Plane names none.

`neha operator usage [--space <space>] [--period today|7d|month|30d|all] [--kind all|model|compute] [--json]` prints Deployment hosted spend split into Models and Computers. It also reports total committed remaining exposure, and only an Operator MAY run these commands.

`neha operator mail test <email> [--json]` sends one test message through the Deployment's configured mail gateway and reports whether it was accepted. A failed delivery reports the gateway's sanitized answer. An unconfigured mail gateway reports that email delivery is not configured.

`--json` prints the answer as JSON. Only an Operator MAY run it.

## Gaps

- `neha run show --raw` reads internal Actions. It does not yet print Record operations, Steers, Compactions, or the raw Event sequence.
- `neha vault set` saves no one-off entry; `neha vault submit --ephemeral` saves one in answer to a request.
- `neha vault list` filters by no template, Bot, or readable state.
- Standalone Board CLI commands (`board grant`, `board archive`, `board restore`, `board canvas --doc`, `board outputs`, solo or shared `board create`, and `task create <board>`) are not yet implemented. The CLI currently attaches Boards to Groups with `neha group board set`.
- Board flags on other commands (`page share --board`, `bot memory add --board`, and `--board` on `run list`, `subagent list`, `thread list|open`, `search`, and `question list`) are not yet implemented.
