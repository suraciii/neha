#!/usr/bin/env python3
"""Check durable documentation links, structure, spec presentation, and product-doc hygiene.

Errors reject broken links or anchors, malformed headings (including missing
blank lines), modal case (specs uppercase, other durable docs lowercase),
non-monotonic `## Laws` numbering, non-bullet `## Gaps` entries, and non-English
prose in `specs/`, English `docs/`, and `README.en.md` (`README.md` is Simplified
Chinese). Presentation warnings report violations of the length, file-budget,
and code-cache limits in `specs/AGENTS.md` as well as developer paths, internal
version numbers, internal storage tables, and transient release-delta phrasing in
`README.md`, `README.en.md`, and `docs/` (`docs/AGENTS.md`); term warnings
enforce retired English `_Avoid_` aliases in `docs/` (excluding `docs/zh-CN/`),
`README.en.md`, and `llms.txt`, and retired Chinese terms in `README.md` and
`docs/zh-CN/`. `--strict` turns both presentation and term warnings into errors.
Transient warnings report release-relative language in `specs/` and
`CONTEXT.md`; single-line bullets under `## Gaps` are exempt.
"""

from __future__ import annotations

import argparse
import collections
import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent

UPPER_MODAL = re.compile(r"\b(?:MUST NOT|MUST|MAY|SHOULD NOT|SHOULD|REQUIRED)\b")
LOWER_MODAL = re.compile(r"\b(?:must not|must|may|should not|should)\b")
LINK = re.compile(r"\[[^\]]*\]\(([^)\s]+)\)")
HEADING = re.compile(r"^(#{1,6})\s+(.*?)\s*$")
FENCE_RUN = re.compile(r"^(`{3,}|~{3,})")
CJK = re.compile(r"[\u4e00-\u9fff]")
SOURCE_FILE = re.compile(r"\b[A-Za-z0-9_-]+\.(?:tsx|ts|jsx|rs|java)\b")
PIXEL_LITERAL = re.compile(r"\b\d+(?:\.\d+)?px\b")
API_ROUTE_LITERAL = re.compile(r"(?<![A-Za-z0-9._:-])/api/[a-z0-9_{}/*:-]+", re.IGNORECASE)
VERSION_NUMBER_LITERAL = re.compile(
    r"\b(?:(?:schema|protocol|channel)\s+(?:version\s+|v)?\d+(?:\+(?!\w)|\b)"
    r"|v\d+\+(?!\w)"
    r"|version\s+\d+\b"
    r"|(?:SCHEMA_VERSION|PROTOCOL_VERSION|MIN_PROTOCOL_VERSION|CHANNEL_VERSION)\s*=\s*\d+\b"
    r"|(?:protocol|window|version)\s+\d+\.\.=\d+\b)",
    re.IGNORECASE,
)
RUST_PATH_LITERAL = re.compile(r"\b[A-Z][A-Za-z0-9_]*::[A-Za-z_][A-Za-z0-9_]*\b")
DOTFILE_PATH_LITERAL = re.compile(r"~/\.[A-Za-z0-9_./-]+")
NUMBERED_ITEM = re.compile(r"^(\d+)\.\s+")

PRODUCT_DEV_PATH = re.compile(r"\btarget/debug/neha\b")
PRODUCT_INTERNAL_VERSION = re.compile(
    r"\b(?:"
    r"schema\s+(?:version\s+|v)?\d+(?:/\d+)?"
    r"|protocol\s+(?:version\s+|v)?\d+"
    r"|channel\s+(?:version\s+|v)\d+"
    r"|(?:protocol|schema|channel|serves|accepts|supports)\s+versions?\s+\d+\s+through\s+\d+"
    r"|(?:SCHEMA_VERSION|PROTOCOL_VERSION|MIN_PROTOCOL_VERSION|CHANNEL_VERSION)\s*=\s*\d+"
    r"|min_reader_version|hot_state_manifest_version|neha_schema|host_schema"
    r")\b",
    re.IGNORECASE,
)
PRODUCT_TRANSIENT = re.compile(
    r"\b(?:"
    r"in this build|changed in this build|this build has no"
    r"|in this version|this version has no|in this release"
    r"|before this change|created before readable folder names|saved before this change"
    r"|first public preview|first preview"
    r"|until the first Stable|until one is published"
    r"|P\d+\s+(?:deployment|production|release|milestone)"
    r"|No General section exists"
    r"|Old flat data"
    r")\b",
    re.IGNORECASE,
)
PRODUCT_INTERNAL_SQL = re.compile(
    r"\b(?:space_next_wakeups|proj_[a-z0-9_]+|library_pins|page_public_links"
    r"|computer_workspace_archives|space_entities|space_snapshots|digest_watermarks"
    r"|meta\.floor_seq)\b"
)

