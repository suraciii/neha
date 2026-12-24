# Bot templates

A Bot template is a static, stripped snapshot of a Bot that another User can import as a new Bot. This guide shows how to share a Bot as a template, review the draft before downloading or publishing it, publish a read-only public Bot template link from a Hosted Space, import a template, and use the CLI. Only the Bot's owner can share it, and the Primary Bot cannot be shared as a template.

## What a template carries

A template starts from the Bot's own curated fields:

- Its name, description, optional picture, and working instructions.
- Its `owner` Guidelines that still apply.
- Its custom Skills, with their instructions, reference files, and scripts.
- Recommended official Plugins it uses, each with a short reason.
- Setup notes and up to three starter prompts.

A template never includes Notes (`note`), `user` or `group` memory entries, Chat, Group, or Board history, Files, Pages, a Working directory, Computer settings or credentials, Computer MCP servers, Vault entries, Grants, Approval rules, or Automations. It carries no authority: importing one creates a new Bot on the Computer you choose or your Default Computer, with a new Bot's usual Model, no Allow rules, no Automations, no Vault access, and no script run. Imported Skill scripts stay attached to the new Bot and run only when the Bot uses them under your approval settings.

Before a draft can be saved or published, and again on import, Neha validates the template and scans its text. High-confidence credentials such as API keys, private keys, and credential-bearing links block sharing until you remove them from the Bot and prepare a new draft. Possible personal details such as an email address, phone number, home path, or private address are flagged for review, and you confirm them before continuing. Review the draft in its **Share a copy** / **Review copy** drawer before sharing.

## Share a Bot as a template

