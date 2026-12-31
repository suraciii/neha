//! Safe, bounded, watermark-based reads of coding-agent native transcripts.
//!
//! Layer 1 (`neha::coding_transcript`) owns parsing; this module owns only the
//! Computer-side file system boundary: effective session HOME resolution,
//! whitelist path location, symlink refusal, byte-offset watermarks, DSH zstd
//! frame decoding, OpenCode's bounded read-only CLI call, and historical
//! time-window slices.

use std::collections::BTreeSet;
use std::io::{Read as _, Seek as _, SeekFrom};
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use neha::coding_conversation::{
    CodingAgentKind, CodingConversationTurn, detect_coding_agent_command,
    extract_session_id_from_command, is_safe_session_id,
};
use neha::coding_transcript::{
    CodingTranscriptSlice, TranscriptSlice, TranscriptWindow, parse_agy_history_cwd,
    parse_dsh_transcript, parse_opencode_export, parse_transcript_metadata, parse_transcript_slice,
};
use neha::time::Timestamp;
use tokio::io::AsyncReadExt as _;

use super::fs::{OpenBelowError, is_reparse_point, open_file_below_root};
use super::{LocalRuntime, Mode};

/// The most bytes one incremental transcript read consumes.
pub(crate) const MAX_TRANSCRIPT_READ_BYTES: usize = 8 * 1024 * 1024;
/// The most decompressed text one DSH read accepts.
const MAX_TRANSCRIPT_DECOMPRESSED_BYTES: usize = 8 * 1024 * 1024;
/// The most bytes one historical transcript file may occupy.
const MAX_HISTORICAL_TRANSCRIPT_FILE_BYTES: u64 = 64 * 1024 * 1024;
/// The most bytes one transcript header probe reads.
const MAX_TRANSCRIPT_HEAD_BYTES: usize = 256 * 1024;
/// The most bytes one DSH projection cache may occupy.
const MAX_TRANSCRIPT_PROJCACHE_BYTES: usize = 1024 * 1024;
/// The most bytes of AGY history read for a candidate's cwd.
const MAX_TRANSCRIPT_HISTORY_BYTES: usize = 512 * 1024;
/// The most directory entries one baseline or candidate scan visits.
const MAX_TRANSCRIPT_SCAN_ENTRIES: usize = 4096;
/// The longest bounded OpenCode export call waits.
const OPENCODE_TIMEOUT: Duration = Duration::from_secs(5);
/// How long one running OpenCode export result is reused.
const OPENCODE_REFRESH_INTERVAL: Duration = Duration::from_secs(5);
/// Files that sit beside session data and are never session text.
const NEVER_READ: [&str; 7] = [
    ".credentials.yaml",
    ".env",
    "auth.json",
    "antigravity-oauth-token",
    "oauth-token",
    "credentials.json",
    "settings.json",
];

/// The effective, host-side HOME and session roots one process sees.
#[derive(Clone, Debug)]
pub(crate) struct TranscriptContext {
    /// Managed workspace root (`Some` in `Mode::Managed`, `None` in `Mode::Machine`).
    workspace_root: Option<PathBuf>,
    /// Whether the agent runs in a Hosted bubblewrap sandbox (host `opencode`
    /// export must never be spawned for a Hosted session).
    hosted: bool,
    /// Authoritative search `PATH` for bounded `opencode` export invocations.
    opencode_path: String,
    /// Temporary directory passed to isolated `opencode` export invocations.
    tmpdir: PathBuf,
    home: PathBuf,
    dsh_home: PathBuf,
    codex_home: PathBuf,
    /// The process working directory as the agent itself reports it.
    cwd_agent: String,
    /// Whether the agent process runs with a cleared, daemon-independent
    /// environment (Managed, Worker, and Hosted sandboxes).
    isolated_env: bool,
}

impl TranscriptContext {
    fn session_root(&self, kind: CodingAgentKind) -> Option<PathBuf> {
        match kind {
            CodingAgentKind::Agy => Some(
                self.home
                    .join(".gemini")
                    .join("antigravity-cli")
                    .join("brain"),
            ),
            CodingAgentKind::Claude => Some(self.home.join(".claude").join("projects")),
            CodingAgentKind::Codex => Some(self.codex_home.join("sessions")),
            CodingAgentKind::Pi => Some(self.home.join(".pi").join("agent").join("sessions")),
            CodingAgentKind::Dsh => Some(self.dsh_home.join("sessions")),
            CodingAgentKind::Opencode => None,
        }
    }

    fn trust_root(&self, kind: CodingAgentKind) -> Option<&Path> {
        if let Some(root) = &self.workspace_root {
            return Some(root.as_path());
        }
        match kind {
            CodingAgentKind::Dsh => Some(&self.dsh_home),
            CodingAgentKind::Codex => Some(&self.codex_home),
            CodingAgentKind::Agy
            | CodingAgentKind::Claude
            | CodingAgentKind::Pi
            | CodingAgentKind::Opencode => Some(&self.home),
        }
    }

    fn agy_root(&self) -> PathBuf {
        self.home.join(".gemini").join("antigravity-cli")
    }

    fn dsh_projcache_dir(&self) -> PathBuf {
        self.dsh_home
            .join("storages")
            .join("session_projcache")
            .join("sessions")
    }
}

/// One entry in the Computer-wide fresh-session concurrency table.
struct TranscriptActivity {
    id: String,
    kind: CodingAgentKind,
    cwd: String,
    fresh: bool,
    active: Arc<AtomicBool>,
}

/// The active transcript-producing sessions of one Computer.
pub(crate) struct TranscriptActivityRegistry {
    entries: Mutex<Vec<TranscriptActivity>>,
}

impl TranscriptActivityRegistry {
    /// Builds an empty registry shared by one Computer's session manager.
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Self {
            entries: Mutex::new(Vec::new()),
        })
    }

    fn register(
        &self,
        id: &str,
        kind: CodingAgentKind,
        cwd: String,
        fresh: bool,
    ) -> Arc<AtomicBool> {
        let active = Arc::new(AtomicBool::new(true));
        let mut entries = self
            .entries
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        entries.retain(|entry| entry.active.load(Ordering::SeqCst));
        entries.push(TranscriptActivity {
            id: id.to_owned(),
            kind,
            cwd,
            fresh,
            active: Arc::clone(&active),
        });
        active
    }

    fn has_concurrent_fresh(&self, current_id: &str, kind: CodingAgentKind, cwd: &str) -> bool {
        let mut entries = self
            .entries
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        entries.retain(|entry| entry.active.load(Ordering::SeqCst));
        entries.iter().any(|entry| {
            entry.id != current_id && entry.kind == kind && entry.fresh && entry.cwd == cwd
        })
    }
}

/// The reduced observation one `conversation_turn` merges with the stream.
#[derive(Clone, Debug, Default)]
pub(crate) struct TranscriptObservation {
    /// `None` when no safe transcript could be read; `Some` is readable.
    pub(crate) slice: Option<TranscriptSlice>,
    /// The transcript file's newest modification instant.
    pub(crate) last_activity_at: Option<Timestamp>,
}

struct TrackerState {
    session_id: Option<String>,
    bound_path: Option<PathBuf>,
    offset: u64,
    fresh: bool,
    baseline: Option<Arc<BTreeSet<PathBuf>>>,
    baseline_complete: bool,
    ambiguous: bool,
    blocked: bool,
    ended_at: Option<Timestamp>,
}

struct OpencodeCache {
    at: Instant,
    exited: bool,
    observation: TranscriptObservation,
}

/// One session's transcript watermark, binding state, and safe reader.
pub(crate) struct TranscriptTracker {
    kind: CodingAgentKind,
    context: TranscriptContext,
    started_at: SystemTime,
    started_wall: Timestamp,
    state: Mutex<TrackerState>,
    activities: Arc<TranscriptActivityRegistry>,
    process_id: String,
    active: Arc<AtomicBool>,
    opencode_cache: Mutex<Option<OpencodeCache>>,
    /// Serializes one tracker's observations so concurrent reads cannot race
    /// on binding, watermarks, or the opencode cache.
    observe_lock: tokio::sync::Mutex<()>,
}

impl Drop for TranscriptTracker {
    fn drop(&mut self) {
        self.active.store(false, Ordering::SeqCst);
    }
}

impl TranscriptTracker {
    /// Marks this session ended so its fresh-session entry no longer blocks
    /// another session's new-file binding.
    pub(crate) fn mark_ended(&self) {
        self.active.store(false, Ordering::SeqCst);
        let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        state.ended_at.get_or_insert_with(Timestamp::now);
    }

