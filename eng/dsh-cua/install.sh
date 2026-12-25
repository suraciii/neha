#!/bin/sh
# Install the pinned DSH Computer Use helper for the Local Computer on macOS.
set -eu

version=0.4.0-alpha.1
archive=dsh-cua-macos-$version.tgz
default_url=https://registry.npmjs.org/@deepseek-ai/dsh-cua-macos/-/$archive

die() {
  printf 'dsh-cua installer: %s\n' "$*" >&2
  exit 1
}

if [ "$#" -gt 1 ]; then
  printf 'usage: %s [TARGET_DIR]\n' "$0" >&2
  exit 2
fi

host_os=$(uname -s) || die "could not determine the operating system"
case $host_os in
  Darwin) ;;
  *) die "unsupported operating system: $host_os (only macOS is supported)" ;;
esac

host_arch=$(uname -m) || die "could not determine the architecture"
case $host_arch in
  arm64|aarch64) arch=arm64 ;;
  x86_64|amd64) arch=x64 ;;
  *) die "unsupported architecture: $host_arch" ;;
esac

if [ "$#" -eq 1 ]; then
  target=$1
else
  [ -n "${NEHA_COMPUTER_HOME:-}" ] || die "set NEHA_COMPUTER_HOME or pass TARGET_DIR"
  target=$NEHA_COMPUTER_HOME/dsh-cua/$version
fi
[ -n "$target" ] || die "TARGET_DIR must not be empty"

url=${NEHA_DSH_CUA_MIRROR:-$default_url}
case $url in
  https://?*) ;;
  *) die "NEHA_DSH_CUA_MIRROR must be an https:// URL" ;;
esac

script_dir=$(CDPATH= cd -P "$(dirname "$0")" && pwd) || die "could not locate the installer directory"
manifest=$script_dir/checksums-v$version.txt
[ -r "$manifest" ] || die "missing checksum manifest: $manifest"

expected=$(awk -v name="$archive" '
  NF == 2 && $2 == name { count += 1; hash = $1 }
  END { if (count == 1) print hash; else exit 1 }
' "$manifest") || die "expected exactly one checksum for $archive"
[ "${#expected}" -eq 64 ] || die "invalid checksum for $archive in $manifest"
case $expected in
  *[!0-9a-f]*) die "invalid checksum for $archive in $manifest" ;;
esac

for tool in curl tar mktemp awk find sort sed cp chmod mv rm mkdir dirname basename; do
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
        printf 'dsh-cua installer: previous installation remains at %s\n' "$backup" >&2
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

download_tmp=$(mktemp -d "${TMPDIR:-/tmp}/dsh-cua-$version.XXXXXX") || die "could not create a temporary directory"
archive_path=$download_tmp/$archive

curl --fail --location --silent --show-error \
  --proto '=https' --proto-redir '=https' \
  --retry 3 --connect-timeout 20 --max-time 300 \
  --output "$archive_path" "$url" || die "download failed: $archive"

actual=$(checksum "$archive_path") || die "could not checksum $archive"
[ "$actual" = "$expected" ] || die "checksum mismatch for $archive"

members=$download_tmp/members
tar -tzf "$archive_path" > "$members" || die "could not list $archive"
[ -s "$members" ] || die "empty archive: $archive"
awk '
  {
    name = $0
    sub(/\/$/, "", name)
    if (name == "" || substr(name, 1, 1) == "/" || index(name, "\\") != 0 ||
        name ~ /(^|\/)\.\.?(\/|$)/) bad = 1
  }
  END { exit bad ? 1 : 0 }
' "$members" || die "archive contains an unsafe member: $archive"

unpack=$download_tmp/unpack
mkdir "$unpack"
tar -xzf "$archive_path" -C "$unpack" || die "could not extract $archive"

native_bin=$unpack/package/native/bin/darwin-$arch
current=$native_bin/current.json
[ -f "$current" ] && [ ! -L "$current" ] || die "archive is missing native/bin/darwin-$arch/current.json"
bundle=$(sed -n 's/.*"bundle"[[:space:]]*:[[:space:]]*"\([0-9a-f]*\)".*/\1/p' "$current")
[ "${#bundle}" -eq 64 ] || die "invalid bundle manifest: $current"
case $bundle in
  *[!0-9a-f]*) die "invalid bundle manifest: $current" ;;
