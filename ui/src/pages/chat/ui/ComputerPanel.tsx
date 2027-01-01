import type { JSX } from "@solidjs/web";
import { createEffect, createMemo, createSignal, For, onCleanup, Show, untrack } from "solid-js";
import {
  type Bot,
  type ChatStatus,
  type Commands,
  type Computer,
  type ComputerCapability,
  computerComputeSupported,
  computerOffersScreen,
  type Message,
  type RunActivity,
  type RunListItem,
} from "@/shared/api";
import { hasLockedDesktopSession, locale, permissionKind, permissionState, t } from "@/shared/i18n";
import {
  canAdjustBackgroundLimit,
  canEditComputerUpdatePolicy,
  computerDisplayName,
  computerUpdateAvailableHint,
  computerUpdateHandedOff,
  computerUpdateIdentityOf,
  computerUpdateProgressText,
  computerUpdateReason,
  computerUpdateStatusLabel,
  createComputerUpdateFollow,
  createProcessList,
  followedComputerUpdateView,
  type HostedWorkerState,
  hostedWorkerState,
  hostedWorkerStateLabel,
  ignoreComputerUpdate,
  isComputerUpdateIgnored,
  isCurrentComputer,
  isWindowsComputer,
  missingCapabilitiesSummary,
  runningProcesses,
  sessionsOf,
  watchProcessChanges,
} from "@/shared/lib/computers";
import { budgetFailureCopy, localizedFailureCopy } from "@/shared/lib/errors";
import {
  cleanWorkTitle,
  dateTimeLabel,
  dayLabel,
  isToday,
  plainPreview,
  timeOfDay,
} from "@/shared/lib/format";
import {
  computeAwakeSeconds,
  computeDrainingReason,
  formatComputeDuration,
  formatCreditsHourlyRate,
  formatHourlyRate,
} from "@/shared/lib/usage";
import Banner from "@/shared/ui/Banner";
import Button from "@/shared/ui/Button";
import CopyableValue from "@/shared/ui/CopyableValue";
import Disclosure from "@/shared/ui/Disclosure";
import Icon from "@/shared/ui/Icon";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import RunStatusMark, { type RunMarkStatus } from "@/shared/ui/RunStatusMark";
import { LoadingState } from "@/shared/ui/Spinner";
import { BackgroundProcessPeek } from "@/widgets/background-processes";
import { ComputerUpdateControls, ComputerUpdatePolicyControl } from "@/widgets/computer-update";
import {
  type ActiveWorkController,
  activeCounts,
  createActiveWorkController,
  isAggregate,
  runTitle,
  waitingIcon,
  waitingRun,
} from "../model/activeWork";
import {
  canStopHostedComputer,
  computerKind,
  computerSharing,
  isComputerTool,
  localComputerCanWatch,
  localComputerIsHere,
  sshEndpoint,
  sshReadOnly,
  sshStateWithReason,
} from "../model/computer";
import { planProgress } from "../model/runs";
import type { ScreenState } from "../model/screen";
import ActiveCounts from "./active/ActiveCounts";
import { exportConversation } from "./exportConversation";
import { preloadScreenPanel, screenAvailable } from "./preloadScreenPanel";
import SidebarSchedule, { type SidebarScheduleProps } from "./SidebarSchedule";
import "./ComputerPanel.css";

export { COMPUTER_PANEL_MEDIA } from "../model/panels";

interface ComputerPanelProps {
  // The Bot whose Chat is on screen, while the page has read it.
  bot: Bot | null;
  // The Computer the Bot works on, from the same read.
  computer: Computer | null;
  // Hosted computer capabilities already read by ChatPage, avoiding a duplicate
  // `computer_capabilities` command when both surfaces mount together.
  computerCapability?: ComputerCapability | null;
  // Every Computer the page knows, so a granted one is shown by the name and
  // online state its owner gave it. A Bot without a grant needs none of them.
  computers?: Computer[];
  // What the Chat is doing, from its merged projection: the header and this
  // panel read the same word.
  status: ChatStatus;
  // The page cannot confirm live work while out of touch: show idle without
  // reading recent work until a reconnect reconciles the Chat.
  connectionUncertain?: boolean;
  // The Run the page follows, while it has any: its step, tools, and plan.
  activity: RunActivity | null;
  // The signed-in User, so a remote Local screen is offered only to its owner.
  accountId: string;
  // Whether the signed-in User is a Space Owner or Admin, for quota wording.
  viewerIsAdmin?: boolean;
  commands: Commands;
  conversationId: string | null;
  // The current Chat's loaded Messages. The last Run names its request from
  // the exact Message that started it, never from another Chat's preview.
  messages?: readonly Message[];
  // The Computer paired to this desktop shell, null in a browser, and undefined
  // only while the shell's one-shot read is pending.
  localComputerId?: string | null;
  // Whether the user opted into the `local_app_control` experimental feature.
  localAppControlEnabled?: boolean;
  // Opens the Chat's existing screen surface. The Local connection is read-only.
  onWatch: () => void;
  // Opens the Run in the page's one Run details reader.
  onOpenRun?: (run: string, trigger: HTMLElement) => void;
  // Opens the current Run's plan quick look, when the row shows a readable,
  // working Run with a real plan. The page owns the live plan and Stop.
  onOpenPlan?: (run: string, trigger: HTMLElement) => void;
  // The Groups the Space knows, so a last Run in a Group names its origin.
  groupIds?: string[];
  // Whether the Chat's Screen is open over the conversation. The static
  // preview collapses while it is, so one Computer never shows two screens.
  screenOpen?: boolean;
  // What the open Screen reports it is doing, so the row states the real
  // screen fact instead of assuming an open panel means a live picture.
  screenState?: ScreenState | null;
  // The Bot overview's scheduled tasks. The Chat page owns the read and the
  // writes; the panel is handed the record as one group so a standalone panel
  // (or a Group's panel) simply leaves the section out.
  schedule?: SidebarScheduleProps;
  // The Bot's live active work, shared with the Chat page's queue row and
  // drawer. Standalone panels read it themselves.
  activeWork?: ActiveWorkController;
  onOpenActiveWork?: (trigger: HTMLElement) => void;
  // Opens Settings → Computers at this Computer's detail page.
  onOpenComputerSettings?: (computer: string) => void;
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
    if (typeof action.tool === "string" && isComputerTool(action.tool, action.server)) {
      return home;
    }
  }
  return null;
}

// The row's short time: the clock while the Run started today, and the
// calendar day otherwise so an older Run never reads as just now. The opened
// Run details keep the exact start time and duration.
function recentTimeLabel(started: string): string {
  const date = new Date(started);
  if (Number.isNaN(date.getTime())) return "";
  return isToday(date) ? timeOfDay(started) : dayLabel(started, locale());
}

