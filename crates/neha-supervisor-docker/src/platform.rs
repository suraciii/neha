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
/// A Linux Worker joins the Supervisor's dedicated bridge network, and the
/// bridge binds that network's gateway. On macOS the engine proxies
/// `host.docker.internal` to the host's loopback, so the bridge binds only
/// `127.0.0.1`. An explicit bind address from the command line wins when it is
/// a local address; [`crate::config::Config::validate`] refuses a wildcard or
/// public one.
pub fn bridge_plan(
    platform: Platform,
    network: &str,
    gateway: Option<IpAddr>,
    requested_bind: Option<IpAddr>,
) -> Result<BridgePlan, String> {
    match platform {
        Platform::MacOs | Platform::Desktop => {
            let bind = requested_bind.unwrap_or(IpAddr::from([127, 0, 0, 1]));
            Ok(BridgePlan {
                bind,
                network: "bridge".to_owned(),
                extra_hosts: vec!["host.docker.internal:host-gateway".to_owned()],
            })
        }
        Platform::Linux => {
            let gateway = gateway.ok_or_else(|| {
                format!(
                    "the Docker network {network:?} reported no gateway; create it with a bridge driver or remove it so the Supervisor can"
                )
            })?;
            let bind = requested_bind.unwrap_or(gateway);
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
    fn an_explicit_bind_wins_on_both_platforms() {
        let bind = "127.0.0.1".parse().unwrap();
        let mac = bridge_plan(Platform::MacOs, "unused", None, Some(bind)).unwrap();
        assert_eq!(mac.bind, bind);
        let linux = bridge_plan(
            Platform::Linux,
            "neha-local-workers",
            Some("172.29.0.1".parse().unwrap()),
            Some(bind),
        )
        .unwrap();
        assert_eq!(linux.bind, bind);
        assert_eq!(
            linux.extra_hosts,
            vec!["host.docker.internal:172.29.0.1".to_owned()]
        );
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
