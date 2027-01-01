#!/usr/bin/env python3
"""Self-check for scripts/doctest_scan.py.

The scanner decides whether `just test` pays for a workspace rustdoc pass, so
it must reject prose that mentions a fence inline while staying fail-closed on
real fenced, indented, block, and attribute doc tests.

Run with: PYTHONDONTWRITEBYTECODE=1 python3 scripts/test_doctest_scan.py
"""

from __future__ import annotations

from pathlib import Path
import subprocess
import sys
import tempfile

from doctest_scan import NO_DOCTEST_EXIT, SKIP, has_doctest, scan

SCRIPT = Path(__file__).resolve().with_name("doctest_scan.py")


def test_inline_four_backtick_mentions_are_not_fences() -> None:
    # Only the first case starts with backticks after `///`, which is the
    # shape that triggered the original false positive; the others are real
    # doc prose where a fence never starts the line.
    for text in (
        "/// A reply may carry one layer of a\n"
        "/// ```` ```json ```` code fence, and multiline JSON.\n",
        "/// Removes at most one outer ```` ```json ```` fence.\n",
        "/// Models routinely wrap a JSON array in ```` ```json ... ``` ```` even when.\n",
    ):
        assert not has_doctest(text), text


def test_doc_prose_with_inline_backticks_is_ignored() -> None:
    assert not has_doctest('/// The literal "```" is not a fence.\n')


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


def test_multi_attribute_fences_follow_commonmark() -> None:
    # Unclosed multi-attribute fences still execute in rustdoc: fail closed.
    for text in (
        "/// ```rust,no_run\n/// broken_syntax(\n",
        "/// ```rust no_run\n/// let x = 1;\n",
        "/// ```rust,should_panic\n/// panic!(\"boom\");\n",
        "/// ```should_panic(expected = \"boom\")\n/// panic!(\"boom\");\n",
        "/// ```rust,compile_fail\n/// let x: usize = \"nope\";\n",
        "/// ```compile_fail,E0308\n/// let x: usize = \"nope\";\n",
        "/// ```rust,edition2021,no_run\n/// let x = 1;\n",
        "/// ```{.rust}\n/// let x = 1;\n",
        "/// ~~~rust,no_run\n/// let x = 1;\n",
    ):
        assert has_doctest(text), text

    # Ignored fences are skipped even with extra attributes or whitespace.
    for text in (
        "/// ```rust,ignore\n/// broken(\n/// ```\n",
        "/// ```rust ignore\n/// broken(\n/// ```\n",
        "/// ~~~rust,ignore\n/// broken(\n/// ~~~\n",
        "/// ```text,ignore\n/// not rust\n/// ```\n",
    ):
        assert not has_doctest(text), text

    # Closed runnable fences keep the scanner on state; `rust,text` and
    # `text (example)` stay fail-closed (rustdoc executes `rust,text`).
    for text in (
        "/// ```rust,no_run\n/// let x = 1;\n/// ```\n",
        "/// ```rust,text\n/// let x = 1;\n/// ```\n",
        "/// ```text (example)\n/// not rust\n/// ```\n",
        "/// ````text,foo\n/// ```rust\n/// let x = 1;\n/// ```\n/// ````\n",
    ):
        assert has_doctest(text), text


def test_indented_lines_and_fence_state_boundaries() -> None:
    # CommonMark: 4+ spaces of code indent win over a leading backtick run.
    for text in (
        "/// Intro.\n///\n///     ```` ```json ```` \n",
        "/// Intro.\n///\n///     ```foo``` \n",
    ):
        assert has_doctest(text), text

    # Indented lines inside a skipped fence stay part of that fence.
    assert not has_doctest("/// ```text\n///     indented\n/// ```\n")

    # A non-doc blank line breaks the fence; the indented line still counts.
    assert has_doctest("/// ```text\n/// skipped\n\n///     let x = 1;\n")

    # A closing fence with trailing text does not close the fence.
    assert not has_doctest(
        "/// ```text\n/// skipped\n/// ``` trailing\n///     let x = 1;\n/// ```\n"
    )


def test_tokens_inside_string_literals_are_ignored() -> None:
    assert not has_doctest('fn f() { let s = "```rust\\nlet x = 1;\\n```"; }\n')
    assert not has_doctest('fn f() { let s = r#"```rust"#; }\n')


