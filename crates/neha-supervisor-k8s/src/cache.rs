//! Pod and Job reflectors for foreign-resource conflict detection.
//!
//! Neha's own Workers are read authoritatively by name or by label selector.
//! The reflectors exist for the objects that carry no Neha labels: a foreign
//! Pod or Job that mounts a Worker's PVC must still block a start or reset.
//! Listing the whole namespace on every operation made the API server cost grow
//! with the cluster, so the Pods and Jobs of the Supervisor's namespace are
//! mirrored in memory instead, with an index from PVC name to object name.
//!
//! A watch cache is eventually consistent and must never look fresher than it
//! is. The cache is marked synced only after a fresh list and an open watch
//! stream both succeeded. A healthy watch that reaches its normal server-side
//! timeout resumes from the last seen resource version (including watch
//! bookmarks) without clearing the bit or relisting; any watch error,
//! expiration, rapid empty EOF, relist, or `Supervisor::resync_cache` clears
//! the synced bit and wakes every waiter. Mutating operations wait for the bit
//! before they read foreign candidates, and `/readyz` reports the same bit.
//! Watch failures reconnect with a capped exponential backoff so a persistent
//! 403/500 does not spin on the API server, and a stream that keeps ending
//! immediately is treated as unhealthy rather than resumed in place.
//!
//! Residual window (accepted trade-off of PR-2 §2.1): a foreign Pod or Job
//! created after the last delivered watch event and before the next one is
//! neither in a label query nor in the cache, so it is not discovered until the
//! watch delivers it. A healthy watch makes that window milliseconds; a leader
//! resync closes it at election boundaries. The previous whole-namespace list
//! also raced with concurrent creates, and every cache candidate is re-read by
//! name before it is acted on, so deletion lag cannot create false conflicts.

use std::collections::{BTreeSet, HashMap};
use std::fmt::Debug;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use futures_util::StreamExt as _;
use k8s_openapi::api::batch::v1::Job;
use k8s_openapi::api::core::v1::Pod;
use kube::api::{Api, ListParams, ResourceExt, WatchParams};
use kube::core::{Status, WatchEvent};
use kube::runtime::reflector::{self, ObjectRef, Store};
use kube::runtime::watcher::Event;
use kube::{Client, Resource};
use serde::de::DeserializeOwned;
use tokio::sync::Notify;
use tokio::task::JoinHandle;

const PODS_READY: u8 = 1;
const JOBS_READY: u8 = 1 << 1;
const READY: u8 = PODS_READY | JOBS_READY;

/// First delay before the reflector retries a failed list or watch.
const REFLECTOR_RETRY_INITIAL: Duration = Duration::from_millis(250);
/// Upper bound of the reflector reconnect backoff.
const REFLECTOR_RETRY_MAX: Duration = Duration::from_secs(5);
/// A watch that stayed established this long resets the reconnect backoff.
const REFLECTOR_HEALTHY_WINDOW: Duration = Duration::from_secs(30);
/// Bound applied by the reflector itself to list and watch-open requests.
///
/// The reflector client leaves `read_timeout` unset so an idle watch stream is
/// not cut off by the HTTP client; these explicit bounds keep every reflector
/// request finite.
const REFLECTOR_REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
/// Server-side watch timeout; must stay below Kubernetes' 295 second limit.
const WATCH_TIMEOUT_SECS: u32 = 290;
/// Client-side idle bound used when the server does not close the watch.
const WATCH_IDLE_TIMEOUT: Duration = Duration::from_secs(295);

/// Returns the PVC claim names mounted by a Pod.
pub(crate) fn pod_claim_names(pod: &Pod) -> Vec<String> {
    pod.spec
        .as_ref()
        .map(|spec| {
            spec.volumes
                .iter()
                .flatten()
                .filter_map(|volume| volume.persistent_volume_claim.as_ref())
                .map(|source| source.claim_name.clone())
                .collect()
        })
        .unwrap_or_default()
}

/// Returns the PVC claim names mounted by a Job's Pod template.
pub(crate) fn job_claim_names(job: &Job) -> Vec<String> {
    job.spec
        .as_ref()
        .and_then(|spec| spec.template.spec.as_ref())
        .map(|spec| {
            spec.volumes
                .iter()
                .flatten()
                .filter_map(|volume| volume.persistent_volume_claim.as_ref())
                .map(|source| source.claim_name.clone())
                .collect()
        })
        .unwrap_or_default()
}

