#!/usr/bin/env python3
"""Enforce Rust test-hygiene, watch-channel, advisory-lock, and dev-dependency invariants across `crates/`.

Checks five deterministic invariants with zero Rust compilation, reusing the
Rust comment/string/cfg scanner in `scripts/check_arch.py`:

1. **No new unkeyed mutable global test `static`s**:
   Flags test-scoped `static` declarations whose type carries interior
   mutability or synchronization primitives (`Mutex`, `RwLock`, `Atomic*`,
   `Cell`, `RefCell`, `UnsafeCell`, `Notify`, `Barrier`, `Semaphore`, `Once`,
   `broadcast::Sender`, `watch::Sender`, `mpsc::Sender`) or `static mut`,
   unless keyed by an identifier collection (`HashMap`, `HashSet`, `BTreeMap`,
   `BTreeSet`). Exempts `thread_local!`, `tokio::task_local!`, immutable
   `static`s, and read-only `OnceLock`/`LazyLock`/`OnceCell` over immutable `T`.

2. **No new production `#[cfg(not(...test...))]` / `cfg!(...test...)` timing,
   durability, or security-cost splits**:
   Flags non-test production items or statements gated on a test predicate that
   touch timing, durability, or security-cost tokens (`Duration`,
   `SQLITE_SYNCHRONOUS`, `SqliteSynchronous`, `sync_all`, `sync_data`,
   `Argon2`, `Params::new`, `allow_loopback`, `allow_private_endpoints`).
   Benign no-op pause stubs and visibility re-exports are ignored.

3. **No `.send(...)` on dropped-receiver `tokio::sync::watch::channel` senders**:
   Across `crates/*/{src,tests}/**/*.rs`, when a `watch::channel` immediately
   drops its initial `Receiver` (`watch::channel(...).0` or
   `let (tx, _) = watch::channel(...)`), calling `.send(...)` fails without
   storing the value whenever `receiver_count() == 0`. Call `.send_replace(...)`
   instead (zero allowlist).

4. **No raw PostgreSQL advisory lock literals outside the central registry**:
   Across `crates/*/{src,tests}/**/*.rs` (excluding
   `crates/neha-sql/src/advisory_locks.rs`), forbids raw `734_220_xxx` /
   `734220xxx` numeric literals in both Rust code and SQL string literals
   (comments stripped, zero allowlist). Define and reference a named constant
   in `crates/neha-sql/src/advisory_locks.rs` instead.

5. **No PostgreSQL or direct SQLx `[dev-dependencies]`**:
   Across `crates/*/Cargo.toml` (including `[target.*.dev-dependencies]`),
   forbids any dev-dependency whose `features` list contains `"postgres"` or
   that directly depends on `sqlx` or a `sqlx-*` subcrate; unreadable or
   malformed manifests fail closed. Cargo cannot mark dev-dependencies
   optional, so an unconditional PostgreSQL dev-dependency leaks
   `sqlx-postgres` into default-feature test builds; remove the feature and
   gate the test-only dependency behind an explicit non-default feature
   instead. Non-SQL-boundary crates must access the database through the
   `neha-sql` / `neha-record-sql` helper layer and never add direct `sqlx` in
   any dependency section; only `NORMAL_SQLX_ALLOWED_CRATES` may gate optional
   `sqlx` behind an explicit non-default feature. Existing SQLite-only direct
   `sqlx` dev-dependencies are grandfathered through the shrinking exact-match
   `DEV_DEP_SQLX_ALLOWLIST` (exact `sqlx` package only; `sqlx-*` subcrates and
   the `postgres` feature are never allowlisted).

Checks 1, 2, and the check-5 SQLx allowlist enforce shrinking exact-match
allowlists: any new violation fails and any stale allowlist entry fails so the
ratchets only tighten.
"""

from __future__ import annotations

import argparse
import re
import sys
import tomllib
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from check_arch import (  # noqa: E402
    CFG_START_RE,
    ITEM_START_RE,
    ROOT,
    _ScanCache,
    _line_of,
    _line_starts,
    _scan_bracketed,
    _scan_parenthesized,
    _scan_quoted,
    _skip_attributes,
    _split_top_level_commas,
    collect_test_only_files,
    is_test_cfg,
    is_test_path,
    strip_cfg_test_items,
    strip_comments_and_strings,
)

# Shrinking exact-match allowlist of unkeyed mutable global test `static`s
# (`(workspace_relative_path, static_name)`). All `crates/*/src/` statics have
# been eliminated; only two process-wide external-boundary integration-test
# locks remain under `crates/*/tests/`. Never add new entries; delete each entry
# in the PR that eliminates the static (stale entries fail).
UNKEYED_TEST_STATIC_ALLOWLIST: frozenset[tuple[str, str]] = frozenset(
    {
        # Black-box OS child-process environment inheritance tests.
        ("crates/neha-computer/tests/it/main.rs", "LOCK"),
        # Process-wide C FFI Android bridge singleton.
        ("crates/neha-p2p-ffi/tests/it/main.rs", "BRIDGE_LOCK"),
    }
)

# Locked empty allowlist for production `#[cfg(not(...test...))]` /
# `cfg!(...test...)` timing, durability, and security-cost splits.
# All legacy splits have been replaced with explicit `Clock` / config fields;
# never add entries back.
PRODUCTION_TEST_SPLIT_ALLOWLIST: frozenset[tuple[str, str]] = frozenset()

