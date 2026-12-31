#!/usr/bin/env python3
"""Self-check for scripts/check_specs.py.

The checker is a gate: a parsing regression must fail loudly, not silently pass
a dirty corpus. Each case below is a synthetic fixture with one known defect.

Run with: python3 scripts/test_check_specs.py
"""

from __future__ import annotations

import subprocess
import sys
import tempfile
from pathlib import Path

CHECKER = Path(__file__).resolve().with_name("check_specs.py")


def write(root: Path, relative: str, content: str) -> None:
    path = root / relative
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(content, encoding="utf-8")


def run(root: Path, *arguments: str) -> subprocess.CompletedProcess:
    return subprocess.run(
        [sys.executable, str(CHECKER), "--root", str(root), *arguments],
        capture_output=True,
        text=True,
        check=False,
    )


def clean_fixture(root: Path) -> None:
    write(root, "CONTEXT.md", "# Context\n\n## Language\n\n**Term**: definition.\n")
    write(root, "specs/topic/spec.md", "# Topic\n\n## Contract\n\n- One rule.\n")


def test_clean() -> None:
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        clean_fixture(root)
        result = run(root)
        assert result.returncode == 0, result.stdout + result.stderr
        assert "checked" in result.stdout


def test_broken_link() -> None:
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        clean_fixture(root)
        write(root, "docs/page.md", "# Page\n\n[Missing](../specs/topic/missing.md)\n")
        result = run(root)
        assert result.returncode == 1, result.stdout
        assert "missing link target" in result.stdout


def test_missing_anchor() -> None:
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        clean_fixture(root)
        write(root, "docs/page.md", "# Page\n\n[Contract](../specs/topic/spec.md#nope)\n")
        result = run(root)
        assert result.returncode == 1, result.stdout
        assert "missing anchor" in result.stdout


def test_lowercase_modal_in_specs() -> None:
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        clean_fixture(root)
        write(root, "specs/topic/spec.md", "# Topic\n\n## Contract\n\nThe command must fail.\n")
        result = run(root)
        assert result.returncode == 1, result.stdout
        assert "use uppercase MUST/MAY/SHOULD in specs" in result.stdout


def test_uppercase_modal_in_specs() -> None:
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        clean_fixture(root)
        write(root, "specs/topic/spec.md", "# Topic\n\n## Contract\n\nThe command MUST fail.\n")
        result = run(root)
        assert result.returncode == 0, result.stdout + result.stderr


def test_uppercase_modal_in_docs() -> None:
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        clean_fixture(root)
        write(root, "docs/page.md", "# Page\n\nThe command MUST fail.\n")
        result = run(root)
        assert result.returncode == 1, result.stdout
        assert "use lowercase must/may/should outside specs" in result.stdout


def test_heading_structure() -> None:
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        clean_fixture(root)
        write(root, "specs/topic/spec.md", "# One\n\n# Two\n")
        result = run(root)
        assert result.returncode == 1, result.stdout
        assert "expected one level-1 heading" in result.stdout
        write(root, "specs/topic/spec.md", "# One\nText.\n## Two\n")
        result = run(root)
        assert result.returncode == 1, result.stdout
        assert "missing blank line before heading" in result.stdout


def test_presentation_warning() -> None:
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        clean_fixture(root)
        write(
            root,
            "specs/topic/spec.md",
            "# Topic\n\n## Contract\n\nOne rule. Two rule. Three rule. Four rule.\n",
        )
        result = run(root)
        assert result.returncode == 0, result.stdout
        assert "presentation warning" in result.stdout
        strict = run(root, "--strict")
        assert strict.returncode == 1, strict.stdout