1. Open the Bot's settings and choose **Share → Send a copy**. When no copy is ready yet, choose **Ask <Bot> to prepare one**. Your Primary Bot's settings do not offer it.
2. Neha opens your 1:1 Chat with that Bot and sends it a request to prepare a clean draft. The Bot posts a draft template Card in the Chat. If the Bot is already preparing another draft or is replying, finish that work first and start the prepare action again.
3. Open the draft Card's **Share a copy** (or **Review copy** when possible personal details need checking) drawer to review the whole template in plain text. You can change the template's name and description, uncheck any Guideline, Skill, or recommended Plugin you do not want to share, and review the scan findings. Confirming possible personal details applies to the current contents; any edit scans the template again. A template that carries blocked credentials cannot be saved or published until you remove them and prepare a new draft.
4. Choose **Save copy file** to save the file. A Hosted Space with public links enabled also offers **Publish** or **Update link** ([Publish a public Bot template link](#publish-a-public-bot-template-link)).
5. A newer draft replaces the previous draft Card, which then shows **Replaced**.

## Publish a public Bot template link

Public Bot template links use the same public origin and settings as public Page links. A Hosted deployment needs a separate public origin configured with `NEHA_PUBLIC_PAGES_ORIGIN` (or `[public_pages].origin` in the Space's `config.toml`) and public links allowed. Without an origin, with public links turned off, or in a Local Space, there is no **Publish** button, no public link, and no QR code; sharing there is offline with **Save copy file** only. [Pages](pages.md#public-read-only-link) and [Storage](storage.md#public-page-origin) cover the origin, proxy, and isolation setup.

With an origin configured, open the draft template's review drawer (**Share a copy** / **Review copy**) and choose **Publish**. Neha stores the snapshot and shows the public Bot template link with **Copy link** and a QR code:

- The link is `/t/<token>` in a Standalone SingleOrigin deployment, or `/t/<space_id>/<token>` in a multi-Space Subdomain or Cluster deployment, on the configured public origin. Its `/download` path returns the `.neha-bot` file.
- The link opens a read-only page (in English or Simplified Chinese from the browser's `Accept-Language`) for anyone without signing in. It shows the template's contents, including Skill scripts for review, its starter prompts, **Copy import link**, **Download .neha-bot**, and a collapsible `neha bot import <link>` command with copy. It is not a signed-in Space page and exposes no source Space name, domain, accounts, other Bots, memory, chats, Files, or Pages.
- The public page and download keep the Public Page isolation: the route serves from the separate public origin with no session, cookie, Space API, or database access, and the Space's own origin never serves it.

The snapshot is fixed. New memory, chats, or other changes to the Bot never change the public page on their own. To publish a newer snapshot, prepare a new draft with **Update template** in the Bot's settings or **Share → Send a copy**, then choose **Update link** in the new draft's review: the public Bot template link stays the same and replaces the previous snapshot. The Bot settings' **Public template link** section shows the active link, its copy button and QR code, the **Published** time, **Update template**, and **Revoke link**.

Only the Bot's owner can see the link, publish, update, or revoke it. Choose **Revoke link** in the Bot's settings and confirm to end the link. The public link answers 404 immediately, and the Card and settings show **Revoked**. The Bot and its Chats remain, and a file someone already downloaded stays on their device. Choose **Prepare new copy** on the revoked settings card (or **Share → Send a copy**) to publish a fresh link later. Deleting the Bot revokes its public Bot template link and removes its snapshot and sealed token; the link answers 404 immediately.

## Import a template

In the browser, choose **New Bot** and then **From template** at the foot of the form:

1. Drop a `.neha-bot` file onto the page or choose **Import from file**. For a public link, choose **Paste link** and paste the address. If the preview does not start automatically, choose **Check link**. Neha fetches the link under this Space's outbound access policy; loopback addresses require the private-endpoint opt-in.
2. On **Review template**, check the contents and recommended Plugins. You can change the name and, if available, choose a Computer. The original Bot's Chats, Files, and permissions stay private. If the Space blocks a template, its contents stay hidden. Choose another file on the source page or **Replace template** on the review page.
3. Recommended Plugins already installed and enabled in the Space are selected and enabled for the new Bot unless you uncheck them. An installed Plugin that is turned off stays skipped until a Space Admin enables it. A Space Admin can select an uninstalled official Plugin to install it while importing; otherwise the new Bot is created without it. A Plugin this Space does not offer is skipped.
4. If possible personal details were flagged, confirm that you reviewed them. Choose **Create Bot**.
5. Neha creates the new Bot and opens its Chat. Its instructions, Guidelines, Skills, and starter prompts are in place. The new Bot adds no Allow rules, Automations, Vault grants, or Computer MCP servers. When the template has starter prompts, the new Bot's empty Chat shows them at once as starting suggestions without calling the Model to produce them.

In a Hosted Space, sending a public Bot template link in your 1:1 Chat with your Primary Bot also produces an import Card instead of a normal reply. The link has to be on this deployment's configured public origin; choose **Import** on the Card to review and import it. A link on another origin, a link that cannot be fetched, or a template that fails validation is handled as an ordinary message.

If this Space cannot fetch a public link under its outbound access policy, open the link in a browser, download the `.neha-bot` file, and upload it here instead. A revoked or deleted link reports that the link is no longer available. A Local Space always imports the offline `.neha-bot` file.

## From the CLI

```bash
neha bot template export <bot> --out cart.neha-bot
neha bot template export <bot> --raw --out cart.neha-bot
neha bot template publish <bot>
neha bot template publish <bot> --file cart.neha-bot
neha bot template status <bot>
neha bot template revoke <bot>
neha bot import <file-or-url> --name "Cart" --computer <computer> --yes
```

`neha bot template export <bot> --out <file>` writes your Bot's newest template draft from your 1:1 Chat. With `--raw` it builds the template from the Bot's current curated fields instead of a draft. Every export re-checks validation and scans the text.

`neha bot template publish <bot>` publishes the Bot's newest draft as its public Bot template link; add `--file <path>` to publish a local `.neha-bot` file as the snapshot instead. It prints the link, and refuses in a Local Space or a deployment without public links. `neha bot template status <bot>` prints the link, publish and update times, and snapshot digest, or says the Bot is not published or that the link was revoked. `neha bot template revoke <bot>` asks for confirmation, unless `--yes` is passed for a script, and is safe to repeat; it prints whether a link was revoked.

`neha bot import <file-or-url>` previews the template, prints its summary and scan findings, asks for confirmation unless `--yes` is passed, and creates the new Bot on the named `--computer` or your Default Computer. A URL is fetched under the Space's outbound access policy; a revoked or deleted link says the link is no longer available, and a link this Space cannot fetch tells you to download the `.neha-bot` file and upload it instead. The CLI enables recommended Plugins the Space already has enabled and does not install missing Plugins.

## Limits

- A `.neha-bot` file and its public snapshot are at most 2 MiB. A template carries at most 3 starter prompts, 16 custom Skills, 16 recommended Plugins, and 8 setup notes.
- A Bot has at most one active public Bot template link. Updating reuses the same link; revoking and publishing again creates a new link.
- A template is a copy, not a subscription: changes to the source Bot do not reach an imported Bot or an already published snapshot.
- The Primary Bot cannot be shared as a template; importing always creates a new Bot.

## Related

- [Pages](pages.md#public-read-only-link) and [Storage](storage.md#public-page-origin) cover public Page links, the public origin, and proxy setup.
- [Memory](memory.md) covers Guidelines and Notes, and what a template leaves out.
- [Skills](skills.md) and [Plugins](plugins.md) cover imported Skills and recommended Plugins.