    /// Reads the current incremental transcript slice and fuses nothing yet;
    /// the caller passes the result into `merge_stream_and_transcript`.
    pub(crate) async fn observe(
        &self,
        stream: &CodingConversationTurn,
        running: bool,
    ) -> TranscriptObservation {
        let _guard = self.observe_lock.lock().await;
        if self.kind == CodingAgentKind::Opencode {
            self.observe_opencode(stream, running).await
        } else {
            self.observe_file(stream, running).await
        }
    }

    async fn observe_file(
        &self,
        stream: &CodingConversationTurn,
        running: bool,
    ) -> TranscriptObservation {
        let (
            blocked,
            fresh,
            mut session_id,
            baseline_complete,
            ambiguous,
            baseline,
            mut offset,
            mut bound_path,
        ) = {
            let state = self.state.lock().unwrap_or_else(|error| error.into_inner());
            (
                state.blocked,
                state.fresh,
                state.session_id.clone(),
                state.baseline_complete,
                state.ambiguous,
                state.baseline.clone(),
                state.offset,
                state.bound_path.clone(),
            )
        };
        if blocked {
            return TranscriptObservation::default();
        }
        if session_id.is_none() && fresh {
            if let Some(id) = stream
                .agent_session_id
                .as_deref()
                .filter(|id| is_safe_session_id(id))
            {
                let kind = self.kind;
                let context = self.context.clone();
                let started_at = self.started_at;
                let baseline_complete_snapshot = baseline_complete;
                let baseline_snapshot = baseline.clone();
                let id_owned = id.to_owned();
                let outcome = tokio::task::spawn_blocking(move || {
                    bind_stream_id_blocking(
                        kind,
                        &context,
                        &id_owned,
                        started_at,
                        baseline_complete_snapshot,
                        baseline_snapshot.as_deref(),
                    )
                })
                .await
                .unwrap_or(StreamBindOutcome::Rejected);
                if let StreamBindOutcome::Bound(path) = outcome {
                    let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
                    state.session_id = Some(id.to_owned());
                    state.bound_path = path.clone();
                    state.offset = 0;
                    state.fresh = false;
                    session_id = Some(id.to_owned());
                    bound_path = path;
                    offset = 0;
                }
            }
            if session_id.is_none()
                && !ambiguous
                && baseline_complete
                && let Some(baseline_snapshot) = baseline
            {
                let kind = self.kind;
                let context = self.context.clone();
                let started_at = self.started_at;
                let cwd_agent = context.cwd_agent.clone();
                let activities = Arc::clone(&self.activities);
                let process_id = self.process_id.clone();
                let outcome = tokio::task::spawn_blocking(move || {
                    bind_unique_new_file_blocking(
                        kind,
                        &context,
                        &baseline_snapshot,
                        started_at,
                        &cwd_agent,
                        &activities,
                        &process_id,
                    )
                })
                .await
                .unwrap_or(UniqueBindOutcome::Rejected);
                match outcome {
                    UniqueBindOutcome::Ambiguous => {
                        let mut state =
                            self.state.lock().unwrap_or_else(|error| error.into_inner());
                        state.ambiguous = true;
                    }
                    UniqueBindOutcome::Bound { id, path } => {
                        let mut state =
                            self.state.lock().unwrap_or_else(|error| error.into_inner());
                        state.session_id = Some(id.clone());
                        state.bound_path = Some(path.clone());
                        state.offset = 0;
                        state.fresh = false;
                        session_id = Some(id);
                        bound_path = Some(path);
                        offset = 0;
                    }
                    UniqueBindOutcome::Rejected => {}
                }
            }
        }
        let Some(id) = session_id else {
            return TranscriptObservation::default();
        };
        if bound_path.is_none() {
            let kind = self.kind;
            let context = self.context.clone();
            let id_for_locate = id.clone();
            let outcome = tokio::task::spawn_blocking(move || {
                locate_transcript_file(kind, &context, &id_for_locate)
            })
            .await
            .unwrap_or(LocateOutcome::Missing);
            match outcome {
                LocateOutcome::Found(path) => {
                    let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
                    if state.blocked {
                        return TranscriptObservation::default();
                    }
                    state.bound_path = Some(path.clone());
                    bound_path = Some(path);
                }
                LocateOutcome::Missing => return TranscriptObservation::default(),
                LocateOutcome::Unsafe(_) => {
                    let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
                    state.blocked = true;
                    return TranscriptObservation::default();
                }
            }
        }
        let Some(path) = bound_path else {
            return TranscriptObservation::default();
        };
        let kind = self.kind;
        let context = self.context.clone();
        let started_at = self.started_at;
        let observation = tokio::task::spawn_blocking(move || {
            read_file_observation(kind, &context, &id, &path, offset, started_at, running)
        })
        .await
        .ok()
        .flatten();
        observation.unwrap_or_default()
    }

    async fn observe_opencode(
        &self,
        stream: &CodingConversationTurn,
        running: bool,
    ) -> TranscriptObservation {
        let (id, ended_at) = {
            let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
            if state.session_id.is_none() {
                if let Some(id) = stream
                    .agent_session_id
                    .as_deref()
                    .filter(|id| is_safe_session_id(id))
                {
                    state.session_id = Some(id.to_owned());
                } else {
                    return TranscriptObservation::default();
                }
            }
            (state.session_id.clone().unwrap_or_default(), state.ended_at)
        };
        let exited = !running;
        {
            let cache = self
                .opencode_cache
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            if let Some(cache) = cache.as_ref()
                && cache.exited == exited
                && (exited || cache.at.elapsed() < OPENCODE_REFRESH_INTERVAL)
            {
                return cache.observation.clone();
            }
        }
        let window = Some(TranscriptWindow {
            started_at: self.started_wall,
            ended_at: if running {
                None
            } else {
                Some(ended_at.unwrap_or_else(Timestamp::now))
            },
        });
        let observation = match run_opencode_export(&self.context, &id).await {
            Ok(text) => match parse_opencode_export(&text, window.as_ref()) {
                Some(mut slice) => {
                    if slice.session_id.is_none() {
                        slice.session_id = Some(id);
                    }
                    let last = slice.last_activity_at;
                    TranscriptObservation {
                        slice: Some(slice),
                        last_activity_at: last,
                    }
                }
                None => TranscriptObservation::default(),
            },
            Err(()) => TranscriptObservation::default(),
        };
        let mut cache = self
            .opencode_cache
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        *cache = Some(OpencodeCache {
            at: Instant::now(),
            exited,
            observation: observation.clone(),
        });
        observation
    }
}

enum StreamBindOutcome {
    Bound(Option<PathBuf>),
    Rejected,
}

/// Resolves a fresh session reported by the agent's stream without trusting an
/// incomplete or stale baseline.
fn bind_stream_id_blocking(
    kind: CodingAgentKind,
    context: &TranscriptContext,
    id: &str,
    started_at: SystemTime,
    baseline_complete: bool,
    baseline: Option<&BTreeSet<PathBuf>>,
) -> StreamBindOutcome {
    if !baseline_complete {
        return StreamBindOutcome::Rejected;
    }
    let Some(baseline) = baseline else {
        return StreamBindOutcome::Rejected;
    };
    match locate_transcript_file(kind, context, id) {
        LocateOutcome::Found(path) => {
            if baseline.contains(&path) {
                // An existing file such as `claude --continue` must never be
                // read from offset 0: that would expose pre-spawn history.
                return StreamBindOutcome::Rejected;
            }
            let Ok((_file, metadata)) = open_verified_session_file(context, kind, &path) else {
                return StreamBindOutcome::Rejected;
            };
            if metadata
                .modified()
                .is_ok_and(|modified| modified < started_at)
            {
                return StreamBindOutcome::Rejected;
            }
            StreamBindOutcome::Bound(Some(path))
        }
        LocateOutcome::Missing => StreamBindOutcome::Bound(None),
        LocateOutcome::Unsafe(_) => StreamBindOutcome::Rejected,
    }
}

enum UniqueBindOutcome {
    Bound { id: String, path: PathBuf },
    Ambiguous,
    Rejected,
}