def test_transient_warning_scans_context_and_skips_gaps() -> None:
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        clean_fixture(root)
        write(
            root,
            "specs/topic/spec.md",
            "# Topic\n\n## Contract\n\nIn this release one tab.\n\n"
            "## TODO\n\n## Gaps in authority\n\n- M7 has no Manager.\n\n"
            "```text\n## Gaps\n```\n\nA first release shows one tab.\n\n"
            "- The record spans 12\n  lines of code.\n\n"
            "~~~text\n## Gaps\n~~~\n\nA second tab is TBD.\n\n"
            "````text\n```\n## Gaps\n```\n````\n\nA third tab is WIP.\n\n"
            "## Gaps\n\n- A fourth tab is not yet implemented.\n"
            "- A fifth tab is not yet implemented.\n",
        )
        write(
            root,
            "CONTEXT.md",
            "# Context\n\n## Language\n\n**Term**: a thing the first release lacks.\n"
            "_Avoid_: todo, task list\n",
        )
        result = run(root)
        assert result.returncode == 0, result.stdout
        assert "transient warning" in result.stdout
        assert "spec.md:5: transient release marker: In this release" in result.stdout
        assert "spec.md:7: transient state marker: TODO" in result.stdout
        assert "spec.md:11: transient milestone marker: M7" in result.stdout
        assert "spec.md:17: transient release marker: first release" in result.stdout
        assert "spec.md:19: transient count marker: 12" in result.stdout
        assert "spec.md:26: transient state marker: TBD" in result.stdout
        assert "spec.md:34: transient state marker: WIP" in result.stdout
        assert "CONTEXT.md:5: transient release marker: first release" in result.stdout
        assert "CONTEXT.md:6" not in result.stdout
        assert "not yet implemented" not in result.stdout
        assert "spec.md:38" not in result.stdout
        assert "spec.md:39" not in result.stdout


def test_gaps_hygiene() -> None:
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        clean_fixture(root)
        write(root, "specs/topic/spec.md", "# Topic\n\n## Gaps\n\nBare paragraph.\n")
        result = run(root)
        assert result.returncode == 1, result.stdout
        assert "single-line `- ` bullets" in result.stdout
        write(root, "specs/topic/spec.md", "# Topic\n\n## Gaps\n\n### Sub\n\n- One gap.\n")
        result = run(root)
        assert result.returncode == 1, result.stdout
        assert "must not contain subheadings" in result.stdout
        write(root, "specs/topic/spec.md", "# Topic\n\n## Gaps\n")
        result = run(root)
        assert result.returncode == 1, result.stdout
        assert "empty ## Gaps section" in result.stdout


def test_laws_numbering() -> None:
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        clean_fixture(root)
        write(root, "specs/topic/spec.md", "# Topic\n\n## Laws\n\n1. First.\n1. Duplicate.\n")
        result = run(root)
        assert result.returncode == 1, result.stdout
        assert "Laws numbering expected 2, found 1" in result.stdout


def test_non_english_and_code_cache_and_size_and_avoid() -> None:
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        clean_fixture(root)
        write(root, "specs/topic/product.md", "# Topic\n\n## Contract\n\nPrints 你好.\n")
        result = run(root)
        assert result.returncode == 1, result.stdout
        assert "write active prose in specs in English" in result.stdout
        write(
            root,
            "specs/topic/product.md",
            "# Topic\n\n## Contract\n\nSee `Card.tsx` with 16px corners for Standing Work.\n",
        )
        result = run(root)
        assert result.returncode == 0, result.stdout
        assert "source file path cached in spec" in result.stdout
        assert "pixel literal cached in spec" in result.stdout
        assert "avoided term 'standing work'" in result.stdout
        strict = run(root, "--strict")
        assert strict.returncode == 1, strict.stdout
        write(
            root,
            "specs/topic/product.md",
            "# Topic\n\n## Contract\n\n" + "".join(f"- Rule {i}.\n" for i in range(260)),
        )
        strict = run(root, "--strict")
        assert strict.returncode == 1, strict.stdout
        assert "file exceeds budget" in strict.stdout