/// A namespaced Pod and Job watch cache keyed by PVC claim name.
pub(crate) struct ReflectorCache {
    client: Client,
    namespace: String,
    notify: Arc<Notify>,
    inner: Mutex<CacheInner>,
}

#[derive(Default)]
struct CacheInner {
    view: Option<Arc<CacheView>>,
    tasks: Vec<JoinHandle<()>>,
}

struct CacheView {
    namespace: String,
    pods: Store<Pod>,
    jobs: Store<Job>,
    pod_index: RwLock<ResourceIndex>,
    job_index: RwLock<ResourceIndex>,
    ready: AtomicU8,
}

/// The claim index and name set of one cached resource kind.
#[derive(Default)]
struct ResourceIndex {
    claims_by_object: HashMap<String, BTreeSet<String>>,
    objects_by_claim: HashMap<String, BTreeSet<String>>,
    names: BTreeSet<String>,
}

impl ResourceIndex {
    fn apply(&mut self, name: &str, claims: Vec<String>) {
        self.remove(name);
        self.names.insert(name.to_owned());
        if claims.is_empty() {
            return;
        }
        let claims: BTreeSet<String> = claims.into_iter().collect();
        for claim in &claims {
            self.objects_by_claim
                .entry(claim.clone())
                .or_default()
                .insert(name.to_owned());
        }
        self.claims_by_object.insert(name.to_owned(), claims);
    }

    fn remove(&mut self, name: &str) {
        self.names.remove(name);
        let Some(claims) = self.claims_by_object.remove(name) else {
            return;
        };
        for claim in claims {
            let empty = match self.objects_by_claim.get_mut(&claim) {
                Some(objects) => {
                    objects.remove(name);
                    objects.is_empty()
                }
                None => false,
            };
            if empty {
                self.objects_by_claim.remove(&claim);
            }
        }
    }

    fn objects<'a>(&'a self, claim: &str) -> impl Iterator<Item = &'a str> + 'a {
        self.objects_by_claim
            .get(claim)
            .into_iter()
            .flat_map(|objects| objects.iter().map(String::as_str))
    }

    fn names_with_prefix(&self, prefix: &str) -> Vec<String> {
        self.names
            .range(prefix.to_owned()..)
            .take_while(|name| name.starts_with(prefix))
            .cloned()
            .collect()
    }
}

trait CachedResource:
    Resource<DynamicType = ()> + Clone + Debug + DeserializeOwned + Send + 'static
{
    const READY_BIT: u8;
    const RESOURCE: &'static str;

    fn claim_names(&self) -> Vec<String>;
    fn store(view: &CacheView) -> &Store<Self>;
    fn index(view: &CacheView) -> &RwLock<ResourceIndex>;
}

impl CachedResource for Pod {
    const READY_BIT: u8 = PODS_READY;
    const RESOURCE: &'static str = "pods";

    fn claim_names(&self) -> Vec<String> {
        pod_claim_names(self)
    }

    fn store(view: &CacheView) -> &Store<Self> {
        &view.pods
    }

    fn index(view: &CacheView) -> &RwLock<ResourceIndex> {
        &view.pod_index
    }
}

impl CachedResource for Job {
    const READY_BIT: u8 = JOBS_READY;
    const RESOURCE: &'static str = "jobs";

    fn claim_names(&self) -> Vec<String> {
        job_claim_names(self)
    }

    fn store(view: &CacheView) -> &Store<Self> {
        &view.jobs
    }

    fn index(view: &CacheView) -> &RwLock<ResourceIndex> {
        &view.job_index
    }
}

impl CacheView {
    fn objects_using_claims<K: CachedResource>(&self, claims: &[String]) -> Vec<K> {
        let names: BTreeSet<String> = {
            let index = K::index(self)
                .read()
                .expect("the Supervisor resource index");
            claims
                .iter()
                .flat_map(|claim| index.objects(claim))
                .map(str::to_owned)
                .collect()
        };
        let store = K::store(self);
        names
            .into_iter()
            .filter_map(|name| {
                store
                    .get(&ObjectRef::new(&name).within(&self.namespace))
                    .map(|object| (*object).clone())
            })
            .collect()
    }
}

