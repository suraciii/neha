# Bot CLI context guide

Inside a Bot's Computer shell, `neha` talks to this Space with
`NEHA_BOT_TOKEN`, `NEHA_SPACE_URL`, and `NEHA_CHAT`. An SSH Computer has no
`neha` binary; use the Space-side tools there instead. Run `neha <command>
--help` to discover arguments.

## Read the current container

- `neha board read [--json] [--no-canvas]` reads this Group or Board: name,
  description, Canvas, and Library summary.
- `neha task list [--json]` lists the container's Tasks with state, owner,
  assignee, tags, and dependencies.
- `neha task get <task> [--tail N] [--json]` reads one Task and the tail of its
  Thread.
- `neha thread read <thread> [--tail N] [--before-seq SEQ] [--json]` reads one
  Thread tail, or the Messages older than a cursor.
- `neha library list [--json]` lists readable Pages and Files in this container.

Reads are bounded. Raise `--tail` up to 100 when you need more Messages, or use
`--before-seq` to page into older ones.

## Read and deliver work

- `neha page get <page> [--out FILE]` downloads a Page.
- `neha page save --file <path> [--title TITLE] [--page PAGE]` writes a Page.
- `neha file get <file> [--out FILE]` downloads a File.
- `neha chat send --file <file> "<text>"` delivers a File to the current Chat.

Use the Workspace for intermediate files and the Library for durable output.
Never print the run token or write it to a file.

## Guides

`neha guide` lists the built-in read-only guides. `neha guide <name>` prints
one guide and exits without contacting the Space. The names are
`neha:collaboration`, `neha:space-management`, and `neha:cli-context`.
