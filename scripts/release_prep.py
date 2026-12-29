#!/usr/bin/env python3
"""Preflight check and version-cut helper for Neha releases.

Reuses scripts/android_release.py as the CalVer authority so release tagging,
version bumping, changelog cutting, and official manifest key readiness follow
one contract.

Run with:
  python3 scripts/release_prep.py check [--online]
  python3 scripts/release_prep.py cut <version> [--date YYYY-MM-DD]
  python3 scripts/release_prep.py render-notes <version> [--previous-tag TAG] [--out PATH]
  python3 scripts/release_prep.py previous-tag --version <version> [--include-prerelease]
"""

from __future__ import annotations

import argparse
from datetime import date
import json
import re
import subprocess
import sys
import tomllib
from pathlib import Path
from typing import Callable, Iterable

SCRIPT_DIR = Path(__file__).resolve().parent
if str(SCRIPT_DIR) not in sys.path:
    sys.path.insert(0, str(SCRIPT_DIR))

import android_release

ROOT = SCRIPT_DIR.parent
DEFAULT_REPO = "suraciii/neha"
REQUIRED_ONLINE_SECRETS = (
    "NEHA_RELEASE_SIGNING_KEY",
    "ANDROID_KEYSTORE_BASE64",
    "ANDROID_KEYSTORE_PASSWORD",
    "ANDROID_KEY_ALIAS",
    "ANDROID_KEY_PASSWORD",
)
OPTIONAL_DESKTOP_SECRETS = (
    "WIN_CSC_LINK",
    "WIN_CSC_KEY_PASSWORD",
    "CSC_LINK",
    "CSC_KEY_PASSWORD",
    "APPLE_API_KEY",
    "APPLE_API_KEY_ID",
    "APPLE_API_ISSUER",
)
REQUIRED_CI_WORKFLOWS = ("ci.yml", "cross-platform.yml")

PUBKEY_DECL_RE = re.compile(
    r"pub const OFFICIAL_RELEASE_PUBKEY:\s*\[u8;\s*32\]\s*=\s*(\[[^\]]*\])\s*;",
    re.DOTALL,
)
BYTE_LITERAL_RE = re.compile(r"0x[0-9a-fA-F]+(?:_u8)?|[0-9]+(?:_u8)?")
LINE_COMMENT_RE = re.compile(r"//[^\n]*")
REQUIRED_CI_EVENTS = {"push", "workflow_dispatch"}
ZH_CHANGELOG_NAME = "CHANGELOG.zh-CN.md"
BETA_WARNING_BLOCK = (
    "> [!WARNING]\n"
    "> This is a public preview (Beta) build. Back up the deployment before you upgrade: "
    "Space data may need a reset during the preview period. Run "
    "`neha deployment backup --data <NEHA_HOME> --to <snapshot-dir>` before installing, "
    "and keep the snapshot outside the data directory."
)


class PrepError(ValueError):
    """A release preflight check or version-cut operation failed."""


def _run(
    cmd: list[str], *, cwd: Path = ROOT, check: bool = True
) -> subprocess.CompletedProcess[str]:
    result = subprocess.run(cmd, cwd=cwd, capture_output=True, text=True, check=False)
    if check and result.returncode != 0:
        raise PrepError(
            f"command failed ({result.returncode}): {' '.join(cmd)}\n"
            f"{result.stderr.strip() or result.stdout.strip()}"
        )
    return result


def parse_official_release_pubkey(source: str) -> bytes:
    """Extract OFFICIAL_RELEASE_PUBKEY bytes from release_manifest.rs."""
    match = PUBKEY_DECL_RE.search(source)
    if match is None:
        raise PrepError("missing `pub const OFFICIAL_RELEASE_PUBKEY: [u8; 32]`")
    expr = match.group(1).strip()
    repeat = re.fullmatch(r"\[\s*(0x[0-9a-fA-F]+|[0-9]+)(?:_u8)?\s*;\s*32\s*\]", expr)
    if repeat is not None:
        byte = int(repeat.group(1), 0)
        if not 0 <= byte <= 255:
            raise PrepError(f"OFFICIAL_RELEASE_PUBKEY byte out of range: {byte}")
        return bytes([byte] * 32)
    if not (expr.startswith("[") and expr.endswith("]")):
        raise PrepError(f"unsupported OFFICIAL_RELEASE_PUBKEY expression: {expr!r}")
    body = LINE_COMMENT_RE.sub("", expr[1:-1])
    tokens = BYTE_LITERAL_RE.findall(body)
    if len(tokens) != 32:
        raise PrepError(
            f"OFFICIAL_RELEASE_PUBKEY must declare 32 bytes; found {len(tokens)}"
        )
    values = []
    for token in tokens:
        cleaned = token.removesuffix("_u8")
        value = int(cleaned, 0)
        if not 0 <= value <= 255:
            raise PrepError(f"OFFICIAL_RELEASE_PUBKEY byte out of range: {value}")
        values.append(value)
    return bytes(values)


