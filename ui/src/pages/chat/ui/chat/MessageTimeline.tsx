import type { Accessor } from "solid-js";
import { createEffect, createMemo, createSignal, For, Match, Show, Switch } from "solid-js";
import { canReadRun } from "@/pages/chat/model/runAccess";
import type {
  Approval,
  ApprovalAudienceView,
  GroupApproval,
  Message,
  QuestionView,
  RunActivity,
  RunSummary,
  RunSummaryAction,
  RunSummaryActionCount,
  TaskView,
  ThreadSummary,
  VaultRequest,
} from "@/shared/api";
import { localSpacePage } from "@/shared/desktop";
import { locale, t } from "@/shared/i18n";
import { isAudienceApproval } from "@/shared/lib/approvals";
import { createCopyFeedback } from "@/shared/lib/copyFeedback";
import {
  dayLabel,
  durationLabel,
  escapeControls,
  isToday,
  plainPreview,
  timeOfDay,
} from "@/shared/lib/format";
import type { BotModelReadiness } from "@/shared/lib/modelPresentation";
import { runDetailsEnabled } from "@/shared/lib/runDetails";
import { compareSeq } from "@/shared/lib/seq";
import { isSoloOwnerGroup } from "@/shared/lib/soloContainer";
import { actionLabel, toolDisplayName } from "@/shared/lib/toolNames";
import { createMediaQuery, NARROW_QUERY } from "@/shared/lib/viewport";
import ActionMenu, { type ActionMenuItem } from "@/shared/ui/ActionMenu";
import {
  ApprovalCard,
  CredentialCard,
  CredentialDialog,
  GroupApprovalCard,
  QuestionCard,
  TakeoverCard,
} from "@/shared/ui/AnswerCards";
import BotAvatar from "@/shared/ui/BotAvatar";
import FileCard from "@/shared/ui/FileCard";
import Icon from "@/shared/ui/Icon";
import Markdown from "@/shared/ui/Markdown";
import MemberPictures from "@/shared/ui/MemberPictures";
import { CardPlaceholder, PageCard } from "@/shared/ui/PageViewer";
import TaskCard from "@/shared/ui/TaskCard";
import { appContextKey } from "../../model/appContext";
import { cardFile } from "../../model/cards";
import { computerCanControl } from "../../model/computer";
import { canPostGroup } from "../../model/groupAuthority";
import ActivityCard, { type ActivityNavigation, ActivityPage } from "../ActivityCard";
import AppCard from "../AppCard";
import ChatModelOnboarding from "./ChatModelOnboarding";
import CreatedBotCard from "./CreatedBotCard";
import type { ChatIdentity } from "./identity";
import type { ChatViewProps } from "./props";
import { startsAuthorRun, startsDay, startsTimeGroup } from "./rows";
import type { ChatStatusView } from "./status";
import type { MessageTimelineController } from "./useMessageTimeline";

type MessageTimelineProps = Pick<
  ChatViewProps,
  | "account"
  | "computer"
  | "computers"
  | "localComputerId"
  | "conversationLoaded"
  | "bot"
  | "chat"
  | "group"
  | "bots"
  | "users"
  | "commands"
  | "pageEvents"
  | "files"
  | "approvalSeqs"
  | "credentials"
  | "credentialSeqs"
  | "vaultEntries"
  | "questions"
  | "answerableQuestions"
  | "messages"
  | "decidingQuestion"
  | "answering"
  | "deciding"
  | "activity"
  | "activities"
  | "stopped"
  | "takeoverPending"
  | "retiring"
  | "onTakeover"
  | "onSaveCredential"
  | "onGrantCredential"
  | "onDeclineCredential"
  | "onDecide"
  | "onDecideQuestion"
  | "onAllowAll"
  | "onSend"
  | "draft"
  | "onCreatedBot"
  | "onOpenRun"
  | "onOpenPlugins"
  | "onOpenModelsSettings"
  | "onOpenApprovalsSettings"
  | "vendors"
  | "providerBusy"
  | "error"
  | "readFailed"
  | "onRetryWorkspace"
  | "onConnectVendor"
  | "onConnectProvider"
  | "onPreviewCatalog"
  | "onPreviewProvider"
  | "onTestProvider"
  | "conversationId"
> & {
  identity: ChatIdentity;
  status: ChatStatusView;
  timeline: MessageTimelineController;
  activityNavigation?: ActivityNavigation;
  thread?: string;
  modelReadiness?: BotModelReadiness;
  justConnected?: boolean;
  privateOwnBot?: boolean;
  allowPersonalProviders?: boolean;
  canSwitchModel?: boolean;
  onSwitchModel?: () => void;
  onOpenPage: (page: string) => void;
  onSuggest?: (text: string) => void;
  onReply: (message: Message) => void;
  hideReply?: boolean;
  onOpenThread?: (thread: string) => void;
  threadSummaries?: ThreadSummary[];
  tasks?: TaskView[];
  titles?: Record<string, string>;
  onPromoteTask?: (root: Message) => void;
  onEditTask?: (task: TaskView) => void;
  onTaskChanged?: () => void;
  threadDrafts?: Record<string, string>;
  activeThread?: string | null;
};

