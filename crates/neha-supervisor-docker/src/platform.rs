//! Where the bridge listens and how a container reaches it.
//!
//! The Worker reaches the bridge as `host.docker.internal`. On macOS (and
//! Docker Desktop on Windows) the engine maps that name to the host through
//! `host-gateway`; on Linux the name must point at the custom bridge network's
//! gateway because `host-gateway` names the default `docker0` gateway, which is
//! not where the bridge listens.

use std::net::IpAddr;

/// The host platforms the Supervisor runs on.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Platform {
    /// macOS: Docker Desktop, OrbStack, Colima, or Rancher Desktop.
    MacOs,
    /// Linux: a native Docker Engine.
    Linux,
    /// Windows and anything else: Docker Desktop maps `host-gateway`.
    Desktop,
}

/// The platform this binary runs on.
#[must_use]
pub const fn current() -> Platform {
    if cfg!(target_os = "macos") {
        Platform::MacOs
    } else if cfg!(target_os = "linux") {
        Platform::Linux
    } else {
        Platform::Desktop
    }
}

/// The resolved bridge listener and the container's route to it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BridgePlan {
    /// The address the bridge binds; never a wildcard address.
    pub bind: IpAddr,
    /// The Docker network a Worker joins.
    pub network: String,
    /// Entries for the Worker's `ExtraHosts`.
    pub extra_hosts: Vec<String>,
}

/// Decides where the bridge listens and what a Worker resolves for it.
///
/// This is the one authority for the bridge address: a Worker may only reach
/// the bridge over the route the backend creates, so the allowed bind is narrow
/// and platform-specific.
///
/// - On macOS and Windows the engine proxies `host.docker.internal` to the
///   host's loopback, so the bridge binds a loopback address only. A private
///   LAN address would open the bridge — and the token it forwards — to the
///   whole network.
/// - On Linux the Worker joins the Supervisor's dedicated bridge network and
///   the bridge binds that network's gateway, the only address the Worker can
///   reach. The gateway is read from the live network, so anything else fails
///   closed.
pub fn bridge_plan(
    platform: Platform,
    network: &str,
    gateway: Option<IpAddr>,
    requested_bind: Option<IpAddr>,
) -> Result<BridgePlan, String> {
    match platform {
        Platform::MacOs | Platform::Desktop => {
            let bind = match requested_bind {
                None => IpAddr::from([127, 0, 0, 1]),
                Some(bind) if bind.is_loopback() => bind,
                Some(bind) => {
                    return Err(format!(
                        "the bridge must bind a loopback address on this platform, not {bind}; remove --bridge-bind or set it to 127.0.0.1"
                    ));
                }
            };
            Ok(BridgePlan {
                bind,
                network: "bridge".to_owned(),
                extra_hosts: vec!["host.docker.internal:host-gateway".to_owned()],
            })
        }
        Platform::Linux => {
            // The gateway is the only address the Worker can use to reach the
            // bridge, so a wildcard is no route at all. Treat it exactly like
            // a missing gateway instead of binding every interface.
            let gateway = gateway.filter(|gateway| !gateway.is_unspecified());
            let gateway = gateway.ok_or_else(|| {
                format!(
                    "the Docker network {network:?} reported no gateway a Worker can reach; create it with a bridge driver or remove it so the Supervisor can"
                )
            })?;
            let bind = match requested_bind {
                None => gateway,
                Some(bind) if bind == gateway => bind,
                Some(bind) => {
                    return Err(format!(
                        "the bridge must bind the Docker network {network:?} gateway {gateway} on Linux, not {bind}; remove --bridge-bind or set it to the gateway"
                    ));
                }
            };
            Ok(BridgePlan {
                bind,
                network: network.to_owned(),
                extra_hosts: vec![format!("host.docker.internal:{gateway}")],
            })
        }
    }
}

