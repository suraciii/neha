import { createSignal, createUniqueId, For, Show } from "solid-js";
import type { DigestCardView } from "@/pages/chat/model/surface";
import type { BoardTaskOutcome } from "@/shared/api";
import { t } from "@/shared/i18n";
import { computerUpdateBlocksConnection } from "@/shared/lib/computers";
import Icon, { type IconName } from "@/shared/ui/Icon";
import IconButton from "@/shared/ui/IconButton";
import "./DigestCard.css";

interface DigestCardProps {
  digest: DigestCardView;
  onToggle: () => void;
  onDismiss: () => void;
  onOpenWaiting: () => void;
  onOpenOutcome: (outcome: BoardTaskOutcome) => void;
}

const OUTCOME_PREVIEW_LIMIT = 3;
const WAITING_PREVIEW_LIMIT = 2;

// One completed Task is one row in the digest: its title (or its Board's name
// when the Task has no title), never a cross-task file or page list.
function outcomeTitle(outcome: BoardTaskOutcome): string {
  return outcome.title?.trim() || outcome.board_name;
}

// What a waiting request asks, using only the safe summary each entry already
// carries for its own type. The same wording feeds the triage deck.
function waitingPreview(entry: DigestCardView["attention"]["waiting"][number]): string {
  if (entry.kind === "question") return entry.question.input.text.trim() || entry.detail;
  return entry.detail.trim();
}

