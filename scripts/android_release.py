#!/usr/bin/env python3
"""Validate Neha release versions and Android update manifests.

This file is the authority for the deterministic Android versionCode and the
android-latest.json wire contract. APK size and SHA-256 always come from the APK
bytes; callers cannot supply them.

Run with: python3 scripts/android_release.py --help
"""

from __future__ import annotations

import argparse
import hashlib
import json
import re
import sys
import tempfile
import tomllib
from pathlib import Path
from typing import Any

ROOT = Path(__file__).resolve().parent.parent
VERSION_PATTERN = re.compile(r"(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)")
TAG_PATTERN = re.compile(r"v(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)")
APK_PATTERN = re.compile(r"Neha-(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)-release\.apk")
SHA256_PATTERN = re.compile(r"[0-9a-f]{64}")
MAX_APK_BYTES = 128 * 1024 * 1024
MAX_VERSION_CODE = 2_147_483_647
MANIFEST_FIELDS = {"version", "versionCode", "minSdk", "apk", "size", "sha256"}


class ReleaseError(ValueError):
    """A release input violates the version or manifest contract."""


def parse_version(value: str, *, label: str = "version") -> tuple[int, int, int]:
    if not isinstance(value, str) or VERSION_PATTERN.fullmatch(value) is None:
        raise ReleaseError(
            f"{label} {value!r} is not canonical MAJOR.MINOR.PATCH; "
            "use three decimal components without leading zeros or a prefix"
        )
    major, minor, patch = (int(part) for part in value.split("."))
    return major, minor, patch


def version_code(version: str) -> int:
    """Return MAJOR * 10_000_000 + MINOR * 10_000 + PATCH."""
    major, minor, patch = parse_version(version)
    if minor >= 1_000 or patch >= 10_000:
        raise ReleaseError(
            f"version {version!r} makes the Android versionCode ambiguous; "
            "MINOR must be below 1,000 and PATCH below 10,000"
        )
    return major * 10_000_000 + minor * 10_000 + patch


def validate_version_code(value: Any, *, version: str | None = None) -> int:
    if isinstance(value, bool) or not isinstance(value, int):
        raise ReleaseError("versionCode must be a positive integer")
    if not 0 < value <= MAX_VERSION_CODE:
        raise ReleaseError(
            f"versionCode must be between 1 and {MAX_VERSION_CODE}; got {value!r}"
        )
    if version is not None and value != version_code(version):
        raise ReleaseError(
            f"versionCode {value} does not match version {version!r}; "
            f"expected {version_code(version)}"
        )
    return value


def validate_min_sdk(value: Any) -> int:
    if isinstance(value, bool) or not isinstance(value, int) or value <= 0:
        raise ReleaseError("minSdk must be a positive integer")
    return value


def workspace_version(cargo: Path) -> str:
    try:
        with cargo.open("rb") as source:
            document = tomllib.load(source)
    except (OSError, tomllib.TOMLDecodeError) as error:
        raise ReleaseError(f"cannot read {cargo}: {error}") from error
    try:
        value = document["workspace"]["package"]["version"]
    except (KeyError, TypeError) as error:
        raise ReleaseError(f"{cargo} has no [workspace.package].version") from error
    parse_version(value, label=f"{cargo} [workspace.package].version")
    return str(value)


def validate_release(tag: str, cargo: Path) -> tuple[str, int]:
    match = TAG_PATTERN.fullmatch(tag) if isinstance(tag, str) else None
    if match is None:
        raise ReleaseError(
            f"tag {tag!r} is not a Stable release tag; use vMAJOR.MINOR.PATCH"
        )
    version = tag[1:]
    expected = workspace_version(cargo)
    if version != expected:
        raise ReleaseError(
            f"tag {tag!r} names {version}, but {cargo} declares {expected}; "
            "make the tag and [workspace.package].version agree"
        )
    code = validate_version_code(version_code(version), version=version)
    return version, code


