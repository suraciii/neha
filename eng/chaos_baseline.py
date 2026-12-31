#!/usr/bin/env python3
"""Validate or regenerate the N-1 baseline used by the Cluster chaos suite.

The baseline is the last main commit whose Space schema is exactly one behind
the current checkout. Its independently versioned Host must still be supported.
It is recorded in eng/chaos-baseline.lock, which is the
single source for the N-1 revision: the Preflight job validates it, and
eng/test-chaos.sh builds the old binary from it.
"""

from __future__ import annotations

import argparse
import re
import subprocess
import sys
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
# The schema constant moved from the Space crate into the Record SQL adapter
# and then into the domain crate. Prefer the newest path; historical baseline
# commits still carry the older one, so every lookup falls back through the
# list.
SCHEMA_PATHS = (
    Path("crates/neha/src/schema.rs"),
    Path("crates/neha-record-sql/src/schema.rs"),
    Path("crates/neha-space/src/schema.rs"),
)
SCHEMA_PATH = SCHEMA_PATHS[0]
# The Host schema constant moved from neha-host into the domain crate. Prefer
# the newest path; historical baseline commits still carry the older one, so
# every lookup falls back through the list.
HOST_PATHS = (
    Path("crates/neha/src/schema.rs"),
    Path("crates/neha-host/src/lib.rs"),
)
HOST_PATH = HOST_PATHS[0]
LOCK_PATH = Path("eng/chaos-baseline.lock")
SCHEMA_RE = re.compile(r"^pub const SCHEMA_VERSION: i64 = (\d+);", re.MULTILINE)
HOST_RE = re.compile(r"^pub const HOST_SCHEMA_VERSION: i64 = (\d+);", re.MULTILINE)
REV_RE = re.compile(r"^[0-9a-f]{40}$")


class BaselineError(Exception):
    """An actionable baseline problem, printed without a traceback."""


def run_git(*args: str) -> subprocess.CompletedProcess[str]:
    return subprocess.run(["git", *args], cwd=ROOT, text=True, capture_output=True)


def git(*args: str) -> str:
    result = run_git(*args)
    if result.returncode != 0:
        detail = result.stderr.strip() or result.stdout.strip()
        raise BaselineError(f"git {' '.join(args)} failed: {detail}")
    return result.stdout.strip()


def schema_from(text: str, path: Path = SCHEMA_PATH) -> int:
    match = SCHEMA_RE.search(text)
    if match is None:
        raise BaselineError(f"no SCHEMA_VERSION in {path}")
    return int(match.group(1))


def current_schema() -> int:
    for path in SCHEMA_PATHS:
        candidate = ROOT / path
        if not candidate.is_file():
            continue
        try:
            text = candidate.read_text(encoding="utf-8")
        except OSError as error:
            raise BaselineError(f"cannot read {path}: {error}") from error
        if SCHEMA_RE.search(text) is not None:
            return schema_from(text, path)
    raise BaselineError(
        "cannot read SCHEMA_VERSION from " + " or ".join(str(path) for path in SCHEMA_PATHS)
    )


def _schema_at_ref(rev: str) -> tuple[int, Path] | None:
    for path in SCHEMA_PATHS:
        show = run_git("show", f"{rev}:{path.as_posix()}")
        if show.returncode != 0:
            continue
        if SCHEMA_RE.search(show.stdout) is None:
            continue
        return schema_from(show.stdout, path), path
    return None


def schema_at(rev: str) -> int:
    """Return the schema at a revision, fetching that commit on a shallow clone."""
    found = _schema_at_ref(rev)
    if found is not None:
        return found[0]
    fetch = run_git("fetch", "--no-tags", "--depth=1", "origin", rev)
    found = _schema_at_ref(rev)
    if found is not None:
        return found[0]
    if fetch.returncode != 0:
        detail = fetch.stderr.strip() or fetch.stdout.strip()
        raise BaselineError(f"cannot fetch {rev}: {detail}") from None
    paths = ", ".join(f"{rev}:{path.as_posix()}" for path in SCHEMA_PATHS)
    raise BaselineError(f"cannot read SCHEMA_VERSION from {paths}")


