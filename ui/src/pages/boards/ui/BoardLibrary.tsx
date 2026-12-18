import { createEffect, createSignal, For, onCleanup, Show, untrack } from "solid-js";
import type {
  Account,
  BoardLibraryResult,
  BoardView,
  Commands,
  FileSummary,
  PageSummary,
  User,
} from "@/shared/api";
import { ApiError, api, MAX_FILE_BYTES, MAX_FILE_LABEL, mediaTypeFor } from "@/shared/api";
import { t } from "@/shared/i18n";
import { canDeleteBoardFile, canPostBoard } from "@/shared/lib/domain";
import { dateTimeLabel } from "@/shared/lib/format";
import Banner from "@/shared/ui/Banner";
import Button from "@/shared/ui/Button";
import EmptyState from "@/shared/ui/EmptyState";
import FileCard from "@/shared/ui/FileCard";
import FilterChip from "@/shared/ui/FilterChip";
import Icon from "@/shared/ui/Icon";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import PageViewer from "@/shared/ui/PageViewer";
import { LoadingState } from "@/shared/ui/Spinner";
import { boardCommandError } from "../model/errors";
import { createBoardPageOverlay } from "../model/pageOverlay";
import "./BoardLibrary.css";

type LibraryFilter = "all" | "pages" | "files";

// The Board's bidirectional Library: reference Files uploaded by members and
// Pages or Files delivered by Bots. Writable members can upload Files (button
// or drag-and-drop) and remove their own uploads; Board managers can remove
// any File from the Board Library.
interface BoardLibraryProps {
  board: BoardView;
  boards: BoardView[];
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
}

