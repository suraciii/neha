#!/usr/bin/env node
// Read-only observation of coding-agent sessions saved on this Computer.
//
// Each agent keeps its own session log on disk (OpenCode also offers a
// read-only CLI). This script reads those logs and prints exactly one JSON
// object on stdout: it never writes, never starts a login or model run, and
// never opens a credential file. An unrecognized layout answers
// `{"status":"unsupported_format"}` and an unexpected failure `{"status":"error"}`.

import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import zlib from 'node:zlib';
import { spawnSync } from 'node:child_process';

const AGENTS = ['dsh', 'pi', 'agy', 'opencode', 'codex', 'claude'];
const DEFAULT_LIMIT = 10;
const MAX_LIMIT = 50;
const DEFAULT_TURNS = 5;
const MAX_TURNS = 20;
const MAX_SEGMENT = 4 * 1024;
const MAX_TOTAL = 32 * 1024;
const MAX_LAST_REPLY = 2 * 1024;
const MAX_TEXT = 4 * 1024 * 1024;
// A damaged or hostile log can expand enormously, so decompression is bounded.
const MAX_DECOMPRESSED = 64 * 1024 * 1024;
const MAX_FRAME_OUTPUT = 16 * 1024 * 1024;
const MAX_CWD = 4 * 1024;
const MAX_ID_HINT = 300;
const ID_PATTERN = /^[A-Za-z0-9][A-Za-z0-9._-]{0,127}$/;
const ZSTD_MAGIC = Buffer.from([0x28, 0xb5, 0x2f, 0xfd]);
// These files sit beside session data and are never session text.
const NEVER_READ = new Set([
  '.credentials.yaml',
  '.env',
  'auth.json',
  'antigravity-oauth-token',
  'oauth-token',
  'credentials.json',
  'settings.json',
]);

let printed = false;

function emit(payload, code) {
  if (printed) return;
  printed = true;
  process.exitCode = code ?? 0;
  const text = `${JSON.stringify(payload)}\n`;
  // writeSync satisfies the descriptor before Node exits, which a piped
  // stdout would otherwise drop when the process ends on the same tick.
  try {
    fs.writeSync(1, text);
  } catch {
    process.stdout.write(text);
  }
}

function refuse(status, hint) {
  return { status, hint: clipText(String(hint ?? ''), MAX_ID_HINT) ?? '' };
}

function ok(fields) {
  const payload = { status: 'ok' };
  for (const [key, value] of Object.entries(fields)) {
    if (value !== undefined && value !== null) payload[key] = value;
  }
  return payload;
}

// --- text and time helpers -------------------------------------------------

/** Strips control characters and bounds the length; a missing value is `null`. */
function clipText(value, limit) {
  if (typeof value !== 'string') return null;
  const stripped = value
    .replace(/\r\n/g, '\n')
    .replace(/[\u0000-\u0008\u000b\u000c\u000e-\u001f\u007f]/g, ' ')
    .replace(/[ \t]+\n/g, '\n');
  const trimmed = stripped.trim();
  if (!trimmed) return null;
  if (limit > 0 && trimmed.length > limit) return `${trimmed.slice(0, limit - 1)}…`;
  return trimmed;
}

function isoFromMs(value) {
  if (typeof value !== 'number' || !Number.isFinite(value) || value <= 0) return null;
  try {
    const date = new Date(value);
    if (Number.isNaN(date.getTime())) return null;
    return date.toISOString();
  } catch {
    return null;
  }
}

function isoFromValue(value) {
  if (typeof value === 'number') return isoFromMs(value);
  if (typeof value !== 'string' || !value) return null;
  const parsed = Date.parse(value);
  return Number.isFinite(parsed) ? isoFromMs(parsed) : null;
}

function numberOrNull(value) {
  return typeof value === 'number' && Number.isFinite(value) ? value : null;
}

function normalizeCwd(value) {
  if (typeof value !== 'string' || !value) return null;
  let resolved;
  try {
    resolved = path.resolve(value);
  } catch {
    return null;
  }
  let normalized = resolved.replace(/[\\/]+$/, '');
  if (!normalized) normalized = resolved;
  return process.platform === 'win32' ? normalized.toLowerCase() : normalized;
}

// --- file helpers ----------------------------------------------------------

function homeDir() {
  try {
    return os.homedir();
  } catch {
    return process.env.HOME || process.env.USERPROFILE || '.';
  }
}

function isDir(target) {
  const stat = statOrNull(target);
  return Boolean(stat && stat.isDirectory());
}

function statOrNull(target) {
  // Case-insensitive: `AUTH.JSON` is `auth.json` on a case-insensitive filesystem.
  if (!target || NEVER_READ.has(path.basename(target).toLowerCase())) return null;
  try {
    // A session path is a real file the agent wrote; a link is never followed.
    const stat = fs.lstatSync(target);
    if (stat.isSymbolicLink()) return null;
    return fs.statSync(target);
  } catch {
    return null;
  }
}

function readRange(file, start, end) {
  const stat = statOrNull(file);
  if (!stat || !stat.isFile()) return Buffer.alloc(0);
  const from = Math.max(0, Math.min(start, stat.size));
  const to = Math.max(from, Math.min(end, stat.size));
  const length = to - from;
  if (length <= 0) return Buffer.alloc(0);
  const fd = fs.openSync(file, 'r');
  try {
    const buffer = Buffer.alloc(length);
    const read = fs.readSync(fd, buffer, 0, length, from);
    return buffer.subarray(0, read);
  } finally {
    fs.closeSync(fd);
  }
}

function readHead(file, limit = 8 * 1024) {
  return readRange(file, 0, limit).toString('utf8');
}

function readTail(file, limit = 16 * 1024) {
  const stat = statOrNull(file);
  if (!stat || !stat.isFile()) return { text: '', complete: false, size: 0, mtimeMs: 0 };
  const start = Math.max(0, stat.size - limit);
  return {
    text: readRange(file, start, stat.size).toString('utf8'),
    complete: start === 0,
    size: stat.size,
    mtimeMs: stat.mtimeMs,
  };
}

function readWhole(file, limit = MAX_TEXT) {
  const stat = statOrNull(file);
  if (!stat || !stat.isFile()) return null;
  if (stat.size > limit) return null;
  try {
    return fs.readFileSync(file, 'utf8');
  } catch {
    return null;
  }
}

/** Parses every complete JSON line of a text, skipping damage. */
function jsonLines(text) {
  const parsed = [];
  for (const line of text.split('\n')) {
    if (!line) continue;
    try {
      parsed.push(JSON.parse(line));
    } catch {
      // A window that starts or ends mid-line leaves one damaged line.
    }
  }
  return parsed;
}

/** The last parseable JSON values of a file, oldest first. */
function jsonTailValues(file, limit) {
  const { text, complete, size, mtimeMs } = readTail(file, limit);
  const values = jsonLines(text);
  if (complete) return { values, complete: true, size, mtimeMs };
  return { values, complete: false, size, mtimeMs };
}

/** Reads a JSONL file whole when it is small enough, its tail otherwise. */
function jsonLinesOf(file, tailLimit = 16 * 1024 * 1024) {
  const stat = statOrNull(file);
  if (!stat || !stat.isFile()) return { values: [], complete: false, size: 0, mtimeMs: 0 };
  if (stat.size <= Math.min(tailLimit, MAX_TEXT)) {
    const whole = readWhole(file, Math.min(tailLimit, MAX_TEXT));
    if (whole !== null) return { values: jsonLines(whole), complete: true, size: stat.size, mtimeMs: stat.mtimeMs };
  }
  return jsonTailValues(file, tailLimit);
}

// A session's first line can be a large metadata record (a Codex
// `session_meta` line holds the whole base prompt), so the window is generous.
function firstJsonLine(file, limit = 64 * 1024) {
  for (const value of jsonLines(readHead(file, limit))) return value;
  return null;
}

// A live dsh checkpoints its projection cache every few seconds and every
// agent appends to its log, so a file this old is not a run in progress.
function freshSession(stat, minutes = 10) {
  if (!stat || !Number.isFinite(stat.mtimeMs)) return false;
  return Date.now() - stat.mtimeMs < minutes * 60 * 1000;
}

// --- argument parsing ------------------------------------------------------

