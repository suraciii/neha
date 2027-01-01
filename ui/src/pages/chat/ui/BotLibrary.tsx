// A Bot's Library: the Pages it hosts and the Files it delivered in Chats the
// reader may read, narrowed by kind, found by name, and grouped by when the
// Space last reported them. A pin is the reader's own choice, and the Space
// keeps it, so it follows the reader to every device.

import {
  createEffect,
  createMemo,
  createSignal,
  For,
  Loading,
  onCleanup,
  onSettled,
  Show,
  untrack,
} from "solid-js";
import {
  contextMenuAnchor,
  desktopFiles,
  downloadFileInBrowser,
  FileLightbox,
  type FileLightboxImage,
  type FileMenuAction,
  fileMenuActions,
  fileReaderKind,
  fileThumbUrl,
  isSafeRasterImage,
  PdfPreview,
  previewLabelKey,
  targetKeepsNativeImageMenu,
} from "@/entities/file";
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
import { formatBytes } from "@/shared/api";
import { openSpaceFileInDesktop, saveSpaceFileAsInDesktop } from "@/shared/desktop";
import { locale, t } from "@/shared/i18n";
import { messageFor } from "@/shared/lib/errors";
import { dayLabel, timeOfDay } from "@/shared/lib/format";
import { isContextMenuKey, shouldYieldToNativeContextMenu } from "@/shared/lib/interaction";
import { downloadPageHtml, stepHistoryBackBounded } from "@/shared/lib/navigation";
import Banner from "@/shared/ui/Banner";
import EmptyState from "@/shared/ui/EmptyState";
import Icon from "@/shared/ui/Icon";
import IconButton from "@/shared/ui/IconButton";
import { MenuItem, MenuPanel, MenuSeparator } from "@/shared/ui/Menu";
import SearchInput from "@/shared/ui/SearchInput";
import SegmentedControl from "@/shared/ui/SegmentedControl";
import { TooltipPopover, useTooltip } from "@/shared/ui/Tooltip";
import PageViewer from "@/widgets/page-viewer";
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
  pinKey,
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

type LibraryStatus = "loading" | "ready" | "failed";

type FileItem = Extract<LibraryItem, { kind: "file" }>;
type PageItem = Extract<LibraryItem, { kind: "page" }>;