PARAGRAPH_SENTENCES = 3
PARAGRAPH_WORDS = 60
BULLET_SENTENCES = 2
BULLET_WORDS = 60
SENTENCE_WORDS = 30
NARRATIVE_SENTENCE_WORDS = 40
TABLE_CELL_WORDS = 35
MAX_CONSECUTIVE_PROSE = 3
MAX_SPEC_LINES = 120
MAX_SPEC_BYTES = 7_500
MAX_EXEMPT_LINES = 200
MAX_EXEMPT_BYTES = 12_000
PROSE_EXEMPT_NAMES = {"AGENTS.md", "VISION.md", "USER-STORIES.md"}

GOVERNED_ROOTS = {"specs", "docs", "eng"}
GOVERNED_FILES = {
    "AGENTS.md", "CONTEXT.md", "CODING_STANDARDS.md",
    "CONTRIBUTING.md", "README.md", "README.en.md", "SECURITY.md", "llms.txt",
}
LOCALE_SWITCH_LINK = re.compile(
    r"\[简体中文\]\((?:\./)?(?:\.\./)*(?:README\.md|docs/zh-CN/[^)\s]+|zh-CN/[^)\s]+)\)"
)

TRANSIENT = (
    ("date", re.compile(r"\b20\d{2}-\d{2}-\d{2}\b")),
    ("count", re.compile(r"\b\d{2,4}\s+(?:sites|call sites|lines|occurrences)\b")),
    ("release", re.compile(
        r"\b(?:in this release|this milestone|first release)\b", re.IGNORECASE,
    )),
    ("milestone", re.compile(r"\bM\d+\b")),
    ("state", re.compile(
        r"\b(?:currently|for now|as of|right now|temporarily|"
        r"not yet implemented|to be implemented|future work|WIP|TBD|TODO)\b",
        re.IGNORECASE,
    )),
)

# Unambiguous deprecated aliases from CONTEXT.md `_Avoid_:` lines.
AVOID_TERMS = (
    ("standing work", "Automation"),
    ("private chat", "Chat"),
    ("remote space", "Hosted Space"),
    ("cloud space", "Hosted Space"),
    ("built-in space", "Local Space"),
    ("desktop space", "Local Space"),
    ("worker container", "Worker"),
    ("hosted computer worker", "Worker"),
    ("takeover request", "Control request"),
    ("regular user", "Member"),
    ("non-admin", "Member"),
    ("system administrator", "Operator"),
    ("sysadmin", "Operator"),
    ("quota invitation", "Account invitation"),
    ("member invite", "Space invitation"),
    ("join link", "Space invitation"),
    ("built-in computer", "Default Computer"),
    ("helper bot", "Subagent or Bot"),
    ("child bot", "Subagent"),
    ("main chat", "Chat"),
    ("space mute", "Mute"),
    ("global mute", "Mute"),
    ("deployment root", "Control Plane"),
    ("admin console", "Console or Deployment administration"),
    ("host pages", "Console"),
    ("space client", "Space view or Client"),
    ("board outputs", "Library"),
    ("background session", "Background process"),
    ("space computer", "Hosted Computer or Default Computer"),
    ("personal computer", "Local Computer"),
    ("computer-local", "Computer MCP"),
    ("exception rule", "Approval exception"),
    ("tool permission", "Approval rule"),
    ("deployment credit", "Credit"),
)
AVOID_PATTERNS = tuple(
    (
        alias,
        preferred,
        re.compile(r"(?<![A-Za-z0-9-])" + re.escape(alias) + r"\b", re.IGNORECASE),
    )
    for alias, preferred in AVOID_TERMS
)
DOCS_AVOID_PATTERNS = tuple(
    (
        alias,
        preferred,
        re.compile(r"(?<![A-Za-z0-9-])" + re.escape(alias) + r"s?\b", re.IGNORECASE),
    )
    for alias, preferred in AVOID_TERMS
)
# Retired Simplified Chinese product-doc terms, scanned separately from English
# aliases so localized docs are never checked as English prose and vice versa.
ZH_AVOID_TERMS = (
    ("屏幕接管", "控制屏幕"),
    ("子代理", "后台处理"),
    ("子智能体", "后台处理"),
    ("运维管理员", "部署管理员"),
    ("独立工作空间", "独立看板"),
    ("工具与权限", "工具与审批 / 工具与凭证"),
    ("自动任务", "自动化"),
    ("推理等级", "思考等级"),
    ("思考强度", "思考等级"),
    ("账户", "账号"),
    ("凭据", "凭证"),
    ("群聊", "群组"),
    ("部署额度", "账号积分"),
    ("自动化任务", "自动化"),
    ("定时任务", "自动化 / 日程"),
    ("运维人员", "部署管理员"),
    ("托管额度", "托管积分"),
    ("审批例外", "自定义偏好"),
)
ZH_AVOID_PATTERNS = tuple(
    (alias, preferred, re.compile(re.escape(alias)))
    for alias, preferred in ZH_AVOID_TERMS
)


