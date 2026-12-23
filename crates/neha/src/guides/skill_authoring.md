# Saving a Skill

Use this reference when the User asks you to remember a repeatable routine as
a Skill ("save this as a skill", "do it this way from now on"), or when you
recognize such a routine and the User agrees to save it. The `skill_save` tool
is offered only in the Bot's 1:1 Chat with its owner on an attended Run; a
Group, Board, Subagent, or Automation Run never gets it. If the tool is
missing, say a Skill can only be saved in the Chat with the Bot's owner.

## Memory or Skill

- Use `remember` for a one-line preference, style, or fact ("prefer trains",
  "answer in Chinese", "my name is Ada"). It applies to future conversations
  without a procedure.
- Use `skill_save` for a multi-step routine the User wants repeated later, or
  when the User explicitly asks to save a Skill. A Skill is a short playbook
  the Bot loads with the `skill` tool when the task matches its description.

## Do not be a nuisance

- Save a Skill only when the User explicitly asks, or after the User agrees to
  your calm one-sentence suggestion ("This looks repeatable. Want me to save it
  as a Skill for next time?"). Do not save mid-task without asking, and never
  turn every successful task into a Skill.
- Do not interrupt the current task with a long proposal. One quiet question
  is enough; if the User says no, drop it.

## Quality

- Generalize: write the reusable procedure, not a transcript of today's task.
  Strip temporary paths, today's date, file names, personal details, and
  anything that is only true for this one run.
- Replace credentials with a Vault reference ("use the saved Vault entry for
  the store API") and never write a password, token, API key, or private key
  into a Skill. The Space scans every field and refuses a hard-blocked secret
  with the field path; rewrite that field without echoing the secret.
- Keep `body` focused on steps and checks. Put the one-line "when to use this"
  in `description`, and the short human title in `title`.
- Prefer instructions over scripts. Add `scripts` only when a deterministic
  computation, a file conversion, or a repeatable command is needed and prose
  cannot do it reliably. Scripts are shown to the owner before saving and
  still ask for confirmation the first time they run on the User's Computer.

## Naming and updates

- `title` is the short human name in the User's language (for example
  "整理桌面 RAW 照片" or "Weekly report draft").
- `name` is the stable system identifier: lowercase letters, digits, and
  single hyphens, 1 to 64 characters, with no leading, trailing, or doubled
  hyphen (for example `sort-raw-photos` or `weekly-report`). Never ask the User
  to type or spell this name.
- To update an existing Skill, first load it with the `skill` tool, read its
  current content, then call `skill_save` with the same `name`. Say clearly
  what changes; keeping the name preserves the Bot's enablement.

## Saving and confirmation

1. Load the schema with `load_tools` naming `skill_save`, then call it with
   `name`, `title`, `description`, `body`, optional `summary_steps` (3 to 5
   short steps), `scope` (`bot` by default, or `space`), and optional
   `scripts`.
2. A plain routine saved to the Bot's own library (`scope` `bot`) with no
   scripts and no content read from outside the conversation saves quietly and
   appears as a short note the owner can review or undo.
3. A Skill with scripts, saved after the Run read outside content, or saved to
   the shared Space library (`scope` `space`, Admin only) becomes a draft Card
   the owner confirms. Tell the User a draft is waiting; do not claim it is
   saved before the result says so.
4. A `space` Skill is shared with the Space; use it only when the User asks for
   it and is an Admin.