function LibraryActionButton(props: {
  class: string;
  label: string;
  disabled?: boolean;
  "data-library-preview"?: string;
  "data-native-image-menu"?: string;
  "data-library-locate"?: string;
  onClick: (event: MouseEvent & { currentTarget: HTMLButtonElement }) => void;
  children: import("@solidjs/web").JSX.Element;
}) {
  const [anchor, setAnchor] = createSignal<HTMLButtonElement>();
  const tip = useTooltip({
    content: () => props.label,
    anchor,
    disabled: () => Boolean(props.disabled),
    describe: () => false,
    keyboardFocusOnly: true,
  });

  return (
    <>
      <button
        ref={setAnchor}
        class={props.class}
        type="button"
        data-library-preview={props["data-library-preview"]}
        data-native-image-menu={props["data-native-image-menu"]}
        data-library-locate={props["data-library-locate"]}
        aria-label={props.label}
        disabled={props.disabled}
        onMouseEnter={tip.onMouseEnter}
        onMouseLeave={tip.onMouseLeave}
        onPointerDown={tip.onPointerDown}
        onFocus={tip.onFocusIn}
        onBlur={tip.onFocusOut}
        onClick={props.onClick}
      >
        {props.children}
      </button>
      <TooltipPopover
        anchor={anchor()}
        open={tip.open()}
        tooltipId={tip.tooltipId}
        content={props.label}
        onClose={tip.hide}
      />
    </>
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
  // The one row menu open over the Library, its anchor and pointer landing,
  // and the reader's in-app preview of an image row or of a row the document
  // reader opens (a PDF, or an Office document the Space converts).
  const [rowMenu, setRowMenu] = createSignal<{
    key: string;
    anchor: HTMLElement;
    point: { x: number; y: number } | null;
  } | null>(null);
  const [lightbox, setLightbox] = createSignal<{
    images: FileLightboxImage[];
    index: number;
  } | null>(null);
  const [readerPreview, setReaderPreview] = createSignal<{
    id: string;
    name: string;
    kind: "pdf" | "document";
  } | null>(null);
  // An image whose thumbnail could not paint shows the quiet glyph instead;
  // the row's preview still opens the lightbox's own fallback.
  const [brokenThumbs, setBrokenThumbs] = createSignal<Record<string, boolean>>({});
  // A refused Page export is shown in the Library's own error line, never
  // swallowed.
  const [pageError, setPageError] = createSignal<string | null>(null);
  const [exportingPage, setExportingPage] = createSignal<string | null>(null);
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
  let cancelPendingBack: (() => void) | null = null;
  // Where the row's pin control lives after a pin moves its row to another
  // group, so a keyboard's focus follows the same item.
  let root: HTMLDivElement | undefined;

  function abortPendingBack() {
    const cancel = cancelPendingBack;
    cancelPendingBack = null;
    cancel?.();
  }

  onCleanup(() => {
    disposed = true;
    abortPendingBack();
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
        abortPendingBack();
        actionGeneration += 1;
        setOpenPage(null);
        setAnswer(null);
        setFilter("all");
        setQuery("");
        setFileNotice(null);
        setBusyFile(null);
        setPins(new Set<string>());
        setPinError(null);
        setRowMenu(null);
        setLightbox(null);
        setReaderPreview(null);
        setBrokenThumbs({});
        setPageError(null);
        setExportingPage(null);
      }
      void load(bot, commands);
    },
  );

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
      // The controls disappear with the last item. Don't leave a hidden
      // filter that would exclude the next delivery.
      if (!hasItems(next)) {
        setFilter("all");
        setQuery("");
      }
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
  const hasItems = (current = answer()) =>
    current !== null && (current.pages.length > 0 || current.files.length > 0);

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

  function fileItem(file: FileSummary): FileItem {
    return { kind: "file", id: file.id, file };
  }

  function pageItem(page: PageSummary): PageItem {
    return { kind: "page", id: page.id, page };
  }

  function previewKind(file: FileSummary): "image" | "pdf" | "document" | null {
    if (isSafeRasterImage(file.media_type)) return "image";
    return fileReaderKind(file.media_type, file.name);
  }

  // A row preview opens the Client's reader, never the desktop shell's dialog:
  // the trigger keeps focus so the dialog returns to the control that opened
  // it.
  function openPreview(file: FileSummary, trigger?: HTMLElement) {
    trigger?.focus();
    const kind = previewKind(file);
    if (kind === "image") {
      const images: FileLightboxImage[] = [];
      for (const group of groups()) {
        for (const item of group.items) {
          if (item.kind === "file" && isSafeRasterImage(item.file.media_type)) {
            images.push({ id: item.file.id, name: item.file.name });
          }
        }
      }
      const list = images.length > 0 ? images : [{ id: file.id, name: file.name }];
      const index = Math.max(
        0,
        list.findIndex((image) => image.id === file.id),
      );
      setLightbox({ images: list, index });
    } else if (kind !== null) setReaderPreview({ id: file.id, name: file.name, kind });
  }

  function locateOf(item: LibraryItem): LibraryOrigin | null {
    return props.onLocate ? resolveLibraryOrigin(item, props.chatId, props.messages ?? []) : null;
  }

  // The File row's menu shares every handler with the visible controls: the
  // shell open/save lock, the browser download route, the row's preview, the
  // locate entry, and the Library's pin. A browser keeps its own menu on a
  // safe raster image row.
  function fileRowMenu(item: FileItem, anchor: HTMLElement): FileMenuAction[] {
    const file = item.file;
    const desktop = desktopFiles();
    const name = file.name;
    const kind = previewKind(file);
    const origin = locateOf(item);
    return fileMenuActions({
      name,
      desktop,
      busy: busyFile() !== null,
      preview: kind
        ? {
            kind,
            onSelect: () => {
              openPreview(file, anchor);
            },
          }
        : null,
      open: desktop ? () => void openFile(file) : null,
      save: desktop ? () => void saveFileAs(file) : null,
      download: desktop ? null : () => downloadFileInBrowser(file.id, name),
      locate: origin
        ? {
            label: t("bot.library.locateShort"),
            ariaLabel: t("bot.library.locate", { name }),
            onSelect: () => props.onLocate?.(origin),
          }
        : null,
      pin: {
        label: t(pinned(item) ? "bot.library.unpinShort" : "bot.library.pinShort"),
        ariaLabel: t(pinned(item) ? "bot.library.unpin" : "bot.library.pin", { name }),
        onToggle: () => {
          void togglePin(item, anchor);
        },
      },
    });
  }

  // The Page row's menu keeps to the quiet actions: open, export HTML, locate
  // in the loaded conversation, and pin. Printing, renaming, and sharing stay
  // in the Page viewer.
  function pageRowMenu(item: PageItem, anchor: HTMLElement): FileMenuAction[] {
    const page = item.page;
    const origin = locateOf(item);
    return [
      {
        id: "open",
        label: t("file.open"),
        icon: "presentation",
        onSelect: () => showPage(page.id),
      },
      {
        id: "export",
        label: t("page.export.download"),
        icon: "download",
        disabled: exportingPage() !== null,
        onSelect: () => void exportPage(page),
      },
      ...(origin
        ? [
            {
              id: "locate" as const,
              label: t("bot.library.locateShort"),
              ariaLabel: t("bot.library.locate", { name: page.title }),
              icon: "message" as const,
              onSelect: () => props.onLocate?.(origin),
            },
          ]
        : []),
      {
        id: "pin",
        label: t(pinned(item) ? "bot.library.unpinShort" : "bot.library.pinShort"),
        ariaLabel: t(pinned(item) ? "bot.library.unpin" : "bot.library.pin", { name: page.title }),
        icon: "pin",
        onSelect: () => {
          void togglePin(item, anchor);
        },
      },
    ];
  }

  async function exportPage(page: PageSummary): Promise<void> {
    if (exportingPage() !== null) return;
    const bot = props.bot.id;
    setPageError(null);
    setExportingPage(page.id);
    try {
      await downloadPageHtml(page.id, page.current_version, page.title);
    } catch {
      if (!disposed && props.bot.id === bot) setPageError(t("page.export.download.failed"));
    } finally {
      if (!disposed && props.bot.id === bot) setExportingPage(null);
    }
  }

  function openRowMenu(
    item: LibraryItem,
    root: HTMLElement,
    target: EventTarget | null,
    point: { x: number; y: number } | null,
  ): boolean {
    const anchor = contextMenuAnchor(root, target);
    if (item.kind === "file") {
      if (targetKeepsNativeImageMenu(target, item.file.media_type, desktopFiles())) return false;
      if (fileRowMenu(item, anchor).length < 2) return false;
    }
    setPageError(null);
    setRowMenu({ key: itemKey(item), anchor, point });
    return true;
  }

  function onRowContextMenu(item: LibraryItem, event: MouseEvent) {
    const root = event.currentTarget;
    if (!(root instanceof HTMLElement)) return;
    if (shouldYieldToNativeContextMenu(event, { allowInsideLink: root.matches("a[href]") })) {
      return;
    }
    if (!openRowMenu(item, root, event.target, { x: event.clientX, y: event.clientY })) return;
    event.preventDefault();
  }

  function onRowKeyDown(item: LibraryItem, event: KeyboardEvent) {
    const root = event.currentTarget;
    if (!(root instanceof HTMLElement)) return;
    if (!isContextMenuKey(event)) return;
    if (!openRowMenu(item, root, event.target, null)) return;
    event.preventDefault();
  }

  // The menu resolves its row from the items currently offered, so a pin, a
  // filter, or a Bot switch that removes the row closes the menu with it.
  const menuItem = (): LibraryItem | null => {
    const menu = rowMenu();
    if (menu === null) return null;
    return items().find((known) => itemKey(known) === menu.key) ?? null;
  };

  const menuActions = (): FileMenuAction[] => {
    const menu = rowMenu();
    const item = menuItem();
    if (menu === null || item === null) return [];
    if (item.kind === "file") return fileRowMenu(item, menu.anchor);
    return pageRowMenu(item, menu.anchor);
  };

  const menuLabel = (): string => {
    const item = menuItem();
    return t("notify.rowMenu", { name: item === null ? "" : itemName(item) });
  };

  createEffect(
    () => [rowMenu(), menuItem()] as const,
    ([menu, item]) => {
      if (menu !== null && item === null) setRowMenu(null);
    },
  );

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
    abortPendingBack();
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

  function restorePageFocus(id: string) {
    queueMicrotask(() => {
      if (!root?.isConnected) return;
      const row = [...root.querySelectorAll<HTMLButtonElement>("[data-library-page]")].find(
        (button) => button.dataset.libraryPage === id,
      );
      const tab = root.closest('[role="tabpanel"]')?.getAttribute("aria-labelledby");
      (row ?? (tab ? document.getElementById(tab) : null))?.focus();
    });
  }

  // A refresh can replace or remove the row while its Page covers the Library.
  function closePage(id: string): void | Promise<void> {
    if (recordedPage() === id) {
      abortPendingBack();
      return new Promise<void>((resolve) => {
        const handle = stepHistoryBackBounded(
          () => {
            cancelPendingBack = null;
            if (disposed) {
              resolve();
              return;
            }
            // A restored tab at the start of its history can step nowhere:
            // history.back() leaves the entry in place and fires no popstate.
            if (recordedPage() === id) {
              history.replaceState({ ...(history.state ?? {}), libraryPage: null }, "");
            }
            setOpenPage(null);
            restorePageFocus(id);
            resolve();
          },
          {
            onPopState: () => {
              cancelPendingBack = null;
              resolve();
            },
          },
        );
        cancelPendingBack = () => {
          handle.cancel();
          resolve();
        };
      });
    }
    setOpenPage(null);
    restorePageFocus(id);
  }

  function pageRow(page: PageSummary) {
    const shared = page.owner !== props.account.id;
    const item = pageItem(page);
    return (
      <button
        class="bot-library__item"
        type="button"
        data-library-page={page.id}
        aria-label={t("page.card.open", { title: page.title })}
        aria-keyshortcuts="ContextMenu Shift+F10"
        onClick={() => {
          setRowMenu(null);
          showPage(page.id);
        }}
        onContextMenu={(event) => onRowContextMenu(item, event)}
        onKeyDown={(event) => onRowKeyDown(item, event)}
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
    const item = fileItem(file);
    if (desktopFiles()) {
      return (
        // biome-ignore lint/a11y/noStaticElementInteractions: the row's own Open and Save buttons hold focus and keyboard access; the row only catches the right-click and menu key as an accelerator.
        <div
          class="bot-library__item"
          data-library-file={file.id}
          onContextMenu={(event) => onRowContextMenu(item, event)}
          onKeyDown={(event) => onRowKeyDown(item, event)}
        >
          <button
            class="bot-library__open"
            type="button"
            aria-label={t("file.openNamed", { name: file.name })}
            aria-keyshortcuts="ContextMenu Shift+F10"
            disabled={busyFile() !== null}
            onClick={() => {
              setRowMenu(null);
              void openFile(file);
            }}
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
          <LibraryActionButton
            class="bot-library__save"
            label={t("file.saveAsNamed", { name: file.name })}
            disabled={busyFile() !== null}
            onClick={() => void saveFileAs(file)}
          >
            <Icon name="download" size="sm" />
          </LibraryActionButton>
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
        aria-keyshortcuts="ContextMenu Shift+F10"
        onClick={() => setRowMenu(null)}
        onContextMenu={(event) => onRowContextMenu(item, event)}
        onKeyDown={(event) => onRowKeyDown(item, event)}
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
    // An accessor so the JSX below reads it in a tracking scope: the Space's
    // answer about Office previews is read there, and the row follows it.
    const kind = () => (item.kind === "file" ? previewKind(item.file) : null);
    const previewLabel = () => {
      const current = kind();
      return current === null ? "" : t(previewLabelKey(current), { name: itemName(item) });
    };
    return (
      <li class="bot-library__row">
        {item.kind === "page" ? pageRow(item.page) : fileRow(item.file)}
        {item.kind === "file" && kind() !== null ? (
          <LibraryActionButton
            class={`bot-library__preview bot-library__preview--${kind()}`}
            data-library-preview={`file:${item.id}`}
            data-native-image-menu={kind() === "image" ? "" : undefined}
            label={previewLabel()}
            onClick={(event) => openPreview(item.file, event.currentTarget)}
          >
            <Show
              when={kind() === "image" && brokenThumbs()[item.id] !== true}
              fallback={<Icon name="eye" size="sm" />}
            >
              <img
                class="bot-library__thumb"
                src={fileThumbUrl(item.id, "sm")}
                alt=""
                loading="lazy"
                decoding="async"
                onError={() => setBrokenThumbs((current) => ({ ...current, [item.id]: true }))}
              />
            </Show>
          </LibraryActionButton>
        ) : null}
        <Show
          when={
            props.onLocate ? resolveLibraryOrigin(item, props.chatId, props.messages ?? []) : null
          }
        >
          {(origin) => (
            <LibraryActionButton
              class="bot-library__locate"
              data-library-locate={`${item.kind}:${item.id}`}
              label={t("bot.library.locate", { name: itemName(item) })}
              onClick={() => props.onLocate?.(origin())}
            >
              <Icon name="message" size="sm" />
            </LibraryActionButton>
          )}
        </Show>
        <IconButton
          class={`bot-library__pin${isPinned() ? " is-pinned" : ""}`}
          icon="pin"
          ariaPressed={isPinned()}
          label={t(isPinned() ? "bot.library.unpin" : "bot.library.pin", {
            name: itemName(item),
          })}
          data-pin-key={itemKey(item)}
          onClick={(event) => void togglePin(item, event.currentTarget)}
        />
      </li>
    );
  }

  return (
    <>
      <div class="bot-library" ref={root}>
        <Show when={hasItems()}>
          <div class="bot-library__tools">
            <SearchInput
              class="bot-library__search"
              size="sm"
              ariaLabel={t("bot.library.search")}
              placeholder={t("bot.library.search")}
              value={query()}
              onInput={setQuery}
            />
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
        </Show>
        <Show when={fileNotice()}>
          <Banner tone="info">{fileNotice()}</Banner>
        </Show>
        <Show when={pinError()}>{(said) => <Banner tone="error">{said()}</Banner>}</Show>
        <Show when={pageError()}>{(said) => <Banner tone="error">{said()}</Banner>}</Show>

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
            when={hasItems()}
            fallback={
              <Show when={!error()}>
                <EmptyState
                  class="bot-library__empty"
                  live
                  size="lg"
                  icon="folder"
                  title={t("bot.library.empty", { name: props.bot.name })}
                />
              </Show>
            }
          >
            <Show
              when={groups().length > 0}
              fallback={
                <p class="bot-library__no-match" role="status">
                  {t(
                    query().trim() !== "" ? "bot.library.empty.search" : "bot.library.empty.filter",
                  )}
                </p>
              }
            >
              <For each={groups()}>
                {(group) => (
                  <section
                    class="bot-library__group"
                    aria-label={t(`bot.library.group.${group.id}`)}
                  >
                    <h2 class="bot-library__group-title">{t(`bot.library.group.${group.id}`)}</h2>
                    <ul class="bot-library__rows">
                      <For each={group.items}>{(item) => row(item)}</For>
                    </ul>
                  </section>
                )}
              </For>
            </Show>
          </Show>
        </Show>
      </div>
      {/* Keep the whole list inert while its rows refresh under the viewer. */}
      <Show when={openPage()}>
        {(id) => (
          <Loading fallback={null}>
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
              switchPageInPlace={false}
              onClose={() => closePage(id())}
            />
          </Loading>
        )}
      </Show>
      <MenuPanel
        anchor={rowMenu()?.anchor}
        point={rowMenu()?.point ?? null}
        open={rowMenu() !== null && menuItem() !== null}
        label={menuLabel()}
        onClose={() => setRowMenu(null)}
        align="start"
        minWidth={200}
        maxWidth={280}
      >
        <For each={menuActions()}>
          {(action) => (
            <>
              <Show when={action.separatorBefore === true}>
                <MenuSeparator />
              </Show>
              <MenuItem
                label={action.label}
                ariaLabel={action.ariaLabel}
                icon={action.icon}
                danger={action.danger}
                disabled={action.disabled}
                data-row-menu-action={action.id}
                onSelect={action.onSelect}
              />
            </>
          )}
        </For>
      </MenuPanel>
      <Show when={lightbox()} keyed>
        {(current) => (
          <FileLightbox
            images={current.images}
            index={current.index}
            onClose={() => setLightbox(null)}
          />
        )}
      </Show>
      <Show when={readerPreview()}>
        {(current) => (
          <PdfPreview
            id={current().id}
            name={current().name}
            document={current().kind === "document"}
            onClose={() => setReaderPreview(null)}
          />
        )}
      </Show>
    </>
  );
}
