# Security policy

Neha is self-hosted software. The person who runs a Deployment controls its machine, network, and data. This policy covers the code in this repository and the boundaries that code draws. The first public preview is a Beta, so treat every preview build as software under active change.

## Report a vulnerability

Report a vulnerability privately with GitHub Private Vulnerability Reporting:

<https://github.com/suraciii/neha/security/advisories/new>

Do not open a public Issue for a vulnerability, and do not post details in a Chat, Discussion, or pull request. If the private form is unavailable, open a minimal public Issue that asks for a private channel and carries no technical details.

Include what you can: the affected version and Deployment mode (Local, Standalone, or Cluster), the platform, the steps that reproduce the issue, the impact you believe it has, and any suggested fix. A proof of concept helps.

What to expect:

- We aim to acknowledge a report within three business days and to give an initial assessment within ten business days.
- We fix the newest Stable release and the newest Beta release. Older preview builds are unsupported and may not receive a fix.
- We coordinate a disclosure date with you. We ask for up to 90 days before public disclosure, and we credit you if you want credit.
- This preview project has no bug bounty.

Good-faith research is welcome. Do not access, change, or delete data you do not own; do not run denial-of-service tests; use a Deployment you control; stop and report if you reach another person's data.

## Supported versions

| Version | Supported |
| --- | --- |
| The newest Stable release | Yes |
| The newest Beta release | Yes |
| Older previews, nightly builds, and development builds | No |

A preview release may carry a known issue that its release notes name.

## Security boundaries

The Deployment is yours to harden. The code enforces the boundaries below; none of them replaces operating-system, network, or physical security.

### A Worker is a container, not a virtual machine