LOCAL_MACRO_RE = re.compile(r"\b(?:tokio\s*::\s*task_local|task_local|thread_local)\s*!\s*\{")
STATIC_DECL_RE = re.compile(r"(?<!['#])\bstatic\s+(mut\s+)?([A-Za-z_][A-Za-z0-9_]*)\s*:")
MUTABLE_TYPE_RE = re.compile(
    r"\b(?:"
    r"[A-Za-z0-9_]*Mutex|[A-Za-z0-9_]*RwLock|Atomic[A-Z]\w*|Cell|RefCell|UnsafeCell|"
    r"Notify|Barrier|Semaphore|Once|"
    # A unit key only isolates pauses when each instance owns its map.
    r"PauseMap(?=\s*<\s*\(\s*\)\s*>)|"
    r"(?:broadcast|watch|mpsc)\s*::\s*Sender"
    r")\b"
)
KEYED_COLLECTION_RE = re.compile(r"\b(?:HashMap|HashSet|BTreeMap|BTreeSet)\b")

CFG_MACRO_RE = re.compile(r"\bcfg\s*!\s*\(")
SENSITIVE_SPLIT_RE = re.compile(
    r"\b(?:"
    r"Duration"
    r"|SQLITE_SYNCHRONOUS"
    r"|SqliteSynchronous"
    r"|sync_all"
    r"|sync_data"
    r"|Argon2"
    r"|Params\s*::\s*new"
    r"|allow_loopback"
    r"|allow_private_endpoints"
    r")\b"
)
DECL_NAME_RE = re.compile(
    r"^(?:(?:pub(?:\s*\([^)]*\))?|default|unsafe|async|const|extern(?:\s+\"[^\"]*\")?)\s+)*"
    r"(?:const|static|fn|struct|enum|type|mod)\s+([A-Za-z_][A-Za-z0-9_]*)\b"
)
FN_DEF_RE = re.compile(
    r"\bfn\s+([A-Za-z_][A-Za-z0-9_]*)\s*(?:<[^>]*>)?\s*\("
)
FN_RETURN_DURATION_RE = re.compile(r"->[^{;]*\bDuration\b")


def is_negated_test_cfg(expr: str) -> bool:
    """Return True iff `expr` negates a test/test-support predicate (e.g. `not(test)`)."""
    s = expr.strip()
    m = re.match(r"^not\s*\(", s)
    if m and s.endswith(")"):
        inner = s[m.end() : -1].strip()
        return is_test_cfg(inner)
    for op in ("all", "any"):
        m = re.match(rf"^{op}\s*\(", s)
        if m and s.endswith(")"):
            args = _split_top_level_commas(s[m.end() : -1])
            return any(is_negated_test_cfg(arg) for arg in args)
    return False


def _blank_balanced_braces(src: str, pattern: re.Pattern[str]) -> str:
    """Blank balanced `{ ... }` macro invocations matching `pattern`, preserving newlines."""
    out: list[str] | None = None
    i = 0
    n = len(src)
    while i < n:
        match = pattern.search(src, i)
        if match is None:
            break
        start = match.start()
        j = match.end()  # just past the opening '{'
        depth = 1
        while j < n and depth > 0:
            ch = src[j]
            if ch == '"':
                j = _scan_quoted(src, j)
                continue
            if ch == "{":
                depth += 1
            elif ch == "}":
                depth -= 1
            j += 1
        if out is None:
            out = list(src)
        for k in range(start, j):
            if out[k] != "\n":
                out[k] = " "
        i = j
    return "".join(out) if out is not None else src


def _extract_static_type(src: str, type_start: int) -> str | None:
    """Read the type expression between `static NAME:` and its top-level `=` (or `;`)."""
    n = len(src)
    i = type_start
    angle = 0
    paren = 0
    bracket = 0
    brace = 0
    while i < n:
        ch = src[i]
        if ch == "<":
            angle += 1
        elif ch == ">":
            if angle > 0:
                angle -= 1
        elif ch == "(":
            paren += 1
        elif ch == ")":
            if paren > 0:
                paren -= 1
        elif ch == "[":
            bracket += 1
        elif ch == "]":
            if bracket > 0:
                bracket -= 1
        elif ch == "{":
            brace += 1
        elif ch == "}":
            if brace == 0:
                return None
            brace -= 1
        elif ch == "=" and angle == 0 and paren == 0 and bracket == 0 and brace == 0:
            # Skip `=>` if any weird pattern occurs.
            if i + 1 < n and src[i + 1] == ">":
                i += 2
                continue
            return src[type_start:i].strip()
        elif ch == ";" and angle == 0 and paren == 0 and bracket == 0 and brace == 0:
            # `extern "C" { static FOO: T; }`
            return src[type_start:i].strip()
        i += 1
    return None


def _extract_attached_item_span(src: str, attr_end: int) -> tuple[int, int]:
    """Return `(start, end)` of the Rust item/statement/field attached after an attribute."""
    pos = _skip_attributes(src, attr_end)
    start_item = pos
    n = len(src)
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
                break
            brace -= 1
            if saw_brace and brace == 0 and paren == 0 and bracket == 0:
                pos += 1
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
    return start_item, pos


