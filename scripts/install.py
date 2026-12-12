#!/usr/bin/env python3
"""Build and install (or uninstall) the local `neha` binary and browser client."""

from __future__ import annotations

import argparse
import os
import shutil
import stat
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
PROFILES = ("release-fast", "release", "dev")
HOME_MARKERS = ("host", "spaces", "db", "home.json", "db.sqlite")


def binary_name() -> str:
    return "neha.exe" if os.name == "nt" else "neha"


def profile_dir_name(profile: str) -> str:
    return "debug" if profile == "dev" else profile


def resolve_target_dir(root: Path, env: dict[str, str] | None = None) -> Path:
    source = env if env is not None else os.environ
    configured = source.get("CARGO_TARGET_DIR")
    if configured:
        path = Path(configured).expanduser()
        return path if path.is_absolute() else (root / path)
    return root / "target"


def binary_artifact_path(root: Path, profile: str, env: dict[str, str] | None = None) -> Path:
    return resolve_target_dir(root, env) / profile_dir_name(profile) / binary_name()


def resolve_prefix(raw: str) -> Path:
    return Path(raw).expanduser().resolve()


def is_in_path(directory: Path, path_env: str | None = None) -> bool:
    raw = os.environ.get("PATH", "") if path_env is None else path_env
    target = directory.resolve()
    for entry in raw.split(os.pathsep):
        if not entry:
            continue
        try:
            if Path(entry).expanduser().resolve() == target:
                return True
        except OSError:
            continue
    return False


def paths_overlap(left: Path, right: Path) -> bool:
    a = left.resolve()
    b = right.resolve()
    return a == b or a in b.parents or b in a.parents


def run_step(command: list[str], cwd: Path, dry_run: bool) -> None:
    printable = " ".join(command)
    print(f"==> {printable}", flush=True)
    if dry_run:
        return
    resolved = shutil.which(command[0])
    if resolved is None:
        raise FileNotFoundError(f"required tool `{command[0]}` was not found on PATH")
    subprocess.run([resolved, *command[1:]], cwd=cwd, check=True)


def build_artifacts(root: Path, profile: str, dry_run: bool) -> None:
    run_step(["pnpm", "--dir", "ui", "install", "--frozen-lockfile"], root, dry_run)
    run_step(["pnpm", "--dir", "ui", "run", "build"], root, dry_run)
    run_step(
        [
            "cargo",
            "build",
            "--locked",
            "--profile",
            profile,
            "-p",
            "neha-app",
            "--bin",
            "neha",
        ],
        root,
        dry_run,
    )


def install_binary(source: Path, dest: Path) -> None:
    dest.parent.mkdir(parents=True, exist_ok=True)
    tmp = dest.parent / f".{dest.name}.tmp.{os.getpid()}"
    try:
        shutil.copy2(source, tmp)
        if os.name != "nt":
            mode = stat.S_IMODE(tmp.stat().st_mode)
            tmp.chmod(mode | 0o755)
        os.replace(tmp, dest)
    except BaseException:
        tmp.unlink(missing_ok=True)
        raise


def install_ui(source: Path, dest: Path) -> None:
    dest.parent.mkdir(parents=True, exist_ok=True)
    pid = os.getpid()
    staged = dest.parent / f".{dest.name}.new.{pid}"
    backup = dest.parent / f".{dest.name}.old.{pid}"
    if staged.exists() or staged.is_symlink():
        if staged.is_symlink():
            staged.unlink()
        else:
            shutil.rmtree(staged)
    if backup.exists() or backup.is_symlink():
        if backup.is_symlink():
            backup.unlink()
        else:
            shutil.rmtree(backup)

    shutil.copytree(source, staged)
    moved_old = False
    try:
        if dest.is_symlink() or dest.is_file():
            os.replace(dest, backup)
            moved_old = True
        elif dest.exists():
            os.replace(dest, backup)
            moved_old = True
        os.replace(staged, dest)
    except BaseException:
        if moved_old and (backup.exists() or backup.is_symlink()) and not (dest.exists() or dest.is_symlink()):
            os.replace(backup, dest)
        if staged.exists():
            shutil.rmtree(staged)
        raise
    else:
        if backup.is_symlink() or backup.is_file():
            backup.unlink()
        elif backup.exists():
            shutil.rmtree(backup)