fn bind_unique_new_file_blocking(
    kind: CodingAgentKind,
    context: &TranscriptContext,
    baseline: &BTreeSet<PathBuf>,
    started_at: SystemTime,
    cwd_agent: &str,
    activities: &TranscriptActivityRegistry,
    process_id: &str,
) -> UniqueBindOutcome {
    let scan = scan_session_files(kind, context);
    if !scan.complete {
        return UniqueBindOutcome::Rejected;
    }
    let mut candidates: Vec<PathBuf> = scan
        .files
        .iter()
        .filter(|path| !baseline.contains(*path))
        .filter(|path| !file_modified_before(path, started_at))
        .cloned()
        .collect();
    if candidates.len() >= 2 {
        return UniqueBindOutcome::Ambiguous;
    }
    if candidates.len() != 1 {
        return UniqueBindOutcome::Rejected;
    }
    let path = candidates.remove(0);
    let (metadata, cwd) = match read_candidate_binding_info(kind, context, &path) {
        Some(info) => info,
        None => return UniqueBindOutcome::Rejected,
    };
    let Some(cwd) = cwd else {
        return UniqueBindOutcome::Rejected;
    };
    if normalize_cwd(cwd_agent).as_deref() != normalize_cwd(&cwd).as_deref() {
        return UniqueBindOutcome::Rejected;
    }
    if activities.has_concurrent_fresh(process_id, kind, cwd_agent) {
        return UniqueBindOutcome::Rejected;
    }
    let Some(id) = metadata
        .session_id
        .or_else(|| session_id_from_path(kind, context, &path))
        .filter(|id| is_safe_session_id(id))
    else {
        return UniqueBindOutcome::Rejected;
    };
    UniqueBindOutcome::Bound { id, path }
}

fn read_file_observation(
    kind: CodingAgentKind,
    context: &TranscriptContext,
    id: &str,
    path: &Path,
    offset: u64,
    started_at: SystemTime,
    running: bool,
) -> Option<TranscriptObservation> {
    let read = match read_transcript_bytes(context, kind, path, offset, MAX_TRANSCRIPT_READ_BYTES) {
        Ok(Some(read)) => read,
        Ok(None) | Err(_) => return None,
    };
    let mtime = read.mtime;
    let (mut slice, truncated) = if kind == CodingAgentKind::Dsh {
        if read.bytes.is_empty() {
            if running
                && let Some((text, modified)) = read_projcache_with_modified(context, id)
                && modified.is_some_and(|modified| modified >= started_at)
            {
                let mut slice = parse_dsh_transcript("", Some(&text), None);
                if slice.session_id.is_none() {
                    slice.session_id = Some(id.to_owned());
                }
                slice.truncated |= read.truncated;
                let last_activity_at = modified.and_then(system_time_to_timestamp).or(mtime);
                return Some(TranscriptObservation {
                    slice: Some(slice),
                    last_activity_at,
                });
            }
            (TranscriptSlice::default(), false)
        } else {
            let (text, frames, truncated) =
                decompress_zstd_frames(&read.bytes, MAX_TRANSCRIPT_DECOMPRESSED_BYTES);
            if frames == 0 {
                return None;
            }
            let projcache = read_projcache(context, id);
            (
                parse_dsh_transcript(&text, projcache.as_deref(), None),
                truncated,
            )
        }
    } else if read.bytes.is_empty() {
        (TranscriptSlice::default(), false)
    } else {
        let text = String::from_utf8_lossy(&read.bytes);
        (parse_transcript_slice(kind, &text, None), false)
    };
    if slice.session_id.is_none() {
        slice.session_id = Some(id.to_owned());
    }
    slice.truncated |= read.truncated || truncated;
    Some(TranscriptObservation {
        slice: Some(slice),
        last_activity_at: mtime,
    })
}

impl LocalRuntime {
    /// Prepares one session's transcript tracker before its child is spawned.
    ///
    /// For a resumed session this records the current file length as the byte
    /// offset watermark. For a fresh session it records a light baseline of
    /// existing session files and leaves binding to a stream-reported id or a
    /// strict unique-new-file check.
    pub(crate) async fn prepare_transcript(
        &self,
        command: &str,
        cwd: Option<&str>,
        env: &[(String, String)],
        activities: Arc<TranscriptActivityRegistry>,
        process_id: &str,
    ) -> Option<TranscriptTracker> {
        let kind = detect_coding_agent_command(command)?;
        let session_id = extract_session_id_from_command(kind, command);
        let fresh = session_id.is_none();
        let handle = self.read_handle();
        let cwd = cwd.map(str::to_owned);
        let env = env.to_vec();
        let (context, started_at, started_wall, state) = tokio::task::spawn_blocking(move || {
            let context = handle.transcript_context(kind, cwd.as_deref(), &env)?;
            let started_at = SystemTime::now();
            let started_wall = Timestamp::now();
            let mut state = TrackerState {
                session_id: session_id.clone(),
                bound_path: None,
                offset: 0,
                fresh,
                baseline: None,
                baseline_complete: false,
                ambiguous: false,
                blocked: false,
                ended_at: None,
            };
            if let Some(id) = &session_id {
                if kind != CodingAgentKind::Opencode {
                    match locate_transcript_file(kind, &context, id) {
                        LocateOutcome::Found(path) => {
                            if let Ok(read) = read_plain_metadata(&context, kind, &path) {
                                state.offset = read.len;
                                state.bound_path = Some(path);
                            } else {
                                state.blocked = true;
                            }
                        }
                        LocateOutcome::Missing => {}
                        LocateOutcome::Unsafe(_) => state.blocked = true,
                    }
                }
            } else if kind != CodingAgentKind::Opencode {
                let scan = scan_session_files(kind, &context);
                state.baseline = Some(Arc::new(scan.files));
                state.baseline_complete = scan.complete;
            }
            Some((context, started_at, started_wall, state))
        })
        .await
        .ok()
        .flatten()?;
        let active = activities.register(process_id, kind, context.cwd_agent.clone(), fresh);
        Some(TranscriptTracker {
            kind,
            context,
            started_at,
            started_wall,
            state: Mutex::new(state),
            activities,
            process_id: process_id.to_owned(),
            active,
            opencode_cache: Mutex::new(None),
            observe_lock: tokio::sync::Mutex::new(()),
        })
    }

    fn transcript_context(
        &self,
        kind: CodingAgentKind,
        cwd: Option<&str>,
        env: &[(String, String)],
    ) -> Option<TranscriptContext> {
        let requested_cwd = self.resolve_session_cwd(cwd).ok().flatten();
        let raw_cwd = requested_cwd.unwrap_or_else(|| self.base().to_path_buf());
        let host_cwd = match self.mode {
            Mode::Managed => raw_cwd,
            Mode::Machine => canonical_if_real_dir(&raw_cwd),
        };
        let default_home = if matches!(self.mode, Mode::Machine) {
            super::toolchain_path::machine_home().unwrap_or_else(|| self.root.clone())
        } else if self.container || self.hosted.is_some() {
            self.cwd
                .clone()
                .filter(|cwd| path_within(cwd, &self.root))
                .unwrap_or_else(|| self.root.clone())
        } else {
            self.root.clone()
        };
        let home = match env_last(env, "HOME") {
            Some(value) => {
                let mapped = self.map_agent_path(kind, value, &host_cwd)?;
                match self.mode {
                    Mode::Managed => mapped,
                    Mode::Machine => canonical_if_real_dir(&mapped),
                }
            }
            None => match self.mode {
                Mode::Managed => default_home,
                Mode::Machine => canonical_if_real_dir(&default_home),
            },
        };
        let dsh_home = if let Some(value) = env_last(env, "DSH_HOME") {
            let mapped = self.map_agent_path(kind, value, &host_cwd)?;
            match self.mode {
                Mode::Managed => mapped,
                Mode::Machine => canonical_if_real_dir(&mapped),
            }
        } else if matches!(self.mode, Mode::Machine) {
            match std::env::var_os("DSH_HOME").filter(|value| !value.is_empty()) {
                Some(value) => canonical_if_real_dir(&PathBuf::from(value)),
                None => home.join(".dsh"),
            }
        } else {
            home.join(".dsh")
        };
        let codex_home = if let Some(value) = env_last(env, "CODEX_HOME") {
            let mapped = self.map_agent_path(kind, value, &host_cwd)?;
            match self.mode {
                Mode::Managed => mapped,
                Mode::Machine => canonical_if_real_dir(&mapped),
            }
        } else if matches!(self.mode, Mode::Machine) {
            match std::env::var_os("CODEX_HOME").filter(|value| !value.is_empty()) {
                Some(value) => canonical_if_real_dir(&PathBuf::from(value)),
                None => home.join(".codex"),
            }
        } else {
            home.join(".codex")
        };
        let cwd_agent = if self.hosted.is_some() {
            let relative = host_cwd.strip_prefix(&self.root).ok()?;
            let mut path = String::from("/workspace");
            if !relative.as_os_str().is_empty() {
                path.push('/');
                path.push_str(&relative.to_string_lossy().replace('\\', "/"));
            }
            normalize_cwd(&path)?
        } else {
            normalize_cwd(&host_cwd.to_string_lossy())?
        };
        let workspace_root = matches!(self.mode, Mode::Managed).then(|| self.root.clone());
        let hosted = self.hosted.is_some();
        #[cfg(not(windows))]
        let opencode_path = self.unix_shell_path(&std::env::var_os("PATH").unwrap_or_default());
        #[cfg(windows)]
        let opencode_path = self.windows_shell_path(&std::env::var_os("PATH").unwrap_or_default());
        let tmpdir = match self.mode {
            Mode::Managed if self.container || hosted => PathBuf::from("/tmp"),
            Mode::Managed => self.root.join(".tmp"),
            Mode::Machine => std::env::temp_dir(),
        };
        let context = TranscriptContext {
            workspace_root,
            hosted,
            opencode_path,
            tmpdir,
            home,
            dsh_home,
            codex_home,
            cwd_agent,
            isolated_env: self.container || hosted || matches!(self.mode, Mode::Managed),
        };
        if matches!(self.mode, Mode::Machine) {
            if let Some(root) = context.trust_root(kind)
                && self.refuses_machine_path(root)
            {
                return None;
            }
            if let Some(session_root) = context.session_root(kind)
                && self.refuses_machine_path(&session_root)
            {
                return None;
            }
        }
        Some(context)
    }