// The row that opens a Run: the current work or the Bot's last Run. With a
// reader action the whole row is one button; without one the same facts stay
// a plain row and claim no action.
function OngoingRow(props: {
  status: RunMarkStatus;
  title: string;
  sub: JSX.Element;
  paused?: boolean;
  onOpen?: (trigger: HTMLElement) => void;
}) {
  const content = () => (
    <>
      <RunStatusMark status={props.status} paused={props.paused} class="computer__ongoing-mark" />
      <span class="computer__ongoing-text">
        <span class="computer__ongoing-title">{props.title}</span>
        <Show when={props.sub}>{(sub) => <span class="computer__ongoing-sub">{sub()}</span>}</Show>
      </span>
      <Show when={props.onOpen}>
        <Icon name="chevron-right" size="sm" class="computer__ongoing-chev" />
      </Show>
    </>
  );
  return (
    <Show
      when={props.onOpen !== undefined}
      fallback={<div class="computer__ongoing">{content()}</div>}
    >
      <button
        type="button"
        class="computer__ongoing"
        onClick={(event) => props.onOpen?.(event.currentTarget)}
      >
        {content()}
      </button>
    </Show>
  );
}

// The Bot's description as the profile reads it: the words the owner wrote,
// four lines at most, with an in-place expand when they run longer. An empty
// description leaves the whole block out; the working instructions never fill
// in for it, because those are the Bot's rules, not what the Bot is for.
function About(props: { description: string }) {
  const [expanded, setExpanded] = createSignal(false);
  const [overflows, setOverflows] = createSignal(false);
  let body: HTMLParagraphElement | undefined;
  let observer: ResizeObserver | undefined;
  // Read the clamp only while the text is clamped: an expanded paragraph has
  // no overflow, so it would always look short.
  function measure() {
    const element = body;
    // A detached paragraph (the description cleared while it was open) has no
    // box to measure; its own absence is what the reader sees.
    if (element === undefined || expanded() || !element.isConnected) return;
    setOverflows(element.scrollHeight > element.clientHeight + 1);
  }
  // The paragraph owns its observer, because its box is the thing that changes:
  // the ref callback runs once the element exists, so this is the only place
  // that can both create the observer and hand it the element. The activity
  // column is resizable, and a drag changes only a CSS variable, so a window
  // resize never fires; the observer is what keeps the four-line decision
  // current when the column is dragged narrower or wider.
  function bind(element: HTMLParagraphElement) {
    body = element;
    observer?.disconnect();
    queueMicrotask(measure);
    if (typeof ResizeObserver === "undefined") return;
    observer = new ResizeObserver(measure);
    observer.observe(element);
  }
  // A browser without a ResizeObserver still follows the viewport, which is
  // where the column's width comes from when it is not being dragged.
  const onResize = () => measure();
  window.addEventListener("resize", onResize);
  onCleanup(() => {
    window.removeEventListener("resize", onResize);
    observer?.disconnect();
  });
  createEffect(
    () => props.description,
    () => {
      setExpanded(false);
      setOverflows(false);
      queueMicrotask(measure);
    },
  );
  return (
    <Show when={props.description.trim() !== ""}>
      <section class="computer__about" data-bot-about aria-labelledby="computer-about-title">
        <h3 class="computer__work-title" id="computer-about-title">
          {t("bot.sidebar.about")}
        </h3>
        {/* The description and its expand control share one quiet card, the
            way every other group on the profile does: the words at the top,
            then one full-width row to open or close them. */}
        <div class="computer__about-card">
          <p
            ref={bind}
            id="computer-about-text"
            class="computer__about-text"
            data-bot-about-text
            data-expanded={expanded() ? "true" : undefined}
          >
            {props.description}
          </p>
          <Show when={overflows() || expanded()}>
            <button
              type="button"
              class="computer__about-toggle"
              data-bot-about-toggle
              aria-expanded={expanded() ? "true" : "false"}
              aria-controls="computer-about-text"
              onClick={() => {
                setExpanded(!expanded());
                if (!expanded()) queueMicrotask(measure);
              }}
            >
              {expanded() ? t("bot.sidebar.about.less") : t("bot.sidebar.about.more")}
              <Icon name={expanded() ? "chevron-up" : "chevron-down"} size="sm" />
            </button>
          </Show>
        </div>
      </section>
    </Show>
  );
}

