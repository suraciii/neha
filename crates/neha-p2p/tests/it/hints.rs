//! Real-interface hint filtering: an endpoint bound to the wildcard address
//! reports container bridges, and the hint filter drops them.

use anyhow::Result;
use axum::Router;
use neha_p2p::{
    AdmissionGate, EndpointOptions, P2pServer,
    hints::{filter_hints, is_virtual_interface, local_interfaces},
};

use crate::support::identity;

#[tokio::test(flavor = "multi_thread")]
async fn wildcard_endpoint_hints_drop_virtual_interfaces_and_keep_the_rest() -> Result<()> {
    let interfaces = local_interfaces().await;
    let server = P2pServer::start(
        &identity(61),
        EndpointOptions::default(),
        Router::new(),
        AdmissionGate::allow_all(),
        None,
    )
    .await?;
    let addr = server.addr();
    let raw_count = addr.ip_addrs().count();
    let filtered = filter_hints(addr, &interfaces);
    let kept_count = filtered.ip_addrs().count();
    assert!(
        kept_count <= raw_count,
        "filtering must not invent hints ({kept_count} > {raw_count})"
    );
    for socket in filtered.ip_addrs() {
        let belongs_to_filtered_interface = interfaces.iter().any(|iface| {
            (!iface.up || is_virtual_interface(&iface.name)) && iface.addrs.contains(&socket.ip())
        });
        assert!(
            !belongs_to_filtered_interface,
            "filtered hint {} still belongs to a virtual or down interface",
            socket.ip()
        );
    }
    assert_eq!(filtered.relay_urls().count(), 0);
    server.shutdown().await?;
    Ok(())
}