def test_prose_wall_and_table_cell_and_link_url_word_count() -> None:
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        clean_fixture(root)
        write(
            root,
            "specs/topic/product.md",
            "# Topic\n\n## Wall\n\n"
            "First paragraph.\n\nSecond paragraph.\n\nThird paragraph.\n\nFourth paragraph.\n\n"
            "| Key | Rule |\n| --- | --- |\n"
            "| long | " + " ".join(["word"] * 38) + " |\n",
        )
        result = run(root, "--strict")
        assert result.returncode == 1, result.stdout
        assert "consecutive prose paragraphs" in result.stdout
        assert "table cell has 38 words" in result.stdout
        # Link URLs do not inflate word count: 32 raw words (with URL), 30 stripped words.
        write(
            root,
            "specs/topic/product.md",
            "# Topic\n\n## Clean\n\n"
            "- See [a long relative path](../topic/VISION.md#why) "
            + " ".join(["word"] * 25) + ".\n",
        )
        # VISION.md allows 40-word narrative sentences and consecutive prose paragraphs.
        write(
            root,
            "specs/topic/VISION.md",
            "# Vision\n\n## Why\n\nOne.\n\nTwo.\n\nThree.\n\n"
            + " ".join(["word"] * 35) + ".\n",
        )
        clean = run(root, "--strict")
        assert clean.returncode == 0, clean.stdout + clean.stderr
        # 31-word sentence fails in normative product.md.
        write(
            root,
            "specs/topic/product.md",
            "# Topic\n\n## TooLong\n\n- " + " ".join(["word"] * 31) + ".\n",
        )
        too_long = run(root, "--strict")
        assert too_long.returncode == 1, too_long.stdout
        assert "sentence has 31 words" in too_long.stdout
        # 41-word sentence fails even in narrative VISION.md, and indented wrapped bullets combine.
        write(
            root,
            "specs/topic/product.md",
            "# Topic\n\n## Wrapped\n\n- First sentence.\n  Second sentence.\n  Third sentence.\n",
        )
        write(
            root,
            "specs/topic/VISION.md",
            "# Vision\n\n## Why\n\n" + " ".join(["word"] * 41) + ".\n",
        )
        wrapped = run(root, "--strict")
        assert wrapped.returncode == 1, wrapped.stdout
        assert "bullet has 3 sentences" in wrapped.stdout
        assert "sentence has 41 words" in wrapped.stdout


def test_entry_files_are_governed() -> None:
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        clean_fixture(root)
        write(root, "README.md", "# Neha\n\nA crate MUST own one capability.\n")
        write(root, "SECURITY.md", "# Security\n\nA report MUST arrive privately.\n")
        result = run(root)
        assert result.returncode == 1, result.stdout
        assert "README.md:3: use lowercase must/may/should outside specs" in result.stdout
        assert "SECURITY.md:3: use lowercase must/may/should outside specs" in result.stdout


def test_only_filter() -> None:
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        clean_fixture(root)
        write(
            root,
            "specs/long/spec.md",
            "# Long\n\n## Contract\n\nOne rule. Two rule. Three rule. Four rule.\n",
        )
        selected = run(root, "--only", "specs/topic/spec.md")
        assert selected.returncode == 0, selected.stdout
        assert "presentation warning" not in selected.stdout
        filtered = run(root, "--only", "specs/long/spec.md")
        assert filtered.returncode == 0, filtered.stdout
        assert "presentation warning" in filtered.stdout


def test_only_normalizes_paths_and_rejects_empty_selection() -> None:
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        clean_fixture(root)
        write(root, "specs/topic/spec.md", "# Topic\n\nThe command must fail.\n")
        for selection in ("./specs/topic/spec.md", "specs/../specs/topic/spec.md"):
            result = run(root, "--strict", "--only", selection)
            assert result.returncode == 1, (selection, result.stdout, result.stderr)
            assert "uppercase" in result.stdout
        (root / "empty").mkdir()
        for selection in ("missing.md", "empty"):
            result = run(root, "--only", selection)
            assert result.returncode == 1, (selection, result.stdout, result.stderr)
            assert "matches --only" in result.stderr
        result = run(root, "--only", "specs")
        assert result.returncode == 1, (result.stdout, result.stderr)
        assert "uppercase" in result.stdout
        assert "checked" not in result.stdout


def test_fenced_and_inline_code_is_not_prose() -> None:
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        # A plain corpus: `tracked_markdown` falls back to the directory walk
        # because the fixture is not a Git repository.
        write(
            root,
            "specs/topic/spec.md",
            "# Topic\n\n  ```text\n# Phantom\nThe code must stay literal.\n  ```\n\n"
            "## Contract\n\nThe command MUST fail. Use ``the `must` token``.\n",
        )
        result = run(root, "--strict")
        assert result.returncode == 0, result.stdout + result.stderr
        write(root, "docs/page.md", "# Page\n\n[Phantom](../specs/topic/spec.md#phantom)\n")
        result = run(root)
        assert result.returncode == 1, result.stdout
        assert "missing anchor" in result.stdout
        write(root, "docs/page.md", "# Page\n\n[Contract](../specs/topic/spec.md#contract)\n")
        result = run(root)
        assert result.returncode == 0, result.stdout + result.stderr
        (root / "docs/page.md").unlink()
        write(
            root,
            "specs/topic/spec.md",
            "# Topic\n\nUse ``the `must` token``. The command must fail.\n",
        )
        result = run(root)
        assert result.returncode == 1, result.stdout
        assert "uppercase" in result.stdout
        write(
            root,
            "specs/topic/spec.md",
            "# Topic\n\nUse ``the `must` token``. The command MUST fail.\n",
        )
        write(
            root,
            "docs/page.md",
            "# Page\n\nUse ``MUST`` and `[missing](nope.md)`. The command must fail.\n",
        )
        result = run(root)
        assert result.returncode == 0, result.stdout + result.stderr
        write(
            root,
            "docs/page.md",
            "# Page\n\nUse ``MUST``. The command MUST fail.\n",
        )
        result = run(root)
        assert result.returncode == 1, result.stdout
        assert "lowercase" in result.stdout


