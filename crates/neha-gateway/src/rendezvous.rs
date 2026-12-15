//! Rendezvous hashing for cold-Space placement.

use std::net::SocketAddr;

use sha1::{Digest, Sha1};

use crate::directory::ClusterNode;

/// Selects the highest-scoring healthy, non-draining Pod in `compute_pool` for
/// one Space.
#[must_use]
pub fn select<'a>(
    space_id: &str,
    compute_pool: &str,
    nodes: &'a [ClusterNode],
) -> Option<&'a ClusterNode> {
    nodes
        .iter()
        .filter(|node| !node.draining && node.compute_pool == compute_pool)
        .max_by(|left, right| {
            score(space_id, left.addr)
                .cmp(&score(space_id, right.addr))
                .then_with(|| left.addr.cmp(&right.addr))
        })
}

/// Computes `SHA1(space_id || NUL || pod_addr)` as the rendezvous score.
#[must_use]
pub fn score(space_id: &str, addr: SocketAddr) -> [u8; 20] {
    let mut hasher = Sha1::new();
    hasher.update(space_id.as_bytes());
    hasher.update(b"\0");
    hasher.update(addr.to_string().as_bytes());
    hasher.finalize().into()
}

#[cfg(test)]
mod tests {
    use super::{score, select};
    use crate::directory::ClusterNode;
    use std::net::SocketAddr;
    use uuid::Uuid;

    fn node(addr: &str, draining: bool) -> ClusterNode {
        ClusterNode {
            pod_id: Uuid::new_v4(),
            addr: addr.parse::<SocketAddr>().unwrap(),
            draining,
            compute_pool: "default".to_owned(),
        }
    }

    #[test]
    fn highest_sha1_score_wins_and_draining_nodes_are_excluded() {
        let nodes = vec![
            node("10.0.0.1:7337", false),
            node("10.0.0.2:7337", false),
            node("10.0.0.3:7337", true),
        ];
        let selected = select("01890a5d-ac96-774b-bcce-b302099a8057", "default", &nodes).unwrap();
        let expected = nodes
            .iter()
            .filter(|node| !node.draining)
            .max_by_key(|node| score("01890a5d-ac96-774b-bcce-b302099a8057", node.addr))
            .unwrap();
        assert_eq!(selected.addr, expected.addr);
        assert_ne!(selected.addr, nodes[2].addr);
    }

    #[test]
    fn selection_stays_inside_the_requested_compute_pool() {
        let mut pool_b = node("10.0.0.9:7337", false);
        pool_b.compute_pool = "pool-b".to_owned();
        let nodes = vec![node("10.0.0.1:7337", false), pool_b];
        let selected = select("space-id", "default", &nodes).unwrap();
        assert_eq!(selected.compute_pool, "default");
        assert_eq!(selected.addr.to_string(), "10.0.0.1:7337");
        assert!(select("space-id", "pool-a", &nodes).is_none());
    }

    #[test]
    fn score_is_sha1_over_space_id_nul_and_address() {
        use sha1::{Digest, Sha1};
        let mut hasher = Sha1::new();
        hasher.update(b"space-id\0");
        hasher.update(b"10.0.0.1:7337");
        assert_eq!(
            score("space-id", "10.0.0.1:7337".parse().unwrap()),
            hasher.finalize().as_slice()
        );
    }
}
