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

use super::{LocalRuntime, Mode};

/// The most bytes one incremental transcript read consumes.
pub(crate) const MAX_TRANSCRIPT_READ_BYTES: usize = 8 * 1024 * 1024;
/// The most decompressed text one DSH read accepts.
const MAX_TRANSCRIPT_DECOMPRESSED_BYTES: usize = 8 * 1024 * 1024;
/// The most bytes one historical transcript file may occupy.
#[cfg_attr(not(feature = "daemon"), allow(dead_code))]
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
    baseline: Option<BTreeSet<PathBuf>>,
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
        if self.kind == CodingAgentKind::Opencode {
            self.observe_opencode(stream, running).await
        } else {
            self.observe_file(stream)
        }
    }

    fn observe_file(&self, stream: &CodingConversationTurn) -> TranscriptObservation {
        let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        if state.blocked {
            return TranscriptObservation::default();
        }
        if state.session_id.is_none() && state.fresh {
            if let Some(id) = stream
                .agent_session_id
                .as_deref()
                .filter(|id| is_safe_session_id(id))
            {
                self.try_bind_stream_id(&mut state, id);
            }
            if state.session_id.is_none() && !self.try_bind_unique_new_file(&mut state) {
                return TranscriptObservation::default();
            }
        }
        let Some(id) = state.session_id.clone() else {
            return TranscriptObservation::default();
        };
        if state.bound_path.is_none() {
            match locate_transcript_file(self.kind, &self.context, &id) {
                LocateOutcome::Found(path) => state.bound_path = Some(path),
                LocateOutcome::Missing => return TranscriptObservation::default(),
                LocateOutcome::Unsafe(_) => {
                    state.blocked = true;
                    return TranscriptObservation::default();
                }
            }
        }
        let Some(path) = state.bound_path.clone() else {
            return TranscriptObservation::default();
        };
        let offset = state.offset;
        let read = match read_transcript_bytes(
            &self.context,
            self.kind,
            &path,
            offset,
            MAX_TRANSCRIPT_READ_BYTES,
        ) {
            Ok(Some(read)) => read,
            Ok(None) | Err(_) => return TranscriptObservation::default(),
        };
        let mtime = read.mtime;
        let (mut slice, truncated) = if read.bytes.is_empty() {
            (TranscriptSlice::default(), false)
        } else if self.kind == CodingAgentKind::Dsh {
            let (text, frames, truncated) =
                decompress_zstd_frames(&read.bytes, MAX_TRANSCRIPT_DECOMPRESSED_BYTES);
            if frames == 0 {
                return TranscriptObservation::default();
            }
            let projcache = read_projcache(&self.context, &id);
            (
                parse_dsh_transcript(&text, projcache.as_deref(), None),
                truncated,
            )
        } else {
            let text = String::from_utf8_lossy(&read.bytes);
            (parse_transcript_slice(self.kind, &text, None), false)
        };
        if slice.session_id.is_none() {
            slice.session_id = Some(id);
        }
        slice.truncated |= read.truncated || truncated;
        TranscriptObservation {
            slice: Some(slice),
            last_activity_at: mtime,
        }
    }

    fn try_bind_stream_id(&self, state: &mut TrackerState, id: &str) -> bool {
        match locate_transcript_file(self.kind, &self.context, id) {
            LocateOutcome::Found(path) => {
                if state
                    .baseline
                    .as_ref()
                    .is_some_and(|baseline| baseline.contains(&path))
                {
                    return false;
                }
                if file_modified_before(&path, self.started_at) {
                    return false;
                }
                if ensure_safe_session_file(&self.context, self.kind, &path).is_err() {
                    return false;
                }
                state.session_id = Some(id.to_owned());
                state.bound_path = Some(path);
                state.offset = 0;
                state.fresh = false;
                true
            }
            LocateOutcome::Missing => {
                state.session_id = Some(id.to_owned());
                state.offset = 0;
                state.fresh = false;
                true
            }
            LocateOutcome::Unsafe(_) => false,
        }
    }

    fn try_bind_unique_new_file(&self, state: &mut TrackerState) -> bool {
        if state.ambiguous || !state.baseline_complete {
            return false;
        }
        let Some(baseline) = state.baseline.as_ref() else {
            return false;
        };
        let scan = scan_session_files(self.kind, &self.context);
        if !scan.complete {
            return false;
        }
        let mut candidates: Vec<PathBuf> = scan
            .files
            .iter()
            .filter(|path| !baseline.contains(*path))
            .filter(|path| !file_modified_before(path, self.started_at))
            .cloned()
            .collect();
        if candidates.len() >= 2 {
            state.ambiguous = true;
            return false;
        }
        if candidates.len() != 1 {
            return false;
        }
        let path = candidates.remove(0);
        let (metadata, cwd) = match read_candidate_binding_info(self.kind, &self.context, &path) {
            Some(info) => info,
            None => return false,
        };
        let Some(cwd) = cwd else {
            return false;
        };
        if normalize_cwd(&self.context.cwd_agent).as_deref() != normalize_cwd(&cwd).as_deref() {
            return false;
        }
        if self.activities.has_concurrent_fresh(
            &self.process_id,
            self.kind,
            &self.context.cwd_agent,
        ) {
            return false;
        }
        let Some(id) = metadata
            .session_id
            .or_else(|| session_id_from_path(self.kind, &self.context, &path))
            .filter(|id| is_safe_session_id(id))
        else {
            return false;
        };
        state.session_id = Some(id);
        state.bound_path = Some(path);
        state.offset = 0;
        state.fresh = false;
        true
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

impl LocalRuntime {
    /// Prepares one session's transcript tracker before its child is spawned.
    ///
    /// For a resumed session this records the current file length as the byte
    /// offset watermark. For a fresh session it records a light baseline of
    /// existing session files and leaves binding to a stream-reported id or a
    /// strict unique-new-file check.
    pub(crate) fn prepare_transcript(
        &self,
        command: &str,
        cwd: Option<&str>,
        env: &[(String, String)],
        activities: Arc<TranscriptActivityRegistry>,
        process_id: &str,
    ) -> Option<TranscriptTracker> {
        let kind = detect_coding_agent_command(command)?;
        let context = self.transcript_context(kind, cwd, env)?;
        let session_id = extract_session_id_from_command(kind, command);
        let fresh = session_id.is_none();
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
                        if let Ok(read) = read_plain_metadata(&path) {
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
            state.baseline = Some(scan.files);
            state.baseline_complete = scan.complete;
        }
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
        })
    }

    fn transcript_context(
        &self,
        kind: CodingAgentKind,
        cwd: Option<&str>,
        env: &[(String, String)],
    ) -> Option<TranscriptContext> {
        let requested_cwd = self.resolve_session_cwd(cwd).ok().flatten();
        let host_cwd =
            canonical_if_exists(&requested_cwd.unwrap_or_else(|| self.base().to_path_buf()));
        let default_home = if matches!(self.mode, Mode::Machine) {
            super::toolchain_path::machine_home().unwrap_or_else(|| self.root.clone())
        } else if self.container {
            self.cwd.clone().unwrap_or_else(|| self.root.clone())
        } else if self.hosted.is_some() {
            self.cwd
                .clone()
                .filter(|cwd| path_within(cwd, &self.root))
                .unwrap_or_else(|| self.root.clone())
        } else {
            self.root.clone()
        };
        let home = match env_last(env, "HOME") {
            Some(value) => self.map_agent_path(kind, value, &host_cwd)?,
            None => default_home.clone(),
        };
        let home = canonical_if_exists(&home);
        let dsh_home = if let Some(value) = env_last(env, "DSH_HOME") {
            self.map_agent_path(kind, value, &host_cwd)?
        } else if matches!(self.mode, Mode::Machine) {
            std::env::var_os("DSH_HOME")
                .filter(|value| !value.is_empty())
                .map(PathBuf::from)
                .unwrap_or_else(|| home.join(".dsh"))
        } else {
            home.join(".dsh")
        };
        let codex_home = if let Some(value) = env_last(env, "CODEX_HOME") {
            self.map_agent_path(kind, value, &host_cwd)?
        } else if matches!(self.mode, Mode::Machine) {
            std::env::var_os("CODEX_HOME")
                .filter(|value| !value.is_empty())
                .map(PathBuf::from)
                .unwrap_or_else(|| home.join(".codex"))
        } else {
            home.join(".codex")
        };
        let dsh_home = canonical_if_exists(&dsh_home);
        let codex_home = canonical_if_exists(&codex_home);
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
        Some(TranscriptContext {
            home,
            dsh_home,
            codex_home,
            cwd_agent,
            isolated_env: self.container
                || self.hosted.is_some()
                || matches!(self.mode, Mode::Managed),
        })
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
            let relative = sandbox_path.strip_prefix("/workspace").ok()?;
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
        if !self.container
            && matches!(self.mode, Mode::Managed)
            && !path_within(&resolved, &self.root)
        {
            return None;
        }
        Some(resolved)
    }
}