def apk_digest(apk: Path) -> tuple[int, str]:
    digest = hashlib.sha256()
    size = 0
    try:
        with apk.open("rb") as source:
            while chunk := source.read(1024 * 1024):
                size += len(chunk)
                if size > MAX_APK_BYTES:
                    raise ReleaseError(
                        f"APK {apk} exceeds the {MAX_APK_BYTES}-byte (128 MiB) limit"
                    )
                digest.update(chunk)
        final_size = apk.stat().st_size
    except OSError as error:
        raise ReleaseError(f"cannot read APK {apk}: {error}") from error
    if size != final_size:
        raise ReleaseError(f"APK {apk} changed while it was hashed; rebuild it and retry")
    return size, digest.hexdigest()


def validate_manifest(
    manifest: Any,
    apk: Path,
    *,
    version: str | None = None,
    min_sdk: int | None = None,
) -> None:
    if not isinstance(manifest, dict):
        raise ReleaseError("android-latest.json must contain one JSON object")
    fields = set(manifest)
    if fields != MANIFEST_FIELDS:
        missing = sorted(MANIFEST_FIELDS - fields)
        extra = sorted(fields - MANIFEST_FIELDS)
        details = []
        if missing:
            details.append(f"missing fields: {', '.join(missing)}")
        if extra:
            details.append(f"unexpected fields: {', '.join(extra)}")
        raise ReleaseError(
            "android-latest.json has the wrong fields (" + "; ".join(details) + ")"
        )

    parse_version(manifest["version"], label="manifest version")
    if version is not None and manifest["version"] != version:
        raise ReleaseError(
            f"manifest version {manifest['version']!r} does not match expected {version!r}"
        )
    validate_version_code(manifest["versionCode"], version=manifest["version"])
    validate_min_sdk(manifest["minSdk"])
    if min_sdk is not None and manifest["minSdk"] != min_sdk:
        raise ReleaseError(
            f"manifest minSdk {manifest['minSdk']} does not match expected {min_sdk}"
        )

    apk_name = manifest["apk"]
    match = APK_PATTERN.fullmatch(apk_name) if isinstance(apk_name, str) else None
    if match is None:
        raise ReleaseError(
            f"manifest apk {apk_name!r} is not an approved release filename; "
            "use Neha-MAJOR.MINOR.PATCH-release.apk"
        )
    embedded_version = ".".join(match.groups())
    if embedded_version != manifest["version"]:
        raise ReleaseError(
            f"manifest apk names {embedded_version}, but manifest version is "
            f"{manifest['version']}; use the same version in both fields"
        )

    size = manifest["size"]
    if isinstance(size, bool) or not isinstance(size, int) or not 0 < size <= MAX_APK_BYTES:
        raise ReleaseError(f"manifest size must be an integer between 1 and {MAX_APK_BYTES}")
    expected_sha256 = manifest["sha256"]
    if not isinstance(expected_sha256, str) or SHA256_PATTERN.fullmatch(expected_sha256) is None:
        raise ReleaseError("manifest sha256 must be exactly 64 lowercase hexadecimal characters")

    actual_size, actual_sha256 = apk_digest(apk)
    if size != actual_size:
        raise ReleaseError(
            f"manifest size {size} does not match APK {apk} ({actual_size} bytes)"
        )
    if expected_sha256 != actual_sha256:
        raise ReleaseError(
            f"manifest sha256 does not match APK {apk}; regenerate the manifest from that APK"
        )


def build_manifest(version: str, min_sdk: int, apk: Path) -> dict[str, Any]:
    parse_version(version)
    code = validate_version_code(version_code(version), version=version)
    validate_min_sdk(min_sdk)
    size, sha256 = apk_digest(apk)
    manifest = {
        "version": version,
        "versionCode": code,
        "minSdk": min_sdk,
        "apk": f"Neha-{version}-release.apk",
        "size": size,
        "sha256": sha256,
    }
    validate_manifest(manifest, apk, version=version, min_sdk=min_sdk)
    return manifest


