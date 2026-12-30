//! Run-side redaction adapters over [`neha_vault::SecretSet`].
//!
//! Reasoning capture normalization/truncation, Computer action result scrubbing,
//! and app Card construction live here, while the authoritative secret matching
//! and scrubbing rules live in [`neha_vault::SecretSet`]. The session
//! scrubbers a process read, a wake snapshot, and a client terminal inspect
//! share also live here, so the Run runtime and the process wake path agree on
//! one rule.

use std::sync::Arc;

use neha::computer::{ActionResult, ActionStatus, ToolOutput};
use neha::id::Id;
use neha::record::{APP_CARD_KIND, CardData};
use neha_loop::model::ReasoningCapture;
use serde_json::Value;

use crate::ports::BotSecrets;
use crate::process_sessions::LaunchSecrets;
use neha_record::state::State;
use neha_record::store::{MAX_REASONING_BYTES, MAX_REASONING_PREVIEW_CHARS, ReasoningRow};
use neha_vault::{
    SecretSet, SecretString, VaultSelection, VaultValueRef, open_stored_vault_value,
    scrub_field_values, secret_scrubber_selection,
};

/// The note a guarded action's successful result carries when its output is
/// withheld.
///
/// The text is deliberately neutral: the Model reads it, and a Vault diagnosis
/// would tell a Bot which entry became unreadable and invite it to probe. The
/// status still says what happened to the action.
pub const VAULT_WITHHELD_SUCCESS: &str = "the action ran, but its output was withheld";
/// The failure a guarded action records when its output is withheld.
///
/// Neutral for the same reason as [`VAULT_WITHHELD_SUCCESS`]: no Vault
/// diagnosis reaches the Model.
pub const VAULT_WITHHELD_FAILURE: &str = "the action failed, and its output was withheld";

/// The beginning of an overlong reasoning text that is kept.
const REASONING_HEAD_BYTES: usize = 16 * 1024;
/// The end of an overlong reasoning text that is kept.
const REASONING_TAIL_BYTES: usize = 48 * 1024;

/// A compiled set of secrets that one Run's recorded results must not carry.
///
/// Thin Run-side adapter over [`SecretSet`]: compiles the run token and Vault
/// values once and scrubs recovered actions and streamed process windows.
#[derive(Clone)]
pub struct Scrubbed {
    secrets: Arc<SecretSet>,
}

impl Scrubbed {
    /// Returns a scrubber with no explicitly registered run or Vault secrets.
    ///
    /// High-confidence vendor secret-token fallback redaction still applies via
    /// [`SecretSet::empty`].
    pub fn empty() -> Self {
        Self {
            secrets: Arc::new(SecretSet::empty()),
        }
    }

    /// Compiles one scrubber for the run token and Vault values in scope.
    ///
    /// Both the run token (`NEHA_BOT_TOKEN`) and every Vault value receive
    /// full treatment through [`SecretSet`]. The set carries the streaming
    /// prefix/suffix index because tests pass this scrubber to
    /// [`ProcessSessions::windowed`](crate::process_sessions::ProcessSessions::windowed).
    #[cfg(any(test, feature = "test-support"))]
    pub fn new(token: Option<&str>, values: &[String]) -> Self {
        Self::streaming_from_values(token, values)
    }

    /// Compiles one scrubber for already clearing secret values.
    ///
    /// The default set carries only the automatons; process output windows
    /// use [`process_scrubber`], which builds the streaming variant.
    pub fn from_secret_values(token: Option<&str>, values: &[SecretString]) -> Self {
        Self {
            secrets: Arc::new(neha_vault::run_scope(token, values)),
        }
    }

    /// Wraps an already compiled set, sharing it without cloning an automaton.
    ///
    /// A caller that caches a compiled set across calls (a Vault reasoning
    /// scrubber bound to the state's redaction epoch) wraps it here. The set
    /// is used for whole-text scrubbing only; a set built without
    /// `build_streaming` must never be passed to a process window.
    pub fn from_shared(secrets: Arc<SecretSet>) -> Self {
        Self { secrets }
    }

    /// Compiles one scrubber with extra borrowed secret values kept in a
    /// clearing owner (for example a screen fill's `SecretString`) instead of
    /// copying them into an ordinary `String`.
    pub fn new_with_extra(token: Option<&str>, values: &[SecretString], extra: &[&str]) -> Self {
        if extra.is_empty() {
            return Self::from_secret_values(token, values);
        }
        let mut builder = SecretSet::builder();
        neha_vault::add_run(&mut builder, token, values);
        builder.extend_secrets(extra.iter().copied());
        Self {
            secrets: Arc::new(builder.build()),
        }
    }

    /// Compiles a set with the streaming prefix/suffix index.
    fn streaming_from_values(token: Option<&str>, values: &[impl AsRef<str>]) -> Self {
        let mut builder = SecretSet::builder();
        neha_vault::add_run(&mut builder, token, values);
        Self {
            secrets: Arc::new(builder.build_streaming()),
        }
    }

    /// Returns the underlying compiled [`SecretSet`].
    pub fn as_secret_set(&self) -> &SecretSet {
        self.secrets.as_ref()
    }

    /// Returns `text` with every secret removed in one pass.
    pub fn text(&self, text: &str) -> String {
        self.secrets.scrub_text(text)
    }

    /// Returns how many trailing raw bytes could still become a match.
    ///
    /// A managed session answers output while it is still being written, so
    /// the bytes that could start a secret must wait for its rest. Zero means
    /// no suffix of the raw output is a prefix of any value this scrubber
    /// matches.
    pub fn partial_suffix_len(&self, raw: &str) -> usize {
        // The set knows every form it matches, encoded ones included, so the
        // answer is the same judgement its scrubbing makes.
        self.secrets.partial_suffix_len(raw)
    }

    /// Returns how many leading raw bytes immediately after a dropped range
    /// (`lost_bytes > 0`) could complete a secret whose prefix was evicted.
    pub fn leading_partial_len(&self, raw: &str) -> usize {
        self.secrets.leading_partial_len(raw)
    }

    /// Returns whether post-gap `raw` bytes could still grow into a proper
    /// suffix of an evicted secret (or a full match straddling one) and must
    /// wait for more bytes before clearing `after_gap`.
    pub fn needs_more_post_gap(&self, raw: &str) -> bool {
        self.secrets.needs_more_post_gap(raw)
    }

    /// Returns the scrubbed prefix and how many raw bytes it covers.
    ///
    /// `limit` is the last raw byte that may be answered this time; `budget`
    /// is the bytes of scrubbed text the answer may contain. A match that
    /// crosses `limit` is answered in no part, and nothing is answered beyond
    /// what the budget holds.
    pub fn scrub_prefix(&self, raw: &str, limit: usize, budget: usize) -> (String, usize) {
        // Every match is replaced with the same marker `scrub_text` writes, so
        // a window and a whole-result scrub agree on the final text. The
        // budget counts the scrubbed text and is never exceeded: a whole
        // match costs only its short marker, plain text stops on a character
        // boundary, and what does not fit waits for the next read.
        let limit = limit.min(raw.len());
        let mut text = String::new();
        let mut cursor = 0;
        // Where the plain tail may end: at the safe end, or before a match
        // that crosses it.
        let mut stop = limit;
        for (start, end) in self.secrets.match_spans(raw) {
            if start >= limit {
                break;
            }
            if end > limit {
                // This match crosses the safe end: the withheld tail may
                // still complete it, so none of it is answered now. The
                // answer stops before its first byte, and a later read
                // answers the whole match once it is known.
                stop = start;
                break;
            }
            if start > cursor {
                let plain = &raw[cursor..start];
                let room = budget.saturating_sub(text.len());
                if room == 0 {
                    return (text, cursor);
                }
                if plain.len() <= room {
                    text.push_str(plain);
                } else {
                    let take = crate::process_sessions::floor_char_boundary(plain, room);
                    text.push_str(&plain[..take]);
                    return (text, cursor + take);
                }
                cursor = start;
            }
            // A whole match is one unit: its marker is answered only by a
            // read whose remaining budget holds all of it.
            let room = budget.saturating_sub(text.len());
            if room < neha_vault::REDACTED.len() {
                return (text, cursor);
            }
            text.push_str(neha_vault::REDACTED);
            cursor = end;
        }
        let room = budget.saturating_sub(text.len());
        if room == 0 {
            return (text, cursor);
        }
        let tail = &raw[cursor..stop];
        let take = crate::process_sessions::floor_char_boundary(tail, tail.len().min(room));
        text.push_str(&tail[..take]);
        (text, cursor + take)
    }

    /// Returns the first position at or after `from` that starts outside
    /// every match and on a character boundary.
    ///
    /// A window trimmed from its front must not cut a match in two: the part
    /// left behind would be answered as plain text.
    pub fn trim_point(&self, raw: &str, from: usize) -> usize {
        // The spans are ordered and disjoint, so the first one that reaches
        // past the point decides it, and every later one starts at or after
        // where that one ends.
        let mut point = crate::process_sessions::floor_char_boundary(raw, from);
        for (start, end) in self.secrets.match_spans(raw) {
            if end <= point {
                continue;
            }
            if start >= point {
                break;
            }
            point = end;
        }
        point
    }
}

