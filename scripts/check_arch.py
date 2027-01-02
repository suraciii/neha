#!/usr/bin/env python3
"""Enforce Rust workspace crate boundaries and internal module layering.

Checks deterministic invariants over `crates/` with zero Rust compilation:
1. Workspace 3-layer metadata (`[package.metadata.arch]`), crate naming rules,
   and layer dependency matrix (`domain` / `infra` / `app`), plus optional
   transitive layer and heavy-I/O checks via `cargo metadata --all-features`
   (`--with-metadata`). `domain` peer dependencies are an explicit one-way
   allowlist mirroring `CONTEXT.md`; only `engine = true` domain crates may
   declare normal/build `tokio`, with features limited to the engine set.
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
7. Production code of every `domain` crate never touches filesystem,
   environment, process, async I/O, or direct wall-clock/timer tokens
   (`std::fs`, `std::env`, `std::process`, `tokio::{fs,net,process,time}`,
   `SystemTime::now`, `Instant::now`, `Timestamp::now`) outside a shrinking
   allowlist; the single `Timestamp::now` definition file (the clock seam) is
   exempt.
8. Production code reads the `events` table (`FROM events`, `JOIN events`, or
   `events_from`) only in the event-stream, fanout, pruning, metadata, migration,
   and compatibility-fallback modules listed in `EVENT_READ_ALLOWLIST`.
9. Normal/build `sqlx` dependencies, feature forwarding to `sqlx`, and production
   `sqlx` tokens are allowed only in the SQL-boundary crates
   (`NORMAL_SQLX_ALLOWED_CRATES`). Non-SQL-boundary crates should access the
   database through the `neha-sql` / `neha-record-sql` helper layer and never
   add direct `sqlx` in any dependency section; only SQL-boundary crates may
   gate optional `sqlx` behind an explicit non-default feature. Direct `sqlx`
   or `sqlx-*` in `[dev-dependencies]` is separately forbidden by
   `scripts/check_test_hygiene.py`; `#[cfg(test)]`,
   `#[cfg(feature = "test-support")]`, and test-only files are exempt from the
   production source token rule.
10. Command domains inside `crates/neha-space/src/commands/`: a module of one
    domain never imports another domain's module, with a shrinking allowlist
    of the cross-domain edges that exist today, and domain production code
    never names `CommandContext` (domains take their narrow capability envs;
    the full context belongs to `commands.rs`, `context`, `dispatch`, and
    `plane`, while `CommandContextBuilder` stays available for public
    construction; comments, strings, and test-only items are ignored).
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
VALID_ARCH_KEYS = frozenset({"layer", "api", "base", "engine"})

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
    "eventsource-stream2",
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

# Explicit one-way peer dependencies between `domain` crates, mirroring the
# context relationships in `CONTEXT.md`. A `domain` crate may depend only on
# `neha` plus the peers listed for it; every other same-layer edge is a layer
# violation.
DOMAIN_PEER_ALLOWLIST: dict[str, frozenset[str]] = {
    "neha": frozenset(),
    "neha-loop": frozenset({"neha"}),
    "neha-record": frozenset({"neha"}),
    "neha-vault": frozenset({"neha", "neha-record"}),
    "neha-bot": frozenset({"neha", "neha-loop", "neha-record", "neha-vault"}),
}

# `domain` crates marked `[package.metadata.arch].engine = true` are the only
# `domain` crates allowed a normal/build `tokio` dependency. Their direct and
# transitive `tokio` features stay inside this set; every other `domain` crate
# keeps `tokio` in `[dev-dependencies]` only.
ENGINE_TOKIO_ALLOWED_FEATURES: frozenset[str] = frozenset(
    {"macros", "rt", "sync"}
)

# Production-code token fences for every `domain` crate. Comments, strings,
# and `#[cfg(test)]` / `test-support` code are stripped before scanning.
DOMAIN_IO_PATTERNS: tuple[tuple[str, re.Pattern[str]], ...] = (
    ("std::fs", re.compile(r"\bstd\s*::\s*fs\b")),
    ("std::env", re.compile(r"\bstd\s*::\s*env\b")),
    ("std::process", re.compile(r"\bstd\s*::\s*process\b")),
    ("tokio::fs", re.compile(r"\btokio\s*::\s*fs\b")),
    ("tokio::net", re.compile(r"\btokio\s*::\s*net\b")),
    ("tokio::process", re.compile(r"\btokio\s*::\s*process\b")),
    ("tokio::time", re.compile(r"\btokio\s*::\s*time\b")),
    ("SystemTime::now", re.compile(r"\bSystemTime\s*::\s*now\b")),
    ("Instant::now", re.compile(r"\bInstant\s*::\s*now\b")),
    ("Timestamp::now", re.compile(r"\bTimestamp\s*::\s*now\b")),
)
DOMAIN_IO_TOKEN_NAMES = frozenset(token for token, _ in DOMAIN_IO_PATTERNS)

# The one definition file of the injected clock seam. `Timestamp::now` owns
# the single operating-system wall-clock read the whole workspace builds on;
# every other domain production file must read time through an injected
# [`Clock`], so this file is the sole exemption for that token.
DOMAIN_IO_DEFINITION_FILES: dict[str, frozenset[str]] = {
    "crates/neha/src/time.rs": frozenset({"Timestamp::now"}),
}

# Shrinking ratchet of existing production environment, filesystem, process,
# and direct-clock reads inside `domain` crates. Keys are
# `(crate, token, workspace-relative file)`. Never add entries; delete each
# entry in the PR that removes the access (stale entries fail). Empty since
# W2-PR 1: every domain crate takes an injected clock or routes I/O through an
# `app`/`infra` adapter, so the empty set rejects any new domain I/O.
DOMAIN_IO_ALLOWLIST: frozenset[tuple[str, str, str]] = frozenset()

# Crates that may not depend on ANY sibling workspace member crate. Checked
# dynamically against the current manifest set so new crates are covered
# automatically; renamed and inherited `workspace = true` dependencies resolve
# through `_manifest_deps` and `_workspace_dep_renames`.
FORBIDDEN_SIBLING_CRATE_DEPS: dict[str, str] = {
    "neha": "keep `neha` pure domain/record/wire types with zero sibling crate dependencies",
}

# Workspace dependency edges that the 3-layer matrix does not already imply:
# app-shell architectural exclusions, infra-adapter exclusions for specific
# `domain` engines, and the relay's standalone transport boundary. Entries
# implied by the layer matrix (a `domain` crate's infra/app targets, an
# `infra` crate's app or sibling-adapter targets) were deleted; peer `domain`
# edges are governed by `DOMAIN_PEER_ALLOWLIST`.
FORBIDDEN_CRATE_DEPS: dict[str, tuple[set[str], str]] = {
    "neha-space": (
        {
            "neha-host",
            "neha-host-api",
            "neha-computer-daemon",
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
            "neha-computer-daemon",
            "neha-loop",
        },
        "keep `neha-host` the pure Control Plane; the Deployment runtime lives in `neha-deployment`",
    ),
    "neha-computer": (
        {"neha-vault"},
        "keep `neha-computer` a shared runtime below the Vault domain; wire credential lookups through its port",
    ),
    "neha-computer-daemon": (
        {"neha-vault"},
        "keep `neha-computer-daemon` an infra adapter below the Vault domain; wire credential lookups through its port",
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
    "neha-record-sql": (
        {"neha-loop", "neha-bot", "neha-vault"},
        "keep `neha-record-sql` an infra adapter below the Bot, Loop, and Vault domain engines",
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
}

# Direct-only workspace edges whose transitive dependency is legitimate:
# `neha-space` reaches `neha-sql` through `neha-record-sql`, but owns no direct
# SQL dependency of its own.
FORBIDDEN_DIRECT_CRATE_DEPS: dict[str, tuple[set[str], str]] = {
    "neha-space": (
        {"neha-sql"},
        "keep every Space table's SQL in `neha-record-sql`; `neha-space` may not depend directly on `neha-sql`",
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

# The command domains under `crates/neha-space/src/commands/`: every top-level
# module named here belongs to one domain. The domains are the ones
# `commands/dispatch` routes to, so a new domain module must be added here
# with its dispatcher. Every other top-level file or directory must be listed
# in `COMMAND_SHARED_MODULES`; unclassified and stale entries both fail.
COMMAND_DOMAIN_MODULES: dict[str, str] = {
    "accounts": "accounts",
    "space_info": "accounts",
    "billing": "accounts",
    "feature_flags": "accounts",
    "web_search": "accounts",
    "preferences": "preferences",
    "notifications": "preferences",
    "read_state": "preferences",
    "approvals": "approvals",
    "approval_exceptions": "approvals",
    "questions": "approvals",
    "control": "approvals",
    "bots": "bots",
    "bot_capabilities": "bots",
    "bot_template": "bots",
    "bot_template_fetch": "bots",
    "bot_template_import": "bots",
    "bot_template_link": "bots",
    "bot_temp_chat_link": "bots",
    "chats": "chats",
    "voice_dialog": "chats",
    "entity_resolve": "chats",
    "search": "chats",
    "board": "board",
    "page": "page",
    "computers": "computers",
    "screen_inspect": "computers",
    "processes": "computers",
    "process_sessions_loop": "computers",
    "providers": "providers",
    "provider_metadata": "providers",
    "mcp": "mcp",
    "mcp_app": "mcp",
    "mcp_tools": "mcp",
    "oauth_client": "mcp",
    "oauth_sign_in": "mcp",
    "skill": "skill",
    "skill_save": "skill",
    "plugins": "plugins",
    "attention": "attention",
    "suggestions": "attention",
    "next_prompt": "attention",
    "runs": "runs",
    "subagents": "runs",
    "automation": "automation",
    "automation_loop": "automation",
    "memory": "memory",
    "vault": "vault",
}

# The shared command support modules under `crates/neha-space/src/commands/`:
# orchestration, policy, Webhook admission, loops, fixtures, tests, and the
# `dispatch` router. Domains may import these; every top-level module that is
# not a domain is listed here explicitly so a new file cannot silently escape
# the domain fence.
COMMAND_SHARED_MODULES: frozenset[str] = frozenset({
    "admission",
    "archive_loop",
    "authority",
    "bot_ports",
    "cleanup",
    "computer_views",
    "context",
    "deferred_wake",
    "dispatch",
    "expiry_loop",
    "file_quota",
    "fixtures",
    "landing",
    "management",
    "mcp_discovery",
    "member_leave",
    "plane",
    "public_links",
    "remote_mcp_url",
    "retention_loop",
    "task_status",
    "tests",
    "webhook",
})

# Shrinking ratchet of cross-domain imports between command domains, as
# `(source domain, imported domain)`. Never add a pair: route the need through
# a shared support module or the orchestration root instead. Remove a pair in
# the PR that removes its last import (stale entries fail).
COMMAND_CROSS_DOMAIN_ALLOWLIST: frozenset[tuple[str, str]] = frozenset({
    ("approvals", "runs"),
    ("automation", "chats"),
    ("bots", "plugins"),
    ("chats", "board"),
    ("runs", "automation"),
    ("runs", "skill"),
})

# The full command context and its builder are dispatch-layer facades, never a
# domain input. Ban both identifiers: the builder is another path to the same
# context through `.build()`. `CommandContextBuilder` remains legal in shared
# orchestration and server code, which the domain fence does not scan.
COMMAND_CONTEXT_RE = re.compile(r"\bCommandContext(?:Builder)?\b")

# `CommandPlane::dispatch_context` and `dispatch_context_builder` are the only
# full-context constructors and synthesize the dispatch facade from a
# connection id. Domain and dispatch-router production code must not name
# them; matching the unique method tokens is receiver-independent (aliases,
# parenthesised expressions, and UFCS included) and leaves ordinary
# `anyhow::Context::context("...")` on a Result legal.
COMMAND_DISPATCH_CONTEXT_RE = re.compile(r"\bdispatch_context(?:_builder)?\b")

# Request-building modules in `neha-app` that must route through the shared
# `host_api` / `space_api` endpoint constants. Diagnostics and other CLI
# modules may legitimately print `/api/...` hints, so the scan is scoped to
# the files that build requests.
NEHA_APP_REQUEST_FILES: tuple[str, ...] = (
    "crates/neha-app/src/host.rs",
    "crates/neha-app/src/client.rs",
    "crates/neha-app/src/client/device_code.rs",
    "crates/neha-app/src/client/ssh_upgrade.rs",
    "crates/neha-app/src/cli/update.rs",
    "crates/neha-app/src/direct.rs",
)

# A UI API path literal may begin with `/api/` or carry an origin prefix such
# as `${origin}/api/...` or `wss://${host}/api/...`. Matching those prefix
# shapes keeps relative module imports such as `@/shared/api/wire` legal.
UI_API_PATH_RE = re.compile(
    r"""["'`]/api/|\$\{[^}]*\}/api/|(?:https?|wss?)://[^"'`\s]*/api/"""
)