    fn map_agent_path(
        &self,
        _kind: CodingAgentKind,
        raw: &str,
        host_cwd: &Path,
    ) -> Option<PathBuf> {
        let value = raw.trim();
        if value.is_empty() {
            return None;
        }
        if self.hosted.is_some() {
            let sandbox_path = if value.starts_with('/') {
                PathBuf::from(value)
            } else {
                let relative_cwd = host_cwd
                    .strip_prefix(&self.root)
                    .ok()
                    .map(|relative| {
                        let mut path = PathBuf::from("/workspace");
                        if !relative.as_os_str().is_empty() {
                            path.push(relative);
                        }
                        path
                    })
                    .unwrap_or_else(|| PathBuf::from("/workspace"));
                relative_cwd.join(value)
            };
            let mut normalized = PathBuf::new();
            for component in sandbox_path.components() {
                match component {
                    Component::RootDir => normalized.push(Path::new("/")),
                    Component::CurDir => {}
                    Component::Normal(part) => normalized.push(part),
                    Component::ParentDir | Component::Prefix(_) => return None,
                }
            }
            let relative = normalized.strip_prefix("/workspace").ok()?;
            if relative
                .components()
                .any(|component| !matches!(component, Component::Normal(_)))
            {
                return None;
            }
            return Some(self.root.join(relative));
        }
        let path = Path::new(value);
        let resolved = if path.is_absolute() {
            path.to_path_buf()
        } else {
            host_cwd.join(path)
        };
        let resolved = normalize_lexical(&resolved)?;
        if matches!(self.mode, Mode::Managed) && !path_within(&resolved, &self.root) {
            return None;
        }
        Some(resolved)
    }
}

/// Reads one historical transcript slice for the read-only RPC.
pub(crate) async fn read_historical_slice(
    runtime: &LocalRuntime,
    tool: CodingAgentKind,
    agent_session_id: &str,
    started_at: Timestamp,
    ended_at: Timestamp,
) -> Result<CodingTranscriptSlice, String> {
    if !is_safe_session_id(agent_session_id) {
        return Err("agent_session_id is not a safe session identifier".to_owned());
    }
    if ended_at < started_at {
        return Err("started_at is after ended_at".to_owned());
    }
    if tool == CodingAgentKind::Opencode {
        let handle = runtime.read_handle();
        let context =
            tokio::task::spawn_blocking(move || handle.transcript_context(tool, None, &[]))
                .await
                .ok()
                .flatten()
                .ok_or_else(|| "this Computer cannot resolve a safe transcript home".to_owned())?;
        let Ok(text) = run_opencode_export(&context, agent_session_id).await else {
            return Ok(CodingTranscriptSlice::unreadable(agent_session_id));
        };
        let window = TranscriptWindow::bounded(started_at, ended_at);
        return Ok(match parse_opencode_export(&text, Some(&window)) {
            Some(mut slice) => {
                if slice.session_id.is_none() {
                    slice.session_id = Some(agent_session_id.to_owned());
                }
                CodingTranscriptSlice::from_slice(agent_session_id, &slice)
            }
            None => CodingTranscriptSlice::unreadable(agent_session_id),
        });
    }
    let handle = runtime.read_handle();
    let id = agent_session_id.to_owned();
    tokio::task::spawn_blocking(move || -> Result<CodingTranscriptSlice, String> {
        let context = handle
            .transcript_context(tool, None, &[])
            .ok_or_else(|| "this Computer cannot resolve a safe transcript home".to_owned())?;
        let window = TranscriptWindow::bounded(started_at, ended_at);
        let path = match locate_transcript_file(tool, &context, &id) {
            LocateOutcome::Found(path) => path,
            LocateOutcome::Missing => {
                return Ok(CodingTranscriptSlice::unreadable(&id));
            }
            LocateOutcome::Unsafe(reason) => return Err(reason),
        };
        let read = read_historical_bytes(&context, tool, &path)?;
        let (text, truncated) = if tool == CodingAgentKind::Dsh {
            let (text, frames, truncated) =
                decompress_zstd_frames(&read.bytes, MAX_TRANSCRIPT_DECOMPRESSED_BYTES);
            if frames == 0 && !read.bytes.is_empty() {
                return Ok(CodingTranscriptSlice::unreadable(&id));
            }
            (text, truncated)
        } else {
            let bytes = if read.drop_first_line {
                read.bytes
                    .iter()
                    .position(|byte| *byte == b'\n')
                    .map_or(&[][..], |index| &read.bytes[index + 1..])
            } else {
                &read.bytes[..]
            };
            (String::from_utf8_lossy(bytes).into_owned(), false)
        };
        let projcache = if tool == CodingAgentKind::Dsh {
            read_projcache(&context, &id)
        } else {
            None
        };
        let mut slice = if tool == CodingAgentKind::Dsh {
            parse_dsh_transcript(&text, projcache.as_deref(), Some(&window))
        } else {
            parse_transcript_slice(tool, &text, Some(&window))
        };
        if slice.session_id.is_none() {
            slice.session_id = Some(id.clone());
        }
        slice.truncated |= truncated || read.truncated;
        Ok(CodingTranscriptSlice::from_slice(&id, &slice))
    })
    .await
    .map_err(|_| "the transcript read could not be started".to_owned())?
}

fn env_last<'a>(env: &'a [(String, String)], key: &str) -> Option<&'a str> {
    env.iter()
        .rev()
        .find(|(name, value)| name == key && !value.trim().is_empty())
        .map(|(_, value)| value.as_str())
}

/// Canonicalizes `path` only when its final component is a real directory (not
/// a symlink or reparse point), preserving macOS `/var -> /private/var`
/// resolution and folding Windows verbatim `\\?\` prefixes to standard DOS
/// spelling while keeping symlinked roots uncanonicalized so later `O_NOFOLLOW`
/// checks refuse them.
fn canonical_if_real_dir(path: &Path) -> PathBuf {
    let Ok(metadata) = std::fs::symlink_metadata(path) else {
        return path.to_path_buf();
    };
    if metadata.file_type().is_symlink() || is_reparse_point(&metadata) || !metadata.is_dir() {
        return path.to_path_buf();
    }
    std::fs::canonicalize(path)
        .map(|canonical| super::fs::normalize_dos_path(&canonical))
        .unwrap_or_else(|_| path.to_path_buf())
}

fn normalize_lexical(path: &Path) -> Option<PathBuf> {
    let mut output = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(prefix) => output.push(prefix.as_os_str()),
            Component::RootDir => output.push(Path::new(std::path::MAIN_SEPARATOR_STR)),
            Component::CurDir => {}
            Component::ParentDir => {
                if !output.pop() {
                    return None;
                }
            }
            Component::Normal(part) => output.push(part),
        }
    }
    Some(output)
}

fn normalize_cwd(value: &str) -> Option<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut text = trimmed.replace('\\', "/");
    while text.len() > 1 && text.ends_with('/') {
        text.pop();
    }
    if cfg!(windows) {
        text.make_ascii_lowercase();
    }
    Some(text)
}

fn path_within(path: &Path, root: &Path) -> bool {
    path == root || path.starts_with(root)
}

fn file_modified_before(path: &Path, started_at: SystemTime) -> bool {
    std::fs::symlink_metadata(path)
        .and_then(|metadata| metadata.modified())
        .is_ok_and(|modified| modified < started_at)
}

fn system_time_to_timestamp(time: SystemTime) -> Option<Timestamp> {
    let duration = time.duration_since(UNIX_EPOCH).ok()?;
    let micros = i64::try_from(duration.as_micros()).ok()?;
    Timestamp::from_microseconds(micros)
}

enum LocateOutcome {
    Found(PathBuf),
    Missing,
    Unsafe(String),
}

struct SessionFileScan {
    files: BTreeSet<PathBuf>,
    complete: bool,
}

struct ScanBudget {
    remaining: usize,
    complete: bool,
}

