#!/usr/bin/env python3
"""Prune expired Nightly container image versions from GHCR safely.

Only deletes versions in the named packages that either:
  1. Carry exclusively dated Nightly snapshot tags (`nightly-YYYYMMDD-g<sha>`)
     older than `--retention-days` (while always keeping the newest
     `--min-keep` snapshots), or
  2. Are untagged (`tags == []`), older than `--retention-days`, and provably
     not referenced by any kept tagged manifest index (fail-closed: if any kept
     tagged manifest cannot be inspected, or if any expired tagged version
     could not be deleted, untagged pruning is skipped for that package).

Stable, Beta, active `:nightly`, build-cache, and any unrecognized tags are
never deleted.
"""

from __future__ import annotations

import argparse
import dataclasses
import datetime as dt
import json
import os
import re
import subprocess
import sys
import urllib.error
import urllib.parse
import urllib.request
from typing import Any, Callable

DEFAULT_PACKAGES = (
    "neha-space",
    "neha-supervisor",
    "neha-worker",
    "neha-worker-bin",
    "neha-supervisor-k8s",
    "neha-relay",
)

NIGHTLY_SNAPSHOT_TAG_RE = re.compile(r"^nightly-[0-9]{8}-g[0-9a-f]{7,40}$")
DIGEST_RE = re.compile(r"^sha256:[0-9a-f]{64}$")
NEXT_LINK_RE = re.compile(r'<([^>]+)>;\s*rel="next"')
INDEX_MEDIA_TYPES = (
    "application/vnd.oci.image.index.v1+json",
    "application/vnd.docker.distribution.manifest.list.v2+json",
)


@dataclasses.dataclass(frozen=True)
class PruneResult:
    kept_tagged: int = 0
    pruned_tagged: int = 0
    pruned_untagged: int = 0
    failed_deletes: int = 0


def is_nightly_snapshot_tag(tag: str) -> bool:
    """Return True only for dated Nightly snapshot tags (`nightly-YYYYMMDD-g<sha>`)."""
    return bool(NIGHTLY_SNAPSHOT_TAG_RE.fullmatch(tag))


def parse_timestamp(raw: str) -> dt.datetime:
    """Parse an ISO-8601 UTC timestamp returned by the GitHub Packages API."""
    text = raw.strip()
    if text.endswith("Z"):
        text = text[:-1] + "+00:00"
    parsed = dt.datetime.fromisoformat(text)
    if parsed.tzinfo is None:
        parsed = parsed.replace(tzinfo=dt.timezone.utc)
    return parsed.astimezone(dt.timezone.utc)


def version_tags(version: dict[str, Any]) -> list[str]:
    """Return container tags for a package version; fail closed on malformed payloads."""
    metadata = version.get("metadata")
    if not isinstance(metadata, dict):
        raise ValueError(f"package version {version.get('id')!r} has malformed metadata")
    container = metadata.get("container")
    if not isinstance(container, dict):
        raise ValueError(f"package version {version.get('id')!r} has malformed container metadata")
    raw_tags = container.get("tags")
    if not isinstance(raw_tags, list) or not all(isinstance(tag, str) and tag for tag in raw_tags):
        raise ValueError(f"package version {version.get('id')!r} has malformed tags: {raw_tags!r}")
    return list(raw_tags)


def version_timestamp(version: dict[str, Any]) -> dt.datetime:
    raw = version.get("updated_at") or version.get("created_at")
    if not isinstance(raw, str) or not raw.strip():
        raise ValueError(f"package version {version.get('id')!r} has no timestamp")
    return parse_timestamp(raw)


def is_nightly_snapshot_only(version: dict[str, Any]) -> bool:
    """True when the version has at least one tag and all tags are Nightly snapshots."""
    tags = version_tags(version)
    return bool(tags) and all(is_nightly_snapshot_tag(tag) for tag in tags)


