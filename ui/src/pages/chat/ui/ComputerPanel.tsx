import { createEffect, createSignal, For, onCleanup, Show } from "solid-js";
import {
  type Bot,
  type ChatStatus,
  type Commands,
  type Computer,
  type ComputerCapability,
  computerComputeSupported,
  computerOffersScreen,
  type RunActivity,
} from "@/shared/api";
import { permissionKind, permissionState, t } from "@/shared/i18n";
import {
  computeAwakeSeconds,
  computeDrainingReason,
  formatComputeDuration,
  formatHourlyRate,
} from "@/shared/lib/usage";
import Icon from "@/shared/ui/Icon";
import {
  computerKind,
  computerSharing,
  localComputerCanWatch,
  localComputerIsHere,
  sshEndpoint,
  sshReadOnly,
  sshState,
  sshStateWithReason,
} from "../model/computer";
import { planProgress, runningTool } from "../model/runs";
import { listSubagents, type SubagentItem, type SubagentListItem } from "../model/runtime";
import { SubagentList } from "./chat/ChatHeader";
import { preloadScreenPanel, screenAvailable } from "./preloadScreenPanel";
import "./ComputerPanel.css";

// The viewport that gives the Chat its third column: the roster and the panel
// leave the conversation the room a single reading column needs. Below it the
// panel is absent and the Chat keeps the whole main area.
export const COMPUTER_PANEL_MEDIA = "(min-width: 1280px)";

interface ComputerPanelProps {
  // The Bot whose Chat is on screen, while the page has read it.
  bot: Bot | null;
  // The Computer the Bot works on, from the same read.
  computer: Computer | null;
  // Every Computer the page knows, so a granted one is shown by the name and
  // online state its owner gave it. A Bot without a grant needs none of them.
  computers?: Computer[];
  // What the Chat is doing, from its merged projection: the header and this
  // panel read the same word.
  status: ChatStatus;
  // The Run the page follows, while it has any: its step, tools, and plan.
  activity: RunActivity | null;
  // The signed-in User, so a remote Local screen is offered only to its owner.
  accountId: string;
  commands: Commands;
  conversationId: string | null;
  background?: SubagentItem[];
  // The Computer paired to this desktop shell, null in a browser, and undefined
  // only while the shell's one-shot read is pending.
  localComputerId?: string | null;
  // Opens the Chat's existing screen surface. The Local connection is read-only.
  onWatch: () => void;
  // Whether the Chat's Screen is open over the conversation. The static
  // preview collapses while it is, so one Computer never shows two screens.
  screenOpen?: boolean;
  // Collapses the desktop right rail so the conversation keeps the main area.
  onClose?: () => void;
}

// The Chat's current state in the reader's language. A wait names the User it
// waits for, as the roster does; the header says which answer it waits on.
function statusOf(status: ChatStatus): string {
  if (status === "working") return t("chat.working");
  if (status === "waiting") return t("roster.waiting");
  if (status === "failed") return t("chat.failed");
  return t("bot.activity.status.idle");
}

// One Computer the panel can show: the Bot's Home Computer, or a Local
// Computer a Computer Grant lets it use.
interface PanelTarget {
  id: string;
  computer: Computer;
  home: boolean;
}

// The Computer the followed Run's newest action names. Only a Computer action
// carries a target; an MCP call or a record operation names none, so the newest
// action with a target speaks for the Run.
const COMPUTER_TOOL =
  /^(shell|read_file|write_file|list_files|run_skill_script|screenshot|screen_act|transfer_file|app_)/;

function latestActionComputer(activity: RunActivity | null, home: string | null): string | null {
  if (activity === null) return null;
  for (let index = activity.actions.length - 1; index >= 0; index -= 1) {
    const action = activity.actions[index] as
      | { computer?: string | null; server?: string | null; tool?: string }
      | undefined;
    if (action === undefined) continue;
    if (typeof action.computer === "string" && action.computer !== "") return action.computer;
    // A Computer action with no recorded target ran on Home; it must speak for
    // the Run instead of letting an older granted action stay selected.
    if (
      action.server == null &&
      typeof action.tool === "string" &&
      COMPUTER_TOOL.test(action.tool)
    ) {
      return home;
    }
  }
  return null;
}