/// Builds the scrubber one managed process answer is read through.
///
/// This is the one authority a `process_read`, a wake snapshot, and a client's
/// terminal inspect share: the session's launch rules plus the Vault values
/// the target Computer may hold. `secret` is the caller's own run token, when
/// it has one; a client inspect has none, and the launch token is still
/// scrubbed because it was installed in the session's environment.
pub fn process_scrubber(
    secret: Option<&str>,
    launch: &LaunchSecrets,
    current: &[SecretString],
) -> Scrubbed {
    let mut values = launch.values.clone();
    values.extend_from_slice(current);
    if let Some(token) = &launch.token
        && secret != Some(token.as_str())
    {
        values.push(token.clone());
    }
    Scrubbed::streaming_from_values(secret, &values)
}

/// Resolves the scrubber one client's read of a recorded process uses.
///
/// The set is the session's launch rules joined with every Vault value this
/// Computer may hold for the acting User, current and historical. `None` means
/// the Space cannot name every value, so the caller must withhold the output
/// instead of answering it.
pub async fn inspect_scrubber(
    state: neha_record::state::StateRef<'_>,
    store: &dyn neha_record::store::RecordBackend,
    secrets: Option<&dyn BotSecrets>,
    acting: Id,
    computer: Id,
    launch: &LaunchSecrets,
) -> Option<Scrubbed> {
    let values = redaction_values(
        state,
        store,
        secrets,
        acting,
        computer,
        &VaultSelection::default(),
    )
    .await?;
    Some(process_scrubber(None, launch, &values))
}

/// Resolves the scrubber one stored conversation snapshot must pass through.
///
/// The snapshot was already scrubbed when its turn exited, but a Vault value
/// this Computer was exposed to afterwards, or one the Bot could use now, may
/// still appear in the retained text. A read re-scrubs with every current and
/// historical value and no launch rules: a finished session's sealed rules are
/// no longer part of the answer. `None` means the Space cannot name every
/// value, so the caller must withhold the conversation instead of showing it.
pub async fn snapshot_scrubber(
    state: neha_record::state::StateRef<'_>,
    store: &dyn neha_record::store::RecordBackend,
    secrets: Option<&dyn BotSecrets>,
    acting: Id,
    bot: Id,
    computer: Id,
) -> Option<Scrubbed> {
    let selection = match secrets {
        Some(secrets) => {
            // Current keys are what makes a snapshot written before the key
            // existed scrubbable; the historical exposures `redaction_values`
            // adds are not enough on their own.
            let selection = secret_scrubber_selection(store, state, secrets, acting, bot, None)
                .await
                .ok()?;
            // A finished session names no action, so an unreadable entry has no
            // historical value to stand in for it: withhold the conversation,
            // as the after-exit read path does.
            if !selection.unreadable.is_empty() {
                return None;
            }
            selection
        }
        None => VaultSelection::default(),
    };
    let values = redaction_values(state, store, secrets, acting, computer, &selection).await?;
    Some(process_scrubber(None, &LaunchSecrets::default(), &values))
}

/// Returns every current and historical value one result must be scrubbed with.
///
/// `None` means the Space cannot name all values the Computer may hold, so the
/// caller must withhold the text rather than persist a partial scrub.
pub async fn redaction_values(
    state: neha_record::state::StateRef<'_>,
    store: &dyn neha_record::store::RecordBackend,
    secrets: Option<&dyn BotSecrets>,
    acting: Id,
    computer: Id,
    selection: &VaultSelection,
) -> Option<Vec<SecretString>> {
    let Some(secrets) = secrets else {
        return Some(selection.values.clone());
    };
    let exposed_entries = store.reader().vault_uses_on_computer(computer).await.ok()?;
    let previous = {
        let state = state.read().ok()?;
        previously_exposed(&state, &exposed_entries, acting, selection)
    };
    let mut values = selection.values.clone();
    values.extend(historical_values(state, store, secrets, acting, previous).await?);
    // One value carried by several entries is searched once.
    values.sort_unstable_by(|left, right| left.as_str().cmp(right.as_str()));
    values.dedup_by(|left, right| left.as_str() == right.as_str());
    Some(values)
}

/// Compiles the scrubber one Computer MCP discovery failure must pass through.
///
/// Discovery text is the daemon's raw failure, which may carry Vault values,
/// the Run token, or the machine owner's paths. The set matches the one the
/// Runtime uses for Computer MCP answers: every Vault value this Computer was
/// exposed to plus the Run token. `None` means the Space cannot name every
/// value, so the caller withholds the text instead of scrubbing part of it.
#[allow(clippy::too_many_arguments)]
pub async fn computer_mcp_discovery_scrubber(
    state: neha_record::state::StateRef<'_>,
    store: &dyn neha_record::store::RecordBackend,
    secrets: Option<&dyn BotSecrets>,
    acting: Id,
    bot: Id,
    run: Option<Id>,
    computer: Id,
    token: Option<&str>,
) -> Option<Scrubbed> {
    let Some(secrets) = secrets else {
        return Some(Scrubbed::from_secret_values(token, &[]));
    };
    let selection = secret_scrubber_selection(store, state, secrets, acting, bot, run)
        .await
        .ok()?;
    if !selection.unreadable.is_empty() {
        return None;
    }
    let values =
        redaction_values(state, store, Some(secrets), acting, computer, &selection).await?;
    Some(Scrubbed::from_secret_values(token, &values))
}

/// The entries of this run's User this Computer was exposed to before.
fn previously_exposed(
    state: &State,
    exposed_entries: &[Id],
    acting: Id,
    selection: &VaultSelection,
) -> Vec<VaultValueRef> {
    exposed_entries
        .iter()
        .copied()
        .filter(|entry| !selection.entries.contains(entry))
        .filter_map(|entry| {
            let view = state.vault_entry(entry)?;
            let strict = selection
                .unreadable
                .iter()
                .find(|secret| secret.entry == entry)
                .map(|secret| secret.sealed);
            (view.owner == acting).then_some(VaultValueRef {
                entry,
                owner: view.owner,
                sealed: view.sealed,
                strict,
            })
        })
        .collect()
}

/// Opens the historical values this Computer may still hold.
pub async fn historical_values(
    state: neha_record::state::StateRef<'_>,
    store: &dyn neha_record::store::RecordBackend,
    secrets: &dyn BotSecrets,
    acting: Id,
    mut previous: Vec<VaultValueRef>,
) -> Option<Vec<SecretString>> {
    if previous.is_empty() {
        return Some(Vec::new());
    }
    let ids: Vec<Id> = previous.iter().map(|value| value.entry).collect();
    let rows = store.vault_values_for(&ids).await.ok()?;
    let mut values = Vec::with_capacity(previous.len());
    let sealer: &dyn neha_vault::VaultSealer = secrets;
    for selected in previous.drain(..) {
        let opened: Result<SecretString, neha_vault::VaultOpenError> = open_stored_vault_value(
            sealer,
            selected.entry,
            selected.owner,
            selected.sealed,
            &rows,
        );
        let current = {
            let state = state.read().ok()?;
            state
                .vault_entry(selected.entry)
                .filter(|view| view.owner == acting)
                .map(|view| {
                    (
                        VaultValueRef {
                            entry: view.entry,
                            owner: view.owner,
                            sealed: view.sealed,
                            strict: None,
                        },
                        view.entry_schema(),
                    )
                })
        };
        let Some((current, schema)) = current else {
            // Deleted and foreign entries are not this run's history.
            continue;
        };
        // An entry that was unreadable in the action's selection must keep
        // the generation that selection named: a replacement makes the
        // value the Computer already holds impossible to name.
        if let Some(expected) = selected.strict
            && current.sealed != expected
        {
            return None;
        }
        if current.owner != selected.owner || current.sealed != selected.sealed {
            // A generation change makes the value the Computer may hold
            // impossible to name; scrubbing the new value would not help.
            return None;
        }
        // The scrubber registers each secret field, never the JSON envelope
        // that carries them.
        values.extend(scrub_field_values(schema.as_ref(), &opened.ok()?)?);
    }

    Some(values)
}

/// Builds the bounded row stored for one normalized Provider capture.
///
/// This entry point is for text that has already been redacted. A Run uses
/// [`reasoning_row_with`] so the final stored text and preview are checked too.
pub fn reasoning_row(capture: ReasoningCapture) -> ReasoningRow {
    reasoning_row_with(capture, &Scrubbed::empty())
}

/// Cleans one Model-written display summary for recording and presentation.
///
/// The text first passes through the Run's [`Scrubbed`] set. A summary that
/// matched a secret, that still carries one after cleaning, or that would
/// carry a redaction marker is discarded whole (`None`) so callers fall back
/// to their deterministic rule summary instead of showing a marker or a
/// partial secret. Control, NUL, and bidirectional/format characters are
/// stripped, line breaks and other whitespace fold into single spaces, and
/// the result is bounded to `limit` characters without splitting a
/// character.
pub fn sanitize_summary(text: &str, scrubbed: &Scrubbed, limit: usize) -> Option<String> {
    let cleaned = scrubbed.text(text);
    if cleaned != text
        || scrubbed
            .as_secret_set()
            .contains_unredacted_in_text(&cleaned)
    {
        return None;
    }
    let folded = fold_summary_text(&cleaned, limit);
    if folded.is_empty()
        || folded.contains(neha_vault::REDACTED)
        || scrubbed
            .as_secret_set()
            .contains_unredacted_in_text(&folded)
    {
        return None;
    }
    Some(folded)
}

