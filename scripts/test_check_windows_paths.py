#!/usr/bin/env python3
"""Self-check for scripts/check_windows_paths.py.

Reserved Windows device names break checkout case-insensitively and in any
path component, so the classifier must reject every spelling and leave
ordinary names alone.

Run with: python3 scripts/test_check_windows_paths.py
"""

from __future__ import annotations

import sys

from check_windows_paths import case_collisions, reserved_component


def test_reserved_device_names() -> None:
    paths = (
        'crates/x/src/store/aux.rs',
        'AUX',
        'nul.sqlite',
        'com1',
        'LPT9',
        'dir/aux/file.rs',
        'aux.foo.bar',
        'aux .rs',
        'COM¹.rs',
        'lpt³',
        'NUL.tar.gz',
    )
    for path in paths:
        assert reserved_component(path) is not None, path


def test_case_insensitive_module_collisions() -> None:
    assert case_collisions(['ui/a/PageCard.tsx', 'ui/a/pageCard.ts'])
    assert case_collisions(['ui/a/Foo.ts', 'ui/a/foo.ts'])
    assert case_collisions(['ui/a/foo.ts', 'ui/a/foo.tsx'])


def test_case_insensitive_style_pairs_are_ordinary() -> None:
    assert case_collisions(['ui/a/Button.css', 'ui/a/Button.tsx']) == []
    assert case_collisions(['ui/a/Foo.tsx', 'ui/b/foo.ts']) == []


def test_ordinary_names() -> None:
    paths = (
        'foo/auxiliary.rs',
        'foo/console.rs',
        'foo/aux-bar.rs',
        'com0.rs',
        'com10.rs',
        'path/to/file.rs',
    )
    for path in paths:
        assert reserved_component(path) is None, path


def main() -> int:
    tests = (
        test_reserved_device_names,
        test_case_insensitive_module_collisions,
        test_case_insensitive_style_pairs_are_ordinary,
        test_ordinary_names,
    )
    for test in tests:
        test()
    print(f'ok: {len(tests)} cases')
    return 0


if __name__ == '__main__':
    sys.exit(main())
