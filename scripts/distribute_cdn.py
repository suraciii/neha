#!/usr/bin/env python3
"""Verify a signed Neha release bundle and upload it atomically to S3/R2 CDN.

Layout under `<NEHA_RELEASE_BASE_URL>` (for example `https://dl.example.com/releases`):
  - `download/v<version>/<asset>` : all 23 immutable release assets (`immutable`)
  - `desktop/<desktop-asset>`     : immutable Windows/macOS updater payloads (`immutable`)
  - `latest/download/*`           : mutable Stable `manifest.json`, `.sig`, `android-latest.json` (`no-cache`)
  - `latest/stable.json`          : mutable Stable channel pointer for websites & CLI (`no-cache`)
  - `latest/beta.json`            : mutable Beta channel pointer (`no-cache`)
  - `desktop/latest*.yml`         : mutable electron-updater Stable pointers (`no-cache`)
  - `desktop/beta*.yml`           : mutable electron-updater Beta pointers (`no-cache`)

Immutable versioned assets are always uploaded and verified before any mutable
channel pointer is overwritten.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import re
import subprocess
import sys
import tempfile
from pathlib import Path
from typing import Any, Callable
from urllib.parse import urlparse


IMMUTABLE_CACHE_CONTROL = "public, max-age=31536000, immutable"
MUTABLE_CACHE_CONTROL = "no-cache"


def parse_base_url(raw: str) -> tuple[str, str]:
    """Validate an HTTPS release base URL and return `(normalized_url, key_prefix)`."""
    value = raw.strip()
    if not value:
        raise ValueError("release base URL must not be empty")
    if any(ch.isspace() or ord(ch) < 0x20 for ch in value):
        raise ValueError(f"release base URL contains whitespace or control characters: {raw!r}")
    parsed = urlparse(value)
    if parsed.scheme != "https" or not parsed.netloc or not parsed.hostname:
        raise ValueError(f"release base URL must be an https:// URL: {raw!r}")
    if parsed.username or parsed.password or parsed.query or parsed.fragment or "?" in value or "#" in value:
        raise ValueError(f"release base URL must not include credentials, query, or fragment: {raw!r}")
    normalized = value.rstrip("/")
    path = parsed.path.strip("/")
    if not path:
        raise ValueError(
            f"release base URL must name a path below the host (for example https://dl.example.com/releases): {raw!r}"
        )
    prefix = f"{path}/"
    return normalized, prefix


def expected_release_assets(version: str) -> tuple[str, ...]:
    """Exact 23-asset contract produced by `.github/workflows/release.yml`."""
    return (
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
    )


def manifest_artifact_filenames(version: str) -> dict[str, str]:
    """Map every signed `manifest.json` artifact key to its release filename."""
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


def desktop_immutable_assets(version: str) -> tuple[str, ...]:
    """Immutable desktop update payloads served beside `desktop/latest*.yml`."""
    return (
        f"Neha-Setup-{version}.exe",
        f"Neha-Setup-{version}.exe.blockmap",
        f"Neha-{version}-mac-arm64.zip",
        f"Neha-{version}-mac-arm64.zip.blockmap",
    )


def sha256_file(path: Path) -> tuple[str, int]:
    digest = hashlib.sha256()
    size = 0
    with path.open("rb") as handle:
        while True:
            chunk = handle.read(1024 * 1024)
            if not chunk:
                break
            digest.update(chunk)
            size += len(chunk)
    return digest.hexdigest(), size


def _parse_sha256_sidecar(path: Path, expected_filename: str) -> str:
    lines = [line.strip() for line in path.read_text(encoding="utf-8").splitlines() if line.strip()]
    if len(lines) != 1:
        raise ValueError(f"{path.name}: expected 1 checksum line, got {len(lines)}")
    parts = lines[0].split()
    if len(parts) < 2:
        raise ValueError(f"{path.name}: malformed checksum line {lines[0]!r}")
    checksum = parts[0].lower()
    recorded_name = parts[-1].lstrip("*")
    if not re.fullmatch(r"[0-9a-f]{64}", checksum):
        raise ValueError(f"{path.name}: invalid sha256 digest {checksum!r}")
    if Path(recorded_name).name != expected_filename:
        raise ValueError(
            f"{path.name}: names {recorded_name!r}, expected {expected_filename!r}"
        )
    return checksum


def _assert_yml_version(path: Path, version: str) -> None:
    pattern = re.compile(rf"^version:\s*['\"]?{re.escape(version)}['\"]?\s*$")
    lines = path.read_text(encoding="utf-8").splitlines()
    if not any(pattern.match(line.rstrip("\r")) for line in lines):
        raise ValueError(f"{path.name}: does not declare version {version}")


def verify_bundle(
    bundle_dir: Path,
    *,
    version: str,
    build_id: str,
) -> dict[str, Any]:
    """Verify every asset, digest, sidecar, and metadata file in `bundle_dir`.

    Callers must verify `manifest.json.sig` via `neha-release-manifest verify`
    before trusting `manifest.json`.
    """
    expected = expected_release_assets(version)
    missing = [name for name in expected if not (bundle_dir / name).is_file()]
    if missing:
        raise ValueError(f"missing release assets: {missing}")

    file_stats: dict[str, dict[str, Any]] = {}
    for name in expected:
        digest, size = sha256_file(bundle_dir / name)
        if size <= 0:
            raise ValueError(f"release asset {name} is empty")
        file_stats[name] = {"sha256": digest, "size": size}

    manifest = json.loads((bundle_dir / "manifest.json").read_text(encoding="utf-8"))
    if manifest.get("version") != version:
        raise ValueError(
            f"manifest.json version mismatch: expected {version!r}, got {manifest.get('version')!r}"
        )
    if manifest.get("build_id") != build_id:
        raise ValueError(
            f"manifest.json build_id mismatch: expected {build_id!r}, got {manifest.get('build_id')!r}"
        )

    artifacts = manifest.get("artifacts")
    if not isinstance(artifacts, dict):
        raise ValueError("manifest.json is missing artifacts object")

    for key, filename in manifest_artifact_filenames(version).items():
        entry = artifacts.get(key)
        if not isinstance(entry, dict):
            raise ValueError(f"manifest.json is missing artifact {key!r}")
        if entry.get("filename") != filename:
            raise ValueError(
                f"manifest.json artifact {key!r} names filename {entry.get('filename')!r}, expected {filename!r}"
            )
        expected_sha = str(entry.get("sha256", "")).lower()
        actual = file_stats[filename]
        if expected_sha != actual["sha256"]:
            raise ValueError(
                f"{filename}: sha256 mismatch against manifest.json ({actual['sha256']} != {expected_sha})"
            )
        declared_size = entry.get("size")
        if type(declared_size) is not int or declared_size != actual["size"]:
            raise ValueError(
                f"{filename}: size mismatch against manifest.json ({actual['size']} != {declared_size!r})"
            )

    for name in expected:
        if not name.endswith(".sha256"):
            continue
        tarball = name[: -len(".sha256")]
        recorded = _parse_sha256_sidecar(bundle_dir / name, tarball)
        actual_sha = file_stats[tarball]["sha256"]
        if recorded != actual_sha:
            raise ValueError(
                f"{name}: sidecar sha256 {recorded} does not match {tarball} ({actual_sha})"
            )

    android = json.loads((bundle_dir / "android-latest.json").read_text(encoding="utf-8"))
    expected_apk = f"Neha-{version}-release.apk"
    if android.get("version") != version or android.get("apk") != expected_apk:
        raise ValueError(
            f"android-latest.json mismatch: version={android.get('version')!r}, apk={android.get('apk')!r}"
        )
    apk_stat = file_stats[expected_apk]
    if str(android.get("sha256", "")).lower() != apk_stat["sha256"]:
        raise ValueError("android-latest.json sha256 does not match APK")
    if int(android.get("size", -1)) != apk_stat["size"]:
        raise ValueError("android-latest.json size does not match APK")

    _assert_yml_version(bundle_dir / "latest.yml", version)
    _assert_yml_version(bundle_dir / "latest-mac.yml", version)

    return {
        "manifest": manifest,
        "android": android,
        "files": file_stats,
    }


def build_channel_pointer(
    *,
    channel: str,
    version: str,
    tag: str,
    build_id: str,
    published_at: str,
    base_url: str,
    repo: str,
    files: dict[str, dict[str, Any]],
) -> dict[str, Any]:
    """Build `stable.json` or `beta.json` for websites, installers, and CLI sync."""
    normalized_base, _ = parse_base_url(base_url)
    download_prefix = f"{normalized_base}/download/{tag}"

    def entry(filename: str) -> dict[str, Any]:
        stat = files[filename]
        return {
            "filename": filename,
            "url": f"{download_prefix}/{filename}",
            "size": stat["size"],
            "sha256": stat["sha256"],
        }

    return {
        "schema_version": 1,
        "channel": channel,
        "version": version,
        "tag": tag,
        "build_id": build_id,
        "published_at": published_at,
        "base_url": normalized_base,
        "release_notes_url": f"https://github.com/{repo}/releases/tag/{tag}",
        "manifest_url": f"{download_prefix}/manifest.json",
        "manifest_sig_url": f"{download_prefix}/manifest.json.sig",
        "downloads": {
            "macos_arm64": entry(f"Neha-{version}-mac-arm64.dmg"),
            "windows_x64": entry(f"Neha-Setup-{version}.exe"),
            "android": entry(f"Neha-{version}-release.apk"),
            "linux_x86_64": entry(f"neha-v{version}-linux-x86_64.tar.gz"),
            "linux_aarch64": entry(f"neha-v{version}-linux-aarch64.tar.gz"),
            "darwin_arm64": entry(f"neha-v{version}-darwin-arm64.tar.gz"),
            "windows_x86_64_cli": entry(f"neha-v{version}-windows-x86_64.tar.gz"),
            "relay_linux_x86_64": entry(f"neha-relay-v{version}-linux-x86_64.tar.gz"),
            "relay_linux_aarch64": entry(f"neha-relay-v{version}-linux-aarch64.tar.gz"),
        },
    }


def _content_type_for(key: str) -> str | None:
    if key.endswith(".json"):
        return "application/json; charset=utf-8"
    if key.endswith(".yml"):
        return "text/yaml; charset=utf-8"
    if key.endswith(".sig") or key.endswith(".sha256"):
        return "text/plain; charset=utf-8"
    return None


def _run(cmd: list[str]) -> subprocess.CompletedProcess[str]:
    result = subprocess.run(cmd, capture_output=True, text=True, check=False)
    if result.returncode != 0:
        raise RuntimeError(
            f"command failed ({result.returncode}): {' '.join(cmd)}\n"
            f"stdout: {result.stdout.strip()}\n"
            f"stderr: {result.stderr.strip()}"
        )
    return result


def upload_bundle(
    bundle_dir: Path,
    *,
    tag: str,
    version: str,
    build_id: str,
    base_url: str,
    bucket: str,
    endpoint: str,
    repo: str,
    promote_stable: bool,
    promote_beta: bool,
    runner: Callable[[list[str]], subprocess.CompletedProcess[str]] = _run,
) -> dict[str, Any]:
    """Verify and upload the release bundle to S3/R2 in strict atomic order."""
    normalized_base, prefix = parse_base_url(base_url)
    verified = verify_bundle(bundle_dir, version=version, build_id=build_id)
    published_at = str(verified["manifest"].get("published_at") or "")

    def s3_put(local_path: Path, key: str, cache_control: str) -> None:
        cmd = [
            "aws",
            "--endpoint-url",
            endpoint,
            "s3",
            "cp",
            str(local_path),
            f"s3://{bucket}/{key}",
            "--cache-control",
            cache_control,
        ]
        content_type = _content_type_for(key)
        if content_type is not None:
            cmd.extend(["--content-type", content_type])
        runner(cmd)

    uploaded_immutable: list[str] = []
    uploaded_pointers: list[str] = []

    # Step 1: Immutable versioned directory (all 23 release assets).
    for name in expected_release_assets(version):
        key = f"{prefix}download/{tag}/{name}"
        s3_put(bundle_dir / name, key, IMMUTABLE_CACHE_CONTROL)
        uploaded_immutable.append(key)

    # Step 2: Immutable desktop auto-updater payloads under `desktop/`.
    for name in desktop_immutable_assets(version):
        key = f"{prefix}desktop/{name}"
        s3_put(bundle_dir / name, key, IMMUTABLE_CACHE_CONTROL)
        uploaded_immutable.append(key)

    # Step 3: Mutable channel pointers LAST, only after every immutable payload exists.
    with tempfile.TemporaryDirectory(prefix="neha-cdn-pointers-") as tmp:
        tmp_dir = Path(tmp)
        if promote_stable:
            stable_doc = build_channel_pointer(
                channel="stable",
                version=version,
                tag=tag,
                build_id=build_id,
                published_at=published_at,
                base_url=normalized_base,
                repo=repo,
                files=verified["files"],
            )
            stable_path = tmp_dir / "stable.json"
            stable_path.write_text(
                json.dumps(stable_doc, indent=2, sort_keys=True) + "\n",
                encoding="utf-8",
            )
            for local_path, key in (
                (bundle_dir / "manifest.json", f"{prefix}latest/download/manifest.json"),
                (bundle_dir / "manifest.json.sig", f"{prefix}latest/download/manifest.json.sig"),
                (bundle_dir / "android-latest.json", f"{prefix}latest/download/android-latest.json"),
                (stable_path, f"{prefix}latest/stable.json"),
                (bundle_dir / "latest.yml", f"{prefix}desktop/latest.yml"),
                (bundle_dir / "latest-mac.yml", f"{prefix}desktop/latest-mac.yml"),
            ):
                s3_put(local_path, key, MUTABLE_CACHE_CONTROL)
                uploaded_pointers.append(key)

        if promote_beta:
            beta_doc = build_channel_pointer(
                channel="beta",
                version=version,
                tag=tag,
                build_id=build_id,
                published_at=published_at,
                base_url=normalized_base,
                repo=repo,
                files=verified["files"],
            )
            beta_path = tmp_dir / "beta.json"
            beta_path.write_text(
                json.dumps(beta_doc, indent=2, sort_keys=True) + "\n",
                encoding="utf-8",
            )
            for local_path, key in (
                (beta_path, f"{prefix}latest/beta.json"),
                (bundle_dir / "latest.yml", f"{prefix}desktop/beta.yml"),
                (bundle_dir / "latest-mac.yml", f"{prefix}desktop/beta-mac.yml"),
            ):
                s3_put(local_path, key, MUTABLE_CACHE_CONTROL)
                uploaded_pointers.append(key)

    return {
        "base_url": normalized_base,
        "immutable_count": len(uploaded_immutable),
        "pointer_count": len(uploaded_pointers),
        "uploaded_immutable": uploaded_immutable,
        "uploaded_pointers": uploaded_pointers,
    }


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="Verify and sync a Neha release to S3/R2 CDN")
    sub = parser.add_subparsers(dest="command", required=True)

    verify_p = sub.add_parser("verify", help="Verify local downloaded release assets")
    verify_p.add_argument("--dir", type=Path, required=True)
    verify_p.add_argument("--version", required=True)
    verify_p.add_argument("--build-id", required=True)

    upload_p = sub.add_parser("upload", help="Verify and upload release assets to S3/R2")
    upload_p.add_argument("--dir", type=Path, required=True)
    upload_p.add_argument("--tag", required=True)
    upload_p.add_argument("--version", required=True)
    upload_p.add_argument("--build-id", required=True)
    upload_p.add_argument("--base-url", required=True)
    upload_p.add_argument("--bucket", required=True)
    upload_p.add_argument("--endpoint", required=True)
    upload_p.add_argument("--repo", default="suraciii/neha")
    upload_p.add_argument("--promote-stable", action="store_true")
    upload_p.add_argument("--promote-beta", action="store_true")

    args = parser.parse_args(argv)
    if args.command == "verify":
        verify_bundle(args.dir, version=args.version, build_id=args.build_id)
        print(f"verified 23 release assets for {args.version} ({args.build_id})")
        return 0

    summary = upload_bundle(
        args.dir,
        tag=args.tag,
        version=args.version,
        build_id=args.build_id,
        base_url=args.base_url,
        bucket=args.bucket,
        endpoint=args.endpoint,
        repo=args.repo,
        promote_stable=args.promote_stable,
        promote_beta=args.promote_beta,
    )
    print(
        f"uploaded {summary['immutable_count']} immutable objects and "
        f"{summary['pointer_count']} channel pointers to {summary['base_url']}"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
