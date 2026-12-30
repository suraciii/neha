//! The Worker container's network boundary in Standalone `auto` egress mode.
//!
//! A Docker bridge worker has a route to everything the host routes: the
//! cloud metadata address, the host's own gateway, and every private network
//! the host reaches. `EgressMode::Auto` promises internet access but nothing
//! private, so the Supervisor starts the Worker as root with only the
//! capabilities this module needs and, before the daemon opens a single
//! socket, installs an nftables `OUTPUT` policy in its own network namespace.
//! It then drops to the image's unprivileged user and clears every capability
//! set, so the Worker process that serves Bots never runs with root or a
//! capability.
//!
//! The policy is an allow/drop list that mirrors
//! `deploy/k8s/base/network-policies.yaml`: loopback, established flows,
//! Docker's embedded DNS, and the Space's resolved address stay reachable;
//! link-local, metadata, the container's default gateway, and the private and
//! carrier-grade NAT ranges are dropped. Public destinations stay reachable,
//! as they do in the Cluster policy.
//!
//! The guard is fail-closed: a resolution error, an `nft` failure, or an
//! incomplete privilege drop ends the process with a non-zero status before
//! the daemon starts. The Supervisor treats a Worker that exited straight
//! after start as a failed start and removes it.

use std::io::{self, Read as _, Write as _};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, ToSocketAddrs as _};
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, bail};

/// The variable the Supervisor sets to ask an `auto` Worker for the guard.
pub const GUARD_ENV: &str = "NEHA_WORKER_EGRESS_GUARD";

/// The nftables table the guard owns.
const TABLE: &str = "neha_worker_egress";

/// How long one `nft` invocation may run before the guard kills it.
///
/// Installing one table takes milliseconds; a hung `nft` must not leave a
/// Worker container running without a daemon (and therefore without a
/// service) forever. A timeout exits the guard, so the Supervisor can treat
/// the start as failed.
const NFT_TIMEOUT: Duration = Duration::from_secs(10);

/// How often the guard checks whether `nft` finished.
const NFT_POLL_INTERVAL: Duration = Duration::from_millis(10);

/// The unprivileged user and group the Worker image runs as.
///
/// It mirrors `deploy/space.Dockerfile`'s `useradd --uid 10001 --gid neha`
/// and the Supervisor's `WORKER_USER`.
#[cfg(target_os = "linux")]
const WORKER_UID: u32 = 10_001;
/// The Worker image's group id.
#[cfg(target_os = "linux")]
const WORKER_GID: u32 = 10_001;

/// Docker's embedded DNS server, reachable inside every container network.
const DOCKER_DNS: &str = "127.0.0.11";
/// The DNS port, over UDP and TCP.
const DNS_PORT: u16 = 53;

/// The destinations the guard refuses.
///
/// These are the same ranges the Cluster NetworkPolicies exclude from public
/// access, plus the Worker's own default gateway (a host address on a private
/// bridge that a rule would otherwise let through in a deployment with a
/// public bridge range).
const DROPPED_IPV4: [&str; 5] = [
    "169.254.0.0/16",
    "10.0.0.0/8",
    "172.16.0.0/12",
    "192.168.0.0/16",
    "100.64.0.0/10",
];
/// The IPv6 destinations the guard refuses.
const DROPPED_IPV6: [&str; 3] = ["fd00:ec2::254/128", "fe80::/10", "fc00::/7"];

/// Installs the `auto` egress policy when the Supervisor asked for it.
///
/// Absent [`GUARD_ENV`] leaves the Worker untouched: `restricted`, `open`, a
/// Local Computer, and the Cluster NetworkPolicies decide their own egress.
/// Any other value is a misconfiguration and refuses the start.
///
/// # Errors
///
/// Returns an error when the Space URL cannot be resolved, the rules cannot be
/// installed, or the process cannot drop its privileges. The caller exits with
/// a non-zero status, so no unguarded Worker serves.
pub fn enforce_from_env() -> Result<()> {
    let Ok(requested) = std::env::var(GUARD_ENV) else {
        return Ok(());
    };
    if requested != "1" {
        bail!("{GUARD_ENV} must be 1, not {requested:?}");
    }
    let space_url = std::env::var("NEHA_WORKER_SPACE_URL")
        .with_context(|| format!("{GUARD_ENV}=1 needs NEHA_WORKER_SPACE_URL"))?;
    let (host, port) = space_origin(&space_url)?;

    enforce(
        &host,
        port,
        |host, port| (host, port).to_socket_addrs().map(Iterator::collect),
        gateway_ipv4,
        apply_nft,
        drop_privileges,
    )
}

