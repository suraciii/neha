// The chat surfaces' reading layer over the shared process list: which rows
// belong to the open Chat or Thread, what each conversation is called, and
// which directory, reader, and switch layer is open. The pure projection lives
// in `shared/lib/computers/processes/codingDirectory.ts`; this module only
// binds it to a Chat page's visible messages and layers.

import { type Accessor, createEffect, createMemo, createSignal, untrack } from "solid-js";
import type { Bot, Computer, Message, TaskView, ThreadSummary } from "@/shared/api";
import { locale, t } from "@/shared/i18n";
import {
  type BackgroundProcessItem,
  buildCodingDirectory,
  type CodingDirectory,
  type CodingDirectoryOptions,
  type CodingEntry,
  type CodingMessageHit,
  type CodingScope,
} from "@/shared/lib/computers";
import { localizedFailureCopy } from "@/shared/lib/errors";

const PREVIEW_CHARS = 24;

/** The first visible line of a loaded Message, short enough for a title. */
export function shortVisiblePreview(text: string | null | undefined): string | null {
  const raw = (text ?? "").trim();
  if (raw === "") return null;
  const first =
    raw
      .split(/\r?\n/)
      .find((line) => line.trim() !== "")
      ?.trim() ?? "";
  if (first === "") return null;
  const chars = [...first.replace(/\s+/g, " ")];
  if (chars.length <= PREVIEW_CHARS) return chars.join("");
  return `${chars.slice(0, PREVIEW_CHARS).join("")}…`;
}

export interface CodingContextInput {
  chat: string;
  group: boolean;
  bot: Bot | null;
  bots: readonly Bot[] | undefined;
  computers: readonly Computer[] | undefined;
  messages: readonly Message[];
  summaries: readonly ThreadSummary[] | undefined;
  tasks?: readonly TaskView[] | undefined;
}

/**
 * The host's directory options: names for Bots and Computers, real topic titles
 * from the loaded Thread summaries (and any bound Task), and short previews of
 * loaded Messages. A preview only reaches the model for a Message the page
 * actually holds.
 */
export function codingDirectoryOptions(input: CodingContextInput): CodingDirectoryOptions {
  const bots = input.bots ?? [];
  const computers = input.computers ?? [];
  const summaries = input.summaries ?? [];
  const tasks = input.tasks ?? [];
  const byMessage = new Map(input.messages.map((message) => [message.id, message]));
  const byThread = new Map(summaries.map((summary) => [summary.thread.id, summary]));
  const byTaskThread = new Map<string, string>();
  for (const task of tasks) {
    const title = shortVisiblePreview(task.title);
    if (title === null) continue;
    if (task.thread) byTaskThread.set(task.thread, title);
    if (task.root_message) byTaskThread.set(task.root_message, title);
  }
  const localizedPreview = (text: string | null | undefined) => {
    const raw = text ?? "";
    const copy = localizedFailureCopy(raw, undefined, locale());
    return shortVisiblePreview(copy === null ? raw : t(copy.key, copy.params));
  };
  return {
    chat: input.chat,
    group: input.group,
    botName: (id) =>
      bots.find((bot) => bot.id === id)?.name ??
      (input.bot?.id === id ? input.bot.name : null) ??
      null,
    computerName: (id) => computers.find((computer) => computer.id === id)?.name ?? null,
    topicTitle: (threadId) => {
      const fromTask = byTaskThread.get(threadId);
      if (fromTask !== undefined) return fromTask;
      const summary = byThread.get(threadId);
      const fromSummary = localizedPreview(summary?.thread.preview);
      if (fromSummary !== null) return fromSummary;
      return localizedPreview(byMessage.get(threadId)?.text);
    },
    messagePreview: (messageId) => localizedPreview(byMessage.get(messageId)?.text),
    threadOrder: summaries.map((summary) => summary.thread.id),
  };
}

export function codingDirectoryFor(
  items: readonly BackgroundProcessItem[],
  options: CodingDirectoryOptions,
  scope: CodingScope,
): CodingDirectory {
  return buildCodingDirectory(items, {
    ...options,
    chat: scope.chat,
    thread: scope.thread,
    originMessage: scope.originMessage,
  });
}

export interface CodingMessageAction {
  ariaLabel: string;
  onSelect: () => void;
}

/** The visible action a host gives a Message that has verified coding work. */
export function codingMessageAction(
  entries: readonly CodingEntry[],
  scopeTitle: string,
  onSelect: () => void,
): CodingMessageAction | null {
  if (entries.length === 0) return null;
  const title = entries.length === 1 ? (entries[0]?.title ?? scopeTitle) : scopeTitle;
  return {
    ariaLabel: t("chat.coding.entryAria", { title }),
    onSelect,
  };
}

