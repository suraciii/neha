#!/usr/bin/env python3
"""Enforce Rust workspace crate boundaries and internal module layering.

Checks deterministic invariants over `crates/` with zero Rust compilation:
1. Workspace 3-layer metadata (`[package.metadata.arch]`), crate naming rules,
   and layer dependency matrix (`domain` / `infra` / `app`), plus optional
   transitive layer and heavy-I/O checks via `cargo metadata --all-features`
   (`--with-metadata`).
2. Workspace Cargo.toml forbidden dependency boundaries (including renamed
   packages), plus their transitive reachability under `--with-metadata`.
3. `neha-host::control_plane` never references runtime/Space handles.
4. `neha-space` 3-tier layering parsed from `crates/neha-space/src/lib.rs`
   (`// Tier 1` base, `// Tier 2` subsystems, `// Tier 3` app) with a strict
   shrinking ratchet for existing upward edges (both new upward edges and
   stale allowlist entries fail; invalid tier numbers fail).
5. Three orthogonal module fences inside `neha-space` (resolving renamed
   dependency aliases in `crates/neha-space/Cargo.toml`):
   - Vault: `crate::vault` and external `neha_vault` are allowed only in
     Tier 3 app modules outside `board` (Tier 1-2 and `board` stay Vault-free).
   - Bot: external `neha_bot` is allowed only in Tier 3 outside `vault`
     (Tier 1-2 and `vault` stay below `neha-bot`).
   - Isolated Tier 3 leaves (`board`, `vault`): may not import any sibling
     Tier 3 module, and `board` may be imported only by Tier 3 app
     orchestration modules (`commands`, `dispatch`, `server`, `space`).
6. PostgreSQL catalog probes in production code of `neha-deployment`,
   `neha-gateway`, `neha-record-sql`, `neha-space`, and `neha-host` never query
   `information_schema.`; use `pg_catalog` with the existing privilege-aware
   schema helpers.
"""

from __future__ import annotations

import argparse
import bisect
from collections import deque
import json
import re
import subprocess
import sys
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent

VALID_ARCH_LAYERS = frozenset({"domain", "infra", "app"})
VALID_ARCH_KEYS = frozenset({"layer", "api", "base"})

# Catch-all crate suffixes banned across the workspace; shared infrastructure
# crates must be named after their concrete capability (for example `neha-net`,
# `neha-telemetry`, or `neha-crypto`).
FORBIDDEN_CRATE_SUFFIXES = (
    "-common",
    "-utils",
    "-util",
    "-shared",
    "-core",
    "-platform",
    "-misc",
    "-helper",
    "-helpers",
)

# Existing `neha-space-*` wire contract; new parallel domain crates must not
# carry a `neha-space-` prefix.
LEGACY_SPACE_PREFIX_CRATES = frozenset({"neha-space-api"})

# Heavy I/O, web framework, and external protocol crates forbidden in `domain`
# and `app(api = true)` crates (checked directly from Cargo.toml and
# transitively under `--with-metadata`).
HEAVY_IO_CRATES = frozenset({
    "aes-gcm",
    "argon2",
    "axum",
    "eventsource-stream",
    "hyper",
    "hyper-util",
    "iroh",
    "iroh-relay",
    "jsonwebtoken",
    "k8s-openapi",
    "kube",
    "lettre",
    "opendal",
    "opentelemetry",
    "opentelemetry-prometheus",
    "opentelemetry_sdk",
    "p256",
    "prometheus",
    "reqwest",
    "russh",
    "russh-sftp",
    "rustls",
    "sad-web-push",
    "sqlx",
    "tokio-tungstenite",
    "tower",
    "tracing-opentelemetry",
    "uniffi",
    "webauthn-rs",
    "yamux",
})

# Shrinking ratchet of legacy workspace crate edges violating the 3-layer
# contract. Never add new entries here; delete each entry in the PR that
# removes the edge (stale entries fail). Empty since the migration completed.
WORKSPACE_LAYER_ALLOWLIST: frozenset[tuple[str, str]] = frozenset()

# Crates that may not depend on ANY sibling workspace member crate. Checked
# dynamically against the current manifest set so new crates are covered
# automatically; renamed and inherited `workspace = true` dependencies resolve
# through `_manifest_deps` and `_workspace_dep_renames`.
FORBIDDEN_SIBLING_CRATE_DEPS: dict[str, str] = {
    "neha": "keep `neha` pure domain/record/wire types with zero sibling crate dependencies",
}

FORBIDDEN_CRATE_DEPS: dict[str, tuple[set[str], str]] = {
    "neha-space": (
        {
            "neha-host",
            "neha-host-api",
            "neha-gateway",
            "neha-deployment",
            "neha-relay",
            "neha-push-relay",
            "neha-supervisor-docker",
            "neha-supervisor-k8s",
            "webauthn-rs",
            "argon2",
            "kube",
        },
        "keep `neha-space` strictly below Control Plane, Gateway, Kubernetes RBAC, and Push Relay; use `neha_space::seam` (and `neha::routing` for Push Relay URLs)",
    ),
    "neha-host": (
        {
            "neha-space",
            "neha-space-api",
            "neha-relay",
            "neha-record-sql",
            "neha-bot",
            "neha-vault",
            "neha-mcp",
            "neha-channel",
            "neha-computer",
            "neha-loop",
        },
        "keep `neha-host` the pure Control Plane; the Deployment runtime lives in `neha-deployment`",
    ),
    "neha-loop": (
        {"neha-bot"},
        "keep `neha-loop` below the Bot domain; `neha-bot` already depends on `neha-loop`",
    ),
    "neha-bot": (
        {
            "neha-app",
            "neha-blob",
            "neha-channel",
            "neha-computer",
            "neha-crypto",
            "neha-deployment",
            "neha-gateway",
            "neha-host",
            "neha-host-api",
            "neha-mcp",
            "neha-model-client",
            "neha-net",
            "neha-record-sql",
            "neha-sandbox",
            "neha-space",
            "neha-space-api",
            "neha-sql",
            "neha-ssh",
            "neha-supervisor-client",
            "neha-supervisor-docker",
            "neha-supervisor-k8s",
            "neha-telemetry",
            "neha-wire",
        },
        "keep `neha-bot` a pure domain engine depending only on `neha`, `neha-loop`, `neha-record`, and `neha-vault`",
    ),
    "neha-computer": (
        {"neha-space", "neha-host", "neha-gateway", "neha-mcp", "neha-vault"},
        "keep `neha-computer` isolated from Space, Control Plane, Gateway, and MCP",
    ),
    "neha-ssh": (
        {"neha-vault"},
        "keep `neha-ssh` an infra adapter below the Vault domain; wire credential lookups through its port",
    ),
    "neha-supervisor-docker": (
        {"neha-space", "neha-host"},
        "keep Docker Supervisor decoupled from Space and Control Plane runtimes",
    ),
    "neha-supervisor-k8s": (
        {"neha-space", "neha-host"},
        "keep Kubernetes Supervisor decoupled from Space and Control Plane runtimes",
    ),
    "neha-record": (
        {
            "neha-space",
            "neha-space-api",
            "neha-loop",
            "neha-sql",
            "neha-record-sql",
            "neha-host",
            "neha-host-api",
            "neha-mcp",
            "neha-channel",
            "neha-computer",
            "neha-blob",
            "neha-ssh",
            "neha-model-client",
            "neha-supervisor-client",
            "neha-app",
            "neha-gateway",
            "neha-wire",
            "neha-vault",
            "neha-bot",
            "neha-deployment",
        },
        "keep `neha-record` pure domain with no SQL, app, or sibling infrastructure dependencies",
    ),
    "neha-record-sql": (
        {
            "neha-app",
            "neha-gateway",
            "neha-host",
            "neha-host-api",
            "neha-space",
            "neha-space-api",
            "neha-loop",
            "neha-bot",
            "neha-supervisor-docker",
            "neha-supervisor-k8s",
            "neha-wire",
            "neha-blob",
            "neha-channel",
            "neha-computer",
            "neha-mcp",
            "neha-model-client",
            "neha-ssh",
            "neha-supervisor-client",
            "neha-vault",
        },
        "keep `neha-record-sql` an infra adapter below app shells; share only domain and base infra crates",
    ),
    "neha-relay": (
        {
            "neha-space",
            "neha-host",
            "neha-host-api",
            "neha-gateway",
            "neha-deployment",
            "neha-space-api",
            "neha-sql",
            "neha-record-sql",
            "sqlx",
        },
        "keep `neha-relay` a standalone tunnel transport with no Space, Control Plane, Gateway, Deployment, SQL, or SQLx dependency",
    ),
    "neha-vault": (
        {
            "neha-app",
            "neha-blob",
            "neha-bot",
            "neha-channel",
            "neha-computer",
            "neha-crypto",
            "neha-deployment",
            "neha-gateway",
            "neha-host",
            "neha-host-api",
            "neha-loop",
            "neha-mcp",
            "neha-model-client",
            "neha-net",
            "neha-record-sql",
            "neha-sandbox",
            "neha-space",
            "neha-space-api",
            "neha-sql",
            "neha-ssh",
            "neha-supervisor-client",
            "neha-supervisor-docker",
            "neha-supervisor-k8s",
            "neha-telemetry",
            "neha-wire",
        },
        "keep `neha-vault` a pure domain engine depending only on `neha` and `neha-record`",
    ),
}

