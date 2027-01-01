#!/usr/bin/env python3
"""Check the Android shell without Gradle, an Android SDK, or installed packages.

This is the fast pull-request check. It syntax-checks the bundled JavaScript,
parses the shell configuration, runs the plain-Java unit suites through a small
JUnit shim, and compiles the production classes against Java 8. The nightly
Android job and the path-gated Gradle PR job remain responsible for Gradle and
APK builds.
"""

from __future__ import annotations

import json
import os
import re
import subprocess
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
ANDROID = ROOT / "apps" / "android"
WWW_DIR = ANDROID / "www"
ASSETS_PUBLIC_DIR = ANDROID / "android" / "app" / "src" / "main" / "assets" / "public"
CAPACITOR_GENERATED_ASSETS = frozenset({"cordova.js", "cordova_plugins.js"})
MIN_FONT_SIZE_PX = 13
FONT_SIZE_PX_RE = re.compile(r"font-size\s*:\s*(\d+(?:\.\d+)?)px\b", re.IGNORECASE)
JAVA_DIR = ANDROID / "android" / "app" / "src" / "main" / "java" / "ai" / "neha" / "android"
JAVA_TEST_DIR = ANDROID / "android" / "app" / "src" / "test" / "java" / "ai" / "neha" / "android"
P2P_FFI_BINDINGS_SOURCE = (
    ROOT / "crates" / "neha-p2p-ffi" / "android" / "kotlin" / "ai" / "neha" / "android" / "p2p" / "neha_p2p_ffi.kt"
)
P2P_FFI_BINDINGS_APP = JAVA_DIR / "p2p" / "neha_p2p_ffi.kt"
JAVA_SOURCES = (
    "AppUpdaterState.java",
    "BridgeGate.java",
    "BridgeHttp.java",
    "BridgeInfo.java",
    "ConnectCode.java",
    "DataImageDownload.java",
    "DeepLink.java",
    "DirectBridgeFacade.java",
    "DirectGrant.java",
    "DirectLifecycle.java",
    "DirectPairing.java",
    "DirectPushState.java",
    "DirectRecord.java",
    "DirectTarget.java",
    "DownloadName.java",
    "Endpoints.java",
    "ExportDownload.java",
    "ExternalUriPolicy.java",
    "InstallSessionRecord.java",
    "JsonValues.java",
    "McpSignInHandoff.java",
    "MediaPermissionPolicy.java",
    "NativeDirectBridgeFacade.java",
    "OidcHandoff.java",
    "PushBackoff.java",
    "PushHttpStatus.java",
    "PushPayload.java",
    "PushRelayProtocol.java",
    "PushSecretStore.java",
    "SpaceAddress.java",
    "SpaceBootstrap.java",
    "SpaceCatalog.java",
    "SpaceInsetPolicy.java",
    "SpaceList.java",
    "SpaceNavigationPolicy.java",
    "SpaceStoreRead.java",
    "SpaceTopReleaseGate.java",
    "SurfaceThemePolicy.java",
    "UpdateCheckCallbacks.java",
    "UpdateDialogLifecycle.java",
    "UpdateDialogSpec.java",
    "UpdateFailure.java",
    "UpdateManifest.java",
    "UpdatePolicy.java",
    "UpdateState.java",
    "UserAgentTag.java",
    "VoiceCallLifecycle.java",
    "VoiceCallServiceState.java",
    "VoiceCallSignal.java",
    "WebPushCrypto.java",
)
JAVA_TESTS = (
    "AppUpdaterStateTest.java",
    "BridgeGateTest.java",
    "BridgeHttpTest.java",
    "ConnectCodeTest.java",
    "DataImageDownloadTest.java",
    "DeepLinkTest.java",
    "DirectGrantTest.java",
    "DirectLifecycleTest.java",
    "DirectPushStateTest.java",
    "DirectTargetTest.java",
    "DownloadNameTest.java",
    "EndpointsTest.java",
    "ExportDownloadTest.java",
    "ExternalUriPolicyTest.java",
    "InstallSessionRecordTest.java",
    "JsonPayloadContractTest.java",
    "JsonValuesTest.java",
    "McpSignInHandoffTest.java",
    "MediaPermissionPolicyTest.java",
    "NativeDirectBridgeFacadeTest.java",
    "OidcHandoffTest.java",
    "PushBackoffTest.java",
    "PushHttpStatusTest.java",
    "PushPayloadTest.java",
    "PushRelayProtocolTest.java",
    "PushSecretStoreTest.java",
    "SpaceAddressTest.java",
    "SpaceBootstrapTest.java",
    "SpaceCatalogTest.java",
    "SpaceInsetPolicyTest.java",
    "SpaceListTest.java",
    "SpaceNavigationPolicyTest.java",
    "SpaceStoreReadTest.java",
    "SpaceTopReleaseGateTest.java",
    "SurfaceThemePolicyTest.java",
    "UpdateCheckCallbacksTest.java",
    "UpdateDialogLifecycleTest.java",
    "UpdateDialogSpecTest.java",
    "UpdateManifestTest.java",
    "UpdatePolicyTest.java",
    "UserAgentTagTest.java",
    "VoiceCallLifecycleTest.java",
    "VoiceCallServiceStateTest.java",
    "VoiceCallSignalTest.java",
    "WebPushCryptoTest.java",
)
JSON_CONFIGS = ("capacitor.config.json", "package.json")
TEST_DIR = ANDROID / "test"