/// Strips control and format characters, folds whitespace into one space,
/// and keeps at most `limit` characters.
fn fold_summary_text(text: &str, limit: usize) -> String {
    let mut folded = String::with_capacity(text.len().min(limit.saturating_mul(4)));
    let mut count = 0usize;
    let mut space = false;
    for character in text.chars() {
        if character.is_whitespace() {
            space = !folded.is_empty();
            continue;
        }
        if character.is_control() || is_format_control(character) {
            continue;
        }
        if space {
            // The space needs room for the character that follows it.
            if count + 2 > limit {
                break;
            }
            folded.push(' ');
            count += 1;
            space = false;
        }
        if count >= limit {
            break;
        }
        folded.push(character);
        count += 1;
    }
    folded
}

/// Whether one character is an invisible bidirectional or format control.
pub fn is_format_control(character: char) -> bool {
    matches!(
        character,
        '\u{00ad}'
            | '\u{061c}'
            | '\u{180e}'
            | '\u{200b}'..='\u{200f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2060}'..='\u{2069}'
            | '\u{feff}'
    )
}

/// Whether an MCP tool name fits safe declaration rules: non-empty, at most
/// 256 bytes, and free of control characters (`\0`, `\r`, `\n`, etc.) and
/// invisible bidirectional/format controls.
#[must_use]
pub fn valid_mcp_tool_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 256
        && !name
            .chars()
            .any(|ch| ch.is_control() || is_format_control(ch))
}

/// Strips control and bidirectional/format characters and folds whitespace into
/// single spaces for an MCP approval summary header line.
#[must_use]
pub fn clean_mcp_approval_header(raw: &str) -> String {
    fold_summary_text(raw, 512)
}

/// Builds the bounded row stored for one Provider capture and its scrubber.
///
/// NUL is replaced before any length is counted. Redaction runs before
/// truncation and again on both final strings: joining the head and tail, or
/// folding preview whitespace, can otherwise assemble a secret that was split
/// in the Provider's text. A capture that still carries an unredacted secret
/// on that final pass is withheld whole rather than risking a larger
/// replacement or a partial erase.
pub fn reasoning_row_with(capture: ReasoningCapture, scrubbed: &Scrubbed) -> ReasoningRow {
    let ReasoningCapture { text, redacted } = capture;
    let Some(text) = text else {
        return hidden_reasoning_row(redacted);
    };
    let text = normalize_reasoning_text(&scrubbed.text(&text));
    let (text, omitted_bytes) = truncate_reasoning(text);
    let preview = reasoning_preview(&text);
    if scrubbed.as_secret_set().contains_unredacted_in_text(&text)
        || scrubbed
            .as_secret_set()
            .contains_unredacted_in_text(&preview)
    {
        return hidden_reasoning_row(redacted);
    }
    let text_bytes = text.len() as u64;
    ReasoningRow {
        text: Some(text),
        preview,
        text_bytes,
        omitted_bytes,
        redacted,
    }
}

fn hidden_reasoning_row(redacted: bool) -> ReasoningRow {
    ReasoningRow {
        text: None,
        preview: String::new(),
        text_bytes: 0,
        omitted_bytes: 0,
        redacted,
    }
}

/// Makes Provider text safe for PostgreSQL's TEXT columns without counting the
/// replacement as part of the original capture.
fn normalize_reasoning_text(text: &str) -> String {
    if text.contains('\0') {
        text.replace('\0', " ")
    } else {
        text.to_owned()
    }
}

/// Keeps a bounded head and tail without adding bytes to the stored text.
fn truncate_reasoning(text: String) -> (String, u64) {
    if text.len() <= MAX_REASONING_BYTES {
        return (text, 0);
    }
    let head_end = floor_boundary(&text, REASONING_HEAD_BYTES);
    let tail_start = ceil_boundary(&text, text.len() - REASONING_TAIL_BYTES);
    let omitted_bytes = (tail_start - head_end) as u64;
    let mut kept = String::with_capacity(MAX_REASONING_BYTES);
    kept.push_str(&text[..head_end]);
    kept.push_str(&text[tail_start..]);
    (kept, omitted_bytes)
}

/// Returns the first nonempty paragraph as one whitespace-folded line.
fn reasoning_preview(text: &str) -> String {
    let mut paragraph = String::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            if !paragraph.is_empty() {
                break;
            }
            continue;
        }
        if !paragraph.is_empty() {
            paragraph.push(' ');
        }
        paragraph.extend(line.chars().map(|character| {
            if character.is_control() {
                ' '
            } else {
                character
            }
        }));
    }
    paragraph
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(MAX_REASONING_PREVIEW_CHARS)
        .collect()
}

fn floor_boundary(text: &str, mut index: usize) -> usize {
    while index > 0 && !text.is_char_boundary(index) {
        index -= 1;
    }
    index
}

fn ceil_boundary(text: &str, mut index: usize) -> usize {
    while index < text.len() && !text.is_char_boundary(index) {
        index += 1;
    }
    index
}

/// Replaces one run's token and Vault values in a Computer action's result.
///
/// It uses the same [`SecretSet::scrub_text`] rule every recorded path uses,
/// so a test that wraps a runtime without a Space holds the run's own
/// implementation.
pub fn redacted_result(
    mut result: neha::computer::ActionResult,
    scrubbed: &Scrubbed,
) -> neha::computer::ActionResult {
    result.output.text = neha::computer::sanitize_nul(scrubbed.text(&result.output.text));
    if let Some(error) = &mut result.error {
        *error = neha::computer::sanitize_nul(scrubbed.text(error));
    }
    let complete_shell = result
        .output
        .shell
        .as_ref()
        .is_some_and(|shell| shell.stdout_complete);
    if !complete_shell {
        result.output.shell = None;
    } else if let Some(shell) = result.output.shell.as_mut() {
        // Fingerprint the redacted, NUL-sanitized stdout, never the
        // secret-bearing bytes or their digest. Redaction is deterministic, so
        // unchanged output keeps a stable fingerprint without recording a
        // secret hash.
        let redacted = neha::computer::sanitize_nul(scrubbed.text(&shell.stdout));
        shell.stdout_sha256 = neha::blob::digest(redacted.as_bytes());
        let display = neha::computer::truncate(redacted);
        shell.stdout_truncated = display.truncated;
        shell.stdout = display.text;
    }

    result
}

/// Replaces one action's result with a value-free one of the same status.
///
/// Used when the action may have printed a Vault value the Space can no longer
/// name: scrubbing cannot remove bytes it cannot find, so the output and the
/// error are withheld instead. The status is kept, so the loop still knows
/// whether the action succeeded; only the text changes.
pub fn withheld_vault_result(result: neha::computer::ActionResult) -> neha::computer::ActionResult {
    match result.status {
        ActionStatus::Succeeded => {
            ActionResult::succeeded(ToolOutput::full(VAULT_WITHHELD_SUCCESS))
                .with_usage(*result.usage)
        }
        status => ActionResult {
            status,
            output: ToolOutput::full(VAULT_WITHHELD_FAILURE),
            error: Some(VAULT_WITHHELD_FAILURE.to_owned()),
            usage: result.usage,
        },
    }
}

/// Serializes one JSON value with every decoded string, key, and scalar
/// redacted through `secrets`.
#[cfg(any(test, feature = "test-support"))]
pub fn serialized_redacted(value: &Value, secrets: &SecretSet) -> String {
    serde_json::to_string(&secrets.scrub_json(value.clone())).unwrap_or_default()
}