export interface CodingReaderState {
  entry: CodingEntry;
  focusTurnId: string;
  focusTurnExplicit: boolean;
  scope: CodingScope;
  positionKey: string;
  fromDirectory: boolean;
}

export interface CodingDirectoryState {
  scope: CodingScope;
}

export interface CodingSwitcherState {
  scope: CodingScope;
  selectedKey: string;
}

// The three layers that own a phone history step, from the top of the stack
// down. A dismissal that unmounts a layer must first let its dialog step back
// over its own entry, or the Back button is left with a dead step to press.
export type CodingLayer = "switcher" | "reader" | "directory";

export interface CodingStateDeps {
  items: Accessor<BackgroundProcessItem[]>;
  options: Accessor<CodingDirectoryOptions>;
  hostScope: Accessor<CodingScope>;
  /** Shown on the reader footer when the current turn has no verified origin. */
  fallbackLabel: (entry: CodingEntry | null) => string;
  /** Whether the host can locate this Message in its loaded surface. */
  hasMessage: (origin: string) => boolean;
  onReturnMessage: (origin: string, entry: CodingEntry) => void;
  onReturnContainer: (entry: CodingEntry, origin: string | null) => void;
}

export function createCodingState(deps: CodingStateDeps) {
  const [directoryState, setDirectoryState] = createSignal<CodingDirectoryState | null>(null);
  const [reader, setReader] = createSignal<CodingReaderState | null>(null);
  const [switcher, setSwitcher] = createSignal<CodingSwitcherState | null>(null);
  // The layer whose dialog is being asked to step back right now. Layers close
  // one at a time from the top: a history step belongs to whichever entry is
  // current, so two dialogs must never call `history.back()` together.
  const [closingLayer, setClosingLayer] = createSignal<CodingLayer | null>(null);
  let closeQueue: CodingLayer[] = [];
  let afterClose: (() => void) | null = null;
  let lastTrigger: HTMLElement | null = null;
  let lastReaderKey: string | null = null;
  let lastReaderFromDirectory = false;
  let switcherTrigger: HTMLElement | null = null;

  function captureTrigger() {
    if (typeof document === "undefined") return;
    const active = document.activeElement;
    lastTrigger =
      active instanceof HTMLElement && active !== document.body ? active : (lastTrigger ?? null);
  }

  const hostDirectory = createMemo(() =>
    codingDirectoryFor(deps.items(), deps.options(), deps.hostScope()),
  );
  const directoryModel = createMemo(() => {
    const state = directoryState();
    return state ? codingDirectoryFor(deps.items(), deps.options(), state.scope) : null;
  });
  const switcherModel = createMemo(() => {
    const state = switcher();
    return state ? codingDirectoryFor(deps.items(), deps.options(), state.scope) : null;
  });
  const readerScopeDirectory = createMemo(() => {
    const current = reader();
    return current ? codingDirectoryFor(deps.items(), deps.options(), current.scope) : null;
  });
  const readerLiveEntry = createMemo(() => {
    const current = reader();
    if (!current) return null;
    const model = readerScopeDirectory();
    if (model === null) return current.entry;
    return (
      model.entries.find((entry) =>
        entry.turns.some(
          (turn) =>
            turn.computer === current.entry.computer && turn.session_id === current.focusTurnId,
        ),
      ) ?? current.entry
    );
  });
  const canSwitch = () => (readerScopeDirectory()?.entries.length ?? 0) > 1;
  const readerOrigin = createMemo(() => {
    const current = reader();
    if (!current) return null;
    const entry = readerLiveEntry() ?? current.entry;
    const turn = entry.turns.find((item) => item.session_id === current.focusTurnId);
    return turn?.origin_message ?? entry.focusOriginMessage ?? null;
  });
  const readerHasMessage = () => {
    const origin = readerOrigin();
    return origin !== null && deps.hasMessage(origin);
  };
  const readerReturnLabel = () =>
    readerHasMessage()
      ? t("chat.coding.backToMessage")
      : deps.fallbackLabel(readerLiveEntry() ?? reader()?.entry ?? null);

  function layerPresent(layer: CodingLayer): boolean {
    if (layer === "switcher") return switcher() !== null;
    if (layer === "reader") return reader() !== null;
    return directoryState() !== null;
  }

  // Advance the close queue: the top layer still on screen is asked to step
  // back; when the queue empties the follow-up action runs once. A layer that
  // has already left is skipped.
  function advanceClose(): void {
    for (;;) {
      const next = closeQueue[0];
      if (next === undefined) break;
      if (!layerPresent(next)) {
        closeQueue.shift();
        continue;
      }
      setClosingLayer(next);
      return;
    }
    setClosingLayer(null);
    const run = afterClose;
    afterClose = null;
    run?.();
  }

  // LIFO close request for layers that leave together (a return to the source
  // Message over its directory, or a revoked grant clearing the whole stack).
  // A request that arrives while another unwind is still landing joins it, so
  // neither follow-up is lost.
  function requestClose(layers: readonly CodingLayer[], andThen?: () => void): void {
    if (closingLayer() !== null) {
      for (const layer of layers) {
        if (!closeQueue.includes(layer)) closeQueue.push(layer);
      }
      if (andThen !== undefined) {
        const previous = afterClose;
        afterClose =
          previous === null
            ? andThen
            : () => {
                previous();
                andThen();
              };
      }
      return;
    }
    closeQueue = [...layers];
    afterClose = andThen ?? null;
    advanceClose();
  }

  function layerClosed(layer: CodingLayer): void {
    if (closingLayer() !== layer) return;
    setClosingLayer(null);
    closeQueue.shift();
    advanceClose();
  }

  // A layer can also leave without reporting its close: a pending switch
  // selection landing while a revocation unwinds, or the return control
  // pressed in the frame before its own popstate arrives. Advance the queue
  // as soon as the layer it was waiting on is gone, so no later request joins
  // a dead queue.
  createEffect(
    () => {
      const layer = closingLayer();
      if (layer === null) return null;
      switcher();
      reader();
      directoryState();
      return layerPresent(layer) ? null : layer;
    },
    (gone) => {
      if (gone !== null) untrack(() => layerClosed(gone));
    },
  );

  function openReader(
    entry: CodingEntry,
    focusTurnId: string,
    scope: CodingScope,
    fromDirectory: boolean,
    focusTurnExplicit = false,
  ) {
    setSwitcher(null);
    if (!fromDirectory) setDirectoryState(null);
    lastReaderKey = entry.key;
    lastReaderFromDirectory = fromDirectory;
    setReader({
      entry,
      focusTurnId,
      focusTurnExplicit,
      scope,
      positionKey: entry.key,
      fromDirectory,
    });
  }

  function openDirectory(scope: CodingScope) {
    captureTrigger();
    setSwitcher(null);
    setDirectoryState({ scope });
  }

  function openHostEntry(entry: CodingEntry) {
    captureTrigger();
    openReader(entry, entry.focusTurnId, deps.hostScope(), false);
  }

  function openHostDirectory() {
    openDirectory(deps.hostScope());
  }

  function openMessageHits(hits: readonly CodingMessageHit[], scope: CodingScope) {
    captureTrigger();
    if (hits.length === 1) {
      const hit = hits[0];
      if (hit) {
        openReader(hit.entry, hit.focusTurnId, scope, false, true);
        return;
      }
    }
    openDirectory(scope);
  }

  function openEntries(entries: readonly CodingEntry[], scope: CodingScope) {
    captureTrigger();
    if (entries.length === 1) {
      const entry = entries[0];
      if (entry) {
        openReader(entry, entry.focusTurnId, scope, false);
        return;
      }
    }
    openDirectory(scope);
  }

  function selectFromDirectory(entry: CodingEntry) {
    const state = directoryState();
    if (!state) return;
    lastReaderKey = entry.key;
    lastReaderFromDirectory = true;
    setReader({
      entry,
      focusTurnId: entry.focusTurnId,
      focusTurnExplicit: state.scope.originMessage !== undefined,
      scope: state.scope,
      positionKey: entry.key,
      fromDirectory: true,
    });
  }

  function openSwitcher() {
    const current = reader();
    if (!current || !canSwitch()) return;
    if (typeof document !== "undefined") {
      const active = document.activeElement;
      switcherTrigger =
        active instanceof HTMLElement && active !== document.body
          ? active
          : (switcherTrigger ?? null);
    }
    const selectedKey = readerLiveEntry()?.key ?? current.entry.key;
    setSwitcher({ scope: current.scope, selectedKey });
  }

  function selectFromSwitcher(entry: CodingEntry) {
    const current = reader();
    setSwitcher(null);
    if (!current) return;
    lastReaderKey = entry.key;
    setReader({
      ...current,
      entry,
      focusTurnId: entry.focusTurnId,
      focusTurnExplicit: current.scope.originMessage !== undefined,
      positionKey: entry.key,
    });
  }

  function closeDirectory() {
    setDirectoryState(null);
    layerClosed("directory");
  }

  function closeSwitcher() {
    setSwitcher(null);
    layerClosed("switcher");
  }

  function backFromReader() {
    setSwitcher(null);
    setReader(null);
  }

  function closeReader() {
    const unwinding = closingLayer() === "reader";
    const closeUnderlyingDirectory = !unwinding && layerPresent("directory");
    if (closeUnderlyingDirectory) lastReaderFromDirectory = false;
    setSwitcher(null);
    setReader(null);
    if (unwinding) {
      layerClosed("reader");
    } else if (closeUnderlyingDirectory) {
      requestClose(["directory"]);
    }
  }

  function returnFromReader() {
    const current = reader();
    const liveEntry = readerLiveEntry() ?? current?.entry ?? null;
    const origin = readerOrigin();
    if (!current || !liveEntry) return;
    const hasMessage = origin !== null && deps.hasMessage(origin);
    lastReaderFromDirectory = false;
    setSwitcher(null);
    setReader(null);
    const locate = () => {
      if (hasMessage && origin !== null) deps.onReturnMessage(origin, liveEntry);
      else deps.onReturnContainer(liveEntry, origin);
    };
    // A reader opened over its directory leaves two history steps; the
    // directory steps back over its own entry first, then the Message shows.
    if (layerPresent("directory")) requestClose(["directory"], locate);
    else locate();
  }

  function directoryRowFor(key: string): HTMLElement | undefined {
    if (typeof document === "undefined") return undefined;
    for (const row of document.querySelectorAll<HTMLElement>("[data-coding-key]")) {
      if (row.dataset.codingKey === key && row.isConnected) return row;
    }
    return undefined;
  }

  // A reader opened over the directory gives the keyboard back to its row;
  // everywhere else the control that opened the layer gets it, when it exists.
  function restoreAfterReader(): HTMLElement | undefined {
    if (lastReaderFromDirectory && lastReaderKey !== null) {
      const row = directoryRowFor(lastReaderKey);
      if (row) return row;
      if (directoryState() !== null) return undefined;
    }
    return lastTrigger?.isConnected ? lastTrigger : undefined;
  }

  function restoreFromDirectory(): HTMLElement | undefined {
    return lastTrigger?.isConnected ? lastTrigger : undefined;
  }

  function restoreFromSwitcher(): HTMLElement | undefined {
    return switcherTrigger?.isConnected ? switcherTrigger : undefined;
  }

  // A standalone directory belongs to the Chat or Thread that opened it; if
  // the mounted surface changes scope without unmounting, unwind its layers.
  createEffect(
    () => {
      const scope = deps.hostScope();
      return `${scope.chat}\0${scope.thread ?? ""}\0${scope.originMessage ?? ""}`;
    },
    (key, previous) => {
      if (previous === undefined || key === previous) return;
      untrack(() => {
        const layers: CodingLayer[] = [];
        if (switcher() !== null) layers.push("switcher");
        if (reader() !== null) layers.push("reader");
        if (directoryState() !== null) layers.push("directory");
        if (layers.length > 0) requestClose(layers);
      });
    },
  );

  // A list that no longer carries the conversation being read (a revoked grant
  // cleared it, or the scope changed) takes the reader and its layers with it.
  // The conversation is matched by the turn being read, not by the entry key:
  // a chain that re-roots when an earlier turn's session id arrives keeps the
  // reader, its position, and an armed stop.
  createEffect(
    () => {
      const current = reader();
      if (!current) return false;
      const model = readerScopeDirectory();
      if (model === null) return false;
      return !model.entries.some((entry) =>
        entry.turns.some(
          (turn) =>
            turn.computer === current.entry.computer && turn.session_id === current.focusTurnId,
        ),
      );
    },
    (gone) => {
      if (!gone) return;
      // Every layer reading this conversation leaves with it, stepping back
      // over its own history entry so no dead Back step is left behind.
      untrack(() => {
        const layers: CodingLayer[] = [];
        if (switcher() !== null) layers.push("switcher");
        if (reader() !== null) layers.push("reader");
        if (directoryState() !== null) layers.push("directory");
        requestClose(layers);
      });
    },
  );

  return {
    hostDirectory,
    directoryState,
    directoryModel,
    switcherState: switcher,
    switcherModel,
    closingLayer,
    reader,
    readerLiveEntry,
    readerScopeDirectory,
    canSwitch,
    readerOrigin,
    readerReturnLabel,
    openHostEntry,
    openHostDirectory,
    openDirectory,
    openMessageHits,
    openEntries,
    openSwitcher,
    selectFromDirectory,
    selectFromSwitcher,
    closeDirectory,
    closeSwitcher,
    backFromReader,
    closeReader,
    returnFromReader,
    restoreAfterReader,
    restoreFromDirectory,
    restoreFromSwitcher,
  };
}

export type CodingState = ReturnType<typeof createCodingState>;
