// One Message's Page Card: the Page's current title and version, and the way
// into the viewer. The Card keeps no Page content: it reads the metadata
// `page_show` answers, and the viewer loads the current HTML through its own
// access-checked route.

import { createEffect, createMemo, createSignal, Show } from "solid-js";
import type { Card, Commands, PageView } from "@/shared/api";
import { t } from "@/shared/i18n";
import CardPlaceholder from "@/shared/ui/CardPlaceholder";
import Icon from "@/shared/ui/Icon";
import { pageCardReference } from "./pageCardReference";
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
  // The newest read this Card asked for. A read that lands after a newer one
  // started answers about an older Page, so its answer is dropped.
  let generation = 0;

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
              <button
                class="page-card"
                type="button"
                data-page={shown().id}
                aria-label={t("page.card.open", { title: shown().title })}
                onClick={() => props.onOpen(shown().id)}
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
            );
          }}
        </Show>
      )}
    </Show>
  );
}