impl ScanBudget {
    fn new() -> Self {
        Self {
            remaining: MAX_TRANSCRIPT_SCAN_ENTRIES,
            complete: true,
        }
    }

    fn spend(&mut self) -> bool {
        if self.remaining == 0 {
            self.complete = false;
            return false;
        }
        self.remaining -= 1;
        true
    }
}

fn classify_entry(path: &Path, files: &mut BTreeSet<PathBuf>) {
    let Ok(metadata) = std::fs::symlink_metadata(path) else {
        return;
    };
    if metadata.file_type().is_symlink() || !metadata.is_file() {
        return;
    }
    if NEVER_READ.iter().any(|name| {
        path.file_name()
            .is_some_and(|file| file.eq_ignore_ascii_case(name))
    }) {
        return;
    }
    files.insert(path.to_path_buf());
}

/// AGY writes a complete transcript beside the truncated one; prefer the
/// complete file and refuse a symlinked complete file instead of falling back.
fn agy_transcript_candidate(logs: &Path) -> Option<PathBuf> {
    for name in ["transcript_full.jsonl", "transcript.jsonl"] {
        let candidate = logs.join(name);
        match std::fs::symlink_metadata(&candidate) {
            Ok(metadata) if metadata.file_type().is_symlink() || is_reparse_point(&metadata) => {
                return None;
            }
            Ok(metadata) if metadata.is_file() => {
                return Some(candidate);
            }
            _ => {}
        }
    }
    None
}

fn scan_session_files(kind: CodingAgentKind, context: &TranscriptContext) -> SessionFileScan {
    let mut files = BTreeSet::new();
    let mut budget = ScanBudget::new();
    let Some(trust_root) = context.trust_root(kind) else {
        return SessionFileScan {
            files,
            complete: true,
        };
    };
    let Some(session_root) = context.session_root(kind) else {
        return SessionFileScan {
            files,
            complete: true,
        };
    };
    match directory_chain_state(trust_root, &session_root) {
        ChainState::Safe => {}
        ChainState::Missing => {
            return SessionFileScan {
                files,
                complete: true,
            };
        }
        ChainState::Unsafe => {
            return SessionFileScan {
                files,
                complete: false,
            };
        }
    }
    match kind {
        CodingAgentKind::Agy => {
            // Only the first level holds session directories; each session's
            // fixed `logs/` candidates are probed directly, so deep
            // `.system_generated/steps/` trees never consume the scan budget.
            let root = context.agy_root().join("brain");
            if let Ok(entries) = std::fs::read_dir(&root) {
                for entry in entries.flatten() {
                    if !budget.spend() {
                        break;
                    }
                    let Ok(file_type) = entry.file_type() else {
                        continue;
                    };
                    if file_type.is_symlink() || !file_type.is_dir() {
                        continue;
                    }
                    let name = entry.file_name();
                    if !is_safe_session_id(&name.to_string_lossy()) {
                        continue;
                    }
                    let logs = entry.path().join(".system_generated").join("logs");
                    if let Some(path) = agy_transcript_candidate(&logs) {
                        classify_entry(&path, &mut files);
                    }
                }
            }
        }
        CodingAgentKind::Claude => {
            let root = context.home.join(".claude").join("projects");
            if let Ok(entries) = std::fs::read_dir(&root) {
                for entry in entries.flatten() {
                    if !budget.spend() {
                        break;
                    }
                    let name = entry.file_name();
                    if name == "subagents" {
                        continue;
                    }
                    let Ok(file_type) = entry.file_type() else {
                        continue;
                    };
                    if !file_type.is_dir() || file_type.is_symlink() {
                        continue;
                    }
                    let Ok(children) = std::fs::read_dir(entry.path()) else {
                        continue;
                    };
                    for child in children.flatten() {
                        if !budget.spend() {
                            break;
                        }
                        let child_name = child.file_name();
                        let child_name = child_name.to_string_lossy();
                        if !child_name.ends_with(".jsonl") {
                            continue;
                        }
                        classify_entry(&child.path(), &mut files);
                    }
                }
            }
        }
        CodingAgentKind::Codex => {
            let root = context.codex_home.join("sessions");
            scan_dirs(&root, 0, 4, &mut budget, |path, depth| {
                if depth == 4
                    && path.file_name().is_some_and(|name| {
                        let name = name.to_string_lossy();
                        name.starts_with("rollout-") && name.ends_with(".jsonl")
                    })
                {
                    classify_entry(path, &mut files);
                }
            });
        }
        CodingAgentKind::Pi => {
            let root = context.home.join(".pi").join("agent").join("sessions");
            scan_dirs(&root, 0, 2, &mut budget, |path, depth| {
                if depth == 2
                    && path
                        .file_name()
                        .is_some_and(|name| name.to_string_lossy().ends_with(".jsonl"))
                {
                    classify_entry(path, &mut files);
                }
            });
        }
        CodingAgentKind::Dsh => {
            let root = context.dsh_home.join("sessions");
            scan_dirs(&root, 0, 3, &mut budget, |path, depth| {
                if depth == 3
                    && path
                        .file_name()
                        .is_some_and(|name| name == "session.v4.jsonl.zstd")
                {
                    classify_entry(path, &mut files);
                }
            });
        }
        CodingAgentKind::Opencode => {}
    }
    SessionFileScan {
        files,
        complete: budget.complete,
    }
}

enum ChainState {
    Safe,
    Missing,
    Unsafe,
}

fn directory_chain_state(root: &Path, target: &Path) -> ChainState {
    let Ok(relative) = target.strip_prefix(root) else {
        return ChainState::Unsafe;
    };
    let Ok(root_metadata) = std::fs::symlink_metadata(root) else {
        return ChainState::Missing;
    };
    if root_metadata.file_type().is_symlink()
        || is_reparse_point(&root_metadata)
        || !root_metadata.is_dir()
    {
        return ChainState::Unsafe;
    }
    let mut current = root.to_path_buf();
    for component in relative.components() {
        let Component::Normal(part) = component else {
            return ChainState::Unsafe;
        };
        current.push(part);
        match std::fs::symlink_metadata(&current) {
            Ok(metadata)
                if metadata.file_type().is_symlink()
                    || is_reparse_point(&metadata)
                    || !metadata.is_dir() =>
            {
                return ChainState::Unsafe;
            }
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return ChainState::Missing;
            }
            Err(_) => return ChainState::Unsafe,
        }
    }
    ChainState::Safe
}

/// Walks directories without following symlinks, calling `visit` for every
/// entry at a relative depth (root's direct children are depth 1) and never
/// descending past `max_depth`.
fn scan_dirs(
    root: &Path,
    start_depth: usize,
    max_depth: usize,
    budget: &mut ScanBudget,
    mut visit: impl FnMut(&Path, usize),
) {
    fn walk(
        directory: &Path,
        start_depth: usize,
        max_depth: usize,
        depth: usize,
        budget: &mut ScanBudget,
        visit: &mut impl FnMut(&Path, usize),
    ) {
        if depth >= max_depth {
            return;
        }
        let Ok(entries) = std::fs::read_dir(directory) else {
            return;
        };
        for entry in entries.flatten() {
            if !budget.spend() {
                return;
            }
            let path = entry.path();
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_symlink() {
                continue;
            }
            let next_depth = start_depth + depth + 1;
            visit(&path, next_depth);
            if file_type.is_dir() && next_depth < max_depth {
                walk(&path, start_depth, max_depth, depth + 1, budget, visit);
            }
        }
    }
    walk(root, start_depth, max_depth, 0, budget, &mut visit);
}

enum CandidateOutcome {
    Missing,
    Found(PathBuf),
    Unsafe(String),
}

/// Checks one fixed candidate path without enumerating sibling directories.
fn probe_candidate(
    context: &TranscriptContext,
    kind: CodingAgentKind,
    path: &Path,
) -> CandidateOutcome {
    if let Err(reason) = ensure_safe_session_path(context, kind, path) {
        return CandidateOutcome::Unsafe(reason);
    }
    match open_verified_file(context, kind, path) {
        Ok(_) => CandidateOutcome::Found(path.to_path_buf()),
        Err(OpenBelowError::NotFound) => CandidateOutcome::Missing,
        Err(OpenBelowError::Unsafe(reason)) => CandidateOutcome::Unsafe(reason.to_owned()),
        Err(OpenBelowError::Io) => CandidateOutcome::Missing,
    }
}

fn select_located_match(id: &str, mut matches: Vec<PathBuf>) -> LocateOutcome {
    if matches.len() > 1 {
        return LocateOutcome::Unsafe(format!(
            "more than one transcript file matches session {id}"
        ));
    }
    match matches.pop() {
        Some(path) => LocateOutcome::Found(path),
        None => LocateOutcome::Missing,
    }
}