/// Reads one historical transcript slice for the read-only RPC.
#[cfg_attr(not(feature = "daemon"), allow(dead_code))]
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
    let context = runtime
        .transcript_context(tool, None, &[])
        .ok_or_else(|| "this Computer cannot resolve a safe transcript home".to_owned())?;
    let window = TranscriptWindow::bounded(started_at, ended_at);
    if tool == CodingAgentKind::Opencode {
        let Ok(text) = run_opencode_export(&context, agent_session_id).await else {
            return Ok(CodingTranscriptSlice::unreadable(agent_session_id));
        };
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
    let path = match locate_transcript_file(tool, &context, agent_session_id) {
        LocateOutcome::Found(path) => path,
        LocateOutcome::Missing => {
            return Ok(CodingTranscriptSlice::unreadable(agent_session_id));
        }
        LocateOutcome::Unsafe(reason) => return Err(reason),
    };
    let read = read_historical_bytes(&context, tool, &path)?;
    let (text, truncated) = if tool == CodingAgentKind::Dsh {
        let (text, frames, truncated) =
            decompress_zstd_frames(&read.bytes, MAX_TRANSCRIPT_DECOMPRESSED_BYTES);
        if frames == 0 && !read.bytes.is_empty() {
            return Ok(CodingTranscriptSlice::unreadable(agent_session_id));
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
        read_projcache(&context, agent_session_id)
    } else {
        None
    };
    let mut slice = if tool == CodingAgentKind::Dsh {
        parse_dsh_transcript(&text, projcache.as_deref(), Some(&window))
    } else {
        parse_transcript_slice(tool, &text, Some(&window))
    };
    if slice.session_id.is_none() {
        slice.session_id = Some(agent_session_id.to_owned());
    }
    slice.truncated |= truncated || read.truncated;
    Ok(CodingTranscriptSlice::from_slice(agent_session_id, &slice))
}

fn env_last<'a>(env: &'a [(String, String)], key: &str) -> Option<&'a str> {
    env.iter()
        .rev()
        .find(|(name, value)| name == key && !value.trim().is_empty())
        .map(|(_, value)| value.as_str())
}

