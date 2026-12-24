// The background processes a reader may see, rendered twice: the Activity
// panel's list of running and recently ended processes, and the Chat header's
// quiet pill for the Conversation's running ones. Both read the same row
// shape, and the per-Computer peek folds the same parts behind a disclosure,
// so a process names and reports itself the same way wherever it appears.

import {
  createEffect,
  createMemo,
  createSignal,
  createUniqueId,
  For,
  onCleanup,
  Show,
} from "solid-js";
import type { Commands } from "@/shared/api";
import { t } from "@/shared/i18n";
import {
  type CodingAgentMeta,
  codingAgentKind,
  createProcessList,
  listedProcesses,
  type ProcessSessionItem,
  processCwd,
  processDetail,
  processTitle,
  resolveCodingAgent,
  shortSession,
} from "@/shared/lib/computers";
import Badge from "@/shared/ui/Badge";
import Button from "@/shared/ui/Button";
import CopyButton from "@/shared/ui/CopyButton";
import Icon from "@/shared/ui/Icon";
import Popover from "@/shared/ui/Popover";
import { TooltipPopover, useTooltip } from "@/shared/ui/Tooltip";
import "./BackgroundProcesses.css";
import CodingConversationView, { ViewConversationButton } from "./CodingConversationView";

// The running clock ticks every second while a process is fresh or a reader is
// watching it up close, and settles to a quieter step once only long runs stay.
const PROCESS_CLOCK_FAST_MS = 1_000;
const PROCESS_CLOCK_SLOW_MS = 15_000;
const PROCESS_CLOCK_FRESH_MS = 60_000;

// A running process reports how long it has been up, so the row's words must
// move on their own. One self-scheduling timeout serves a whole list and only
// runs while a process is running; an ended list has nothing to count.
export function createProcessClock(running: () => ProcessSessionItem[], focused: () => boolean) {
  const [now, setNow] = createSignal(Date.now());
  createEffect(
    () => {
      const items = running();
      return {
        count: items.length,
        focused: focused(),
        started: items.map((item) => {
          if (item.started_at === undefined) return Number.NaN;
          const parsed = Date.parse(item.started_at);
          return Number.isNaN(parsed) ? Number.NaN : parsed;
        }),
      };
    },
    ({ count, focused: focusedNow, started }) => {
      let timer: ReturnType<typeof setTimeout> | undefined;
      let stopped = false;
      const schedule = () => {
        if (stopped) return;
        const current = Date.now();
        setNow(current);
        if (count === 0) return;
        const fast =
          focusedNow ||
          started.some((at) => Number.isFinite(at) && current - at < PROCESS_CLOCK_FRESH_MS);
        timer = setTimeout(schedule, fast ? PROCESS_CLOCK_FAST_MS : PROCESS_CLOCK_SLOW_MS);
      };
      schedule();
      return () => {
        stopped = true;
        if (timer !== undefined) clearTimeout(timer);
      };
    },
  );
  return now;
}

function ProcessMeta(props: { item: ProcessSessionItem; now: number }) {
  const detail = () => processDetail(props.item, props.now);
  return (
    <span class="process-meta">
      <span class={props.item.status === "running" ? "process-run" : "process-exit"}>
        {t(props.item.status === "running" ? "chat.processes.running" : "chat.processes.exited")}
      </span>
      <Show when={detail()}>
        {(text) => (
          <>
            <span class="process-sep" aria-hidden="true">
              ·
            </span>
            <span class="process-detail">{text()}</span>
          </>
        )}
      </Show>
    </span>
  );
}

// One compact icon-only copy control for a working directory or session
// reference. Success and failure both read through the button's label and live
// status region so an icon-only press is never silent to assistive tech.
function ProcessCopyButton(props: { value: string; label: string }) {
  return (
    <CopyButton
      class="process-copy"
      size="sm"
      value={props.value}
      label={props.label}
      copiedLabel={t("chat.processes.copied")}
      failedLabel={t("chat.message.copyFailed")}
    />
  );
}

