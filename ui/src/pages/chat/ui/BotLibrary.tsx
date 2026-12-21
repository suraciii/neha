// A Bot's Library: the Pages it hosts and the Files it delivered in Chats the
// reader may read, narrowed by kind, found by name, and grouped by when the
// Space last reported them. A pin is the reader's own choice, and the Space
// keeps it, so it follows the reader to every device.

import {
  createEffect,
  createMemo,
  createSignal,
  For,
  onCleanup,
  onSettled,
  Show,
  untrack,
} from "solid-js";
import type {
  Account,
  BoardView,
  Bot,
  Commands,
  FileSummary,
  Group,
  Message,
  PageLibraryView,
  PageSummary,
  User,
} from "@/shared/api";
import { ApiError, formatBytes, ProtocolError } from "@/shared/api";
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
import SearchInput from "@/shared/ui/SearchInput";
import SegmentedControl from "@/shared/ui/SegmentedControl";
import "./BotLibrary.css";
import {
  clearLegacyPins,
  fileDownloadUrl,
  filterLibrary,
  groupLibrary,
  itemKey,
  itemName,
  LIBRARY_FILTERS,
  type LibraryFilter,
  type LibraryItem,
  libraryItems,
  pinKey,
  pinOfKey,
  pinStorageKey,
  readLegacyPins,
  searchLibrary,
} from "../model/library";
import { type LibraryOrigin, resolveLibraryOrigin } from "../model/libraryOrigin";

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
  // The Groups the reader can see, so a Group Page names and restores its
  // source Group in the Page viewer.
  groups?: Group[];
  boards: BoardView[];
  commands: Commands;
  // Move when the record reports a Page or File change, so the open Library
  // reads its answer again rather than polling.
  pageEvents: number;
  fileEvents: number;
  // The single Chat on screen and its loaded authoritative Messages. A row
  // offers its locate entry only when one of those Messages carries the exact
  // File id or Page Card; without them the Library keeps its own actions.
  chatId?: string | null;
  messages?: readonly Message[];
  onLocate?: (origin: LibraryOrigin) => void;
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

// A refused pin is final when the item is gone or the scope is full. A closed
// connection, timeout, or server failure keeps the legacy entry for the next
// open instead of silently dropping it.
function definitivePinRefusal(reason: unknown): boolean {
  if (reason instanceof ProtocolError) {
    return (
      reason.certain &&
      (reason.code === "not_found" ||
        reason.code === "invalid_argument" ||
        reason.code === "conflict")
    );
  }
  return (
    reason instanceof ApiError &&
    reason.status >= 400 &&
    reason.status < 500 &&
    reason.status !== 408 &&
    reason.status !== 429
  );
}

