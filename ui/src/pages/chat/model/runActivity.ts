import type { Accessor } from "solid-js";
import { createSignal } from "solid-js";
import type {
  PlanEntry,
  PlanRead,
  RunActivity,
  ScreenIntent,
  SubagentActivity,
  ToolAction,
  Usage,
  WebActivityRecord,
  WebSource,
  WindowPreviewView,
} from "@/shared/api";
import { normalizeWindowPreviews } from "@/shared/api";
import { isRestartRecoveredError } from "@/shared/lib/errors";
import { stoppedActivityHasWork } from "./runs";

interface RunActivityDeps {
  activeId: Accessor<string | null>;
  runChatOf: (run: string) => string | undefined;
  runThreadOf?: (run: string) => string | undefined;
  botOf: (run: string) => string | undefined;
  actingOf?: (run: string) => string | undefined;
  usageOf: (run: string) => Usage | null;
}

// A replayed `ActionStarted` can arrive after a reopened Chat restored the
// running action from `run_show`, where an older or compact answer may omit
// the action's arguments. Merge the intent derived from the replay into that
// known action without adding a second row. An intent already present is kept
// when a replay names no screen action.
function withScreenIntent(
  actions: ToolAction[],
  action: string,
  screen: ScreenIntent | null | undefined,
  started = false,
  summary: string | null = null,
  at: string | null = null,
  waited = false,
): ToolAction[] {
  if (!screen && !summary && !at && !waited) return actions;
  let changed = false;
  const next = actions.map((entry) => {
    if (entry.action !== action) return entry;
    const current = entry.screen;
    const promote =
      !!screen && started && entry.status === "unknown" && !isRestartRecoveredError(entry.error);
    const screenChanged =
      !!screen &&
      (!current ||
        current.kind !== screen.kind ||
        current.point?.x !== screen.point?.x ||
        current.point?.y !== screen.point?.y ||
        promote);
    const nextSummary = summary && !entry.summary?.trim() ? summary : null;
    const nextAt = at && !entry.at ? at : null;
    const nextWaited = waited && entry.waited !== true;
    if (!screenChanged && !nextSummary && !nextAt && !nextWaited) return entry;
    changed = true;
    return {
      ...entry,
      ...(screenChanged && screen ? { screen } : {}),
      ...(promote ? { status: "running" as const } : {}),
      ...(nextSummary ? { summary: nextSummary } : {}),
      ...(nextAt ? { at: nextAt } : {}),
      ...(nextWaited ? { waited: true } : {}),
    };
  });
  return changed ? next : actions;
}

const MAX_ACTION_INTENTS = 256;
const MAX_PROCESS_LABELS_PER_RUN = 128;
const MAX_TRACKED_PROCESS_RUNS = 64;
const MAX_TRACKED_PREVIEW_RUNS = 64;