def test_tracked_corpus_excludes_untracked_files() -> None:
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        clean_fixture(root)
        subprocess.run(["git", "init", "--quiet", str(root)], check=True)
        subprocess.run(["git", "add", "."], cwd=root, check=True)
        write(root, "specs/scratch.md", "# Scratch\n\nOne rule. Two rule. Three rule. Four rule.\n")
        result = run(root, "--strict")
        assert result.returncode == 0, result.stdout + result.stderr
        assert "scratch.md" not in result.stdout
        subprocess.run(["git", "add", "specs/scratch.md"], cwd=root, check=True)
        result = run(root, "--strict")
        assert result.returncode == 1, result.stdout
        assert "presentation warning" in result.stdout
        (root / "specs/scratch.md").unlink()
        result = run(root, "--strict")
        assert result.returncode == 0, result.stdout + result.stderr


def test_anti_code_cache_rules_and_strict_terms() -> None:
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        clean_fixture(root)
        write(
            root,
            "specs/client/design-system.md",
            "# Design system\n\n## Floors\n\n- Controls stay at `40px`.\n",
        )
        write(
            root,
            "specs/identity.md",
            "# Identity\n\n## Routes\n\n"
            "- Sign in uses `/api/{id}` on `PROTOCOL_VERSION = 30` (channel v15+), "
            "`AccessFrame::full_access`, and `~/.codex/auth.json`.\n",
        )
        strict = run(root, "--strict", "--all")
        assert strict.returncode == 1, strict.stdout
        assert "pixel literal cached in spec" in strict.stdout
        assert "HTTP /api/ route cached in spec" in strict.stdout
        assert "hardcoded protocol/channel/schema version number cached in spec" in strict.stdout
        assert "Rust type/field symbol cached in spec" in strict.stdout
        assert "host dotfile path cached in spec" in strict.stdout

        # Non-version numeric ranges and external https:// URLs must not false-positive.
        (root / "specs/client/design-system.md").unlink()
        write(
            root,
            "specs/identity.md",
            "# Identity\n\n## Limits\n\n"
            "- Ports stay within `1024..=65535`; see https://example.com/api/docs.\n",
        )
        ok_non_cache = run(root, "--strict", "--all")
        assert ok_non_cache.returncode == 0, ok_non_cache.stdout + ok_non_cache.stderr

        # Standalone version literals (v15+, version 14, CHANNEL_VERSION = 15) must each match.
        for snippet in (
            "- Bridges require `v15+`.\n",
            "- Clients negotiate version 14.\n",
            "- Bridges advertise `CHANNEL_VERSION = 15`.\n",
        ):
            write(root, "specs/identity.md", f"# Identity\n\n## Wire\n\n{snippet}")
            ver_strict = run(root, "--strict", "--all")
            assert ver_strict.returncode == 1, f"{snippet}: {ver_strict.stdout}"
            assert "hardcoded protocol/channel/schema version number cached in spec" in ver_strict.stdout

        # Avoided terms fail under --strict even when presentation is clean.
        write(
            root,
            "specs/identity.md",
            "# Identity\n\n## Scope\n\n- The deployment root owns accounts.\n",
        )
        term_strict = run(root, "--strict", "--all")
        assert term_strict.returncode == 1, term_strict.stdout
        assert "avoided term 'deployment root'" in term_strict.stdout

        # Tighter topic budget (120 lines / 7,500 bytes) rejects bloated topic specs.
        write(
            root,
            "specs/identity.md",
            "# Identity\n\n## Principles\n\n" + "\n".join(f"- Rule {i}." for i in range(125)) + "\n",
        )
        budget_strict = run(root, "--strict", "--all")
        assert budget_strict.returncode == 1, budget_strict.stdout
        assert "file exceeds budget" in budget_strict.stdout

        # Exempt L0/governance files allow up to 200 lines / 12,000 bytes, and fail above that.
        write(root, "specs/identity.md", "# Identity\n\n## Principles\n\n- Clean.\n")
        write(
            root,
            "specs/USER-STORIES.md",
            "# Stories\n\n## List\n\n" + "\n".join(f"- Story {i}." for i in range(145)) + "\n",
        )
        exempt_ok = run(root, "--strict", "--all")
        assert exempt_ok.returncode == 0, exempt_ok.stdout + exempt_ok.stderr
        write(
            root,
            "specs/USER-STORIES.md",
            "# Stories\n\n## List\n\n" + "\n".join(f"- Story {i}." for i in range(205)) + "\n",
        )
        exempt_fail = run(root, "--strict", "--all")
        assert exempt_fail.returncode == 1, exempt_fail.stdout
        assert "file exceeds budget" in exempt_fail.stdout


