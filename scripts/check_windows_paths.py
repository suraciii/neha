#!/usr/bin/env python3
"""Reject tracked paths that use reserved Windows device names.

Windows reserves CON, PRN, AUX, NUL, COM1..COM9, LPT1..LPT9, and the
superscript spellings COM¹..COM³ and LPT¹..LPT³, case-insensitively and with
or without an extension (a trailing space before the extension counts too).
A tracked path such as `crates/x/src/store/aux.rs` breaks every Windows
checkout.
"""

from __future__ import annotations

import os
from pathlib import PurePosixPath
import subprocess
import sys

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


def main():
    tracked = subprocess.check_output(['git', 'ls-files', '-z']).split(b'\0')
    reserved = []
    for name in tracked:
        if not name:
            continue
        path = os.fsdecode(name)
        if reserved_component(path) is not None:
            reserved.append(path)
    if reserved:
        print(
            'Reserved Windows device names in tracked paths:',
            file=sys.stderr,
        )
        for path in reserved:
            print(f'  {path}', file=sys.stderr)
        return 1
    return 0


if __name__ == '__main__':
    sys.exit(main())