export function createRunActivity(deps: RunActivityDeps) {
  // The followed Run's tool activity, while it has any.
  const [activity, setActivity] = createSignal<RunActivity | null>(null);
  // A send follows its new queued Run while the Chat's previous Run keeps
  // working, so its activity stays in the same per-Run map as Group activity.
  // A Group can work on several Runs at once; the followed Run still owns
  // Stop, while every Run keeps its own activity row.
  const [groupActivities, setGroupActivities] = createSignal<Record<string, RunActivity>>({});
  // Updates one Run without making it the followed Run. Group members may see
  // several Bots work at once; only the Acting User's followed Run is stoppable.
  function updateGroupActivity(
    run: string,
    update: (current: RunActivity | null) => RunActivity | null,
  ) {
    if (!deps.activeId() || deps.runChatOf(run) !== deps.activeId()) return;
    setGroupActivities((current) => {
      const updated = update(current[run] ?? null);
      const next = updated ? (withRunState(run, updated) ?? updated) : updated;
      const changed = { ...current };
      if (next) changed[run] = next;
      else delete changed[run];
      return changed;
    });
  }
  // The stopped Run's quiet row, when the Chat on screen has one. It outlives
  // the follow: the end it shows is the only trace the stream keeps of the
  // work, and a new Run may take the live row beside it.
  const [stoppedActivity, setStoppedActivity] = createSignal<RunActivity | null>(null);
  // A Group or Board Thread's quiet stopped row, keyed by Conversation and
  // Thread. The 1:1 Chat keeps `stoppedActivity`; this map keeps sibling
  // Threads and Bots from leaking a row into one another.
  const [threadStoppedActivities, setThreadStoppedActivities] = createSignal<
    Record<string, RunActivity>
  >({});
  // The newest plan the page knows for each Run, by Run. Work progress now
  // belongs to the work surface and persists across Runs; until the surface UI
  // replaces this map, the existing Activity card and PlanPeek read the plan
  // of the active Run through it.
  const [plans, setPlans] = createSignal<Record<string, PlanEntry[]>>({});
  // Intents from an ActionStarted the page saw before it followed the Run.
  // A reopened Chat can replay that event before its Run is selected, so the
  // start fact would otherwise be dropped; keeping only the safe intent lets
  // the restored action prove it is running without trusting run_show alone.
  const actionIntents = new Map<string, ScreenIntent>();
  const actionIntentKey = (run: string, action: string) => `${run}\u0000${action}`;
  // Actions whose Approval wait was seen, keyed by action id (the id is unique
  // across Runs; a Group audience card names no Run, so its value stays null).
  // A live `ActionStarted` reads this to mark the action `waited`.
  const waitedActions = new Map<string, string | null>();
  // Pending `process_start` labels awaiting their `neha.action.finished` output
  // (which names the spawned session). Storing `null` for an unlabeled start
  // lets a reused session id clear a stale label, matching the Space's
  // `ProcessLabels`.
  const pendingProcessStarts = new Map<string, string | null>();
  // Per-Run session-id -> process label maps from completed `process_start`
  // calls, so live `process_read` / `process_write` / `process_stop` rows
  // inherit the label before `run_show` answers.
  const processLabelsByRun = new Map<string, Map<string, string>>();
  // When each live Run started, from the queued or started event's own time.
  // The quiet elapsed label and a card created later read the same clock.
  const startedAtByRun = new Map<string, string>();
  // The active milliseconds each Run worked before its current segment. A Run
  // that starts waiting for an Approval or a Question banks the segment it just
  // finished here, so the wait never counts and a resumed Run keeps what it
  // worked before the wait.
  const activeMsByRun = new Map<string, number>();
  // The Runs whose segment a wait already closed. The word about a wait can
  // reach the page more than once, and the same segment must not be banked
  // twice; a resume opens a new segment.
  const waitingRuns = new Set<string>();
  // The Subagent key nodes each parent Run spawned, keyed by the child Run so
  // its status changes land on the same node in its parent's stream.
  const subagentNodes = new Map<string, { parent: string; node: SubagentActivity }>();
  // Ephemeral window metadata by Run. A live frame replaces the whole list;
  // run_show merges only newer entries so an older read cannot undo a live
  // update. Pictures stay in the Space's memory and are fetched by id.
  const windowPreviewsByRun = new Map<string, WindowPreviewView[]>();
  // A monotonic per-Run revision of live WebSocket preview frames. A run_show
  // snapshot is authoritative unless a live frame arrived after the request
  // started (the captured revision is then older than the current one),
  // including when the snapshot is empty because the Space evicted previews
  // while disconnected.
  const windowPreviewRevisions = new Map<string, number>();
  // A global live-frame counter keeps revisions monotonic even after a Run is
  // evicted from the per-Run map and later re-added.
  let liveWindowPreviewEpoch = 0;

  function subagentsOf(run: string): SubagentActivity[] {
    const nodes: SubagentActivity[] = [];
    for (const entry of subagentNodes.values()) {
      if (entry.parent === run) nodes.push({ ...entry.node });
    }
    return nodes;
  }

  function startedAtOf(run: string): string | null {
    return startedAtByRun.get(run) ?? null;
  }

  function threadStoppedKey(chat: string, thread: string | null): string {
    return `${chat}\u0000${thread ?? ""}`;
  }

  // Records one User-stopped Group/Board Run's quiet row. A newer stop in the
  // same Thread replaces the row; another Thread or Bot keeps its own.
  function noteThreadStopped(run: string, activity: RunActivity) {
    const chat = deps.runChatOf(run);
    const thread = deps.runThreadOf?.(run) ?? activity.threadId ?? null;
    if (chat === undefined || thread === null) return;
    const bot = activity.bot ?? deps.botOf(run) ?? null;
    const stamped: RunActivity = {
      ...activity,
      ...(bot === null ? {} : { bot }),
      threadId: thread,
    };
    setThreadStoppedActivities((current) => {
      const key = threadStoppedKey(chat, thread);
      const existing = current[key];
      if (
        existing !== undefined &&
        existing.run !== run &&
        !stoppedActivityHasWork(stamped) &&
        stoppedActivityHasWork(existing)
      ) {
        return current;
      }
      return {
        ...current,
        [key]: withRunState(run, stamped) ?? stamped,
      };
    });
  }

  // Retires the Thread's stopped row when a new Run of the same Bot finishes
  // or the User sends that Bot another Message. The finishing Run's own
  // activity supplies the same Thread fallback `noteThreadStopped` uses when
  // the registry has not mapped it.
  function retireThreadStopped(run: string, threadId?: string | null) {
    const chat = deps.runChatOf(run);
    const thread = deps.runThreadOf?.(run) ?? threadId ?? null;
    if (chat === undefined || thread === null) return;
    const bot = deps.botOf(run);
    setThreadStoppedActivities((current) => {
      const key = threadStoppedKey(chat, thread);
      const entry = current[key];
      if (entry === undefined || (bot !== undefined && entry.bot !== bot)) return current;
      const next = { ...current };
      delete next[key];
      return next;
    });
  }

  function retireThreadStoppedForBot(chat: string, thread: string, bot: string) {
    setThreadStoppedActivities((current) => {
      const key = threadStoppedKey(chat, thread);
      const entry = current[key];
      if (entry === undefined || entry.bot !== bot) return current;
      const next = { ...current };
      delete next[key];
      return next;
    });
  }

  function threadStopped(chat: string, thread: string): RunActivity | null {
    return threadStoppedActivities()[threadStoppedKey(chat, thread)] ?? null;
  }

  // The active milliseconds banked for one Run before its current segment.
  function activeMsOf(run: string): number {
    return activeMsByRun.get(run) ?? 0;
  }

  function sameSubagents(
    known: readonly SubagentActivity[] | undefined,
    next: readonly SubagentActivity[],
  ): boolean {
    if (!known || known.length !== next.length) return false;
    return known.every((node, index) => {
      const other = next[index];
      return (
        other !== undefined &&
        node.run === other.run &&
        node.title === other.title &&
        node.status === other.status &&
        (node.at ?? null) === (other.at ?? null) &&
        (node.bot ?? null) === (other.bot ?? null)
      );
    });
  }

  function sameWindowPreviews(
    known: readonly WindowPreviewView[] | undefined,
    next: readonly WindowPreviewView[],
  ): boolean {
    if (next.length === 0 && (known === undefined || known.length === 0)) return true;
    if (!known || known.length !== next.length) return false;
    return known.every((preview, index) => {
      const other = next[index];
      return (
        other !== undefined &&
        (preview.id ?? null) === (other.id ?? null) &&
        preview.app_name === other.app_name &&
        (preview.window_title ?? null) === (other.window_title ?? null) &&
        preview.state === other.state &&
        preview.updated_at === other.updated_at
      );
    });
  }

  // Stamps a Run's activity with the state the maps hold: the Acting User of
  // its stopped row, its start clock, the active time banked before its
  // current segment, and its Subagent key nodes. A Run whose segment a wait
  // closed carries no banked time on its rows until it resumes: the resumed
  // card reads the bank from here, and a Run that resumed unseen keeps the
  // clock it had instead of counting a segment twice. Returns the same object
  // when nothing changed, so a no-op update never re-renders a row.
  function withRunState(run: string, current: RunActivity | null): RunActivity | null {
    if (!current || current.run !== run) return current;
    const acting = deps.actingOf?.(run);
    const nodes = subagentsOf(run);
    const started = startedAtOf(run);
    const activeMs = activeMsOf(run);
    const needActing =
      current.stopped === true && acting !== undefined && current.acting !== acting;
    const needNodes = nodes.length > 0 && !sameSubagents(current.subagents, nodes);
    const needStart = !current.startedAt && started !== null;
    const needActive = activeMs > 0 && !waitingRuns.has(run) && current.activeMs !== activeMs;
    const previews = windowPreviewsByRun.get(run);
    const needPreviews =
      previews !== undefined && !sameWindowPreviews(current.windowPreviews, previews);
    if (!needActing && !needNodes && !needStart && !needActive && !needPreviews) return current;
    return {
      ...current,
      ...(needActing ? { acting } : {}),
      ...(needStart ? { startedAt: started } : {}),
      ...(needActive ? { activeMs } : {}),
      ...(needNodes ? { subagents: nodes } : {}),
      ...(needPreviews ? { windowPreviews: previews } : {}),
    };
  }

  function attachRunState(activity: RunActivity): RunActivity {
    return withRunState(activity.run, activity) ?? activity;
  }

  // Stamps the maps' state onto every live row that holds the Run, so a row
  // that exists now shows a new Subagent node at once.
  function restampRun(run: string) {
    setActivity((current) => withRunState(run, current));
    setStoppedActivity((current) => withRunState(run, current));
    updateGroupActivity(run, (current) => current);
  }

  // Notes the event time one live Run started. The first word wins, so a
  // queued Run keeps its earlier time when its started event follows. A
  // resumed Run overwrites the clock, so a card restored after leaving the
  // Chat counts from the resume instead of the wait before it; the overwrite
  // also opens a new segment, so the next wait banks from there. A start word
  // for a Run whose segment a wait closed means the wait ended without the
  // page seeing it, so that word resumes the Run the same way.
  function noteStartedAt(run: string, at: string | null | undefined, overwrite = false) {
    if (typeof at !== "string") return;
    const value = at.trim();
    if (value === "") return;
    const resumed = overwrite || waitingRuns.has(run);
    if (resumed || !startedAtByRun.has(run)) startedAtByRun.set(run, value);
    if (resumed) waitingRuns.delete(run);
    const first = startedAtByRun.get(run) ?? value;
    const stamp = (current: RunActivity | null): RunActivity | null => {
      if (!current || current.run !== run) return current;
      if (!resumed && current.startedAt) return current;
      const next: RunActivity = { ...current, startedAt: first };
      return withRunState(run, next) ?? next;
    };
    setActivity(stamp);
    setStoppedActivity(stamp);
    updateGroupActivity(run, stamp);
  }

  // The Run started waiting for an Approval or a Question: the segment it was
  // working ends here and is banked, so the wait never counts as thinking time
  // and the resumed Run keeps what it worked before. The rows change nothing
  // yet: the wait's Card takes their place, and the resume stamps the bank. A
  // second word about the same wait banks nothing again.
  function noteWaiting(run: string) {
    if (waitingRuns.has(run)) return;
    waitingRuns.add(run);
    const started = startedAtOf(run);
    if (started !== null) {
      const start = Date.parse(started);
      if (Number.isFinite(start)) {
        activeMsByRun.set(run, activeMsOf(run) + Math.max(0, Date.now() - start));
      }
    }
  }

  // Registers one Subagent key node on its parent Run. A parent activity that
  // exists now shows it at once; one created or restored later reads the map.
  function registerSubagent(parent: string, node: SubagentActivity) {
    if (parent === "" || node.run === "" || parent === node.run) return;
    const existing = subagentNodes.get(node.run);
    const next: SubagentActivity = {
      run: node.run,
      title: node.title.trim() !== "" ? node.title : (existing?.node.title ?? ""),
      status: node.status,
    };
    const at = node.at ?? existing?.node.at;
    if (at) next.at = at;
    const bot = node.bot ?? existing?.node.bot;
    if (bot) next.bot = bot;
    subagentNodes.set(node.run, { parent, node: next });
    restampRun(parent);
  }

  // Moves one child node to its latest state. A finished node stays in its
  // parent's stream, so the reader can see what the child did.
  function noteSubagentStatus(child: string, status: SubagentActivity["status"]) {
    const entry = subagentNodes.get(child);
    if (!entry || entry.node.status === status) return;
    entry.node = { ...entry.node, status };
    restampRun(entry.parent);
  }

  function rememberActionIntent(run: string, action: string, screen: ScreenIntent | null) {
    if (!screen) return;
    const key = actionIntentKey(run, action);
    actionIntents.delete(key);
    actionIntents.set(key, screen);
    while (actionIntents.size > MAX_ACTION_INTENTS) {
      const oldest = actionIntents.keys().next().value;
      if (oldest === undefined) break;
      actionIntents.delete(oldest);
    }
  }

  function cachedActionIntent(run: string, action: string): ScreenIntent | null {
    return actionIntents.get(actionIntentKey(run, action)) ?? null;
  }

  function forgetActionIntent(run: string, action: string) {
    actionIntents.delete(actionIntentKey(run, action));
  }

  // Marks one action that waited for an Approval. A live `ActionStarted` reads
  // this map to set `waited`; an action already present (restored, or started
  // before a replayed approval event) is marked at once.
  function noteApprovalWait(run: string | null, action: string) {
    const id = action.trim();
    if (id === "") return;
    const known = waitedActions.get(id);
    if (known === undefined || (known === null && run !== null)) waitedActions.set(id, run);
    while (waitedActions.size > MAX_ACTION_INTENTS) {
      const oldest = waitedActions.keys().next().value;
      if (oldest === undefined) break;
      waitedActions.delete(oldest);
    }
    markActionWaited(id);
  }

  function markActionWaited(action: string) {
    const mark = (actions: ToolAction[]): ToolAction[] => {
      let changed = false;
      const next = actions.map((entry) => {
        if (entry.action !== action || entry.waited === true) return entry;
        changed = true;
        return { ...entry, waited: true };
      });
      return changed ? next : actions;
    };
    setActivity((current) => {
      if (!current) return current;
      const actions = mark(current.actions);
      return actions === current.actions
        ? current
        : withRunState(current.run, { ...current, actions });
    });
    setStoppedActivity((current) => {
      if (!current) return current;
      const actions = mark(current.actions);
      return actions === current.actions
        ? current
        : withRunState(current.run, { ...current, actions });
    });
    setGroupActivities((current) => {
      let changed = false;
      const next: Record<string, RunActivity> = {};
      for (const [run, activity] of Object.entries(current)) {
        const actions = mark(activity.actions);
        if (actions !== activity.actions) {
          changed = true;
          next[run] = { ...activity, actions };
        } else {
          next[run] = activity;
        }
      }
      return changed ? next : current;
    });
  }

  function rememberProcessStart(run: string, action: string, label: string | null) {
    const key = actionIntentKey(run, action);
    pendingProcessStarts.delete(key);
    pendingProcessStarts.set(key, label);
    while (pendingProcessStarts.size > MAX_ACTION_INTENTS) {
      const oldest = pendingProcessStarts.keys().next().value;
      if (oldest === undefined) break;
      pendingProcessStarts.delete(oldest);
    }
  }

  function takeProcessStart(run: string, action: string): string | null | undefined {
    const key = actionIntentKey(run, action);
    if (!pendingProcessStarts.has(key)) return undefined;
    const label = pendingProcessStarts.get(key) ?? null;
    pendingProcessStarts.delete(key);
    return label;
  }

  function recordProcessLabel(run: string, session: string, label: string | null) {
    const trimmedSession = session.trim();
    if (trimmedSession === "") return;
    if (label === null) {
      const existing = processLabelsByRun.get(run);
      if (!existing) return;
      existing.delete(trimmedSession);
      if (existing.size === 0) processLabelsByRun.delete(run);
      return;
    }
    let map = processLabelsByRun.get(run);
    if (!map) {
      map = new Map<string, string>();
    } else {
      processLabelsByRun.delete(run);
    }
    processLabelsByRun.set(run, map);
    map.delete(trimmedSession);
    map.set(trimmedSession, label);
    while (map.size > MAX_PROCESS_LABELS_PER_RUN) {
      const oldest = map.keys().next().value;
      if (oldest === undefined) break;
      map.delete(oldest);
    }
    while (processLabelsByRun.size > MAX_TRACKED_PROCESS_RUNS) {
      const oldestRun = processLabelsByRun.keys().next().value;
      if (oldestRun === undefined) break;
      processLabelsByRun.delete(oldestRun);
    }
  }

  function processLabelsOf(run: string): ReadonlyMap<string, string> | undefined {
    return processLabelsByRun.get(run);
  }

  function forgetRunProcessLabels(run: string) {
    processLabelsByRun.delete(run);
    const prefix = `${run}\u0000`;
    for (const key of pendingProcessStarts.keys()) {
      if (key.startsWith(prefix)) pendingProcessStarts.delete(key);
    }
  }

  function forgetRunIntents(run: string) {
    const prefix = `${run}\u0000`;
    for (const key of actionIntents.keys()) {
      if (key.startsWith(prefix)) actionIntents.delete(key);
    }
    for (const [action, waitedRun] of waitedActions) {
      if (waitedRun === run) waitedActions.delete(action);
    }
    forgetRunProcessLabels(run);
    windowPreviewsByRun.delete(run);
    windowPreviewRevisions.delete(run);
  }

  // A WebSocket frame is the Space's complete current list, so an empty list
  // clears the row. A run_show snapshot is authoritative only if no live frame
  // arrived after its request started; otherwise merge it by window and keep
  // whichever entry has the newer updated_at, leaving newer live data
  // untouched. Both paths are bounded and newest-first.
  function noteWindowPreviews(
    run: string,
    previews: readonly WindowPreviewView[],
    merge = false,
    revisionAtRequest?: number,
  ) {
    if (run === "") return;
    const incoming = normalizeWindowPreviews(previews);
    const liveAfterRequest =
      merge &&
      revisionAtRequest !== undefined &&
      (windowPreviewRevisions.get(run) ?? 0) > revisionAtRequest;
    const next =
      merge && liveAfterRequest
        ? normalizeWindowPreviews([...(windowPreviewsByRun.get(run) ?? []), ...incoming])
        : incoming;
    if (!merge) {
      liveWindowPreviewEpoch += 1;
      windowPreviewRevisions.set(run, liveWindowPreviewEpoch);
    }
    windowPreviewsByRun.delete(run);
    windowPreviewsByRun.set(run, next);
    while (windowPreviewsByRun.size > MAX_TRACKED_PREVIEW_RUNS) {
      const oldest = windowPreviewsByRun.keys().next().value;
      if (oldest === undefined) break;
      windowPreviewsByRun.delete(oldest);
      windowPreviewRevisions.delete(oldest);
      // An evicted Run's already-stamped rows must not keep previews the
      // tracker no longer holds.
      const drop = (current: RunActivity | null): RunActivity | null => {
        if (!current || current.run !== oldest || current.windowPreviews === undefined) {
          return current;
        }
        const { windowPreviews: _dropped, ...rest } = current;
        return rest;
      };
      setActivity(drop);
      setStoppedActivity(drop);
      updateGroupActivity(oldest, drop);
    }
    const stamp = (current: RunActivity | null): RunActivity | null =>
      current && current.run === run ? (withRunState(run, current) ?? current) : current;
    setActivity(stamp);
    setStoppedActivity(stamp);
    updateGroupActivity(run, stamp);
  }

  function restoreWindowPreviews(
    run: string,
    previews: readonly WindowPreviewView[],
    revisionAtRequest?: number,
  ) {
    noteWindowPreviews(run, previews, true, revisionAtRequest);
  }

  function windowPreviewRevision(run: string): number {
    return windowPreviewRevisions.get(run) ?? 0;
  }

  // The Run moved to a new step, so the card counts the newest one.
  function noteStep(run: string, step: number) {
    const update = (current: RunActivity | null): RunActivity | null => {
      if (!current || current.run !== run) return current;
      return { ...current, step: Math.max(current.step, step) };
    };
    setActivity((current) => {
      if (!current || current.run !== run) return current;
      return withRunState(run, update(current));
    });
    updateGroupActivity(run, update);
  }

  // The Run's Model ran web searches or page reads natively inside one step.
  // The reply and the step record the same list, so the newest word for a step
  // replaces it and each record shows once. An empty list changes nothing: a
  // step from an older Space omits the field it never recorded.
  function noteWebActivities(run: string, step: number, activities: WebActivityRecord[]) {
    if (activities.length === 0) return;
    const update = (current: RunActivity | null): RunActivity | null => {
      if (!current || current.run !== run) return current;
      const others = (current.webActivities ?? []).filter((entry) => entry.step !== step);
      const next = [...others, { step, activities }].sort((left, right) => left.step - right.step);
      return { ...current, webActivities: next };
    };
    setActivity((current) => {
      const next = update(current);
      return next === current ? current : withRunState(run, next);
    });
    setStoppedActivity((current) => {
      const next = update(current);
      return next === current ? current : withRunState(run, next);
    });
    updateGroupActivity(run, update);
  }

  // The plan the page knows for one Run, when it knows one.
  function planOf(run: string): PlanEntry[] {
    return plans()[run] ?? [];
  }

  // The Run replaced its plan. The record writes the whole list, so the newest
  // word replaces what the page held; an empty list is a plan the Bot cleared.
  function notePlan(run: string, entries: PlanEntry[]) {
    planWords[run] = (planWords[run] ?? 0) + 1;
    setPlans((current) => (current[run] === entries ? current : { ...current, [run]: entries }));
    // The card shows the plan of the Run the page follows.
    setActivity((current) => {
      if (!current || current.run !== run) return current;
      return withRunState(run, { ...current, plan: entries });
    });
    updateGroupActivity(run, (current) => (current ? { ...current, plan: entries } : current));
  }

  // A human cleared one work surface's progress. The clear event names no Run,
  // so every Run the page knows for that Chat (and Thread, when named) drops
  // its cached plan and its live card's plan.
  function clearChatPlan(chat: string, thread: string | null = null) {
    const matches = (run: string, row?: RunActivity | null) =>
      deps.runChatOf(run) === chat &&
      (thread === null || (row?.threadId ?? deps.runThreadOf?.(run)) === thread);
    for (const run of Object.keys(planWords)) {
      if (matches(run)) {
        delete planWords[run];
        delete planReads[run];
      }
    }
    for (const run of Object.keys(planReads)) {
      if (matches(run)) delete planReads[run];
    }
    setPlans((current) => {
      let changed = false;
      const next = { ...current };
      for (const run of Object.keys(next)) {
        if (!matches(run)) continue;
        delete next[run];
        changed = true;
      }
      return changed ? next : current;
    });
    const clearRow = (row: RunActivity | null): RunActivity | null => {
      if (!row || !matches(row.run, row) || row.plan.length === 0) return row;
      return withRunState(row.run, { ...row, plan: [] });
    };
    setActivity(clearRow);
    setStoppedActivity(clearRow);
    setGroupActivities((current) => {
      let changed = false;
      const next = { ...current };
      for (const [run, row] of Object.entries(current)) {
        if (!matches(run, row) || row.plan.length === 0) continue;
        next[run] = withRunState(run, { ...row, plan: [] }) ?? row;
        changed = true;
      }
      return changed ? next : current;
    });
    setThreadStoppedActivities((current) => {
      let changed = false;
      const next = { ...current };
      for (const [key, row] of Object.entries(current)) {
        if (!matches(row.run, row) || row.plan.length === 0) continue;
        next[key] = withRunState(row.run, { ...row, plan: [] }) ?? row;
        changed = true;
      }
      return changed ? next : current;
    });
  }

  // How many plan words the record gave one Run, and the newest read the page
  // sent about it. A read's answer adopts its plan only when no newer word and
  // no newer read landed while it was on its way, so a list the record already
  // replaced never comes back.
  const planWords: Record<string, number> = {};
  const planReads: Record<string, number> = {};

  // Marks the start of one read about a Run's plan.
  function beginPlanRead(run: string): PlanRead {
    const read = (planReads[run] ?? 0) + 1;
    planReads[run] = read;
    return { run, read, word: planWords[run] ?? 0 };
  }

  // Takes a read's plan unless a newer word or read has landed since the read
  // was sent.
  function applyPlanRead(entries: PlanEntry[], sent: PlanRead) {
    if (planReads[sent.run] !== sent.read) return;
    if ((planWords[sent.run] ?? 0) !== sent.word) return;
    setPlans((current) => ({ ...current, [sent.run]: entries }));
  }

  // A Run that ended takes its plan with it, so the map holds only Runs the page
  // can still show.
  function forgetPlan(run: string) {
    delete planWords[run];
    delete planReads[run];
    setPlans((current) => {
      if (!(run in current)) return current;
      const next = { ...current };
      delete next[run];
      return next;
    });
  }

  // The Run asked a tool to do something.
  function startAction(
    run: string,
    step: number,
    action: string,
    tool: string,
    server: string | null,
    computer: string | null = null,
    screen?: ScreenIntent | null,
    summary: string | null = null,
    at: string | null = null,
    waited = false,
  ) {
    const isWaited = waited || waitedActions.has(action);
    if (isWaited) {
      const knownWait = waitedActions.get(action);
      if (knownWait === undefined || knownWait === null) waitedActions.set(action, run);
    }
    const startedEntry: ToolAction = {
      action,
      step,
      tool,
      server,
      computer,
      status: "running",
      error: null,
      image: null,
      ...(screen ? { screen } : {}),
      ...(summary ? { summary } : {}),
      ...(at ? { at } : {}),
      ...(isWaited ? { waited: true } : {}),
    };
    setActivity((current) => {
      if (!current || current.run !== run) return current;
      const known = current.actions.find((entry) => entry.action === action);
      if (known) {
        return withRunState(run, {
          ...current,
          step: Math.max(current.step, step),
          actions: withScreenIntent(current.actions, action, screen, true, summary, at, isWaited),
        });
      }
      return withRunState(run, {
        ...current,
        step: Math.max(current.step, step),
        actions: [...current.actions, startedEntry],
      });
    });
    updateGroupActivity(run, (current) => {
      const known = current?.actions.find((entry) => entry.action === action);
      if (known) {
        return current
          ? {
              ...current,
              step: Math.max(current.step, step),
              actions: withScreenIntent(
                current.actions,
                action,
                screen,
                true,
                summary,
                at,
                isWaited,
              ),
            }
          : null;
      }
      const base = current ?? {
        run,
        bot: deps.botOf(run) ?? null,
        step: 0,
        actions: [],
        plan: planOf(run),
        files: [],
        error: null,
        usage: deps.usageOf(run),
      };
      return {
        ...base,
        step: Math.max(base.step, step),
        actions: [...base.actions, startedEntry],
      };
    });
  }

  // The tool's action ended, one way or another. An action the page only heard
  // the end of still belongs to the card.
  function finishAction(
    run: string,
    step: number,
    action: string,
    status: ToolAction["status"],
    error: string | null,
    image: string | null,
    resultHint: string | null = null,
    sources: WebSource[] | null = null,
  ) {
    const waited = waitedActions.has(action);
    setActivity((current) => {
      if (!current || current.run !== run) return current;
      const known = current.actions.find((entry) => entry.action === action);
      const done = {
        ...(known ?? {
          action,
          step,
          tool: "",
          server: null,
          computer: null,
          status: "running",
          error: null,
          image: null,
        }),
        status,
        error: status === "failed" || status === "unknown" ? error : null,
        image: image ?? known?.image ?? null,
        ...(resultHint ? { resultHint } : {}),
        ...(sources && sources.length > 0 ? { sources } : {}),
        ...(waited ? { waited: true } : {}),
      };
      const actions = known
        ? current.actions.map((entry) => (entry.action === action ? done : entry))
        : [...current.actions, done];
      return withRunState(run, { ...current, step: Math.max(current.step, step), actions });
    });
    updateGroupActivity(run, (current) => {
      if (!current) return null;
      const known = current.actions.find((entry) => entry.action === action);
      const done = {
        ...(known ?? {
          action,
          step,
          tool: "",
          server: null,
          computer: null,
          status: "running" as const,
          error: null,
          image: null,
        }),
        status,
        error: status === "failed" || status === "unknown" ? error : null,
        image: image ?? known?.image ?? null,
        ...(resultHint ? { resultHint } : {}),
        ...(sources && sources.length > 0 ? { sources } : {}),
        ...(waited ? { waited: true } : {}),
      };
      const actions = known
        ? current.actions.map((entry) => (entry.action === action ? done : entry))
        : [...current.actions, done];
      return { ...current, step: Math.max(current.step, step), actions };
    });
  }

  // The record wrote an interrupted action's end after the page settled its Run
  // as stopped. The quiet row that stop left follows the record's word, so the
  // tool reads unknown rather than the status it held when Stop was answered.
  function finishStoppedAction(
    run: string,
    step: number,
    action: string,
    status: ToolAction["status"],
    error: string | null,
    image: string | null,
    resultHint: string | null = null,
    sources: WebSource[] | null = null,
  ) {
    setStoppedActivity((current) => {
      if (!current || current.run !== run) return current;
      const known = current.actions.find((entry) => entry.action === action);
      if (!known) return current;
      return withRunState(run, {
        ...current,
        step: Math.max(current.step, step),
        actions: current.actions.map((entry) =>
          entry.action === action
            ? {
                ...entry,
                status,
                error: status === "failed" || status === "unknown" ? error : null,
                image: image ?? entry.image,
                ...(resultHint ? { resultHint } : {}),
                ...(sources && sources.length > 0 ? { sources } : {}),
                ...(waitedActions.has(action) ? { waited: true } : {}),
              }
            : entry,
        ),
      });
    });
  }

  // The Run produced a File, so the card can show it beside the actions.
  function noteFile(run: string, id: string) {
    setActivity((current) => {
      if (!current || current.run !== run || current.files.includes(id)) return current;
      return withRunState(run, { ...current, files: [...current.files, id] });
    });
    updateGroupActivity(run, (current) => {
      if (!current || current.files.includes(id)) return current;
      return { ...current, files: [...current.files, id] };
    });
  }

  function adoptUsage(run: string, usage: Usage | null) {
    const update = (current: RunActivity | null): RunActivity | null =>
      current && current.run === run ? { ...current, usage: usage } : current;
    setActivity((current) => withRunState(run, update(current)));
    updateGroupActivity(run, update);
  }

  function clearGroupActivities(runs: Iterable<string>) {
    const cleared = new Set(runs);
    setGroupActivities((current) => {
      const next = { ...current };
      for (const run of cleared) delete next[run];
      return next;
    });
    for (const run of cleared) {
      startedAtByRun.delete(run);
      activeMsByRun.delete(run);
      waitingRuns.delete(run);
      forgetRunIntents(run);
    }
    for (const [child, entry] of subagentNodes) {
      if (cleared.has(child) || cleared.has(entry.parent)) subagentNodes.delete(child);
    }
  }

  function reset() {
    actionIntents.clear();
    waitedActions.clear();
    pendingProcessStarts.clear();
    processLabelsByRun.clear();
    startedAtByRun.clear();
    activeMsByRun.clear();
    waitingRuns.clear();
    subagentNodes.clear();
    windowPreviewsByRun.clear();
    windowPreviewRevisions.clear();
    setActivity(null);
    setStoppedActivity(null);
    setGroupActivities({});
    setThreadStoppedActivities({});
  }

  return {
    activity,
    groupActivities,
    stoppedActivity,
    threadStopped,
    noteThreadStopped,
    retireThreadStopped,
    retireThreadStoppedForBot,
    plans,
    setActivity,
    setGroupActivities,
    setStoppedActivity,
    updateGroupActivity,
    noteStep,
    noteWebActivities,
    noteWindowPreviews,
    restoreWindowPreviews,
    windowPreviewRevision,
    planOf,
    notePlan,
    clearChatPlan,
    beginPlanRead,
    applyPlanRead,
    forgetPlan,
    rememberActionIntent,
    cachedActionIntent,
    forgetActionIntent,
    noteApprovalWait,
    forgetRunIntents,
    rememberProcessStart,
    takeProcessStart,
    recordProcessLabel,
    processLabelsOf,
    forgetRunProcessLabels,
    startAction,
    finishAction,
    finishStoppedAction,
    noteFile,
    adoptUsage,
    clearGroupActivities,
    reset,
    attachRunState,
    subagentsOf,
    startedAtOf,
    activeMsOf,
    noteStartedAt,
    noteWaiting,
    registerSubagent,
    noteSubagentStatus,
  };
}

export type RunActivityRuntime = ReturnType<typeof createRunActivity>;
