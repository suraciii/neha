//! Process-local application window previews.
//!
//! Pictures in this cache are side-channel pixels for the acting User. They are
//! never written to the record or Blobs and never enter a Model request. The
//! cache owns both its byte budget and its change notifications so every writer
//! and every socket observes the same retention rule.

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::Duration;

use neha::entity_ref::sanitize_display_text;
use neha::id::Id;
use neha::surface::{WindowPreviewState, WindowPreviewView};
use neha::time::Timestamp;
use tokio::sync::broadcast;

/// At most four different windows are retained for one Run.
pub(crate) const MAX_WINDOWS_PER_RUN: usize = 4;
/// Global picture-and-metadata budget for this process.
pub(crate) const MAX_WINDOW_PREVIEW_BYTES: usize = 32 * 1024 * 1024;
/// How long a terminal Run's previews remain readable.
pub(crate) const WINDOW_PREVIEW_TTL: Duration = Duration::from_secs(30 * 60);
/// Maximum display-name characters kept from a Computer.
pub(crate) const MAX_PREVIEW_APP_NAME_CHARS: usize = 160;
/// Maximum window-title characters kept from a Computer.
pub(crate) const MAX_PREVIEW_TITLE_CHARS: usize = 512;
const MAX_PREVIEW_IDENTITY_CHARS: usize = 512;

/// Whether Hot state still considers a Run active, terminal, or unknown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PreviewRunLifetime {
    /// The Run is active and its previews are not TTL-expired.
    Active,
    /// The Run is terminal; the timestamp is its first observed finish.
    Finished(Timestamp),
    /// The Run is absent from Hot state, so the ordinary TTL applies.
    Unknown,
}

/// One cleaned window update. `window_id` is the daemon's real window identity;
/// `fallback_key` is a handle-free identity used when no picture was returned.
pub(crate) struct WindowPreviewUpdate {
    pub app_id: String,
    pub app_name: String,
    pub window_title: Option<String>,
    pub window_id: Option<String>,
    pub fallback_key: String,
    pub state: WindowPreviewState,
    pub picture: Option<Arc<[u8]>>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Key {
    run: Id,
    computer: Id,
    window: String,
}

struct Entry {
    id: Id,
    app_id: String,
    app_name: String,
    window_title: Option<String>,
    state: WindowPreviewState,
    updated_at: Timestamp,
    finished_at: Option<Timestamp>,
    window_id: Option<String>,
    fallback_key: String,
    picture: Option<Arc<[u8]>>,
    bytes: usize,
}

impl Entry {
    fn view(&self) -> WindowPreviewView {
        WindowPreviewView {
            id: self.picture.as_ref().map(|_| self.id),
            app_name: self.app_name.clone(),
            window_title: self.window_title.clone(),
            state: self.state,
            updated_at: self.updated_at,
        }
    }
}

/// The bounded, process-local window-preview cache.
pub(crate) struct WindowPreviewCache {
    entries: HashMap<Key, Entry>,
    /// Least-recently-used first, across every Run.
    order: VecDeque<Key>,
    bytes: usize,
    changes: broadcast::Sender<Id>,
}

impl Default for WindowPreviewCache {
    fn default() -> Self {
        Self::new()
    }
}

impl WindowPreviewCache {
    /// Creates an empty cache with a bounded notification backlog.
    pub fn new() -> Self {
        Self {
            changes: broadcast::Sender::new(256),
            entries: HashMap::new(),
            order: VecDeque::new(),
            bytes: 0,
        }
    }

    /// Subscribes to Run ids whose current preview list changed.
    pub fn changes(&self) -> broadcast::Receiver<Id> {
        self.changes.subscribe()
    }

