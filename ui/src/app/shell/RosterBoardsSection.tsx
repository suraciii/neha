import { For, Show } from "solid-js";
import type { Account, AttentionEntry, BoardView } from "@/shared/api";
import { t } from "@/shared/i18n";
import { boardRequestsByBoard } from "@/shared/lib/domain";
import Icon from "@/shared/ui/Icon";

// The Board list in the roster. It owns only the active/archived filter; the
// Board data, attention marks and open callback stay with the roster.
export default function RosterBoardsSection(props: {
  boards?: BoardView[];
  archivedBoards?: BoardView[];
  boardSummaries?: Record<string, { working: boolean; openCount: number }>;
  activeBoardId?: string | null;
  account: Account;
  attention: AttentionEntry[];
  onBoard?: (board: BoardView) => void;
  onBoardRequests?: (board?: BoardView) => void;
  showArchived: boolean;
  onShowArchived: (archived: boolean) => void;
}) {
  const hasActive = () => (props.boards ?? []).length > 0;
  const hasArchived = () => (props.archivedBoards ?? []).length > 0;
  const rows = () =>
    props.showArchived && hasArchived() ? (props.archivedBoards ?? []) : (props.boards ?? []);
  const requestGroups = () =>
    boardRequestsByBoard(props.attention, props.boards ?? [], props.account);
  const requestCount = (id: string) => requestGroups().get(id)?.length ?? 0;
  const totalRequests = () =>
    [...requestGroups().values()].reduce((sum, entries) => sum + entries.length, 0);

  const working = (id: string): boolean => props.boardSummaries?.[id]?.working === true;
  const subline = (board: BoardView): string => {
    // A Board's own description says what it is for, which the row needs more
    // than its labels; the counts still speak when it has none.
    if (board.description) return board.description;
    const open = props.boardSummaries?.[board.board]?.openCount ?? 0;
    if (open === 1) return t("boards.roster.openOne", { count: open });
    if (open > 1) return t("boards.roster.openMany", { count: open });
    if (board.tags.length > 0) return board.tags.join(" · ");
    return t("boards.roster.empty");
  };

  return (
    <Show when={hasActive()}>
      <div class="roster__boards-head">
        <h2 class="roster__group-heading">{t("boards.title")}</h2>
        <Show when={hasArchived()}>
          <fieldset class="roster__boards-filter" aria-label={t("boards.title")}>
            <button
              class={`roster__boards-toggle${props.showArchived ? "" : " is-active"}`}
              type="button"
              aria-pressed={props.showArchived ? "false" : "true"}
              onClick={() => props.onShowArchived(false)}
            >
              {t("boards.active")}
            </button>
            <button
              class={`roster__boards-toggle${props.showArchived ? " is-active" : ""}`}
              type="button"
              aria-pressed={props.showArchived ? "true" : "false"}
              onClick={() => props.onShowArchived(true)}
            >
              {t("boards.archived")}
            </button>
          </fieldset>
        </Show>
      </div>
      <Show when={totalRequests() > 0}>
        <button
          class="roster__board-requests"
          type="button"
          data-board-requests
          onClick={() => props.onBoardRequests?.()}
        >
          <Icon name="inbox" size="sm" />
          <span>{t("boards.requests.all")}</span>
          <span class="roster__board-requests-count">{totalRequests()}</span>
        </button>
      </Show>
      <Show
        when={rows().length > 0}
        fallback={
          <p class="roster__boards-empty">
            {props.showArchived ? t("boards.empty.archived") : t("boards.empty.read")}
          </p>
        }
      >
        <For each={rows()}>
          {(board) => {
            const active = () =>
              Boolean(props.activeBoardId) && props.activeBoardId === board.board;
            const waiting = () => requestCount(board.board) > 0;
            return (
              <div class="roster__board-item">
                <button
                  class={`roster__row roster__row--board${active() ? " is-active" : ""}`}
                  type="button"
                  aria-current={active() ? "page" : undefined}
                  data-board-row={board.board}
                  onClick={() => props.onBoard?.(board)}
                >
                  <span class="roster__avatar roster__board-avatar">
                    <Icon name="columns" size="sm" />
                  </span>
                  <span class="roster__text">
                    <span class="roster__top">
                      <span class="roster__name">{board.name}</span>
                    </span>
                    <Show
                      when={working(board.board) && !waiting()}
                      fallback={
                        <Show
                          when={waiting()}
                          fallback={<span class="roster__preview">{subline(board)}</span>}
                        >
                          <span
                            class="roster__state roster__state--waiting"
                            data-board-waiting="true"
                          >
                            {t("roster.waiting")}
                          </span>
                        </Show>
                      }
                    >
                      <span class="roster__state roster__state--working" data-board-working="true">
                        {t("chat.working")}
                      </span>
                    </Show>
                  </span>
                </button>
                <Show when={waiting()}>
                  <button
                    class="roster__board-requests-count--row"
                    type="button"
                    data-board-requests={board.board}
                    aria-label={t("boards.requests.roster", {
                      name: board.name,
                      count: requestCount(board.board),
                    })}
                    onClick={() => props.onBoardRequests?.(board)}
                  >
                    <span class="roster__board-requests-count">{requestCount(board.board)}</span>
                  </button>
                </Show>
              </div>
            );
          }}
        </For>
      </Show>
    </Show>
  );
}