fn locate_claude_transcript(context: &TranscriptContext, id: &str) -> LocateOutcome {
    let Some(trust_root) = context.trust_root(CodingAgentKind::Claude) else {
        return LocateOutcome::Missing;
    };
    let root = context.home.join(".claude").join("projects");
    match directory_chain_state(trust_root, &root) {
        ChainState::Safe => {}
        ChainState::Missing => return LocateOutcome::Missing,
        ChainState::Unsafe => {
            return LocateOutcome::Unsafe("transcript path uses a symlink".to_owned());
        }
    }
    let Ok(entries) = std::fs::read_dir(&root) else {
        return LocateOutcome::Missing;
    };
    let mut matches = Vec::new();
    let mut budget = ScanBudget::new();
    for entry in entries.flatten() {
        if !budget.spend() {
            break;
        }
        if entry.file_name() == "subagents" {
            continue;
        }
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if !file_type.is_dir() || file_type.is_symlink() {
            continue;
        }
        let candidate = entry.path().join(format!("{id}.jsonl"));
        match probe_candidate(context, CodingAgentKind::Claude, &candidate) {
            CandidateOutcome::Missing => {}
            CandidateOutcome::Found(path) => matches.push(path),
            CandidateOutcome::Unsafe(reason) => return LocateOutcome::Unsafe(reason),
        }
    }
    select_located_match(id, matches)
}

fn locate_dsh_transcript(context: &TranscriptContext, id: &str) -> LocateOutcome {
    let Some(trust_root) = context.trust_root(CodingAgentKind::Dsh) else {
        return LocateOutcome::Missing;
    };
    let root = context.dsh_home.join("sessions");
    match directory_chain_state(trust_root, &root) {
        ChainState::Safe => {}
        ChainState::Missing => return LocateOutcome::Missing,
        ChainState::Unsafe => {
            return LocateOutcome::Unsafe("transcript path uses a symlink".to_owned());
        }
    }
    let Ok(entries) = std::fs::read_dir(&root) else {
        return LocateOutcome::Missing;
    };
    let mut matches = Vec::new();
    let mut budget = ScanBudget::new();
    for entry in entries.flatten() {
        if !budget.spend() {
            break;
        }
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if !file_type.is_dir() || file_type.is_symlink() {
            continue;
        }
        let project = entry.path();
        for directory in dsh_session_names(id) {
            let candidate = project.join(directory).join("session.v4.jsonl.zstd");
            match probe_candidate(context, CodingAgentKind::Dsh, &candidate) {
                CandidateOutcome::Missing => {}
                CandidateOutcome::Found(path) => matches.push(path),
                CandidateOutcome::Unsafe(reason) => return LocateOutcome::Unsafe(reason),
            }
        }
    }
    select_located_match(id, matches)
}

fn locate_pi_transcript(context: &TranscriptContext, id: &str) -> LocateOutcome {
    let Some(trust_root) = context.trust_root(CodingAgentKind::Pi) else {
        return LocateOutcome::Missing;
    };
    let root = context.home.join(".pi").join("agent").join("sessions");
    match directory_chain_state(trust_root, &root) {
        ChainState::Safe => {}
        ChainState::Missing => return LocateOutcome::Missing,
        ChainState::Unsafe => {
            return LocateOutcome::Unsafe("transcript path uses a symlink".to_owned());
        }
    }
    let Ok(projects) = std::fs::read_dir(&root) else {
        return LocateOutcome::Missing;
    };
    let mut matches = Vec::new();
    let mut budget = ScanBudget::new();
    for project in projects.flatten() {
        if !budget.spend() {
            break;
        }
        let Ok(file_type) = project.file_type() else {
            continue;
        };
        if !file_type.is_dir() || file_type.is_symlink() {
            continue;
        }
        let Ok(children) = std::fs::read_dir(project.path()) else {
            continue;
        };
        for child in children.flatten() {
            if !budget.spend() {
                break;
            }
            let name = child.file_name();
            let name = name.to_string_lossy();
            if name != format!("{id}.jsonl") && !name.ends_with(&format!("_{id}.jsonl")) {
                continue;
            }
            match probe_candidate(context, CodingAgentKind::Pi, &child.path()) {
                CandidateOutcome::Missing => {}
                CandidateOutcome::Found(path) => matches.push(path),
                CandidateOutcome::Unsafe(reason) => return LocateOutcome::Unsafe(reason),
            }
        }
    }
    select_located_match(id, matches)
}

fn locate_codex_transcript(context: &TranscriptContext, id: &str) -> LocateOutcome {
    let Some(trust_root) = context.trust_root(CodingAgentKind::Codex) else {
        return LocateOutcome::Missing;
    };
    let root = context.codex_home.join("sessions");
    match directory_chain_state(trust_root, &root) {
        ChainState::Safe => {}
        ChainState::Missing => return LocateOutcome::Missing,
        ChainState::Unsafe => {
            return LocateOutcome::Unsafe("transcript path uses a symlink".to_owned());
        }
    }
    let mut matches = Vec::new();
    let mut unsafe_reason = None;
    let mut budget = ScanBudget::new();
    scan_dirs(&root, 0, 4, &mut budget, |path, depth| {
        if unsafe_reason.is_some() || depth != 4 {
            return;
        }
        let matches_id = path.file_name().is_some_and(|name| {
            let name = name.to_string_lossy();
            name.starts_with("rollout-") && name.ends_with(&format!("-{id}.jsonl"))
        });
        if !matches_id {
            return;
        }
        match probe_candidate(context, CodingAgentKind::Codex, path) {
            CandidateOutcome::Missing => {}
            CandidateOutcome::Found(path) => matches.push(path),
            CandidateOutcome::Unsafe(reason) => unsafe_reason = Some(reason),
        }
    });
    if let Some(reason) = unsafe_reason {
        return LocateOutcome::Unsafe(reason);
    }
    select_located_match(id, matches)
}

fn locate_transcript_file(
    kind: CodingAgentKind,
    context: &TranscriptContext,
    id: &str,
) -> LocateOutcome {
    if !is_safe_session_id(id) {
        return LocateOutcome::Unsafe(
            "agent_session_id is not a safe session identifier".to_owned(),
        );
    }
    match kind {
        CodingAgentKind::Agy => {
            let logs = context
                .agy_root()
                .join("brain")
                .join(id)
                .join(".system_generated")
                .join("logs");
            for name in ["transcript_full.jsonl", "transcript.jsonl"] {
                match probe_candidate(context, kind, &logs.join(name)) {
                    CandidateOutcome::Found(path) => return LocateOutcome::Found(path),
                    CandidateOutcome::Unsafe(reason) => return LocateOutcome::Unsafe(reason),
                    CandidateOutcome::Missing => {}
                }
            }
            LocateOutcome::Missing
        }
        CodingAgentKind::Claude => locate_claude_transcript(context, id),
        CodingAgentKind::Codex => locate_codex_transcript(context, id),
        CodingAgentKind::Pi => locate_pi_transcript(context, id),
        CodingAgentKind::Dsh => locate_dsh_transcript(context, id),
        CodingAgentKind::Opencode => LocateOutcome::Missing,
    }
}

fn session_id_from_path(
    kind: CodingAgentKind,
    context: &TranscriptContext,
    path: &Path,
) -> Option<String> {
    let id = match kind {
        CodingAgentKind::Agy => path
            .strip_prefix(
                context
                    .home
                    .join(".gemini")
                    .join("antigravity-cli")
                    .join("brain"),
            )
            .ok()?
            .components()
            .next()?
            .as_os_str()
            .to_string_lossy()
            .into_owned(),
        CodingAgentKind::Claude => path.file_stem()?.to_string_lossy().into_owned(),
        CodingAgentKind::Codex => {
            let name = path.file_name()?.to_string_lossy();
            let stem = name.strip_prefix("rollout-")?.strip_suffix(".jsonl")?;
            let bytes = stem.as_bytes();
            if bytes.len() >= 36 {
                let candidate_bytes = &bytes[bytes.len() - 36..];
                let shape_ok = candidate_bytes.iter().enumerate().all(|(index, byte)| {
                    if matches!(index, 8 | 13 | 18 | 23) {
                        *byte == b'-'
                    } else {
                        byte.is_ascii_hexdigit()
                    }
                });
                if shape_ok {
                    std::str::from_utf8(candidate_bytes).ok()?.to_owned()
                } else {
                    stem.rsplit('-').next()?.to_owned()
                }
            } else {
                stem.rsplit('-').next()?.to_owned()
            }
        }
        CodingAgentKind::Pi => {
            let stem = path.file_stem()?.to_string_lossy().into_owned();
            match stem.rsplit_once('_') {
                Some((_, id)) => id.to_owned(),
                None => stem,
            }
        }
        CodingAgentKind::Dsh => path
            .strip_prefix(context.dsh_home.join("sessions"))
            .ok()?
            .components()
            .nth(1)?
            .as_os_str()
            .to_string_lossy()
            .into_owned(),
        CodingAgentKind::Opencode => return None,
    };
    is_safe_session_id(&id).then_some(id)
}