// The Primary Bot's one digest card. It is not a Chat Message: it ends the
// stream in place, refreshes for the same window, and leaves no trace when
// folded away or handled. Its groups come from the same projection the roster
// entry and waiting sheet read.
export default function DigestCard(props: DigestCardProps) {
  const bodyId = createUniqueId();
  const [showDone, setShowDone] = createSignal(false);
  const [showAll, setShowAll] = createSignal(false);
  const attention = () => props.digest.attention;
  const counts = () => attention().counts;
  const waitingCount = () => props.digest.waitingRequests ?? counts().waiting;
  const blockingUpdates = () =>
    (props.digest.computerUpdates ?? []).filter((notice) =>
      computerUpdateBlocksConnection(notice.status),
    );
  const updateLabel = () => {
    const blocking = blockingUpdates();
    const computerRequired = blocking.filter(
      (notice) => notice.status === "update_required",
    ).length;
    const hasSpaceOutdated = blocking.some((notice) => notice.status === "space_outdated");
    if (computerRequired > 0 && hasSpaceOutdated) {
      return t("attention.roster.spaceAndComputerUpdates");
    }
    if (hasSpaceOutdated) {
      return t("attention.roster.spaceUpdate");
    }
    return computerRequired === 1
      ? t("attention.roster.computerUpdates.one")
      : t("attention.roster.computerUpdates.other", { count: computerRequired });
  };
  const done = () => attention().done;
  const hasOutcomes = () => counts().done + counts().retryable + counts().progress > 0;
  const quiet = () =>
    waitingCount() === 0 &&
    counts().retryable === 0 &&
    counts().progress === 0 &&
    blockingUpdates().length === 0;
  const hasGroups = () => {
    const current = counts();
    return (
      waitingCount() + current.retryable + current.progress + current.done > 0 ||
      blockingUpdates().length > 0
    );
  };
  // A quiet card has only completed Tasks: its header carries the count beside
  // the context. With anything more urgent, the count stays in the folded
  // header or on its own group row.
  const headerShowsGroup = () => props.digest.collapsed || quiet();

  // What a folded header names: the most important real group and its own
  // count, in the same order as the expanded card. Never a mixed backlog total
  // that could pass for waiting requests.
  const foldedGroup = (): { label: string; icon: IconName | null; tone: string } | null => {
    const current = counts();
    const waiting = waitingCount();
    if (waiting > 0) {
      return {
        label: t("attention.roster.waiting", { count: waiting }),
        icon: "inbox",
        tone: "digest-card__icon--warning",
      };
    }
    if (current.retryable > 0) {
      return {
        label: t("attention.roster.retryable", { count: current.retryable }),
        icon: "alert",
        tone: "digest-card__icon--danger",
      };
    }
    if (current.progress > 0) {
      return {
        label: t("digest.failedCount", { count: current.progress }),
        icon: "alert",
        tone: "digest-card__icon--danger",
      };
    }
    if (blockingUpdates().length > 0) {
      return {
        label: updateLabel(),
        icon: "monitor",
        tone: "digest-card__icon--danger",
      };
    }
    if (current.done > 0) {
      return {
        label: t("attention.count.done", { count: current.done }),
        icon: null,
        tone: "",
      };
    }
    return null;
  };

  const waitingPreviews = () =>
    attention()
      .waiting.slice(0, WAITING_PREVIEW_LIMIT)
      .map((entry) => waitingPreview(entry))
      .filter((text) => text.trim() !== "");

  const firstLabel = (kind: "retryable" | "progress") => {
    const first = attention()[kind][0];
    return first === undefined ? null : outcomeTitle(first);
  };

  const visibleDone = () => (showAll() ? done() : done().slice(0, OUTCOME_PREVIEW_LIMIT));

  const toggleDone = () => {
    if (showDone()) setShowAll(false);
    setShowDone(!showDone());
  };

  const toggleCollapsed = () => {
    if (!props.digest.collapsed) setShowAll(false);
    props.onToggle();
  };

  const rows = () => (
    <div class="digest-card__rows digest-card__seam">
      <For each={visibleDone()}>
        {(outcome) => (
          <button
            type="button"
            class="digest-card__task"
            data-digest-outcome={outcome.task}
            onClick={() => props.onOpenOutcome(outcome)}
          >
            <Icon name="check" size="sm" />
            <span class="digest-card__task-title">{outcomeTitle(outcome)}</span>
            <Icon name="chevron-right" size="sm" />
          </button>
        )}
      </For>
      <Show when={done().length > OUTCOME_PREVIEW_LIMIT}>
        <button
          type="button"
          class="digest-card__more"
          data-digest-more
          aria-expanded={showAll() ? "true" : "false"}
          onClick={() => setShowAll(!showAll())}
        >
          {showAll()
            ? t("boards.lane.collapseDone")
            : t("boards.lane.showMoreDone", { count: done().length - OUTCOME_PREVIEW_LIMIT })}
          <Icon name={showAll() ? "chevron-up" : "chevron-down"} size="sm" />
        </button>
      </Show>
    </div>
  );

  return (
    <section
      class="digest-card"
      data-digest-card
      data-digest-fingerprint={props.digest.fingerprint}
      aria-label={t("digest.title")}
    >
      <header class="digest-card__head">
        <button
          type="button"
          class="digest-card__fold"
          aria-expanded={!props.digest.collapsed ? "true" : "false"}
          aria-controls={bodyId}
          aria-label={t(props.digest.collapsed ? "digest.expand" : "digest.collapse")}
          onClick={toggleCollapsed}
        >
          <span class="digest-card__label">
            <span class="digest-card__when">
              {t(props.digest.trigger === "asked" ? "digest.latest" : "digest.away")}
            </span>
            <Show when={headerShowsGroup() && hasGroups()}>
              <Show when={foldedGroup()}>
                {(group) => (
                  <b class="digest-card__count" data-digest-folded>
                    <Show when={group().icon}>
                      {(icon) => <Icon name={icon()} size="sm" class={group().tone} />}
                    </Show>
                    {group().label}
                  </b>
                )}
              </Show>
            </Show>
          </span>
          <Icon name={props.digest.collapsed ? "chevron-down" : "chevron-up"} size="sm" />
        </button>
        <IconButton
          icon="x"
          size="lg"
          label={t(hasOutcomes() ? "digest.dismissAndMarkSeen" : "digest.dismiss")}
          class="digest-card__dismiss"
          onClick={props.onDismiss}
        />
      </header>
      <div class="digest-card__body" id={bodyId} hidden={props.digest.collapsed}>
        <Show
          when={quiet()}
          fallback={
            <>
              <Show when={waitingCount() > 0}>
                <button
                  type="button"
                  class="digest-card__waiting"
                  data-digest-waiting
                  onClick={props.onOpenWaiting}
                >
                  <Icon name="inbox" size="md" class="digest-card__icon--warning" />
                  <span class="digest-card__waiting-copy">
                    <b>{t("attention.roster.waiting", { count: waitingCount() })}</b>
                    <Show when={waitingPreviews().length > 0}>
                      <span class="digest-card__peek">
                        <For each={waitingPreviews()}>
                          {(preview) => <span class="digest-card__peek-line">{preview}</span>}
                        </For>
                      </span>
                    </Show>
                  </span>
                  <span class="digest-card__cta">
                    {t("group.waiting.jump")}
                    <Icon name="chevron-right" size="xs" />
                  </span>
                </button>
              </Show>
              <div class="digest-card__mixer">
                <Show when={counts().retryable > 0}>
                  <button
                    type="button"
                    class="digest-card__status"
                    data-digest-group="retryable"
                    onClick={props.onOpenWaiting}
                  >
                    <Icon name="alert" size="sm" class="digest-card__icon--danger" />
                    <span class="digest-card__status-copy">
                      <span class="digest-card__status-count">
                        {t("attention.roster.retryable", { count: counts().retryable })}
                      </span>
                      <Show when={firstLabel("retryable")}>
                        {(title) => <span class="digest-card__status-hint">{title()}</span>}
                      </Show>
                    </span>
                    <Icon name="chevron-right" size="sm" />
                  </button>
                </Show>
                <Show when={counts().progress > 0}>
                  <button
                    type="button"
                    class="digest-card__status"
                    data-digest-group="progress"
                    onClick={props.onOpenWaiting}
                  >
                    <Icon name="alert" size="sm" class="digest-card__icon--danger" />
                    <span class="digest-card__status-copy">
                      <span class="digest-card__status-count">
                        {t("digest.failedCount", { count: counts().progress })}
                      </span>
                      <Show when={firstLabel("progress")}>
                        {(title) => <span class="digest-card__status-hint">{title()}</span>}
                      </Show>
                    </span>
                    <Icon name="chevron-right" size="sm" />
                  </button>
                </Show>
                <Show when={blockingUpdates().length > 0}>
                  <button
                    type="button"
                    class="digest-card__status"
                    data-digest-group="computers"
                    onClick={props.onOpenWaiting}
                  >
                    <Icon name="monitor" size="sm" class="digest-card__icon--danger" />
                    <span class="digest-card__status-copy">
                      <span class="digest-card__status-count">{updateLabel()}</span>
                    </span>
                    <Icon name="chevron-right" size="sm" />
                  </button>
                </Show>
                <Show when={counts().done > 0}>
                  <button
                    type="button"
                    class="digest-card__status"
                    data-digest-group="done"
                    data-digest-done-toggle
                    aria-expanded={showDone() ? "true" : "false"}
                    onClick={toggleDone}
                  >
                    <Icon name="check" size="sm" />
                    <span class="digest-card__status-copy">
                      <span class="digest-card__status-count">
                        {t("attention.count.done", { count: counts().done })}
                      </span>
                    </span>
                    <Icon name={showDone() ? "chevron-up" : "chevron-down"} size="sm" />
                  </button>
                </Show>
              </div>
              <Show when={showDone()}>{rows()}</Show>
            </>
          }
        >
          {rows()}
        </Show>
      </div>
    </section>
  );
}