Worker-backed Hosted Computers run in a container or a Pod. A container shares the host kernel: a kernel, runtime, or misconfiguration escape reaches the host, and mutually hostile Users need a stronger boundary such as a VM, gVisor, or separate machines. [Run a Space in containers](docs/container.md#security-limits) states the deployment limits.

### Bots on one Computer share a Workspace

Each Bot works in its own directory, but Bots on the same Computer can read and change each other's files. Put Bots with different trust levels on different Computers. The Vault is not a boundary between Bots on one Computer.

### The Vault protects secrets from the model

A value in the Vault never enters a Bot's context: the Space writes it once, reads it back only as metadata, and scrubs it from every result the Bot reads. The Vault does not protect a secret from the host. An Operator, a compromised host, or a Local Computer with full access can reach the files and keys that hold it. [Vault](docs/vault.md#what-the-vault-is) states the product boundary.

### The master key lives beside the data on a Standalone host

On a Standalone deployment, each Space seals its Provider keys, Vault values, push key, and Worker secrets under `spaces/<id>/secrets/master.key`, or under the deployment KEK when one is configured. The key and the database usually sit on the same machine, so a host compromise exposes both. Encryption at rest protects a copied disk or a stolen backup, not a running host. Keep the key and the database under the same access control and back both up.

### A granted Local Computer limits reads and writes by policy

In granted mode, the shell sandbox and the file tools allow reads only inside the Bot's Workspace, the folders its owner granted, selected read-only toolchain directories, and the system runtime directories the sandbox mounts read-only. Writes stay inside the Workspace, its granted folders, and the run's `--cwd` directory. The machine user's home is not readable by default, and the Computer's configuration directory and protected paths such as SSH keys, cloud credentials, keychains, and browser profiles stay denied even inside a granted folder.

Each platform enforces that allowlist differently:

- Linux starts the shell from a minimal root file system. The machine's home and `/run` are absent, so the session bus, `/run/user/<uid>/bus`, and the Docker socket are not reachable.
- macOS uses a Seatbelt profile that denies the home directory, another process's information, signals to processes outside the sandbox, AppleEvents, and the login keychain.
- Windows uses a read-and-write restricted token at Low integrity, not an AppContainer. The shell needs PowerShell 7; `cmd.exe`'s `start` builtin can be refused because it asks that shell to launch the program. Existing entries in every write root get the capability ACE and Low label within a bounded scan (10,000 entries, depth 8), and a tree beyond it fails the command closed. A one-off command restores the existing entries it changed, in reverse order, but files it created during that command are outside the restored snapshot. A standing write grant keeps the ACE and Low label on its existing entries after the command, and revoking the grant does not remove them; this is an Experimental deviation. A standing read-only grant gets a read ACE for a capability SID of its own, and a token built after a restart or an offline revocation no longer carries that SID. A read ACE written by the previous Experimental build under the Workspace capability SID is removed when that folder is revoked on the upgraded build, but only after at least one Local Action has reached that Computer on the upgraded build while the grant was still current: `neha bot grant` changes only the Space record and sends no frame. With no such Action, only an `icacls` removal clears the ACE. A folder already revoked while the old daemon was offline needs the same grant, one Local Action, and revoke sequence, or an `icacls` removal, and removal is best-effort over the grant's root and the entries the fence scanned (10,000 entries, depth 8). This fence bounds reads inside `%USERPROFILE%` and the write boundary; it never recursively rewrites the rest of a user directory's access-control lists and does not isolate resources a program reaches through profile-public directories or DPAPI and Credential Manager. That isolation belongs to the future AppContainer milestone for Windows as a Tier 1 Computer.

This is an application boundary over the machine's user, not an operating-system account separation. A kernel bug, a process outside the sandbox, or `full_access` bypasses it, and `full_access` runs commands directly as the machine's user. Screen and application control act outside the file sandbox. [Computers](docs/computer.md#the-local-computers-workspace-and-the-write-fence) states the fences and grants, and [the Computer contract](specs/computer/product.md#what-a-bot-can-do) states the product boundary.

### Update checks trust the release channel, not a signature on every platform

The Android APK is signed, and the app verifies the size and SHA-256 digest of an update before Android installs it. The preview Windows installer is unsigned, so SmartScreen warns before it runs; install only an asset from the official Releases page. Update checks reach GitHub Releases and install nothing without the User's confirmation.

## Harden a Deployment on the internet

A Deployment behind a public origin needs the checks below. Each one assumes that the machine may be reachable by hostile clients.

- Terminate TLS at a proxy and publish only that proxy. Keep the Space's listener on loopback or a private network; never publish port 7337. [Serve a Space on a domain](docs/deploying.md#limits) covers the proxy rules.
- Name every proxy in `NEHA_TRUSTED_PROXIES`, including one that connects over loopback. A process on the Space's machine, including a sandboxed one, shares the loopback address, so an unnamed peer is never trusted.
- Keep the Supervisor port 8787 private and its token out of reach. Anyone who can reach that port with the token can create containers with host authority. [Run a Space in containers](docs/container.md#security-limits) lists the deployment limits.
- Leave `/metrics` closed, or set `NEHA_METRICS_TOKEN` and restrict the path at the proxy. [Diagnostics](docs/diagnostics.md#metrics) covers the endpoint.
- Run the service as a dedicated operating-system user, keep the data directory private to that user, and do not run the Space or a Local Computer daemon as root. The Compose stack runs its Supervisor as root by design; that process is trusted deployment infrastructure.
- Keep `.env`, the Caddy data volume, `host/host.key` or the Cluster's `NEHA_HOST_KEY`, and each `spaces/<id>/secrets/master.key` or the deployment KEK out of any backup you do not control. Encrypt off-host copies and limit who can read them.
- Keep registration invite-only, review Members and Admins, and remove people who leave. A Space invitation is a credential until it expires or is revoked.
- Review outbound access for the features you enable: Provider calls, MCP servers, S3, `NEHA_MAIL_URL` or `NEHA_SMTP_URL`, the `models.dev` catalog refresh, GitHub Releases update checks, your configured external identity providers, the `agent-desktop` driver download, Web Push, and any external Plugin source an Admin allows.
- Do not expose PostgreSQL, an S3 endpoint, or the Supervisor to the internet. Use TLS and private networks, and protect the Docker socket, which is root-equivalent on the host.
- Back up with `neha deployment backup`, verify the snapshot, and test a restore. [Upgrade a Space](docs/upgrading.md#back-up-the-deployment) covers the procedure.
- After a suspected compromise, restore a known-good snapshot, rotate Provider keys, MCP credentials, S3 keys, the mail token, and the Supervisor token, and end every Session. A restore already ends Sessions, Worker tokens, and Local Computer pairings. If a master key or the KEK was exposed, treat every secret it protects as compromised.
- For a Cluster, follow [Operate a Neha Cluster](docs/cluster.md) and apply the NetworkPolicies under [deploy/k8s](deploy/k8s/). Use encrypted volumes or the provider's disk encryption, and enable provider snapshots.

## Scope

In scope: authentication and Session handling, invitation and pairing flows, sandbox escapes, cross-Space or cross-Computer access, Vault and master-key handling, SSRF, CSRF, XSS in the served client, update and release integrity, and secret leakage in logs or diagnostics.

Out of scope: findings that need a host, port, Docker socket, or file-system access that the operator documentation already treats as trusted; self-XSS; social engineering; physical access; and automated-scanner reports without a reproducible impact.

## Privacy

Neha collects no telemetry, usage statistics, or crash reports. OpenTelemetry feeds a local registry only, and nothing is exported. The optional `/metrics` endpoint is closed by default. [Privacy](docs/install.md#privacy) lists every outbound connection and how to turn it off.

## Security in a report

A useful report does not include real credentials, personal data, or another person's data. Redact secrets from logs before you attach them.