def _extract_enclosing_statement(src: str, pos: int) -> tuple[int, int]:
    """Return a clean statement/item/field span surrounding `cfg!(...)` at `pos`."""
    # Walk backwards to the previous statement/block boundary (`;`, `{`, or `}`
    # at brace depth 0). Unmatched `(` / `[` indicate `cfg!(...)` sits inside a
    # call/tuple/array expression such as `Duration::from_millis(if cfg!(test) ...)`,
    # so keep walking past them to include the enclosing call or declaration.
    start = pos
    paren = 0
    bracket = 0
    brace = 0
    unmatched_open = 0
    last_top_comma: int | None = None
    while start > 0:
        ch = src[start - 1]
        if ch == ")":
            paren += 1
        elif ch == "(":
            if paren == 0:
                unmatched_open += 1
            else:
                paren -= 1
        elif ch == "]":
            bracket += 1
        elif ch == "[":
            if bracket == 0:
                unmatched_open += 1
            else:
                bracket -= 1
        elif ch == "}":
            if paren == 0 and bracket == 0 and brace == 0:
                if unmatched_open == 0:
                    break
                after = src[start:].lstrip()
                if not after.startswith((",", ".", "+", "-", "*", "/", "|", "&", "else")):
                    break
            brace += 1
        elif ch == "{":
            if brace == 0:
                break
            brace -= 1
        elif ch == ";" and paren == 0 and bracket == 0 and brace == 0:
            break
        elif (
            ch == ","
            and last_top_comma is None
            and paren == 0
            and bracket == 0
            and brace == 0
            and unmatched_open == 0
        ):
            last_top_comma = start
        start -= 1
    # If `cfg!(...)` was not inside a parenthesized/bracketed expression (e.g. a
    # struct literal field `allow_loopback: cfg!(...),`), start after the
    # preceding field comma so sibling fields are not pulled into this span.
    if unmatched_open == 0 and last_top_comma is not None:
        start = last_top_comma

    # Walk forwards to the matching statement terminator `;`, unmatched closing
    # brace `}`, or field-separator comma when outside parens/brackets.
    n = len(src)
    end = pos
    paren = 0
    bracket = 0
    brace = 0
    remaining_open = unmatched_open
    while end < n:
        ch = src[end]
        if ch == '"':
            end = _scan_quoted(src, end)
            continue
        if ch == "(":
            paren += 1
        elif ch == ")":
            if paren > 0:
                paren -= 1
            elif remaining_open > 0:
                remaining_open -= 1
            else:
                break
        elif ch == "[":
            bracket += 1
        elif ch == "]":
            if bracket > 0:
                bracket -= 1
            elif remaining_open > 0:
                remaining_open -= 1
            else:
                break
        elif ch == "{":
            brace += 1
        elif ch == "}":
            if brace == 0:
                break
            brace -= 1
        elif ch == ";" and paren == 0 and bracket == 0 and brace == 0 and remaining_open == 0:
            end += 1
            break
        elif ch == "," and paren == 0 and bracket == 0 and brace == 0 and remaining_open == 0:
            end += 1
            break
        end += 1
    return start, end


def _enclosing_fn(src: str, pos: int) -> tuple[str, str] | None:
    """Return `(fn_name, fn_header)` for the innermost `fn` whose `{ ... }` body contains `pos`."""
    n = len(src)
    best: tuple[int, str, str] | None = None
    for match in FN_DEF_RE.finditer(src, 0, pos):
        params_end = _scan_parenthesized(src, match.end() - 1)
        # Find the opening `{` of the function body (skipping trait method `;`).
        j = params_end
        while j < n and src[j] not in "{;":
            if src[j] == '"':
                j = _scan_quoted(src, j)
                continue
            j += 1
        if j >= n or src[j] != "{":
            continue
        body_start = j
        if body_start >= pos:
            continue
        # Scan balanced `{ ... }` to verify `pos` lies inside this body.
        depth = 0
        k = body_start
        while k < n:
            ch = src[k]
            if ch == '"':
                k = _scan_quoted(src, k)
                continue
            if ch == "{":
                depth += 1
            elif ch == "}":
                depth -= 1
                if depth == 0:
                    k += 1
                    break
            k += 1
        if body_start < pos < k:
            header = src[match.start() : body_start]
            if best is None or body_start > best[0]:
                best = (body_start, match.group(1), header)
    return (best[1], best[2]) if best is not None else None


def _enclosing_fn_name(src: str, pos: int) -> str | None:
    """Return the name of the innermost `fn` body enclosing `pos`, if any."""
    enclosing = _enclosing_fn(src, pos)
    if enclosing is not None:
        return enclosing[0]
    best: str | None = None
    for match in FN_DEF_RE.finditer(src, 0, pos):
        best = match.group(1)
    return best


_UNUSED_BIND_RE = re.compile(r"\blet\s+_\s*=[^;]*;")


def _is_benign_noop_stub(span_text: str) -> bool:
    """Return True for dead-arg silencers (`let _ = x;`) and `None` optional-hook stubs."""
    s = span_text.strip()
    if s.startswith("{") and s.endswith("}"):
        s = s[1:-1].strip()
    s = _UNUSED_BIND_RE.sub("", s).strip()
    return s in ("", "None", "()")


def _match_sensitive_token(
    src: str,
    span_start: int,
    span_text: str,
    *,
    is_attr: bool,
) -> str | None:
    """Return the matched sensitive split token in `span_text` or an enclosing `-> Duration` fn."""
    token_match = SENSITIVE_SPLIT_RE.search(span_text)
    if token_match is not None:
        return token_match.group(0)
    if is_attr and _is_benign_noop_stub(span_text):
        return None
    # Catch timing helpers whose `#[cfg(not(test))]` / `cfg!(test)` body
    # scales or selects a constant/parameter without repeating `Duration`, e.g.
    # `fn backoff(wait: Duration) -> Duration { if cfg!(test) { wait / 50 } else { wait } }`.
    enclosing = _enclosing_fn(src, span_start)
    if enclosing is not None and FN_RETURN_DURATION_RE.search(enclosing[1]) is not None:
        return "Duration"
    return None


