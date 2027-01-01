import { Show } from "solid-js";
import { canReadRun } from "@/pages/chat/model/runAccess";
import type { BackgroundWorkTone, WorkStopError } from "@/pages/chat/model/workStop";
import { t } from "@/shared/i18n";
import Button from "@/shared/ui/Button";
import Icon, { type IconName } from "@/shared/ui/Icon";
import Spinner from "@/shared/ui/Spinner";
import { useChatView } from "./context";
import type { ChatViewProps } from "./props";
import type { ChatStatusView } from "./status";

// The single Chat's jobline: the one row above the composer that says what
// the work is and, when the Run can be stopped, offers Stop. A Group keeps
// its own header Stop and live strip.
export function waitingOnUser(status: ChatStatusView): boolean {
  return (
    status.waitingForAnswer() ||
    status.questionWaiting() ||
    status.credentialWaiting() ||
    status.controlRequest() !== null
  );
}

function waitJobIcon(status: ChatStatusView): IconName {
  if (status.waitingReason() === "control_request" || status.waitingReason() === "control") {
    return "monitor";
  }
  if (status.questionWaiting()) return "message";
  if (status.chatApprovalsWaiting().length > 0 || status.approvalWaiting()) return "shield";
  if (status.credentialWaiting()) return "key";
  return "clock";
}

function readableRun(chat: ChatViewProps, run: string | null | undefined): run is string {
  return (
    typeof run === "string" &&
    run !== "" &&
    canReadRun(chat.session.messages(), chat.workspace.account().id, run)
  );
}

function waitJobRun(chat: ChatViewProps, status: ChatStatusView): string | null {
  const candidates: (string | null | undefined)[] = [chat.session.waitingRun()];
  const controlRequest = status.controlRequest();
  if (controlRequest) candidates.push(controlRequest.run);
  for (const approval of status.chatApprovalsWaiting()) {
    if ("run" in approval) candidates.push(approval.run);
  }
  for (const question of Object.values(chat.session.questions())) {
    if (
      question.acting === chat.workspace.account().id &&
      !question.decision &&
      !question.expired &&
      !question.closed
    ) {
      candidates.push(question.run);
    }
  }
  for (const request of chat.session.credentials()) {
    if (!request.saved && !request.declined && request.expired !== true) {
      candidates.push(request.run);
    }
  }
  return candidates.find((run) => readableRun(chat, run)) ?? null;
}

function StopButton(props: {
  visible: boolean;
  stopping: boolean;
  onStop?: () => void;
  thread?: boolean;
  pipe?: boolean;
}) {
  const text = () => (props.stopping ? t("chat.stopping") : t("chat.stop"));
  const label = () =>
    props.stopping
      ? t("chat.stopping")
      : t(props.thread ? "chat.work.stopThreadAria" : "chat.work.stopChatAria");
  return (
    <Show when={props.visible}>
      <Show when={props.pipe !== false}>
        <span class="chat__job-pipe" aria-hidden="true" />
      </Show>
      <button
        type="button"
        class="chat__stop chat__job-stop chat__job-stop--labeled"
        aria-label={label()}
        aria-busy={props.stopping ? "true" : undefined}
        disabled={props.stopping}
        onClick={() => {
          if (!props.stopping) props.onStop?.();
        }}
      >
        <Icon name="stop" size="sm" />
        <span>{text()}</span>
      </button>
    </Show>
  );
}

// Stop belongs to the one real Run the page can stop: its identity comes from
// the existing canStop/stopTarget, and it never answers an Approval or clears
// a queued Message. The ordinary running single Chat moves this one control
// into the composer; every other state keeps it on the jobline.
export function JobStop(props: {
  status: ChatStatusView;
  composerStop?: boolean;
  thread?: boolean;
  pipe?: boolean;
}) {
  const chat = useChatView();
  return (
    <StopButton
      visible={chat.session.canStop() && !props.composerStop}
      stopping={chat.session.stopping()}
      onStop={() => chat.session.onStop?.()}
      thread={props.thread}
      pipe={props.pipe}
    />
  );
}

function WorkStopButton(props: { thread?: boolean; pipe?: boolean; composerStop?: boolean }) {
  const chat = useChatView();
  return (
    <StopButton
      visible={!props.composerStop && (chat.session.canStopWork() || chat.session.canStop())}
      stopping={chat.session.workStopping() || chat.session.stopping()}
      onStop={() => chat.session.onStopWork()}
      thread={props.thread}
      pipe={props.pipe}
    />
  );
}