def split_tagged_versions(
    versions: list[dict[str, Any]],
    *,
    now: dt.datetime,
    retention_days: int,
    min_keep: int,
) -> tuple[list[dict[str, Any]], list[dict[str, Any]]]:
    """Partition tagged versions into `(kept_tagged, expired_nightly_tagged)`."""
    if retention_days < 0:
        raise ValueError("retention_days must be non-negative")
    if min_keep < 0:
        raise ValueError("min_keep must be non-negative")

    cutoff = now - dt.timedelta(days=retention_days)
    snapshot_only: list[tuple[dt.datetime, int, dict[str, Any]]] = []
    kept_tagged: list[dict[str, Any]] = []

    for version in versions:
        tags = version_tags(version)
        if not tags:
            continue
        if is_nightly_snapshot_only(version):
            ts = version_timestamp(version)
            vid = int(version.get("id", 0))
            snapshot_only.append((ts, vid, version))
        else:
            # Any version carrying :nightly, :latest, :beta, CalVer, or an
            # unrecognized tag is protected unconditionally.
            kept_tagged.append(version)

    snapshot_only.sort(key=lambda item: (item[0], item[1]), reverse=True)
    expired_nightly: list[dict[str, Any]] = []
    for index, (ts, _vid, version) in enumerate(snapshot_only):
        if index < min_keep or ts >= cutoff:
            kept_tagged.append(version)
        else:
            expired_nightly.append(version)

    return kept_tagged, expired_nightly


def old_untagged_candidates(
    versions: list[dict[str, Any]],
    *,
    now: dt.datetime,
    retention_days: int,
) -> list[dict[str, Any]]:
    """Return untagged versions with valid sha256 digests older than `retention_days`."""
    cutoff = now - dt.timedelta(days=retention_days)
    candidates: list[dict[str, Any]] = []
    for version in versions:
        if version_tags(version):
            continue
        digest = version.get("name")
        if not isinstance(digest, str) or not DIGEST_RE.fullmatch(digest):
            continue
        if version_timestamp(version) < cutoff:
            candidates.append(version)
    return candidates


def select_untagged_to_prune(
    versions: list[dict[str, Any]],
    *,
    now: dt.datetime,
    retention_days: int,
    protected_digests: set[str] | None,
) -> list[dict[str, Any]]:
    """Return untagged versions safe to delete, or empty when fail-closed (`None`)."""
    if protected_digests is None:
        return []
    return [
        version
        for version in old_untagged_candidates(
            versions,
            now=now,
            retention_days=retention_days,
        )
        if version["name"] not in protected_digests
    ]


def collect_referenced_digests(
    root_digests: list[str],
    fetch_manifest: Callable[[str], dict[str, Any]],
) -> set[str]:
    """Walk OCI image indexes starting at `root_digests` and return all live digests."""
    protected: set[str] = set()
    queue = [digest for digest in root_digests if DIGEST_RE.fullmatch(digest)]
    inspected: set[str] = set()

    while queue:
        digest = queue.pop()
        protected.add(digest)
        if digest in inspected:
            continue
        inspected.add(digest)
        manifest = fetch_manifest(digest)
        manifests = manifest.get("manifests")
        if not isinstance(manifests, list):
            continue
        for entry in manifests:
            if not isinstance(entry, dict):
                continue
            child_digest = entry.get("digest")
            if not isinstance(child_digest, str) or not DIGEST_RE.fullmatch(child_digest):
                continue
            protected.add(child_digest)
            media_type = str(entry.get("mediaType") or "")
            if media_type in INDEX_MEDIA_TYPES and child_digest not in inspected:
                queue.append(child_digest)

    return protected


def _github_request(
    url: str,
    *,
    token: str,
    method: str = "GET",
) -> tuple[int, Any, dict[str, str]]:
    request = urllib.request.Request(
        url,
        method=method,
        headers={
            "Accept": "application/vnd.github+json",
            "Authorization": f"Bearer {token}",
            "X-GitHub-Api-Version": "2022-11-28",
            "User-Agent": "neha-nightly-container-prune",
        },
    )
    try:
        with urllib.request.urlopen(request, timeout=30) as response:
            body = response.read().decode("utf-8")
            headers = {key.lower(): value for key, value in response.headers.items()}
            payload = json.loads(body) if body.strip() else None
            return response.status, payload, headers
    except urllib.error.HTTPError as error:
        body = error.read().decode("utf-8", errors="replace")
        headers = {key.lower(): value for key, value in error.headers.items()}
        return error.code, body, headers