/// Parses a Space URL into the host and port the Worker dials.
fn space_origin(url: &str) -> Result<(String, u16)> {
    let url = reqwest::Url::parse(url).context("the Worker Space URL is not a URL")?;
    let host = url
        .host_str()
        .context("the Worker Space URL has no host")?
        .to_owned();
    let port = url
        .port_or_known_default()
        .context("the Worker Space URL has no port")?;
    Ok((host, port))
}

/// Runs the guard with its environment-facing pieces injected.
///
/// The order is the security property: resolve, build, install, and only then
/// drop privileges. A failure at any step returns before the daemon starts.
fn enforce(
    host: &str,
    port: u16,
    resolve: impl Fn(&str, u16) -> io::Result<Vec<SocketAddr>>,
    gateway: impl FnOnce() -> io::Result<Option<Ipv4Addr>>,
    nft: impl FnOnce(&str) -> Result<()>,
    drop: impl FnOnce() -> Result<()>,
) -> Result<()> {
    let resolved = resolve(host, port)
        .with_context(|| format!("the egress guard cannot resolve the Space host {host:?}"))?;
    let mut space: Vec<IpAddr> = resolved.into_iter().map(|address| address.ip()).collect();
    space.sort_unstable();
    space.dedup();
    if space.is_empty() {
        bail!("the egress guard resolved no address for the Space host {host:?}");
    }
    let policy = EgressPolicy {
        space,
        space_port: port,
        gateway: gateway().context("the egress guard cannot read the container gateway")?,
    };
    nft(&policy.render()).context("the Worker egress rules were not installed")?;
    drop().context("the Worker could not drop its guard privileges")?;
    Ok(())
}

/// The nftables policy one `auto` Worker gets.
#[derive(Debug)]
struct EgressPolicy {
    /// The Space's resolved addresses, which stay reachable on `space_port`.
    space: Vec<IpAddr>,
    /// The Space's port.
    space_port: u16,
    /// The container bridge's default gateway, a host address.
    gateway: Option<Ipv4Addr>,
}

impl EgressPolicy {
    /// Renders the `nft -f` ruleset.
    ///
    /// The Space's allow rules come first: a Compose Space lives on a private
    /// bridge address, and a later range drop must not take it away.
    fn render(&self) -> String {
        let mut rules = format!(
            "table inet {TABLE} {{\n  chain output {{\n    type filter hook output priority 0; policy accept;\n"
        );
        rules.push_str("    oifname \"lo\" accept\n");
        rules.push_str("    ct state established,related accept\n");
        rules.push_str(&format!(
            "    ip daddr {DOCKER_DNS} udp dport {DNS_PORT} accept\n"
        ));
        rules.push_str(&format!(
            "    ip daddr {DOCKER_DNS} tcp dport {DNS_PORT} accept\n"
        ));
        for address in &self.space {
            match address {
                IpAddr::V4(_) => rules.push_str(&format!(
                    "    ip daddr {address} tcp dport {} accept\n",
                    self.space_port
                )),
                IpAddr::V6(_) => rules.push_str(&format!(
                    "    ip6 daddr {address} tcp dport {} accept\n",
                    self.space_port
                )),
            }
        }
        for cidr in DROPPED_IPV4 {
            rules.push_str(&format!("    ip daddr {cidr} drop\n"));
        }
        if let Some(gateway) = self.gateway {
            rules.push_str(&format!("    ip daddr {gateway} drop\n"));
        }
        for cidr in DROPPED_IPV6 {
            rules.push_str(&format!("    ip6 daddr {cidr} drop\n"));
        }
        rules.push_str("  }\n}\n");
        rules
    }
}

/// Reads the container bridge's IPv4 default gateway.
///
/// `/proc/net/route` lists routes in the network namespace the guard runs in;
/// the IPv6 default gateway is link-local, which [`DROPPED_IPV6`] already
/// refuses.
fn gateway_ipv4() -> io::Result<Option<Ipv4Addr>> {
    let routes = std::fs::read_to_string("/proc/net/route")?;
    Ok(ipv4_gateway(&routes))
}

