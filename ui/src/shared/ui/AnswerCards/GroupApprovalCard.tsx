import { createEffect, createSignal, createUniqueId, For, Show } from "solid-js";
import type { ApprovalAudienceView, BotPicture, Caution, OutgoingDraftValues } from "@/shared/api";
import { type MessageKey, t } from "@/shared/i18n";
import {
  approvalIntent,
  isHighRiskApproval,
  knownCautions,
  outgoingDraftSourceLabel,
  readApprovalExpandDetails,
  rememberApprovalExpandDetails,
} from "@/shared/lib/chat";
import { escapeControls } from "@/shared/lib/format";
import { actionSummary, toolDisplayName } from "@/shared/lib/tools";
import BotAvatar from "@/shared/ui/BotAvatar";
import Button from "@/shared/ui/Button";
import Icon from "@/shared/ui/Icon";
import OutgoingDraftCard from "./OutgoingDraftCard";
import "./ApprovalCard.css";

const CAUTIONS: Record<Caution, MessageKey> = {
  not_undoable: "approval.caution.notUndoable",
  changes_security: "approval.caution.changesSecurity",
  shares_data: "approval.caution.sharesData",
};

interface GroupApprovalCardProps {
  approval: ApprovalAudienceView & { expired?: boolean };
  botName: string;
  botPicture?: BotPicture | null;
  waitingName: string;
  position?: number;
  total?: number;
  onNavigate?: (position: number) => void;
  canAnswer?: boolean;
  pending?: boolean;
  draftEditable?: boolean;
  onDecide?: (
    approval: ApprovalAudienceView,
    allow: boolean,
    outgoingDraft?: OutgoingDraftValues,
  ) => void;
}