fn open_below_error_message(error: OpenBelowError) -> String {
    match error {
        OpenBelowError::NotFound => "transcript file is missing".to_owned(),
        OpenBelowError::Unsafe(reason) => reason.to_owned(),
        OpenBelowError::Io => "transcript file could not be opened safely".to_owned(),
    }
}

/// Opens a regular file strictly below `context.trust_root(kind)` without
/// following symlinks (and without hard links in Managed mode), refusing any
/// credential component in [`NEVER_READ`].
fn open_verified_file(
    context: &TranscriptContext,
    kind: CodingAgentKind,
    path: &Path,
) -> Result<(std::fs::File, std::fs::Metadata), OpenBelowError> {
    let trust_root = context.trust_root(kind).ok_or(OpenBelowError::Unsafe(
        "this agent has no local transcript path",
    ))?;
    let relative = path
        .strip_prefix(trust_root)
        .map_err(|_| OpenBelowError::Unsafe("transcript path escapes its allowed root"))?;
    for component in relative.components() {
        let Component::Normal(part) = component else {
            return Err(OpenBelowError::Unsafe(
                "transcript path contains an invalid component",
            ));
        };
        let part_text = part.to_string_lossy();
        if NEVER_READ
            .iter()
            .any(|name| name.eq_ignore_ascii_case(&part_text))
        {
            return Err(OpenBelowError::Unsafe("credential path refused"));
        }
    }
    open_file_below_root(trust_root, path, context.workspace_root.is_some())
}