JUNIT_SHIM = {
    "org/junit/Test.java": """package org.junit;

import java.lang.annotation.ElementType;
import java.lang.annotation.Retention;
import java.lang.annotation.RetentionPolicy;
import java.lang.annotation.Target;

@Retention(RetentionPolicy.RUNTIME)
@Target(ElementType.METHOD)
public @interface Test {}
""",
    "org/junit/function/ThrowingRunnable.java": """package org.junit.function;

public interface ThrowingRunnable {
    void run() throws Throwable;
}
""",
    "org/junit/Assert.java": """package org.junit;

import java.util.Objects;
import org.junit.function.ThrowingRunnable;

public final class Assert {
    private Assert() {}

    public static void assertTrue(boolean condition) {
        if (!condition) fail("expected true");
    }

    public static void assertTrue(String message, boolean condition) {
        if (!condition) fail(message);
    }

    public static void assertFalse(boolean condition) {
        if (condition) fail("expected false");
    }

    public static void assertFalse(String message, boolean condition) {
        if (condition) fail(message);
    }

    public static void assertNull(Object actual) {
        if (actual != null) fail("expected null, got: " + actual);
    }

    public static void assertNull(String message, Object actual) {
        if (actual != null) fail(message + ": expected null, got: " + actual);
    }

    public static void assertNotNull(Object actual) {
        if (actual == null) fail("expected non-null");
    }

    public static void assertNotNull(String message, Object actual) {
        if (actual == null) fail(message);
    }

    public static void assertEquals(Object expected, Object actual) {
        if (!Objects.equals(expected, actual)) {
            fail("expected <" + expected + "> but was <" + actual + ">");
        }
    }

    public static void assertEquals(String message, Object expected, Object actual) {
        if (!Objects.equals(expected, actual)) {
            fail(message + ": expected <" + expected + "> but was <" + actual + ">");
        }
    }

    public static void assertEquals(long expected, long actual) {
        if (expected != actual) {
            fail("expected <" + expected + "> but was <" + actual + ">");
        }
    }

    public static void assertEquals(String message, long expected, long actual) {
        if (expected != actual) {
            fail(message + ": expected <" + expected + "> but was <" + actual + ">");
        }
    }

    public static <T extends Throwable> T assertThrows(Class<T> expectedType, ThrowingRunnable runnable) {
        try {
            runnable.run();
        } catch (Throwable thrown) {
            if (expectedType.isInstance(thrown)) return expectedType.cast(thrown);
            throw new AssertionError("expected " + expectedType.getName() + " but caught " + thrown, thrown);
        }
        throw new AssertionError("expected " + expectedType.getName() + " to be thrown");
    }

    public static void fail(String message) {
        throw new AssertionError(message);
    }
}
""",
    "org/junit/Runner.java": """package org.junit;

import java.lang.reflect.InvocationTargetException;
import java.lang.reflect.Method;
import java.util.Arrays;
import java.util.Comparator;

public final class Runner {
    public static void main(String[] args) throws Exception {
        int passed = 0;
        for (String name : args) {
            Class<?> testClass = Class.forName(name);
            Method[] methods = testClass.getDeclaredMethods();
            Arrays.sort(methods, Comparator.comparing(Method::getName));
            for (Method method : methods) {
                if (!method.isAnnotationPresent(Test.class)) continue;
                Object instance = testClass.getDeclaredConstructor().newInstance();
                try {
                    method.invoke(instance);
                    passed++;
                } catch (InvocationTargetException ex) {
                    Throwable cause = ex.getCause() == null ? ex : ex.getCause();
                    System.err.println("FAIL " + name + "#" + method.getName() + ": " + cause);
                    cause.printStackTrace(System.err);
                    System.exit(1);
                }
            }
        }
        System.out.println("Plain-Java Android unit tests: " + passed + " passed");
    }
}
""",
}