def strip_inline_code(line: str) -> str:
    """Return the non-code prose segments of a Markdown line."""
    out: list[str] = []
    index = 0
    length = len(line)
    while index < length:
        if line[index] != "`":
            next_tick = line.find("`", index)
            if next_tick == -1:
                out.append(line[index:])
                break
            out.append(line[index:next_tick])
            index = next_tick
            continue
        run_end = index
        while run_end < length and line[run_end] == "`":
            run_end += 1
        ticks = run_end - index
        search = run_end
        closed = -1
        while search < length:
            found = line.find("`", search)
            if found == -1:
                break
            end = found
            while end < length and line[end] == "`":
                end += 1
            if end - found == ticks:
                closed = end
                break
            search = end
        if closed != -1:
            out.append(" ")
            index = closed
        else:
            out.append(line[index:run_end])
            index = run_end
    return "".join(out)


def tracked_markdown(root: Path) -> list[Path]:
    try:
        output = subprocess.check_output(
            ["git", "ls-files", "-z", "--", "*.md", "llms.txt"],
            cwd=root,
            stderr=subprocess.DEVNULL,
        )
        return [
            root / name
            for name in output.decode().split("\0")
            if name and (root / name).exists()
        ]
    except (OSError, subprocess.CalledProcessError):
        files = sorted(root.rglob("*.md"))
        llms = root / "llms.txt"
        if llms.is_file():
            files.append(llms)
        return files


def is_markdown_doc(path: Path) -> bool:
    return path.suffix == ".md" or path.name == "llms.txt"


def governed(path: Path, root: Path) -> bool:
    relative = path.relative_to(root)
    return relative.parts[0] in GOVERNED_ROOTS or relative.name in GOVERNED_FILES


def update_fence(fence: str, line: str) -> tuple[str, bool]:
    """Track fenced code blocks (backticks or tildes of length >= 3).

    Returns (new_fence, is_fence_or_inside).
    """
    stripped = line.strip()
    run = FENCE_RUN.match(stripped)
    if not fence:
        if run:
            return run.group(1), True
        return "", False
    if (run and run.group(1)[0] == fence[0]
            and len(run.group(1)) >= len(fence) and len(stripped) == len(run.group(1))):
        return "", True
    return fence, True


def heading_slugs(path: Path) -> set[str]:
    seen: collections.Counter[str] = collections.Counter()
    slugs: set[str] = set()
    fence = ""
    for line in path.read_text(encoding="utf-8").splitlines():
        fence, skip = update_fence(fence, line)
        if skip:
            continue
        match = HEADING.match(line)
        if not match:
            continue
        text = re.sub(r"<[^>]+>", "", match.group(2))
        text = re.sub(r"!?\[([^\]]*)\]\([^)]*\)", r"\1", text)
        text = re.sub(r"[`*_]", "", text).strip().lower()
        text = re.sub(r"[^\w\u4e00-\u9fff\- ]", "", text)
        slug = text.replace(" ", "-")
        index = seen[slug]
        seen[slug] += 1
        slugs.add(slug if index == 0 else f"{slug}-{index}")
    return slugs