def _split_symbol_key(src: str, span_start: int, span_text: str, token: str) -> str:
    """Build a line-number-independent key for a production test-cfg split."""
    stripped = span_text.lstrip()
    decl = DECL_NAME_RE.match(stripped)
    if decl:
        return decl.group(1)
    fn_name = _enclosing_fn_name(src, span_start)
    normalized_token = re.sub(r"\s+", "", token)
    if fn_name:
        return f"{fn_name}::{normalized_token}"
    return normalized_token


def find_unkeyed_test_statics(
    root: Path,
    *,
    _cache: _ScanCache | None = None,
) -> list[tuple[str, int, str, str]]:
    """Return `(rel_path, lineno, static_name, static_type)` for unkeyed mutable test statics."""
    findings: list[tuple[str, int, str, str]] = []
    crates_dir = root / "crates"
    if not crates_dir.is_dir():
        return findings

    for crate_dir in sorted(crates_dir.iterdir()):
        for subdir_name in ("src", "tests"):
            scan_dir = crate_dir / subdir_name
            if not scan_dir.is_dir():
                continue
            is_tests_tree = subdir_name == "tests"
            rs_files = (
                _cache.rs_files(scan_dir)
                if _cache is not None
                else sorted(scan_dir.rglob("*.rs"))
            )
            test_only = (
                frozenset()
                if is_tests_tree
                else (
                    _cache.test_only_files(scan_dir)
                    if _cache is not None
                    else collect_test_only_files(scan_dir)
                )
            )
            for path in rs_files:
                raw = (
                    _cache.raw_text(path)
                    if _cache is not None
                    else path.read_text(encoding="utf-8")
                )
                if "static" not in raw:
                    continue
                cleaned = strip_comments_and_strings(raw)
                file_is_test = is_tests_tree or is_test_path(path, scan_dir, test_only)
                if file_is_test:
                    prod_only = ""
                else:
                    prod_only, _ = strip_cfg_test_items(cleaned)

                scan_src = _blank_balanced_braces(cleaned, LOCAL_MACRO_RE)
                starts = _line_starts(scan_src)
                rel = path.relative_to(root).as_posix()

                for match in STATIC_DECL_RE.finditer(scan_src):
                    if not file_is_test:
                        # Only inspect statics inside test-only #[cfg(...)] regions.
                        if not prod_only[match.start() : match.end()].isspace():
                            continue
                    is_mut = bool(match.group(1))
                    name = match.group(2)
                    type_text = _extract_static_type(scan_src, match.end())
                    if type_text is None:
                        continue
                    if not is_mut and not MUTABLE_TYPE_RE.search(type_text):
                        continue
                    if KEYED_COLLECTION_RE.search(type_text):
                        continue
                    lineno = _line_of(starts, match.start())
                    compact_type = re.sub(r"\s+", " ", type_text)
                    findings.append((rel, lineno, name, compact_type))

    return findings


def find_production_test_splits(
    root: Path,
    *,
    _cache: _ScanCache | None = None,
) -> list[tuple[str, int, str, str]]:
    """Return `(rel_path, lineno, symbol_key, token)` for production test-cfg splits."""
    findings: list[tuple[str, int, str, str]] = []
    crates_dir = root / "crates"
    if not crates_dir.is_dir():
        return findings

    for crate_dir in sorted(crates_dir.iterdir()):
        src_dir = crate_dir / "src"
        if not src_dir.is_dir():
            continue
        rs_files = (
            _cache.rs_files(src_dir)
            if _cache is not None
            else sorted(src_dir.rglob("*.rs"))
        )
        test_only = (
            _cache.test_only_files(src_dir)
            if _cache is not None
            else collect_test_only_files(src_dir)
        )
        for path in rs_files:
            if is_test_path(path, src_dir, test_only):
                continue
            raw = (
                _cache.raw_text(path)
                if _cache is not None
                else path.read_text(encoding="utf-8")
            )
            if "cfg" not in raw or "test" not in raw:
                continue
            if _cache is not None:
                prod_only, _ = _cache.stripped_no_strings(path)
            else:
                cleaned = strip_comments_and_strings(raw)
                prod_only, _ = strip_cfg_test_items(cleaned)

            rel = path.relative_to(root).as_posix()
            starts = _line_starts(prod_only)
            seen_keys: set[str] = set()

            # 1. `#[cfg(not(...test...))]` attributes in production code.
            i = 0
            n = len(prod_only)
            while i < n:
                match = CFG_START_RE.search(prod_only, i)
                if match is None:
                    break
                attr_end = _scan_bracketed(prod_only, match.start() + 1)
                attr_body = prod_only[match.end() : attr_end - 1].strip()
                if attr_body.endswith(")"):
                    attr_body = attr_body[:-1].strip()
                if not is_negated_test_cfg(attr_body):
                    i = attr_end
                    continue
                span_start, span_end = _extract_attached_item_span(prod_only, attr_end)
                span_text = prod_only[span_start:span_end]
                token = _match_sensitive_token(prod_only, span_start, span_text, is_attr=True)
                if token is not None:
                    key = _split_symbol_key(prod_only, span_start, span_text, token)
                    if key not in seen_keys:
                        seen_keys.add(key)
                        lineno = _line_of(starts, match.start())
                        findings.append((rel, lineno, key, re.sub(r"\s+", "", token)))
                i = attr_end

            # 2. `cfg!(...test...)` expressions in production code.
            for match in CFG_MACRO_RE.finditer(prod_only):
                open_paren = match.end() - 1
                close_end = _scan_parenthesized(prod_only, open_paren)
                expr = prod_only[match.end() : close_end - 1].strip()
                if not (is_test_cfg(expr) or is_negated_test_cfg(expr)):
                    continue
                span_start, span_end = _extract_enclosing_statement(prod_only, match.start())
                span_text = prod_only[span_start:span_end]
                token = _match_sensitive_token(prod_only, span_start, span_text, is_attr=False)
                if token is None:
                    continue
                key = _split_symbol_key(prod_only, span_start, span_text, token)
                if key not in seen_keys:
                    seen_keys.add(key)
                    lineno = _line_of(starts, match.start())
                    findings.append((rel, lineno, key, re.sub(r"\s+", "", token)))

    return findings


