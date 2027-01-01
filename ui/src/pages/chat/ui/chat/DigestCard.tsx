import {
  createSignal,
  createTrackedEffect,
  createUniqueId,
  For,
  onCleanup,
  Show,
  untrack,
} from "solid-js";
import type { DigestCardView } from "@/pages/chat/model/surface";
import type { BoardTaskOutcome } from "@/shared/api";
import { t } from "@/shared/i18n";
import { computerUpdateBlocksConnection } from "@/shared/lib/computers";
import type { AttentionSheetTarget } from "@/shared/lib/domain";
import { useReducedMotion } from "@/shared/lib/interaction";
import Icon, { type IconName } from "@/shared/ui/Icon";
import IconButton from "@/shared/ui/IconButton";
import "./DigestCard.css";

interface DigestCardProps {
  digest: DigestCardView;
  // Whether the main stream is interactive and uncovered; a collapsed card or
  // a card behind an overlay must not report its batch as shown.
  interactive?: boolean;
  onToggle: () => void;
  onDismiss: () => void;
  onOpenWaiting: (target: AttentionSheetTarget) => void;
  onOpenOutcome: (outcome: BoardTaskOutcome) => void;
  // Reports the batch this card actually rendered in the ready main stream.
  onShown?: (fingerprint: string) => void;
  // Reports the mounted card element so the timeline can watch its height.
  onCardElement?: (element: HTMLElement | null) => void;
}

const OUTCOME_PREVIEW_LIMIT = 3;

// One completed Task is one row in the digest: its title (or its Board's name
// when the Task has no title), never a cross-task file or page list.
function outcomeTitle(outcome: BoardTaskOutcome): string {
  return outcome.title?.trim() || outcome.board_name;
}