def check_links(root: Path, files: list[Path]) -> list[str]:
    cache: dict[Path, set[str]] = {}
    problems = []
    for path in files:
        if not is_markdown_doc(path):
            continue
        fence = ""
        for number, line in enumerate(path.read_text(encoding="utf-8").splitlines(), 1):
            fence, skip = update_fence(fence, line)
            if skip:
                continue
            for target in LINK.findall(strip_inline_code(line)):
                if target.startswith(("http://", "https://", "mailto:")):
                    continue
                path_part, _, anchor = target.partition("#")
                destination = path if not path_part else (path.parent / path_part).resolve()
                if not destination.exists():
                    problems.append(
                        f"{path.relative_to(root)}:{number}: missing link target {target}"
                    )
                    continue
                if anchor and is_markdown_doc(destination):
                    if destination not in cache:
                        cache[destination] = heading_slugs(destination)
                    if anchor not in cache[destination]:
                        problems.append(
                            f"{path.relative_to(root)}:{number}: missing anchor {target}"
                        )
    return problems


def check_headings(root: Path, files: list[Path]) -> list[str]:
    problems = []
    for path in files:
        if not governed(path, root) or not is_markdown_doc(path):
            continue
        headings = []
        fence = ""
        lines = path.read_text(encoding="utf-8").splitlines()
        for number, line in enumerate(lines, 1):
            fence, skip = update_fence(fence, line)
            if skip:
                continue
            match = HEADING.match(line)
            if match:
                if number > 1 and lines[number - 2].strip():
                    problems.append(
                        f"{path.relative_to(root)}:{number}: missing blank line before heading"
                    )
                headings.append((number, len(match.group(1)), match.group(2)))
        h1 = [heading for heading in headings if heading[1] == 1]
        if len(h1) != 1:
            problems.append(
                f"{path.relative_to(root)}: expected one level-1 heading, found {len(h1)}"
            )
        previous = 0
        for number, level, _ in headings:
            if previous and level > previous + 1:
                problems.append(
                    f"{path.relative_to(root)}:{number}: heading jumps from "
                    f"level {previous} to {level}"
                )
            previous = level
    return problems


def check_modals(root: Path, files: list[Path]) -> list[str]:
    problems = []
    for path in files:
        if not governed(path, root) or not is_markdown_doc(path):
            continue
        relative = path.relative_to(root)
        spec = relative.parts[0] == "specs"
        pattern = LOWER_MODAL if spec else UPPER_MODAL
        message = (
            "use uppercase MUST/MAY/SHOULD in specs"
            if spec
            else "use lowercase must/may/should outside specs"
        )
        fence = ""
        for number, line in enumerate(path.read_text(encoding="utf-8").splitlines(), 1):
            fence, skip = update_fence(fence, line)
            if skip:
                continue
            if pattern.search(strip_inline_code(line)):
                problems.append(f"{relative}:{number}: {message}")
    return problems


def check_laws(root: Path, files: list[Path]) -> list[str]:
    """Ensure numbered items under `## Laws` increment 1, 2, 3, ... cleanly."""
    problems = []
    for path in files:
        relative = path.relative_to(root)
        if not governed(path, root) or relative.parts[0] != "specs":
            continue
        fence = ""
        in_laws = False
        expected = 1
        for number, line in enumerate(path.read_text(encoding="utf-8").splitlines(), 1):
            fence, skip = update_fence(fence, line)
            if skip:
                continue
            heading = HEADING.match(line)
            if heading:
                level = len(heading.group(1))
                if level == 2 and heading.group(2).strip() == "Laws":
                    in_laws = True
                    expected = 1
                elif level <= 2:
                    in_laws = False
                continue
            if not in_laws:
                continue
            match = NUMBERED_ITEM.match(line)
            if match:
                found = int(match.group(1))
                if found != expected:
                    problems.append(
                        f"{relative}:{number}: Laws numbering expected {expected}, found {found}"
                    )
                expected = found + 1
    return problems


def check_gaps(root: Path, files: list[Path]) -> list[str]:
    """Require `## Gaps` sections in `specs/` to hold only single-line bullets."""
    problems = []
    for path in files:
        relative = path.relative_to(root)
        if not governed(path, root) or relative.parts[0] != "specs":
            continue
        fence = ""
        in_gaps = False
        gaps_line = 0
        bullet_count = 0
        for number, line in enumerate(path.read_text(encoding="utf-8").splitlines(), 1):
            stripped = line.strip()
            run = FENCE_RUN.match(stripped)
            if not fence:
                if run:
                    fence = run.group(1)
                    if in_gaps:
                        problems.append(
                            f"{relative}:{number}: ## Gaps must not contain code blocks"
                        )
                    continue
            else:
                if (run and run.group(1)[0] == fence[0]
                        and len(run.group(1)) >= len(fence) and len(stripped) == len(run.group(1))):
                    fence = ""
                continue
            heading = HEADING.match(line)
            if heading:
                level = len(heading.group(1))
                if in_gaps:
                    if level > 2:
                        problems.append(
                            f"{relative}:{number}: ## Gaps must not contain subheadings"
                        )
                        continue
                    if bullet_count == 0:
                        problems.append(
                            f"{relative}:{gaps_line}: empty ## Gaps section"
                        )
                    in_gaps = False
                if level == 2 and heading.group(2).strip() == "Gaps":
                    in_gaps = True
                    gaps_line = number
                    bullet_count = 0
                continue
            if not in_gaps or not stripped:
                continue
            if line.startswith("- ") and line[2:].strip():
                bullet_count += 1
            else:
                problems.append(
                    f"{relative}:{number}: ## Gaps allows only single-line `- ` bullets"
                )
        if in_gaps and bullet_count == 0:
            problems.append(f"{relative}:{gaps_line}: empty ## Gaps section")
    return problems