def check_unkeyed_test_statics(
    root: Path,
    allowlist: frozenset[tuple[str, str]] = UNKEYED_TEST_STATIC_ALLOWLIST,
    *,
    _cache: _ScanCache | None = None,
) -> list[str]:
    problems: list[str] = []
    seen_allowlisted: set[tuple[str, str]] = set()
    for rel, lineno, name, compact_type in find_unkeyed_test_statics(root, _cache=_cache):
        entry = (rel, name)
        if entry in allowlist:
            seen_allowlisted.add(entry)
            continue
        problems.append(
            f"{rel}:{lineno}: unkeyed mutable global test static `{name}: {compact_type}` "
            "(scope test state to an instance/config field, `thread_local!`/`tokio::task_local!`, "
            "or an ID-keyed `HashMap`/`HashSet`)"
        )
    for stale_file, stale_name in sorted(allowlist - seen_allowlisted):
        problems.append(
            f"scripts/check_test_hygiene.py: stale UNKEYED_TEST_STATIC_ALLOWLIST entry "
            f"({stale_file!r}, {stale_name!r}) — static is gone, delete it to tighten the ratchet"
        )
    return problems


def check_production_test_splits(
    root: Path,
    allowlist: frozenset[tuple[str, str]] = PRODUCTION_TEST_SPLIT_ALLOWLIST,
    *,
    _cache: _ScanCache | None = None,
) -> list[str]:
    problems: list[str] = []
    seen_allowlisted: set[tuple[str, str]] = set()
    for rel, lineno, key, token in find_production_test_splits(root, _cache=_cache):
        entry = (rel, key)
        if entry in allowlist:
            seen_allowlisted.add(entry)
            continue
        problems.append(
            f"{rel}:{lineno}: production test-cfg split `{key}` touches `{token}` "
            "(replace `#[cfg(not(test))]` / `cfg!(test)` timing, durability, or security-cost "
            "forks with explicit configuration defaulting to production semantics)"
        )
    for stale_file, stale_key in sorted(allowlist - seen_allowlisted):
        problems.append(
            f"scripts/check_test_hygiene.py: stale PRODUCTION_TEST_SPLIT_ALLOWLIST entry "
            f"({stale_file!r}, {stale_key!r}) — split is gone, delete it to tighten the ratchet"
        )
    return problems


WATCH_FIELD_DOT0_RE = re.compile(
    r"(?<![A-Za-z0-9_:])([A-Za-z_][A-Za-z0-9_]*)\s*:\s*"
    r"(?:(?:tokio::sync|sync)::)?watch::channel\b",
)
WATCH_LET_DOT0_RE = re.compile(
    r"\blet\s+(?:mut\s+)?([A-Za-z_][A-Za-z0-9_]*)\s*(?::[^=;]+)?=\s*"
    r"(?:(?:tokio::sync|sync)::)?watch::channel\b",
)
WATCH_LET_WILDCARD_RE = re.compile(
    r"\blet\s*\(\s*(?:mut\s+)?([A-Za-z_][A-Za-z0-9_]*)\s*,\s*_\s*\)\s*"
    r"(?::[^=;]+)?=\s*(?:(?:tokio::sync|sync)::)?watch::channel\b",
)
WATCH_DOT0_SUFFIX_RE = re.compile(r"\s*\.\s*0\b")
_STRUCT_LITERAL_FORBIDDEN_PREV = frozenset(
    {
        "enum",
        "fn",
        "for",
        "if",
        "impl",
        "match",
        "mod",
        "struct",
        "trait",
        "union",
        "while",
    }
)


def _scan_watch_channel_call_end(code: str, pos: int) -> int | None:
    """From right after `watch::channel`, skip optional `::<T>` and `(args)`."""
    i = pos
    n = len(code)
    while i < n and code[i].isspace():
        i += 1
    if code.startswith("::", i):
        i += 2
        while i < n and code[i].isspace():
            i += 1
        if i >= n or code[i] != "<":
            return None
        depth = 0
        while i < n:
            ch = code[i]
            if ch == "<":
                depth += 1
            elif ch == ">" and (i == 0 or code[i - 1] != "-"):
                depth -= 1
                if depth == 0:
                    i += 1
                    break
            i += 1
        else:
            return None
        while i < n and code[i].isspace():
            i += 1
    if i >= n or code[i] != "(":
        return None
    return _scan_parenthesized(code, i)


def _enclosing_delimiter(code: str, pos: int) -> tuple[str, int] | None:
    """Return `(opener, opener_pos)` of the nearest unmatched `{`, `(`, or `[` enclosing `pos`."""
    closing = {")": "(", "]": "[", "}": "{"}
    stack: list[str] = []
    i = pos - 1
    while i >= 0:
        ch = code[i]
        if ch in closing:
            stack.append(closing[ch])
        elif ch in "([{":
            if stack and stack[-1] == ch:
                stack.pop()
            elif not stack:
                return (ch, i)
            else:
                return None
        i -= 1
    return None


