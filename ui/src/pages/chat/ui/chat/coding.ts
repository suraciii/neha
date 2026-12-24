// The chat surfaces' reading layer over the shared process list: which rows
// belong to the open Chat or Thread, what each conversation is called, and
// which directory, reader, and switch layer is open. The pure projection lives
// in `shared/lib/computers/processes/codingDirectory.ts`; this module only
// binds it to a Chat page's visible messages and layers.

import { type Accessor, createEffect, createMemo, createSignal } from "solid-js";
import type { Bot, Computer, Message, ThreadSummary } from "@/shared/api";
import { t } from "@/shared/i18n";
import {
  buildCodingDirectory,
  type CodingDirectory,
  type CodingDirectoryOptions,
  type CodingEntry,
  type CodingMessageHit,
  type CodingScope,
  type ProcessSessionItem,
} from "@/shared/lib/computers";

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
}

/**
 * The host's directory options: names for Bots and Computers, real topic titles
 * from the loaded Thread summaries, and short previews of loaded Messages. A
 * preview only reaches the model for a Message the page actually holds.
 */
export function codingDirectoryOptions(input: CodingContextInput): CodingDirectoryOptions {
  const bots = input.bots ?? [];
  const computers = input.computers ?? [];
  const summaries = input.summaries ?? [];
  const byMessage = new Map(input.messages.map((message) => [message.id, message]));
  const byThread = new Map(summaries.map((summary) => [summary.thread.id, summary]));
  return {
    chat: input.chat,
    group: input.group,
    botName: (id) =>
      bots.find((bot) => bot.id === id)?.name ??
      (input.bot?.id === id ? input.bot.name : null) ??
      null,
    computerName: (id) => computers.find((computer) => computer.id === id)?.name ?? null,
    topicTitle: (threadId) => {
      const summary = byThread.get(threadId);
      const fromSummary = shortVisiblePreview(summary?.thread.preview);
      if (fromSummary !== null) return fromSummary;
      return shortVisiblePreview(byMessage.get(threadId)?.text);
    },
    messagePreview: (messageId) => shortVisiblePreview(byMessage.get(messageId)?.text),
    threadOrder: summaries.map((summary) => summary.thread.id),
  };
}

export function codingDirectoryFor(
  items: readonly ProcessSessionItem[],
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

export interface CodingStateDeps {
  items: Accessor<ProcessSessionItem[]>;
  options: Accessor<CodingDirectoryOptions>;
  hostScope: Accessor<CodingScope>;
  /** Shown on the reader footer when the current turn has no verified origin. */
  fallbackLabel: (entry: CodingEntry | null) => string;
  /** Whether the host can locate this Message in its loaded surface. */
  hasMessage: (origin: string) => boolean;
  onReturnMessage: (origin: string, entry: CodingEntry) => void;
  onReturnContainer: (entry: CodingEntry) => void;
}

export function createCodingState(deps: CodingStateDeps) {
  const [directoryState, setDirectoryState] = createSignal<CodingDirectoryState | null>(null);
  const [reader, setReader] = createSignal<CodingReaderState | null>(null);
  const [switcher, setSwitcher] = createSignal<CodingSwitcherState | null>(null);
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
  const canSwitch = () => (readerScopeDirectory()?.entries.length ?? 0) > 1;
  const readerOrigin = createMemo(() => {
    const current = reader();
    if (!current) return null;
    const turn = current.entry.turns.find((item) => item.session_id === current.focusTurnId);
    return turn?.origin_message ?? current.entry.focusOriginMessage ?? null;
  });
  const readerHasMessage = () => {
    const origin = readerOrigin();
    return origin !== null && deps.hasMessage(origin);
  };
  const readerReturnLabel = () =>
    readerHasMessage()
      ? t("chat.coding.backToMessage")
      : deps.fallbackLabel(reader()?.entry ?? null);

  function openReader(
    entry: CodingEntry,
    focusTurnId: string,
    scope: CodingScope,
    fromDirectory: boolean,
  ) {
    setSwitcher(null);
    if (!fromDirectory) setDirectoryState(null);
    lastReaderKey = entry.key;
    lastReaderFromDirectory = fromDirectory;
    setReader({ entry, focusTurnId, scope, positionKey: entry.key, fromDirectory });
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
        openReader(hit.entry, hit.focusTurnId, scope, false);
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
    setSwitcher({ scope: current.scope, selectedKey: current.entry.key });
  }

  function selectFromSwitcher(entry: CodingEntry) {
    const current = reader();
    if (!current) return;
    lastReaderKey = entry.key;
    setReader({
      ...current,
      entry,
      focusTurnId: entry.focusTurnId,
      positionKey: entry.key,
    });
    setSwitcher(null);
  }

  function closeDirectory() {
    setDirectoryState(null);
  }

  function closeSwitcher() {
    setSwitcher(null);
  }

  function backFromReader() {
    setSwitcher(null);
    setReader(null);
  }

  function closeReader() {
    setSwitcher(null);
    setReader(null);
  }

  function returnFromReader() {
    const current = reader();
    const origin = readerOrigin();
    if (!current) return;
    const hasMessage = origin !== null && deps.hasMessage(origin);
    setSwitcher(null);
    setReader(null);
    setDirectoryState(null);
    if (hasMessage && origin !== null) deps.onReturnMessage(origin, current.entry);
    else deps.onReturnContainer(current.entry);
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

  // A list that no longer carries the conversation being read (a revoked grant
  // cleared it, or the scope changed) takes the reader and its layers with it.
  createEffect(
    () => {
      const current = reader();
      if (!current) return false;
      const model = readerScopeDirectory();
      return model !== null && !model.entries.some((entry) => entry.key === current.entry.key);
    },
    (gone) => {
      if (!gone) return;
      setSwitcher(null);
      setReader(null);
      setDirectoryState(null);
    },
  );

  return {
    hostDirectory,
    directoryState,
    directoryModel,
    switcherState: switcher,
    switcherModel,
    reader,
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
