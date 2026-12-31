#!/usr/bin/env python3
"""Verify a GitHub draft release's assets, signed manifest, and release notes.

Shared by `.github/workflows/release.yml` and `.github/workflows/release-promote.yml`
so both draft-creation and draft-promotion enforce the exact same 23-asset,
manifest identity, size, sha256 digest, and release-notes contract.
"""

from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path
from typing import Any


def expected_assets(version: str) -> set[str]:
    """Return the exact 23 asset filenames required on a Neha release."""
    return {
        f"Neha-Setup-{version}.exe",
        f"Neha-Setup-{version}.exe.blockmap",
        "latest.yml",
        f"Neha-{version}-mac-arm64.dmg",
        f"Neha-{version}-mac-arm64.zip",
        f"Neha-{version}-mac-arm64.zip.blockmap",
        "latest-mac.yml",
        f"Neha-{version}-release.apk",
        "android-latest.json",
        f"neha-v{version}-linux-x86_64.tar.gz",
        f"neha-v{version}-linux-x86_64.tar.gz.sha256",
        f"neha-v{version}-linux-aarch64.tar.gz",
        f"neha-v{version}-linux-aarch64.tar.gz.sha256",
        f"neha-v{version}-darwin-arm64.tar.gz",
        f"neha-v{version}-darwin-arm64.tar.gz.sha256",
        f"neha-v{version}-windows-x86_64.tar.gz",
        f"neha-v{version}-windows-x86_64.tar.gz.sha256",
        f"neha-relay-v{version}-linux-x86_64.tar.gz",
        f"neha-relay-v{version}-linux-x86_64.tar.gz.sha256",
        f"neha-relay-v{version}-linux-aarch64.tar.gz",
        f"neha-relay-v{version}-linux-aarch64.tar.gz.sha256",
        "manifest.json",
        "manifest.json.sig",
    }


def required_manifest_artifacts(version: str) -> dict[str, str]:
    """Return the required manifest artifact keys mapped to their filenames.

    Includes the installers a browser or phone downloads directly (the `.dmg`
    file carries no other checksum, so the signed manifest is the one place an
    Operator or `neha downloads sync` verifies it).
    """
    return {
        "x86_64-unknown-linux-gnu/cli": f"neha-v{version}-linux-x86_64.tar.gz",
        "aarch64-unknown-linux-gnu/cli": f"neha-v{version}-linux-aarch64.tar.gz",
        "aarch64-apple-darwin/cli": f"neha-v{version}-darwin-arm64.tar.gz",
        "x86_64-pc-windows-msvc/cli": f"neha-v{version}-windows-x86_64.tar.gz",
        "desktop/latest.yml": "latest.yml",
        f"desktop/Neha-Setup-{version}.exe": f"Neha-Setup-{version}.exe",
        f"desktop/Neha-Setup-{version}.exe.blockmap": f"Neha-Setup-{version}.exe.blockmap",
        "desktop/latest-mac.yml": "latest-mac.yml",
        f"desktop/Neha-{version}-mac-arm64.zip": f"Neha-{version}-mac-arm64.zip",
        f"desktop/Neha-{version}-mac-arm64.zip.blockmap": f"Neha-{version}-mac-arm64.zip.blockmap",
        "client/macos-arm64": f"Neha-{version}-mac-arm64.dmg",
        "client/android": f"Neha-{version}-release.apk",
    }


def _is_hex_sha256(value: Any) -> bool:
    return (
        isinstance(value, str)
        and len(value) == 64
        and all(ch in "0123456789abcdefABCDEF" for ch in value)
    )


