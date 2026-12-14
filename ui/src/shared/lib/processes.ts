// The background processes a reader may see on a Computer, and the one wake
// the Space sends when they change. The wire shapes stay in the generated
// command map; this module owns the list's wording and the transport fan-out,
// so the Chat header and the Activity panel cannot disagree about either.

import {
  type Accessor,
  createEffect,
  createSignal,
  createStore,
  onCleanup,
  reconcile,
} from "solid-js";
import type { CommandResultMap, Commands } from "@/shared/api";
import { t } from "@/shared/i18n";
import { durationLabel } from "@/shared/lib/format";

export type ProcessSessionItem = CommandResultMap["process_session_list"]["sessions"][number];
export type ProcessSessionSnapshot = CommandResultMap["process_session_inspect"];

// How many ended sessions the Activity panel keeps beside the running ones.
// The Space records every session a Computer ran; a long-lived machine would
// otherwise grow a history as long as its record. The newest few tombstones
// are enough to tell a reader what just finished.
export const ENDED_PROCESS_LIMIT = 8;

// A list answer is read defensively: an older Space answers no sessions, and a
// component must show nothing rather than fail on a shape it cannot read.
export function sessionsOf(answer: unknown): ProcessSessionItem[] {
  if (answer === null || typeof answer !== "object") return [];
  const sessions = (answer as { sessions?: unknown }).sessions;
  return Array.isArray(sessions) ? (sessions as ProcessSessionItem[]) : [];
}

// The sessions a header counts: a process that ended no longer occupies its
// Computer, so it neither counts in the pill nor keeps it on screen.
export function runningProcesses(items: ProcessSessionItem[]): ProcessSessionItem[] {
  return items.filter((item) => item.status === "running");
}

// The sessions the Activity panel lists: every running one, then the newest
// ended ones up to the limit. The Space already orders running first, newest
// first, so the order is kept as it stands.
export function listedProcesses(items: ProcessSessionItem[]): ProcessSessionItem[] {
  const listed: ProcessSessionItem[] = [];
  let ended = 0;
  for (const item of items) {
    if (item.status === "running") {
      listed.push(item);
      continue;
    }
    if (ended >= ENDED_PROCESS_LIMIT) continue;
    ended += 1;
    listed.push(item);
  }
  return listed;
}

// The first line of a command is its name in every surface: a recorded command
// may carry arguments, a pipe, or a heredoc that would make a row unreadable.
export function commandHeadline(command: string): string {
  const first = command.split(/\r?\n/, 1)[0]?.trim() ?? "";
  return first === "" ? command.trim() : first;
}

// What one session is called in a row. A reader allowed to inspect it sees the
// label its starter gave or the command it ran; a Computer's owner reading
// another User's process sees neither, so the row says whose process it is.
export function processTitle(item: ProcessSessionItem): string {
  // The redaction is decided before any field is read: a record that may not be
  // inspected must not leak its label even if an older Space left one beside
  // the cleared fields.
  if (!item.can_inspect) return t("chat.processes.other");
  const label = item.label?.trim() ?? "";
  if (label !== "") return label;
  const command = item.command?.trim() ?? "";
  if (command !== "") return commandHeadline(command);
  return shortSession(item.session_id);
}

// A session id is long; its first characters are enough to tell two apart.
export function shortSession(session: string): string {
  return session.length > 12 ? `${session.slice(0, 8)}…` : session;
}

// The working directory shortened to its last two segments. The Activity rail
// is 320px wide: a full path would push the state and the controls off the row,
// while the project folder and its parent are what a reader recognizes.
export function shortCwd(cwd: string): string {
  const trimmed = cwd.trim().replace(/[\\/]+$/, "");
  if (trimmed === "") return cwd.trim();
  const separator = trimmed.includes("\\") && !trimmed.includes("/") ? "\\" : "/";
  const parts = trimmed.split(separator);
  if (parts.length <= 2) return trimmed;
  return `…${separator}${parts.slice(-2).join(separator)}`;
}

// The working directory a row shows, or nothing when the Computer did not
// report one (an older record, or another User's redacted process).
export function processCwd(item: ProcessSessionItem): string | null {
  const raw = item.cwd?.trim() ?? "";
  return raw === "" ? null : shortCwd(raw);
}

// How long one running session has been up, in the reader's units. A missing
// or unreadable start time has no duration to show.
export function processDuration(item: ProcessSessionItem, now: number): string | null {
  if (item.started_at === undefined) return null;
  const started = Date.parse(item.started_at);
  if (Number.isNaN(started)) return null;
  return durationLabel(Math.max(0, now - started));
}

// The detail after the state word: a running process names its uptime, an
// ended one names its exit code when the Computer reported one.
export function processDetail(item: ProcessSessionItem, now: number): string | null {
  if (item.status === "running") return processDuration(item, now);
  return item.exit_code === undefined
    ? null
    : t("chat.processes.exitCode", { code: item.exit_code });
}

type ProcessChangeListener = (computer: string) => void;

// The transport owns one `onBackgroundProcessesChanged` slot, so one registry
// fans that wake out to every open surface. A surface subscribes on mount and
// gives the slot back when the last one leaves, which keeps a remount (or a
// page that signs out) from leaving a handler pointing at a dead component.
const listeners = new WeakMap<Commands, Set<ProcessChangeListener>>();

