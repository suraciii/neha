#!/usr/bin/env bash
set -euo pipefail

root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
repo=$(cd "$root/../.." && pwd)

if [[ $# -lt 2 || $# -gt 3 ]]; then
  echo "usage: $0 <commit> <image-tag> [harness-patch-output]" >&2
  exit 2
fi
commit=$1
image_tag=$2
patch_output=${3:-}

git -C "$repo" cat-file -e "$commit^{commit}"
tmp=$(mktemp -d "${TMPDIR:-/tmp}/neha-product-space.XXXXXX")
trap 'rm -rf -- "$tmp"' EXIT
git -C "$repo" archive --format=tar "$commit" | tar -x -C "$tmp"

python3 - "$tmp/crates/neha-space/src/net.rs" <<'PY'
from pathlib import Path
import sys

path = Path(sys.argv[1])
text = path.read_text(encoding="utf-8")
path.with_suffix(path.suffix + ".orig").write_text(text, encoding="utf-8")
needle = "fn permitted_address(name: &str, address: IpAddr, allow_loopback: bool) -> bool {\n"
replacement = needle + "    if name.starts_with(\"neha-smoke-model-\")\n        && name.ends_with(\".neha-system.svc.cluster.local\")\n    {\n        return true;\n    }\n"
if text.count(needle) != 1:
    raise SystemExit("smoke harness patch anchor is not unique")
path.write_text(text.replace(needle, replacement), encoding="utf-8")
PY

if [[ -n "$patch_output" ]]; then
  mkdir -p "$(dirname "$patch_output")"
  set +e
  diff -u --label a/crates/neha-space/src/net.rs --label b/crates/neha-space/src/net.rs \
    "$tmp/crates/neha-space/src/net.rs.orig" "$tmp/crates/neha-space/src/net.rs" > "$patch_output"
  set -e
fi

docker build -f "$tmp/deploy/space.Dockerfile" -t "$image_tag" "$tmp"
printf 'base_commit=%s\nimage=%s\n' "$commit" "$image_tag"
if [[ -n "$patch_output" ]]; then
  sha256sum "$patch_output"
fi