def is_localized_product_doc(relative: Path) -> bool:
    return relative == Path("README.md") or (
        len(relative.parts) >= 2 and relative.parts[0] == "docs" and relative.parts[1] == "zh-CN"
    )


def is_product_doc(relative: Path) -> bool:
    return relative.parts[0] == "docs" or relative in {
        Path("README.md"),
        Path("README.en.md"),
        Path("llms.txt"),
    }


def is_english_product_doc(relative: Path) -> bool:
    """Product docs scanned for retired English aliases; localized copies stay out."""
    return (
        is_product_doc(relative)
        and not is_localized_product_doc(relative)
        and relative != Path("docs/AGENTS.md")
    )


def check_non_english(root: Path, files: list[Path]) -> list[str]:
    """Reject non-English (CJK) prose outside code spans in English `specs/`, `docs/`, and `README.en.md`."""
    problems = []
    for path in files:
        relative = path.relative_to(root)
        if not governed(path, root) or is_localized_product_doc(relative) or (
            relative.parts[0] != "specs" and not is_product_doc(relative)
        ):
            continue
        fence = ""
        for number, line in enumerate(path.read_text(encoding="utf-8").splitlines(), 1):
            fence, skip = update_fence(fence, line)
            if skip:
                continue
            prose = strip_inline_code(line)
            if is_product_doc(relative):
                prose = LOCALE_SWITCH_LINK.sub(" ", prose)
            if CJK.search(prose):
                scope = "specs" if relative.parts[0] == "specs" else "product docs"
                problems.append(
                    f"{relative}:{number}: write active prose in {scope} in English"
                )
    return problems


def check_product_docs(root: Path, files: list[Path]) -> list[tuple[str, int, str]]:
    """Reject developer paths, internal version numbers, transient deltas, and orphan translations in product docs."""
    problems = []
    for path in files:
        relative = path.relative_to(root)
        if not governed(path, root) or not is_product_doc(relative) or relative == Path("docs/AGENTS.md"):
            continue
        if len(relative.parts) >= 3 and relative.parts[0] == "docs" and relative.parts[1] == "zh-CN":
            english_source = root / "docs" / Path(*relative.parts[2:])
            if not english_source.exists():
                problems.append((
                    str(relative), 1,
                    f"localized doc has no matching English source: docs/{Path(*relative.parts[2:]).as_posix()}",
                ))
        fence = ""
        for number, line in enumerate(path.read_text(encoding="utf-8").splitlines(), 1):
            if PRODUCT_DEV_PATH.search(line):
                problems.append((
                    str(relative), number,
                    "developer build path 'target/debug/neha' in product doc (use 'neha')",
                ))
            fence, skip = update_fence(fence, line)
            if skip:
                continue
            match = PRODUCT_INTERNAL_VERSION.search(line)
            if match:
                problems.append((
                    str(relative), number,
                    f"internal schema/protocol/channel version in product doc: {match.group(0)}",
                ))
            match = PRODUCT_INTERNAL_SQL.search(line)
            if match:
                problems.append((
                    str(relative), number,
                    f"internal storage table/column in product doc: {match.group(0)}",
                ))
            match = PRODUCT_TRANSIENT.search(strip_inline_code(line))
            if match:
                problems.append((
                    str(relative), number,
                    f"transient or release-delta phrasing in product doc: {match.group(0)}",
                ))
    return problems


