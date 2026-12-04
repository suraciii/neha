#!/usr/bin/env bash

record_created() {
  printf '%s|%s|%s\n' "$1" "$2" "$3" >> "$CREATED_MANIFEST"
}

manifest_has() {
  grep -Fxq "$1|$2|$3" "$CREATED_MANIFEST"
}

forget_created() {
  local entry="$1|$2|$3"
  local tmp="$CREATED_MANIFEST.tmp"
  grep -Fxv "$entry" "$CREATED_MANIFEST" > "$tmp" || true
  mv "$tmp" "$CREATED_MANIFEST"
}

delete_created() {
  local kind=$1
  local namespace=$2
  local name=$3
  if ! manifest_has "$kind" "$namespace" "$name"; then
    return 0
  fi
  if k -n "$namespace" delete "$kind" "$name" --ignore-not-found --wait=true --timeout=120s \
    >/dev/null 2>&1; then
    forget_created "$kind" "$namespace" "$name"
  else
    return 1
  fi
}

cleanup_created() {
  local entries=()
  local index kind namespace name
  local failed=0
  mapfile -t entries < "$CREATED_MANIFEST"
  for ((index=${#entries[@]} - 1; index >= 0; index -= 1)); do
    IFS='|' read -r kind namespace name <<< "${entries[$index]}"
    delete_created "$kind" "$namespace" "$name" || failed=1
  done
  return "$failed"
}

cleanup_cli() {
  local failed=0
  delete_created pod ingress-nginx "$cli_pod" || failed=1
  delete_created service neha-system "$cli_service" || failed=1
  return "$failed"
}