function parseArguments(argv) {
  const [command, ...rest] = argv;
  const spec = {
    list: ['agent', 'cwd', 'limit'],
    status: ['agent', 'id'],
    reply: ['agent', 'id', 'turns'],
  };
  if (!command) return { error: 'a subcommand is required: list, status, or reply' };
  const allowed = spec[command];
  if (!allowed) {
    return { error: `unknown subcommand ${JSON.stringify(command)}; use list, status, or reply` };
  }
  const options = {};
  for (let index = 0; index < rest.length; index++) {
    const flag = rest[index];
    if (typeof flag !== 'string' || !flag.startsWith('--')) {
      return { error: `unexpected argument ${JSON.stringify(flag)}; options look like --name value` };
    }
    // `--name value` and `--name=value` name the same option.
    const equals = flag.indexOf('=');
    const name = equals === -1 ? flag.slice(2) : flag.slice(2, equals);
    if (!allowed.includes(name)) return { error: `unknown option --${name} for ${command}` };
    const value = equals === -1 ? rest[index + 1] : flag.slice(equals + 1);
    if (equals === -1) index++;
    if (typeof value !== 'string' || value === '') return { error: `--${name} needs a value` };
    if (value.startsWith('--')) return { error: `--${name} needs a value` };
    if (Object.hasOwn(options, name)) return { error: `--${name} is given twice` };
    options[name] = value;
  }
  if (Object.hasOwn(options, 'agent') && !AGENTS.includes(options.agent)) {
    return { error: `--agent is one of ${AGENTS.join(', ')}` };
  }
  for (const [name, max] of [['limit', MAX_LIMIT], ['turns', MAX_TURNS]]) {
    if (!Object.hasOwn(options, name)) continue;
    if (!/^\d{1,4}$/.test(options[name]) || Number(options[name]) < 1) {
      return { error: `--${name} is a positive whole number of at most ${max}` };
    }
    options[name] = Math.min(Number(options[name]), max);
  }
  if (command !== 'list' && !Object.hasOwn(options, 'agent')) {
    return { error: `${command} needs --agent` };
  }
  if (command !== 'list' && !Object.hasOwn(options, 'id')) {
    return { error: `${command} needs --id` };
  }
  if (Object.hasOwn(options, 'id') && !ID_PATTERN.test(options.id)) {
    return {
      error: '--id is at most 128 letters, digits, dots, hyphens, or underscores, starting with a letter or digit',
    };
  }
  return { command, options };
}

// --- turn assembly ---------------------------------------------------------

/** Joins the text blocks of one message body. */
function blockText(content, types) {
  if (typeof content === 'string') return types.includes('text') ? content : '';
  if (!Array.isArray(content)) return '';
  const parts = [];
  for (const block of content) {
    if (!block || typeof block !== 'object') continue;
    if (!types.includes(block.type)) continue;
    if (typeof block.text === 'string' && block.text.trim()) parts.push(block.text);
  }
  return parts.join('\n');
}

/** Pairs events into turns, keeping every assistant message. */
function pairTurns(events) {
  const turns = [];
  let current = null;
  for (const event of events) {
    if (event.role === 'user') {
      if (current && !current.assistant) {
        current.user = current.user ? `${current.user}\n\n${event.text}` : event.text;
        current.at = current.at || event.at || null;
        continue;
      }
      current = { user: event.text, assistant: '', at: event.at || null };
      turns.push(current);
      continue;
    }
    if (event.role !== 'assistant') continue;
    if (!current) {
      current = { assistant: '', at: event.at || null };
      turns.push(current);
    }
    current.assistant = current.assistant ? `${current.assistant}\n\n${event.text}` : event.text;
    current.at = current.at || event.at || null;
  }
  return turns;
}

/**
 * Keeps the newest `limit` turns inside the per-segment and total budget,
 * dropping older turns first and reporting `truncated: true` when it does.
 */
function trimTurns(turns, limit, windowLimited) {
  const usable = turns.filter(turn => typeof turn.assistant === 'string' && turn.assistant.trim());
  const kept = [];
  let total = 0;
  let truncated = windowLimited === true;
  for (let index = usable.length - 1; index >= 0 && kept.length < limit; index--) {
    const turn = usable[index];
    const assistant = clipText(turn.assistant, MAX_SEGMENT) || '';
    const user = (turn.user && clipText(turn.user, MAX_SEGMENT)) || '';
    if (!assistant) { truncated = true; continue; }
    if (assistant.length < turn.assistant.trim().length) truncated = true;
    if (user.length < (turn.user || '').trim().length) truncated = true;
    const size = assistant.length + user.length;
    if (kept.length > 0 && total + size > MAX_TOTAL) {
      truncated = true;
      break;
    }
    const entry = { assistant };
    if (user) entry.user = user;
    if (turn.at) entry.at = turn.at;
    kept.unshift(entry);
    total += size;
  }
  return { turns: kept, truncated };
}

function countEvents(events, role) {
  return events.filter(event => event.role === role).length;
}

function lastAssistantText(events) {
  for (let index = events.length - 1; index >= 0; index--) {
    if (events[index].role === 'assistant' && events[index].text.trim()) return events[index].text;
  }
  return '';
}

// --- dsh -------------------------------------------------------------------

const DSH_TRANSCRIPT = 'session.v4.jsonl.zstd';

function dshHome() {
  const configured = process.env.DSH_HOME;
  if (typeof configured === 'string' && configured.trim()) return path.resolve(configured);
  return path.join(homeDir(), '.dsh');
}

function dshCacheDir() {
  return path.join(dshHome(), 'storages', 'session_projcache', 'sessions');
}

function dshSessionsRoot() {
  return path.join(dshHome(), 'sessions');
}

function dshCacheFile(id) {
  const directory = dshCacheDir();
  const names = id.startsWith('session-') ? [id, id.slice('session-'.length)] : [id, `session-${id}`];
  for (const name of names) {
    const file = path.join(directory, `${name}.json`);
    const stat = statOrNull(file);
    if (stat && stat.isFile()) return file;
  }
  return null;
}

function dshProjcache(id) {
  const file = dshCacheFile(id);
  if (!file) return null;
  const text = readWhole(file);
  if (text === null) return null;
  try {
    return JSON.parse(text);
  } catch {
    return null;
  }
}

function projcacheRows(cache) {
  const rows = cache && cache.record && cache.record.rows;
  return rows && typeof rows === 'object' ? rows : null;
}

function cell(rows, name) {
  if (!rows || !rows[name]) return undefined;
  return rows[name].val;
}

function dshRowTitle(rows) {
  const title = cell(rows, 'title');
  if (typeof title === 'string' && title.trim()) return clipText(title, 200);
  const outline = cell(rows, 'turnOutline');
  const turns = outline && Array.isArray(outline.turns) ? outline.turns : [];
  const last = turns[turns.length - 1];
  if (last && typeof last.prompt === 'string' && last.prompt.trim()) return clipText(last.prompt, 120);
  return null;
}

// A session that was closed or killed keeps its open-turn marker in the
// projection cache, so an open marker alone is not proof of a live run: only a
// cache a running DSH keeps rewriting is.
function dshRowState(rows, stat) {
  const stats = cell(rows, 'sessionStats');
  const boundary = cell(rows, 'turnBoundary');
  const approval = cell(rows, 'approvalState');
  const open = Boolean(
    (stats && stats.openStep)
    || (boundary && boundary.openTurnStartSeq !== null && boundary.openTurnStartSeq !== undefined)
    || (approval && approval.turnOpen === true),
  );
  if (open) return freshSession(stat) ? 'running' : 'unknown';
  if (stats || boundary) return 'completed';
  return 'unknown';
}

function dshRowUpdated(rows, mtimeMs) {
  const meta = cell(rows, 'sessionListMetadata');
  if (meta && typeof meta.lastPromptAt === 'number') return isoFromMs(meta.lastPromptAt);
  return isoFromMs(mtimeMs);
}

function dshPrefilterCwd(file, cwdFilter) {
  const head = readHead(file, 4096);
  const match = /"cwd"\s*:\s*"((?:[^"\\]|\\.)*)"/.exec(head);
  if (!match) return false;
  let cwd;
  try {
    cwd = JSON.parse(`"${match[1]}"`);
  } catch {
    return false;
  }
  return normalizeCwd(cwd) === cwdFilter;
}

