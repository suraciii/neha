#!/bin/sh
# Install the pinned native agent-desktop release without leaving partial output.
set -eu

version=1.4.0
release_url=https://github.com/vercel-labs/agent-desktop/releases/download/v$version

die() {
  printf 'agent-desktop installer: %s\n' "$*" >&2
  exit 1
}

if [ "$#" -ne 1 ]; then
  printf 'usage: %s TARGET_DIR\n' "$0" >&2
  exit 2
fi

target=$1
[ -n "$target" ] || die "TARGET_DIR must not be empty"

host_os=$(uname -s) || die "could not determine the operating system"
case $host_os in
  Darwin) platform=apple-darwin ;;
  Linux) platform=unknown-linux-gnu ;;
  MINGW*|MSYS*|CYGWIN*) platform=pc-windows-msvc ;;
  *) die "unsupported operating system: $host_os" ;;
esac

host_arch=$(uname -m) || die "could not determine the architecture"
case $host_arch in
  x86_64|amd64) arch=x86_64 ;;
  arm64|aarch64) arch=aarch64 ;;
  *) die "unsupported architecture: $host_arch" ;;
esac

executable=agent-desktop
helper=
case $platform in
  apple-darwin) helper=agent-desktop-macos-helper ;;
  unknown-linux-gnu) helper=agent-desktop-linux-clipboard-owner ;;
  pc-windows-msvc) executable=agent-desktop.exe ;;
esac

triple=$arch-$platform
archive=agent-desktop-v$version-$triple.tar.gz
script_dir=$(CDPATH= cd -P "$(dirname "$0")" && pwd) || die "could not locate the installer directory"
manifest=$script_dir/checksums-v$version.txt
[ -r "$manifest" ] || die "missing checksum manifest: $manifest"

expected=$(awk -v name="$archive" '
  $2 == name { count += 1; hash = $1 }
  END { if (count == 1) print hash; else exit 1 }
' "$manifest") || die "expected exactly one checksum for $archive"
[ "${#expected}" -eq 64 ] || die "invalid checksum for $archive in $manifest"
case $expected in
  *[!0-9a-f]*) die "invalid checksum for $archive in $manifest" ;;
esac

for tool in curl tar mktemp awk; do
  command -v "$tool" >/dev/null 2>&1 || die "required tool not found: $tool"
done

if command -v sha256sum >/dev/null 2>&1; then
  checksum_tool=sha256sum
elif command -v shasum >/dev/null 2>&1; then
  checksum_tool=shasum
else
  die "required tool not found: sha256sum or shasum"
fi

checksum() {
  if [ "$checksum_tool" = sha256sum ]; then
    checksum_result=$(sha256sum "$1") || return 1
  else
    checksum_result=$(shasum -a 256 "$1") || return 1
  fi
  printf '%s\n' "${checksum_result%% *}"
}

download_tmp=
stage=
backup=

cleanup() {
  status=$?
  trap - 0 HUP INT TERM

  if [ -n "$stage" ]; then
    rm -rf "$stage" || true
  fi

  if [ -n "$backup" ] && [ -e "$backup" ]; then
    if [ ! -e "$target" ] && [ ! -L "$target" ]; then
      if ! mv "$backup" "$target"; then
        printf 'agent-desktop installer: previous installation remains at %s\n' "$backup" >&2
      fi
    else
      rm -rf "$backup" || true
    fi
  fi

  if [ -n "$download_tmp" ]; then
    rm -rf "$download_tmp" || true
  fi

  exit "$status"
}

trap cleanup 0
trap 'exit 1' HUP INT TERM

download_tmp=$(mktemp -d "${TMPDIR:-/tmp}/agent-desktop-$version.XXXXXX") || die "could not create a temporary directory"
archive_path=$download_tmp/$archive

curl --fail --location --silent --show-error \
  --proto '=https' --proto-redir '=https' \
  --retry 3 --connect-timeout 20 --max-time 300 \
  --output "$archive_path" "$release_url/$archive" || die "download failed: $archive"

actual=$(checksum "$archive_path") || die "could not checksum $archive"
[ "$actual" = "$expected" ] || die "checksum mismatch for $archive"

unpack=$download_tmp/unpack
mkdir "$unpack"
tar -xzf "$archive_path" -C "$unpack" || die "could not extract $archive"

[ -f "$unpack/$executable" ] && [ ! -L "$unpack/$executable" ] || die "archive is missing $executable"
if [ -n "$helper" ]; then
  [ -f "$unpack/$helper" ] && [ ! -L "$unpack/$helper" ] || die "archive is missing $helper"
fi

target_parent=$(dirname "$target")
mkdir -p "$target_parent"
target_parent=$(CDPATH= cd -P "$target_parent" && pwd) || die "could not resolve the target directory"
target_name=$(basename "$target")
case $target_name in
  ''|.|..|/) die "unsafe target directory: $target" ;;
esac
target=$target_parent/$target_name

stage=$(mktemp -d "$target_parent/.agent-desktop-$version.XXXXXX") || die "could not create an installation staging directory"
cp "$unpack/$executable" "$stage/$executable"
if [ -n "$helper" ]; then
  cp "$unpack/$helper" "$stage/$helper"
fi

: > "$stage/SHA256SUMS"
record_checksum() {
  installed_hash=$(checksum "$stage/$1") || die "could not checksum installed file: $1"
  printf '%s  %s\n' "$installed_hash" "$1" >> "$stage/SHA256SUMS"
}

record_checksum "$executable"
if [ -n "$helper" ]; then
  record_checksum "$helper"
fi

chmod 700 "$stage" "$stage/$executable" "$stage/SHA256SUMS"
if [ -n "$helper" ]; then
  chmod 700 "$stage/$helper"
fi

if [ -e "$target" ] || [ -L "$target" ]; then
  backup=$(mktemp -d "$target_parent/.agent-desktop-$version.old.XXXXXX") || die "could not prepare an installation backup"
  rmdir "$backup"
  mv "$target" "$backup" || die "could not back up the existing installation"
fi

mv "$stage" "$target" || die "could not install into $target"
stage=

if [ -n "$backup" ]; then
  rm -rf "$backup"
  backup=
fi

printf 'installed agent-desktop %s (%s) at %s\n' "$version" "$triple" "$target"