def host_schema_from(text: str, path: Path | str) -> int:
    match = HOST_RE.search(text)
    if match is None:
        raise BaselineError(f"no HOST_SCHEMA_VERSION in {path}")
    return int(match.group(1))


def current_host_schema() -> int:
    for path in HOST_PATHS:
        candidate = ROOT / path
        if not candidate.is_file():
            continue
        try:
            text = candidate.read_text(encoding="utf-8")
        except OSError as error:
            raise BaselineError(f"cannot read {path}: {error}") from error
        if HOST_RE.search(text) is not None:
            return host_schema_from(text, path)
    raise BaselineError(
        "cannot read HOST_SCHEMA_VERSION from "
        + " or ".join(str(path) for path in HOST_PATHS)
    )


def _host_schema_at_ref(rev: str) -> tuple[int, Path] | None:
    for path in HOST_PATHS:
        show = run_git("show", f"{rev}:{path.as_posix()}")
        if show.returncode != 0:
            continue
        if HOST_RE.search(show.stdout) is None:
            continue
        return host_schema_from(show.stdout, path), path
    return None


def host_schema_at(rev: str) -> int:
    # schema_at has already fetched the baseline on shallow checkouts.
    found = _host_schema_at_ref(rev)
    if found is not None:
        return found[0]
    paths = ", ".join(f"{rev}:{path.as_posix()}" for path in HOST_PATHS)
    raise BaselineError(f"cannot read HOST_SCHEMA_VERSION from {paths}")


def supported_host_schema(rev: str) -> int:
    host = host_schema_at(rev)
    current = current_host_schema()
    # Match OLDEST_SUPPORTED_HOST_VERSION in neha-deployment.
    if not current - 2 <= host <= current:
        raise BaselineError(
            f"{rev} has Host schema {host}, outside the supported range "
            f"{current - 2}..{current}; choose a compatible Space N-1 baseline."
        )
    return host


def load_lock() -> tuple[int, int, str]:
    try:
        data = tomllib.loads((ROOT / LOCK_PATH).read_text(encoding="utf-8"))
    except OSError as error:
        raise BaselineError(
            f"cannot read {LOCK_PATH}: {error}; run `just chaos-baseline`"
        ) from error
    except tomllib.TOMLDecodeError as error:
        raise BaselineError(f"{LOCK_PATH} is not valid TOML: {error}") from error
    schema = data.get("schema")
    host = data.get("host_schema")
    rev = data.get("rev")
    if (
        type(schema) is not int
        or type(host) is not int
        or not isinstance(rev, str)
        or not REV_RE.fullmatch(rev)
    ):
        raise BaselineError(
            f"{LOCK_PATH} must contain integer schema and host_schema values and a 40-character hex rev"
        )
    return schema, host, rev


def write_lock(schema: int, host: int, rev: str) -> None:
    path = ROOT / LOCK_PATH
    tmp = path.with_name(path.name + ".tmp")
    tmp.write_text(
        "# The real N-1 baseline for the Cluster chaos suite.\n"
        "#\n"
        "# Generated by `just chaos-baseline`; do not edit. Space is N-1; Host is N-2 or newer.\n"
        f"schema = {schema}\n"
        f"host_schema = {host}\n"
        f'rev = "{rev}"\n',
        encoding="utf-8",
    )
    tmp.replace(path)