impl ReflectorCache {
    pub(crate) fn new(client: Client, namespace: &str) -> Self {
        Self {
            client,
            namespace: namespace.to_owned(),
            notify: Arc::new(Notify::new()),
            inner: Mutex::new(CacheInner::default()),
        }
    }

    /// Starts the reflectors once. Later calls are no-ops.
    pub(crate) fn start(&self) {
        let mut inner = self.inner.lock().expect("the Supervisor cache");
        if inner.view.is_some() {
            return;
        }
        let (pods, pod_writer) = reflector::store::<Pod>();
        let (jobs, job_writer) = reflector::store::<Job>();
        let view = Arc::new(CacheView {
            namespace: self.namespace.clone(),
            pods,
            jobs,
            pod_index: RwLock::new(ResourceIndex::default()),
            job_index: RwLock::new(ResourceIndex::default()),
            ready: AtomicU8::new(0),
        });
        let pods_api = Api::namespaced(self.client.clone(), &self.namespace);
        let jobs_api = Api::namespaced(self.client.clone(), &self.namespace);
        inner.tasks = vec![
            tokio::spawn(run_reflector(
                Arc::clone(&view),
                Arc::clone(&self.notify),
                pods_api,
                pod_writer,
            )),
            tokio::spawn(run_reflector(
                Arc::clone(&view),
                Arc::clone(&self.notify),
                jobs_api,
                job_writer,
            )),
        ];
        inner.view = Some(view);
        drop(inner);
        self.notify.notify_waiters();
    }

    /// Aborts the reflectors and forgets their view.
    pub(crate) fn stop(&self) {
        let tasks = {
            let mut inner = self.inner.lock().expect("the Supervisor cache");
            inner.view = None;
            std::mem::take(&mut inner.tasks)
        };
        for task in tasks {
            task.abort();
        }
        self.notify.notify_waiters();
    }

    pub(crate) fn is_synced(&self) -> bool {
        self.inner
            .lock()
            .expect("the Supervisor cache")
            .view
            .as_ref()
            .is_some_and(|view| view.ready.load(Ordering::Acquire) == READY)
    }

    /// Waits until both reflectors have a fresh list and an open watch.
    pub(crate) async fn wait_synced(&self) {
        loop {
            let notified = self.notify.notified();
            futures_util::pin_mut!(notified);
            notified.as_mut().enable();
            self.start();
            if self.is_synced() {
                return;
            }
            notified.await;
        }
    }

    /// Restarts the reflectors for a fresh list-watch sync.
    pub(crate) async fn resync(&self) {
        self.stop();
        self.wait_synced().await;
    }

    pub(crate) fn pods_using_claim(&self, claim: &str) -> Vec<Pod> {
        self.view()
            .map(|view| view.objects_using_claims::<Pod>(&[claim.to_owned()]))
            .unwrap_or_default()
    }

    pub(crate) fn pods_using_any_claim(&self, claims: &[String]) -> Vec<Pod> {
        self.view()
            .map(|view| view.objects_using_claims::<Pod>(claims))
            .unwrap_or_default()
    }

    pub(crate) fn jobs_using_claim(&self, claim: &str) -> Vec<Job> {
        self.view()
            .map(|view| view.objects_using_claims::<Job>(&[claim.to_owned()]))
            .unwrap_or_default()
    }

    pub(crate) fn jobs_using_any_claim(&self, claims: &[String]) -> Vec<Job> {
        self.view()
            .map(|view| view.objects_using_claims::<Job>(claims))
            .unwrap_or_default()
    }

    /// Returns Jobs whose name starts with `prefix`.
    ///
    /// A reset Job is named after its Worker, so its legacy name is invisible
    /// to a claim index. The name set is ordered, so this is a range lookup
    /// over matching names rather than a scan of every cached Job.
    pub(crate) fn jobs_with_prefix(&self, prefix: &str) -> Vec<Job> {
        let Some(view) = self.view() else {
            return Vec::new();
        };
        let names = view
            .job_index
            .read()
            .expect("the Supervisor resource index")
            .names_with_prefix(prefix);
        names
            .into_iter()
            .filter_map(|name| {
                view.jobs
                    .get(&ObjectRef::new(&name).within(&view.namespace))
                    .map(|job| (*job).clone())
            })
            .collect()
    }