def blocks(path: Path):
    """Yield (kind, start_line, text) for prose paragraphs and bullet items."""
    current: list[str] = []
    kind = None
    start = 0
    fence = ""

    def flush():
        nonlocal current, kind, start
        if current:
            yield kind, start, " ".join(current)
        current = []
        kind = None
        start = 0

    lines = path.read_text(encoding="utf-8").splitlines()
    for number, line in enumerate(lines, 1):
        stripped = line.strip()
        fence, skip = update_fence(fence, line)
        if skip:
            yield from flush()
            continue
        if (not stripped
                or stripped.startswith(("#", "|", ">", "!["))
                or re.match(r"^(?:\*{3,}|-{3,}|_{3,})$", stripped)):
            yield from flush()
            continue
        item = re.match(r"^(?:[-*]|\d+\.)\s+(.*)$", stripped)
        if item:
            yield from flush()
            kind = "bullet"
            start = number
            current = [item.group(1)]
            continue
        if line.startswith(("  ", "\t")) and current:
            current.append(stripped)
            continue
        if current and kind == "bullet":
            yield from flush()
        if not current:
            kind = "paragraph"
            start = number
        current.append(stripped)
    yield from flush()


def words(text: str) -> int:
    text = re.sub(r"\[([^\]]+)\]\([^)]*\)", r"\1", text)
    return len(re.findall(r"[A-Za-z0-9_`'’./-]+", text)) + len(
        re.findall(r"[\u4e00-\u9fff]", text)
    )


def sentences(text: str) -> list[str]:
    for abbreviation in ("e.g.", "i.e.", "vs.", "etc."):
        text = text.replace(abbreviation, abbreviation.replace(".", ""))
    return [part.strip() for part in re.split(r"(?<=[.!?])\s+", text) if part.strip()]


def check_presentation(root: Path, files: list[Path]) -> list[tuple[str, int, str]]:
    problems = []
    for path in files:
        relative = path.relative_to(root)
        if not governed(path, root) or relative.parts[0] != "specs":
            continue
        raw = path.read_bytes()
        text_lines = raw.decode("utf-8").splitlines()
        line_limit = MAX_EXEMPT_LINES if relative.name in PROSE_EXEMPT_NAMES else MAX_SPEC_LINES
        byte_limit = MAX_EXEMPT_BYTES if relative.name in PROSE_EXEMPT_NAMES else MAX_SPEC_BYTES
        if len(text_lines) > line_limit or len(raw) > byte_limit:
            problems.append((
                str(relative), 1,
                f"file exceeds budget ({len(text_lines)} lines / {len(raw)} bytes; "
                f"limit {line_limit} lines / {byte_limit} bytes)",
            ))
        for kind, line, text in blocks(path):
            count = words(text)
            parts = sentences(text)
            sentence_count = len(parts)
            if kind == "paragraph":
                if sentence_count > PARAGRAPH_SENTENCES or count > PARAGRAPH_WORDS:
                    problems.append((
                        str(relative), line,
                        f"paragraph has {sentence_count} sentences / {count} words",
                    ))
            elif sentence_count > BULLET_SENTENCES or count > BULLET_WORDS:
                problems.append((
                    str(relative), line,
                    f"bullet has {sentence_count} sentences / {count} words",
                ))
            sentence_limit = (
                NARRATIVE_SENTENCE_WORDS
                if relative.name in PROSE_EXEMPT_NAMES
                else SENTENCE_WORDS
            )
            for sentence in parts:
                if words(sentence) > sentence_limit:
                    problems.append((
                        str(relative), line,
                        f"sentence has {words(sentence)} words",
                    ))
        if relative.name not in PROSE_EXEMPT_NAMES:
            fence = ""
            consecutive_prose = 0
            in_prose = False
            for number, line in enumerate(text_lines, 1):
                fence, skip = update_fence(fence, line)
                if skip:
                    consecutive_prose = 0
                    in_prose = False
                    continue
                stripped = line.strip()
                if not stripped:
                    in_prose = False
                    continue
                if stripped.startswith("|"):
                    consecutive_prose = 0
                    in_prose = False
                    if set(stripped.replace("|", "").replace("-", "").replace(":", "").strip()):
                        for cell in [c.strip() for c in stripped.strip("|").split("|")]:
                            cell_words = words(cell)
                            if cell_words > TABLE_CELL_WORDS:
                                problems.append((
                                    str(relative), number,
                                    f"table cell has {cell_words} words",
                                ))
                    continue
                if (stripped.startswith(("#", ">", "!["))
                        or re.match(r"^(?:[-*]|\d+\.)\s+", stripped)
                        or re.match(r"^(?:\*{3,}|-{3,}|_{3,})$", stripped)):
                    consecutive_prose = 0
                    in_prose = False
                    continue
                if not in_prose:
                    in_prose = True
                    consecutive_prose += 1
                    if consecutive_prose == MAX_CONSECUTIVE_PROSE + 1:
                        problems.append((
                            str(relative), number,
                            f"more than {MAX_CONSECUTIVE_PROSE} consecutive prose paragraphs",
                        ))
        if relative.name != "AGENTS.md":
            fence = ""
            for number, line in enumerate(text_lines, 1):
                fence, skip = update_fence(fence, line)
                if skip:
                    continue
                if SOURCE_FILE.search(line):
                    problems.append((
                        str(relative), number,
                        "source file path cached in spec",
                    ))
                if PIXEL_LITERAL.search(line):
                    problems.append((
                        str(relative), number,
                        "pixel literal cached in spec (use tokens.css and semantic role names)",
                    ))
                if API_ROUTE_LITERAL.search(line):
                    problems.append((
                        str(relative), number,
                        "HTTP /api/ route cached in spec (routes live in code)",
                    ))
                if relative.name not in PROSE_EXEMPT_NAMES and VERSION_NUMBER_LITERAL.search(line):
                    problems.append((
                        str(relative), number,
                        "hardcoded protocol/channel/schema version number cached in spec",
                    ))
                if relative.name not in PROSE_EXEMPT_NAMES and RUST_PATH_LITERAL.search(line):
                    problems.append((
                        str(relative), number,
                        "Rust type/field symbol cached in spec (keep code symbols in source)",
                    ))
                if relative.name not in PROSE_EXEMPT_NAMES and DOTFILE_PATH_LITERAL.search(line):
                    problems.append((
                        str(relative), number,
                        "host dotfile path cached in spec (keep path constants in source)",
                    ))
    return problems