CONTROL_PLANE_FORBIDDEN_SYMBOLS = (
    (re.compile(r"\bSpaceServer\b"), "SpaceServer"),
    (re.compile(r"\bHostedSpace\b"), "HostedSpace"),
    (re.compile(r"\bOpeningSpace\b"), "OpeningSpace"),
    (re.compile(r"\bDeploymentRuntime\b"), "DeploymentRuntime"),
)

VALID_NEHA_SPACE_TIERS = frozenset({1, 2, 3})

# Isolated Tier 3 leaves inside `crates/neha-space/src/`: they sit in Tier 3 so
# Tier 1-2 cannot import them, while remaining strict leaves that must not
# import sibling Tier 3 modules (preventing `board`/`vault` <-> `commands`/`server`
# cycles and keeping `board` and `vault` mutually isolated).
ISOLATED_T3_MODULES = frozenset({"board", "vault"})

# Forbidden sibling edges in the Tier 3 spine. `space`, `server`, and
# `commands` form a strict DAG (`space -> server -> commands -> {board, vault}`);
# the reverse directions are always rejected, with no allowlist.
NEHA_SPACE_FORBIDDEN_T3_EDGES: frozenset[tuple[str, str]] = frozenset(
    {
        ("commands", "server"),
        ("commands", "space"),
        ("server", "space"),
    }
)

# Shrinking ratchet of existing production upward edges in
# `crates/neha-space/src/`. Never add new entries here; remove an entry in the
# same PR that removes the edge (stale entries fail).
# Empty since PR 4.2: every upward edge is gone, and the empty set keeps
# rejecting any new one.
NEHA_SPACE_UPWARD_ALLOWLIST: frozenset[tuple[str, str]] = frozenset()

# Shrinking ratchet of documented migration/diagnostic exceptions to the
# production `information_schema.` ban. Entries are workspace-relative file
# paths; stale entries fail. Never add an entry for a startup or read probe:
# use `pg_catalog` and the existing privilege-aware schema helpers instead.
INFORMATION_SCHEMA_ALLOWLIST: frozenset[str] = frozenset()

INFORMATION_SCHEMA_SCAN_CRATES = (
    "neha-deployment",
    "neha-gateway",
    "neha-record-sql",
    "neha-space",
    "neha-host",
)
INFORMATION_SCHEMA_RE = re.compile(r"information_schema\.", re.IGNORECASE)

CFG_START_RE = re.compile(r"#\[\s*cfg\s*\(")
_STRIP_TOKEN_RE = re.compile(r'//|/\*|#\[\s*cfg\s*\(|\bcfg\s*!\s*\(|b?r#*"|"|\'')
MOD_DECL_RE = re.compile(r"\b(?:pub(?:\([^)]*\))?\s+)?mod\s+([a-z0-9_]+)\s*;")
ITEM_START_RE = re.compile(
    r"^(?:(?:pub(?:\s*\([^)]*\))?|default|unsafe|async|const|extern(?:\s+\"[^\"]*\")?)\s+)*"
    r"(?:mod|fn|struct|enum|union|trait|impl|type|const|static|use|extern|macro_rules)\b"
)
IDENT_RE = re.compile(r"[a-zA-Z_][a-zA-Z0-9_]*")


def _scan_quoted(src: str, i: int) -> int:
    """Return index just past a normal `"..."` string starting at `i`."""
    j = i + 1
    n = len(src)
    while j < n:
        if src[j] == "\\":
            j += 2
            continue
        if src[j] == '"':
            return j + 1
        j += 1
    return n


def _scan_bracketed(src: str, i: int) -> int:
    """Return index just past a balanced `[...]` starting at `i`, respecting strings."""
    n = len(src)
    depth = 0
    j = i
    while j < n:
        ch = src[j]
        if ch == '"':
            j = _scan_quoted(src, j)
            continue
        if ch == "[":
            depth += 1
        elif ch == "]":
            depth -= 1
            if depth == 0:
                return j + 1
        j += 1
    return n


def _scan_parenthesized(src: str, i: int) -> int:
    """Return index just past a balanced `(...)` starting at `i`, respecting strings."""
    n = len(src)
    depth = 0
    j = i
    while j < n:
        ch = src[j]
        if ch == '"':
            j = _scan_quoted(src, j)
            continue
        if ch == "(":
            depth += 1
        elif ch == ")":
            depth -= 1
            if depth == 0:
                return j + 1
        j += 1
    return n


def _split_top_level_commas(text: str) -> list[str]:
    parts: list[str] = []
    depth = 0
    start = 0
    i = 0
    n = len(text)
    while i < n:
        ch = text[i]
        if ch == '"':
            i = _scan_quoted(text, i)
            continue
        if ch in "([{":
            depth += 1
        elif ch in ")]}":
            depth -= 1
        elif ch == "," and depth == 0:
            part = text[start:i].strip()
            if part:
                parts.append(part)
            start = i + 1
        i += 1
    tail = text[start:].strip()
    if tail:
        parts.append(tail)
    return parts


def is_test_cfg(expr: str) -> bool:
    """Return True iff a Rust `cfg(...)` predicate compiles only in test/test-support."""
    s = expr.strip()
    if s == "test" or re.fullmatch(r'feature\s*=\s*"test-support"', s):
        return True
    for op in ("not", "all", "any"):
        m = re.match(rf"^{op}\s*\(", s)
        if m and s.endswith(")"):
            inner = s[m.end() : -1]
            args = _split_top_level_commas(inner)
            if op == "not":
                return False
            if op == "all":
                return any(is_test_cfg(arg) for arg in args)
            return bool(args) and all(is_test_cfg(arg) for arg in args)
    return False


