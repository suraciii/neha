import { createSignal, createUniqueId, For, Show } from "solid-js";
import { spaceEndpoints } from "@/generated/endpoints";
import type { DigestCardView } from "@/pages/chat/model/surface";
import { openSpaceFileInDesktop, spacePageBridge } from "@/shared/desktop";
import { t } from "@/shared/i18n";
import { computerUpdateBlocksConnection } from "@/shared/lib/computers";
import { outcomeDeliverables } from "@/shared/lib/domain";
import Button from "@/shared/ui/Button";
import Icon from "@/shared/ui/Icon";
import IconButton from "@/shared/ui/IconButton";
import "./DigestCard.css";

interface DigestCardProps {
  digest: DigestCardView;
  onToggle: () => void;
  onDismiss: () => void;
  onOpenSheet: () => void;
  onOpenPage: (page: string) => void;
}

// The Primary Bot's one digest card. It is not a Chat Message: it sits between
// the stream and the composer, refreshes in place for the same window, and
// leaves no trace when folded away or handled. Its groups come from the same
// projection the roster entry and waiting sheet read.
export default function DigestCard(props: DigestCardProps) {
  const bodyId = createUniqueId();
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
  const deliverables = () => outcomeDeliverables(attention().done, 4);
  const progressLabel = (count: number) =>
    t(count === 1 ? "attention.count.progress.one" : "attention.count.progress.other", { count });
  const [fileBusy, setFileBusy] = createSignal<string | null>(null);
  const [fileNotice, setFileNotice] = createSignal<string | null>(null);
  // The desktop shell opens a Space File itself. A browser keeps its plain
  // download link because it has no shell to ask.
  const desktopFiles = () => typeof spacePageBridge()?.openSpaceFile === "function";

  // What the folded header names: the most important real group and its own
  // count, never a mixed backlog total that could pass for waiting requests.
  const foldedLabel = () => {
    const current = counts();
    const waiting = waitingCount();
    if (waiting > 0) return t("attention.roster.waiting", { count: waiting });
    if (current.retryable > 0) {
      return t("attention.roster.retryable", { count: current.retryable });
    }
    if (current.done > 0) return t("attention.count.done", { count: current.done });
    if (current.progress > 0) return progressLabel(current.progress);
    if (blockingUpdates().length > 0) return updateLabel();
    return "";
  };

  const hasGroups = () => {
    const current = counts();
    return (
      waitingCount() + current.retryable + current.progress + current.done > 0 ||
      blockingUpdates().length > 0
    );
  };

  const firstLabel = (kind: "retryable" | "progress") => {
    const first = attention()[kind][0];
    if (first === undefined) return null;
    return first.title ?? first.board_name;
  };

  async function openFile(entry: { id: string; label: string }) {
    if (fileBusy() !== null) return;
    const label = entry.label || t("digest.file");
    setFileBusy(entry.id);
    setFileNotice(null);
    try {
      const answer = await openSpaceFileInDesktop(entry.id, label);
      if (answer.revealed) setFileNotice(t("file.revealed"));
      else if (answer.ok === false) {
        setFileNotice(answer.error ?? t("digest.fileError"));
      }
    } finally {
      setFileBusy(null);
    }
  }

  return (
    <section
      class="digest-card"
      data-digest-card
      data-digest-fingerprint={props.digest.fingerprint}
      aria-label={t("digest.title")}
    >
      <header class="digest-card__head">
        <span class="digest-card__mark" aria-hidden="true">
          <Icon name="sparkles" size="sm" />
        </span>
        <span class="digest-card__title">{t("digest.title")}</span>
        <Show when={props.digest.collapsed && hasGroups()}>
          <span class="digest-card__count">{foldedLabel()}</span>
        </Show>
        <IconButton
          icon={props.digest.collapsed ? "chevron-down" : "chevron-up"}
          label={t(props.digest.collapsed ? "digest.expand" : "digest.collapse")}
          size="sm"
          ariaExpanded={!props.digest.collapsed}
          ariaControls={bodyId}
          class="digest-card__fold"
          onClick={props.onToggle}
        />
        <IconButton
          icon="x"
          label={t("digest.dismiss")}
          size="sm"
          class="digest-card__dismiss"
          onClick={props.onDismiss}
        />
      </header>
      <div class="digest-card__body" id={bodyId} hidden={props.digest.collapsed}>
        <p class="digest-card__summary">{props.digest.summary}</p>
        <Show when={blockingUpdates().length > 0}>
          <button
            type="button"
            class="digest-card__group-row digest-card__group-row--computers"
            data-digest-open
            data-digest-group="computers"
            onClick={props.onOpenSheet}
          >
            <Icon name="monitor" size="sm" />
            <span class="digest-card__group-title">{updateLabel()}</span>
            <Icon name="chevron-right" size="sm" class="digest-card__group-chevron" />
          </button>
        </Show>
        <Show when={waitingCount() > 0}>
          <button
            type="button"
            class="digest-card__group-row digest-card__group-row--waiting"
            data-digest-open
            data-digest-group="waiting"
            onClick={props.onOpenSheet}
          >
            <Icon name="inbox" size="sm" />
            <span class="digest-card__group-title">
              {t("attention.roster.waiting", { count: waitingCount() })}
            </span>
            <Icon name="chevron-right" size="sm" class="digest-card__group-chevron" />
          </button>
        </Show>
        <Show when={counts().retryable > 0}>
          <button
            type="button"
            class="digest-card__group-row digest-card__group-row--retryable"
            data-digest-open
            data-digest-group="retryable"
            onClick={props.onOpenSheet}
          >
            <Icon name="repeat" size="sm" />
            <span class="digest-card__group-copy">
              <span class="digest-card__group-title">
                {t("attention.roster.retryable", { count: counts().retryable })}
              </span>
              <Show when={firstLabel("retryable")}>
                {(title) => <span class="digest-card__group-hint">{title()}</span>}
              </Show>
            </span>
            <Icon name="chevron-right" size="sm" class="digest-card__group-chevron" />
          </button>
        </Show>
        <Show when={counts().progress > 0}>
          <button
            type="button"
            class="digest-card__group-row digest-card__group-row--progress"
            data-digest-open
            data-digest-group="progress"
            onClick={props.onOpenSheet}
          >
            <Icon name="alert" size="sm" />
            <span class="digest-card__group-copy">
              <span class="digest-card__group-title">{progressLabel(counts().progress)}</span>
              <Show when={firstLabel("progress")}>
                {(title) => <span class="digest-card__group-hint">{title()}</span>}
              </Show>
            </span>
            <Icon name="chevron-right" size="sm" class="digest-card__group-chevron" />
          </button>
        </Show>
        <Show when={counts().done > 0}>
          <div class="digest-card__group digest-card__group--done">
            <div class="digest-card__group-head">
              <span class="digest-card__group-title">
                {t("attention.count.done", { count: counts().done })}
              </span>
              <Button
                variant="quiet"
                size="sm"
                class="digest-card__group-all"
                iconEnd="chevron-right"
                data-digest-open
                data-digest-group="done"
                onClick={props.onOpenSheet}
              >
                {t("digest.openAll")}
              </Button>
            </div>
            <Show when={deliverables().length > 0}>
              <ul class="digest-card__deliverables" aria-label={t("digest.deliverables")}>
                <For each={deliverables()}>
                  {(entry) => {
                    const label = () =>
                      entry.label || t(entry.kind === "file" ? "digest.file" : "digest.page");
                    return (
                      <li class="digest-card__deliverable">
                        <Show
                          when={entry.kind === "file"}
                          fallback={
                            <Button
                              variant="quiet"
                              size="sm"
                              icon="presentation"
                              class="digest-card__entry"
                              data-digest-page={entry.id}
                              onClick={() => props.onOpenPage(entry.id)}
                            >
                              <span class="digest-card__entry-label">{label()}</span>
                            </Button>
                          }
                        >
                          <Show
                            when={desktopFiles()}
                            fallback={
                              <Button
                                variant="quiet"
                                size="sm"
                                icon="file"
                                class="digest-card__entry"
                                href={spaceEndpoints.filesById(entry.id)}
                                download={label()}
                                data-digest-file={entry.id}
                              >
                                <span class="digest-card__entry-label">{label()}</span>
                              </Button>
                            }
                          >
                            <Button
                              variant="quiet"
                              size="sm"
                              icon="file"
                              class="digest-card__entry"
                              loading={fileBusy() === entry.id}
                              data-digest-file={entry.id}
                              onClick={() => void openFile({ id: entry.id, label: label() })}
                            >
                              <span class="digest-card__entry-label">{label()}</span>
                            </Button>
                          </Show>
                        </Show>
                      </li>
                    );
                  }}
                </For>
              </ul>
            </Show>
          </div>
        </Show>
        <Show when={fileNotice()}>
          {(notice) => (
            <p class="digest-card__notice" role="status">
              {notice()}
            </p>
          )}
        </Show>
        <Show when={waitingCount() > 0 || counts().done > 0}>
          <Button
            variant="primary"
            class="digest-card__primary"
            data-digest-start={waitingCount() > 0 ? true : undefined}
            data-digest-completed={waitingCount() === 0 && counts().done > 0 ? true : undefined}
            onClick={props.onOpenSheet}
          >
            {waitingCount() > 0
              ? t(waitingCount() === 1 ? "triage.start.one" : "triage.start.other", {
                  count: waitingCount(),
                })
              : t(counts().done === 1 ? "triage.viewCompleted.one" : "triage.viewCompleted.other", {
                  count: counts().done,
                })}
          </Button>
        </Show>
      </div>
    </section>
  );
}
