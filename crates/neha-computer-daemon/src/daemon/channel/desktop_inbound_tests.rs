use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use futures_util::StreamExt as _;
use neha::computer::DesktopPowerState;
use tokio::sync::broadcast;
use tokio_tungstenite::tungstenite::Message;

use crate::resident::Runtimes;
use crate::{DesktopSettings, Desktops, DeviceFrame, ProcessManager};
use neha_computer::local::mcp::McpHost;

use super::super::desktop_events::{DesktopInboundEvent, DesktopPowerCell};
use super::super::test_support::config as test_config;

fn config_at(workspace: PathBuf) -> super::super::Config {
    test_config(workspace)
}

async fn next_device_frame(
    ws: &mut tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
) -> DeviceFrame {
    loop {
        let message = tokio::time::timeout(Duration::from_secs(5), ws.next())
            .await
            .expect("a device frame arrives")
            .expect("the socket stays open")
            .expect("a websocket message");
        if let Message::Text(text) = message {
            return serde_json::from_str(&text).expect("a DeviceFrame");
        }
    }
}

#[test]
fn desktop_power_fact_reports_only_desktop_managed_local_computers() {
    let powered = DesktopPowerCell::new(Some(DesktopPowerState {
        keep_awake: true,
        prevent_auto_lock: false,
    }));
    assert_eq!(
        super::desktop_power_fact(false, true, &powered),
        Some(DesktopPowerState {
            keep_awake: true,
            prevent_auto_lock: false,
        })
    );
    let absent = DesktopPowerCell::new(None);
    assert_eq!(
        super::desktop_power_fact(false, true, &absent),
        Some(DesktopPowerState::default())
    );
    assert_eq!(super::desktop_power_fact(true, true, &powered), None);
    assert_eq!(super::desktop_power_fact(false, false, &powered), None);
}

#[tokio::test]
async fn an_unlock_event_probes_immediately_and_carries_the_latest_power_fact() {
    let workspace = tempfile::tempdir().expect("a temporary workspace");
    let config = config_at(workspace.path().to_path_buf());
    let (inbound, _) = broadcast::channel::<DesktopInboundEvent>(8);
    let sender = inbound.clone();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a listening socket");
    let address = listener.local_addr().expect("a bound address");
    let server_config = config.clone();
    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.expect("a test connection");
        let socket =
            tokio_tungstenite::accept_async(tokio_tungstenite::MaybeTlsStream::Plain(stream))
                .await
                .expect("the test channel upgrades");
        let (stop, _) = tokio::sync::watch::channel(false);
        let processes = Arc::new(ProcessManager::with_scope("desktop-inbound-test"));
        let mcp = Arc::new(McpHost::from_config(
            PathBuf::new(),
            neha_computer::local::mcp::McpConfig::default(),
        ));
        super::serve_channel(super::ChannelDeps {
            config: &server_config,
            hidden: &[],
            denied: &[],
            worker: false,
            socket,
            runtimes: Runtimes::default(),
            processes,
            local_apps: Arc::new(crate::screen_backend::LocalApps::default()),
            local_control: false,
            stop,
            machine: None,
            screen_input: None,
            desktops_override: Some(Arc::new(Desktops::new(
                server_config.workspace.clone(),
                DesktopSettings::default(),
            ))),
            mcp,
            active_workspace: Arc::new(std::sync::RwLock::new(server_config.workspace.clone())),
            workspace_history: Arc::new(std::sync::Mutex::new(HashSet::new())),
            workspace_store: None,
            work: Arc::new(super::super::work::WorkTracker::default()),
            space_channel_version: Some(super::CHANNEL_VERSION),
            timings: super::ChannelTimings::default(),
            computer_home: None,
            desktop_managed: true,
            desktop_inbound: Some(inbound),
            desktop_power: DesktopPowerCell::new(Some(DesktopPowerState::default())),
        })
        .await
    });
    let (mut client, _) = tokio_tungstenite::connect_async(format!("ws://{address}"))
        .await
        .expect("the test client connects");
    // The greeting is sent by the connection loop before serve_channel; the
    // channel's first frame is the background session sync.
    let first = next_device_frame(&mut client).await;
    assert!(
        matches!(first, DeviceFrame::ProcessSync { .. }),
        "{first:?}"
    );

    sender
        .send(DesktopInboundEvent::DesktopPower {
            keep_awake: true,
            prevent_auto_lock: true,
        })
        .expect("the desktop power event is delivered");
    let powered = next_device_frame(&mut client).await;
    assert!(
        matches!(
            powered,
            DeviceFrame::Permissions {
                desktop_power: Some(DesktopPowerState {
                    keep_awake: true,
                    prevent_auto_lock: true,
                }),
                ..
            }
        ),
        "{powered:?}"
    );

    // Unlocking and locking each trigger an immediate probe without
    // waiting for the Space's next permission query or heartbeat.
    for event in [
        DesktopInboundEvent::DesktopUnlocked,
        DesktopInboundEvent::DesktopLocked,
    ] {
        sender.send(event).expect("the session event is delivered");
        let probed = next_device_frame(&mut client).await;
        assert!(
            matches!(
                probed,
                DeviceFrame::Permissions {
                    desktop_power: Some(DesktopPowerState {
                        keep_awake: true,
                        prevent_auto_lock: true,
                    }),
                    ..
                }
            ),
            "{probed:?}"
        );
    }

    let _ = client.close(None).await;
    server.abort();
    let _ = server.await;
}

