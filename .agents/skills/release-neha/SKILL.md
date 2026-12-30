---
name: release-neha
description: Prepare a Neha release, draft or refine user-facing bilingual release notes, cut a version or hotfix on main or release/<YYYY.M.N>, or promote a verified draft release.
---

Prepare and publish a Neha release with plain-language, human-confirmed bilingual release notes. Keep release contracts, CalVer rules, and asset checklists in [eng/release.md](../../../eng/release.md); this skill covers the cutting, note-writing, and post-release workflow.

## Workflow

1. **Determine the release scope, branch, and base tag.**
   - Identify the target Stable version (`YYYY.M.N`, or `YYYY.M.N-beta.K` for an explicit opt-in preview) and the previous published tag (`git tag --list 'v*' --sort=-version:refname`).
   - Pick the release branch:
     - **Standard release:** cut on `main`, or branch `release/<YYYY.M.N>` from a verified commit (for example a verified Nightly SHA) and cherry-pick any required fixes from `main`.
     - **Hotfix:** branch `release/<YYYY.M.(N+1)>` from the previous Stable tag `vYYYY.M.N` and cherry-pick the fix commit(s) from `main`.
     - Code flows strictly one way (`main` -> `release/<YYYY.M.N>`): land every fix on `main` first before cherry-picking onto a release branch.
   - Inspect commits since the previous tag with `git log <prev>..HEAD`. When a commit subject is vague, inspect `git show --stat <sha>` or `gh pr view <num>` until you understand the user-visible impact.
   - *Done when:* every user-visible feature, notable fix, and operator/upgrade change in `<prev>..HEAD` is accounted for.

2. **Draft bilingual release notes using first-principles hierarchy.**
   Write both Chinese ([CHANGELOG.zh-CN.md](../../../CHANGELOG.zh-CN.md)) and English ([CHANGELOG.md](../../../CHANGELOG.md)) drafts targeting **one screen per language (~8–12 bullets max)**; readers who want every commit or diff click the bottom `Full Changelog` link.

   Order each version section from highest urgency to lowest, omitting empty sections:
   1. **One-sentence summary** — a 1–2 sentence TL;DR directly under `## <version> - <date>` stating what this release is mainly about. (If there is a critical breaking change or required action, put a `> [!IMPORTANT]` callout immediately above the summary.)
   2. **Upgrade / Action Required** (`### 升级注意` / `### Upgrade Notes`) — breaking changes, required migrations, or operator actions as the first `###` section. Omit for smooth drop-in upgrades (Beta backup warnings are injected automatically by `render-notes`).
   3. **Highlights** (`### 重点更新` / `### Highlights`, 3–6 bullets) — lead each bullet with a **bold topic** followed by one plain sentence stating what the user can now do. Omit on bugfix-only releases.
   4. **Notable Fixes & Improvements** (`### 主要优化与修复` / `### Fixes & Improvements`, 2–5 bullets) — group related fixes by user-visible symptom or operator impact.

   **Writing rules:**
   - **Plain user language:** describe observable capabilities and symptoms a Desktop, Web, Android, or self-hosting user recognizes, using product terms from [CONTEXT.md](../../../CONTEXT.md) rather than crate names, table names, lock names, or raw PR prefixes.
   - **Merge themes aggressively:** collapse multi-PR feature arcs and follow-up fixes into a single bullet.
   - **Omit internal noise:** leave test-only fixes, CI tweaks, refactors, and code hygiene out of the release notes.
   - **Keep ZH and EN parallel:** both files cover the same points in natural Chinese and natural English (not literal word-for-word translation).

3. **Get explicit human confirmation before cutting.**
   - Present the complete bilingual draft to the user and wait for explicit approval or edits before modifying changelogs or cutting the version.
   - *Done when:* the user confirms the exact Chinese and English wording.

4. **Cut, verify, and publish.**
   - Write the approved notes under `## Unreleased` in both `CHANGELOG.zh-CN.md` and `CHANGELOG.md`.
   - Cut the version and refresh the lockfile:
     ```bash
     just release-cut <version>
     cargo metadata --format-version 1 > /dev/null
     ```
   - Inspect the exact rendered GitHub Release body:
     ```bash
     just release-notes <version> --previous-tag <prev>
     ```
   - Land the commit on `main` (via reviewed PR) or push `release/<YYYY.M.N>`, wait for `CI` and `Cross-platform` green, and run `just release-check --online`.
   - Publish using the chosen rollout mode:
     - **Standard one-shot publish:** push the annotated tag `v<version>` (`git tag -a v<version> -m "Release v<version>" && git push origin v<version>`) to trigger `.github/workflows/release.yml`.
     - **Progressive same-image rollout:** do not push the tag manually; dispatch `gh workflow run release.yml --ref <main|release/YYYY.M.N> -f tag=v<version> -f keep_draft=true` (creates the annotated tag after CI/version checks and builds into Draft + immutable `:<version>` images), soak those images, then dispatch `gh workflow run release-promote.yml -f tag=v<version> -f notify_deploy=false` (or `true`) to promote without rebuilding.
   - *Done when:* the GitHub Release is published with all 23 verified assets, signed manifest, and promoted GHCR channel tags.

5. **Sync changelogs and retire old release branches.**
   - If the release was cut on `release/<YYYY.M.N>`, open a fast docs-only PR syncing only `CHANGELOG.zh-CN.md` and `CHANGELOG.md` back to `main` (bump `main`'s `Cargo.toml` only on month rollover or when plugins/protocols require a higher floor).
   - Delete superseded remote `release/*` branches so at most one active `release/*` branch remains.
   - *Done when:* `main` carries the published changelog entries and retired `release/*` branches are removed.
