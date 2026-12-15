// The background processes a reader may see, rendered twice: the Activity
// panel's list with a read-only terminal snapshot, and the Chat header's quiet
// pill for the Conversation's running ones. Both read the same row shape, so a
// process names and reports itself the same way wherever it appears.

import { createEffect, createSignal, createUniqueId, For, onCleanup, Show } from "solid-js";
import type { Commands } from "@/shared/api";
import { t } from "@/shared/i18n";
import {
  createProcessList,
  listedProcesses,
  type ProcessSessionItem,
  type ProcessSessionSnapshot,
  processCwd,
  processDetail,
  processTitle,
  shortSession,
} from "@/shared/lib/processes";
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
}

// A running process reports how long it has been up, so the row's words must
// move on their own. One interval serves a whole list and only runs while a
// process is running; an ended list has nothing to count.
function createProcessClock(running: () => boolean) {
  const [now, setNow] = createSignal(Date.now());
  createEffect(
    () => running(),
    (active) => {
      if (!active) return;
      setNow(Date.now());
      const timer = setInterval(() => setNow(Date.now()), 30_000);
      return () => clearInterval(timer);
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

// The one Stop control a row offers. The Activity panel arms it first, because
// the list stays open beside the Computer it would change; the header's quick
// list stops in one press, since that is the whole reason the pill is open.
function ProcessStop(props: {
  item: ProcessSessionItem;
  commands: Commands;
  armed: boolean;
  onChanged: () => void;
}) {
  const [confirming, setConfirming] = createSignal(false);
  const [stopping, setStopping] = createSignal(false);
  const [failed, setFailed] = createSignal(false);
  const name = () => processTitle(props.item);

  async function stop() {
    if (stopping()) return;
    setStopping(true);
    setFailed(false);
    try {
      await props.commands.command("process_session_stop", {
        computer: props.item.computer,
        session_id: props.item.session_id,
      });
      setConfirming(false);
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
        when={props.armed && confirming()}
        fallback={
          <button
            class="link-btn process-stop"
            type="button"
            aria-label={t("chat.processes.stopAria", { name: name() })}
            disabled={stopping()}
            onClick={() => {
              if (props.armed) {
                setConfirming(true);
                return;
              }
              void stop();
            }}
          >
            {stopping() ? t("chat.processes.stopping") : t("chat.processes.stop")}
          </button>
        }
      >
        <button
          class="link-btn process-cancel"
          type="button"
          disabled={stopping()}
          onClick={() => setConfirming(false)}
        >
          {t("common.cancel")}
        </button>
        <button
          class="link-btn process-confirm-stop"
          type="button"
          aria-label={t("chat.processes.stopAria", { name: name() })}
          disabled={stopping()}
          onClick={() => void stop()}
        >
          {stopping() ? t("chat.processes.stopping") : t("chat.processes.confirmStop")}
        </button>
      </Show>
      <Show when={failed()}>
        <span class="process-error" role="alert">
          {t("chat.processes.stopFailed")}
        </span>
      </Show>
    </>
  );
}

// One process. `detailed` opens the terminal snapshot and arms Stop; the
// header's quick list keeps the row compact and stops in one press. A Computer
// owner reading another User's process has no inspect fields, so the row shows
// what the resource line carries and offers no terminal.
function ProcessRow(props: {
  item: ProcessSessionItem;
  commands: Commands;
  now: number;
  detailed: boolean;
  onChanged: () => void;
}) {
  const panelId = createUniqueId();
  const [expanded, setExpanded] = createSignal(false);
  const [snapshot, setSnapshot] = createSignal<ProcessSessionSnapshot | null>(null);
  const [loading, setLoading] = createSignal(false);
  const [failed, setFailed] = createSignal(false);
  let request = 0;

  const title = () => processTitle(props.item);
  const cwd = () => processCwd(props.item);
  const inspectTarget = (): InspectTarget => ({
    computer: props.item.computer,
    sessionId: props.item.session_id,
    pipe: props.item.pty === false,
  });
  // A terminal process opens its rendered screen; a pipe has no screen, so the
  // same control says it shows the retained output rather than a terminal.
  const showLabel = () =>
    props.item.pty === false ? t("chat.processes.showOutput") : t("chat.processes.show");
  const hideLabel = () =>
    props.item.pty === false ? t("chat.processes.hideOutput") : t("chat.processes.hide");

  async function load(target: InspectTarget) {
    const current = ++request;
    setLoading(true);
    setFailed(false);
    try {
      const answer = await props.commands.command("process_session_inspect", {
        computer: target.computer,
        session_id: target.sessionId,
        // A pipe has no terminal screen; its retained stream is the readable
        // answer. A terminal prefers the rendered logical lines.
        view: target.pipe ? "stream" : "screen",
      });
      if (current === request) setSnapshot(answer);
    } catch {
      if (current === request) setFailed(true);
    } finally {
      if (current === request) setLoading(false);
    }
  }

  // An open snapshot follows the session: a process that exits while its
  // terminal is open must show the final screen instead of the last frame
  // before it ended. Closing cancels the read it left in flight, so a late
  // answer cannot reopen a terminal the reader folded away.
  createEffect(
    () => {
      if (!expanded()) return null;
      // The status is part of the dependency, not the request: a running
      // terminal that exits is read once more for its final screen.
      return [`${props.item.session_id}/${props.item.status}`, inspectTarget()] as const;
    },
    (current) => {
      if (current === null) {
        request += 1;
        setLoading(false);
        setFailed(false);
        return;
      }
      void load(current[1]);
    },
  );
  onCleanup(() => {
    request += 1;
  });

  return (
    <div class="process-row" data-session={props.item.session_id}>
      <div class="process-head">
        <Show when={props.item.pty === true}>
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
        <ProcessMeta item={props.item} now={props.now} />
        <Show when={!props.detailed && props.item.can_stop && props.item.status === "running"}>
          <ProcessStop
            item={props.item}
            commands={props.commands}
            armed={false}
            onChanged={props.onChanged}
          />
        </Show>
      </div>
      <Show when={cwd()}>
        {(path) => (
          <span class="process-cwd mono" title={props.item.cwd}>
            {path()}
          </span>
        )}
      </Show>
      {/* The header's quick list offers the same read-only terminal as the
          Activity panel, so a Group or Board reader inspects a process where
          its list already is. Its Stop stays the one press, while the Activity
          panel arms the same control first. */}
      <Show when={props.detailed || props.item.can_inspect}>
        <div class="process-actions">
          <Show when={props.item.can_inspect}>
            <button
              class="link-btn process-expand"
              type="button"
              aria-expanded={expanded() ? "true" : "false"}
              aria-controls={panelId}
              onClick={() => setExpanded((open) => !open)}
            >
              {expanded() ? hideLabel() : showLabel()}
            </button>
          </Show>
          <Show when={props.detailed && props.item.can_stop && props.item.status === "running"}>
            <ProcessStop
              item={props.item}
              commands={props.commands}
              armed
              onChanged={props.onChanged}
            />
          </Show>
        </div>
      </Show>
      <Show when={expanded()}>
        <div
          class={`process-terminal${props.detailed ? "" : " process-terminal--preview"}`}
          id={panelId}
        >
          <Show when={loading()}>
            <p class="process-note" role="status">
              {t("chat.processes.loading")}
            </p>
          </Show>
          <Show when={failed()}>
            <div class="process-error" role="alert">
              <p>{t("chat.processes.loadFailed")}</p>
              <button class="link-btn" type="button" onClick={() => void load(inspectTarget())}>
                {t("boot.retry")}
              </button>
            </div>
          </Show>
          <Show when={snapshot()}>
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
                        <pre class="process-screen mono">{stream().text}</pre>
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
                {(screen) => <pre class="process-screen mono">{screen().content}</pre>}
              </Show>
            )}
          </Show>
        </div>
      </Show>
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
  const rows = () => listedProcesses(props.items);
  const now = createProcessClock(() => rows().some((item) => item.status === "running"));
  return (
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
                onChanged={props.onChanged}
              />
            )}
          </For>
        </div>
      </section>
    </Show>
  );
}

// The Chat header's quiet pill: the Conversation's running processes as one
// terminal glyph and their count. It opens the same rows in one short list;
// a press on Stop there is the one press that ends the process.
export function BackgroundProcessPill(props: {
  items: ProcessSessionItem[];
  commands: Commands;
  onOpen: () => void;
  onChanged: () => void;
}) {
  const panelId = createUniqueId();
  const [open, setOpen] = createSignal(false);
  let trigger: HTMLButtonElement | undefined;
  const count = () => props.items.length;
  const label = () =>
    t(count() === 1 ? "chat.processes.count.one" : "chat.processes.count.other", {
      count: count(),
    });
  const now = createProcessClock(() => count() > 0);

  createEffect(
    () => count(),
    (current) => {
      if (current === 0) setOpen(false);
    },
  );

  // The Popover owns placement, Escape, and the outside press. Closing gives
  // the keyboard back to the trigger only while the panel holds it, so a press
  // on another control keeps the focus that control just took.
  function close() {
    const panel = document.getElementById(panelId);
    const restore = panel?.contains(document.activeElement) === true;
    setOpen(false);
    if (restore) queueMicrotask(() => trigger?.focus());
  }

  return (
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
          setOpen((shown) => !shown);
        }}
      >
        <Icon name="terminal" size="sm" />
        <span class="chat__processes-count" aria-hidden="true">
          {count()}
        </span>
      </button>
      <Popover
        anchor={trigger}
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
                onChanged={props.onChanged}
              />
            )}
          </For>
        </div>
      </Popover>
    </div>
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
    <Show when={list.running().length > 0}>
      <BackgroundProcessPill
        items={list.running()}
        commands={props.commands}
        onOpen={list.refresh}
        onChanged={() => {
          list.refresh();
          props.onStopped?.();
        }}
      />
    </Show>
  );
}
