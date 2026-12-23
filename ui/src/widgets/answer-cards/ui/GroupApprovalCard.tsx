import { createEffect, createSignal, createUniqueId, For, Show, untrack } from "solid-js";
import { BotAvatar } from "@/entities/bot";
import type { ApprovalAudienceView, BotPicture, OutgoingDraftValues } from "@/shared/api";
import { type MessageKey, t } from "@/shared/i18n";
import {
  approvalFactLine,
  approvalIntent,
  clippedText,
  formatApprovalCwd,
  hasReadableApprovalFact,
  oneLine,
  outgoingDraftSourceLabel,
  rawApprovalDetail,
  readApprovalExpandDetails,
  rememberApprovalExpandDetails,
  shouldShowDetailsByDefault,
  type VisibleApprovalCaution,
  visibleApprovalCautions,
  visibleExternalHosts,
} from "@/shared/lib/chat";
import { escapeControls } from "@/shared/lib/format";
import { toolDisplayName } from "@/shared/lib/tools";
import Button from "@/shared/ui/Button";
import Icon from "@/shared/ui/Icon";
import OutgoingDraftCard from "./OutgoingDraftCard";
import "./ApprovalCard.css";

const VISIBLE_CAUTIONS: Record<VisibleApprovalCaution, MessageKey> = {
  deletes_files: "approval.caution.deletesFiles",
  not_undoable: "approval.caution.irreversible",
  changes_security: "approval.caution.changesSecurity",
  shares_data: "approval.caution.sharesData",
};

const DANGER_CAUTIONS: ReadonlySet<VisibleApprovalCaution> = new Set([
  "deletes_files",
  "not_undoable",
  "changes_security",
]);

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

