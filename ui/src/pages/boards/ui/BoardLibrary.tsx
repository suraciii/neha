import { createEffect, createSignal, For, Loading, onCleanup, Show, untrack } from "solid-js";
import {
  FileCard,
  type FileCardMenuExtras,
  type FileLightboxImage,
  type FileMenuAction,
  isSafeRasterImage,
} from "@/entities/file";
import type {
  Account,
  BoardLibraryResult,
  BoardView,
  Commands,
  FileSummary,
  Group,
  LibraryPageCursor,
  LibraryPinKey,
  PageSummary,
  User,
} from "@/shared/api";
import {
  classifyPayloadTooLarge,
  formatBytes,
  formatOversizedBytes,
  MAX_FILE_BYTES,
  MAX_FILE_LABEL,
  mediaTypeFor,
} from "@/shared/api";
import { ApiError, api } from "@/shared/http";
import { t } from "@/shared/i18n";
import { canDeleteBoardFile, canPostBoard } from "@/shared/lib/domain";
import { dateTimeLabel } from "@/shared/lib/format";
import { isContextMenuKey, shouldYieldToNativeContextMenu } from "@/shared/lib/interaction";
import { downloadPageHtml } from "@/shared/lib/navigation";
import Banner from "@/shared/ui/Banner";
import Button from "@/shared/ui/Button";
import ConfirmDialog from "@/shared/ui/ConfirmDialog";
import EmptyState from "@/shared/ui/EmptyState";
import FilterChip from "@/shared/ui/FilterChip";
import Icon from "@/shared/ui/Icon";
import IconButton from "@/shared/ui/IconButton";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import { MenuItem, MenuPanel, MenuSeparator } from "@/shared/ui/Menu";
import SearchInput from "@/shared/ui/SearchInput";
import { LoadingState } from "@/shared/ui/Spinner";
import PageViewer from "@/widgets/page-viewer";
import { boardCommandError } from "../model/errors";
import { createBoardPageOverlay } from "../model/pageOverlay";
import "./BoardLibrary.css";

type LibraryFilter = "all" | "pages" | "files";

// The Board's bidirectional Library: reference Files uploaded by members and
// Pages or Files delivered by Bots. Writable members can upload Files (button
// or drag-and-drop) and remove their own uploads; Board managers can remove
// any File from the Board Library. A search box narrows the loaded rows by
// name at once, and a pin is the reader's own choice, which the Space keeps
// for them on every device.
interface BoardLibraryProps {
  board: BoardView;
  boards: BoardView[];
  // Every readable Group, so a Page can restore sharing with its source Group.
  groups?: Group[];
  account: Account;
  // A one-person Local Deployment has nobody to share a Page with.
  soloLocal?: boolean;
  // Whether the Space serves public Pages, so the Page viewer may offer an
  // owner a public read-only link.
  publicPagesEnabled?: boolean;
  users: User[];
  commands: Commands;
  events: () => number;
  pageEvents: number;
  // The File a Search result named, highlighted once Library shows it.
  focusFile?: string | null;
  // The Page a Search result named, opened in the viewer once Library has
  // loaded. The request number lets the same Page open again.
  focusPage?: { page: string; request: number } | null;
}

// The same `kind:id` identity the Space names a pin by, so a Page and a File
// that share an identifier stay apart.
function keyOf(kind: LibraryPinKey["item_kind"], id: string): string {
  return `${kind}:${id}`;
}

const EMPTY: BoardLibraryResult = { pages: [], files: [], pins: [] };