    /// Inserts or replaces one window, touching its LRU position.
    ///
    /// A metadata-only entry and the first picture for that same target share
    /// one slot and identifier. The daemon's real window id replaces the
    /// fallback key when it becomes known, without exposing that id to clients.
    pub fn upsert(
        &mut self,
        run: Id,
        computer: Id,
        update: WindowPreviewUpdate,
        now: Timestamp,
        lifetime: PreviewRunLifetime,
    ) {
        let window_id = update.window_id.map(|id| bounded_identity(&id));
        let fallback_key = bounded_identity(&update.fallback_key);
        let app_id = bounded_identity(&update.app_id);
        let exact = window_id.as_ref().map_or_else(
            || Key {
                run,
                computer,
                window: format!("target:{fallback_key}"),
            },
            |id| Key {
                run,
                computer,
                window: format!("window:{id}"),
            },
        );
        let selected_key = self.select_key(
            run,
            computer,
            &app_id,
            &fallback_key,
            window_id.as_deref(),
            exact.clone(),
        );
        let previous = self.entries.remove(&selected_key);
        if let Some(previous) = &previous {
            self.bytes = self.bytes.saturating_sub(previous.bytes);
        }
        self.order.retain(|old| old != &selected_key);
        let finished_at = match lifetime {
            PreviewRunLifetime::Finished(at) => Some(
                previous
                    .as_ref()
                    .and_then(|entry| entry.finished_at)
                    .unwrap_or(at),
            ),
            PreviewRunLifetime::Active | PreviewRunLifetime::Unknown => {
                previous.as_ref().and_then(|entry| entry.finished_at)
            }
        };
        let id = previous.as_ref().map_or_else(Id::new, |entry| entry.id);
        let app_name = sanitize_preview_text(&update.app_name, MAX_PREVIEW_APP_NAME_CHARS)
            .unwrap_or_else(|| "Application".to_owned());
        let window_title = update
            .window_title
            .as_deref()
            .and_then(|title| sanitize_preview_text(title, MAX_PREVIEW_TITLE_CHARS))
            .or_else(|| {
                previous
                    .as_ref()
                    .and_then(|entry| entry.window_title.clone())
            });
        // A metadata-only update (throttled capture, non-final batch step, or
        // USER_ACTIVE) keeps the window's previously cached JPEG and raw window
        // id instead of flashing the thumbnail back into a text chip.
        let picture = update
            .picture
            .or_else(|| previous.as_ref().and_then(|entry| entry.picture.clone()));
        let window_id =
            window_id.or_else(|| previous.as_ref().and_then(|entry| entry.window_id.clone()));
        let fallback_key = if let Some(prev) = &previous
            && prev.fallback_key.contains("\nwindow:")
            && !fallback_key.contains("\nwindow:")
        {
            prev.fallback_key.clone()
        } else {
            fallback_key
        };
        let key = if let Some(id) = &window_id {
            Key {
                run,
                computer,
                window: format!("window:{id}"),
            }
        } else if fallback_key.contains("\nwindow:") {
            Key {
                run,
                computer,
                window: format!("target:{fallback_key}"),
            }
        } else {
            selected_key
        };
        let bytes = std::mem::size_of::<Entry>()
            + app_id.len()
            + app_name.len()
            + window_title.as_ref().map_or(0, String::len)
            + window_id.as_ref().map_or(0, String::len)
            + fallback_key.len()
            + picture.as_ref().map_or(0, |picture| picture.len());
        self.bytes += bytes;
        self.entries.insert(
            key.clone(),
            Entry {
                id,
                app_id,
                app_name,
                window_title,
                state: update.state,
                updated_at: now,
                finished_at,
                window_id,
                fallback_key,
                picture,
                bytes,
            },
        );
        self.order.push_back(key);
        self.enforce_run_limit(run);
        self.enforce_byte_budget(run);
        let _ = self.changes.send(run);
    }