// A pointer gets one-click actions on hover. A finger gets a single menu
// target, without capturing a press on selectable Markdown, links or code.
function MessageActions(props: {
  compact: boolean;
  text?: string;
  summary?: RunSummary | null;
  trace?: ChatViewProps["onOpenRun"];
  onSummary: (run: string, trigger: HTMLElement) => void;
}) {
  const copyFeedback = createCopyFeedback();
  const feedback = createMemo(() => {
    if (copyFeedback.state() === "copied")
      return { icon: "check", label: t("chat.message.copied") } as const;
    if (copyFeedback.state() === "failed")
      return { icon: "alert", label: t("chat.message.copyFailed") } as const;
    return null;
  });
  const copyLabel = () => feedback()?.label ?? t("chat.message.copy");

  const copy = () => {
    if (props.text) void copyFeedback.copy(props.text);
  };
  const runLabel = () => t(props.trace ? "runDetails.viewProcess" : "runDetails.title");
  const runDescription = () =>
    props.summary && !props.trace ? `${runLabel()} · ${summaryLabel(props.summary)}` : runLabel();
  function openRun(trigger: HTMLElement) {
    if (props.summary) (props.trace ?? props.onSummary)(props.summary.run, trigger);
  }
  let menuTrigger: HTMLButtonElement;
  const items = () => {
    const choices: ActionMenuItem[] = [];
    if (props.text) choices.push({ label: t("chat.message.copy"), icon: "copy", onSelect: copy });
    if (props.summary) {
      choices.push({
        label: props.trace ? runLabel() : `${runLabel()} · ${actionCount(props.summary)}`,
        ariaLabel: runDescription(),
        icon: "clock",
        onSelect: () => openRun(menuTrigger),
      });
    }
    return choices;
  };

  return (
    <div
      class="chat__bot-actions"
      data-compact={props.compact ? "true" : undefined}
      data-state={copyFeedback.state()}
    >
      <Show
        when={props.compact}
        fallback={
          <>
            <Show when={props.text}>
              <button
                class="chat__copy"
                type="button"
                aria-label={copyLabel()}
                title={copyLabel()}
                onClick={copy}
              >
                <Icon name={feedback()?.icon ?? "copy"} size="sm" />
              </button>
            </Show>
            <Show when={props.summary}>
              <button
                class={`chat__run-action ${props.trace ? "chat__run-entry" : "chat__run-summary-line"}`}
                type="button"
                aria-haspopup="dialog"
                aria-label={runDescription()}
                title={runDescription()}
                onClick={(event) => openRun(event.currentTarget)}
              >
                {runLabel()}
              </button>
            </Show>
          </>
        }
      >
        <ActionMenu
          label={t("chat.message.actions")}
          actionClass="chat__message-menu"
          triggerIcon={feedback()?.icon}
          onTrigger={(trigger) => {
            menuTrigger = trigger;
          }}
          items={items()}
        />
      </Show>
      <span class="sr-only" role="status" aria-live="polite">
        {feedback()?.label}
      </span>
    </div>
  );
}

function actionCount(summary: RunSummary) {
  const count = summary.action_count;
  return t(count === 1 ? "runSummary.line.one" : "runSummary.line", { count });
}

function failedActions(summary: RunSummary) {
  return (
    summary.failed_count ??
    (summary.actions ?? []).filter(
      (action) => action.status === "failed" || action.status === "timed_out",
    ).length
  );
}

function summaryLabel(summary: RunSummary) {
  const failed = failedActions(summary);
  const parts = [actionCount(summary)];
  if (failed)
    parts.push(t(failed === 1 ? "runSummary.failed.one" : "runSummary.failed", { count: failed }));
  if (summary.duration_ms !== undefined) parts.push(durationLabel(summary.duration_ms));
  return parts.join(" · ");
}

// The Message carries a bounded summary. Reading it never requests a trace.
function RunSummaryContent(props: {
  summary: RunSummary;
  onOpenRun?: (run: string, trigger: HTMLElement) => void;
}) {
  const actions = (): RunSummaryAction[] => props.summary.actions ?? [];
  const counts = (): RunSummaryActionCount[] => props.summary.action_counts ?? [];
  // The count is the Run's whole call count; the list is the part a Message
  // read carries, so a very long Run still says how many calls it made.
  const total = () => props.summary.action_count;
  const failedCount = () => failedActions(props.summary);
  const duration = () => props.summary.duration_ms;
  const groups = () => {
    // A Space that knows the whole Run sends its counts; the sample above only
    // bounds the expanded list. An older Space falls back to the sample.
    if (counts().length > 0) {
      return counts().map((group) => ({
        label: actionLabel(group.tool, group.path, group.server != null),
        count: group.count,
      }));
    }
    const ordered: { label: string; count: number }[] = [];
    for (const action of actions()) {
      const label = actionLabel(action.tool, action.path, action.server != null);
      const known = ordered.find((group) => group.label === label);
      if (known) known.count += 1;
      else ordered.push({ label, count: 1 });
    }
    return ordered;
  };
  const line = () => {
    const count = actionCount(props.summary);
    const all = groups();
    const visible = all.slice(0, 3);
    const items = visible.map((group) =>
      group.count === 1 ? group.label : t("runSummary.times", group),
    );
    const hidden = all.length - visible.length;
    if (hidden > 0) items.push(t("runSummary.moreGroups", { count: hidden }));
    return items.length ? `${count} · ${items.join(", ")}` : count;
  };
  const actionDetail = (action: RunSummaryAction): string | null => {
    const parts: string[] = [];
    if (action.path) parts.push(action.path);
    if (action.summary && action.summary !== action.path) parts.push(action.summary);
    if (action.result_hint) parts.push(action.result_hint);
    return parts.length > 0 ? parts.join(" · ") : null;
  };
  const actionFailed = (action: RunSummaryAction): boolean =>
    action.status === "failed" || action.status === "timed_out";

  return (
    <div class="chat__run-summary">
      <h2 class="activity-page__heading">
        {line()}
        <Show when={failedCount() > 0 || duration() !== undefined}>
          <span class="chat__run-summary-meta">
            <Show when={failedCount() > 0}>
              <span class="chat__run-summary-failed">
                <Icon name="alert" size="sm" />
                <span>
                  {t(failedCount() === 1 ? "runSummary.failed.one" : "runSummary.failed", {
                    count: failedCount(),
                  })}
                </span>
              </span>
            </Show>
            <Show when={failedCount() > 0 && duration() !== undefined}>
              <span class="chat__run-summary-sep" aria-hidden="true">
                ·
              </span>
            </Show>
            <Show when={duration() !== undefined}>
              <span class="chat__run-summary-duration">{durationLabel(duration())}</span>
            </Show>
          </span>
        </Show>
      </h2>
      <ol class="chat__run-summary-actions">
        <For each={actions()}>
          {(action) => (
            <li
              class={`chat__run-summary-action${actionFailed(action) ? " chat__run-summary-action--failed" : ""}`}
            >
              <div class="chat__run-summary-action-row">
                <Show when={action.status === "succeeded"}>
                  <span
                    class="chat__run-summary-status chat__run-summary-status--succeeded"
                    role="img"
                    aria-label={t("runDetails.status.succeeded")}
                  >
                    <Icon name="check" size="sm" />
                  </span>
                </Show>
                <Show when={actionFailed(action)}>
                  <span class="chat__run-summary-status chat__run-summary-status--failed">
                    <Icon name="alert" size="sm" />
                    <span>
                      {t(
                        action.status === "timed_out"
                          ? "runDetails.status.timed_out"
                          : "runDetails.status.failed",
                      )}
                    </span>
                  </span>
                </Show>
                <Show when={action.status === "unknown"}>
                  <span class="chat__run-summary-status">{t("runDetails.status.unknown")}</span>
                </Show>
                <span class="chat__run-summary-action-name">
                  {toolDisplayName(action.tool, action.server != null)}
                </span>
                <Show when={actionDetail(action)}>
                  {(detail) => (
                    <span class="chat__run-summary-action-path">{escapeControls(detail())}</span>
                  )}
                </Show>
              </div>
              <Show when={action.error}>
                {(error) => <p class="chat__run-summary-action-error">{escapeControls(error())}</p>}
              </Show>
            </li>
          )}
        </For>
        <Show when={total() > actions().length}>
          <li class="chat__run-summary-action">
            {t("runSummary.more", { count: total() - actions().length })}
          </li>
        </Show>
      </ol>
      <Show when={props.summary.has_details && props.onOpenRun}>
        <button
          class="chat__run-summary-details"
          type="button"
          onClick={(event) => props.onOpenRun?.(props.summary.run, event.currentTarget)}
        >
          {t("runDetails.viewDetails")}
        </button>
      </Show>
    </div>
  );
}