def list_package_versions(
    *,
    owner_type: str,
    owner: str,
    package: str,
    token: str,
    request_fn: Callable[..., tuple[int, Any, dict[str, str]]] = _github_request,
) -> list[dict[str, Any]] | None:
    encoded_owner = urllib.parse.quote(owner, safe="")
    encoded_pkg = urllib.parse.quote(package, safe="")
    url: str | None = (
        f"https://api.github.com/{owner_type}/{encoded_owner}/packages/container/"
        f"{encoded_pkg}/versions?per_page=100"
    )
    results: list[dict[str, Any]] = []
    while url:
        status, payload, headers = request_fn(url, token=token)
        if status == 404:
            return None
        if status != 200 or not isinstance(payload, list):
            raise RuntimeError(
                f"GitHub API returned HTTP {status} listing {package}: {payload}"
            )
        results.extend(payload)
        link = headers.get("link", "")
        match = NEXT_LINK_RE.search(link)
        url = match.group(1) if match else None
    return results


def delete_package_version(
    *,
    owner_type: str,
    owner: str,
    package: str,
    version_id: int,
    token: str,
    request_fn: Callable[..., tuple[int, Any, dict[str, str]]] = _github_request,
) -> None:
    encoded_owner = urllib.parse.quote(owner, safe="")
    encoded_pkg = urllib.parse.quote(package, safe="")
    url = (
        f"https://api.github.com/{owner_type}/{encoded_owner}/packages/container/"
        f"{encoded_pkg}/versions/{version_id}"
    )
    status, payload, _headers = request_fn(url, token=token, method="DELETE")
    if status not in (200, 204, 404):
        raise RuntimeError(
            f"GitHub API returned HTTP {status} deleting {package} version {version_id}: {payload}"
        )


def inspect_ghcr_manifest(registry: str, owner: str, package: str, digest: str) -> dict[str, Any]:
    reference = f"{registry}/{owner.lower()}/{package}@{digest}"
    result = subprocess.run(
        ["docker", "buildx", "imagetools", "inspect", "--raw", reference],
        capture_output=True,
        text=True,
        timeout=30,
        check=False,
    )
    if result.returncode != 0:
        raise RuntimeError(
            f"imagetools inspect failed for {reference}: {result.stderr.strip()}"
        )
    parsed = json.loads(result.stdout)
    if not isinstance(parsed, dict):
        raise RuntimeError(f"unexpected manifest payload for {reference}")
    return parsed