def check_official_pubkey(manifest_rs: Path) -> bytes:
    """Verify OFFICIAL_RELEASE_PUBKEY is provisioned and non-zero."""
    try:
        source = manifest_rs.read_text(encoding="utf-8")
    except OSError as error:
        raise PrepError(f"cannot read {manifest_rs}: {error}") from error
    pubkey = parse_official_release_pubkey(source)
    if pubkey == bytes(32):
        raise PrepError(
            f"{manifest_rs}: OFFICIAL_RELEASE_PUBKEY is still the all-zero placeholder"
        )
    return pubkey


def read_android_package_version(package_json: Path) -> str:
    try:
        data = json.loads(package_json.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError) as error:
        raise PrepError(f"cannot read {package_json}: {error}") from error
    version = data.get("version")
    if not isinstance(version, str) or not version.strip():
        raise PrepError(f"{package_json}: missing string 'version' field")
    return version.strip()


def _section_body(markdown: str, heading_pattern: re.Pattern[str]) -> str | None:
    lines = markdown.splitlines()
    start = None
    for index, line in enumerate(lines):
        if heading_pattern.fullmatch(line.strip()):
            start = index + 1
            break
    if start is None:
        return None
    end = len(lines)
    for index in range(start, len(lines)):
        if lines[index].startswith("## "):
            end = index
            break
    return "\n".join(lines[start:end]).strip()


def _has_changelog_bullets(body: str | None) -> bool:
    if not body:
        return False
    return any(line.lstrip().startswith("- ") and len(line.lstrip()) > 2 for line in body.splitlines())


def _version_heading_pattern(version: str) -> re.Pattern[str]:
    # Require whitespace before any trailing date/note separator so a Stable
    # version like `2026.12.1` never matches `## 2026.12.1-beta.1 - ...`.
    escaped = re.escape(version)
    return re.compile(rf"##\s+v?{escaped}(?:\s+(?:-|—|\().*)?")


def check_changelog_notes(changelog: Path, version: str) -> str:
    """Confirm CHANGELOG.md carries notes for `version` or `Unreleased`."""
    try:
        text = changelog.read_text(encoding="utf-8")
    except OSError as error:
        raise PrepError(f"cannot read {changelog}: {error}") from error
    version_body = _section_body(text, _version_heading_pattern(version))
    if _has_changelog_bullets(version_body):
        return f"version ({version})"
    unreleased_body = _section_body(text, re.compile(r"##\s+Unreleased"))
    if _has_changelog_bullets(unreleased_body):
        return "Unreleased"
    raise PrepError(
        f"{changelog}: neither `## {version}` nor `## Unreleased` has release note entries"
    )


def check_cargo_lock_version(cargo_lock: Path, expected_version: str) -> str:
    """Verify Cargo.lock's workspace `neha` package matches `expected_version`."""
    try:
        with cargo_lock.open("rb") as source:
            document = tomllib.load(source)
    except (OSError, tomllib.TOMLDecodeError) as error:
        raise PrepError(f"cannot read {cargo_lock}: {error}") from error
    packages = document.get("package")
    if not isinstance(packages, list):
        raise PrepError(f"{cargo_lock}: missing [[package]] entries")
    neha_versions = [
        entry.get("version")
        for entry in packages
        if isinstance(entry, dict) and entry.get("name") == "neha"
    ]
    if not neha_versions or not isinstance(neha_versions[0], str):
        raise PrepError(
            f"{cargo_lock}: missing `neha` package entry; run "
            "`cargo metadata --format-version 1 > /dev/null` to refresh Cargo.lock"
        )
    if any(found != expected_version for found in neha_versions):
        found_text = ", ".join(str(found) for found in neha_versions)
        raise PrepError(
            f"{cargo_lock} `neha` version is {found_text!r}, expected {expected_version!r} to match "
            "Cargo.toml; run `cargo metadata --format-version 1 > /dev/null` to refresh Cargo.lock"
        )
    return neha_versions[0]


