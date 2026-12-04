"""Exercise the real CLI from an account without a capturable desktop."""

from pathlib import Path
import subprocess
import sys
import traceback


def main(binary, log):
    reason = b"screen_recording: denied" if sys.platform == "darwin" else b"screen is locked or unavailable"
    failed = False
    for command in ("probe-screen", "capture-screen"):
        result = subprocess.run(
            [binary, "computer", command], input=b"\x01", capture_output=True, timeout=10
        )
        print(f"{command}: exit={result.returncode}, stdout={len(result.stdout)} bytes, "
              f"stderr={result.stderr!r}", file=log, flush=True)
        failed |= result.returncode == 0 or bool(result.stdout) or reason not in result.stderr
    return int(failed)


if __name__ == "__main__":
    with (Path(sys.argv[2]).open("w") if len(sys.argv) == 3 else sys.stdout) as log:
        try:
            sys.exit(main(Path(sys.argv[1]).resolve(), log))
        except Exception:
            traceback.print_exc(file=log)
            sys.exit(2)