    /// Returns every cached Pod when the Pod reflector is synced.
    ///
    /// Capacity observation reads the Pod store directly, without consulting
    /// the claim index or writing to the cache. Only Pod readiness matters
    /// here: a Job watch that is reconnecting must not make the active Worker
    /// set look empty. The view handle is cloned and the cache mutex released
    /// before the store is read, so reading the snapshot holds neither lock
    /// while callers iterate the returned `Arc` Pods. An unsynced or stopped
    /// Pod view returns `None` so callers never mistake a partial list for
    /// capacity.
    pub(crate) fn synced_pods(&self) -> Option<Vec<Arc<Pod>>> {
        let view = self.view()?;
        if view.ready.load(Ordering::Acquire) & PODS_READY == 0 {
            return None;
        }
        Some(view.pods.state())
    }

    fn view(&self) -> Option<Arc<CacheView>> {
        self.inner
            .lock()
            .expect("the Supervisor cache")
            .view
            .clone()
    }
}

impl Drop for ReflectorCache {
    fn drop(&mut self) {
        self.stop();
    }
}

fn mark_unsynced<K: CachedResource>(view: &CacheView, notify: &Notify) {
    let previous = view.ready.fetch_and(!K::READY_BIT, Ordering::AcqRel);
    if previous & K::READY_BIT != 0 {
        notify.notify_waiters();
    }
}

fn mark_synced<K: CachedResource>(view: &CacheView, notify: &Notify) {
    view.ready.fetch_or(K::READY_BIT, Ordering::AcqRel);
    notify.notify_waiters();
}

enum ReflectorError {
    Api(kube::Error),
    Watch(Box<Status>),
    Timeout(&'static str),
    NoResourceVersion,
}

impl std::fmt::Display for ReflectorError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Api(error) => write!(f, "{error}"),
            Self::Watch(status) => write!(f, "watch error {}: {}", status.code, status.message),
            Self::Timeout(stage) => write!(f, "the Kubernetes {stage} request timed out"),
            Self::NoResourceVersion => {
                write!(f, "the Kubernetes list response has no resourceVersion")
            }
        }
    }
}

enum CycleOutcome {
    /// The watch stream ended cleanly without enough healthy-watch evidence to
    /// resume it, so the next cycle must relist after a backoff.
    Closed { healthy: bool },
    Failed {
        error: ReflectorError,
        healthy: bool,
    },
}

/// Returns whether a Kubernetes API error means the watch resource version
/// expired and the reflector must relist.
fn is_gone(error: &kube::Error) -> bool {
    matches!(error, kube::Error::Api(status) if status.code == 410)
}

async fn run_reflector<K: CachedResource>(
    view: Arc<CacheView>,
    notify: Arc<Notify>,
    api: Api<K>,
    mut writer: reflector::store::Writer<K>,
) {
    let mut backoff = REFLECTOR_RETRY_INITIAL;
    loop {
        let outcome = sync_once::<K>(&view, &notify, &api, &mut writer).await;
        let healthy = match outcome {
            CycleOutcome::Closed { healthy } => healthy,
            CycleOutcome::Failed { error, healthy } => {
                tracing::warn!(
                    target: "neha::supervisor",
                    event = "supervisor.reflector_failed",
                    resource = K::RESOURCE,
                    %error,
                    "the Kubernetes reflector stream failed; reconnecting"
                );
                healthy
            }
        };
        if healthy {
            backoff = REFLECTOR_RETRY_INITIAL;
        }
        // Every returned cycle is terminal and relists after a backoff; a
        // healthy watch that reached its server-side timeout resumed in place
        // inside `sync_once`.
        tokio::time::sleep(backoff).await;
        if !healthy {
            backoff = (backoff * 2).min(REFLECTOR_RETRY_MAX);
        }
    }
}

