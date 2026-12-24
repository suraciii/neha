#!/usr/bin/env bash
# Build the real N-1 binary from eng/chaos-baseline.lock, then run the PostgreSQL
# Cluster rollout and chaos suite.
set -euo pipefail

caller_pwd=$PWD
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
cd "$root"
unset CARGO_TARGET_DIR

old_ref=${NEHA_TEST_OLD_REF:-}
if [[ -z ${old_ref} && -z ${NEHA_TEST_OLD_BINARY:-} ]]; then
  old_ref=$(python3 "$root/eng/chaos_baseline.py" rev)
fi
old_target=${NEHA_TEST_OLD_CACHE_DIR:-$root/target/chaos-old}
if [[ "$old_target" != /* ]]; then
  old_target=$caller_pwd/$old_target
fi
old_build=target/chaos-old-build
old_source=target/chaos-old-source
old_binary=$old_target/debug/neha

if [[ -z ${NEHA_TEST_OLD_BINARY:-} ]]; then
  if ! git cat-file -e "$old_ref^{commit}" 2>/dev/null; then
    git fetch --no-tags --depth=1 origin "$old_ref"
  fi
  schema_paths=(crates/neha/src/schema.rs crates/neha-record-sql/src/schema.rs crates/neha-space/src/schema.rs)
  current_schema=""
  for schema_path in "${schema_paths[@]}"; do
    if [[ -f "$schema_path" ]]; then
      current_schema=$(sed -n 's/^pub const SCHEMA_VERSION: i64 = \([0-9][0-9]*\);/\1/p' "$schema_path")
      [[ -n "$current_schema" ]] && break
    fi
  done
  old_schema=""
  for schema_path in "${schema_paths[@]}"; do
    if git cat-file -e "$old_ref:$schema_path" 2>/dev/null; then
      old_schema=$(git show "$old_ref:$schema_path" |
        sed -n 's/^pub const SCHEMA_VERSION: i64 = \([0-9][0-9]*\);/\1/p')
      [[ -n "$old_schema" ]] && break
    fi
  done
  if [[ -z ${current_schema:-} || -z ${old_schema:-} ]]; then
    echo "cannot read SCHEMA_VERSION for the checkout or $old_ref" >&2
    exit 1
  fi
  if ((old_schema != current_schema - 1)); then
    if [[ -n ${NEHA_TEST_OLD_REF:-} ]]; then
      echo "NEHA_TEST_OLD_REF $old_ref has schema $old_schema; expected N-1=$((current_schema - 1))" >&2
    else
      echo "the N-1 baseline $old_ref has schema $old_schema; expected N-1=$((current_schema - 1))" >&2
      echo "run 'just chaos-baseline' to refresh eng/chaos-baseline.lock" >&2
    fi
    exit 1
  fi
  if [[ ! -x "$old_binary" || ! -f "$old_target/ref" || $(<"$old_target/ref") != "$old_ref" ]]; then
    [[ "$old_build" == target/chaos-old-build && "$old_source" == target/chaos-old-source ]]
    rm -rf -- "$old_build" "$old_source"
    rm -f -- "$old_binary" "$old_target/ref"
    mkdir -p -- "$old_source" "$old_build" "$old_target/debug"
    git archive "$old_ref" | tar -x -C "$old_source"
    # Build in a throwaway target directory and keep only the finished binary in
    # $old_target (which CI places outside target/ so rust-cache cleanup does
    # not remove it before actions/cache saves it).
    CARGO_TARGET_DIR="$root/$old_build" cargo build --locked \
      --manifest-path "$old_source/Cargo.toml" -p neha-app --features postgres --bin neha
    mv -- "$root/$old_build/debug/neha" "$old_binary"
    printf '%s\n' "$old_ref" > "$old_target/ref"
    rm -rf -- "$old_build" "$old_source"
  fi
else
  old_binary=$NEHA_TEST_OLD_BINARY
fi

export NEHA_TEST_OLD_BINARY="$old_binary"
export NEHA_KEK=1111111111111111111111111111111111111111111111111111111111111111
# Run all other ignored chaos tests in parallel first (all schema_rollout tests
# use isolated PostgreSQL schemas), then run ten_process_kill_rounds solo for
# deterministic timing.
cargo test --locked -p neha-app --all-features --test chaos \
  -- --ignored --skip ten_process_kill_rounds --nocapture --test-threads=3
exec cargo test --locked -p neha-app --all-features --test chaos \
  -- ten_process_kill_rounds --ignored --nocapture --test-threads=1
