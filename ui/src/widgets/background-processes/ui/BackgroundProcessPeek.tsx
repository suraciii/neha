// One Computer's background processes as a summary row that opens a floating
// card: the Computer's identity and live state on top, its running processes
// first, and the recently ended ones folded under their count. The card owns
// no read: the panel hands it the Computer's sessions, and the row actions ask
// the panel to read again.

import {
  createEffect,
  createMemo,
  createSignal,
  createUniqueId,
  For,
  Show,
  untrack,
} from "solid-js";
import type { Commands } from "@/shared/api";
import { t } from "@/shared/i18n";
import {
  type BackgroundProcessItem,
  listedProcesses,
  processBotName,
  processConversationName,
  processCwd,
  processDetail,
  processTitle,
  resolveCodingAgent,
} from "@/shared/lib/computers";
import { createNarrowViewport } from "@/shared/lib/interaction";
import { createHistoryDialog } from "@/shared/lib/navigation";
import Badge from "@/shared/ui/Badge";
import DialogShell from "@/shared/ui/DialogShell";
import Icon from "@/shared/ui/Icon";
import Spinner from "@/shared/ui/Spinner";
import {
  createProcessClock,
  ProcessActions,
  ProcessCwd,
  ProcessSessionRef,
  type ProcessStopHandle,
} from "./BackgroundProcesses";
import CodingConversationView from "./CodingConversationView";
import "./BackgroundProcessPeek.css";

// The mark before an ended row: an alert for the exit code a reader looks
// for, a check for a clean end, and a dash when the process ended without one.
function endedMark(item: BackgroundProcessItem): "check" | "alert" | "minus" {
  if (item.exit_code === undefined) return "minus";
  return item.exit_code === 0 ? "check" : "alert";
}