def strip_comments_and_strings(src: str, *, preserve_strings: bool = False) -> str:
    """Blank Rust comments and, unless `preserve_strings`, string contents.

    Line numbers are preserved either way; `preserve_strings=True` keeps
    literal text (for scanning string-embedded SQL) while removing comments.
    """
    out: list[str] = []
    i = 0
    n = len(src)
    search = _STRIP_TOKEN_RE.search
    while i < n:
        match = search(src, i)
        if match is None:
            out.append(src[i:])
            break
        pos = match.start()
        if pos > i:
            out.append(src[i:pos])
        tok = match.group(0)
        if tok == "//":
            end = src.find("\n", pos + 2)
            if end == -1:
                break
            out.append("\n")
            i = end + 1
            continue
        if tok == "/*":
            depth = 1
            j = pos + 2
            while j < n and depth > 0:
                if src[j] == "/" and j + 1 < n and src[j + 1] == "*":
                    depth += 1
                    j += 2
                elif src[j] == "*" and j + 1 < n and src[j + 1] == "/":
                    depth -= 1
                    j += 2
                else:
                    if src[j] == "\n":
                        out.append("\n")
                    j += 1
            out.append(" ")
            i = j
            continue
        # Preserve #[cfg(...)] attributes and cfg!(...) macros intact (respecting strings inside).
        if tok[0] == "#":
            end = _scan_bracketed(src, pos + 1)
            out.append(src[pos:end])
            i = end
            continue
        if tok.startswith("cfg"):
            end = _scan_parenthesized(src, match.end() - 1)
            out.append(src[pos:end])
            i = end
            continue
        # Raw strings r#"..."# and br#"..."#
        if tok[0] in ("r", "b"):
            if pos == 0 or not (src[pos - 1].isalnum() or src[pos - 1] == "_"):
                hashes = tok.count("#")
                needle = '"' + "#" * hashes
                end = src.find(needle, match.end())
                if end == -1:
                    break
                end_lit = end + len(needle)
                literal = src[pos:end_lit]
                out.append(
                    literal
                    if preserve_strings
                    else '"' + ("\n" * literal.count("\n")) + '"'
                )
                i = end_lit
                continue
            # Preceded by an identifier char: not a raw string prefix, emit prefix up to `"`.
            quote_pos = match.end() - 1
            out.append(src[pos:quote_pos])
            pos = quote_pos
            tok = '"'
        if tok == '"':
            end = _scan_quoted(src, pos)
            literal = src[pos:end]
            out.append(
                literal if preserve_strings else '"' + ("\n" * literal.count("\n")) + '"'
            )
            i = end
            continue
        # Character literals including '\'' and '\u{1234}' so '"' never opens a string.
        if pos + 2 < n:
            if src[pos + 1] == "\\" and pos + 3 < n:
                # Skip the backslash and escaped char (handles '\'' without stopping early).
                k = pos + 3
                while k < n and src[k] != "'" and src[k] != "\n":
                    k += 1
                if k < n and src[k] == "'":
                    out.append(src[pos : k + 1] if preserve_strings else "' '")
                    i = k + 1
                    continue
            elif src[pos + 2] == "'":
                out.append(src[pos : pos + 3] if preserve_strings else "' '")
                i = pos + 3
                continue
        out.append("'")
        i = pos + 1
    return "".join(out)


def _skip_attributes(src: str, pos: int) -> int:
    n = len(src)
    while pos < n:
        while pos < n and src[pos].isspace():
            pos += 1
        if pos + 1 < n and src[pos] == "#" and src[pos + 1] == "[":
            pos = _scan_bracketed(src, pos + 1)
        else:
            break
    return pos


def strip_cfg_test_items(src: str) -> tuple[str, set[str]]:
    """Blank items/fields/variants annotated with test-only #[cfg(...)].

    Returns `(blanked_source, test_only_mod_names)`.
    """
    out: list[str] | None = None
    test_mods: set[str] = set()
    i = 0
    n = len(src)
    while i < n:
        match = CFG_START_RE.search(src, i)
        if not match:
            break
        attr_end = _scan_bracketed(src, match.start() + 1)
        # Extract the inner expression of `#[cfg(<expr>)]`.
        attr_body = src[match.end() : attr_end - 1].strip()
        if attr_body.endswith(")"):
            attr_body = attr_body[:-1].strip()
        if not is_test_cfg(attr_body):
            i = attr_end
            continue

        pos = _skip_attributes(src, attr_end)
        start_item = pos
        is_item = ITEM_START_RE.match(src[start_item : start_item + 96]) is not None

        brace = 0
        paren = 0
        bracket = 0
        saw_brace = False
        while pos < n:
            ch = src[pos]
            if ch == '"':
                pos = _scan_quoted(src, pos)
                continue
            if ch == "{":
                brace += 1
                saw_brace = True
            elif ch == "}":
                if brace == 0:
                    # Reached closing brace of an enclosing struct/enum/match/impl:
                    # stop BEFORE it so subsequent outer production code stays intact.
                    break
                brace -= 1
                if saw_brace and brace == 0 and paren == 0 and bracket == 0:
                    pos += 1
                    # Consume optional trailing comma on a block-bodied match arm.
                    if not is_item:
                        ws = pos
                        while ws < n and src[ws].isspace():
                            ws += 1
                        if ws < n and src[ws] == ",":
                            pos = ws + 1
                    break
            elif ch == "(":
                paren += 1
            elif ch == ")":
                if paren == 0:
                    break
                paren -= 1
            elif ch == "[":
                bracket += 1
            elif ch == "]":
                if bracket == 0:
                    break
                bracket -= 1
            elif ch == ";" and brace == 0 and paren == 0 and bracket == 0:
                pos += 1
                break
            elif ch == "," and not is_item and brace == 0 and paren == 0 and bracket == 0:
                pos += 1
                break
            pos += 1

        item_text = src[start_item:pos]
        mod_match = MOD_DECL_RE.match(item_text.lstrip())
        if mod_match:
            test_mods.add(mod_match.group(1))
        if out is None:
            out = list(src)
        for k in range(match.start(), pos):
            if out[k] != "\n":
                out[k] = " "
        i = pos
    return ("".join(out) if out is not None else src), test_mods


class _ScanCache:
    """Per-run cache of Rust source reads, stripped text, and test-only files."""

    def __init__(self) -> None:
        self._rs_files: dict[Path, list[Path]] = {}
        self._raw: dict[Path, str] = {}
        self._stripped: dict[Path, tuple[str, set[str]]] = {}
        self._test_only: dict[Path, set[Path]] = {}

    def rs_files(self, directory: Path) -> list[Path]:
        resolved = directory.resolve()
        files = self._rs_files.get(resolved)
        if files is None:
            files = sorted(directory.rglob("*.rs"))
            self._rs_files[resolved] = files
        return files

    def raw_text(self, path: Path) -> str:
        resolved = path.resolve()
        text = self._raw.get(resolved)
        if text is None:
            text = path.read_text(encoding="utf-8")
            self._raw[resolved] = text
        return text

    def stripped_no_strings(self, path: Path) -> tuple[str, set[str]]:
        resolved = path.resolve()
        entry = self._stripped.get(resolved)
        if entry is None:
            cleaned = strip_comments_and_strings(self.raw_text(path))
            entry = strip_cfg_test_items(cleaned)
            self._stripped[resolved] = entry
        return entry

    def test_only_files(self, src_dir: Path) -> set[Path]:
        resolved = src_dir.resolve()
        cached = self._test_only.get(resolved)
        if cached is None:
            cached = collect_test_only_files(src_dir, _cache=self)
            self._test_only[resolved] = cached
        return cached


def collect_test_only_files(
    src_dir: Path, *, _cache: _ScanCache | None = None
) -> set[Path]:
    """Find files reachable solely through test-only #[cfg(...)] `mod <name>;`."""
    test_files: set[Path] = set()
    rs_files = (
        _cache.rs_files(src_dir)
        if _cache is not None
        else sorted(src_dir.rglob("*.rs"))
    )
    for path in rs_files:
        raw = _cache.raw_text(path) if _cache is not None else path.read_text(encoding="utf-8")
        if "mod" not in raw or not CFG_START_RE.search(raw):
            continue
        if _cache is not None:
            _, mod_names = _cache.stripped_no_strings(path)
        else:
            cleaned = strip_comments_and_strings(raw)
            _, mod_names = strip_cfg_test_items(cleaned)
        if not mod_names:
            continue
        base_dir = path.parent if path.name in ("lib.rs", "mod.rs") else path.parent / path.stem
        for name in mod_names:
            file_cand = base_dir / f"{name}.rs"
            dir_cand = base_dir / name
            if file_cand.exists():
                test_files.add(file_cand.resolve())
            if dir_cand.is_dir():
                for child in dir_cand.rglob("*.rs"):
                    test_files.add(child.resolve())
    return test_files