/// Runs one list + watch epoch, clearing the synced bit before anything else.
///
/// The synced bit becomes true only after the list arrived, the index was
/// rebuilt from it, and the watch stream was successfully opened. A healthy
/// watch ending at its server-side timeout resumes in place and keeps the bit;
/// any error, or a stream end that cannot resume in place, clears the bit
/// again before returning.
async fn sync_once<K: CachedResource>(
    view: &Arc<CacheView>,
    notify: &Arc<Notify>,
    api: &Api<K>,
    writer: &mut reflector::store::Writer<K>,
) -> CycleOutcome {
    mark_unsynced::<K>(view, notify);
    let list =
        match tokio::time::timeout(REFLECTOR_REQUEST_TIMEOUT, api.list(&ListParams::default()))
            .await
        {
            Ok(Ok(list)) => list,
            Ok(Err(error)) => {
                return CycleOutcome::Failed {
                    error: ReflectorError::Api(error),
                    healthy: false,
                };
            }
            Err(_) => {
                return CycleOutcome::Failed {
                    error: ReflectorError::Timeout("list"),
                    healthy: false,
                };
            }
        };
    let Some(resource_version) = list
        .metadata
        .resource_version
        .filter(|resource_version| !resource_version.is_empty())
    else {
        return CycleOutcome::Failed {
            error: ReflectorError::NoResourceVersion,
            healthy: false,
        };
    };
    let watch_params = WatchParams::default().timeout(WATCH_TIMEOUT_SECS);
    let watch = match open_watch(api, &watch_params, &resource_version).await {
        Ok(watch) => watch,
        Err(outcome) => return outcome,
    };

    let mut index = ResourceIndex::default();
    writer.apply_watcher_event(&Event::Init);
    for object in list.items {
        index.apply(&object.name_any(), object.claim_names());
        writer.apply_watcher_event(&Event::InitApply(object));
    }
    writer.apply_watcher_event(&Event::InitDone);
    *K::index(view)
        .write()
        .expect("the Supervisor resource index") = index;
    mark_synced::<K>(view, notify);

    let mut last_rv = resource_version;
    let mut rapid_eofs = 0_u32;
    let mut watch = Box::pin(watch);
    loop {
        let segment_started = tokio::time::Instant::now();
        let mut segment_saw_event = false;
        loop {
            match tokio::time::timeout(WATCH_IDLE_TIMEOUT, watch.next()).await {
                Err(_) => {
                    let healthy =
                        segment_saw_event || segment_started.elapsed() >= REFLECTOR_HEALTHY_WINDOW;
                    mark_unsynced::<K>(view, notify);
                    return CycleOutcome::Failed {
                        error: ReflectorError::Timeout("watch idle"),
                        healthy,
                    };
                }
                Ok(None) => {
                    let elapsed = segment_started.elapsed();
                    let segment_healthy = segment_saw_event || elapsed >= REFLECTOR_HEALTHY_WINDOW;
                    if elapsed >= REFLECTOR_HEALTHY_WINDOW {
                        rapid_eofs = 0;
                    } else {
                        rapid_eofs += 1;
                    }
                    if !(segment_healthy && rapid_eofs < 3) {
                        mark_unsynced::<K>(view, notify);
                        return CycleOutcome::Closed { healthy: false };
                    }
                    break;
                }
                Ok(Some(Err(error))) => {
                    let healthy = is_gone(&error)
                        || segment_saw_event
                        || segment_started.elapsed() >= REFLECTOR_HEALTHY_WINDOW;
                    mark_unsynced::<K>(view, notify);
                    return CycleOutcome::Failed {
                        error: ReflectorError::Api(error),
                        healthy,
                    };
                }
                Ok(Some(Ok(WatchEvent::Added(object) | WatchEvent::Modified(object)))) => {
                    segment_saw_event = true;
                    if let Some(resource_version) = object
                        .resource_version()
                        .filter(|resource_version| !resource_version.is_empty())
                    {
                        last_rv = resource_version;
                    }
                    let name = object.name_any();
                    let claims = object.claim_names();
                    writer.apply_watcher_event(&Event::Apply(object));
                    K::index(view)
                        .write()
                        .expect("the Supervisor resource index")
                        .apply(&name, claims);
                }
                Ok(Some(Ok(WatchEvent::Deleted(object)))) => {
                    segment_saw_event = true;
                    if let Some(resource_version) = object
                        .resource_version()
                        .filter(|resource_version| !resource_version.is_empty())
                    {
                        last_rv = resource_version;
                    }
                    let name = object.name_any();
                    writer.apply_watcher_event(&Event::Delete(object));
                    K::index(view)
                        .write()
                        .expect("the Supervisor resource index")
                        .remove(&name);
                }
                Ok(Some(Ok(WatchEvent::Bookmark(bookmark)))) => {
                    if !bookmark.metadata.resource_version.is_empty() {
                        last_rv = bookmark.metadata.resource_version;
                        segment_saw_event = true;
                    }
                }
                Ok(Some(Ok(WatchEvent::Error(status)))) => {
                    let healthy = status.code == 410
                        || segment_saw_event
                        || segment_started.elapsed() >= REFLECTOR_HEALTHY_WINDOW;
                    mark_unsynced::<K>(view, notify);
                    return CycleOutcome::Failed {
                        error: ReflectorError::Watch(status),
                        healthy,
                    };
                }
            }
        }
        // A healthy watch that reached its normal server-side timeout resumes
        // from the last seen resource version without clearing readiness or
        // relisting the whole namespace.
        match open_watch(api, &watch_params, &last_rv).await {
            Ok(next) => watch = Box::pin(next),
            Err(outcome) => {
                mark_unsynced::<K>(view, notify);
                return outcome;
            }
        }
    }
}