/// Builds the app Card one accepted answer shows.
///
/// Every string, key, and scalar the record keeps goes through `secrets`:
/// the tool's arguments, the answer's raw result, and the policy. The Card
/// names the server that made it, so a client can relay the app's calls, and
/// the permissions the server's resource declared, which the Space already
/// limited to the ones it understands.
pub fn scrubbed_app_card(
    arguments: &Value,
    raw: &Value,
    csp: &str,
    secrets: &SecretSet,
    server: Id,
    permissions: &[String],
) -> CardData {
    let input = secrets.scrub_json(arguments.clone());
    let result = secrets.scrub_json(raw.clone());
    CardData {
        kind: APP_CARD_KIND.to_owned(),
        file: Some(Id::new()),
        input: matches!(input, Value::Object(_) | Value::Array(_) | Value::Null).then_some(input),
        result: Some(result),
        csp: Some(secrets.scrub_text(csp)),
        server: Some(server),
        permissions: (!permissions.is_empty()).then(|| permissions.to_vec()),
        question: None,
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Arc, MAX_REASONING_BYTES, REASONING_HEAD_BYTES, REASONING_TAIL_BYTES, Scrubbed,
        reasoning_preview, reasoning_row, reasoning_row_with, sanitize_summary, truncate_reasoning,
    };
    use crate::process_sessions::{MAX_WITHHELD_BYTES, ProcessSessions};
    use neha::computer::{Chunk as ProcessChunk, ProcessReply};
    use neha::id::Id;
    use neha_loop::model::ReasoningCapture;

    #[test]
    fn a_summary_folds_whitespace_control_and_bidi_text_to_one_line() {
        let scrubbed = Scrubbed::empty();
        assert_eq!(
            sanitize_summary("  hello\n\tworld  ", &scrubbed, 80).as_deref(),
            Some("hello world")
        );
        assert_eq!(
            sanitize_summary("a\r\n  b\u{0007}c\u{202e}d\u{2066}e", &scrubbed, 80).as_deref(),
            Some("a bcde")
        );
        let cleaned = sanitize_summary("safe\u{1b}[31m\u{202e}text\u{2066}\nnl", &scrubbed, 80)
            .expect("the readable text stays");
        assert_eq!(cleaned, "safe[31mtext nl");
        assert!(!cleaned.chars().any(char::is_control));
        assert!(!cleaned.contains(['\n', '\r', '\t', '\u{202e}', '\u{2066}']));
        assert_eq!(
            sanitize_summary("a\0b", &scrubbed, 80).as_deref(),
            Some("ab"),
            "NUL is stripped, not retained"
        );
    }

    #[test]
    fn a_summary_is_bounded_in_characters_without_splitting_one() {
        let scrubbed = Scrubbed::empty();
        assert_eq!(
            sanitize_summary("short summary", &scrubbed, 80).as_deref(),
            Some("short summary")
        );
        let exact = "x".repeat(80);
        assert_eq!(
            sanitize_summary(&exact, &scrubbed, 80).as_deref(),
            Some(exact.as_str())
        );
        let long = "界".repeat(100);
        let cleaned = sanitize_summary(&long, &scrubbed, 80).unwrap();
        assert_eq!(cleaned.chars().count(), 80);
        assert_eq!(cleaned, "界".repeat(80));
        let mixed = "é界".repeat(60);
        let cleaned = sanitize_summary(&mixed, &scrubbed, 5).unwrap();
        assert_eq!(cleaned, "é界é界é");
        assert_eq!(cleaned.chars().count(), 5);
        // A space that would only precede the cut is not kept.
        assert_eq!(
            sanitize_summary("hello world", &scrubbed, 6).as_deref(),
            Some("hello")
        );
        assert_eq!(
            sanitize_summary("hello world", &scrubbed, 11).as_deref(),
            Some("hello world")
        );
    }

    #[test]
    fn a_summary_that_matches_or_assembles_a_secret_is_discarded_whole() {
        let secret = "sk-summary-secret";
        let scrubbed = Scrubbed::new(None, &[secret.to_owned()]);
        assert_eq!(
            sanitize_summary("checking sk-summary-secret now", &scrubbed, 80),
            None,
            "a scrubbed summary never returns a marker or the text around it"
        );
        assert_eq!(sanitize_summary(secret, &scrubbed, 80), None);
        let folded_secret = Scrubbed::new(None, &["folded secret".to_owned()]);
        assert_eq!(
            sanitize_summary("folded\tsecret", &folded_secret, 80),
            None,
            "folding whitespace cannot assemble a secret"
        );
        let bidi_secret = Scrubbed::new(None, &["secretvalue".to_owned()]);
        assert_eq!(
            sanitize_summary("sec\u{202e}retvalue", &bidi_secret, 80),
            None,
            "stripping bidi controls cannot assemble a secret"
        );
        assert_eq!(
            sanitize_summary("kept [redacted] marker", &Scrubbed::empty(), 80),
            None,
            "no summary outputs a redaction marker"
        );
    }

    #[test]
    fn an_empty_or_invisible_only_summary_is_none() {
        let scrubbed = Scrubbed::empty();
        for text in ["", "   ", "\n\t \r\n", "\u{202e}\u{200b}\u{0007}\0"] {
            assert_eq!(sanitize_summary(text, &scrubbed, 80), None, "{text:?}");
        }
        assert_eq!(sanitize_summary("anything", &scrubbed, 0), None);
    }

    #[test]
    fn short_and_exact_limit_reasoning_is_kept_whole() {
        for text in ["short".to_owned(), "a".repeat(MAX_REASONING_BYTES)] {
            let (kept, omitted) = truncate_reasoning(text.clone());
            assert_eq!(kept, text);
            assert_eq!(omitted, 0);
        }
    }

    #[test]
    fn overlong_reasoning_keeps_the_head_and_tail() {
        let text = format!(
            "{}{}{}",
            "h".repeat(REASONING_HEAD_BYTES),
            "m".repeat(100),
            "t".repeat(REASONING_TAIL_BYTES)
        );
        let (kept, omitted) = truncate_reasoning(text);
        assert_eq!(kept.len(), MAX_REASONING_BYTES);
        assert_eq!(omitted, 100);
        assert!(kept.starts_with(&"h".repeat(REASONING_HEAD_BYTES)));
        assert!(kept.ends_with(&"t".repeat(REASONING_TAIL_BYTES)));
    }

    #[test]
    fn truncation_never_splits_a_multibyte_character() {
        let text = "é界".repeat(16_000);
        let (kept, omitted) = truncate_reasoning(text.clone());
        assert_eq!(text.len(), 80_000);
        assert_eq!(kept.len(), 65_532);
        assert_eq!(omitted, 14_468);
        assert_eq!(kept.chars().count(), 26_213);
        assert!(kept.starts_with('é'));
        assert!(kept.ends_with('界'));
    }

    #[test]
    fn a_reasoning_row_previews_the_first_nonempty_paragraph() {
        let row = reasoning_row(ReasoningCapture {
            text: Some(format!(
                "\n\t\n  first   line\nsecond\tline\n\n{}",
                "x".repeat(200)
            )),
            redacted: false,
        });
        assert_eq!(row.preview, "first line second line");
        assert!(!row.preview.contains('\n'));
        assert!(!row.redacted, "Vault replacement is not Provider redaction");
        assert_eq!(row.text_bytes, row.text.as_ref().unwrap().len() as u64);
        let long = reasoning_row(ReasoningCapture {
            text: Some("x".repeat(200)),
            redacted: false,
        });
        assert_eq!(long.preview.chars().count(), 160);
        assert_eq!(
            reasoning_preview(" \n\t\n only   words \n next \n\nlater"),
            "only words next"
        );
        assert_eq!(reasoning_preview("a\u{1b}b\nc"), "a b c");
    }

    #[test]
    fn a_hidden_capture_has_no_text_or_preview() {
        let row = reasoning_row(ReasoningCapture {
            text: None,
            redacted: true,
        });
        assert_eq!(row.text, None);
        assert!(row.preview.is_empty());
        assert_eq!(row.text_bytes, 0);
        assert_eq!(row.omitted_bytes, 0);
        assert!(row.redacted);
    }

    #[test]
    fn a_reasoning_row_normalizes_nul_before_counting_bytes() {
        let row = reasoning_row(ReasoningCapture {
            text: Some("before\0after".to_owned()),
            redacted: false,
        });
        assert_eq!(row.text.as_deref(), Some("before after"));
        assert_eq!(row.preview, "before after");
        assert_eq!(row.text_bytes, 12);
        assert_eq!(row.omitted_bytes, 0);
    }

    #[test]
    fn final_redaction_rejects_a_secret_assembled_at_the_truncation_seam() {
        let secret = "seam-secret";
        // The middle is omitted, so the kept head and tail spell the secret
        // only after truncation joins them.
        let text = format!(
            "{}{}{}{}{}",
            "h".repeat(REASONING_HEAD_BYTES - 5),
            &secret[..5],
            "m".repeat(100),
            &secret[5..],
            "t".repeat(REASONING_TAIL_BYTES - (secret.len() - 5)),
        );
        let values = vec![secret.to_owned()];
        let scrubbed = Scrubbed::new(None, &values);
        let row = reasoning_row_with(
            ReasoningCapture {
                text: Some(text),
                redacted: false,
            },
            &scrubbed,
        );
        assert_eq!(row.text, None);
        assert!(row.preview.is_empty());
        assert_eq!(row.text_bytes, 0);
        assert_eq!(row.omitted_bytes, 0);
        assert!(!row.redacted, "Vault withholding is not Provider redaction");
    }

    #[test]
    fn final_redaction_rejects_a_secret_assembled_by_preview_folding() {
        let secret = "folded secret";
        let values = vec![secret.to_owned()];
        let scrubbed = Scrubbed::new(None, &values);
        let row = reasoning_row_with(
            ReasoningCapture {
                text: Some("folded\tsecret".to_owned()),
                redacted: true,
            },
            &scrubbed,
        );
        assert_eq!(row.text, None);
        assert!(row.preview.is_empty());
        assert!(
            row.redacted,
            "the Provider's flag survives Vault withholding"
        );
    }

    #[test]
    fn truncation_counts_only_the_bytes_left_after_redaction() {
        let secret = "sk-a-secret-value";
        let text = format!(
            "{}{}{}",
            "a".repeat(MAX_REASONING_BYTES),
            secret,
            "z".repeat(MAX_REASONING_BYTES)
        );
        let values = vec![secret.to_owned()];
        let redacted = Scrubbed::new(None, &values).text(&text);
        let expected_omitted = redacted.len() - MAX_REASONING_BYTES;
        let row = reasoning_row(ReasoningCapture {
            text: Some(redacted),
            redacted: false,
        });
        assert_eq!(row.text.as_ref().unwrap().len(), MAX_REASONING_BYTES);
        assert_eq!(row.omitted_bytes, expected_omitted as u64);
        assert!(!row.text.unwrap().contains(secret));
        assert!(!row.redacted);
    }

    #[test]
    fn short_secrets_do_not_withhold_ordinary_reasoning_prose() {
        // `"helloworld"` base64-decodes to bytes containing `'+'`, and `"type"`
        // decodes to bytes containing `'*'`; neither may withhold prose.
        let punct = vec!["+".to_owned(), "*".to_owned()];
        let scrubbed_punct = Scrubbed::new(None, &punct);
        let row = reasoning_row_with(
            ReasoningCapture {
                text: Some("hello world".to_owned()),
                redacted: false,
            },
            &scrubbed_punct,
        );
        assert_eq!(row.text.as_deref(), Some("hello world"));
        assert_eq!(row.preview, "hello world");

        // A 1-byte letter secret `"r"` scrubs literally without withholding
        // via base64 false positives on the surrounding words.
        let letter = vec!["r".to_owned(), "+".to_owned(), "*".to_owned()];
        let scrubbed_letter = Scrubbed::new(None, &letter);
        let row = reasoning_row_with(
            ReasoningCapture {
                text: Some("object boolean type".to_owned()),
                redacted: false,
            },
            &scrubbed_letter,
        );
        assert_eq!(row.text.as_deref(), Some("object boolean type"));
    }

    /// Builds one Computer answer for one stream cursor and its text.
    fn reply(cursor: u64, next_cursor: u64, text: &str, exited: bool) -> ProcessReply {
        reply_at(cursor, next_cursor, text, exited, exited, 0)
    }

    /// Builds one Computer answer naming its stream's end and lost bytes.
    fn reply_at(
        cursor: u64,
        next_cursor: u64,
        text: &str,
        exited: bool,
        at_end: bool,
        lost_bytes: u64,
    ) -> ProcessReply {
        ProcessReply {
            watch_id: None,
            session: "process-1".to_owned(),
            stdout: ProcessChunk {
                cursor,
                next_cursor,
                text: text.to_owned(),
                lost_bytes,
                at_end,
                full_output_path: None,
            },
            stderr: ProcessChunk::default(),
            exited,
            exit_code: None,
            signal: None,
            pty: false,
            screen: None,
            written: 0,
            note: None,
            conversation: None,
        }
    }

    #[test]
    fn a_split_secret_across_two_reads_is_scrubbed() {
        let secret = "supersecretvalue";
        let scrubber = Scrubbed::new(None, &[secret.to_owned()]);
        let sessions = crate::process_sessions::ProcessSessions::default();
        let computer = Id::new();
        // The first read ends inside the secret: only the suffix that could
        // still become the secret is withheld, and the rest is answered now.
        let first = sessions
            .windowed(
                computer,
                (Some(0), Some(0)),
                reply(0, 8, "hello su", false),
                &scrubber,
            )
            .expect("the window answers");
        assert_eq!(
            first.stdout.text, "hello ",
            "a prompt before the secret is answered at once"
        );
        // The second read completes the secret, so it is answered whole.
        let second = sessions
            .windowed(
                computer,
                (Some(6), Some(0)),
                reply(8, 22, "persecretvalue", false),
                &scrubber,
            )
            .expect("the window answers");
        assert_eq!(second.stdout.text, "[redacted]");
        // The exit flushes what is left: nothing.
        let third = sessions
            .windowed(computer, (None, None), reply(22, 22, "", true), &scrubber)
            .expect("the window answers");
        let answered = format!(
            "{}{}{}",
            first.stdout.text, second.stdout.text, third.stdout.text
        );
        for half in ["supersecret", "secretvalue", secret] {
            assert!(
                !answered.contains(half),
                "no read answers half a secret: {answered:?}"
            );
        }
        assert_eq!(answered, "hello [redacted]");
    }

    /// The Model names the read cursor it saw, and the Space answers only the
    /// boundary it left the Model at. A cursor inside a redacted secret is
    /// refused before the Computer ever sees it.
    #[test]
    fn a_model_cursor_inside_a_redacted_secret_is_refused() {
        let secret = "supersecretvalue";
        let scrubber = Scrubbed::new(None, &[secret.to_owned()]);
        let sessions = crate::process_sessions::ProcessSessions::default();
        let computer = Id::new();
        let first = sessions
            .windowed(
                computer,
                (Some(0), Some(0)),
                reply(0, 26, "hello supersecretvalue\n", true),
                &scrubber,
            )
            .expect("the window answers");
        assert_eq!(first.stdout.text, "hello [redacted]\n");
        let refused = sessions.windowed(
            computer,
            (Some(7), Some(0)),
            reply(26, 26, "", true),
            &scrubber,
        );
        let error = refused.expect_err("a cursor inside the secret is refused");
        assert!(
            error.contains("read cursor is out of date"),
            "unexpected error: {error}"
        );
        assert!(
            error.contains("Omit the cursor or pass byte 23."),
            "error guides caller to omit or pass current cursor: {error}"
        );
        assert!(
            !error.contains("Read the session again from its start"),
            "misleading hint must be gone: {error}"
        );

        // Omitting cursors continues seamlessly from the Space's current model
        // cursor without weakening the explicit-cursor refusal above.
        let continued = sessions
            .windowed(
                computer,
                (None, None),
                reply(26, 31, "more\n", true),
                &scrubber,
            )
            .expect("omitted cursors continue from model_cursor");
        assert_eq!(continued.stdout.cursor, 23);
        assert_eq!(continued.stdout.next_cursor, 28);
        assert_eq!(continued.stdout.text, "more\n");
    }

    #[test]
    fn a_short_output_is_answered_at_once() {
        // A dev server that prints one short line and keeps running must not
        // wait for more output: only a tail that could still become a secret
        // is withheld.
        let scrubber = Scrubbed::new(Some("token-value"), &[]);
        let sessions = crate::process_sessions::ProcessSessions::default();
        let computer = Id::new();
        let first = sessions
            .windowed(
                computer,
                (Some(0), Some(0)),
                reply(0, 6, "ready\n", false),
                &scrubber,
            )
            .expect("the window answers");
        assert_eq!(first.stdout.text, "ready\n");
        assert_eq!(first.stdout.next_cursor, 6);
        let second = sessions
            .windowed(
                computer,
                (Some(6), Some(0)),
                reply(6, 25, "Listening on :3000\n", false),
                &scrubber,
            )
            .expect("the window answers");
        assert_eq!(second.stdout.text, "Listening on :3000\n");
    }

    #[test]
    fn a_tail_that_could_start_a_secret_is_withheld_until_it_resolves() {
        let scrubber = Scrubbed::new(None, &["supersecretvalue".to_owned()]);
        let sessions = crate::process_sessions::ProcessSessions::default();
        let computer = Id::new();
        // The tail `super` could still grow into the secret: only the part
        // before it is answered.
        let first = sessions
            .windowed(
                computer,
                (Some(0), Some(0)),
                reply(0, 14, "value is super", false),
                &scrubber,
            )
            .expect("the window answers");
        assert_eq!(first.stdout.text, "value is ");
        // The tail resolved into ordinary text, so the rest is answered whole.
        let second = sessions
            .windowed(
                computer,
                (Some(9), Some(0)),
                reply(14, 20, "ficial", false),
                &scrubber,
            )
            .expect("the window answers");
        assert_eq!(second.stdout.text, "superficial");

        // The other resolution: the tail completed the secret, so the whole
        // match is answered scrubbed.
        let sessions = crate::process_sessions::ProcessSessions::default();
        let computer = Id::new();
        let first = sessions
            .windowed(
                computer,
                (Some(0), Some(0)),
                reply(0, 14, "value is super", false),
                &scrubber,
            )
            .expect("the window answers");
        assert_eq!(first.stdout.text, "value is ");
        let second = sessions
            .windowed(
                computer,
                (Some(9), Some(0)),
                reply(14, 25, "secretvalue", false),
                &scrubber,
            )
            .expect("the window answers");
        assert_eq!(second.stdout.text, "[redacted]");
        assert!(
            !format!("{}{}", first.stdout.text, second.stdout.text).contains("supersecretvalue")
        );
    }

    #[test]
    fn a_secret_crossing_the_answer_end_is_held_back() {
        let scrubber = Scrubbed::new(None, &["supersecretvalue".to_owned()]);
        let raw = "hello supersecretvalue";
        // The limit is the safe end: the withheld tail could still complete
        // the match, so no byte of it is answered now.
        let (text, covered) = scrubber.scrub_prefix(raw, "hello super".len(), raw.len());
        assert_eq!(text, "hello ");
        assert_eq!(covered, 6, "the answer stops before the match's first byte");
        // A whole match whose marker the budget cannot hold waits too.
        let (text, covered) = scrubber.scrub_prefix(raw, raw.len(), 8);
        assert_eq!(text, "hello ");
        assert_eq!(covered, 6, "the match waits for a read with room");
        // Inside the safe end and the budget, the match is its marker.
        let (text, covered) = scrubber.scrub_prefix(raw, raw.len(), raw.len());
        assert_eq!(text, "hello [redacted]");
        assert_eq!(covered, raw.len());
    }

    /// The exact counter-example of the cross-boundary leak: the secret
    /// `abcdefa` ends in its own first letter, so a live session withholds
    /// that one byte and the complete match crosses the safe end. No read may
    /// answer the six bytes before it, before or after the exit.
    #[test]
    fn a_complete_match_over_the_withheld_tail_waits_for_the_tail() {
        let secret = "abcdefa";
        let scrubber = Scrubbed::new(None, &[secret.to_owned()]);
        let sessions = crate::process_sessions::ProcessSessions::default();
        let computer = Id::new();
        // The session lives, and the first read delivered exactly the secret.
        let first = sessions
            .windowed(
                computer,
                (Some(0), Some(0)),
                reply_at(0, 7, secret, false, false, 0),
                &scrubber,
            )
            .expect("the window answers");
        assert_eq!(
            first.stdout.text, "",
            "nothing of the match that crosses the safe end is answered"
        );
        assert_eq!(first.stdout.next_cursor, 0, "the read covers no byte");
        assert!(!first.stdout.at_end, "the tail is still withheld");
        // The exit ends the stream, so the whole match is known at last.
        let last = sessions
            .windowed(
                computer,
                (Some(0), Some(0)),
                reply_at(7, 7, "", true, true, 0),
                &scrubber,
            )
            .expect("the window answers");
        assert_eq!(last.stdout.text, "[redacted]");
        assert!(last.stdout.at_end);
        let answered = format!("{}{}", first.stdout.text, last.stdout.text);
        for half in ["abcdef", "abc", "defa", secret] {
            assert!(
                !answered.contains(half),
                "no read answers part of the secret: {half:?} in {answered:?}"
            );
            // The record keeps the answers the Model read, so it carries no
            // part either.
            for reply in [&first, &last] {
                let recorded = serde_json::to_string(reply).expect("a recorded answer");
                assert!(!recorded.contains(half), "the record carries {half:?}");
            }
        }
    }

    /// Two secrets that share a letter: the first ends where the second
    /// begins, so the one withheld byte makes the first secret's complete
    /// match cross the safe end.
    #[test]
    fn a_match_that_ends_in_another_secrets_prefix_waits_whole() {
        let scrubber = Scrubbed::new(None, &["abcd".to_owned(), "defg".to_owned()]);
        let sessions = crate::process_sessions::ProcessSessions::default();
        let computer = Id::new();
        let first = sessions
            .windowed(
                computer,
                (Some(0), Some(0)),
                reply_at(0, 4, "abcd", false, false, 0),
                &scrubber,
            )
            .expect("the window answers");
        assert_eq!(
            first.stdout.text, "",
            "the beginning of the match is not answered as plain text"
        );
        assert_eq!(first.stdout.next_cursor, 0);
        // The rest completes the second secret, and both answer as one match.
        let second = sessions
            .windowed(
                computer,
                (Some(0), Some(0)),
                reply_at(4, 7, "efg", false, false, 0),
                &scrubber,
            )
            .expect("the window answers");
        assert_eq!(second.stdout.text, "[redacted]");
        assert_eq!(second.stdout.next_cursor, 7);
    }

    /// A process that ended may still have pages of unread output: only the
    /// Computer's end marker may flush the withheld tail. A secret that spans
    /// the 16 KiB page boundary must not escape in halves across the reads.
    #[test]
    fn a_secret_across_three_ended_pages_never_answers_half_of_it() {
        let secret = "supersecretvalue";
        let scrubber = Scrubbed::new(None, &[secret.to_owned()]);
        let sessions = crate::process_sessions::ProcessSessions::default();
        let computer = Id::new();
        let filler = "a".repeat(16 * 1024 - 8);
        let first = sessions
            .windowed(
                computer,
                (Some(0), Some(0)),
                reply_at(0, 16 * 1024, &format!("{filler}supersec"), true, false, 0),
                &scrubber,
            )
            .expect("the window answers");
        assert_eq!(
            first.stdout.text, filler,
            "the ended process withholds the half a later page completes"
        );
        assert!(!first.stdout.at_end, "unread pages remain");
        let second = sessions
            .windowed(
                computer,
                (Some(first.stdout.next_cursor), Some(0)),
                reply_at(
                    16 * 1024,
                    32 * 1024,
                    &format!("retvalue{}", "b".repeat(16 * 1024 - 8)),
                    true,
                    false,
                    0,
                ),
                &scrubber,
            )
            .expect("the window answers");
        assert!(
            second.stdout.text.starts_with("[redacted]"),
            "the completed secret is scrubbed whole: {:?}",
            second.stdout.text
        );
        let third = sessions
            .windowed(
                computer,
                (Some(second.stdout.next_cursor), Some(0)),
                reply_at(32 * 1024, 32 * 1024 + 4, "tail", true, true, 0),
                &scrubber,
            )
            .expect("the window answers");
        assert!(third.stdout.at_end);
        let answered = format!(
            "{}{}{}",
            first.stdout.text, second.stdout.text, third.stdout.text
        );
        for half in ["supersec", "retvalue", secret] {
            assert!(
                !answered.contains(half),
                "no read answers half a secret: {half:?} in {answered:?}"
            );
        }
        // The record keeps exactly the answers the Model read, so those never
        // carry a half either.
        for reply in [&first, &second, &third] {
            let recorded = serde_json::to_string(reply).expect("a recorded answer");
            for half in ["supersec", "retvalue", secret] {
                assert!(!recorded.contains(half), "the record carries {half:?}");
            }
        }
    }

    /// A secret that ends the stream while the session still lives is withheld
    /// until more output proves whether it is a secret, then answered once the
    /// stream ends.
    #[test]
    fn a_secret_at_the_stream_end_waits_while_the_session_lives() {
        let scrubber = Scrubbed::new(None, &["supersecretvalue".to_owned()]);
        let sessions = crate::process_sessions::ProcessSessions::default();
        let computer = Id::new();
        // The page ends inside the secret while the process still lives, so
        // the half-completed match is withheld rather than answered.
        let first = sessions
            .windowed(
                computer,
                (Some(0), Some(0)),
                reply_at(0, 11, "ok supersec", false, false, 0),
                &scrubber,
            )
            .expect("the window answers");
        assert_eq!(first.stdout.text, "ok ", "the secret's tail is withheld");
        let second = sessions
            .windowed(
                computer,
                (Some(first.stdout.next_cursor), Some(0)),
                reply_at(11, 11, "", false, false, 0),
                &scrubber,
            )
            .expect("the window answers");
        assert_eq!(second.stdout.text, "", "nothing resolves the tail yet");
        let third = sessions
            .windowed(
                computer,
                (Some(second.stdout.next_cursor), Some(0)),
                reply_at(11, 19, "retvalue", false, true, 0),
                &scrubber,
            )
            .expect("the window answers");
        assert_eq!(third.stdout.text, "[redacted]");
        assert!(third.stdout.at_end);
        assert!(
            !format!(
                "{}{}{}",
                first.stdout.text, second.stdout.text, third.stdout.text
            )
            .contains("supersecretvalue")
        );
    }

    /// Bytes the Computer dropped reset the window: the withheld tail cannot
    /// be answered afterwards, and the reset is counted as lost output so the
    /// Model's cursor keeps moving forward.
    #[test]
    fn a_lost_byte_range_resets_the_withheld_window() {
        let scrubber = Scrubbed::new(None, &["supersecretvalue".to_owned()]);
        let sessions = crate::process_sessions::ProcessSessions::default();
        let computer = Id::new();
        let first = sessions
            .windowed(
                computer,
                (Some(0), Some(0)),
                reply_at(0, 14, "value is super", false, false, 0),
                &scrubber,
            )
            .expect("the window answers");
        assert_eq!(first.stdout.text, "value is ");
        // The Computer dropped 100 bytes between the tail it withheld and the
        // next text. The withheld "super" cannot be completed, so it is
        // dropped rather than answered as if nothing were missing.
        let second = sessions
            .windowed(
                computer,
                (Some(first.stdout.next_cursor), Some(0)),
                reply_at(14, 118, "xxxx", false, false, 100),
                &scrubber,
            )
            .expect("the window answers");
        assert_eq!(second.stdout.text, "xxxx");
        assert_eq!(
            second.stdout.lost_bytes, 105,
            "the daemon's gap and the reset tail are both lost"
        );
        assert_eq!(
            second.stdout.next_cursor,
            first.stdout.next_cursor + 105 + 4,
            "the Model's cursor moves past the lost bytes"
        );
        assert!(
            !format!("{}{}", first.stdout.text, second.stdout.text).contains("super"),
            "the reset tail is not answered"
        );
    }

    /// A reply whose stderr cursor is stale must not leave stdout advanced:
    /// the next valid reply continues from the Unix? the same window.
    #[test]
    fn a_rejected_answer_leaves_both_windows_unchanged() {
        let scrubber = Scrubbed::new(None, &[]);
        let sessions = crate::process_sessions::ProcessSessions::default();
        let computer = Id::new();
        let mut first = reply_at(0, 3, "abc", false, false, 0);
        first.stderr = ProcessChunk {
            cursor: 0,
            next_cursor: 3,
            text: "xyz".to_owned(),
            lost_bytes: 0,
            at_end: false,
            full_output_path: None,
        };
        let first = sessions
            .windowed(computer, (Some(0), Some(0)), first, &scrubber)
            .expect("the window answers");
        assert_eq!(first.stdout.text, "abc");
        assert_eq!(first.stderr.text, "xyz");
        // stdout is valid but stderr names a byte this Space never answered.
        let mut rejected = reply_at(3, 6, "def", false, false, 0);
        rejected.stderr = ProcessChunk {
            cursor: 99,
            next_cursor: 102,
            text: "bad".to_owned(),
            lost_bytes: 0,
            at_end: false,
            full_output_path: None,
        };
        assert!(
            sessions
                .windowed(computer, (Some(3), Some(3)), rejected, &scrubber)
                .is_err(),
            "a stale stderr cursor rejects the whole answer"
        );
        // The valid continuation still starts where the last answer left the
        // Computer, because the rejected answer committed nothing.
        let mut second = reply_at(3, 6, "def", false, false, 0);
        second.stderr = ProcessChunk {
            cursor: 3,
            next_cursor: 6,
            text: "uvw".to_owned(),
            lost_bytes: 0,
            at_end: false,
            full_output_path: None,
        };
        let second = sessions
            .windowed(computer, (Some(3), Some(3)), second, &scrubber)
            .expect("the valid answer continues from the unchanged window");
        assert_eq!(second.stdout.text, "def");
        assert_eq!(second.stderr.text, "uvw");
    }

    /// One read answers at most the Computer's increment; the rest of a
    /// larger accumulated window waits for the next read.
    #[test]
    fn one_read_answers_no_more_than_its_increment() {
        let scrubber = Scrubbed::new(None, &[]);
        let sessions = crate::process_sessions::ProcessSessions::default();
        let computer = Id::new();
        let text = "a".repeat(20_000);
        let first = sessions
            .windowed(
                computer,
                (Some(0), Some(0)),
                reply_at(0, 20_000, &text, false, true, 0),
                &scrubber,
            )
            .expect("the window answers");
        assert_eq!(
            first.stdout.text.len(),
            neha::computer::MAX_PROCESS_READ_BYTES,
            "the answer is bounded by one increment"
        );
        assert!(
            !first.stdout.at_end,
            "the Space still holds the rest, so the Computer's end is not the answer's"
        );
        let second = sessions
            .windowed(
                computer,
                (Some(first.stdout.next_cursor), Some(0)),
                reply_at(20_000, 20_000, "", false, true, 0),
                &scrubber,
            )
            .expect("the window answers the rest");
        assert_eq!(
            second.stdout.text.len(),
            20_000 - neha::computer::MAX_PROCESS_READ_BYTES,
            "the rest waits for the next read"
        );
        assert_eq!(second.stdout.next_cursor, 20_000);
        assert!(
            second.stdout.at_end,
            "the answer reaches the Space's retained end"
        );
    }

    /// A 20 KiB secret that starts at the window's first byte is answered as
    /// its short marker in one read: the budget counts the scrubbed text, so a
    /// long match can never leave `covered` at zero and stall the cursor.
    #[test]
    fn a_long_secret_at_the_window_start_advances() {
        let secret = format!("{}\n{}", "k".repeat(10_000), "v".repeat(10_000));
        // A 20 KiB pattern with every encoded form takes the production set's
        // builder about a minute, which is a pre-existing cost of very long
        // Vault values and not this windowing test's subject. A plain-only
        // pattern matches the same bytes and builds at once.
        let mut builder = neha::redact::SecretSetBuilder::new();
        builder.add_plain_only(&secret);
        let scrubber = Scrubbed {
            secrets: Arc::new(builder.build_streaming()),
        };
        let sessions = crate::process_sessions::ProcessSessions::default();
        let computer = Id::new();
        let first = sessions
            .windowed(
                computer,
                (Some(0), Some(0)),
                reply_at(0, secret.len() as u64, &secret, false, true, 0),
                &scrubber,
            )
            .expect("the window answers");
        assert_eq!(first.stdout.text, "[redacted]");
        assert_eq!(
            first.stdout.next_cursor,
            secret.len() as u64,
            "the whole match is consumed by its marker"
        );
        assert!(first.stdout.at_end, "nothing is left in the window");
        let second = sessions
            .windowed(
                computer,
                (Some(first.stdout.next_cursor), Some(0)),
                reply_at(secret.len() as u64, secret.len() as u64, "", false, true, 0),
                &scrubber,
            )
            .expect("the window answers");
        assert_eq!(second.stdout.text, "");
        assert!(second.stdout.at_end);
    }

    /// Replacing many short secrets must not grow the answer past its budget:
    /// the limit applies to the scrubbed text, not to the raw bytes consumed.
    #[test]
    fn short_secret_replacements_never_exceed_the_budget() {
        let scrubber = Scrubbed::new(None, &["secret".to_owned()]);
        let sessions = crate::process_sessions::ProcessSessions::default();
        let computer = Id::new();
        // A separator keeps the matches distinct so each one gets its marker.
        let raw = format!("{}secret", "secrety".repeat(3_999));
        let expected_text = format!("{}[redacted]", "[redacted]y".repeat(3_999));
        let mut reply = reply_at(0, raw.len() as u64, &raw, false, true, 0);
        let mut expected = 0;
        let mut answered = String::new();
        let mut reads = 0;
        loop {
            reads += 1;
            assert!(reads < 20, "the reads reach the end");
            let window = sessions
                .windowed(computer, (Some(expected), Some(0)), reply, &scrubber)
                .expect("the window answers");
            assert!(
                window.stdout.text.len() <= neha::computer::MAX_PROCESS_READ_BYTES,
                "one answer stays within the budget: {}",
                window.stdout.text.len()
            );
            assert!(
                window.stdout.next_cursor > expected,
                "the read advances the cursor"
            );
            expected = window.stdout.next_cursor;
            answered.push_str(&window.stdout.text);
            if window.stdout.at_end {
                break;
            }
            reply = reply_at(raw.len() as u64, raw.len() as u64, "", false, true, 0);
        }
        assert_eq!(answered, expected_text, "every match is answered once");
    }

    /// The budget is shared strictly: a match the second stream has no room
    /// for is not answered over the budget. It waits for the next read, which
    /// then answers it whole.
    #[test]
    fn a_marker_the_shared_budget_cannot_hold_waits_for_the_next_read() {
        let scrubber = Scrubbed::new(None, &["secret".to_owned()]);
        let sessions = ProcessSessions::default();
        let computer = Id::new();
        let mut reply = reply_at(0, 16_384, &"a".repeat(16_384), false, true, 0);
        reply.stderr = reply_at(0, 6, "secret", false, true, 0).stdout;
        let window = sessions
            .windowed(computer, (Some(0), Some(0)), reply, &scrubber)
            .expect("the window answers");
        assert_eq!(window.stdout.text.len(), 16_384, "stdout spends the budget");
        assert_eq!(
            window.stderr.text, "",
            "a marker the answer has no room for is not sent over the budget"
        );
        assert_eq!(
            window.stderr.next_cursor, 0,
            "nothing of stderr was answered"
        );
        assert!(
            !window.stderr.at_end,
            "the Space still holds stderr's output for the next read"
        );
        assert!(
            window.stdout.text.len() + window.stderr.text.len()
                <= neha::computer::MAX_PROCESS_READ_BYTES,
            "the whole answer stays within the shared budget"
        );
        // The next read has the budget to itself and answers the match whole.
        let mut reply = reply_at(16_384, 16_384, "", false, true, 0);
        reply.stderr = reply_at(6, 6, "", false, true, 0).stdout;
        let window = sessions
            .windowed(computer, (Some(16_384), Some(0)), reply, &scrubber)
            .expect("the window answers");
        assert_eq!(window.stderr.text, "[redacted]");
        assert_eq!(window.stderr.next_cursor, 6);
        assert!(window.stderr.at_end);
    }

    /// Two bytes of budget cannot hold a three-byte character. The stream
    /// answers nothing rather than half a character or a failed assertion, and
    /// the next read answers the whole character.
    #[test]
    fn a_budget_too_small_for_the_next_character_waits_for_the_next_read() {
        let scrubber = Scrubbed::new(None, &[]);
        let sessions = ProcessSessions::default();
        let computer = Id::new();
        let mut reply = reply_at(0, 16_382, &"a".repeat(16_382), false, true, 0);
        reply.stderr = reply_at(0, 3, "界", false, true, 0).stdout;
        let window = sessions
            .windowed(computer, (Some(0), Some(0)), reply, &scrubber)
            .expect("the window answers");
        assert_eq!(window.stderr.text, "", "no partial character is answered");
        assert_eq!(window.stderr.next_cursor, 0);
        let mut reply = reply_at(16_382, 16_382, "", false, true, 0);
        reply.stderr = reply_at(3, 3, "", false, true, 0).stdout;
        let window = sessions
            .windowed(computer, (Some(16_382), Some(0)), reply, &scrubber)
            .expect("the window answers");
        assert_eq!(window.stderr.text, "界");
        assert_eq!(window.stderr.next_cursor, 3);
        assert!(window.stderr.at_end);
    }

    /// A window that outgrew its bound is trimmed before a whole match, and
    /// the cut is reported as lost: cutting inside a secret would answer its
    /// remainder as plain text.
    #[test]
    fn an_overgrown_window_never_cuts_a_secret_in_two() {
        let scrubber = Scrubbed::new(None, &["supersecretvalue".to_owned()]);
        let sessions = ProcessSessions::default();
        let computer = Id::new();
        // The window outgrows its bound by 18 bytes, so a cut at the bound
        // itself would land eight bytes inside the secret.
        let secret = "supersecretvalue";
        let kept = "b".repeat(MAX_WITHHELD_BYTES - 8);
        let text = format!("{}{secret}{kept}", "a".repeat(10));
        let mut reply = reply_at(0, 0, "", false, true, 0);
        reply.stderr = ProcessChunk {
            cursor: 0,
            next_cursor: text.len() as u64,
            text,
            lost_bytes: 0,
            at_end: true,
            full_output_path: None,
        };
        let lost = (10 + secret.len()) as u64;
        let total = reply.stderr.next_cursor;
        let window = sessions
            .windowed(computer, (Some(0), Some(0)), reply, &scrubber)
            .expect("the window answers");
        assert_eq!(
            window.stderr.text,
            "b".repeat(16_384),
            "the cut answers nothing of the secret"
        );
        assert_eq!(
            window.stderr.lost_bytes, lost,
            "the cut is reported as lost"
        );
        assert_eq!(
            window.stderr.cursor, lost,
            "the answer starts after the cut"
        );
        assert_eq!(window.stderr.next_cursor, lost + 16_384);
        // The rest of the kept output follows, and no later read reports the
        // cut a second time.
        let mut answered = window.stderr.text.clone();
        let mut model = window.stderr.next_cursor;
        let mut at_end = window.stderr.at_end;
        let mut reads = 1;
        while !at_end {
            reads += 1;
            assert!(reads < 40, "the reads reach the end");
            let mut reply = reply_at(0, 0, "", false, true, 0);
            reply.stderr = ProcessChunk {
                cursor: total,
                next_cursor: total,
                text: String::new(),
                lost_bytes: 0,
                at_end: true,
                full_output_path: None,
            };
            let window = sessions
                .windowed(computer, (Some(0), Some(model)), reply, &scrubber)
                .expect("the window answers");
            assert_eq!(window.stderr.cursor, model);
            assert_eq!(window.stderr.lost_bytes, 0);
            at_end = window.stderr.at_end;
            model = window.stderr.next_cursor;
            answered.push_str(&window.stderr.text);
        }
        assert_eq!(answered, kept, "the cut answers nothing of the secret");
        assert_eq!(
            model,
            lost + kept.len() as u64,
            "every kept byte is answered"
        );
    }

    /// The two streams withhold and answer independently: a held stdout tail
    /// never blocks stderr, and a secret in stderr stays hidden.
    #[test]
    fn the_two_streams_withhold_and_answer_independently() {
        let scrubber = Scrubbed::new(None, &["supersecretvalue".to_owned()]);
        let sessions = crate::process_sessions::ProcessSessions::default();
        let computer = Id::new();
        let mut first = reply_at(0, 14, "value is super", false, false, 0);
        first.stderr = ProcessChunk {
            cursor: 0,
            next_cursor: 5,
            text: "okay\n".to_owned(),
            lost_bytes: 0,
            at_end: false,
            full_output_path: None,
        };
        let first = sessions
            .windowed(computer, (Some(0), Some(0)), first, &scrubber)
            .expect("the window answers");
        assert_eq!(first.stdout.text, "value is ", "the stdout tail waits");
        assert_eq!(
            first.stderr.text, "okay\n",
            "stderr is answered while stdout withholds"
        );
        let mut second = reply_at(14, 20, "ficial", false, false, 0);
        second.stderr = ProcessChunk {
            cursor: 5,
            next_cursor: 5,
            text: String::new(),
            lost_bytes: 0,
            at_end: false,
            full_output_path: None,
        };
        let second = sessions
            .windowed(
                computer,
                (Some(first.stdout.next_cursor), Some(5)),
                second,
                &scrubber,
            )
            .expect("the window answers");
        assert_eq!(second.stdout.text, "superficial");
        assert_eq!(second.stderr.text, "");
    }

    #[test]
    fn redacted_result_sanitizes_nul_before_digesting_shell_stdout() {
        let scrubber = Scrubbed::new(None, &["topsecret".to_owned()]);
        let dirty = neha::computer::ActionResult {
            status: neha::computer::ActionStatus::Failed,
            output: neha::computer::ToolOutput {
                text: "out\0topsecret\0end".to_owned(),
                truncated: false,
                omitted_bytes: 0,
                shell: Some(Box::new(neha::computer::ShellOutput {
                    exit_code: Some(1),
                    stdout_sha256: String::new(),
                    stdout: "a\0topsecret\0b".to_owned(),
                    stdout_truncated: false,
                    stdout_complete: true,
                })),
            },
            error: Some("err\0msg".to_owned()),
            usage: Box::new(neha::usage::Usage::default()),
        };
        let clean = super::redacted_result(dirty, &scrubber);
        assert_eq!(clean.output.text, "out\u{FFFD}[redacted]\u{FFFD}end");
        assert_eq!(clean.error.as_deref(), Some("err\u{FFFD}msg"));
        let shell = clean.output.shell.expect("complete shell preserved");
        assert_eq!(shell.stdout, "a\u{FFFD}[redacted]\u{FFFD}b");
        assert_eq!(
            shell.stdout_sha256,
            neha::blob::digest(shell.stdout.as_bytes()),
            "stdout_sha256 must match the NUL-sanitized redacted stdout"
        );
    }

    #[test]
    fn fallback_secret_prefixes_are_scrubbed_across_actions_reasoning_and_streaming_processes() {
        let scrubber = Scrubbed::empty();
        let sk = "sk-cp-1234567890abcdefghij1234";
        let ghp = "ghp_0123456789abcdefghijklmnopqrstuvwxyz";
        let google = "AIzaSyA1234567890abcdefghijklmnopqr_st";
        let aws = "AKIAIOSFODNN7EXAMPLE";

        // ActionResult (shell stdout, text, and error) scrubs unregistered vendor keys.
        let dirty = neha::computer::ActionResult {
            status: neha::computer::ActionStatus::Failed,
            output: neha::computer::ToolOutput {
                text: format!("out {sk} and /tmp/disk-check-12345678901234567890"),
                truncated: false,
                omitted_bytes: 0,
                shell: Some(Box::new(neha::computer::ShellOutput {
                    exit_code: Some(1),
                    stdout_sha256: String::new(),
                    stdout: format!("API_KEY={sk}\nGOOGLE={google}\n"),
                    stdout_truncated: false,
                    stdout_complete: true,
                })),
            },
            error: Some(format!("auth failed for {aws}")),
            usage: Box::new(neha::usage::Usage::default()),
        };
        let clean = super::redacted_result(dirty, &scrubber);
        assert_eq!(
            clean.output.text,
            "out [redacted] and /tmp/disk-check-12345678901234567890"
        );
        assert_eq!(clean.error.as_deref(), Some("auth failed for [redacted]"));
        let shell = clean.output.shell.expect("complete shell preserved");
        assert_eq!(shell.stdout, "API_KEY=[redacted]\nGOOGLE=[redacted]\n");
        assert_eq!(
            shell.stdout_sha256,
            neha::blob::digest(shell.stdout.as_bytes())
        );

        // Reasoning scrubs unregistered vendor keys and withholds seam-reassembled ones.
        let row = reasoning_row_with(
            ReasoningCapture {
                text: Some(format!("Found key {sk} in config")),
                redacted: false,
            },
            &scrubber,
        );
        assert_eq!(row.text.as_deref(), Some("Found key [redacted] in config"));
        assert_eq!(row.preview, "Found key [redacted] in config");

        let seam_text = format!(
            "{} {} {}{} {}",
            "h".repeat(REASONING_HEAD_BYTES - 11),
            &sk[..10],
            "m".repeat(100),
            &sk[10..],
            "t".repeat(REASONING_TAIL_BYTES - (sk.len() - 10) - 1),
        );
        let seam_row = reasoning_row_with(
            ReasoningCapture {
                text: Some(seam_text),
                redacted: false,
            },
            &scrubber,
        );
        assert_eq!(
            seam_row.text, None,
            "a fallback vendor key assembled at the truncation seam is withheld"
        );

        // Streaming process output withholds boundary-spanning vendor keys and
        // still answers ordinary short lines immediately.
        let sessions = ProcessSessions::default();
        let computer = Id::new();
        let chunk1 = format!("ready\nKEY={}", &sk[..12]);
        let first = sessions
            .windowed(
                computer,
                (Some(0), Some(0)),
                reply(0, chunk1.len() as u64, &chunk1, false),
                &scrubber,
            )
            .expect("first chunk answers");
        assert_eq!(first.stdout.text, "ready\nKEY=");

        // Deliver the rest of `sk` without a terminating newline yet; it stays
        // withheld until a delimiter proves no trailing key bytes follow.
        let chunk2 = &sk[12..];
        let c1_end = chunk1.len() as u64;
        let c2_end = c1_end + chunk2.len() as u64;
        let second = sessions
            .windowed(
                computer,
                (Some(first.stdout.next_cursor), Some(0)),
                reply(c1_end, c2_end, chunk2, false),
                &scrubber,
            )
            .expect("second chunk answers");
        assert_eq!(second.stdout.text, "");

        let chunk3 = format!("\nGH={ghp}\n");
        let c3_end = c2_end + chunk3.len() as u64;
        let third = sessions
            .windowed(
                computer,
                (Some(second.stdout.next_cursor), Some(0)),
                reply(c2_end, c3_end, &chunk3, true),
                &scrubber,
            )
            .expect("third chunk answers");
        let full = format!(
            "{}{}{}",
            first.stdout.text, second.stdout.text, third.stdout.text
        );
        assert_eq!(full, "ready\nKEY=[redacted]\nGH=[redacted]\n");
        assert!(!full.contains(&sk[..12]));
        assert!(!full.contains(&sk[12..]));
        assert!(!full.contains(ghp));
    }
}