// What a host surface reads to arbitrate its own Escape or a phone's Back
// around an armed Stop. A handle outlives its control only as a stale
// reference: once the control unmounts it reports neither armed nor busy.
export interface ProcessStopHandle {
  armed(): boolean;
  busy(): boolean;
  disarm(): void;
}

// The one Stop control a row offers. Every surface arms it first: the list
// stays open beside the process it would change, and a second press confirms.
// While armed, Escape disarms the focused control without closing the surface
// it sits in; closing that surface unmounts the control and disarms it too.
function ProcessStop(props: {
  item: ProcessSessionItem;
  commands: Commands;
  onChanged: () => void;
  /** Receives the control's handle once, for a host that steps back on Escape. */
  onHandle?: (handle: ProcessStopHandle) => void;
}) {
  const [confirming, setConfirming] = createSignal(false);
  const [stopping, setStopping] = createSignal(false);
  const [failed, setFailed] = createSignal(false);
  const name = () => processTitle(props.item);
  let trigger: HTMLButtonElement | undefined;
  let cancelButton: HTMLButtonElement | undefined;
  let confirmButton: HTMLButtonElement | undefined;
  let restoreFocus = false;
  let mounted = true;
  onCleanup(() => {
    mounted = false;
  });

  function focusSoon(target: HTMLButtonElement | undefined) {
    queueMicrotask(() => {
      if (target?.isConnected && !target.disabled) target.focus();
    });
  }

  // A disarm restores the trigger only while the keyboard still belongs to
  // this confirmation. If the reader moved elsewhere while a stop was in
  // flight, their new focus stays where they put it.
  function ownsFocus(): boolean {
    const active = document.activeElement;
    return (
      active === null ||
      active === document.body ||
      active === confirmButton ||
      active === cancelButton ||
      active === trigger
    );
  }

  function disarm() {
    if (!confirming()) return;
    restoreFocus = ownsFocus();
    setConfirming(false);
    setFailed(false);
  }

  createEffect(
    () => confirming(),
    (armed, previous) => {
      // Arming replaces the pressed Stop with Cancel and Confirm. Move the
      // keyboard to Cancel so Escape belongs to this confirmation and the
      // rest of the surface keeps its own Escape behavior.
      if (armed && previous === false) focusSoon(cancelButton);
      // Disarming puts the keyboard back on the Stop control it replaced.
      if (!armed && previous === true) {
        if (restoreFocus) focusSoon(trigger);
        restoreFocus = false;
      }
    },
  );

  createEffect(
    () => confirming(),
    (armed) => {
      if (!armed) return;
      const onEscape = (event: KeyboardEvent) => {
        if (event.key !== "Escape") return;
        const target = event.target;
        // Another row can hold an armed Stop at the same time. Only the
        // confirmation that owns the focused control answers Escape; every
        // other surface keeps its own.
        if (
          !(target instanceof Node) ||
          !(cancelButton?.contains(target) || confirmButton?.contains(target))
        ) {
          return;
        }
        event.preventDefault();
        event.stopImmediatePropagation();
        // A stop in flight is not cancelled by Escape, and the surface still
        // does not close under it.
        if (stopping()) return;
        disarm();
      };
      document.addEventListener("keydown", onEscape, true);
      return () => document.removeEventListener("keydown", onEscape, true);
    },
  );

  async function stop() {
    if (stopping()) return;
    setStopping(true);
    setFailed(false);
    try {
      await props.commands.command("process_session_stop", {
        computer: props.item.computer,
        session_id: props.item.session_id,
      });
      disarm();
      props.onChanged();
    } catch {
      setFailed(true);
    } finally {
      setStopping(false);
    }
  }

  props.onHandle?.({
    armed: () => mounted && confirming(),
    busy: () => mounted && stopping(),
    disarm: () => {
      if (mounted) disarm();
    },
  });

  return (
    <>
      <Show
        when={confirming()}
        fallback={
          <Button
            variant="link"
            ref={(element) => {
              trigger = element;
            }}
            class="process-stop"
            ariaLabel={t("chat.processes.stopAria", { name: name() })}
            disabled={stopping()}
            onClick={() => setConfirming(true)}
          >
            {stopping() ? t("chat.processes.stopping") : t("chat.processes.stop")}
          </Button>
        }
      >
        <Button
          variant="link"
          ref={(element) => {
            cancelButton = element;
          }}
          class="process-cancel"
          disabled={stopping()}
          onClick={() => disarm()}
        >
          {t("common.cancel")}
        </Button>
        <Button
          variant="link"
          ref={(element) => {
            confirmButton = element;
          }}
          class="process-confirm-stop"
          ariaLabel={t("chat.processes.stopAria", { name: name() })}
          disabled={stopping()}
          onClick={() => void stop()}
        >
          {stopping() ? t("chat.processes.stopping") : t("chat.processes.confirmStop")}
        </Button>
      </Show>
      <Show when={failed()}>
        <span class="process-error" role="alert">
          {t("chat.processes.stopFailed")}
        </span>
      </Show>
    </>
  );
}