// The complete conversation stream: Message identity and grouping, inline
// Cards, waiting and ended approvals, takeover and credential requests, and Run
// activity. It owns no page state; the timeline controller owns the row and
// scroll bookkeeping shared with the header and composer.
export default function MessageTimeline(props: MessageTimelineProps) {
  const compactActions = createMediaQuery(`${NARROW_QUERY}, (hover: none), (pointer: coarse)`);
  const { identity, status, timeline } = props;
  const unavailable = () => props.chat?.bot_usable === false;
  const canControl = () =>
    computerCanControl(props.computer, props.bot, props.account.id, props.localComputerId);
  // The Chat's Home Computer is this machine. The unpaired Local Space record
  // has no shell id yet, so its `space` flag identifies it.
  const thisComputerId = () =>
    props.computer?.kind === "local" &&
    localSpacePage() &&
    ((props.localComputerId != null && props.computer.id === props.localComputerId) ||
      props.computer.space === true)
      ? props.computer.id
      : null;
  const thisComputerOffline = () => thisComputerId() !== null && props.computer?.online === false;
  // A private Group whose only human member is the reader shares a Chat's
  // trust: the Bot's owner may make a lasting answer there.
  const soloGroup = () => props.group != null && isSoloOwnerGroup(props.group, props.account.id);
  // The owner of the target Computer may answer its first-use card with
  // "allow all my Bots", even when the conversation is shared.
  const machineOwnerFirstUse = (card: Approval) =>
    card.reason === "first_use_local" &&
    (props.computers ?? []).some(
      (computer) => computer.id === card.computer && computer.owner === props.account.id,
    );
  const summaries = createMemo(
    () => new Map((props.threadSummaries ?? []).map((summary) => [summary.thread.id, summary])),
  );

  function endedApproval(approval: GroupApproval) {
    const bot = () => identity.botOf(approval.bot);
    if (isAudienceApproval(approval)) {
      return (
        <GroupApprovalCard
          approval={approval}
          botName={bot()?.name ?? t("group.member")}
          botPicture={bot()?.picture ?? undefined}
          waitingName={identity.userNameOf(approval.waiting_on)}
        />
      );
    }
    return (
      <ApprovalCard
        approval={approval}
        computer={props.computer}
        computers={props.computers}
        homeComputer={props.bot?.computer ?? null}
        botName={bot()?.name ?? status.botName()}
        botPicture={bot()?.picture ?? props.bot?.picture ?? undefined}
        group={!soloGroup() && !!props.group}
        pending={false}
        readOnly={unavailable()}
        onOpenApprovalsSettings={props.onOpenApprovalsSettings}
        onDecide={props.onDecide}
      />
    );
  }

  const [openCredentialId, setOpenCredentialId] = createSignal<string | null>(null);
  const [ephemeralSubmitted, setEphemeralSubmitted] = createSignal<Record<string, boolean>>({});
  let streamEl: HTMLDivElement | undefined;
  let credentialTrigger: HTMLButtonElement | undefined;

  createEffect(
    () => [openCredentialId(), props.credentials] as const,
    ([id, list]) => {
      if (id !== null && !list.some((item) => item.request === id)) {
        setOpenCredentialId(null);
      }
    },
  );

  function credentialCard(request: VaultRequest) {
    // A Group request may come from any member Bot, so the Card names
    // the Bot the request belongs to rather than the Chat's own.
    const bot = () => identity.botOf(request.bot);
    return (
      <CredentialCard
        request={request}
        botName={bot()?.name ?? identity.botNameOf(request.bot)}
        group={!!props.group}
        entries={props.vaultEntries}
        pending={props.answering === request.request}
        readOnly={unavailable() || props.retiring === true}
        submittedEphemeral={ephemeralSubmitted()[request.request] === true}
        onOpen={(trigger) => {
          credentialTrigger = trigger;
          setOpenCredentialId(request.request);
        }}
        onSave={props.onSaveCredential}
        onGrant={props.onGrantCredential}
        onDecline={props.onDeclineCredential}
      />
    );
  }

  type TimelineCard = GroupApproval | VaultRequest;

  function isCredentialRequest(item: TimelineCard): item is VaultRequest {
    return "request" in item;
  }

  function renderTimelineCard(item: TimelineCard) {
    return isCredentialRequest(item) ? credentialCard(item) : endedApproval(item);
  }

  // Answered Approval Cards and Credential Cards keep their chronological
  // place in the conversation. Each one is placed before the first Message
  // that arrived after it, so later Messages render below the Card instead of
  // the Card sinking to the foot of the stream. Cards are stored by their own
  // object reference (never wrapped) so `<For>` keeps mounted DOM nodes and
  // focus intact across refreshes.
  const cardPlacement = createMemo(() => {
    const rows = timeline.rows();
    const before = new Map<number, TimelineCard[]>();
    const trailingApprovals: TimelineCard[] = [];
    const trailingCredentials: TimelineCard[] = [];
    const ordered: { item: TimelineCard; seq: string }[] = [];

    const approvalSeqOf = (card: GroupApproval) =>
      isAudienceApproval(card) ? undefined : (props.approvalSeqs?.[card.approval] ?? card.seq);
    for (const card of status.ended()) {
      const seq = approvalSeqOf(card);
      if (seq === undefined || seq === "") {
        trailingApprovals.push(card);
        continue;
      }
      ordered.push({ item: card, seq });
    }
    for (const card of props.credentials) {
      const seq = props.credentialSeqs?.[card.request] ?? card.seq;
      if (seq === undefined || seq === "") {
        trailingCredentials.push(card);
        continue;
      }
      ordered.push({ item: card, seq });
    }
    ordered.sort((left, right) => compareSeq(left.seq, right.seq));
    const trailing: TimelineCard[] = [...trailingApprovals];
    for (const { item, seq } of ordered) {
      const at = rows.findIndex((row) => {
        const rowSeq = row.message.seq;
        return rowSeq !== undefined && rowSeq !== "" && compareSeq(rowSeq, seq) > 0;
      });
      if (at < 0) {
        trailing.push(item);
        continue;
      }
      const known = before.get(at);
      if (known) known.push(item);
      else before.set(at, [item]);
    }
    trailing.push(...trailingCredentials);
    return { before, trailing };
  });
  const cardsBefore = (index: number) => cardPlacement().before.get(index) ?? [];
  const cardsTrailing = () => cardPlacement().trailing;

  function currentApproval(approval: Accessor<GroupApproval>) {
    const bot = () => identity.botOf(approval().bot);
    return (
      <Show
        when={isAudienceApproval(approval()) ? (approval() as ApprovalAudienceView) : null}
        fallback={
          <ApprovalCard
            approval={approval() as Approval}
            computer={props.computer}
            computers={props.computers}
            homeComputer={props.bot?.computer ?? null}
            botName={bot()?.name ?? status.botName()}
            botPicture={bot()?.picture ?? props.bot?.picture ?? undefined}
            canLasting={
              soloGroup() ||
              (!props.group && (props.bot === null || props.bot.owner === props.account.id))
            }
            group={!soloGroup() && !!props.group}
            machineOwnerFirstUse={machineOwnerFirstUse(approval() as Approval)}
            allowAllOffered={
              (soloGroup() || !props.group) &&
              status
                .waiting()
                .every((card) => !("reason" in card) || card.reason !== "cross_computer_pivot")
            }
            pending={props.deciding === approval().approval}
            readOnly={unavailable()}
            onOpenApprovalsSettings={props.onOpenApprovalsSettings}
            stack={status.waiting()}
            position={timeline.position()}
            onDecide={props.onDecide}
            onNavigate={timeline.show}
            onAllowAll={
              props.group && !soloGroup()
                ? undefined
                : () =>
                    props.onAllowAll(
                      status
                        .waiting()
                        .filter((card): card is Approval => !isAudienceApproval(card)),
                    )
            }
          />
        }
      >
        {(card) => (
          <GroupApprovalCard
            approval={card()}
            botName={bot()?.name ?? t("group.member")}
            botPicture={bot()?.picture ?? undefined}
            waitingName={identity.userNameOf(card().waiting_on)}
            position={timeline.position()}
            total={status.waiting().length}
            onNavigate={timeline.show}
            canAnswer={card().can_answer && canPostGroup(props.group, props.account)}
            pending={props.deciding === card().approval}
            onDecide={(approval, allow) => props.onDecide(approval, allow, false)}
          />
        )}
      </Show>
    );
  }

  const activities = createMemo(() => {
    if (props.group) return props.activities ?? [];
    return props.activity ? [props.activity] : [];
  });

  const selection = () => {
    const selected = props.activityNavigation?.selected();
    return selected?.thread === props.thread ? selected : null;
  };
  const finished = createMemo(() => {
    const target = selection();
    if (!target?.message) return null;
    const message = props.messages.find((entry) => entry.id === target.message);
    const summary = message?.run_summary;
    return message?.author.kind === "bot" && summary?.run === target.run
      ? { message, summary }
      : null;
  });
  // A historical reader belongs to its Message; a live one yields to the
  // reply, failure or request as soon as the corresponding Run leaves the dock.
  createEffect(
    () => {
      const selected = selection();
      if (!selected || props.retiring || !props.conversationLoaded) return false;
      if (selected.message) return !finished();
      return status.failed() || !activities().some((entry) => entry.run === selected.run);
    },
    (ended) => {
      if (ended) props.activityNavigation?.close();
    },
  );

  function activityRow(activity: Accessor<RunActivity>, stopped = false) {
    const bot = () => (props.group ? identity.botOf(activity().bot ?? "") : props.bot);
    const homeId = () => bot()?.computer ?? null;
    return (
      <ActivityCard
        activity={activity()}
        navigation={props.activityNavigation}
        thread={props.thread}
        computers={props.computers}
        homeComputer={homeId()}
        homeComputerView={
          props.group
            ? (props.computers?.find((known) => known.id === homeId()) ?? null)
            : props.computer
        }
        thisComputerOffline={thisComputerOffline()}
        thisComputerId={thisComputerId()}
        botName={bot()?.name ?? status.botName()}
        botPicture={bot()?.picture ?? props.bot?.picture}
        files={props.files}
        failed={!stopped && status.failed()}
        stopped={stopped}
        showBot={!!props.group}
        onOpenSettingsModels={props.onOpenModelsSettings}
        onOpenRun={
          runDetailsEnabled() && canReadRun(props.messages, props.account.id, activity().run)
            ? props.onOpenRun
            : undefined
        }
      />
    );
  }

  // Activity snapshots change on every action. Keep the disclosure and its
  // focus with the Run, not with a snapshot or its position in a Group.
  const CurrentActivity = () => (
    <For each={activities()} keyed={(entry) => entry.run}>
      {(entry) => activityRow(entry)}
    </For>
  );

  const Stream = () => (
    <div
      class={`chat__stream${props.conversationLoaded ? "" : " chat__stream--loading"}`}
      ref={(element) => {
        streamEl = element;
        timeline.setStream(element);
      }}
      onScroll={timeline.onScroll}
    >
      <Show when={!props.conversationLoaded}>
        <div class="chat__loading" role="status">
          {t("chat.loading")}
        </div>
      </Show>
      <Show
        // A retired Card's hidden row is still a row: the stream stays while
        // the app answers the host's teardown request.
        when={
          timeline.rows().length > 0 ||
          activities().length > 0 ||
          props.stopped !== null ||
          status.approvalCards().length > 0 ||
          props.credentials.length > 0 ||
          status.takeover() !== null
        }
        fallback={
          <Show
            when={
              props.conversationLoaded &&
              !props.group &&
              !unavailable() &&
              props.bot &&
              props.modelReadiness !== undefined &&
              props.modelReadiness !== "ready"
                ? { bot: props.bot, readiness: props.modelReadiness }
                : null
            }
            fallback={
              <div
                class={`chat__empty${props.bot && !props.group && !unavailable() ? " chat__empty--bot" : ""}`}
              >
                <Show
                  when={props.group}
                  fallback={
                    <Show when={props.bot || unavailable()}>
                      <div class="chat__empty-avatar">
                        <BotAvatar
                          name={status.title()}
                          size="lg"
                          picture={props.bot?.picture ?? props.chat?.bot_picture}
                        />
                      </div>
                    </Show>
                  }
                >
                  {(group) => (
                    <div class="chat__empty-avatar">
                      <MemberPictures group={group()} bots={props.bots ?? []} users={props.users} />
                    </div>
                  )}
                </Show>
                {/* A Chat whose Bot left the Space keeps its pictures and the
                    notice under the stream; a "Say hello" prompt would invite a
                    Message the Chat cannot send. */}
                <Show when={!unavailable()}>
                  <h2>
                    {props.group
                      ? t("group.empty.conversation", { name: props.group.name })
                      : props.justConnected
                        ? t("chat.onboarding.ready")
                        : props.bot
                          ? status.title()
                          : t("chat.opening")}
                  </h2>
                </Show>
                <Show
                  when={
                    props.onSuggest &&
                    props.bot &&
                    !props.group &&
                    !unavailable() &&
                    props.draft === ""
                  }
                >
                  <div class="chat__suggestions">
                    <For each={props.bot?.primary === true ? managerSuggestions : suggestions}>
                      {(suggestion) => {
                        const text = () => t(suggestion);
                        return (
                          <button
                            class="chat__suggestion"
                            type="button"
                            onClick={() => props.onSuggest?.(text())}
                          >
                            {text()}
                            <Icon name="arrow-up-right" size="sm" />
                          </button>
                        );
                      }}
                    </For>
                  </div>
                </Show>
              </div>
            }
          >
            {(blocked) => (
              <ChatModelOnboarding
                bot={blocked().bot}
                readiness={blocked().readiness}
                account={props.account}
                privateOwnBot={props.privateOwnBot === true}
                allowPersonalProviders={props.allowPersonalProviders === true}
                canSwitchModel={props.canSwitchModel === true}
                hasMessages={false}
                vendors={props.vendors ?? []}
                providerBusy={props.providerBusy === true}
                providerError={props.error}
                readFailed={props.readFailed}
                onRetryWorkspace={props.onRetryWorkspace}
                onConnectVendor={props.onConnectVendor}
                onProvider={props.onConnectProvider}
                onPreviewCatalog={props.onPreviewCatalog}
                onPreviewProvider={props.onPreviewProvider}
                onTestProvider={props.onTestProvider}
                onOpenModelsSettings={props.onOpenModelsSettings}
                onSwitchModel={props.onSwitchModel}
              />
            )}
          </Show>
        }
      >
        <For each={timeline.rows()}>
          {(row, index) => {
            const message = row.message;
            const previous = () => timeline.rows()[index() - 1]?.message;
            const newDay = () => {
              const before = previous();
              return !before || startsDay(before, message, locale());
            };
            // A time group opens a span of Messages under one centred time.
            // The day's first Message opens the day and its first group; a
            // lull since the last Message opens another, so a long
            // conversation reads as a few spans, not one endless run.
            const newGroup = () => {
              const before = previous();
              return !before || startsTimeGroup(before, message, locale());
            };
            const isBot = () => message.author.kind === "bot";
            const createdBots = () =>
              isBot() && props.onCreatedBot ? message.run_summary?.created_bots : undefined;
            const isRoot = () => !message.thread_id || message.thread_id === message.id;
            // A Question Card carries the Message's own words, so the stream
            // draws the Card as that Message instead of repeating the text in a
            // bubble above it. A record that names no Question still draws its
            // placeholder, so it keeps the text bubble.
            const questionCard = () =>
              message.card?.kind === "question" && Boolean(message.card?.question);
            const hasBubble = () => !!message.text && !questionCard();
            const trace = () =>
              runDetailsEnabled() && message.run_summary?.has_details ? props.onOpenRun : undefined;
            const summary = () =>
              isBot() &&
              (trace() || (props.activityNavigation && message.run_summary?.actions?.length))
                ? message.run_summary
                : null;
            const rootTask = createMemo(() =>
              props.group && isRoot()
                ? props.tasks?.find((task) => task.root_message === message.id)
                : undefined,
            );
            const isOwnUser = () =>
              message.author.kind === "user" && message.author.id === props.account.id;
            const author = () => identity.authorName(message);
            const handoffSource = () =>
              message.handoff
                ? identity.botNameOf(
                    message.handoff.path[message.handoff.path.length - 2] ?? message.author.id,
                  )
                : "";
            const handoffTarget = () =>
              message.handoff
                ? identity.botNameOf(message.handoff.path[message.handoff.path.length - 1] ?? "")
                : "";
            const handoffPath = () =>
              message.handoff?.path.map(identity.botNameOf).join(" / ") ?? "";
            // A run of turns by one author keeps one acting mark on the turn
            // that starts it; the day's first turn starts a run too.
            const startsRun = () => {
              const before = previous();
              return !before || startsAuthorRun(before, message, locale());
            };
            // The row is kept attached, in its place, while its app answers
            // the teardown request; it is only hidden, never moved, because a
            // moved iframe resets the document the app is running in. A view
            // the page is retiring hides and closes every app row the same
            // way: the page keeps the frame alive until the app answers.
            const hidden = () => props.retiring === true || timeline.retiringRow(row);
            // Card rows need more space than consecutive text bubbles.
            const rowClass = () => {
              const parts = [
                "chat-row",
                isBot() || !isOwnUser() ? "chat-row--bot" : "chat-row--user",
              ];
              if (message.card || message.file || rootTask() || createdBots()?.length)
                parts.push("chat-row--card");
              if (props.group && startsRun()) parts.push("chat-row--author-change");
              if (props.group && summaries().has(message.id)) parts.push("chat-row--root");
              if (props.group && props.activeThread === message.id)
                parts.push("chat-row--thread-active");
              if (hidden()) parts.push("chat-row--closing");
              return parts.join(" ");
            };
            return (
              <>
                <For each={cardsBefore(index())}>{renderTimelineCard}</For>
                <div class={rowClass()} aria-hidden={hidden() ? "true" : undefined}>
                  <Show when={newDay()}>
                    <div class="chat__day">
                      <time datetime={message.at}>
                        <Show when={previous() || !isToday(new Date(message.at))}>
                          {dayLabel(message.at, locale())}
                          {" · "}
                        </Show>
                        {timeOfDay(message.at)}
                      </time>
                    </div>
                  </Show>
                  <Show when={!newDay() && newGroup()}>
                    <div class="chat__time">
                      <time datetime={message.at}>{timeOfDay(message.at)}</time>
                    </div>
                  </Show>
                  <article
                    class={`chat__turn ${isBot() || !isOwnUser() ? "chat__turn--bot" : "chat__turn--user"}`}
                    data-message={message.id}
                    tabindex={-1}
                  >
                    <span class="chat__author-sr">{author()}</span>
                    <Show when={props.group}>
                      <div class="chat__author-line">
                        <Show when={isBot()}>
                          <BotAvatar
                            name={author()}
                            picture={identity.botOf(message.author.id)?.picture}
                            size="sm"
                          />
                        </Show>
                        <span class="chat__author" aria-hidden="true">
                          {author()}
                        </span>
                        {/* The bar stays at the end of the author line: a Group's
                          Reply and Promote never open a line under the bubble.
                          The line wraps instead of letting the bar cover the
                          author name on a narrow turn. */}
                        <div class="chat__turn-actions">
                          <Show when={!props.hideReply}>
                            <button
                              class="chat__turn-action chat__reply"
                              type="button"
                              aria-label={t("group.reply.to", { name: author() })}
                              title={t("group.reply.to", { name: author() })}
                              onClick={() => props.onReply(message)}
                            >
                              <Icon name="message" size="sm" />
                            </button>
                          </Show>
                          <Show
                            when={
                              isRoot() &&
                              rootTask() === undefined &&
                              canPostGroup(props.group!, props.account)
                            }
                          >
                            <button
                              class="chat__turn-action"
                              type="button"
                              onClick={() => props.onPromoteTask?.(message)}
                            >
                              {t("task.promote")}
                            </button>
                          </Show>
                        </div>
                      </div>
                    </Show>
                    <Show when={props.group ? message.handoff : null}>
                      {(handoff) => (
                        <span class="chat__handoff" role="note">
                          <span class="chat__handoff-main">
                            <Icon name="arrow-right" size="sm" />
                            <span>
                              {t("group.handoff", {
                                source: handoffSource(),
                                target: handoffTarget(),
                                hop: handoff().hop,
                              })}
                            </span>
                          </span>
                          <span class="chat__handoff-path">
                            {t("group.handoff.chain", { path: handoffPath() })}
                          </span>
                        </span>
                      )}
                    </Show>
                    <div class="chat__body">
                      <Show when={isBot() ? message.automation : null}>
                        {(automation) => (
                          <p class="chat__automation" role="note">
                            <Icon name="repeat" size="sm" />
                            <span>{t("chat.automation", { name: automation().name })}</span>
                          </p>
                        )}
                      </Show>
                      <Show when={hasBubble() || summary()}>
                        <div class="chat__bubble-row">
                          <Show when={hasBubble()}>
                            <div
                              class={`chat__bubble ${isBot() || !isOwnUser() ? "chat__bubble--bot" : "chat__bubble--user"}`}
                            >
                              <Show
                                when={isBot()}
                                fallback={<p class="chat__text">{message.text}</p>}
                              >
                                <Markdown text={message.text} />
                              </Show>
                            </div>
                          </Show>
                          <Show when={isBot()}>
                            <MessageActions
                              compact={compactActions()}
                              text={hasBubble() ? message.text : undefined}
                              summary={summary()}
                              trace={trace()}
                              onSummary={(run, trigger) =>
                                props.activityNavigation?.open(
                                  { run, message: message.id, thread: props.thread },
                                  trigger,
                                )
                              }
                            />
                          </Show>
                        </div>
                      </Show>
                      <For each={createdBots()}>
                        {(result) => (
                          <Show when={identity.botOf(result.bot)}>
                            {(bot) => (
                              <CreatedBotCard
                                bot={bot()}
                                instructionsFailed={
                                  result.instructions_failed && !bot().instructions
                                }
                                onOpen={(destination) => props.onCreatedBot?.(bot(), destination)}
                              />
                            )}
                          </Show>
                        )}
                      </For>
                      <Show when={message.file}>
                        {(id) => <FileCard id={id()} file={props.files[id()] ?? null} />}
                      </Show>
                      {/* A Message shows its Card beside its text; neither is
                        nested in the other. A Question Card is the exception:
                        it renders the Message's own words, so no bubble
                        repeats them. */}
                      <Show when={message.card}>
                        {(card) => (
                          <Switch fallback={<CardPlaceholder kind={card().kind} />}>
                            <Match when={card().kind === "app"}>
                              <AppCard
                                card={card()}
                                file={cardFile(props.files, card().file)}
                                message={message.id}
                                conversation={
                                  props.group && props.onOpenThread
                                    ? appContextKey(props.group.id, message.thread_id ?? message.id)
                                    : props.conversationId
                                }
                                commands={props.commands}
                                onSend={(text) =>
                                  props.onSend(
                                    text,
                                    null,
                                    props.group && props.onOpenThread
                                      ? {
                                          replyTo: message.id,
                                          thread: message.thread_id ?? message.id,
                                        }
                                      : undefined,
                                  )
                                }
                                onOpenPlugins={props.onOpenPlugins}
                                closing={hidden()}
                                onClosed={() => timeline.removeRow(row)}
                              />
                            </Match>
                            <Match when={card().kind === "page"}>
                              <PageCard
                                card={card()}
                                commands={props.commands}
                                pageEvents={props.pageEvents}
                                onOpen={props.onOpenPage}
                              />
                            </Match>
                            <Match when={card().kind === "task"}>{null}</Match>
                            <Match
                              when={card().kind === "question" ? (card().question ?? null) : null}
                            >
                              {(id) => {
                                const question = () =>
                                  props.questions[id()] ?? {
                                    question: id(),
                                    answer: null,
                                    message: message.id,
                                    run: message.run ?? "",
                                    chat: message.chat,
                                    bot: message.author.kind === "bot" ? message.author.id : "",
                                    acting: message.acting ?? "",
                                    step: 0,
                                    index: 0,
                                    call: "",
                                    input: (card().input ?? {
                                      text: message.text,
                                    }) as QuestionView["input"],
                                    decision: null,
                                    expired: false,
                                    expires_at: null,
                                    closed: false,
                                    seq: message.seq,
                                  };
                                return (
                                  <QuestionCard
                                    question={question()}
                                    text={message.text}
                                    viewer={props.account.id}
                                    canAnswer={
                                      props.group
                                        ? canPostGroup(props.group, props.account) &&
                                          (props.answerableQuestions === undefined ||
                                            props.answerableQuestions[question().question] !==
                                              undefined)
                                        : question().acting === props.account.id
                                    }
                                    actingName={identity.userNameOf(question().acting)}
                                    pending={props.decidingQuestion === question().question}
                                    closed={question().closed === true}
                                    readOnly={unavailable()}
                                    onDecide={props.onDecideQuestion}
                                  />
                                );
                              }}
                            </Match>
                          </Switch>
                        )}
                      </Show>
                    </div>
                    <Show when={rootTask()}>
                      {(task) => (
                        <TaskCard
                          task={task()}
                          group={props.group!}
                          account={props.account}
                          users={props.users ?? []}
                          bots={props.bots ?? []}
                          tasks={props.tasks ?? []}
                          titles={props.titles}
                          commands={props.commands}
                          onEdit={(changed) => props.onEditTask?.(changed)}
                          onChanged={() => props.onTaskChanged?.()}
                          onOpen={
                            props.onOpenThread
                              ? (opened) => props.onOpenThread?.(opened.thread)
                              : undefined
                          }
                        />
                      )}
                    </Show>
                    <Show when={props.group ? summaries().get(message.id) : null}>
                      {(summary) => (
                        <Show
                          when={
                            summary().thread.reply_count > 0 ||
                            (props.threadDrafts?.[message.id] ?? "").trim() !== ""
                          }
                        >
                          <button
                            class="group-thread-root"
                            type="button"
                            aria-label={t("group.threads.openRow", {
                              preview: plainPreview(summary().thread.preview),
                            })}
                            onClick={() => props.onOpenThread?.(message.id)}
                          >
                            <Show when={summary().thread.latest}>
                              {(latest) => (
                                <span class="group-thread-root__latest">
                                  <span class="group-thread-root__author">
                                    {latest().author.kind === "bot"
                                      ? identity.botNameOf(latest().author.id)
                                      : identity.userNameOf(latest().author.id)}
                                  </span>
                                  <span>{plainPreview(latest().preview)}</span>
                                </span>
                              )}
                            </Show>
                            <span class="group-thread-root__count">
                              {summary().thread.reply_count > 0
                                ? t(
                                    summary().thread.reply_count === 1
                                      ? "group.threads.reply.one"
                                      : "group.threads.reply.other",
                                    { count: summary().thread.reply_count },
                                  )
                                : t("group.threads.draft")}
                            </span>
                          </button>
                        </Show>
                      )}
                    </Show>
                  </article>
                  {/* The boundary the Chat's compaction left. The stream
                    still shows every Message above it, and choosing the
                    mark opens the summary that stands in for that span. */}
                  <Show when={message.compacted}>
                    <CompactionMarker summary={message.compacted_summary ?? null} />
                  </Show>
                </div>
              </>
            );
          }}
        </For>

        {/* Cards with no recorded cursor or arriving after the latest Message
            finish the stream in order. */}
        <For each={cardsTrailing()}>{renderTimelineCard}</For>

        <Show when={status.takeover()}>
          {(card) => (
            <TakeoverCard
              botName={status.botName()}
              botPicture={props.bot?.picture ?? undefined}
              text={card().text}
              accepted={card().accepted}
              pending={props.takeoverPending}
              canControl={canControl()}
              readOnly={unavailable()}
              onDecide={(takeControl) => props.onTakeover(card().run, takeControl)}
            />
          )}
        </Show>

        {/* One waiting card at a time: the first that waits, with its place
            among the others and the way to them. */}
        <Show when={timeline.current()}>{currentApproval}</Show>

        <Show when={props.stopped}>{(stopped) => activityRow(stopped, true)}</Show>
        <Show when={status.failed()}>
          <CurrentActivity />
        </Show>

        <Show
          when={
            !props.group &&
            !unavailable() &&
            props.bot &&
            props.modelReadiness !== undefined &&
            props.modelReadiness !== "ready"
              ? { bot: props.bot, readiness: props.modelReadiness }
              : null
          }
        >
          {(blocked) => (
            <ChatModelOnboarding
              bot={blocked().bot}
              readiness={blocked().readiness}
              account={props.account}
              privateOwnBot={props.privateOwnBot === true}
              allowPersonalProviders={props.allowPersonalProviders === true}
              canSwitchModel={props.canSwitchModel === true}
              hasMessages={true}
              vendors={props.vendors ?? []}
              providerBusy={props.providerBusy === true}
              providerError={props.error}
              readFailed={props.readFailed}
              onRetryWorkspace={props.onRetryWorkspace}
              onConnectVendor={props.onConnectVendor}
              onProvider={props.onConnectProvider}
              onPreviewCatalog={props.onPreviewCatalog}
              onPreviewProvider={props.onPreviewProvider}
              onTestProvider={props.onTestProvider}
              onOpenModelsSettings={props.onOpenModelsSettings}
              onSwitchModel={props.onSwitchModel}
            />
          )}
        </Show>

        <Show when={!props.group && !unavailable() && props.justConnected}>
          <p class="chat-onboarding__ready-note" role="status">
            {t("chat.onboarding.readyContinue")}
          </p>
        </Show>
      </Show>

      {/* Rendered once outside the split chronological `<For>` lists so a new
          Message moving a waiting Card from trailing into before-Message never
          unmounts an open secure-form dialog mid-typing. */}
      <Show when={openCredentialId()} keyed>
        {(requestId) => {
          const currentRequest = () =>
            props.credentials.find((item) => item.request === requestId) ?? null;
          return (
            <Show when={currentRequest()}>
              {(request) => {
                const bot = () => identity.botOf(request().bot);
                return (
                  <CredentialDialog
                    request={request()}
                    botName={bot()?.name ?? identity.botNameOf(request().bot)}
                    entries={props.vaultEntries}
                    pending={props.answering === requestId}
                    readOnly={unavailable() || props.retiring === true}
                    restoreFocus={() => {
                      if (credentialTrigger?.isConnected) return credentialTrigger;
                      return (
                        streamEl?.querySelector<HTMLElement>(
                          `article[data-request="${requestId}"] button`,
                        ) ??
                        streamEl?.querySelector<HTMLElement>(
                          `article[data-request="${requestId}"]`,
                        ) ??
                        undefined
                      );
                    }}
                    onClose={() => setOpenCredentialId(null)}
                    onSave={(req, submission) => {
                      if (submission.ephemeral) {
                        setEphemeralSubmitted((current) => ({
                          ...current,
                          [req.request]: true,
                        }));
                      }
                      props.onSaveCredential(req, submission);
                    }}
                    onSubmitReset={(id) => {
                      setEphemeralSubmitted((current) => {
                        if (!current[id]) return current;
                        const next = { ...current };
                        delete next[id];
                        return next;
                      });
                    }}
                    onGrant={props.onGrantCredential}
                    onDecline={props.onDeclineCredential}
                  />
                );
              }}
            </Show>
          );
        }}
      </Show>
    </div>
  );

  // Only work in progress stays above the composer while the reader scrolls.
  // A failure or stop belongs with the Messages, not the next draft.
  return (
    <>
      <Stream />
      <Show when={props.conversationLoaded && !status.failed() && activities().length > 0}>
        <div class="chat__live">
          <CurrentActivity />
        </div>
      </Show>
      <Show when={finished()}>
        {(entry) => (
          <ActivityPage
            botName={identity.authorName(entry().message)}
            botPicture={identity.botOf(entry().message.author.id)?.picture ?? props.bot?.picture}
            onClose={() => props.activityNavigation?.close()}
          >
            <RunSummaryContent
              summary={entry().summary}
              onOpenRun={runDetailsEnabled() ? props.onOpenRun : undefined}
            />
          </ActivityPage>
        )}
      </Show>
    </>
  );
}