def transient_exempt_lines(text: str) -> set[int]:
    """Line numbers that name what is absent or banned by design.

    A level-2 `## Gaps` heading starts a section that lasts until the next
    heading of its level or higher; an `_Avoid_:` line lists banned words. A
    fence opens with three or more backticks or tildes and closes with a run
    of the same character at least as long, so a heading inside it is prose.
    """
    exempt: set[int] = set()
    fence = ""
    gaps_level = 0
    for number, line in enumerate(text.splitlines(), 1):
        stripped = line.strip()
        run = FENCE_RUN.match(stripped)
        if not fence:
            if run:
                fence = run.group(1)
                if gaps_level:
                    exempt.add(number)
                continue
        else:
            if (run and run.group(1)[0] == fence[0]
                    and len(run.group(1)) >= len(fence) and len(stripped) == len(run.group(1))):
                fence = ""
            if gaps_level:
                exempt.add(number)
            continue
        heading = HEADING.match(line)
        if heading:
            level = len(heading.group(1))
            is_gaps = level == 2 and heading.group(2) == "Gaps"
            if gaps_level and level > gaps_level:
                exempt.add(number)
            else:
                gaps_level = 2 if is_gaps else 0
                if is_gaps:
                    exempt.add(number)
            continue
        if gaps_level or stripped.startswith("_Avoid_:"):
            exempt.add(number)
    return exempt


def check_transient(root: Path, files: list[Path]) -> list[tuple[str, int, str]]:
    problems = []
    for path in files:
        relative = path.relative_to(root)
        if relative.parts[0] != "specs" and relative.name != "CONTEXT.md":
            continue
        text = path.read_text(encoding="utf-8")
        exempt = transient_exempt_lines(text)
        for name, pattern in TRANSIENT:
            for match in pattern.finditer(text):
                line = text.count("\n", 0, match.start()) + 1
                if line in exempt:
                    continue
                problems.append((
                    str(relative), line,
                    f"transient {name} marker: {match.group(0)}",
                ))
    return problems


# External third-party product phrases exempt from `AVOID_PATTERNS` in `docs/`.
DOCS_AVOID_EXEMPTIONS = (
    re.compile(r"\bTailscale admin console\b", re.IGNORECASE),
)
# Telegram's own chat model is named "private chat" in `docs/channels.md`.
DOCS_PRIVATE_CHAT_EXEMPT_FILES = {"docs/channels.md"}


