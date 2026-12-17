import { createEffect, createSignal, For, Show } from "solid-js";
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
  computerDisplayName,
  isCurrentComputer,
  isWindowsPlatform,
} from "@/shared/lib/computerIdentity";
import {
  type HostedWorkerState,
  hostedWorkerState,
  hostedWorkerStateLabel,
} from "@/shared/lib/computerState";
import { createCopyFeedback } from "@/shared/lib/copyFeedback";
import {
  createProcessList,
  runningProcesses,
  sessionsOf,
  watchProcessChanges,
} from "@/shared/lib/processes";
import {
  computeAwakeSeconds,
  computeDrainingReason,
  formatComputeDuration,
  formatHourlyRate,
} from "@/shared/lib/usage";
import { BackgroundProcessSection } from "@/shared/ui/BackgroundProcesses";
import Icon from "@/shared/ui/Icon";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import {
  computerKind,
  computerSharing,
  isComputerTool,
  localComputerCanWatch,
  localComputerIsHere,
  sshEndpoint,
  sshReadOnly,
  sshState,
  sshStateWithReason,
} from "../model/computer";
import { planProgress } from "../model/runs";
import { listSubagents, type SubagentItem, type SubagentListItem } from "../model/runtime";
import { SubagentList } from "./chat/ChatHeader";
import { preloadScreenPanel, screenAvailable } from "./preloadScreenPanel";
import SidebarSchedule, { type SidebarScheduleProps } from "./SidebarSchedule";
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
  // The Bot overview's scheduled tasks. The Chat page owns the read and the
  // writes; the panel is handed the record as one group so a standalone panel
  // (or a Group's panel) simply leaves the section out.
  schedule?: SidebarScheduleProps;
}

// The Chat's current state in the reader's language. A wait names the User it
// waits for, as the roster does; the header says which answer it waits on.
function statusOf(status: ChatStatus): string {
  if (status === "working") return t("chat.working");
  if (status === "waiting") return t("roster.waiting");
  if (status === "failed") return t("chat.failed");
  return t("bot.activity.status.idle");
}