/// Reads the first IPv4 or IPv6 gateway from a Docker network inspect answer.
#[must_use]
pub fn gateway_from_network(value: &serde_json::Value) -> Option<IpAddr> {
    value
        .get("IPAM")?
        .get("Config")?
        .as_array()?
        .iter()
        .find_map(|entry| entry.get("Gateway")?.as_str()?.parse::<IpAddr>().ok())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn macos_uses_host_gateway_on_a_loopback_bridge() {
        let plan = bridge_plan(Platform::MacOs, "neha-local-workers", None, None).unwrap();
        assert_eq!(plan.bind, IpAddr::from([127, 0, 0, 1]));
        assert_eq!(plan.network, "bridge");
        assert_eq!(
            plan.extra_hosts,
            vec!["host.docker.internal:host-gateway".to_owned()]
        );
    }

    #[test]
    fn linux_uses_the_custom_bridge_gateway() {
        let gateway = "172.29.0.1".parse().unwrap();
        let plan = bridge_plan(Platform::Linux, "neha-local-workers", Some(gateway), None).unwrap();
        assert_eq!(plan.bind, gateway);
        assert_eq!(plan.network, "neha-local-workers");
        assert_eq!(
            plan.extra_hosts,
            vec!["host.docker.internal:172.29.0.1".to_owned()]
        );
    }

    #[test]
    fn linux_without_a_gateway_refuses_to_guess() {
        let error = bridge_plan(Platform::Linux, "neha-local-workers", None, None).unwrap_err();
        assert!(error.contains("no gateway"), "{error}");
    }

    #[test]
    fn linux_refuses_an_unspecified_gateway() {
        // `0.0.0.0` and `::` are wildcards, not the network's gateway. Binding
        // one would listen on every interface while the Worker's ExtraHosts
        // entry pointed nowhere.
        for gateway in ["0.0.0.0", "::"] {
            let gateway: IpAddr = gateway.parse().unwrap();
            let error = bridge_plan(Platform::Linux, "neha-local-workers", Some(gateway), None)
                .unwrap_err();
            assert!(error.contains("no gateway"), "{error}");
            let error = bridge_plan(
                Platform::Linux,
                "neha-local-workers",
                Some(gateway),
                Some(gateway),
            )
            .unwrap_err();
            assert!(error.contains("no gateway"), "{error}");
        }
    }

    #[test]
    fn linux_accepts_a_valid_ipv6_gateway() {
        let gateway: IpAddr = "fd00::1".parse().unwrap();
        let plan = bridge_plan(Platform::Linux, "neha-local-workers", Some(gateway), None).unwrap();
        assert_eq!(plan.bind, gateway);
        assert_eq!(
            plan.extra_hosts,
            vec!["host.docker.internal:fd00::1".to_owned()]
        );
    }

    #[test]
    fn macos_accepts_a_loopback_bind_and_refuses_every_other_address() {
        for bind in ["127.0.0.1", "::1"] {
            let bind: IpAddr = bind.parse().unwrap();
            let plan = bridge_plan(Platform::MacOs, "unused", None, Some(bind)).unwrap();
            assert_eq!(plan.bind, bind);
        }
        for bind in ["0.0.0.0", "::", "192.168.1.4", "10.0.0.2", "203.0.113.5"] {
            let bind: IpAddr = bind.parse().unwrap();
            let error = bridge_plan(Platform::MacOs, "unused", None, Some(bind)).unwrap_err();
            assert!(error.contains("loopback"), "{error}");
        }
    }

    #[test]
    fn linux_accepts_only_the_networks_live_gateway() {
        let gateway = "172.29.0.1".parse().unwrap();
        let plan = bridge_plan(
            Platform::Linux,
            "neha-local-workers",
            Some(gateway),
            Some(gateway),
        )
        .unwrap();
        assert_eq!(plan.bind, gateway);
        assert_eq!(
            plan.extra_hosts,
            vec!["host.docker.internal:172.29.0.1".to_owned()]
        );
        for bind in ["127.0.0.1", "172.29.0.2", "192.168.1.4", "0.0.0.0"] {
            let bind: IpAddr = bind.parse().unwrap();
            let error = bridge_plan(
                Platform::Linux,
                "neha-local-workers",
                Some(gateway),
                Some(bind),
            )
            .unwrap_err();
            assert!(error.contains("gateway"), "{error}");
        }
    }

    #[test]
    fn linux_without_a_gateway_refuses_any_bind() {
        let error = bridge_plan(
            Platform::Linux,
            "neha-local-workers",
            None,
            Some("127.0.0.1".parse().unwrap()),
        )
        .unwrap_err();
        assert!(error.contains("no gateway"), "{error}");
    }

    #[test]
    fn a_gateway_is_read_from_the_first_ipam_entry() {
        let network = json!({
            "Name": "neha-local-workers",
            "IPAM": {"Config": [{"Subnet": "172.29.0.0/16", "Gateway": "172.29.0.1"}]}
        });
        assert_eq!(
            gateway_from_network(&network),
            Some("172.29.0.1".parse().unwrap())
        );
        assert_eq!(gateway_from_network(&json!({"Name": "empty"})), None);
        assert_eq!(
            gateway_from_network(&json!({"IPAM": {"Config": [{"Gateway": "not-an-ip"}]}})),
            None
        );
    }
}