/// Opens one watch stream with the reflector's request timeout.
async fn open_watch<K: CachedResource>(
    api: &Api<K>,
    watch_params: &WatchParams,
    resource_version: &str,
) -> Result<
    impl futures_util::Stream<Item = Result<WatchEvent<K>, kube::Error>> + use<K>,
    CycleOutcome,
> {
    match tokio::time::timeout(
        REFLECTOR_REQUEST_TIMEOUT,
        api.watch(watch_params, resource_version),
    )
    .await
    {
        Ok(Ok(watch)) => Ok(watch),
        Ok(Err(error)) => Err(CycleOutcome::Failed {
            healthy: is_gone(&error),
            error: ReflectorError::Api(error),
        }),
        Err(_) => Err(CycleOutcome::Failed {
            error: ReflectorError::Timeout("watch"),
            healthy: false,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_resource_index_tracks_updates_and_removals() {
        let mut index = ResourceIndex::default();
        index.apply("pod-a", vec!["claim-a".to_owned(), "claim-b".to_owned()]);
        index.apply("pod-b", vec!["claim-a".to_owned()]);

        assert_eq!(
            index.objects("claim-a").collect::<BTreeSet<_>>(),
            BTreeSet::from(["pod-a", "pod-b"])
        );
        assert_eq!(
            index.objects("claim-b").collect::<BTreeSet<_>>(),
            BTreeSet::from(["pod-a"])
        );

        index.apply("pod-a", vec!["claim-b".to_owned()]);
        assert_eq!(
            index.objects("claim-a").collect::<BTreeSet<_>>(),
            BTreeSet::from(["pod-b"])
        );
        assert_eq!(
            index.objects("claim-b").collect::<BTreeSet<_>>(),
            BTreeSet::from(["pod-a"])
        );

        index.remove("pod-a");
        assert!(index.objects("claim-b").next().is_none());
        index.remove("pod-b");
        assert!(index.objects("claim-a").next().is_none());
        assert!(index.objects_by_claim.is_empty());
        assert!(index.claims_by_object.is_empty());
        assert!(index.names.is_empty());
    }

    #[test]
    fn the_resource_index_lists_names_by_prefix() {
        let mut index = ResourceIndex::default();
        for name in ["neha-clean-a-g1", "neha-clean-b-g1", "other"] {
            index.apply(name, Vec::new());
        }
        assert_eq!(
            index.names_with_prefix("neha-clean-a-"),
            vec!["neha-clean-a-g1".to_owned()]
        );
        assert_eq!(
            index.names_with_prefix("neha-clean-"),
            vec!["neha-clean-a-g1".to_owned(), "neha-clean-b-g1".to_owned()]
        );
        assert!(index.names_with_prefix("missing").is_empty());
    }
}
