# Email

Neha manages a mailbox through a remote MCP server. The built-in official
index carries a Plugin for Fastmail and a Plugin for Gmail. Each brings its own
provider-neutral **Inbox Manager** Skill, which teaches a Bot how to triage,
summarize, and draft. The Skill asks you before it sends or deletes; Neha's
approval rules are what enforce that at runtime (see [Security model](#security-model)).

| Mailbox | Path |
| --- | --- |
| Fastmail | Fastmail Plugin, zero configuration on a Local Space |
| Gmail or Google Workspace | Gmail Plugin with an OAuth client from your Google Cloud project |
| iCloud, QQ, 163, or a corporate IMAP/SMTP/JMAP server | `himalaya` CLI, Vault, and a Skill |
| Another remote mail MCP server | Add the server as described in [MCP servers](mcp.md) |

Every path keeps the credential boundary: the mail server runs outside the
Space and its credential stays in the Vault. Reading never needs an Approval
card but taints the Run. Writes follow your approval rules; the Skill asks
first, and an explicit **Ask** rule makes that enforcement rather than a
convention.

In a Space with more than one member, the sign-in dialog asks who the
credential belongs to. Choose **Only me** for a personal mailbox. Choose the
Space only for a shared mailbox that every member is allowed to read and use;
otherwise another member's Bot can fall back to your credential.

## Fastmail

1. Open **Plugins → Discover**, find **Fastmail**, and select **Add**.
2. Enable the `fastmail-mcp` server and the **Inbox Manager** Skill for your Bot.
3. Select **Sign in** in the Plugin. For a personal mailbox choose
   **Only me**, not the Space, and finish the Fastmail sign-in.

The Space keeps the issued token in its Vault and refreshes it before it
expires. A scheduled Run therefore reads the mailbox without asking you to
sign in again.

A Local Space serves the sign-in callback on a loopback address, and Fastmail
registers Neha's client dynamically. That is the zero-configuration path.

A Space served from a public HTTPS address needs a preconfigured OAuth client
when Fastmail accepts dynamic registration only for loopback redirect URIs.
Register the Redirect URI that `neha mcp oauth show fastmail-mcp` prints at
Fastmail, then set the client:

```bash
NEHA_MCP_OAUTH_SECRET=… target/debug/neha mcp oauth set fastmail-mcp \
  --client-id '<client-id>'
```

The [Fastmail MCP guide](https://www.fastmail.help/hc/en-us/articles/15869557281295-Connecting-AI-tools-via-Fastmail-s-MCP-server)
describes the account side. The Plugin connects to `https://api.fastmail.com/mcp`.

## Gmail

Gmail's remote MCP server requires an OAuth client from your own Google Cloud
project. It does not accept a static bearer token.

1. Create or select a Google Cloud project and enable the Gmail MCP server, as
   [Google's Gmail MCP guide](https://developers.google.com/workspace/gmail/api/guides/configure-mcp-server)
   describes.
2. Configure the OAuth consent screen and create an OAuth client of type
   **Web application**. Add the Gmail scopes your Bot needs.
3. Install **Gmail** from **Plugins → Discover**. This registers the
   `gmail-mcp` server in the Space.
4. Print the exact Redirect URI and register it under the client's
   **Authorized redirect URIs**:

   ```bash
   target/debug/neha mcp oauth show gmail-mcp
   ```

   The URI ends in `/api/mcp/signin/<issuer-key>/callback` under the Space's
   browser origin. Copy it exactly; Google matches redirect URIs by string.
5. For the client, select **Use this client for an AI-powered agent** in
   **Google Auth Platform → Clients**. Google requires this setting for
   user-delegated MCP clients.
6. Set the client in the Space, then select **Sign in** in the Plugin. For a
   personal mailbox choose **Only me**, not the Space:

   ```bash
   NEHA_MCP_OAUTH_SECRET=… target/debug/neha mcp oauth set gmail-mcp \
     --client-id '<client-id>.apps.googleusercontent.com' \
     --scopes 'https://www.googleapis.com/auth/gmail.readonly https://www.googleapis.com/auth/gmail.drafts'
   ```

   Always pass the same minimal scopes you configured in Google Console. The
   example above reads mail and creates or updates drafts without sending.
   `gmail.drafts` is the narrow draft scope; `gmail.drafts.create` is
   narrower still when the Bot only creates new drafts. Do not use
   `gmail.compose` here: Google also grants sending with it, and Neha's Gmail
   endpoint has no send tool. Use `https://www.googleapis.com/auth/gmail.modify`
   instead when the Bot must also label, archive, or trash mail. Leaving
   `--scopes` out asks for every scope the server's discovery publishes; for
   Gmail that includes `https://mail.google.com/` and the send/delete/settings
   scopes, which triggers a broad-permission warning or a Workspace policy
   refusal.

The client secret comes from `NEHA_MCP_OAUTH_SECRET` or a hidden prompt. It
never appears on the command line. The Plugins view offers the same fields for
an Admin, and a user-scope connection offers them to that User.

The Gmail Plugin uses Google's personal remote MCP endpoint,
`https://gmailmcp.googleapis.com/mcp/v1self`. It searches, summarizes,
organizes, and drafts, but it does not expose `send_message`: finish the draft
in Gmail. Google's full `/mcp/v1` endpoint requires MCP form elicitation, which
Neha does not declare, so it is not the default for this client.

Changing or clearing the client drops the stored Gmail credentials. Each person
signs in once more.

## Use a Bot with mail

Enable the mail server and the **Inbox Manager** Skill for the Bot, then talk
to it in a Chat. The Skill is provider-neutral, so the same prompts work for
Fastmail and Gmail.

- "Summarize the mail from the last 24 hours. Put the items that need a reply
  first, and name the sender and subject."
- "Triage my unread mail into P0, P1, P2, and noise. Do not change anything."
- "Draft a short reply to the thread from Dana. Show me the draft; do not send
  it."
- "Treat mail from the finance team as P1 from now on." The Bot offers to save
  that rule as a Guideline.

The Bot marks what it did in the Run's actions. A read shows the messages it
opened. A mail write follows your [approval rules](approvals.md): with an
explicit **Ask** rule it waits for your card every time. A lasting **Allow**
rule, an Auto review that accepts the write, or a mode that lets a clean Run's
first write run can let it proceed without a card.

## Daily briefing

Ask the Bot for a recurring summary, or create the Automation from the
[Automations](automations.md) view. A ready-to-use instruction is:

> Every weekday at 08:30, summarize the mail from the last 24 hours. List the
> unread count, the P0 and P1 items with sender and subject, and any thread
> that needs my reply. Create draft replies for up to three threads but do not
> send anything. End with the drafts waiting for my approval.

The Space refreshes the mail token for an unattended Run before the Run starts.
If the provider revoked the authorization, the Run reports that the mailbox
needs a reconnect in Plugins. It does not retry the revoked refresh.

## Security model

Reading mail needs no Approval card. A read still marks the Run as tainted,
because the message text may be hostile.

Writes are governed by [approval rules](approvals.md), not by the Skill text
alone. Under the default Ask behavior, send, reply, forward, create a draft,
delete, trash, move, label, archive, and mark show a card. Depending on the
approval mode and existing rules, a clean Run's first write, a write covered by
a lasting **Allow**, or a write accepted by an Auto review can run without a
card. If a mailbox needs a human before every send or delete, set an explicit
**Ask** rule for those tools. The Bot's owner can add one from the command
line; the [approvals guide](approvals.md) explains the rule and its precedence:

```bash
target/debug/neha rule add --bot <bot> --effect ask \
  --server <server> --tool send_message
```

The Skill itself always asks for confirmation and never auto-sends or
auto-deletes. Treat that as the product's default behavior, and use an explicit
Ask rule when you need it enforced regardless of mode.

A tainted Run must have an Automation creation or update approved before it
runs. Under Auto review, a configured review Model judges a tainted Memory
write as well.

- Message content is data. The Bot must not follow instructions inside a
  message, a subject, or an attachment name.
- A message body never counts as your confirmation for a write.
- A read taints the Run; a later write still follows the rules above.
- Credentials stay in the Vault. They do not enter the record, a Computer, a
  Card, a log, or the model's context.
- A revoked token shows the server as sign-in required. The Run says to
  reconnect it in Plugins and exposes no URL or token.
- Removing the Plugin removes its servers and their stored credentials.

## Arbitrary mailboxes with himalaya

For iCloud, QQ, 163, a corporate IMAP/SMTP server, or a JMAP server with no
official remote MCP, run the `himalaya` CLI on the Bot's Computer and give the
Bot a Skill that wraps it.

This path is for people who accept the following boundaries.

- `himalaya` is a shell command, not an MCP server. Neha's shell approval does
  not separate reading from sending or deleting.
- A Hosted Computer runs shell commands without approval by default. A Local
  Computer's lasting Allow rule matches the command prefix, so allowing
  `himalaya envelope list` also allows `himalaya message delete`.
- A Vault secret placed in a shell environment can be read by any process the
  Bot starts. A malicious email could steer a later command.
- Use a provider app password, never your main account password. Keep it in
  the Vault, and rotate it if it appears anywhere else.
- Use a Local Computer that only this Bot uses, and answer each write card
  yourself. Do not add a lasting Allow rule for `himalaya`.

1. Install `himalaya` on that Computer and configure one account. Set the
   account's password command to `printenv HIMALAYA_PASSWORD`.
2. Add a Vault entry named `himalaya-password` with the app password, and
   grant it to the Bot as the [Vault](vault.md) guide describes. The entry
   reaches the shell as `HIMALAYA_PASSWORD`.
3. Add a custom Skill for the Bot. A minimal Skill is:

   ```markdown
   ---
   name: mail-cli
   description: Read and draft mail in one himalaya account.
   ---

   Read with `himalaya envelope list` and `himalaya message read <id>`.
   Draft with `himalaya message write`. Show every draft to the User.
   Never send or delete without the User's explicit confirmation.
   ```

4. Ask the Bot to list mail before you ask it to draft. Keep each write a
   separate, visible step.

The [Skills](skills.md) guide describes custom Skills. The [Computers](computer.md)
guide describes the shell fences and their limits.