def test_product_doc_hygiene() -> None:
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        clean_fixture(root)
        write(
            root,
            "README.md",
            "# Neha\n\n"
            "```bash\ntarget/debug/neha serve\n```\n\n"
            "Available in this version with `SCHEMA_VERSION = 64`.\n",
        )
        write(
            root,
            "docs/guide.md",
            "# Guide\n\n"
            "Run `target/debug/neha serve` for the first public preview.\n\n"
            "This build writes Space schema 58 and protocol version 43 over channel v27.\n\n"
            "It updates `proj_runs` and `space_entities` and uses 中文 in prose, while `同意` in code is allowed.\n",
        )
        strict = run(root, "--strict", "--all")
        assert strict.returncode == 1, strict.stdout
        assert "README.md:4: developer build path 'target/debug/neha'" in strict.stdout
        assert "README.md:7: transient or release-delta phrasing" in strict.stdout
        assert "README.md:7: internal schema/protocol/channel version" in strict.stdout
        assert "docs/guide.md:3: developer build path 'target/debug/neha'" in strict.stdout
        assert "docs/guide.md:3: transient or release-delta phrasing" in strict.stdout
        assert "docs/guide.md:5: internal schema/protocol/channel version" in strict.stdout
        assert "docs/guide.md:7: internal storage table/column" in strict.stdout
        assert "write active prose in product docs in English" in strict.stdout

        write(
            root,
            "README.md",
            "# Neha\n\n"
            "Run `neha serve`. Page versions 1 through 3 remain readable.\n",
        )
        write(
            root,
            "docs/guide.md",
            "# Guide\n\n"
            "Run `neha serve` on PostgreSQL 17 with TLS 1.3. Reply with `同意` in WeChat.\n\n"
            "The literal flag message ``in this build`` is code, and fenced output stays literal:\n\n"
            "```text\n你好\n```\n",
        )
        write(
            root,
            "docs/AGENTS.md",
            "# Product documentation rules\n\n"
            "Do not use `target/debug/neha` or `in this build` in guides.\n",
        )
        clean = run(root, "--strict", "--all")
        assert clean.returncode == 0, clean.stdout + clean.stderr