# Raw API paths in `neha-app` request builders must use the endpoint
# constants; match bare, interpolated, and absolute forms.
NEHA_APP_API_PATH_RE = re.compile(
    r"""["']/api/|\}/api/|(?:https?|wss?)://[^"'\s]*/api/"""
)

# Raw API paths in Android Java sources must use the generated `Endpoints`
# constants and path builders; match bare, format-prefixed, and absolute URL
# literals.
JAVA_API_PATH_RE = re.compile(
    r'"/api/|%(?:\d+\$)?s/api/|(?:https?|wss?)://[^"\s]*/api/'
)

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

# Crate boundary for direct SQLx ownership. Only these SQL-boundary crates may
# carry a normal/build `sqlx` dependency, forward a feature to `sqlx`, or gate
# optional `sqlx` behind an explicit non-default feature; other crates use the
# `neha-sql` / `neha-record-sql` helper layer and never add direct `sqlx`.
# Direct `sqlx` / `sqlx-*` in `[dev-dependencies]` is separately guarded by
# `scripts/check_test_hygiene.py`; `#[cfg(test)]`, test-support code, and
# `tests/` stay exempt from the production source token rule.
NORMAL_SQLX_ALLOWED_CRATES = frozenset({
    "neha-sql",
    "neha-record-sql",
    "neha-host",
    "neha-deployment",
    "neha-gateway",
})
SQLX_TOKEN_RE = re.compile(r"\bsqlx\b")

# Production modules that own the ordered event stream, fanout, pruning,
# projection metadata/recovery, or offline migration/backfill. A new event read
# stays out of every other module: materialize the fact in its canonical table.
EVENT_READ_ALLOWLIST: frozenset[str] = frozenset({
    "crates/neha-record-sql/src/postgres/schema/security.rs",
    "crates/neha-record-sql/src/migration.rs",
    "crates/neha-record-sql/src/projection/event_facts.rs",
    "crates/neha-record-sql/src/projection/memory_tombstones.rs",
    "crates/neha-record-sql/src/projection/run_steers.rs",
    "crates/neha-record-sql/src/store/auxiliary.rs",
    "crates/neha-record-sql/src/store/postgres.rs",
    "crates/neha-record-sql/src/store/projection_metadata.rs",
    "crates/neha-record-sql/src/store/reads.rs",
    "crates/neha-record-sql/src/store/sqlite.rs",
    "crates/neha-record/src/store/mod.rs",
    "crates/neha-record/src/store/reader/mod.rs",
    "crates/neha-space/src/push.rs",
    "crates/neha-space/src/server/channel_outbound/outbound.rs",
    "crates/neha-space/src/server/socket/subscription.rs",
    "crates/neha-space/src/server/voice_session/record_tail.rs",
})

EVENT_READ_PATTERNS: tuple[tuple[str, re.Pattern[str]], ...] = (
    ("read events", re.compile(r"\bFROM\s+events\b", re.IGNORECASE)),
    ("join events", re.compile(r"\bJOIN\s+events\b", re.IGNORECASE)),
    ("call events_from", re.compile(r"\bevents_from\b")),
)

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


def _workspace_dependency_specs(root: Path) -> dict[str, object]:
    """Return raw `[workspace.dependencies]` specs keyed by manifest alias."""
    root_manifest = root / "Cargo.toml"
    if not root_manifest.exists():
        return {}
    data = tomllib.loads(root_manifest.read_text(encoding="utf-8"))
    ws = data.get("workspace")
    ws_deps = ws.get("dependencies") if isinstance(ws, dict) else None
    if not isinstance(ws_deps, dict):
        return {}
    return {key: spec for key, spec in ws_deps.items() if isinstance(key, str)}


def _spec_features(spec: object) -> frozenset[str]:
    if not isinstance(spec, dict):
        return frozenset()
    features = spec.get("features")
    if not isinstance(features, list):
        return frozenset()
    return frozenset(feature for feature in features if isinstance(feature, str))