def validate(*, fetch: bool = True) -> tuple[int, int, str]:
    current = current_schema()
    schema, host, rev = load_lock()
    expected = current - 1
    if schema != expected:
        raise BaselineError(
            f"{LOCK_PATH} pins schema {schema}, but the checkout is schema {current}; "
            f"N-1 is {expected}. Run `just chaos-baseline` after committing the schema bump."
        )
    if not fetch and run_git("cat-file", "-e", f"{rev}^{{commit}}").returncode != 0:
        current_host = current_host_schema()
        if not current_host - 2 <= host <= current_host:
            raise BaselineError(
                f"{LOCK_PATH} pins Host schema {host}, outside the supported range "
                f"{current_host - 2}..{current_host}; run `just chaos-baseline`."
            )
        return schema, host, rev
    actual = schema_at(rev)
    if actual != schema:
        raise BaselineError(
            f"{LOCK_PATH} says schema {schema}, but {rev} has schema {actual}; "
            "run `just chaos-baseline` to refresh the pin."
        )
    actual_host = supported_host_schema(rev)
    if actual_host != host:
        raise BaselineError(
            f"{LOCK_PATH} says Host schema {host}, but {rev} has Host schema {actual_host}; "
            "run `just chaos-baseline` to refresh the pin."
        )
    return schema, host, rev


def find_baseline(current: int) -> str:
    head = schema_at("HEAD")
    if head != current:
        raise BaselineError(
            f"HEAD has schema {head}, but the working tree has schema {current}; "
            "commit the schema bump first, then run `just chaos-baseline`."
        )

    if git("rev-parse", "--is-shallow-repository") == "true":
        raise BaselineError(
            "the schema-baseline generator needs full history; "
            "run `git fetch --unshallow` and retry."
        )
    fetch = run_git(
        "fetch", "--no-tags", "origin", "main:refs/remotes/origin/main"
    )
    if fetch.returncode != 0:
        detail = fetch.stderr.strip() or fetch.stdout.strip()
        raise BaselineError(f"cannot refresh origin/main: {detail}")

    # On a schema-bump pull request, the refreshed origin/main is the last N-1
    # commit. After the bump lands, it has the current schema and the parent of
    # the bump commit is the last N-1 commit.
    origin_rev = git("rev-parse", "--verify", "origin/main")
    origin_schema = schema_at(origin_rev)
    if origin_schema == current - 1:
        return origin_rev
    if origin_schema != current:
        raise BaselineError(
            f"origin/main has schema {origin_schema}, but the checkout has {current}; "
            "rebase onto the current main and retry."
        )

    log = git(
        "log",
        "--first-parent",
        "--format=%H",
        "HEAD",
        "--",
        *(path.as_posix() for path in SCHEMA_PATHS),
    )
    for sha in log.splitlines():
        if schema_at(sha) != current:
            continue
        parent = git("rev-parse", f"{sha}^")
        parent_schema = schema_at(parent)
        if parent_schema == current - 1:
            return parent
        # A later schema.rs edit keeps the current schema; keep looking for the
        # commit whose parent is the N-1 schema.
    raise BaselineError(
        f"cannot find the commit that introduced schema {current}; "
        "fetch full history and commit the schema bump."
    )


def check(*, fetch: bool = True) -> None:
    schema, host, rev = validate(fetch=fetch)
    print(f"chaos baseline: Space schema {schema}, Host schema {host} at {rev}")


def print_rev() -> None:
    _, _, rev = validate()
    print(rev)


def update() -> None:
    current = current_schema()
    baseline = find_baseline(current)
    schema = schema_at(baseline)
    if schema != current - 1:
        raise BaselineError(
            f"{baseline} has schema {schema}, but N-1 is {current - 1}; refusing to write"
        )
    host = supported_host_schema(baseline)
    write_lock(schema, host, baseline)
    print(f"wrote {LOCK_PATH}: Space schema {schema}, Host schema {host} at {baseline}")


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("command", choices=("check", "rev", "update"))
    parser.add_argument(
        "--no-fetch",
        action="store_true",
        help="Skip fetching a missing baseline commit on a shallow clone (check only)",
    )
    args = parser.parse_args()
    if args.no_fetch and args.command != "check":
        parser.error("--no-fetch is only supported with `check`")
    try:
        if args.command == "check":
            check(fetch=not args.no_fetch)
        elif args.command == "rev":
            print_rev()
        else:
            update()
    except BaselineError as error:
        print(f"chaos baseline: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
