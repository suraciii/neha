#!/usr/bin/env python3
"""Enforce Rust workspace crate boundaries and internal module layering.

Checks five deterministic invariants over `crates/` with zero Rust compilation:
1. Workspace Cargo.toml dependency boundaries between crates (including renamed packages).
2. `neha-host::control_plane` never references runtime/Space handles.
3. `neha-space::board` is imported only from Tier 5 (`commands`, `dispatch`,
   `server`, `space`).
4. `neha-space::vault` is never imported by Tier 1 (`shared`), Computer/SSH,
   Billing, or Board modules.
5. `neha-space` 5-tier FSD layering parsed from `crates/neha-space/src/lib.rs`
   (`// Tier 1` .. `// Tier 5`) with a strict shrinking ratchet for existing
   upward edges (both new upward edges and stale allowlist entries fail).
"""

from __future__ import annotations

import argparse
import bisect
import re
import sys
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent

FORBIDDEN_CRATE_DEPS: dict[str, tuple[set[str], str]] = {
    "neha": (
        {
            "neha-space-api",
            "neha-host-api",
            "neha-loop",
            "neha-channel",
            "neha-mcp",
            "neha-space",
            "neha-host",
            "neha-gateway",
            "neha-supervisor-docker",
            "neha-supervisor-k8s",
            "neha-computer",
            "neha-app",
            "neha-wire",
        },
        "keep `neha` pure domain/record/wire types with zero sibling crate dependencies",
    ),
    "neha-space": (
        {
            "neha-host",
            "neha-host-api",
            "neha-gateway",
            "neha-supervisor-docker",
            "neha-supervisor-k8s",
            "webauthn-rs",
            "argon2",
            "kube",
        },
        "keep `neha-space` strictly below Control Plane, Gateway, and Kubernetes RBAC; use `neha_space::seam`",
    ),
    "neha-computer": (
        {"neha-space", "neha-host", "neha-gateway", "neha-mcp"},
        "keep `neha-computer` isolated from Space, Control Plane, Gateway, and MCP",
    ),
    "neha-supervisor-docker": (
        {"neha-space", "neha-host"},
        "keep Docker Supervisor decoupled from Space and Control Plane runtimes",
    ),
    "neha-supervisor-k8s": (
        {"neha-space", "neha-host"},
        "keep Kubernetes Supervisor decoupled from Space and Control Plane runtimes",
    ),
}

CONTROL_PLANE_FORBIDDEN_SYMBOLS = (
    (re.compile(r"\bSpaceServer\b"), "SpaceServer"),
    (re.compile(r"\bHostedSpace\b"), "HostedSpace"),
    (re.compile(r"\bOpeningSpace\b"), "OpeningSpace"),
    (re.compile(r"\bDeploymentRuntime\b"), "DeploymentRuntime"),
)

VAULT_FORBIDDEN_T2_MODULES = {
    "billing",
    "compute_meter",
    "computer",
    "computer_link",
    "remote",
    "screens",
    "ssh",
    "workers",
}

