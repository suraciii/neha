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
import subprocess
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
ANDROID = ROOT / "apps" / "android"
JAVA_DIR = ANDROID / "android" / "app" / "src" / "main" / "java" / "ai" / "neha" / "android"
JAVA_TEST_DIR = ANDROID / "android" / "app" / "src" / "test" / "java" / "ai" / "neha" / "android"
JAVA_SOURCES = (
    "DataImageDownload.java",
    "DeepLink.java",
    "DownloadName.java",
    "InstallSessionRecord.java",
    "MediaPermissionPolicy.java",
    "OidcHandoff.java",
    "PushPayload.java",
    "SpaceAddress.java",
    "SpaceBootstrap.java",
    "SpaceCatalog.java",
    "SpaceList.java",
    "UpdateDialogSpec.java",
    "UpdateFailure.java",
    "UpdateManifest.java",
    "UpdatePolicy.java",
    "UpdateState.java",
    "UpdateCheckCallbacks.java",
    "UpdateDialogLifecycle.java",
    "WebPushCrypto.java",
)
JAVA_TESTS = (
    "DataImageDownloadTest.java",
    "DeepLinkTest.java",
    "DownloadNameTest.java",
    "InstallSessionRecordTest.java",
    "MediaPermissionPolicyTest.java",
    "OidcHandoffTest.java",
    "PushPayloadTest.java",
    "SpaceAddressTest.java",
    "SpaceBootstrapTest.java",
    "SpaceCatalogTest.java",
    "SpaceListTest.java",
    "UpdateCheckCallbacksTest.java",
    "UpdateDialogLifecycleTest.java",
    "UpdateDialogSpecTest.java",
    "UpdateManifestTest.java",
    "UpdatePolicyTest.java",
    "WebPushCryptoTest.java",
)
JSON_CONFIGS = ("capacitor.config.json", "package.json")
CHOOSER_TEST = ANDROID / "test" / "chooser.test.mjs"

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


def main() -> None:
    verify_registered_tests()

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
