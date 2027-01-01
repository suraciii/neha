// The coding-conversation directory: one calm list of the work a Chat, Thread,
// or Message offers, grouped by real topic when the whole group is in scope.
// While it is open its rows keep their places: an entry that ends turns into
// "Ended" where it stands, a row that disappears is dropped at once, and a
// new entry joins the end of its section. Reopening sorts the list afresh.

import type { JSX } from "@solidjs/web";
import {
  createEffect,
  createMemo,
  createSignal,
  For,
  onCleanup,
  onSettled,
  Show,
  untrack,
} from "solid-js";
import { BotAvatar } from "@/entities/bot";
import type { BotPicture } from "@/shared/api";
import { locale, t } from "@/shared/i18n";
import type {
  CodingDirectory as CodingDirectoryData,
  CodingEntry,
  CodingGroup,
} from "@/shared/lib/computers";
import { dayLabel, durationLabel, isToday, timeOfDay } from "@/shared/lib/format";
import { createHistoryDialog } from "@/shared/lib/navigation";
import DialogShell from "@/shared/ui/DialogShell";
import Icon from "@/shared/ui/Icon";
import { LoadingState } from "@/shared/ui/Spinner";
import "./CodingDirectory.css";

export interface CodingDirectoryProps {
  directory: CodingDirectoryData;
  mode: "browse" | "switch";
  /** The conversation the reader is currently on, so its row is marked. */
  selectedKey?: string | null;
  /** Whether this is a group chat: the row then names and shows its Bot. */
  group: boolean;
  botPicture?: (botId: string) => BotPicture | null | undefined;
  loading?: boolean;
  failure?: "offline" | "denied" | null;
  onRetry?: () => void;
  /** Whether the Space holds older ended processes than the rows shown. */
  hasEarlier?: boolean;
  /** Whether a read for older ended processes is in flight. */
  loadingEarlier?: boolean;
  /** Reads the next older page of ended processes. */
  onLoadEarlier?: () => void;
  onSelect: (entry: CodingEntry) => void;
  onClose: () => void;
  restoreFocus?: HTMLElement | null | (() => HTMLElement | undefined);
  /** Phones give this modal one history step so system Back closes just it. */
  mobile?: boolean;
  /** The host asks this layer to step back over its own history entry. */
  closing?: boolean;
}

type Section = "active" | "ended";

interface FrozenGroup {
  key: string;
  entryKeys: string[];
  title: string | null;
  commonTitle: string | null;
}

interface ViewGroup {
  /** Stable token: the row keys of a group never change while the list is open. */
  token: string;
  key: string;
  title: string | null;
  commonTitle: string | null;
  entryKeys: string[];
}

interface DirectoryView {
  tokens: string[];
  headings: Map<string, string>;
}

function endedTime(ms: number): string | null {
  const date = new Date(ms);
  if (Number.isNaN(date.getTime())) return null;
  const iso = date.toISOString();
  const time = timeOfDay(iso);
  if (time === "") return null;
  return isToday(date) ? time : `${dayLabel(iso, locale())} · ${time}`;
}

function statusText(entry: CodingEntry, now: number): string {
  if (entry.status === "running") {
    if (entry.focusStartedAt === null) return t("chat.coding.running");
    return t("chat.coding.runningFor", {
      duration: durationLabel(Math.max(0, now - entry.focusStartedAt)),
    });
  }
  if (entry.endedAt === null) return t("chat.coding.ended");
  const time = endedTime(entry.endedAt);
  return time === null ? t("chat.coding.ended") : t("chat.coding.endedAt", { time });
}