def _is_struct_literal_brace(code: str, brace_pos: int) -> bool:
    """Return True iff `{` at `brace_pos` opens a struct or enum-variant literal."""
    i = brace_pos - 1
    while i >= 0 and code[i].isspace():
        i -= 1
    if i < 0:
        return False
    # Skip optional generic arguments `Foo::<T> { ... }` / `Foo<T> { ... }`.
    if code[i] == ">" and (i == 0 or code[i - 1] not in ("=", "-")):
        depth = 0
        while i >= 0:
            ch = code[i]
            if ch in ";{}":
                return False
            if ch == ">" and (i == 0 or code[i - 1] not in ("=", "-")):
                depth += 1
            elif ch == "<":
                depth -= 1
                if depth == 0:
                    i -= 1
                    break
            i -= 1
        else:
            return False
        while i >= 0 and code[i].isspace():
            i -= 1
        if i >= 1 and code[i - 1 : i + 1] == "::":
            i -= 2
            while i >= 0 and code[i].isspace():
                i -= 1
    if i < 0 or not (code[i].isalnum() or code[i] == "_"):
        return False
    end = i + 1
    while i >= 0 and (code[i].isalnum() or code[i] == "_"):
        i -= 1
    ident = code[i + 1 : end]
    # Structs, enum variants, and `Self` all start with an uppercase ASCII letter.
    if not ident or not ident[0].isupper():
        return False
    # Walk back past any path prefix (`a::b::Type`) and reject type/control-flow
    # declarations (`struct Foo {`, `if FLAG {`, `match X {`, etc.).
    j = i
    while True:
        while j >= 0 and code[j].isspace():
            j -= 1
        if j >= 1 and code[j - 1 : j + 1] == "::":
            j -= 2
            while j >= 0 and code[j].isspace():
                j -= 1
            while j >= 0 and (code[j].isalnum() or code[j] == "_"):
                j -= 1
            continue
        break
    if j >= 0 and (code[j].isalnum() or code[j] == "_"):
        prev_end = j + 1
        while j >= 0 and (code[j].isalnum() or code[j] == "_"):
            j -= 1
        if code[j + 1 : prev_end] in _STRUCT_LITERAL_FORBIDDEN_PREV:
            return False
    return True


def _enclosing_block_span(code: str, pos: int) -> tuple[int, int]:
    """Return `(open_brace, close_brace_exclusive)` of the `{ ... }` enclosing `pos`."""
    depth = 0
    open_brace = -1
    i = pos - 1
    while i >= 0:
        ch = code[i]
        if ch == "}":
            depth += 1
        elif ch == "{":
            if depth == 0:
                open_brace = i
                break
            depth -= 1
        i -= 1
    if open_brace < 0:
        return (0, len(code))
    depth = 0
    j = open_brace
    while j < len(code):
        ch = code[j]
        if ch == "{":
            depth += 1
        elif ch == "}":
            depth -= 1
            if depth == 0:
                return (open_brace, j + 1)
        j += 1
    return (open_brace, len(code))


def find_dropped_watch_sends(root: Path) -> list[tuple[str, int, str]]:
    """Find `.send(...)` calls on `watch::channel` senders whose initial receiver was dropped."""
    crates_dir = root / "crates"
    if not crates_dir.is_dir():
        return []
    findings: list[tuple[str, int, str]] = []
    for crate_dir in sorted(crates_dir.iterdir()):
        if not crate_dir.is_dir():
            continue
        for sub in ("src", "tests"):
            sub_dir = crate_dir / sub
            if not sub_dir.is_dir():
                continue
            for path in sorted(sub_dir.rglob("*.rs")):
                raw = path.read_text(encoding="utf-8")
                if "watch::channel" not in raw:
                    continue
                code = strip_comments_and_strings(raw)
                starts = _line_starts(code)
                rel = path.relative_to(root).as_posix()

                field_names: set[str] = set()
                local_bindings: list[tuple[str, int, int]] = []

                for match in WATCH_FIELD_DOT0_RE.finditer(code):
                    call_end = _scan_watch_channel_call_end(code, match.end())
                    if call_end is not None and WATCH_DOT0_SUFFIX_RE.match(code, call_end):
                        name = match.group(1)
                        if not name.startswith("_"):
                            field_names.add(name)

                for match in WATCH_LET_DOT0_RE.finditer(code):
                    call_end = _scan_watch_channel_call_end(code, match.end())
                    if call_end is not None:
                        suffix = WATCH_DOT0_SUFFIX_RE.match(code, call_end)
                        if suffix is not None:
                            name = match.group(1)
                            if not name.startswith("_"):
                                _, block_end = _enclosing_block_span(code, match.start())
                                local_bindings.append((name, suffix.end(), block_end))

                for match in WATCH_LET_WILDCARD_RE.finditer(code):
                    call_end = _scan_watch_channel_call_end(code, match.end())
                    if call_end is not None:
                        name = match.group(1)
                        if not name.startswith("_"):
                            _, block_end = _enclosing_block_span(code, match.start())
                            local_bindings.append((name, call_end, block_end))

                # Detect local dropped-rx watch senders stored into struct fields
                # (`field: name` or shorthand `Struct { ..., name, ... }`).
                for name, decl_end, block_end in local_bindings:
                    tail = code[decl_end:block_end]
                    for assign in re.finditer(
                        rf"(?<![A-Za-z0-9_:])([A-Za-z_][A-Za-z0-9_]*)\s*:\s*"
                        rf"{re.escape(name)}(?=\s*[,}}])",
                        tail,
                    ):
                        delim = _enclosing_delimiter(code, decl_end + assign.start())
                        if (
                            delim is not None
                            and delim[0] == "{"
                            and _is_struct_literal_brace(code, delim[1])
                        ):
                            field_names.add(assign.group(1))
                    for short in re.finditer(
                        rf"(?:[{{,]\s*)({re.escape(name)})(?=\s*[,}}])",
                        tail,
                    ):
                        delim = _enclosing_delimiter(code, decl_end + short.start(1))
                        if (
                            delim is not None
                            and delim[0] == "{"
                            and _is_struct_literal_brace(code, delim[1])
                        ):
                            field_names.add(name)
                            break

                seen: set[tuple[int, str]] = set()
                for field in sorted(field_names):
                    send_re = re.compile(rf"\.\s*{re.escape(field)}\s*\.\s*send\s*\(")
                    for hit in send_re.finditer(code):
                        lineno = _line_of(starts, hit.start())
                        if (lineno, field) not in seen:
                            seen.add((lineno, field))
                            findings.append((rel, lineno, field))

                for name, decl_end, block_end in local_bindings:
                    tail = code[decl_end:block_end]
                    send_re = re.compile(
                        rf"(?<!\.)(?<![A-Za-z0-9_]){re.escape(name)}\s*\.\s*send\s*\("
                    )
                    for hit in send_re.finditer(tail):
                        lineno = _line_of(starts, decl_end + hit.start())
                        if (lineno, name) not in seen:
                            seen.add((lineno, name))
                            findings.append((rel, lineno, name))

    findings.sort()
    return findings


