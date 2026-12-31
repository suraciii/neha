//! Live application handle metadata cache per Bot on one Computer connection.
//!
//! Handles (`app-1`, window ids, `obs-1`) are only meaningful on the
//! connection that issued them, so this cache lives inside [`super::link::LinkState`]
//! and clears automatically when the connection closes or is replaced.

use std::collections::{HashMap, VecDeque};

use neha::computer::ResolvedAppTarget;
use neha::id::Id;

/// The most application identities one Bot's live handle cache keeps.
const MAX_APP_IDENTITIES: usize = 128;
/// The most window titles one Bot's live handle cache keeps.
const MAX_APP_WINDOWS: usize = 128;
/// The most observations one Bot's live handle cache keeps.
const MAX_APP_OBSERVATIONS: usize = 32;

/// One application's display-safe identity from the live handle cache.
#[derive(Clone, Debug, PartialEq, Eq)]
struct AppIdentityMeta {
    canonical_app_id: String,
    app_name: String,
    bundle_id: Option<String>,
}

/// One window's application reference and title from the live handle cache.
#[derive(Clone, Debug, PartialEq, Eq)]
struct WindowMeta {
    app_ref: String,
    title: String,
}

/// One observation's application reference and window from the live handle
/// cache.
#[derive(Clone, Debug, PartialEq, Eq)]
struct ObservationMeta {
    app_ref: String,
    window: Option<String>,
}

/// One observation resolved to its application identity and named window.
struct ResolvedObservation<'a> {
    identity: &'a AppIdentityMeta,
    window: Option<(&'a str, Option<&'a str>)>,
}

/// A bounded table that evicts its oldest inserted key past its capacity.
#[derive(Debug)]
struct BoundedMap<V> {
    capacity: usize,
    entries: HashMap<String, V>,
    order: VecDeque<String>,
}

impl<V> BoundedMap<V> {
    fn new(capacity: usize) -> Self {
        Self {
            capacity,
            entries: HashMap::new(),
            order: VecDeque::new(),
        }
    }

    fn insert(&mut self, key: String, value: V) {
        if self.entries.insert(key.clone(), value).is_none() {
            self.order.push_back(key);
        }
        while self.order.len() > self.capacity {
            if let Some(oldest) = self.order.pop_front() {
                self.entries.remove(&oldest);
            }
        }
    }

    fn get(&self, key: &str) -> Option<&V> {
        self.entries.get(key)
    }

    fn get_mut(&mut self, key: &str) -> Option<&mut V> {
        self.entries.get_mut(key)
    }

    fn retain<F>(&mut self, mut keep: F)
    where
        F: FnMut(&String, &mut V) -> bool,
    {
        self.entries.retain(|k, v| keep(k, v));
        self.order.retain(|k| self.entries.contains_key(k));
    }
}

/// One Bot's live application handle metadata on one Computer connection.
#[derive(Debug)]
pub(super) struct BotAppMetadata {
    apps: BoundedMap<AppIdentityMeta>,
    windows: BoundedMap<WindowMeta>,
    observations: BoundedMap<ObservationMeta>,
}

impl BotAppMetadata {
    fn new() -> Self {
        Self {
            apps: BoundedMap::new(MAX_APP_IDENTITIES),
            windows: BoundedMap::new(MAX_APP_WINDOWS),
            observations: BoundedMap::new(MAX_APP_OBSERVATIONS),
        }
    }

    /// Resolves one observation to its application identity and named window.
    ///
    /// The legacy driver names no application handle; its window still names
    /// the application the window list reported.
    fn resolve_observation_ref(&self, observation: &str) -> Option<ResolvedObservation<'_>> {
        let observed = self.observations.get(observation)?;
        if let Some(identity) = self.apps.get(&observed.app_ref) {
            let window = match observed.window.as_deref() {
                Some(window) => {
                    let meta = self.windows.get(window);
                    if meta.is_some_and(|meta| meta.app_ref != observed.app_ref) {
                        return None;
                    }
                    let title = meta
                        .map(|meta| meta.title.as_str())
                        .filter(|title| !title.trim().is_empty());
                    Some((window, title))
                }
                None => None,
            };
            return Some(ResolvedObservation { identity, window });
        }
        let window = observed.window.as_deref()?;
        let meta = self.windows.get(window)?;
        let identity = self.apps.get(&meta.app_ref)?;
        let title = (!meta.title.trim().is_empty()).then_some(meta.title.as_str());
        Some(ResolvedObservation {
            identity,
            window: Some((window, title)),
        })
    }
}