// One row: the Bot's picture only in a group, the work name, the one line that
// names the tool and the state, and a mark that tells selection from a plain
// row by shape as well as fill.
function CodingDirectoryRow(props: {
  rowKey: string;
  entry: () => CodingEntry | undefined;
  selectedKey?: string | null;
  group: boolean;
  now: number;
  botPicture?: (botId: string) => BotPicture | null | undefined;
  onSelect: (entry: CodingEntry) => void;
  registerRow: (key: string, element: HTMLButtonElement) => void;
  unregisterRow: (key: string, element: HTMLButtonElement) => void;
}) {
  let button: HTMLButtonElement | undefined;
  onCleanup(() => {
    if (button !== undefined) props.unregisterRow(props.rowKey, button);
  });

  return (
    <Show when={props.entry()}>
      {(entry) => {
        const selected = () =>
          props.selectedKey === props.rowKey || props.selectedKey === entry().key;
        const status = () => statusText(entry(), props.now);
        const ariaLabel = () => {
          const current = entry();
          const parts = [current.title];
          if (props.group && current.botName !== null) parts.push(current.botName);
          parts.push(current.toolLabel, status());
          if (selected()) parts.push(t("chat.coding.selected"));
          return parts.join(", ");
        };
        return (
          <button
            type="button"
            class="coding-dir__row"
            ref={(element) => {
              button = element;
              props.registerRow(props.rowKey, element);
            }}
            data-coding-key={props.rowKey}
            aria-current={selected() ? "true" : undefined}
            aria-label={ariaLabel()}
            onClick={() => props.onSelect(entry())}
          >
            <Show when={props.group}>
              <BotAvatar
                class="coding-dir__avatar"
                name={entry().botName ?? entry().toolLabel}
                picture={props.botPicture?.(entry().bot)}
                size="md"
              />
            </Show>
            <span class="coding-dir__copy">
              <span class="coding-dir__title">{entry().title}</span>
              <span class="coding-dir__sub">
                <Show when={props.group && entry().botName !== null}>
                  <span class="coding-dir__bot">{entry().botName}</span>
                  {" · "}
                </Show>
                <span class="coding-dir__tool">{entry().toolLabel}</span>
                {" · "}
                <span class="coding-dir__status">{status()}</span>
              </span>
            </span>
            <Icon
              name={selected() ? "check" : "chevron-right"}
              size="sm"
              class="coding-dir__mark"
            />
          </button>
        );
      }}
    </Show>
  );
}

function DirectoryToken(props: {
  token: string;
  view: () => DirectoryView;
  rowEntry: () => Map<string, CodingEntry>;
  selectedKey?: string | null;
  group: boolean;
  now: number;
  historyOpen: boolean;
  botPicture?: (botId: string) => BotPicture | null | undefined;
  onSelect: (entry: CodingEntry) => void;
  onToggleHistory: () => void;
  registerRow: (key: string, element: HTMLButtonElement) => void;
  unregisterRow: (key: string, element: HTMLButtonElement) => void;
}) {
  const kind = () =>
    props.token === "fold" ? "fold" : props.token.startsWith("h:") ? "heading" : "row";
  return (
    <Show
      when={kind() === "fold"}
      fallback={
        <Show
          when={kind() === "heading"}
          fallback={
            <CodingDirectoryRow
              rowKey={props.token.slice("row:".length)}
              entry={() => props.rowEntry().get(props.token.slice("row:".length))}
              selectedKey={props.selectedKey}
              group={props.group}
              now={props.now}
              botPicture={props.botPicture}
              onSelect={props.onSelect}
              registerRow={props.registerRow}
              unregisterRow={props.unregisterRow}
            />
          }
        >
          <h3 class="coding-dir__group-title">{props.view().headings.get(props.token) ?? ""}</h3>
        </Show>
      }
    >
      <button
        type="button"
        class="coding-dir__fold"
        aria-expanded={props.historyOpen ? "true" : "false"}
        onClick={() => props.onToggleHistory()}
      >
        <Icon
          name={props.historyOpen ? "chevron-up" : "chevron-down"}
          size="sm"
          class="coding-dir__fold-icon"
        />
        <span>{t("chat.coding.recentEnded")}</span>
      </button>
    </Show>
  );
}

