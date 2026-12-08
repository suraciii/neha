#!/usr/bin/env python3
"""Check the Android shell without Gradle, an Android SDK, or installed packages.

This is the fast pull-request check. It syntax-checks the bundled JavaScript,
parses the shell configuration, and compiles the plain-Java classes against
Java 8. The nightly Android job remains responsible for JUnit and APK builds.
"""

from __future__ import annotations

import json
import subprocess
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
ANDROID = ROOT / "apps" / "android"
JAVA_DIR = ANDROID / "android" / "app" / "src" / "main" / "java" / "ai" / "neha" / "android"
JAVA_SOURCES = (
    "InstallSessionRecord.java",
    "SpaceAddress.java",
    "SpaceList.java",
    "UpdateDialogSpec.java",
    "UpdateFailure.java",
    "UpdateManifest.java",
    "UpdatePolicy.java",
    "UpdateState.java",
    "UpdateCheckCallbacks.java",
    "UpdateDialogLifecycle.java",
)
JSON_CONFIGS = ("capacitor.config.json", "package.json")
CHOOSER_TEST = ANDROID / "test" / "chooser.test.mjs"


def run(*command: str) -> None:
    subprocess.run(command, cwd=ROOT, check=True)


def main() -> None:
    scripts = sorted((ANDROID / "www").glob("*.js"))
    if not scripts:
        raise SystemExit("Android lint: apps/android/www/*.js is empty")
    for script in scripts:
        run("node", "--check", str(script.relative_to(ROOT)))

    for name in JSON_CONFIGS:
        config = ANDROID / name
        with config.open(encoding="utf-8") as source:
            json.load(source)

    if CHOOSER_TEST.exists():
        run("node", "--test", str(CHOOSER_TEST.relative_to(ROOT)))

    with tempfile.TemporaryDirectory(prefix="neha-android-lint-") as output:
        sources = [str((JAVA_DIR / name).relative_to(ROOT)) for name in JAVA_SOURCES]
        run("javac", "--release", "8", "-d", output, *sources)

    print(
        f"Android lint: checked {len(scripts)} JavaScript files, "
        f"{len(JSON_CONFIGS)} JSON files, and {len(JAVA_SOURCES)} Java sources"
    )


if __name__ == "__main__":
    main()