/// Live application handle metadata for every Bot on one Computer connection.
///
/// The cache lives on the channel, so a replaced or dropped connection starts
/// empty and a handle one connection issued never resolves against another.
#[derive(Default)]
pub(super) struct AppHandleCache {
    bots: HashMap<Id, BotAppMetadata>,
}

impl AppHandleCache {
    pub(super) fn clear(&mut self) {
        self.bots.clear();
    }

    fn bot(&self, bot: Id) -> Option<&BotAppMetadata> {
        self.bots.get(&bot)
    }

    fn bot_mut(&mut self, bot: Id) -> &mut BotAppMetadata {
        self.bots.entry(bot).or_insert_with(BotAppMetadata::new)
    }

    /// Records one successful `app_windows` result for `bot`.
    ///
    /// A malformed or truncated result updates nothing: an entry is only
    /// stored from a complete JSON array of window records.
    pub(super) fn record_app_windows(&mut self, bot: Id, output: &str) {
        let Ok(serde_json::Value::Array(records)) = serde_json::from_str(output) else {
            return;
        };
        let meta = self.bot_mut(bot);
        for record in records {
            let Some(app_ref) = json_text(&record, "app") else {
                continue;
            };
            let app_name = json_text(&record, "app_name").or_else(|| json_text(&record, "name"));
            let bundle_id =
                json_text(&record, "bundle_id").or_else(|| json_text(&record, "bundleId"));
            // A current daemon reports the canonical identity it derived from
            // the bundle id, executable, or name; an older daemon omits it and
            // keeps the PR 1 derivation below.
            let explicit_canonical = json_text(&record, "canonical_app_id")
                .map(|canonical| canonical.trim().to_owned())
                .filter(|canonical| !canonical.is_empty());
            if let Some(app_name) = app_name {
                let existing = meta.apps.get(&app_ref).cloned();
                let identity_changed = |candidate: &str| {
                    existing
                        .as_ref()
                        .is_some_and(|previous| previous.canonical_app_id != candidate)
                };
                // Only inherit a previously recorded bundle_id when `app_ref`
                // still names the same application.
                let bundle_id = bundle_id.or_else(|| {
                    let prev = existing.as_ref()?;
                    if explicit_canonical
                        .as_deref()
                        .is_some_and(|canonical| canonical != prev.canonical_app_id)
                    {
                        return None;
                    }
                    prev.bundle_id.clone()
                });
                let canonical_app_id = explicit_canonical.unwrap_or_else(|| {
                    neha::computer::canonical_app_id(bundle_id.as_deref(), &app_name)
                });
                if identity_changed(&canonical_app_id) {
                    meta.windows.retain(|_, window| window.app_ref != app_ref);
                    meta.observations
                        .retain(|_, observation| observation.app_ref != app_ref);
                }
                meta.apps.insert(
                    app_ref.clone(),
                    AppIdentityMeta {
                        canonical_app_id,
                        app_name,
                        bundle_id,
                    },
                );
            } else if let Some(existing) = meta.apps.get_mut(&app_ref) {
                let previous_canonical = existing.canonical_app_id.clone();
                if let Some(canonical) = explicit_canonical {
                    if canonical != previous_canonical {
                        existing.bundle_id = bundle_id;
                    } else if let Some(bundle_id) = bundle_id {
                        existing.bundle_id = Some(bundle_id);
                    }
                    existing.canonical_app_id = canonical;
                } else if let Some(bundle_id) = bundle_id {
                    existing.canonical_app_id =
                        neha::computer::canonical_app_id(Some(&bundle_id), &existing.app_name);
                    existing.bundle_id = Some(bundle_id);
                }
                if existing.canonical_app_id != previous_canonical {
                    meta.windows.retain(|_, window| window.app_ref != app_ref);
                    meta.observations
                        .retain(|_, observation| observation.app_ref != app_ref);
                }
            }
            if let Some(window_id) =
                json_text(&record, "window_id").or_else(|| json_text(&record, "id"))
            {
                meta.windows.insert(
                    window_id,
                    WindowMeta {
                        app_ref: app_ref.clone(),
                        title: json_text(&record, "title").unwrap_or_default(),
                    },
                );
            }
        }
    }

