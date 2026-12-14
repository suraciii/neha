import { For, Show } from "solid-js";
import type { AttentionEntry, BoardView } from "@/shared/api";
import { t } from "@/shared/i18n";
import Icon from "@/shared/ui/Icon";

// The Board list in the roster. It owns only the active/archived filter; the
// Board data, attention marks and open callback stay with the roster.
export default function RosterBoardsSection(props: {
  boards?: BoardView[];
  archivedBoards?: BoardView[];
  boardSummaries?: Record<string, { working: boolean; openCount: number }>;
  activeBoardId?: string | null;
  attention: AttentionEntry[];
  onBoard?: (board: BoardView) => void;
  showArchived: boolean;
  onShowArchived: (archived: boolean) => void;
}) {
  const hasActive = () => (props.boards ?? []).length > 0;
  const hasArchived = () => (props.archivedBoards ?? []).length > 0;
  const rows = () =>
    props.showArchived && hasArchived() ? (props.archivedBoards ?? []) : (props.boards ?? []);

  // A Board is not a Chat or Group, so the attention entries keep no resolved
  // Conversation for it. The request they carry still names its Board, which is
  // enough to mark the row that waits.
  const conversationOf = (entry: AttentionEntry): string | null =>
    entry.conversationId ??
    (entry.kind === "question"
      ? entry.question.chat
      : entry.kind === "approval"
        ? "conversation" in entry.approval
          ? entry.approval.conversation
          : entry.approval.chat
        : entry.kind === "credential"
          ? entry.request.chat
          : (entry.conversation?.id ?? null));
  const waiting = (id: string): boolean =>
    props.attention.some((entry) => conversationOf(entry) === id);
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
            return (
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
                    when={waiting(board.board)}
                    fallback={
                      <Show
                        when={working(board.board)}
                        fallback={<span class="roster__preview">{subline(board)}</span>}
                      >
                        <span
                          class="roster__state roster__state--working"
                          data-board-working="true"
                        >
                          {t("chat.working")}
                        </span>
                      </Show>
                    }
                  >
                    <span class="roster__state roster__state--waiting" data-board-waiting="true">
                      {t("roster.waiting")}
                    </span>
                  </Show>
                </span>
              </button>
            );
          }}
        </For>
      </Show>
    </Show>
  );
}