    fn select_key(
        &self,
        run: Id,
        computer: Id,
        app_id: &str,
        fallback_key: &str,
        window_id: Option<&str>,
        exact: Key,
    ) -> Key {
        if self.entries.contains_key(&exact) {
            return exact;
        }
        let mut matches = self
            .entries
            .iter()
            .filter(|(key, entry)| {
                key.run == run
                    && key.computer == computer
                    && entry.app_id == app_id
                    && entry.fallback_key == fallback_key
                    && (window_id.is_none() || entry.window_id.is_none())
            })
            .map(|(key, _)| key.clone());
        if let (Some(key), None) = (matches.next(), matches.next()) {
            return key;
        }
        // When an action omits top-level `window` (fallback_key == app_id) and
        // this Run currently tracks exactly one window of that application,
        // reuse that slot instead of spawning a duplicate card for the same
        // window. Conversely, when a window-qualified update arrives and this
        // Run holds a single app-only placeholder for that app, upgrade it in
        // place so targeted -> untargeted -> observe batches never duplicate.
        if window_id.is_none() && !fallback_key.contains("\nwindow:") {
            let mut app_matches = self
                .entries
                .iter()
                .filter(|(key, entry)| {
                    key.run == run && key.computer == computer && entry.app_id == app_id
                })
                .map(|(key, _)| key.clone());
            if let (Some(key), None) = (app_matches.next(), app_matches.next()) {
                return key;
            }
        } else {
            let mut placeholder_matches = self
                .entries
                .iter()
                .filter(|(key, entry)| {
                    key.run == run
                        && key.computer == computer
                        && entry.app_id == app_id
                        && entry.window_id.is_none()
                        && !entry.fallback_key.contains("\nwindow:")
                })
                .map(|(key, _)| key.clone());
            if let (Some(key), None) = (placeholder_matches.next(), placeholder_matches.next()) {
                return key;
            }
        }
        exact
    }

    /// Returns the current complete metadata list for one Run, newest first.
    pub fn list(&self, run: Id) -> Vec<WindowPreviewView> {
        let mut views = self
            .entries
            .iter()
            .filter(|(key, _)| key.run == run)
            .map(|(_, entry)| entry.view())
            .collect::<Vec<_>>();
        views.sort_by(|left, right| {
            right
                .updated_at
                .as_microseconds()
                .cmp(&left.updated_at.as_microseconds())
                .then_with(|| left.app_name.cmp(&right.app_name))
        });
        views
    }

    /// Returns one picture if its terminal Run has not exceeded the TTL, and
    /// touches its LRU position.
    pub fn picture_if_fresh(
        &mut self,
        run: Id,
        preview: Id,
        now: Timestamp,
        lifetime: PreviewRunLifetime,
    ) -> Option<Arc<[u8]>> {
        let key = self.entries.iter().find_map(|(key, entry)| {
            (key.run == run && entry.id == preview && entry.picture.is_some()).then(|| key.clone())
        })?;
        let expired = match lifetime {
            PreviewRunLifetime::Active => false,
            PreviewRunLifetime::Finished(finished_at) => {
                let entry = self.entries.get(&key)?;
                let first = entry.finished_at.unwrap_or(finished_at);
                now.as_microseconds()
                    .saturating_sub(first.as_microseconds())
                    >= i64::try_from(WINDOW_PREVIEW_TTL.as_micros()).unwrap_or(i64::MAX)
            }
            PreviewRunLifetime::Unknown => {
                let entry = self.entries.get(&key)?;
                let start = entry.finished_at.unwrap_or(entry.updated_at);
                now.as_microseconds()
                    .saturating_sub(start.as_microseconds())
                    >= i64::try_from(WINDOW_PREVIEW_TTL.as_micros()).unwrap_or(i64::MAX)
            }
        };
        if expired {
            self.remove(&key);
            let _ = self.changes.send(run);
            return None;
        }
        self.touch(&key);
        self.entries
            .get(&key)
            .and_then(|entry| entry.picture.clone())
    }

    /// Returns one picture and touches its LRU position.
    #[cfg(test)]
    pub fn picture(&mut self, run: Id, preview: Id) -> Option<Arc<[u8]>> {
        let key = self.entries.iter().find_map(|(key, entry)| {
            (key.run == run && entry.id == preview && entry.picture.is_some()).then(|| key.clone())
        })?;
        self.touch(&key);
        self.entries
            .get(&key)
            .and_then(|entry| entry.picture.clone())
    }