def check_dropped_watch_sends(root: Path) -> list[str]:
    problems: list[str] = []
    for rel, lineno, name in find_dropped_watch_sends(root):
        problems.append(
            f"{rel}:{lineno}: `.send(...)` on dropped-receiver `watch::channel` sender `{name}` "
            "(when `receiver_count() == 0`, `watch::Sender::send` drops the value; "
            "use `.send_replace(...)` instead)"
        )
    return problems


ADVISORY_LOCK_REGISTRY_REL = "crates/neha-sql/src/advisory_locks.rs"
RAW_ADVISORY_LOCK_RE = re.compile(
    r"\b734_?220_?\d+(?:_?[iu](?:8|16|32|64|128|size))?\b"
)


def find_raw_advisory_lock_literals(
    root: Path,
    *,
    _cache: _ScanCache | None = None,
) -> list[tuple[str, int, str]]:
    """Return `(rel_path, lineno, literal)` for raw `734_220_*` / `734220*` literals."""
    crates_dir = root / "crates"
    if not crates_dir.is_dir():
        return []
    findings: list[tuple[str, int, str]] = []
    for crate_dir in sorted(crates_dir.iterdir()):
        if not crate_dir.is_dir():
            continue
        for sub in ("src", "tests"):
            sub_dir = crate_dir / sub
            if not sub_dir.is_dir():
                continue
            rs_files = (
                _cache.rs_files(sub_dir)
                if _cache is not None
                else sorted(sub_dir.rglob("*.rs"))
            )
            for path in rs_files:
                rel = path.relative_to(root).as_posix()
                if rel == ADVISORY_LOCK_REGISTRY_REL:
                    continue
                raw = (
                    _cache.raw_text(path)
                    if _cache is not None
                    else path.read_text(encoding="utf-8")
                )
                if "734" not in raw:
                    continue
                # Strip Rust comments ONLY; preserve string literals because
                # SQL statements embed advisory lock keys inside strings.
                code_and_strings = strip_comments_and_strings(raw, preserve_strings=True)
                starts = _line_starts(code_and_strings)
                for match in RAW_ADVISORY_LOCK_RE.finditer(code_and_strings):
                    lineno = _line_of(starts, match.start())
                    findings.append((rel, lineno, match.group(0)))
    findings.sort()
    return findings


def check_raw_advisory_lock_literals(
    root: Path,
    *,
    _cache: _ScanCache | None = None,
) -> list[str]:
    problems: list[str] = []
    for rel, lineno, literal in find_raw_advisory_lock_literals(root, _cache=_cache):
        problems.append(
            f"{rel}:{lineno}: raw PostgreSQL advisory lock literal `{literal}` "
            f"(define and import a named constant in `{ADVISORY_LOCK_REGISTRY_REL}` instead)"
        )
    return problems


# Exact-match shrinking allowlist of pre-existing SQLite-only direct `sqlx`
# `[dev-dependencies]`. Only the exact `sqlx` package can be allowlisted;
# `sqlx-*` subcrates and the `postgres` feature are never exempt. Never add
# entries; remove an entry in the PR that eliminates the dev-dependency. Stale
# entries fail so the ratchet only tightens.
DEV_DEP_SQLX_ALLOWLIST: frozenset[tuple[str, str]] = frozenset(
    {
        ("crates/neha-app/Cargo.toml", "sqlx"),
        ("crates/neha-space/Cargo.toml", "sqlx"),
    }
)