function dshRow(file, mtimeMs, cwdFilter) {
  const text = readWhole(file);
  if (text === null) return null;
  let cache;
  try {
    cache = JSON.parse(text);
  } catch {
    return null;
  }
  const rows = projcacheRows(cache);
  const identity = cache && cache.record && cache.record.identity;
  const cwd = identity && typeof identity.cwd === 'string' ? identity.cwd : null;
  if (cwdFilter && (!cwd || normalizeCwd(cwd) !== cwdFilter)) return null;
  const id = path.basename(file, '.json');
  // A listed id is one a later `status`/`reply` accepts.
  if (!ID_PATTERN.test(id)) return null;
  return {
    id,
    title: rows ? dshRowTitle(rows) : null,
    cwd: clipText(cwd, MAX_CWD),
    state: rows ? dshRowState(rows, { mtimeMs }) : 'unknown',
    updated_at: rows ? dshRowUpdated(rows, mtimeMs) : isoFromMs(mtimeMs),
  };
}

function dshList(limit, cwdFilter) {
  const directory = dshCacheDir();
  if (!isDir(directory)) return { unavailable: `no dsh session cache at ${directory}` };
  const entries = [];
  for (const name of fs.readdirSync(directory)) {
    if (!name.endsWith('.json')) continue;
    const file = path.join(directory, name);
    const stat = statOrNull(file);
    if (!stat || !stat.isFile()) continue;
    entries.push({ file, mtimeMs: stat.mtimeMs });
  }
  entries.sort((left, right) => right.mtimeMs - left.mtimeMs);
  const rows = [];
  const scanned = cwdFilter ? entries.length : Math.min(entries.length, Math.max(limit * 40, 200));
  for (let index = 0; index < scanned && rows.length < limit; index++) {
    const entry = entries[index];
    if (cwdFilter && !dshPrefilterCwd(entry.file, cwdFilter)) continue;
    try {
      const row = dshRow(entry.file, entry.mtimeMs, cwdFilter);
      if (row) rows.push(row);
    } catch {
      // One damaged cache file never hides the others.
    }
  }
  return rows;
}

function dshTranscriptFile(id) {
  const root = dshSessionsRoot();
  if (!isDir(root)) return null;
  const names = id.startsWith('session-') ? [id, id.slice('session-'.length)] : [id, `session-${id}`];
  for (const project of fs.readdirSync(root)) {
    const projectDir = path.join(root, project);
    if (!isDir(projectDir)) continue;
    for (const name of names) {
      const candidate = path.join(projectDir, name, DSH_TRANSCRIPT);
      const stat = statOrNull(candidate);
      if (stat && stat.isFile()) return candidate;
    }
  }
  return null;
}

/**
 * Decompresses a dsh session log, a concatenation of zstd frames.
 *
 * A small log is decompressed in one call. A large log is read from its tail
 * only: the frames in the last `tailBytes` are decompressed one by one, newest
 * first, which needs no frame index and never loads the whole file. `reply`
 * widens the window until it holds the requested turns.
 */
function decodeDshLog(file, tailBytes = 8 * 1024 * 1024, textBudget = 1024 * 1024) {
  if (typeof zlib.zstdDecompressSync !== 'function') {
    return { error: 'this Node.js has no zstd decoder; Node 24 or newer is needed to read a dsh session log' };
  }
  const stat = statOrNull(file);
  if (!stat || !stat.isFile()) return { error: 'the dsh session log is missing' };
  if (stat.size <= 8 * 1024 * 1024) {
    try {
      const text = zlib
        .zstdDecompressSync(readRange(file, 0, stat.size), { maxOutputLength: MAX_DECOMPRESSED })
        .toString('utf8');
      return { text, complete: true, mtimeMs: stat.mtimeMs };
    } catch {
      // Fall through to the frame walk below.
    }
  }
  const start = Math.max(0, stat.size - tailBytes);
  const buffer = readRange(file, start, stat.size);
  const offsets = [];
  for (let at = buffer.indexOf(ZSTD_MAGIC, 0); at !== -1; at = buffer.indexOf(ZSTD_MAGIC, at + 4)) {
    offsets.push(at);
  }
  if (!offsets.length) return { error: 'the dsh session log holds no zstd frame' };
  const pieces = [];
  let total = 0;
  let oldestRead = offsets.length;
  for (let index = offsets.length - 1; index >= 0 && total < textBudget; index--) {
    oldestRead = index;
    const from = offsets[index];
    const to = index + 1 < offsets.length ? offsets[index + 1] : buffer.length;
    try {
      const piece = zlib.zstdDecompressSync(buffer.subarray(from, to), {
        maxOutputLength: MAX_FRAME_OUTPUT,
      });
      pieces.unshift(piece.toString('utf8'));
      total += piece.length;
    } catch {
      // A truncated frame at a window edge is expected and simply skipped.
    }
  }
  if (!pieces.length) return { error: 'the dsh session log could not be decompressed' };
  // Frames older than the window leave the log incomplete: only a whole-file
  // read in one call is whole.
  return {
    text: pieces.join(''),
    complete: start === 0 && oldestRead === 0,
    mtimeMs: stat.mtimeMs,
  };
}

function dshSessionLine(text) {
  for (const value of jsonLines(text)) {
    if (value && value.type === 'session') return value;
    break;
  }
  return null;
}

function dshTurnEvents(text) {
  const events = [];
  let turn = 0;
  for (const event of jsonLines(text)) {
    if (!event || typeof event !== 'object') continue;
    if (event.type === 'turn/start' && event.data && typeof event.data.turn === 'number') {
      turn = event.data.turn;
      continue;
    }
    if (event.type === 'user/message') {
      const data = event.data || {};
      const kind = data.source && data.source.kind;
      if (kind !== 'user' && kind !== 'agent-message') continue;
      const value = blockText(data.content, ['text']);
      if (value.trim()) events.push({ role: 'user', text: value, at: isoFromMs(event.time), turn });
      continue;
    }
    if (event.type === 'assistant/message') {
      const data = event.data || {};
      const message = data.message || {};
      const value = blockText(message.content, ['text']);
      if (!value.trim()) continue;
      events.push({
        role: 'assistant',
        text: value,
        at: isoFromMs(event.time),
        turn: typeof data.turn === 'number' ? data.turn : turn,
      });
    }
  }
  return events;
}

function dshStateFromLog(text) {
  let state = null;
  for (const event of jsonLines(text)) {
    if (!event || typeof event !== 'object') continue;
    if (event.type === 'turn/end') {
      const kind = event.data && event.data.reason && event.data.reason.kind;
      // A user stop and a crash both leave a session resumable, so they count
      // as a finished run with nothing to wait for rather than a failure.
      state = kind === 'completed' || kind === 'aborted' || kind === 'interrupted'
        ? 'completed'
        : kind ? 'failed' : 'unknown';
      continue;
    }
    if (event.type === 'turn/start') state = 'running';
    if (event.type === 'session/end-seed') state = 'completed';
  }
  return state;
}

function dshSummary(id, options = {}) {
  const cache = dshProjcache(id);
  const rows = projcacheRows(cache);
  const cacheName = dshCacheFile(id);
  const cacheStat = cacheName ? statOrNull(cacheName) : null;
  // `status` skips the log when its projection cache already holds the answer.
  const file = options.transcript === false ? null : dshTranscriptFile(id);
  let decoded = null;
  let decodeError = null;
  if (file) {
    const result = decodeDshLog(file);
    if (result.error) decodeError = result.error;
    else decoded = result;
  }
  const text = decoded ? decoded.text : '';
  const session = text ? dshSessionLine(text) : null;
  const events = text ? dshTurnEvents(text) : [];
  const identity = cache && cache.record && cache.record.identity;
  const cwd = (identity && typeof identity.cwd === 'string' ? identity.cwd : null)
    || (session && typeof session.cwd === 'string' ? session.cwd : null);
  const title = (rows && dshRowTitle(rows))
    || (session && typeof session.title === 'string' ? clipText(session.title, 200) : null)
    || (events.length ? clipText(events.find(event => event.role === 'user')?.text || '', 120) || null : null);
  return { cache, rows, file, decoded, decodeError, session, events, cwd, title, cacheStat };
}