def is_test_path(path: Path, src_dir: Path, test_only_files: set[Path]) -> bool:
    if path.resolve() in test_only_files:
        return True
    rel = path.relative_to(src_dir)
    return (
        "tests" in rel.parts
        or rel.name == "tests.rs"
        or rel.name.endswith("_tests.rs")
    )


def _line_starts(src: str) -> list[int]:
    starts = [0]
    pos = src.find("\n")
    while pos != -1:
        starts.append(pos + 1)
        pos = src.find("\n", pos + 1)
    return starts


def _line_of(starts: list[int], offset: int) -> int:
    return bisect.bisect_right(starts, offset)


def extract_root_targets(src: str, super_hops: int) -> list[tuple[int, str]]:
    """Extract `(line, module_name)` referenced via `crate::` or `super::` chains reaching the crate root.

    `super_hops` is the exact number of `super::` segments needed from the
    current file to reach the crate root (`1` for `foo.rs` or `foo/mod.rs`,
    `2` for `foo/bar.rs` or `foo/bar/mod.rs`, etc.). `super_hops <= 0` disables
    `super::` matching.

    Handles multi-line and nested `crate::{a::{x, y}, b::z}` group imports.
    """
    starts = _line_starts(src)
    found: list[tuple[int, str]] = []
    prefix_re = re.compile(
        r"\b(?:crate\s*::|(?:super\s*::\s*)+)" if super_hops > 0 else r"\bcrate\s*::"
    )
    n = len(src)
    for match in prefix_re.finditer(src):
        token = match.group(0)
        if not token.startswith("crate"):
            if len(re.findall(r"\bsuper\b", token)) != super_hops:
                continue
        pos = match.end()
        while pos < n and src[pos].isspace():
            pos += 1
        if pos >= n:
            continue
        if src[pos] == "{":
            # Scan balanced `{ ... }` extracting top-level comma-separated module heads.
            depth = 1
            item_start = pos + 1
            j = pos + 1
            while j < n and depth > 0:
                ch = src[j]
                if ch == "{":
                    depth += 1
                elif ch == "}":
                    depth -= 1
                    if depth == 0:
                        segment = src[item_start:j]
                        ident = IDENT_RE.search(segment)
                        if ident:
                            found.append((_line_of(starts, item_start + ident.start()), ident.group(0)))
                elif ch == "," and depth == 1:
                    segment = src[item_start:j]
                    ident = IDENT_RE.search(segment)
                    if ident:
                        found.append((_line_of(starts, item_start + ident.start()), ident.group(0)))
                    item_start = j + 1
                j += 1
        else:
            ident = IDENT_RE.match(src, pos)
            if ident:
                found.append((_line_of(starts, ident.start()), ident.group(0)))
    return found


def extract_external_crate_lines(src: str, crate_ident: str) -> list[int]:
    """Extract line numbers that reference an external crate path or import.

    Finds `crate_ident::...` paths anywhere, any `use` tree that names the
    crate (including absolute, alias, and root brace trees), and
    `extern crate crate_ident` declarations, so a module cannot reach the
    external crate through a multi-line group or an alias the `crate::`
    scanner would not see.
    """
    starts = _line_starts(src)
    path_re = re.compile(rf"\b{re.escape(crate_ident)}\s*::")
    extern_re = re.compile(rf"\bextern\s+crate\s+{re.escape(crate_ident)}\b")
    lines = {
        _line_of(starts, match.start())
        for pattern in (path_re, extern_re)
        for match in pattern.finditer(src)
    }
    # A use tree can put the crate inside a root brace group, so scan the
    # whole tree up to its terminating semicolon rather than only the first
    # token after `use`.
    ident_re = re.compile(rf"\b{re.escape(crate_ident)}\b")
    for use_tree in re.finditer(r"\buse\b([^;]*);", src, re.DOTALL):
        tree_start = use_tree.start(1)
        for ident in ident_re.finditer(use_tree.group(1)):
            lines.add(_line_of(starts, tree_start + ident.start()))
    return sorted(lines)


def _workspace_dep_renames(root: Path) -> dict[str, str]:
    """Return `{alias: package_name}` for renamed `[workspace.dependencies]`."""
    root_manifest = root / "Cargo.toml"
    if not root_manifest.exists():
        return {}
    data = tomllib.loads(root_manifest.read_text(encoding="utf-8"))
    ws = data.get("workspace")
    ws_deps = ws.get("dependencies") if isinstance(ws, dict) else None
    if not isinstance(ws_deps, dict):
        return {}
    renames: dict[str, str] = {}
    for key, spec in ws_deps.items():
        if isinstance(spec, dict) and isinstance(spec.get("package"), str):
            renames[key] = spec["package"]
    return renames


def _manifest_deps(
    data: dict[str, object],
    workspace_renames: dict[str, str] | None = None,
) -> set[str]:
    """Return normal and build dependency package names from Cargo.toml."""
    deps: set[str] = set()
    renames = workspace_renames or {}

    def add_table(table: object) -> None:
        if not isinstance(table, dict):
            return
        for key, spec in table.items():
            if isinstance(spec, dict) and isinstance(spec.get("package"), str):
                deps.add(spec["package"])
            elif isinstance(spec, dict) and spec.get("workspace") is True:
                deps.add(renames.get(key, key))
            else:
                deps.add(key)

    add_table(data.get("dependencies"))
    add_table(data.get("build-dependencies"))
    target = data.get("target")
    if isinstance(target, dict):
        for target_cfg in target.values():
            if isinstance(target_cfg, dict):
                add_table(target_cfg.get("dependencies"))
                add_table(target_cfg.get("build-dependencies"))
    return deps


def _renamed_dep_identifiers(
    data: dict[str, object],
    workspace_renames: dict[str, str] | None,
    package: str,
) -> set[str]:
    """Return Rust identifiers that name `package` in one crate manifest.

    Includes the canonical `neha_vault`/`neha_bot` spelling and every
    dependency alias (`alias = { package = "neha-vault", ... }`, including a
    renamed `workspace = true` dependency) so `use alias::...` cannot bypass
    an external import scan. All dependency tables count; test-only code is
    stripped separately. An explicit alias wins over the canonical spelling
    when it binds that identifier to another package.
    """
    aliases: dict[str, str] = {}

    def add_table(table: object) -> None:
        if not isinstance(table, dict):
            return
        for key, spec in table.items():
            if not isinstance(key, str) or not isinstance(spec, dict):
                continue
            ident = key.replace("-", "_")
            if isinstance(spec.get("package"), str):
                aliases[ident] = spec["package"]
            elif spec.get("workspace") is True:
                renamed = (workspace_renames or {}).get(key)
                if renamed is not None:
                    aliases[ident] = renamed
            else:
                aliases[ident] = key

    add_table(data.get("dependencies"))
    add_table(data.get("dev-dependencies"))
    add_table(data.get("build-dependencies"))
    target = data.get("target")
    if isinstance(target, dict):
        for target_cfg in target.values():
            if isinstance(target_cfg, dict):
                add_table(target_cfg.get("dependencies"))
                add_table(target_cfg.get("dev-dependencies"))
                add_table(target_cfg.get("build-dependencies"))

    canonical = package.replace("-", "_")
    idents = {ident for ident, pkg in aliases.items() if pkg == package}
    if aliases.get(canonical, package) == package:
        idents.add(canonical)
    return idents