// How one plan entry stands, in the reader's language.
function planStateOf(state: RunActivity["plan"][number]["state"]): string {
  if (state === "done") return t("chat.activity.plan.done");
  if (state === "doing") return t("chat.activity.plan.doing");
  return t("chat.activity.plan.pending");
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

// The Computer a Bot works on, as the Chat shows it beside the roster: its
// name, kind, status, sharing, and the Workspace the Space names. This machine's
// Local screen is status-only; another browser may open a read-only viewer.
export default function ComputerPanel(props: ComputerPanelProps) {
  const [recent, setRecent] = createSignal<SubagentListItem[]>([]);
  const [revision, setRevision] = createSignal(0);
  const [capability, setCapability] = createSignal<ComputerCapability | null>(null);
  const [stopping, setStopping] = createSignal(false);
  const [stopFailed, setStopFailed] = createSignal(false);
  const [waking, setWaking] = createSignal(false);
  const [wakeFailed, setWakeFailed] = createSignal(false);
  // The permission guide request is one in-flight operation per panel; its
  // answer names the next step for the reader.
  const [permissionBusy, setPermissionBusy] = createSignal<string | null>(null);
  const [permissionFeedback, setPermissionFeedback] = createSignal<string | null>(null);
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
  const subagents = (): SubagentItem[] => {
    const active = props.background ?? [];
    const activeIds = new Set(active.map((item) => item.subagent));
    return [...active, ...recent().filter((item) => !activeIds.has(item.subagent))];
  };
  const activeWork = () =>
    props.status === "working" || props.status === "waiting" || props.status === "failed";
  const plan = () =>
    activeWork() ? planProgress(props.activity?.plan ?? []) : { done: 0, total: 0 };
  // What still has to happen: a finished entry is already counted above and
  // needs no row, so the overview names only the work the reader is waiting on.
  const openPlan = () =>
    activeWork() ? (props.activity?.plan ?? []).filter((entry) => entry.state !== "done") : [];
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
      if (known && isCurrentComputer(known)) list.push({ id, computer: known, home: false });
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
  // The shown Computer's processes follow the same pick as its machine card: a
  // granted machine's rows replace the Home Computer's instead of mixing two
  // machines' work into one list.
  const processList = createProcessList(props.commands, () => {
    const target = chosen();
    return target === null ? null : { computer: target.id };
  });
  // A process terminal belongs to the Computer and Conversation on screen;
  // switching either resets the section's expansion and wide dialog.
  const processResetKey = () =>
    `${props.conversationId ?? ""}\u0000${props.bot?.id ?? ""}\u0000${chosen()?.id ?? ""}`;
  let workspaceRef: HTMLSpanElement | undefined;
  const copyFeedback = createCopyFeedback({
    fallbackElement: () => workspaceRef,
  });
  createEffect(
    () => chosen()?.computer.workspace ?? "",
    () => {
      copyFeedback.reset();
    },
  );
  const copyWorkspaceLabel = () =>
    copyFeedback.state() === "copied"
      ? t("computer.panel.workspace.copied")
      : copyFeedback.state() === "failed"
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
    (props.computer.restoring === true ||
      (props.computer.asleep !== true &&
        (props.computer.online === true || props.computer.starting === true)));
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
      const answer = await props.commands.command("process_session_list", { computer });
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
    capability()?.compute_paused !== true;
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

  // The compact status row for a Computer that offers no screen to this client.
  const compactText = (): string => {
    const computer = props.computer;
    if (computer === null) return t("chat.loading");
    if (computer.kind === "ssh") return t("computer.panel.sshNoScreen");
    if (computer.kind === "local") {
      if (computer.screen !== true) return t("computer.panel.localNoScreen");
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
    return (
      sshStateWithReason(target.computer) ??
      (target.computer.online === true ? t("chat.online") : t("chat.offline"))
    );
  };
  const targetDot = (target: PanelTarget): string => {
    if (computerFailed(target)) return "computer__status-dot computer__status-dot--danger";
    return `computer__status-dot${online(target) ? " computer__status-dot--online" : ""}`;
  };
  const targetStateClass = (target: PanelTarget): string => {
    if (computerFailed(target)) return "state-text state-text--danger";
    return online(target) ? "state-text state-text--online" : "state-text";
  };
  // Why a granted Computer's own screen stays out of this Chat, or the Home
  // Computer's own compact reason when it offers no screen.
  const targetReason = (target: PanelTarget): string => {
    if (target.home) return compactText();
    if (target.computer.kind === "ssh") return t("computer.panel.sshNoScreen");
    return target.computer.screen === true
      ? t("chat.target.screenUnavailable")
      : t("computer.panel.localNoScreen");
  };
  // The steady-state explanation that belongs with the facts.
  const targetNote = (target: PanelTarget): string | null => {
    if (target.home) return noteText();
    if (target.computer.kind === "ssh") return t("computer.panel.sshNoScreenNote");
    return target.computer.screen === true ? t("chat.target.screenElsewhere") : null;
  };
  // Keep problems, ongoing Compute charges, and actionable screens prominent.
  // Only a healthy idle machine moves its explanation into Details.
  const quietMachine = (target: PanelTarget) => {
    if (activeWork()) return false;
    if (!target.home) return online(target);
    if (screenOffered() || localWatchable() || draining() || canStopComputer()) return false;
    const phase = desktopState();
    return phase === "asleep" || (phase === null && online(target));
  };

  // A reader whose pointer or keyboard is on a screen entry is about to open the
  // Screen: warm its chunk while the press is still coming. The local-here
  // Computer keeps its screen on this device, so it stays out of the gate.
  const warmScreen = () => {
    if (screenAvailable(props.computer, props.bot, props.accountId, props.localComputerId)) {
      preloadScreenPanel();
    }
  };

  return (
    <>
      {/* An idle Chat has no work line: the tab stays quiet until a Run gives
          it something to show. A live Run keeps the state, the plan's progress,
          and the steps still open; a tool log belongs to the Run's own record,
          not to the Bot overview. */}
      <Show when={activeWork()}>
        <section class="computer__work" aria-labelledby="computer-work-title">
          <h3 class="computer__work-title" id="computer-work-title">
            {t("computer.work.title")}
          </h3>
          <p class={`computer__state computer__state--${props.status}`}>{statusOf(props.status)}</p>
          <Show when={plan().total > 0}>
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
          <Show when={openPlan().length > 0}>
            <ol class="computer__plan" aria-label={t("bot.activity.plan")}>
              <For each={openPlan()}>
                {(entry) => (
                  <li class={`computer__plan-entry computer__plan-entry--${entry.state}`}>
                    <span class="computer__plan-mark" aria-hidden="true" />
                    <span class="computer__plan-title">{entry.title}</span>
                    <span class="computer__plan-state">{planStateOf(entry.state)}</span>
                  </li>
                )}
              </For>
            </ol>
          </Show>
        </section>
      </Show>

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

      {/* The background processes the shown Computer runs. The section hides
          itself when the list is empty: an idle Computer says nothing rather
          than offering an empty drawer. */}
      <BackgroundProcessSection
        items={processList.items()}
        commands={props.commands}
        onChanged={processList.refresh}
        resetKey={processResetKey()}
      />

      <Show when={props.schedule}>
        {(schedule) => (
          <SidebarSchedule
            schedule={schedule()}
            accountId={props.accountId}
            ownerId={props.bot?.owner ?? null}
          />
        )}
      </Show>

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
                <span class="computer__target-name">{targetTitle(target)}</span>
                <span class="computer__target-state">
                  <span class={targetDot(target)} aria-hidden="true" />
                  <span>{sshState(target.computer) ?? targetState(target)}</span>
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

      <section class="computer__machine" aria-labelledby="computer-panel-title">
        <h2 class="computer__section" id="computer-panel-title">
          {t("computer.panel.title")}
        </h2>
        <Show
          when={chosen()}
          fallback={
            <p class="computer__loading" role="status">
              {t("chat.loading")}
            </p>
          }
        >
          {(target) => (
            <>
              {/* A granted Computer is not the machine the Bot lives on: the
                  Chat's Screen and Stop control stay with the Home Computer, so
                  its card names the machine and state without an action. The
                  Home Computer without a screen keeps the same quiet card. */}
              <Show when={!target().home || !screenOffered()}>
                <div
                  class={`computer__screen computer__screen--compact${quietMachine(target()) ? " computer__screen--quiet" : ""}`}
                  data-computer={target().id}
                >
                  <span class="computer__screen-meta">
                    <span class="computer__screen-title">{targetTitle(target())}</span>
                    <span
                      class={`computer__screen-state${computerFailed(target()) ? " computer__screen-state--failed" : ""}`}
                    >
                      <span class={targetDot(target())} aria-hidden="true" />
                      {targetState(target())}
                    </span>
                    <Show when={!quietMachine(target())}>
                      <span class="computer__screen-text">{targetReason(target())}</span>
                    </Show>
                  </span>
                  <Show when={!quietMachine(target())}>
                    <span class="computer__thumb" aria-hidden="true">
                      <Icon name="monitor" size="md" />
                    </span>
                  </Show>
                </div>
              </Show>
              {/* The Home Computer's screen is the one this Chat can open. Its
                  card says the name and the real phase; the action is the card's
                  own label rather than a second copy of the state. */}
              <Show when={target().home && preview()}>
                <button
                  class="computer__screen computer__screen--button"
                  type="button"
                  onClick={props.onWatch}
                  onPointerEnter={warmScreen}
                  onFocus={warmScreen}
                >
                  <span class="computer__screen-meta">
                    <span class="computer__screen-title">{targetTitle(target())}</span>
                    <span
                      class={`computer__screen-state${computerFailed(target()) ? " computer__screen-state--failed" : ""}`}
                    >
                      <span class={targetDot(target())} aria-hidden="true" />
                      {targetState(target())}
                    </span>
                    <span class="computer__screen-action">{previewAction()}</span>
                  </span>
                  <span class="computer__thumb" aria-hidden="true">
                    <Icon name="monitor" size="md" />
                  </span>
                </button>
              </Show>
              <Show when={target().home}>
                {/* A draining Computer is winding down after its usage ran out;
                    the Workspace stays, so the reader is told the files are safe.
                    The server's reason names the actual limit: usage, an
                    Operator pause, or a ban. */}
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
                  <p class="computer__notice">{t("computer.panel.computePaused")}</p>
                </Show>
                <Show
                  when={
                    props.computer?.kind === "hosted" && computeSupported() && computeRate() > 0
                  }
                >
                  <p class="computer__compute">
                    {t("computer.panel.computeRate", { rate: formatHourlyRate(computeRate()) })}
                  </p>
                </Show>
                <Show when={canRetryWake()}>
                  <div class="computer__controls">
                    <button
                      class="btn btn--quiet btn--sm computer__wake"
                      type="button"
                      disabled={waking()}
                      onClick={() => void wakeComputer()}
                    >
                      <Icon name="play" size="sm" />
                      {waking() ? t("computer.panel.waking") : t("computer.panel.retryWakeAction")}
                    </button>
                  </div>
                </Show>
                <Show when={wakeFailed()}>
                  <p class="computer__notice computer__notice--danger" role="alert">
                    {t("computer.panel.wakeFailed")}
                  </p>
                </Show>
                <Show when={canStopComputer()}>
                  <div class="computer__controls">
                    {/* A sleep ends the background processes running here, so
                        the confirmation names how many go with it rather than
                        treating the Desktop as empty. */}
                    <InlineConfirm
                      armed={armedStop()}
                      label={t("computer.panel.stop")}
                      confirmLabel={stopConfirmLabel()}
                      hint={stopConfirmHint()}
                      tone="neutral"
                      disabled={stopping()}
                      working={stopping()}
                      class="computer__stop-confirm"
                      actionClass="btn btn--quiet btn--sm computer__stop"
                      onArm={() => void armStopComputer()}
                      onCancel={() => setArmedStop(false)}
                      onConfirm={stopComputer}
                    />
                  </div>
                </Show>
                <Show when={stopFailed()}>
                  <p class="computer__notice computer__notice--danger" role="alert">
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
            </>
          )}
        </Show>
      </section>

      {/* The record's low-frequency facts, the platform permissions, and the
          steady-state screen explanation stay one native disclosure. It opens
          in place, so the Workspace can still be read and copied. */}
      <details class="computer__more">
        <summary>
          {t("computer.panel.details")}
          <Icon name="chevron-down" size="sm" />
        </summary>
        <div class="computer__more-body">
          <Show
            when={chosen()}
            fallback={
              <p class="computer__loading" role="status">
                {t("chat.loading")}
              </p>
            }
          >
            {(target) => (
              <>
                <dl class="computer__facts">
                  <div class="computer__fact">
                    <dt>{t("bot.computer.name")}</dt>
                    <dd>{targetTitle(target())}</dd>
                  </div>
                  <div class="computer__fact">
                    <dt>{t("bot.computer.kind")}</dt>
                    <dd>{computerKind(target().computer)}</dd>
                  </div>
                  <div class="computer__fact">
                    <dt>{t("bot.computer.status")}</dt>
                    <dd>
                      <span class={targetStateClass(target())}>{targetState(target())}</span>
                    </dd>
                  </div>
                  <div class="computer__fact">
                    <dt>{t("bot.computer.sharing")}</dt>
                    <dd>{computerSharing(target().computer.sharing)}</dd>
                  </div>
                  <Show when={quietMachine(target())}>
                    <div class="computer__fact">
                      <dt>{t("chat.screen")}</dt>
                      <dd>{targetReason(target())}</dd>
                    </div>
                  </Show>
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
                  {/* A Local Computer's record names no Workspace: the machine
                      keeps it, and the Space holds no copy. Say nothing rather
                      than invent one. Long paths truncate onto one line with a
                      quiet copy action. */}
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
                          ref={(element) => {
                            workspaceRef = element;
                          }}
                          class="mono computer__workspace-path"
                          title={target().computer.workspace}
                        >
                          {target().computer.workspace}
                        </span>
                        <button
                          class="computer__copy"
                          type="button"
                          aria-label={copyWorkspaceLabel()}
                          title={copyWorkspaceLabel()}
                          data-state={copyFeedback.state()}
                          onClick={() => void copyFeedback.copy(target().computer.workspace)}
                        >
                          <Icon
                            name={
                              copyFeedback.state() === "copied"
                                ? "check"
                                : copyFeedback.state() === "failed"
                                  ? "alert"
                                  : "copy"
                            }
                            size="sm"
                          />
                        </button>
                        <span class="sr-only" role="status" aria-live="polite">
                          {copyFeedback.state() === "copied" || copyFeedback.state() === "failed"
                            ? copyWorkspaceLabel()
                            : ""}
                        </span>
                      </dd>
                    </div>
                  </Show>
                </dl>

                <Show when={target().home && target().computer.kind === "local"}>
                  <section class="computer__apps" aria-labelledby="computer-apps-title">
                    <h3 class="computer__section" id="computer-apps-title">
                      {t("computer.appControl.title")}
                    </h3>
                    <dl class="computer__facts">
                      <div class="computer__fact">
                        <dt>{t("computer.appControl.status")}</dt>
                        <dd>
                          {target().computer.app_control === true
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

                <Show when={target().home && (target().computer.permissions?.length ?? 0) > 0}>
                  <section
                    class="computer__permissions"
                    aria-labelledby="computer-permissions-title"
                  >
                    <h3 class="computer__section" id="computer-permissions-title">
                      {t("computer.panel.permissions")}
                    </h3>
                    <dl class="computer__facts">
                      <For each={target().computer.permissions ?? []}>
                        {(permission) => {
                          const guideKey = () => `${permission.kind}:guide`;
                          const settingsKey = () => `${permission.kind}:settings`;
                          return (
                            <div class="computer__fact">
                              <dt>{permissionKind(permission.kind)}</dt>
                              <dd>
                                <span class="computer__permission-line">
                                  <span class="computer__permission-state">
                                    {permissionState(permission.state)}
                                  </span>
                                  <Show when={canGuidePermission(permission)}>
                                    <span class="computer__permission-actions">
                                      <button
                                        type="button"
                                        class="computer__permission-action"
                                        disabled={permissionBusy() !== null}
                                        onClick={() =>
                                          void requestPermission(permission.kind, false)
                                        }
                                      >
                                        {permissionBusy() === guideKey()
                                          ? t("computer.permissions.opening")
                                          : t("computer.permissions.request")}
                                      </button>
                                      <button
                                        type="button"
                                        class="computer__permission-action"
                                        disabled={permissionBusy() !== null}
                                        onClick={() =>
                                          void requestPermission(permission.kind, true)
                                        }
                                      >
                                        {permissionBusy() === settingsKey()
                                          ? t("computer.permissions.opening")
                                          : t("computer.permissions.openSettings")}
                                      </button>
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
                        isWindowsPlatform() &&
                        (target().computer.permissions ?? []).some((permission) =>
                          canGuidePermission(permission),
                        )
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

                <Show when={targetNote(target())}>
                  {(note) => <p class="computer__note">{note()}</p>}
                </Show>
              </>
            )}
          </Show>
        </div>
      </details>
    </>
  );
}