    /// Drops expired entries and returns the Runs whose lists changed.
    ///
    /// Active Runs are never TTL-expired. A Run absent from Hot state follows
    /// the same TTL as a terminal Run, so a cache entry cannot survive forever
    /// merely because its projection was unloaded.
    pub fn prune(
        &mut self,
        now: Timestamp,
        mut lifetime: impl FnMut(Id) -> PreviewRunLifetime,
    ) -> Vec<Id> {
        let mut changed = Vec::new();
        let keys = self.entries.keys().cloned().collect::<Vec<_>>();
        for key in keys {
            let run = lifetime(key.run);
            let expired = match run {
                PreviewRunLifetime::Active => false,
                PreviewRunLifetime::Finished(finished_at) => {
                    let entry = self.entries.get_mut(&key).expect("the key exists");
                    let first = *entry.finished_at.get_or_insert(finished_at);
                    now.as_microseconds()
                        .saturating_sub(first.as_microseconds())
                        >= i64::try_from(WINDOW_PREVIEW_TTL.as_micros()).unwrap_or(i64::MAX)
                }
                PreviewRunLifetime::Unknown => {
                    let entry = self.entries.get(&key).expect("the key exists");
                    let start = entry.finished_at.unwrap_or(entry.updated_at);
                    now.as_microseconds()
                        .saturating_sub(start.as_microseconds())
                        >= i64::try_from(WINDOW_PREVIEW_TTL.as_micros()).unwrap_or(i64::MAX)
                }
            };
            if expired {
                self.remove(&key);
                changed.push(key.run);
            }
        }
        changed.sort_unstable();
        changed.dedup();
        for run in &changed {
            let _ = self.changes.send(*run);
        }
        changed
    }

    fn touch(&mut self, key: &Key) {
        if let Some(position) = self.order.iter().position(|candidate| candidate == key) {
            self.order.remove(position);
            self.order.push_back(key.clone());
        }
    }

    fn remove(&mut self, key: &Key) {
        if let Some(entry) = self.entries.remove(key) {
            self.bytes = self.bytes.saturating_sub(entry.bytes);
        }
        self.order.retain(|candidate| candidate != key);
    }

    fn enforce_run_limit(&mut self, run: Id) {
        while self.entries.keys().filter(|key| key.run == run).count() > MAX_WINDOWS_PER_RUN {
            let Some(position) = self
                .order
                .iter()
                .position(|key| key.run == run && self.entries.contains_key(key))
            else {
                break;
            };
            let key = self.order.remove(position).expect("the position exists");
            self.remove(&key);
        }
    }

    fn enforce_byte_budget(&mut self, current_run: Id) {
        let mut evicted_runs = Vec::new();
        while self.bytes > MAX_WINDOW_PREVIEW_BYTES {
            let Some(key) = self.order.pop_front() else {
                break;
            };
            if key.run != current_run {
                evicted_runs.push(key.run);
            }
            self.remove(&key);
        }
        evicted_runs.sort_unstable();
        evicted_runs.dedup();
        for run in evicted_runs {
            let _ = self.changes.send(run);
        }
    }