function dshStatus(id) {
  // A running dsh keeps rewriting its projection cache, so a complete cache is live.
  const cached = dshSummary(id, { transcript: false });
  const summary = cached.rows
    && (cell(cached.rows, 'sessionStats') || cell(cached.rows, 'turnBoundary'))
    ? cached
    : dshSummary(id);
  if (!summary.cache && !summary.decoded) {
    if (summary.decodeError) return refuse('unsupported_format', summary.decodeError);
    return refuse('not_found', `no dsh session ${id} under ${dshSessionsRoot()} or ${dshCacheDir()}`);
  }
  const rows = summary.rows;
  const events = summary.events;
  const cacheState = rows ? dshRowState(rows, summary.cacheStat) : 'unknown';
  const logState = summary.decoded ? dshStateFromLog(summary.decoded.text) : null;
  const live = freshSession(summary.cacheStat) || freshSession(summary.decoded);
  let state;
  if (cacheState === 'running' || logState === 'running') state = live ? 'running' : 'unknown';
  else state = logState || cacheState;
  const stats = cell(rows || {}, 'sessionStats');
  const boundary = cell(rows || {}, 'turnBoundary');
  let turns = numberOrNull(stats && stats.turns) ?? numberOrNull(boundary && boundary.lastTurn);
  if (turns === null) turns = events.length ? countEvents(events, 'user') : 0;
  const lastReply = clipText(lastAssistantText(events), MAX_LAST_REPLY);
  const fallbackMs = summary.cacheStat ? summary.cacheStat.mtimeMs : summary.decoded ? summary.decoded.mtimeMs : null;
  return ok({
    agent: 'dsh',
    id,
    state,
    title: summary.title,
    cwd: clipText(summary.cwd, MAX_CWD),
    // A log-only session falls back to the log's mtime rather than `null`.
    updated_at: rows ? dshRowUpdated(rows, fallbackMs) : isoFromMs(fallbackMs),
    turns,
    last_reply: lastReply || null,
  });
}

function dshReply(id, limit) {
  const summary = dshSummary(id);
  if (!summary.file) {
    return refuse('not_found', `no dsh session log for ${id} under ${dshSessionsRoot()}`);
  }
  // Tool payload can push the newest assistant text megabytes from the end, so
  // widen the decompressed window until it holds the requested turns.
  let decoded = summary.decoded;
  let decodeError = summary.decodeError;
  let events = summary.events;
  // `pairTurns` answers turns, not role events, so a turn counts when it
  // carries an assistant paragraph.
  const usableTurns = () => pairTurns(events).filter(turn => turn.assistant.trim()).length;
  let usable = usableTurns();
  for (const budget of [summary.decoded ? 0 : 1024 * 1024, 4 * 1024 * 1024, 16 * 1024 * 1024]) {
    if (decoded && (usable >= limit || decoded.complete)) break;
    if (!budget) continue;
    const result = decodeDshLog(summary.file, 8 * 1024 * 1024, budget);
    if (result.error) {
      decodeError = result.error;
      continue;
    }
    decoded = result;
    events = dshTurnEvents(result.text);
    usable = usableTurns();
  }
  if (!decoded) {
    return refuse('unsupported_format', decodeError || 'the dsh session log could not be decompressed');
  }
  const trimmed = trimTurns(pairTurns(events), limit, !decoded.complete);
  return ok({
    agent: 'dsh',
    id,
    title: summary.title,
    cwd: clipText(summary.cwd, MAX_CWD),
    turns: trimmed.turns,
    truncated: trimmed.truncated,
  });
}

// --- pi --------------------------------------------------------------------

function piRoot() {
  return path.join(homeDir(), '.pi', 'agent', 'sessions');
}

function piFiles() {
  const root = piRoot();
  if (!isDir(root)) return null;
  const files = [];
  for (const project of fs.readdirSync(root)) {
    const directory = path.join(root, project);
    if (!isDir(directory)) continue;
    for (const name of fs.readdirSync(directory)) {
      if (!name.endsWith('.jsonl')) continue;
      const file = path.join(directory, name);
      // A symbolic link could point anywhere and would read as an empty session.
      const stat = statOrNull(file);
      if (!stat || !stat.isFile()) continue;
      files.push({ file, mtimeMs: stat.mtimeMs });
    }
  }
  return files;
}

function piSessionMeta(file) {
  const first = firstJsonLine(file, 8 * 1024);
  if (first && first.type === 'session') {
    return {
      id: typeof first.id === 'string' ? first.id : path.basename(file, '.jsonl').split('_').pop(),
      cwd: typeof first.cwd === 'string' ? clipText(first.cwd, MAX_CWD) : null,
      created: isoFromValue(first.timestamp),
    };
  }
  const suffix = path.basename(file, '.jsonl');
  const id = suffix.includes('_') ? suffix.split('_').pop() : suffix;
  return { id, cwd: null, created: null };
}

function piMessages(file, limit) {
  const { values, complete, size, mtimeMs } = jsonLinesOf(file, limit);
  const messages = [];
  for (const value of values) {
    if (value && value.type === 'message' && value.message && typeof value.message.role === 'string') {
      messages.push(value);
    }
  }
  return { messages, complete, size, mtimeMs, values };
}

function piTitle(messages) {
  for (let index = messages.length - 1; index >= 0; index--) {
    const message = messages[index].message;
    if (message.role !== 'user') continue;
    const text = blockText(message.content, ['text']);
    if (text.trim()) return clipText(text, 120);
  }
  return null;
}

function piState(messages, stat) {
  for (let index = messages.length - 1; index >= 0; index--) {
    const message = messages[index].message;
    if (message.role === 'assistant') {
      const stop = message.stopReason;
      if (stop === 'stop' || stop === 'endTurn' || stop === 'length') return 'completed';
      if (stop === 'error' || stop === 'aborted') return 'failed';
      return freshSession(stat) ? 'running' : 'unknown';
    }
    if (message.role === 'user') return freshSession(stat) ? 'running' : 'unknown';
  }
  return 'unknown';
}

function piTurnEvents(messages) {
  const events = [];
  for (const entry of messages) {
    const message = entry.message;
    const at = isoFromValue(message.timestamp) || isoFromValue(entry.timestamp);
    if (message.role === 'user') {
      const text = blockText(message.content, ['text']);
      if (text.trim()) events.push({ role: 'user', text, at });
      continue;
    }
    if (message.role === 'assistant') {
      const text = blockText(message.content, ['text']);
      if (text.trim()) events.push({ role: 'assistant', text, at });
    }
  }
  return events;
}

function piList(limit, cwdFilter) {
  const files = piFiles();
  if (!files) return { unavailable: `no pi sessions at ${piRoot()}` };
  const entries = files.slice().sort((left, right) => right.mtimeMs - left.mtimeMs);
  const rows = [];
  for (const entry of entries) {
    if (rows.length >= Math.max(limit * 4, 40)) break;
    const meta = piSessionMeta(entry.file);
    const cwd = meta.cwd;
    if (cwdFilter && (!cwd || normalizeCwd(cwd) !== cwdFilter)) continue;
    if (!ID_PATTERN.test(meta.id || '')) continue;
    const { messages, mtimeMs } = piMessages(entry.file, 16 * 1024);
    rows.push({
      id: meta.id,
      title: piTitle(messages),
      cwd,
      state: piState(messages, { mtimeMs }),
      updated_at: isoFromMs(mtimeMs),
    });
  }
  return rows;
}

function piStatus(id) {
  const files = piFiles() || [];
  let target = null;
  for (const entry of files) {
    if (piSessionMeta(entry.file).id === id) {
      target = entry.file;
      break;
    }
  }
  if (!target) return refuse('not_found', `no pi session ${id} under ${piRoot()}`);
  const meta = piSessionMeta(target);
  const { messages, mtimeMs } = piMessages(target, 16 * 1024);
  const events = piTurnEvents(messages);
  return ok({
    agent: 'pi',
    id,
    state: piState(messages, { mtimeMs }),
    title: piTitle(messages),
    cwd: clipText(meta.cwd, MAX_CWD),
    updated_at: isoFromMs(mtimeMs) || meta.created,
    turns: countEvents(events, 'user'),
    last_reply: clipText(lastAssistantText(events), MAX_LAST_REPLY) || null,
  });
}

function piReply(id, limit) {
  const files = piFiles() || [];
  let target = null;
  for (const entry of files) {
    if (piSessionMeta(entry.file).id === id) {
      target = entry.file;
      break;
    }
  }
  if (!target) return refuse('not_found', `no pi session ${id} under ${piRoot()}`);
  const meta = piSessionMeta(target);
  const { messages, complete } = piMessages(target, 16 * 1024 * 1024);
  const trimmed = trimTurns(pairTurns(piTurnEvents(messages)), limit, !complete);
  return ok({
    agent: 'pi',
    id,
    title: piTitle(messages),
    cwd: clipText(meta.cwd, MAX_CWD),
    turns: trimmed.turns,
    truncated: trimmed.truncated,
  });
}

