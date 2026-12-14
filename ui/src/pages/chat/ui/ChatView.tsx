import {
  createEffect,
  createMemo,
  createSignal,
  onCleanup,
  onSettled,
  Show,
  untrack,
} from "solid-js";
import { runFailure } from "@/pages/chat/model/runs";
import type {
  ComputerCapability,
  Message,
  ProviderScope,
  QuotaStatusResult,
  SpaceSettings,
  TaskView,
  ThinkingLevel,
  ThreadSummary,
} from "@/shared/api";
import { computerComputeSupported } from "@/shared/api";
import { localSpacePage, spacePageBridge } from "@/shared/desktop";
import { t } from "@/shared/i18n";
import { messageFor } from "@/shared/lib/errors";
import {
  type BotModelReadiness,
  botModelReadiness,
  modelUsable,
} from "@/shared/lib/modelPresentation";
import {
  failureLooksLikeOfflineComputer,
  offlineFailureBelongsToComputer,
} from "@/shared/lib/runFailure";
import { formatMicroUsd } from "@/shared/lib/usage";
import { createMediaQuery } from "@/shared/lib/viewport";
import GroupCanvas from "@/shared/ui/GroupCanvas";
import Icon from "@/shared/ui/Icon";
import PageViewer from "@/shared/ui/PageViewer";
import TaskFormSheet, { type TaskFormResult } from "@/shared/ui/TaskFormSheet";
import {
  clearGroupViewRequest,
  type GroupMainView,
  type GroupView,
  groupViewRequest,
  readGroupView,
  writeGroupView,
} from "../model/groupView";
import { createNotificationMuteToggle } from "../model/notifications";
import type { ActivityNavigation, ActivityTarget } from "./ActivityCard";
import { COMPUTER_PANEL_MEDIA } from "./ComputerPanel";
import ChatHeader from "./chat/ChatHeader";
import ChatOverlays from "./chat/ChatOverlays";
import ChatScreen from "./chat/ChatScreen";
import Composer from "./chat/Composer";
import { createChatIdentity } from "./chat/identity";
import MessageTimeline from "./chat/MessageTimeline";
import type { ChatViewProps } from "./chat/props";
import { createChatStatus } from "./chat/status";
import { createComposer } from "./chat/useComposer";
import { createMessageTimeline } from "./chat/useMessageTimeline";
import type { GroupAction } from "./GroupActionDialog";
import GroupThreads from "./GroupThreads";
import ThreadView from "./ThreadView";
import "./ChatView.css";

export type { ChatViewProps } from "./chat/props";

type ChatReader =
  | { kind: "page"; page: string; thread?: string }
  | ({ kind: "activity" } & ActivityTarget);

type ChatOverlay =
  | ChatReader
  | { kind: "members" }
  | { kind: "thread"; thread: string }
  | { kind: "group-action"; action: GroupAction };

type TaskForm = { mode: "promote"; root: Message } | { mode: "edit"; task: TaskView };

function isReader(overlay: ChatOverlay | null): overlay is ChatReader {
  return overlay?.kind === "page" || overlay?.kind === "activity";
}

function recordedOverlay(conversationId: string): ChatOverlay | null {
  const state = history.state as { chat?: unknown; nehaOverlay?: unknown } | null;
  if (state?.chat !== conversationId) return null;
  const value = state.nehaOverlay;
  if (value === null || typeof value !== "object") return null;
  const candidate = value as Record<string, unknown>;
  const scope =
    typeof candidate.thread === "string" && candidate.thread !== ""
      ? { thread: candidate.thread }
      : {};
  if (candidate.kind === "activity" && typeof candidate.run === "string" && candidate.run !== "") {
    const message =
      typeof candidate.message === "string" && candidate.message ? candidate.message : undefined;
    return { kind: "activity", run: candidate.run, message, ...scope };
  }
  if (candidate.kind === "page" && typeof candidate.page === "string" && candidate.page !== "") {
    return { kind: "page", page: candidate.page, ...scope };
  }
  if (candidate.kind === "members") return { kind: "members" };
  if (
    candidate.kind === "thread" &&
    typeof candidate.thread === "string" &&
    candidate.thread !== ""
  ) {
    return { kind: "thread", thread: candidate.thread };
  }
  if (
    candidate.kind === "group-action" &&
    (candidate.action === "leave" || candidate.action === "delete")
  ) {
    return { kind: "group-action", action: candidate.action };
  }
  return null;
}

function sameOverlay(left: ChatOverlay | null, right: ChatOverlay | null): boolean {
  if (left === null || right === null) return left === right;
  if (left.kind !== right.kind) return false;
  if (left.kind === "page" && right.kind === "page") {
    return left.page === right.page && left.thread === right.thread;
  }
  if (left.kind === "activity" && right.kind === "activity") {
    return left.run === right.run && left.thread === right.thread && left.message === right.message;
  }
  if (left.kind === "thread" && right.kind === "thread") return left.thread === right.thread;
  if (left.kind === "group-action" && right.kind === "group-action") {
    return left.action === right.action;
  }
  return true;
}