def _unique_object(pairs: list[tuple[str, Any]]) -> dict[str, Any]:
    result: dict[str, Any] = {}
    for key, value in pairs:
        if key in result:
            raise ReleaseError(f"android-latest.json repeats field {key!r}")
        result[key] = value
    return result


def read_manifest(path: Path) -> Any:
    try:
        return json.loads(path.read_text(encoding="utf-8"), object_pairs_hook=_unique_object)
    except json.JSONDecodeError as error:
        raise ReleaseError(f"cannot parse {path}: {error}") from error
    except OSError as error:
        raise ReleaseError(f"cannot read {path}: {error}") from error


def write_manifest(path: Path, manifest: dict[str, Any]) -> None:
    try:
        path.write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf-8")
    except OSError as error:
        raise ReleaseError(f"cannot write {path}: {error}") from error


def self_check() -> None:
    if version_code("0.2.0") != 20000 or version_code("0.2.1") != 20001:
        raise ReleaseError("the Android versionCode formula changed")
    with tempfile.TemporaryDirectory(prefix="neha-android-release-") as directory:
        apk = Path(directory) / "app-release.apk"
        apk.write_bytes(b"Neha Android release contract fixture\n")
        manifest = build_manifest("0.2.1", 24, apk)
        validate_manifest(manifest, apk, version="0.2.1", min_sdk=24)
        for field, value in (("url", "https://example.invalid/update.apk"), ("sha256", "0" * 64)):
            invalid = dict(manifest)
            invalid[field] = value
            try:
                validate_manifest(invalid, apk)
            except ReleaseError:
                pass
            else:
                raise ReleaseError(f"self-check accepted an invalid {field}")
    print("ok: Android release version and manifest contract")


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)

    version = commands.add_parser("version", help="validate a release tag against Cargo.toml")
    version.add_argument("--tag", required=True, help="Stable tag, for example v0.2.0")
    version.add_argument("--cargo", type=Path, default=ROOT / "Cargo.toml")
    version.add_argument("--github-output", type=Path, help="also append workflow outputs")

    manifest = commands.add_parser("manifest", help="generate android-latest.json from an APK")
    manifest.add_argument("--apk", type=Path, required=True)
    manifest.add_argument("--version", required=True, help="workspace version without the v prefix")
    manifest.add_argument("--min-sdk", type=int, required=True)
    manifest.add_argument("--output", type=Path, required=True)

    check = commands.add_parser("check-manifest", help="validate a manifest against the APK bytes")
    check.add_argument("--manifest", type=Path, required=True)
    check.add_argument("--apk", type=Path, required=True)
    check.add_argument("--version", required=True)
    check.add_argument("--min-sdk", type=int, required=True)

    commands.add_parser("self-check", help="check the version and manifest contract in memory")
    arguments = parser.parse_args(argv)

    try:
        if arguments.command == "version":
            release_version, code = validate_release(arguments.tag, arguments.cargo)
            result = {"version": release_version, "versionCode": code}
            if arguments.github_output:
                with arguments.github_output.open("a", encoding="utf-8") as output:
                    output.write(f"tag={arguments.tag}\n")
                    output.write(f"version={release_version}\n")
                    output.write(f"version_code={code}\n")
            print(json.dumps(result))
        elif arguments.command == "manifest":
            document = build_manifest(arguments.version, arguments.min_sdk, arguments.apk)
            write_manifest(arguments.output, document)
            print(f"wrote {arguments.output} for Neha {arguments.version}")
        elif arguments.command == "check-manifest":
            document = read_manifest(arguments.manifest)
            validate_manifest(
                document,
                arguments.apk,
                version=arguments.version,
                min_sdk=arguments.min_sdk,
            )
            print(f"ok: {arguments.manifest} matches {arguments.apk}")
        else:
            self_check()
    except ReleaseError as error:
        parser.exit(1, f"error: {error}\n")
    except OSError as error:
        parser.exit(1, f"error: {error}\n")
    return 0


if __name__ == "__main__":
    sys.exit(main())