// --- agy (Antigravity CLI) -------------------------------------------------

function agyRoot() {
  return path.join(homeDir(), '.gemini', 'antigravity-cli');
}

function agyHistoryFile() {
  return path.join(agyRoot(), 'history.jsonl');
}

function agyTranscriptFile(id) {
  return path.join(agyRoot(), 'brain', id, '.system_generated', 'logs', 'transcript.jsonl');
}

function agyGroups() {
  const file = agyHistoryFile();
  const stat = statOrNull(file);
  if (!stat || !stat.isFile()) return null;
  const text = readWhole(file) ?? readTail(file, 4 * 1024 * 1024).text;
  const groups = new Map();
  let current = null;
  for (const entry of jsonLines(text)) {
    if (!entry || typeof entry !== 'object') continue;
    if (typeof entry.conversationId === 'string' && entry.conversationId) current = entry.conversationId;
    if (!current || !ID_PATTERN.test(current)) continue;
    let group = groups.get(current);
    if (!group) {
      group = { id: current, title: null, cwd: null, updatedMs: 0 };
      groups.set(current, group);
    }
    if (entry.type !== 'slash_command' && typeof entry.display === 'string' && entry.display.trim() && !group.title) {
      group.title = clipText(entry.display, 120);
    }
    if (typeof entry.workspace === 'string' && entry.workspace) group.cwd = entry.workspace;
    if (typeof entry.timestamp === 'number') group.updatedMs = Math.max(group.updatedMs, entry.timestamp);
  }
  return [...groups.values()];
}

function agyStateFromStatus(status) {
  if (status === 'RUNNING') return 'running';
  if (status === 'ERROR' || status === 'CANCELED' || status === 'CANCELLED') return 'failed';
  if (status === 'DONE') return 'completed';
  return 'unknown';
}

/** A stale `RUNNING` transcript belongs to a crashed run. */
function agyStateFromValues(values, stat) {
  for (let index = values.length - 1; index >= 0; index--) {
    const value = values[index];
    const state = agyStateFromStatus(value && value.status);
    if (state === 'unknown') continue;
    return state === 'running' && !freshSession(stat) ? 'unknown' : state;
  }
  return 'unknown';
}

function agyTailState(id) {
  const file = agyTranscriptFile(id);
  return agyStateFromValues(jsonTailValues(file, 64 * 1024).values, statOrNull(file));
}

function agyTranscript(id) {
  const file = agyTranscriptFile(id);
  const stat = statOrNull(file);
  if (!stat || !stat.isFile()) return { values: [], complete: false, mtimeMs: 0, malformed: false };
  const parsed = jsonLinesOf(file, 16 * 1024 * 1024);
  // An existing transcript with no JSON line is damaged, not missing.
  return { ...parsed, malformed: parsed.values.length === 0 && stat.size > 0 };
}

function agyUserText(content) {
  const text = typeof content === 'string' ? content : '';
  if (!text.trim()) return '';
  const match = /<USER_REQUEST>([\s\S]*?)<\/USER_REQUEST>/.exec(text);
  return (match ? match[1] : text).trim();
}

function agyTurnEvents(values) {
  const events = [];
  for (const value of values) {
    if (!value || typeof value !== 'object') continue;
    if (value.type === 'USER_INPUT') {
      const text = agyUserText(value.content);
      if (text) events.push({ role: 'user', text, at: isoFromValue(value.created_at) });
      continue;
    }
    if (value.type === 'PLANNER_RESPONSE' && value.status !== 'RUNNING') {
      const text = typeof value.content === 'string' ? value.content.trim() : '';
      if (text) events.push({ role: 'assistant', text, at: isoFromValue(value.created_at) });
    }
  }
  return events;
}

function agyTitle(id) {
  const groups = agyGroups() || [];
  const group = groups.find(candidate => candidate.id === id);
  return group && group.title ? group.title : null;
}

function agyList(limit, cwdFilter) {
  const groups = agyGroups();
  if (!groups) return { unavailable: `no agy history at ${agyHistoryFile()}` };
  groups.sort((left, right) => right.updatedMs - left.updatedMs);
  const rows = [];
  for (const group of groups) {
    if (rows.length >= Math.max(limit * 4, 40)) break;
    if (cwdFilter && (!group.cwd || normalizeCwd(group.cwd) !== cwdFilter)) continue;
    rows.push({
      id: group.id,
      title: group.title,
      cwd: clipText(group.cwd, MAX_CWD),
      state: agyTailState(group.id),
      updated_at: isoFromMs(group.updatedMs),
    });
  }
  return rows;
}

function agyStatus(id) {
  const transcript = agyTranscript(id);
  if (transcript.malformed) return refuse('unsupported_format', `the agy transcript for ${id} is not a JSON-lines log`);
  if (!transcript.values.length) return refuse('not_found', `no agy transcript for ${id} in ${agyRoot()}/brain`);
  const events = agyTurnEvents(transcript.values);
  const state = agyStateFromValues(transcript.values, { mtimeMs: transcript.mtimeMs });
  const group = (agyGroups() || []).find(candidate => candidate.id === id);
  return ok({
    agent: 'agy',
    id,
    state,
    title: (group && group.title) || (events.length ? clipText(events.find(event => event.role === 'user')?.text || '', 120) : null),
    cwd: clipText(group ? group.cwd : null, MAX_CWD),
    updated_at: isoFromMs(transcript.mtimeMs),
    turns: countEvents(events, 'user'),
    last_reply: clipText(lastAssistantText(events), MAX_LAST_REPLY) || null,
  });
}

function agyReply(id, limit) {
  const transcript = agyTranscript(id);
  if (transcript.malformed) return refuse('unsupported_format', `the agy transcript for ${id} is not a JSON-lines log`);
  if (!transcript.values.length) return refuse('not_found', `no agy transcript for ${id} in ${agyRoot()}/brain`);
  const group = (agyGroups() || []).find(candidate => candidate.id === id);
  const trimmed = trimTurns(pairTurns(agyTurnEvents(transcript.values)), limit, !transcript.complete);
  return ok({
    agent: 'agy',
    id,
    title: group ? group.title : null,
    cwd: clipText(group ? group.cwd : null, MAX_CWD),
    turns: trimmed.turns,
    truncated: trimmed.truncated,
  });
}

// --- codex -----------------------------------------------------------------

function codexHome() {
  const configured = process.env.CODEX_HOME;
  if (typeof configured === 'string' && configured.trim()) return path.resolve(configured);
  return path.join(homeDir(), '.codex');
}

let codexCache = null;

function codexRollouts() {
  if (codexCache) return codexCache;
  const root = path.join(codexHome(), 'sessions');
  if (!isDir(root)) {
    codexCache = { unavailable: `no codex sessions at ${root}`, files: [] };
    return codexCache;
  }
  const files = [];
  const walk = directory => {
    let entries;
    try {
      entries = fs.readdirSync(directory, { withFileTypes: true });
    } catch {
      return;
    }
    for (const entry of entries) {
      const target = path.join(directory, entry.name);
      if (entry.isDirectory()) {
        walk(target);
        continue;
      }
      if (!entry.name.startsWith('rollout-') || !entry.name.endsWith('.jsonl')) continue;
      const match = /-([0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12})\.jsonl$/.exec(entry.name);
      if (!match) continue;
      const stat = statOrNull(target);
      if (!stat || !stat.isFile()) continue;
      files.push({ file: target, id: match[1], mtimeMs: stat.mtimeMs });
    }
  };
  walk(root);
  files.sort((left, right) => right.mtimeMs - left.mtimeMs);
  codexCache = { files };
  return codexCache;
}

function codexIndex() {
  const text = readWhole(path.join(codexHome(), 'session_index.jsonl'));
  const index = new Map();
  if (text === null) return index;
  for (const entry of jsonLines(text)) {
    if (!entry || typeof entry.id !== 'string') continue;
    index.set(entry.id, {
      title: typeof entry.thread_name === 'string' ? clipText(entry.thread_name, 200) : null,
      updated: isoFromValue(entry.updated_at),
    });
  }
  return index;
}