def run(*command: str) -> None:
    subprocess.run(command, cwd=ROOT, check=True)


def verify_registered_tests() -> None:
    for label, names in (("JAVA_SOURCES", JAVA_SOURCES), ("JAVA_TESTS", JAVA_TESTS)):
        if list(names) != sorted(names):
            raise SystemExit(f"Android lint: {label} must stay alphabetically sorted")
    discovered = sorted(path.name for path in JAVA_TEST_DIR.glob("*Test.java"))
    registered = sorted(JAVA_TESTS)
    if discovered == registered:
        return
    unregistered = sorted(set(discovered) - set(registered))
    missing = sorted(set(registered) - set(discovered))
    raise SystemExit(
        "Android lint: JAVA_TESTS drifted from the test sources "
        f"(unregistered: {unregistered or 'none'}, missing files: {missing or 'none'})"
    )


def verify_bundled_assets() -> None:
    if not WWW_DIR.is_dir():
        raise SystemExit("Android lint: apps/android/www is missing")

    www_files = {
        path.relative_to(WWW_DIR).as_posix(): path
        for path in sorted(WWW_DIR.rglob("*"))
        if path.is_file()
    }
    if not www_files:
        raise SystemExit("Android lint: apps/android/www is empty")

    for page in ("index.html", "error.html"):
        page_path = WWW_DIR / page
        if not page_path.is_file():
            raise SystemExit(f"Android lint: missing bundled page apps/android/www/{page}")
        if "viewport-fit=cover" not in page_path.read_text(encoding="utf-8"):
            raise SystemExit(
                f"Android lint: apps/android/www/{page} must include viewport-fit=cover"
            )

    styles_path = WWW_DIR / "styles.css"
    if not styles_path.is_file():
        raise SystemExit("Android lint: missing bundled stylesheet apps/android/www/styles.css")
    small_fonts = [
        float(match.group(1))
        for match in FONT_SIZE_PX_RE.finditer(styles_path.read_text(encoding="utf-8"))
        if float(match.group(1)) < MIN_FONT_SIZE_PX
    ]
    if small_fonts:
        raise SystemExit(
            f"Android lint: apps/android/www/styles.css has font sizes below {MIN_FONT_SIZE_PX}px: "
            f"{sorted(set(small_fonts))}"
        )

    # app/src/main/assets/public is gitignored and generated by `cap sync android`.
    # When present in a local workspace or build tree, enforce byte-for-byte parity
    # with apps/android/www/ so stale copies never ship silently.
    if not ASSETS_PUBLIC_DIR.is_dir():
        return

    asset_files = {
        path.relative_to(ASSETS_PUBLIC_DIR).as_posix(): path
        for path in sorted(ASSETS_PUBLIC_DIR.rglob("*"))
        if path.is_file()
    }
    missing = sorted(set(www_files) - set(asset_files))
    stale = sorted(set(asset_files) - set(www_files) - CAPACITOR_GENERATED_ASSETS)
    mismatched = sorted(
        rel
        for rel in (set(www_files) & set(asset_files))
        if www_files[rel].read_bytes() != asset_files[rel].read_bytes()
    )
    if missing or stale or mismatched:
        raise SystemExit(
            "Android lint: apps/android/android/app/src/main/assets/public drifted from "
            "apps/android/www (run `pnpm --dir apps/android run sync`; "
            f"missing: {missing or 'none'}, stale: {stale or 'none'}, "
            f"mismatched: {mismatched or 'none'})"
        )