fn canonical_if_exists(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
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
    #[cfg_attr(not(feature = "daemon"), allow(dead_code))]
    Unsafe(String),
}

struct SessionFileScan {
    files: BTreeSet<PathBuf>,
    symlinks: BTreeSet<PathBuf>,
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

fn classify_entry(path: &Path, files: &mut BTreeSet<PathBuf>, symlinks: &mut BTreeSet<PathBuf>) {
    let Ok(metadata) = std::fs::symlink_metadata(path) else {
        return;
    };
    if metadata.file_type().is_symlink() {
        symlinks.insert(path.to_path_buf());
        return;
    }
    if !metadata.is_file() {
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

fn scan_session_files(kind: CodingAgentKind, context: &TranscriptContext) -> SessionFileScan {
    let mut files = BTreeSet::new();
    let mut symlinks = BTreeSet::new();
    let mut budget = ScanBudget::new();
    let Some(trust_root) = context.trust_root(kind) else {
        return SessionFileScan {
            files,
            symlinks,
            complete: true,
        };
    };
    let Some(session_root) = context.session_root(kind) else {
        return SessionFileScan {
            files,
            symlinks,
            complete: true,
        };
    };
    match directory_chain_state(trust_root, &session_root) {
        ChainState::Safe => {}
        ChainState::Missing => {
            return SessionFileScan {
                files,
                symlinks,
                complete: true,
            };
        }
        ChainState::Unsafe => {
            return SessionFileScan {
                files,
                symlinks,
                complete: false,
            };
        }
    }
    match kind {
        CodingAgentKind::Agy => {
            let root = context
                .home
                .join(".gemini")
                .join("antigravity-cli")
                .join("brain");
            scan_dirs(&root, 0, &mut budget, |path, depth| {
                if depth == 1
                    && path
                        .file_name()
                        .is_some_and(|name| is_safe_session_id(&name.to_string_lossy()))
                {
                    let transcript = path
                        .join(".system_generated")
                        .join("logs")
                        .join("transcript.jsonl");
                    classify_entry(&transcript, &mut files, &mut symlinks);
                }
            });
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
                        classify_entry(&child.path(), &mut files, &mut symlinks);
                    }
                }
            }
        }
        CodingAgentKind::Codex => {
            let root = context.codex_home.join("sessions");
            scan_dirs(&root, 0, &mut budget, |path, depth| {
                if depth == 4
                    && path.file_name().is_some_and(|name| {
                        let name = name.to_string_lossy();
                        name.starts_with("rollout-") && name.ends_with(".jsonl")
                    })
                {
                    classify_entry(path, &mut files, &mut symlinks);
                }
            });
        }
        CodingAgentKind::Pi => {
            let root = context.home.join(".pi").join("agent").join("sessions");
            scan_dirs(&root, 0, &mut budget, |path, depth| {
                if depth == 2
                    && path
                        .file_name()
                        .is_some_and(|name| name.to_string_lossy().ends_with(".jsonl"))
                {
                    classify_entry(path, &mut files, &mut symlinks);
                }
            });
        }
        CodingAgentKind::Dsh => {
            let root = context.dsh_home.join("sessions");
            scan_dirs(&root, 0, &mut budget, |path, depth| {
                if depth == 3
                    && path
                        .file_name()
                        .is_some_and(|name| name == "session.v4.jsonl.zstd")
                {
                    classify_entry(path, &mut files, &mut symlinks);
                }
            });
        }
        CodingAgentKind::Opencode => {}
    }
    SessionFileScan {
        files,
        symlinks,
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
    if root_metadata.file_type().is_symlink() || !root_metadata.is_dir() {
        return ChainState::Unsafe;
    }
    let mut current = root.to_path_buf();
    for component in relative.components() {
        let Component::Normal(part) = component else {
            return ChainState::Unsafe;
        };
        current.push(part);
        match std::fs::symlink_metadata(&current) {
            Ok(metadata) if metadata.file_type().is_symlink() || !metadata.is_dir() => {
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
/// entry at a relative depth (root's direct children are depth 1).
fn scan_dirs(
    root: &Path,
    start_depth: usize,
    budget: &mut ScanBudget,
    mut visit: impl FnMut(&Path, usize),
) {
    fn walk(
        directory: &Path,
        start_depth: usize,
        depth: usize,
        budget: &mut ScanBudget,
        visit: &mut impl FnMut(&Path, usize),
    ) {
        if depth >= 6 {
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
            if file_type.is_dir() {
                walk(&path, start_depth, depth + 1, budget, visit);
            }
        }
    }
    walk(root, start_depth, 0, budget, &mut visit);
}

fn session_id_matches(
    kind: CodingAgentKind,
    context: &TranscriptContext,
    path: &Path,
    id: &str,
) -> bool {
    match kind {
        CodingAgentKind::Agy => path
            .strip_prefix(
                context
                    .home
                    .join(".gemini")
                    .join("antigravity-cli")
                    .join("brain"),
            )
            .ok()
            .and_then(|relative| relative.components().next())
            .is_some_and(|component| component.as_os_str() == id),
        CodingAgentKind::Claude => {
            path.file_stem().is_some_and(|stem| stem == id)
                && path
                    .extension()
                    .is_some_and(|extension| extension == "jsonl")
        }
        CodingAgentKind::Codex => {
            path.file_name()
                .map(|name| name.to_string_lossy())
                .is_some_and(|name| {
                    name.starts_with("rollout-") && name.ends_with(&format!("-{id}.jsonl"))
                })
                || session_id_from_path(kind, context, path).as_deref() == Some(id)
        }
        CodingAgentKind::Pi => path
            .file_name()
            .map(|name| name.to_string_lossy())
            .is_some_and(|name| {
                name == format!("{id}.jsonl") || name.ends_with(&format!("_{id}.jsonl"))
            }),
        CodingAgentKind::Dsh => path
            .strip_prefix(context.dsh_home.join("sessions"))
            .ok()
            .and_then(|relative| {
                let mut components = relative.components();
                components.next()?;
                components.next()
            })
            .is_some_and(|component| {
                let name = component.as_os_str().to_string_lossy();
                name == id
                    || name.strip_prefix("session-") == Some(id)
                    || name == format!("session-{id}")
            }),
        CodingAgentKind::Opencode => false,
    }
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
    let scan = scan_session_files(kind, context);
    if scan
        .symlinks
        .iter()
        .any(|path| session_id_matches(kind, context, path, id))
    {
        return LocateOutcome::Unsafe("transcript path is a symlink".to_owned());
    }
    let matches: Vec<PathBuf> = scan
        .files
        .into_iter()
        .filter(|path| session_id_matches(kind, context, path, id))
        .collect();
    if matches.len() > 1 {
        return LocateOutcome::Unsafe(format!(
            "more than one transcript file matches session {id}"
        ));
    }
    if let Some(path) = matches.into_iter().next() {
        if let Err(reason) = ensure_safe_session_file(context, kind, &path) {
            return LocateOutcome::Unsafe(reason);
        }
        return LocateOutcome::Found(path);
    }
    // A matching path that is a symlink is refused explicitly instead of
    // reported missing.
    if kind == CodingAgentKind::Agy {
        let candidate = context
            .agy_root()
            .join("brain")
            .join(id)
            .join(".system_generated")
            .join("logs")
            .join("transcript.jsonl");
        match std::fs::symlink_metadata(&candidate) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                return LocateOutcome::Unsafe("transcript path is a symlink".to_owned());
            }
            _ => {}
        }
    }
    LocateOutcome::Missing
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
                let candidate = &stem[stem.len() - 36..];
                let candidate_bytes = candidate.as_bytes();
                let shape_ok = candidate_bytes.iter().enumerate().all(|(index, byte)| {
                    if matches!(index, 8 | 13 | 18 | 23) {
                        *byte == b'-'
                    } else {
                        byte.is_ascii_hexdigit()
                    }
                });
                if shape_ok {
                    candidate.to_owned()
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

fn verify_no_symlinks_below(root: &Path, path: &Path) -> Result<(), String> {
    let relative = path
        .strip_prefix(root)
        .map_err(|_| "transcript path escapes its allowed root".to_owned())?;
    let root_metadata =
        std::fs::symlink_metadata(root).map_err(|_| "the transcript root is missing".to_owned())?;
    if root_metadata.file_type().is_symlink() || !root_metadata.is_dir() {
        return Err("the transcript root is not a real directory".to_owned());
    }
    let mut current = root.to_path_buf();
    for component in relative.components() {
        let Component::Normal(part) = component else {
            return Err("transcript path contains an invalid component".to_owned());
        };
        let part_text = part.to_string_lossy();
        if NEVER_READ
            .iter()
            .any(|name| name.eq_ignore_ascii_case(&part_text))
        {
            return Err("credential path refused".to_owned());
        }
        current.push(part);
        let metadata = std::fs::symlink_metadata(&current)
            .map_err(|_| "transcript path is missing".to_owned())?;
        if metadata.file_type().is_symlink() {
            return Err("transcript path uses a symlink".to_owned());
        }
    }
    let metadata =
        std::fs::symlink_metadata(path).map_err(|_| "transcript file is missing".to_owned())?;
    if metadata.file_type().is_symlink() || !metadata.is_file() {
        return Err("transcript path is not a regular file".to_owned());
    }
    Ok(())
}

fn ensure_safe_session_file(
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
    let trust_root = context
        .trust_root(kind)
        .ok_or_else(|| "this agent has no local transcript path".to_owned())?;
    verify_no_symlinks_below(trust_root, path)?;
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
                || parts[3] != "transcript.jsonl"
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

struct PlainMetadata {
    len: u64,
}

fn read_plain_metadata(path: &Path) -> Result<PlainMetadata, String> {
    let metadata =
        std::fs::symlink_metadata(path).map_err(|_| "transcript file is missing".to_owned())?;
    if metadata.file_type().is_symlink() || !metadata.is_file() {
        return Err("transcript path is not a regular file".to_owned());
    }
    Ok(PlainMetadata {
        len: metadata.len(),
    })
}

struct BoundedRead {
    bytes: Vec<u8>,
    mtime: Option<Timestamp>,
    truncated: bool,
}

#[cfg_attr(not(feature = "daemon"), allow(dead_code))]
struct HistoricalRead {
    bytes: Vec<u8>,
    truncated: bool,
    drop_first_line: bool,
}

fn open_nofollow(path: &Path) -> Result<std::fs::File, String> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.custom_flags(libc::O_NOFOLLOW);
    }
    options
        .open(path)
        .map_err(|_| "transcript file could not be opened safely".to_owned())
}

/// Reads at most `limit` bytes starting at `start` without following a
/// symlink at the final component.
fn read_verified(path: &Path, start: u64, limit: usize) -> Result<BoundedRead, String> {
    let metadata =
        std::fs::symlink_metadata(path).map_err(|_| "transcript file is missing".to_owned())?;
    if metadata.file_type().is_symlink() || !metadata.is_file() {
        return Err("transcript path is not a regular file".to_owned());
    }
    let len = metadata.len();
    if start > len {
        return Err("transcript file is shorter than the requested offset".to_owned());
    }
    let mtime = metadata.modified().ok().and_then(system_time_to_timestamp);
    let mut file = open_nofollow(path)?;
    let file_metadata = file
        .metadata()
        .map_err(|_| "transcript file could not be inspected".to_owned())?;
    if !file_metadata.is_file() {
        return Err("transcript path is not a regular file".to_owned());
    }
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
    ensure_safe_session_file(context, kind, path)?;
    let metadata =
        std::fs::symlink_metadata(path).map_err(|_| "transcript file is missing".to_owned())?;
    if metadata.file_type().is_symlink() || !metadata.is_file() {
        return Err("transcript path is not a regular file".to_owned());
    }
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
    let mut read = read_verified(path, start, limit)?;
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

#[cfg_attr(not(feature = "daemon"), allow(dead_code))]
fn read_historical_bytes(
    context: &TranscriptContext,
    kind: CodingAgentKind,
    path: &Path,
) -> Result<HistoricalRead, String> {
    ensure_safe_session_file(context, kind, path)?;
    let metadata =
        std::fs::symlink_metadata(path).map_err(|_| "transcript file is missing".to_owned())?;
    if metadata.len() > MAX_HISTORICAL_TRANSCRIPT_FILE_BYTES {
        return Err("the transcript file is too large to read".to_owned());
    }
    let start = metadata
        .len()
        .saturating_sub(MAX_TRANSCRIPT_READ_BYTES as u64);
    let read = read_verified(path, start, MAX_TRANSCRIPT_READ_BYTES)?;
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

fn read_small_aux_file(
    context: &TranscriptContext,
    kind: CodingAgentKind,
    path: &Path,
    offset: u64,
    limit: usize,
) -> Option<String> {
    let trust_root = context.trust_root(kind)?;
    verify_no_symlinks_below(trust_root, path).ok()?;
    let read = read_verified(path, offset, limit).ok()?;
    Some(String::from_utf8_lossy(&read.bytes).into_owned())
}

fn read_projcache(context: &TranscriptContext, id: &str) -> Option<String> {
    if !is_safe_session_id(id) {
        return None;
    }
    let directory = context.dsh_projcache_dir();
    let names: Vec<String> = if let Some(stripped) = id.strip_prefix("session-") {
        vec![id.to_owned(), stripped.to_owned()]
    } else {
        vec![id.to_owned(), format!("session-{id}")]
    };
    for name in names {
        let path = directory.join(format!("{name}.json"));
        if let Some(text) = read_small_aux_file(
            context,
            CodingAgentKind::Dsh,
            &path,
            0,
            MAX_TRANSCRIPT_PROJCACHE_BYTES,
        ) {
            return Some(text);
        }
    }
    None
}

fn read_agy_history_cwd(context: &TranscriptContext, id: &str) -> Option<String> {
    let path = context.agy_root().join("history.jsonl");
    let metadata = std::fs::symlink_metadata(&path).ok()?;
    if metadata.file_type().is_symlink() || !metadata.is_file() {
        return None;
    }
    let len = metadata.len();
    let offset = len.saturating_sub(MAX_TRANSCRIPT_HISTORY_BYTES as u64);
    let mut text = read_small_aux_file(
        context,
        CodingAgentKind::Agy,
        &path,
        offset,
        MAX_TRANSCRIPT_HISTORY_BYTES,
    )?;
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
    ensure_safe_session_file(context, kind, path).ok()?;
    let path_id = session_id_from_path(kind, context, path);
    if kind == CodingAgentKind::Dsh {
        let mut metadata = neha::coding_transcript::TranscriptMetadata::default();
        let projcache_cwd = path_id.as_deref().and_then(|id| {
            read_projcache(context, id)
                .and_then(|text| neha::coding_transcript::parse_dsh_projcache(&text).cwd)
        });
        if let Ok(read) = read_verified(path, 0, MAX_TRANSCRIPT_HEAD_BYTES) {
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
    let read = read_verified(path, 0, head_limit).ok()?;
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
    let mut command = tokio::process::Command::new(program);
    command
        .args(["session", "export", "--standalone", "--sanitize", id])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    if let Some(context) = context {
        command.env("HOME", &context.home);
        #[cfg(windows)]
        command.env("USERPROFILE", &context.home);
        if context.isolated_env {
            for (key, _) in std::env::vars_os() {
                let key_str = key.to_string_lossy();
                if key_str.starts_with("NEHA_") || key_str.starts_with("XDG_") {
                    command.env_remove(key);
                }
            }
        } else {
            for (key, _) in std::env::vars_os() {
                if key.to_string_lossy().starts_with("NEHA_") {
                    command.env_remove(key);
                }
            }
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