export default function BotLibrary(props: BotLibraryProps) {
  const [openPage, setOpenPage] = createSignal<string | null>(null);
  const [answer, setAnswer] = createSignal<PageLibraryView | null>(null);
  const [status, setStatus] = createSignal<LibraryStatus>("loading");
  const [error, setError] = createSignal<string | null>(null);
  const [filter, setFilter] = createSignal<LibraryFilter>("all");
  const [query, setQuery] = createSignal("");
  // The reader's pins as the Space last named them, by item key. A toggle
  // shows at once and the Space confirms it; a refusal puts the row back.
  const [pins, setPins] = createSignal<ReadonlySet<string>>(new Set());
  const [pinError, setPinError] = createSignal<string | null>(null);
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
  // own rows. The first effect run is also what carries an earlier build's
  // browser pins over to the Space.
  let shownBot: string | null = null;
  // Pin writes in flight. While one is, a read that lands keeps the optimistic
  // pins rather than answering about the state before the write. Each write
  // belongs to the Bot it names: a switch to another Bot reads its own pins
  // while the previous Bot's write is still on its way.
  const pinWrites = new Map<string, number>();
  let disposed = false;
  // Where the row's pin control lives after a pin moves its row to another
  // group, so a keyboard's focus follows the same item.
  let root: HTMLDivElement | undefined;

  onCleanup(() => {
    disposed = true;
    generation += 1;
    actionGeneration += 1;
  });

  createEffect(
    () => ({
      bot: props.bot.id,
      account: props.account.id,
      pages: props.pageEvents,
      files: props.fileEvents,
      commands: props.commands,
    }),
    ({ bot, account, commands }) => {
      if (bot !== shownBot) {
        shownBot = bot;
        actionGeneration += 1;
        setOpenPage(null);
        setAnswer(null);
        setFilter("all");
        setQuery("");
        setFileNotice(null);
        setBusyFile(null);
        setPins(new Set<string>());
        setPinError(null);
        // The carry-over runs beside the first read, so the rows land as soon
        // as ever; a read that answered before the Space received the pins is
        // repeated, and then names them.
        void carryOverLegacyPins(bot, commands, account).then((carried) => {
          if (carried && shownBot === bot && !disposed) void load(bot, commands);
        });
      }
      void load(bot, commands);
    },
  );

  // An earlier build kept the reader's pins in this browser alone. The first
  // open of each Bot hands them to the Space once and forgets the local copy,
  // silently: a pin the Space refuses (an item it no longer lists) is simply
  // not carried over, and nothing here ever interrupts the reader. Answers
  // whether the browser kept anything to carry over.
  async function carryOverLegacyPins(
    bot: string,
    commands: Commands,
    account: string,
  ): Promise<boolean> {
    const key = pinStorageKey(account, bot);
    const legacy = readLegacyPins(key);
    if (legacy === null) return false;
    let complete = true;
    for (const entry of legacy) {
      if (disposed) return false;
      const pin = pinOfKey(entry);
      if (pin === null) continue;
      try {
        await commands.command("library_pin_set", { scope: bot, ...pin, pinned: true });
      } catch (reason) {
        // A refused item is not carried over, but a transient transport or
        // Space failure must keep the local copy for the next open to retry.
        if (!definitivePinRefusal(reason)) {
          complete = false;
          break;
        }
      }
    }
    if (complete) clearLegacyPins(key);
    return true;
  }

  async function load(bot = props.bot.id, commands = props.commands) {
    if (disposed) return;
    const gen = ++generation;
    // A refresh keeps the rows it shows; only the first read has nothing to
    // draw while it waits. This read is the effect's own decision, not a
    // tracked dependency, so it never starts a read from a read.
    const first = untrack(() => answer() === null);
    if (first) setStatus("loading");
    setError(null);
    try {
      const next = await commands.command("page_library", { bot });
      if (disposed || gen !== generation || next.bot !== bot) return;
      setAnswer(next);
      // An answer from before pins existed names none.
      if ((pinWrites.get(bot) ?? 0) === 0) {
        setPins(new Set((Array.isArray(next.pins) ? next.pins : []).map(pinKey)));
      }
      setStatus("ready");
    } catch (reason) {
      if (disposed || gen !== generation) return;
      setError(messageFor(reason));
      if (first) setStatus("failed");
    }
  }

  const activeFilter = (): LibraryFilter =>
    props.soloLocal && filter() === "shared" ? "all" : filter();
  const filters = () => LIBRARY_FILTERS.filter((value) => !(props.soloLocal && value === "shared"));

  // The items the narrowing and the words both keep.
  const items = createMemo(() =>
    searchLibrary(
      filterLibrary(
        libraryItems(answer()?.pages ?? [], answer()?.files ?? []),
        activeFilter(),
        props.account.id,
      ),
      query(),
    ),
  );

  const groups = createMemo(() => groupLibrary(items(), pins()));
  const hasItems = () => {
    const current = answer();
    return current !== null && (current.pages.length > 0 || current.files.length > 0);
  };

  async function togglePin(item: LibraryItem, target: HTMLElement) {
    if (disposed) return;
    const key = itemKey(item);
    const hadFocus = document.activeElement === target;
    const before = pins();
    const wasPinned = before.has(key);
    const next = new Set(before);
    if (wasPinned) next.delete(key);
    else next.add(key);
    const bot = props.bot.id;
    // The row moves to another group at once; the keyboard follows the same
    // pin, and follows it back if the Space refuses.
    const followPin = () => {
      if (!hadFocus) return;
      queueMicrotask(() => {
        root?.querySelector<HTMLElement>(`[data-pin-key="${key}"]`)?.focus();
      });
    };
    setPins(next);
    setPinError(null);
    followPin();
    pinWrites.set(bot, (pinWrites.get(bot) ?? 0) + 1);
    try {
      await props.commands.command("library_pin_set", {
        scope: bot,
        item_kind: item.kind,
        item_id: item.id,
        pinned: !wasPinned,
      });
    } catch (reason) {
      // The Space keeps the pin, so its refusal puts the row back where it was.
      if (!disposed && props.bot.id === bot) {
        setPins((current) => {
          const next = new Set(current);
          if (next.has(key) === !wasPinned) {
            if (wasPinned) next.add(key);
            else next.delete(key);
          }
          return next;
        });
        setPinError(messageFor(reason));
        followPin();
      }
    } finally {
      const remaining = (pinWrites.get(bot) ?? 1) - 1;
      if (remaining <= 0) pinWrites.delete(bot);
      else pinWrites.set(bot, remaining);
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
    if (disposed || !desktopFiles() || busyFile() !== null) return;
    const generation = ++actionGeneration;
    setBusyFile(file.id);
    setFileNotice(null);
    try {
      const answer = await openSpaceFileInDesktop(file.id, file.name);
      if (disposed || generation !== actionGeneration) return;
      if (answer.ok === false) {
        setFileNotice(
          answer.error ? t("file.openFailed", { error: answer.error }) : t("file.unavailable"),
        );
      } else if (answer.revealed) {
        setFileNotice(t("file.revealed"));
      }
    } finally {
      if (!disposed && generation === actionGeneration) setBusyFile(null);
    }
  }

  async function saveFileAs(file: FileSummary) {
    if (disposed || !desktopFiles() || busyFile() !== null) return;
    const generation = ++actionGeneration;
    setBusyFile(file.id);
    setFileNotice(null);
    try {
      const answer = await saveSpaceFileAsInDesktop(file.id, file.name);
      if (disposed || generation !== actionGeneration) return;
      if (answer.ok === false && !answer.canceled) {
        setFileNotice(
          answer.error ? t("file.saveFailed", { error: answer.error }) : t("file.unavailable"),
        );
      }
    } finally {
      if (!disposed && generation === actionGeneration) setBusyFile(null);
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
        <Show
          when={
            props.onLocate ? resolveLibraryOrigin(item, props.chatId, props.messages ?? []) : null
          }
        >
          {(origin) => (
            <button
              class="bot-library__locate"
              type="button"
              data-library-locate={`${item.kind}:${item.id}`}
              aria-label={t("bot.library.locate", { name: itemName(item) })}
              title={t("bot.library.locate", { name: itemName(item) })}
              onClick={() => props.onLocate?.(origin())}
            >
              <Icon name="message" size="sm" />
            </button>
          )}
        </Show>
        <button
          class={`bot-library__pin${isPinned() ? " is-pinned" : ""}`}
          type="button"
          aria-pressed={isPinned() ? "true" : "false"}
          aria-label={t(isPinned() ? "bot.library.unpin" : "bot.library.pin", {
            name: itemName(item),
          })}
          data-pin-key={itemKey(item)}
          onClick={(event) => void togglePin(item, event.currentTarget)}
        >
          <Icon name="pin" size="sm" />
        </button>
      </li>
    );
  }

  return (
    <>
      <div class="bot-library" ref={root}>
        <div class="bot-library__tools">
          <Show when={hasItems()}>
            <SearchInput
              class="bot-library__search"
              size="sm"
              ariaLabel={t("bot.library.search")}
              placeholder={t("bot.library.search")}
              value={query()}
              onInput={setQuery}
            />
          </Show>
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
        </div>
        <Show when={fileNotice()}>
          <Banner tone="info">{fileNotice()}</Banner>
        </Show>
        <Show when={pinError()}>{(said) => <Banner tone="error">{said()}</Banner>}</Show>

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
                {t(
                  query().trim() !== ""
                    ? "bot.library.empty.search"
                    : activeFilter() === "all"
                      ? "bot.library.empty"
                      : "bot.library.empty.filter",
                )}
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
            groups={props.groups ?? []}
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