def validate_release_date(release_date: str) -> str:
    """Verify `release_date` is a real calendar date in strict YYYY-MM-DD form."""
    if re.fullmatch(r"[0-9]{4}-[0-9]{2}-[0-9]{2}", release_date) is None:
        raise PrepError(f"invalid release date {release_date!r}; expected YYYY-MM-DD")
    try:
        date.fromisoformat(release_date)
    except ValueError as error:
        raise PrepError(f"invalid calendar date {release_date!r}: {error}") from error
    return release_date


def _render_cargo_workspace_version(cargo_toml: Path, new_version: str) -> str:
    """Return Cargo.toml text with `[workspace.package].version` updated."""
    android_release.parse_version(new_version)
    try:
        lines = cargo_toml.read_text(encoding="utf-8").splitlines(keepends=True)
    except OSError as error:
        raise PrepError(f"cannot read {cargo_toml}: {error}") from error
    in_workspace_package = False
    replaced = False
    output: list[str] = []
    for line in lines:
        heading = re.match(r"^\s*\[([^\]]+)\]\s*(?:#.*)?$", line)
        if heading:
            in_workspace_package = heading.group(1) == "workspace.package"
            output.append(line)
            continue
        if in_workspace_package and not replaced:
            match = re.match(r'^(\s*version\s*=\s*)"([^"]+)"(.*)$', line)
            if match:
                ending = "\n" if line.endswith("\n") else ""
                output.append(f'{match.group(1)}"{new_version}"{match.group(3)}{ending}')
                replaced = True
                continue
        output.append(line)
    if not replaced:
        raise PrepError(f"{cargo_toml}: could not find [workspace.package].version")
    return "".join(output)


def update_cargo_workspace_version(cargo_toml: Path, new_version: str) -> None:
    """Update only `[workspace.package].version` in Cargo.toml."""
    updated = _render_cargo_workspace_version(cargo_toml, new_version)
    cargo_toml.write_text(updated, encoding="utf-8")


def _render_android_package_version(package_json: Path, new_version: str) -> str:
    """Return apps/android/package.json text with top-level `version` updated."""
    android_release.parse_version(new_version)
    try:
        text = package_json.read_text(encoding="utf-8")
    except OSError as error:
        raise PrepError(f"cannot read {package_json}: {error}") from error
    updated, count = re.subn(
        r'^(\s*"version"\s*:\s*)"[^"]+"',
        rf'\1"{new_version}"',
        text,
        count=1,
        flags=re.MULTILINE,
    )
    if count != 1:
        raise PrepError(f"{package_json}: could not find top-level 'version' field")
    try:
        json.loads(updated)
    except json.JSONDecodeError as error:
        raise PrepError(f"{package_json}: updated JSON is invalid: {error}") from error
    return updated


def update_android_package_version(package_json: Path, new_version: str) -> None:
    """Update top-level `version` in apps/android/package.json while preserving formatting."""
    updated = _render_android_package_version(package_json, new_version)
    package_json.write_text(updated, encoding="utf-8")


def _render_cut_changelog(changelog: Path, version: str, release_date: str) -> str | None:
    """Return updated CHANGELOG.md text, or None if `## <version>` already exists."""
    android_release.parse_version(version)
    validate_release_date(release_date)
    try:
        text = changelog.read_text(encoding="utf-8")
    except OSError as error:
        raise PrepError(f"cannot read {changelog}: {error}") from error
    if _section_body(text, _version_heading_pattern(version)) is not None:
        return None
    lines = text.splitlines()
    unreleased_index = None
    for index, line in enumerate(lines):
        if re.fullmatch(r"##\s+Unreleased", line.strip()):
            unreleased_index = index
            break
    if unreleased_index is None:
        raise PrepError(f"{changelog}: missing `## Unreleased` heading")
    next_section = len(lines)
    for index in range(unreleased_index + 1, len(lines)):
        if lines[index].startswith("## "):
            next_section = index
            break
    body_lines = lines[unreleased_index + 1 : next_section]
    body_text = "\n".join(body_lines).strip()
    if not _has_changelog_bullets(body_text):
        raise PrepError(f"{changelog}: `## Unreleased` has no entries to cut into {version}")

    prefix = "\n".join(lines[:unreleased_index]).rstrip()
    suffix = "\n".join(lines[next_section:]).lstrip("\n")
    parts = [
        prefix,
        "",
        "## Unreleased",
        "",
        f"## {version} - {release_date}",
        "",
        body_text,
    ]
    if suffix:
        parts.extend(["", suffix])
    return "\n".join(parts).rstrip() + "\n"