def test_localized_zh_cn_product_docs() -> None:
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        clean_fixture(root)
        write(
            root,
            "README.md",
            "# Neha\n\n**简体中文** · [English](README.en.md)\n\n"
            "## 快速开始\n\n运行 `neha serve`，见 [安装指南](docs/zh-CN/install.md#开始安装)。\n",
        )
        write(
            root,
            "README.en.md",
            "# Neha\n\n[简体中文](README.md) · **English**\n\n"
            "Run `neha serve`.\n",
        )
        write(
            root,
            "docs/install.md",
            "# Install\n\n[English](install.md) | [简体中文](zh-CN/install.md)\n\nRun `neha serve`.\n",
        )
        write(
            root,
            "docs/zh-CN/install.md",
            "# 安装指南\n\n[English](../install.md) | [简体中文](install.md)\n\n## 开始安装\n\n运行 `neha serve`。\n",
        )
        ok = run(root, "--strict", "--all")
        assert ok.returncode == 0, ok.stdout + ok.stderr

        # Localized docs still fail on dev paths, internal versions, and orphan files.
        write(
            root,
            "docs/zh-CN/install.md",
            "# 安装指南\n\n运行 `target/debug/neha serve`（schema 58）。\n",
        )
        write(
            root,
            "docs/zh-CN/orphan.md",
            "# 孤儿文档\n\n没有英文源文件。\n",
        )
        bad = run(root, "--strict", "--all")
        assert bad.returncode == 1, bad.stdout
        assert "docs/zh-CN/install.md:3: developer build path 'target/debug/neha'" in bad.stdout
        assert "docs/zh-CN/install.md:3: internal schema/protocol/channel version" in bad.stdout
        assert "docs/zh-CN/orphan.md:1: localized doc has no matching English source: docs/orphan.md" in bad.stdout

        # Extra CJK prose alongside a valid switcher in an English doc, and switchers in specs/, still fail.
        write(
            root,
            "README.en.md",
            "# Neha\n\n[简体中文](README.md) · **English**\n\nExtra 中文 prose.\n",
        )
        write(
            root,
            "docs/install.md",
            "# Install\n\n[English](install.md) | [简体中文](zh-CN/install.md)\n\nExtra 中文 prose.\n",
        )
        write(
            root,
            "specs/topic/spec.md",
            "# Topic\n\n[简体中文](../../README.md)\n",
        )
        leak = run(root, "--strict", "--all")
        assert leak.returncode == 1, leak.stdout
        assert "README.en.md:5: write active prose in product docs in English" in leak.stdout
        assert "README.en.md:3:" not in leak.stdout
        assert "docs/install.md:5: write active prose in product docs in English" in leak.stdout
        assert "specs/topic/spec.md:3: write active prose in specs in English" in leak.stdout


def test_llms_txt_links_and_product_doc_hygiene() -> None:
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        clean_fixture(root)
        write(root, "docs/install.md", "# Install\n\n## Docker Compose\n\nRun Docker.\n")
        write(
            root,
            "llms.txt",
            "# Neha\n\n> Summary.\n\n## Guides\n\n"
            "- [Install](docs/install.md#docker-compose): Good link.\n"
            "- [Missing](docs/missing.md): Broken link.\n",
        )
        bad = run(root, "--strict", "--all")
        assert bad.returncode == 1, bad.stdout
        assert "llms.txt:8: missing link target docs/missing.md" in bad.stdout

        write(
            root,
            "llms.txt",
            "# Neha\n\n> Summary.\n\n## Guides\n\n"
            "- [Install](docs/install.md#docker-compose): Good link.\n",
        )
        ok = run(root, "--strict", "--all")
        assert ok.returncode == 0, ok.stdout + ok.stderr