export function StopOnlyJobline(props: { thread?: boolean; composerStop?: boolean }) {
  return (
    <div class="chat__jobline chat__jobline--stop-only" data-jobline="stop">
      <WorkStopButton thread={props.thread} pipe={false} composerStop={props.composerStop} />
    </div>
  );
}

export function WorkStopAlert(props: { error: WorkStopError; onRetry: () => void }) {
  return (
    <div class="chat__job-alert" role="alert">
      <span>{t(props.error === "partial" ? "chat.work.stopPartial" : "chat.work.stopFailed")}</span>
      <Button variant="quiet" size="sm" onClick={props.onRetry}>
        {t("common.retry")}
      </Button>
    </div>
  );
}

export function ApprovalWaitJobline(props: {
  thread?: boolean;
  composerStop?: boolean;
  onJump?: () => void;
}) {
  return (
    <div class="chat__jobline chat__jobline--wait" data-jobline="wait">
      <button
        type="button"
        class="activity__head chat__job-head chat__job-approval"
        aria-label={`${t("group.waiting.approval")} · ${t("runDetails.approvalGo")}`}
        onClick={() => props.onJump?.()}
      >
        <Icon name="shield" size="sm" />
        <span class="activity__title">{t("group.waiting.approval")}</span>
        <Icon name="chevron-right" size="sm" class="activity__chev chat__job-chev" />
      </button>
      <WorkStopButton thread={props.thread} composerStop={props.composerStop} />
    </div>
  );
}

export function WaitJobline(props: {
  status: ChatStatusView;
  voiceActive?: boolean;
  composerStop?: boolean;
  thread?: boolean;
}) {
  const chat = useChatView();
  const voiceJobline = () => props.voiceActive === true;
  const run = () => waitJobRun(chat, props.status);
  return (
    <div
      class={`chat__jobline chat__jobline--wait${voiceJobline() ? " chat__jobline--voice" : ""}`}
      data-jobline="wait"
      data-voice={voiceJobline() ? "true" : undefined}
    >
      <Show when={run()}>
        {(run) => (
          <Button
            variant="ghost"
            class="activity__head chat__job-head"
            onClick={(event) => chat.actions.onOpenRun?.(run(), event.currentTarget)}
          >
            <Icon name={waitJobIcon(props.status)} size="sm" />
            <span class="activity__title">
              {voiceJobline() ? t("runDetails.viewProcess") : props.status.attention().long}
            </span>
            <Icon name="chevron-right" size="sm" class="activity__chev chat__job-chev" />
          </Button>
        )}
      </Show>
      <Show when={run() === null && !voiceJobline()}>
        <div class="activity__head chat__job-head">
          <Icon name={waitJobIcon(props.status)} size="sm" />
          <span class="activity__title">{props.status.attention().long}</span>
        </div>
      </Show>
      <JobStop status={props.status} composerStop={props.composerStop} thread={props.thread} />
    </div>
  );
}

export function WorkJobline(props: {
  status: ChatStatusView;
  voiceActive?: boolean;
  composerStop?: boolean;
  thread?: boolean;
  paused?: boolean;
}) {
  const voiceJobline = () => props.voiceActive === true;
  return (
    <div
      class={`chat__jobline chat__jobline--work${voiceJobline() ? " chat__jobline--voice" : ""}`}
      data-jobline="work"
      data-voice={voiceJobline() ? "true" : undefined}
    >
      {/* No activity snapshot has arrived yet: the work has no run card to
          open, and the newest request may be a queued successor while Stop
          ends its predecessor, so this row names the work without linking. */}
      <Show when={!voiceJobline()}>
        <div class="activity__head chat__job-head">
          <Spinner size="sm" class="activity__job-spin" paused={props.paused} />
          <span class="activity__title">{t("chat.working")}</span>
        </div>
      </Show>
      <JobStop status={props.status} composerStop={props.composerStop} thread={props.thread} />
    </div>
  );
}

export function BackgroundWorkJobline(props: {
  tone: BackgroundWorkTone;
  thread?: boolean;
  composerStop?: boolean;
}) {
  const icon = (): IconName => (props.tone === "running" ? "play" : "clock");
  const label = () => {
    if (props.tone === "running") return t("chat.work.ongoing");
    if (props.tone === "waiting") return t("chat.background.status.waiting");
    return t("chat.background.status.queued");
  };
  return (
    <div class="chat__jobline chat__jobline--work" data-jobline="work" data-work-tone={props.tone}>
      <div class="activity__head chat__job-head">
        <Icon name={icon()} size="sm" class="chat__job-work-icon" />
        <span class="activity__title">{label()}</span>
      </div>
      <WorkStopButton thread={props.thread} composerStop={props.composerStop} />
    </div>
  );
}