# Shrinking ratchet of existing production upward edges (and the single
# `billing -> workers` cycle) in `crates/neha-space/src/`. Never add new entries
# here; remove an entry in the same PR that removes the edge (stale entries fail).
NEHA_SPACE_UPWARD_ALLOWLIST: frozenset[tuple[str, str]] = frozenset({
    ("crates/neha-space/src/billing.rs", "workers"),
    ("crates/neha-space/src/bot/automation.rs", "commands"),
    ("crates/neha-space/src/bot/automation.rs", "server"),
    ("crates/neha-space/src/bot/automation/commands.rs", "commands"),
    ("crates/neha-space/src/bot/commands/approvals.rs", "commands"),
    ("crates/neha-space/src/bot/commands/bots.rs", "commands"),
    ("crates/neha-space/src/bot/commands/bots.rs", "server"),
    ("crates/neha-space/src/bot/commands/memory.rs", "commands"),
    ("crates/neha-space/src/bot/commands/questions.rs", "commands"),
    ("crates/neha-space/src/bot/commands/runs.rs", "commands"),
    ("crates/neha-space/src/bot/commands/runs/execution.rs", "commands"),
    ("crates/neha-space/src/bot/commands/runs/mcp.rs", "commands"),
    ("crates/neha-space/src/bot/commands/runs/read.rs", "commands"),
    ("crates/neha-space/src/bot/commands/runs/recovery.rs", "commands"),
    ("crates/neha-space/src/bot/commands/runs/redaction.rs", "commands"),
    ("crates/neha-space/src/bot/commands/runs/runtime.rs", "commands"),
    ("crates/neha-space/src/bot/commands/subagents.rs", "commands"),
    ("crates/neha-space/src/bot/expiry.rs", "commands"),
    ("crates/neha-space/src/bot/management.rs", "commands"),
    ("crates/neha-space/src/bot/process_sessions.rs", "commands"),
    ("crates/neha-space/src/bot/run/canvas.rs", "commands"),
    ("crates/neha-space/src/bot/run/execute.rs", "server"),
    ("crates/neha-space/src/bot/run/journal.rs", "commands"),
    ("crates/neha-space/src/bot/run/journal.rs", "server"),
    ("crates/neha-space/src/bot/run/lifecycle.rs", "commands"),
    ("crates/neha-space/src/bot/run/lifecycle.rs", "server"),
    ("crates/neha-space/src/bot/run/queue.rs", "commands"),
    ("crates/neha-space/src/channel/api.rs", "server"),
    ("crates/neha-space/src/channel/inbound.rs", "commands"),
    ("crates/neha-space/src/channel/inbound.rs", "server"),
    ("crates/neha-space/src/channel/outbound.rs", "server"),
    ("crates/neha-space/src/config.rs", "workers"),
    ("crates/neha-space/src/remote.rs", "bot"),
    ("crates/neha-space/src/screens.rs", "server"),
    ("crates/neha-space/src/screens/control.rs", "server"),
    ("crates/neha-space/src/state/runtime.rs", "bot"),
    ("crates/neha-space/src/store/channel.rs", "channel"),
    ("crates/neha-space/src/transport.rs", "model"),
    ("crates/neha-space/src/transport.rs", "workers"),
    ("crates/neha-space/src/workers.rs", "server"),
})

CFG_START_RE = re.compile(r"#\[\s*cfg\s*\(")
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


def strip_comments_and_strings(src: str) -> str:
    """Blank Rust comments and non-cfg string contents, preserving line numbers."""
    out: list[str] = []
    i = 0
    n = len(src)
    while i < n:
        c = src[i]
        if c == "/" and i + 1 < n and src[i + 1] == "/":
            end = src.find("\n", i)
            if end == -1:
                break
            out.append("\n")
            i = end + 1
            continue
        if c == "/" and i + 1 < n and src[i + 1] == "*":
            depth = 1
            i += 2
            while i < n and depth > 0:
                if src[i] == "/" and i + 1 < n and src[i + 1] == "*":
                    depth += 1
                    i += 2
                elif src[i] == "*" and i + 1 < n and src[i + 1] == "/":
                    depth -= 1
                    i += 2
                else:
                    if src[i] == "\n":
                        out.append("\n")
                    i += 1
            out.append(" ")
            continue
        # Preserve only #[cfg(...)] attributes intact (respecting strings inside).
        if c == "#" and i + 1 < n and src[i + 1] == "[" and CFG_START_RE.match(src, i):
            end = _scan_bracketed(src, i + 1)
            out.append(src[i:end])
            i = end
            continue
        # Raw strings r#"..."# and br#"..."#
        if c in ("r", "b") and (i == 0 or not (src[i - 1].isalnum() or src[i - 1] == "_")):
            j = i + 1
            if c == "b" and j < n and src[j] == "r":
                j += 1
            if c == "r" or (c == "b" and j > i + 1):
                hashes = 0
                while j < n and src[j] == "#":
                    hashes += 1
                    j += 1
                if j < n and src[j] == '"':
                    j += 1
                    needle = '"' + "#" * hashes
                    end = src.find(needle, j)
                    if end == -1:
                        break
                    out.append('"' + ("\n" * src[i : end + len(needle)].count("\n")) + '"')
                    i = end + len(needle)
                    continue
        if c == '"':
            end = _scan_quoted(src, i)
            out.append('"' + ("\n" * src[i:end].count("\n")) + '"')
            i = end
            continue
        # Character literals including '\'' and '\u{1234}' so '"' never opens a string.
        if c == "'" and i + 2 < n:
            if src[i + 1] == "\\" and i + 3 < n:
                # Skip the backslash and escaped char (handles '\'' without stopping early).
                k = i + 3
                while k < n and src[k] != "'" and src[k] != "\n":
                    k += 1
                if k < n and src[k] == "'":
                    out.append("' '")
                    i = k + 1
                    continue
            elif src[i + 2] == "'":
                out.append("' '")
                i = i + 3
                continue
        out.append(c)
        i += 1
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
    out = list(src)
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
        for k in range(match.start(), pos):
            if out[k] != "\n":
                out[k] = " "
        i = pos
    return "".join(out), test_mods