// The Group audience projection: concise headline, 1-line fact + foldable raw
// detail, destructive-only caution pills, and compact single-row settled state.
export default function GroupApprovalCard(props: GroupApprovalCardProps) {
  const summaryId = createUniqueId();
  const intent = () => approvalIntent(props.approval);
  const defaultOpen = () => shouldShowDetailsByDefault(props.approval, intent());

  const [detailsOpen, setDetailsOpen] = createSignal(
    untrack(() => defaultOpen() || readApprovalExpandDetails()),
  );
  const [settledOpen, setSettledOpen] = createSignal(false);

  createEffect(
    () => ({ id: props.approval.approval, openByDefault: defaultOpen() }),
    (next, previous) => {
      if (previous !== undefined && previous.id !== next.id) {
        setDetailsOpen(next.openByDefault || readApprovalExpandDetails());
        setSettledOpen(false);
      }
    },
  );

  const toggleDetails = () => {
    const next = !detailsOpen();
    setDetailsOpen(next);
    if (!defaultOpen()) {
      rememberApprovalExpandDetails(next);
    }
  };

  const external = () => props.approval.server !== undefined && props.approval.server !== null;
  const reviewUnavailable = () =>
    (props.approval as { review_unavailable?: unknown }).review_unavailable === true;
  const tool = () => toolDisplayName(props.approval.tool, external());
  // Group approval cards always keep the system-authored headline and show any
  // model-authored intent underneath as a quiet attributed quote.
  const headline = () => t("group.approval.headline", { name: props.botName, tool: tool() });

  const factLine = () => approvalFactLine(props.approval);
  const displayFact = () => factLine() ?? tool();
  const cwd = () => props.approval.cwd || null;
  const shortCwd = () => formatApprovalCwd(cwd());
  const detailText = () => rawApprovalDetail(props.approval, tool());
  const hasDetails = () => detailText() !== "" || cwd() !== null;

  const visibleCautions = () => visibleApprovalCautions(props.approval);
  const externalHosts = () => visibleExternalHosts(props.approval);

  const outcome = () => {
    if (props.approval.decided === true) return t("approval.outcome.allowed");
    if (props.approval.decided === false) return t("approval.outcome.denied");
    return props.approval.expired ? t("approval.outcome.expired") : null;
  };
  const outcomeMark = () => {
    if (props.approval.decided === false) return "x";
    if (props.approval.decided === true) return "check";
    return "clock";
  };
  const settledTitle = () =>
    intent() ??
    (hasReadableApprovalFact(props.approval) ? factLine() : null) ??
    (detailText() ? clippedText(oneLine(detailText()), 48) : null) ??
    headline();
  const hasSettledDetails = () =>
    hasDetails() ||
    Boolean(props.approval.review_reason) ||
    Boolean(props.approval.subagent_title) ||
    visibleCautions().length > 0;

  const total = () => props.total ?? 0;
  const place = () => (props.position ?? 0) + 1;

  return (
    <Show
      when={props.approval.outgoing_draft}
      fallback={
        <Show
          when={outcome() === null}
          fallback={
            <article
              class="approval approval--group approval--settled"
              aria-live="polite"
              data-approval={props.approval.approval}
              tabindex={-1}
            >
              <div class="approval__settled-row">
                <div class="approval__settled-summary">
                  <span
                    class={`approval__outcome ${props.approval.decided === false ? "approval__outcome--denied" : ""} ${props.approval.expired ? "approval__outcome--expired" : ""}`}
                    role="status"
                  >
                    <Icon name={outcomeMark()} size="sm" />
                    {outcome()}
                  </span>
                  <span class="approval__settled-sep" aria-hidden="true">
                    ·
                  </span>
                  <span class="approval__settled-title">{settledTitle()}</span>
                </div>
                <Show when={hasSettledDetails()}>
                  <Button
                    variant="link"
                    size="sm"
                    class="approval__toggle"
                    ariaExpanded={settledOpen()}
                    ariaControls={summaryId}
                    iconEnd={settledOpen() ? "chevron-up" : "chevron-down"}
                    onClick={() => setSettledOpen(!settledOpen())}
                  >
                    {settledOpen() ? t("approval.showLess") : t("approval.details")}
                  </Button>
                </Show>
              </div>
              <Show when={settledOpen() && hasSettledDetails()}>
                <div id={summaryId} class="approval__settled-details">
                  <Show when={props.approval.subagent_title}>
                    {(title) => (
                      <p class="approval__source">
                        {t("approval.subagent", { title: escapeControls(title()) })}
                      </p>
                    )}
                  </Show>
                  <Show when={detailText()}>
                    {(text) => <pre class="approval__summary">{text()}</pre>}
                  </Show>
                  <Show when={cwd()}>
                    {(path) => (
                      <p class="approval__cwd">
                        {t("approval.cwd", { path: escapeControls(path()) })}
                      </p>
                    )}
                  </Show>
                  <Show when={visibleCautions().length > 0}>
                    <ul class="approval__cautions">
                      <For each={visibleCautions()}>
                        {(caution) => (
                          <li
                            class={`approval__caution${DANGER_CAUTIONS.has(caution) ? " approval__caution--danger" : ""}`}
                          >
                            {t(VISIBLE_CAUTIONS[caution])}
                          </li>
                        )}
                      </For>
                    </ul>
                  </Show>
                  <Show when={props.approval.review_reason}>
                    {(reviewed) => <p class="approval__reason">{escapeControls(reviewed())}</p>}
                  </Show>
                </div>
              </Show>
            </article>
          }
        >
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
                state="waiting"
                showDot={false}
                size="sm"
              />
              <div class="approval__head-text">
                <h2>{headline()}</h2>
                <Show when={intent()}>
                  {(said) => (
                    <p class="approval__quote">
                      <Icon name="quote" size="sm" />
                      <span>{said()}</span>
                    </p>
                  )}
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

            <div class="approval__action">
              <div class="approval__fact-row">
                <span class={`approval__fact${external() ? " mono" : ""}`}>
                  {displayFact()}
                  <Show when={shortCwd()}>
                    {(dir) => <span class="approval__fact-cwd"> · {dir()}</span>}
                  </Show>
                </span>
                <Show when={hasDetails()}>
                  <Button
                    variant="link"
                    size="sm"
                    class="approval__toggle"
                    ariaExpanded={detailsOpen()}
                    ariaControls={summaryId}
                    iconEnd={detailsOpen() ? "chevron-up" : "chevron-down"}
                    onClick={toggleDetails}
                  >
                    {detailsOpen() ? t("approval.showLess") : t("approval.details")}
                  </Button>
                </Show>
              </div>
              <Show when={hasDetails()}>
                <div
                  id={summaryId}
                  class={`approval__details${detailsOpen() ? "" : " approval__details--collapsed"}`}
                >
                  <Show when={detailText()}>
                    {(text) => <pre class="approval__summary">{text()}</pre>}
                  </Show>
                  <Show when={cwd()}>
                    {(path) => (
                      <p class="approval__cwd">
                        {t("approval.cwd", { path: escapeControls(path()) })}
                      </p>
                    )}
                  </Show>
                </div>
              </Show>
            </div>

            <Show when={visibleCautions().length > 0 || externalHosts().length > 0}>
              <ul class="approval__cautions">
                <For each={visibleCautions()}>
                  {(caution) => (
                    <li
                      class={`approval__caution${DANGER_CAUTIONS.has(caution) ? " approval__caution--danger" : ""}`}
                    >
                      {t(VISIBLE_CAUTIONS[caution])}
                    </li>
                  )}
                </For>
                <For each={externalHosts()}>
                  {(host) => (
                    <li class="approval__caution approval__caution--host">
                      {t("approval.externalHost", { host })}
                    </li>
                  )}
                </For>
              </ul>
            </Show>

            <Show when={props.approval.review_reason}>
              {(reviewed) => <p class="approval__reason">{escapeControls(reviewed())}</p>}
            </Show>
            <Show when={reviewUnavailable()}>
              <p class="approval__reason approval__unavailable" role="status">
                {t("chat.approval.reviewUnavailable")}
              </p>
            </Show>
            <p class="approval__reason" role="status">
              {t("group.approval.waiting", { name: props.waitingName })}
            </p>
            <Show when={props.canAnswer}>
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
            <Show when={total() > 1}>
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
        </Show>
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