def verify_p2p_ffi_bindings() -> None:
    if not P2P_FFI_BINDINGS_SOURCE.is_file():
        raise SystemExit(
            f"Android lint: missing generated UniFFI binding {P2P_FFI_BINDINGS_SOURCE.relative_to(ROOT)}"
        )
    if not P2P_FFI_BINDINGS_APP.is_file():
        raise SystemExit(
            f"Android lint: missing Android app UniFFI binding {P2P_FFI_BINDINGS_APP.relative_to(ROOT)}"
        )
    if P2P_FFI_BINDINGS_SOURCE.read_bytes() != P2P_FFI_BINDINGS_APP.read_bytes():
        raise SystemExit(
            "Android lint: apps/android/android/app/src/main/java/ai/neha/android/p2p/neha_p2p_ffi.kt "
            "drifted from crates/neha-p2p-ffi/android/kotlin/ai/neha/android/p2p/neha_p2p_ffi.kt"
        )


def main() -> None:
    verify_registered_tests()
    verify_bundled_assets()
    verify_p2p_ffi_bindings()

    scripts = sorted((ANDROID / "www").glob("*.js"))
    if not scripts:
        raise SystemExit("Android lint: apps/android/www/*.js is empty")
    for script in scripts:
        run("node", "--check", str(script.relative_to(ROOT)))

    for name in JSON_CONFIGS:
        config = ANDROID / name
        with config.open(encoding="utf-8") as source:
            json.load(source)

    test_files = sorted(TEST_DIR.glob("*.test.mjs"))
    if not test_files:
        raise SystemExit("Android lint: apps/android/test/*.test.mjs is empty")
    run("node", "--test", *(str(path.relative_to(ROOT)) for path in test_files))

    with tempfile.TemporaryDirectory(prefix="neha-android-lint-") as output:
        main_out = Path(output) / "main"
        test_src = Path(output) / "shim"
        test_out = Path(output) / "test"
        main_out.mkdir()
        test_src.mkdir()
        test_out.mkdir()

        sources = [str((JAVA_DIR / name).relative_to(ROOT)) for name in JAVA_SOURCES]
        run("javac", "--release", "8", "-d", str(main_out), *sources)

        shim_files = []
        for rel_path, content in JUNIT_SHIM.items():
            target = test_src / rel_path
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_text(content, encoding="utf-8")
            shim_files.append(str(target))

        test_sources = [str((JAVA_TEST_DIR / name).relative_to(ROOT)) for name in JAVA_TESTS]
        run(
            "javac",
            "--release",
            "8",
            "-cp",
            str(main_out),
            "-d",
            str(test_out),
            *shim_files,
            *test_sources,
        )

        test_classes = [f"ai.neha.android.{Path(name).stem}" for name in JAVA_TESTS]
        classpath = f"{main_out}{os.pathsep}{test_out}"
        run("java", "-cp", classpath, "org.junit.Runner", *test_classes)

    print(
        f"Android lint: checked {len(scripts)} JavaScript files, "
        f"{len(JSON_CONFIGS)} JSON files, {len(JAVA_SOURCES)} Java sources, "
        f"and {len(JAVA_TESTS)} Java test suites"
    )


if __name__ == "__main__":
    main()
