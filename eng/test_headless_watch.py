"""Exercise the real CLI from an account without a capturable desktop."""

from pathlib import Path
import subprocess
import sys
import traceback


def main(binary, log, sandbox=False):
    prefix = []
    reasons = [b"screen is locked or unavailable"]
    if sys.platform == "darwin":
        reasons.append(b"screen_recording: denied")
    if sandbox:
        prefix = ["/usr/bin/sandbox-exec", "-p", "(version 1)(allow default)(deny mach-lookup)"]
        reasons = [b"screen_recording: denied"]
    failed = False
    for command in ("probe-screen", "capture-screen"):
        result = subprocess.run(
            [*prefix, binary, "computer", command], input=b"\x01", capture_output=True, timeout=10
        )
        print(f"{command}: exit={result.returncode}, stdout={len(result.stdout)} bytes, "
              f"stderr={result.stderr!r}", file=log, flush=True)
        failed |= result.returncode == 0 or bool(result.stdout) or not any(r in result.stderr for r in reasons)
    return int(failed)


if __name__ == "__main__":
    sandbox = "--sandbox" in sys.argv[2:]
    with (Path(sys.argv[2]).open("w") if len(sys.argv) == 3 and not sandbox else sys.stdout) as log:
        try:
            sys.exit(main(Path(sys.argv[1]).resolve(), log, sandbox))
        except Exception:
            traceback.print_exc(file=log)
            sys.exit(2)