function codexMeta(file) {
  // A `session_meta` line carries the whole base prompt and runs to about
  // 22 KiB, so the head window has to clear that before the line ends.
  const first = firstJsonLine(file, 256 * 1024);
  const payload = first && first.payload ? first.payload : {};
  return {
    id: typeof payload.id === 'string' ? payload.id : (typeof payload.session_id === 'string' ? payload.session_id : null),
    cwd: typeof payload.cwd === 'string' ? clipText(payload.cwd, MAX_CWD) : null,
  };
}

const CODEX_INJECTED = ['# AGENTS.md instructions', '<environment_context>', '<user_instructions>', '# Instructions'];

function codexUserText(content) {
  const text = blockText(content, ['input_text', 'text']);
  const trimmed = text.trim();
  if (!trimmed) return '';
  for (const marker of CODEX_INJECTED) {
    if (trimmed.startsWith(marker)) return '';
  }
  return trimmed;
}

function codexTurnEvents(values) {
  const events = [];
  let sawResponseMessage = false;
  for (const value of values) {
    if (!value || typeof value !== 'object') continue;
    if (value.type === 'response_item' && value.payload && value.payload.type === 'message') {
      const payload = value.payload;
      const at = isoFromValue(value.timestamp);
      if (payload.role === 'user') {
        const text = codexUserText(payload.content);
        if (text) events.push({ role: 'user', text, at });
        sawResponseMessage = true;
      } else if (payload.role === 'assistant') {
        const text = blockText(payload.content, ['output_text', 'text']);
        if (text.trim()) events.push({ role: 'assistant', text, at });
        sawResponseMessage = true;
      }
    }
  }
  if (sawResponseMessage) return events;
  // Newer rollouts also carry the text as event messages; use them when the
  // response items hold no natural language.
  for (const value of values) {
    if (!value || typeof value !== 'object' || value.type !== 'event_msg' || !value.payload) continue;
    const payload = value.payload;
    const at = isoFromValue(value.timestamp);
    if (payload.type === 'user_message' && typeof payload.message === 'string' && payload.message.trim()) {
      if (!codexUserText([{ type: 'text', text: payload.message }])) continue;
      events.push({ role: 'user', text: payload.message, at });
    }
    if (payload.type === 'agent_message' && typeof payload.message === 'string' && payload.message.trim()) {
      events.push({ role: 'assistant', text: payload.message, at });
    }
    if (payload.type === 'task_complete' && typeof payload.last_agent_message === 'string' && payload.last_agent_message.trim()) {
      events.push({ role: 'assistant', text: payload.last_agent_message, at });
    }
  }
  return events;
}

function codexState(values, stat) {
  for (let index = values.length - 1; index >= 0; index--) {
    const value = values[index];
    if (!value || value.type !== 'event_msg' || !value.payload) continue;
    const type = value.payload.type;
    if (type === 'task_complete') return 'completed';
    if (type === 'task_failed' || type === 'error') return 'failed';
    if (type === 'task_started') return freshSession(stat) ? 'running' : 'unknown';
  }
  return freshSession(stat) ? 'running' : 'unknown';
}

function codexTitle(values, indexEntry) {
  if (indexEntry && indexEntry.title) return indexEntry.title;
  for (let index = values.length - 1; index >= 0; index--) {
    const value = values[index];
    if (!value || value.type !== 'response_item' || !value.payload || value.payload.type !== 'message') continue;
    if (value.payload.role !== 'user') continue;
    const text = codexUserText(value.payload.content);
    if (text) return clipText(text, 120);
  }
  return null;
}

function codexList(limit, cwdFilter) {
  const cache = codexRollouts();
  if (cache.unavailable) return { unavailable: cache.unavailable };
  const index = codexIndex();
  const rows = [];
  for (const entry of cache.files) {
    if (rows.length >= Math.max(limit * 4, 80)) break;
    const meta = codexMeta(entry.file);
    if (cwdFilter && (!meta.cwd || normalizeCwd(meta.cwd) !== cwdFilter)) continue;
    const id = entry.id;
    if (!ID_PATTERN.test(id)) continue;
    const { values, mtimeMs } = jsonTailValues(entry.file, 16 * 1024);
    const indexEntry = index.get(id) || index.get(meta.id || '') || null;
    rows.push({
      id,
      title: codexTitle(values, indexEntry),
      cwd: clipText(meta.cwd, MAX_CWD),
      state: codexState(values, { mtimeMs }),
      updated_at: (indexEntry && indexEntry.updated) || isoFromMs(mtimeMs),
    });
  }
  return rows;
}

function codexFileFor(id) {
  const cache = codexRollouts();
  if (cache.unavailable) return { unavailable: cache.unavailable };
  const found = cache.files.find(entry => entry.id === id);
  if (!found) return { missing: `no codex rollout for ${id} under ${path.join(codexHome(), 'sessions')}` };
  return found;
}

function codexStatus(id) {
  const found = codexFileFor(id);
  if (found.unavailable) return refuse('agent_unavailable', found.unavailable);
  if (found.missing) return refuse('not_found', found.missing);
  const meta = codexMeta(found.file);
  const { values, mtimeMs } = jsonLinesOf(found.file, 32 * 1024 * 1024);
  const events = codexTurnEvents(values);
  const indexEntry = codexIndex().get(id) || null;
  return ok({
    agent: 'codex',
    id,
    state: codexState(values, { mtimeMs }),
    title: codexTitle(values, indexEntry),
    cwd: clipText(meta.cwd, MAX_CWD),
    updated_at: (indexEntry && indexEntry.updated) || isoFromMs(mtimeMs),
    turns: countEvents(events, 'user'),
    last_reply: clipText(lastAssistantText(events), MAX_LAST_REPLY) || null,
  });
}

function codexReply(id, limit) {
  const found = codexFileFor(id);
  if (found.unavailable) return refuse('agent_unavailable', found.unavailable);
  if (found.missing) return refuse('not_found', found.missing);
  const meta = codexMeta(found.file);
  const { values, complete } = jsonLinesOf(found.file, 32 * 1024 * 1024);
  const indexEntry = codexIndex().get(id) || null;
  const trimmed = trimTurns(pairTurns(codexTurnEvents(values)), limit, !complete);
  return ok({
    agent: 'codex',
    id,
    title: codexTitle(values, indexEntry),
    cwd: clipText(meta.cwd, MAX_CWD),
    turns: trimmed.turns,
    truncated: trimmed.truncated,
  });
}

// --- claude ----------------------------------------------------------------

function claudeRoot() {
  return path.join(homeDir(), '.claude', 'projects');
}

function claudeFiles() {
  const root = claudeRoot();
  if (!isDir(root)) return null;
  const files = [];
  for (const project of fs.readdirSync(root)) {
    const directory = path.join(root, project);
    if (!isDir(directory)) continue;
    for (const name of fs.readdirSync(directory)) {
      if (!name.endsWith('.jsonl')) continue;
      const file = path.join(directory, name);
      const stat = statOrNull(file);
      if (!stat || !stat.isFile()) continue;
      files.push({ file, id: path.basename(name, '.jsonl'), mtimeMs: stat.mtimeMs });
    }
  }
  files.sort((left, right) => right.mtimeMs - left.mtimeMs);
  return files;
}

function claudeMeta(file) {
  for (const value of jsonLines(readHead(file, 16 * 1024))) {
    if (!value || typeof value !== 'object') continue;
    if (typeof value.cwd === 'string' || typeof value.sessionId === 'string') {
      return {
        cwd: typeof value.cwd === 'string' ? clipText(value.cwd, MAX_CWD) : null,
        id: typeof value.sessionId === 'string' ? value.sessionId : null,
      };
    }
  }
  return { cwd: null, id: null };
}

const CLAUDE_SKIP = ['<command-name>', '<local-command-stdout>', '<command-message>', '<command-args>'];

function claudeUserText(content) {
  const text = blockText(content, ['text']);
  const trimmed = text.trim();
  if (!trimmed) return '';
  for (const marker of CLAUDE_SKIP) {
    if (trimmed.startsWith(marker)) return '';
  }
  return trimmed;
}

function claudeTurnEvents(values) {
  const events = [];
  for (const value of values) {
    if (!value || typeof value !== 'object') continue;
    if (value.type !== 'user' && value.type !== 'assistant') continue;
    if (value.isMeta === true) continue;
    const message = value.message && typeof value.message === 'object' ? value.message : {};
    const content = Array.isArray(value.message?.content) ? value.message.content : value.message?.content;
    const at = isoFromValue(value.timestamp);
    if (value.type === 'user') {
      const text = claudeUserText(content);
      if (text) events.push({ role: 'user', text, at });
    } else {
      const text = blockText(content, ['text']);
      if (text.trim()) events.push({ role: 'assistant', text, at });
    }
  }
  return events;
}