def cut_changelog(changelog: Path, version: str, release_date: str) -> bool:
    """Move `## Unreleased` entries into `## <version> - <date>`.

    Returns True when modified, False when `## <version>` already existed.
    """
    updated = _render_cut_changelog(changelog, version, release_date)
    if updated is None:
        return False
    changelog.write_text(updated, encoding="utf-8")
    return True


def _anchor_section(body: str, anchor_id: str) -> str:
    """Attach a GitHub-compatible anchor ID to a rendered language section."""
    lines = body.strip().splitlines()
    if not lines:
        return ""
    heading_match = re.fullmatch(r"###\s+(.+?)\s*", lines[0].strip())
    if heading_match is not None:
        lines[0] = f'<h3 id="{anchor_id}">{heading_match.group(1)}</h3>'
        return "\n".join(lines)
    return f'<a id="{anchor_id}"></a>\n\n' + "\n".join(lines)


def _read_version_section(changelog: Path, version: str) -> str:
    try:
        text = changelog.read_text(encoding="utf-8")
    except OSError as error:
        raise PrepError(f"cannot read {changelog}: {error}") from error
    body = _section_body(text, _version_heading_pattern(version))
    if not _has_changelog_bullets(body):
        raise PrepError(f"{changelog}: missing release note entries under `## {version}`")
    assert body is not None
    return body


def render_release_notes(
    root: Path,
    version: str,
    *,
    previous_tag: str | None = None,
    repo: str = DEFAULT_REPO,
    prerelease: bool | None = None,
) -> str:
    """Render the GitHub Release Markdown body from CHANGELOG.zh-CN.md and CHANGELOG.md."""
    android_release.parse_version(version)
    is_beta = android_release.is_prerelease(version) if prerelease is None else prerelease
    en_body = _read_version_section(root / "CHANGELOG.md", version)
    zh_path = root / ZH_CHANGELOG_NAME
    zh_body = _read_version_section(zh_path, version) if zh_path.exists() else None

    tag = f"v{version}"
    parts: list[str] = []
    if is_beta:
        parts.append(BETA_WARNING_BLOCK)
    if zh_body is not None:
        cn_id = f"cn-{tag}"
        en_id = f"en-{tag}"
        parts.append(f"[中文](#{cn_id}) | [English](#{en_id})")
        parts.append(_anchor_section(zh_body, cn_id))
        parts.append(_anchor_section(en_body, en_id))
    else:
        parts.append(en_body.strip())

    prev = (previous_tag or "").strip()
    if prev:
        parts.append(f"**Full Changelog**: https://github.com/{repo}/compare/{prev}...{tag}")
    return "\n\n".join(parts).rstrip() + "\n"


def select_previous_tag(
    tags: Iterable[str],
    version: str,
    *,
    include_prerelease: bool = False,
) -> str:
    """Return the greatest published CalVer tag strictly older than `version`."""
    target_code = android_release.version_code(version)
    candidates: list[tuple[int, str]] = []
    for raw in tags:
        tag = raw.strip()
        if not tag.startswith("v"):
            continue
        candidate_version = tag[1:]
        try:
            android_release.parse_version(candidate_version)
        except android_release.ReleaseError:
            continue
        if not include_prerelease and android_release.is_prerelease(candidate_version):
            continue
        code = android_release.version_code(candidate_version)
        if code < target_code:
            candidates.append((code, tag))
    return max(candidates)[1] if candidates else ""


