//! A desktop Stop must put up the key the remote owner still holds.

use super::*;
use futures_util::{SinkExt as _, StreamExt as _};
use serde_json::{Value, json};
use tokio::io::AsyncBufReadExt as _;
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::{WebSocketStream, tungstenite::Message};
use x11rb::connection::Connection as _;
use x11rb::protocol::xproto::{
    AtomEnum, ConnectionExt as _, CreateWindowAux, InputFocus, PropMode, WindowClass,
};
use x11rb::wrapper::ConnectionExt as _;

async fn accept(peer: &TcpListener) -> WebSocketStream<TcpStream> {
    tokio_tungstenite::accept_async(peer.accept().await.unwrap().0)
        .await
        .unwrap()
}

async fn send(channel: &mut WebSocketStream<TcpStream>, frame: Value) {
    channel
        .send(Message::text(frame.to_string()))
        .await
        .unwrap();
}

async fn receive(channel: &mut WebSocketStream<TcpStream>) -> Value {
    loop {
        let frame: Value =
            serde_json::from_str(channel.next().await.unwrap().unwrap().to_text().unwrap())
                .unwrap();
        // The daemon announces its background sessions before answering, and a
        // fired watch is unsolicited metadata.
        match frame["type"].as_str() {
            Some("process_sync" | "process_watch_fired") => continue,
            _ => return frame,
        }
    }
}

#[tokio::test]
async fn stopping_the_managed_daemon_releases_a_held_key_and_disconnects_its_viewer() {
    if !local_computer_ready() || Command::new("Xvnc").arg("-help").output().is_err() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let mut display = tokio::process::Command::new("Xvnc")
        .args([
            "-displayfd",
            "1",
            "-nolisten",
            "tcp",
            "-rfbport",
            "-1",
            "-rfbunixpath",
        ])
        .arg(dir.path().join("rfb.sock"))
        .args(["-geometry", "64x48", "-depth", "24", "-noreset"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        let mut number = String::new();
        tokio::io::BufReader::new(display.stdout.take().unwrap()).read_line(&mut number).await.unwrap();
        let name = format!(":{}", number.trim().parse::<u16>().unwrap());
        let (x, screen) = x11rb::connect(Some(&name)).unwrap();
        let root = &x.setup().roots[screen];
        let window = x.generate_id().unwrap();
        x.create_window(root.root_depth, window, root.root, 0, 0, 64, 48, 0, WindowClass::INPUT_OUTPUT,
            root.root_visual, &CreateWindowAux::new().background_pixel(root.white_pixel)).unwrap();
        let pid = x.intern_atom(false, b"_NET_WM_PID").unwrap().reply().unwrap().atom;
        x.change_property32(PropMode::REPLACE, window, pid, AtomEnum::CARDINAL, &[std::process::id()]).unwrap();
        x.map_window(window).unwrap();
        x.set_input_focus(InputFocus::PARENT, window, x11rb::CURRENT_TIME).unwrap();
        let keys = || x.query_keymap().unwrap().reply().unwrap().keys;
        let idle = keys();

        let peer = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", peer.local_addr().unwrap());
        let home = dir.path().join("computer");
        std::fs::create_dir(&home).unwrap();
        std::fs::write(home.join("computer.json"), json!({"version": 2, "spaces": [{
            "space_key": origin, "space_url": origin, "computer": "0192a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5b",
            "token": "fixture", "workspace": dir.path().join("workspace")}]}).to_string()).unwrap();
        let mut daemon = tokio::process::Command::new(BIN).args(["computer", "run"])
            .env("DISPLAY", name).env("NEHA_COMPUTER_HOME", home).env("HOME", dir.path())
            .env("NEHA_DESKTOP_SPACE_URL", origin).env("NEHA_DESKTOP_STOP_ON_EOF", "1")
            .env("TOKIO_WORKER_THREADS", "1").stdin(Stdio::piped()).kill_on_drop(true).spawn().unwrap();
        let mut channel = accept(&peer).await;
        assert_eq!(receive(&mut channel).await["supports_local_control"], true);
        send(&mut channel, json!({"type":"welcome"})).await;
        send(&mut channel, json!({"type":"screen_open","session":"viewer","bot":"bot"})).await;
        let mut viewer = accept(&peer).await;
        send(&mut channel, json!({"type":"control_mode","session":"viewer","bot":"bot","controlled":true,"held":true,"generation":1})).await;
        send(&mut channel, json!({"type":"control","session":"viewer","bot":"bot","event":{"kind":"key","keysym":0xffe3,"pressed":true}})).await;
        send(&mut channel, json!({"type":"ping"})).await;
        assert_eq!(receive(&mut channel).await["type"], "pong");
        // Ping is deliberately answered off the injection worker, so Pong
        // proves the channel is responsive, not that the key has reached X.
        tokio::time::timeout(Duration::from_secs(2), async {
            while keys() == idle {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the remote Control_L press reached the display");

        drop(daemon.stdin.take());
        assert!(daemon.wait().await.unwrap().success());
        assert_eq!(keys(), idle, "Stop put the held key back up");
        while let Some(Ok(message)) = viewer.next().await {
            if message.is_close() { break; }
        }
    }).await.expect("startup and cooperative teardown finish");
    display.kill().await.unwrap();
}