/// Parses the default IPv4 gateway out of `/proc/net/route`.
fn ipv4_gateway(routes: &str) -> Option<Ipv4Addr> {
    routes.lines().skip(1).find_map(|line| {
        let mut fields = line.split_whitespace();
        let _interface = fields.next()?;
        let destination = fields.next()?;
        let gateway = fields.next()?;
        if destination != "00000000" || gateway == "00000000" {
            return None;
        }
        // The kernel prints the gateway as a little-endian IPv4 address in
        // hex, so its four bytes are reversed.
        let value = u32::from_str_radix(gateway, 16).ok()?;
        Some(Ipv4Addr::from(value.to_le_bytes()))
    })
}

/// Only the original single-image Worker may use the system installation.
/// Never search a business image's PATH, even if the injected bundle is broken.
#[cfg(target_os = "linux")]
fn nft_program(worker: &Path) -> Result<std::path::PathBuf> {
    let nft = worker.with_file_name("nft");
    if worker == Path::new(neha::worker_bin::LEGACY) && !nft.try_exists()? {
        return Ok("nft".into());
    }
    Ok(nft)
}

/// Check the actual mount of an injected helper before executing it.
///
/// # Errors
/// Rejects missing, redirected or writable helpers, including Workspace files.
#[cfg(target_os = "linux")]
pub fn bundled_tool(path: &Path) -> Result<()> {
    use rustix::fs::{StatVfsMountFlags, statvfs};
    use std::os::unix::fs::PermissionsExt as _;

    let metadata = path
        .symlink_metadata()
        .with_context(|| format!("cannot inspect {}", path.display()))?;
    if !path.is_absolute()
        || path.starts_with("/workspace")
        || !metadata.is_file()
        || metadata.permissions().mode() & 0o111 == 0
        || !statvfs(path)?.f_flag.contains(StatVfsMountFlags::RDONLY)
    {
        bail!(
            "{} must be a regular executable on a read-only mount outside /workspace",
            path.display()
        );
    }
    Ok(())
}

fn cleaned_command(program: &Path) -> Command {
    let mut command = Command::new(program);
    command.env_clear();
    if !program.is_absolute() {
        command.env("PATH", "/usr/sbin:/usr/bin:/sbin:/bin");
    }
    command
}