// One row's session reference: the allowlisted identifier and its copy action.
export function ProcessSessionRef(props: { agent: CodingAgentMeta | null }) {
  return (
    <Show when={props.agent?.sessionId && props.agent.copyValue}>
      <div class="process-ref-row">
        <span class="process-ref mono" title={props.agent?.sessionId ?? undefined}>
          {t("chat.processes.sessionLabel", { id: props.agent?.sessionId ?? "" })}
        </span>
        <ProcessCopyButton
          value={props.agent?.copyValue ?? ""}
          label={t(
            props.agent?.copyKind === "session"
              ? "chat.processes.copySession"
              : "chat.processes.copyResume",
          )}
        />
      </div>
    </Show>
  );
}

// One row's working directory and its copy action: nothing for a process the
// reader may not inspect or that reported no directory.
export function ProcessCwd(props: { item: ProcessSessionItem }) {
  const path = () => processCwd(props.item);
  return (
    <Show when={path()}>
      {(cwd) => (
        <div class="process-cwd-row">
          <span class="process-cwd mono" title={props.item.cwd}>
            {cwd()}
          </span>
          <ProcessCopyButton value={props.item.cwd ?? ""} label={t("chat.processes.copyPath")} />
        </div>
      )}
    </Show>
  );
}

// One row's Stop control, offered only to a running process the reader may
// stop: an ended or unstoppable one gets no empty action bar.
export function ProcessActions(props: {
  item: ProcessSessionItem;
  commands: Commands;
  onChanged: () => void;
  onHandle?: (handle: ProcessStopHandle) => void;
  /** The row control that opened the conversation, so Back returns focus to it. */
  onOpenConversation?: (item: ProcessSessionItem, opener?: HTMLButtonElement) => void;
}) {
  const running = () => props.item.can_stop && props.item.status === "running";
  const canOpen = () =>
    props.onOpenConversation !== undefined &&
    props.item.can_inspect &&
    codingAgentKind(props.item) !== null;
  let entry: HTMLButtonElement | undefined;
  return (
    <Show when={running() || canOpen()}>
      <div class="process-actions">
        <Show when={canOpen()}>
          <ViewConversationButton
            ref={(element) => {
              entry = element;
            }}
            onClick={() => props.onOpenConversation?.(props.item, entry)}
          />
        </Show>
        <Show when={running()}>
          <ProcessStop
            item={props.item}
            commands={props.commands}
            onChanged={props.onChanged}
            onHandle={props.onHandle}
          />
        </Show>
      </div>
    </Show>
  );
}