    /// Records one successful `app_observe` result for `bot`.
    ///
    /// The first line names the application, window, and observation. A
    /// parenthesized application name fills in an identity the window list
    /// did not report, keeping any bundle id it did; a known window keeps its
    /// title.
    pub(super) fn record_app_observe(&mut self, bot: Id, output: &str) {
        let Some(header) = parse_app_observe_header(output) else {
            return;
        };
        let meta = self.bot_mut(bot);
        if let Some(app_name) = header.app_name
            && header.app_ref != "legacy"
        {
            let existing = meta.apps.get(&header.app_ref).cloned();
            let bundle_id = existing.as_ref().and_then(|meta| meta.bundle_id.clone());
            // Keep the daemon-reported canonical identity (such as a Windows
            // executable name when `bundle_id` is absent) instead of
            // overwriting it with a display-name fallback.
            let canonical_app_id =
                existing
                    .map(|meta| meta.canonical_app_id)
                    .unwrap_or_else(|| {
                        neha::computer::canonical_app_id(bundle_id.as_deref(), &app_name)
                    });
            meta.apps.insert(
                header.app_ref.clone(),
                AppIdentityMeta {
                    canonical_app_id,
                    app_name,
                    bundle_id,
                },
            );
        }
        if let Some(window) = &header.window {
            let existing = meta.windows.get(window).cloned();
            let title = existing
                .as_ref()
                .map(|meta| meta.title.clone())
                .unwrap_or_default();
            // The legacy driver names no application handle; keep the window's
            // known owner so it can still resolve through the window list.
            let app_ref = if header.app_ref == "legacy" {
                existing
                    .map(|meta| meta.app_ref)
                    .unwrap_or_else(|| header.app_ref.clone())
            } else {
                header.app_ref.clone()
            };
            meta.windows
                .insert(window.clone(), WindowMeta { app_ref, title });
        }
        meta.observations.insert(
            header.observation,
            ObservationMeta {
                app_ref: header.app_ref,
                window: header.window,
            },
        );
    }

    /// Resolves the real application and window one app tool call targets.
    pub(super) fn resolve_app_target(
        &self,
        bot: Id,
        arguments: &serde_json::Value,
    ) -> Option<ResolvedAppTarget> {
        let meta = self.bot(bot)?;
        let has_activate = arguments
            .get("actions")
            .and_then(serde_json::Value::as_array)
            .is_some_and(|actions| {
                actions.iter().any(|action| {
                    action.get("kind").and_then(serde_json::Value::as_str) == Some("activate")
                })
            });
        let mut target = resolve_app_arguments(meta, arguments)?;
        target.has_activate = has_activate;
        Some(target)
    }

    /// Resolves an `@obs-N:e<id>` element target back to its live `(app_ref, window)`
    /// handle pair.
    pub(super) fn resolve_observation_scope(
        &self,
        bot: Id,
        target: &str,
    ) -> Option<(String, Option<String>)> {
        let observation = observation_ref(target)?;
        let meta = self.bot(bot)?;
        let obs = meta.observations.get(observation)?;
        Some((obs.app_ref.clone(), obs.window.clone()))
    }
}

/// Returns one non-empty trimmed string field of a JSON record.
fn json_text(record: &serde_json::Value, key: &str) -> Option<String> {
    let text = record.get(key)?.as_str()?.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

/// One parsed `app_observe` header line.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct AppObserveHeader {
    pub(super) app_ref: String,
    pub(super) app_name: Option<String>,
    pub(super) window: Option<String>,
    pub(super) observation: String,
}

/// Parses the first line of an `app_observe` result.
///
/// The current daemon writes `app: app-1 (Notes)  window: w1  snapshot: obs-1`;
/// an older daemon omits the parenthesized name, and the legacy driver writes
/// the application's name or `legacy` in place of a handle.
pub(super) fn parse_app_observe_header(output: &str) -> Option<AppObserveHeader> {
    let line = output.lines().next()?.trim_end_matches('\r');
    let rest = line.strip_prefix("app: ")?;
    let (app_segment, rest) = rest.split_once("  window: ")?;
    let (window_segment, observation) = rest.split_once("  snapshot: ")?;
    let observation = observation.trim();
    if observation.is_empty() {
        return None;
    }
    let app_segment = app_segment.trim();
    let (app_ref, app_name) = match app_segment.split_once(" (") {
        Some((reference, name)) if name.ends_with(')') => {
            let name = name[..name.len() - 1].trim();
            (
                reference.trim(),
                (!name.is_empty()).then(|| name.to_owned()),
            )
        }
        _ => (app_segment, None),
    };
    if app_ref.is_empty() {
        return None;
    }
    let window_segment = window_segment.trim();
    let window = (!window_segment.is_empty() && window_segment != "application-wide")
        .then(|| window_segment.to_owned());
    Some(AppObserveHeader {
        app_ref: app_ref.to_owned(),
        app_name,
        window,
        observation: observation.to_owned(),
    })
}