    #[cfg(test)]
    fn used_bytes(&self) -> usize {
        self.bytes
    }
}

fn bounded_identity(text: &str) -> String {
    text.chars().take(MAX_PREVIEW_IDENTITY_CHARS).collect()
}

fn sanitize_preview_text(text: &str, limit: usize) -> Option<String> {
    let cleaned = sanitize_display_text(text, limit);
    // Secret-aware cleaning happens at the Run boundary. This lower Tier
    // repeats only the display-marker guard so no caller can surface the
    // Vault's placeholder as an application or window title.
    (!cleaned.is_empty() && !cleaned.contains("[redacted]")).then_some(cleaned)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use neha_record::clock::{Clock as _, ManualClock};

    use super::*;

    fn update(window: &str, picture: Option<Arc<[u8]>>) -> WindowPreviewUpdate {
        WindowPreviewUpdate {
            app_id: "com.example.app".to_owned(),
            app_name: "Example\u{202e} App".to_owned(),
            window_title: Some("Inbox\nSecret".to_owned()),
            window_id: Some(window.to_owned()),
            fallback_key: format!("com.example.app:{window}"),
            state: WindowPreviewState::Observing,
            picture,
        }
    }

    fn picture(size: usize) -> Arc<[u8]> {
        Arc::from(vec![0xff; size])
    }

    #[test]
    fn four_windows_are_kept_and_the_lru_window_is_rebuilt_with_a_new_id() {
        let clock = ManualClock::default();
        let mut cache = WindowPreviewCache::new();
        let run = Id::new();
        let computer = Id::new();
        let mut first = None;
        let mut second = None;
        for window in ["w1", "w2", "w3", "w4"] {
            cache.upsert(
                run,
                computer,
                update(window, Some(picture(1024))),
                clock.now(),
                PreviewRunLifetime::Active,
            );
            if window == "w1" {
                first = cache.list(run)[0].id;
            }
            if window == "w2" {
                second = cache.list(run)[0].id;
            }
            clock.advance(Duration::from_secs(1));
        }
        let first = first.expect("a picture has an id");
        let second = second.expect("a picture has an id");
        assert_eq!(cache.list(run).len(), 4);
        assert_eq!(cache.picture(run, second), Some(picture(1024)));
        cache.upsert(
            run,
            computer,
            update("w5", Some(picture(1024))),
            clock.now(),
            PreviewRunLifetime::Active,
        );
        assert_eq!(cache.list(run).len(), 4);
        assert!(cache.picture(run, first).is_none(), "w1 was least recent");
        assert!(cache.picture(run, second).is_some(), "w2 was recently read");
        let mut rebuilt = update("w1", Some(picture(1024)));
        rebuilt.app_name = "Rebuilt".to_owned();
        cache.upsert(
            run,
            computer,
            rebuilt,
            clock.now(),
            PreviewRunLifetime::Active,
        );
        assert_ne!(
            cache
                .list(run)
                .iter()
                .find(|view| view.app_name == "Rebuilt")
                .and_then(|view| view.id),
            Some(first),
            "an evicted and rebuilt window gets a new id"
        );
    }

    #[test]
    fn replacing_a_window_keeps_its_id_and_counts_metadata_in_the_global_budget() {
        let clock = ManualClock::default();
        let mut cache = WindowPreviewCache::new();
        let run = Id::new();
        let computer = Id::new();
        cache.upsert(
            run,
            computer,
            update("w1", Some(picture(2048))),
            clock.now(),
            PreviewRunLifetime::Active,
        );
        let id = cache.list(run)[0].id;
        cache.upsert(
            run,
            computer,
            update("w1", Some(picture(4096))),
            clock.now(),
            PreviewRunLifetime::Active,
        );
        assert_eq!(cache.list(run)[0].id, id);
        assert_eq!(cache.picture(run, id.expect("an id")), Some(picture(4096)));
        assert!(cache.used_bytes() > 4096, "metadata is part of the budget");
        assert_eq!(cache.list(run)[0].app_name, "Example App");
        assert_eq!(
            cache.list(run)[0].window_title.as_deref(),
            Some("Inbox Secret")
        );
    }

    #[test]
    fn preview_display_metadata_is_bounded() {
        let clock = ManualClock::default();
        let mut cache = WindowPreviewCache::new();
        let run = Id::new();
        let mut long = update("w1", Some(picture(8)));
        long.app_name = "A".repeat(MAX_PREVIEW_APP_NAME_CHARS * 4);
        long.window_title = Some("B".repeat(MAX_PREVIEW_TITLE_CHARS * 4));
        cache.upsert(
            run,
            Id::new(),
            long,
            clock.now(),
            PreviewRunLifetime::Active,
        );
        let previews = cache.list(run);
        assert_eq!(
            previews[0].app_name.chars().count(),
            MAX_PREVIEW_APP_NAME_CHARS
        );
        assert_eq!(
            previews[0]
                .window_title
                .as_ref()
                .expect("the title is present")
                .chars()
                .count(),
            MAX_PREVIEW_TITLE_CHARS
        );
    }

    #[test]
    fn the_global_byte_budget_evicts_across_runs() {
        let clock = ManualClock::default();
        let mut cache = WindowPreviewCache::new();
        let computer = Id::new();
        let large = picture(1024 * 1024);
        let mut newest = None;
        for _ in 0..40 {
            let run = Id::new();
            cache.upsert(
                run,
                computer,
                update("w1", Some(large.clone())),
                clock.now(),
                PreviewRunLifetime::Active,
            );
            newest = Some(run);
            assert!(cache.used_bytes() <= MAX_WINDOW_PREVIEW_BYTES);
        }
        let newest = newest.expect("a run");
        let id = cache.list(newest)[0].id.expect("an id");
        assert!(cache.picture(newest, id).is_some());
        assert!(cache.list(Id::new()).is_empty());
    }

    #[test]
    fn active_runs_do_not_expire_and_terminal_ttl_uses_the_first_finish() {
        let clock = ManualClock::default();
        let mut cache = WindowPreviewCache::new();
        let run = Id::new();
        let computer = Id::new();
        cache.upsert(
            run,
            computer,
            update("w1", Some(picture(32))),
            clock.now(),
            PreviewRunLifetime::Active,
        );
        clock.advance(Duration::from_secs(60 * 60));
        assert!(
            cache
                .prune(clock.now(), |_| PreviewRunLifetime::Active)
                .is_empty()
        );
        assert_eq!(cache.list(run).len(), 1);
        let finished = clock.now();
        assert!(
            cache
                .prune(clock.now(), |_| PreviewRunLifetime::Finished(finished))
                .is_empty()
        );
        clock.advance(Duration::from_secs(20 * 60));
        // A repeated terminal observation must not restart the 30-minute TTL.
        assert_eq!(
            cache.prune(clock.now(), |_| PreviewRunLifetime::Finished(clock.now())),
            Vec::<Id>::new()
        );
        clock.advance(Duration::from_secs(11 * 60));
        assert_eq!(
            cache.prune(clock.now(), |_| PreviewRunLifetime::Finished(clock.now())),
            vec![run]
        );
        assert!(cache.list(run).is_empty());
    }

    #[test]
    fn unknown_runs_expire_and_runs_are_isolated() {
        let clock = ManualClock::default();
        let mut cache = WindowPreviewCache::new();
        let first = Id::new();
        let second = Id::new();
        let computer = Id::new();
        for run in [first, second] {
            cache.upsert(
                run,
                computer,
                update("same-window", Some(picture(32))),
                clock.now(),
                PreviewRunLifetime::Unknown,
            );
        }
        assert_eq!(cache.list(first).len(), 1);
        assert_eq!(cache.list(second).len(), 1);
        clock.advance(WINDOW_PREVIEW_TTL);
        assert_eq!(
            cache.prune(clock.now(), |_| PreviewRunLifetime::Unknown),
            vec![first, second]
        );
    }

    #[test]
    fn metadata_and_the_first_picture_share_one_slot() {
        let clock = ManualClock::default();
        let mut cache = WindowPreviewCache::new();
        let run = Id::new();
        let computer = Id::new();
        let mut metadata = update("ignored", None);
        metadata.window_id = None;
        metadata.fallback_key = "com.example.app:real-window".to_owned();
        cache.upsert(
            run,
            computer,
            metadata,
            clock.now(),
            PreviewRunLifetime::Active,
        );
        assert_eq!(cache.list(run)[0].id, None);
        cache.upsert(
            run,
            computer,
            update("real-window", Some(picture(64))),
            clock.now(),
            PreviewRunLifetime::Active,
        );
        assert_eq!(cache.list(run).len(), 1);
        let id = cache.list(run)[0].id.expect("the picture has an id");
        // A metadata-only refresh (throttled capture, non-final batch step, or
        // USER_ACTIVE) preserves the previously cached JPEG instead of flashing
        // back to a text chip.
        cache.upsert(
            run,
            computer,
            update("real-window", None),
            clock.now(),
            PreviewRunLifetime::Active,
        );
        assert_eq!(cache.list(run).len(), 1);
        assert_eq!(cache.list(run)[0].id, Some(id));
        assert!(cache.picture(run, id).is_some());
        cache.upsert(
            run,
            computer,
            update("real-window", Some(picture(64))),
            clock.now(),
            PreviewRunLifetime::Active,
        );
        assert_eq!(cache.list(run)[0].id, Some(id));
    }

    #[test]
    fn app_only_update_reuses_unique_window_slot_and_preserves_picture() {
        let clock = ManualClock::default();
        let mut cache = WindowPreviewCache::new();
        let run = Id::new();
        let computer = Id::new();
        cache.upsert(
            run,
            computer,
            update("w1", Some(picture(64))),
            clock.now(),
            PreviewRunLifetime::Active,
        );
        let id = cache.list(run)[0]
            .id
            .expect("the initial picture has an id");

        // An app-only action (window_id: None, app-only fallback_key) matches
        // the unique existing window slot for that app instead of creating a
        // duplicate card or wiping the thumbnail.
        cache.upsert(
            run,
            computer,
            WindowPreviewUpdate {
                app_id: "com.example.app".to_owned(),
                app_name: "Example".to_owned(),
                window_title: None,
                window_id: None,
                fallback_key: "com.example.app".to_owned(),
                state: WindowPreviewState::Acted,
                picture: None,
            },
            clock.now(),
            PreviewRunLifetime::Active,
        );
        let previews = cache.list(run);
        assert_eq!(previews.len(), 1);
        assert_eq!(previews[0].id, Some(id));
        assert_eq!(previews[0].window_title.as_deref(), Some("Inbox Secret"));
        assert_eq!(previews[0].state, WindowPreviewState::Acted);
    }

    #[test]
    fn budget_eviction_broadcasts_evicted_other_runs_and_picture_enforces_ttl() {
        let clock = ManualClock::default();
        let mut cache = WindowPreviewCache::new();
        let mut changes = cache.changes();
        let computer = Id::new();
        let first_run = Id::new();
        let large = picture(1024 * 1024);
        cache.upsert(
            first_run,
            computer,
            update("w1", Some(large.clone())),
            clock.now(),
            PreviewRunLifetime::Active,
        );
        assert_eq!(changes.try_recv(), Ok(first_run));

        let mut saw_first_eviction = false;
        for _ in 0..40 {
            let other = Id::new();
            cache.upsert(
                other,
                computer,
                update("w1", Some(large.clone())),
                clock.now(),
                PreviewRunLifetime::Active,
            );
            while let Ok(changed) = changes.try_recv() {
                if changed == first_run {
                    saw_first_eviction = true;
                }
            }
        }
        assert!(
            saw_first_eviction,
            "evicting another run under byte pressure must broadcast its run id"
        );

        let finished_run = Id::new();
        let finished_at = clock.now();
        cache.upsert(
            finished_run,
            computer,
            update("w2", Some(picture(32))),
            finished_at,
            PreviewRunLifetime::Finished(finished_at),
        );
        let id = cache.list(finished_run)[0].id.expect("id");
        assert!(
            cache
                .picture_if_fresh(
                    finished_run,
                    id,
                    clock.now(),
                    PreviewRunLifetime::Finished(finished_at),
                )
                .is_some()
        );
        clock.advance(WINDOW_PREVIEW_TTL + Duration::from_secs(1));
        assert!(
            cache
                .picture_if_fresh(
                    finished_run,
                    id,
                    clock.now(),
                    PreviewRunLifetime::Finished(finished_at),
                )
                .is_none(),
            "expired terminal preview bytes must not be served before periodic prune"
        );
    }

    #[test]
    fn a_changed_run_is_broadcast_once_per_update() {
        let clock = ManualClock::default();
        let mut cache = WindowPreviewCache::new();
        let mut changes = cache.changes();
        let run = Id::new();
        cache.upsert(
            run,
            Id::new(),
            update("w1", Some(picture(8))),
            clock.now(),
            PreviewRunLifetime::Active,
        );
        assert_eq!(changes.try_recv(), Ok(run));
        assert!(changes.try_recv().is_err());
    }
}