def test_docs_avoid_terms_enforced() -> None:
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        clean_fixture(root)
        write(root, "docs/guide.md", "# Guide\n\nRun Hosted Computers in worker containers.\n")
        write(root, "README.en.md", "# Neha\n\nUse Deployment credits for hosted Models.\n")
        write(
            root,
            "llms.txt",
            "# Neha\n\n> Summary.\n\n- Run each Bot in a worker container.\n",
        )
        write(
            root,
            "README.md",
            "# Neha\n\n支持屏幕接管、子代理、子智能体、运维管理员、独立工作空间、工具与权限、"
            "自动任务、自动化任务、推理等级、思考强度、账户、凭据、群聊、部署额度、"
            "定时任务、运维人员、托管额度与审批例外。\n",
        )
        write(root, "docs/install.md", "# Install\n\nRun `neha serve`.\n")
        write(
            root,
            "docs/zh-CN/install.md",
            "# 安装指南\n\n未翻译的 worker containers 与子代理。\n",
        )
        bad = run(root, "--strict", "--all")
        assert bad.returncode == 1, bad.stdout
        assert "docs/guide.md:3: avoided term 'worker container' (use Worker)" in bad.stdout
        assert "README.en.md:3: avoided term 'deployment credit' (use Credit)" in bad.stdout
        assert "llms.txt:5: avoided term 'worker container' (use Worker)" in bad.stdout
        assert "README.md:3: avoided term '屏幕接管' (use 控制屏幕)" in bad.stdout
        assert "README.md:3: avoided term '子代理' (use 后台处理)" in bad.stdout
        assert "README.md:3: avoided term '子智能体' (use 后台处理)" in bad.stdout
        assert "README.md:3: avoided term '运维管理员' (use 部署管理员)" in bad.stdout
        assert "README.md:3: avoided term '独立工作空间' (use 独立看板)" in bad.stdout
        assert "README.md:3: avoided term '工具与权限' (use 工具与审批 / 工具与凭证)" in bad.stdout
        assert "README.md:3: avoided term '自动任务' (use 自动化)" in bad.stdout
        assert "README.md:3: avoided term '推理等级' (use 思考等级)" in bad.stdout
        assert "README.md:3: avoided term '思考强度' (use 思考等级)" in bad.stdout
        assert "README.md:3: avoided term '账户' (use 账号)" in bad.stdout
        assert "README.md:3: avoided term '凭据' (use 凭证)" in bad.stdout
        assert "README.md:3: avoided term '群聊' (use 群组)" in bad.stdout
        assert "README.md:3: avoided term '部署额度' (use 账号积分)" in bad.stdout
        assert "README.md:3: avoided term '自动化任务' (use 自动化)" in bad.stdout
        assert "README.md:3: avoided term '定时任务' (use 自动化 / 日程)" in bad.stdout
        assert "README.md:3: avoided term '运维人员' (use 部署管理员)" in bad.stdout
        assert "README.md:3: avoided term '托管额度' (use 托管积分)" in bad.stdout
        assert "README.md:3: avoided term '审批例外' (use 自定义偏好)" in bad.stdout
        assert "docs/zh-CN/install.md:3: avoided term '子代理' (use 后台处理)" in bad.stdout
        assert "docs/zh-CN/install.md:3: avoided term 'worker container'" not in bad.stdout

        write(
            root,
            "docs/channels.md",
            "# Channels\n\nA Bot replies in a private chat.\n",
        )
        bad_channels = run(root, "--strict", "--all")
        assert bad_channels.returncode == 1, bad_channels.stdout
        assert "docs/channels.md:3: avoided term 'private chat' (use Chat)" in bad_channels.stdout

        write(
            root,
            "docs/channels.md",
            "# Channels\n\nTap Start in a Telegram 1:1 private chat.\n",
        )
        write(
            root,
            "docs/guide.md",
            "# Guide\n\nRun each Hosted Computer in a Worker and check the Tailscale admin console.\n",
        )
        write(root, "README.en.md", "# Neha\n\nUse Account Credits for hosted Models.\n")
        write(root, "llms.txt", "# Neha\n\n> Summary.\n\n- Run each Bot in a Worker.\n")
        write(
            root,
            "README.md",
            "# Neha\n\n支持屏幕控制、后台处理、部署管理员、独立看板、工具与审批、自动化、"
            "思考等级、账号、凭证、群组与账号积分。\n",
        )
        write(
            root,
            "docs/zh-CN/install.md",
            "# 安装指南\n\n在 Bot 或其后台处理工作期间。\n",
        )
        ok = run(root, "--strict", "--all")
        assert ok.returncode == 0, ok.stdout + ok.stderr


def main() -> int:
    tests = (
        test_clean,
        test_broken_link,
        test_missing_anchor,
        test_lowercase_modal_in_specs,
        test_uppercase_modal_in_specs,
        test_uppercase_modal_in_docs,
        test_heading_structure,
        test_presentation_warning,
        test_transient_warning_scans_context_and_skips_gaps,
        test_gaps_hygiene,
        test_laws_numbering,
        test_non_english_and_code_cache_and_size_and_avoid,
        test_prose_wall_and_table_cell_and_link_url_word_count,
        test_entry_files_are_governed,
        test_only_filter,
        test_only_normalizes_paths_and_rejects_empty_selection,
        test_fenced_and_inline_code_is_not_prose,
        test_tracked_corpus_excludes_untracked_files,
        test_anti_code_cache_rules_and_strict_terms,
        test_product_doc_hygiene,
        test_localized_zh_cn_product_docs,
        test_llms_txt_links_and_product_doc_hygiene,
        test_docs_avoid_terms_enforced,
    )
    for test in tests:
        test()
    print(f"ok: {len(tests)} cases")
    return 0


if __name__ == "__main__":
    sys.exit(main())