def _dev_dependency_tables(
    data: dict[str, object],
) -> list[tuple[str, dict[str, object]]]:
    """Return `(section_label, dependencies)` for every dev-dependency table."""
    tables: list[tuple[str, dict[str, object]]] = []
    dev = data.get("dev-dependencies")
    if isinstance(dev, dict):
        tables.append(("[dev-dependencies]", dev))
    target = data.get("target")
    if isinstance(target, dict):
        for target_cfg, target_table in sorted(target.items()):
            if not isinstance(target_table, dict):
                continue
            dev = target_table.get("dev-dependencies")
            if isinstance(dev, dict):
                tables.append(
                    (f"[target.{target_cfg!r}.dev-dependencies]", dev)
                )
    return tables


def find_dev_dependency_leaks(root: Path) -> list[tuple[str, str, str, str]]:
    """Return `(rel_path, section, dep_key, kind)` for dev-dependency leaks.

    `kind` is `"postgres"` when the dependency enables the `postgres` feature
    `"sqlx"` when it directly depends on `sqlx`, the `sqlx-*` package name
    when it directly depends on a SQLx subcrate, or `"manifest-error"` when
    the manifest cannot be read or parsed.
    """
    findings: list[tuple[str, str, str, str]] = []
    crates_dir = root / "crates"
    if not crates_dir.is_dir():
        return findings
    for manifest in sorted(crates_dir.glob("*/Cargo.toml")):
        rel = manifest.relative_to(root).as_posix()
        try:
            data = tomllib.loads(manifest.read_text(encoding="utf-8"))
        except (OSError, tomllib.TOMLDecodeError) as error:
            findings.append((rel, "[manifest]", str(error), "manifest-error"))
            continue
        for section, deps in _dev_dependency_tables(data):
            for key, spec in sorted(deps.items()):
                if not isinstance(spec, dict):
                    spec = {}
                package = spec.get("package", key)
                if not isinstance(package, str):
                    package = key
                raw_features = spec.get("features", [])
                features = (
                    [feature for feature in raw_features if isinstance(feature, str)]
                    if isinstance(raw_features, list)
                    else []
                )
                if "postgres" in features:
                    findings.append((rel, section, key, "postgres"))
                if package == "sqlx":
                    findings.append((rel, section, key, "sqlx"))
                elif package.startswith("sqlx-"):
                    findings.append((rel, section, key, package))
    return findings


def check_dev_dependency_leaks(
    root: Path,
    sqlx_allowlist: frozenset[tuple[str, str]] = DEV_DEP_SQLX_ALLOWLIST,
) -> list[str]:
    problems: list[str] = []
    seen_allowlisted: set[tuple[str, str]] = set()
    for rel, section, key, kind in find_dev_dependency_leaks(root):
        if kind == "manifest-error":
            problems.append(
                f"{rel}: cannot read/parse Cargo.toml for dev-dependency check: {key}"
            )
            continue
        if kind == "sqlx" and (rel, key) in sqlx_allowlist:
            seen_allowlisted.add((rel, key))
            continue
        if kind == "postgres":
            problems.append(
                f"{rel}: {section} `{key}` enables the `postgres` feature "
                "(Cargo dev-dependencies cannot be optional; remove it from "
                "`[dev-dependencies]` and gate the test-only dependency behind an "
                "explicit non-default feature)"
            )
        elif kind == "sqlx":
            problems.append(
                f"{rel}: {section} `{key}` directly depends on `sqlx` "
                "(keep direct SQLx out of `[dev-dependencies]`; only SQL-boundary "
                "crates may gate optional SQLx behind an explicit non-default "
                "feature, and other crates should use the `neha-sql` / "
                "`neha-record-sql` helper layer)"
            )
        elif kind.startswith("sqlx-"):
            problems.append(
                f"{rel}: {section} `{key}` directly depends on `{kind}` "
                "(keep direct SQLx out of `[dev-dependencies]`; only SQL-boundary "
                "crates may gate optional SQLx behind an explicit non-default "
                "feature, and other crates should use the `neha-sql` / "
                "`neha-record-sql` helper layer)"
            )
    for stale_rel, stale_key in sorted(sqlx_allowlist - seen_allowlisted):
        problems.append(
            f"scripts/check_test_hygiene.py: stale DEV_DEP_SQLX_ALLOWLIST entry "
            f"({stale_rel!r}, {stale_key!r}) — dev-dependency is gone, delete it "
            "to tighten the ratchet"
        )
    return problems


def run_checks(
    root: Path,
    static_allowlist: frozenset[tuple[str, str]] = UNKEYED_TEST_STATIC_ALLOWLIST,
    split_allowlist: frozenset[tuple[str, str]] = PRODUCTION_TEST_SPLIT_ALLOWLIST,
    dev_sqlx_allowlist: frozenset[tuple[str, str]] = DEV_DEP_SQLX_ALLOWLIST,
) -> list[str]:
    cache = _ScanCache()
    problems: list[str] = []
    problems.extend(check_unkeyed_test_statics(root, static_allowlist, _cache=cache))
    problems.extend(check_production_test_splits(root, split_allowlist, _cache=cache))
    problems.extend(check_dropped_watch_sends(root))
    problems.extend(check_raw_advisory_lock_literals(root, _cache=cache))
    problems.extend(check_dev_dependency_leaks(root, dev_sqlx_allowlist))
    return problems


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--root", type=Path, default=ROOT)
    args = parser.parse_args(argv)
    root = args.root.resolve()
    problems = run_checks(root)
    if problems:
        print(f"{len(problems)} test hygiene violation(s):")
        for problem in problems:
            print(f"  {problem}")
        return 1
    print("test hygiene checks passed")
    return 0


if __name__ == "__main__":
    sys.exit(main())