def load_workspace_manifests(
    root: Path,
) -> tuple[dict[str, tuple[str, dict[str, object]]], list[str]]:
    """Load all workspace member manifests (and detect unlisted `crates/*` or duplicates)."""
    manifests: dict[str, tuple[str, dict[str, object]]] = {}
    problems: list[str] = []
    manifest_paths: list[Path] = []
    seen_paths: set[Path] = set()

    root_manifest = root / "Cargo.toml"
    ws_members_set: set[Path] | None = None
    if root_manifest.exists():
        root_data = tomllib.loads(root_manifest.read_text(encoding="utf-8"))
        ws = root_data.get("workspace")
        members = ws.get("members") if isinstance(ws, dict) else None
        if isinstance(members, list):
            ws_members_set = set()
            for entry in members:
                if not isinstance(entry, str):
                    continue
                if any(ch in entry for ch in "*?["):
                    matched = [p for p in sorted(root.glob(entry)) if p.is_dir()]
                else:
                    matched = [root / entry]
                for member_dir in matched:
                    cand = (member_dir / "Cargo.toml").resolve()
                    if cand.exists():
                        ws_members_set.add(cand)
                        if cand not in seen_paths:
                            seen_paths.add(cand)
                            manifest_paths.append(cand)
                    else:
                        problems.append(
                            f"Cargo.toml: workspace member `{entry}` has no Cargo.toml"
                        )

    crates_dir = root / "crates"
    if crates_dir.is_dir():
        for cand_raw in sorted(crates_dir.glob("*/Cargo.toml")):
            cand = cand_raw.resolve()
            if ws_members_set is not None and cand not in ws_members_set:
                rel = cand.relative_to(root.resolve()).as_posix()
                problems.append(
                    f"{rel}: crate under `crates/` is missing from root `[workspace].members`"
                )
            if cand not in seen_paths:
                seen_paths.add(cand)
                manifest_paths.append(cand)

    root_resolved = root.resolve()
    for manifest in sorted(manifest_paths):
        rel = manifest.relative_to(root_resolved).as_posix()
        data = tomllib.loads(manifest.read_text(encoding="utf-8"))
        pkg = data.get("package")
        if not isinstance(pkg, dict) or not isinstance(pkg.get("name"), str):
            problems.append(f"{rel}: missing `[package].name`")
            continue
        name = pkg["name"]
        if name in manifests:
            prev_rel, _ = manifests[name]
            problems.append(
                f"{rel}: duplicate `[package].name` `{name}` (already declared in `{prev_rel}`)"
            )
            continue
        manifests[name] = (rel, data)
    return manifests, problems


def parse_arch_metadata(
    manifests: dict[str, tuple[str, dict[str, object]]],
) -> tuple[dict[str, tuple[str, bool, bool]], list[str]]:
    """Parse and validate `[package.metadata.arch]` for every workspace crate.

    Returns `(arch_by_crate, problems)` where each value is `(layer, api, base)`.
    """
    arch: dict[str, tuple[str, bool, bool]] = {}
    problems: list[str] = []

    for name, (rel, data) in sorted(manifests.items()):
        for suffix in FORBIDDEN_CRATE_SUFFIXES:
            if name.endswith(suffix):
                problems.append(
                    f"{rel}: forbidden catch-all crate name `{name}` "
                    f"(name shared infrastructure crates after a concrete capability "
                    f"such as `neha-net`, `neha-telemetry`, or `neha-crypto`)"
                )
                break
        if name.startswith("neha-space-") and name not in LEGACY_SPACE_PREFIX_CRATES:
            problems.append(
                f"{rel}: crate `{name}` must not use the `neha-space-` prefix "
                f"(parallel domain crates belong beside Space, not under it)"
            )

        pkg = data.get("package")
        meta = pkg.get("metadata") if isinstance(pkg, dict) else None
        arch_tbl = meta.get("arch") if isinstance(meta, dict) else None
        if not isinstance(arch_tbl, dict):
            problems.append(
                f"{rel}: missing `[package.metadata.arch]` table "
                f"(declare `layer = \"domain\" | \"infra\" | \"app\"`)"
            )
            continue

        unknown_keys = sorted(set(arch_tbl.keys()) - VALID_ARCH_KEYS)
        if unknown_keys:
            problems.append(
                f"{rel}: unknown `[package.metadata.arch]` key(s): {', '.join(unknown_keys)}"
            )

        layer = arch_tbl.get("layer")
        if not isinstance(layer, str) or layer not in VALID_ARCH_LAYERS:
            problems.append(
                f"{rel}: `[package.metadata.arch].layer` must be one of "
                f"{sorted(VALID_ARCH_LAYERS)}, got {layer!r}"
            )
            continue

        api_raw = arch_tbl.get("api", False)
        base_raw = arch_tbl.get("base", False)
        if not isinstance(api_raw, bool):
            problems.append(f"{rel}: `[package.metadata.arch].api` must be a boolean")
            api_raw = False
        if not isinstance(base_raw, bool):
            problems.append(f"{rel}: `[package.metadata.arch].base` must be a boolean")
            base_raw = False
        if api_raw and layer != "app":
            problems.append(
                f"{rel}: `[package.metadata.arch].api = true` is only valid on `layer = \"app\"`"
            )
        if base_raw and layer != "infra":
            problems.append(
                f"{rel}: `[package.metadata.arch].base = true` is only valid on `layer = \"infra\"`"
            )

        # Hard rule: an `-api` crate name and the `layer = "app"` +
        # `api = true` contract are equivalent. Either side without the other
        # is rejected.
        is_api_name = name.endswith("-api")
        is_api_contract = layer == "app" and api_raw
        if is_api_name and not is_api_contract:
            problems.append(
                f"{rel}: crate `{name}` ends with `-api`, so "
                f"`[package.metadata.arch]` must declare `layer = \"app\"` and `api = true`"
            )
        elif is_api_contract and not is_api_name:
            problems.append(
                f"{rel}: `[package.metadata.arch]` declares `layer = \"app\"` and `api = true`, "
                f"so crate `{name}` must have an `-api` name suffix (for example `{name}-api`)"
            )

        arch[name] = (layer, api_raw, base_raw)

    return arch, problems


def _layer_edge_violation(
    src: str,
    src_arch: tuple[str, bool, bool],
    dst: str,
    dst_arch: tuple[str, bool, bool],
) -> str | None:
    src_layer, src_api, src_base = src_arch
    dst_layer, _, dst_base = dst_arch

    if src_layer == "domain":
        if dst_layer != "domain":
            return (
                f"`domain` crate `{src}` must not depend on `{dst_layer}` crate `{dst}` "
                f"(invert via a `domain` port trait wired in `app`)"
            )
        return None

    if src_layer == "infra":
        if dst_layer == "app":
            return (
                f"`infra` crate `{src}` must not depend on `app` crate `{dst}` "
                f"(move shared types to `domain` or wire from `app`)"
            )
        if dst_layer == "infra":
            if src_base and not dst_base:
                return (
                    f"`infra(base)` crate `{src}` must not depend on `infra` adapter `{dst}`"
                )
            if not src_base and not dst_base:
                return (
                    f"`infra` adapter `{src}` must not depend on sibling `infra` adapter `{dst}` "
                    f"(share only `domain` or concrete `infra(base = true)` crates)"
                )
        return None

    if src_layer == "app" and src_api and dst_layer != "domain":
        return (
            f"`app(api)` wire contract `{src}` must depend only on `domain` crates, "
            f"not `{dst_layer}` crate `{dst}`"
        )
    return None


def check_workspace_layers(
    root: Path,
    layer_allowlist: frozenset[tuple[str, str]] = WORKSPACE_LAYER_ALLOWLIST,
) -> tuple[
    dict[str, tuple[str, dict[str, object]]],
    dict[str, tuple[str, bool, bool]],
    dict[str, str],
    list[str],
]:
    manifests, problems = load_workspace_manifests(root)
    workspace_renames = _workspace_dep_renames(root)
    arch, meta_problems = parse_arch_metadata(manifests)
    problems.extend(meta_problems)
    seen_allowlisted: set[tuple[str, str]] = set()

    for src, (rel, data) in sorted(manifests.items()):
        if src not in arch:
            continue
        src_arch = arch[src]
        src_layer, src_api, _ = src_arch
        deps = _manifest_deps(data, workspace_renames)

        for dst in sorted(deps):
            if dst in arch:
                reason = _layer_edge_violation(src, src_arch, dst, arch[dst])
                if reason is not None:
                    edge = (src, dst)
                    if edge in layer_allowlist:
                        seen_allowlisted.add(edge)
                    else:
                        problems.append(f"{rel}: {reason}")
            elif (src_layer == "domain" or (src_layer == "app" and src_api)) and dst in HEAVY_IO_CRATES:
                label = "domain" if src_layer == "domain" else "app(api)"
                problems.append(
                    f"{rel}: `{label}` crate `{src}` must not depend on heavy I/O crate `{dst}`"
                )

    for stale_src, stale_dst in sorted(layer_allowlist - seen_allowlisted):
        problems.append(
            f"scripts/check_arch.py: stale WORKSPACE_LAYER_ALLOWLIST entry "
            f"({stale_src!r}, {stale_dst!r}) — edge is gone, delete it to tighten the ratchet"
        )

    return manifests, arch, workspace_renames, problems