export default function CodingDirectory(props: CodingDirectoryProps): JSX.Element {
  // Freeze the opening layout. The row keys of each section and group stay in
  // this order for as long as the modal lives; only a fresh mount re-sorts.
  const opening = untrack(() => ({
    directory: props.directory,
    group: props.group,
    selectedKey: props.selectedKey,
    mode: props.mode,
  }));
  const initial = opening.directory;
  const frozenGroups: FrozenGroup[] = initial.groups.map((group) => ({
    key: group.key,
    entryKeys: group.entries.map((entry) => entry.key),
    title: group.title,
    commonTitle: group.commonTitle,
  }));
  const frozenEndedKeys = initial.ended.map((entry) => entry.key);
  const frozenKeys = new Set<string>([
    ...frozenGroups.flatMap((group) => group.entryKeys),
    ...frozenEndedKeys,
  ]);
  // Remember each frozen entry's focus turn so a late `agent_session_id`
  // merge that re-roots `entry.key` keeps the row in place instead of lifting
  // it out from under the reader while the list is open.
  const frozenTurns = new Map<string, { computer: string; sessionId: string }>();
  for (const entry of initial.entries) {
    frozenTurns.set(entry.key, { computer: entry.computer, sessionId: entry.focusTurnId });
  }
  const splitScope =
    opening.group && initial.scope.thread == null && initial.scope.originMessage == null;

  const sections = new Map<string, Section>();
  const arrivals = new Map<string, number>();
  const arrivalGroups = new Map<
    string,
    { key: string; title: string | null; commonTitle: string | null }
  >();
  let nextArrival = 0;
  for (const group of initial.groups) {
    for (const entry of group.entries) {
      sections.set(entry.key, "active");
      arrivals.set(entry.key, nextArrival++);
      arrivalGroups.set(entry.key, {
        key: group.key,
        title: group.title,
        commonTitle: group.commonTitle,
      });
    }
  }
  for (const entry of initial.ended) {
    sections.set(entry.key, "ended");
    arrivals.set(entry.key, nextArrival++);
  }

  const initialSelected = opening.selectedKey
    ? initial.entries.find((entry) => entry.key === opening.selectedKey)
    : undefined;
  const [historyOpen, setHistoryOpen] = createSignal(
    initial.historyOpenByDefault ||
      (opening.mode === "switch" && initialSelected?.status === "ended"),
  );
  let userToggledHistory = false;
  let initialEntriesEmpty = initial.entries.length === 0;
  createEffect(
    () => ({
      count: props.directory.entries.length,
      openByDefault: props.directory.historyOpenByDefault,
    }),
    ({ count, openByDefault }) => {
      if (!initialEntriesEmpty || count === 0) return;
      initialEntriesEmpty = false;
      if (!userToggledHistory && openByDefault) setHistoryOpen(true);
    },
  );
  const [now, setNow] = createSignal(Date.now());

  // Choosing a row in the switch picker replaces the reader underneath and
  // closes the picker: the picker's history step steps back first, then the
  // reader swaps. A browse directory stays under the reader it opens.
  let pendingSelection: CodingEntry | null = null;
  const dialog = createHistoryDialog({
    isMobile: () => props.mobile === true,
    key: props.mode === "switch" ? "CodingSwitch" : "CodingDirectory",
    onClose: () => {
      const selection = pendingSelection;
      pendingSelection = null;
      if (selection !== null) props.onSelect(selection);
      else props.onClose();
    },
  });

  createEffect(
    () => props.closing === true,
    (closing) => {
      if (!closing) return;
      // A layer that never recorded a step has nothing to step back over; its
      // host is told directly so the unwind cannot stall.
      if (untrack(() => dialog.open())) untrack(() => dialog.close());
      else props.onClose();
    },
  );

  function choose(entry: CodingEntry) {
    // A picker that never took a history step has nothing to step back over;
    // its selection lands directly.
    if (props.mode !== "switch" || props.mobile !== true || !dialog.open()) {
      props.onSelect(entry);
      return;
    }
    pendingSelection = entry;
    dialog.close();
  }

  const rowResolution = createMemo(() => {
    const entries = props.directory.entries;
    const byKey = new Map(entries.map((entry) => [entry.key, entry] as const));
    const absorbed = new Set<string>();
    for (const [frozenKey, turn] of frozenTurns) {
      if (byKey.has(frozenKey)) continue;
      const merged = entries.find((entry) =>
        entry.turns.some(
          (candidate) =>
            candidate.computer === turn.computer && candidate.session_id === turn.sessionId,
        ),
      );
      if (merged !== undefined) {
        byKey.set(frozenKey, merged);
        if (!frozenKeys.has(merged.key)) absorbed.add(merged.key);
      }
    }
    return { byKey, absorbed };
  });
  const rowEntry = () => rowResolution().byKey;

  // The entries the Space still reports, in the frozen order. New keys append
  // to their section; vanished keys drop out immediately.
  const view = createMemo<DirectoryView>(() => {
    const directory = props.directory;
    const { byKey, absorbed } = rowResolution();
    const groupsByKey = new Map(directory.groups.map((group) => [group.key, group] as const));
    const groupOfEntry = new Map<string, CodingGroup>();
    for (const group of directory.groups) {
      for (const entry of group.entries) groupOfEntry.set(entry.key, group);
    }
    for (const entry of directory.entries) {
      if (sections.has(entry.key) || absorbed.has(entry.key)) continue;
      const section: Section = entry.status === "running" ? "active" : "ended";
      sections.set(entry.key, section);
      arrivals.set(entry.key, nextArrival++);
      if (section === "active") {
        const group = groupOfEntry.get(entry.key);
        arrivalGroups.set(
          entry.key,
          group
            ? { key: group.key, title: group.title, commonTitle: group.commonTitle }
            : { key: "", title: null, commonTitle: null },
        );
      }
    }

    const frozenView: ViewGroup[] = [];
    for (const frozen of frozenGroups) {
      const entryKeys = frozen.entryKeys.filter((key) => byKey.has(key));
      if (entryKeys.length === 0) continue;
      const current = groupsByKey.get(frozen.key);
      frozenView.push({
        token: `f:${frozen.key}`,
        key: frozen.key,
        title: current?.title ?? frozen.title,
        commonTitle: current?.commonTitle ?? frozen.commonTitle,
        entryKeys,
      });
    }

    const newActive = directory.entries
      .filter(
        (entry) =>
          !frozenKeys.has(entry.key) &&
          !absorbed.has(entry.key) &&
          sections.get(entry.key) === "active",
      )
      .sort((left, right) => (arrivals.get(left.key) ?? 0) - (arrivals.get(right.key) ?? 0));
    const extraGroups: ViewGroup[] = [];
    if (newActive.length > 0) {
      if (!splitScope) {
        let target = frozenView.find((group) => group.key === "");
        if (target === undefined) {
          const current = groupsByKey.get("");
          const firstNew = newActive[0];
          const meta = firstNew === undefined ? undefined : arrivalGroups.get(firstNew.key);
          target = {
            token: "f:",
            key: "",
            title: current?.title ?? meta?.title ?? null,
            commonTitle: current?.commonTitle ?? meta?.commonTitle ?? null,
            entryKeys: [],
          };
          frozenView.push(target);
        }
        for (const entry of newActive) target.entryKeys.push(entry.key);
      } else {
        for (const entry of newActive) {
          const meta = arrivalGroups.get(entry.key);
          const groupKey = meta?.key ?? "";
          // A row arriving in the section's last topic joins that group so
          // the section still ends with it and the topic keeps one heading.
          const last = extraGroups[extraGroups.length - 1] ?? frozenView[frozenView.length - 1];
          let target =
            last !== undefined && last.key === groupKey
              ? last
              : extraGroups.find((group) => group.key === groupKey);
          if (target === undefined) {
            const current = groupsByKey.get(groupKey);
            target = {
              token: `x:${groupKey}`,
              key: groupKey,
              title: current?.title ?? meta?.title ?? null,
              commonTitle: current?.commonTitle ?? meta?.commonTitle ?? null,
              entryKeys: [],
            };
            extraGroups.push(target);
          }
          target.entryKeys.push(entry.key);
        }
      }
    }
    const activeGroups = [...frozenView, ...extraGroups];

    const historyKeys: string[] = frozenEndedKeys.filter((key) => byKey.has(key));
    const newEnded = directory.entries
      .filter(
        (entry) =>
          !frozenKeys.has(entry.key) &&
          !absorbed.has(entry.key) &&
          sections.get(entry.key) === "ended",
      )
      .sort((left, right) => (arrivals.get(left.key) ?? 0) - (arrivals.get(right.key) ?? 0));
    for (const entry of newEnded) historyKeys.push(entry.key);

    const tokens: string[] = [];
    const headings = new Map<string, string>();
    for (const group of activeGroups) {
      let heading: string | null = null;
      if (group.title !== null && group.commonTitle !== null) {
        heading = group.commonTitle.startsWith(group.title)
          ? group.commonTitle
          : `${group.title} · ${group.commonTitle}`;
      } else {
        heading =
          group.title ?? group.commonTitle ?? (splitScope ? null : (directory.commonTitle ?? null));
      }
      if (heading !== null) {
        const token = `h:${group.token}`;
        headings.set(token, heading);
        tokens.push(token);
      }
      for (const key of group.entryKeys) tokens.push(`row:${key}`);
    }
    const hasActive = activeGroups.length > 0;
    const showFold = historyKeys.length > 0 && hasActive;
    if (showFold) tokens.push("fold");
    if (historyKeys.length > 0 && (!showFold || historyOpen())) {
      for (const key of historyKeys) tokens.push(`row:${key}`);
    }
    return { tokens, headings };
  });

  // The running clock only exists while some row still runs; an ended list
  // has nothing to count.
  createEffect(
    () => [...rowEntry().values()].some((entry) => entry.status === "running"),
    (running) => {
      if (!running) return;
      setNow(Date.now());
      const timer = window.setInterval(() => setNow(Date.now()), 1_000);
      return () => window.clearInterval(timer);
    },
  );

  const rowRefs = new Map<string, HTMLButtonElement>();
  const registerRow = (key: string, element: HTMLButtonElement) => {
    rowRefs.set(key, element);
  };
  const unregisterRow = (key: string, element: HTMLButtonElement) => {
    if (rowRefs.get(key) === element) rowRefs.delete(key);
  };

  const focusSelected = (): HTMLElement | undefined => {
    const key = props.selectedKey;
    if (key === null || key === undefined) return undefined;
    const row = rowRefs.get(key);
    return row?.isConnected === true ? row : undefined;
  };

  onSettled(() => {
    dialog.show();
    const key = props.selectedKey;
    if (key === null || key === undefined) return;
    queueMicrotask(() => {
      const row = rowRefs.get(key);
      if (row?.isConnected === true && typeof row.scrollIntoView === "function") {
        row.scrollIntoView({ block: "nearest" });
      }
    });
  });

  // A local directory names its own scope instead of repeating it as a
  // heading: the topic's title, or the source Message's preview when only one
  // conversation answers it. Only the whole-group directory is titled by its
  // active presence.
  const title = () => {
    if (props.mode === "switch") return t("chat.coding.switch");
    const directory = props.directory;
    const scope = directory.scope;
    if (scope.thread != null) {
      return directory.entries[0]?.threadTitle ?? t("chat.coding.topicFallback");
    }
    if (scope.originMessage != null) {
      if (directory.originTitle !== null) return directory.originTitle;
      const entries = directory.entries;
      if (entries.length === 1 && entries[0] !== undefined) return entries[0].title;
      return directory.title === "coding.directory"
        ? t("chat.coding.entry")
        : t("chat.coding.recent");
    }
    return t(
      directory.title === "coding.directory" ? "chat.coding.directory" : "chat.coding.recent",
    );
  };
  const denied = () => props.failure === "denied";
  const offline = () => props.failure === "offline";
  const entryCount = () => props.directory.entries.length;
  const loadingFirst = () => !denied() && props.loading === true && entryCount() === 0;

  return (
    <DialogShell
      size="lg"
      class="coding-dir"
      title={title()}
      closeLabel={t("common.close")}
      bodyClass="coding-dir__body"
      inertSiblings
      onClose={() => dialog.close()}
      restoreFocus={props.restoreFocus}
      initialFocus={focusSelected}
    >
      <Show when={denied()}>
        <p class="coding-dir__empty" role="status">
          {t("chat.coding.denied")}
        </p>
      </Show>
      <Show when={!denied()}>
        <Show when={loadingFirst()}>
          <LoadingState label={t("common.loading")} />
        </Show>
        <Show when={!loadingFirst()}>
          <Show when={offline()}>
            <div class="coding-dir__notice">
              <p class="coding-dir__notice-text" role="status">
                {t("chat.coding.offline")}
              </p>
              <Show when={props.onRetry}>
                <button type="button" class="coding-dir__retry" onClick={() => props.onRetry?.()}>
                  {t("chat.coding.retry")}
                </button>
              </Show>
            </div>
          </Show>
          <Show when={entryCount() > 0}>
            <div class="coding-dir__list">
              <For each={view().tokens}>
                {(token) => (
                  <DirectoryToken
                    token={token}
                    view={view}
                    rowEntry={rowEntry}
                    selectedKey={props.selectedKey}
                    group={props.group}
                    now={now()}
                    historyOpen={historyOpen()}
                    botPicture={props.botPicture}
                    onSelect={choose}
                    onToggleHistory={() => {
                      userToggledHistory = true;
                      setHistoryOpen((open) => !open);
                    }}
                    registerRow={registerRow}
                    unregisterRow={unregisterRow}
                  />
                )}
              </For>
            </div>
          </Show>
          <Show when={props.hasEarlier === true && props.onLoadEarlier !== undefined}>
            <div class="coding-dir__earlier">
              <button
                type="button"
                class="coding-dir__load-earlier"
                disabled={props.loadingEarlier === true}
                aria-busy={props.loadingEarlier === true ? "true" : "false"}
                onClick={() => props.onLoadEarlier?.()}
              >
                {props.loadingEarlier === true
                  ? t("common.working")
                  : t("chat.coding.loadEarlier")}
              </button>
            </div>
          </Show>
          <Show when={entryCount() === 0 && !offline()}>
            <p class="coding-dir__empty" role="status">
              {t("chat.coding.empty")}
            </p>
          </Show>
        </Show>
      </Show>
    </DialogShell>
  );
}
