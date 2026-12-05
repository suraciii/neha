#!/usr/bin/env bash
# Build the real N-1 binary, then run the PostgreSQL Cluster rollout and chaos suite.
set -euo pipefail

root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
cd "$root"
unset CARGO_TARGET_DIR

old_ref=${NEHA_TEST_OLD_REF:-648cab6cb0d9b6d13db8e55a4d5e4b8df042fc9c}
old_target=target/chaos-old
old_source=target/chaos-old-source
old_binary=$root/$old_target/debug/neha

if [[ -z ${NEHA_TEST_OLD_BINARY:-} ]]; then
  if [[ ! -x "$old_binary" || ! -f "$old_target/ref" || $(<"$old_target/ref") != "$old_ref" ]]; then
    [[ "$old_target" == target/chaos-old && "$old_source" == target/chaos-old-source ]]
    rm -rf -- "$old_target" "$old_source"
    mkdir -p "$old_source" "$old_target"
    git archive "$old_ref" | tar -x -C "$old_source"
    CARGO_TARGET_DIR="$root/$old_target" cargo build --locked \
      --manifest-path "$old_source/Cargo.toml" -p neha-app --features postgres --bin neha
    printf '%s\n' "$old_ref" > "$old_target/ref"
    rm -rf -- "$old_source"
  fi
else
  old_binary=$NEHA_TEST_OLD_BINARY
fi

export NEHA_TEST_OLD_BINARY="$old_binary"
exec env NEHA_KEK=1111111111111111111111111111111111111111111111111111111111111111 \
  RUST_TEST_THREADS=1 cargo test --locked -p neha-app --all-features --test chaos \
  -- --ignored --nocapture