def check_metadata_graph(
    metadata: dict[str, object],
    arch: dict[str, tuple[str, bool, bool]],
    layer_allowlist: frozenset[tuple[str, str]] = WORKSPACE_LAYER_ALLOWLIST,
    manifest_paths: dict[str, str] | None = None,
    forbidden_crate_deps: dict[str, tuple[set[str], str]] = FORBIDDEN_CRATE_DEPS,
) -> list[str]:
    """Verify transitive normal/build layer, heavy-I/O, and forbidden-crate purity."""
    problems: list[str] = []
    packages = metadata.get("packages")
    resolve = metadata.get("resolve")
    if not isinstance(packages, list) or not isinstance(resolve, dict):
        return ["cargo metadata output missing `packages` or `resolve`"]
    nodes_raw = resolve.get("nodes")
    if not isinstance(nodes_raw, list):
        return ["cargo metadata output missing `resolve.nodes`"]

    pkg_name: dict[str, str] = {}
    for pkg in packages:
        if isinstance(pkg, dict) and isinstance(pkg.get("id"), str) and isinstance(pkg.get("name"), str):
            pkg_name[pkg["id"]] = pkg["name"]

    adj: dict[str, list[str]] = {}
    for node in nodes_raw:
        if not isinstance(node, dict) or not isinstance(node.get("id"), str):
            continue
        nid = node["id"]
        children: list[str] = []
        for dep in node.get("deps", []):
            if not isinstance(dep, dict) or not isinstance(dep.get("pkg"), str):
                continue
            kinds = dep.get("dep_kinds")
            # Fail closed when `dep_kinds` is missing or empty; skip only when
            # Cargo explicitly classifies every link as dev-only.
            if isinstance(kinds, list) and kinds:
                if not any(
                    isinstance(k, dict) and k.get("kind") in (None, "build")
                    for k in kinds
                ):
                    continue
            children.append(dep["pkg"])
        adj[nid] = sorted(children, key=lambda cid: pkg_name.get(cid, cid))

    workspace_members_raw = metadata.get("workspace_members")
    if isinstance(workspace_members_raw, list):
        workspace_ids = set(workspace_members_raw)
        for pid in sorted(workspace_ids):
            wname = pkg_name.get(pid)
            if wname and wname not in arch:
                problems.append(
                    f"cargo metadata workspace member `{wname}` is missing `[package.metadata.arch]`"
                )
    else:
        workspace_ids = set(pkg_name.keys())

    id_by_name = {
        name: pid
        for pid, name in pkg_name.items()
        if pid in workspace_ids and name in arch
    }
    paths = manifest_paths or {}

    def format_chain(src: str, cur: str, nxt_name: str, parent: dict[str, str]) -> str:
        chain = [nxt_name]
        walk = cur
        while walk in parent:
            chain.append(pkg_name.get(walk, walk))
            walk = parent[walk]
        chain.append(src)
        chain.reverse()
        return " -> ".join(chain)

    for src, src_arch in sorted(arch.items()):
        src_layer, src_api, _ = src_arch
        if src_layer == "app" and not src_api:
            continue
        start = id_by_name.get(src)
        if start is None:
            continue
        rel = paths.get(src, f"crates/{src}/Cargo.toml")
        check_heavy = src_layer == "domain" or (src_layer == "app" and src_api)
        label = "domain" if src_layer == "domain" else "app(api)"

        visited: set[str] = {start}
        parent: dict[str, str] = {}
        queue: deque[str] = deque([start])
        reported_ws: set[str] = set()
        reported_heavy: set[str] = set()

        while queue:
            cur = queue.popleft()
            for nxt in adj.get(cur, []):
                nxt_name = pkg_name.get(nxt, nxt)
                # Scope the shrinking ratchet strictly to the legacy crate's own
                # direct edge, and skip before marking `visited` so a second,
                # non-allowlisted path to `nxt` is still caught.
                if cur == start and nxt in workspace_ids and (src, nxt_name) in layer_allowlist:
                    continue
                if nxt in visited:
                    continue
                visited.add(nxt)
                parent[nxt] = cur

                if nxt in workspace_ids and nxt_name in arch:
                    reason = _layer_edge_violation(src, src_arch, nxt_name, arch[nxt_name])
                    if reason is not None and nxt_name not in reported_ws:
                        reported_ws.add(nxt_name)
                        chain = format_chain(src, cur, nxt_name, parent)
                        problems.append(f"{rel}: {reason} (via {chain})")

                if check_heavy and nxt_name in HEAVY_IO_CRATES and nxt_name not in reported_heavy:
                    reported_heavy.add(nxt_name)
                    chain = format_chain(src, cur, nxt_name, parent)
                    problems.append(
                        f"{rel}: `{label}` crate `{src}` must not transitively "
                        f"depend on heavy I/O crate `{nxt_name}` ({chain})"
                    )
                    continue

                queue.append(nxt)

    # `FORBIDDEN_CRATE_DEPS` also applies to transitive normal/build edges for
    # every source crate, including app shells without `api = true`. `adj`
    # already excludes dev-only edges.
    #
    # Workspace forbidden targets fail whenever they are reachable. External
    # forbidden targets fail unless a downstream `infra` workspace crate sits
    # between `src` and the external target, encapsulating that external
    # dependency closure (`neha-space -> neha-ssh -> russh -> ssh-key ->
    # argon2`). Starting every source crate tainted ensures an `infra` source's
    # own direct/external closure (`infra_src -> ext_helper -> forbidden_ext`)
    # is still caught while downstream `infra` crates clear taint. Report each
    # target once per source with the shortest reported chain.
    for src, (forbidden, guidance) in sorted(forbidden_crate_deps.items()):
        start = id_by_name.get(src)
        if start is None:
            continue
        rel = paths.get(src, f"crates/{src}/Cargo.toml")
        start_state = (start, True)
        visited_states: set[tuple[str, bool]] = {start_state}
        parent_state: dict[tuple[str, bool], tuple[str, bool]] = {}
        queue: deque[tuple[str, bool]] = deque([start_state])
        reported_forbidden: set[str] = set()

        def state_chain(state: tuple[str, bool]) -> str:
            chain = [pkg_name.get(state[0], state[0])]
            walk = state
            while walk in parent_state:
                walk = parent_state[walk]
                chain.append(pkg_name.get(walk[0], walk[0]))
            chain.reverse()
            return " -> ".join(chain)

        while queue:
            state = queue.popleft()
            cur, tainted = state
            for nxt in adj.get(cur, []):
                is_workspace = nxt in workspace_ids
                if is_workspace:
                    nxt_name = pkg_name.get(nxt, nxt)
                    next_tainted = arch.get(nxt_name, ("", False, False))[0] != "infra"
                else:
                    next_tainted = tainted
                nxt_state = (nxt, next_tainted)
                if nxt_state in visited_states:
                    continue
                visited_states.add(nxt_state)
                parent_state[nxt_state] = state
                nxt_name = pkg_name.get(nxt, nxt)
                if nxt_name in forbidden and nxt_name not in reported_forbidden:
                    if is_workspace or next_tainted:
                        reported_forbidden.add(nxt_name)
                        problems.append(
                            f"{rel}: forbidden transitive dependency `{nxt_name}` "
                            f"({guidance}) (via {state_chain(nxt_state)})"
                        )
                queue.append(nxt_state)

    return problems


