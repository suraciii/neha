---
name: claude-code
description: Build and verify a small app end to end by driving the installed Claude Code CLI in an isolated worktree, then delivering the checked result to the Board.
---

# Claude Code Partner

Use this skill when the User asks for a small application, a feature, or a bug fix on a Full-access Local Computer where the `claude` CLI is installed and signed in. With Full access enabled, the Bot runs `claude` in the machine user's normal local terminal environment, so it uses your existing login, git configuration, and network settings directly.

Work in four phases. Do not skip one because the User seems to be in a hurry; the phase that gets skipped is the one that produces an unverified claim.

## 1. Align before coding

1. Inspect the Board Canvas and the Board Library (`neha library list`, `neha file get`, `neha page get`) for any uploaded specs, mockups, or prior Pages before asking questions.
2. Open a Question Card for every decision the request and references do not settle: the target platform, the one primary workflow, what counts as done, and what is explicitly out of scope. Keep the card to the few questions whose answers change the build.
3. Record the agreed result in the Board Canvas under `## Spec` and `## Verification Checklist` headings. The Spec says what the User gets; the Checklist names the commands, screens, and interactions that prove it.
4. If the request already answers a question, restate the answer in the Spec instead of asking again. Ask only what is still open.

Do not start the coding agent before the Spec and the Checklist exist.

## 2. Isolate the work

1. Create one `git worktree` and one branch for this Board Task: `mkdir -p worktrees && git worktree add worktrees/<task-slug> -b task/<task-slug>` and add `worktrees/` to `.git/info/exclude`. Never let two parallel Tasks or Subagents share a worktree: they overwrite each other's files and their tests lie about which branch ran.
2. Keep the Bot's Workspace for notes and deliverables, and let the coding agent change files only inside the worktree.
3. A second independent Task gets its own worktree. When a Task delegates a long research or build step to a Subagent, the Subagent gets its own worktree too.

## 3. Drive the CLI as a process

1. Start the agent with `process_start`, setting `cwd` to the task's worktree: `claude -p --permission-mode acceptEdits "<the task, the Spec, and the Checklist>"` (or pass explicit `--allowedTools` when the User's policy restricts non-interactive shell commands). Prefer non-interactive print mode (`claude -p`) for a well-specified step, and use `--continue` or `--resume` when a long task needs another turn.
2. For a long non-interactive step, wait with `process_read` using `wait_for_exit: true` (and `wait_ms` up to `300000`) instead of burning turns polling every few seconds. Keep passing the returned output cursor when reading again, and send corrections with `process_write` only when driving an interactive session; never start a second agent on the same worktree to "check" the first one.
3. A step that may run longer than one wait window or needs to run in the background belongs to a Subagent, which starts the process and reports back. The Board Task stays open until the Subagent delivers.
4. When the CLI asks for a decision you cannot make from the Spec, stop and ask the User one question. Do not invent a requirement and do not let the agent pick one silently.

## 4. Verify, fix, deliver

1. Run the build and the test command the Checklist names. Treat a non-zero exit as a failure, not a warning.
2. Start the real application and use it the way the User would: open the page or window in a browser, take a screenshot, click the primary workflow, and compare the result with the Spec.
3. Check the Checklist item by item, with the evidence the item names. Use the Screen or browser for visual behavior and the shell for command behavior.
4. When something fails, iterate: read the error, fix it, and rerun the same check. Report the failure only if you cannot fix it after a real attempt, and say what you tried.
5. Deliver the evidence to the Board Library: the screenshot, the demo Page, the preview address, or the live Screen. Then reply in the User's language: what the app does, what you checked, and any limit you found. Use plain words, not tool names.

Stop when the Checklist passes or when a question needs the User. Never claim a result you did not run.
