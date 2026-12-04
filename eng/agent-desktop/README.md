# agent-desktop native distribution

This directory pins the native command-line distribution of
[`vercel-labs/agent-desktop`](https://github.com/vercel-labs/agent-desktop),
version **1.4.0**, licensed under **Apache-2.0**. It does not use the
`agent-desktop` 0.1.3 crate from crates.io or any `agent-desktop-ffi` archive.

## Source and verification

- Release: <https://github.com/vercel-labs/agent-desktop/releases/tag/v1.4.0>
- Official checksum list:
  <https://github.com/vercel-labs/agent-desktop/releases/download/v1.4.0/checksums.txt>
- SHA-256 of the official `checksums.txt` used to prepare the manifest:
  `001431b696103840934f68ae933c1292057254e8b5863179949ff5851aa5e705`
- License: <https://github.com/vercel-labs/agent-desktop/blob/v1.4.0/LICENSE>

[`checksums-v1.4.0.txt`](checksums-v1.4.0.txt) contains only the six native
tarballs, in standard `sha256sum` format. The installer selects one archive from
the host OS and architecture, downloads it over HTTPS into a temporary
directory, and compares its SHA-256 before extraction. A missing, duplicate, or
malformed manifest entry is also a failure.

## Usage

The desktop shell installs on demand. For a Windows CLI daemon, run
`.\eng\agent-desktop\install.ps1` in PowerShell. The script accepts an optional
`-ComputerHome` and otherwise uses `NEHA_COMPUTER_HOME` or `%LOCALAPPDATA%\Neha\computer`.
Both Windows installers use the system `System32\tar.exe`.

For the shell script, supply the exact installation directory. For Neha this is the
Local Computer's `config_directory()/agent-desktop/1.4.0/`:

```sh
eng/agent-desktop/install.sh "${NEHA_COMPUTER_HOME:?set this to the Local Computer configuration directory}/agent-desktop/1.4.0"
```

The script requires a POSIX shell, `curl`, `tar`, `awk`, `mktemp`, and either
`sha256sum` or `shasum`. It supports macOS, Linux, and Windows under a POSIX
compatibility environment such as Git Bash/MSYS or Cygwin. The target directory
and installed files are set to mode `0700`; Windows filesystems may not enforce
POSIX mode bits.

Installation is staged in the target filesystem and replaces an existing target
only after download, checksum, extraction, and receipt generation succeed. The
previous target is retained for rollback until the new directory is in place.
The temporary download, extraction, staging, and backup directories are removed
on success or failure.

## Installed files and receipt

| Host | Archive triple | Files from the native archive |
| --- | --- | --- |
| macOS x86_64 | `x86_64-apple-darwin` | `agent-desktop`, `agent-desktop-macos-helper` |
| macOS ARM64 | `aarch64-apple-darwin` | `agent-desktop`, `agent-desktop-macos-helper` |
| Linux x86_64 | `x86_64-unknown-linux-gnu` | `agent-desktop`, `agent-desktop-linux-clipboard-owner` |
| Linux ARM64 | `aarch64-unknown-linux-gnu` | `agent-desktop`, `agent-desktop-linux-clipboard-owner` |
| Windows x86_64 | `x86_64-pc-windows-msvc` | `agent-desktop.exe` |
| Windows ARM64 | `aarch64-pc-windows-msvc` | `agent-desktop.exe` |

The v1.4.0 Windows native tarball contains no separate helper file. macOS and
Linux helpers are installed beside the executable, as required by agent-desktop.

The installer writes `SHA256SUMS` beside the native files. It is a standard
checksum receipt covering only those native files, not itself, so a caller can
detect replacement before launch:

```sh
(cd "$TARGET_DIR" && sha256sum -c SHA256SUMS)
```

On macOS, use `shasum -a 256 -c SHA256SUMS` instead. No release binary is stored
in this repository.
