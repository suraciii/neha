#!/usr/bin/env python3
"""Detect whether any library crate may contain a runnable Rust doc test.

Exit 0 when at least one runnable doc test may exist (so `just test` runs the
workspace rustdoc pass), 10 when the scan completed and found none, and any
other non-zero status for errors. The scan ignores binary-only crates,
`main.rs`, and `src/bin/`, skips doc-like tokens inside string literals, and
stays fail-closed on block doc comments, `#[doc = ...]` attributes, indented
code blocks, and real fenced examples. Fences follow CommonMark: indented
lines are code blocks, and a backtick fence's info string cannot contain a
backtick, so prose that mentions a fence inline is not mistaken for one.
"""

from __future__ import annotations

import argparse
from pathlib import Path
import re
import sys

SKIP = {
    "text", "plain", "json", "toml", "yaml", "yml", "sh", "bash", "zsh", "sql",
    "console", "ignore", "mermaid", "html", "css", "js", "ts", "tsx",
    "markdown", "md", "diff", "xml", "http", "ini", "dockerfile",
}
QUICK = re.compile(
    r'```|~~~|/\*[*!]|#!?\[\s*(?:doc\s*=|cfg_attr\b[^\]]*\bdoc\s*=)|//[/!](?: {5,}|\t)\S'
)
TOK = re.compile(
    r'(?<![A-Za-z0-9_])[bc]?r(#*)"|"(?:\\(?:\r\n|[\s\S])|[^"\\])*"|\'(?:\\(?:x[0-9a-fA-F]{2}|u\{[0-9a-fA-F_]+\}|.)|[^\'\\\n])\'|//[^\n]*|/\*|#!?\[\s*(?:doc\s*=|cfg_attr\b[^\]]*\bdoc\s*=)'
)
FENCE = re.compile(r'^\s*(?:[>\-\*]\s*)*(`{3,}|~{3,})(.*)$')
ATTR_DOC_CODE = re.compile(r'```|~~~|include_str!|(?:^|[\n\\]n|")(?: {4,}|\t)\S', re.MULTILINE)
INDENTED = re.compile(r'^(?: {5,}|\t)\S')
NO_DOCTEST_EXIT = 10


def has_doctest(text: str) -> bool:
    """Return True when the Rust source may contain a runnable doc test."""
    if not QUICK.search(text):
        return False
    pos, n, in_fence, last_doc_end = 0, len(text), None, -1
    while pos < n:
        m = TOK.search(text, pos)
        if not m:
            return False
        tok = m.group(0)
        if tok.endswith('"') and tok[0] in 'bcr':
            end = text.find('"' + m.group(1), m.end())
            if end < 0:
                return True
            pos = end + 1 + len(m.group(1))
        elif tok[0] in '"\'':
            pos = m.end()
        elif tok.startswith('//'):
            pos = m.end()
            if not ((tok.startswith('///') and not tok.startswith('////')) or tok.startswith('//!')):
                continue
            gap = text[last_doc_end:m.start()] if last_doc_end >= 0 else None
            if gap is None or gap.count('\n') != 1 or gap.strip():
                in_fence = None
            last_doc_end = pos
            body = tok[3:]
            if in_fence is None and INDENTED.match(body):
                return True
            fm = FENCE.match(body)
            if fm:
                marker, info = fm.group(1), fm.group(2)
                if in_fence is not None:
                    if marker[0] == in_fence[0] and len(marker) >= len(in_fence) and not info.strip():
                        in_fence = None
                elif marker[0] != '`' or '`' not in info:
                    in_fence = marker
                    tags = {t.strip().lower() for t in info.replace(',', ' ').split() if t.strip()}
                    if not ("ignore" in tags or (tags and tags <= SKIP)):
                        return True
        elif tok == '/*':
            start = m.start()
            if (
                (text.startswith('/**', start) and not text.startswith('/***', start) and not text.startswith('/**/', start))
                or text.startswith('/*!', start)
            ):
                return True
            depth, i = 1, m.end()
            while i < n and depth > 0:
                if text.startswith('/*', i):
                    depth += 1
                    i += 2
                elif text.startswith('*/', i):
                    depth -= 1
                    i += 2
                else:
                    i += 1
            pos = i
        else:
            depth, i = 1, m.end()
            while i < n and depth > 0:
                c = text[i]
                if c == '"':
                    i += 1
                    while i < n and text[i] != '"':
                        i += 2 if text[i] == '\\' else 1
                    i += 1
                elif c in 'bcr' and (i == 0 or not (text[i-1].isalnum() or text[i-1] == '_')):
                    rm = re.match(r'[bc]?r(#*)"', text[i:])
                    if rm:
                        end = text.find('"' + rm.group(1), i + rm.end())
                        if end < 0:
                            return True
                        i = end + 1 + len(rm.group(1))
                    else:
                        i += 1
                elif c == '[':
                    depth += 1
                    i += 1
                elif c == ']':
                    depth -= 1
                    i += 1
                else:
                    i += 1
            if ATTR_DOC_CODE.search(text[m.end():i]):
                return True
            pos = i
    return False


def scan(root: Path) -> Path | None:
    """Return the first library source that may contain a doc test."""
    for crate in sorted((root / "crates").iterdir()):
        src = crate / "src"
        if not (src / "lib.rs").is_file():
            continue
        for path in sorted(src.rglob("*.rs")):
            rel = path.relative_to(src)
            if rel == Path("main.rs") or (rel.parts and rel.parts[0] == "bin"):
                continue
            if has_doctest(path.read_text(encoding="utf-8", errors="ignore")):
                return path
    return None


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--root", type=Path, default=Path.cwd())
    args = parser.parse_args(argv)
    return 0 if scan(args.root) is not None else NO_DOCTEST_EXIT


if __name__ == "__main__":
    sys.exit(main())
