//! Interface-name based filtering of endpoint hints.
//!
//! iroh 1.7 has no hook that excludes interfaces from its local-address
//! discovery: `Endpoint::addr()` reports every address netwatch knows about,
//! including container bridges. Neha owns the hint boundary instead: take the
//! endpoint's address, drop IPs owned by `docker*` / `br-*` / `veth*`
//! interfaces (and interfaces that are down), then encode the survivors into
//! the connect code. Relay URLs and other transport addresses are kept.

use std::net::IpAddr;

use iroh::{EndpointAddr, TransportAddr};

/// Interface-name prefixes excluded from LAN hints.
pub const VIRTUAL_INTERFACE_PREFIXES: &[&str] = &["docker", "br-", "veth"];

/// Returns whether an interface name belongs to a container or virtual bridge.
#[must_use]
pub fn is_virtual_interface(name: &str) -> bool {
    VIRTUAL_INTERFACE_PREFIXES
        .iter()
        .any(|prefix| name.starts_with(prefix))
}

/// One locally visible interface, as read from `netwatch`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalInterface {
    /// Operating-system interface name, such as `eth0` or `docker0`.
    pub name: String,
    /// Whether the interface is up.
    pub up: bool,
    /// Addresses assigned to the interface.
    pub addrs: Vec<IpAddr>,
}

/// Reads the current interface table once.
///
/// `netwatch::interfaces::State::new` performs a one-shot platform query; the
/// continuous watcher used by iroh itself is `netwatch::netmon::Monitor`.
pub async fn local_interfaces() -> Vec<LocalInterface> {
    let state = netwatch::interfaces::State::new().await;
    let mut interfaces: Vec<LocalInterface> = state
        .interfaces
        .values()
        .map(|iface| LocalInterface {
            name: iface.name().to_string(),
            up: iface.is_up(),
            addrs: iface.addrs().map(|net| net.addr()).collect(),
        })
        .collect();
    interfaces.sort_by(|a, b| a.name.cmp(&b.name));
    interfaces
}

/// Drops IP hints that belong to a down or virtual interface.
///
/// Relay, custom and every other IP hint whose address is not owned by a
/// filtered interface stay untouched. The input order is not preserved by
/// [`EndpointAddr`], which stores a sorted set of transports.
#[must_use]
pub fn filter_hints(addr: EndpointAddr, interfaces: &[LocalInterface]) -> EndpointAddr {
    let blocked: Vec<IpAddr> = interfaces
        .iter()
        .filter(|iface| !iface.up || is_virtual_interface(&iface.name))
        .flat_map(|iface| iface.addrs.iter().copied())
        .collect();
    let addrs = addr.addrs.into_iter().filter(|transport| match transport {
        TransportAddr::Ip(socket) => !blocked.contains(&socket.ip()),
        _ => true,
    });
    EndpointAddr::from_parts(addr.id, addrs)
}

/// Reads the current interface table and filters `addr` with it.
pub async fn filter_hints_current(addr: EndpointAddr) -> EndpointAddr {
    let interfaces = local_interfaces().await;
    filter_hints(addr, &interfaces)
}

#[cfg(test)]
mod tests {
    use super::*;
    use iroh::{EndpointId, RelayUrl};

    fn id() -> EndpointId {
        EndpointId::from_bytes(&[1_u8; 32]).unwrap()
    }

    fn iface(name: &str, up: bool, addr: &str) -> LocalInterface {
        LocalInterface {
            name: name.to_string(),
            up,
            addrs: vec![addr.parse().unwrap()],
        }
    }

    #[test]
    fn drops_docker_br_and_veth_hints_but_keeps_lan_and_relay() {
        let interfaces = vec![
            iface("docker0", true, "172.17.0.1"),
            iface("br-abcdef", true, "172.18.0.1"),
            iface("veth1234", true, "169.254.1.1"),
            iface("wlan0", true, "192.168.1.20"),
            iface("eth0", false, "10.0.0.5"),
        ];
        let relay: RelayUrl = "https://p2p.example.com".parse().unwrap();
        let addr = EndpointAddr::from_parts(
            id(),
            [
                TransportAddr::Ip("172.17.0.1:4000".parse().unwrap()),
                TransportAddr::Ip("172.18.0.1:4000".parse().unwrap()),
                TransportAddr::Ip("169.254.1.1:4000".parse().unwrap()),
                TransportAddr::Ip("10.0.0.5:4000".parse().unwrap()),
                TransportAddr::Ip("192.168.1.20:4000".parse().unwrap()),
                TransportAddr::Relay(relay),
            ],
        );
        let filtered = filter_hints(addr, &interfaces);
        let ips: Vec<_> = filtered.ip_addrs().copied().collect();
        assert_eq!(ips, vec!["192.168.1.20:4000".parse().unwrap()]);
        assert_eq!(filtered.relay_urls().count(), 1);
        assert_eq!(filtered.id, id());
    }

    #[test]
    fn keeps_loopback_tailscale_and_unknown_interface_addresses() {
        let interfaces = vec![iface("docker0", true, "172.17.0.1")];
        let addr = EndpointAddr::from_parts(
            id(),
            [
                TransportAddr::Ip("127.0.0.1:4000".parse().unwrap()),
                TransportAddr::Ip("100.100.1.2:4000".parse().unwrap()),
                TransportAddr::Ip("172.17.0.1:4000".parse().unwrap()),
            ],
        );
        let filtered = filter_hints(addr, &interfaces);
        let ips: Vec<_> = filtered.ip_addrs().copied().collect();
        assert_eq!(
            ips,
            vec![
                "100.100.1.2:4000".parse().unwrap(),
                "127.0.0.1:4000".parse().unwrap()
            ]
        );
    }

    #[tokio::test]
    async fn local_interfaces_returns_a_sorted_table() {
        let interfaces = local_interfaces().await;
        let names: Vec<&str> = interfaces.iter().map(|iface| iface.name.as_str()).collect();
        let mut sorted = names.clone();
        sorted.sort_unstable();
        assert_eq!(names, sorted);
    }
}