// One process row shared by the Activity panel and the header popover. A
// Computer owner reading another User's process has no inspect fields, so the
// row shows only its resource line and Stop control.
function ProcessRow(props: {
  item: ProcessSessionItem;
  commands: Commands;
  now: number;
  onChanged: () => void;
  onOpenConversation?: (item: ProcessSessionItem) => void;
}) {
  const title = () => processTitle(props.item);
  const agent = createMemo(() => resolveCodingAgent(props.item));

  return (
    <div class="process-row" data-session={props.item.session_id}>
      <div class="process-head">
        <Show when={props.item.can_inspect && props.item.pty === true}>
          <Icon name="terminal" size="sm" class="process-icon" />
        </Show>
        <span
          class="process-name"
          title={
            props.item.can_inspect
              ? (props.item.label ?? props.item.command ?? shortSession(props.item.session_id))
              : undefined
          }
        >
          {title()}
        </span>
        <Show when={props.item.can_inspect && agent()}>
          {(known) => <Badge tone="subtle">{known().tool}</Badge>}
        </Show>
        <ProcessMeta item={props.item} now={props.now} />
      </div>
      <ProcessCwd item={props.item} />
      <Show when={props.item.can_inspect}>
        <ProcessSessionRef agent={agent()} />
      </Show>
      <ProcessActions
        item={props.item}
        commands={props.commands}
        onChanged={props.onChanged}
        onOpenConversation={props.onOpenConversation}
      />
    </div>
  );
}

// The Activity panel's section. It owns no read: the panel hands it the
// Computer's sessions, and the row actions ask the panel to read again.
export function BackgroundProcessSection(props: {
  items: ProcessSessionItem[];
  commands: Commands;
  onChanged: () => void;
}) {
  // The Activity panel and the Screen workbench can show this section at the
  // same time, so the heading id belongs to this instance, not the page.
  const titleId = createUniqueId();
  const [conversation, setConversation] = createSignal<ProcessSessionItem | null>(null);
  const rows = () => listedProcesses(props.items);
  const runningRows = () => rows().filter((item) => item.status === "running");
  const now = createProcessClock(runningRows, () => false);

  return (
    <>
      <Show when={rows().length > 0}>
        <section class="computer__processes" aria-labelledby={titleId}>
          <h3 class="computer__section" id={titleId}>
            {t("chat.processes.title")}
          </h3>
          <div class="process-list">
            <For each={rows()}>
              {(item) => (
                <ProcessRow
                  item={item}
                  commands={props.commands}
                  now={now()}
                  onChanged={props.onChanged}
                  onOpenConversation={setConversation}
                />
              )}
            </For>
          </div>
        </section>
      </Show>
      <Show when={conversation()} keyed>
        {(item) => (
          <CodingConversationView
            commands={props.commands}
            computer={item.computer}
            sessionId={item.session_id}
            seed={item}
            onChanged={props.onChanged}
            onClose={() => setConversation(null)}
          />
        )}
      </Show>
    </>
  );
}