#[cfg(unix)]
#[tokio::test]
async fn an_unlock_during_a_probe_still_probes_again() {
    use std::os::unix::fs::PermissionsExt as _;

    use sha2::{Digest as _, Sha256};

    let workspace = tempfile::tempdir().expect("a temporary workspace");
    let config = config_at(workspace.path().to_path_buf());
    let driver_root = tempfile::tempdir().expect("a temporary driver root");
    let marker = driver_root.path().join("probe-started");
    let release = driver_root.path().join("probe-release");
    let install = driver_root.path().join("agent-desktop/1.4.1");
    std::fs::create_dir_all(&install).expect("the fake driver directory");
    let script = format!(
        "#!/bin/sh\nset -eu\nif [ \"$1\" != \"status\" ]; then exit 2; fi\ntouch \"{}\"\ni=0\nwhile [ ! -e \"{}\" ] && [ \"$i\" -lt 500 ]; do sleep 0.01; i=$((i+1)); done\nprintf '{{\"version\":\"2.7\",\"ok\":true,\"command\":\"status\",\"data\":{{\"version\":\"1.4.1\",\"platform\":\"{}\",\"permissions\":{{\"accessibility\":{{\"state\":\"granted\"}}}},\"supported_surfaces\":[\"window\"]}}}}\\n'\n",
        marker.display(),
        release.display(),
        std::env::consts::OS,
    );
    let helper = if cfg!(target_os = "macos") {
        "agent-desktop-macos-helper"
    } else {
        "agent-desktop-linux-clipboard-owner"
    };
    let mut receipt = String::new();
    for (name, bytes) in [
        ("agent-desktop", script.as_str()),
        (helper, "unused helper"),
    ] {
        let path = install.join(name);
        std::fs::write(&path, bytes).expect("the fake driver file");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700))
            .expect("an executable fake driver");
        let hash: String = Sha256::digest(bytes.as_bytes())
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        receipt.push_str(&format!("{hash}  {name}\n"));
    }
    std::fs::write(install.join("SHA256SUMS"), receipt).expect("the fake driver receipt");

    let (inbound, _) = broadcast::channel::<DesktopInboundEvent>(8);
    let sender = inbound.clone();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a listening socket");
    let address = listener.local_addr().expect("a bound address");
    let server_config = config.clone();
    let server_root = driver_root.path().to_path_buf();
    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.expect("a test connection");
        let socket =
            tokio_tungstenite::accept_async(tokio_tungstenite::MaybeTlsStream::Plain(stream))
                .await
                .expect("the test channel upgrades");
        let (stop, _) = tokio::sync::watch::channel(false);
        let processes = Arc::new(ProcessManager::with_scope("desktop-reprobe-test"));
        let mcp = Arc::new(McpHost::from_config(
            PathBuf::new(),
            neha_computer::local::mcp::McpConfig::default(),
        ));
        super::serve_channel(super::ChannelDeps {
            config: &server_config,
            hidden: &[],
            denied: &[],
            worker: false,
            socket,
            runtimes: Runtimes::default(),
            processes,
            local_apps: Arc::new(crate::screen_backend::LocalApps::new(&server_root)),
            local_control: false,
            stop,
            machine: None,
            screen_input: None,
            desktops_override: Some(Arc::new(Desktops::new(
                server_config.workspace.clone(),
                DesktopSettings::default(),
            ))),
            mcp,
            active_workspace: Arc::new(std::sync::RwLock::new(server_config.workspace.clone())),
            workspace_history: Arc::new(std::sync::Mutex::new(HashSet::new())),
            workspace_store: None,
            work: Arc::new(super::super::work::WorkTracker::default()),
            space_channel_version: Some(super::CHANNEL_VERSION),
            timings: super::ChannelTimings::default(),
            computer_home: None,
            desktop_managed: true,
            desktop_inbound: Some(inbound),
            desktop_power: DesktopPowerCell::new(Some(DesktopPowerState::default())),
        })
        .await
    });
    let (mut client, _) = tokio_tungstenite::connect_async(format!("ws://{address}"))
        .await
        .expect("the test client connects");
    let first = next_device_frame(&mut client).await;
    assert!(
        matches!(first, DeviceFrame::ProcessSync { .. }),
        "{first:?}"
    );

    sender
        .send(DesktopInboundEvent::DesktopUnlocked)
        .expect("the unlock event is delivered");
    tokio::time::timeout(Duration::from_secs(5), async {
        while !marker.exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the first probe starts");
    sender
        .send(DesktopInboundEvent::DesktopUnlocked)
        .expect("the unlock during the probe is delivered");
    // Give the reader a turn to consume the queued event while the probe
    // waits for the release file.
    tokio::time::sleep(Duration::from_millis(100)).await;
    std::fs::write(&release, b"release").expect("the probe release");
    for expected in 1..=2 {
        let probed = next_device_frame(&mut client).await;
        assert!(
            matches!(probed, DeviceFrame::Permissions { .. }),
            "probe {expected} answered with {probed:?}"
        );
    }

    let _ = client.close(None).await;
    server.abort();
    let _ = server.await;
}