// The Group audience projection: the Bot, tool, cautions, and waiting User. It
// intentionally has no action details, answer controls, or lasting scope.
export default function GroupApprovalCard(props: GroupApprovalCardProps) {
  const summaryId = createUniqueId();
  // A low-risk Group card folds its real command until the reader asks for
  // it; the same browser preference is shared with Chat cards.
  const [detailsOpen, setDetailsOpen] = createSignal(readApprovalExpandDetails());
  createEffect(
    () => props.approval.approval,
    (id, previous) => {
      if (previous !== undefined && previous !== id) {
        setDetailsOpen(readApprovalExpandDetails());
      }
    },
  );
  const external = () => props.approval.server !== undefined && props.approval.server !== null;
  const reviewUnavailable = () =>
    (props.approval as { review_unavailable?: unknown }).review_unavailable === true;
  const tool = () => toolDisplayName(props.approval.tool, external());
  const summary = () =>
    actionSummary(props.approval.tool, props.approval.summary ?? "", external(), {
      cwd: props.approval.cwd || null,
      stripCwd: true,
    });
  // A Group member reads the same Bot note and high-risk rule as the Acting
  // User's Card; an audience projection without a trustworthy intent is high
  // risk and keeps the real command visible.
  const intent = () => approvalIntent(props.approval);
  const highRisk = () => isHighRiskApproval(props.approval, intent());
  const commandOpen = () => highRisk() || detailsOpen();
  const toggleCommand = () => {
    if (highRisk()) return;
    const next = !detailsOpen();
    setDetailsOpen(next);
    rememberApprovalExpandDetails(next);
  };
  const cautions = () => knownCautions(props.approval.cautions);
  const outcome = () => {
    if (props.approval.decided === true) return t("approval.outcome.allowed");
    if (props.approval.decided === false) return t("approval.outcome.denied");
    return props.approval.expired ? t("approval.outcome.expired") : null;
  };
  const total = () => props.total ?? 0;
  const place = () => (props.position ?? 0) + 1;

  return (
    <Show
      when={props.approval.outgoing_draft}
      fallback={
        <article
          class="approval approval--group"
          aria-live="polite"
          data-approval={props.approval.approval}
          tabindex={-1}
        >
          <header class="approval__head">
            <BotAvatar
              name={props.botName}
              picture={props.botPicture}
              state={outcome() === null ? "waiting" : "idle"}
              showDot={false}
              size="sm"
            />
            <div class="approval__head-text">
              <h2>{t("group.approval.headline", { name: props.botName, tool: tool() })}</h2>
              <Show when={props.approval.subagent_title}>
                {(title) => (
                  <p class="approval__source">
                    {t("approval.subagent", { title: escapeControls(title()) })}
                  </p>
                )}
              </Show>
            </div>
          </header>
          {/* The Bot's own phrase for the action, marked as the Bot's words
          so it stays distinct from the system facts around it. */}
          <Show when={intent()}>
            {(note) => (
              <p class="approval__intent">
                <span class="approval__intent-label">{t("approval.botNote")}</span>
                <span class="approval__intent-text">{note()}</span>
              </p>
            )}
          </Show>
          <div class="approval__action">
            <p class="approval__tool">{tool()}</p>
            <Show when={props.approval.summary}>
              {(_summary) => (
                <>
                  <pre
                    id={summaryId}
                    class={`approval__summary${commandOpen() ? "" : " approval__summary--collapsed"}`}
                  >
                    {summary()}
                  </pre>
                  <Show when={!highRisk()}>
                    <Button
                      variant="link"
                      class="approval__toggle"
                      ariaExpanded={commandOpen()}
                      ariaControls={summaryId}
                      iconEnd={commandOpen() ? "chevron-up" : "chevron-down"}
                      onClick={toggleCommand}
                    >
                      {commandOpen() ? t("approval.showLess") : t("approval.showCommand")}
                    </Button>
                  </Show>
                </>
              )}
            </Show>
            <Show when={props.approval.cwd}>
              {(path) => <p class="approval__cwd">{t("approval.cwd", { path: path() })}</p>}
            </Show>
          </div>
          <Show when={cautions().length > 0}>
            <ul class="approval__cautions">
              <For each={cautions()}>
                {(caution) => <li class="approval__caution">{t(CAUTIONS[caution])}</li>}
              </For>
            </ul>
          </Show>
          <Show when={props.approval.review_reason}>
            {(reviewed) => (
              <p class="approval__reason">
                {t("chat.approval.reason.review", { reason: escapeControls(reviewed()) })}
              </p>
            )}
          </Show>
          <Show when={reviewUnavailable()}>
            <p class="approval__reason approval__unavailable" role="status">
              {t("chat.approval.reviewUnavailable")}
            </p>
          </Show>
          <Show
            when={outcome()}
            fallback={
              <p class="approval__reason" role="status">
                {t("group.approval.waiting", { name: props.waitingName })}
              </p>
            }
          >
            {(said) => (
              <p class="approval__outcome" role="status">
                <Icon
                  name={
                    props.approval.decided === false
                      ? "x"
                      : props.approval.decided === true
                        ? "check"
                        : "clock"
                  }
                  size="sm"
                />
                {said()}
              </p>
            )}
          </Show>
          <Show when={props.canAnswer && outcome() === null}>
            <div class="approval__actions">
              <Button
                variant="primary"
                disabled={props.pending}
                onClick={() => props.onDecide?.(props.approval, true)}
              >
                {t("chat.approval.allowOnce")}
              </Button>
              <Button
                variant="danger"
                disabled={props.pending}
                onClick={() => props.onDecide?.(props.approval, false)}
              >
                {t("chat.approval.deny")}
              </Button>
            </div>
          </Show>
          <Show when={total() > 1 && outcome() === null}>
            <div class="approval__stack">
              <span class="approval__stack-place" role="status">
                {t("approval.stack.position", { position: place(), total: total() })}
              </span>
              <Button disabled={place() <= 1} onClick={() => props.onNavigate?.(place() - 2)}>
                {t("approval.stack.previous")}
              </Button>
              <Button disabled={place() >= total()} onClick={() => props.onNavigate?.(place())}>
                {t("approval.stack.next")}
              </Button>
            </div>
          </Show>
        </article>
      }
    >
      {(draft) => (
        <article
          class="approval approval--group approval--draft"
          aria-live="polite"
          data-approval={props.approval.approval}
          tabindex={-1}
        >
          <header class="approval__head">
            <BotAvatar
              name={props.botName}
              picture={props.botPicture}
              state={outcome() === null ? "waiting" : "idle"}
              showDot={false}
              size="sm"
            />
            <div class="approval__head-text">
              <h2>
                {t("outgoingDraft.headline", {
                  source: escapeControls(outgoingDraftSourceLabel(draft().source)),
                })}
              </h2>
              <Show when={tool()}>
                <p class="approval__source">
                  {t("group.approval.headline", { name: props.botName, tool: tool() })}
                </p>
              </Show>
              <Show when={props.approval.subagent_title}>
                {(title) => (
                  <p class="approval__source">
                    {t("approval.subagent", { title: escapeControls(title()) })}
                  </p>
                )}
              </Show>
            </div>
          </header>
          <OutgoingDraftCard
            embedded
            draft={draft()}
            cardKey={props.approval.approval}
            decided={props.approval.decided}
            decidedValues={props.approval.decided_outgoing_draft}
            expired={props.approval.expired}
            pending={props.pending}
            editable={props.draftEditable !== false}
            showOldServerHint={props.draftEditable === false && props.canAnswer === true}
            canAnswer={props.canAnswer === true}
            waitingName={props.waitingName}
            onSend={(values) =>
              props.onDecide?.(
                props.approval,
                true,
                props.draftEditable === false ? undefined : values,
              )
            }
            onDecline={() => props.onDecide?.(props.approval, false)}
          />
          <Show when={total() > 1 && outcome() === null}>
            <div class="approval__stack">
              <span class="approval__stack-place" role="status">
                {t("approval.stack.position", { position: place(), total: total() })}
              </span>
              <Button disabled={place() <= 1} onClick={() => props.onNavigate?.(place() - 2)}>
                {t("approval.stack.previous")}
              </Button>
              <Button disabled={place() >= total()} onClick={() => props.onNavigate?.(place())}>
                {t("approval.stack.next")}
              </Button>
            </div>
          </Show>
        </article>
      )}
    </Show>
  );
}