esac

app_src="$native_bin/$bundle/DSH Computer Use.app"
[ -d "$app_src" ] && [ ! -L "$app_src" ] || die "archive is missing DSH Computer Use.app for darwin-$arch"
[ -f "$app_src/Contents/MacOS/dsh-cua-native" ] && [ ! -L "$app_src/Contents/MacOS/dsh-cua-native" ] ||
  die "archive is missing Contents/MacOS/dsh-cua-native"
[ -f "$unpack/package/cua-helper.json" ] && [ ! -L "$unpack/package/cua-helper.json" ] ||
  die "archive is missing cua-helper.json"
for name in LICENSE.cua-driver LICENSE.computer-use-icon LICENSE.frame-forwarding; do
  [ -f "$app_src/Contents/Resources/$name" ] && [ ! -L "$app_src/Contents/Resources/$name" ] ||
    die "archive is missing $name"
done

target_parent=$(dirname "$target")
mkdir -p "$target_parent" || die "could not create $target_parent"
target_parent=$(CDPATH= cd -P "$target_parent" && pwd) || die "could not resolve the target directory"
target_name=$(basename "$target")
case $target_name in
  ''|.|..|/) die "unsafe target directory: $target" ;;
esac
target=$target_parent/$target_name

stage=$(mktemp -d "$target_parent/.dsh-cua-$version.XXXXXX") || die "could not create an installation staging directory"
cp -R "$app_src" "$stage/DSH Computer Use.app" || die "could not copy DSH Computer Use.app"
cp "$unpack/package/cua-helper.json" "$stage/cua-helper.json" || die "could not copy cua-helper.json"
for name in LICENSE.cua-driver LICENSE.computer-use-icon LICENSE.frame-forwarding; do
  cp "$app_src/Contents/Resources/$name" "$stage/$name" || die "could not copy $name"
done

unsafe=$(find "$stage" -type l -print | head -n 1)
[ -z "$unsafe" ] || die "archive contains a symbolic link: $unsafe"
unsupported=$(find "$stage" \( ! -type f -a ! -type d \) -print | head -n 1)
[ -z "$unsupported" ] || die "archive contains an unsupported member: $unsupported"

find "$stage" -type d -exec chmod 700 {} \;
find "$stage" -type f -exec sh -c '
  for file do
    case "$file" in
      */Contents/MacOS/*|*/Contents/Helpers/*|*.exe) chmod 700 "$file" ;;
      *)
        if [ -x "$file" ]; then chmod 700 "$file"; else chmod 600 "$file"; fi
        ;;
    esac
  done
' sh {} +

files=$download_tmp/files
(
  cd "$stage" &&
    find . -type f ! -path './SHA256SUMS' -print | sed 's|^\./||'
) > "$files" || die "could not list installed files"
LC_ALL=C sort "$files" -o "$files" || die "could not sort installed files"

: > "$stage/SHA256SUMS"
while IFS= read -r rel; do
  [ -n "$rel" ] || continue
  installed_hash=$(checksum "$stage/$rel") || die "could not checksum installed file: $rel"
  printf '%s  %s\n' "$installed_hash" "$rel" >> "$stage/SHA256SUMS"
done < "$files"
chmod 600 "$stage/SHA256SUMS"

if [ -e "$target" ] || [ -L "$target" ]; then
  backup=$(mktemp -d "$target_parent/.dsh-cua-$version.old.XXXXXX") || die "could not prepare an installation backup"
  rmdir "$backup"
  mv "$target" "$backup" || die "could not back up the existing installation"
fi

mv "$stage" "$target" || die "could not install into $target"
stage=

if [ -n "$backup" ]; then
  rm -rf "$backup"
  backup=
fi

printf 'installed dsh-cua %s (darwin-%s) at %s\n' "$version" "$arch" "$target"