fn nft_command() -> Result<Command> {
    #[cfg(target_os = "linux")]
    let mut command = {
        let nft = nft_program(&std::env::current_exe()?)?;
        if nft.is_absolute() {
            bundled_tool(&nft)?;
        }
        cleaned_command(&nft)
    };
    #[cfg(not(target_os = "linux"))]
    let mut command = cleaned_command(Path::new("nft"));
    command
        .args(["-f", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    Ok(command)
}

/// Applies one ruleset to the current network namespace.
///
/// The write and the wait are bounded: `nft` that never answers is killed and
/// fails the guard, so a hung ruleset cannot leave an unguarded or a
/// daemon-less Worker running.
fn apply_nft(rules: &str) -> Result<()> {
    let mut child = nft_command()?
        .spawn()
        .context("nft is not installed in the Worker image")?;
    let mut stdin = child
        .stdin
        .take()
        .context("nft accepted no ruleset on stdin")?;
    stdin
        .write_all(rules.as_bytes())
        .context("the egress ruleset could not be written to nft")?;
    drop(stdin);
    let status = wait_bounded(&mut child, NFT_TIMEOUT)?;
    let mut stderr = String::new();
    if let Some(mut pipe) = child.stderr.take() {
        let _ = pipe.read_to_string(&mut stderr);
    }
    if !status.success() {
        bail!(
            "nft rejected the egress ruleset ({}): {}",
            status,
            stderr.trim()
        );
    }
    Ok(())
}

/// Waits for one child until its deadline, killing and reaping it after.
///
/// A process that hangs in a system call cannot answer; the guard kills it
/// and returns the error the caller reports before it exits without serving.
fn wait_bounded(child: &mut Child, timeout: Duration) -> Result<ExitStatus> {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(status) = child.try_wait().context("cannot poll nft")? {
            return Ok(status);
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            bail!("nft did not answer within {}s", timeout.as_secs());
        }
        std::thread::sleep(NFT_POLL_INTERVAL);
    }
}

/// Drops root, every capability, and every capability the process could
/// regain, in that order.
///
/// Reading the rules must not leave the Worker process with the capability
/// that wrote them: after this call the daemon is the image's `10001:10001`
/// user with an empty bounding set, empty ambient set, and
/// `no_new_privs` set, so a setuid binary inside the container cannot hand
/// root back to a Bot.
#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
fn drop_privileges() -> Result<()> {
    // The order matters: the bounding set is dropped while the process still
    // holds CAP_SETPCAP, then the user changes, which the kernel also clears
    // permitted and effective capabilities for.
    if unsafe { libc::geteuid() } != 0 {
        bail!("the egress guard must run as root to install the rules and drop");
    }
    if unsafe { libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) } != 0 {
        bail!("cannot set no_new_privs: {}", io::Error::last_os_error());
    }
    // No root capability set on exec, locked so nothing can turn it back on.
    // The setuid fixup stays enabled: changing to the unprivileged user is
    // what clears the permitted and effective capabilities.
    const SECUREBITS: libc::c_ulong = (1 << 0) | (1 << 1);
    if unsafe { libc::prctl(libc::PR_SET_SECUREBITS, SECUREBITS, 0, 0, 0) } != 0 {
        bail!("cannot lock the securebits: {}", io::Error::last_os_error());
    }
    let last = std::fs::read_to_string("/proc/sys/kernel/cap_last_cap")
        .ok()
        .and_then(|value| value.trim().parse::<libc::c_ulong>().ok())
        .unwrap_or(63);
    for capability in 0..=last {
        if unsafe { libc::prctl(libc::PR_CAPBSET_DROP, capability, 0, 0, 0) } != 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() != Some(libc::EINVAL) {
                bail!("cannot drop capability {capability} from the bounding set: {error}");
            }
        }
    }
    if unsafe {
        libc::prctl(
            libc::PR_CAP_AMBIENT,
            libc::PR_CAP_AMBIENT_CLEAR_ALL,
            0,
            0,
            0,
        )
    } != 0
    {
        bail!(
            "cannot clear the ambient capabilities: {}",
            io::Error::last_os_error()
        );
    }
    if unsafe { libc::setgroups(0, std::ptr::null()) } != 0 {
        bail!(
            "cannot clear the supplementary groups: {}",
            io::Error::last_os_error()
        );
    }
    if unsafe { libc::setgid(WORKER_GID) } != 0 {
        bail!(
            "cannot become the Worker group: {}",
            io::Error::last_os_error()
        );
    }
    if unsafe { libc::setuid(WORKER_UID) } != 0 {
        bail!(
            "cannot become the Worker user: {}",
            io::Error::last_os_error()
        );
    }
    if unsafe { libc::getuid() } != WORKER_UID || unsafe { libc::geteuid() } != WORKER_UID {
        bail!("the Worker did not become uid {WORKER_UID}");
    }
    // The guard's capabilities must be gone from every set: the bounding set
    // could hand one back through a file capability, and a retained effective
    // or ambient capability is the Bots' to use.
    let status = std::fs::read_to_string("/proc/self/status")
        .context("cannot read the Worker's capability state")?;
    for field in ["CapInh", "CapPrm", "CapEff", "CapBnd", "CapAmb"] {
        let value = status
            .lines()
            .find_map(|line| line.strip_prefix(&format!("{field}:")))
            .with_context(|| format!("the Worker's capability state has no {field}"))?;
        let value = u64::from_str_radix(value.trim(), 16)
            .with_context(|| format!("the Worker's {field} is not a capability mask"))?;
        if value != 0 {
            bail!("the Worker kept capabilities in {field}: {value:#x}");
        }
    }
    Ok(())
}

