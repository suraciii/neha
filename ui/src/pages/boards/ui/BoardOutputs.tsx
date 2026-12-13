import { createEffect, createSignal, For, Show, untrack } from "solid-js";
import type {
  Account,
  BoardOutputsResult,
  BoardView,
  Commands,
  FileSummary,
  PageSummary,
  User,
} from "@/shared/api";
import { t } from "@/shared/i18n";
import { dateTimeLabel } from "@/shared/lib/format";
import EmptyState from "@/shared/ui/EmptyState";
import FileCard from "@/shared/ui/FileCard";
import FilterChip from "@/shared/ui/FilterChip";
import PageViewer from "@/shared/ui/PageViewer";
import { boardCommandError } from "../model/errors";
import { createBoardPageOverlay } from "../model/pageOverlay";
import "./BoardOutputs.css";

type OutputFilter = "all" | "pages" | "files";

// The read-only view of what the Board produced: Pages authored in it and
// Files delivered to it. A Page opens in the same viewer every other surface
// uses; a File links to its authorized download route.
interface BoardOutputsProps {
  board: BoardView;
  boards: BoardView[];
  account: Account;
  users: User[];
  commands: Commands;
  events: () => number;
  pageEvents: number;
  // The File a Search result named, highlighted once Outputs shows it.
  focusFile?: string | null;
}

export default function BoardOutputs(props: BoardOutputsProps) {
  const [outputs, setOutputs] = createSignal<BoardOutputsResult>({ pages: [], files: [] });
  const [loading, setLoading] = createSignal(true);
  const [error, setError] = createSignal<string | null>(null);
  const [filter, setFilter] = createSignal<OutputFilter>("all");
  const pageOverlay = createBoardPageOverlay(() => props.board.board);
  let generation = 0;

  async function load(): Promise<void> {
    const current = ++generation;
    try {
      const answer = await props.commands.command("board_outputs", {
        board: props.board.board,
      });
      if (current !== generation) return;
      setOutputs({
        pages: Array.isArray(answer.pages) ? answer.pages : [],
        files: Array.isArray(answer.files) ? answer.files : [],
      });
      setError(null);
    } catch (reason) {
      if (current !== generation) return;
      setError(boardCommandError(reason));
    } finally {
      if (current === generation) setLoading(false);
    }
  }

  // A focus that arrives after Outputs rendered still scrolls its File into
  // view; the ref only covers the first paint.
  createEffect(
    () => props.focusFile ?? null,
    (file) => {
      if (file === null) return;
      if (untrack(filter) === "pages") setFilter("all");
      queueMicrotask(() => {
        document
          .querySelector<HTMLElement>(`.board-outputs__file[data-file="${file}"]`)
          ?.scrollIntoView?.({ block: "nearest" });
      });
    },
  );

  createEffect(
    () => [props.board.board, props.events(), props.pageEvents] as const,
    ([board], previous) => {
      if (previous === undefined || previous[0] !== board) {
        setLoading(true);
        setOutputs({ pages: [], files: [] });
        setFilter("all");
      }
      void load();
    },
  );

  const files = () =>
    Object.fromEntries(outputs().files.map((file: FileSummary) => [file.id, file]));
  const showPages = () =>
    (filter() === "all" || filter() === "pages") && outputs().pages.length > 0;
  const showFiles = () =>
    (filter() === "all" || filter() === "files") && outputs().files.length > 0;

  return (
    <section class="board-outputs" aria-label={t("boards.outputs")}>
      <Show when={error()}>
        {(said) => (
          <div class="board-outputs__state">
            <p role="alert">{said()}</p>
            <button class="btn btn--quiet" type="button" onClick={() => void load()}>
              {t("boards.retry")}
            </button>
          </div>
        )}
      </Show>
      <Show when={!error() && loading()}>
        <p class="board-outputs__state" role="status">
          {t("common.loading")}
        </p>
      </Show>
      <Show when={!error() && !loading()}>
        <Show
          when={outputs().pages.length > 0 || outputs().files.length > 0}
          fallback={
            <div class="board-outputs__blank">
              <h2>{t("boards.outputs.empty")}</h2>
              <p>{t("boards.outputs.empty.text")}</p>
            </div>
          }
        >
          <fieldset class="board-outputs__filters" aria-label={t("boards.outputs.filters")}>
            <FilterChip
              active={filter() === "all"}
              count={outputs().pages.length + outputs().files.length}
              onClick={() => setFilter("all")}
            >
              {t("boards.outputs.filter.all")}
            </FilterChip>
            <FilterChip
              active={filter() === "pages"}
              count={outputs().pages.length}
              onClick={() => setFilter("pages")}
            >
              {t("boards.outputs.pages")}
            </FilterChip>
            <FilterChip
              active={filter() === "files"}
              count={outputs().files.length}
              onClick={() => setFilter("files")}
            >
              {t("boards.outputs.files")}
            </FilterChip>
          </fieldset>
          <Show
            when={showPages() || showFiles()}
            fallback={
              <EmptyState
                align="start"
                live
                title={t("boards.outputs.empty.filter")}
                action={
                  <button class="btn btn--quiet" type="button" onClick={() => setFilter("all")}>
                    {t("boards.outputs.clearFilter")}
                  </button>
                }
              />
            }
          >
            <Show when={showPages()}>
              <section class="board-outputs__group" aria-label={t("boards.outputs.pages")}>
                <h2 class="board-outputs__title">{t("boards.outputs.pages")}</h2>
                <ul class="board-outputs__rows">
                  <For each={outputs().pages}>
                    {(page: PageSummary) => (
                      <li>
                        <button
                          class="board-outputs__row"
                          type="button"
                          aria-label={t("boards.outputs.page", { name: page.title })}
                          onClick={(event) => pageOverlay.open(page.id, event.currentTarget)}
                        >
                          <span class="board-outputs__row-name">{page.title}</span>
                          <span class="board-outputs__row-meta">
                            {t("page.version", { version: page.current_version })}
                            <span aria-hidden="true"> · </span>
                            {t("boards.outputs.updated", { when: dateTimeLabel(page.updated) })}
                          </span>
                        </button>
                      </li>
                    )}
                  </For>
                </ul>
              </section>
            </Show>
            <Show when={showFiles()}>
              <section class="board-outputs__group" aria-label={t("boards.outputs.files")}>
                <h2 class="board-outputs__title">{t("boards.outputs.files")}</h2>
                <div class="board-outputs__files">
                  <For each={outputs().files}>
                    {(file: FileSummary) => (
                      <div
                        class={`board-outputs__file${props.focusFile === file.id ? " is-focused" : ""}`}
                        data-file={file.id}
                      >
                        <FileCard id={file.id} file={files()[file.id] ?? null} />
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
            pageEvents={props.pageEvents}
            onClose={pageOverlay.close}
          />
        )}
      </Show>
    </section>
  );
}
