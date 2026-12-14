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

A value in the Vault never enters a Bot's context: the Space writes it once, reads it back only as metadata, and scrubs it from every result the Bot reads. The Vault does not protect a secret from the host. An Operator, a compromised host, or a Bot running on a Local Computer can reach the files and keys that hold it. [Vault](docs/vault.md#what-the-vault-is) states the product boundary.

### The master key lives beside the data on a Standalone host

On a Standalone deployment, each Space seals its Provider keys, Vault values, push key, and Worker secrets under `spaces/<id>/secrets/master.key`, or under the deployment KEK when one is configured. The key and the database usually sit on the same machine, so a host compromise exposes both. Encryption at rest protects a copied disk or a stolen backup, not a running host. Keep the key and the database under the same access control and back both up.

### A Local Computer runs with the machine user's rights

A Local Computer is the owner's own machine. After the owner's explicit consent, its Bots run commands and file tools natively as that operating-system user, under a per-machine execution policy and the Approval gate. There is no host operating-system sandbox around a Local Computer, and none is promised.

The protections that remain are narrower and honest:

- The owner alone pairs the machine, chooses its policy, and can pause or revoke it; other members of a shared Group or Board never run commands there silently.
- A Run that read external content must pass an Approval before a command or write changes the machine; reads and classifier-proven read-only shell pipelines stay clean, and the reviewer never reads untrusted tool output.
- The built-in file tools refuse Neha's own configuration directories, which hold the pairing, the machine token, and the Space database.
- Every command runs in a process tree the daemon can end, and the shell environment strips Neha's daemon variables.

A Hosted Computer keeps its own operating-system isolation in a container or minimal root file system. A Local Computer's actions share the user's files, credentials, and network reach, so treat a paired Bot like a program the owner runs directly. [Computers](docs/computer.md#what-still-protects-the-machine) states the policy and its limits, and [Computer](specs/computer/README.md) states the product boundary.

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
