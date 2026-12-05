//! A real 50 MiB upload samples the Gateway child's RSS while bytes flow.

use std::io::Write as _;
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::response::IntoResponse;
use axum::response::Response;
use bytes::Bytes;
use futures_util::StreamExt;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt as _, BufReader};
use tokio::process::Command;

use crate::support::*;

const TOTAL_BYTES: usize = 50 * 1024 * 1024;
const CHUNK_BYTES: usize = 64 * 1024;
const CHUNK: &[u8; CHUNK_BYTES] = &[7_u8; CHUNK_BYTES];
const CHILD_ENV: &str = "NEHA_GATEWAY_RSS_CHILD";

#[tokio::test(flavor = "multi_thread")]
async fn a_fifty_mib_upload_keeps_gateway_rss_bounded() {
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "streaming::rss_child", "--nocapture"])
        .env(CHILD_ENV, "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    let mut stderr = child.stderr.take().unwrap();
    let ready = tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let mut line = String::new();
            if stdout.read_line(&mut line).await.unwrap() == 0 {
                panic!("the RSS child exited before readiness");
            }
            if line.starts_with("READY ") {
                break line;
            }
        }
    })
    .await
    .expect("the RSS child started");
    let addr: std::net::SocketAddr = ready
        .trim()
        .strip_prefix("READY ")
        .expect("the child printed its Gateway address")
        .parse()
        .unwrap();
    let pid = child.id().unwrap();
    let client = reqwest::Client::new();
    client
        .post(format!("http://{addr}/api/chats/chat/files"))
        .header("host", "space.neha.example")
        .body(Bytes::from_static(b"warmup"))
        .send()
        .await
        .unwrap();
    let baseline = rss_kib(pid);
    let stop = Arc::new(AtomicBool::new(false));
    let sampler_stop = Arc::clone(&stop);
    let sampler = std::thread::spawn(move || {
        let mut peak = baseline;
        while !sampler_stop.load(Ordering::SeqCst) {
            peak = peak.max(rss_kib(pid));
            std::thread::sleep(Duration::from_millis(2));
        }
        peak
    });
    let body = reqwest::Body::wrap_stream(
        futures_util::stream::repeat(Ok::<_, std::convert::Infallible>(Bytes::from_static(CHUNK)))
            .take(TOTAL_BYTES / CHUNK_BYTES)
            .then(|item| async move {
                tokio::time::sleep(Duration::from_millis(2)).await;
                item
            }),
    );
    let response = client
        .post(format!("http://{addr}/api/chats/chat/files"))
        .header("host", "space.neha.example")
        .body(body)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.text().await.unwrap(), TOTAL_BYTES.to_string());
    stop.store(true, Ordering::SeqCst);
    let peak = sampler.join().unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"STOP\n")
        .await
        .unwrap();
    let status = tokio::time::timeout(Duration::from_secs(10), child.wait())
        .await
        .expect("the RSS child stopped")
        .unwrap();
    let mut errors = String::new();
    stderr.read_to_string(&mut errors).await.unwrap();
    assert!(status.success(), "RSS child failed: {errors}");
    println!(
        "50 MiB streaming RSS: baseline={baseline} KiB peak={peak} KiB delta={} KiB",
        peak.saturating_sub(baseline)
    );
    assert!(
        peak.saturating_sub(baseline) < 16 * 1024,
        "the Gateway retained request bytes: baseline={baseline} KiB peak={peak} KiB"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn rss_child() {
    if std::env::var(CHILD_ENV).as_deref() != Ok("1") {
        return;
    }
    let backend = server(Router::new().fallback(discard_upload)).await;
    let snapshot = snapshot(
        vec![node(backend.addr, false)],
        vec![placement(SPACE.parse().unwrap(), Some(backend.addr))],
    );
    let (gateway, _directory, _roots) = gateway(vec![], snapshot).await;
    println!("READY {}", gateway.addr);
    std::io::stdout().flush().unwrap();
    tokio::task::spawn_blocking(|| {
        let mut line = String::new();
        std::io::stdin().read_line(&mut line).unwrap();
    })
    .await
    .unwrap();
    gateway.shutdown().await;
}

async fn discard_upload(request: Request<Body>) -> Response {
    let mut bytes = 0_usize;
    let mut stream = request.into_body().into_data_stream();
    while let Some(chunk) = stream.next().await {
        bytes += chunk.unwrap().len();
    }
    println!("UPLOADED {bytes}");
    bytes.to_string().into_response()
}

fn rss_kib(pid: u32) -> u64 {
    let status = std::fs::read_to_string(format!("/proc/{pid}/status")).unwrap();
    status
        .lines()
        .find_map(|line| line.strip_prefix("VmRSS:"))
        .and_then(|line| line.split_whitespace().next())
        .and_then(|value| value.parse().ok())
        .unwrap_or(0)
}