def install_from_artifacts(
    binary_src: Path,
    ui_src: Path,
    prefix: Path,
    *,
    dry_run: bool = False,
) -> tuple[Path, Path]:
    bin_dest = prefix / "bin" / binary_name()
    share_dir = prefix / "share" / "neha"
    ui_dest = share_dir / "ui"

    if dry_run:
        print(f"Would install binary: {binary_src} -> {bin_dest}")
        print(f"Would install UI:     {ui_src} -> {ui_dest}")
        return bin_dest, ui_dest

    if any((share_dir / marker).exists() for marker in HOME_MARKERS):
        raise ValueError(
            f"{share_dir} looks like an existing NEHA_HOME deployment directory; "
            f"neha serve refuses a UI inside NEHA_HOME. Move NEHA_HOME (for example "
            f"$HOME/.local/state/neha) or pass a different --prefix."
        )

    if not binary_src.is_file():
        raise FileNotFoundError(f"built binary not found at {binary_src}")
    if not (ui_src / "index.html").is_file():
        raise FileNotFoundError(f"built browser client not found at {ui_src} (missing index.html)")

    install_binary(binary_src, bin_dest)
    install_ui(ui_src, ui_dest)
    return bin_dest, ui_dest


def uninstall_from_prefix(prefix: Path, *, dry_run: bool = False) -> list[Path]:
    bin_path = prefix / "bin" / binary_name()
    ui_path = prefix / "share" / "neha" / "ui"
    share_dir = prefix / "share" / "neha"
    removed: list[Path] = []

    if bin_path.exists() or bin_path.is_symlink():
        if not dry_run:
            bin_path.unlink()
        removed.append(bin_path)

    if ui_path.is_symlink() or ui_path.is_file():
        if not dry_run:
            ui_path.unlink()
        removed.append(ui_path)
    elif ui_path.exists():
        if not dry_run:
            shutil.rmtree(ui_path)
        removed.append(ui_path)

    if not dry_run and share_dir.is_dir():
        try:
            share_dir.rmdir()
        except OSError:
            pass

    return removed


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--root", type=Path, default=ROOT, help="Repository root")
    parser.add_argument(
        "--prefix",
        default="~/.local",
        help="Install prefix (default: ~/.local; installs bin/neha and share/neha/ui)",
    )
    parser.add_argument(
        "--profile",
        choices=PROFILES,
        default="release-fast",
        help="Cargo build profile (default: release-fast)",
    )
    parser.add_argument(
        "--no-build",
        action="store_true",
        help="Install existing built artifacts without rebuilding",
    )
    parser.add_argument(
        "--uninstall",
        action="store_true",
        help="Remove the installed binary and browser client from --prefix",
    )
    parser.add_argument(
        "--dry-run",
        action="store_true",
        help="Print planned actions without building or modifying files",
    )
    args = parser.parse_args(argv)

    root = args.root.resolve()
    prefix = resolve_prefix(args.prefix)

    if args.uninstall:
        removed = uninstall_from_prefix(prefix, dry_run=args.dry_run)
        verb = "Would remove" if args.dry_run else "Removed"
        if removed:
            for path in removed:
                print(f"{verb} {path}")
        else:
            print(f"Nothing installed under {prefix}")
        print("User data under NEHA_HOME was not touched.")
        return 0

    if not args.no_build:
        build_artifacts(root, args.profile, args.dry_run)

    binary_src = binary_artifact_path(root, args.profile)
    ui_src = root / "ui" / "dist"
    bin_dest, ui_dest = install_from_artifacts(binary_src, ui_src, prefix, dry_run=args.dry_run)

    if args.dry_run:
        return 0

    print(f"Installed binary: {bin_dest}")
    print(f"Installed UI:     {ui_dest}")
    env_home = os.environ.get("NEHA_HOME")
    if env_home and paths_overlap(Path(env_home).expanduser(), ui_dest):
        print(
            f"Warning: current NEHA_HOME ({env_home}) overlaps {ui_dest}; "
            f"set NEHA_HOME to a separate directory such as $HOME/.local/state/neha."
        )
    if is_in_path(bin_dest.parent):
        print('Start Neha from any directory with: NEHA_HOME="$HOME/.local/state/neha" neha serve')
    else:
        print(f"Add {bin_dest.parent} to PATH to run `neha` directly:")
        print(f'  export PATH="{bin_dest.parent}:$PATH"')
        print(f'Or run: NEHA_HOME="$HOME/.local/state/neha" {bin_dest} serve')
    return 0


if __name__ == "__main__":
    try:
        sys.exit(main())
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        print(f"error: {error}", file=sys.stderr)
        sys.exit(1)