/// Returns the `obs-N` token of an `@obs-N:e...` element reference.
fn observation_ref(target: &str) -> Option<&str> {
    let rest = target.strip_prefix('@')?;
    let (observation, element) = rest.split_once(':')?;
    (observation.starts_with("obs-") && !element.is_empty()).then_some(observation)
}

/// Every resolved application reference in one app tool call.
#[derive(Default)]
struct ResolvedReferences {
    identity: Option<(String, String)>,
    windows: Vec<(String, Option<String>)>,
}

impl ResolvedReferences {
    /// Adds one resolved reference, refusing one to another application.
    fn push(
        &mut self,
        identity: &AppIdentityMeta,
        window: Option<(&str, Option<&str>)>,
    ) -> Option<()> {
        match &self.identity {
            Some((canonical, _)) if canonical != &identity.canonical_app_id => return None,
            Some(_) => {}
            None => {
                self.identity =
                    Some((identity.canonical_app_id.clone(), identity.app_name.clone()));
            }
        }
        if let Some((window, title)) = window {
            self.windows
                .push((window.to_owned(), title.map(ToOwned::to_owned)));
        }
        Some(())
    }

    /// Returns the one window title the references agree on, when any.
    fn window_title(&self) -> Option<String> {
        let (first_window, first_title) = self.windows.first()?;
        if self
            .windows
            .iter()
            .all(|(window, _)| window == first_window)
        {
            return first_title.clone();
        }
        // A batch spanning several windows of one application shows a title
        // only when every window reports the same non-empty title.
        let title = first_title.as_deref().filter(|title| !title.is_empty())?;
        self.windows
            .iter()
            .all(|(_, other)| other.as_deref() == Some(title))
            .then(|| title.to_owned())
    }

    fn into_target(self) -> Option<ResolvedAppTarget> {
        let window_title = self.window_title();
        let (canonical_app_id, app_name) = self.identity?;
        Some(ResolvedAppTarget {
            canonical_app_id,
            app_name,
            window_title,
            has_activate: false,
        })
    }
}

/// Resolves the target of one app tool call from the live handle cache.
///
/// A call can name its application and window directly and can also name
/// observation targets from several applications in one `app_act` batch. It
/// resolves only when every reference resolves to the same application;
/// otherwise `None` lets callers fall back to a handle-free label instead of
/// naming one application for work on another.
fn resolve_app_arguments(
    meta: &BotAppMetadata,
    arguments: &serde_json::Value,
) -> Option<ResolvedAppTarget> {
    let mut references = ResolvedReferences::default();
    if let Some(app) = arguments
        .get("app")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|app| !app.is_empty())
    {
        let identity = meta.apps.get(app)?;
        references.push(identity, None)?;
    }
    if let Some(window) = arguments
        .get("window")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|window| !window.is_empty())
    {
        let meta_window = meta.windows.get(window)?;
        let identity = meta.apps.get(&meta_window.app_ref)?;
        let title = (!meta_window.title.trim().is_empty()).then_some(meta_window.title.as_str());
        references.push(identity, Some((window, title)))?;
    }
    // Legacy app commands name one observation ref at the top level, while
    // the normalized app_act batch nests the same ref under `actions`. Both
    // forms resolve through the observation cache; a non-ref target keeps the
    // previous app/window-only behavior.
    if let Some(target) = arguments
        .get("target")
        .and_then(serde_json::Value::as_str)
        .filter(|target| target.starts_with('@'))
    {
        let observation = observation_ref(target)?;
        let resolved = meta.resolve_observation_ref(observation)?;
        references.push(resolved.identity, resolved.window)?;
    }
    if let Some(actions) = arguments
        .get("actions")
        .and_then(serde_json::Value::as_array)
    {
        for action in actions {
            let Some(target) = action.get("target") else {
                continue;
            };
            if target.is_null() {
                continue;
            }
            let observation = observation_ref(target.as_str()?)?;
            let resolved = meta.resolve_observation_ref(observation)?;
            references.push(resolved.identity, resolved.window)?;
        }
    }
    references.into_target()
}