def check_context_terms(root: Path, files: list[Path]) -> list[tuple[str, int, str]]:
    context = root / "CONTEXT.md"
    terms = (
        re.findall(r"^\*\*(.+?)\*\*:", context.read_text(encoding="utf-8"), re.M)
        if context.exists()
        else []
    )
    problems = []
    for path in files:
        relative = path.relative_to(root)
        in_specs = relative.parts[0] == "specs"
        in_english_docs = is_english_product_doc(relative)
        in_chinese_docs = is_localized_product_doc(relative)
        if not in_specs and not in_english_docs and not in_chinese_docs:
            continue
        rel_posix = relative.as_posix()
        patterns = (
            ZH_AVOID_PATTERNS
            if in_chinese_docs
            else DOCS_AVOID_PATTERNS if in_english_docs else AVOID_PATTERNS
        )
        fence = ""
        for number, line in enumerate(path.read_text(encoding="utf-8").splitlines(), 1):
            fence, skip = update_fence(fence, line)
            if skip:
                continue
            if in_specs:
                for term in terms:
                    pattern = r"\*\*" + re.escape(term) + r"\*\*\s*(?::|\bis\b|\bare\b|\bmeans\b)"
                    if re.search(pattern, line):
                        problems.append((
                            str(relative), number,
                            f"term also defined in CONTEXT.md: {term}",
                        ))
            prose = strip_inline_code(line)
            if in_english_docs:
                for exemption in DOCS_AVOID_EXEMPTIONS:
                    prose = exemption.sub(" ", prose)
            for alias, preferred, pattern in patterns:
                if (
                    in_english_docs
                    and alias == "private chat"
                    and rel_posix in DOCS_PRIVATE_CHAT_EXEMPT_FILES
                    and re.search(r"\bTelegram\b|t\.me/", line, re.IGNORECASE)
                ):
                    continue
                if pattern.search(prose):
                    problems.append((
                        str(relative), number,
                        f"avoided term '{alias}' (use {preferred})",
                    ))
    return problems


def print_findings(label: str, findings, all_findings: bool, limit: int = 15) -> None:
    if not findings:
        return
    print(f"{len(findings)} {label}:")
    shown = findings if all_findings else findings[:limit]
    for path, line, message in shown:
        print(f"  {path}:{line}: {message}")
    if len(findings) > len(shown):
        print(f"  ... {len(findings) - len(shown)} more; use --all")


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--root", default=str(ROOT))
    parser.add_argument("--strict", action="store_true",
                        help="fail on presentation and term warnings")
    parser.add_argument("--all", action="store_true", help="print every warning")
    parser.add_argument("--only", action="append", default=[], metavar="PATH",
                        help="report only this file or directory; repeatable")
    args = parser.parse_args()
    root = Path(args.root).resolve()
    files = tracked_markdown(root)

    def selected(relative: str) -> bool:
        if not args.only:
            return True
        normalized = relative.replace("\\", "/")
        wanted = []
        for item in args.only:
            candidate = root / item if not Path(item).is_absolute() else Path(item)
            resolved = candidate.resolve()
            owned = [
                file.relative_to(root).as_posix()
                for file in files
                if file == resolved or resolved in file.parents
            ]
            if not owned:
                raise SystemExit(f"no Markdown file or directory matches --only: {item}")
            wanted.extend(owned)
        return normalized in wanted or any(
            normalized.startswith(item.rstrip("/") + "/") for item in wanted
        )

    errors = []
    errors.extend(check_links(root, files))
    errors.extend(check_headings(root, files))
    errors.extend(check_modals(root, files))
    errors.extend(check_laws(root, files))
    errors.extend(check_gaps(root, files))
    errors.extend(check_non_english(root, files))
    errors = [problem for problem in errors if selected(problem.split(":", 1)[0])]

    presentation = [item for item in check_presentation(root, files) if selected(item[0])]
    presentation.extend(item for item in check_product_docs(root, files) if selected(item[0]))
    transient = [item for item in check_transient(root, files) if selected(item[0])]
    terms = [item for item in check_context_terms(root, files) if selected(item[0])]

    if errors:
        print(f"{len(errors)} error(s):")
        for problem in errors:
            print(f"  {problem}")

    if presentation:
        print_findings("presentation warning(s)", presentation, args.all)
    if transient:
        print_findings("transient warning(s)", transient, args.all)
    if terms:
        print_findings("term warning(s)", terms, args.all)

    if errors or (args.strict and (presentation or terms)):
        return 1
    print(f"checked {len(files)} Markdown files")
    return 0


if __name__ == "__main__":
    sys.exit(main())