def collect_test_only_files(src_dir: Path) -> set[Path]:
    """Find files reachable solely through test-only #[cfg(...)] `mod <name>;`."""
    test_files: set[Path] = set()
    for path in sorted(src_dir.rglob("*.rs")):
        cleaned = strip_comments_and_strings(path.read_text(encoding="utf-8"))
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


def extract_root_targets(src: str, include_super: bool) -> list[tuple[int, str]]:
    """Extract `(line, module_name)` referenced via `crate::` (and `super::` at depth 1).

    Handles multi-line and nested `crate::{a::{x, y}, b::z}` group imports.
    """
    starts = _line_starts(src)
    found: list[tuple[int, str]] = []
    prefix_re = re.compile(r"\b(?:crate|super)::" if include_super else r"\bcrate::")
    n = len(src)
    for match in prefix_re.finditer(src):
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


def check_crate_deps(root: Path) -> list[str]:
    problems: list[str] = []
    crates_dir = root / "crates"
    if not crates_dir.is_dir():
        return problems
    for crate_name, (forbidden, guidance) in FORBIDDEN_CRATE_DEPS.items():
        manifest = crates_dir / crate_name / "Cargo.toml"
        if not manifest.exists():
            continue
        data = tomllib.loads(manifest.read_text(encoding="utf-8"))
        deps: set[str] = set()

        def add_table(table: object) -> None:
            if not isinstance(table, dict):
                return
            for key, spec in table.items():
                deps.add(key)
                if isinstance(spec, dict) and isinstance(spec.get("package"), str):
                    deps.add(spec["package"])

        add_table(data.get("dependencies"))
        for target_cfg in data.get("target", {}).values():
            if isinstance(target_cfg, dict):
                add_table(target_cfg.get("dependencies"))

        for bad in sorted(deps & forbidden):
            problems.append(
                f"crates/{crate_name}/Cargo.toml: forbidden dependency `{bad}` ({guidance})"
            )
    return problems


def check_control_plane_isolation(root: Path) -> list[str]:
    problems: list[str] = []
    cp_dir = root / "crates" / "neha-host" / "src" / "control_plane"
    if not cp_dir.is_dir():
        return problems
    src_dir = root / "crates" / "neha-host" / "src"
    test_only = collect_test_only_files(src_dir)
    for path in sorted(cp_dir.rglob("*.rs")):
        if is_test_path(path, src_dir, test_only):
            continue
        cleaned, _ = strip_cfg_test_items(
            strip_comments_and_strings(path.read_text(encoding="utf-8"))
        )
        rel = path.relative_to(root).as_posix()
        rel_in_src = path.relative_to(src_dir)
        include_super = len(rel_in_src.parts) == 2 and rel_in_src.name == "mod.rs"
        for lineno, target in extract_root_targets(cleaned, include_super):
            if target == "runtime":
                problems.append(
                    f"{rel}:{lineno}: control_plane must not reference `crate::runtime` "
                    f"(move Space lifecycle calls to `neha_host::runtime` behind `neha_space::seam`)"
                )
        for lineno, line in enumerate(cleaned.splitlines(), 1):
            for pattern, name in CONTROL_PLANE_FORBIDDEN_SYMBOLS:
                if pattern.search(line):
                    problems.append(
                        f"{rel}:{lineno}: control_plane must not reference `{name}` "
                        f"(move Space lifecycle calls to `neha_host::runtime` behind `neha_space::seam`)"
                    )
    return problems


