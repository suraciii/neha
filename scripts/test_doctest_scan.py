#!/usr/bin/env python3
"""Self-check for scripts/doctest_scan.py.

The scanner decides whether `just test` pays for a workspace rustdoc pass, so
it must reject prose that mentions a fence inline while staying fail-closed on
real fenced, indented, block, and attribute doc tests.

Run with: python3 scripts/test_doctest_scan.py
"""

from __future__ import annotations

from pathlib import Path
import subprocess
import sys
import tempfile

from doctest_scan import SKIP, has_doctest, scan

SCRIPT = Path(__file__).resolve().with_name("doctest_scan.py")


def test_inline_four_backtick_mentions_are_not_fences() -> None:
    for text in (
        "/// A reply may carry one layer of a\n"
        "/// ```` ```json ```` code fence, and multiline JSON.\n",
        "/// Removes at most one outer ```` ```json ```` fence.\n",
        "/// Models routinely wrap a JSON array in ```` ```json ... ``` ```` even when.\n",
    ):
        assert not has_doctest(text), text


def test_real_fences_trigger_the_doc_pass() -> None:
    for text in (
        "/// ```rust\n/// let x = 1;\n/// ```\n",
        "/// ````rust\n/// ```\n/// let x = 1;\n/// ```\n/// ````\n",
        "//! ```rust\n//! let x = 1;\n//! ```\n",
        "/// ```\n/// let x = 1;\n/// ```\n",
        "/// ~~~rust\n/// let x = 1;\n/// ~~~\n",
        "/// ```text\n/// skipped\n/// ```\n/// ```rust\n/// let x = 1;\n/// ```\n",
    ):
        assert has_doctest(text), text


def test_non_rust_info_languages_are_skipped() -> None:
    for language in sorted(SKIP):
        text = f"/// ```{language}\n/// example\n/// ```\n"
        assert not has_doctest(text), language
    nested = "/// ````text\n/// ```rust\n/// let x = 1;\n/// ```\n/// ````\n"
    assert not has_doctest(nested)


def test_tokens_inside_string_literals_are_ignored() -> None:
    assert not has_doctest('fn f() { let s = "```rust\\nlet x = 1;\\n```"; }\n')
    assert not has_doctest('fn f() { let s = r#"```rust"#; }\n')
    assert not has_doctest('/// The literal "```" is not a fence.\n')


def test_fail_closed_on_non_fenced_doc_forms() -> None:
    for text in (
        "///     let x = 1;\n",
        "//!\tlet x = 1;\n",
        "/** Example.\n *\n * ```rust\n * let x = 1;\n * ```\n */\n",
        "/**\nlet x = 1;\n*/\n",
        "/** A doc block with an example. */\n",
        '#[doc = "```rust\\nlet x = 1;\\n```"]\nfn f() {}\n',
        '#[doc = "    let x = 1;"]\nfn f() {}\n',
    ):
        assert has_doctest(text), text


def test_scan_and_cli_exit_codes() -> None:
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        src = root / "crates" / "demo" / "src"
        src.mkdir(parents=True)
        lib = src / "lib.rs"
        lib.write_text("/// ```text\n/// skip\n/// ```\n", encoding="utf-8")

        # A non-runnable fence leaves the doc pass off, even from cwd.
        run = subprocess.run(
            [sys.executable, str(SCRIPT)],
            cwd=root,
            capture_output=True,
            text=True,
            check=False,
        )
        assert run.returncode == 1, run.stderr

        # Binary-only sources never trigger the library doc pass.
        (src / "main.rs").write_text(
            "/// ```rust\n/// fn main() {}\n/// ```\n", encoding="utf-8"
        )
        (src / "bin").mkdir()
        (src / "bin" / "tool.rs").write_text(
            "/// ```rust\n/// fn main() {}\n/// ```\n", encoding="utf-8"
        )
        no_lib = root / "crates" / "tool" / "src"
        no_lib.mkdir(parents=True)
        (no_lib / "other.rs").write_text(
            "/// ```rust\n/// let x = 1;\n/// ```\n", encoding="utf-8"
        )
        assert scan(root) is None
        run = subprocess.run(
            [sys.executable, str(SCRIPT), "--root", str(root)],
            capture_output=True,
            text=True,
            check=False,
        )
        assert run.returncode == 1, run.stderr

        # A runnable fence in a library crate enables the doc pass.
        lib.write_text("/// ```rust\n/// let x = 1;\n/// ```\n", encoding="utf-8")
        assert scan(root) == lib
        run = subprocess.run(
            [sys.executable, str(SCRIPT)],
            cwd=root,
            capture_output=True,
            text=True,
            check=False,
        )
        assert run.returncode == 0, run.stderr


def main() -> int:
    tests = (
        test_inline_four_backtick_mentions_are_not_fences,
        test_real_fences_trigger_the_doc_pass,
        test_non_rust_info_languages_are_skipped,
        test_tokens_inside_string_literals_are_ignored,
        test_fail_closed_on_non_fenced_doc_forms,
        test_scan_and_cli_exit_codes,
    )
    for test in tests:
        test()
    print(f"doctest_scan self-check passed: {len(tests)} cases")
    return 0


if __name__ == "__main__":
    sys.exit(main())
