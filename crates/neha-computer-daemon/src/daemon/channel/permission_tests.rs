use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::{mpsc, watch};

use crate::daemon::test_support::{
    config, empty_runtimes, execute_frame as execute_test_frame,
    execute_worker_frame as execute_test_worker_frame,
};
use crate::{ActionStatus, DeviceFrame, HostFrame, ToolOutput};
use neha_computer::channel::PlatformPermission;

use super::{permission_refresh_due, queue_answer, spawn_permission_refresh};

fn permissions(state: &str) -> Vec<PlatformPermission> {
    vec![PlatformPermission {
        kind: "accessibility".to_owned(),
        state: state.to_owned(),
    }]
}

async fn next_frame(queued: &mut mpsc::Receiver<(String, usize)>) -> DeviceFrame {
    let (text, _) = tokio::time::timeout(Duration::from_secs(1), queued.recv())
        .await
        .expect("a frame is queued")
        .expect("the answer queue is open");
    serde_json::from_str(&text).expect("a queued frame is a DeviceFrame")
}

#[tokio::test]
async fn a_permission_request_without_a_driver_answers_a_readable_failure() {
    let temp = tempfile::tempdir().unwrap();
    let config = config(temp.path().join("workspace"));
    let runtimes = empty_runtimes();
    let current = Mutex::new(None);
    let answer = execute_test_frame(
        &config,
        &[],
        &[],
        &runtimes,
        &current,
        HostFrame::PermissionRequest {
            id: 7,
            permission: "accessibility".to_owned(),
            open_settings: false,
        },
    )
    .await;
    let DeviceFrame::Result {
        id,
        status,
        output,
        picture,
        ..
    } = answer
    else {
        panic!("permission request answers a Result");
    };
    assert_eq!(id, 7);
    assert_eq!(status, ActionStatus::Failed);
    assert!(picture.is_none());
    assert!(
        output.text.contains("no DSH CUA helper") && output.text.contains("grant the permission"),
        "{}",
        output.text
    );
}

#[test]
fn only_a_successful_local_permission_request_refreshes_permissions() {
    let succeeded = DeviceFrame::Result {
        id: 1,
        status: ActionStatus::Succeeded,
        output: ToolOutput::full("ok"),
        picture: None,
        ui_preview: None,
    };
    let failed = DeviceFrame::Result {
        id: 1,
        status: ActionStatus::Failed,
        output: ToolOutput::full("no"),
        picture: None,
        ui_preview: None,
    };
    let snapshot = DeviceFrame::Permissions {
        permissions: permissions("denied"),
        desktop_power: None,
    };
    assert!(permission_refresh_due(true, false, &succeeded));
    assert!(!permission_refresh_due(true, false, &failed));
    assert!(!permission_refresh_due(true, true, &succeeded));
    assert!(!permission_refresh_due(false, false, &succeeded));
    assert!(!permission_refresh_due(true, false, &snapshot));
}

#[tokio::test(start_paused = true)]
async fn a_local_permission_request_queues_its_result_then_fresh_permissions() {
    let (answers, mut queued) = mpsc::channel(8);
    let outbound = Arc::new(AtomicUsize::new(0));
    let result = DeviceFrame::Result {
        id: 7,
        status: ActionStatus::Succeeded,
        output: ToolOutput::full("opened the permission guide"),
        picture: None,
        ui_preview: None,
    };
    assert!(queue_answer(&answers, &outbound, result.clone()).await);

    let denied = permissions("denied");
    let granted = permissions("granted");
    let scripted = Arc::new(Mutex::new(VecDeque::from([
        denied.clone(),
        granted.clone(),
        granted.clone(),
        granted.clone(),
    ])));
    let probe = {
        let scripted = Arc::clone(&scripted);
        move || {
            let scripted = Arc::clone(&scripted);
            async move {
                scripted
                    .lock()
                    .unwrap()
                    .pop_front()
                    .expect("a scripted probe")
            }
        }
    };
    let (_stop, stop) = watch::channel(false);
    let mut refreshes = tokio::task::JoinSet::new();
    spawn_permission_refresh(&mut refreshes, answers, outbound, stop, probe);

    assert_eq!(next_frame(&mut queued).await, result);
    assert_eq!(
        next_frame(&mut queued).await,
        DeviceFrame::Permissions {
            permissions: denied,
            desktop_power: None,
        }
    );

    // The +2s probe sees the grant the User just made.
    tokio::time::advance(Duration::from_secs(2)).await;
    assert_eq!(
        next_frame(&mut queued).await,
        DeviceFrame::Permissions {
            permissions: granted,
            desktop_power: None,
        }
    );

    // All reported permissions are now granted, so the refresh task stops
    // early instead of running the remaining follow-up probes.
    refreshes
        .join_next()
        .await
        .expect("the refresh task")
        .unwrap();
    assert_eq!(
        scripted.lock().unwrap().len(),
        2,
        "remaining probes are skipped once all permissions are granted"
    );
    assert!(
        queued.try_recv().is_err(),
        "unchanged permissions are not re-sent"
    );
}

