// The Standing Work runtime: the reads, writes, and live events behind one
// Bot's overview and Automations settings. The Space owns the record; this module owns the open
// panel's rows, history, and the generations that keep a stale answer out.

import { type StoreSetter, untrack } from "solid-js";
import type { Commands, RecordEvent, StandingWorkFireView, StandingWorkView } from "@/shared/api";
import {
  applyStandingWorkEvent,
  emptyStandingWork,
  firingFromEvent,
  isStandingWorkEvent,
  type StandingWorkState,
  standingFailure,
} from "./standing";
import type { ChatState } from "./store";

interface StandingWorkDeps {
  commands: Commands;
  chatState: ChatState;
  setChatState: StoreSetter<ChatState>;
  pageBotId: () => string | null;
}

export function createStandingWorkRuntime({
  commands,
  chatState,
  setChatState,
  pageBotId,
}: StandingWorkDeps) {
  // Standing Work reads follow the same rule as memory: a later read wins, and
  // an event that lands while one is in flight asks for one more authoritative
  // answer so `next_due` never comes from a stale snapshot. The generation
  // belongs to the Standing Work surface now that Bot page reads live in
  // createBotPage.
  let reads = 0;
  let pageGen = 0;
  let stale = false;
  const historyReads: Record<string, number> = {};

  // Chat previews share the same projection and mutations as settings, but
  // never open a Bot settings page or fetch every automation's run history.
  let overview: string | null = null;
  const currentBot = () => overview ?? pageBotId();

  function preview(bot: string | null) {
    if (bot === overview) return;
    overview = bot;
    if (bot === null && untrack(pageBotId) !== null) return;
    resetRows();
    if (bot !== null) void load(bot);
  }

  function patch(patch: Partial<StandingWorkState>) {
    setChatState((draft) => {
      Object.assign(draft.standing, patch);
    });
  }

  // Reads the Standing Work the caller may manage for one Bot. The tab asks for
  // this only when it opens; an event asks again so the row and its next due
  // instant follow the record without polling.
  async function load(bot: string, force = false): Promise<void> {
    if (!commands.supportsStandingWork()) {
      patch({ supported: false, loaded: true, loading: false, rows: [], botId: bot });
      return;
    }
    if (!force && untrack(() => chatState.standing.loaded && chatState.standing.botId === bot)) {
      return;
    }
    const read = ++reads;
    stale = false;
    patch({ supported: true, botId: bot, loading: true, error: null });
    try {
      const [rows, space] = await Promise.all([
        commands.command("standing_work_list", { bot }),
        commands.command("space_settings"),
      ]);
      if (read !== reads || currentBot() !== bot) return;
      patch({
        rows,
        spacePaused: space.standing_work_paused,
        loaded: true,
        loading: false,
      });
      if (overview === null) {
        for (const row of rows) void loadHistory(row.work);
      }
      if (stale) void load(bot, true);
    } catch (reason) {
      if (read !== reads || currentBot() !== bot) return;
      patch({ loading: false, loaded: false, error: standingFailure(reason) });
    }
  }

  // One Standing Work's recent 20 Firings, newest first. A later read wins; a
  // failed refresh keeps the history already on screen and shows its error.
  async function loadHistory(work: string, force = false): Promise<void> {
    if (!force && chatState.standing.history[work] !== undefined) return;
    const read = (historyReads[work] ?? 0) + 1;
    historyReads[work] = read;
    const gen = pageGen;
    patch({
      historyLoading: { ...chatState.standing.historyLoading, [work]: true },
      historyErrors: { ...chatState.standing.historyErrors, [work]: null },
    });
    try {
      const history = await commands.command("standing_work_history", {
        work,
        limit: 20,
      });
      if (read !== historyReads[work] || gen !== pageGen) return;
      patch({
        history: { ...chatState.standing.history, [work]: history },
        historyLoading: { ...chatState.standing.historyLoading, [work]: false },
      });
    } catch (reason) {
      if (read !== historyReads[work] || gen !== pageGen) return;
      patch({
        historyLoading: { ...chatState.standing.historyLoading, [work]: false },
        historyErrors: { ...chatState.standing.historyErrors, [work]: standingFailure(reason) },
      });
    }
  }

  async function setPaused(work: string, paused: boolean): Promise<void> {
    if (chatState.standing.busy !== null) return;
    const gen = pageGen;
    const botId = chatState.standing.botId;
    const stillOpen = () => gen === pageGen && chatState.standing.botId === botId;
    const previous = chatState.standing.rows.find((row) => row.work === work);
    if (!previous) return;
    patch({
      busy: work,
      error: null,
      rows: chatState.standing.rows.map((row) =>
        row.work === work ? { ...row, paused, next_due: paused ? null : row.next_due } : row,
      ),
    });
    try {
      const answer = await commands.command("standing_work_update", {
        work,
        paused,
      });
      if (!stillOpen()) return;
      // The answer is the complete row, not a new list. Replace only this work
      // so a concurrent event or read for another row is never overwritten.
      patch({
        rows: chatState.standing.rows.map((row) => (row.work === work ? answer.work : row)),
      });
    } catch (reason) {
      if (!stillOpen()) return;
      patch({
        rows: chatState.standing.rows.map((row) => (row.work === work ? previous : row)),
        error: standingFailure(reason),
      });
    } finally {
      if (stillOpen()) patch({ busy: null });
    }
  }

  async function run(work: string): Promise<void> {
    // A Space-wide pause skips every firing; the row disables Run now and
    // this guard keeps a direct caller from reporting a silent no-op as sent.
    if (chatState.standing.busy !== null || chatState.standing.spacePaused) return;
    const gen = pageGen;
    const botId = chatState.standing.botId;
    const stillOpen = () => gen === pageGen && chatState.standing.botId === botId;
    patch({ busy: work, error: null });
    try {
      await commands.command("standing_work_run", { work });
      if (!stillOpen()) return;
      if (pageBotId() === chatState.standing.botId && chatState.standing.botId !== null) {
        void load(chatState.standing.botId, true);
      }
      void loadHistory(work, true);
    } catch (reason) {
      if (!stillOpen()) return;
      patch({ error: standingFailure(reason) });
    } finally {
      if (stillOpen()) patch({ busy: null });
    }
  }

  async function remove(work: string): Promise<void> {
    if (chatState.standing.busy !== null) return;
    const gen = pageGen;
    const botId = chatState.standing.botId;
    const stillOpen = () => gen === pageGen && chatState.standing.botId === botId;
    const at = chatState.standing.rows.findIndex((row) => row.work === work);
    const previous = chatState.standing.rows[at];
    if (!previous) return;
    patch({
      busy: work,
      error: null,
      rows: chatState.standing.rows.filter((row) => row.work !== work),
    });
    try {
      await commands.command("standing_work_remove", { work });
      if (!stillOpen()) return;
      const history = { ...chatState.standing.history };
      delete history[work];
      patch({ history });
    } catch (reason) {
      if (!stillOpen()) return;
      const rows = [...chatState.standing.rows];
      rows.splice(Math.min(at, rows.length), 0, previous);
      patch({ rows, error: standingFailure(reason) });
    } finally {
      if (stillOpen()) patch({ busy: null });
    }
  }

  function invalidate(): void {
    reads += 1;
    pageGen += 1;
    stale = false;
  }

  // The Standing Work tab is a separate read generation, so each opening starts
  // it empty and rejects answers from the Bot page the User left.
  function reset(): void {
    overview = null;
    resetRows();
  }

  function resetRows(): void {
    invalidate();
    setChatState((draft) => {
      draft.standing = {
        ...emptyStandingWork(),
        supported: commands.supportsStandingWork(),
      };
    });
  }

  function applySpacePaused(paused: boolean): void {
    patch({ spacePaused: paused });
  }

  // Applies one Standing Work event to the open panel. Returns false for an
  // event that is not Standing Work, and true for one this surface has handled
  // (including one for another Bot, which must not fall through to the Chat).
  function applyEvent(event: RecordEvent): boolean {
    if (!isStandingWorkEvent(event.kind)) return false;
    const opened = currentBot();
    if (opened === null) return true;
    if (!("work" in event.data)) return true;
    const work = event.data.work;
    const before =
      work === null ? undefined : chatState.standing.rows.find((row) => row.work === work);
    const bot = "bot" in event.data ? event.data.bot : (before?.bot ?? null);
    // An update, removal or firing can arrive before the first list settles.
    // Such events carry only a work id: revalidate instead of guessing its Bot.
    if (bot === null && chatState.standing.loading) stale = true;
    // The panel is one Bot's surface. An added event for another Bot must not
    // append a row the reader cannot manage under the Bot currently open.
    if (bot !== opened) return true;
    const rows = applyStandingWorkEvent(chatState.standing.rows, event);
    const fired =
      overview === null && "outcome" in event.data
        ? firingFromEvent(event, event.data.outcome)
        : null;
    const history =
      fired && work !== null
        ? {
            ...chatState.standing.history,
            [work]: [
              fired,
              ...(chatState.standing.history[work] ?? []).filter(
                (entry) => entry.scheduled_at !== fired.scheduled_at,
              ),
            ].slice(0, 20),
          }
        : chatState.standing.history;
    setChatState((draft) => {
      draft.standing.rows = rows;
      draft.standing.history = history;
    });
    stale = true;
    void load(bot, true);
    if (overview === null && work !== null && chatState.standing.history[work] !== undefined) {
      void loadHistory(work, true);
    }
    return true;
  }

  return {
    preview,
    load,
    loadHistory,
    setPaused,
    run,
    remove,
    invalidate,
    reset,
    applySpacePaused,
    applyEvent,
  };
}

export type StandingWork = ReturnType<typeof createStandingWorkRuntime>;