// The Chat page's assembly root. Record state and drafts belong to ChatPage;
// the controllers below own the stream, composer, Group view, and shared status
// projection for one mounted view. This component only wires those capabilities
// together and holds the overlay state that more than one of them opens.
export default function ChatView(props: ChatViewProps) {
  const [membersOpen, setMembersOpen] = createSignal(false);
  const [groupAction, setGroupAction] = createSignal<GroupAction | null>(null);
  const [groupView, setGroupView] = createSignal<GroupView>("stream");
  // The view the Canvas opened beside on a wide viewport, or the view Back
  // returns to on a narrow one. Canvas itself never replaces this choice.
  const [mainGroupView, setMainGroupView] = createSignal<GroupMainView>("stream");
  const [threadId, setThreadId] = createSignal<string | null>(null);
  const [summaries, setSummaries] = createSignal<ThreadSummary[]>([]);
  // Whether the Threads the view holds came from a successful read. A refresh
  // keeps the rows it shows; only this fact decides what an empty answer means.
  const [summariesLoaded, setSummariesLoaded] = createSignal(false);
  const [summariesLoading, setSummariesLoading] = createSignal(false);
  const [summariesError, setSummariesError] = createSignal<string | null>(null);
  const [tasks, setTasks] = createSignal<TaskView[]>([]);
  const [tasksError, setTasksError] = createSignal<string | null>(null);
  const [taskForm, setTaskForm] = createSignal<TaskForm | null>(null);
  // A deep link may name a reply the Stream otherwise keeps inside its Thread.
  // Hold its id locally after the route clears its focus so the row stays put.
  const [pinnedMessage, setPinnedMessage] = createSignal<string | null>(null);
  const [quotaStatus, setQuotaStatus] = createSignal<QuotaStatusResult | null>(null);
  const [computerCapability, setComputerCapability] = createSignal<ComputerCapability | null>(null);
  const [dismissedQuotaKey, setDismissedQuotaKey] = createSignal<string | null>(null);
  const canvasWide = createMediaQuery(COMPUTER_PANEL_MEDIA);
  let quotaGeneration = 0;
  let summaryGeneration = 0;
  // The Group the held Threads belong to, so another Group never inherits them.
  const [summariesGroup, setSummariesGroup] = createSignal<string | null>(null);
  let taskGeneration = 0;
  const groupNotifications = createNotificationMuteToggle({
    muted: () =>
      props.group !== null &&
      props.group !== undefined &&
      (props.notificationMuted?.({ kind: "group", group: props.group.id }) ?? false),
    busy: () =>
      props.group !== null &&
      props.group !== undefined &&
      (props.notificationBusy?.({ kind: "group", group: props.group.id }) ?? false),
    change: (muted) =>
      props.group !== null && props.group !== undefined && props.onNotificationMute !== undefined
        ? props.onNotificationMute({ kind: "group", group: props.group.id }, muted)
        : Promise.resolve(false),
  });

  // The Page the viewer shows, and the control that opened it so closing the
  // viewer gives the keyboard back. The viewer is an overlay: the Chat stays
  // mounted underneath with its draft and scroll.
  const [openPage, setOpenPage] = createSignal<string | null>(null);
  const [activityPage, setActivityPage] = createSignal<Extract<
    ChatOverlay,
    { kind: "activity" }
  > | null>(null);
  let activityTrigger: HTMLElement | null = null;
  let pageTrigger: HTMLElement | null = null;
  let threadTrigger: HTMLElement | null = null;
  // A phone overlay is a history step of its own. Android's Back action asks
  // the page to step history, so the sheet, Thread, or viewer closes before the
  // Chat beneath it. Wide windows keep the same Escape behavior without a step.
  const overlayClosers: (() => void)[] = [];
  const overlayStack: ChatOverlay[] = [];
  let overlayClosing = false;
  let currentOverlay: ChatOverlay | null = null;

  function showOverlay(overlay: ChatOverlay) {
    currentOverlay = overlay;
    overlayStack.push(overlay);
    if (overlay.kind === "page") {
      overlayClosers.push(closePageLayer);
      setOpenPage(overlay.page);
    } else if (overlay.kind === "activity") {
      overlayClosers.push(closeActivityLayer);
      setActivityPage(overlay);
    } else if (overlay.kind === "members") {
      overlayClosers.push(closeMembersLayer);
      setMembersOpen(true);
    } else if (overlay.kind === "thread") {
      overlayClosers.push(closeThreadLayer);
      setThreadId(overlay.thread);
    } else {
      overlayClosers.push(closeGroupActionLayer);
      setGroupAction(overlay.action);
    }
  }

  function openOverlay(overlay: ChatOverlay) {
    // A reader opened from the Thread returns to that same Thread.
    if (currentOverlay && !(isReader(overlay) && currentOverlay.kind === "thread")) {
      return;
    }
    if (props.mobile) {
      history.pushState({ ...(history.state ?? {}), nehaOverlay: overlay }, "");
    }
    showOverlay(overlay);
  }

  const closePageLayer = () => {
    setOpenPage(null);
    queueMicrotask(() => {
      if (pageTrigger?.isConnected) pageTrigger.focus();
    });
  };
  const closeActivityLayer = () => {
    setActivityPage(null);
    const trigger = activityTrigger;
    activityTrigger = null;
    queueMicrotask(() => {
      if (trigger?.isConnected) trigger.focus({ preventScroll: true });
    });
  };
  const closeMembersLayer = () => setMembersOpen(false);
  const closeThreadLayer = () => {
    setThreadId(null);
    queueMicrotask(() => {
      if (threadTrigger?.isConnected) threadTrigger.focus();
    });
  };
  const closeGroupActionLayer = () => setGroupAction(null);

  function visibleOverlay(): ChatOverlay | null {
    const activity = activityPage();
    if (activity) return activity;
    const page = openPage();
    if (page !== null) return { kind: "page", page };
    const thread = threadId();
    if (thread !== null) return { kind: "thread", thread };
    if (membersOpen()) return { kind: "members" };
    const action = groupAction();
    if (action !== null) return { kind: "group-action", action };
    return null;
  }

  function closeOverlay(close: () => void) {
    if (overlayClosing) return;
    const at = overlayClosers.lastIndexOf(close);
    if (at === -1) {
      close();
      currentOverlay = visibleOverlay();
      return;
    }
    if (recordedOverlay(props.conversationId) !== null) {
      // popstate owns the close: removing the closer before stepping history
      // would leave the overlay on screen with nothing left to close it.
      overlayClosing = true;
      history.back();
      return;
    }
    overlayClosers.splice(at, 1);
    overlayStack.splice(at, 1);
    close();
    currentOverlay = overlayStack.at(-1) ?? null;
  }

  const identity = createChatIdentity(props);
  const status = createChatStatus(props, identity);
  const activityNavigation: ActivityNavigation = {
    selected: activityPage,
    open(target, trigger) {
      activityTrigger = trigger;
      openOverlay({ kind: "activity", ...target });
    },
    close: () => closeOverlay(closeActivityLayer),
  };
  const unavailable = () => props.chat?.bot_usable === false;

  async function loadThreads(group: string) {
    const current = ++summaryGeneration;
    if (group !== untrack(summariesGroup)) {
      setSummariesGroup(group);
      setSummaries([]);
      setSummariesLoaded(false);
      setSummariesError(null);
    }
    // Only a first read has nothing to draw while it waits; a refresh keeps
    // the Threads the reader already sees.
    if (!untrack(summariesLoaded)) setSummariesLoading(true);
    setSummariesError(null);
    try {
      const answer = await props.commands.command("group_threads_list", {
        group,
      });
      if (current !== summaryGeneration) return;
      setSummaries(Array.isArray(answer) ? answer : []);
      setSummariesLoaded(true);
      setSummariesLoading(false);
    } catch (reason) {
      if (current !== summaryGeneration) return;
      setSummariesError(messageFor(reason));
      setSummariesLoading(false);
    }
  }

  // The Threads the open Group owns. A Group never shows another one's rows,
  // even in the frame before its own read starts.
  function threadView(): {
    threads: ThreadSummary[];
    loaded: boolean;
    loading: boolean;
    error: string | null;
  } {
    const group = props.group?.id ?? null;
    if (group === null || summariesGroup() !== group) {
      return { threads: [], loaded: false, loading: true, error: null };
    }
    return {
      threads: summaries(),
      loaded: summariesLoaded(),
      loading: summariesLoading(),
      error: summariesError(),
    };
  }

  async function loadTasks(group: string) {
    const current = ++taskGeneration;
    setTasksError(null);
    try {
      const answer = await props.commands.command("task_list", { group });
      if (current !== taskGeneration) return;
      setTasks(Array.isArray(answer) ? answer : []);
    } catch (reason) {
      if (current !== taskGeneration) return;
      setTasksError(messageFor(reason));
    }
  }

  // The Group the view's own controls were reset for. A refresh replaces the
  // Group object without the reader leaving it, so an open Thread must survive
  // the new object: only a different Group resets the view.
  let groupIdentity: string | null | undefined;
  createEffect(
    () =>
      [props.group?.id, props.conversationId, props.retiring === true, groupViewRequest()] as const,
    ([group, conversationId, retiring, asked]) => {
      const known = groupIdentity;
      groupIdentity = group;
      const different = known !== group;
      if (different) {
        // A search result or another surface may have asked for a view by
        // group and view directly. It wins over the stored preference and does
        // not depend on that preference having reached localStorage.
        const requested =
          asked !== null && group !== undefined && asked.group === group ? asked.view : null;
        const stored = requested ?? (group ? readGroupView(group) : "stream");
        if (asked !== null) clearGroupViewRequest();
        // Canvas is a view of its own, but a wide window still needs one of
        // the conversation views beside it; a stored Canvas opens over
        // Stream until the reader picks another.
        if (stored === "canvas") {
          setMainGroupView("stream");
          setGroupView("canvas");
        } else {
          setMainGroupView(stored);
          setGroupView(stored);
        }
        setPinnedMessage(null);
        // The Threads belong to the Group that left: a later answer about it
        // cannot make this Group's list empty, and a return to the same Group
        // starts from its own first read again.
        summaryGeneration += 1;
        setSummariesGroup(null);
        setSummaries([]);
        setSummariesLoaded(false);
        setSummariesLoading(false);
        setSummariesError(null);
        setTasks([]);
        setTaskForm(null);
      }
      // A deep link records the Thread it opens in history after the Group
      // arrives, so every answer about the Group offers to restore it. A Group
      // refreshed in place leaves an open Thread open.
      const overlay = recordedOverlay(conversationId);
      if (overlay) restoreRecordedOverlay(conversationId, retiring);
      else if (different) setThreadId(null);
    },
  );
  createEffect(
    () => {
      const request = props.threadRequest;
      return request && request.group === props.group?.id ? request : null;
    },
    (request) => {
      if (request) untrack(() => openThread(request.thread));
    },
  );
  createEffect(
    () =>
      [
        props.group?.id,
        props.messages.at(-1)?.id,
        props.status,
        // A Subagent changing its Thread's background is a change the Group's
        // own state may not carry, so the Thread list reads again for it.
        props.group?.background,
      ] as const,
    ([group]) => {
      if (group) void loadThreads(group);
    },
  );

  // A search result or another surface asks the open Group to show a view. The
  // request lands here so the mounted Chat changes in place instead of waiting
  // for the next mount to read the preference.
  createEffect(
    () => ({
      asked: groupViewRequest(),
      group: props.group?.id ?? null,
      thread: untrack(() => threadId()),
    }),
    (asked) => {
      if (asked.asked === null || asked.group === null || asked.asked.group !== asked.group) return;
      clearGroupViewRequest();
      if (asked.thread !== null) closeThread();
      if (asked.asked.view === "canvas") {
        // Keep the conversation view the reader already has beside the Canvas.
        setGroupView("canvas");
        return;
      }
      setMainGroupView(asked.asked.view);
      setGroupView(asked.asked.view);
    },
  );
  createEffect(
    () => [props.group?.id, props.messages.at(-1)?.id, props.taskEvents] as const,
    ([group]) => {
      if (!group) return;
      void loadTasks(group);
    },
  );
  createEffect(
    () => [props.conversationId, props.status, props.retiring === true] as const,
    ([, runStatus, retiring]) => {
      if (retiring || runStatus === "working" || typeof props.commands?.command !== "function") {
        return;
      }
      const generation = ++quotaGeneration;
      void Promise.resolve(props.commands.command("quota_status"))
        .then((answer) => {
          if (generation === quotaGeneration && answer && typeof answer === "object") {
            setQuotaStatus(answer);
          }
        })
        .catch(() => {
          // Older Spaces or offline states omit quota_status; keep chat uninterrupted.
        });
    },
  );

  // Whether this Chat's Hosted Computer bills its running time, or whether the
  // Operator paused Hosted Compute. A billed Computer spends Deployment credit
  // and its owner's Space quota no matter which Model the Bot runs.
  createEffect(
    () => (props.computer?.kind === "hosted" ? props.computer.id : null),
    (id) => {
      if (id === null) {
        setComputerCapability(null);
        return;
      }
      let live = true;
      void Promise.resolve(props.commands.command("computer_capabilities"))
        .then((answer) => {
          if (live && answer && typeof answer === "object") setComputerCapability(answer);
        })
        .catch(() => {
          // An older Space omits the Compute fields; the banner falls back to
          // the deployment credit it can still read.
        });
      return () => {
        live = false;
      };
    },
  );
  // A Hosted Computer runs on a Worker only when the Space supports Compute; a
  // process-local Hosted Computer has no Worker for the pause to stop.
  const hostedComputer = (): boolean =>
    props.computer?.kind === "hosted" && computerComputeSupported(computerCapability());
  // Whether this Computer bills its running time: only a Worker-backed Hosted
  // Computer at a rate above zero spends Deployment credit and the owner's
  // quota. The Compute pause has its own banner gate, so a pause alone does not
  // make it billed.
  const billedComputer = (): boolean => {
    const computer = props.computer;
    if (computer === null || computer.kind !== "hosted") return false;
    const capability = computerCapability();
    return (
      computerComputeSupported(capability) && (capability?.compute_rate_micro_usd_per_hour ?? 0) > 0
    );
  };
  // Hosted Compute belongs to the Computer's owner, whatever Bot runs work
  // there. A viewer of another User's billed Computer pays nothing for it, so
  // the viewer's own monthly amount never stands in for the owner's limit.
  const ownsBilledComputer = (): boolean =>
    billedComputer() && props.computer?.owner === props.account.id;
  // Compute has its own Deployment switch, independent of the Model pause. The
  // quota read refreshes every round while the capability read can still hold
  // the state from when the Computer was opened, so either may name the pause.
  const computePaused = (): boolean => {
    const current = quotaStatus() as
      | (QuotaStatusResult & { hosted_compute_paused?: boolean })
      | null;
    return current?.hosted_compute_paused === true || computerCapability()?.compute_paused === true;
  };

  // The Space resolves the level a following Bot runs at. The composer's
  // Model value names it, so the reader sees the level without opening the
  // Bot panel. A failed read leaves the level out rather than guessing.
  const [spaceDefault, setSpaceDefault] = createSignal<{
    thinking: ThinkingLevel | null;
    preference: ThinkingLevel | null;
    allowPersonalProviders: boolean;
  }>({ thinking: null, preference: null, allowPersonalProviders: false });
  let thinkingRequest = 0;
  createEffect(
    () => props.models?.find((model) => model.is_default)?.id ?? "",
    () => {
      const request = ++thinkingRequest;
      // A new default Model makes the previous answer stale before the read
      // starts; leaving it in place would name the wrong level meanwhile.
      setSpaceDefault((current) => ({
        thinking: null,
        preference: null,
        allowPersonalProviders: current.allowPersonalProviders,
      }));
      if (typeof props.commands?.command !== "function") return;
      void Promise.resolve(props.commands.command("space_settings"))
        .then((answer) => {
          if (request === thinkingRequest) {
            setSpaceDefault({
              thinking: answer?.default_thinking ?? null,
              preference: answer?.default_thinking_preference ?? null,
              allowPersonalProviders: answer?.allow_personal_providers === true,
            });
          }
        })
        .catch(() => {
          if (request === thinkingRequest) {
            setSpaceDefault({
              thinking: null,
              preference: null,
              allowPersonalProviders: false,
            });
          }
        });
    },
  );
  onCleanup(() => {
    thinkingRequest += 1;
  });

  const activeModelScope = createMemo<ProviderScope | null>(() => {
    const bot = props.bot;
    const models = props.models;
    if (!bot || !models || models.length === 0) return null;
    const resolved = bot.model
      ? models.find((model) => model.id === bot.model)
      : models.find((model) => model.is_default);
    return resolved ? (resolved.scope ?? "space") : null;
  });

  const quotaBanner = createMemo<{ key: string; text: string } | null>(() => {
    const current = quotaStatus();
    if (!current) return null;
    const scope = activeModelScope();
    const billed = billedComputer();
    const owned = ownsBilledComputer();
    // A paused Hosted Computer stops whatever Model the Bot runs, and the
    // Deployment's Compute switch reaches free Workers too, so the pause shows
    // without waiting for a rate.
    if (hostedComputer() && computePaused()) {
      return { key: "compute-paused", text: t("chat.quotaBanner.computePaused") };
    }
    // Personal Models bypass Space monthly quotas and Deployment credits. A
    // billed Hosted Computer does not: its running time spends both.
    if (scope === "personal" && !billed) return null;
    const credit = current.deployment_credit;
    const creditRelevant =
      credit !== undefined &&
      (billed ||
        scope === "deployment" ||
        (scope === null && (credit.granted_micro_usd > 0 || credit.global_paused)));
    // `global_paused` stops managed Models only; Compute has its own switch
    // and the banner above names it. So only a Deployment Model reads this
    // flag as a pause.
    if (scope === "deployment" && credit?.global_paused) {
      return { key: "credit-paused", text: t("chat.quotaBanner.creditPaused") };
    }
    // `exhausted` also folds in a Model-only global pause. A paused balance is
    // not a spent one, so name spent credit only when it is really gone or the
    // Space is suspended.
    const spentCredit =
      credit !== undefined &&
      credit.exhausted &&
      (!credit.global_paused || credit.suspended || credit.remaining_micro_usd === 0);
    if (creditRelevant && spentCredit) {
      return { key: "credit-exhausted", text: t("chat.quotaBanner.creditExhausted") };
    }
    // The viewer's own Space quota governs their Space and Deployment Model
    // spend, and a Hosted Computer's running time only its owner's quota. A
    // Personal Model spends neither, so a Computer another User owns leaves
    // the viewer's own limit out.
    const member = scope === "personal" && (!billed || !owned) ? null : current.member;
    if (member?.exhausted) {
      return {
        key: `member-exhausted:${member.month_key}`,
        text: t("chat.quotaBanner.memberExhausted", {
          spent: formatMicroUsd(member.spent_micro_usd),
          limit: formatMicroUsd(member.limit_micro_usd ?? 0),
        }),
      };
    }
    // A Computer this viewer does not own still stops on its owner's limit. The
    // drain reason names that limit, so the banner stays generic and spends no
    // amount on a Computer that belongs to another User.
    if (billed && !owned && props.computer?.draining_reason) {
      return { key: "compute-owner-limit", text: t("chat.quotaBanner.computeOwnerLimit") };
    }
    if (creditRelevant && credit.low_credit) {
      return {
        key: "credit-low",
        text: t("chat.quotaBanner.creditLow", {
          remaining: formatMicroUsd(credit.remaining_micro_usd),
          granted: formatMicroUsd(credit.granted_micro_usd),
        }),
      };
    }
    if (member?.low_quota) {
      return {
        key: `member-low:${member.month_key}`,
        text: t("chat.quotaBanner.memberLow", {
          spent: formatMicroUsd(member.spent_micro_usd),
          limit: formatMicroUsd(member.limit_micro_usd ?? 0),
          month: member.month_key,
        }),
      };
    }
    return null;
  });

  createEffect(
    () => [props.group?.id, props.focusMessage] as const,
    ([, focus]) => {
      if (focus) setPinnedMessage(focus);
    },
  );

  const streamMessages = (): Message[] => {
    if (!props.group) return props.messages;
    const roots = props.messages.filter(
      (message) => !message.thread_id || message.thread_id === message.id,
    );
    const pinned = props.messages.find((message) => message.id === pinnedMessage());
    return pinned && !roots.some((message) => message.id === pinned.id)
      ? [...roots, pinned]
      : roots;
  };

  const taskTitles = (): Record<string, string> => ({
    ...Object.fromEntries(
      summaries().map((summary) => [summary.thread.id, summary.thread.preview]),
    ),
    ...Object.fromEntries(
      props.messages.map((message) => [message.id, message.text.split("\n")[0] ?? ""]),
    ),
  });

  const timeline = createMessageTimeline(props, status, streamMessages, () => {
    if (threadId() !== null) return null;
    const overlay = recordedOverlay(props.conversationId);
    if (overlay && "thread" in overlay && overlay.thread) return null;
    return props.focusMessage;
  });

  function sendFromGroup(
    text: string,
    file: File | null,
    route?: Parameters<ChatViewProps["onSend"]>[2],
    inFlightMode?: Parameters<ChatViewProps["onSend"]>[3],
  ) {
    return props.onSend(text, file, route, inFlightMode, (sent) => {
      if (props.group) {
        const replied = route?.replyTo
          ? props.messages.find((message) => message.id === route.replyTo)
          : null;
        const root = replied ? (replied.thread_id ?? replied.id) : sent;
        if (root) openThread(root);
        void loadThreads(props.group.id);
      }
    });
  }

  function sendFromView(
    text: string,
    file: File | null,
    route?: Parameters<ChatViewProps["onSend"]>[2],
    inFlightMode?: Parameters<ChatViewProps["onSend"]>[3],
    onSent?: Parameters<ChatViewProps["onSend"]>[4],
  ) {
    if (!props.group) return props.onSend(text, file, route, inFlightMode, onSent);
    return sendFromGroup(text, file, route, inFlightMode);
  }

  const modelReadiness = createMemo<BotModelReadiness>(() => {
    if (props.group || !props.bot || unavailable() || props.models === undefined) {
      return "ready";
    }
    return botModelReadiness(props.bot, props.models, props.providers ?? []);
  });

  const privateOwnBot = () => {
    const bot = props.bot;
    if (!bot || bot.owner !== props.account.id || bot.access.kind !== "owner_only") return false;
    return !(props.groups ?? []).some((group) =>
      group.members.some((member) => member.member.kind === "bot" && member.member.id === bot.id),
    );
  };

  const canSwitchModel = createMemo(() => {
    const bot = props.bot;
    const models = props.models;
    const providers = props.providers ?? [];
    if (!bot || !models || bot.owner !== props.account.id || !props.onBotModel) return false;
    const allowPersonal = privateOwnBot();
    return models.some(
      (model) =>
        model.tools &&
        modelUsable(model, providers) &&
        (model.scope !== "personal" || allowPersonal),
    );
  });

  const modelBlockedPlaceholder = (): string | undefined => {
    const readiness = modelReadiness();
    if (readiness === "ready" || !props.bot) return undefined;
    return t(
      readiness === "needs_setup"
        ? "chat.placeholder.needsModel"
        : "chat.placeholder.modelUnavailable",
      { name: props.bot.name },
    );
  };

  let chatSection: HTMLElement | undefined;

  function switchUnavailableModel() {
    const trigger = chatSection?.querySelector<HTMLButtonElement>(
      ".composer__meta .chat-model button",
    );
    if (trigger && !trigger.disabled) {
      trigger.click();
      return;
    }
    (props.onBotSettings ?? props.onBot)();
  }

  const composer = createComposer(
    props,
    identity,
    timeline.joinFoot,
    sendFromView,
    () => modelReadiness() !== "ready",
  );

  // Brief non-persisted ready confirmation when a Bot transitions from needing
  // a Model to ready during the current visit, focusing the unlocked composer.
  const [justConnected, setJustConnected] = createSignal(false);
  let readinessConversation: string | null = null;
  let lastReadiness: BotModelReadiness = "ready";
  createEffect(
    () => [props.conversationId, modelReadiness()] as const,
    ([conversationId, current]) => {
      if (readinessConversation !== conversationId) {
        readinessConversation = conversationId;
        lastReadiness = current;
        setJustConnected(false);
        return;
      }
      const becameReady = lastReadiness !== "ready" && current === "ready";
      lastReadiness = current;
      if (becameReady) {
        setJustConnected(true);
        queueMicrotask(() => {
          if (!props.retiring && !document.querySelector('[role="dialog"], dialog')) {
            composer.focus();
          }
        });
      } else if (current !== "ready") {
        setJustConnected(false);
      }
    },
  );
  let messagesWhenConnected = 0;
  createEffect(
    () => [justConnected(), props.messages.length] as const,
    ([connected, count]) => {
      if (!connected) {
        messagesWhenConnected = count;
        return;
      }
      if (count > messagesWhenConnected) setJustConnected(false);
    },
  );

  const openedThread = () => {
    return props.group && threadId() !== null ? threadId() : null;
  };

  // A view the page is retiring takes its overlays with it, so a hidden Chat
  // never keeps a viewer, Thread, or member sheet over the surface that replaced it.
  createEffect(
    () => (props.retiring ? props.conversationId : null),
    (conversationId) => {
      if (conversationId === null) return;
      for (const close of overlayClosers.splice(0)) close();
      overlayStack.splice(0);
      overlayClosing = false;
      currentOverlay = null;
      if (recordedOverlay(conversationId) !== null) {
        history.replaceState({ ...(history.state ?? {}), nehaOverlay: null }, "");
      }
    },
  );

  // A Page Card opens the Page's current version. The Card itself names only the
  // version its Message showed, and never asks for content.
  function showPage(page: string) {
    pageTrigger = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    const thread = currentOverlay?.kind === "thread" ? currentOverlay.thread : null;
    openOverlay({ kind: "page", page, ...(thread ? { thread } : {}) });
  }

  function closePage() {
    closeOverlay(closePageLayer);
  }

  function openMembers() {
    openOverlay({ kind: "members" });
  }

  function closeMembers() {
    closeOverlay(closeMembersLayer);
  }

  function openThread(thread: string) {
    if (threadId() === thread) return;
    if (currentOverlay !== null && currentOverlay.kind !== "thread") return;
    // A Canvas occupies the wide right panel and the narrow whole surface; a
    // Thread opened from the conversation takes that place instead.
    if (groupView() === "canvas") chooseGroupView(mainGroupView());
    threadTrigger = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    if (currentOverlay?.kind === "thread") {
      currentOverlay = { kind: "thread", thread };
      const at = overlayStack.length - 1;
      if (at >= 0) overlayStack[at] = { kind: "thread", thread };
      setThreadId(thread);
      if (props.mobile && recordedOverlay(props.conversationId)?.kind === "thread") {
        history.replaceState(
          { ...(history.state ?? {}), nehaOverlay: { kind: "thread", thread } },
          "",
        );
      }
      if (props.group) void loadThreads(props.group.id);
      return;
    }
    if (props.group) void loadThreads(props.group.id);
    openOverlay({ kind: "thread", thread });
  }

  function closeThread() {
    closeOverlay(closeThreadLayer);
  }

  function chooseGroupView(view: GroupView) {
    if (!props.group || view === groupView()) return;
    writeGroupView(props.group.id, view);
    if (view !== "canvas") setMainGroupView(view);
    setGroupView(view);
    if (threadId() !== null) closeThread();
  }

  // The conversation panel beside the Canvas on a wide viewport.
  const shownGroupView = (): GroupMainView => {
    const view = groupView();
    return view === "canvas" ? mainGroupView() : view;
  };

  function openGroupAction(action: GroupAction) {
    openOverlay({ kind: "group-action", action });
  }

  function closeGroupAction() {
    closeOverlay(closeGroupActionLayer);
  }

  const streamContent = () => (
    <>
      <Show when={!unavailable()}>
        <ChatScreen {...props} />
      </Show>
      <MessageTimeline
        {...props}
        activityNavigation={activityNavigation}
        identity={identity}
        status={status}
        timeline={timeline}
        modelReadiness={modelReadiness()}
        justConnected={justConnected()}
        privateOwnBot={privateOwnBot()}
        allowPersonalProviders={spaceDefault().allowPersonalProviders}
        canSwitchModel={canSwitchModel()}
        onSwitchModel={switchUnavailableModel}
        threadSummaries={summaries()}
        tasks={tasks()}
        titles={taskTitles()}
        onOpenPage={showPage}
        onSuggest={(text) => {
          composer.edit(text);
          composer.focus();
        }}
        onReply={composer.replyTo}
        onOpenThread={openThread}
        onPromoteTask={(root) => setTaskForm({ mode: "promote", root })}
        onEditTask={(task) => setTaskForm({ mode: "edit", task })}
        onTaskChanged={() => {
          if (props.group) {
            void loadTasks(props.group.id);
            void loadThreads(props.group.id);
          }
        }}
      />
    </>
  );

  // Threads is a first-class Group view, not another sheet. From Members this
  // closes that one history step without pushing a replacement, so mobile Back
  // never meets a duplicate closer or an extra history entry.
  function openThreadsFromMembers() {
    chooseGroupView("threads");
    closeMembers();
  }

  function saveTask(result: TaskFormResult) {
    setTaskForm(null);
    if (result.board) {
      props.onOpenBoardTask?.(result.board, result.task);
      return;
    }
    if (props.group) {
      void loadTasks(props.group.id);
      void loadThreads(props.group.id);
    }
    if (result.message !== "") openThread(result.message);
  }

  function restoreRecordedOverlay(conversationId: string, retiring: boolean) {
    const initial = retiring ? null : recordedOverlay(conversationId);
    if (initial === null || currentOverlay !== null) return;
    if (isReader(initial) && initial.thread) {
      showOverlay({ kind: "thread", thread: initial.thread });
    }
    showOverlay(initial);
  }

  createEffect(
    () => [props.conversationId, props.retiring === true] as const,
    ([conversationId, retiring]) => restoreRecordedOverlay(conversationId, retiring),
  );

  onSettled(() => {
    const onPopState = () => {
      if (props.retiring) return;
      overlayClosing = false;
      const next = recordedOverlay(props.conversationId);
      if (sameOverlay(next, currentOverlay)) return;
      const previous = currentOverlay;
      // Keep the Thread mounted beneath its reader on Back and Forward.
      if (isReader(next) && previous?.kind === "thread") {
        showOverlay(next);
        return;
      }
      overlayClosers.pop()?.();
      overlayStack.pop();
      currentOverlay = next;
      if (next?.kind === "thread" && isReader(previous)) return;
      if (next !== null) showOverlay(next);
    };
    window.addEventListener("popstate", onPopState);
    return () => window.removeEventListener("popstate", onPopState);
  });

  // This machine's Local Computer is the Local Space's execution environment.
  // When it is offline, name the fact and offer the one repair the shell has;
  // the machine card remains the primary surface when the panel is visible.
  const [reconnectingLocal, setReconnectingLocal] = createSignal(false);
  const localComputerOffline = createMemo(() => {
    const computer = props.computer;
    if (computer === null || computer.kind !== "local" || computer.online) return false;
    if (!localSpacePage()) return false;
    const id = props.localComputerId;
    return (id !== null && id !== undefined && computer.id === id) || computer.space === true;
  });
  const canReconnectLocal = () =>
    localSpacePage() && typeof spacePageBridge()?.retryLocalComputer === "function";
  // Only a Chat failure that names this computer gets the reconnect surface;
  // a Provider error while this computer happens to be offline keeps its own
  // explanation, and an idle Chat stays quiet.
  const thisComputerId = () => (localComputerOffline() ? (props.computer?.id ?? null) : null);
  const chatBlockedByThisComputer = createMemo(() => {
    if (!localComputerOffline()) return false;
    if (failureLooksLikeOfflineComputer(props.error)) return true;
    const activity = props.activity;
    return (
      activity !== null &&
      failureLooksLikeOfflineComputer(runFailure(activity)) &&
      offlineFailureBelongsToComputer(activity, props.computer?.id, thisComputerId())
    );
  });
  const showReconnectBanner = () => chatBlockedByThisComputer() && canReconnectLocal();
  async function reconnectLocalComputer() {
    const retry = spacePageBridge()?.retryLocalComputer;
    if (!retry || reconnectingLocal()) return;
    setReconnectingLocal(true);
    try {
      await retry();
    } finally {
      setReconnectingLocal(false);
    }
  }

  return (
    <section
      ref={chatSection}
      class={`chat${threadId() !== null ? " chat--thread" : ""}${props.group && groupView() === "canvas" ? " chat--canvas" : ""}`}
      aria-label={
        props.group
          ? t("group.aria", { name: status.title() })
          : t("chat.aria", { name: status.title() })
      }
    >
      <div class="chat__conversation">
        <ChatHeader
          {...props}
          status={status}
          groupNotifications={groupNotifications}
          groupView={groupView()}
          onGroupView={chooseGroupView}
          onJumpToWait={timeline.jumpToWait}
          canJumpToWait={timeline.hasWaitTarget}
          onOpenMembers={openMembers}
          onGroupAction={openGroupAction}
        />

        <Show
          when={
            !showReconnectBanner() &&
            ((modelReadiness() !== "needs_setup" && (props.error || props.readFailed)) ||
              groupNotifications.errorText() ||
              tasksError())
          }
        >
          <div class="banner banner--error banner--inchat" role="alert">
            <Icon name="alert" size="sm" />
            <span class="banner__text">
              {props.error ??
                (props.readFailed ? t("roster.readFailed") : null) ??
                groupNotifications.errorText() ??
                tasksError()}
            </span>
            <Show when={props.readFailed && props.onRetryWorkspace}>
              <button class="banner__retry" type="button" onClick={props.onRetryWorkspace}>
                {t("boot.retry")}
              </button>
            </Show>
          </div>
        </Show>

        <Show when={showReconnectBanner()}>
          <div class="banner banner--inchat" role="status">
            <span class="banner__text">{t("chat.computerOffline")}</span>
            <button
              class="banner__retry"
              type="button"
              disabled={reconnectingLocal()}
              onClick={() => void reconnectLocalComputer()}
            >
              {t("chat.computerReconnect")}
            </button>
          </div>
        </Show>

        <Show
          when={(() => {
            const banner = quotaBanner();
            return banner && dismissedQuotaKey() !== banner.key ? banner : null;
          })()}
        >
          {(banner) => (
            <div class="banner banner--inchat chat__quota-banner" role="status">
              <span class="chat__quota-text">{banner().text}</span>
              <button
                class="btn btn--ghost btn--sm chat__quota-dismiss"
                type="button"
                onClick={() => setDismissedQuotaKey(banner().key)}
              >
                {t("chat.quotaBanner.dismiss")}
              </button>
            </div>
          )}
        </Show>

        <Show
          when={props.group && shownGroupView() === "threads" ? props.group : null}
          fallback={
            <Show when={props.group} fallback={<div class="chat__view">{streamContent()}</div>}>
              <div
                class="chat__view"
                id={props.retiring ? undefined : "group-stream-panel"}
                role="tabpanel"
                aria-labelledby={props.retiring ? undefined : "group-view-stream"}
              >
                {streamContent()}
              </div>
            </Show>
          }
        >
          {(group) => (
            <div
              class="chat__view"
              id={props.retiring ? undefined : "group-threads-panel"}
              role="tabpanel"
              aria-labelledby={props.retiring ? undefined : "group-view-threads"}
            >
              <GroupThreads
                group={group()}
                users={props.users}
                bots={props.bots ?? []}
                threads={threadView().threads}
                loaded={threadView().loaded}
                loading={threadView().loading}
                error={threadView().error}
                onRetry={() => void loadThreads(group().id)}
                onOpen={openThread}
              />
            </div>
          )}
        </Show>

        {/* The composer follows the conversation view beside the Canvas: a
            wide window keeps Stream or Threads usable while the Canvas is
            open, while a narrow Canvas hides the whole conversation column. */}
        <Show when={groupView() !== "canvas" || canvasWide()}>
          <Show
            when={unavailable()}
            fallback={
              <Composer
                {...props}
                identity={identity}
                status={status}
                composer={composer}
                modelBlockedPlaceholder={modelBlockedPlaceholder()}
                defaultThinking={spaceDefault().thinking}
                defaultThinkingPreference={spaceDefault().preference}
              />
            }
          >
            <p class="chat__unavailable" role="status">
              {t("chat.unavailable")}
            </p>
          </Show>
        </Show>
      </div>

      {/* The Canvas is the fourth Group view: a right panel beside the chosen
          conversation view on a wide viewport, and the one surface below its
          breakpoint, where its own head carries Back. */}
      <Show when={props.group && groupView() === "canvas" ? props.group : null}>
        {(group) => (
          <div
            class="chat__canvas-panel"
            id={props.retiring ? undefined : "group-canvas-panel"}
            role="tabpanel"
            aria-labelledby={props.retiring ? undefined : "group-view-canvas"}
          >
            <GroupCanvas
              group={group()}
              account={props.account}
              users={props.users}
              bots={props.bots ?? []}
              commands={props.commands}
              wide={canvasWide()}
              onClose={() => chooseGroupView(mainGroupView())}
            />
          </div>
        )}
      </Show>

      <Show when={openedThread()} keyed>
        {(thread) => (
          <Show when={props.group}>
            {(group) => (
              <ThreadView
                {...props}
                activityNavigation={activityNavigation}
                group={group()}
                thread={thread}
                summaries={summaries()}
                tasks={tasks()}
                titles={taskTitles()}
                onPromoteTask={(root) => setTaskForm({ mode: "promote", root })}
                onEditTask={(task) => setTaskForm({ mode: "edit", task })}
                onTaskChanged={() => {
                  if (props.group) {
                    void loadTasks(props.group.id);
                    void loadThreads(props.group.id);
                  }
                }}
                onClose={closeThread}
                onOpenPage={showPage}
              />
            )}
          </Show>
        )}
      </Show>

      <ChatOverlays
        {...props}
        membersOpen={membersOpen()}
        groupAction={groupAction()}
        onOpenThreads={openThreadsFromMembers}
        onCloseMembers={closeMembers}
        onCloseGroupAction={closeGroupAction}
      />

      <Show when={props.group && taskForm()}>
        {(form) => {
          const task = () => {
            const current = form();
            return current.mode === "edit" ? current.task : undefined;
          };
          const rootMessage = () => {
            const current = form();
            return current.mode === "promote" ? current.root : undefined;
          };
          return (
            <TaskFormSheet
              mode={form().mode}
              group={props.group!}
              account={props.account}
              boards={props.boards}
              onCreateBoard={props.onCreateBoard}
              task={task()}
              rootMessage={rootMessage()}
              tasks={tasks()}
              titles={taskTitles()}
              bots={props.bots ?? []}
              commands={props.commands}
              onClose={() => setTaskForm(null)}
              onSaved={saveTask}
            />
          );
        }}
      </Show>

      {/* The Page viewer covers the Chat without unmounting it: closing returns
          to the same scroll, draft, and panels. */}
      <Show when={openPage()}>
        {(page) => (
          <PageViewer
            page={page()}
            commands={props.commands}
            account={props.account}
            users={props.users}
            boards={props.boards ?? []}
            pageEvents={props.pageEvents}
            onClose={closePage}
          />
        )}
      </Show>
    </section>
  );
}
