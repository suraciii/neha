import { createSignal, createUniqueId, For, Show } from "solid-js";
import type { DigestCardState } from "@/pages/chat/model/store";
import type { BoardTaskOutcome } from "@/shared/api";
import { openSpaceFileInDesktop, spacePageBridge } from "@/shared/desktop";
import { t } from "@/shared/i18n";
import Button from "@/shared/ui/Button";
import Icon from "@/shared/ui/Icon";
import IconButton from "@/shared/ui/IconButton";
import "./DigestCard.css";

interface DigestCardProps {
  digest: DigestCardState;
  // The unread recent Board Task outcomes the Space named, for the card's
  // deliverable entries. The list is already bounded by the Space.
  outcomes: readonly BoardTaskOutcome[];
  onToggle: () => void;
  onDismiss: () => void;
  onOpenSheet: () => void;
  onOpenPage: (page: string) => void;
}

// One deliverable entry the card can open directly: a File to download or a
// Page to open in the viewer. The card names only entries the Space returned
// for a Task that finished for this reader.
interface Deliverable {
  key: string;
  kind: "file" | "page";
  id: string;
  label: string;
}

function deliverablesOf(outcomes: readonly BoardTaskOutcome[]): Deliverable[] {
  const entries: Deliverable[] = [];
  const seen = new Set<string>();
  for (const outcome of outcomes) {
    for (const file of outcome.files ?? []) {
      const key = `file:${file.id}`;
      if (seen.has(key)) continue;
      seen.add(key);
      entries.push({
        key,
        kind: "file",
        id: file.id,
        label: file.name ?? t("digest.file"),
      });
    }
    for (const page of outcome.pages ?? []) {
      const key = `page:${page.id}`;
      if (seen.has(key)) continue;
      seen.add(key);
      entries.push({
        key,
        kind: "page",
        id: page.id,
        label: page.title ?? t("digest.page"),
      });
    }
  }
  return entries.slice(0, 4);
}

// The Primary Bot's one digest card. It is not a Chat Message: it sits between
// the stream and the composer, refreshes in place for the same window, and
// leaves no trace when folded away or handled.
export default function DigestCard(props: DigestCardProps) {
  const bodyId = createUniqueId();
  const entries = () => deliverablesOf(props.outcomes);
  const [fileBusy, setFileBusy] = createSignal<string | null>(null);
  const [fileNotice, setFileNotice] = createSignal<string | null>(null);
  // The desktop shell opens a Space File itself. A browser keeps its plain
  // download link because it has no shell to ask.
  const desktopFiles = () => typeof spacePageBridge()?.openSpaceFile === "function";

  async function openFile(entry: Deliverable) {
    if (fileBusy() !== null) return;
    setFileBusy(entry.id);
    setFileNotice(null);
    try {
      const answer = await openSpaceFileInDesktop(entry.id, entry.label);
      if (answer.revealed) setFileNotice(t("file.revealed"));
      else if (!answer.ok) setFileNotice(answer.error ?? t("digest.fileError"));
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
        <Show when={props.digest.collapsed}>
          <span class="digest-card__count">
            {t("digest.count", { count: props.digest.backlog })}
          </span>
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
        <Show when={entries().length > 0}>
          <ul class="digest-card__deliverables" aria-label={t("digest.deliverables")}>
            <For each={entries()}>
              {(entry) => (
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
                        <span class="digest-card__entry-label">{entry.label}</span>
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
                          href={`/api/files/${encodeURIComponent(entry.id)}`}
                          download={entry.label}
                          data-digest-file={entry.id}
                        >
                          <span class="digest-card__entry-label">{entry.label}</span>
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
                        onClick={() => void openFile(entry)}
                      >
                        <span class="digest-card__entry-label">{entry.label}</span>
                      </Button>
                    </Show>
                  </Show>
                </li>
              )}
            </For>
          </ul>
        </Show>
        <Show when={fileNotice()}>
          {(notice) => (
            <p class="digest-card__notice" role="status">
              {notice()}
            </p>
          )}
        </Show>
        <div class="digest-card__actions">
          <Button
            variant="primary"
            size="sm"
            icon="inbox"
            class="digest-card__open"
            data-digest-open
            onClick={props.onOpenSheet}
          >
            {props.digest.waiting > 0
              ? t("digest.openWaiting", { count: props.digest.backlog })
              : t("digest.openRecent", { count: props.digest.unreadOutcomes })}
          </Button>
        </div>
      </div>
    </section>
  );
}