def _normal_build_dep_declarations(
    data: dict[str, object],
    workspace_specs: dict[str, object],
) -> list[tuple[str, str, frozenset[str], bool]]:
    """Return `(manifest_alias, package_name, features, optional)` declarations.

    Covers normal and build dependencies in every table (including
    target-specific tables), merges features inherited from
    `[workspace.dependencies]`, resolves renamed packages, and intentionally
    excludes dev-only dependencies.
    """
    declarations: list[tuple[str, str, frozenset[str], bool]] = []

    def add_table(table: object) -> None:
        if not isinstance(table, dict):
            return
        for key, spec in table.items():
            if not isinstance(key, str):
                continue
            package = key
            features: set[str] = set()
            optional = False
            if isinstance(spec, dict):
                if isinstance(spec.get("package"), str):
                    package = spec["package"]
                elif spec.get("workspace") is True:
                    workspace_spec = workspace_specs.get(key)
                    if isinstance(workspace_spec, dict) and isinstance(
                        workspace_spec.get("package"), str
                    ):
                        package = workspace_spec["package"]
                features.update(_spec_features(spec))
                if spec.get("workspace") is True:
                    features.update(_spec_features(workspace_specs.get(key)))
                optional = spec.get("optional") is True
            elif not isinstance(spec, str):
                continue
            declarations.append((key, package, frozenset(features), optional))

    add_table(data.get("dependencies"))
    add_table(data.get("build-dependencies"))
    target = data.get("target")
    if isinstance(target, dict):
        for target_cfg in target.values():
            if isinstance(target_cfg, dict):
                add_table(target_cfg.get("dependencies"))
                add_table(target_cfg.get("build-dependencies"))
    return declarations


def _feature_table_tokio(
    data: dict[str, object],
    dep_aliases: dict[str, str],
) -> frozenset[str]:
    """Return `tokio` features forwarded through Cargo `[features]`.

    Scans Cargo `[features]` forwarding entries (`x/feature`, `x?/feature`) so a
    crate cannot hide a `tokio` feature behind its own feature table. Every
    forwarding entry counts conservatively, regardless of whether a dependent
    enables it.
    """
    requested: set[str] = set()
    features = data.get("features")
    if not isinstance(features, dict):
        return frozenset()
    for values in features.values():
        if not isinstance(values, list):
            continue
        for raw in values:
            if not isinstance(raw, str):
                continue
            value = raw.strip()
            if "/" in value:
                dep_part, _, feature = value.partition("/")
                alias = dep_part[:-1] if dep_part.endswith("?") else dep_part
                if dep_aliases.get(alias) == "tokio":
                    requested.add(feature)
    return frozenset(requested)


def _engine_tokio_feature_origins(
    crate_name: str,
    manifests: dict[str, tuple[str, dict[str, object]]],
    workspace_specs: dict[str, object],
) -> dict[str, set[str]]:
    """Collect `tokio` features requested across an engine's normal/build closure.

    Reads Cargo.toml dependency declarations (never the merged
    `cargo metadata --all-features` resolve feature set). Every optional
    normal/build dependency is included conservatively because Cargo exposes an
    implicit feature for optional dependencies even without a `[features]`
    entry. External third-party dependencies in the closure are verified
    separately in `check_metadata_graph`.
    """
    origins: dict[str, set[str]] = {}
    seen: set[str] = set()
    queue: deque[str] = deque([crate_name])
    while queue:
        current = queue.popleft()
        if current in seen:
            continue
        seen.add(current)
        entry = manifests.get(current)
        if entry is None:
            continue
        _, data = entry
        declarations = _normal_build_dep_declarations(data, workspace_specs)
        aliases = {alias: package for alias, package, _, _ in declarations}
        for feature in _feature_table_tokio(data, aliases):
            origins.setdefault(feature, set()).add(current)
        for _alias, package, features, _optional in declarations:
            if package == "tokio":
                for feature in features:
                    origins.setdefault(feature, set()).add(current)
            elif package in manifests:
                queue.append(package)
    return origins


def check_domain_dependency_rules(
    root: Path,
    manifests: dict[str, tuple[str, dict[str, object]]],
    arch: dict[str, tuple[str, bool, bool]],
) -> list[str]:
    """Enforce engine gating and `tokio` feature limits for `domain` crates."""
    problems: list[str] = []
    workspace_specs = _workspace_dependency_specs(root)
    engine_crates = parse_engine_crates(manifests)
    for name, (rel, data) in sorted(manifests.items()):
        if name not in arch or arch[name][0] != "domain":
            continue
        declarations = _normal_build_dep_declarations(data, workspace_specs)
        has_tokio = any(package == "tokio" for _, package, _, _ in declarations)
        if name not in engine_crates:
            if has_tokio:
                problems.append(
                    f"{rel}: non-engine `domain` crate `{name}` must not declare a normal/build "
                    "`tokio` dependency (keep `tokio` in `[dev-dependencies]`; only a domain "
                    "engine marked `[package.metadata.arch].engine = true` may use it)"
                )
            continue
        origins = _engine_tokio_feature_origins(name, manifests, workspace_specs)
        extras = sorted(set(origins) - ENGINE_TOKIO_ALLOWED_FEATURES)
        if extras:
            details = "; ".join(
                f"`{feature}` from {', '.join(sorted(origins[feature]))}"
                for feature in extras
            )
            problems.append(
                f"{rel}: `engine` domain crate `{name}` must restrict normal/build `tokio` "
                f"features to {sorted(ENGINE_TOKIO_ALLOWED_FEATURES)}; extra feature(s): {details}"
            )
    return problems