def verify_draft_release(
    release: dict[str, Any],
    manifest: dict[str, Any],
    *,
    tag: str,
    version: str,
    prerelease: bool,
    build_id: str,
) -> str:
    """Validate draft release JSON and manifest JSON, raising ValueError on failure."""
    if release.get("isDraft") is not True:
        raise ValueError(f"release {tag} is not a draft")
    if release.get("isPrerelease") is not prerelease:
        expected_str = "true" if prerelease else "false"
        raise ValueError(
            f"release {tag} isPrerelease={release.get('isPrerelease')}, "
            f"but the tag is {expected_str}"
        )

    raw_assets = release.get("assets")
    if not isinstance(raw_assets, list):
        raise ValueError(f"release {tag} has no assets list")
    assets: dict[str, dict[str, Any]] = {}
    for asset in raw_assets:
        if not isinstance(asset, dict) or not isinstance(asset.get("name"), str):
            raise ValueError(f"release {tag} contains a malformed asset entry")
        name = asset["name"]
        if name in assets:
            raise ValueError(f"release {tag} contains duplicate asset {name!r}")
        assets[name] = asset

    expected = expected_assets(version)
    missing = sorted(expected - set(assets))
    unexpected = sorted(set(assets) - expected)
    if missing or unexpected:
        raise ValueError(
            f"release assets differ from the contract: missing={missing}, unexpected={unexpected}"
        )

    unavailable = sorted(
        name
        for name in expected
        if assets[name].get("state") != "uploaded"
        or type(assets[name].get("size")) is not int
        or assets[name]["size"] <= 0
    )
    if unavailable:
        raise ValueError(f"release assets are not fully uploaded: {unavailable}")

    if not build_id or manifest.get("version") != version or manifest.get("build_id") != build_id:
        raise ValueError(
            f"manifest.json identity mismatch: expected version={version!r} build_id={build_id!r}, "
            f"got version={manifest.get('version')!r} build_id={manifest.get('build_id')!r}"
        )

    artifacts = manifest.get("artifacts")
    if not isinstance(artifacts, dict) or not artifacts:
        raise ValueError("manifest.json has no artifacts map")

    for key, expected_filename in required_manifest_artifacts(version).items():
        entry = artifacts.get(key)
        if not isinstance(entry, dict):
            raise ValueError(f"manifest.json is missing the {key} artifact")
        if entry.get("filename") != expected_filename:
            raise ValueError(
                f"manifest.json artifact {key} names {entry.get('filename')!r}, "
                f"expected {expected_filename!r}"
            )

    for key, entry in artifacts.items():
        if not isinstance(entry, dict):
            raise ValueError(f"manifest.json artifact {key} is not an object")
        filename = entry.get("filename")
        if not isinstance(filename, str) or filename not in assets:
            raise ValueError(
                f"manifest.json artifact {key} references missing draft asset {filename!r}"
            )
        asset = assets[filename]
        expected_size = entry.get("size")
        actual_size = asset.get("size")
        if (
            type(expected_size) is not int
            or type(actual_size) is not int
            or actual_size != expected_size
        ):
            raise ValueError(
                f"draft asset {filename} size mismatch for {key}: "
                f"draft={actual_size!r}, manifest={expected_size!r}"
            )
        expected_sha256 = entry.get("sha256")
        actual_digest = asset.get("digest")
        if (
            not _is_hex_sha256(expected_sha256)
            or not isinstance(actual_digest, str)
            or actual_digest.lower() != f"sha256:{expected_sha256.lower()}"
        ):
            raise ValueError(
                f"draft asset {filename} digest mismatch for {key}: "
                f"draft={actual_digest!r}, manifest=sha256:{expected_sha256!r}"
            )

    body = release.get("body") or ""
    if not isinstance(body, str) or not body.strip():
        raise ValueError(f"release {tag} has no release notes")
    if prerelease and "neha deployment backup" not in body:
        raise ValueError(
            "a Beta release needs the preview backup warning and neha deployment backup command"
        )

    return f"verified {len(expected)} assets, signed manifest, and release notes for {tag}"


def _parse_bool(raw: str) -> bool:
    if raw == "true":
        return True
    if raw == "false":
        return False
    raise argparse.ArgumentTypeError(f"expected 'true' or 'false', got {raw!r}")


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--release-json", type=Path, required=True)
    parser.add_argument("--manifest", type=Path, required=True)
    parser.add_argument("--tag", required=True)
    parser.add_argument("--version", required=True)
    parser.add_argument("--prerelease", type=_parse_bool, required=True)
    parser.add_argument("--build-id", required=True)
    args = parser.parse_args(argv)

    with args.release_json.open(encoding="utf-8") as source:
        release = json.load(source)
    with args.manifest.open(encoding="utf-8") as source:
        manifest = json.load(source)

    try:
        summary = verify_draft_release(
            release,
            manifest,
            tag=args.tag,
            version=args.version,
            prerelease=args.prerelease,
            build_id=args.build_id,
        )
    except ValueError as error:
        raise SystemExit(str(error)) from None

    print(summary)
    return 0


if __name__ == "__main__":
    sys.exit(main())