def check_workspace_metadata(
    root: Path,
    manifests: dict[str, tuple[str, dict[str, object]]],
    arch: dict[str, tuple[str, bool, bool]],
    layer_allowlist: frozenset[tuple[str, str]] = WORKSPACE_LAYER_ALLOWLIST,
) -> list[str]:
    completed = subprocess.run(
        ["cargo", "metadata", "--format-version=1", "--locked", "--all-features"],
        cwd=root,
        capture_output=True,
        text=True,
        check=False,
    )
    if completed.returncode != 0:
        err = (completed.stderr or completed.stdout).strip()
        return [
            f"`cargo metadata --format-version=1 --locked --all-features` failed: {err}"
        ]
    manifest_paths = {name: rel for name, (rel, _) in manifests.items()}
    return check_metadata_graph(
        json.loads(completed.stdout),
        arch,
        layer_allowlist,
        manifest_paths=manifest_paths,
    )


def check_crate_deps(
    root: Path,
    manifests: dict[str, tuple[str, dict[str, object]]] | None = None,
    workspace_renames: dict[str, str] | None = None,
) -> list[str]:
    problems: list[str] = []
    if manifests is None:
        manifests, _ = load_workspace_manifests(root)
    if workspace_renames is None:
        workspace_renames = _workspace_dep_renames(root)
    for crate_name, (forbidden, guidance) in FORBIDDEN_CRATE_DEPS.items():
        entry = manifests.get(crate_name)
        if entry is None:
            continue
        rel, data = entry
        deps = _manifest_deps(data, workspace_renames)
        for bad in sorted(deps & forbidden):
            problems.append(f"{rel}: forbidden dependency `{bad}` ({guidance})")
    for crate_name, guidance in FORBIDDEN_SIBLING_CRATE_DEPS.items():
        entry = manifests.get(crate_name)
        if entry is None:
            continue
        rel, data = entry
        sibling_crates = set(manifests) - {crate_name}
        deps = _manifest_deps(data, workspace_renames)
        for bad in sorted(deps & sibling_crates):
            problems.append(f"{rel}: forbidden dependency `{bad}` ({guidance})")
    return problems


def check_control_plane_isolation(
    root: Path, *, _cache: _ScanCache | None = None
) -> list[str]:
    problems: list[str] = []
    cp_dir = root / "crates" / "neha-host" / "src" / "control_plane"
    if not cp_dir.is_dir():
        return problems
    src_dir = root / "crates" / "neha-host" / "src"
    test_only = (
        _cache.test_only_files(src_dir)
        if _cache is not None
        else collect_test_only_files(src_dir)
    )
    cp_files = (
        _cache.rs_files(cp_dir)
        if _cache is not None
        else sorted(cp_dir.rglob("*.rs"))
    )
    for path in cp_files:
        if is_test_path(path, src_dir, test_only):
            continue
        cleaned, _ = (
            _cache.stripped_no_strings(path)
            if _cache is not None
            else strip_cfg_test_items(
                strip_comments_and_strings(path.read_text(encoding="utf-8"))
            )
        )
        rel = path.relative_to(root).as_posix()
        rel_in_src = path.relative_to(src_dir)
        super_hops = len(rel_in_src.parts) - (1 if rel_in_src.name == "mod.rs" else 0)
        for lineno, target in extract_root_targets(cleaned, super_hops):
            if target == "runtime":
                problems.append(
                    f"{rel}:{lineno}: control_plane must not reference `crate::runtime` "
                    f"(move Space lifecycle calls to `neha_deployment::runtime` behind `neha_space::seam`)"
                )
        for lineno, line in enumerate(cleaned.splitlines(), 1):
            for pattern, name in CONTROL_PLANE_FORBIDDEN_SYMBOLS:
                if pattern.search(line):
                    problems.append(
                        f"{rel}:{lineno}: control_plane must not reference `{name}` "
                        f"(move Space lifecycle calls to `neha_deployment::runtime` behind `neha_space::seam`)"
                    )
    return problems


def parse_neha_space_tiers(
    lib_path: Path, *, _cache: _ScanCache | None = None
) -> tuple[dict[str, int], list[str]]:
    raw = _cache.raw_text(lib_path) if _cache is not None else lib_path.read_text(encoding="utf-8")
    # Extract `// Tier N` markers by line number from raw source, while tracking
    # brace depth and top-level `mod` declarations on comment/string/cfg-stripped code.
    tier_by_line: dict[int, int] = {}
    for lineno, line in enumerate(raw.splitlines(), 1):
        tier_match = re.match(r"^\s*//\s*Tier\s+(\d+)\b", line)
        if tier_match:
            tier_by_line[lineno] = int(tier_match.group(1))

    cleaned, _ = (
        _cache.stripped_no_strings(lib_path)
        if _cache is not None
        else strip_cfg_test_items(strip_comments_and_strings(raw))
    )
    tiers: dict[str, int] = {}
    problems: list[str] = []
    current_tier = 0
    depth = 0
    for lineno, line in enumerate(cleaned.splitlines(), 1):
        if depth == 0 and lineno in tier_by_line:
            tier = tier_by_line[lineno]
            if tier not in VALID_NEHA_SPACE_TIERS:
                problems.append(
                    f"crates/neha-space/src/lib.rs:{lineno}: invalid tier `// Tier {tier}` "
                    "(neha-space uses 3 tiers: 1=base, 2=subsystems, 3=app)"
                )
                current_tier = -1
            else:
                current_tier = tier
        if depth == 0:
            mod_match = re.match(
                r"^\s*(?:pub(?:\([^)]*\))?\s+)?mod\s+([a-z0-9_]+)\s*(?:;|\{)",
                line,
            )
            if mod_match:
                name = mod_match.group(1)
                if current_tier == 0:
                    problems.append(
                        f"crates/neha-space/src/lib.rs:{lineno}: top-level module `{name}` "
                        "must sit under a `// Tier 1`..`// Tier 3` header"
                    )
                elif current_tier > 0:
                    tiers[name] = current_tier
        depth += line.count("{") - line.count("}")
    return tiers, problems


