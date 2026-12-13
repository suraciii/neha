// A Bot's Library: the Pages it hosts and the Files it delivered in Chats the
// reader may read, narrowed by kind and grouped by when the Space last reported
// them. A pin is the reader's own preference and stays in this browser.

import { createEffect, createMemo, createSignal, For, onSettled, Show, untrack } from "solid-js";
import type {
  Account,
  BoardView,
  Bot,
  Commands,
  FileSummary,
  PageLibraryView,
  PageSummary,
  User,
} from "@/shared/api";
import { formatBytes } from "@/shared/api";
import { locale, t } from "@/shared/i18n";
import { messageFor } from "@/shared/lib/errors";
import { dayLabel, timeOfDay } from "@/shared/lib/format";
import Icon from "@/shared/ui/Icon";
import PageViewer from "@/shared/ui/PageViewer";
import SegmentedControl from "@/shared/ui/SegmentedControl";
import {
  fileDownloadUrl,
  filterLibrary,
  groupLibrary,
  itemKey,
  itemName,
  LIBRARY_FILTERS,
  type LibraryFilter,
  type LibraryItem,
  libraryItems,
  pinStorageKey,
  readPins,
  writePins,
} from "../model/library";

interface BotLibraryProps {
  bot: Bot;
  account: Account;
  users: User[];
  boards: BoardView[];
  commands: Commands;
  // Move when the record reports a Page or File change, so the open Library
  // reads its answer again rather than polling.
  pageEvents: number;
  fileEvents: number;
}

type LibraryStatus = "loading" | "ready" | "failed";