const suggestions = [
  "chat.suggestion.hello",
  "chat.suggestion.work",
  "chat.suggestion.plan",
] as const;
const managerSuggestions = [
  "chat.suggestion.hello",
  "chat.suggestion.plan",
  "chat.suggestion.delegate",
] as const;

// The boundary a Chat's compaction left. The mark starts closed and shows no
// summary; choosing it opens the summary the Model reads in place of the
// compacted span. A record that carries no summary keeps the plain mark: there
// is nothing to disclose, so the mark offers no control.
function CompactionMarker(props: { summary: string | null }) {
  const summary = () => props.summary ?? "";
  const [expanded, setExpanded] = createSignal(false);
  return (
    <div class="chat__compaction">
      <Show
        when={summary() !== ""}
        fallback={
          <p class="chat__compacted chat__compacted--static" role="note">
            <span>{t("chat.compacted")}</span>
          </p>
        }
      >
        <button
          class="chat__compacted"
          type="button"
          aria-expanded={expanded() ? "true" : "false"}
          onClick={() => setExpanded((open) => !open)}
        >
          <span>{t("chat.compacted")}</span>
          <Icon name="chevron-down" size="sm" class="chat__compacted-chev" />
        </button>
      </Show>
      <Show when={expanded() && summary() !== ""}>
        <p class="chat__compacted-summary">{summary()}</p>
      </Show>
    </div>
  );
}