// The Computer a Bot works on, as the Chat shows it beside the roster: its
// name, kind, status, sharing, and the Workspace the Space names. This machine's
// Local screen is status-only; another browser may open a read-only viewer.
export default function ComputerPanel(props: ComputerPanelProps) {
  const [capability, setCapability] = createSignal<ComputerCapability | null>(null);
  const [stopping, setStopping] = createSignal(false);
  const [stopFailed, setStopFailed] = createSignal(false);
  const [waking, setWaking] = createSignal(false);
  const [wakeFailed, setWakeFailed] = createSignal(false);
  // The permission guide request is one in-flight operation per panel; its
  // answer names the next step for the reader.
  const [permissionBusy, setPermissionBusy] = createSignal<string | null>(null);
  const [permissionFeedback, setPermissionFeedback] = createSignal<string | null>(null);
  const [exportBusy, setExportBusy] = createSignal(false);
  const [exportStatus, setExportStatus] = createSignal<string | null>(null);
  const [exportError, setExportError] = createSignal<string | null>(null);
  let exportGeneration = 0;
  onCleanup(() => {
    exportGeneration += 1;
  });
  createEffect(
    () => props.conversationId,
    () => {
      exportGeneration += 1;
      setExportBusy(false);
      setExportStatus(null);
      setExportError(null);
    },
  );
  async function exportCurrentChat(): Promise<void> {
    const chatId = props.conversationId;
    if (!chatId || exportBusy()) return;
    const current = ++exportGeneration;
    const exportFileName = `${props.bot?.name.trim() || "chat"}.md`;
    setExportBusy(true);
    setExportStatus(null);
    setExportError(null);
    try {
      const result = await exportConversation(chatId, exportFileName);
      if (current !== exportGeneration || props.conversationId !== chatId) return;
      if (!result.ok) {
        setExportError(result.error ?? t("chat.export.failed"));
      } else if (result.saved && !result.canceled) {
        setExportStatus(
          result.path ? t("chat.export.savedPath", { path: result.path }) : t("chat.export.saved"),
        );
      }
    } finally {
      if (current === exportGeneration) setExportBusy(false);
    }
  }
  // Bumping this re-reads the browser's ignored-update preference after the
  // reader hides one available-update hint.
  const [ignoredUpdates, setIgnoredUpdates] = createSignal(0);
  // The Stop control confirms the sleep when background processes would end
  // with it, so the count is read when the control arms and again when it
  // confirms.
  const [armedStop, setArmedStop] = createSignal(false);
  const [runningHere, setRunningHere] = createSignal<number | null>(null);
  // Every read of that count is tagged, so a slow answer for one Computer or
  // an older arming cannot overwrite the confirmation now on screen.
  let stopCount = 0;
  // A billed Computer's `Awake · Xm` must move on its own; one interval serves
  // the whole panel and only runs while the Computer reports a start.
  const [now, setNow] = createSignal(Date.now());
  // An update its owner starts here: the Space answers at once and the
  // Computer reports stages, so the machine is read again until the update
  // ends. The reads are the same `computer_list` the page reads; the newest
  // view of each machine stays here so the panel shows a stage the page's own
  // read has not reached yet. Switching to another Bot leaves them behind.
  const updateFollow = createComputerUpdateFollow({
    apply: (computer) => props.commands.command("computer_apply_update", { computer }),
    read: async (computer) => {
      const computers = await props.commands.command("computer_list");
      return computers.find((known) => known.id === computer) ?? null;
    },
    setPolicy: async (computer, policy) => {
      try {
        return await props.commands.command("computer_set_update_policy", {
          computer,
          policy,
        });
      } catch {
        return null;
      }
    },
  });
  createEffect(
    () => `${props.computer?.id ?? ""}\u0000${(props.bot?.granted_computers ?? []).join("\u0000")}`,
    (identity, previous) => {
      if (previous !== undefined && identity !== previous) updateFollow.reset();
    },
  );
  // What this Space bills Hosted Compute at, read once per shown Computer. The
  // Chat shell reads abilities on its own; this panel only needs the rate, the
  // pause switch, and whether the Space keeps Computers awake.
  createEffect(
    () =>
      props.computerCapability !== undefined
        ? false
        : props.computer?.kind === "hosted"
          ? props.computer.id
          : null,
    (id) => {
      if (id === false) return;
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
  const resolvedCapability = (): ComputerCapability | null =>
    props.computerCapability !== undefined ? props.computerCapability : capability();
  createEffect(
    () => props.computer?.id,
    () => {
      stopCount += 1;
      setStopping(false);
      setStopFailed(false);
      setWaking(false);
      setWakeFailed(false);
      setPermissionBusy(null);
      setPermissionFeedback(null);
      // A confirmation and its count belong to the Computer that was on screen
      // when the reader armed them; another machine starts unarmed and unknown.
      setArmedStop(false);
      setRunningHere(null);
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
  const paused = () => props.connectionUncertain === true;
  const effectiveStatus = () => (paused() && props.status === "working" ? "idle" : props.status);
  const chatWorking = () =>
    effectiveStatus() === "working" ||
    effectiveStatus() === "waiting" ||
    effectiveStatus() === "failed";
  const localActiveWork =
    props.activeWork === undefined
      ? createActiveWorkController({
          commands: props.commands,
          botId: () => props.bot?.id ?? null,
          uncertain: () => paused(),
        })
      : null;
  const activeWork = () => props.activeWork ?? localActiveWork!;
  const activeData = () => activeWork().data();
  const activeTotal = () => activeCounts(activeData()).total;
  const showSummary = () => {
    const data = activeData();
    return data !== null && isAggregate(data, props.conversationId);
  };
  // The Computers the panel offers: the Bot's Home Computer, then each Local
  // Computer a Computer Grant lets it use. Each machine keeps its own row.
  const targets = (): PanelTarget[] => {
    const list: PanelTarget[] = [];
    const home = props.computer;
    if (home !== null) list.push({ id: home.id, computer: home, home: true });
    for (const id of props.bot?.granted_computers ?? []) {
      if (list.some((target) => target.id === id)) continue;
      const known = (props.computers ?? []).find((computer) => computer.id === id);
      if (known && isCurrentComputer(known)) list.push({ id, computer: known, home: false });
    }
    return list;
  };
  // The Computer the Run works on now: the newest action's target while the Run
  // is in flight. No grant means the only target is the Home Computer.
  const actingId = (): string | null => {
    if (!chatWorking()) return null;
    const acting = latestActionComputer(props.activity, props.bot?.computer ?? null);
    return acting !== null && targets().some((target) => target.id === acting) ? acting : null;
  };
  const actingTarget = (): PanelTarget | null => {
    const acting = actingId();
    return acting === null ? null : (targets().find((target) => target.id === acting) ?? null);
  };
  // Whether the target can be reached now. An SSH Computer reports Ready or
  // Connected as online and Unreachable as not; the word it reads comes from
  // the state the Space records, not this boolean.
  const online = (target: PanelTarget): boolean =>
    target.home ? computerOnline() : target.computer.online === true;
  // The Home Computer's processes keep their own list under its row; a granted
  // Computer reads its own below.
  const processList = createProcessList(props.commands, () =>
    props.computer === null ? null : { computer: props.computer.id },
  );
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
  // The explanation under the machine: how a Screen behaves, or why one is
  // absent. It is steady-state copy, so it sits with the facts rather than in
  // the live card.
  const noteText = (): string | null => {
    const kind = note();
    if (kind === null) return null;
    if (kind === "screen") return t("computer.panel.screenNote");
    if (kind === "local") {
      return localViewing()
        ? t("computer.panel.localScreenNote")
        : t("computer.panel.localViewingUnavailable");
    }
    if (kind === "ssh") return t("computer.panel.sshNoScreenNote");
    return t("computer.panel.noScreenNote");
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
    return computerDisplayName(computer, props.computers ?? []);
  };
  // A Desktop states its worker's phase; a Computer without a screen keeps the
  // state word the record and its channel agree on. Only a Hosted Computer is
  // billed for Compute, so a Local Computer never reads a billing phase from
  // the Space's Compute capability, and an SSH Computer reports Ready,
  // Connected, or Unreachable instead.
  const desktopState = (): HostedWorkerState | null => {
    const computer = props.computer;
    // A Hosted Computer bills while it is awake whether or not it offers a
    // screen, so the worker phase is shown for either capability.
    const hostedCompute = computer?.kind === "hosted" && computeSupported();
    return hostedWorkerState(computer, screenOffered() || hostedCompute);
  };
  const computerState = (): string => {
    const home =
      props.computers?.find((known) => known.id === props.computer?.id) ?? props.computer;
    if (home && !isCurrentComputer(home)) return t("settings.computers.status.notPaired");
    const state = desktopState();
    if (state !== null) {
      if (state === "awake") {
        const seconds = computeAwakeSeconds(props.computer, now());
        return seconds === null
          ? hostedWorkerStateLabel(state)
          : `${hostedWorkerStateLabel(state)} · ${formatComputeDuration(seconds)}`;
      }
      return hostedWorkerStateLabel(state);
    }
    const ssh = sshStateWithReason(props.computer);
    if (ssh !== null) return ssh;
    const shownHome = props.computer === null ? null : shownOf(props.computer);
    if (shownHome?.kind === "local") {
      const updateWord = localUpdateWord(shownHome);
      if (updateWord !== null) return updateWord;
    }
    return props.computer?.online === true ? t("chat.online") : t("chat.offline");
  };
  const computeSupported = () => computerComputeSupported(resolvedCapability());
  const computeRate = () => resolvedCapability()?.compute_rate_micro_usd_per_hour ?? 0;
  const drainingReason = () => computeDrainingReason(props.computer);
  const draining = () => drainingReason() !== null;
  // Stopping ends a billed Computer now. The owner keeps it while the Chat is
  // idle, because the Space refuses a Stop with a Run or watcher in flight, and
  // never on an always-on Space or a Computer this Space does not bill.
  const canStopComputer = () =>
    canStopHostedComputer(props.computer, props.accountId, resolvedCapability(), {
      status: effectiveStatus(),
    });
  async function stopComputer() {
    const computer = props.computer;
    if (computer === null || stopping()) return;
    setStopping(true);
    setStopFailed(false);
    try {
      await props.commands.command("computer_stop", { computer: computer.id });
      if (props.computer?.id === computer.id) {
        setArmedStop(false);
        // The sleeping Computer ended its background processes with it.
        processList.refresh();
      }
    } catch {
      if (props.computer?.id === computer.id) setStopFailed(true);
    } finally {
      if (props.computer?.id === computer.id) setStopping(false);
    }
  }
  // What stopping this Computer would end with it. The count is read when the
  // control arms, so the confirmation can name the sessions that go down
  // instead of promising a bare sleep.
  async function countRunningProcesses(computer: string): Promise<number | null> {
    try {
      const answer = await props.commands.command("background_process_list", { computer });
      return runningProcesses(sessionsOf(answer)).length;
    } catch {
      return null;
    }
  }
  // The one place the confirmation's count is written: the newest read wins,
  // and only while it still describes the armed Computer.
  async function readRunningHere(computer: string) {
    const current = ++stopCount;
    const count = await countRunningProcesses(computer);
    if (current !== stopCount) return;
    if (props.computer?.id !== computer || !armedStop()) return;
    setRunningHere(count);
  }
  async function armStopComputer() {
    const computer = props.computer;
    if (computer === null) return;
    setArmedStop(true);
    // The count is unknown until the read answers: the confirmation must not
    // promise "no processes" from a stale list or a failed read.
    setRunningHere(null);
    await readRunningHere(computer.id);
  }
  // While the confirmation waits, a process starting or ending on the shown
  // Computer changes what the sleep would end. The count follows the wake
  // instead of freezing the answer from the moment the reader armed it.
  createEffect(
    () => (armedStop() ? (props.computer?.id ?? null) : null),
    (computer) => {
      if (computer === null) return;
      return watchProcessChanges(props.commands, (changed) => {
        if (changed !== "" && changed !== computer) return;
        void readRunningHere(computer);
      });
    },
  );
  // The confirmation names the sessions that would end, and says the files
  // stay, so a sleep reads as reversible for the Workspace and final only for
  // the running commands. A failed process read leaves the plain wording.
  const stopConfirmLabel = (): string => {
    const count = runningHere();
    const name = displayName();
    if (count === null || count === 0) return t("computer.panel.stop.confirm", { name });
    return t(
      count === 1
        ? "computer.panel.stop.confirmProcesses.one"
        : "computer.panel.stop.confirmProcesses.other",
      { name, count },
    );
  };
  const stopConfirmHint = (): string => {
    const count = runningHere();
    if (count === null) return t("computer.panel.stop.hintUnknown");
    if (count === 0) return t("computer.panel.stop.hint");
    return t(
      count === 1
        ? "computer.panel.stop.hintProcesses.one"
        : "computer.panel.stop.hintProcesses.other",
      { count },
    );
  };
  const canGuidePermission = (permission: { kind: string; state: string }) =>
    props.computer?.kind === "local" &&
    !isWindowsComputer(props.computer) &&
    props.computer.owner === props.accountId &&
    props.computer.online === true &&
    permission.state !== "granted" &&
    (permission.kind === "accessibility" || permission.kind === "screen_recording");

  async function requestPermission(kind: string, openSettings: boolean) {
    const computer = props.computer;
    if (
      computer === null ||
      permissionBusy() !== null ||
      !canGuidePermission({ kind, state: "denied" })
    ) {
      return;
    }
    const key = `${kind}:${openSettings ? "settings" : "guide"}`;
    setPermissionBusy(key);
    setPermissionFeedback(null);
    try {
      await props.commands.command("computer_permission_request", {
        computer: computer.id,
        permission: kind,
        open_settings: openSettings,
      });
      if (props.computer?.id === computer.id) {
        setPermissionFeedback(
          t(
            openSettings
              ? "computer.permissions.settingsOpened"
              : "computer.permissions.guideOpened",
          ),
        );
      }
    } catch (error) {
      if (props.computer?.id === computer.id) {
        const message = error instanceof Error ? error.message.trim() : "";
        setPermissionFeedback(message === "" ? t("computer.permissions.failed") : message);
      }
    } finally {
      if (props.computer?.id === computer.id) setPermissionBusy(null);
    }
  }

  async function wakeComputer() {
    const computer = props.computer;
    if (computer === null || waking()) return;
    setWaking(true);
    setWakeFailed(false);
    try {
      await props.commands.command("computer_wake", { computer: computer.id });
    } catch {
      if (props.computer?.id === computer.id) setWakeFailed(true);
    } finally {
      if (props.computer?.id === computer.id) setWaking(false);
    }
  }
  const canRetryWake = () =>
    props.computer?.kind === "hosted" &&
    props.computer.owner === props.accountId &&
    !screenOffered() &&
    desktopState() === "failed" &&
    resolvedCapability()?.compute_paused !== true;
  createEffect(
    () => desktopState() === "failed",
    (failed) => {
      if (!failed) setWakeFailed(false);
    },
  );
  // Only an awake Desktop reads as online; a sleeping, restoring, starting, or
  // failed one is reported through its worker phase. An SSH Computer reads as
  // online while the Space reports it Ready or Connected.
  const computerOnline = (): boolean =>
    desktopState() === "awake" || (desktopState() === null && props.computer?.online === true);
  const computerFailed = (target: PanelTarget): boolean =>
    target.home && desktopState() === "failed";

  // A Local Computer's update state is the truthful word for a blocked or
  // updating machine; an available update keeps the ordinary green Online.
  //
  // The machine as the panel shows it: the page's own view, or the newer one
  // the update follow read for it. A view the page reads as updating while the
  // follow's does not means another update started elsewhere, so the page wins.
  function shownOf(computer: Computer): Computer {
    const read = updateFollow.liveOf(computer.id);
    return followedComputerUpdateView(computer, read, updateFollow.result());
  }
  function localUpdateWord(computer: Computer): string | null {
    if (computer.kind !== "local") return null;
    if (
      computer.update_status === "update_required" ||
      computer.update_status === "space_outdated" ||
      computer.update_status === "updating"
    ) {
      return computerUpdateStatusLabel(computer.update_status);
    }
    return null;
  }
  function localUpdateWarning(computer: Computer): boolean {
    return (
      computer.kind === "local" &&
      (computer.update_status === "update_required" || computer.update_status === "space_outdated")
    );
  }
  // Why a Local Computer is not working now: the update state explains it
  // before a plain disconnect, and never claims a missing local screen while
  // the machine is offline or waiting on an update.
  function localUnavailableReason(computer: Computer): string | null {
    if (computer.kind !== "local") return null;
    const status = computer.update_status;
    if (status === "updating") {
      return computerUpdateProgressText(computer.update_progress) ?? computerUpdateReason(status);
    }
    if (status === "update_required" || status === "space_outdated") {
      return computerUpdateReason(status);
    }
    if (computer.online !== true) return t("computer.update.reason.offline");
    return null;
  }
  function isUpdateIgnored(computer: Computer): boolean {
    if (computer.kind !== "local" || computer.update_status !== "update_available") return false;
    ignoredUpdates();
    return isComputerUpdateIgnored(computerUpdateIdentityOf(computer));
  }
  function updateHint(computer: Computer): string | null {
    if (computer.kind !== "local" || computer.update_status !== "update_available") return null;
    if (isUpdateIgnored(computer)) return null;
    return computerUpdateAvailableHint(computer.missing_capabilities);
  }
  function hideUpdate(computer: Computer) {
    ignoreComputerUpdate(computerUpdateIdentityOf(computer));
    setIgnoredUpdates((value) => value + 1);
  }
  // Whether the update block belongs under one machine row: its owner reads
  // an update waiting for it, one in flight, or how the last one ended.
  // Another reader sees the row's own state word and nothing more.
  const updateBlockFor = (computer: Computer): boolean => {
    if (computer.kind !== "local" || computer.owner !== props.accountId) return false;
    // An update this panel started keeps its result on screen after the
    // machine is current again, so the ending is read and not lost.
    const result = updateFollow.result();
    const refusal = updateFollow.startFailed();
    if (
      (result !== null && result.computer === computer.id) ||
      (refusal !== null && refusal.computer === computer.id) ||
      updateFollow.starting() === computer.id
    ) {
      return true;
    }
    const stage = computer.update_progress?.stage;
    if (stage === "failed" || stage === "rolled_back" || computerUpdateHandedOff(computer)) {
      return true;
    }
    if (computer.update_status === "update_required" || computer.update_status === "updating") {
      return true;
    }
    if (computer.update_status === "update_available") {
      return !isUpdateIgnored(computer);
    }
    return false;
  };
  // The owner's standing choice shows when an update waits for the machine:
  // the moment the choice between asking and updating on its own means
  // something. Settings keeps it for every machine that can update itself.
  const updatePolicyFor = (computer: Computer): boolean =>
    canEditComputerUpdatePolicy(computer, props.accountId) &&
    (computer.update_status === "update_required" ||
      (computer.update_status === "update_available" && !isUpdateIgnored(computer)));

  // The compact status row for a Computer that offers no screen to this client.
  const compactText = (): string => {
    const computer = props.computer;
    if (computer === null) return t("chat.loading");
    if (computer.kind === "ssh") return t("computer.panel.sshNoScreen");
    if (computer.kind === "local") {
      const shown = shownOf(computer);
      const reason = localUnavailableReason(shown);
      if (reason !== null) return reason;
      const hint = updateHint(shown);
      if (hint !== null) return hint;
      if (shown.screen !== true) return t("computer.panel.localNoScreen");
      return localHere() ? t("computer.panel.localScreenHere") : t("computer.panel.localScreen");
    }
    if (computer.kind === "hosted") {
      return desktopState() === "failed"
        ? t("computer.panel.desktopStartFailed")
        : t("computer.panel.noScreen");
    }
    return t("chat.loading");
  };

  // Short verb action on the horizontal Computer card.
  const previewAction = (): string => {
    const state = desktopState();
    if (state === "failed") return t("computer.panel.retryWakeAction");
    if (state === "asleep") return t("computer.panel.wakeAction");
    return t("computer.panel.openAction");
  };
  // The name and state of the machine the reader sees: the Home Computer's
  // worker phase, or the online word of a granted Computer.
  const targetTitle = (target: PanelTarget): string =>
    target.home ? displayName() : computerDisplayName(target.computer, props.computers ?? []);
  const targetState = (target: PanelTarget): string => {
    if (target.home) return computerState();
    const shown = shownOf(target.computer);
    const updateWord = localUpdateWord(shown);
    return (
      sshStateWithReason(target.computer) ??
      updateWord ??
      (shown.online === true ? t("chat.online") : t("chat.offline"))
    );
  };
  const targetDot = (target: PanelTarget): string => {
    if (computerFailed(target) || localUpdateWarning(shownOf(target.computer))) {
      return "computer__status-dot computer__status-dot--danger";
    }
    return `computer__status-dot${online(target) ? " computer__status-dot--online" : ""}`;
  };
  const targetStateClass = (target: PanelTarget): string => {
    if (computerFailed(target) || localUpdateWarning(shownOf(target.computer))) {
      return "state-text state-text--danger";
    }
    return online(target) ? "state-text state-text--online" : "state-text";
  };
  // Why a granted Computer's own screen stays out of this Chat, or the Home
  // Computer's own compact reason when it offers no screen.
  const targetReason = (target: PanelTarget): string => {
    if (target.home) return compactText();
    if (target.computer.kind === "ssh") return t("computer.panel.sshNoScreen");
    const shown = shownOf(target.computer);
    const reason = localUnavailableReason(shown);
    if (reason !== null) return reason;
    const hint = updateHint(shown);
    if (hint !== null) return hint;
    return shown.screen === true
      ? t("chat.target.screenUnavailable")
      : t("computer.panel.localNoScreen");
  };
  // The steady-state explanation that belongs with the facts.
  const targetNote = (target: PanelTarget): string | null => {
    if (target.home) return noteText();
    if (target.computer.kind === "ssh") return t("computer.panel.sshNoScreenNote");
    return target.computer.screen === true ? t("chat.target.screenElsewhere") : null;
  };
  // The subline of one machine row: what the reader can do with it now, or
  // why its screen stays out of this Chat. The state word lives on the row
  // above, so offline and an unwatchable screen never collapse into one fact.
  const homeRowNote = (): string => {
    if (screenOffered()) {
      if (preview()) return previewAction();
      switch (props.screenState) {
        case "starting":
          return t("computer.panel.screenStarting");
        case "live":
          return t("computer.panel.screenOpen");
        case "failed":
          return t("computer.panel.screenUnavailable");
        case "closed":
          return t("computer.panel.screenClosed");
        default:
          // The panel has not reported its first phase yet: do not claim the
          // screen is already open.
          return t("computer.panel.screenStarting");
      }
    }
    return compactText();
  };
  const rowNote = (target: PanelTarget): string =>
    target.home ? homeRowNote() : targetReason(target);
  // The Screen fact the Details disclosure keeps: the same reason a compact
  // Home Computer row names, and a granted machine's own explanation.
  const screenFact = (target: PanelTarget): string | null =>
    target.home ? (screenOffered() ? null : compactText()) : targetReason(target);

  // The current-work row: the plan entry in progress, else the state word in
  // the reader's language. Raw tool names and arguments stay in the Run's own
  // record, never in the Bot overview.
  const workEntry = () => {
    const activity = props.activity;
    if (!activity) return undefined;
    const open =
      effectiveStatus() === "working" && activity.plan.length
        ? (props.onOpenPlan ?? props.onOpenRun)
        : props.onOpenRun;
    return open ? (trigger: HTMLElement) => open(activity.run, trigger) : undefined;
  };
  const workStatus = (): RunMarkStatus => {
    if (effectiveStatus() === "working") return "running";
    if (effectiveStatus() === "waiting") return "waiting";
    return "failed";
  };
  const workTitle = (): string => {
    if (effectiveStatus() === "working") {
      const doing = props.activity?.plan.find((entry) => entry.state === "doing");
      if (doing) return doing.title;
    }
    return statusOf(effectiveStatus());
  };
  const workSub = (): string | null => {
    // While waiting the row opens the original Run, not a live plan. Keep
    // the last count beside the request without restating the whole list.
    if (effectiveStatus() === "waiting" && props.activity?.plan.length) {
      const { done, total } = planProgress(props.activity.plan);
      return t("chat.activity.progress", { done, total });
    }
    if (effectiveStatus() === "working") {
      const acting = actingTarget();
      if (acting) return t("computer.work.onComputer", { computer: targetTitle(acting) });
    }
    return workEntry() ? t("runDetails.viewDetails") : null;
  };

  // The Bot's newest Run, read while the Chat itself is idle. The generation
  // drops an answer that arrives after this Bot or its state changed.
  const [recentRun, setRecentRun] = createSignal<RunListItem | null>(null);
  let recentGeneration = 0;
  let recentKey = "";
  createEffect(
    () => ({
      bot: props.bot?.id ?? null,
      idle: !chatWorking() && activeTotal() === 0,
      uncertain: paused(),
    }),
    ({ bot, idle, uncertain }) => {
      const key = `${bot ?? ""}:${idle ? 1 : 0}:${uncertain ? 1 : 0}`;
      if (key === recentKey) return;
      recentKey = key;
      const generation = ++recentGeneration;
      setRecentRun(null);
      if (!idle || bot === null || uncertain) return;
      void props.commands
        .command("run_list", { bot, limit: 1 })
        .then((answer) => {
          if (generation !== recentGeneration) return;
          const runs = Array.isArray(answer.runs) ? answer.runs : [];
          setRecentRun(runs[0] ?? null);
        })
        .catch(() => {
          if (generation === recentGeneration) setRecentRun(null);
        });
    },
  );
  onCleanup(() => {
    recentGeneration += 1;
  });
  // Only the exact triggering Message in the current Chat can stand in for
  // a missing title. The latest visible Message may belong to another Run.
  const recentName = createMemo(() => {
    const entry = recentRun();
    if (!entry) return "";
    const title = cleanWorkTitle(entry.title);
    if (title) return title;
    if (entry.origin !== "user" || entry.chat !== props.conversationId) return "";
    const request = props.messages?.find(
      (message) =>
        message.id === entry.message &&
        message.chat === entry.chat &&
        message.author.kind === "user",
    );
    return request ? plainPreview(request.text).trim() : "";
  });
  // A succeeded Run reads as the shared completed state in this overview.
  const recentStatus = (entry: RunListItem): string =>
    entry.status === "succeeded"
      ? t("task.state.completed")
      : t(`runDetails.status.${entry.status}`);
  const recentOrigin = (entry: RunListItem): string => {
    if (entry.origin === "automation" || entry.origin === "board_task") {
      return t("runDetails.origin.automatic");
    }
    if (entry.origin === "user" && (props.groupIds ?? []).includes(entry.chat)) {
      return t("runDetails.origin.group");
    }
    return t("runDetails.origin.chat");
  };
  const recentSub = (entry: RunListItem): JSX.Element => {
    const started = entry.started_at?.trim() ?? "";
    const when = started === "" ? "" : recentTimeLabel(started);
    const rawError = entry.error?.trim() ?? "";
    let error = "";
    if (rawError !== "") {
      const copy = localizedFailureCopy(
        rawError,
        undefined,
        locale(),
        props.viewerIsAdmin === true,
      );
      if (copy !== null) {
        if (copy.key.startsWith("chat.failure.budget_exceeded") && entry.origin === "subagent") {
          const budget = budgetFailureCopy(rawError, locale(), { subagent: true });
          error = t(budget.key, budget.params);
        } else {
          error = t(copy.key, copy.params);
        }
      }
    }
    return (
      <>
        {recentOrigin(entry)}
        {recentName() ? ` · ${recentStatus(entry)}` : ""}
        {when === "" ? "" : " · "}
        {when === "" ? null : (
          <time datetime={started}>
            {when}
            <span class="sr-only">{` (${dateTimeLabel(started)})`}</span>
          </time>
        )}
        {error === "" ? "" : ` · ${error}`}
      </>
    );
  };

  // A reader whose pointer or keyboard is on a screen entry is about to open the
  // Screen: warm its chunk while the press is still coming. The local-here
  // Computer keeps its screen on this device, so it stays out of the gate.
  const warmScreen = () => {
    if (screenAvailable(props.computer, props.bot, props.accountId, props.localComputerId)) {
      preloadScreenPanel();
    }
  };
  // The preview card and the Watch control warm the Screen's chunk while the
  // press is still coming, then open it only on the real press.
  const warmOnEnter = (element: HTMLButtonElement) => {
    element.addEventListener("pointerenter", warmScreen);
    element.addEventListener("focus", warmScreen);
  };
  // The memory entry belongs to the same low-frequency group as the schedule
  // and the details; the schedule preview no longer carries it.
  const showMemoryLink = () => props.schedule !== undefined;

  return (
    <>
      {/* Only the summary belongs here. An idle Chat shows the last Run. */}
      <Show when={showSummary()}>
        {(() => {
          const data = () => activeData();
          const waiting = () => waitingRun(data());
          return (
            <section class="computer__work" aria-labelledby="computer-work-title">
              <h3 class="computer__work-title" id="computer-work-title">
                {t("computer.work.title")}
              </h3>
              <button
                type="button"
                class={`computer__summary${waiting() !== null || paused() ? " computer__summary--clue" : ""}`}
                onClick={(event) => props.onOpenActiveWork?.(event.currentTarget)}
              >
                <span class="computer__summary-lead">
                  <ActiveCounts data={data()} offline={paused()} />
                  <Icon name="chevron-right" size="sm" />
                </span>
                <Show when={paused()}>
                  <span class="computer__summary-clue">
                    <Icon name="wifi-off" size="sm" />
                    <span>{t("active.offline")}</span>
                  </span>
                </Show>
                <Show when={!paused() && waiting()}>
                  {(run) => (
                    <span class="computer__summary-clue computer__summary-clue--wait">
                      <Icon name={waitingIcon(run().waiting_kind)} size="sm" />
                      <span>{runTitle(run())}</span>
                    </span>
                  )}
                </Show>
              </button>
            </section>
          );
        })()}
      </Show>
      <Show when={!showSummary() && chatWorking()}>
        <section class="computer__work" aria-labelledby="computer-work-title">
          <h3 class="computer__work-title" id="computer-work-title">
            {t("computer.work.title")}
          </h3>
          <OngoingRow
            status={workStatus()}
            title={workTitle()}
            sub={workSub()}
            paused={paused()}
            onOpen={workEntry()}
          />
        </section>
      </Show>

      {/* The overview reads its own Bot first: while a Run is on screen, its
          work stays above the words that describe the Bot. */}
      <About description={props.bot?.description ?? ""} />

      <Show when={!showSummary() && !chatWorking() && activeTotal() === 0 && recentRun()}>
        {(entry) => (
          <section
            class="computer__work computer__work--recent"
            aria-labelledby="computer-recent-title"
          >
            <h3 class="computer__work-title" id="computer-recent-title">
              {t("computer.recent.title")}
            </h3>
            <OngoingRow
              status={entry().status}
              title={recentName() || recentStatus(entry())}
              sub={recentSub(entry())}
              paused={paused()}
              onOpen={
                props.onOpenRun !== undefined
                  ? (trigger) => props.onOpenRun?.(entry().run, trigger)
                  : undefined
              }
            />
          </section>
        )}
      </Show>

      <section class="computer__machine" aria-labelledby="computer-panel-title">
        <h2 class="computer__section" id="computer-panel-title">
          {t("computer.panel.title")}
        </h2>
        <Show
          when={targets().length > 0}
          fallback={<LoadingState class="computer__loading" label={t("chat.loading")} />}
        >
          <ul class="computer__machines computer__machines--card">
            <For each={targets()} keyed={(target) => `${target.home}:${target.id}`}>
              {(target) => {
                // Keep the dialog and its confirmation through a new snapshot
                // of this Computer, never across a change of machine or grant.
                const { home, id } = untrack(target);
                const processes = home
                  ? processList
                  : createProcessList(props.commands, () => ({ computer: id }));
                const headContent = () => (
                  <>
                    <span class="computer__machine-icon" aria-hidden="true">
                      <Icon name="monitor" size="md" />
                    </span>
                    <span class="computer__machine-body">
                      <span class="computer__machine-title">
                        <span class="computer__machine-name">{targetTitle(target())}</span>
                        <Show when={home}>
                          <span class="computer__machine-tag">{t("chat.target.home")}</span>
                        </Show>
                        <Show when={actingId() === id}>
                          <span class="computer__machine-acting">
                            <span class="computer__target-pulse" aria-hidden="true" />
                            {t("chat.target.acting")}
                          </span>
                        </Show>
                      </span>
                      <span class="computer__machine-note">{rowNote(target())}</span>
                    </span>
                    <span class="computer__machine-state">
                      <span class={targetDot(target())} aria-hidden="true" />
                      <span class="computer__machine-state-text">{targetState(target())}</span>
                      <Show when={home && preview()}>
                        <Icon name="chevron-right" size="sm" class="computer__machine-chev" />
                      </Show>
                    </span>
                  </>
                );
                return (
                  <li class="computer__machine-row" data-computer={id}>
                    {/* The Home Computer's screen is the one this Chat can open.
                        Its row is the action, labelled with what pressing it does;
                        another machine names its own state and reason, not a
                        second screen this Chat cannot show. */}
                    <Show
                      when={home && preview()}
                      fallback={<div class="computer__machine-head">{headContent()}</div>}
                    >
                      <button
                        type="button"
                        class="computer__machine-head computer__machine-head--action"
                        ref={warmOnEnter}
                        onClick={props.onWatch}
                      >
                        {headContent()}
                      </button>
                    </Show>
                    {/* The owner's update controls: a one-click update with its
                        live stages, the reason a machine can only be updated by
                        hand, how the last update ended, and the quiet way to
                        hide one available-update hint. */}
                    <Show when={updateBlockFor(shownOf(target().computer))}>
                      <div class="computer__update">
                        <ComputerUpdateControls
                          computer={() => shownOf(target().computer)}
                          accountId={props.accountId}
                          follow={updateFollow}
                        >
                          <Show when={updateHint(shownOf(target().computer)) !== null}>
                            <Button
                              variant="quiet"
                              size="sm"
                              class="computer__update-ignore"
                              onClick={() => hideUpdate(shownOf(target().computer))}
                            >
                              {t("computer.update.ignore")}
                            </Button>
                          </Show>
                        </ComputerUpdateControls>
                      </div>
                      <Show when={updatePolicyFor(shownOf(target().computer))}>
                        <ComputerUpdatePolicyControl
                          computer={() => shownOf(target().computer)}
                          accountId={props.accountId}
                          follow={updateFollow}
                        />
                      </Show>
                    </Show>
                    <Show when={home}>
                      {/* A draining Computer is winding down after its usage ran
                          out; the Workspace stays, so the reader is told the
                          files are safe. The server's reason names the actual
                          limit: usage, an Operator pause, or a ban. */}
                      <Show when={draining()}>
                        <p class="computer__drain" role="status">
                          {t("computer.panel.drainingReason", { reason: drainingReason() ?? "" })}
                        </p>
                      </Show>
                      <Show
                        when={
                          props.computer?.kind === "hosted" &&
                          computeSupported() &&
                          resolvedCapability()?.compute_paused === true
                        }
                      >
                        <p class="computer__notice">{t("computer.panel.computePaused")}</p>
                      </Show>
                      <Show
                        when={
                          props.computer?.kind === "hosted" &&
                          computeSupported() &&
                          computeRate() > 0
                        }
                      >
                        <p class="computer__compute">
                          {t("computer.panel.computeRate", {
                            rate: resolvedCapability()?.compute_billed_in_credits
                              ? formatCreditsHourlyRate(computeRate())
                              : formatHourlyRate(computeRate()),
                          })}
                        </p>
                      </Show>
                      <Show when={canRetryWake()}>
                        <div class="computer__controls">
                          <Button
                            variant="quiet"
                            size="sm"
                            class="computer__wake"
                            icon="play"
                            disabled={waking()}
                            onClick={() => void wakeComputer()}
                          >
                            {waking()
                              ? t("computer.panel.waking")
                              : t("computer.panel.retryWakeAction")}
                          </Button>
                        </div>
                      </Show>
                      <Show when={wakeFailed()}>
                        <Banner tone="error">{t("computer.panel.wakeFailed")}</Banner>
                      </Show>
                      <Show when={canStopComputer()}>
                        <div class="computer__controls">
                          {/* A sleep ends the background processes running here,
                              so the confirmation names how many go with it
                              rather than treating the Desktop as empty. */}
                          <InlineConfirm
                            armed={armedStop()}
                            label={t("computer.panel.stop")}
                            confirmLabel={stopConfirmLabel()}
                            hint={stopConfirmHint()}
                            tone="neutral"
                            disabled={stopping()}
                            working={stopping()}
                            class="computer__stop-confirm"
                            actionSize="sm"
                            actionClass="computer__stop"
                            onArm={() => void armStopComputer()}
                            onCancel={() => setArmedStop(false)}
                            onConfirm={stopComputer}
                          />
                        </div>
                      </Show>
                      <Show when={stopFailed()}>
                        <Banner tone="error">{t("computer.panel.stopFailed")}</Banner>
                      </Show>
                      <Show
                        when={props.computer?.kind === "local" && props.computer.screen === true}
                      >
                        <Show when={viewers() > 0}>
                          <p class="computer__viewers" role="status">
                            {viewers() === 1
                              ? t("computer.panel.viewers.one")
                              : t("computer.panel.viewers.many", { count: viewers() })}
                          </p>
                        </Show>
                        <Show when={localWatchable()}>
                          <Button
                            variant="quiet"
                            class="computer__watch"
                            icon="monitor"
                            ref={warmOnEnter}
                            onClick={props.onWatch}
                          >
                            {t("computer.panel.watch")}
                          </Button>
                        </Show>
                      </Show>
                    </Show>
                    <BackgroundProcessPeek
                      computer={id}
                      computerName={targetTitle(target())}
                      stateLabel={targetState(target())}
                      online={online(target())}
                      limit={
                        target().computer.max_background_processes ??
                        processes.computerBackgroundLimit() ??
                        null
                      }
                      onAdjustLimit={
                        props.onOpenComputerSettings !== undefined &&
                        canAdjustBackgroundLimit(target().computer, props.accountId)
                          ? () => props.onOpenComputerSettings?.(id)
                          : undefined
                      }
                      items={processes.items()}
                      commands={props.commands}
                      onChanged={processes.refresh}
                    />
                  </li>
                );
              }}
            </For>
          </ul>
        </Show>
      </section>

      <Show when={props.schedule}>{(schedule) => <SidebarSchedule schedule={schedule()} />}</Show>

      {/* Memory and the record's low-frequency facts are one group: a quiet
          card with the same hairline between rows as the groups above it. */}
      <div class="computer__extras">
        <Show when={showMemoryLink()}>
          <button
            type="button"
            class="computer__memory"
            onClick={() => props.schedule?.onBot("memory")}
          >
            <Icon name="book" size="sm" />
            <span class="computer__memory-label">{t("bot.sidebar.memory.add")}</span>
            <Icon name="chevron-right" size="sm" class="computer__memory-chev" />
          </button>
        </Show>

        <Show when={props.conversationId}>
          <button
            type="button"
            class="computer__memory"
            data-bot-export
            disabled={exportBusy()}
            onClick={() => void exportCurrentChat()}
          >
            <Icon name="download" size="sm" />
            <span class="computer__memory-label">{t("chat.export.action")}</span>
          </button>
        </Show>

        {/* The record's low-frequency facts, the platform permissions, and the
            steady-state screen explanation stay one native disclosure. It opens
            in place, so the Workspace can still be read and copied. */}
        <Disclosure class="computer__more" title={t("computer.panel.details")}>
          <div class="computer__more-body">
            <Show
              when={targets().length > 0}
              fallback={<LoadingState class="computer__loading" label={t("chat.loading")} />}
            >
              <For each={targets()}>
                {(target) => (
                  <section class="computer__target-details" data-computer={target.id}>
                    <Show when={targets().length > 1}>
                      <h3 class="computer__section">{targetTitle(target)}</h3>
                    </Show>
                    <dl class="computer__facts">
                      <div class="computer__fact">
                        <dt>{t("bot.computer.name")}</dt>
                        <dd>{targetTitle(target)}</dd>
                      </div>
                      <div class="computer__fact">
                        <dt>{t("bot.computer.kind")}</dt>
                        <dd>{computerKind(target.computer)}</dd>
                      </div>
                      <div class="computer__fact">
                        <dt>{t("bot.computer.status")}</dt>
                        <dd>
                          <span class={targetStateClass(target)}>{targetState(target)}</span>
                        </dd>
                      </div>
                      <div class="computer__fact">
                        <dt>{t("bot.computer.sharing")}</dt>
                        <dd>{computerSharing(target.computer.sharing)}</dd>
                      </div>
                      <Show when={(target.computer.missing_capabilities?.length ?? 0) > 0}>
                        <div class="computer__fact">
                          <dt>{t("computer.update.missing.factLabel")}</dt>
                          <dd>
                            {missingCapabilitiesSummary(target.computer.missing_capabilities)}
                          </dd>
                        </div>
                      </Show>
                      <Show when={screenFact(target)}>
                        {(reason) => (
                          <div class="computer__fact">
                            <dt>{t("chat.screen")}</dt>
                            <dd>{reason()}</dd>
                          </div>
                        )}
                      </Show>
                      <Show when={sshEndpoint(target.computer) !== null}>
                        <div class="computer__fact">
                          <dt>{t("bot.computer.sshAddress")}</dt>
                          <dd class="mono">{sshEndpoint(target.computer)}</dd>
                        </div>
                        <div class="computer__fact">
                          <dt>{t("bot.computer.access")}</dt>
                          <dd>{sshReadOnly(target.computer)}</dd>
                        </div>
                      </Show>
                      {/* A Local Computer's record names no Workspace: the
                          machine keeps it, and the Space holds no copy. Say
                          nothing rather than invent one. Long paths truncate
                          onto one line with a quiet copy action. */}
                      <Show when={target.computer.working_dir !== ""}>
                        <div class="computer__fact computer__fact--workspace">
                          <dt>
                            {t(
                              target.computer.kind === "ssh"
                                ? "bot.computer.remoteDir"
                                : "bot.computer.workspace",
                            )}
                          </dt>
                          <dd class="computer__workspace">
                            <CopyableValue
                              value={target.computer.working_dir}
                              copyLabel={t("computer.panel.workspace.copy")}
                              copiedLabel={t("computer.panel.workspace.copied")}
                              failedLabel={t("chat.message.copyFailed")}
                            />
                          </dd>
                        </div>
                      </Show>
                    </dl>

                    <Show
                      when={
                        props.localAppControlEnabled === true &&
                        target.home &&
                        target.computer.kind === "local"
                      }
                    >
                      <section class="computer__apps" aria-labelledby="computer-apps-title">
                        <h3 class="computer__section" id="computer-apps-title">
                          {t("computer.appControl.title")}
                        </h3>
                        <dl class="computer__facts">
                          <div class="computer__fact">
                            <dt>{t("computer.appControl.status")}</dt>
                            <dd>
                              {target.computer.app_control === true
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

                    <Show when={target.home && (target.computer.permissions?.length ?? 0) > 0}>
                      <section
                        class="computer__permissions"
                        aria-labelledby="computer-permissions-title"
                      >
                        <h3 class="computer__section" id="computer-permissions-title">
                          {t("computer.panel.permissions")}
                        </h3>
                        <dl class="computer__facts">
                          <For each={target.computer.permissions ?? []}>
                            {(permission) => {
                              const guideKey = () => `${permission.kind}:guide`;
                              const settingsKey = () => `${permission.kind}:settings`;
                              return (
                                <div class="computer__fact">
                                  <dt>
                                    {permissionKind(
                                      permission.kind,
                                      isWindowsComputer(target.computer),
                                    )}
                                  </dt>
                                  <dd>
                                    <span class="computer__permission-line">
                                      <span class="computer__permission-state">
                                        {permissionState(
                                          permission.state,
                                          isWindowsComputer(target.computer),
                                        )}
                                      </span>
                                      <Show when={canGuidePermission(permission)}>
                                        <span class="computer__permission-actions">
                                          <Button
                                            variant="link"
                                            class="computer__permission-action"
                                            disabled={permissionBusy() !== null}
                                            onClick={() =>
                                              void requestPermission(permission.kind, false)
                                            }
                                          >
                                            {permissionBusy() === guideKey()
                                              ? t("computer.permissions.opening")
                                              : t("computer.permissions.request")}
                                          </Button>
                                          <Button
                                            variant="link"
                                            class="computer__permission-action"
                                            disabled={permissionBusy() !== null}
                                            onClick={() =>
                                              void requestPermission(permission.kind, true)
                                            }
                                          >
                                            {permissionBusy() === settingsKey()
                                              ? t("computer.permissions.opening")
                                              : t("computer.permissions.openSettings")}
                                          </Button>
                                        </span>
                                      </Show>
                                    </span>
                                  </dd>
                                </div>
                              );
                            }}
                          </For>
                        </dl>
                        <Show
                          when={
                            isWindowsComputer(target.computer) &&
                            hasLockedDesktopSession(target.computer.permissions)
                          }
                        >
                          <p class="computer__note">{t("computer.permissions.windowsHint")}</p>
                        </Show>
                        <Show when={permissionFeedback()}>
                          {(feedback) => (
                            <p class="computer__note" role="status">
                              {feedback()}
                            </p>
                          )}
                        </Show>
                      </section>
                    </Show>

                    <Show when={targetNote(target)}>
                      {(note) => <p class="computer__note">{note()}</p>}
                    </Show>
                  </section>
                )}
              </For>
            </Show>
          </div>
        </Disclosure>
      </div>

      <Show when={exportStatus()}>
        {(said) => (
          <p class="computer__notice" role="status" data-bot-export-status>
            {said()}
          </p>
        )}
      </Show>

      <Show when={exportError()}>
        {(said) => (
          <Banner tone="error" data-bot-export-error>
            {said()}
          </Banner>
        )}
      </Show>
    </>
  );
}
