#!/usr/bin/env python3
"""Validate Neha release versions and Android update manifests.

This file is the authority for the dual-track CalVer release versions
(`YYYY.M.N` and `YYYY.M.N-beta.K`), the deterministic Android versionCode, the
nightly version and manifest, and the android-latest.json wire contract. APK
size and SHA-256 always come from the APK bytes; callers cannot supply them.

Run with: python3 scripts/android_release.py --help
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import re
import sys
import tempfile
import tomllib
from pathlib import Path
from typing import Any

ROOT = Path(__file__).resolve().parent.parent
NUMBER = r"(0|[1-9][0-9]*)"
VERSION_BODY = rf"{NUMBER}\.{NUMBER}\.{NUMBER}(?:-beta\.{NUMBER})?"
VERSION_PATTERN = re.compile(VERSION_BODY)
TAG_PATTERN = re.compile(rf"v({VERSION_BODY})")
APK_PATTERN = re.compile(rf"Neha-({VERSION_BODY})-release\.apk")
NIGHTLY_VERSION_BODY = r"0\.0\.([1-9][0-9]*)-ci\.g([0-9a-f]{7})"
NIGHTLY_VERSION_PATTERN = re.compile(NIGHTLY_VERSION_BODY)
NIGHTLY_APK_PATTERN = re.compile(rf"Neha-({NIGHTLY_VERSION_BODY})-release\.apk")
SHA256_PATTERN = re.compile(r"[0-9a-f]{64}")
SHA_PATTERN = re.compile(r"[0-9A-Fa-f]{7,40}")
PACKAGE_NAME = "ai.neha.android"
MIN_YEAR = 2026
MAX_YEAR = 2_214
MAX_MONTH = 12
MAX_RELEASE = 999
MAX_BETA = 98
MAX_APK_BYTES = 128 * 1024 * 1024
MAX_VERSION_CODE = 2_147_483_647
MAX_RUN_NUMBER = 65_535
MANIFEST_FIELDS = {"version", "versionCode", "minSdk", "apk", "size", "sha256"}


class ReleaseError(ValueError):
    """A release input violates the version or manifest contract."""


def parse_version(
    value: str, *, label: str = "version"
) -> tuple[int, int, int, int | None]:
    """Read one CalVer version and reject anything outside its range.

    The fourth component is the Beta number, or `None` for a Stable version.
    """
    match = VERSION_PATTERN.fullmatch(value) if isinstance(value, str) else None
    if match is None:
        raise ReleaseError(
            f"{label} {value!r} is not canonical CalVer YYYY.M.N or "
            "YYYY.M.N-beta.K; use decimal components without leading zeros or "
            "a prefix"
        )
    year, month, release = (int(match.group(index)) for index in (1, 2, 3))
    beta = int(match.group(4)) if match.group(4) is not None else None
    if not MIN_YEAR <= year <= MAX_YEAR:
        raise ReleaseError(
            f"{label} {value!r} is outside CalVer; "
            f"YYYY must be between {MIN_YEAR} and {MAX_YEAR}"
        )
    if not 1 <= month <= MAX_MONTH:
        raise ReleaseError(f"{label} {value!r} is outside CalVer; M must be 1 to 12")
    if not 0 <= release <= MAX_RELEASE:
        raise ReleaseError(
            f"{label} {value!r} is outside CalVer; N must be 0 to {MAX_RELEASE}"
        )
    if beta is not None and not 1 <= beta <= MAX_BETA:
        raise ReleaseError(
            f"{label} {value!r} is outside CalVer; K must be 1 to {MAX_BETA}"
        )
    return year, month, release, beta


def version_code(version: str) -> int:
    """Return (YYYY - 2000) * 10_000_000 + M * 100_000 + N * 100 + P."""
    year, month, release, beta = parse_version(version)
    patch = 99 if beta is None else beta
    return (year - 2000) * 10_000_000 + month * 100_000 + release * 100 + patch


def parse_nightly_version(value: str, *, label: str = "version") -> tuple[int, str]:
    """Read one CI Nightly version and reject anything outside its contract."""
    match = (
        NIGHTLY_VERSION_PATTERN.fullmatch(value) if isinstance(value, str) else None
    )
    if match is None:
        raise ReleaseError(
            f"{label} {value!r} is not canonical Nightly 0.0.<run>-ci.g<sha7>; "
            "use a positive run number without leading zeros and seven lowercase "
            "hexadecimal commit characters"
        )
    run = int(match.group(1))
    if not 1 <= run <= MAX_RUN_NUMBER:
        raise ReleaseError(
            f"{label} {value!r} is outside Nightly; run must be between 1 and "
            f"{MAX_RUN_NUMBER}"
        )
    return run, match.group(2)


def is_prerelease(version: str) -> bool:
    """Whether a CalVer version is a Beta."""
    return parse_version(version)[3] is not None


def version_key(version: str) -> tuple[int, int, int, int, int]:
    """A total SemVer order for accepted versions: beta.1 < beta.2 < stable."""
    year, month, release, beta = parse_version(version)
    if beta is None:
        return (year, month, release, 1, 0)
    return (year, month, release, 0, beta)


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


def nightly_version(
    run_number: str | None = None,
    sha: str | None = None,
) -> tuple[str, int]:
    """Return the Nightly version and its Android versionCode."""
    run_number = (
        os.environ.get("GITHUB_RUN_NUMBER") if run_number is None else run_number
    )
    sha = os.environ.get("GITHUB_SHA") if sha is None else sha
    if run_number is None or run_number == "":
        # A local Nightly test build still needs Android's positive versionCode.
        return "0.0.0-ci.local", 1
    if re.fullmatch(r"[1-9][0-9]*", run_number) is None:
        raise ReleaseError(
            f"GITHUB_RUN_NUMBER {run_number!r} is not a positive integer without "
            "leading zeros"
        )
    number = int(run_number)
    if not 1 <= number <= MAX_RUN_NUMBER:
        raise ReleaseError(
            f"GITHUB_RUN_NUMBER must be between 1 and {MAX_RUN_NUMBER}; got {number}"
        )
    if sha is None or SHA_PATTERN.fullmatch(sha) is None:
        raise ReleaseError(
            f"GITHUB_SHA {sha!r} is not a 7 to 40 character hexadecimal commit; "
            "a Nightly version needs its first seven characters"
        )
    return f"0.0.{number}-ci.g{sha[:7].lower()}", number


def is_newest(
    version: str, released: list[str], *, include_prerelease: bool = False
) -> bool:
    """Whether `version` is newer than every published version.

    By default only Stable tags compete: a Beta never unseats the current
    Stable release. With `include_prerelease`, every published Beta and Stable
    tag competes, which decides whether the `:beta` container tag may follow a
    Stable release. Tags outside CalVer are ignored.
    """
    current = version_key(version)
    for value in released:
        if not isinstance(value, str) or TAG_PATTERN.fullmatch(value) is None:
            continue
        try:
            candidate_version = TAG_PATTERN.fullmatch(value).group(1)
            candidate = version_key(candidate_version)
        except ReleaseError:
            continue
        if not include_prerelease and is_prerelease(candidate_version):
            continue
        if candidate >= current:
            return False
    return True


def read_badging(path: Path) -> tuple[str, int, str, int]:
    """Read the package identity and minSdk from `aapt2 dump badging` output.

    build-tools 36 writes `minSdkVersion:'N'`; older releases wrote
    `sdkVersion:'N'`. Both name the same min-SDK contract.
    """
    try:
        text = path.read_text(encoding="utf-8")
    except OSError as error:
        raise ReleaseError(f"cannot read badging {path}: {error}") from error
    package = re.search(
        r"^package: name='([^']+)' versionCode='([0-9]+)' versionName='([^']+)'",
        text,
        re.MULTILINE,
    )
    if package is None:
        raise ReleaseError(f"badging {path} has no package identity line")
    sdk = re.search(r"^(?:minSdkVersion|sdkVersion):'([0-9]+)'", text, re.MULTILINE)
    if sdk is None:
        raise ReleaseError(f"badging {path} has no sdkVersion or minSdkVersion line")
    return package.group(1), int(package.group(2)), package.group(3), int(sdk.group(1))


def validate_badging(
    path: Path,
    *,
    version: str | None = None,
    version_name: str | None = None,
    version_code_value: int | None = None,
    min_sdk: int | None = None,
) -> None:
    name, code, actual_version_name, sdk = read_badging(path)
    if name != PACKAGE_NAME:
        raise ReleaseError(
            f"APK package name {name!r} does not match {PACKAGE_NAME!r}"
        )
    expected_name = version if version is not None else version_name
    if expected_name is not None and actual_version_name != expected_name:
        raise ReleaseError(
            f"APK versionName {actual_version_name!r} does not match {expected_name!r}"
        )
    if version is not None:
        expected_code = version_code(version)
        if code != expected_code:
            raise ReleaseError(
                f"APK versionCode {code} does not match {version!r}; expected {expected_code}"
            )
    elif version_code_value is not None:
        validate_version_code(version_code_value)
        if code != version_code_value:
            raise ReleaseError(
                f"APK versionCode {code} does not match {version_code_value}"
            )
    else:
        validate_version_code(code)
    if min_sdk is not None and sdk != min_sdk:
        raise ReleaseError(
            f"APK sdkVersion {sdk} does not match minSdk {min_sdk} from variables.gradle"
        )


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
            f"tag {tag!r} is not a release tag; use vYYYY.M.N or "
            "vYYYY.M.N-beta.K"
        )
    version = match.group(1)
    parse_version(version, label=f"tag {tag!r}")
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
    nightly: bool = False,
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

    if nightly:
        run, _ = parse_nightly_version(manifest["version"], label="manifest version")
        if version is not None:
            parse_nightly_version(version, label="expected version")
            if manifest["version"] != version:
                raise ReleaseError(
                    f"manifest version {manifest['version']!r} does not match expected "
                    f"{version!r}"
                )
        code = manifest["versionCode"]
        if isinstance(code, bool) or not isinstance(code, int) or code != run:
            raise ReleaseError(
                f"manifest versionCode {code!r} must equal the Nightly run number {run}"
            )
        validate_min_sdk(manifest["minSdk"])
        if min_sdk is not None and manifest["minSdk"] != min_sdk:
            raise ReleaseError(
                f"manifest minSdk {manifest['minSdk']} does not match expected {min_sdk}"
            )
        apk_name = manifest["apk"]
        match = (
            NIGHTLY_APK_PATTERN.fullmatch(apk_name)
            if isinstance(apk_name, str)
            else None
        )
        if match is None:
            raise ReleaseError(
                f"manifest apk {apk_name!r} is not an approved Nightly release filename; "
                "use Neha-<version>-release.apk"
            )
    else:
        parse_version(manifest["version"], label="manifest version")
        if version is not None and manifest["version"] != version:
            raise ReleaseError(
                f"manifest version {manifest['version']!r} does not match expected "
                f"{version!r}"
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
                "use Neha-<version>-release.apk without leading zeros"
            )
    embedded_version = match.group(1)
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


def build_manifest(
    version: str, min_sdk: int, apk: Path, *, nightly: bool = False
) -> dict[str, Any]:
    if nightly:
        run, _ = parse_nightly_version(version)
        code = validate_version_code(run)
    else:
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
    validate_manifest(
        manifest, apk, version=version, min_sdk=min_sdk, nightly=nightly
    )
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
    if version_code("2026.12.0") != 261_200_099:
        raise ReleaseError("the Android versionCode formula changed")
    if version_code("2026.12.0-beta.1") != 261_200_001:
        raise ReleaseError("a Beta versionCode does not follow the formula")
    if version_code("2026.12.0-beta.98") >= version_code("2026.12.0"):
        raise ReleaseError("a Beta versionCode must stay below its Stable")
    if version_code("2026.12.999") >= version_code("2027.1.1"):
        raise ReleaseError("the Android versionCode is not strictly increasing")
    if version_code("2214.12.999") > MAX_VERSION_CODE:
        raise ReleaseError("the Android versionCode exceeds a signed 32-bit integer")
    if nightly_version("412", "fe3c569a1b2c3d4e5f") != ("0.0.412-ci.gfe3c569", 412):
        raise ReleaseError("the Nightly version format changed")
    with tempfile.TemporaryDirectory(prefix="neha-android-release-") as directory:
        apk = Path(directory) / "app-release.apk"
        apk.write_bytes(b"Neha Android release contract fixture\n")
        manifest = build_manifest("2026.12.0", 24, apk)
        validate_manifest(manifest, apk, version="2026.12.0", min_sdk=24)
        beta = build_manifest("2026.12.0-beta.1", 24, apk)
        validate_manifest(beta, apk, version="2026.12.0-beta.1", min_sdk=24)
        nightly = build_manifest("0.0.412-ci.gfe3c569", 24, apk, nightly=True)
        validate_manifest(
            nightly,
            apk,
            version="0.0.412-ci.gfe3c569",
            min_sdk=24,
            nightly=True,
        )
        try:
            validate_manifest(nightly, apk)
        except ReleaseError:
            pass
        else:
            raise ReleaseError("self-check accepted a Nightly manifest on the release track")
        try:
            validate_manifest(manifest, apk, nightly=True)
        except ReleaseError:
            pass
        else:
            raise ReleaseError("self-check accepted a CalVer manifest on the Nightly track")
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
    version.add_argument(
        "--tag",
        required=True,
        help="release tag, for example v2026.12.0 or v2026.12.0-beta.1",
    )
    version.add_argument("--cargo", type=Path, default=ROOT / "Cargo.toml")
    version.add_argument("--github-output", type=Path, help="also append workflow outputs")

    nightly = commands.add_parser("nightly", help="compute the Nightly version for CI")
    nightly.add_argument("--github-output", type=Path, help="append version and version_code")

    latest = commands.add_parser(
        "latest",
        help="say whether a Stable version is newer than every published one",
    )
    latest.add_argument(
        "--include-prerelease",
        action="store_true",
        help="let published Beta tags compete too (decides the :beta tag)",
    )
    latest.add_argument("--version", required=True, help="version without the v prefix")
    latest.add_argument(
        "--released",
        nargs="*",
        default=None,
        help="published tags; read one per line from standard input when omitted",
    )
    latest.add_argument("--github-output", type=Path, help="append the latest flag")

    manifest = commands.add_parser("manifest", help="generate android-latest.json from an APK")
    manifest.add_argument("--apk", type=Path, required=True)
    manifest.add_argument("--version", required=True, help="workspace version without the v prefix")
    manifest.add_argument("--min-sdk", type=int, required=True)
    manifest.add_argument("--output", type=Path, required=True)
    manifest.add_argument(
        "--nightly", action="store_true", help="generate a Nightly android-latest.json"
    )

    check = commands.add_parser("check-manifest", help="validate a manifest against the APK bytes")
    check.add_argument("--manifest", type=Path, required=True)
    check.add_argument("--apk", type=Path, required=True)
    check.add_argument("--version", required=True)
    check.add_argument("--min-sdk", type=int, required=True)
    check.add_argument(
        "--nightly", action="store_true", help="validate a Nightly android-latest.json"
    )

    badging = commands.add_parser(
        "check-badging",
        help="validate an APK's package identity and minSdk against aapt2 badging",
    )
    badging.add_argument("--badging", type=Path, required=True)
    badging.add_argument(
        "--version",
        help="Stable version to compare with versionName and versionCode",
    )
    badging.add_argument(
        "--version-name",
        help="Nightly versionName to compare, when no Stable version applies",
    )
    badging.add_argument(
        "--version-code",
        type=int,
        help="Nightly versionCode to compare, when no Stable version applies",
    )
    badging.add_argument("--min-sdk", type=int, required=True)

    commands.add_parser("self-check", help="check the version and manifest contract in memory")
    arguments = parser.parse_args(argv)

    try:
        if arguments.command == "version":
            release_version, code = validate_release(arguments.tag, arguments.cargo)
            prerelease = is_prerelease(release_version)
            result = {
                "version": release_version,
                "versionCode": code,
                "prerelease": prerelease,
            }
            if arguments.github_output:
                with arguments.github_output.open("a", encoding="utf-8") as output:
                    output.write(f"tag={arguments.tag}\n")
                    output.write(f"version={release_version}\n")
                    output.write(f"version_code={code}\n")
                    output.write(
                        f"prerelease={'true' if prerelease else 'false'}\n"
                    )
            print(json.dumps(result))
        elif arguments.command == "nightly":
            nightly_name, code = nightly_version()
            if arguments.github_output:
                with arguments.github_output.open("a", encoding="utf-8") as output:
                    output.write(f"version={nightly_name}\n")
                    output.write(f"version_code={code}\n")
            print(json.dumps({"version": nightly_name, "versionCode": code}))
        elif arguments.command == "latest":
            released = arguments.released
            if released is None:
                released = [line.strip() for line in sys.stdin if line.strip()]
            newest = is_newest(
                arguments.version,
                released,
                include_prerelease=arguments.include_prerelease,
            )
            if arguments.github_output:
                with arguments.github_output.open("a", encoding="utf-8") as output:
                    output.write(f"latest={'true' if newest else 'false'}\n")
            print("true" if newest else "false")
        elif arguments.command == "manifest":
            document = build_manifest(
                arguments.version,
                arguments.min_sdk,
                arguments.apk,
                nightly=arguments.nightly,
            )
            write_manifest(arguments.output, document)
            print(f"wrote {arguments.output} for Neha {arguments.version}")
        elif arguments.command == "check-manifest":
            document = read_manifest(arguments.manifest)
            validate_manifest(
                document,
                arguments.apk,
                version=arguments.version,
                min_sdk=arguments.min_sdk,
                nightly=arguments.nightly,
            )
            print(f"ok: {arguments.manifest} matches {arguments.apk}")
        elif arguments.command == "check-badging":
            validate_badging(
                arguments.badging,
                version=arguments.version,
                version_name=arguments.version_name,
                version_code_value=arguments.version_code,
                min_sdk=arguments.min_sdk,
            )
            named = (
                f"Neha {arguments.version}"
                if arguments.version
                else arguments.version_name or "an APK"
            )
            print(f"ok: {arguments.badging} names {named}")
        else:
            self_check()
    except ReleaseError as error:
        parser.exit(1, f"error: {error}\n")
    except OSError as error:
        parser.exit(1, f"error: {error}\n")
    return 0


if __name__ == "__main__":
    sys.exit(main())
