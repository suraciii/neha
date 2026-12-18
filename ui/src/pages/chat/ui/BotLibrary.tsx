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
import {
  openSpaceFileInDesktop,
  saveSpaceFileAsInDesktop,
  spacePageBridge,
} from "@/shared/desktop";
import { locale, t } from "@/shared/i18n";
import { messageFor } from "@/shared/lib/errors";
import { dayLabel, timeOfDay } from "@/shared/lib/format";
import Banner from "@/shared/ui/Banner";
import Icon from "@/shared/ui/Icon";
import PageViewer from "@/shared/ui/PageViewer";
import SegmentedControl from "@/shared/ui/SegmentedControl";
import "./BotLibrary.css";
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
  // A one-person Local Deployment has nobody to share with, so the Shared
  // narrowing is left out and a filter left on it falls back to All.
  soloLocal?: boolean;
  // Whether the Space serves public Pages, so the Page viewer may offer an
  // owner a public read-only link.
  publicPagesEnabled?: boolean;
  account: Account;
  users: User[];
  boards: BoardView[];
  commands: Commands;
  // Move when the record reports a Page or File change, so the open Library
  // reads its answer again rather than polling.
  pageEvents: number;
  fileEvents: number;
}

// Whether this window's desktop shell opens and saves Space files itself. A
// browser keeps the Library's download links.
function desktopFiles(): boolean {
  const bridge = spacePageBridge();
  return (
    typeof bridge?.openSpaceFile === "function" && typeof bridge?.saveSpaceFileAs === "function"
  );
}

type LibraryStatus = "loading" | "ready" | "failed";

export default function BotLibrary(props: BotLibraryProps) {
  const [openPage, setOpenPage] = createSignal<string | null>(null);
  const [answer, setAnswer] = createSignal<PageLibraryView | null>(null);
  const [status, setStatus] = createSignal<LibraryStatus>("loading");
  const [error, setError] = createSignal<string | null>(null);
  const [filter, setFilter] = createSignal<LibraryFilter>("all");
  const [pins, setPins] = createSignal<ReadonlySet<string>>(new Set());
  // What the shell said about the last File action, when it has something to
  // say: a revealed executable, or a failure it could explain.
  const [fileNotice, setFileNotice] = createSignal<string | null>(null);
  // The File whose shell action is in flight. While one runs, its row's
  // controls rest, so a second press cannot stack a second dialog.
  const [busyFile, setBusyFile] = createSignal<string | null>(null);
  // A filter the current Deployment no longer offers falls back to All.
  createEffect(
    () => [props.soloLocal, filter()] as const,
    ([soloLocal, active]) => {
      if (soloLocal && active === "shared") setFilter("all");
    },
  );
  // The newest read this Library asked for. A read that answers about a Bot or
  // a record the Library has moved past is dropped.
  let generation = 0;
  // The File action whose shell answer may still write this Library. A Bot
  // switch bumps it so a late answer cannot unlock or speak for the next Bot.
  let actionGeneration = 0;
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
        actionGeneration += 1;
        setOpenPage(null);
        setAnswer(null);
        setFilter("all");
        setFileNotice(null);
        setBusyFile(null);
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

  const activeFilter = (): LibraryFilter =>
    props.soloLocal && filter() === "shared" ? "all" : filter();
  const filters = () => LIBRARY_FILTERS.filter((value) => !(props.soloLocal && value === "shared"));

  const items = createMemo(() => {
    const current = answer();
    if (current === null) return [];
    return filterLibrary(
      libraryItems(current.pages, current.files),
      activeFilter(),
      props.account.id,
    );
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

  // The shell opens the File, or reveals an executable kind in the file
  // manager instead of running it, saying so in one quiet line. A failure
  // says what went wrong in the shell's own words; a dismissed save dialog
  // leaves the Library as it was.
  async function openFile(file: FileSummary) {
    if (!desktopFiles() || busyFile() !== null) return;
    const generation = ++actionGeneration;
    setBusyFile(file.id);
    setFileNotice(null);
    try {
      const answer = await openSpaceFileInDesktop(file.id, file.name);
      if (generation !== actionGeneration) return;
      if (answer.ok === false) {
        setFileNotice(
          answer.error ? t("file.openFailed", { error: answer.error }) : t("file.unavailable"),
        );
      } else if (answer.revealed) {
        setFileNotice(t("file.revealed"));
      }
    } finally {
      if (generation === actionGeneration) setBusyFile(null);
    }
  }

  async function saveFileAs(file: FileSummary) {
    if (!desktopFiles() || busyFile() !== null) return;
    const generation = ++actionGeneration;
    setBusyFile(file.id);
    setFileNotice(null);
    try {
      const answer = await saveSpaceFileAsInDesktop(file.id, file.name);
      if (generation !== actionGeneration) return;
      if (answer.ok === false && !answer.canceled) {
        setFileNotice(
          answer.error ? t("file.saveFailed", { error: answer.error }) : t("file.unavailable"),
        );
      }
    } finally {
      if (generation === actionGeneration) setBusyFile(null);
    }
  }

  function fileRow(file: FileSummary) {
    if (desktopFiles()) {
      return (
        <div class="bot-library__item" data-library-file={file.id}>
          <button
            class="bot-library__open"
            type="button"
            aria-label={t("file.openNamed", { name: file.name })}
            disabled={busyFile() !== null}
            onClick={() => void openFile(file)}
          >
            <span class="bot-library__glyph">
              <Icon name="file" size="sm" />
            </span>
            <span class="bot-library__text">
              <span class="bot-library__name">{file.name}</span>
              <span class="bot-library__meta">
                <span>{formatBytes(file.size)}</span>
                <span>{`${dayLabel(file.at, locale())} · ${timeOfDay(file.at)}`}</span>
              </span>
            </span>
          </button>
          <button
            class="bot-library__save"
            type="button"
            aria-label={t("file.saveAsNamed", { name: file.name })}
            title={t("file.saveAsNamed", { name: file.name })}
            disabled={busyFile() !== null}
            onClick={() => void saveFileAs(file)}
          >
            <Icon name="download" size="sm" />
          </button>
        </div>
      );
    }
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
          value={activeFilter()}
          items={filters().map((value) => ({
            value,
            label: t(`bot.library.filter.${value}`),
          }))}
          onChange={setFilter}
        />
        <Show when={fileNotice()}>
          <Banner tone="info">{fileNotice()}</Banner>
        </Show>

        {/* `answer` is the read that succeeded. Until one lands, a refusal has
            nothing to sit beside, so it takes the whole surface. */}
        <Show
          when={answer() !== null}
          fallback={
            <Show
              when={status() === "failed"}
              fallback={
                <p class="rows__empty" role="status">
                  {t("bot.library.loading")}
                </p>
              }
            >
              <Banner tone="error" retryLabel={t("bot.library.retry")} onRetry={() => void load()}>
                {error() ?? t("bot.library.failed")}
              </Banner>
            </Show>
          }
        >
          <Show when={error()}>
            {(reason) => (
              <Banner tone="error" retryLabel={t("bot.library.retry")} onRetry={() => void load()}>
                {reason()}
              </Banner>
            )}
          </Show>
          <Show
            when={groups().length > 0}
            fallback={
              <p class="bot-library__empty" role="status">
                {t(activeFilter() === "all" ? "bot.library.empty" : "bot.library.empty.filter")}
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
            soloLocal={props.soloLocal}
            publicPagesEnabled={props.publicPagesEnabled}
            pageEvents={props.pageEvents}
            onClose={() => closePage(id())}
          />
        )}
      </Show>
    </>
  );
}