fn ensure_safe_session_path(
    context: &TranscriptContext,
    kind: CodingAgentKind,
    path: &Path,
) -> Result<(), String> {
    if NEVER_READ.iter().any(|name| {
        path.file_name()
            .is_some_and(|file| file.eq_ignore_ascii_case(name))
    }) {
        return Err("credential path refused".to_owned());
    }
    let session_root = context
        .session_root(kind)
        .ok_or_else(|| "this agent has no local transcript path".to_owned())?;
    let relative = path
        .strip_prefix(&session_root)
        .map_err(|_| "transcript path is outside its session root".to_owned())?;
    let parts: Vec<String> = relative
        .components()
        .map(|component| match component {
            Component::Normal(part) => Some(part.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect::<Option<Vec<_>>>()
        .ok_or_else(|| "transcript path contains an invalid component".to_owned())?;
    match kind {
        CodingAgentKind::Agy => {
            if parts.len() != 4
                || !is_safe_session_id(&parts[0])
                || parts[1] != ".system_generated"
                || parts[2] != "logs"
                || !matches!(
                    parts[3].as_str(),
                    "transcript.jsonl" | "transcript_full.jsonl"
                )
            {
                return Err("transcript path is not an AGY transcript".to_owned());
            }
        }
        CodingAgentKind::Claude => {
            if parts.len() != 2 || parts[0] == "subagents" || !parts[1].ends_with(".jsonl") {
                return Err("transcript path is not a Claude transcript".to_owned());
            }
        }
        CodingAgentKind::Codex => {
            if parts.len() != 4
                || !parts[3].starts_with("rollout-")
                || !parts[3].ends_with(".jsonl")
            {
                return Err("transcript path is not a Codex rollout".to_owned());
            }
        }
        CodingAgentKind::Pi => {
            if parts.len() != 2 || !parts[1].ends_with(".jsonl") {
                return Err("transcript path is not a pi transcript".to_owned());
            }
        }
        CodingAgentKind::Dsh => {
            if parts.len() != 3 || parts[2] != "session.v4.jsonl.zstd" {
                return Err("transcript path is not a DSH session log".to_owned());
            }
        }
        CodingAgentKind::Opencode => {
            return Err("OpenCode has no local transcript file".to_owned());
        }
    }
    Ok(())
}

fn open_verified_session_file(
    context: &TranscriptContext,
    kind: CodingAgentKind,
    path: &Path,
) -> Result<(std::fs::File, std::fs::Metadata), String> {
    ensure_safe_session_path(context, kind, path)?;
    open_verified_file(context, kind, path).map_err(open_below_error_message)
}

#[cfg(test)]
fn ensure_safe_session_file(
    context: &TranscriptContext,
    kind: CodingAgentKind,
    path: &Path,
) -> Result<(), String> {
    open_verified_session_file(context, kind, path).map(|_| ())
}

struct PlainMetadata {
    len: u64,
}

fn read_plain_metadata(
    context: &TranscriptContext,
    kind: CodingAgentKind,
    path: &Path,
) -> Result<PlainMetadata, String> {
    let (_file, metadata) = open_verified_session_file(context, kind, path)?;
    Ok(PlainMetadata {
        len: metadata.len(),
    })
}

struct BoundedRead {
    bytes: Vec<u8>,
    mtime: Option<Timestamp>,
    truncated: bool,
}

struct HistoricalRead {
    bytes: Vec<u8>,
    truncated: bool,
    drop_first_line: bool,
}

/// Reads at most `limit` bytes starting at `start` from an already-verified,
/// already-opened transcript file descriptor.
fn read_from_opened_file(
    mut file: std::fs::File,
    metadata: &std::fs::Metadata,
    start: u64,
    limit: usize,
) -> Result<BoundedRead, String> {
    let len = metadata.len();
    if start > len {
        return Err("transcript file is shorter than the requested offset".to_owned());
    }
    let mtime = metadata.modified().ok().and_then(system_time_to_timestamp);
    file.seek(SeekFrom::Start(start))
        .map_err(|_| "transcript file could not be read".to_owned())?;
    let available = len - start;
    let want = available.min(limit as u64);
    let mut bytes = Vec::new();
    file.take(want)
        .read_to_end(&mut bytes)
        .map_err(|_| "transcript file could not be read".to_owned())?;
    Ok(BoundedRead {
        bytes,
        mtime,
        truncated: available > limit as u64,
    })
}

fn read_transcript_bytes(
    context: &TranscriptContext,
    kind: CodingAgentKind,
    path: &Path,
    offset: u64,
    limit: usize,
) -> Result<Option<BoundedRead>, String> {
    let (file, metadata) = open_verified_session_file(context, kind, path)?;
    let len = metadata.len();
    if len < offset {
        // Never read bytes before the session watermark when a file shrank.
        return Ok(None);
    }
    let start = if len - offset > limit as u64 {
        len - limit as u64
    } else {
        offset
    };
    let mut read = read_from_opened_file(file, &metadata, start, limit)?;
    read.truncated = start > offset;
    if read.truncated && kind != CodingAgentKind::Dsh {
        // A bounded tail read starts mid-line at most once; drop that line.
        if let Some(index) = read.bytes.iter().position(|byte| *byte == b'\n') {
            read.bytes.drain(..=index);
        } else {
            read.bytes.clear();
        }
    } else if read.truncated && kind == CodingAgentKind::Dsh {
        const ZSTD_MAGIC: [u8; 4] = [0x28, 0xb5, 0x2f, 0xfd];
        if let Some(index) = read
            .bytes
            .windows(ZSTD_MAGIC.len())
            .position(|window| window == ZSTD_MAGIC)
        {
            read.bytes.drain(..index);
        } else {
            read.bytes.clear();
        }
    }
    Ok(Some(read))
}

fn read_historical_bytes(
    context: &TranscriptContext,
    kind: CodingAgentKind,
    path: &Path,
) -> Result<HistoricalRead, String> {
    let (file, metadata) = open_verified_session_file(context, kind, path)?;
    if metadata.len() > MAX_HISTORICAL_TRANSCRIPT_FILE_BYTES {
        return Err("the transcript file is too large to read".to_owned());
    }
    let start = metadata
        .len()
        .saturating_sub(MAX_TRANSCRIPT_READ_BYTES as u64);
    let read = read_from_opened_file(file, &metadata, start, MAX_TRANSCRIPT_READ_BYTES)?;
    let truncated = start > 0;
    let mut bytes = read.bytes;
    let drop_first_line = if truncated {
        if kind == CodingAgentKind::Dsh {
            const ZSTD_MAGIC: [u8; 4] = [0x28, 0xb5, 0x2f, 0xfd];
            if let Some(index) = bytes
                .windows(ZSTD_MAGIC.len())
                .position(|window| window == ZSTD_MAGIC)
            {
                bytes.drain(..index);
            } else {
                bytes.clear();
            }
            false
        } else {
            true
        }
    } else {
        false
    };
    Ok(HistoricalRead {
        bytes,
        truncated,
        drop_first_line,
    })
}

fn read_projcache(context: &TranscriptContext, id: &str) -> Option<String> {
    read_projcache_with_modified(context, id).map(|(text, _)| text)
}

fn read_projcache_with_modified(
    context: &TranscriptContext,
    id: &str,
) -> Option<(String, Option<SystemTime>)> {
    if !is_safe_session_id(id) {
        return None;
    }
    let directory = context.dsh_projcache_dir();
    let names = dsh_session_names(id);
    for name in names {
        let path = directory.join(format!("{name}.json"));
        let Ok((file, metadata)) = open_verified_file(context, CodingAgentKind::Dsh, &path) else {
            continue;
        };
        let modified = metadata.modified().ok();
        let Ok(read) = read_from_opened_file(file, &metadata, 0, MAX_TRANSCRIPT_PROJCACHE_BYTES)
        else {
            continue;
        };
        return Some((String::from_utf8_lossy(&read.bytes).into_owned(), modified));
    }
    None
}

/// Returns the DSH directory name candidates for one business session id.
///
/// DSH directories sometimes carry a `session-` prefix and sometimes do not,
/// so every lookup tries both the id as given and its normalized counterpart.
fn dsh_session_names(id: &str) -> Vec<String> {
    if let Some(stripped) = id.strip_prefix("session-") {
        vec![id.to_owned(), stripped.to_owned()]
    } else {
        vec![id.to_owned(), format!("session-{id}")]
    }
}

fn read_agy_history_cwd(context: &TranscriptContext, id: &str) -> Option<String> {
    let path = context.agy_root().join("history.jsonl");
    let (file, metadata) = open_verified_file(context, CodingAgentKind::Agy, &path).ok()?;
    let len = metadata.len();
    let offset = len.saturating_sub(MAX_TRANSCRIPT_HISTORY_BYTES as u64);
    let read = read_from_opened_file(file, &metadata, offset, MAX_TRANSCRIPT_HISTORY_BYTES).ok()?;
    let mut text = String::from_utf8_lossy(&read.bytes).into_owned();
    if offset > 0 {
        let index = text.find('\n')?;
        text.drain(..=index);
    }
    parse_agy_history_cwd(&text, id)
}

fn read_candidate_binding_info(
    kind: CodingAgentKind,
    context: &TranscriptContext,
    path: &Path,
) -> Option<(neha::coding_transcript::TranscriptMetadata, Option<String>)> {
    let (file, file_metadata) = open_verified_session_file(context, kind, path).ok()?;
    let path_id = session_id_from_path(kind, context, path);
    if kind == CodingAgentKind::Dsh {
        let mut metadata = neha::coding_transcript::TranscriptMetadata::default();
        let projcache_cwd = path_id.as_deref().and_then(|id| {
            read_projcache(context, id)
                .and_then(|text| neha::coding_transcript::parse_dsh_projcache(&text).cwd)
        });
        if let Ok(read) = read_from_opened_file(file, &file_metadata, 0, MAX_TRANSCRIPT_HEAD_BYTES)
        {
            let (text, frames, _) =
                decompress_zstd_frames(&read.bytes, MAX_TRANSCRIPT_DECOMPRESSED_BYTES);
            if frames > 0 {
                metadata = parse_transcript_metadata(kind, &text);
            }
        }
        if metadata.session_id.is_none() {
            metadata.session_id = path_id;
        }
        let cwd = metadata.cwd.clone().or(projcache_cwd);
        return Some((metadata, cwd));
    }
    let head_limit = if kind == CodingAgentKind::Codex {
        MAX_TRANSCRIPT_HEAD_BYTES
    } else {
        16 * 1024
    };
    let read = read_from_opened_file(file, &file_metadata, 0, head_limit).ok()?;
    let text = String::from_utf8_lossy(&read.bytes);
    let mut metadata = parse_transcript_metadata(kind, &text);
    if kind == CodingAgentKind::Agy
        && metadata.cwd.is_none()
        && let Some(id) = path_id.as_deref().or(metadata.session_id.as_deref())
    {
        metadata.cwd = read_agy_history_cwd(context, id);
    }
    if metadata.session_id.is_none() {
        metadata.session_id = path_id;
    }
    let cwd = metadata.cwd.clone();
    Some((metadata, cwd))
}

fn decompress_zstd_frames(bytes: &[u8], max_output: usize) -> (String, usize, bool) {
    use ruzstd::decoding::{BlockDecodingStrategy, FrameDecoder};

    if bytes.is_empty() {
        return (String::new(), 0, false);
    }
    let mut output = Vec::new();
    let mut frames = 0usize;
    let mut truncated = false;
    let mut remaining = bytes;
    let mut decoder = FrameDecoder::new();
    decoder.set_max_window_size(max_output.min(16 * 1024 * 1024) as u64);
    'frames: while !remaining.is_empty() {
        let start_len = remaining.len();
        let mut cursor = remaining;
        if decoder.init(&mut cursor).is_err() {
            break;
        }
        let mut decoded_frame = false;
        loop {
            match decoder.decode_blocks(&mut cursor, BlockDecodingStrategy::UptoBytes(64 * 1024)) {
                Ok(finished) => {
                    if !decoded_frame {
                        frames += 1;
                        decoded_frame = true;
                    }
                    if let Some(chunk) = decoder.collect() {
                        let room = max_output.saturating_sub(output.len());
                        if chunk.len() > room {
                            output.extend_from_slice(&chunk[..room]);
                            truncated = true;
                            break 'frames;
                        }
                        output.extend_from_slice(&chunk);
                    }
                    if finished {
                        break;
                    }
                }
                Err(_) => {
                    if let Some(chunk) = decoder.collect() {
                        let room = max_output.saturating_sub(output.len());
                        output.extend_from_slice(&chunk[..chunk.len().min(room)]);
                    }
                    break 'frames;
                }
            }
        }
        let consumed = start_len.saturating_sub(cursor.len());
        if consumed == 0 {
            break;
        }
        remaining = &remaining[consumed..];
    }
    (
        String::from_utf8_lossy(&output).into_owned(),
        frames,
        truncated,
    )
}

async fn run_opencode_export(context: &TranscriptContext, id: &str) -> Result<String, ()> {
    run_opencode_command("opencode", id, Some(context)).await
}

async fn run_opencode_command(
    program: &str,
    id: &str,
    context: Option<&TranscriptContext>,
) -> Result<String, ()> {
    if let Some(context) = context {
        if context.hosted {
            return Err(());
        }
        if let Some(root) = &context.workspace_root
            && !matches!(directory_chain_state(root, &context.home), ChainState::Safe)
        {
            return Err(());
        }
    }
    let mut command = tokio::process::Command::new(program);
    command
        .args(["session", "export", "--standalone", "--sanitize", id])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    if let Some(context) = context {
        if context.isolated_env {
            command.env_clear();
            #[cfg(windows)]
            {
                for key in ["SystemRoot", "SystemDrive", "windir", "COMSPEC", "PATHEXT"] {
                    if let Some(value) = std::env::var_os(key) {
                        command.env(key, value);
                    }
                }
                command
                    .env("PATH", &context.opencode_path)
                    .env("HOME", &context.home)
                    .env("USERPROFILE", &context.home)
                    .env("TMP", &context.tmpdir)
                    .env("TEMP", &context.tmpdir);
            }
            #[cfg(not(windows))]
            {
                command
                    .env("PATH", &context.opencode_path)
                    .env("HOME", &context.home)
                    .env("TMPDIR", &context.tmpdir);
            }
        } else {
            for (key, _) in std::env::vars_os() {
                if super::shell::is_neha_env_key(&key) {
                    command.env_remove(key);
                }
            }
            command
                .env("PATH", &context.opencode_path)
                .env("HOME", &context.home);
            #[cfg(windows)]
            command.env("USERPROFILE", &context.home);
        }
    }
    let mut child = command.spawn().map_err(|_| ())?;
    let mut stdout = child.stdout.take().ok_or(())?;
    let result = tokio::time::timeout(OPENCODE_TIMEOUT, async {
        let mut bytes = Vec::new();
        let mut chunk = [0u8; 8192];
        loop {
            let read = stdout.read(&mut chunk).await.map_err(|_| ())?;
            if read == 0 {
                break;
            }
            if bytes.len() + read > MAX_TRANSCRIPT_READ_BYTES {
                return Err(());
            }
            bytes.extend_from_slice(&chunk[..read]);
        }
        let status = child.wait().await.map_err(|_| ())?;
        if !status.success() {
            return Err(());
        }
        Ok(bytes)
    })
    .await;
    match result {
        Ok(Ok(bytes)) => Ok(String::from_utf8_lossy(&bytes).into_owned()),
        _ => {
            let _ = child.kill().await;
            Err(())
        }
    }
}

#[cfg(test)]
mod tests;