def run_cut(root: Path, version: str, release_date: str) -> bool:
    """Validate and compute all release-cut edits before writing any file."""
    android_release.parse_version(version)
    validate_release_date(release_date)
    cargo_path = root / "Cargo.toml"
    android_path = root / "apps/android/package.json"
    changelog_path = root / "CHANGELOG.md"
    zh_changelog_path = root / ZH_CHANGELOG_NAME

    cargo_updated = _render_cargo_workspace_version(cargo_path, version)
    android_updated = _render_android_package_version(android_path, version)
    changelog_updated = _render_cut_changelog(changelog_path, version, release_date)
    zh_changelog_updated = (
        _render_cut_changelog(zh_changelog_path, version, release_date)
        if zh_changelog_path.exists()
        else None
    )

    cargo_path.write_text(cargo_updated, encoding="utf-8")
    android_path.write_text(android_updated, encoding="utf-8")
    if changelog_updated is not None:
        changelog_path.write_text(changelog_updated, encoding="utf-8")
    if zh_changelog_updated is not None:
        zh_changelog_path.write_text(zh_changelog_updated, encoding="utf-8")
    return changelog_updated is not None or zh_changelog_updated is not None


def release_branch_for(version: str) -> str:
    """Return the dedicated release branch name for `version` (e.g. `release/2026.12.3`)."""
    android_release.parse_version(version)
    base_version = version.split("-beta.", 1)[0]
    return f"release/{base_version}"


def _is_not_found(probe: subprocess.CompletedProcess[str]) -> bool:
    detail = (probe.stderr + "\n" + probe.stdout).lower()
    if "http 404" in detail or '"status":"404"' in detail or '"status": "404"' in detail:
        return True
    if probe.stdout.strip():
        try:
            payload = json.loads(probe.stdout)
            if isinstance(payload, dict) and (
                str(payload.get("status")) == "404" or payload.get("message") == "Not Found"
            ):
                return True
        except json.JSONDecodeError:
            pass
    return False


