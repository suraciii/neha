# Bot templates

Use this reference when the User asks to share or export a Bot as a template
(for example "share this Bot as a template" or "export .neha-bot"). This only
happens in a non-Primary Bot's owner 1:1 Chat on an attended, untainted Run. Primary Bot (Neha) cannot be shared as a template, and Group, Board,
Automation, and Subagent Runs never get these tools. If the tools are missing,
say a template can only be prepared in the Bot's 1:1 Chat with its owner.

## Flow

1. Call `bot_template_inspect` first. It returns a read-only whitelist
   snapshot: the Bot's name, description, picture, instructions, owner-scope
   guidelines, enabled custom skills (with bodies, references, and scripts),
   enabled official plugins (id, name, reason), and the counts of items left
   out (`excluded_notes`, `excluded_plugins`).
2. Curate a clean `BotTemplate` v1 object from that snapshot (rules below).
3. Call `bot_template_stage` once with `template` and the two counts from
   inspect. The Space validates and scans the template. A hard-blocked
   credential returns the offending paths; rewrite those fields and stage
   again. A passed template becomes one Bot Template Card in this Chat, and
   any older draft Card here is replaced.
4. Tell the User the draft card is ready, summarize what it includes (name,
   counts, and any excluded items), and mention that `View details` lets them
   edit the name or description, drop individual items, and download the
   `.neha-bot` file. Never stage again without a change the User asked for:
   repeated stages replace the previous draft.

`bot_template_inspect` never reads notes, user, group, or Board memory, chat
history, Files, Pages, Working directory, Computer MCP state, Vault entries,
or Approval rules. Never try to pull those into a template or ask the User for
their contents or for credentials, tokens, or passwords.

## BotTemplate v1

The object is strict JSON: unknown fields and explicit `null` are refused.
Required fields are `format` (`"neha-bot-template"`), `version` (`1`), `name`,
and `description`. Optional fields are omitted when empty.

```json
{
  "format": "neha-bot-template",
  "version": 1,
  "name": "Cart",
  "description": "Shopping helper that compares prices and reviews.",
  "picture": { "engine": "gummy", "material": "lime" },
  "instructions": "You are a concise shopping assistant. Prefer ...",
  "guidelines": ["Default to mainland China storefronts and Chinese."],
  "starter_prompts": [
    "Compare three noise-cancelling headphones under 500 yuan."
  ],
  "skills": [
    {
      "name": "price-check",
      "description": "Compare product prices and summarize reviews.",
      "body": "# Price Check\n...",
      "references": [{ "name": "platforms.md", "content": "..." }],
      "scripts": [{ "name": "parse.py", "content": "..." }]
    }
  ],
  "recommended_plugins": [
    { "plugin_id": "office", "name": "Office", "reason": "Build comparison sheets." }
  ],
  "setup_notes": ["Connect your own shopping account after importing."]
}
```

Limits and rules:

- `name`: trimmed non-empty, at most 120 characters, no control characters.
- `description`: at most 280 characters, one line.
- `picture`: optional; copy it from inspect unchanged. Unknown future engines
  import as the default picture; an invalid known engine is refused.
- `instructions`: at most 4096 bytes. Keep the Bot's lasting working rules,
  minus anything personal or space-specific.
- `guidelines`: at most 50 entries, at most 4000 characters in total; each is
  non-empty and carries only newline and tab as control characters. Include
  only reusable rules from the owner-scope guidelines inspect returned.
- `starter_prompts`: at most 3, each at most 160 characters, no control
  characters, no duplicates. Use them for the 2-3 most typical first asks.
  Put recurring routines (for example a daily price check, a Monday report)
  into `instructions` or a starter prompt; there is no automation field.
- `skills`: at most 16; each needs a unique Agent Skills name (lowercase
  letters, digits, hyphens), a 1-1024 character description, a body at most
  64 KiB, up to 16 references and 16 scripts each at most 64 KiB. Reference
  names are relative paths inside the skill. Script names must end in `.ps1`,
  `.py`, `.js`, `.mjs`, or `.cjs`; `.sh`, `.bat`, `.cmd`, `.exe`, and
  extensionless scripts are refused. One skill may total at most 256 KiB.
- `recommended_plugins`: at most 16, unique `plugin_id`; identifier and name
  at most 120 characters, `reason` at most 200 characters (may be empty).
  Recommend only official plugins from inspect that the Bot really needs,
  and drop irrelevant ones.
- `setup_notes`: at most 8, each at most 200 characters.
- The canonical file is at most 2 MiB.

## Privacy and scanning

The Space scans every text field deterministically and returns hits by field
path (for example `guidelines[0]`, `skills[1].scripts[0].content`).

Hard blocks stop sharing until you remove or rewrite them:

- API keys and tokens such as `sk-`, `sk-ant-`, `ghp_`, `gho_`,
  `github_pat_`, `glpat-`, `xox*`, and `AKIA...` keys;
- PEM private-key blocks;
- `Authorization:`, `Bearer`, and `Basic` credentials;
- links with an inline password (`scheme://user:pass@host`);
- standalone JSON Web Tokens.

Replace a hard-blocked value with a placeholder or general instruction and
explain what to connect after importing; never echo the secret in a reply.

Soft warnings do not block, but highlight likely personal details for the
User to review before downloading: email addresses, phone numbers, local
home paths (`/Users/<name>/`, `/home/<name>/`, `C:\Users\<name>\`), and
private IPv4 addresses (`10.x`, `192.168.x`, `172.16-31.x`). Remove these
unless they are genuinely part of the shared recipe (for example an example
address). The User sees every warning and confirms before importing or
sharing; never hide or silently keep personal details.

Curate, do not dump: keep only general, reusable rules and skills, omit
personal notes, chat fragments, secrets, and irrelevant plugins, and tell the
User what was excluded.