/** Whether an assistant message only calls a tool, so its turn is still open. */
function claudeToolOnlyTurn(content) {
  if (!Array.isArray(content) || !content.length) return false;
  let sawTool = false;
  for (const block of content) {
    if (!block || typeof block !== 'object') continue;
    if (block.type === 'tool_use' || block.type === 'server_tool_use') {
      sawTool = true;
      continue;
    }
    // Thinking and empty text blocks carry no answer.
    if (typeof block.text === 'string' && !block.text.trim()) continue;
    return false;
  }
  return sawTool;
}

function claudeState(values, stat) {
  for (let index = values.length - 1; index >= 0; index--) {
    const value = values[index];
    if (!value || typeof value !== 'object') continue;
    if (value.type === 'assistant') {
      if (claudeToolOnlyTurn(value.message?.content)) return freshSession(stat) ? 'running' : 'unknown';
      return 'completed';
    }
    if (value.type === 'user') return freshSession(stat) ? 'running' : 'unknown';
    if (value.type === 'result') return value.is_error === true ? 'failed' : 'completed';
  }
  return 'unknown';
}

function claudeTitle(values) {
  for (let index = values.length - 1; index >= 0; index--) {
    const value = values[index];
    if (!value || value.type !== 'user') continue;
    const text = claudeUserText(value.message?.content);
    if (text) return clipText(text, 120);
  }
  return null;
}

function claudeList(limit, cwdFilter) {
  const files = claudeFiles();
  if (!files) return { unavailable: `no Claude Code sessions at ${claudeRoot()}` };
  const rows = [];
  for (const entry of files) {
    if (rows.length >= Math.max(limit * 4, 40)) break;
    const meta = claudeMeta(entry.file);
    const cwd = meta.cwd;
    if (cwdFilter && (!cwd || normalizeCwd(cwd) !== cwdFilter)) continue;
    if (!ID_PATTERN.test(entry.id)) continue;
    const { values, mtimeMs } = jsonTailValues(entry.file, 16 * 1024);
    rows.push({
      id: entry.id,
      title: claudeTitle(values),
      cwd,
      state: claudeState(values, { mtimeMs }),
      updated_at: isoFromMs(mtimeMs),
    });
  }
  return rows;
}

function claudeFileFor(id) {
  const files = claudeFiles();
  if (!files) return { unavailable: `no Claude Code sessions at ${claudeRoot()}` };
  const found = files.find(entry => entry.id === id);
  if (!found) return { missing: `no Claude Code session ${id} under ${claudeRoot()}` };
  return found;
}

function claudeStatus(id) {
  const found = claudeFileFor(id);
  if (found.unavailable) return refuse('agent_unavailable', found.unavailable);
  if (found.missing) return refuse('not_found', found.missing);
  const meta = claudeMeta(found.file);
  const { values, mtimeMs } = jsonLinesOf(found.file, 32 * 1024 * 1024);
  const events = claudeTurnEvents(values);
  return ok({
    agent: 'claude',
    id,
    state: claudeState(values, { mtimeMs }),
    title: claudeTitle(values),
    cwd: clipText(meta.cwd, MAX_CWD),
    updated_at: isoFromMs(mtimeMs),
    turns: countEvents(events, 'user'),
    last_reply: clipText(lastAssistantText(events), MAX_LAST_REPLY) || null,
  });
}

function claudeReply(id, limit) {
  const found = claudeFileFor(id);
  if (found.unavailable) return refuse('agent_unavailable', found.unavailable);
  if (found.missing) return refuse('not_found', found.missing);
  const meta = claudeMeta(found.file);
  const { values, complete } = jsonLinesOf(found.file, 32 * 1024 * 1024);
  const trimmed = trimTurns(pairTurns(claudeTurnEvents(values)), limit, !complete);
  return ok({
    agent: 'claude',
    id,
    title: claudeTitle(values),
    cwd: clipText(meta.cwd, MAX_CWD),
    turns: trimmed.turns,
    truncated: trimmed.truncated,
  });
}

// --- opencode --------------------------------------------------------------

