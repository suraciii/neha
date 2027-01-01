# Skills

This guide shows how to give a Bot a skill, how the Bot loads it, and what happens when a skill carries a script.

A skill is one `SKILL.md` file with a name, a description, and a body of instructions. Neha reads the [Agent Skills](https://agentskills.io) format: a YAML frontmatter between `---` lines, then the body. Only `name` and `description` are required; every other frontmatter field is ignored.

```markdown
---
name: weekly-report
description: Write the weekly status report from the docs the User names.
---

1. Collect the docs the User names.
2. Summarize them under one page.
```

A name is 1 to 64 lowercase letters, digits, or hyphens, and it does not begin or end with a hyphen. A description has 1 to 1024 characters. The body is at most 64 KiB.

An example skill that retries timed-out package downloads through public mirrors is in [Mainland China network and mirrors](deploying.md#mainland-china-network-and-mirrors).

## Add a skill

Put the skill in a directory. Scripts go in a `scripts/` folder next to `SKILL.md`:

```text
weekly-report/
  SKILL.md
  scripts/
    collect.sh
```

Then add the directory:

```bash
neha skill add ./weekly-report
neha skill add ./weekly-report --bot <bot-id>
```

Without `--bot` the skill is kept for the Space, and only an Admin may add it. With `--bot` it is kept for that Bot, and only the Bot's owner may add it. A Space or a Bot holds one skill under each name; update it in place with `neha skill update` or remove the old one before adding another.

Adding or updating a skill from a directory works on Linux, macOS, and Windows while refusing symlinks and reparse points at every level.

```bash
neha skill list [--json]
neha skill show <skill> [--script <name>] [--json]
neha skill update <skill> ./weekly-report
neha skill update <skill> --description "..." --body-file SKILL-body.md
neha skill remove <skill>
```

## Give a skill to a Bot

A skill kept for the Space reaches a Bot only when the owner enables it. A skill kept for a Bot reaches it the same way.

```bash
neha bot skill enable <bot-id> <skill-id>
neha bot skill disable <bot-id> <skill-id>
```

Removing a skill takes it away from every Bot that enabled it.

## In the browser client

Skills has no separate page. Open **Settings → Plugins → Installed** to list the skills kept for
the Space and for each Bot you own. The old Skills route opens this same view.

Use Manual add to create a custom Skill. An Admin creates a Space Skill; a Bot's
owner creates a Bot Skill. The Installed view lets the owner turn skills on or off. A custom
Skill offers Edit Skill to the Admin or Bot owner who may change it, and editing
keeps its Bot enablement.

A Skill brought by a Plugin appears in that Plugin's details and stays
read-only. Its row shows the Skill's name, its description, the scripts it
carries, and the Plugin that brought it.

The browser takes a name, a description, the instructions, and optional scripts,
and the Space records them as one `SKILL.md`.

Adding a skill loads nothing and runs nothing. A script a skill carries still
runs only as one of the Bot's actions, under the approvals [Scripts](#scripts)
describes.

## Remember a skill from a chat

In a one-to-one Chat with a Bot you own, you can ask the Bot to remember how
you like a job done as a Skill. The Bot saves the steps from the conversation
as a Skill for that Bot, or for the Space when an Admin asks for a shared one.

When the Skill is plain instructions for that Bot and the task read nothing
from outside the Chat, the Bot saves it directly and turns it on for that Bot.
A quiet line under the message says the Skill was saved or updated, with
View and Undo. View shows the saved instructions and any scripts; Undo removes
a Skill the save created or restores the version an update replaced. After an
Undo the line stays as a quiet Undone note.

The Bot shows a confirmation card instead when the Skill carries a script,
when the task read content from outside the Chat, or when the Skill is saved
to the Space. The card names the Skill, says when to use it, previews up to
five steps, and, when they apply, reminds you that scripts still ask before
their first run and that outside content was read. Edit the name or the
description in place, open View full content to read the full instructions and
each script's source, then choose Save or Update. Cancel discards the draft. A
newer draft under the same name replaces an older one that was still waiting
to be confirmed.

A Skill saved from a chat follows the same rules as one added from a directory:
only the Bot's owner saves a Bot Skill, only an Admin saves a Space Skill, the
Space refuses credentials in the text, and a Skill a Plugin brought stays
read-only. The saved Skill appears in **Settings → Plugins → Installed** and can be edited, turned
on or off, or removed there.

The CLI reaches the same confirmation and undo path. A pending draft a Bot
staged carries a draft reference in its Card or in `neha chat` output;
`neha skill draft show <draft>` prints the full steps and every script source,
`neha skill draft confirm <draft> [--title ...] [--description ...]` saves it,
and `neha skill draft dismiss <draft>` discards it. When a saved or updated
Skill shows an undo reference, `neha skill undo <snapshot>` removes the Skill
the save created or restores the version the update replaced.

## What the Bot sees

An enabled skill's name and description enter the Bot's context before each run. The body enters only when the Bot loads it with the `skill` tool, so a large body costs tokens only when the task matches the description.

Loading a skill touches no Computer and asks no approval.

Loading a Skill also lists its reference file names. The Bot can pass one exact
listed file name to the `skill` tool to read that reference's text.

Reading a reference is read-only, executes nothing, does not read `assets/`, and
asks for no approval.

## Built-in guides

Neha embeds one read-only guide, `neha:doc`, in every binary, with six
references: `computers` for choosing and connecting a Hosted, Local, or SSH
Computer, `collaboration` for working across Bots and the read-only `neha`
commands in a Bot shell, `primary-bot` for the Space management tools and
their approval boundary, `computer-use` for operating a Local Computer's
apps and windows with `app_windows`, `app_observe`, and `app_act` under its
disruption levels and error recovery, `template` for curating a Bot template,
and `skill-authoring` for saving a repeatable routine as a Skill from a chat.
Run `neha guide` to list the guide and
its references,
`neha guide neha:doc` to print the index with its full reference list, or
`neha guide computers` (or another reference name) to print one reference. The
command reads no credential and makes no request, so it also works in a Bot's
shell.

A Bot sees `neha:doc` in its Skills index when at least one reference matches
its Run, and loads it with the `skill` tool. `skill(name="neha:doc")` returns
the index and the references that Run may read;
`skill(name="neha:doc", reference="computers")` returns one reference. A user
Skill cannot take the guide's name: skill names allow only lowercase letters,
digits, and hyphens, so the `neha:` prefix is reserved for the built-in guide,
and references are plain names rather than Skills of their own.

## Built-in Office Skill

Every binary also embeds the read-only `office` Skill from the official Office
package. A Bot sees one `office` line in its Skills index even before anyone
installs the package, unless an enabled Skill has the same name or the Space
installed and disabled a package named `office`. Loading it returns its body
and the four reference names (`pptx.md`, `docx.md`, `xlsx.md`, and `pdf.md`);
loading a reference returns that text. It carries no scripts, so the Bot needs
no script approval to read it.

Installing the Office package records its own `office` Skill; the embedded
fallback remains available to a Bot until that recorded Skill is enabled for
it, and then the recorded Skill takes over. Disabling the package hides the
fallback instead of leaving it visible, and removing the package restores the
embedded entry. The guide `neha:doc` stays separate and unchanged.

## Plugin reference files

A Skill brought by a Plugin may carry read-only `references/` and `assets/`
beside `SKILL.md` and `scripts/`. Neha records these files during installation
and replaces them when the Plugin updates.

## Scripts

A Bot runs a script a skill carries with the `run_skill_script` action on its Computer. The Space passes the script's exact bytes to the Computer, which runs them under the same execution policy as a shell command and returns their output. A Hosted Computer mounts the bytes read-only inside its sandbox: no file in the working directory holds the script, so the file a run executes is the one the Space recorded.

On a Local Computer, a skill's first script run follows the machine's execution policy. A Hosted Computer runs an enabled skill's script without asking unless an Ask rule names it. Always allow makes a lasting Allow rule for that skill and script alone, so another script of the same skill asks on its first run. The reason on the card is `first_script_run`.

A pending Approval card records the script's digest. If the script changes before
the card is answered, the old card cannot run the new script.

Existing name-based Allow rules and script-run markers survive a Skill update. A
same-name replacement script may therefore reuse that consent.

An Ask rule for that skill and script makes every run ask. Always allow on that card answers it and removes the Ask rule it covers. [Approvals](approvals.md#lasting-approval-rules) covers the Approval rule commands.

A script runs under the same execution policy, time limit, and output limit as a shell command, and `write_file` Approval rules do not cover it. The Computer runs the script's exact bytes: a Hosted Computer runs a read-only copy inside its sandbox, and no other run can name or change what executes. A Local Computer runs natively as its user, so it writes a private temporary copy that is removed when the action ends; a process running with the same user's rights could still change that file, which is inside the rights the owner accepted for native execution. On Windows a skill script must be a `.ps1`, `.py`, `.js`, `.mjs`, or `.cjs`; `.cmd`, `.bat`, `.exe`, `.com`, `.vbs`, and extensionless scripts are refused rather than reparsed by `cmd.exe`. PowerShell runs `.ps1` scripts through a fixed wrapper with `-File`, reads the script path and Base64 argument file from environment variables, and splats the decoded arguments, so values such as a trailing `-label:` stay arguments; `.py` and `.js`/`.mjs`/`.cjs` scripts run directly through a resolved absolute `python.exe` (preferring the verified managed office Python on Local Computers) or `node.exe` without `cmd.exe`. An explicit `exit N` remains the process exit code; a script that finishes normally returns 0. A script that the Bot does not have never runs: the action fails without asking.

A script with a shebang uses the absolute interpreter it names. A script without one uses `/bin/sh` (on macOS and Linux Local Computers, a `.py` script with no shebang or `#!/usr/bin/env python3` when no working system `python3` is available falls back to the verified managed office Python).

The body says which script to run and what to pass. The Bot names the script by its file name inside `scripts/`.

## Limits

- `neha skill add` reads `SKILL.md` and every regular file directly in `scripts/`: at most 16 scripts, each at most 64 KiB, and a document of at most 256 KiB.
- `neha skill add` refuses a symlink and a file that is not a regular file, at every level, so a skill's files come from the directory the User named.
- A script name is one path component of letters, digits, dots, hyphens, or underscores, so a name cannot leave the staging directory.
- The Space parses `SKILL.md` as YAML before it records anything, and it reports the frontmatter rule a rejected document broke.
- An Admin can set the Space to treat skills as instructions only. Add `[skills] instructions_only = true` to `config.toml` in the Space home and restart the Space; then no skill's script is offered to a Bot or reaches a Computer, and a call to one fails.
- A Plugin installs the Skills it carries for the Space; see
  [Plugins](plugins.md). A Skill added directly still comes from one directory
  the User names.
- A Skill cannot require a tool, and no frontmatter field other than `name` and
  `description` changes what Neha does.