export default function BoardLibrary(props: BoardLibraryProps) {
  const [library, setLibrary] = createSignal<BoardLibraryResult>({ pages: [], files: [] });
  const [loading, setLoading] = createSignal(true);
  const [error, setError] = createSignal<string | null>(null);
  const [filter, setFilter] = createSignal<LibraryFilter>("all");
  const [uploading, setUploading] = createSignal(false);
  const [dragging, setDragging] = createSignal(false);
  const [actionError, setActionError] = createSignal<string | null>(null);
  const [armedFile, setArmedFile] = createSignal<string | null>(null);
  const [deletingFile, setDeletingFile] = createSignal<string | null>(null);
  const pageOverlay = createBoardPageOverlay(() => props.board.board);

  let fileInput: HTMLInputElement | undefined;
  let generation = 0;
  let uploadGeneration = 0;
  let deleteGeneration = 0;
  let dragDepth = 0;
  let scrolledFor: string | null = null;
  let disposed = false;

  onCleanup(() => {
    disposed = true;
    generation += 1;
    uploadGeneration += 1;
    deleteGeneration += 1;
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
      setLibrary({ pages, files });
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
        dragDepth = 0;
        scrolledFor = null;
        setLoading(true);
        setLibrary({ pages: [], files: [] });
        setFilter("all");
        setUploading(false);
        setDragging(false);
        setActionError(null);
        setArmedFile(null);
        setDeletingFile(null);
      }
      void load(board, commands);
    },
  );

  async function uploadFiles(picked: File[]): Promise<void> {
    if (!writable() || uploading() || picked.length === 0) return;
    const targetBoard = props.board.board;
    const op = ++uploadGeneration;
    setUploading(true);
    setActionError(null);
    let uploadedAny = false;
    let firstError: string | null = null;

    try {
      for (const file of picked) {
        if (disposed || props.board.board !== targetBoard || op !== uploadGeneration) return;
        if (file.size > MAX_FILE_BYTES) {
          firstError ??= t("error.fileTooLarge", { name: file.name, limit: MAX_FILE_LABEL });
          continue;
        }
        try {
          if (props.commands.supportsFileStaging?.() ?? false) {
            await api.uploadFile(targetBoard, file, file.name, mediaTypeFor(file), true);
          } else {
            await api.uploadFile(targetBoard, file, file.name, mediaTypeFor(file));
          }
          uploadedAny = true;
        } catch (reason) {
          if (disposed || props.board.board !== targetBoard || op !== uploadGeneration) return;
          firstError ??=
            reason instanceof ApiError && reason.status === 413
              ? t("error.fileTooLarge", { name: file.name, limit: MAX_FILE_LABEL })
              : boardCommandError(reason);
        }
      }
      if (disposed || props.board.board !== targetBoard || op !== uploadGeneration) return;
      if (firstError !== null) setActionError(firstError);
      if (uploadedAny) await load();
    } finally {
      if (!disposed && op === uploadGeneration) setUploading(false);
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

  async function removeFile(file: FileSummary): Promise<void> {
    if (deletingFile() !== null) return;
    const targetBoard = props.board.board;
    const op = ++deleteGeneration;
    setDeletingFile(file.id);
    setActionError(null);
    try {
      await props.commands.command("board_file_delete", {
        board: targetBoard,
        file: file.id,
      });
      if (disposed || props.board.board !== targetBoard || op !== deleteGeneration) return;
      setArmedFile(null);
      setLibrary((current) => ({
        ...current,
        files: current.files.filter((known) => known.id !== file.id),
      }));
      await load();
    } catch (reason) {
      if (disposed || props.board.board !== targetBoard || op !== deleteGeneration) return;
      setArmedFile(null);
      setActionError(boardCommandError(reason));
    } finally {
      if (!disposed && op === deleteGeneration) setDeletingFile(null);
    }
  }

  const showPages = () =>
    (filter() === "all" || filter() === "pages") && library().pages.length > 0;
  const showFiles = () =>
    (filter() === "all" || filter() === "files") && library().files.length > 0;
  const hasItems = () => library().pages.length > 0 || library().files.length > 0;

  return (
    <section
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
                  <Button
                    variant="primary"
                    disabled={uploading()}
                    onClick={() => fileInput?.click()}
                  >
                    {uploading() ? t("boards.library.uploading") : t("boards.library.upload")}
                  </Button>
                </Show>
              }
            />
          }
        >
          <div class="board-library__toolbar">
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
              <Button
                variant="primary"
                class="board-library__upload"
                disabled={uploading()}
                onClick={() => fileInput?.click()}
              >
                {uploading() ? t("boards.library.uploading") : t("boards.library.upload")}
              </Button>
            </Show>
          </div>

          <Show
            when={showPages() || showFiles()}
            fallback={
              <EmptyState
                align="start"
                live
                title={t("boards.library.empty.filter")}
                action={
                  <Button variant="quiet" onClick={() => setFilter("all")}>
                    {t("boards.library.clearFilter")}
                  </Button>
                }
              />
            }
          >
            <Show when={showPages()}>
              <section class="board-library__group" aria-label={t("boards.library.pages")}>
                <h2 class="board-library__title">{t("boards.library.pages")}</h2>
                <ul class="board-library__rows">
                  <For each={library().pages}>
                    {(page: PageSummary) => (
                      <li>
                        <button
                          class="board-library__row"
                          type="button"
                          aria-label={t("boards.library.page", { name: page.title })}
                          onClick={(event) => pageOverlay.open(page.id, event.currentTarget)}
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
                            <span class="board-library__row-open-label">
                              {t("boards.library.open")}
                            </span>
                            <Icon name="chevron-right" size="sm" />
                          </span>
                        </button>
                      </li>
                    )}
                  </For>
                </ul>
              </section>
            </Show>

            <Show when={showFiles()}>
              <section class="board-library__group" aria-label={t("boards.library.files")}>
                <h2 class="board-library__title">{t("boards.library.files")}</h2>
                <div class="board-library__files">
                  <For each={library().files}>
                    {(file: FileSummary) => (
                      <div
                        class={`board-library__file${props.focusFile === file.id ? " is-focused" : ""}${
                          armedFile() === file.id ? " is-arming" : ""
                        }`}
                        data-file={file.id}
                      >
                        <div class="board-library__file-main">
                          <FileCard id={file.id} file={file} variant="row" />
                        </div>
                        <Show when={canDeleteBoardFile(props.board, props.account, file)}>
                          <div class="board-library__file-actions">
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
                              onCancel={() =>
                                setArmedFile((current) => (current === file.id ? null : current))
                              }
                              onConfirm={() => removeFile(file)}
                            />
                          </div>
                        </Show>
                      </div>
                    )}
                  </For>
                </div>
              </section>
            </Show>
          </Show>
        </Show>
      </Show>

      <Show when={pageOverlay.openPage()}>
        {(page) => (
          <PageViewer
            page={page()}
            commands={props.commands}
            account={props.account}
            users={props.users}
            boards={props.boards}
            soloLocal={props.soloLocal}
            publicPagesEnabled={props.publicPagesEnabled}
            pageEvents={props.pageEvents}
            onClose={pageOverlay.close}
          />
        )}
      </Show>
    </section>
  );
}