def test_fail_closed_on_non_fenced_doc_forms() -> None:
    for text in (
        "///     let x = 1;\n",
        "//!\tlet x = 1;\n",
        "/** Example.\n *\n * ```rust\n * let x = 1;\n * ```\n */\n",
        "/*! Inner doc example. */\n",
        '#[doc = "```rust\\nlet x = 1;\\n```"]\nfn f() {}\n',
        '#[doc = "    let x = 1;"]\nfn f() {}\n',
        '#[doc = include_str!("README.md")]\n',
        '#[cfg_attr(doc, doc = "```rust\\nlet x = 1;\\n```")]\n',
    ):
        assert has_doctest(text), text


def test_non_doc_comments_and_plain_doc_attrs_are_ignored() -> None:
    for text in (
        "/*** not a doc comment */\n",
        "/**/\n",
        "//// ```rust\n",
        '#[doc = "plain"]\nfn f() {}\n',
    ):
        assert not has_doctest(text), text


def test_crlf_doc_comments() -> None:
    assert has_doctest("/// ```rust\r\n/// let x = 1;\r\n/// ```\r\n")
    assert not has_doctest("/// ```text\r\n/// skipped\r\n/// ```\r\n")
    assert not has_doctest("/// ```` ```json ```` code fence, and multiline JSON.\r\n")


def test_scan_and_cli_exit_codes() -> None:
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        src = root / "crates" / "demo" / "src"
        src.mkdir(parents=True)
        lib = src / "lib.rs"
        lib.write_text("/// ```text\n/// skip\n/// ```\n", encoding="utf-8")

        # A clean scan with no runnable doc test uses the dedicated skip code.
        run = subprocess.run(
            [sys.executable, str(SCRIPT)],
            cwd=root,
            capture_output=True,
            text=True,
            check=False,
        )
        assert run.returncode == NO_DOCTEST_EXIT, (run.returncode, run.stderr)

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
        assert run.returncode == NO_DOCTEST_EXIT, (run.returncode, run.stderr)

        # A nested module in a library crate is discovered by the recursive scan.
        sub = src / "sub" / "mod.rs"
        sub.parent.mkdir()
        sub.write_text("/// ```rust\n/// let x = 1;\n/// ```\n", encoding="utf-8")
        assert scan(root) == sub
        run = subprocess.run(
            [sys.executable, str(SCRIPT), "--root", str(root)],
            capture_output=True,
            text=True,
            check=False,
        )
        assert run.returncode == 0, (run.returncode, run.stderr)

        # A runnable fence in lib.rs enables the doc pass from cwd too.
        sub.write_text("/// ```text\n/// skip\n/// ```\n", encoding="utf-8")
        lib.write_text("/// ```rust\n/// let x = 1;\n/// ```\n", encoding="utf-8")
        assert scan(root) == lib
        run = subprocess.run(
            [sys.executable, str(SCRIPT)],
            cwd=root,
            capture_output=True,
            text=True,
            check=False,
        )
        assert run.returncode == 0, (run.returncode, run.stderr)

        # Scanner errors stay distinct from the no-doc-test skip code.
        run = subprocess.run(
            [sys.executable, str(SCRIPT), "--root", str(root / "missing")],
            capture_output=True,
            text=True,
            check=False,
        )
        assert run.returncode not in (0, NO_DOCTEST_EXIT), run.returncode


def main() -> int:
    tests = (
        test_inline_four_backtick_mentions_are_not_fences,
        test_doc_prose_with_inline_backticks_is_ignored,
        test_real_fences_trigger_the_doc_pass,
        test_non_rust_info_languages_are_skipped,
        test_multi_attribute_fences_follow_commonmark,
        test_indented_lines_and_fence_state_boundaries,
        test_tokens_inside_string_literals_are_ignored,
        test_fail_closed_on_non_fenced_doc_forms,
        test_non_doc_comments_and_plain_doc_attrs_are_ignored,
        test_crlf_doc_comments,
        test_scan_and_cli_exit_codes,
    )
    for test in tests:
        test()
    print(f"doctest_scan self-check passed: {len(tests)} cases")
    return 0


if __name__ == "__main__":
    sys.exit(main())