export function watchProcessChanges(
  commands: Commands,
  listener: ProcessChangeListener,
): () => void {
  let known = listeners.get(commands);
  if (known === undefined) {
    known = new Set();
    listeners.set(commands, known);
    commands.onBackgroundProcessesChanged = (computer) => {
      for (const current of listeners.get(commands) ?? []) current(computer);
    };
  }
  known.add(listener);
  return () => {
    const current = listeners.get(commands);
    if (current === undefined) return;
    current.delete(listener);
    if (current.size > 0) return;
    listeners.delete(commands);
    commands.onBackgroundProcessesChanged = null;
  };
}

// What one surface asks the Space for: a Conversation's processes (optionally
// one Thread's) or one Computer's. A Board's processes belong to the Board's
// container and carry the Task Thread in their thread field, so the same Chat
// filter reads a Board Thread by naming both.
export type ProcessListFilter = { chat: string; thread?: string | null } | { computer: string };

export interface ProcessList {
  /** The sessions the Space last reported for the filter. */
  items: Accessor<ProcessSessionItem[]>;
  /** The sessions still running, in the Space's order. */
  running: Accessor<ProcessSessionItem[]>;
  /** Reads the list again, after a stop or when its popover opens. */
  refresh: () => void;
}

function filterKey(filter: ProcessListFilter): string {
  return "computer" in filter
    ? `computer\0${filter.computer}`
    : `chat\0${filter.chat}\0${filter.thread ?? ""}`;
}

function listArguments(filter: ProcessListFilter) {
  if ("computer" in filter) return { computer: filter.computer };
  return filter.thread ? { chat: filter.chat, thread: filter.thread } : { chat: filter.chat };
}

// A wake asks every surface to read again. A burst of wakes — one per process
// that starts or ends in the same batch — must cost one read, not one per
// wake, so the first wake waits out this short window and the rest join it.
const PROCESS_CHANGE_SETTLE_MS = 100;

// Whether the Space is new enough to answer the process commands. A Space that
// predates them rejects the frame, so a surface asks before its first read. A
// transport that has not greeted yet is treated as current: the request waits
// for the hello, and a stand-in in a test names only the methods it exercises.
function offersProcesses(commands: Commands): boolean {
  const probe = commands.supportsBackgroundProcesses;
  return typeof probe !== "function" || probe.call(commands);
}

// The reactive read every process surface shares: a Chat header, a Board or
// Board Thread bar, and the Activity panel all list the same rows and all
// refresh on the one ephemeral wake. A different filter starts empty, so a
// header never shows the previous Conversation's or Computer's processes while
// the new read is in flight.
export function createProcessList(
  commands: Commands,
  filter: () => ProcessListFilter | null,
): ProcessList {
  // The store holds one reactive proxy per session id. A refresh reconciles by
  // `session_id`, so a row that survives swaps its fields in place instead of
  // handing <For> a new object to unmount. Reading the store back into an
  // array is what tells the list the set changed while the proxies stay put.
  const [sessions, setSessions] = createStore<ProcessSessionItem[]>([]);
  const items = () => sessions.map((item) => item);
  const [revision, setRevision] = createSignal(0);
  let generation = 0;
  let listed: string | null = null;
  let pending: number | undefined;
  function refresh() {
    if (pending !== undefined) {
      window.clearTimeout(pending);
      pending = undefined;
    }
    setRevision((value) => value + 1);
  }
  function scheduleRefresh() {
    if (pending !== undefined) return;
    pending = window.setTimeout(() => {
      pending = undefined;
      setRevision((value) => value + 1);
    }, PROCESS_CHANGE_SETTLE_MS);
  }
  createEffect(
    () => {
      const current = filter();
      // The hello count makes a surface that mounted before the greeting
      // read once the Space's real version is known, and only then.
      const hello = commands.connectionRevision?.() ?? 0;
      return [current === null ? null : filterKey(current), current, revision(), hello] as const;
    },
    ([key, current]) => {
      const answer = ++generation;
      if (key !== listed) {
        listed = key;
        setSessions(reconcile([], "session_id"));
      }
      if (current === null) return;
      if (!offersProcesses(commands)) return;
      void commands
        .command("process_session_list", listArguments(current))
        .then((snapshot) => {
          if (answer === generation) setSessions(reconcile(sessionsOf(snapshot), "session_id"));
        })
        .catch(() => {
          // A failed read is not an empty Space. Keep the last list on screen;
          // a first failure leaves the controls hidden, but a transient one
          // never erases a running process or its Stop control.
        });
    },
  );
  const stop = watchProcessChanges(commands, (computer) => {
    // A wake names the Computer that changed. A surface watching one Computer
    // leaves another machine's wake alone; the empty id is the transport's
    // reconnect wake and means every surface reads again.
    const current = filter();
    if (
      current !== null &&
      "computer" in current &&
      computer !== "" &&
      computer !== current.computer
    ) {
      return;
    }
    scheduleRefresh();
  });
  onCleanup(() => {
    generation += 1;
    if (pending !== undefined) {
      window.clearTimeout(pending);
      pending = undefined;
    }
    stop();
  });
  return {
    items,
    running: () => runningProcesses(items()),
    refresh,
  };
}