// A Windows `.cmd` shim cannot start without a shell (Node answers EINVAL since
// the CVE-2024-27980 fix) and the suffix-free npm shim beside it is a POSIX
// script, so Windows tries `opencode.exe`, the `.cmd` through `cmd.exe`, then
// the bare script. Only the command shapes below reach a shell, and their
// session id reuses ID_PATTERN.
const OPENCODE_ARGS = new RegExp(`^session (?:list --standalone --format json|export --standalone --sanitize ${ID_PATTERN.source.slice(1, -1)})$`);
// cmd.exe parses these itself, so such a path is refused.
const CMD_UNSAFE_PATH = /["%^&|<>()\r\n]/;
const OPENCODE_SPAWN = { encoding: 'utf8', timeout: 10_000, shell: false, windowsHide: true, maxBuffer: 16 * 1024 * 1024 };

function opencodeShim(args, env, spawn) {
  const line = args.join(' ');
  if (!OPENCODE_ARGS.test(line)) return null;
  const where = spawn('where.exe', ['opencode.cmd'], { ...OPENCODE_SPAWN, maxBuffer: 64 * 1024 });
  if (!where || where.error || where.status !== 0) return null;
  const shim = String(where.stdout || '').split(/\r?\n/).map(entry => entry.trim())
    .find(entry => entry.toLowerCase().endsWith('opencode.cmd') && !CMD_UNSAFE_PATH.test(entry));
  if (!shim) return null;
  const comSpec = typeof env.ComSpec === 'string' && /^[A-Za-z]:[\\/]/i.test(env.ComSpec) ? env.ComSpec : 'cmd.exe';
  // `cmd.exe /s /c` strips one leading and one trailing quote: wrap the line.
  return { command: comSpec, args: ['/d', '/s', '/c', `""${shim}" ${line}"`], extended: { windowsVerbatimArguments: true } };
}

/** Runs the official read-only OpenCode CLI; no startable candidate answers `{missing}`. */
function runOpencode(args, overrides = {}) {
  const platform = overrides.platform || process.platform;
  const spawn = overrides.spawn || spawnSync;
  const env = overrides.env || process.env;
  const attempts = platform === 'win32'
    ? [() => ({ command: 'opencode.exe', args }), () => opencodeShim(args, env, spawn), () => ({ command: 'opencode', args })]
    : [() => ({ command: 'opencode', args })];
  const tried = [];
  for (const attempt of attempts) {
    const candidate = attempt();
    if (!candidate) {
      tried.push('opencode.cmd');
      continue;
    }
    const result = spawn(candidate.command, candidate.args, { ...OPENCODE_SPAWN, ...candidate.extended });
    if (result && result.error) {
      if (['ENOENT', 'EACCES', 'EINVAL', 'ENOTDIR'].includes(result.error.code)) {
        tried.push(candidate.command);
        continue;
      }
      return { error: `opencode ${args[0]} failed: ${result.error.message}` };
    }
    if (!result || result.status !== 0) {
      return {
        error: `opencode ${args.slice(0, 2).join(' ')} exited ${result ? result.status : 'unknown'}`,
        stderr: clipText(String((result && result.stderr) || ''), 200),
      };
    }
    return { stdout: String(result.stdout || '') };
  }
  return { missing: `the opencode CLI is not installed (tried ${tried.join(', ')})` };
}

function parseJsonOutput(stdout) {
  const text = String(stdout || '').trim();
  if (!text) return null;
  try {
    return JSON.parse(text);
  } catch {
    // Some commands print one JSON document per line.
    const values = jsonLines(text);
    return values.length === 1 ? values[0] : (values.length ? values : null);
  }
}

function opencodeList(limit, cwdFilter) {
  const result = runOpencode(['session', 'list', '--standalone', '--format', 'json']);
  if (result.missing) return { unavailable: result.missing };
  if (result.error) return { unavailable: result.error };
  const payload = parseJsonOutput(result.stdout);
  const list = Array.isArray(payload)
    ? payload
    : (payload && Array.isArray(payload.sessions) ? payload.sessions : (payload && Array.isArray(payload.data) ? payload.data : null));
  if (!list) return { unsupported_format: `opencode session list printed JSON this script does not know: ${clipText(result.stdout, 160) ?? ''}` };
  const rows = [];
  let sawRecognizedId = false;
  for (const item of list) {
    if (!item || typeof item !== 'object') continue;
    const id = [item.id, item.sessionID, item.session_id].find(value => typeof value === 'string' && ID_PATTERN.test(value));
    if (!id) continue;
    sawRecognizedId = true;
    const cwd = [item.cwd, item.directory, item.path, item.workspace].find(value => typeof value === 'string');
    if (cwdFilter && (!cwd || normalizeCwd(cwd) !== cwdFilter)) continue;
    const title = [item.title, item.name, item.summary].find(value => typeof value === 'string');
    const updated = [item.updated, item.updated_at, item.updatedAt, item.time?.updated, item.time?.created]
      .map(isoFromValue)
      .find(Boolean);
    const state = [item.state, item.status].find(value => ['running', 'completed', 'failed', 'unknown'].includes(value)) || 'unknown';
    rows.push({ id, title: title ? clipText(title, 200) : null, cwd: cwd ? clipText(cwd, MAX_CWD) : null, state, updated_at: updated || null });
    if (rows.length >= limit) break;
  }
  if (!rows.length && list.length && !sawRecognizedId) {
    return { unsupported_format: 'opencode session list returned sessions without a recognizable id' };
  }
  return rows;
}

function opencodeMessages(payload) {
  if (Array.isArray(payload)) return payload;
  if (!payload || typeof payload !== 'object') return null;
  for (const key of ['messages', 'items', 'entries']) {
    if (Array.isArray(payload[key])) return payload[key];
  }
  if (payload.session && typeof payload.session === 'object') return opencodeMessages(payload.session);
  if (payload.data && typeof payload.data === 'object') return opencodeMessages(payload.data);
  return null;
}

function opencodeTurns(payload) {
  const messages = opencodeMessages(payload);
  if (!messages) return null;
  const events = [];
  for (const item of messages) {
    if (!item || typeof item !== 'object') continue;
    const role = [item.role, item.info?.role, item.message?.role].find(value => value === 'user' || value === 'assistant');
    if (!role) continue;
    const parts = Array.isArray(item.parts) ? item.parts : null;
    const content = item.content ?? item.message?.content ?? parts;
    let text = '';
    if (typeof content === 'string') text = content;
    else if (Array.isArray(content)) {
      text = blockText(content.filter(part => part && part.type === 'text'), ['text']);
    }
    if (!text.trim()) continue;
    const at = isoFromValue(item.time?.created ?? item.created_at ?? item.timestamp ?? item.info?.time?.created);
    events.push({ role, text, at });
  }
  return { events, complete: true };
}

function opencodeStatus(id) {
  const result = runOpencode(['session', 'export', '--standalone', '--sanitize', id]);
  if (result.missing) return refuse('agent_unavailable', result.missing);
  if (result.error) return refuse('agent_unavailable', result.error);
  const payload = parseJsonOutput(result.stdout);
  const parsed = opencodeTurns(payload);
  if (!parsed) return refuse('unsupported_format', `opencode session export printed JSON this script does not know: ${clipText(result.stdout, 160) ?? ''}`);
  const turns = pairTurns(parsed.events);
  const info = payload && typeof payload === 'object' && !Array.isArray(payload) ? (payload.session || payload.info || {}) : {};
  const title = [info.title, info.name].find(value => typeof value === 'string');
  const cwd = [info.cwd, info.directory, info.path].find(value => typeof value === 'string');
  return ok({
    agent: 'opencode',
    id,
    state: 'unknown',
    title: title ? clipText(title, 200) : null,
    cwd: cwd ? clipText(cwd, MAX_CWD) : null,
    updated_at: isoFromValue(info.time?.updated ?? info.updated_at ?? info.updated),
    turns: countEvents(parsed.events, 'user') || turns.length,
    last_reply: clipText(lastAssistantText(parsed.events), MAX_LAST_REPLY) || null,
  });
}

function opencodeReply(id, limit) {
  const result = runOpencode(['session', 'export', '--standalone', '--sanitize', id]);
  if (result.missing) return refuse('agent_unavailable', result.missing);
  if (result.error) return refuse('agent_unavailable', result.error);
  const payload = parseJsonOutput(result.stdout);
  const parsed = opencodeTurns(payload);
  if (!parsed) return refuse('unsupported_format', `opencode session export printed JSON this script does not know: ${clipText(result.stdout, 160) ?? ''}`);
  const info = payload && typeof payload === 'object' && !Array.isArray(payload) ? (payload.session || payload.info || {}) : {};
  const title = [info.title, info.name].find(value => typeof value === 'string');
  const cwd = [info.cwd, info.directory, info.path].find(value => typeof value === 'string');
  const trimmed = trimTurns(pairTurns(parsed.events), limit, false);
  return ok({
    agent: 'opencode',
    id,
    title: title ? clipText(title, 200) : null,
    cwd: cwd ? clipText(cwd, MAX_CWD) : null,
    turns: trimmed.turns,
    truncated: trimmed.truncated,
  });
}

// --- dispatch --------------------------------------------------------------

const LISTERS = {
  dsh: dshList,
  pi: piList,
  agy: agyList,
  opencode: opencodeList,
  codex: codexList,
  claude: claudeList,
};

const STATUS = {
  dsh: dshStatus,
  pi: piStatus,
  agy: agyStatus,
  opencode: opencodeStatus,
  codex: codexStatus,
  claude: claudeStatus,
};

const REPLY = {
  dsh: dshReply,
  pi: piReply,
  agy: agyReply,
  opencode: opencodeReply,
  codex: codexReply,
  claude: claudeReply,
};

function compareUpdated(left, right) {
  const leftTime = left.updated_at ? Date.parse(left.updated_at) : 0;
  const rightTime = right.updated_at ? Date.parse(right.updated_at) : 0;
  const leftValue = Number.isFinite(leftTime) ? leftTime : 0;
  const rightValue = Number.isFinite(rightTime) ? rightTime : 0;
  if (leftValue !== rightValue) return rightValue - leftValue;
  if (left.agent !== right.agent) return left.agent < right.agent ? -1 : 1;
  return left.id < right.id ? -1 : left.id > right.id ? 1 : 0;
}

function listCommand(options) {
  const limit = options.limit ?? DEFAULT_LIMIT;
  const cwdFilter = options.cwd ? normalizeCwd(options.cwd) : null;
  if (options.cwd && !cwdFilter) return refuse('invalid_arguments', `--cwd is not a usable path: ${options.cwd}`);
  const wanted = options.agent ? [options.agent] : AGENTS;
  const sessions = [];
  for (const agent of wanted) {
    let rows;
    try {
      rows = LISTERS[agent](limit, cwdFilter);
    } catch (error) {
      if (options.agent) return refuse('error', `${agent}: ${error && error.message ? error.message : error}`);
      continue;
    }
    if (rows && rows.unavailable) {
      if (options.agent) return refuse('agent_unavailable', rows.unavailable);
      continue;
    }
    if (rows && rows.unsupported_format) {
      if (options.agent) return refuse('unsupported_format', rows.unsupported_format);
      continue;
    }
    for (const row of rows || []) sessions.push({ agent, ...row });
  }
  sessions.sort(compareUpdated);
  return ok({ agent: options.agent || null, sessions: sessions.slice(0, limit) });
}

function run(argv) {
  const parsed = parseArguments(argv);
  if (parsed.error) return { payload: refuse('invalid_arguments', parsed.error), code: 2 };
  const { command, options } = parsed;
  try {
    if (command === 'list') return { payload: listCommand(options) };
    if (command === 'status') return { payload: STATUS[options.agent](options.id) };
    return { payload: REPLY[options.agent](options.id, options.turns ?? DEFAULT_TURNS) };
  } catch (error) {
    return { payload: refuse('error', `${options.agent || command}: ${error && error.message ? error.message : error}`) };
  }
}

function main() {
  process.on('uncaughtException', error => emit(refuse('error', error && error.message ? error.message : String(error)), 0));
  process.on('unhandledRejection', error => emit(refuse('error', error && error.message ? error.message : String(error)), 0));

  try {
    const outcome = run(process.argv.slice(2));
    emit(outcome.payload, outcome.code ?? 0);
  } catch (error) {
    emit(refuse('error', error && error.message ? error.message : String(error)), 0);
  }
}

// The runtime test suite imports this module to drive the Windows launcher.
if (import.meta.main !== false) main();

export { runOpencode };