// The Chat header's quiet pill: the Conversation's running processes as one
// terminal glyph and their count. It opens the same rows in one short list.
export function BackgroundProcessPill(props: {
  items: ProcessSessionItem[];
  commands: Commands;
  onOpen: () => void;
  onChanged: () => void;
  resetKey?: string;
  // A phone's overflow menu owns the trigger; the pill draws only its panel
  // under that anchor and leaves the open state to its owner.
  hideTrigger?: boolean;
  anchor?: HTMLElement;
  open?: boolean;
  onOpenChange?: (open: boolean) => void;
}) {
  const panelId = createUniqueId();
  const [localOpen, setLocalOpen] = createSignal(false);
  const [conversation, setConversation] = createSignal<ProcessSessionItem | null>(null);
  const open = () => (props.hideTrigger ? props.open === true : localOpen());
  const setOpen = (next: boolean) => {
    if (props.hideTrigger) props.onOpenChange?.(next);
    else setLocalOpen(next);
  };
  const [trigger, setTrigger] = createSignal<HTMLButtonElement>();
  const count = () => props.items.length;
  const running = () => props.items.filter((item) => item.status === "running");
  const label = () =>
    t(count() === 1 ? "chat.processes.count.one" : "chat.processes.count.other", {
      count: count(),
    });
  const tip = useTooltip({
    content: label,
    anchor: trigger,
    disabled: () => open() || Boolean(props.hideTrigger),
    describe: () => false,
    keyboardFocusOnly: true,
  });
  const now = createProcessClock(
    () => (open() ? running() : []),
    () => open(),
  );

  createEffect(
    () => count(),
    (current) => {
      if (current === 0) setOpen(false);
    },
  );
  const resetKeyValue = createMemo(() => props.resetKey);
  createEffect(resetKeyValue, () => {
    setOpen(false);
    // Another Chat's quick list must not hand this one the conversation that
    // was open over the list it replaced.
    setConversation(null);
  });

  // The Popover owns placement, Escape, and the outside press. Closing gives
  // the keyboard back to the trigger only while the panel holds it, so a press
  // on another control keeps the focus that control just took.
  function close() {
    const panel = document.getElementById(panelId);
    const restore = panel?.contains(document.activeElement) === true;
    setOpen(false);
    const target = props.hideTrigger ? props.anchor : trigger();
    if (restore) queueMicrotask(() => target?.focus());
  }

  // The reader asked for a conversation from inside the quick list. The list
  // closes first, then the reading dialog opens over the place it came from;
  // closing that dialog gives focus back to the pill's own trigger.
  function openConversation(item: ProcessSessionItem) {
    setOpen(false);
    setConversation(item);
  }

  return (
    <>
      <Show when={props.items.length > 0}>
        <Show when={!props.hideTrigger}>
          <div class="chat__processes-wrap">
            <button
              class="chat__processes"
              type="button"
              ref={setTrigger}
              aria-expanded={open() ? "true" : "false"}
              aria-controls={panelId}
              aria-label={label()}
              onMouseEnter={tip.onMouseEnter}
              onMouseLeave={tip.onMouseLeave}
              onPointerDown={tip.onPointerDown}
              onFocus={tip.onFocusIn}
              onBlur={tip.onFocusOut}
              onClick={() => {
                if (!open()) props.onOpen();
                setOpen(!open());
              }}
            >
              <Icon name="terminal" size="sm" />
              <span class="chat__processes-count" aria-hidden="true">
                {count()}
              </span>
            </button>
            <TooltipPopover
              anchor={trigger()}
              open={tip.open()}
              tooltipId={tip.tooltipId}
              content={label()}
              onClose={tip.hide}
            />
          </div>
        </Show>
        <Popover
          anchor={props.hideTrigger ? props.anchor : trigger()}
          open={open()}
          onClose={close}
          align="end"
          minWidth={220}
          maxWidth={320}
          role="dialog"
          label={t("chat.processes.title")}
          id={panelId}
          class="chat__processes-panel"
        >
          <div class="process-list">
            <For each={props.items}>
              {(item) => (
                <ProcessRow
                  item={item}
                  commands={props.commands}
                  now={now()}
                  onChanged={props.onChanged}
                  onOpenConversation={openConversation}
                />
              )}
            </For>
          </div>
        </Popover>
      </Show>
      <Show when={conversation()} keyed>
        {(item) => (
          <CodingConversationView
            commands={props.commands}
            computer={item.computer}
            sessionId={item.session_id}
            seed={item}
            onChanged={props.onChanged}
            restoreFocus={() => (props.hideTrigger ? props.anchor : trigger())}
            onClose={() => setConversation(null)}
          />
        )}
      </Show>
    </>
  );
}

// The self-contained control a Chat, Board, or Board Thread drops into its own
// top bar: it reads the processes of the container (and Thread) it names,
// refreshes on the Space's ephemeral wake, and draws the pill only while one
// of that place's processes still runs. A missing container reads nothing, so
// a header that is still loading stays quiet.
export function BackgroundProcessesPill(props: {
  commands: Commands;
  chat: string | null | undefined;
  thread?: string | null;
  // A host that keeps its own projection re-reads it after a stop.
  onStopped?: () => void;
}) {
  const list = createProcessList(props.commands, () =>
    props.chat ? { chat: props.chat, thread: props.thread ?? null } : null,
  );
  return (
    <BackgroundProcessPill
      items={list.running()}
      resetKey={`${props.chat ?? ""}/${props.thread ?? ""}`}
      commands={props.commands}
      onOpen={list.refresh}
      onChanged={() => {
        list.refresh();
        props.onStopped?.();
      }}
    />
  );
}