// The Computer a Bot works on, as the Chat shows it beside the roster: its
// name, kind, status, sharing, and the Workspace the Space names. This machine's
// Local screen is status-only; another browser may open a read-only viewer.
export default function ComputerPanel(props: ComputerPanelProps) {
  const [recent, setRecent] = createSignal<SubagentListItem[]>([]);
  const [revision, setRevision] = createSignal(0);
  const [capability, setCapability] = createSignal<ComputerCapability | null>(null);
  const [stopping, setStopping] = createSignal(false);
  const [stopFailed, setStopFailed] = createSignal(false);
  // A billed Computer's `Awake · Xm` must move on its own; one interval serves
  // the whole panel and only runs while the Computer reports a start.
  const [now, setNow] = createSignal(Date.now());
  let generation = 0;
  createEffect(
    () =>
      [
        props.conversationId,
        revision(),
        (props.background ?? []).map((item) => `${item.subagent}:${item.status}`).join("|"),
      ] as const,
    ([conversation]) => {
      const current = ++generation;
      if (conversation === null) {
        setRecent([]);
        return;
      }
      // Re-read when the live background changes or a row stops: a recent
      // snapshot must not keep a terminal Run as running after its background
      // line disappears.
      void listSubagents(props.commands, conversation)
        .then((items) => {
          if (current === generation) setRecent(items.slice(0, 20));
        })
        .catch(() => {
          // The active background projection remains useful when the broader
          // recent read is unavailable.
        });
    },
  );
  const refreshRecent = () => setRevision((value) => value + 1);
  // What this Space bills Hosted Compute at, read once per shown Computer. The
  // Chat shell reads abilities on its own; this panel only needs the rate, the
  // pause switch, and whether the Space keeps Computers awake.
  createEffect(
    () => (props.computer?.kind === "hosted" ? props.computer.id : null),
    (id) => {
      if (id === null) {
        setCapability(null);
        return;
      }
      let live = true;
      void props.commands
        .command("computer_capabilities")
        .then((answer) => {
          if (live) setCapability(answer);
        })
        .catch(() => {
          // Older Spaces answer without the Compute fields; the panel leaves
          // the rate and Stop control out rather than inventing either.
        });
      return () => {
        live = false;
      };
    },
  );
  createEffect(
    () => props.computer?.id,
    () => {
      setStopping(false);
      setStopFailed(false);
    },
  );
  createEffect(
    () => props.computer?.awake_since != null,
    (awake) => {
      if (!awake) return;
      setNow(Date.now());
      const timer = setInterval(() => setNow(Date.now()), 30_000);
      return () => clearInterval(timer);
    },
  );
  const subagents = (): SubagentItem[] => {
    const active = props.background ?? [];
    const activeIds = new Set(active.map((item) => item.subagent));
    return [...active, ...recent().filter((item) => !activeIds.has(item.subagent))];
  };
  const activeWork = () =>
    props.status === "working" || props.status === "waiting" || props.status === "failed";
  const plan = () =>
    activeWork() ? planProgress(props.activity?.plan ?? []) : { done: 0, total: 0 };
  const step = () => (activeWork() ? (props.activity?.step ?? 0) : 0);
  const tool = () => (activeWork() ? runningTool(props.activity?.actions ?? []) : null);
  // The Computer the reader picked from the selector. It stays picked until the
  // Chat changes, so a Run that moves to another machine does not pull the
  // panel away from the reader's choice.
  const [pinned, setPinned] = createSignal<string | null>(null);
  // The Computers the panel offers: the Bot's Home Computer, then each Local
  // Computer a Computer Grant lets it use. A Bot with no grant keeps the one
  // Computer the panel has always shown, and the selector stays out.
  const targets = (): PanelTarget[] => {
    const list: PanelTarget[] = [];
    const home = props.computer;
    if (home !== null) list.push({ id: home.id, computer: home, home: true });
    for (const id of props.bot?.granted_computers ?? []) {
      if (list.some((target) => target.id === id)) continue;
      const known = (props.computers ?? []).find((computer) => computer.id === id);
      if (known !== undefined) list.push({ id, computer: known, home: false });
    }
    return list;
  };
  const multi = () =>
    props.computer !== null &&
    (props.bot?.granted_computers?.length ?? 0) > 0 &&
    targets().length > 1;
  // The Computer the Run works on now: the newest action's target while the Run
  // is in flight. No grant means the only target is the Home Computer.
  const actingId = (): string | null => {
    if (!activeWork()) return null;
    const acting = latestActionComputer(props.activity, props.bot?.computer ?? null);
    return acting !== null && targets().some((target) => target.id === acting) ? acting : null;
  };
  // What the panel shows: the reader's pick, else the machine the Run follows,
  // else the Home Computer.
  const chosen = (): PanelTarget | null => {
    const list = targets();
    if (list.length === 0) return null;
    const wanted = pinned() ?? actingId();
    return (
      list.find((target) => target.id === wanted) ??
      list.find((target) => target.home) ??
      list[0] ??
      null
    );
  };
  // The Home Computer keeps every existing control. A granted Computer gets its
  // own summary, because the Chat's Screen and Stop control belong to the
  // machine the Bot lives on.
  const onHome = () => props.computer === null || chosen()?.home !== false;
  // Whether the target can be reached now. An SSH Computer reports Ready or
  // Connected as online and Unreachable as not; the word it reads comes from
  // the state the Space records, not this boolean.
  const online = (target: PanelTarget): boolean =>
    target.home ? computerOnline() : target.computer.online === true;
  // A new Chat starts from the Run's own target rather than the previous Chat's
  // pick.
  createEffect(
    () => `${props.conversationId ?? ""}\0${props.bot?.id ?? ""}`,
    () => {
      setPinned(null);
    },
  );
  const [copyState, setCopyState] = createSignal<"idle" | "copied" | "failed">("idle");
  let copyTimer: ReturnType<typeof setTimeout> | undefined;
  let disposed = false;
  onCleanup(() => {
    disposed = true;
    if (copyTimer !== undefined) clearTimeout(copyTimer);
  });
  createEffect(
    () => props.computer?.workspace,
    () => {
      if (copyTimer !== undefined) clearTimeout(copyTimer);
      setCopyState("idle");
    },
  );

  async function copyWorkspace(path: string) {
    if (copyTimer !== undefined) clearTimeout(copyTimer);
    try {
      if (!navigator.clipboard?.writeText) throw new Error("clipboard unavailable");
      await navigator.clipboard.writeText(path);
      if (disposed) return;
      setCopyState("copied");
    } catch {
      if (disposed) return;
      setCopyState("failed");
    }
    copyTimer = setTimeout(() => {
      if (!disposed) setCopyState("idle");
    }, 1800);
  }
  const copyWorkspaceLabel = () =>
    copyState() === "copied"
      ? t("computer.panel.workspace.copied")
      : copyState() === "failed"
        ? t("chat.message.copyFailed")
        : t("computer.panel.workspace.copy");
  const percent = () => {
    const { done, total } = plan();
    return total === 0 ? 0 : Math.round((done / total) * 100);
  };
  const screenOffered = () => computerOffersScreen(props.computer);
  // A Computer with a screen opens it from the preview frame; while the Screen
  // is open the frame is gone rather than duplicated beside the conversation.
  const preview = () => screenOffered() && props.screenOpen !== true;
  const note = (): "screen" | "local" | "hosted" | "ssh" | null => {
    if (screenOffered()) return preview() ? "screen" : null;
    if (props.computer?.kind === "ssh") return "ssh";
    if (props.computer?.kind === "hosted") return "hosted";
    if (props.computer?.kind === "local" && props.computer.screen === true) return "local";
    return null;
  };
  const localHere = () => localComputerIsHere(props.computer, props.localComputerId);
  const localViewing = () => props.computer?.supports_local_viewing === true;
  const localWatchable = () =>
    localComputerCanWatch(props.computer, props.bot, props.accountId, props.localComputerId);
  const viewers = () => Math.max(0, props.computer?.screen_viewers ?? 0);
  // The built-in Space Computer keeps its own translated name; every other
  // Computer carries the name its owner gave it.
  const displayName = () => {
    const computer = props.computer;
    if (computer === null) return t("computer.panel.title");
    return computer.space ? t("computer.space") : computer.name;
  };
  // A Desktop states its worker's phase; a Computer without a screen keeps the
  // state word the record and its channel agree on. Only a Hosted Computer is
  // billed for Compute, so a Local Computer never reads a billing phase from
  // the Space's Compute capability, and an SSH Computer reports Ready,
  // Connected, or Unreachable instead.
  const desktopState = (): "asleep" | "starting" | "awake" | null => {
    const computer = props.computer;
    // A Hosted Computer bills while it is awake whether or not it offers a
    // screen, so the worker phase is shown for either capability.
    const hostedCompute = computer?.kind === "hosted" && computeSupported();
    if (computer === null || (!screenOffered() && !hostedCompute)) return null;
    if (computer.starting) return "starting";
    if (computer.asleep) return "asleep";
    return "awake";
  };
  const computerState = (): string => {
    const state = desktopState();
    if (state === "starting") return t("computer.state.starting");
    if (state === "asleep") return t("computer.state.asleep");
    if (state === "awake") {
      const seconds = computeAwakeSeconds(props.computer, now());
      return seconds === null
        ? t("computer.state.awake")
        : `${t("computer.state.awake")} · ${formatComputeDuration(seconds)}`;
    }
    const ssh = sshStateWithReason(props.computer);
    if (ssh !== null) return ssh;
    return props.computer?.online === true ? t("chat.online") : t("chat.offline");
  };
  const computeSupported = () => computerComputeSupported(capability());
  const computeRate = () => capability()?.compute_rate_micro_usd_per_hour ?? 0;
  const drainingReason = () => computeDrainingReason(props.computer);
  const draining = () => drainingReason() !== null;
  // Stopping ends a billed Computer now. The owner keeps it while the Chat is
  // idle, because the Space refuses a Stop with a Run or watcher in flight, and
  // never on an always-on Space or a Computer this Space does not bill.
  const canStopComputer = () =>
    props.computer?.kind === "hosted" &&
    props.computer.owner === props.accountId &&
    props.status === "idle" &&
    capability() !== null &&
    computeSupported() &&
    capability()?.always_on !== true &&
    props.computer.asleep !== true &&
    (props.computer.online === true || props.computer.starting === true) &&
    !stopping();
  async function stopComputer() {
    const computer = props.computer;
    if (computer === null || stopping()) return;
    setStopping(true);
    setStopFailed(false);
    try {
      await props.commands.command("computer_stop", { computer: computer.id });
      // Stopping ends the charge the panel exists to control; leaving it open
      // would keep a now-sleeping Computer in front of the reader.
      props.onClose?.();
    } catch {
      setStopFailed(true);
    } finally {
      setStopping(false);
    }
  }
  // Only an awake Desktop reads as online; a sleeping or starting one is a
  // plain state, not an offline alarm. An SSH Computer reads as online while
  // the Space reports it Ready or Connected.
  const computerOnline = (): boolean =>
    desktopState() === "awake" || (desktopState() === null && props.computer?.online === true);

  // What the clickable preview says it opens.
  const previewText = (): string => {
    if (desktopState() === "asleep") return t("computer.panel.desktopAsleep");
    if (desktopState() === "starting") return t("computer.panel.desktopStarting");
    return t("computer.panel.screen");
  };
  // The compact status row for a Computer that offers no screen to this client.
  const compactText = (): string => {
    const computer = props.computer;
    if (computer === null) return t("chat.loading");
    if (computer.kind === "ssh") return t("computer.panel.sshNoScreen");
    if (computer.kind === "local") {
      if (computer.screen !== true) return t("computer.panel.localNoScreen");
      return localHere() ? t("computer.panel.localScreenHere") : t("computer.panel.localScreen");
    }
    if (computer.kind === "hosted") return t("computer.panel.noScreen");
    return t("chat.loading");
  };

  // Short verb action on the horizontal Computer card.
  const previewAction = (): string =>
    desktopState() === "asleep" ? t("computer.panel.wakeAction") : t("computer.panel.openAction");

  // A reader whose pointer or keyboard is on a screen entry is about to open the
  // Screen: warm its chunk while the press is still coming. The local-here
  // Computer keeps its screen on this device, so it stays out of the gate.
  const warmScreen = () => {
    if (screenAvailable(props.computer, props.bot, props.accountId, props.localComputerId)) {
      preloadScreenPanel();
    }
  };

  return (
    <aside class="computer" aria-labelledby="computer-panel-title">
      <div class="computer__head">
        <h2 class="computer__title" id="computer-panel-title">
          {t("computer.panel.title")}
        </h2>
        <Show when={props.onClose}>
          {(close) => (
            <button
              class="icon-btn computer__close"
              type="button"
              aria-label={t("computer.panel.close")}
              title={t("computer.panel.close")}
              onClick={() => close()()}
            >
              <Icon name="x" size="sm" />
            </button>
          )}
        </Show>
      </div>

      {/* A Bot that may use more than its Home Computer picks the machine the
          panel shows with one pill per Computer. The Run's own target is
          followed until the reader picks another, and the machine the Run works
          on now keeps its live mark wherever the pick stands. */}
      <Show when={multi()}>
        <fieldset class="computer__targets" aria-label={t("chat.target.label")}>
          <For each={targets()}>
            {(target) => (
              <button
                type="button"
                class={`computer__target${chosen()?.id === target.id ? " computer__target--selected" : ""}${actingId() === target.id ? " computer__target--acting" : ""}`}
                aria-pressed={chosen()?.id === target.id ? "true" : "false"}
                data-computer={target.id}
                onClick={() => setPinned(target.id)}
              >
                <span class="computer__target-name">
                  {target.home ? displayName() : target.computer.name}
                </span>
                <span class="computer__target-state">
                  <span
                    class={`computer__status-dot${online(target) ? " computer__status-dot--online" : ""}`}
                    aria-hidden="true"
                  />
                  <span>
                    {sshState(target.computer) ??
                      (online(target) ? t("chat.online") : t("chat.offline"))}
                  </span>
                  <Show when={target.home}>
                    <span class="computer__target-tag">{t("chat.target.home")}</span>
                  </Show>
                  <Show when={actingId() === target.id}>
                    <span class="computer__target-acting">
                      <span class="computer__target-pulse" aria-hidden="true" />
                      {t("chat.target.acting")}
                    </span>
                  </Show>
                </span>
              </button>
            )}
          </For>
        </fieldset>
      </Show>

      {/* A granted Computer is not the machine the Bot lives on: the Chat's
          Screen and Stop control stay with the Home Computer. The selection
          still says what the chosen machine is, and why its screen stays out
          rather than leaving the preview blank. */}
      <Show when={multi() && !onHome() ? chosen() : null}>
        {(target) => (
          <div class="computer__target-detail" data-computer={target().id}>
            <div class="computer__screen computer__screen--compact">
              <Icon name="monitor" size="lg" />
              <span class="computer__screen-text">
                {target().computer.kind === "ssh"
                  ? t("computer.panel.sshNoScreen")
                  : target().computer.screen === true
                    ? t("chat.target.screenUnavailable")
                    : t("computer.panel.localNoScreen")}
              </span>
            </div>
            <Show when={target().computer.screen === true}>
              <p class="computer__note">{t("chat.target.screenElsewhere")}</p>
            </Show>
            <Show when={target().computer.kind === "ssh"}>
              <p class="computer__note">{t("computer.panel.sshNoScreenNote")}</p>
            </Show>
            <section class="computer__details" aria-labelledby="computer-target-details-title">
              <h3 class="computer__section" id="computer-target-details-title">
                {t("computer.panel.details")}
              </h3>
              <dl class="computer__facts">
                <div class="computer__fact">
                  <dt>{t("bot.computer.name")}</dt>
                  <dd>{target().computer.name}</dd>
                </div>
                <div class="computer__fact">
                  <dt>{t("bot.computer.kind")}</dt>
                  <dd>{computerKind(target().computer)}</dd>
                </div>
                <div class="computer__fact">
                  <dt>{t("bot.computer.status")}</dt>
                  <dd>
                    <span class={online(target()) ? "state-text state-text--online" : "state-text"}>
                      {sshStateWithReason(target().computer) ??
                        (online(target()) ? t("chat.online") : t("chat.offline"))}
                    </span>
                  </dd>
                </div>
                <div class="computer__fact">
                  <dt>{t("bot.computer.sharing")}</dt>
                  <dd>{computerSharing(target().computer.sharing)}</dd>
                </div>
                <Show when={sshEndpoint(target().computer) !== null}>
                  <div class="computer__fact">
                    <dt>{t("bot.computer.sshAddress")}</dt>
                    <dd class="mono">{sshEndpoint(target().computer)}</dd>
                  </div>
                  <div class="computer__fact">
                    <dt>{t("bot.computer.access")}</dt>
                    <dd>{sshReadOnly(target().computer)}</dd>
                  </div>
                </Show>
                <Show when={target().computer.workspace !== ""}>
                  <div class="computer__fact computer__fact--workspace">
                    <dt>
                      {t(
                        target().computer.kind === "ssh"
                          ? "bot.computer.remoteDir"
                          : "bot.computer.workspace",
                      )}
                    </dt>
                    <dd class="computer__workspace">
                      <span
                        class="mono computer__workspace-path"
                        title={target().computer.workspace}
                      >
                        {target().computer.workspace}
                      </span>
                    </dd>
                  </div>
                </Show>
              </dl>
            </section>
          </div>
        )}
      </Show>

      <Show when={onHome()}>
        {/* Grok Bot-style compact horizontal Computer card: name, status, and
          action on the left with a 16:10 mini screen thumbnail on the right. */}
        <Show when={preview()}>
          <button
            class="computer__screen computer__screen--button"
            type="button"
            onClick={props.onWatch}
            onPointerEnter={warmScreen}
            onFocus={warmScreen}
          >
            <span class="computer__screen-meta">
              <span class="computer__screen-title">{displayName()}</span>
              <span class="computer__screen-text">{previewText()}</span>
              <span class="computer__screen-cta">
                <span
                  class={`computer__status-dot${computerOnline() ? " computer__status-dot--online" : ""}`}
                  aria-hidden="true"
                />
                {previewAction()}
              </span>
            </span>
            <span class="computer__thumb" aria-hidden="true">
              <Icon name="monitor" size="md" />
            </span>
          </button>
        </Show>
        {/* A Computer with no screen keeps the compact status row. */}
        <Show when={!screenOffered()}>
          <div class="computer__screen computer__screen--compact">
            <Icon name="monitor" size="lg" />
            <span class="computer__screen-text">{compactText()}</span>
          </div>
        </Show>
        <Show when={note()}>
          {(kind) => (
            <p class="computer__note">
              {kind() === "screen"
                ? t("computer.panel.screenNote")
                : kind() === "local"
                  ? localViewing()
                    ? t("computer.panel.localScreenNote")
                    : t("computer.panel.localViewingUnavailable")
                  : kind() === "ssh"
                    ? t("computer.panel.sshNoScreenNote")
                    : t("computer.panel.noScreenNote")}
            </p>
          )}
        </Show>
        {/* A draining Computer is winding down after its usage ran out; the
          Workspace stays, so the reader is told the files are safe. The
          server's reason names the actual limit: usage, an Operator pause, or
          a ban. */}
        <Show when={draining()}>
          <p class="computer__drain" role="status">
            {t("computer.panel.drainingReason", { reason: drainingReason() ?? "" })}
          </p>
        </Show>
        <Show
          when={
            props.computer?.kind === "hosted" &&
            computeSupported() &&
            capability()?.compute_paused === true
          }
        >
          <p class="computer__note">{t("computer.panel.computePaused")}</p>
        </Show>
        <Show when={props.computer?.kind === "hosted" && computeSupported() && computeRate() > 0}>
          <p class="computer__compute">
            {t("computer.panel.computeRate", { rate: formatHourlyRate(computeRate()) })}
          </p>
        </Show>
        <Show when={canStopComputer()}>
          <div class="computer__controls">
            <button
              class="btn btn--quiet btn--sm computer__stop"
              type="button"
              disabled={stopping()}
              onClick={() => void stopComputer()}
            >
              <Icon name="stop" size="sm" />
              {stopping() ? t("computer.panel.stopping") : t("computer.panel.stop")}
            </button>
          </div>
        </Show>
        <Show when={stopFailed()}>
          <p class="computer__note" role="alert">
            {t("computer.panel.stopFailed")}
          </p>
        </Show>
        <Show when={props.computer?.kind === "local" && props.computer.screen === true}>
          <Show when={viewers() > 0}>
            <p class="computer__viewers" role="status">
              {viewers() === 1
                ? t("computer.panel.viewers.one")
                : t("computer.panel.viewers.many", { count: viewers() })}
            </p>
          </Show>
          <Show when={localWatchable()}>
            <button
              class="btn btn--quiet computer__watch"
              type="button"
              onClick={props.onWatch}
              onPointerEnter={warmScreen}
              onFocus={warmScreen}
            >
              <Icon name="monitor" size="sm" />
              {t("computer.panel.watch")}
            </button>
          </Show>
        </Show>
      </Show>

      <section class="computer__work" aria-labelledby="computer-work-title">
        <h3 class="computer__work-title" id="computer-work-title">
          {t("computer.work.title")}
        </h3>
        <p class={`computer__state computer__state--${props.status}`}>{statusOf(props.status)}</p>
        <Show
          when={plan().total > 0}
          fallback={
            <Show when={step() > 0}>
              <p class="computer__now">
                <span>{t("chat.activity.step", { count: step() })}</span>
                <Show when={tool()}>
                  {(name) => (
                    <>
                      <span class="computer__dot" aria-hidden="true">
                        ·
                      </span>
                      <span class="computer__tool">{name()}</span>
                    </>
                  )}
                </Show>
              </p>
            </Show>
          }
        >
          <div class="computer__progress">
            <span
              class="computer__bar"
              role="progressbar"
              aria-label={t("bot.activity.plan")}
              aria-valuemin={0}
              aria-valuemax={plan().total}
              aria-valuenow={plan().done}
              aria-valuetext={t("chat.activity.progress", {
                done: plan().done,
                total: plan().total,
              })}
            >
              <span class="computer__bar-fill" style={{ width: `${percent()}%` }} />
            </span>
            <span class="computer__count">
              {t("chat.activity.plan.count", { done: plan().done, total: plan().total })}
            </span>
          </div>
        </Show>
      </section>

      <Show when={subagents().length > 0}>
        <section class="computer__subagents" aria-labelledby="computer-subagents-title">
          <h3 class="computer__section" id="computer-subagents-title">
            {t("chat.subagent.title")}
          </h3>
          <SubagentList
            items={subagents()}
            commands={props.commands}
            accountId={props.accountId}
            onChanged={refreshRecent}
          />
        </section>
      </Show>

      <Show when={onHome()}>
        <Show when={props.computer?.kind === "local"}>
          <section class="computer__apps" aria-labelledby="computer-apps-title">
            <h3 class="computer__section" id="computer-apps-title">
              {t("computer.appControl.title")}
            </h3>
            <dl class="computer__facts">
              <div class="computer__fact">
                <dt>{t("computer.appControl.status")}</dt>
                <dd>
                  {props.computer?.app_control === true
                    ? t("computer.appControl.available")
                    : t("computer.appControl.unavailable")}
                </dd>
              </div>
              <div class="computer__fact">
                <dt>{t("computer.appControl.access")}</dt>
                <dd>{t("computer.appControl.ownerOnly")}</dd>
              </div>
            </dl>
          </section>
        </Show>

        <Show when={(props.computer?.permissions?.length ?? 0) > 0}>
          <section class="computer__permissions" aria-labelledby="computer-permissions-title">
            <h3 class="computer__section" id="computer-permissions-title">
              {t("computer.panel.permissions")}
            </h3>
            <dl class="computer__facts">
              <For each={props.computer?.permissions ?? []}>
                {(permission) => (
                  <div class="computer__fact">
                    <dt>{permissionKind(permission.kind)}</dt>
                    <dd>{permissionState(permission.state)}</dd>
                  </div>
                )}
              </For>
            </dl>
          </section>
        </Show>

        <Show
          when={props.computer}
          fallback={
            <p class="computer__loading" role="status">
              {t("chat.loading")}
            </p>
          }
        >
          {(computer) => (
            <section class="computer__details">
              <h3 class="computer__section">{t("computer.panel.details")}</h3>
              <dl class="computer__facts">
                <div class="computer__fact">
                  <dt>{t("bot.computer.name")}</dt>
                  <dd>{displayName()}</dd>
                </div>
                <div class="computer__fact">
                  <dt>{t("bot.computer.kind")}</dt>
                  <dd>{computerKind(computer())}</dd>
                </div>
                <div class="computer__fact">
                  <dt>{t("bot.computer.status")}</dt>
                  <dd>
                    <span class={computerOnline() ? "state-text state-text--online" : "state-text"}>
                      {computerState()}
                    </span>
                  </dd>
                </div>
                <div class="computer__fact">
                  <dt>{t("bot.computer.sharing")}</dt>
                  <dd>{computerSharing(computer().sharing)}</dd>
                </div>
                <Show when={sshEndpoint(computer()) !== null}>
                  <div class="computer__fact">
                    <dt>{t("bot.computer.sshAddress")}</dt>
                    <dd class="mono">{sshEndpoint(computer())}</dd>
                  </div>
                  <div class="computer__fact">
                    <dt>{t("bot.computer.access")}</dt>
                    <dd>{sshReadOnly(computer())}</dd>
                  </div>
                </Show>
                {/* A Local Computer's record names no Workspace: the machine keeps
                  it, and the Space holds no copy. Say nothing rather than invent
                  one. Long paths truncate onto one line with a quiet copy action. */}
                <Show when={computer().workspace !== ""}>
                  <div class="computer__fact computer__fact--workspace">
                    <dt>
                      {t(
                        computer().kind === "ssh"
                          ? "bot.computer.remoteDir"
                          : "bot.computer.workspace",
                      )}
                    </dt>
                    <dd class="computer__workspace">
                      <span class="mono computer__workspace-path" title={computer().workspace}>
                        {computer().workspace}
                      </span>
                      <button
                        class="computer__copy"
                        type="button"
                        aria-label={copyWorkspaceLabel()}
                        title={copyWorkspaceLabel()}
                        data-state={copyState()}
                        onClick={() => void copyWorkspace(computer().workspace)}
                      >
                        <Icon
                          name={
                            copyState() === "copied"
                              ? "check"
                              : copyState() === "failed"
                                ? "alert"
                                : "copy"
                          }
                          size="sm"
                        />
                      </button>
                      <span class="md-sr" role="status" aria-live="polite">
                        {copyState() === "idle" ? "" : copyWorkspaceLabel()}
                      </span>
                    </dd>
                  </div>
                </Show>
              </dl>
            </section>
          )}
        </Show>
      </Show>
    </aside>
  );
}
