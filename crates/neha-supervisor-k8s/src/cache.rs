//! Pod and Job reflectors for foreign-resource conflict detection.
//!
//! Neha's own Workers are read authoritatively by name or by label selector.
//! The reflectors exist for the objects that carry no Neha labels: a foreign
//! Pod or Job that mounts a Worker's PVC must still block a start or reset.
//! Listing the whole namespace on every operation made the API server cost grow
//! with the cluster, so the Pods and Jobs of the Supervisor's namespace are
//! mirrored in memory instead, with an index from PVC name to object name.
//!
//! A watch cache can lag. Every cached candidate is therefore re-read by name
//! before the Supervisor acts on it, and mutating operations wait for the
//! initial list/watch sync of whichever lease holder is serving. A Standby that
//! is promoted restarts the reflectors (see `Supervisor::resync_cache`) so its
//! first decision is not based on the previous leader's stale view.

use std::collections::{BTreeSet, HashMap};
use std::fmt::Debug;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use futures_util::StreamExt as _;
use k8s_openapi::api::batch::v1::Job;
use k8s_openapi::api::core::v1::Pod;
use kube::api::{Api, ResourceExt};
use kube::runtime::reflector::{self, ObjectRef, Store};
use kube::runtime::watcher::{self, Event};
use kube::{Client, Resource};
use serde::de::DeserializeOwned;
use tokio::sync::Notify;
use tokio::task::JoinHandle;

const PODS_READY: u8 = 1;
const JOBS_READY: u8 = 1 << 1;
const READY: u8 = PODS_READY | JOBS_READY;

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
    pod_claims: RwLock<ClaimIndex>,
    job_claims: RwLock<ClaimIndex>,
    ready: AtomicU8,
}

/// The reversed index from claim name to the objects mounting it.
#[derive(Default)]
struct ClaimIndex {
    claims_by_object: HashMap<String, BTreeSet<String>>,
    objects_by_claim: HashMap<String, BTreeSet<String>>,
}

impl ClaimIndex {
    fn apply(&mut self, name: &str, claims: Vec<String>) {
        self.remove(name);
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

    fn rebuild<K: CachedResource>(&mut self, store: &Store<K>) {
        self.claims_by_object.clear();
        self.objects_by_claim.clear();
        for object in store.state() {
            self.apply(&object.name_any(), object.claim_names());
        }
    }
}

trait CachedResource:
    Resource<DynamicType = ()> + Clone + Debug + DeserializeOwned + Send + 'static
{
    const READY_BIT: u8;

    fn claim_names(&self) -> Vec<String>;
    fn store(view: &CacheView) -> &Store<Self>;
    fn claim_index(view: &CacheView) -> &RwLock<ClaimIndex>;
}

impl CachedResource for Pod {
    const READY_BIT: u8 = PODS_READY;

    fn claim_names(&self) -> Vec<String> {
        pod_claim_names(self)
    }

    fn store(view: &CacheView) -> &Store<Self> {
        &view.pods
    }

    fn claim_index(view: &CacheView) -> &RwLock<ClaimIndex> {
        &view.pod_claims
    }
}

impl CachedResource for Job {
    const READY_BIT: u8 = JOBS_READY;

    fn claim_names(&self) -> Vec<String> {
        job_claim_names(self)
    }

    fn store(view: &CacheView) -> &Store<Self> {
        &view.jobs
    }

    fn claim_index(view: &CacheView) -> &RwLock<ClaimIndex> {
        &view.job_claims
    }
}

impl CacheView {
    fn objects_using_claims<K: CachedResource>(&self, claims: &[String]) -> Vec<K> {
        let names: BTreeSet<String> = {
            let index = K::claim_index(self)
                .read()
                .expect("the Supervisor claim index");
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
            pod_claims: RwLock::new(ClaimIndex::default()),
            job_claims: RwLock::new(ClaimIndex::default()),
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

    /// Waits until both reflectors completed their initial list.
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
    /// to a claim index. This scan is only used when deleting one Worker, where
    /// the namespace's Job count is small.
    pub(crate) fn jobs_with_prefix(&self, prefix: &str) -> Vec<Job> {
        let Some(view) = self.view() else {
            return Vec::new();
        };
        view.jobs
            .state_filter(|job| job.name_any().starts_with(prefix))
            .into_iter()
            .map(|job| (*job).clone())
            .collect()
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

async fn run_reflector<K: CachedResource>(
    view: Arc<CacheView>,
    notify: Arc<Notify>,
    api: Api<K>,
    writer: reflector::store::Writer<K>,
) {
    let stream = reflector::reflector(writer, watcher::watcher(api, watcher::Config::default()));
    futures_util::pin_mut!(stream);
    while let Some(event) = stream.next().await {
        match event {
            Ok(Event::InitDone) => {
                {
                    let mut index = K::claim_index(&view)
                        .write()
                        .expect("the Supervisor claim index");
                    index.rebuild(K::store(&view));
                }
                view.ready.fetch_or(K::READY_BIT, Ordering::AcqRel);
                notify.notify_waiters();
            }
            Ok(Event::Apply(object)) => {
                K::claim_index(&view)
                    .write()
                    .expect("the Supervisor claim index")
                    .apply(&object.name_any(), object.claim_names());
            }
            Ok(Event::Delete(object)) => {
                K::claim_index(&view)
                    .write()
                    .expect("the Supervisor claim index")
                    .remove(&object.name_any());
            }
            Ok(Event::Init | Event::InitApply(_)) => {}
            Err(error) => {
                tracing::warn!(
                    target: "neha::supervisor",
                    %error,
                    "a Kubernetes reflector watch failed"
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_claim_index_tracks_updates_and_removals() {
        let mut index = ClaimIndex::default();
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
    }
}