// One row of the card: a disclosure cell with the process's mark, name, and
// time or exit code, and the directory, session, and Stop parts the Activity
// panel shows, once the reader opens it.
export function BackgroundProcessPeekRow(props: {
  item: BackgroundProcessItem;
  commands: Commands;
  now: number;
  onChanged: () => void;
  expanded: boolean;
  onToggle: () => void;
  onHandle?: (handle: ProcessStopHandle) => void;
  onOpenConversation?: (item: BackgroundProcessItem, opener?: HTMLButtonElement) => void;
}) {
  const detailId = createUniqueId();
  const running = () => props.item.status === "running";
  const failed = () => endedMark(props.item) === "alert";
  // A running row names how long it has been up; an ended one its exit code,
  // or only that it ended when the Computer reported none.
  const hint = () =>
    props.item.can_inspect
      ? (processDetail(props.item, props.now) ?? (running() ? null : t("chat.processes.exited")))
      : null;
  const agent = createMemo(() => resolveCodingAgent(props.item));
  const attribution = () => {
    const bot = processBotName(props.item);
    const conversation = processConversationName(props.item);
    if (bot === null && conversation === null) return null;
    return { bot, conversation };
  };
  // A row with nothing to show or do opens nothing: it is a plain line with no
  // disclosure, so the chevron never promises details that are not there.
  const hasDetails = () =>
    agent() !== null || processCwd(props.item) !== null || (props.item.can_stop && running());

  // What a row says whether or not it opens: its mark, its name, and its time.
  const cell = () => (
    <>
      <span
        class={`process-peek__mark${failed() ? " process-peek__mark--danger" : ""}`}
        aria-hidden="true"
      >
        <Show when={running()} fallback={<Icon name={endedMark(props.item)} size="sm" />}>
          <Spinner size="sm" />
        </Show>
      </span>
      <Show when={running()}>
        <span class="sr-only">{t("chat.processes.running")}</span>
      </Show>
      <span class="process-peek__text">
        <span class="process-peek__title">{processTitle(props.item)}</span>
        <Show when={attribution()}>
          {(known) => (
            <span class="process-peek__attribution">
              <Show when={known().bot}>
                {(bot) => <span class="process-peek__bot">{bot()}</span>}
              </Show>
              <Show when={known().bot && known().conversation}>
                <span class="process-peek__attribution-sep" aria-hidden="true">
                  ·
                </span>
              </Show>
              <Show when={known().conversation}>
                {(conversation) => <span class="process-peek__conversation">{conversation()}</span>}
              </Show>
            </span>
          )}
        </Show>
      </span>
      <span class={`process-peek__time${failed() ? " process-peek__time--danger" : ""}`}>
        {hint()}
      </span>
    </>
  );

  return (
    <div
      class={`process-peek-row${running() ? "" : " process-peek-row--ended"}`}
      data-session={props.item.session_id}
    >
      <Show
        when={props.item.can_inspect}
        fallback={
          <div class="process-peek__cell process-peek__cell--static">
            {cell()}
            <Show when={props.item.can_stop && running()}>
              <ProcessActions
                item={props.item}
                commands={props.commands}
                onChanged={props.onChanged}
                onHandle={props.onHandle}
              />
            </Show>
          </div>
        }
      >
        <Show
          when={hasDetails()}
          fallback={<div class="process-peek__cell process-peek__cell--static">{cell()}</div>}
        >
          <button
            type="button"
            class="process-peek__cell"
            aria-expanded={props.expanded ? "true" : "false"}
            aria-controls={props.expanded ? detailId : undefined}
            onClick={props.onToggle}
          >
            {cell()}
            <Icon
              name={props.expanded ? "chevron-up" : "chevron-down"}
              size="sm"
              class="process-peek__chev"
            />
          </button>
        </Show>
      </Show>
      <Show when={props.item.can_inspect && hasDetails() && props.expanded}>
        <div class="process-peek__child" id={detailId}>
          <Show when={agent()}>
            {(known) => (
              <div class="process-peek__fact">
                <span class="process-peek__fact-label">{t("chat.processes.tool")}</span>
                <Badge tone="subtle">{known().tool}</Badge>
              </div>
            )}
          </Show>
          <ProcessCwd item={props.item} />
          <ProcessSessionRef agent={agent()} />
          <ProcessActions
            item={props.item}
            commands={props.commands}
            onChanged={props.onChanged}
            onHandle={props.onHandle}
            onOpenConversation={props.onOpenConversation}
          />
        </div>
      </Show>
    </div>
  );
}

