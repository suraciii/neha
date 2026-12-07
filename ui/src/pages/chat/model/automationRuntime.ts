// The Automation runtime: the reads, writes, and live events behind one
// Bot's Automation tab. The Space owns the record; this module owns the open
// panel's rows, history, and the generations that keep a stale answer out.

import type { StoreSetter } from "solid-js";
import type { AutomationFireView, AutomationView, Commands, RecordEvent } from "@/shared/api";
import {
  type AutomationState,
  applyAutomationEvent,
  automationFailure,
  emptyAutomation,
  firingFromEvent,
  isAutomationEvent,
} from "./automation";
import type { ChatState } from "./store";

interface AutomationDeps {
  commands: Commands;
  chatState: ChatState;
  setChatState: StoreSetter<ChatState>;
  pageBotId: () => string | null;
}

export function createAutomationRuntime({
  commands,
  chatState,
  setChatState,
  pageBotId,
}: AutomationDeps) {
  // Automation reads follow the same rule as memory: a later read wins, and
  // an event that lands while one is in flight asks for one more authoritative
  // answer so `next_due` never comes from a stale snapshot. The generation
  // belongs to the Automation surface now that Bot page reads live in
  // createBotPage.
  let reads = 0;
  let pageGen = 0;
  let stale = false;
  const historyReads: Record<string, number> = {};

  function patch(patch: Partial<AutomationState>) {
    setChatState((draft) => {
      Object.assign(draft.automation, patch);
    });
  }

  // Reads the Automations the caller may manage for one Bot. The tab asks for
  // this only when it opens; an event asks again so the row and its next due
  // instant follow the record without polling.
  async function load(bot: string, force = false): Promise<void> {
    if (!commands.supportsAutomation()) {
      patch({ supported: false, loaded: true, loading: false, rows: [], botId: bot });
      return;
    }
    if (!force && chatState.automation.loaded && chatState.automation.botId === bot) return;
    const read = ++reads;
    stale = false;
    patch({ supported: true, botId: bot, loading: true, error: null });
    try {
      const [rows, space] = await Promise.all([
        commands.command<AutomationView[]>("automation_list", { bot }),
        commands.command<{ automation_paused: boolean }>("space_settings"),
      ]);
      if (read !== reads || pageBotId() !== bot) return;
      patch({
        rows,
        spacePaused: space.automation_paused,
        loaded: true,
        loading: false,
      });
      for (const row of rows) void loadHistory(row.work);
      if (stale) void load(bot, true);
    } catch (reason) {
      if (read !== reads || pageBotId() !== bot) return;
      patch({ loading: false, loaded: false, error: automationFailure(reason) });
    }
  }

  // One Automation's recent 20 Firings, newest first. A later read wins; a
  // failed refresh keeps the history already on screen and shows its error.
  async function loadHistory(work: string, force = false): Promise<void> {
    if (!force && chatState.automation.history[work] !== undefined) return;
    const read = (historyReads[work] ?? 0) + 1;
    historyReads[work] = read;
    const gen = pageGen;
    patch({
      historyLoading: { ...chatState.automation.historyLoading, [work]: true },
      historyErrors: { ...chatState.automation.historyErrors, [work]: null },
    });
    try {
      const history = await commands.command<AutomationFireView[]>("automation_history", {
        work,
        limit: 20,
      });
      if (read !== historyReads[work] || gen !== pageGen) return;
      patch({
        history: { ...chatState.automation.history, [work]: history },
        historyLoading: { ...chatState.automation.historyLoading, [work]: false },
      });
    } catch (reason) {
      if (read !== historyReads[work] || gen !== pageGen) return;
      patch({
        historyLoading: { ...chatState.automation.historyLoading, [work]: false },
        historyErrors: { ...chatState.automation.historyErrors, [work]: automationFailure(reason) },
      });
    }
  }

  async function setPaused(work: string, paused: boolean): Promise<void> {
    if (chatState.automation.busy !== null) return;
    const gen = pageGen;
    const botId = chatState.automation.botId;
    const stillOpen = () => gen === pageGen && chatState.automation.botId === botId;
    const previous = chatState.automation.rows.find((row) => row.work === work);
    if (!previous) return;
    patch({
      busy: work,
      error: null,
      rows: chatState.automation.rows.map((row) =>
        row.work === work ? { ...row, paused, next_due: paused ? null : row.next_due } : row,
      ),
    });
    try {
      const answer = await commands.command<{ work: AutomationView }>("automation_update", {
        work,
        paused,
      });
      if (!stillOpen()) return;
      // The answer is the complete row, not a new list. Replace only this work
      // so a concurrent event or read for another row is never overwritten.
      patch({
        rows: chatState.automation.rows.map((row) => (row.work === work ? answer.work : row)),
      });
    } catch (reason) {
      if (!stillOpen()) return;
      patch({
        rows: chatState.automation.rows.map((row) => (row.work === work ? previous : row)),
        error: automationFailure(reason),
      });
    } finally {
      if (stillOpen()) patch({ busy: null });
    }
  }

  async function run(work: string): Promise<void> {
    if (chatState.automation.busy !== null) return;
    const gen = pageGen;
    const botId = chatState.automation.botId;
    const stillOpen = () => gen === pageGen && chatState.automation.botId === botId;
    patch({ busy: work, error: null });
    try {
      await commands.command("automation_run", { work });
      if (!stillOpen()) return;
      if (pageBotId() === chatState.automation.botId && chatState.automation.botId !== null) {
        void load(chatState.automation.botId, true);
      }
      void loadHistory(work, true);
    } catch (reason) {
      if (!stillOpen()) return;
      patch({ error: automationFailure(reason) });
    } finally {
      if (stillOpen()) patch({ busy: null });
    }
  }

  async function remove(work: string): Promise<void> {
    if (chatState.automation.busy !== null) return;
    const gen = pageGen;
    const botId = chatState.automation.botId;
    const stillOpen = () => gen === pageGen && chatState.automation.botId === botId;
    const at = chatState.automation.rows.findIndex((row) => row.work === work);
    const previous = chatState.automation.rows[at];
    if (!previous) return;
    patch({
      busy: work,
      error: null,
      rows: chatState.automation.rows.filter((row) => row.work !== work),
    });
    try {
      await commands.command("automation_remove", { work });
      if (!stillOpen()) return;
      const history = { ...chatState.automation.history };
      delete history[work];
      patch({ history });
    } catch (reason) {
      if (!stillOpen()) return;
      const rows = [...chatState.automation.rows];
      rows.splice(Math.min(at, rows.length), 0, previous);
      patch({ rows, error: automationFailure(reason) });
    } finally {
      if (stillOpen()) patch({ busy: null });
    }
  }

  function invalidate(): void {
    reads += 1;
    pageGen += 1;
    stale = false;
  }

  // The Automation tab is a separate read generation, so each opening starts
  // it empty and rejects answers from the Bot page the User left.
  function reset(): void {
    invalidate();
    setChatState((draft) => {
      draft.automation = {
        ...emptyAutomation(),
        supported: commands.supportsAutomation(),
      };
    });
  }

  function applySpacePaused(paused: boolean): void {
    patch({ spacePaused: paused });
  }

  // Applies one Automation event to the open panel. Returns false for an
  // event that is not Automation, and true for one this surface has handled
  // (including one for another Bot, which must not fall through to the Chat).
  function applyEvent(event: RecordEvent): boolean {
    if (!isAutomationEvent(event.kind)) return false;
    const opened = pageBotId();
    if (opened === null) return true;
    const data = event.data ?? {};
    const work = typeof data.work === "string" ? data.work : null;
    const before =
      work === null ? undefined : chatState.automation.rows.find((row) => row.work === work);
    const bot = typeof data.bot === "string" ? data.bot : (before?.bot ?? null);
    // The panel is one Bot's surface. An added event for another Bot must not
    // append a row the reader cannot manage under the Bot currently open.
    if (bot !== opened) return true;
    const rows = applyAutomationEvent(chatState.automation.rows, event);
    const fired =
      typeof data.outcome === "object" && data.outcome !== null
        ? firingFromEvent(event, data.outcome as AutomationFireView["outcome"])
        : null;
    const history =
      fired && work !== null
        ? {
            ...chatState.automation.history,
            [work]: [
              fired,
              ...(chatState.automation.history[work] ?? []).filter(
                (entry) => entry.scheduled_at !== fired.scheduled_at,
              ),
            ].slice(0, 20),
          }
        : chatState.automation.history;
    setChatState((draft) => {
      draft.automation.rows = rows;
      draft.automation.history = history;
    });
    stale = true;
    void load(bot, true);
    if (work !== null && chatState.automation.history[work] !== undefined) {
      void loadHistory(work, true);
    }
    return true;
  }

  return {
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
