# dsh-cua native helper distribution

This directory pins the prebuilt native Computer Use helper that the Neha Local
Computer uses on macOS and Windows x64. The helper comes from the upstream
[`deepseek-ai/deepseek-harness`](https://github.com/deepseek-ai/deepseek-harness)
repository at tag `dsh-v0.3.0-rc.3` (commit
`181d6850adc0aee018af2e4d66def7f42f23e3be`; native build commit
`4dc8703c334f03becd46d65654a70ca4303424be`) and is distributed through npm:

| Host | npm package | Archive | Installed helper |
| --- | --- | --- | --- |
| macOS arm64 | `@deepseek-ai/dsh-cua-macos@0.3.0-rc.3` | `dsh-cua-macos-0.3.0-rc.3.tgz` | `DSH Computer Use.app` |
| macOS x64 | `@deepseek-ai/dsh-cua-macos@0.3.0-rc.3` | `dsh-cua-macos-0.3.0-rc.3.tgz` | `DSH Computer Use.app` |
| Windows x64 | `@deepseek-ai/dsh-cua-windows@0.3.0-rc.3` | `dsh-cua-windows-0.3.0-rc.3.tgz` | `dsh-cua-windows.exe` |

Linux and Windows arm64 are not covered by these packages; those hosts keep
using the `agent-desktop` v1.4.0 driver from [`../agent-desktop`](../agent-desktop).

## Licenses and attribution

The helper packages are published under the **MIT** License. The macOS driver
is adapted from [`trycua/cua`](https://github.com/trycua/cua) `cua-driver-rs`
v0.28.0 at commit `1b50c02e2d34734f64d2d22f54eb76cc97b4a663` (MIT); the computer
use icon is adapted from Lucide under the **ISC** License. Installed trees keep
the upstream license files:

- macOS: the signed bundle keeps `DSH Computer Use.app/Contents/Resources/LICENSE.cua-driver`,
  `LICENSE.computer-use-icon`, and `LICENSE.frame-forwarding`; the installer
  also copies all three files to the top level of the installation.
- Windows: the package `LICENSE` file is installed at the top level beside the
  executable.

The npm packages are fetched and unpacked without building from source; no
release binary is stored in this repository.

## Pinned artifacts

[`manifest-v0.3.0-rc.3.json`](manifest-v0.3.0-rc.3.json) is the authoritative
manifest for the Electron shell. It records each artifact's source URL,
Subresource Integrity (`sha512-...`), whole-archive SHA-256, byte size, and the
exact archive members extracted into the installation. Electron verifies the
streamed byte count, SHA-256, and SRI before unpacking.

[`checksums-v0.3.0-rc.3.txt`](checksums-v0.3.0-rc.3.txt) is the same pin in
standard `sha256sum` format consumed by `install.sh` and `install.ps1`. The
desktop test suite checks that both files carry the same values.

| Artifact | Archive bytes | SHA-256 | SRI |
| --- | --- | --- | --- |
| macOS | `2730318` | `8ce7a9e4476bc4d370b65b12b00bf86c6c3f26ba62729c434bfd777fc2d556e5` | `sha512-SXHHv1TjwFhl13TV022fWmPkWN76pS9be90JFc4w1beVFBlQyAJ0pTw1c4Iaqymf20jBEvJ5Dk7tXyewVoEGWw==` |
| Windows | `2152131` | `25773ed02f35e38a8023b0f59cbbc9d09e9ccddc622c796c5c39a9e427d46586` | `sha512-JRYxnULXCkZqEmMhOouPVHrlzq2iC+OPotMccOW4f6HNoyx6CE7KxbUtfeMNSwhzhC9ub3zUVkDqlYfLRcPK/Q==` |

Default download URLs:

- `https://registry.npmjs.org/@deepseek-ai/dsh-cua-macos/-/dsh-cua-macos-0.3.0-rc.3.tgz`
- `https://registry.npmjs.org/@deepseek-ai/dsh-cua-windows/-/dsh-cua-windows-0.3.0-rc.3.tgz`

The macOS archive bundles two signed application trees; the installer extracts
only the bundle for the host architecture:

- arm64 bundle hash: `6fffcde2fce1d9d39b1e81564a053c34c3065540f7ad8e95829cbd8a70d59172`
- x64 bundle hash: `f5816e5d13c241cd871c8d3aea8f1a5cbfad8e6e781ee8ceb02014a3a961c4e1`

### Mirror override

Set `NEHA_DSH_CUA_MIRROR` to an absolute `https://` URL of the tarball for the
host being installed to replace the npm registry URL. The override applies to
Electron and both install scripts and is rejected unless it uses HTTPS. Mirror
bytes are still checked against the pinned SHA-256 (and SRI in Electron), so a
mirror cannot change the installed payload. The desktop test suite uses an
explicit test-only `url` option instead of this environment variable.

## Installation layout

Electron installs automatically into the Local Computer's computer home:

```
<computer_home>/dsh-cua/0.3.0-rc.3/
```

macOS contents:

```
DSH Computer Use.app/          # complete signed bundle, unchanged tree
cua-helper.json                # from package root
LICENSE.cua-driver
LICENSE.computer-use-icon
LICENSE.frame-forwarding
SHA256SUMS
```

Windows contents (the package's `native/bin/win-x64/` tree flattened at the
top level, preserving the `cs/`, `de/`, … locale subdirectories):

```
dsh-cua-windows.exe
dsh-cua-windows.exe.config
cua-helper.json
LICENSE
*.dll
<locale>/System.CommandLine.resources.dll
SHA256SUMS
```

The Windows helper writes `dsh-cua-windows.log` beside its executable at
runtime, so the installation directory must remain writable. That log is not
part of the installation receipt.

The macOS bundle must stay intact and outside any other `.app`; the helper
validates its signed bundle at launch. On macOS the installed directory and
files are set to mode `0700`. Windows inherits the user's `%LOCALAPPDATA%`
ACLs; POSIX mode bits are not meaningful there.

### Integrity receipt (`SHA256SUMS`)

Every installer writes `SHA256SUMS` in the installation root. Each line is:

```
<64 lowercase hex SHA-256>  <relative POSIX path>
```

There are exactly two spaces between the digest and the path (paths may
contain spaces, for example `DSH Computer Use.app/Contents/...`). Lines are
sorted by relative path in byte order (`LC_ALL=C` / UTF-8 ordinal), the file
uses LF line endings, and `SHA256SUMS` never lists itself. The Rust Local
Computer client validates the files listed in this receipt when it starts the
helper and ignores unlisted runtime files such as `dsh-cua-windows.log`.

## Usage

The desktop shell installs the helper on demand for macOS (`arm64`/`x64`) and
Windows x64. For a CLI daemon, run the installer for the host platform:

macOS, into the default directory derived from the computer home:

```sh
NEHA_COMPUTER_HOME="$HOME/.config/neha" eng/dsh-cua/install.sh
```

macOS, with an explicit target directory (the exact installation directory):

```sh
eng/dsh-cua/install.sh "$NEHA_COMPUTER_HOME/dsh-cua/0.3.0-rc.3"
```

Windows PowerShell:

```powershell
.\eng\dsh-cua\install.ps1 -ComputerHome "$env:LOCALAPPDATA\Neha\computer"
```

`install.ps1` also reads `NEHA_COMPUTER_HOME` and falls back to
`%LOCALAPPDATA%\Neha\computer`. `install.sh` accepts the exact target directory
as its optional argument; without one it uses `NEHA_COMPUTER_HOME` and fails if
that variable is unset.

Both scripts download into a temporary directory, verify the archive SHA-256
against `checksums-v0.3.0-rc.3.txt`, reject unsafe archive member names, extract
into a staging directory on the target filesystem, copy only the declared
members, generate the receipt, and only then swap the staging directory into
place. An existing installation is moved aside and restored if publication
fails. Temporary and staging directories are removed on success and failure.
The Windows script uses `%SystemRoot%\System32\tar.exe`; the POSIX script uses
the system `tar`. `install.sh` supports macOS only and refuses other systems;
`install.ps1` supports Windows x64 only.

`NEHA_DSH_CUA_MIRROR` may point either script at an HTTPS mirror of the
selected archive; checksum verification is unchanged.
