#!/usr/bin/env python3
"""Reject tracked paths that a case-insensitive Windows resolver can confuse.

Windows reserves CON, PRN, AUX, NUL, COM1..COM9, LPT1..LPT9, and the
superscript spellings COM¹..COM³ and LPT¹..LPT³, case-insensitively and with
or without an extension (a trailing space before the extension counts too).

A Windows checkout can keep `PageCard.tsx` and `pageCard.ts` because their
extensions differ, but Vite resolves an extensionless import case-insensitively
and tries `.ts` before `.tsx`: `./PageCard` can load the helper `pageCard.ts`
instead of the component. Two paths that differ only by case are also
ambiguous.
"""

from __future__ import annotations

import os
from pathlib import PurePosixPath
import subprocess
import sys

MODULE_SUFFIXES = frozenset({
    '.ts', '.tsx', '.mts', '.cts', '.js', '.jsx', '.mjs', '.cjs',
})

DEVICE_NAMES = frozenset(
    ['con', 'prn', 'aux', 'nul']
    + [f'com{number}' for number in range(1, 10)]
    + [f'lpt{number}' for number in range(1, 10)]
    + ['com¹', 'com²', 'com³', 'lpt¹', 'lpt²', 'lpt³']
)


def reserved_component(path: str) -> str | None:
    """Return the first component whose stem is a Windows device name."""
    for part in PurePosixPath(path).parts:
        if part.split('.', 1)[0].rstrip(' ').casefold() in DEVICE_NAMES:
            return part
    return None


def case_collisions(paths: list[str]) -> list[tuple[str, ...]]:
    """Return groups of module paths a case-insensitive resolver confuses."""
    by_full_path: dict[str, list[str]] = {}
    by_module_stem: dict[tuple[str, str], list[tuple[str, str]]] = {}
    for path in paths:
        pure = PurePosixPath(path)
        by_full_path.setdefault(pure.as_posix().casefold(), []).append(path)
        suffix = pure.suffix.casefold()
        if suffix in MODULE_SUFFIXES:
            key = (pure.parent.as_posix().casefold(), pure.stem.casefold())
            by_module_stem.setdefault(key, []).append((path, suffix))

    collisions: list[tuple[str, ...]] = []
    seen: set[tuple[str, ...]] = set()
    for group in by_full_path.values():
        if len(group) < 2:
            continue
        item = tuple(sorted(group))
        if item not in seen:
            seen.add(item)
            collisions.append(item)
    for group in by_module_stem.values():
        suffixes = {suffix for _, suffix in group}
        if len(suffixes) < 2:
            continue
        item = tuple(sorted({path for path, _ in group}))
        if len(item) > 1 and item not in seen:
            seen.add(item)
            collisions.append(item)
    return collisions


def main() -> int:
    tracked = subprocess.check_output(['git', 'ls-files', '-z']).split(b'\0')
    paths = [os.fsdecode(name) for name in tracked if name]
    reserved = [path for path in paths if reserved_component(path) is not None]
    ambiguous = case_collisions(paths)
    if reserved:
        print(
            'Reserved Windows device names in tracked paths:',
            file=sys.stderr,
        )
        for path in reserved:
            print(f'  {path}', file=sys.stderr)
    if ambiguous:
        print(
            'Case-insensitive module resolution collisions in tracked paths:',
            file=sys.stderr,
        )
        for group in ambiguous:
            print(f'  {group!r}', file=sys.stderr)
    return 1 if reserved or ambiguous else 0


if __name__ == '__main__':
    sys.exit(main())
