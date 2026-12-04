"""Exercise the real CLI from an account without a capturable desktop."""

from pathlib import Path
import subprocess
import sys


def main(binary):
    reason = b"screen_recording: denied" if sys.platform == "darwin" else b"unavailable"
    for command in ("probe-screen", "capture-screen"):
        result = subprocess.run(
            [binary, "computer", command], input=b"\x01", capture_output=True, timeout=10
        )
        if result.returncode == 0 or result.stdout or reason not in result.stderr:
            raise RuntimeError(f"unexpected {command} result: exit={result.returncode}, "
                               f"stdout={len(result.stdout)} bytes, stderr={result.stderr!r}")


if __name__ == "__main__":
    main(Path(sys.argv[1]).resolve())