export function BackgroundProcessPeek(props: {
  items: BackgroundProcessItem[];
  commands: Commands;
  onChanged: () => void;
  computer: string;
  computerName: string;
  stateLabel: string;
  online: boolean;
  /** The Computer's current background-process limit, when its daemon reported one. */
  limit?: number | null;
  /** Opens Settings at this Computer's limit row; only an editable Local owner passes it. */
  onAdjustLimit?: () => void;
}) {
  const narrow = createNarrowViewport();
  // One row is open at a time, named by its session; a session that leaves the
  // list takes the choice with it, since no row answers to it any more.
  const [expanded, setExpanded] = createSignal<string | null>(null);
  const [historyOpen, setHistoryOpen] = createSignal(false);
  const [conversation, setConversation] = createSignal<BackgroundProcessItem | null>(null);
  let trigger: HTMLButtonElement | undefined;
  // The card's own panel: while the card is open the page beneath it is inert,
  // so a focus restore that cannot reach its row returns here instead.
  let panel: HTMLElement | undefined;
  // The row control that opened the conversation, so stepping back puts the
  // keyboard on the button the reader pressed.
  let opener: HTMLButtonElement | undefined;
  // The Stop confirmation on screen, if any. Escape and a phone's Back undo it
  // before they close the card; a handle whose row closed reports nothing.
  let armed: ProcessStopHandle | undefined;

  // Whether Escape or a phone's Back stops at the confirmation instead of
  // closing the card: an armed Stop is undone first, and a stop in flight
  // holds the card open under it.
  function holdForStop(): boolean {
    if (!armed?.armed()) return false;
    if (!armed.busy()) armed.disarm();
    return true;
  }

  // A Back that would leave the card first gives up the conversation opened
  // over it: the card and its rows stay, and its step goes back.
  function holdForConversation(): boolean {
    if (conversation() === null) return holdForStop();
    setConversation(null);
    return true;
  }

  const dialog = createHistoryDialog({
    isMobile: narrow,
    key: "ProcessPeek",
    // A Back that stopped at the conversation or the confirmation is
    // consumed: the card's step is put back and the card stays open.
    onBack: holdForConversation,
  });
  const open = dialog.open;
  const rows = createMemo(() =>
    listedProcesses(props.items.filter((item) => item.computer === props.computer)),
  );
  const running = createMemo(() => rows().filter((item) => item.status === "running"));
  const ended = createMemo(() => rows().filter((item) => item.status !== "running"));
  const openId = () => {
    const id = expanded();
    return id !== null && rows().some((item) => item.session_id === id) ? id : null;
  };
  const now = createProcessClock(
    () => (open() ? running() : []),
    () => open(),
  );

  // Another machine, or a list that ran empty, closes the card over what it
  // described: no row, fold, or confirmation of the old Computer carries over.
  createEffect(
    () => props.computer,
    () => {
      untrack(() => dialog.leave());
      setExpanded(null);
      setHistoryOpen(false);
      setConversation(null);
      opener = undefined;
    },
  );
  createEffect(
    () => open() && rows().length === 0,
    (empty) => {
      if (empty) untrack(() => dialog.close());
    },
  );
  // A closed card owns nothing: the conversation it was showing goes with it,
  // whichever path closed the card, so opening it again never resurrects it.
  createEffect(
    () => open(),
    (isOpen) => {
      if (isOpen) return;
      setConversation(null);
      opener = undefined;
    },
  );
  // With nothing running, the ended rows are the card's whole content: they
  // open on their own when the card opens and again when the last one ends.
  createEffect(
    () => (open() ? running().length : -1),
    (count) => {
      if (count === 0) setHistoryOpen(true);
    },
  );

  function show() {
    // A fresh opening starts from the overview, not the row or the
    // conversation left open before: a card closed under an open conversation
    // must not bring that conversation back with it.
    setExpanded(null);
    setHistoryOpen(running().length === 0);
    setConversation(null);
    opener = undefined;
    dialog.show();
  }

  const limit = () => (typeof props.limit === "number" ? props.limit : null);
  const full = () => {
    const current = limit();
    return current !== null && running().length >= current;
  };
  const reading = () => {
    const current = limit();
    if (current !== null) {
      return t("chat.processes.peek.runningOfLimit", {
        running: running().length,
        limit: current,
      });
    }
    return running().length > 0
      ? t("chat.processes.peek.running", { count: running().length })
      : null;
  };
  const summary = () => reading() ?? t("chat.processes.peek.endedOnly");
  // Written as JSX props rather than a spread object so each row keeps reading
  // the open row and the clock reactively.
  const renderRow = (item: BackgroundProcessItem) => (
    <BackgroundProcessPeekRow
      item={item}
      commands={props.commands}
      now={now()}
      onChanged={props.onChanged}
      expanded={openId() === item.session_id}
      onToggle={() => setExpanded(openId() === item.session_id ? null : item.session_id)}
      onHandle={(handle) => {
        armed = handle;
      }}
      onOpenConversation={(item, button) => {
        opener = button;
        setConversation(item);
      }}
    />
  );

  return (
    <>
      <Show when={rows().length > 0}>
        <button
          type="button"
          class="process-peek"
          ref={trigger}
          aria-haspopup="dialog"
          aria-expanded={open() ? "true" : "false"}
          onClick={show}
        >
          <Icon name="terminal" size="sm" />
          <span class="process-peek__label">{t("chat.processes.title")}</span>
          <span class="process-peek__edge">{summary()}</span>
          <Icon name="chevron-right" size="sm" />
        </button>
        <Show when={open()}>
          <DialogShell
            title={t("chat.processes.title")}
            closeLabel={t("common.close")}
            size="md"
            class="process-peek__dialog"
            inertSiblings
            // Escape closes the card only once no Stop confirmation holds it.
            onEscape={() => !holdForStop()}
            onClose={() => dialog.close()}
            restoreFocus={() => trigger}
          >
            <div
              class="process-peek__machine"
              ref={(element) => {
                panel = element;
              }}
              tabindex="-1"
            >
              <span class="process-peek__machine-name">
                <Icon name="monitor" size="sm" />
                {props.computerName}
                <Show when={!full()}>
                  <span class="process-peek__machine-fact">
                    <span
                      class={`process-peek__dot${props.online ? " process-peek__dot--online" : ""}`}
                      aria-hidden="true"
                    />
                    {props.stateLabel}
                  </span>
                </Show>
              </span>
              <Show
                when={full()}
                fallback={
                  <Show when={reading()}>
                    {(value) => <span class="process-peek__machine-reading">{value()}</span>}
                  </Show>
                }
              >
                <span class="process-peek__machine-fact">
                  <span
                    class={`process-peek__dot${props.online ? " process-peek__dot--online" : ""}`}
                    aria-hidden="true"
                  />
                  {props.stateLabel}
                </span>
              </Show>
            </div>
            <Show when={full()}>
              <div class="process-peek__notice" role="status">
                <Icon name="info" size="sm" />
                <div class="process-peek__notice-body">
                  <span>
                    {t("chat.processes.fullNotice", {
                      running: running().length,
                      limit: limit() ?? 0,
                    })}
                  </span>
                  <Show when={props.onAdjustLimit}>
                    <button
                      type="button"
                      class="process-peek__adjust"
                      onClick={() => {
                        dialog.close();
                        props.onAdjustLimit?.();
                      }}
                    >
                      {t("chat.processes.adjustLimit")}
                      <Icon name="chevron-right" size="sm" />
                    </button>
                  </Show>
                </div>
              </div>
            </Show>
            <For each={running()}>{renderRow}</For>
            <Show when={ended().length > 0}>
              <button
                type="button"
                class="process-peek__fold"
                aria-expanded={historyOpen() ? "true" : "false"}
                onClick={() => setHistoryOpen((value) => !value)}
              >
                <Icon name={historyOpen() ? "chevron-up" : "chevron-down"} size="sm" />
                {t("chat.processes.peek.endedOnly")}
              </button>
              <Show when={historyOpen()}>
                <For each={ended()}>{renderRow}</For>
              </Show>
            </Show>
          </DialogShell>
          <Show when={conversation()} keyed>
            {(item) => (
              <CodingConversationView
                commands={props.commands}
                computer={item.computer}
                sessionId={item.session_id}
                seed={item}
                computerName={props.computerName}
                hasParent
                onChanged={props.onChanged}
                onBack={() => setConversation(null)}
                onClose={() => {
                  setConversation(null);
                  dialog.close();
                }}
                restoreFocus={() =>
                  opener?.isConnected ? opener : panel?.isConnected ? panel : trigger
                }
              />
            )}
          </Show>
        </Show>
      </Show>
      {/* An idle Computer whose limit is known keeps one quiet reading line
          without a button, arrow, or empty card; an old daemon stays quiet. */}
      <Show when={rows().length === 0 && limit() !== null && props.online}>
        <div class="process-peek process-peek--empty">
          <Icon name="terminal" size="sm" />
          <span class="process-peek__label">{t("chat.processes.title")}</span>
          <span class="process-peek__edge">{reading()}</span>
        </div>
      </Show>
    </>
  );
}
