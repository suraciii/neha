// One Message's Page Card: the Page's current title and version, and the way
// into the viewer. The Card keeps no Page content: it reads the metadata
// `page_show` answers, and the viewer loads the current HTML through its own
// access-checked route.

import { createEffect, createMemo, createSignal, Show } from "solid-js";
import type { Card, Commands, PageView } from "@/shared/api";
import { t } from "@/shared/i18n";
import { isContextMenuKey, shouldYieldToNativeContextMenu } from "@/shared/lib/interaction";
import { downloadPageHtml } from "@/shared/lib/navigation";
import CardPlaceholder from "@/shared/ui/CardPlaceholder";
import Icon from "@/shared/ui/Icon";
import { MenuItem, MenuPanel } from "@/shared/ui/Menu";
import { pageCardReference } from "./pageCardReference";
import "./PageCard.css";
import "./PageViewer.css";

interface PageCardProps {
  card: Card;
  commands: Commands;
  // Moves when the record reports a Page change, so the Card reads its Page
  // again rather than polling.
  pageEvents: number;
  // Opens the Page's current version, never the version the Card names.
  onOpen: (page: string) => void;
}

export default function PageCard(props: PageCardProps) {
  const reference = createMemo(() => pageCardReference(props.card));
  const [view, setView] = createSignal<PageView | null>(null);
  const [unavailable, setUnavailable] = createSignal(false);
  // A failed read offers one more try; it never asks for HTML.
  const [attempt, setAttempt] = createSignal(0);
  // The Card's own menu: open the viewer or export its current HTML. The
  // export failure stays visible beneath the Card instead of being swallowed.
  const [menuOpen, setMenuOpen] = createSignal(false);
  const [menuAnchor, setMenuAnchor] = createSignal<HTMLElement>();
  const [menuPoint, setMenuPoint] = createSignal<{ x: number; y: number } | null>(null);
  const [exporting, setExporting] = createSignal(false);
  const [exportError, setExportError] = createSignal<string | null>(null);
  // The newest read this Card asked for. A read that lands after a newer one
  // started answers about an older Page, so its answer is dropped.
  let generation = 0;
  // The export that may still write this Card. A different Page takes the Card
  // over and makes a late answer stale.
  let exportGeneration = 0;

  createEffect(
    () => ({
      named: reference(),
      commands: props.commands,
      events: props.pageEvents,
      attempt: attempt(),
    }),
    ({ named, commands }) => {
      if (named === null) return;
      const gen = ++generation;
      commands
        .command("page_show", { page: named.page })
        .then((next) => {
          if (gen !== generation) return;
          // The answer must be the Page this Card asked about; another Page
          // would show a title this Card never named.
          if (next.id !== named.page) {
            setView(null);
            setUnavailable(true);
            return;
          }
          setView(next);
          setUnavailable(false);
        })
        .catch(() => {
          if (gen !== generation) return;
          // A Page the reader may not read and a Page that no longer exists
          // read the same: the Card shows the generic private state, with no
          // title or version.
          setView(null);
          setUnavailable(true);
        });
    },
  );

  createEffect(
    () => view()?.id,
    () => {
      exportGeneration += 1;
      setExporting(false);
      setExportError(null);
      setMenuOpen(false);
    },
  );

  // The Page's current HTML as an attachment. The viewer owns the same
  // download; a refusal says so in one quiet line under the Card.
  async function exportHtml(page: PageView): Promise<void> {
    if (exporting()) return;
    const current = ++exportGeneration;
    setExporting(true);
    setExportError(null);
    try {
      await downloadPageHtml(page.id, page.current_version, page.title);
    } catch {
      if (current !== exportGeneration) return;
      setExportError(t("page.export.download.failed"));
    } finally {
      if (current === exportGeneration) setExporting(false);
    }
  }

  return (
    <Show when={reference()} fallback={<CardPlaceholder kind={props.card.kind} />}>
      {(named) => (
        <Show
          when={view()}
          fallback={
            <Show
              when={unavailable()}
              fallback={
                <p class="page-card page-card--quiet" role="status">
                  {t("page.loading")}
                </p>
              }
            >
              <div class="page-card page-card--private">
                <Icon name="lock" size="sm" />
                <span class="page-card__private">{t("page.card.private")}</span>
                <button
                  class="page-card__retry"
                  type="button"
                  onClick={() => setAttempt((count) => count + 1)}
                >
                  {t("page.retry")}
                </button>
              </div>
            </Show>
          }
        >
          {(shown) => {
            const updates = () => shown().current_version > named().version;
            return (
              <>
                <button
                  class="page-card"
                  type="button"
                  data-page={shown().id}
                  aria-label={t("page.card.open", { title: shown().title })}
                  aria-keyshortcuts="ContextMenu Shift+F10"
                  ref={(element) => setMenuAnchor(element)}
                  onClick={() => {
                    setMenuOpen(false);
                    props.onOpen(shown().id);
                  }}
                  onContextMenu={(event) => {
                    // The Card's own menu never opens the Message bubble's menu
                    // beside it, even while the reader selects text to copy.
                    event.stopPropagation();
                    if (shouldYieldToNativeContextMenu(event)) return;
                    event.preventDefault();
                    setMenuPoint({ x: event.clientX, y: event.clientY });
                    setMenuOpen(true);
                  }}
                  onKeyDown={(event) => {
                    if (!isContextMenuKey(event)) return;
                    event.stopPropagation();
                    event.preventDefault();
                    setMenuPoint(null);
                    setMenuOpen(true);
                  }}
                >
                  <span class="page-card__icon">
                    <Icon name="presentation" size="sm" />
                  </span>
                  <span class="page-card__text">
                    <span class="page-card__kind">{t("page.kind")}</span>
                    <span class="page-card__title">{shown().title}</span>
                    <span class="page-card__version">
                      {t("page.version", { version: shown().current_version })}
                    </span>
                    <Show when={updates()}>
                      <span class="page-card__updates">{t("page.updates")}</span>
                    </Show>
                  </span>
                  <Icon name="chevron-right" size="sm" class="page-card__chevron" />
                </button>
                <Show when={exportError()}>
                  {(message) => (
                    <p class="page-card__notice" role="alert">
                      {message()}
                    </p>
                  )}
                </Show>
                <MenuPanel
                  anchor={menuAnchor()}
                  point={menuPoint()}
                  open={menuOpen()}
                  label={t("notify.rowMenu", { name: shown().title })}
                  onClose={() => setMenuOpen(false)}
                  align="start"
                  minWidth={200}
                  maxWidth={280}
                >
                  <MenuItem
                    label={t("file.open")}
                    icon="presentation"
                    data-page-menu-action="open"
                    onSelect={() => props.onOpen(shown().id)}
                  />
                  <MenuItem
                    label={t("page.export.download")}
                    icon="download"
                    disabled={exporting()}
                    data-page-menu-action="export"
                    onSelect={() => void exportHtml(shown())}
                  />
                </MenuPanel>
              </>
            );
          }}
        </Show>
      )}
    </Show>
  );
}