export default function BoardLibrary(props: BoardLibraryProps) {
  const [library, setLibrary] = createSignal<BoardLibraryResult>(EMPTY);
  // The cursors the Space named for the next page of regular (unpinned)
  // Pages and Files. Pinned items are always complete in every answer.
  const [nextPagesCursor, setNextPagesCursor] = createSignal<LibraryPageCursor | null>(null);
  const [nextFilesCursor, setNextFilesCursor] = createSignal<string | null>(null);
  const [loadingMore, setLoadingMore] = createSignal<"pages" | "files" | null>(null);
  const [loading, setLoading] = createSignal(true);
  const [error, setError] = createSignal<string | null>(null);
  const [filter, setFilter] = createSignal<LibraryFilter>("all");
  const [query, setQuery] = createSignal("");
  // The reader's pins as the Space last named them. A toggle shows at once
  // and the Space confirms it; a refusal puts the row back.
  const [pins, setPins] = createSignal<ReadonlySet<string>>(new Set());
  const [pinError, setPinError] = createSignal<string | null>(null);
  const [uploading, setUploading] = createSignal(false);
  const [uploadPercent, setUploadPercent] = createSignal<number | null>(null);
  let activeUploadAbort: AbortController | null = null;
  let uploadProgressTimer: ReturnType<typeof setTimeout> | undefined;
  const clearUploadProgress = () => {
    if (uploadProgressTimer !== undefined) {
      clearTimeout(uploadProgressTimer);
      uploadProgressTimer = undefined;
    }
    activeUploadAbort = null;
    setUploadPercent(null);
  };
  const [dragging, setDragging] = createSignal(false);
  const [actionError, setActionError] = createSignal<string | null>(null);
  const [armedFile, setArmedFile] = createSignal<string | null>(null);
  const [deletingFile, setDeletingFile] = createSignal<string | null>(null);
  // The one Page row menu open over the Library, and the File whose removal
  // the reader asked for from that File's own menu. The File menu confirms in
  // the shared dialog rather than inline inside the menu.
  const [pageMenu, setPageMenu] = createSignal<{
    page: string;
    anchor: HTMLElement;
    point: { x: number; y: number } | null;
  } | null>(null);
  const [confirmFile, setConfirmFile] = createSignal<FileSummary | null>(null);
  const [exportingPage, setExportingPage] = createSignal<string | null>(null);
  const pageOverlay = createBoardPageOverlay(() => props.board.board);

  let fileInput: HTMLInputElement | undefined;
  let root: HTMLElement | undefined;
  let generation = 0;
  let uploadGeneration = 0;
  let deleteGeneration = 0;
  let exportGeneration = 0;
  // Pin writes in flight, by the Board they name: a switch to another Board
  // reads its own pins while the previous Board's write is still on its way.
  const pinWrites = new Map<string, number>();
  let dragDepth = 0;
  let scrolledFor: string | null = null;
  let openedFocus: number | null = null;
  let disposed = false;

  onCleanup(() => {
    disposed = true;
    if (uploadProgressTimer !== undefined) {
      clearTimeout(uploadProgressTimer);
      uploadProgressTimer = undefined;
    }
    activeUploadAbort?.abort();
    activeUploadAbort = null;
    generation += 1;
    uploadGeneration += 1;
    deleteGeneration += 1;
    exportGeneration += 1;
  });

  const writable = () => canPostBoard(props.board, props.account) && !props.board.archived;

  async function load(targetBoard = props.board.board, commands = props.commands): Promise<void> {
    const current = ++generation;
    try {
      const answer = await commands.command("board_library", {
        board: targetBoard,
      });
      if (disposed || current !== generation || props.board.board !== targetBoard) return;
      const pages = Array.isArray(answer.pages) ? answer.pages : [];
      const files = Array.isArray(answer.files) ? answer.files : [];
      const listed = Array.isArray(answer.pins) ? answer.pins : [];
      if ((pinWrites.get(targetBoard) ?? 0) === 0) {
        setPins(new Set(listed.map((pin) => keyOf(pin.item_kind, pin.item_id))));
      }
      setLibrary({ pages, files, pins: listed });
      setNextPagesCursor(answer.next_pages_cursor ?? null);
      setNextFilesCursor(answer.next_files_cursor ?? null);
      const armed = untrack(armedFile);
      if (armed !== null && !files.some((known) => known.id === armed)) {
        setArmedFile(null);
      }
      setError(null);
    } catch (reason) {
      if (disposed || current !== generation || props.board.board !== targetBoard) return;
      setError(boardCommandError(reason));
    } finally {
      if (!disposed && current === generation) setLoading(false);
    }
  }

  // Loads the next page of regular Pages. Pinned Pages arrive in every answer;
  // appending by identifier keeps the already shown pinned row in place.
  async function loadMorePages(): Promise<void> {
    const cursor = nextPagesCursor();
    if (cursor === null || loadingMore() !== null) return;
    const targetBoard = props.board.board;
    const current = generation;
    setLoadingMore("pages");
    setActionError(null);
    try {
      const answer = await props.commands.command("board_library", {
        board: targetBoard,
        pages_cursor: cursor,
      });
      if (disposed || current !== generation || props.board.board !== targetBoard) return;
      const more = Array.isArray(answer.pages) ? answer.pages : [];
      const listed = Array.isArray(answer.pins) ? answer.pins : [];
      setLibrary((known) => {
        const seen = new Set(known.pages.map((page) => page.id));
        return {
          ...known,
          pages: [...known.pages, ...more.filter((page) => !seen.has(page.id))],
          pins: listed,
        };
      });
      if ((pinWrites.get(targetBoard) ?? 0) === 0) {
        setPins(new Set(listed.map((pin) => keyOf(pin.item_kind, pin.item_id))));
      }
      setNextPagesCursor(answer.next_pages_cursor ?? null);
    } catch (reason) {
      if (disposed || current !== generation || props.board.board !== targetBoard) return;
      setActionError(boardCommandError(reason));
    } finally {
      if (!disposed && current === generation) setLoadingMore(null);
    }
  }

  // Loads the next page of regular Files, older than the last File shown.
  async function loadMoreFiles(): Promise<void> {
    const cursor = nextFilesCursor();
    if (cursor === null || loadingMore() !== null) return;
    const targetBoard = props.board.board;
    const current = generation;
    setLoadingMore("files");
    setActionError(null);
    try {
      const answer = await props.commands.command("board_library", {
        board: targetBoard,
        files_cursor: cursor,
      });
      if (disposed || current !== generation || props.board.board !== targetBoard) return;
      const more = Array.isArray(answer.files) ? answer.files : [];
      const listed = Array.isArray(answer.pins) ? answer.pins : [];
      setLibrary((known) => {
        const seen = new Set(known.files.map((file) => file.id));
        return {
          ...known,
          files: [...known.files, ...more.filter((file) => !seen.has(file.id))],
          pins: listed,
        };
      });
      if ((pinWrites.get(targetBoard) ?? 0) === 0) {
        setPins(new Set(listed.map((pin) => keyOf(pin.item_kind, pin.item_id))));
      }
      setNextFilesCursor(answer.next_files_cursor ?? null);
    } catch (reason) {
      if (disposed || current !== generation || props.board.board !== targetBoard) return;
      setActionError(boardCommandError(reason));
    } finally {
      if (!disposed && current === generation) setLoadingMore(null);
    }
  }

  // A focus that arrives before or after Library finishes loading scrolls its
  // File into view once the row is in the DOM.
  createEffect(
    () => [props.focusFile ?? null, loading(), library().files] as const,
    ([file, isLoading, currentFiles]) => {
      if (file === null) {
        scrolledFor = null;
        return;
      }
      if (untrack(filter) === "pages") setFilter("all");
      if (isLoading || scrolledFor === file) return;
      if (!currentFiles.some((known) => known.id === file)) return;
      scrolledFor = file;
      queueMicrotask(() => {
        if (disposed) return;
        const rows = document.querySelectorAll<HTMLElement>(".board-library__file");
        const target = Array.from(rows).find((row) => row.dataset.file === file);
        target?.scrollIntoView?.({ block: "nearest" });
      });
    },
  );

  // A Page a Search result named opens in the viewer once Library has
  // loaded, so the viewer's own read lands on a Board that is already showing.
  // Each request is consumed once.
  createEffect(
    () => [props.focusPage, loading()] as const,
    ([focus, isLoading]) => {
      if (focus === null || focus === undefined || isLoading) return;
      if (openedFocus === focus.request) return;
      openedFocus = focus.request;
      queueMicrotask(() => {
        if (!disposed) pageOverlay.open(focus.page);
      });
    },
  );

  // If the Board becomes archived or read-only mid-drag, clear the drop state.
  createEffect(
    () => writable(),
    (canWrite) => {
      if (!canWrite) {
        dragDepth = 0;
        setDragging(false);
      }
    },
  );

  createEffect(
    () => [props.board.board, props.commands, props.events(), props.pageEvents] as const,
    ([board, commands], previous) => {
      if (previous === undefined || previous[0] !== board) {
        uploadGeneration += 1;
        deleteGeneration += 1;
        activeUploadAbort?.abort();
        clearUploadProgress();
        dragDepth = 0;
        scrolledFor = null;
        openedFocus = null;
        setLoading(true);
        setLibrary(EMPTY);
        setNextPagesCursor(null);
        setNextFilesCursor(null);
        setLoadingMore(null);
        setPins(new Set<string>());
        setFilter("all");
        setQuery("");
        setUploading(false);
        setDragging(false);
        setActionError(null);
        setPinError(null);
        setArmedFile(null);
        setDeletingFile(null);
        setPageMenu(null);
        setConfirmFile(null);
        setExportingPage(null);
        exportGeneration += 1;
      }
      void load(board, commands);
    },
  );

  async function uploadFiles(picked: File[]): Promise<void> {
    if (!writable() || uploading() || picked.length === 0) return;
    const targetBoard = props.board.board;
    const op = ++uploadGeneration;
    const abortController = new AbortController();
    activeUploadAbort = abortController;
    setUploading(true);
    setActionError(null);
    let uploadedAny = false;
    let firstError: string | null = null;

    const valid: File[] = [];
    const oversized: File[] = [];
    for (const file of picked) {
      if (file.size > MAX_FILE_BYTES) oversized.push(file);
      else valid.push(file);
    }
    if (oversized.length > 0) {
      const first = oversized[0] as File;
      firstError =
        oversized.length === 1
          ? t("error.fileTooLarge", {
              name: first.name,
              size: formatOversizedBytes(first.size),
              limit: MAX_FILE_LABEL,
            })
          : t("error.filesTooLarge", {
              name: first.name,
              size: formatOversizedBytes(first.size),
              count: oversized.length,
              limit: MAX_FILE_LABEL,
            });
    }

    const totalBytes = valid.reduce((sum, file) => sum + Math.max(1, file.size), 0);
    let completedBytes = 0;
    let latestPercent = 0;
    let revealProgress = false;
    if (valid.length > 0) {
      uploadProgressTimer = setTimeout(() => {
        uploadProgressTimer = undefined;
        revealProgress = true;
        if (!disposed && op === uploadGeneration) setUploadPercent(latestPercent);
      }, 300);
    }

    try {
      for (const file of valid) {
        if (disposed || props.board.board !== targetBoard || op !== uploadGeneration) return;
        if (abortController.signal.aborted) break;
        const fileWeight = Math.max(1, file.size);
        const report = (loadedInFile: number) => {
          const clamped = Math.min(fileWeight, Math.max(0, loadedInFile));
          latestPercent = Math.min(
            100,
            Math.round(((completedBytes + clamped) / totalBytes) * 100),
          );
          if (revealProgress && !disposed && op === uploadGeneration) {
            setUploadPercent(latestPercent);
          }
        };
        try {
          await api.uploadFile(targetBoard, file, file.name, await mediaTypeFor(file), {
            signal: abortController.signal,
            onProgress: ({ loaded, total }) => {
              report(total > 0 ? (loaded / total) * fileWeight : 0);
            },
          });
          completedBytes += fileWeight;
          report(fileWeight);
          uploadedAny = true;
        } catch (reason) {
          if (disposed || props.board.board !== targetBoard || op !== uploadGeneration) return;
          if (
            abortController.signal.aborted ||
            ((reason instanceof DOMException || reason instanceof Error) &&
              reason.name === "AbortError")
          ) {
            break;
          }
          firstError ??=
            reason instanceof ApiError && reason.status === 413
              ? classifyPayloadTooLarge(file.size, reason.code) === "space_limit"
                ? t("error.fileTooLarge", {
                    name: file.name,
                    size: formatOversizedBytes(file.size),
                    limit: MAX_FILE_LABEL,
                  })
                : t("error.fileRejectedByProxy", {
                    name: file.name,
                    size: formatBytes(file.size),
                  })
              : boardCommandError(reason);
        }
      }
      if (disposed || props.board.board !== targetBoard || op !== uploadGeneration) return;
      if (firstError !== null) setActionError(firstError);
      clearUploadProgress();
      if (uploadedAny) await load();
    } finally {
      if (op === uploadGeneration) {
        clearUploadProgress();
        if (!disposed) setUploading(false);
      }
    }
  }

  function onPickFiles(event: Event): void {
    const input = event.currentTarget as HTMLInputElement;
    const picked = Array.from(input.files ?? []);
    input.value = "";
    if (picked.length > 0) void uploadFiles(picked);
  }

  function hasFiles(event: DragEvent): boolean {
    const types = event.dataTransfer?.types;
    return types !== undefined && Array.from(types).includes("Files");
  }

  function onDragEnter(event: DragEvent): void {
    if (!writable() || !hasFiles(event)) return;
    event.preventDefault();
    dragDepth += 1;
    setDragging(true);
  }

  function onDragOver(event: DragEvent): void {
    if (!writable() || !hasFiles(event)) return;
    event.preventDefault();
  }

  function onDragLeave(event: DragEvent): void {
    if (dragDepth === 0) return;
    event.preventDefault();
    dragDepth = Math.max(0, dragDepth - 1);
    if (dragDepth === 0 || !writable()) {
      dragDepth = 0;
      setDragging(false);
    }
  }

  function onDrop(event: DragEvent): void {
    const canWrite = writable();
    dragDepth = 0;
    setDragging(false);
    if (!canWrite) return;
    event.preventDefault();
    const dropped = Array.from(event.dataTransfer?.files ?? []);
    if (dropped.length > 0) void uploadFiles(dropped);
  }

  async function removeFile(file: FileSummary): Promise<boolean> {
    if (deletingFile() !== null) return false;
    const targetBoard = props.board.board;
    const op = ++deleteGeneration;
    setDeletingFile(file.id);
    setActionError(null);
    try {
      await props.commands.command("board_file_delete", {
        board: targetBoard,
        file: file.id,
      });
      if (disposed || props.board.board !== targetBoard || op !== deleteGeneration) return false;
      setArmedFile(null);
      setLibrary((current) => ({
        ...current,
        files: current.files.filter((known) => known.id !== file.id),
      }));
      await load();
      return true;
    } catch (reason) {
      if (disposed || props.board.board !== targetBoard || op !== deleteGeneration) return false;
      setArmedFile(null);
      setActionError(boardCommandError(reason));
      return false;
    } finally {
      if (!disposed && op === deleteGeneration) setDeletingFile(null);
    }
  }

  async function confirmRemove(): Promise<void> {
    const file = confirmFile();
    if (file === null || deletingFile() !== null) return;
    await removeFile(file);
    if (disposed) return;
    setConfirmFile((known) => (known?.id === file.id ? null : known));
  }

  // Whether the words keep a row: the Page title or the File name carries
  // them, whatever the case. Empty words keep every row.
  const needle = () => query().trim().toLowerCase();
  const matches = (text: string) => text.toLowerCase().includes(needle());
  const kindAllows = (kind: "page" | "file") =>
    filter() === "all" ||
    (kind === "page" && filter() === "pages") ||
    (kind === "file" && filter() === "files");
  const pinnedKey = (kind: "page" | "file", id: string) => keyOf(kind, id);
  const isPinned = (kind: "page" | "file", id: string) => pins().has(pinnedKey(kind, id));

  // A pinned item sits in the Pinned group and nowhere else.
  const pinnedPages = () =>
    library().pages.filter(
      (page) => kindAllows("page") && matches(page.title) && isPinned("page", page.id),
    );
  const pinnedFiles = () =>
    library().files.filter(
      (file) => kindAllows("file") && matches(file.name) && isPinned("file", file.id),
    );
  const pages = () =>
    library().pages.filter(
      (page) => kindAllows("page") && matches(page.title) && !isPinned("page", page.id),
    );
  const files = () =>
    library().files.filter(
      (file) => kindAllows("file") && matches(file.name) && !isPinned("file", file.id),
    );
  const hasItems = () => library().pages.length > 0 || library().files.length > 0;
  const hasRows = () =>
    pinnedPages().length + pinnedFiles().length + pages().length + files().length > 0;

  function clearNarrowing() {
    setFilter("all");
    setQuery("");
  }

  // Pins or unpins one item. The row moves at once; the Space confirms it, and
  // a refusal puts it back with the reason.
  async function togglePin(
    kind: LibraryPinKey["item_kind"],
    id: string,
    _name: string,
    target?: HTMLElement,
  ) {
    if (disposed) return;
    const before = pins();
    const wasPinned = isPinned(kind, id);
    const hadFocus = target !== undefined && document.activeElement === target;
    const next = new Set(before);
    if (wasPinned) next.delete(pinnedKey(kind, id));
    else next.add(pinnedKey(kind, id));
    const board = props.board.board;
    // The row moves to another group at once; the keyboard follows the same
    // pin, and follows it back if the Space refuses.
    const followPin = () => {
      if (!hadFocus) return;
      queueMicrotask(() => {
        root?.querySelector<HTMLElement>(`[data-pin-key="${pinnedKey(kind, id)}"]`)?.focus();
      });
    };
    setPins(next);
    setPinError(null);
    followPin();
    pinWrites.set(board, (pinWrites.get(board) ?? 0) + 1);
    try {
      await props.commands.command("library_pin_set", {
        scope: board,
        item_kind: kind,
        item_id: id,
        pinned: !wasPinned,
      });
    } catch (reason) {
      if (disposed || props.board.board !== board) return;
      setPins((current) => {
        const next = new Set(current);
        const key = pinnedKey(kind, id);
        if (next.has(key) === !wasPinned) {
          if (wasPinned) next.add(key);
          else next.delete(key);
        }
        return next;
      });
      setPinError(boardCommandError(reason));
      followPin();
    } finally {
      const remaining = (pinWrites.get(board) ?? 1) - 1;
      if (remaining <= 0) pinWrites.delete(board);
      else pinWrites.set(board, remaining);
    }
  }

  function pinButton(kind: "page" | "file", id: string, name: string) {
    const pinned = () => isPinned(kind, id);
    return (
      <IconButton
        class={`board-library__pin${pinned() ? " is-pinned" : ""}`}
        icon="pin"
        ariaPressed={pinned()}
        label={t(pinned() ? "boards.library.unpin" : "boards.library.pin", { name })}
        data-pin-key={pinnedKey(kind, id)}
        onClick={(event) => void togglePin(kind, id, name, event.currentTarget)}
      />
    );
  }

  // A Page row's menu keeps to open, export HTML, and pin. Printing, renaming,
  // sharing, and deleting stay with the Page viewer, which owns those contexts.
  function pageMenuActions(page: PageSummary, anchor: HTMLElement): FileMenuAction[] {
    const pinned = isPinned("page", page.id);
    return [
      {
        id: "open",
        label: t("file.open"),
        icon: "presentation",
        onSelect: () => pageOverlay.open(page.id, anchor),
      },
      {
        id: "export",
        label: t("page.export.download"),
        icon: "download",
        disabled: exportingPage() !== null,
        onSelect: () => void exportPage(page),
      },
      {
        id: "pin",
        label: t(pinned ? "bot.library.unpinShort" : "bot.library.pinShort"),
        ariaLabel: t(pinned ? "boards.library.unpin" : "boards.library.pin", { name: page.title }),
        icon: "pin",
        onSelect: () => void togglePin("page", page.id, page.title, anchor),
      },
    ];
  }

  // The Page's current HTML as an attachment; a refusal shows in the Library's
  // own error banner instead of disappearing.
  async function exportPage(page: PageSummary): Promise<void> {
    if (exportingPage() !== null) return;
    const board = props.board.board;
    const op = ++exportGeneration;
    setActionError(null);
    setExportingPage(page.id);
    try {
      await downloadPageHtml(page.id, page.current_version, page.title);
    } catch {
      if (!disposed && op === exportGeneration && props.board.board === board) {
        setActionError(t("page.export.download.failed"));
      }
    } finally {
      if (!disposed && op === exportGeneration && props.board.board === board) {
        setExportingPage(null);
      }
    }
  }

  function openPageMenu(
    page: PageSummary,
    anchor: HTMLElement,
    point: { x: number; y: number } | null,
  ) {
    setPageMenu({ page: page.id, anchor, point });
  }

  // The open Page menu resolves its row from the Library's current answer, so
  // a reload or removal while the menu is open closes it with the row.
  const menuPage = (): PageSummary | null => {
    const menu = pageMenu();
    if (menu === null) return null;
    return library().pages.find((known) => known.id === menu.page) ?? null;
  };

  const menuActions = (): FileMenuAction[] => {
    const menu = pageMenu();
    const page = menuPage();
    if (menu === null || page === null) return [];
    return pageMenuActions(page, menu.anchor);
  };

  createEffect(
    () => [pageMenu(), menuPage()] as const,
    ([menu, page]) => {
      if (menu !== null && page === null) setPageMenu(null);
    },
  );

  function pageRow(page: PageSummary) {
    return (
      <li class="board-library__item">
        <button
          class="board-library__row"
          type="button"
          aria-label={t("boards.library.page", { name: page.title })}
          aria-keyshortcuts="ContextMenu Shift+F10"
          onClick={(event) => {
            setPageMenu(null);
            pageOverlay.open(page.id, event.currentTarget);
          }}
          onContextMenu={(event) => {
            const root = event.currentTarget;
            if (shouldYieldToNativeContextMenu(event)) return;
            event.preventDefault();
            openPageMenu(page, root, { x: event.clientX, y: event.clientY });
          }}
          onKeyDown={(event) => {
            if (!isContextMenuKey(event)) return;
            event.preventDefault();
            openPageMenu(page, event.currentTarget, null);
          }}
        >
          <span class="board-library__row-icon" aria-hidden="true">
            <Icon name="presentation" size="sm" />
          </span>
          <span class="board-library__row-text">
            <span class="board-library__row-name">{page.title}</span>
            <span class="board-library__row-meta">
              {t("page.version", { version: page.current_version })}
              <span aria-hidden="true"> · </span>
              {t("boards.library.updated", { when: dateTimeLabel(page.updated) })}
            </span>
          </span>
          <span class="board-library__row-open" aria-hidden="true">
            <span class="board-library__row-open-label">{t("boards.library.open")}</span>
            <Icon name="chevron-right" size="sm" />
          </span>
        </button>
        {pinButton("page", page.id, page.title)}
      </li>
    );
  }

  function fileRow(file: FileSummary) {
    const gallery = (): FileLightboxImage[] =>
      [...pinnedFiles(), ...files()]
        .filter((entry) => isSafeRasterImage(entry.media_type))
        .map((entry) => ({ id: entry.id, name: entry.name }));
    const fileMenu = (): FileCardMenuExtras => {
      const pinned = isPinned("file", file.id);
      const canRemove = canDeleteBoardFile(props.board, props.account, file);
      return {
        pin: {
          label: t(pinned ? "bot.library.unpinShort" : "bot.library.pinShort"),
          ariaLabel: t(pinned ? "boards.library.unpin" : "boards.library.pin", { name: file.name }),
          onToggle: () => {
            const focused = document.activeElement;
            void togglePin(
              "file",
              file.id,
              file.name,
              focused instanceof HTMLElement ? focused : undefined,
            );
          },
        },
        remove: canRemove
          ? {
              label: t("boards.library.remove"),
              ariaLabel: t("boards.library.removeFile", { name: file.name }),
              disabled: deletingFile() !== null,
              onSelect: () => setConfirmFile(file),
            }
          : undefined,
      };
    };
    return (
      <div
        class={`board-library__file${props.focusFile === file.id ? " is-focused" : ""}${
          armedFile() === file.id ? " is-arming" : ""
        }`}
        data-file={file.id}
      >
        <div class="board-library__file-main">
          <FileCard id={file.id} file={file} variant="row" menu={fileMenu()} images={gallery()} />
        </div>
        <div class="board-library__file-actions">
          {pinButton("file", file.id, file.name)}
          <Show when={canDeleteBoardFile(props.board, props.account, file)}>
            <InlineConfirm
              armed={armedFile() === file.id}
              label={t("boards.library.remove")}
              ariaLabel={t("boards.library.removeFile", { name: file.name })}
              confirmLabel={t("boards.library.remove")}
              hint={t("boards.library.removeConfirm", { name: file.name })}
              disabled={deletingFile() !== null && deletingFile() !== file.id}
              working={deletingFile() === file.id}
              onArm={() => {
                setActionError(null);
                setArmedFile(file.id);
              }}
              onCancel={() => setArmedFile((current) => (current === file.id ? null : current))}
              onConfirm={async () => {
                await removeFile(file);
              }}
            />
          </Show>
        </div>
      </div>
    );
  }

  return (
    <section
      ref={root}
      class={`board-library${dragging() && writable() ? " is-dragging" : ""}`}
      aria-label={t("boards.library")}
      onDragEnter={onDragEnter}
      onDragOver={onDragOver}
      onDragLeave={onDragLeave}
      onDrop={onDrop}
    >
      <Show when={writable()}>
        <input
          ref={fileInput}
          class="board-library__input"
          type="file"
          multiple
          hidden
          aria-label={t("boards.library.upload")}
          onChange={onPickFiles}
        />
      </Show>

      <Show when={dragging() && writable()}>
        <p class="board-library__drop" role="status">
          {t("boards.library.drop")}
        </p>
      </Show>

      <Show when={actionError()}>
        {(said) => (
          <Banner tone="error" class="board-library__banner">
            {said()}
          </Banner>
        )}
      </Show>

      <Show when={pinError()}>
        {(said) => (
          <Banner tone="error" class="board-library__banner">
            {said()}
          </Banner>
        )}
      </Show>

      <Show when={error()}>
        {(said) => (
          <Banner
            tone="error"
            class="board-library__state"
            action={
              <Button variant="quiet" onClick={() => void load()}>
                {t("boards.retry")}
              </Button>
            }
          >
            {said()}
          </Banner>
        )}
      </Show>

      <Show when={!error() && loading()}>
        <LoadingState class="board-library__state" label={t("common.loading")} />
      </Show>

      <Show when={!error() && !loading()}>
        <Show
          when={hasItems()}
          fallback={
            <EmptyState
              class="board-library__blank"
              align="start"
              title={t("boards.library.empty")}
              description={
                writable() ? t("boards.library.empty.write") : t("boards.library.empty.read")
              }
              action={
                <Show when={writable()}>
                  <div class="board-library__upload-actions">
                    <Button
                      variant="primary"
                      disabled={uploading()}
                      onClick={() => fileInput?.click()}
                    >
                      {uploading()
                        ? uploadPercent() !== null
                          ? t("boards.library.uploadingProgress", {
                              percent: uploadPercent() ?? 0,
                            })
                          : t("boards.library.uploading")
                        : t("boards.library.upload")}
                    </Button>
                    <Show when={uploading() && uploadPercent() !== null}>
                      <Button variant="ghost" onClick={() => activeUploadAbort?.abort()}>
                        {t("boards.library.cancelUpload")}
                      </Button>
                    </Show>
                  </div>
                </Show>
              }
            />
          }
        >
          <div class="board-library__toolbar">
            <SearchInput
              class="board-library__search"
              size="sm"
              ariaLabel={t("boards.library.search")}
              placeholder={t("boards.library.search")}
              value={query()}
              onInput={setQuery}
            />
            <fieldset class="board-library__filters" aria-label={t("boards.library.filters")}>
              <FilterChip
                active={filter() === "all"}
                count={library().pages.length + library().files.length}
                onClick={() => setFilter("all")}
              >
                {t("boards.library.filter.all")}
              </FilterChip>
              <FilterChip
                active={filter() === "pages"}
                count={library().pages.length}
                onClick={() => setFilter("pages")}
              >
                {t("boards.library.pages")}
              </FilterChip>
              <FilterChip
                active={filter() === "files"}
                count={library().files.length}
                onClick={() => setFilter("files")}
              >
                {t("boards.library.files")}
              </FilterChip>
            </fieldset>
            <Show when={writable()}>
              <div class="board-library__upload-actions">
                <Button
                  variant="primary"
                  size="sm"
                  class="board-library__upload"
                  disabled={uploading()}
                  onClick={() => fileInput?.click()}
                >
                  {uploading()
                    ? uploadPercent() !== null
                      ? t("boards.library.uploadingProgress", { percent: uploadPercent() ?? 0 })
                      : t("boards.library.uploading")
                    : t("boards.library.upload")}
                </Button>
                <Show when={uploading() && uploadPercent() !== null}>
                  <Button variant="ghost" size="sm" onClick={() => activeUploadAbort?.abort()}>
                    {t("boards.library.cancelUpload")}
                  </Button>
                </Show>
              </div>
            </Show>
          </div>

          <Show
            when={hasRows()}
            fallback={
              <EmptyState
                align="start"
                live
                title={t(
                  needle() !== "" ? "boards.library.empty.search" : "boards.library.empty.filter",
                )}
                action={
                  <Button variant="quiet" onClick={clearNarrowing}>
                    {t("boards.library.clearFilter")}
                  </Button>
                }
              />
            }
          >
            <Show when={pinnedPages().length + pinnedFiles().length > 0}>
              <section class="board-library__group" aria-label={t("boards.library.pinned")}>
                <h2 class="board-library__title">{t("boards.library.pinned")}</h2>
                <Show when={pinnedPages().length > 0}>
                  <ul class="board-library__rows">
                    <For each={pinnedPages()}>{(page) => pageRow(page)}</For>
                  </ul>
                </Show>
                <Show when={pinnedFiles().length > 0}>
                  <div class="board-library__files">
                    <For each={pinnedFiles()}>{(file) => fileRow(file)}</For>
                  </div>
                </Show>
              </section>
            </Show>

            <Show when={pages().length > 0}>
              <section class="board-library__group" aria-label={t("boards.library.pages")}>
                <h2 class="board-library__title">{t("boards.library.pages")}</h2>
                <ul class="board-library__rows">
                  <For each={pages()}>{(page) => pageRow(page)}</For>
                </ul>
              </section>
            </Show>

            <Show when={files().length > 0}>
              <section class="board-library__group" aria-label={t("boards.library.files")}>
                <h2 class="board-library__title">{t("boards.library.files")}</h2>
                <div class="board-library__files">
                  <For each={files()}>{(file) => fileRow(file)}</For>
                </div>
              </section>
            </Show>
          </Show>

          {/* Pinned items always arrive complete; only the regular lists page,
              so a Board with more than one window offers Load more below them. */}
          <Show when={kindAllows("page") && nextPagesCursor() !== null}>
            <div class="board-library__more">
              <Button
                variant="quiet"
                disabled={loadingMore() !== null}
                onClick={() => void loadMorePages()}
              >
                {loadingMore() === "pages"
                  ? t("common.loading")
                  : t("boards.library.loadMorePages")}
              </Button>
            </div>
          </Show>
          <Show when={kindAllows("file") && nextFilesCursor() !== null}>
            <div class="board-library__more">
              <Button
                variant="quiet"
                disabled={loadingMore() !== null}
                onClick={() => void loadMoreFiles()}
              >
                {loadingMore() === "files"
                  ? t("common.loading")
                  : t("boards.library.loadMoreFiles")}
              </Button>
            </div>
          </Show>
        </Show>
      </Show>

      <Show when={pageOverlay.openPage()}>
        {(page) => (
          <Loading fallback={null}>
            <PageViewer
              page={page()}
              commands={props.commands}
              account={props.account}
              users={props.users}
              groups={props.groups ?? []}
              boards={props.boards}
              soloLocal={props.soloLocal}
              publicPagesEnabled={props.publicPagesEnabled}
              pageEvents={props.pageEvents}
              switchPageInPlace={false}
              onClose={pageOverlay.close}
            />
          </Loading>
        )}
      </Show>
      <MenuPanel
        anchor={pageMenu()?.anchor}
        point={pageMenu()?.point ?? null}
        open={pageMenu() !== null && menuPage() !== null}
        label={t("notify.rowMenu", { name: menuPage()?.title ?? "" })}
        onClose={() => setPageMenu(null)}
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
      <Show when={confirmFile()}>
        {(file) => (
          <ConfirmDialog
            title={t("boards.library.removeFile", { name: file().name })}
            message={t("boards.library.removeConfirm", { name: file().name })}
            confirmLabel={t("boards.library.remove")}
            cancelLabel={t("common.cancel")}
            tone="danger"
            busy={deletingFile() === file().id}
            onCancel={() => {
              if (deletingFile() !== null) return;
              setConfirmFile(null);
            }}
            onConfirm={() => void confirmRemove()}
          />
        )}
      </Show>
    </section>
  );
}