export default function BotLibrary(props: BotLibraryProps) {
  const [openPage, setOpenPage] = createSignal<string | null>(null);
  const [answer, setAnswer] = createSignal<PageLibraryView | null>(null);
  const [status, setStatus] = createSignal<LibraryStatus>("loading");
  const [error, setError] = createSignal<string | null>(null);
  const [filter, setFilter] = createSignal<LibraryFilter>("all");
  const [pins, setPins] = createSignal<ReadonlySet<string>>(new Set());
  // The newest read this Library asked for. A read that answers about a Bot or
  // a record the Library has moved past is dropped.
  let generation = 0;
  // The Bot the Library currently shows, so opening another Bot starts from its
  // own pins and its own rows. The first effect run is what reads the pins.
  let shownBot: string | null = null;
  // Where the row's pin control lives after a pin moves its row to another
  // group, so a keyboard's focus follows the same item.
  let root: HTMLDivElement | undefined;

  createEffect(
    () => ({
      bot: props.bot.id,
      pages: props.pageEvents,
      files: props.fileEvents,
      commands: props.commands,
    }),
    ({ bot, commands }) => {
      if (bot !== shownBot) {
        shownBot = bot;
        setOpenPage(null);
        setAnswer(null);
        setFilter("all");
        setPins(untrack(() => readPins(pinStorageKey(props.account.id, bot))));
      }
      void load(bot, commands);
    },
  );

  async function load(bot = props.bot.id, commands = props.commands) {
    const gen = ++generation;
    // A refresh keeps the rows it shows; only the first read has nothing to
    // draw while it waits. This read is the effect's own decision, not a
    // tracked dependency, so it never starts a read from a read.
    const first = untrack(() => answer() === null);
    if (first) setStatus("loading");
    setError(null);
    try {
      const next = await commands.command("page_library", { bot });
      if (gen !== generation || next.bot !== bot) return;
      setAnswer(next);
      setStatus("ready");
    } catch (reason) {
      if (gen !== generation) return;
      setError(messageFor(reason));
      if (first) setStatus("failed");
    }
  }

  const items = createMemo(() => {
    const current = answer();
    if (current === null) return [];
    return filterLibrary(libraryItems(current.pages, current.files), filter(), props.account.id);
  });

  const groups = createMemo(() => groupLibrary(items(), pins()));

  function togglePin(item: LibraryItem, target: HTMLElement) {
    const key = itemKey(item);
    const hadFocus = document.activeElement === target;
    const next = new Set(pins());
    if (next.has(key)) next.delete(key);
    else next.add(key);
    setPins(next);
    writePins(pinStorageKey(props.account.id, props.bot.id), next);
    if (hadFocus) {
      queueMicrotask(() => {
        root?.querySelector<HTMLElement>(`[data-pin-key="${key}"]`)?.focus();
      });
    }
  }

  function pinned(item: LibraryItem): boolean {
    return pins().has(itemKey(item));
  }

  // In a phone overview, the Page is one step above the Library. Keep that
  // step separate from MessageTimeline's own Page viewer and its Thread.
  function recordedPage(): string | null {
    const state = history.state;
    return state?.view === "bot-overview" &&
      state.libraryBot === props.bot.id &&
      typeof state.libraryPage === "string"
      ? state.libraryPage
      : null;
  }

  function showPage(id: string) {
    if (history.state?.view === "bot-overview") {
      history.pushState({ ...history.state, libraryBot: props.bot.id, libraryPage: id }, "");
    }
    setOpenPage(id);
  }

  onSettled(() => {
    const restore = () => {
      const next = recordedPage(),
        previous = openPage();
      if (next) setOpenPage(next);
      else if (previous) closePage(previous);
    };
    window.addEventListener("popstate", restore);
    return () => window.removeEventListener("popstate", restore);
  });

  // A refresh can replace or remove the row while its Page covers the Library.
  function closePage(id: string) {
    if (recordedPage() === id) return history.back();
    setOpenPage(null);
    queueMicrotask(() => {
      if (!root?.isConnected) return;
      const row = [...root.querySelectorAll<HTMLButtonElement>("[data-library-page]")].find(
        (button) => button.dataset.libraryPage === id,
      );
      const tab = root.closest('[role="tabpanel"]')?.getAttribute("aria-labelledby");
      (row ?? (tab ? document.getElementById(tab) : null))?.focus();
    });
  }

  function pageRow(page: PageSummary) {
    const shared = page.owner !== props.account.id;
    return (
      <button
        class="bot-library__item"
        type="button"
        data-library-page={page.id}
        aria-label={t("page.card.open", { title: page.title })}
        onClick={() => showPage(page.id)}
      >
        <span class="bot-library__glyph">
          <Icon name="presentation" size="sm" />
        </span>
        <span class="bot-library__text">
          <span class="bot-library__name">{page.title}</span>
          <span class="bot-library__meta">
            <span>{t("page.kind")}</span>
            <span class="bot-library__dot" aria-hidden="true">
              ·
            </span>
            <span>{t("page.version", { version: page.current_version })}</span>
            <Show when={shared}>
              <span class="bot-library__dot" aria-hidden="true">
                ·
              </span>
              <span>{t("page.access.shared")}</span>
            </Show>
          </span>
        </span>
        <Icon name="chevron-right" size="sm" class="bot-library__chevron" />
      </button>
    );
  }

  function fileRow(file: FileSummary) {
    return (
      <a
        class="bot-library__item"
        href={fileDownloadUrl(file.id)}
        download={file.name}
        data-library-file={file.id}
        aria-label={t("bot.library.download", { name: file.name })}
      >
        <span class="bot-library__glyph">
          <Icon name="file" size="sm" />
        </span>
        <span class="bot-library__text">
          <span class="bot-library__name">{file.name}</span>
          <span class="bot-library__meta">
            <span>{formatBytes(file.size)}</span>
            <span class="bot-library__dot" aria-hidden="true">
              ·
            </span>
            <span>{`${dayLabel(file.at, locale())} · ${timeOfDay(file.at)}`}</span>
          </span>
        </span>
        <Icon name="download" size="sm" class="bot-library__chevron" />
      </a>
    );
  }

  function row(item: LibraryItem) {
    const isPinned = () => pinned(item);
    return (
      <li class="bot-library__row">
        {item.kind === "page" ? pageRow(item.page) : fileRow(item.file)}
        <button
          class={`bot-library__pin${isPinned() ? " is-pinned" : ""}`}
          type="button"
          aria-pressed={isPinned() ? "true" : "false"}
          aria-label={t(isPinned() ? "bot.library.unpin" : "bot.library.pin", {
            name: itemName(item),
          })}
          data-pin-key={itemKey(item)}
          onClick={(event) => togglePin(item, event.currentTarget)}
        >
          <Icon name="pin" size="sm" />
        </button>
      </li>
    );
  }

  return (
    <>
      <div class="bot-library" ref={root}>
        <SegmentedControl<LibraryFilter>
          class="bot-library__filters"
          label={t("bot.library.filters")}
          value={filter()}
          items={LIBRARY_FILTERS.map((value) => ({
            value,
            label: t(`bot.library.filter.${value}`),
          }))}
          onChange={setFilter}
        />

        <Show
          when={answer()}
          fallback={
            <Show
              when={status() === "failed"}
              fallback={
                <p class="rows__empty" role="status">
                  {t("bot.library.loading")}
                </p>
              }
            >
              <div class="bot-library__state" role="alert">
                <p>{error() ?? t("bot.library.failed")}</p>
                <button class="btn btn--quiet" type="button" onClick={() => void load()}>
                  {t("bot.library.retry")}
                </button>
              </div>
            </Show>
          }
        >
          <Show when={error()}>
            {(reason) => (
              <div class="banner banner--error bot-library__error" role="alert">
                <span>{reason()}</span>
                <button class="bot-library__retry" type="button" onClick={() => void load()}>
                  {t("bot.library.retry")}
                </button>
              </div>
            )}
          </Show>
          <Show
            when={groups().length > 0}
            fallback={
              <p class="bot-library__empty" role="status">
                {t(filter() === "all" ? "bot.library.empty" : "bot.library.empty.filter")}
              </p>
            }
          >
            <For each={groups()}>
              {(group) => (
                <section class="bot-library__group" aria-label={t(`bot.library.group.${group.id}`)}>
                  <h2 class="bot-library__group-title">{t(`bot.library.group.${group.id}`)}</h2>
                  <ul class="bot-library__rows">
                    <For each={group.items}>{(item) => row(item)}</For>
                  </ul>
                </section>
              )}
            </For>
          </Show>
        </Show>
      </div>
      {/* Keep the whole list inert while its rows refresh under the viewer. */}
      <Show when={openPage()}>
        {(id) => (
          <PageViewer
            page={id()}
            commands={props.commands}
            account={props.account}
            users={props.users}
            boards={props.boards}
            pageEvents={props.pageEvents}
            onClose={() => closePage(id())}
          />
        )}
      </Show>
    </>
  );
}