def prune_package(
    *,
    registry: str,
    owner_type: str,
    owner: str,
    package: str,
    token: str,
    now: dt.datetime,
    retention_days: int,
    min_keep: int,
    dry_run: bool,
    list_fn: Callable[[], list[dict[str, Any]] | None] | None = None,
    delete_fn: Callable[[int], None] | None = None,
    inspect_fn: Callable[[str], dict[str, Any]] | None = None,
) -> PruneResult:
    fetch_versions = list_fn or (
        lambda: list_package_versions(
            owner_type=owner_type,
            owner=owner,
            package=package,
            token=token,
        )
    )
    delete_version = delete_fn or (
        lambda version_id: delete_package_version(
            owner_type=owner_type,
            owner=owner,
            package=package,
            version_id=version_id,
            token=token,
        )
    )
    fetch_manifest = inspect_fn or (
        lambda digest: inspect_ghcr_manifest(registry, owner, package, digest)
    )

    versions = fetch_versions()
    if versions is None:
        print(f"{package}: package not found (404), skipping")
        return PruneResult()

    kept_tagged, expired_tagged = split_tagged_versions(
        versions,
        now=now,
        retention_days=retention_days,
        min_keep=min_keep,
    )

    pruned_tagged = 0
    failed_tagged = 0
    for version in expired_tagged:
        version_id = int(version["id"])
        tag_desc = ",".join(version_tags(version))
        action = "would delete" if dry_run else "deleting"
        print(f"{package}: {action} expired nightly tag id={version_id} ({tag_desc})")
        if dry_run:
            pruned_tagged += 1
            continue
        try:
            delete_version(version_id)
            pruned_tagged += 1
        except Exception as error:  # noqa: BLE001 — continue pruning other versions
            failed_tagged += 1
            print(
                f"::warning::{package}: failed to delete expired nightly tag "
                f"id={version_id} ({tag_desc}): {error}",
                file=sys.stderr,
            )

    # Short-circuit manifest inspection when there are no old untagged versions
    # to prune, and skip untagged pruning altogether if any expired tagged
    # manifest survived deletion so its child digests stay intact.
    untagged_candidates = old_untagged_candidates(
        versions,
        now=now,
        retention_days=retention_days,
    )
    protected_digests: set[str] | None = None
    if failed_tagged > 0:
        print(
            f"::warning::{package}: skipping untagged pruning because "
            f"{failed_tagged} expired tagged version(s) could not be deleted",
            file=sys.stderr,
        )
    elif untagged_candidates:
        kept_digests: list[str] = []
        missing_digest = False
        for version in kept_tagged:
            digest = version.get("name")
            if isinstance(digest, str) and DIGEST_RE.fullmatch(digest):
                kept_digests.append(digest)
            else:
                missing_digest = True
                break

        if missing_digest:
            print(
                f"::warning::{package}: skipping untagged pruning because a kept "
                "tagged version has no valid sha256 digest",
                file=sys.stderr,
            )
        else:
            try:
                protected_digests = collect_referenced_digests(
                    kept_digests,
                    fetch_manifest,
                )
            except Exception as error:  # noqa: BLE001 — fail closed on any inspection error
                print(
                    f"::warning::{package}: skipping untagged pruning because manifest "
                    f"inspection failed ({error})",
                    file=sys.stderr,
                )

    expired_untagged = select_untagged_to_prune(
        versions,
        now=now,
        retention_days=retention_days,
        protected_digests=protected_digests,
    )

    pruned_untagged = 0
    failed_untagged = 0
    for version in expired_untagged:
        version_id = int(version["id"])
        digest_desc = str(version.get("name", ""))[:19]
        action = "would delete" if dry_run else "deleting"
        print(f"{package}: {action} unreferenced untagged id={version_id} ({digest_desc})")
        if dry_run:
            pruned_untagged += 1
            continue
        try:
            delete_version(version_id)
            pruned_untagged += 1
        except Exception as error:  # noqa: BLE001 — continue pruning other versions
            failed_untagged += 1
            print(
                f"::warning::{package}: failed to delete unreferenced untagged "
                f"id={version_id} ({digest_desc}): {error}",
                file=sys.stderr,
            )

    result = PruneResult(
        kept_tagged=len(kept_tagged),
        pruned_tagged=pruned_tagged,
        pruned_untagged=pruned_untagged,
        failed_deletes=failed_tagged + failed_untagged,
    )
    print(
        f"{package}: kept_tagged={result.kept_tagged} "
        f"pruned_tagged={result.pruned_tagged} "
        f"pruned_untagged={result.pruned_untagged} "
        f"failed_deletes={result.failed_deletes}"
    )
    return result


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--owner", required=True, help="GHCR account or organization")
    parser.add_argument(
        "--owner-type",
        choices=("users", "orgs"),
        default="users",
        help="GitHub Packages API owner namespace (default: users)",
    )
    parser.add_argument("--registry", default="ghcr.io", help="Container registry host")
    parser.add_argument(
        "--packages",
        nargs="+",
        default=list(DEFAULT_PACKAGES),
        help="Container package names to prune",
    )
    parser.add_argument(
        "--retention-days",
        type=int,
        default=14,
        help="Delete Nightly snapshots older than this many days (default: 14)",
    )
    parser.add_argument(
        "--min-keep",
        type=int,
        default=3,
        help="Always keep at least this many recent Nightly snapshots (default: 3)",
    )
    parser.add_argument("--dry-run", action="store_true", help="Report without deleting")
    parser.add_argument(
        "--best-effort",
        action="store_true",
        help="Warn on GHCR API or deletion errors instead of exiting non-zero",
    )
    args = parser.parse_args(argv)

    token = os.environ.get("GH_TOKEN") or os.environ.get("GITHUB_TOKEN") or ""
    if not token:
        print("::error::GH_TOKEN or GITHUB_TOKEN is required to prune GHCR packages", file=sys.stderr)
        return 1

    now = dt.datetime.now(dt.timezone.utc)
    total_tagged = 0
    total_untagged = 0
    total_failures = 0
    for package in args.packages:
        try:
            result = prune_package(
                registry=args.registry,
                owner_type=args.owner_type,
                owner=args.owner,
                package=package,
                token=token,
                now=now,
                retention_days=args.retention_days,
                min_keep=args.min_keep,
                dry_run=args.dry_run,
            )
            total_tagged += result.pruned_tagged
            total_untagged += result.pruned_untagged
            total_failures += result.failed_deletes
        except Exception as error:  # noqa: BLE001 — isolate per-package failures
            total_failures += 1
            print(f"::warning::{package}: prune failed ({error})", file=sys.stderr)

    print(
        f"summary: pruned_tagged={total_tagged} pruned_untagged={total_untagged} "
        f"failed={total_failures} (dry_run={args.dry_run})"
    )
    if total_failures > 0 and not args.best_effort:
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