// The Primary Bot's one digest card. It is not a Chat Message: it ends the
// stream in place, refreshes for the same window, and leaves no trace when
// folded away or handled. Its groups come from the same projection the roster
// entry and waiting sheet read; its waiting count and safe previews come from
// the same unmuted waiting set the title and Dock count.
export default function DigestCard(props: DigestCardProps) {
  const bodyId = createUniqueId();
  const reducedMotion = useReducedMotion();
  const [showDone, setShowDone] = createSignal(false);
  const [showAll, setShowAll] = createSignal(false);
  // True only while a collapse animation still paints the body it clips.
  const [folding, setFolding] = createSignal(false);
  let cardEl: HTMLElement | undefined;
  let foldEl: HTMLButtonElement | undefined;
  let bodyEl: HTMLDivElement | undefined;
  let pendingFoldHeight: number | null = null;
  let previousCollapsed = untrack(() => props.digest.collapsed);
  let foldAnimation: Animation | null = null;
  let foldIconAnimation: Animation | null = null;

  const attention = () => props.digest.attention;
  const counts = () => attention().counts;
  const waitingCount = () => props.digest.waitingRequests;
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
  // A card exists only for a real attention group; a blocking Computer update
  // is a row on that card, never a reason to paint a card of its own.
  const hasAttention = () =>
    waitingCount() > 0 || counts().retryable > 0 || counts().progress > 0 || counts().done > 0;
  const quiet = () =>
    waitingCount() === 0 &&
    counts().retryable === 0 &&
    counts().progress === 0 &&
    blockingUpdates().length === 0;
  const hasGroups = () => hasAttention() || blockingUpdates().length > 0;
  // A quiet card has only completed Tasks: its header carries the count beside
  // the context. With anything more urgent, the count stays in the folded
  // header or on its own group row.
  const headerShowsGroup = () => props.digest.collapsed || quiet();

  // The view confirms a batch as shown only once its expanded card is painted
  // in the ready, interactive, uncovered main stream; the model keeps
  // keep-last for that batch alone. Expanding or uncovering a still-valid
  // batch reports it then.
  createTrackedEffect(() => {
    if (!hasAttention() || props.digest.collapsed || props.interactive === false) return;
    props.onShown?.(props.digest.fingerprint);
  });

  const restoreFocusFromBody = () => {
    const active = document.activeElement;
    if (bodyEl !== undefined && active instanceof Node && bodyEl.contains(active)) {
      foldEl?.focus();
    }
  };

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

  // The fold button names its action, the visible context, and the group the
  // header shows, in the same order the mockup labels it. With the body hidden
  // this is the only state a screen reader hears before expanding.
  const foldName = () => {
    const action = t(props.digest.collapsed ? "digest.expand" : "digest.collapse");
    const context = t(props.digest.trigger === "asked" ? "digest.latest" : "digest.away");
    const group = headerShowsGroup() && hasGroups() ? foldedGroup() : null;
    return group === null ? `${action} · ${context}` : `${action} · ${context} · ${group.label}`;
  };

  const firstLabel = (kind: "retryable" | "progress") => {
    const first = attention()[kind][0];
    return first === undefined ? null : outcomeTitle(first);
  };

  const visibleDone = () => (showAll() ? done() : done().slice(0, OUTCOME_PREVIEW_LIMIT));

  // Entering quiet or switching between quiet and mixed clears the internal
  // "show all" expansion, and an empty completed group forgets its open state.
  let previousQuiet = untrack(quiet);
  createTrackedEffect(() => {
    const nextQuiet = quiet();
    if (nextQuiet === previousQuiet) return;
    previousQuiet = nextQuiet;
    setShowAll(false);
    if (nextQuiet) setShowDone(false);
  });
  createTrackedEffect(() => {
    if (props.digest.collapsed) setShowAll(false);
  });
  createTrackedEffect(() => {
    if (done().length === 0) setShowDone(false);
  });

  // A collapse keeps the body painted while its height animates, then hides
  // it; expansion animates from the folded header to the full body. Reduced
  // motion switches at once, and browsers without Web Animations skip it.
  createTrackedEffect(() => {
    const collapsed = props.digest.collapsed;
    if (collapsed === previousCollapsed) return;
    previousCollapsed = collapsed;
    if (collapsed) restoreFocusFromBody();
    // Record the height currently painted before removing the old animation's
    // size constraint; a rapid reversal must animate from what the reader
    // sees, not from the previous animation's start or a constrained measure.
    const oldHeight = pendingFoldHeight ?? cardEl?.getBoundingClientRect().height ?? null;
    pendingFoldHeight = null;
    const previousAnimation = foldAnimation;
    foldAnimation = null;
    previousAnimation?.cancel();
    const previousIcon = foldIconAnimation;
    foldIconAnimation = null;
    previousIcon?.cancel();
    const settle = () => {
      foldAnimation = null;
      foldIconAnimation?.cancel();
      foldIconAnimation = null;
      setFolding(false);
    };
    if (
      oldHeight === null ||
      cardEl === undefined ||
      typeof cardEl.animate !== "function" ||
      reducedMotion()
    ) {
      settle();
      return;
    }
    // With the old animation cancelled the card lays out naturally. For a
    // collapse whose body is still painted, subtract the body height to get
    // the settled folded height instead of the expanded height.
    const naturalCardHeight = cardEl.getBoundingClientRect().height;
    const bodyVisible = bodyEl !== undefined && !bodyEl.hidden;
    const endHeight = collapsed
      ? bodyVisible
        ? naturalCardHeight - (bodyEl?.getBoundingClientRect().height ?? 0)
        : naturalCardHeight
      : naturalCardHeight;
    const style = getComputedStyle(cardEl);
    const duration = Number.parseInt(style.getPropertyValue("--dur-fast"), 10) || 140;
    const easing = style.getPropertyValue("--ease-soft").trim() || "cubic-bezier(0.2, 0.7, 0.3, 1)";
    if (endHeight <= 0 || Math.abs(endHeight - oldHeight) < 0.5) {
      settle();
      return;
    }
    if (collapsed) setFolding(true);
    const animation = cardEl.animate(
      [
        { height: `${oldHeight}px`, overflow: "hidden" },
        { height: `${endHeight}px`, overflow: "hidden" },
      ],
      { duration, easing },
    );
    foldAnimation = animation;
    const icon = cardEl.querySelector<SVGElement>(".digest-card__fold > .icon");
    const iconAnimation =
      icon?.animate?.(
        [{ transform: `rotate(${collapsed ? "-" : ""}180deg)` }, { transform: "rotate(0deg)" }],
        { duration, easing },
      ) ?? null;
    foldIconAnimation = iconAnimation;
    const finish = () => {
      if (foldAnimation !== animation) return;
      foldAnimation = null;
      if (foldIconAnimation === iconAnimation) foldIconAnimation = null;
      setFolding(false);
    };
    animation.onfinish = finish;
    animation.oncancel = finish;
  });
  onCleanup(() => {
    const animation = foldAnimation;
    foldAnimation = null;
    animation?.cancel();
    const iconAnimation = foldIconAnimation;
    foldIconAnimation = null;
    iconAnimation?.cancel();
    props.onCardElement?.(null);
  });

  const toggleDone = () => {
    if (showDone()) setShowAll(false);
    setShowDone(!showDone());
  };

  const toggleCollapsed = () => {
    if (!props.digest.collapsed) {
      restoreFocusFromBody();
      setShowAll(false);
    }
    pendingFoldHeight = cardEl?.getBoundingClientRect().height ?? null;
    props.onToggle();
  };

  const rows = () => {
    const visible = visibleDone();
    if (visible.length === 0) return null;
    return (
      <div class="digest-card__rows digest-card__seam" data-digest-rows>
        <For each={visible}>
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
  };

  return (
    <Show when={hasAttention()}>
      <section
        class="digest-card"
        data-digest-card
        data-digest-fingerprint={props.digest.fingerprint}
        aria-label={t("digest.title")}
        ref={(element) => {
          cardEl = element;
          props.onCardElement?.(element);
        }}
      >
        <header class="digest-card__head">
          <button
            type="button"
            class="digest-card__fold"
            ref={(element) => {
              foldEl = element;
            }}
            aria-expanded={!props.digest.collapsed ? "true" : "false"}
            aria-controls={bodyId}
            aria-label={foldName()}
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
            <Icon name={props.digest.collapsed ? "chevron-down" : "chevron-up"} size="md" />
          </button>
          <IconButton
            icon="x"
            size="lg"
            label={t(hasOutcomes() ? "digest.dismissAndMarkSeen" : "digest.dismiss")}
            class="digest-card__dismiss"
            onClick={props.onDismiss}
          />
        </header>
        <div
          class="digest-card__body"
          id={bodyId}
          ref={(element) => {
            bodyEl = element;
          }}
          hidden={props.digest.collapsed && !folding()}
          inert={props.digest.collapsed}
        >
          <Show
            when={quiet()}
            fallback={
              <>
                <Show when={waitingCount() > 0}>
                  <button
                    type="button"
                    class="digest-card__waiting"
                    data-digest-waiting
                    onClick={() => props.onOpenWaiting("waiting")}
                  >
                    <Icon name="inbox" size="md" class="digest-card__icon--warning" />
                    <span class="digest-card__waiting-copy">
                      <b>{t("attention.roster.waiting", { count: waitingCount() })}</b>
                      <Show when={props.digest.waitingPreviews.length > 0}>
                        <span class="digest-card__peek">
                          <For each={props.digest.waitingPreviews}>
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
                      onClick={() => props.onOpenWaiting("retryable")}
                    >
                      <Icon name="alert" size="md" class="digest-card__icon--danger" />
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
                      onClick={() => props.onOpenWaiting("progress")}
                    >
                      <Icon name="alert" size="md" class="digest-card__icon--danger" />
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
                      onClick={() => props.onOpenWaiting("computers")}
                    >
                      <Icon name="monitor" size="md" class="digest-card__icon--danger" />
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
                      <Icon name="check" size="md" class="digest-card__icon--neutral" />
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
    </Show>
  );
}
