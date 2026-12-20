// The background processes a reader may see, rendered twice: the Activity
// panel's list with a read-only terminal snapshot, and the Chat header's quiet
// pill for the Conversation's running ones. Both read the same row shape, so a
// process names and reports itself the same way wherever it appears.

import {
  type Accessor,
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
  createProcessList,
  detectCodingAgent,
  listedProcesses,
  type ProcessSessionItem,
  type ProcessSessionSnapshot,
  processCwd,
  processDetail,
  processTitle,
  shortSession,
} from "@/shared/lib/computers";
import { createCopyFeedback } from "@/shared/lib/interaction";
import Badge from "@/shared/ui/Badge";
import Button from "@/shared/ui/Button";
import DialogShell from "@/shared/ui/DialogShell";
import Icon from "@/shared/ui/Icon";
import Popover from "@/shared/ui/Popover";
import "./BackgroundProcesses.css";

// What one terminal read names, captured from the row while its owner still
// tracks: the read itself runs as an effect's side effect, where a reactive
// field would not update anyway.
interface InspectTarget {
  computer: string;
  sessionId: string;
  pipe: boolean;
  status: ProcessSessionItem["status"];
}

// A live terminal refreshes quietly while it runs. One request is in flight at
// a time; the visible page polls, and a hidden tab pauses until it is seen.
const LIVE_PROCESS_INSPECT_MS = 2_500;

// The running clock ticks every second while a process is fresh or a reader is
// watching it up close, and settles to a quieter step once only long runs stay.
const PROCESS_CLOCK_FAST_MS = 1_000;
const PROCESS_CLOCK_SLOW_MS = 15_000;
const PROCESS_CLOCK_FRESH_MS = 60_000;