#[tokio::test(start_paused = true)]
async fn a_slow_permission_probe_is_ignored_without_changing_the_result() {
    let (answers, mut queued) = mpsc::channel(4);
    let outbound = Arc::new(AtomicUsize::new(0));
    let result = DeviceFrame::Result {
        id: 7,
        status: ActionStatus::Succeeded,
        output: ToolOutput::full("opened the permission guide"),
        picture: None,
        ui_preview: None,
    };
    assert!(queue_answer(&answers, &outbound, result.clone()).await);
    let (_stop, stop) = watch::channel(false);
    let mut refreshes = tokio::task::JoinSet::new();
    spawn_permission_refresh(&mut refreshes, answers, outbound, stop, || {
        std::future::pending::<Vec<PlatformPermission>>()
    });
    refreshes
        .join_next()
        .await
        .expect("the refresh task")
        .unwrap();
    assert_eq!(next_frame(&mut queued).await, result);
    assert!(
        queued.try_recv().is_err(),
        "a timed-out probe sends no permissions"
    );
}

#[tokio::test(start_paused = true)]
async fn stopping_the_channel_ends_the_permission_reprobes() {
    let (answers, mut queued) = mpsc::channel(4);
    let outbound = Arc::new(AtomicUsize::new(0));
    let probes = Arc::new(AtomicUsize::new(0));
    let probe = {
        let probes = Arc::clone(&probes);
        move || {
            let probes = Arc::clone(&probes);
            async move {
                probes.fetch_add(1, Ordering::SeqCst);
                permissions("denied")
            }
        }
    };
    let (stop_tx, stop) = watch::channel(false);
    let mut refreshes = tokio::task::JoinSet::new();
    spawn_permission_refresh(&mut refreshes, answers, outbound, stop, probe);
    assert_eq!(
        next_frame(&mut queued).await,
        DeviceFrame::Permissions {
            permissions: permissions("denied"),
            desktop_power: None,
        }
    );
    stop_tx.send_replace(true);
    refreshes
        .join_next()
        .await
        .expect("the refresh task")
        .unwrap();
    assert_eq!(
        probes.load(Ordering::SeqCst),
        1,
        "no probe runs after the channel stops"
    );
    assert!(queued.try_recv().is_err());
}

#[tokio::test]
async fn a_worker_permission_request_answers_a_failure_without_refreshing() {
    let temp = tempfile::tempdir().unwrap();
    let config = config(temp.path().join("workspace"));
    let runtimes = empty_runtimes();
    let current = Mutex::new(None);
    let answer = execute_test_worker_frame(
        &config,
        &runtimes,
        &current,
        HostFrame::PermissionRequest {
            id: 9,
            permission: "accessibility".to_owned(),
            open_settings: false,
        },
    )
    .await;
    assert!(
        matches!(
            &answer,
            DeviceFrame::Result {
                id: 9,
                status: ActionStatus::Failed,
                ..
            }
        ),
        "a worker permission request answers a failed Result: {answer:?}"
    );
    assert!(!permission_refresh_due(true, true, &answer));
}

#[tokio::test]
async fn cancelled_control_worker_during_teardown_does_not_override_clean_stop() {
    let task = tokio::spawn(async { std::future::pending::<anyhow::Result<()>>().await });
    task.abort();
    let (result, panicked) = super::joined_control_result(task.await);
    assert!(result.is_ok(), "teardown abort must not surface an error");
    assert!(!panicked);

    let (result, panicked) =
        super::joined_control_result(Ok(Err(anyhow::anyhow!("geometry failed"))));
    assert!(result.is_err());
    assert!(!panicked);

    let panic_task: tokio::task::JoinHandle<anyhow::Result<()>> = tokio::spawn(async {
        panic!("boom");
    });
    let (result, panicked) = super::joined_control_result(panic_task.await);
    assert!(result.is_err());
    assert!(panicked);
}