def check_domain_io_fence(
    root: Path,
    arch: dict[str, tuple[str, bool, bool]],
    allowlist: frozenset[tuple[str, str, str]] = DOMAIN_IO_ALLOWLIST,
    *,
    _cache: _ScanCache | None = None,
) -> list[str]:
    """Reject production std/tokio I/O and direct-clock tokens in `domain` crates."""
    problems: list[str] = []
    seen_allowlisted: set[tuple[str, str, str]] = set()
    cache = _cache or _ScanCache()
    for crate in sorted(name for name, info in arch.items() if info[0] == "domain"):
        src_dir = root / "crates" / crate / "src"
        if not src_dir.is_dir():
            continue
        test_only = cache.test_only_files(src_dir)
        for path in cache.rs_files(src_dir):
            if is_test_path(path, src_dir, test_only):
                continue
            cleaned, _ = cache.stripped_no_strings(path)
            rel = path.relative_to(root).as_posix()
            exempt_tokens = DOMAIN_IO_DEFINITION_FILES.get(rel, frozenset())
            starts = _line_starts(cleaned)
            hits: dict[str, int] = {}
            for token, pattern in DOMAIN_IO_PATTERNS:
                match = pattern.search(cleaned)
                if match is not None:
                    hits[token] = _line_of(starts, match.start())
            # Catch grouped imports such as `use std::{fs, env};` and
            # `use tokio::{fs, net};` that a literal token scan would miss.
            for use_match in re.finditer(r"\buse\s+([^;]+);", cleaned, re.S):
                for path, _alias in _flatten_use_paths(use_match.group(1)):
                    if len(path) < 2:
                        continue
                    token = f"{path[0]}::{path[1]}"
                    if token in DOMAIN_IO_TOKEN_NAMES:
                        hits.setdefault(token, _line_of(starts, use_match.start()))
            for token, lineno in sorted(hits.items(), key=lambda item: item[1]):
                if token in exempt_tokens:
                    continue
                key = (crate, token, rel)
                if key in allowlist:
                    seen_allowlisted.add(key)
                    continue
                problems.append(
                    f"{rel}:{lineno}: `domain` crate `{crate}` production code must not use "
                    f"`{token}` (take an injected clock or route I/O through an `app`/`infra` "
                    "adapter)"
                )
    for stale_crate, stale_token, stale_file in sorted(allowlist - seen_allowlisted):
        problems.append(
            "scripts/check_arch.py: stale DOMAIN_IO_ALLOWLIST entry "
            f"({stale_crate!r}, {stale_token!r}, {stale_file!r}) — production use is gone, "
            "delete it to tighten the ratchet"
        )
    return problems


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
        engine_raw = arch_tbl.get("engine", False)
        if not isinstance(api_raw, bool):
            problems.append(f"{rel}: `[package.metadata.arch].api` must be a boolean")
            api_raw = False
        if not isinstance(base_raw, bool):
            problems.append(f"{rel}: `[package.metadata.arch].base` must be a boolean")
            base_raw = False
        if not isinstance(engine_raw, bool):
            problems.append(f"{rel}: `[package.metadata.arch].engine` must be a boolean")
            engine_raw = False
        if api_raw and layer != "app":
            problems.append(
                f"{rel}: `[package.metadata.arch].api = true` is only valid on `layer = \"app\"`"
            )
        if base_raw and layer != "infra":
            problems.append(
                f"{rel}: `[package.metadata.arch].base = true` is only valid on `layer = \"infra\"`"
            )
        if engine_raw and layer != "domain":
            problems.append(
                f"{rel}: `[package.metadata.arch].engine = true` is only valid on `layer = \"domain\"`"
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


def parse_engine_crates(
    manifests: dict[str, tuple[str, dict[str, object]]],
) -> frozenset[str]:
    """Return the `domain` engine crates marked `[package.metadata.arch].engine = true`.

    Kept separate from the `(layer, api, base)` arch tuples so existing layer
    consumers do not change shape.
    """
    engines: set[str] = set()
    for name, (_, data) in sorted(manifests.items()):
        pkg = data.get("package")
        meta = pkg.get("metadata") if isinstance(pkg, dict) else None
        arch_tbl = meta.get("arch") if isinstance(meta, dict) else None
        if (
            isinstance(arch_tbl, dict)
            and arch_tbl.get("layer") == "domain"
            and arch_tbl.get("engine") is True
        ):
            engines.add(name)
    return frozenset(engines)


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
        if src in FORBIDDEN_SIBLING_CRATE_DEPS:
            # `FORBIDDEN_SIBLING_CRATE_DEPS` already rejects every sibling edge
            # with a dedicated diagnostic; do not report the same edge twice.
            return None
        if dst not in DOMAIN_PEER_ALLOWLIST.get(src, frozenset()):
            return (
                f"`domain` crate `{src}` must not depend on peer `domain` crate `{dst}` "
                f"(peer domain relationships are one-way; see CONTEXT.md relationships "
                f"and `DOMAIN_PEER_ALLOWLIST` in scripts/check_arch.py)"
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
    engine_crates: frozenset[str] | None = None,
) -> list[str]:
    """Verify transitive normal/build layer, heavy-I/O, tokio-feature, and forbidden-crate purity."""
    problems: list[str] = []
    packages = metadata.get("packages")
    resolve = metadata.get("resolve")
    if not isinstance(packages, list) or not isinstance(resolve, dict):
        return ["cargo metadata output missing `packages` or `resolve`"]
    nodes_raw = resolve.get("nodes")
    if not isinstance(nodes_raw, list):
        return ["cargo metadata output missing `resolve.nodes`"]

    pkg_name: dict[str, str] = {}
    pkg_by_id: dict[str, dict[str, object]] = {}
    for pkg in packages:
        if isinstance(pkg, dict) and isinstance(pkg.get("id"), str) and isinstance(pkg.get("name"), str):
            pkg_name[pkg["id"]] = pkg["name"]
            pkg_by_id[pkg["id"]] = pkg

    adj: dict[str, list[str]] = {}
    node_features: dict[str, set[str]] = {}
    for node in nodes_raw:
        if not isinstance(node, dict) or not isinstance(node.get("id"), str):
            continue
        nid = node["id"]
        raw_feats = node.get("features")
        if isinstance(raw_feats, list):
            node_features[nid] = {f for f in raw_feats if isinstance(f, str)}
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

    # Verify per-package declared `tokio` features across every `engine = true`
    # domain crate's transitive normal/build closure (including third-party
    # crates not in `HEAVY_IO_CRATES`). Inspects each package's own dependency
    # declarations and resolved feature forwarding, never the workspace-unified
    # `resolve.nodes[tokio].features` set.
    if engine_crates:
        for src in sorted(engine_crates):
            src_arch = arch.get(src)
            if src_arch is None or src_arch[0] != "domain":
                continue
            start = id_by_name.get(src)
            if start is None:
                continue
            rel = paths.get(src, f"crates/{src}/Cargo.toml")
            visited: set[str] = {start}
            queue: deque[str] = deque([start])
            extra_origins: dict[str, set[str]] = {}

            while queue:
                cur = queue.popleft()
                cur_pkg = pkg_by_id.get(cur)
                cur_children = adj.get(cur, [])
                if cur_pkg is not None:
                    cur_tokio_ids = [
                        cid for cid in cur_children if pkg_name.get(cid) == "tokio"
                    ]
                    if cur_tokio_ids:
                        tokio_aliases: set[str] = set()
                        deps_raw = cur_pkg.get("dependencies")
                        if isinstance(deps_raw, list):
                            for dep in deps_raw:
                                if not isinstance(dep, dict):
                                    continue
                                if dep.get("name") != "tokio":
                                    continue
                                if dep.get("kind") not in (None, "build"):
                                    continue
                                alias = dep.get("rename") or dep.get("name")
                                if isinstance(alias, str):
                                    tokio_aliases.add(alias)
                                feats = dep.get("features")
                                if isinstance(feats, list):
                                    for feat in feats:
                                        if (
                                            isinstance(feat, str)
                                            and feat not in ENGINE_TOKIO_ALLOWED_FEATURES
                                        ):
                                            extra_origins.setdefault(feat, set()).add(
                                                pkg_name.get(cur, cur)
                                            )
                                if dep.get("uses_default_features", True):
                                    for tid in cur_tokio_ids:
                                        tpkg = pkg_by_id.get(tid)
                                        tfeats = (
                                            tpkg.get("features")
                                            if isinstance(tpkg, dict)
                                            else None
                                        )
                                        default_list = (
                                            tfeats.get("default")
                                            if isinstance(tfeats, dict)
                                            else None
                                        )
                                        if isinstance(default_list, list):
                                            for df in default_list:
                                                if (
                                                    isinstance(df, str)
                                                    and df not in ENGINE_TOKIO_ALLOWED_FEATURES
                                                ):
                                                    extra_origins.setdefault(
                                                        df, set()
                                                    ).add(pkg_name.get(cur, cur))
                        pkg_features = cur_pkg.get("features")
                        if isinstance(pkg_features, dict) and tokio_aliases:
                            active_feats = node_features.get(cur, set())
                            for enabled in active_feats:
                                entries = pkg_features.get(enabled)
                                if not isinstance(entries, list):
                                    continue
                                for raw_entry in entries:
                                    if not isinstance(raw_entry, str) or "/" not in raw_entry:
                                        continue
                                    dep_part, _, feat = raw_entry.partition("/")
                                    alias = (
                                        dep_part[:-1]
                                        if dep_part.endswith("?")
                                        else dep_part
                                    )
                                    if (
                                        alias in tokio_aliases
                                        and feat not in ENGINE_TOKIO_ALLOWED_FEATURES
                                    ):
                                        extra_origins.setdefault(feat, set()).add(
                                            pkg_name.get(cur, cur)
                                        )
                for nxt in cur_children:
                    if nxt in visited:
                        continue
                    visited.add(nxt)
                    if pkg_name.get(nxt) != "tokio":
                        queue.append(nxt)

            if extra_origins:
                details = "; ".join(
                    f"`{feature}` from {', '.join(sorted(extra_origins[feature]))}"
                    for feature in sorted(extra_origins)
                )
                problems.append(
                    f"{rel}: `engine` domain crate `{src}` transitively requests "
                    f"disallowed `tokio` feature(s) outside "
                    f"{sorted(ENGINE_TOKIO_ALLOWED_FEATURES)}: {details}"
                )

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
        engine_crates=parse_engine_crates(manifests),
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
    for crate_name, (forbidden, guidance) in FORBIDDEN_DIRECT_CRATE_DEPS.items():
        entry = manifests.get(crate_name)
        if entry is None:
            continue
        rel, data = entry
        deps = _manifest_deps(data, workspace_renames)
        for bad in sorted(deps & forbidden):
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


CONTROL_PLANE_STORE_ACCESSOR_RE = re.compile(
    r"\bpub(?:\([^)]*\))?\s+fn\s+store\s*\(\s*&self\s*\)"
)
CONTROL_PLANE_STORE_CALL_RE = re.compile(r"\.store\s*\(\s*\)|\.store\s*\.[a-z_]")


def check_control_plane_store_boundary(
    root: Path, *, _cache: _ScanCache | None = None
) -> list[str]:
    """Keep the raw Host store behind Control Plane facades.

    Production callers reach Host state through `ControlPlane::spaces`,
    `sessions`, `accounts`, and `maintenance`; `ControlPlane::store` is a
    test-only accessor, and the Deployment runtime and Control Plane routes
    must neither call it nor reach through a `.store.` field access.
    """
    problems: list[str] = []
    host_src = root / "crates" / "neha-host" / "src"
    mod_path = host_src / "control_plane" / "mod.rs"
    cache = _cache if _cache is not None else _ScanCache()
    if mod_path.is_file():
        cleaned, _ = cache.stripped_no_strings(mod_path)
        for lineno, line in enumerate(cleaned.splitlines(), 1):
            if CONTROL_PLANE_STORE_ACCESSOR_RE.search(line):
                rel = mod_path.relative_to(root).as_posix()
                problems.append(
                    f"{rel}:{lineno}: ControlPlane::store must stay "
                    "#[cfg(any(test, feature = \"test-support\"))] "
                    "(production code uses the ControlPlane facades)"
                )
    scans: list[tuple[Path, list[Path]]] = []
    deployment_src = root / "crates" / "neha-deployment" / "src"
    if deployment_src.is_dir():
        scans.append((deployment_src, cache.rs_files(deployment_src)))
    routes_files: list[Path] = []
    routes_rs = host_src / "control_plane" / "routes.rs"
    if routes_rs.is_file():
        routes_files.append(routes_rs)
    routes_dir = host_src / "control_plane" / "routes"
    if routes_dir.is_dir():
        routes_files.extend(cache.rs_files(routes_dir))
    if routes_files:
        scans.append((host_src, sorted(routes_files)))
    for crate_src, paths in scans:
        test_only = cache.test_only_files(crate_src)
        for path in paths:
            if is_test_path(path, crate_src, test_only):
                continue
            cleaned, _ = cache.stripped_no_strings(path)
            starts = _line_starts(cleaned)
            for match in CONTROL_PLANE_STORE_CALL_RE.finditer(cleaned):
                rel = path.relative_to(root).as_posix()
                lineno = _line_of(starts, match.start())
                problems.append(
                    f"{rel}:{lineno}: production code must not reach the raw Host store "
                    "(`.store()` or `.store.`) "
                    "(use ControlPlane::spaces/sessions/accounts/maintenance)"
                )
    return problems


_TOP_LEVEL_USE_RE = re.compile(
    r"^\s*(?:pub(?:\([^)]*\))?\s+)?use\b"
)
_TOP_LEVEL_MOD_RE = re.compile(
    r"^\s*(?:pub(?:\([^)]*\))?\s+)?mod\s+([a-z0-9_]+)\s*(?:;|\{)"
)


def _brace_group_end(src: str, start: int) -> int:
    """Return the index of the `}` matching the `{` at `start`."""
    depth = 0
    for index in range(start, len(src)):
        if src[index] == "{":
            depth += 1
        elif src[index] == "}":
            depth -= 1
            if depth == 0:
                return index
    return len(src)


def _flatten_use_paths(
    tree: str, prefix: tuple[str, ...] = ()
) -> list[tuple[tuple[str, ...], str | None]]:
    """Flatten a Rust `use` tree into `(path_segments, alias)` leaves."""
    text = tree.strip()
    if text.startswith("::"):
        text = text[2:].lstrip()
    alias: str | None = None
    alias_match = re.search(r"\s+as\s+([A-Za-z_][A-Za-z0-9_]*)\s*$", text)
    if alias_match:
        alias = alias_match.group(1)
        text = text[: alias_match.start()].strip()
    brace = text.find("{")
    if brace != -1:
        head = text[:brace].strip()
        if head.endswith("::"):
            head = head[:-2].strip()
        head_parts = (
            tuple(part for part in re.split(r"\s*::\s*", head) if part)
            if head
            else ()
        )
        end = _brace_group_end(text, brace)
        leaves: list[tuple[tuple[str, ...], str | None]] = []
        for part in _split_top_level_commas(text[brace + 1 : end]):
            leaves.extend(_flatten_use_paths(part, prefix + head_parts))
        return leaves
    parts = tuple(part for part in re.split(r"\s*::\s*", text) if part)
    if not parts:
        return []
    return [(prefix + parts, alias)]


def _external_alias_module(
    path: tuple[str, ...],
    alias: str | None,
    tiers: dict[str, int],
) -> str | None:
    """Return the root module alias created by an external `use <crate>::<module>`."""
    if len(path) != 2:
        return None
    head, tail = path
    if head in ("crate", "self", "super") or head in tiers:
        return None
    if re.fullmatch(r"[a-z_][a-z0-9_]*", tail) is None:
        return None
    return alias or tail


def _parse_neha_space_root(
    lib_path: Path, *, _cache: _ScanCache | None = None
) -> tuple[dict[str, int], dict[str, str], set[str], set[str], list[str]]:
    """Parse `lib.rs` tiers, use-alias modules, and top-level re-exports.

    Returns `(tiers, local_reexports, external_reexports, known_modules, problems)`:
    - `tiers` maps top-level modules and external `use` alias modules to tiers.
    - `local_reexports` maps a re-exported item to its tiered source module.
    - `external_reexports` holds items re-exported from other crates, which do
      not create an intra-crate tier edge.
    - `known_modules` records every declared module/alias, including ones
      already reported for a missing or invalid tier header.
    """
    raw = _cache.raw_text(lib_path) if _cache is not None else lib_path.read_text(encoding="utf-8")
    # Extract `// Tier N` markers by line number from raw source, while tracking
    # brace depth and top-level declarations on comment/string/cfg-stripped code.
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
    lines = cleaned.splitlines()
    tiers: dict[str, int] = {}
    known_modules: set[str] = set()
    problems: list[str] = []
    use_statements: list[tuple[int, str, int]] = []
    current_tier = 0
    depth = 0
    index = 0
    while index < len(lines):
        lineno = index + 1
        line = lines[index]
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
            mod_match = _TOP_LEVEL_MOD_RE.match(line)
            if mod_match:
                name = mod_match.group(1)
                known_modules.add(name)
                if current_tier == 0:
                    problems.append(
                        f"crates/neha-space/src/lib.rs:{lineno}: top-level module `{name}` "
                        "must sit under a `// Tier 1`..`// Tier 3` header"
                    )
                elif current_tier > 0:
                    tiers[name] = current_tier
                depth += line.count("{") - line.count("}")
                index += 1
                continue
            if _TOP_LEVEL_USE_RE.match(line):
                statement = line
                while ";" not in statement and index + 1 < len(lines):
                    index += 1
                    statement += "\n" + lines[index]
                tree_match = re.match(
                    r"^\s*(?:pub(?:\([^)]*\))?\s+)?use\s+(.*?);", statement, re.S
                )
                if tree_match:
                    use_statements.append(
                        (lineno, tree_match.group(1).strip(), current_tier)
                    )
                index += 1
                continue
        depth += line.count("{") - line.count("}")
        index += 1

    # First record external `use <crate>::<module>` aliases, which make the
    # module addressable as `crate::<module>` at the current tier.
    for lineno, tree, tier in use_statements:
        for path, alias in _flatten_use_paths(tree):
            if path and path[-1] == "self":
                path = path[:-1]
            if not path or path[-1] == "*":
                continue
            alias_name = _external_alias_module(path, alias, tiers)
            if alias_name is None:
                continue
            known_modules.add(alias_name)
            if tier == 0:
                problems.append(
                    f"crates/neha-space/src/lib.rs:{lineno}: top-level use alias module "
                    f"`{alias_name}` must sit under a `// Tier 1`..`// Tier 3` header"
                )
            elif tier > 0:
                tiers[alias_name] = tier

    root_exports: dict[str, str] = {}
    external_exports: set[str] = set()
    for lineno, tree, tier in use_statements:
        for path, alias in _flatten_use_paths(tree):
            if path and path[-1] == "*":
                continue
            if path and path[-1] == "self":
                path = path[:-1]
            if not path:
                continue
            exported = alias or path[-1]
            head = path[0]
            if head == "crate":
                rest = path[1:]
                if not rest:
                    continue
                source = rest[0]
                if source in tiers:
                    root_exports[exported] = source
                elif source not in known_modules:
                    problems.append(
                        f"crates/neha-space/src/lib.rs:{lineno}: unclassified crate-root "
                        f"re-export source module `{source}`"
                    )
                continue
            if head in ("self", "super"):
                continue
            if head in tiers:
                root_exports[exported] = head
                continue
            if _external_alias_module(path, alias, tiers) is not None:
                continue
            external_exports.add(exported)

    return tiers, root_exports, external_exports, known_modules, problems


def parse_neha_space_tiers(
    lib_path: Path, *, _cache: _ScanCache | None = None
) -> tuple[dict[str, int], list[str]]:
    tiers, _, _, _, problems = _parse_neha_space_root(lib_path, _cache=_cache)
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

    tiers, root_exports, external_exports, known_modules, tier_problems = (
        _parse_neha_space_root(lib_path, _cache=_cache)
    )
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
        for lineno, target in extract_root_targets(cleaned, super_hops):
            if target in tiers:
                dst_mod = target
            elif target in root_exports:
                dst_mod = root_exports[target]
                if dst_mod not in tiers:
                    if dst_mod not in known_modules:
                        problems.append(
                            f"{rel}:{lineno}: unclassified crate-root target `{target}` "
                            f"(re-export source module `{dst_mod}` has no tier in lib.rs)"
                        )
                    continue
            elif target in known_modules:
                # The module or alias exists but its tier header is missing or
                # invalid; that declaration problem is already reported.
                continue
            elif target in external_exports:
                # Re-exported foreign items add no intra-crate tier edge; the
                # external crate dependency is governed by the Cargo.toml rules.
                continue
            else:
                problems.append(
                    f"{rel}:{lineno}: unclassified crate-root target `{target}` "
                    "(declare it as a tiered module/use alias or a `pub use` re-export in lib.rs)"
                )
                continue
            if dst_mod == src_mod:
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


def _sqlx_dependency_aliases(
    data: dict[str, object], workspace_specs: dict[str, object]
) -> set[str]:
    return {
        alias
        for alias, package, _, _ in _normal_build_dep_declarations(data, workspace_specs)
        if package == "sqlx"
    }


def _sqlx_forwarding_features(
    data: dict[str, object], sqlx_aliases: frozenset[str]
) -> list[str]:
    """Return feature names that enable or transitively forward to `sqlx`."""
    features = data.get("features")
    if not isinstance(features, dict):
        return []
    aliases = set(sqlx_aliases) | {"sqlx"}
    direct: set[str] = set()
    local_edges: dict[str, set[str]] = {}
    for name, values in features.items():
        if not isinstance(name, str) or not isinstance(values, list):
            continue
        for value in values:
            if not isinstance(value, str):
                continue
            if value.startswith("dep:"):
                if value[4:] in aliases:
                    direct.add(name)
                continue
            if "/" in value:
                dep = value.split("/", 1)[0].rstrip("?")
                if dep in aliases:
                    direct.add(name)
                continue
            if value in aliases:
                direct.add(name)
                continue
            local_edges.setdefault(name, set()).add(value)
    tainted = set(direct)
    changed = True
    while changed:
        changed = False
        for name, deps in local_edges.items():
            if name not in tainted and any(dep in tainted for dep in deps):
                tainted.add(name)
                changed = True
    return sorted(tainted)


def check_no_normal_sqlx(
    root: Path,
    allowed: frozenset[str] = NORMAL_SQLX_ALLOWED_CRATES,
    *,
    _cache: _ScanCache | None = None,
) -> list[str]:
    """Enforce the normal-SQLx dependency and source boundary.

    Only `allowed` SQL-boundary crates may declare a normal/build `sqlx`
    dependency, forward a Cargo feature to `sqlx`, or name `sqlx` in production
    Rust source. Non-boundary crates should use the `neha-sql` /
    `neha-record-sql` helper layer instead of adding direct `sqlx` in any
    dependency section; direct `sqlx` or `sqlx-*` in `[dev-dependencies]` is
    separately guarded by `scripts/check_test_hygiene.py`. Test-only files,
    `#[cfg(test)]`, and `#[cfg(feature = "test-support")]` items are exempt
    from the production source token rule.
    """
    problems: list[str] = []
    cache = _cache or _ScanCache()
    workspace_specs = _workspace_dependency_specs(root)
    allowed_list = ", ".join(sorted(allowed))
    for manifest_path in sorted((root / "crates").glob("*/Cargo.toml")):
        try:
            data = tomllib.loads(manifest_path.read_text(encoding="utf-8"))
        except (OSError, tomllib.TOMLDecodeError):
            continue
        package = data.get("package")
        crate = (
            package.get("name")
            if isinstance(package, dict) and isinstance(package.get("name"), str)
            else manifest_path.parent.name
        )
        if crate in allowed:
            continue
        relative_manifest = manifest_path.relative_to(root).as_posix()
        aliases = _sqlx_dependency_aliases(data, workspace_specs)
        for alias, package_name, _, _ in _normal_build_dep_declarations(data, workspace_specs):
            if package_name == "sqlx":
                problems.append(
                    f"{relative_manifest}: normal/build dependency `{alias}` on `sqlx` is "
                    f"not allowed; only {allowed_list} may own direct SQLx "
                    "(use the `neha_sql` / `neha_record_sql` helper layer instead; "
                    "only SQL-boundary crates may own direct SQLx)"
                )
        for feature in _sqlx_forwarding_features(data, frozenset(aliases)):
            problems.append(
                f"{relative_manifest}: feature `{feature}` forwards to `sqlx`; "
                f"only {allowed_list} may own direct SQLx"
            )
        src_dir = manifest_path.parent / "src"
        if not src_dir.is_dir():
            continue
        test_only = cache.test_only_files(src_dir)
        for path in cache.rs_files(src_dir):
            if is_test_path(path, src_dir, test_only):
                continue
            cleaned, _ = cache.stripped_no_strings(path)
            rel = path.relative_to(root).as_posix()
            starts = _line_starts(cleaned)
            for match in SQLX_TOKEN_RE.finditer(cleaned):
                problems.append(
                    f"{rel}:{_line_of(starts, match.start())}: production code of `{crate}` "
                    "names `sqlx`; use the `neha_sql::db` type facade or a `neha_record_sql` "
                    "SQL API, or move the SQL into an allowed SQL crate "
                    "(tests/test-support are exempt)"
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


def check_event_table_reads(
    root: Path,
    allowlist: frozenset[str] = EVENT_READ_ALLOWLIST,
    *,
    _cache: _ScanCache | None = None,
) -> list[str]:
    """Reject production reads of the `events` table outside their owning modules."""
    problems: list[str] = []
    cache = _cache or _ScanCache()
    seen: set[str] = set()
    for src_dir in sorted((root / "crates").glob("*/src")):
        if not src_dir.is_dir():
            continue
        test_only = cache.test_only_files(src_dir)
        for path in cache.rs_files(src_dir):
            if is_test_path(path, src_dir, test_only):
                continue
            rel = path.relative_to(root).as_posix()
            raw = cache.raw_text(path)
            # SQL lives in string literals, so keep their contents and blank
            # only comments plus test-only cfg items and files.
            cleaned = strip_comments_and_strings(raw, preserve_strings=True)
            cleaned, _ = strip_cfg_test_items(cleaned)
            starts = _line_starts(cleaned)
            matched = False
            for label, pattern in EVENT_READ_PATTERNS:
                for match in pattern.finditer(cleaned):
                    matched = True
                    if rel in allowlist:
                        break
                    problems.append(
                        f"{rel}:{_line_of(starts, match.start())}: production code must not "
                        f"{label} (`{match.group(0)}`); materialize the fact in its canonical "
                        "projection table or add the owning module to EVENT_READ_ALLOWLIST"
                    )
                    break
            if matched:
                seen.add(rel)
    for rel in sorted(allowlist):
        if (root / rel).is_file() and rel not in seen:
            problems.append(
                f"{rel}: EVENT_READ_ALLOWLIST entry is stale: the module no longer reads "
                "`events`; remove it from the allowlist"
            )
    return problems


def _commands_module_depth(rel_in_commands: Path) -> int:
    """Return how many `super::` hops reach `commands` from one file under it."""
    return len(rel_in_commands.parts) - (1 if rel_in_commands.name == "mod.rs" else 0)


def _commands_import_heads(
    cleaned: str, depth: int
) -> dict[str, set[int]]:
    """Map each `commands::<head>` a cleaned module names to its lines.

    `use` trees are flattened (so `crate::commands::{a, b::c}` names both `a`
    and `b`), `super::` chains count exactly `depth` hops, and inline
    qualified paths (`crate::commands::x::y`, `super::super::x::y`) count the
    same way. `self::` and paths that stop before `commands` name nothing.
    """
    starts = _line_starts(cleaned)
    heads: dict[str, set[int]] = {}

    def record(head: str, offset: int) -> None:
        heads.setdefault(head, set()).add(_line_of(starts, offset))

    for use_tree in re.finditer(r"\buse\b([^;]*);", cleaned, re.DOTALL):
        for leaf, _alias in _flatten_use_paths(use_tree.group(1)):
            segments = list(leaf)
            if not segments:
                continue
            if segments[0] == "crate":
                if len(segments) >= 3 and segments[1] == "commands":
                    record(segments[2], use_tree.start(1))
                continue
            if segments[0] == "self":
                continue
            hops = 0
            while segments and segments[0] == "super":
                hops += 1
                segments = segments[1:]
            if hops == depth and segments:
                record(segments[0], use_tree.start(1))
    for match in re.finditer(
        r"\bcrate\s*::\s*commands\s*::\s*([A-Za-z_][A-Za-z0-9_]*)", cleaned
    ):
        record(match.group(1), match.start())
    for match in re.finditer(
        r"((?:\bsuper\s*::\s*)+)([A-Za-z_][A-Za-z0-9_]*)", cleaned
    ):
        if len(re.findall(r"\bsuper\b", match.group(1))) == depth:
            record(match.group(2), match.start())
    return heads


def check_command_domain_fences(
    root: Path,
    allowlist: frozenset[tuple[str, str]] = COMMAND_CROSS_DOMAIN_ALLOWLIST,
    *,
    _cache: _ScanCache | None = None,
) -> list[str]:
    """Reject unclassified modules, the full context, and unapproved imports.

    Every top-level file or directory under `crates/neha-space/src/commands/`
    must be classified by `COMMAND_DOMAIN_MODULES` or `COMMAND_SHARED_MODULES`;
    an unclassified entry and a stale entry both fail. Production domain files
    must not use `CommandContext` / `CommandContextBuilder` or build one through
    `CommandPlane::dispatch_context` / `dispatch_context_builder`,
    and may import another domain only through the shrinking allowlist. The
    orchestration root (`commands.rs`) and `commands/dispatch/mod.rs` hold the
    dispatch facade; every other `dispatch/*.rs` router file is held to the
    context ban.
    """
    problems: list[str] = []
    commands_dir = root / "crates" / "neha-space" / "src" / "commands"
    if not commands_dir.is_dir():
        return problems
    top_level: set[str] = set()
    for entry in sorted(commands_dir.iterdir(), key=lambda path: path.name):
        if entry.name == "mod.rs":
            continue
        if entry.is_file() and entry.suffix != ".rs":
            problems.append(
                f"crates/neha-space/src/commands/{entry.name}: unclassified entry in commands/; "
                "remove it or classify a module in COMMAND_DOMAIN_MODULES or "
                "COMMAND_SHARED_MODULES"
            )
            continue
        name = entry.stem if entry.is_file() else entry.name
        top_level.add(name)
        if name not in COMMAND_DOMAIN_MODULES and name not in COMMAND_SHARED_MODULES:
            problems.append(
                f"crates/neha-space/src/commands/{entry.name}: unclassified command module; "
                f"add {name!r} to COMMAND_DOMAIN_MODULES or COMMAND_SHARED_MODULES"
            )
    for name in sorted(set(COMMAND_DOMAIN_MODULES) - top_level):
        problems.append(
            "scripts/check_arch.py: stale COMMAND_DOMAIN_MODULES entry "
            f"{name!r} — no commands/{name}.rs or commands/{name}/ exists; delete it"
        )
    for name in sorted(COMMAND_SHARED_MODULES - top_level):
        problems.append(
            "scripts/check_arch.py: stale COMMAND_SHARED_MODULES entry "
            f"{name!r} — no commands/{name}.rs or commands/{name}/ exists; delete it"
        )
    src_dir = commands_dir.parent
    test_only = (
        _cache.test_only_files(src_dir) if _cache is not None else collect_test_only_files(src_dir)
    )
    rs_files = (
        _cache.rs_files(commands_dir) if _cache is not None else sorted(commands_dir.rglob("*.rs"))
    )
    seen_allowlisted: set[tuple[str, str]] = set()
    reported: set[tuple[str, str, int]] = set()
    for path in rs_files:
        rel_in_commands = path.relative_to(commands_dir)
        if rel_in_commands.as_posix() in ("mod.rs", "dispatch/mod.rs"):
            continue
        if is_test_path(path, src_dir, test_only):
            continue
        top = (
            rel_in_commands.parts[0][:-3]
            if len(rel_in_commands.parts) == 1
            else rel_in_commands.parts[0]
        )
        source_domain = COMMAND_DOMAIN_MODULES.get(top)
        is_dispatch_router = top == "dispatch"
        if source_domain is None and not is_dispatch_router:
            continue
        cleaned, _ = (
            _cache.stripped_no_strings(path)
            if _cache is not None
            else strip_cfg_test_items(strip_comments_and_strings(path.read_text(encoding="utf-8")))
        )
        rel = path.relative_to(root).as_posix()
        subject = (
            f"commands::{source_domain}"
            if source_domain is not None
            else "commands::dispatch"
        )
        for match in COMMAND_CONTEXT_RE.finditer(cleaned):
            lineno = cleaned.count("\n", 0, match.start()) + 1
            problems.append(
                f"{rel}:{lineno}: {subject} must not use `CommandContext` or "
                "`CommandContextBuilder`; pass the domain environment from dispatch"
            )
        for match in COMMAND_DISPATCH_CONTEXT_RE.finditer(cleaned):
            lineno = cleaned.count("\n", 0, match.start()) + 1
            problems.append(
                f"{rel}:{lineno}: {subject} must not construct `CommandContext` through "
                "`CommandPlane::dispatch_context`; pass the domain environment from dispatch"
            )
        if source_domain is None:
            continue
        for head, lines in sorted(
            _commands_import_heads(cleaned, _commands_module_depth(rel_in_commands)).items()
        ):
            target_domain = COMMAND_DOMAIN_MODULES.get(head)
            if target_domain is None or target_domain == source_domain:
                continue
            edge = (source_domain, target_domain)
            if edge in allowlist:
                seen_allowlisted.add(edge)
                continue
            for lineno in sorted(lines):
                if (rel, head, lineno) in reported:
                    continue
                reported.add((rel, head, lineno))
                problems.append(
                    f"{rel}:{lineno}: commands::{source_domain} must not import "
                    f"commands::{head} ({target_domain}); route the need through a shared "
                    "support module or the orchestration root"
                )
    for stale_src, stale_dst in sorted(allowlist - seen_allowlisted):
        problems.append(
            "scripts/check_arch.py: stale COMMAND_CROSS_DOMAIN_ALLOWLIST entry "
            f"({stale_src!r}, {stale_dst!r}) — the last import is gone, delete it to tighten the ratchet"
        )
    return problems


_TS_REGEX_PREFIX_CHARS = set("(,=:[!&|?{};+-*%<>~^")


def strip_ts_comments(src: str) -> str:
    """Blank TypeScript/TSX comments while keeping literals and line numbers.

    Strings, template literals (including their `${...}` expressions), and
    regex literals are copied verbatim. Comments keep their newlines, so the
    returned text has the same line numbering as `src`; scanning the whole
    result lets `UI_API_PATH_RE` see a template interpolation that spans
    lines.
    """
    out: list[str] = []
    i = 0
    n = len(src)
    mode = "code"
    template_braces: list[int] = []
    brace_depth = 0
    last = ""

    def blank(start: int, end: int) -> None:
        out.append("".join("\n" if ch == "\n" else " " for ch in src[start:end]))

    while i < n:
        c = src[i]
        if mode == "template":
            if c == "\\" and i + 1 < n:
                out.append(src[i : i + 2])
                i += 2
                continue
            if c == "`":
                out.append(c)
                i += 1
                mode = "code"
                last = "`"
                continue
            if c == "$" and i + 1 < n and src[i + 1] == "{":
                out.append("${")
                i += 2
                template_braces.append(brace_depth)
                mode = "code"
                last = "{"
                continue
            out.append(c)
            i += 1
            continue
        if c == "/" and i + 1 < n and src[i + 1] == "/":
            if i > 0 and src[i - 1] == ":":
                # A URL in JSX text (`https://...`) is content, not a comment.
                out.append(c)
                i += 1
                continue
            end = src.find("\n", i + 2)
            end = n if end == -1 else end
            blank(i, end)
            i = end
            continue
        if c == "/" and i + 1 < n and src[i + 1] == "*":
            end = src.find("*/", i + 2)
            end = n if end == -1 else end + 2
            blank(i, end)
            i = end
            continue
        if c in ('"', "'"):
            quote = c
            j = i + 1
            while j < n:
                if src[j] == "\\":
                    j += 2
                    continue
                if src[j] == quote:
                    j += 1
                    break
                j += 1
            out.append(src[i:j])
            i = j
            last = quote
            continue
        if c == "`":
            out.append(c)
            i += 1
            mode = "template"
            continue
        if c == "/" and (last == "" or (last in _TS_REGEX_PREFIX_CHARS and last != "<")):
            j = i + 1
            in_class = False
            while j < n:
                ch = src[j]
                if ch == "\\":
                    j += 2
                    continue
                if ch == "[":
                    in_class = True
                elif ch == "]":
                    in_class = False
                elif ch == "/" and not in_class:
                    j += 1
                    break
                elif ch == "\n":
                    break
                j += 1
            out.append(src[i:j])
            i = j
            last = "/"
            continue
        if c == "{":
            brace_depth += 1
        elif c == "}":
            if template_braces and brace_depth == template_braces[-1]:
                template_braces.pop()
                out.append(c)
                i += 1
                mode = "template"
                continue
            brace_depth = max(0, brace_depth - 1)
        out.append(c)
        if not c.isspace():
            last = c
        i += 1
    return "".join(out)


def strip_java_comments(src: str) -> str:
    """Blank `//` and `/* ... */` comments in Java source while preserving newlines."""
    out: list[str] = []
    i = 0
    n = len(src)
    while i < n:
        c = src[i]
        if c == "/" and i + 1 < n and src[i + 1] == "/":
            end = src.find("\n", i + 2)
            end = n if end == -1 else end
            out.append(" " * (end - i))
            i = end
            continue
        if c == "/" and i + 1 < n and src[i + 1] == "*":
            end = src.find("*/", i + 2)
            end = n if end == -1 else end + 2
            out.append("".join("\n" if ch == "\n" else " " for ch in src[i:end]))
            i = end
            continue
        if c in ('"', "'"):
            quote = c
            j = i + 1
            while j < n:
                if src[j] == "\\":
                    j += 2
                    continue
                if src[j] == quote:
                    j += 1
                    break
                j += 1
            out.append(src[i:j])
            i = j
            continue
        out.append(c)
        i += 1
    return "".join(out)


def check_endpoint_paths(root: Path) -> list[str]:
    """Keep public API routes on the same declarations as their clients.

    Routers register `ep::` constants; the UI, Desktop shell, Android app,
    `neha-app` request builders, and Computer daemon must not embed raw `/api/`
    strings outside their generated endpoint declarations.
    """
    problems: list[str] = []
    for router in (
        "crates/neha-host/src/control_plane/routes/mod.rs",
        "crates/neha-deployment/src/runtime/space_routes.rs",
        "crates/neha-space/src/server/startup.rs",
    ):
        path = root / router
        if not path.is_file():
            continue
        source = strip_comments_and_strings(path.read_text(encoding="utf-8"), preserve_strings=True)
        for match in re.finditer(r"\.route\(\s*([^,]+),", source):
            arg = match[1].strip()
            if re.fullmatch(r"ep::[A-Z0-9_]+", arg):
                continue
            if arg in ('"/api/"', '"/api/{*rest}"') or (
                arg.startswith('"/') and not arg.startswith('"/api/')
            ):
                continue
            line = source.count("\n", 0, match.start()) + 1
            problems.append(f"{router}:{line}: register API paths with ep:: constants")

    ui = root / "ui/src"
    for path in sorted(ui.rglob("*.ts*")):
        if path.suffix not in (".ts", ".tsx"):
            continue
        rel = path.relative_to(ui)
        if rel.parts[0] == "generated" or re.search(r"\.(test|testkit)\.", path.name):
            continue
        source = strip_ts_comments(path.read_text(encoding="utf-8"))
        for match in UI_API_PATH_RE.finditer(source):
            number = source.count("\n", 0, match.start()) + 1
            problems.append(
                f"ui/src/{rel.as_posix()}:{number}: use hostEndpoints or spaceEndpoints"
            )
    desktop = root / "apps/desktop/src"
    if not desktop.is_dir():
        problems.append("apps/desktop/src: missing Desktop source directory for endpoint scan")
    else:
        for path in sorted(desktop.rglob("*.js")):
            rel = path.relative_to(desktop)
            if rel.parts[0] == "generated":
                continue
            source = strip_ts_comments(path.read_text(encoding="utf-8"))
            for match in UI_API_PATH_RE.finditer(source):
                number = source.count("\n", 0, match.start()) + 1
                problems.append(
                    f"apps/desktop/src/{rel.as_posix()}:{number}: use generated/endpoints.js constants"
                )
    android = root / "apps/android/android/app/src/main/java"
    if not android.is_dir():
        problems.append(
            "apps/android/android/app/src/main/java: missing Android source directory for endpoint scan"
        )
    else:
        for path in sorted(android.rglob("*.java")):
            rel = path.relative_to(android)
            if rel.as_posix() == "ai/neha/android/Endpoints.java":
                continue
            source = strip_java_comments(path.read_text(encoding="utf-8"))
            for match in JAVA_API_PATH_RE.finditer(source):
                number = source.count("\n", 0, match.start()) + 1
                problems.append(
                    f"apps/android/android/app/src/main/java/{rel.as_posix()}:{number}: "
                    "use Endpoints constants"
                )
    for relative in NEHA_APP_REQUEST_FILES:
        path = root / relative
        if not path.is_file():
            problems.append(
                f"{relative}: NEHA_APP_REQUEST_FILES lists a missing request-building file"
            )
            continue
        source = strip_comments_and_strings(
            path.read_text(encoding="utf-8"), preserve_strings=True
        )
        source, _ = strip_cfg_test_items(source)
        for number, line in enumerate(source.splitlines(), 1):
            if NEHA_APP_API_PATH_RE.search(line):
                problems.append(
                    f"{relative}:{number}: use host_api or space_api endpoint constants"
                )
    daemon = root / "crates/neha-computer-daemon/src/daemon"
    if not daemon.is_dir():
        problems.append(
            "crates/neha-computer-daemon/src/daemon: missing Computer daemon directory for endpoint scan"
        )
    else:
        for path in sorted(daemon.rglob("*.rs")):
            relative = path.relative_to(root).as_posix()
            source = strip_comments_and_strings(
                path.read_text(encoding="utf-8"), preserve_strings=True
            )
            source, _ = strip_cfg_test_items(source)
            for number, line in enumerate(source.splitlines(), 1):
                if NEHA_APP_API_PATH_RE.search(line):
                    problems.append(
                        f"{relative}:{number}: use neha::with_computer_bot_endpoints! constants"
                    )
    return problems


def run_checks(
    root: Path,
    allowlist: frozenset[tuple[str, str]] = NEHA_SPACE_UPWARD_ALLOWLIST,
    layer_allowlist: frozenset[tuple[str, str]] = WORKSPACE_LAYER_ALLOWLIST,
    *,
    with_metadata: bool = False,
    information_schema_allowlist: frozenset[str] = INFORMATION_SCHEMA_ALLOWLIST,
    domain_io_allowlist: frozenset[tuple[str, str, str]] = DOMAIN_IO_ALLOWLIST,
    event_read_allowlist: frozenset[str] = EVENT_READ_ALLOWLIST,
    normal_sqlx_allowed: frozenset[str] = NORMAL_SQLX_ALLOWED_CRATES,
    command_domain_allowlist: frozenset[tuple[str, str]] = COMMAND_CROSS_DOMAIN_ALLOWLIST,
) -> list[str]:
    problems: list[str] = []
    cache = _ScanCache()
    manifests, arch, workspace_renames, layer_problems = check_workspace_layers(
        root, layer_allowlist
    )
    problems.extend(layer_problems)
    problems.extend(check_domain_dependency_rules(root, manifests, arch))
    problems.extend(check_domain_io_fence(root, arch, domain_io_allowlist, _cache=cache))
    if with_metadata:
        problems.extend(
            check_workspace_metadata(root, manifests, arch, layer_allowlist)
        )
    problems.extend(check_crate_deps(root, manifests, workspace_renames))
    problems.extend(check_control_plane_isolation(root, _cache=cache))
    problems.extend(check_control_plane_store_boundary(root, _cache=cache))
    problems.extend(check_endpoint_paths(root))
    problems.extend(check_neha_space_layering(root, allowlist, _cache=cache))
    problems.extend(
        check_command_domain_fences(root, command_domain_allowlist, _cache=cache)
    )
    problems.extend(
        check_no_information_schema(root, information_schema_allowlist, _cache=cache)
    )
    problems.extend(check_no_normal_sqlx(root, normal_sqlx_allowed, _cache=cache))
    problems.extend(check_event_table_reads(root, event_read_allowlist, _cache=cache))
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