// A running process reports how long it has been up, so the row's words must
// move on their own. One self-scheduling timeout serves a whole list and only
// runs while a process is running; an ended list has nothing to count.
function createProcessClock(running: () => ProcessSessionItem[], focused: () => boolean) {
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

// The copyable text a snapshot carries: a rendered screen, or the retained
// stream when the process has no terminal.
function snapshotText(snapshot: ProcessSessionSnapshot | null): string | null {
  if (snapshot === null) return null;
  const text = snapshot.screen?.content ?? snapshot.stream?.text ?? "";
  return text === "" ? null : text;
}

function errorCode(reason: unknown): string | null {
  if (typeof reason !== "object" || reason === null) return null;
  const code = (reason as { code?: unknown }).code;
  return typeof code === "string" ? code : null;
}

// The expanded row and wide terminal state a list owns, shared by the Activity
// section and the Chat header pill. A different Computer or Conversation resets
// all three, so a terminal opened for one never lingers over the next.
function createProcessDialogState(
  items: Accessor<ProcessSessionItem[]>,
  resetKey: Accessor<string | undefined>,
) {
  const [expandedId, setExpandedId] = createSignal<string | null>(null);
  const [dialogSessionId, setDialogSessionId] = createSignal<string | null>(null);

  const resetKeyValue = createMemo(() => resetKey());
  createEffect(resetKeyValue, () => {
    setExpandedId(null);
    setDialogSessionId(null);
  });
  // A dialog whose row left the list closes for good: the session id is
  // cleared so the same session reappearing later cannot reopen it by itself.
  const dialogMissing = createMemo(() => {
    const id = dialogSessionId();
    if (id === null) return false;
    return !items().some((item) => item.session_id === id);
  });
  createEffect(dialogMissing, (missing) => {
    if (missing) setDialogSessionId(null);
  });
  // A dialog belongs to a row that is still in the list. Once the row leaves,
  // its terminal must not linger with the last authorized item it saw.
  const dialogItem = (): ProcessSessionItem | null => {
    const id = dialogSessionId();
    if (id === null) return null;
    return items().find((item) => item.session_id === id) ?? null;
  };

  function toggleExpanded(sessionId: string) {
    setExpandedId((current) => (current === sessionId ? null : sessionId));
  }

  function openDialog(item: ProcessSessionItem) {
    setDialogSessionId(item.session_id);
  }

  return {
    expandedId,
    dialogSessionId,
    dialogItem,
    toggleExpanded,
    openDialog,
    closeDialog: () => setDialogSessionId(null),
    collapse: () => setExpandedId(null),
  };
}

// The one live read shared by the inline preview and the wide dialog. The
// effect tracks only the identity, status, and terminal mode of the session,
// never its label, so a renamed row keeps its open snapshot untouched. A memo
// reduces that key to one string, because a Solid effect reruns on every
// upstream notification even when every field still reads the same.
function createLiveProcessInspect(
  commands: () => Commands,
  item: () => ProcessSessionItem | undefined,
  active: () => boolean,
) {
  const [snapshot, setSnapshot] = createSignal<ProcessSessionSnapshot | null>(null);
  const [loading, setLoading] = createSignal(false);
  const [failed, setFailed] = createSignal(false);
  const [gone, setGone] = createSignal(false);
  let request = 0;
  let inFlight = false;
  let timer: ReturnType<typeof setTimeout> | undefined;
  let sessionKey: string | null = null;

  function clearTimer() {
    if (timer === undefined) return;
    clearTimeout(timer);
    timer = undefined;
  }

  function cancel() {
    clearTimer();
    request += 1;
    inFlight = false;
  }

  function targetOf(current: ProcessSessionItem): InspectTarget {
    return {
      computer: current.computer,
      sessionId: current.session_id,
      pipe: current.pty === false,
      status: current.status,
    };
  }

  async function load(target: InspectTarget, silent: boolean) {
    const current = ++request;
    inFlight = true;
    if (!silent) {
      setLoading(true);
      setFailed(false);
    }
    try {
      const answer = await commands().command("process_session_inspect", {
        computer: target.computer,
        session_id: target.sessionId,
        // A pipe has no terminal screen; its retained stream is the readable
        // answer. A terminal prefers the rendered logical lines.
        view: target.pipe ? "stream" : "screen",
      });
      if (current !== request) return;
      if (authorizedItem() === undefined) return;
      setSnapshot(answer);
      setGone(false);
      setFailed(false);
    } catch (reason) {
      if (current !== request) return;
      if (authorizedItem() === undefined) return;
      if (target.status === "exited" && errorCode(reason) === "not_found") {
        // The process ended and its output is no longer retained: keep the
        // last frame on screen and say so neutrally, never as an error.
        setFailed(false);
        setGone(true);
      } else if (!silent) {
        setFailed(true);
      }
      // A silent refresh keeps the previous frame instead of flashing an error.
    } finally {
      if (current === request) {
        inFlight = false;
        setLoading(false);
      }
    }
  }

  // Inspection belongs only to the active, still-authorized row. Every timer
  // and event path reads through here, so a revoked or removed row stops
  // scheduling and cannot restart loading on its own.
  function authorizedItem(): ProcessSessionItem | undefined {
    if (!active()) return undefined;
    const current = item();
    return current?.can_inspect === true ? current : undefined;
  }

  function watchingRunning(): boolean {
    return authorizedItem()?.status === "running";
  }

  function armPoll() {
    clearTimer();
    if (document.visibilityState !== "visible") return;
    timer = setTimeout(poll, LIVE_PROCESS_INSPECT_MS);
  }

  function schedulePoll() {
    if (!watchingRunning()) {
      clearTimer();
      return;
    }
    armPoll();
  }

  function poll() {
    timer = undefined;
    if (document.visibilityState !== "visible") return;
    const current = authorizedItem();
    if (current?.status !== "running") return;
    if (!inFlight) void load(targetOf(current), true);
    schedulePoll();
  }

  // Back on a visible page, catch up once immediately instead of waiting a
  // full interval, then resume the quiet poll.
  function onVisibilityChange() {
    if (document.visibilityState === "visible") {
      const current = authorizedItem();
      if (current?.status !== "running") return;
      if (!inFlight) void load(targetOf(current), true);
      schedulePoll();
    } else {
      clearTimer();
    }
  }

  function retry() {
    const current = authorizedItem();
    if (current === undefined) return;
    void load(targetOf(current), false);
    if (current.status === "running") schedulePoll();
  }

  const key = createMemo(() => {
    if (!active()) return null;
    const current = item();
    if (current === undefined || !current.can_inspect) return null;
    return [
      current.computer,
      current.session_id,
      current.status,
      current.pty === false ? "1" : "0",
    ].join("\u0000");
  });

  createEffect(key, (current) => {
    cancel();
    setLoading(false);
    setFailed(false);
    if (current === null) {
      sessionKey = null;
      setSnapshot(null);
      setGone(false);
      return;
    }
    const [computer = "", sessionId = "", status = "running", pipe = "0"] = current.split("\u0000");
    const target: InspectTarget = {
      computer,
      sessionId,
      pipe: pipe === "1",
      status: status as ProcessSessionItem["status"],
    };
    const identity = `${computer}\u0000${sessionId}`;
    if (identity !== sessionKey) {
      sessionKey = identity;
      setSnapshot(null);
      setGone(false);
    }
    void load(target, false);
    if (target.status === "running") armPoll();
    return () => {
      cancel();
    };
  });

  document.addEventListener("visibilitychange", onVisibilityChange);
  onCleanup(() => {
    document.removeEventListener("visibilitychange", onVisibilityChange);
    cancel();
  });

  return { snapshot, loading, failed, gone, retry };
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

// One copy control for a path, a session identifier, or the visible output.
// The icon-only form is the compact row action; the text form names the action
// where there is room for it. Success and failure both read through the
// button's label so an icon-only press is never silent to assistive tech.
function ProcessCopyButton(props: { value: string; label: string; iconOnly?: boolean }) {
  const feedback = createCopyFeedback();
  const state = () => feedback.state();
  const copied = () => state() === "copied";
  const failed = () => state() === "failed";
  const label = () =>
    copied() ? t("chat.processes.copied") : failed() ? t("chat.message.copyFailed") : props.label;
  return (
    <Button
      variant="link"
      class={props.iconOnly ? "process-copy process-copy--icon" : "process-copy"}
      icon={copied() ? "check" : failed() ? "alert" : "copy"}
      ariaLabel={label()}
      title={label()}
      data-state={state()}
      onClick={() => void feedback.copy(props.value)}
    >
      <Show when={!props.iconOnly}>{label()}</Show>
    </Button>
  );
}

// The one Stop control a row offers. Every surface arms it first: the list
// stays open beside the process it would change, and a second press confirms.
// While armed, Escape disarms the focused control without closing the surface
// it sits in; closing that surface unmounts the control and disarms it too.
function ProcessStop(props: {
  item: ProcessSessionItem;
  commands: Commands;
  onChanged: () => void;
}) {
  const [confirming, setConfirming] = createSignal(false);
  const [stopping, setStopping] = createSignal(false);
  const [failed, setFailed] = createSignal(false);
  const name = () => processTitle(props.item);
  let trigger: HTMLButtonElement | undefined;
  let cancelButton: HTMLButtonElement | undefined;
  let confirmButton: HTMLButtonElement | undefined;
  let restoreFocus = false;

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
        // A second row or a wide dialog can hold an armed Stop at the same
        // time. Only the confirmation that owns the focused control answers
        // Escape; every other surface, including DialogShell, keeps its own.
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
// Both the Activity row and the wide dialog show it the same way.
function ProcessSessionRef(props: {
  agent: CodingAgentMeta | null;
  rowClass: string;
  textClass: string;
}) {
  return (
    <Show when={props.agent?.sessionId && props.agent.copyValue}>
      <div class={props.rowClass}>
        <span class={`${props.textClass} mono`} title={props.agent?.sessionId ?? undefined}>
          {t("chat.processes.sessionLabel", { id: props.agent?.sessionId ?? "" })}
        </span>
        <ProcessCopyButton
          value={props.agent?.copyValue ?? ""}
          label={t(
            props.agent?.copyKind === "session"
              ? "chat.processes.copySession"
              : "chat.processes.copyResume",
          )}
          iconOnly
        />
      </div>
    </Show>
  );
}

// The snapshot, loading, error, and ended-output states shared by the inline
// preview and the wide terminal. Only the screen element differs: the dialog
// hands it the sticky-scroll ref and handler, the row leaves it plain.
function ProcessOutput(props: {
  item: ProcessSessionItem;
  inspect: ReturnType<typeof createLiveProcessInspect>;
  screenClass: string;
  screenRef?: (element: HTMLPreElement) => void;
  onScroll?: () => void;
}) {
  return (
    <Show when={props.item.can_inspect}>
      <Show
        when={props.inspect.loading() && props.inspect.snapshot() === null && !props.inspect.gone()}
      >
        <p class="process-note" role="status">
          {t("chat.processes.loading")}
        </p>
      </Show>
      <Show
        when={props.inspect.failed() && props.inspect.snapshot() === null && !props.inspect.gone()}
      >
        <div class="process-error" role="alert">
          <p>{t("chat.processes.loadFailed")}</p>
          <Button variant="link" onClick={() => props.inspect.retry()}>
            {t("boot.retry")}
          </Button>
        </div>
      </Show>
      <Show when={props.inspect.snapshot()}>
        {(known) => (
          <Show
            when={known().screen}
            fallback={
              <Show
                when={known().stream}
                fallback={<p class="process-note">{t("chat.processes.noScreen")}</p>}
              >
                {(stream) => (
                  <>
                    <pre ref={props.screenRef} class={props.screenClass} onScroll={props.onScroll}>
                      {stream().text}
                    </pre>
                    <Show when={stream().lost_bytes > 0}>
                      <p class="process-note">{t("chat.processes.streamTruncated")}</p>
                    </Show>
                    <Show when={stream().at_end}>
                      <p class="process-note">{t("chat.processes.streamEnd")}</p>
                    </Show>
                  </>
                )}
              </Show>
            }
          >
            {(screen) => (
              <pre ref={props.screenRef} class={props.screenClass} onScroll={props.onScroll}>
                {screen().content}
              </pre>
            )}
          </Show>
        )}
      </Show>
      <Show when={props.inspect.gone()}>
        <p class="process-note">{t("chat.processes.outputGone")}</p>
      </Show>
    </Show>
  );
}

// One process. `detailed` opens the Activity panel's roomier terminal; the
// header's quick list keeps the row compact. A Computer owner reading another
// User's process has no inspect fields, so the row shows what the resource line
// carries and offers no terminal.
function ProcessRow(props: {
  item: ProcessSessionItem;
  commands: Commands;
  now: number;
  detailed: boolean;
  expanded: boolean;
  dialogSessionId: Accessor<string | null>;
  onToggle: () => void;
  onOpenDialog: () => void;
  onChanged: () => void;
}) {
  const panelId = createUniqueId();
  const title = () => processTitle(props.item);
  const cwd = () => processCwd(props.item);
  const agent = createMemo(() => (props.item.can_inspect ? detectCodingAgent(props.item) : null));
  const inspect = createLiveProcessInspect(
    () => props.commands,
    () => props.item,
    () =>
      props.expanded && props.item.can_inspect && props.dialogSessionId() !== props.item.session_id,
  );
  const output = createMemo(() =>
    props.item.can_inspect ? snapshotText(inspect.snapshot()) : null,
  );
  // A terminal process opens its rendered screen; a pipe has no screen, so the
  // same control says it shows the retained output rather than a terminal.
  const showLabel = () =>
    props.item.pty === false ? t("chat.processes.showOutput") : t("chat.processes.show");
  const hideLabel = () =>
    props.item.pty === false ? t("chat.processes.hideOutput") : t("chat.processes.hide");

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
      <Show when={props.item.can_inspect && cwd()}>
        {(path) => (
          <div class="process-cwd-row">
            <span class="process-cwd mono" title={props.item.cwd}>
              {path()}
            </span>
            <ProcessCopyButton
              value={props.item.cwd ?? ""}
              label={t("chat.processes.copyPath")}
              iconOnly
            />
          </div>
        )}
      </Show>
      <Show when={props.item.can_inspect}>
        <ProcessSessionRef agent={agent()} rowClass="process-ref-row" textClass="process-ref" />
      </Show>
      <Show
        when={props.item.can_inspect || (props.item.can_stop && props.item.status === "running")}
      >
        <div class="process-actions">
          <Show when={props.item.can_inspect}>
            <Button
              variant="link"
              class="process-expand"
              ariaExpanded={props.expanded}
              ariaControls={panelId}
              onClick={() => props.onToggle()}
            >
              {props.expanded ? hideLabel() : showLabel()}
            </Button>
            <Button variant="link" class="process-dialog-open" onClick={() => props.onOpenDialog()}>
              <Icon name="expand" size="sm" />
              {t("chat.processes.expandView")}
            </Button>
          </Show>
          <Show when={props.item.can_stop && props.item.status === "running"}>
            <ProcessStop item={props.item} commands={props.commands} onChanged={props.onChanged} />
          </Show>
        </div>
      </Show>
      <Show when={props.expanded && props.item.can_inspect}>
        <div
          class={`process-terminal${props.detailed ? "" : " process-terminal--preview"}`}
          id={panelId}
        >
          <Show when={output()}>
            {(text) => (
              <div class="process-toolbar">
                <ProcessCopyButton value={text()} label={t("chat.processes.copyOutput")} />
              </div>
            )}
          </Show>
          <ProcessOutput item={props.item} inspect={inspect} screenClass="process-screen mono" />
        </div>
      </Show>
    </div>
  );
}

// The wide read-only terminal: the same live snapshot as the inline preview,
// with a full-width viewport, copy actions, and the two-step stop. It stays
// mounted while the process ends and closes only when the reader closes it.
function ProcessTerminalDialog(props: {
  item: Accessor<ProcessSessionItem>;
  commands: Commands;
  onChanged: () => void;
  onClose: () => void;
  restoreFocus?: () => HTMLElement | undefined;
}) {
  const item = () => props.item();
  const inspect = createLiveProcessInspect(
    () => props.commands,
    item,
    () => item().can_inspect,
  );
  const agent = createMemo(() => {
    const current = item();
    return current.can_inspect ? detectCodingAgent(current) : null;
  });
  const title = () => processTitle(item());
  const now = createProcessClock(
    () => {
      const current = item();
      return current.status === "running" ? [current] : [];
    },
    () => true,
  );
  const cwd = () => {
    const current = item();
    if (!current.can_inspect) return null;
    const raw = current.cwd?.trim() ?? "";
    return raw === "" ? null : raw;
  };
  const output = createMemo(() => (item().can_inspect ? snapshotText(inspect.snapshot()) : null));
  let screenRef: HTMLPreElement | undefined;
  let following = true;
  const onScreenScroll = () => {
    const element = screenRef;
    if (!element) return;
    // Follow the tail only while the reader is already near it, so scrolling
    // back through history is never pulled away by a refresh.
    following = element.scrollHeight - element.scrollTop - element.clientHeight <= 24;
  };
  createEffect(
    () => item().session_id,
    (sessionId, previous) => {
      if (sessionId !== previous) following = true;
    },
  );
  createEffect(
    () => output(),
    () => {
      if (!following) return;
      const element = screenRef;
      if (!element) return;
      element.scrollTop = element.scrollHeight;
    },
  );

  return (
    <DialogShell
      size="lg"
      title={title()}
      closeLabel={t("common.close")}
      bodyClass="process-dialog__body"
      restoreFocus={props.restoreFocus}
      onClose={props.onClose}
    >
      <div class="process-dialog__bar">
        <div class="process-dialog__summary">
          <Show when={item().can_inspect && agent()}>
            {(known) => <Badge tone="subtle">{known().tool}</Badge>}
          </Show>
          <ProcessMeta item={item()} now={now()} />
          <Show when={item().can_inspect && output()}>
            {(text) => <ProcessCopyButton value={text()} label={t("chat.processes.copyOutput")} />}
          </Show>
          <Show when={item().can_stop && item().status === "running"}>
            <ProcessStop item={item()} commands={props.commands} onChanged={props.onChanged} />
          </Show>
        </div>
        <Show when={item().can_inspect && cwd()}>
          {(path) => (
            <div class="process-dialog__field">
              <span class="process-dialog__path mono" title={path()}>
                {path()}
              </span>
              <ProcessCopyButton value={path()} label={t("chat.processes.copyPath")} iconOnly />
            </div>
          )}
        </Show>
        <Show when={item().can_inspect}>
          <ProcessSessionRef
            agent={agent()}
            rowClass="process-dialog__field"
            textClass="process-dialog__path"
          />
        </Show>
      </div>
      <ProcessOutput
        item={item()}
        inspect={inspect}
        screenClass="process-dialog__screen mono"
        screenRef={(element) => {
          screenRef = element;
        }}
        onScroll={onScreenScroll}
      />
    </DialogShell>
  );
}

// The Activity panel's section. It owns no read: the panel hands it the
// Computer's sessions, and the row actions ask the panel to read again.
export function BackgroundProcessSection(props: {
  items: ProcessSessionItem[];
  commands: Commands;
  onChanged: () => void;
  resetKey?: string;
}) {
  // The Activity panel and the Screen workbench can show this section at the
  // same time, so the heading id belongs to this instance, not the page.
  const titleId = createUniqueId();
  const rows = () => listedProcesses(props.items);
  const runningRows = () => rows().filter((item) => item.status === "running");
  const dialog = createProcessDialogState(
    () => props.items,
    () => props.resetKey,
  );
  const now = createProcessClock(runningRows, () => {
    const watched = [dialog.expandedId(), dialog.dialogSessionId()];
    return runningRows().some((item) => watched.includes(item.session_id));
  });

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
                  detailed
                  expanded={dialog.expandedId() === item.session_id}
                  dialogSessionId={dialog.dialogSessionId}
                  onToggle={() => dialog.toggleExpanded(item.session_id)}
                  onOpenDialog={() => dialog.openDialog(item)}
                  onChanged={props.onChanged}
                />
              )}
            </For>
          </div>
        </section>
      </Show>
      <Show when={dialog.dialogItem()}>
        {(current) => (
          <ProcessTerminalDialog
            item={current}
            commands={props.commands}
            onChanged={props.onChanged}
            onClose={dialog.closeDialog}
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
  allItems?: ProcessSessionItem[];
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
  const open = () => (props.hideTrigger ? props.open === true : localOpen());
  const setOpen = (next: boolean) => {
    if (props.hideTrigger) props.onOpenChange?.(next);
    else setLocalOpen(next);
  };
  let trigger: HTMLButtonElement | undefined;
  let restoreFallback: HTMLElement | undefined;
  const count = () => props.items.length;
  const cursor = () => props.allItems ?? props.items;
  const running = () => props.items.filter((item) => item.status === "running");
  const dialog = createProcessDialogState(cursor, () => props.resetKey);
  const label = () =>
    t(count() === 1 ? "chat.processes.count.one" : "chat.processes.count.other", {
      count: count(),
    });
  const now = createProcessClock(
    () => (open() ? running() : []),
    () => {
      const watched = [dialog.expandedId(), dialog.dialogSessionId()];
      return open() && running().some((item) => watched.includes(item.session_id));
    },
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
  });
  createEffect(
    () => open(),
    (shown) => {
      if (!shown) dialog.collapse();
    },
  );

  // The Popover owns placement, Escape, and the outside press. Closing gives
  // the keyboard back to the trigger only while the panel holds it, so a press
  // on another control keeps the focus that control just took.
  function close() {
    const panel = document.getElementById(panelId);
    const restore = panel?.contains(document.activeElement) === true;
    setOpen(false);
    const target = props.hideTrigger ? props.anchor : trigger;
    if (restore) queueMicrotask(() => target?.focus());
  }

  function openDialog(item: ProcessSessionItem) {
    restoreFallback = headerFallback();
    dialog.openDialog(item);
    // Close the Popover before the dialog takes the keyboard so the two layers
    // never stack; the dialog restores focus to the trigger when it closes.
    setOpen(false);
  }

  // A control can be hidden by a closed ancestor rather than by its own
  // display, so walk the ancestor chain as the equivalent of offsetParent.
  function shownInTree(element: HTMLElement): boolean {
    if (!element.isConnected || element.hidden || element.hasAttribute("disabled")) return false;
    for (
      let current: HTMLElement | null = element;
      current !== null;
      current = current.parentElement
    ) {
      if (current.hidden) return false;
      const style = window.getComputedStyle(current);
      if (
        style.display === "none" ||
        style.visibility === "hidden" ||
        style.visibility === "collapse"
      ) {
        return false;
      }
    }
    return true;
  }

  // The pill leaves the DOM once its last process ends, so a dialog that
  // outlives it needs another place to return the keyboard. Capture the first
  // visible control in the header that owns the pill before the dialog opens.
  function headerFallback(): HTMLElement | undefined {
    const header = (trigger ?? props.anchor)?.closest("header");
    if (!header) return undefined;
    for (const candidate of header.querySelectorAll<HTMLElement>(
      "button, a[href], input, select, textarea, [tabindex]:not([tabindex='-1'])",
    )) {
      if (!(candidate instanceof HTMLElement)) continue;
      if (candidate === trigger || candidate.closest(".chat__processes-wrap")) continue;
      if (!shownInTree(candidate)) continue;
      return candidate;
    }
    return undefined;
  }

  return (
    <>
      <Show when={props.items.length > 0}>
        <Show when={!props.hideTrigger}>
          <div class="chat__processes-wrap">
            <button
              class="chat__processes"
              type="button"
              ref={trigger}
              aria-expanded={open() ? "true" : "false"}
              aria-controls={panelId}
              aria-label={label()}
              title={label()}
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
          </div>
        </Show>
        <Popover
          anchor={props.hideTrigger ? props.anchor : trigger}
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
                  detailed={false}
                  expanded={dialog.expandedId() === item.session_id}
                  dialogSessionId={dialog.dialogSessionId}
                  onToggle={() => dialog.toggleExpanded(item.session_id)}
                  onOpenDialog={() => openDialog(item)}
                  onChanged={props.onChanged}
                />
              )}
            </For>
          </div>
        </Popover>
      </Show>
      <Show when={dialog.dialogItem()}>
        {(current) => (
          <ProcessTerminalDialog
            item={current}
            commands={props.commands}
            onChanged={props.onChanged}
            onClose={dialog.closeDialog}
            restoreFocus={() =>
              props.items.length > 0 && (trigger?.isConnected || props.anchor?.isConnected)
                ? (trigger ?? props.anchor)
                : restoreFallback?.isConnected
                  ? restoreFallback
                  : undefined
            }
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
      allItems={list.items()}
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