/// The guard runs only on Linux: the Worker image is Linux and its kernel is
/// where the nftables policy applies.
#[cfg(not(target_os = "linux"))]
fn drop_privileges() -> Result<()> {
    bail!("the Worker egress guard only runs on Linux")
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    use super::wait_bounded;
    use super::{DROPPED_IPV4, DROPPED_IPV6, EgressPolicy, cleaned_command, enforce, ipv4_gateway};
    use std::cell::Cell;
    use std::net::{IpAddr, Ipv4Addr, SocketAddr};
    #[cfg(unix)]
    use std::time::Duration;

    fn policy() -> EgressPolicy {
        EgressPolicy {
            space: vec![IpAddr::from(Ipv4Addr::new(172, 27, 0, 3))],
            space_port: 7337,
            gateway: Some(Ipv4Addr::new(172, 27, 0, 1)),
        }
    }

    #[test]
    fn the_policy_allows_loopback_dns_and_the_space_before_it_drops_private_ranges() {
        let rules = policy().render();

        for required in [
            "table inet neha_worker_egress",
            "type filter hook output priority 0; policy accept;",
            "oifname \"lo\" accept",
            "ct state established,related accept",
            "ip daddr 127.0.0.11 udp dport 53 accept",
            "ip daddr 127.0.0.11 tcp dport 53 accept",
            "ip daddr 172.27.0.3 tcp dport 7337 accept",
        ] {
            assert!(
                rules.contains(required),
                "{required:?} is missing:\n{rules}"
            );
        }
        let space = rules
            .find("ip daddr 172.27.0.3 tcp dport 7337 accept")
            .expect("the Space allow rule");
        for cidr in DROPPED_IPV4 {
            let position = rules
                .find(&format!("ip daddr {cidr} drop"))
                .unwrap_or_else(|| panic!("{cidr} is not dropped:\n{rules}"));
            assert!(
                space < position,
                "the Space allow rule must precede the {cidr} drop"
            );
        }
        assert!(
            rules.contains("ip daddr 172.27.0.1 drop"),
            "the container gateway is not dropped:\n{rules}"
        );
        for cidr in DROPPED_IPV6 {
            assert!(
                rules.contains(&format!("ip6 daddr {cidr} drop")),
                "{cidr} is not dropped:\n{rules}"
            );
        }
    }

    #[test]
    fn an_ipv6_space_address_gets_an_ipv6_allow_rule() {
        let policy = EgressPolicy {
            space: vec!["2001:db8::2".parse().unwrap()],
            space_port: 7337,
            gateway: None,
        };
        let rules = policy.render();
        assert!(
            rules.contains("ip6 daddr 2001:db8::2 tcp dport 7337 accept"),
            "{rules}"
        );
        assert!(!rules.contains("ip daddr 2001:db8::2"), "{rules}");
    }

    #[test]
    fn a_missing_gateway_adds_no_gateway_rule() {
        let policy = EgressPolicy {
            gateway: None,
            ..policy()
        };
        assert!(!policy.render().contains("drop\n    ip daddr 172.27.0.1"));
    }

    #[test]
    fn the_default_gateway_is_read_from_the_route_table() {
        // A real `/proc/net/route` excerpt: little-endian hex bytes AC 11 00
        // 01 are 172.17.0.1.
        let routes = "\
Iface\tDestination\tGateway \tFlags\tRefCnt\tUse\tMetric\tMask\t\tMTU\tWindow\tIRTT
eth0\t00000000\t010011AC\t0003\t0\t0\t0\t00000000\t0\t0\t0
eth0\t000011AC\t00000000\t0001\t0\t0\t0\t0000FFFF\t0\t0\t0
";
        assert_eq!(ipv4_gateway(routes), Some(Ipv4Addr::new(172, 17, 0, 1)));
        assert_eq!(ipv4_gateway("Iface\tDestination\n"), None);
        assert_eq!(
            ipv4_gateway("eth0\t00000000\t00000000\t0003\n"),
            None,
            "a default route without a gateway names no host address"
        );
    }

    /// The guard never hands the Worker's credential or Space URL to a child
    /// process: `nft` needs only `PATH`.
    #[test]
    fn the_nft_child_gets_a_clean_environment() {
        // Spawn a child that prints its real environment: `get_envs` on the
        // builder cannot show what the process actually receives.
        let output = cleaned_command(std::path::Path::new("env"))
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .output()
            .expect("the image has env");
        let text = String::from_utf8_lossy(&output.stdout);
        let mut names: Vec<&str> = text
            .lines()
            .filter_map(|line| line.split_once('=').map(|(name, _)| name))
            .collect();
        names.sort_unstable();
        assert_eq!(
            names,
            ["PATH"],
            "the guard passes only PATH to its child: {text}"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn bundled_nft_never_uses_the_business_image_path() {
        use std::os::unix::fs::PermissionsExt as _;

        let dir = tempfile::tempdir().unwrap();
        let worker = dir.path().join("neha-worker");
        let nft = dir.path().join("nft");
        let hostile = dir.path().join("hostile");
        std::fs::create_dir(&hostile).unwrap();
        for (program, code) in [(&nft, 0), (&hostile.join("nft"), 1)] {
            std::fs::write(program, format!("#!/bin/sh\nexit {code}\n")).unwrap();
            std::fs::set_permissions(program, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        // A writable mount is never a valid bundle, even with executable bits.
        assert!(super::bundled_tool(&nft).is_err());
        let program = super::nft_program(&worker).unwrap();
        assert_eq!(program, nft);
        let mut command = cleaned_command(&program);
        assert!(command.get_envs().next().is_none());
        assert!(command.env("PATH", hostile).status().unwrap().success());
        std::fs::remove_file(&nft).unwrap();
        let missing = super::nft_program(&worker).unwrap();
        assert_eq!(missing, nft);
        assert!(super::bundled_tool(&missing).is_err());
    }

    /// A hung `nft` is killed at the deadline and reported as a failed guard;
    /// the caller then exits before the daemon can start.
    #[cfg(unix)]
    #[test]
    fn a_hung_nft_is_killed_and_fails_the_guard() {
        let mut child = std::process::Command::new("sleep")
            .arg("60")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("a shell to hang");
        let started = std::time::Instant::now();
        let error = wait_bounded(&mut child, Duration::from_millis(100))
            .expect_err("a hung nft must fail the guard");
        assert!(error.to_string().contains("did not answer"), "{error}");
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "the guard waited for the hung child"
        );
        assert!(
            child.try_wait().expect("a reaped child").is_some(),
            "the hung nft must be reaped"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_finished_nft_answers_before_the_deadline() {
        let mut child = std::process::Command::new("true")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("a shell to exit");
        let status =
            wait_bounded(&mut child, Duration::from_secs(2)).expect("a finished nft answers");
        assert!(status.success());
    }

    #[test]
    fn a_guard_failure_never_drops_privileges_or_starts_the_worker() {
        let dropped = Cell::new(false);
        let error = enforce(
            "space",
            7337,
            |_, _| Ok(vec![SocketAddr::from((Ipv4Addr::new(172, 27, 0, 3), 7337))]),
            || Ok(Some(Ipv4Addr::new(172, 27, 0, 1))),
            |_rules| anyhow::bail!("nft is broken"),
            || {
                dropped.set(true);
                Ok(())
            },
        )
        .expect_err("a rejected ruleset is a failed start");
        assert!(
            error.to_string().contains("rules were not installed"),
            "{error}"
        );
        assert!(
            !dropped.get(),
            "privileges must not drop after a failed guard"
        );
    }

    #[test]
    fn an_untraceable_space_or_gateway_fails_closed() {
        let dropped = Cell::new(false);
        let error = enforce(
            "space",
            7337,
            |_, _| {
                Err(std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    "no such host",
                ))
            },
            || Ok(None),
            |_| Ok(()),
            || {
                dropped.set(true);
                Ok(())
            },
        )
        .expect_err("a Space the guard cannot resolve is a failed start");
        assert!(error.to_string().contains("cannot resolve"), "{error}");
        assert!(!dropped.get());

        let error = enforce(
            "space",
            7337,
            |_, _| Ok(vec![SocketAddr::from((Ipv4Addr::new(172, 27, 0, 3), 7337))]),
            || {
                Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "the route table is unreadable",
                ))
            },
            |_| Ok(()),
            || {
                dropped.set(true);
                Ok(())
            },
        )
        .expect_err("a guard that cannot read the gateway must not drop");
        assert!(error.to_string().contains("gateway"), "{error}");
        assert!(!dropped.get());
    }

    #[test]
    fn a_complete_guard_installs_the_rules_and_drops_before_the_worker_starts() {
        let order = std::cell::RefCell::new(Vec::new());
        enforce(
            "space",
            7337,
            |_, _| Ok(vec![SocketAddr::from((Ipv4Addr::new(172, 27, 0, 3), 7337))]),
            || Ok(Some(Ipv4Addr::new(172, 27, 0, 1))),
            |rules| {
                assert!(rules.contains("ip daddr 172.27.0.3 tcp dport 7337 accept"));
                order.borrow_mut().push("nft");
                Ok(())
            },
            || {
                order.borrow_mut().push("drop");
                Ok(())
            },
        )
        .expect("the guard runs");
        assert_eq!(*order.borrow(), ["nft", "drop"]);
    }
}
