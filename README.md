# Neha

*Neha is here.*

Neha is an AI assistant that is with you every day. It works on a real computer, uses the apps and websites you already use, and remembers how you work. Close your laptop and it keeps going until the work is done, pausing only when something needs your decision. Neha is open-source and runs locally or in the cloud.

The Deployment is yours: the complete product runs on infrastructure you control, every Provider is your choice, and there is no hosted service in the loop. A browser client and a CLI reach the same Space; the desktop and Android shells wrap the browser client.

This is the first public preview. It is a Beta: features can change, and a preview update can migrate or reset data. Back up before every update; [Upgrade a Space](docs/upgrading.md) covers the procedure and the data policy.

## Platforms

| Platform | Status | What you run |
| --- | --- | --- |
| Linux server | Tier 1 | The prebuilt `neha-v<version>-linux-x86_64.tar.gz` archive, or the Docker Compose stack |
| Desktop and mobile browser | Tier 1 | The browser client, installable as a PWA; Web Push on a public HTTPS origin |
| Android | Tier 1 | The signed `Neha-<version>-release.apk`, sideloaded and updated from GitHub Releases |
| Windows | Experimental | `Neha-Setup-<version>.exe` and the Windows Local Computer, which runs natively under the owner's execution policy |
| macOS | Experimental | The desktop app and the macOS Local Computer, built from source; the release publishes no macOS asset |

Tier 1 is the supported preview matrix. Experimental paths are labeled Experimental and may still build in CI; expect gaps, and prefer a Tier 1 path for work you cannot lose.

Screenshots of a Chat, a Bot at work, and a Group are a maintainer follow-up; this page links only images that ship with the release.

## Download

Releases are published on the [GitHub Releases page](https://github.com/suraciii/neha/releases). The first preview is a Beta. Two tracks share the same page:

- **Stable** versions use `YYYY.M.N`, such as `2026.12.0`.
- **Beta** versions use `YYYY.M.N-beta.K`, such as `2026.12.0-beta.1`.

Each release publishes the same asset set:

- **Linux:** `neha-v<version>-linux-x86_64.tar.gz` and its `.sha256` file, containing the `neha` binary and the built browser client; `neha-relay-v<version>-linux-x86_64.tar.gz` and `neha-relay-v<version>-linux-aarch64.tar.gz` with their `.sha256` files, containing the self-hosted `neha-relay` server.
- **Containers:** `ghcr.io/suraciii/neha-space`, `neha-supervisor`, `neha-worker`, `neha-supervisor-k8s`, and `neha-relay`. A Stable release tags `:<version>` and moves `:latest` when it is the newest Stable; a Beta release tags `:<version>`. The channel tag `:beta` follows the newest published release, Beta or Stable, and never moves back to an older version.
- **Android:** the signed `Neha-<version>-release.apk` and its `android-latest.json` update manifest.
- **Windows, Experimental:** `Neha-Setup-<version>.exe`, its `.blockmap`, and `latest.yml`.

A Beta client never installs an update silently. It names the version and downloads only after you confirm; back up the Deployment before you update. Turn Beta previews off in the client to stay on the Stable track: in the Android app on the Spaces screen, or in the desktop app's update footer. Turning it off does not downgrade the installed version. [Upgrade a Space](docs/upgrading.md#return-to-the-stable-track) covers a safe return.

[Install Neha](docs/install.md) compares the five paths: Docker Compose, a Linux archive, the Android APK, the Windows installer, and a source build. The first preview has no Stable release: set `NEHA_IMAGE_TAG=beta` explicitly, or pin the exact Beta version, and download the Beta APK until the first Stable is published. `:latest` exists only after the first Stable release.

## Security and privacy

Neha has no telemetry, no usage statistics, and no crash reporting. OpenTelemetry feeds a local metrics registry only, and nothing is exported; the optional `/metrics` endpoint is closed by default and serves the process that exposes it.

The Space reaches the network only for features you configure: your Providers, your MCP servers, your S3-compatible store, mail through `NEHA_MAIL_URL` or `NEHA_SMTP_URL`, the `models.dev` catalog refresh, GitHub Releases update checks, the `agent-desktop` driver download, and opt-in Web Push. A Bot's own shell commands reach whatever its Computer's network allows. [Privacy](docs/install.md#privacy) lists each connection and its off switch.

Security boundaries are stated, not implied. A Worker is a container, not a virtual machine. Bots on one Computer share its Workspace. The Vault keeps a secret out of a Bot's context; it does not protect the host. A Standalone master key sits beside the database. [SECURITY.md](SECURITY.md) covers these boundaries, the report process, and a checklist for a Deployment on the internet.

## Known limitations

- The preview is a Beta. Some updates may require a data reset, and no downgrade is supported.
- A Worker-backed Hosted Computer is container-isolated, not a VM, and Bots on one Computer share its Workspace.
- The Android shell has no native push notifications; install the browser PWA for those.
- The browser client does not stream a reply.
- A Group Page starts with Group access, but the viewer has no control to choose or restore Group access.
- A single-Space Deployment cannot delete its default Space; a multi-Space Deployment can delete an owned Space.
- Remote Screen control has no Chinese IME or clipboard bridge.
- Only `secret` Vault entries reach a Bot's actions; a Hosted Computer has no Vault credential.

[Install Neha](docs/install.md#known-limitations) keeps the complete list.

## Build from source

[Building and verification](docs/building.md) lists the toolchain and commands. `just ci` is the gate, and `just verify <directory>` runs it and retains the evidence outside the repository.

## Documentation

[docs/README.md](docs/README.md) lists every guide. [specs/](specs/) holds the product contracts, [CONTEXT.md](CONTEXT.md) defines the domain language, and [CONTRIBUTING.md](CONTRIBUTING.md) covers contribution.

## License

Neha is licensed under the [GNU General Public License v3.0](LICENSE), identified as `GPL-3.0-only`.