def run_check(
    *,
    root: Path = ROOT,
    expected_version: str | None = None,
    skip_git: bool = False,
    online: bool = False,
    repo: str = DEFAULT_REPO,
    runner: Callable[..., subprocess.CompletedProcess[str]] = _run,
) -> tuple[list[str], list[str]]:
    """Run release preflight checks and return (ok_lines, warning_lines)."""
    ok: list[str] = []
    warnings: list[str] = []

    try:
        version = android_release.workspace_version(root / "Cargo.toml")
    except android_release.ReleaseError as error:
        raise PrepError(str(error)) from error
    if expected_version is not None:
        try:
            android_release.parse_version(expected_version)
        except android_release.ReleaseError as error:
            raise PrepError(str(error)) from error
        if expected_version != version:
            raise PrepError(
                f"expected version {expected_version}, but Cargo.toml declares {version}"
            )
    code = android_release.version_code(version)
    track = "Beta" if android_release.is_prerelease(version) else "Stable"
    ok.append(f"version: {version} ({track}, Android versionCode={code})")

    android_pkg = root / "apps/android/package.json"
    android_version = read_android_package_version(android_pkg)
    if android_version != version:
        raise PrepError(
            f"{android_pkg} version is {android_version!r}, expected {version!r} to match Cargo.toml"
        )
    ok.append(f"apps/android/package.json: {android_version}")

    cargo_lock = root / "Cargo.lock"
    if cargo_lock.exists():
        lock_version = check_cargo_lock_version(cargo_lock, version)
        ok.append(f"Cargo.lock: neha {lock_version}")

    pubkey = check_official_pubkey(root / "crates/neha-crypto/src/release_manifest.rs")
    ok.append(f"OFFICIAL_RELEASE_PUBKEY: configured ({pubkey.hex()[:16]}...)")

    changelog_source = check_changelog_notes(root / "CHANGELOG.md", version)
    ok.append(f"CHANGELOG.md: notes present under {changelog_source}")
    zh_changelog = root / ZH_CHANGELOG_NAME
    zh_changelog_source = None
    if zh_changelog.exists():
        zh_changelog_source = check_changelog_notes(zh_changelog, version)
        ok.append(f"{ZH_CHANGELOG_NAME}: notes present under {zh_changelog_source}")

    if online or changelog_source.startswith("version") or (
        zh_changelog_source is not None and zh_changelog_source.startswith("version")
    ):
        render_release_notes(root, version, repo=repo)
        ok.append(f"release notes: render-notes ready for v{version}")

    head_sha = None
    tag = f"v{version}"
    expected_release_branch = release_branch_for(version)
    allowed_branches = ("main", expected_release_branch)
    if not skip_git:
        status = runner(["git", "status", "--porcelain"], cwd=root).stdout.strip()
        if status:
            raise PrepError("git working tree is not clean; commit or stash changes before tagging")
        branch = runner(["git", "rev-parse", "--abbrev-ref", "HEAD"], cwd=root).stdout.strip()
        if branch not in allowed_branches:
            raise PrepError(
                f"current git branch is {branch!r}; cut releases from 'main' or '{expected_release_branch}'"
            )
        head_sha = runner(["git", "rev-parse", "HEAD"], cwd=root).stdout.strip()
        origin_ref = f"origin/{branch}"
        origin_probe = runner(
            ["git", "rev-parse", "--verify", "--quiet", origin_ref],
            cwd=root,
            check=False,
        )
        if origin_probe.returncode == 0:
            origin_sha = origin_probe.stdout.strip()
            if origin_sha != head_sha:
                raise PrepError(
                    f"HEAD ({head_sha[:12]}) does not match {origin_ref} ({origin_sha[:12]}); "
                    f"push or fast-forward {branch} first"
                )
        existing_tag = runner(
            ["git", "rev-parse", "--verify", "--quiet", f"refs/tags/{tag}"],
            cwd=root,
            check=False,
        )
        if existing_tag.returncode == 0:
            raise PrepError(f"tag {tag} already exists locally")
        ok.append(f"git: clean '{branch}' at {head_sha[:12]}, tag {tag} is available")

    if online:
        secrets_raw = runner(
            ["gh", "secret", "list", "--repo", repo, "--json", "name"], cwd=root
        ).stdout
        secret_names = {entry["name"] for entry in json.loads(secrets_raw)}
        missing_secrets = [name for name in REQUIRED_ONLINE_SECRETS if name not in secret_names]
        if missing_secrets:
            raise PrepError(
                f"missing required GitHub Actions secrets in {repo}: {', '.join(missing_secrets)}"
            )
        ok.append(f"GitHub secrets: all {len(REQUIRED_ONLINE_SECRETS)} required secrets configured")

        has_win_link = "WIN_CSC_LINK" in secret_names
        has_win_password = "WIN_CSC_KEY_PASSWORD" in secret_names
        if has_win_link != has_win_password:
            raise PrepError(
                "half-configured Windows signing secrets in "
                f"{repo}: set WIN_CSC_LINK and WIN_CSC_KEY_PASSWORD together"
            )
        has_mac_link = "CSC_LINK" in secret_names
        has_mac_password = "CSC_KEY_PASSWORD" in secret_names
        if has_mac_link != has_mac_password:
            raise PrepError(
                "half-configured macOS signing secrets in "
                f"{repo}: set CSC_LINK and CSC_KEY_PASSWORD together"
            )
        notary_present = [
            name
            for name in ("APPLE_API_KEY", "APPLE_API_KEY_ID", "APPLE_API_ISSUER")
            if name in secret_names
        ]
        if 0 < len(notary_present) < 3:
            raise PrepError(
                "half-configured macOS notarization secrets in "
                f"{repo}: set APPLE_API_KEY, APPLE_API_KEY_ID, and APPLE_API_ISSUER together"
            )
        if notary_present and not has_mac_link:
            raise PrepError(
                f"macOS notarization secrets in {repo} require CSC_LINK and CSC_KEY_PASSWORD"
            )

        vars_raw = runner(
            ["gh", "variable", "list", "--repo", repo, "--json", "name,value"],
            cwd=root,
        ).stdout
        repo_vars = {
            entry["name"]: str(entry.get("value", "")).strip()
            for entry in json.loads(vars_raw)
        }
        require_win_signing = repo_vars.get("REQUIRE_WIN_SIGNING", "").lower() == "true"
        require_mac_signing = repo_vars.get("REQUIRE_MAC_SIGNING", "").lower() == "true"
        if require_win_signing and not (has_win_link and has_win_password):
            raise PrepError(
                f"REQUIRE_WIN_SIGNING=true in {repo} requires WIN_CSC_LINK and WIN_CSC_KEY_PASSWORD"
            )
        if require_mac_signing and not (
            has_mac_link and has_mac_password and len(notary_present) == 3
        ):
            raise PrepError(
                f"REQUIRE_MAC_SIGNING=true in {repo} requires CSC_LINK, CSC_KEY_PASSWORD, "
                "APPLE_API_KEY, APPLE_API_KEY_ID, and APPLE_API_ISSUER"
            )

        missing_desktop = [name for name in OPTIONAL_DESKTOP_SECRETS if name not in secret_names]
        if missing_desktop:
            warnings.append(
                "optional Desktop signing/notarization secrets not configured "
                f"({', '.join(missing_desktop)}); macOS/Windows builds will ship unsigned"
            )

        if head_sha is None:
            head_sha = runner(["git", "rev-parse", "HEAD"], cwd=root).stdout.strip()

        def _missing_workflows(target_branch: str) -> list[str]:
            missing: list[str] = []
            for workflow in REQUIRED_CI_WORKFLOWS:
                runs_raw = runner(
                    [
                        "gh",
                        "run",
                        "list",
                        "--repo",
                        repo,
                        "--branch",
                        target_branch,
                        "--workflow",
                        workflow,
                        "--commit",
                        head_sha,
                        "--status",
                        "completed",
                        "--json",
                        "conclusion,event",
                    ],
                    cwd=root,
                ).stdout
                runs = json.loads(runs_raw)
                if not any(
                    entry.get("conclusion") == "success"
                    and entry.get("event") in REQUIRED_CI_EVENTS
                    for entry in runs
                ):
                    missing.append(workflow)
            return missing

        matched_branches: list[tuple[str, str]] = []
        compare_raw = runner(
            ["gh", "api", f"repos/{repo}/compare/refs/heads/main...{head_sha}"],
            cwd=root,
        ).stdout
        main_status = json.loads(compare_raw).get("status")
        if main_status in {"identical", "behind"}:
            matched_branches.append(("main", str(main_status)))

        rel_status_detail = "not found"
        rel_probe = runner(
            [
                "gh",
                "api",
                f"repos/{repo}/compare/refs/heads/{expected_release_branch}...{head_sha}",
            ],
            cwd=root,
            check=False,
        )
        if rel_probe.returncode == 0:
            rel_status = json.loads(rel_probe.stdout).get("status")
            rel_status_detail = repr(rel_status)
            if rel_status in {"identical", "behind"}:
                matched_branches.append((expected_release_branch, str(rel_status)))
        elif not _is_not_found(rel_probe):
            detail = rel_probe.stderr.strip() or rel_probe.stdout.strip()
            raise PrepError(
                f"could not inspect remote branch {expected_release_branch} in {repo}: {detail}"
            )

        if not matched_branches:
            raise PrepError(
                f"commit {head_sha[:12]} is not on remote main (compare status: {main_status!r}) "
                f"or {expected_release_branch} (compare status: {rel_status_detail}) in {repo}; "
                "push or merge first"
            )

        tag_probe = runner(
            ["gh", "api", f"repos/{repo}/git/ref/tags/{tag}"],
            cwd=root,
            check=False,
        )
        if tag_probe.returncode == 0:
            raise PrepError(f"tag {tag} already exists remotely in {repo}")
        if not _is_not_found(tag_probe):
            detail = tag_probe.stderr.strip() or tag_probe.stdout.strip()
            raise PrepError(f"could not inspect remote tag {tag} in {repo}: {detail}")
        ok.append(f"GitHub tag: {tag} does not exist yet in {repo}")

        verified_branch = None
        verified_status = None
        failures: list[tuple[str, list[str]]] = []
        for candidate, candidate_status in matched_branches:
            missing = _missing_workflows(candidate)
            if not missing:
                verified_branch = candidate
                verified_status = candidate_status
                break
            failures.append((candidate, missing))

        if verified_branch is None:
            first_branch, first_missing = failures[0]
            if len(failures) == 1:
                raise PrepError(
                    f"commit {head_sha[:12]} has no passing {first_branch} push/dispatch "
                    f"{first_missing[0]} run in {repo}"
                )
            summary = "; ".join(f"{b} missing {', '.join(m)}" for b, m in failures)
            raise PrepError(
                f"commit {head_sha[:12]} has no passing push/dispatch CI runs in {repo} ({summary})"
            )

        ok.append(
            f"GitHub {verified_branch}: {head_sha[:12]} is {verified_status} relative to {verified_branch}"
        )
        ok.append(
            f"GitHub CI ({verified_branch}): {', '.join(REQUIRED_CI_WORKFLOWS)} passed on {head_sha[:12]}"
        )

        release_probe = runner(
            ["gh", "release", "view", tag, "--repo", repo, "--json", "isDraft"],
            cwd=root,
            check=False,
        )
        if release_probe.returncode == 0:
            info = json.loads(release_probe.stdout)
            if not info.get("isDraft"):
                raise PrepError(f"GitHub release {tag} is already published in {repo}")
            warnings.append(f"GitHub release {tag} already exists as a draft in {repo}")
        elif "release not found" in release_probe.stderr.lower():
            ok.append(f"GitHub release: {tag} does not exist yet in {repo}")
        else:
            detail = release_probe.stderr.strip() or release_probe.stdout.strip()
            raise PrepError(f"could not inspect GitHub release {tag} in {repo}: {detail}")

    return ok, warnings


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)

    check_cmd = commands.add_parser("check", help="validate local (and optionally online) release readiness")
    check_cmd.add_argument("--version", help="expected version (defaults to Cargo.toml)")
    check_cmd.add_argument("--root", type=Path, default=ROOT)
    check_cmd.add_argument("--skip-git", action="store_true", help="skip git branch/cleanliness checks")
    check_cmd.add_argument(
        "--online",
        action="store_true",
        help="also verify GitHub Secrets, CI status on HEAD, and release state via gh",
    )
    check_cmd.add_argument("--repo", default=DEFAULT_REPO)

    cut_cmd = commands.add_parser(
        "cut", help="bump Cargo.toml/Android version and cut CHANGELOG.md / CHANGELOG.zh-CN.md"
    )
    cut_cmd.add_argument("version", help="target CalVer version, e.g. 2026.12.2 or 2026.12.2-beta.1")
    cut_cmd.add_argument("--date", default=date.today().isoformat(), help="release date YYYY-MM-DD")
    cut_cmd.add_argument("--root", type=Path, default=ROOT)

    render_cmd = commands.add_parser(
        "render-notes", help="render bilingual GitHub Release notes from CHANGELOG files"
    )
    render_cmd.add_argument("version", help="target CalVer version, e.g. 2026.12.3")
    render_cmd.add_argument("--previous-tag", help="previous published tag for the Full Changelog link")
    render_cmd.add_argument("--repo", default=DEFAULT_REPO)
    render_cmd.add_argument("--root", type=Path, default=ROOT)
    render_cmd.add_argument("--out", type=Path, help="write rendered notes to PATH instead of stdout")

    prev_cmd = commands.add_parser(
        "previous-tag", help="select the newest published tag strictly older than --version from stdin"
    )
    prev_cmd.add_argument("--version", required=True, help="target CalVer version")
    prev_cmd.add_argument(
        "--include-prerelease",
        action="store_true",
        help="allow Beta prerelease tags as the previous tag",
    )

    args = parser.parse_args(argv)
    try:
        if args.command == "check":
            ok, warnings = run_check(
                root=args.root,
                expected_version=args.version,
                skip_git=args.skip_git,
                online=args.online,
                repo=args.repo,
            )
            for line in ok:
                print(f"ok: {line}")
            for line in warnings:
                print(f"warning: {line}")
            return 0

        if args.command == "render-notes":
            rendered = render_release_notes(
                args.root,
                args.version,
                previous_tag=args.previous_tag,
                repo=args.repo,
            )
            if args.out is not None:
                args.out.write_text(rendered, encoding="utf-8")
            else:
                sys.stdout.write(rendered)
            return 0

        if args.command == "previous-tag":
            previous = select_previous_tag(
                sys.stdin.read().splitlines(),
                args.version,
                include_prerelease=args.include_prerelease,
            )
            if previous:
                print(previous)
            return 0

        root: Path = args.root
        changed_changelog = run_cut(root, args.version, args.date)
        print(f"updated Cargo.toml and apps/android/package.json to {args.version}")
        if changed_changelog:
            print(f"cut changelog Unreleased -> {args.version} - {args.date}")
        else:
            print(f"changelogs already have a section for {args.version}")
        release_branch = release_branch_for(args.version)
        print(
            "\nNext steps:\n"
            "  1. Refresh Cargo.lock: cargo metadata --format-version 1 > /dev/null\n"
            f"  2. Preview release notes: just release-notes {args.version}\n"
            f"  3. Merge to main (or push {release_branch}) and wait for CI + Cross-platform green\n"
            "  4. Run: just release-check --online\n"
            f"  5. Tag and push: git tag -a v{args.version} -m 'Release v{args.version}' && git push origin v{args.version}"
        )
        return 0
    except (PrepError, android_release.ReleaseError) as error:
        parser.exit(1, f"error: {error}\n")


if __name__ == "__main__":
    sys.exit(main())