def check_neha_space_layering(
    root: Path,
    allowlist: frozenset[tuple[str, str]] = NEHA_SPACE_UPWARD_ALLOWLIST,
    *,
    _cache: _ScanCache | None = None,
) -> list[str]:
    problems: list[str] = []
    src_dir = root / "crates" / "neha-space" / "src"
    lib_path = src_dir / "lib.rs"
    if not lib_path.exists():
        return problems

    tiers, tier_problems = parse_neha_space_tiers(lib_path, _cache=_cache)
    problems.extend(tier_problems)
    space_manifest_path = root / "crates" / "neha-space" / "Cargo.toml"
    space_manifest: dict[str, object] = {}
    if space_manifest_path.exists():
        loaded = tomllib.loads(space_manifest_path.read_text(encoding="utf-8"))
        if isinstance(loaded, dict):
            space_manifest = loaded
    workspace_renames = _workspace_dep_renames(root)
    vault_idents = sorted(
        _renamed_dep_identifiers(space_manifest, workspace_renames, "neha-vault")
    )
    bot_idents = sorted(
        _renamed_dep_identifiers(space_manifest, workspace_renames, "neha-bot")
    )
    test_only = (
        _cache.test_only_files(src_dir)
        if _cache is not None
        else collect_test_only_files(src_dir)
    )
    seen_allowlisted: set[tuple[str, str]] = set()
    rs_files = (
        _cache.rs_files(src_dir)
        if _cache is not None
        else sorted(src_dir.rglob("*.rs"))
    )

    for path in rs_files:
        rel_in_src = path.relative_to(src_dir)
        if rel_in_src.parts[0] == "lib.rs":
            continue
        if is_test_path(path, src_dir, test_only):
            continue
        src_mod = (
            rel_in_src.parts[0][:-3]
            if len(rel_in_src.parts) == 1
            else rel_in_src.parts[0]
        )
        if src_mod not in tiers:
            continue
        src_tier = tiers[src_mod]
        cleaned, _ = (
            _cache.stripped_no_strings(path)
            if _cache is not None
            else strip_cfg_test_items(
                strip_comments_and_strings(path.read_text(encoding="utf-8"))
            )
        )
        rel = path.relative_to(root).as_posix()
        super_hops = len(rel_in_src.parts) - (1 if rel_in_src.name == "mod.rs" else 0)
        vault_blocked = src_tier < 3 or (
            src_mod in ISOLATED_T3_MODULES and src_mod != "vault"
        )
        if vault_blocked:
            vault_lines = sorted(
                {
                    lineno
                    for ident in vault_idents
                    for lineno in extract_external_crate_lines(cleaned, ident)
                }
            )
            for lineno in vault_lines:
                problems.append(
                    f"{rel}:{lineno}: `{src_mod}` must not import `neha_vault` "
                    "(only Tier 3 app modules outside `board` may access Vault)"
                )
        if src_tier < 3 or src_mod == "vault":
            bot_lines = sorted(
                {
                    lineno
                    for ident in bot_idents
                    for lineno in extract_external_crate_lines(cleaned, ident)
                }
            )
            for lineno in bot_lines:
                problems.append(
                    f"{rel}:{lineno}: `{src_mod}` must not import `neha_bot` "
                    "(Tier 1-2 modules and `vault` stay below `neha-bot`; route Bot work through Tier 3 app)"
                )
        reported_edges: set[tuple[str, str]] = set()
        for lineno, dst_mod in extract_root_targets(cleaned, super_hops):
            if dst_mod not in tiers or dst_mod == src_mod:
                continue
            dst_tier = tiers[dst_mod]
            edge = (rel, dst_mod)

            if (src_mod, dst_mod) in NEHA_SPACE_FORBIDDEN_T3_EDGES:
                if edge not in reported_edges:
                    reported_edges.add(edge)
                    problems.append(
                        f"{rel}:{lineno}: Tier 3 `{src_mod}` must not import `{dst_mod}` "
                        f"(`{src_mod} -> {dst_mod}` is a forbidden Tier-3 spine edge; "
                        "the spine is space -> server -> commands -> {board, vault})"
                    )
                continue

            if dst_mod == "board" and (
                src_tier < 3 or src_mod in ISOLATED_T3_MODULES
            ):
                problems.append(
                    f"{rel}:{lineno}: Tier {src_tier} `{src_mod}` must not import `board` "
                    "(only Tier 3 app orchestration modules may call `board`; use `ProjectedStore`'s commit reactor)"
                )
                continue

            if dst_mod == "vault" and vault_blocked:
                problems.append(
                    f"{rel}:{lineno}: `{src_mod}` must not import `vault` "
                    "(only Tier 3 app modules outside `board` may access Vault)"
                )
                continue

            if src_mod in ISOLATED_T3_MODULES and dst_tier >= 3:
                problems.append(
                    f"{rel}:{lineno}: isolated Tier 3 leaf `{src_mod}` must not import Tier {dst_tier} `{dst_mod}` "
                    "(isolated leaves stay below Tier 3 app orchestration; invert via Tier 1-2 or move coordination to Tier 3)"
                )
                continue

            if dst_tier > src_tier:
                if edge in allowlist:
                    seen_allowlisted.add(edge)
                elif edge not in reported_edges:
                    reported_edges.add(edge)
                    problems.append(
                        f"{rel}:{lineno}: Tier {src_tier} `{src_mod}` must not depend upward on Tier {dst_tier} `{dst_mod}` "
                        f"(invert via a Tier <= {src_tier} seam or move coordination to Tier 3)"
                    )

    for stale_file, stale_dst in sorted(allowlist - seen_allowlisted):
        problems.append(
            f"scripts/check_arch.py: stale NEHA_SPACE_UPWARD_ALLOWLIST entry "
            f"({stale_file!r}, {stale_dst!r}) — edge is gone, delete it to tighten the ratchet"
        )

    return problems


def check_no_information_schema(
    root: Path,
    allowlist: frozenset[str] = INFORMATION_SCHEMA_ALLOWLIST,
    *,
    _cache: _ScanCache | None = None,
) -> list[str]:
    """Reject `information_schema.` queries in production PostgreSQL code."""
    problems: list[str] = []
    seen_allowlisted: set[str] = set()
    for crate in INFORMATION_SCHEMA_SCAN_CRATES:
        src_dir = root / "crates" / crate / "src"
        if not src_dir.is_dir():
            continue
        rs_files = (
            _cache.rs_files(src_dir)
            if _cache is not None
            else sorted(src_dir.rglob("*.rs"))
        )
        candidates: list[tuple[Path, str]] = []
        for path in rs_files:
            raw = (
                _cache.raw_text(path)
                if _cache is not None
                else path.read_text(encoding="utf-8")
            )
            if "information_schema" in raw.lower():
                candidates.append((path, raw))
        if not candidates:
            continue
        test_only = (
            _cache.test_only_files(src_dir)
            if _cache is not None
            else collect_test_only_files(src_dir)
        )
        for path, raw in candidates:
            if is_test_path(path, src_dir, test_only):
                continue
            cleaned, _ = strip_cfg_test_items(
                strip_comments_and_strings(raw, preserve_strings=True)
            )
            rel = path.relative_to(root).as_posix()
            starts = _line_starts(cleaned)
            for match in INFORMATION_SCHEMA_RE.finditer(cleaned):
                if rel in allowlist:
                    seen_allowlisted.add(rel)
                    continue
                lineno = _line_of(starts, match.start())
                problems.append(
                    f"{rel}:{lineno}: production code must not query `information_schema.`; "
                    "use `pg_catalog` (`pg_class`, `pg_attribute`, `pg_namespace`, `pg_attrdef`) "
                    "and the existing privilege-aware helpers in "
                    "`neha_record_sql::postgres::schema` (`table_exists`, `existing_tables`, "
                    "`column_exists`)"
                )

    for stale in sorted(allowlist - seen_allowlisted):
        problems.append(
            f"scripts/check_arch.py: stale INFORMATION_SCHEMA_ALLOWLIST entry {stale!r} — "
            "no production `information_schema.` reference remains, delete it to tighten the ratchet"
        )
    return problems


def run_checks(
    root: Path,
    allowlist: frozenset[tuple[str, str]] = NEHA_SPACE_UPWARD_ALLOWLIST,
    layer_allowlist: frozenset[tuple[str, str]] = WORKSPACE_LAYER_ALLOWLIST,
    *,
    with_metadata: bool = False,
    information_schema_allowlist: frozenset[str] = INFORMATION_SCHEMA_ALLOWLIST,
) -> list[str]:
    problems: list[str] = []
    cache = _ScanCache()
    manifests, arch, workspace_renames, layer_problems = check_workspace_layers(
        root, layer_allowlist
    )
    problems.extend(layer_problems)
    if with_metadata:
        problems.extend(
            check_workspace_metadata(root, manifests, arch, layer_allowlist)
        )
    problems.extend(check_crate_deps(root, manifests, workspace_renames))
    problems.extend(check_control_plane_isolation(root, _cache=cache))
    problems.extend(check_neha_space_layering(root, allowlist, _cache=cache))
    problems.extend(
        check_no_information_schema(root, information_schema_allowlist, _cache=cache)
    )
    return problems


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--root", type=Path, default=ROOT)
    parser.add_argument(
        "--with-metadata",
        action="store_true",
        help="Also run `cargo metadata --all-features` to verify transitive layer and heavy-I/O purity.",
    )
    args = parser.parse_args(argv)
    root = args.root.resolve()
    problems = run_checks(root, with_metadata=args.with_metadata)
    if problems:
        print(f"{len(problems)} architecture violation(s):")
        for problem in problems:
            print(f"  {problem}")
        return 1
    print("architecture checks passed")
    return 0


if __name__ == "__main__":
    sys.exit(main())