def parse_neha_space_tiers(lib_path: Path) -> tuple[dict[str, int], list[str]]:
    raw = lib_path.read_text(encoding="utf-8")
    # Extract `// Tier N` markers by line number from raw source, while tracking
    # brace depth and top-level `mod` declarations on comment/string/cfg-stripped code.
    tier_by_line: dict[int, int] = {}
    for lineno, line in enumerate(raw.splitlines(), 1):
        tier_match = re.match(r"^\s*//\s*Tier\s+(\d+)\b", line)
        if tier_match:
            tier_by_line[lineno] = int(tier_match.group(1))

    cleaned, _ = strip_cfg_test_items(strip_comments_and_strings(raw))
    tiers: dict[str, int] = {}
    problems: list[str] = []
    current_tier = 0
    depth = 0
    for lineno, line in enumerate(cleaned.splitlines(), 1):
        if depth == 0 and lineno in tier_by_line:
            current_tier = tier_by_line[lineno]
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
                        f"must sit under a `// Tier N` header"
                    )
                else:
                    tiers[name] = current_tier
        depth += line.count("{") - line.count("}")
    return tiers, problems


def check_neha_space_layering(
    root: Path,
    allowlist: frozenset[tuple[str, str]] = NEHA_SPACE_UPWARD_ALLOWLIST,
) -> list[str]:
    problems: list[str] = []
    src_dir = root / "crates" / "neha-space" / "src"
    lib_path = src_dir / "lib.rs"
    if not lib_path.exists():
        return problems

    tiers, tier_problems = parse_neha_space_tiers(lib_path)
    problems.extend(tier_problems)
    test_only = collect_test_only_files(src_dir)
    seen_allowlisted: set[tuple[str, str]] = set()

    for path in sorted(src_dir.rglob("*.rs")):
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
        cleaned, _ = strip_cfg_test_items(
            strip_comments_and_strings(path.read_text(encoding="utf-8"))
        )
        rel = path.relative_to(root).as_posix()
        include_super = len(rel_in_src.parts) == 1 or (
            len(rel_in_src.parts) == 2 and rel_in_src.name == "mod.rs"
        )
        reported_edges: set[tuple[str, str]] = set()
        for lineno, dst_mod in extract_root_targets(cleaned, include_super):
            if dst_mod not in tiers or dst_mod == src_mod:
                continue
            dst_tier = tiers[dst_mod]
            edge = (rel, dst_mod)

            if dst_mod == "board" and src_tier < 5:
                problems.append(
                    f"{rel}:{lineno}: Tier {src_tier} `{src_mod}` must not import `board` "
                    f"(only Tier 5 app modules may call `board`; use `ProjectedStore`'s commit reactor)"
                )
                continue

            if dst_mod == "vault" and (
                src_tier == 1 or src_mod in VAULT_FORBIDDEN_T2_MODULES or src_mod == "board"
            ):
                problems.append(
                    f"{rel}:{lineno}: `{src_mod}` must not import `vault` "
                    f"(SSH credentials live in `space_secrets`, and Billing/Board stay Vault-free)"
                )
                continue

            is_cycle = src_mod == "billing" and dst_mod == "workers"
            if dst_tier > src_tier or is_cycle:
                if edge in allowlist:
                    seen_allowlisted.add(edge)
                elif edge not in reported_edges:
                    reported_edges.add(edge)
                    reason = (
                        "`billing` must not depend on `workers` (breaks Billing Law 6)"
                        if is_cycle
                        else f"Tier {src_tier} `{src_mod}` must not depend upward on Tier {dst_tier} `{dst_mod}`"
                    )
                    problems.append(
                        f"{rel}:{lineno}: {reason} "
                        f"(invert via a Tier <= {src_tier} seam or move coordination to Tier 5)"
                    )

    for stale_file, stale_dst in sorted(allowlist - seen_allowlisted):
        problems.append(
            f"scripts/check_arch.py: stale NEHA_SPACE_UPWARD_ALLOWLIST entry "
            f"({stale_file!r}, {stale_dst!r}) — edge is gone, delete it to tighten the ratchet"
        )

    return problems


def run_checks(
    root: Path,
    allowlist: frozenset[tuple[str, str]] = NEHA_SPACE_UPWARD_ALLOWLIST,
) -> list[str]:
    problems: list[str] = []
    problems.extend(check_crate_deps(root))
    problems.extend(check_control_plane_isolation(root))
    problems.extend(check_neha_space_layering(root, allowlist))
    return problems


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--root", type=Path, default=ROOT)
    args = parser.parse_args(argv)
    root = args.root.resolve()
    problems = run_checks(root)
    if problems:
        print(f"{len(problems)} architecture violation(s):")
        for problem in problems:
            print(f"  {problem}")
        return 1
    print("architecture checks passed")
    return 0


if __name__ == "__main__":
    sys.exit(main())
