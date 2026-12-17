import { For, Show } from "solid-js";
import type { Account, AttentionEntry, BoardView } from "@/shared/api";
import { t } from "@/shared/i18n";
import { attentionId, boardRequestSummary, boardRequestsByBoard } from "@/shared/lib/domain";
import DialogShell from "@/shared/ui/DialogShell";
import EmptyState from "@/shared/ui/EmptyState";
import Icon from "@/shared/ui/Icon";
import "./BoardRequestsSheet.css";

// The Space-level inbox for Board requests that wait for this User. It only
// navigates to the authoritative Board Thread; answers stay there.
export default function BoardRequestsSheet(props: {
  entries: AttentionEntry[];
  boards: BoardView[];
  account: Account;
  onOpen: (board: string, request: string) => void;
  onClose: () => void;
}) {
  const groups = () => boardRequestsByBoard(props.entries, props.boards, props.account);
  const boardName = (id: string) =>
    props.boards.find((known) => known.board === id)?.name ?? t("boards.title");
  return (
    <DialogShell
      title={t("boards.requests.title")}
      closeLabel={t("common.close")}
      size="md"
      onClose={props.onClose}
    >
      <Show
        when={groups().size > 0}
        fallback={
          <EmptyState
            class="board-requests-sheet__empty"
            size="sm"
            title={t("boards.requests.empty")}
          />
        }
      >
        <For each={[...groups().entries()]}>
          {([board, entries]) => (
            <section class="board-requests-sheet__group" aria-label={boardName(board)}>
              <h3 class="board-requests-sheet__board">{boardName(board)}</h3>
              <ul class="board-requests-sheet__list">
                <For each={entries}>
                  {(entry) => (
                    <li>
                      <button
                        class="board-requests-sheet__row"
                        type="button"
                        data-board-request={attentionId(entry)}
                        onClick={() => props.onOpen(board, attentionId(entry))}
                      >
                        <span class="board-requests-sheet__meta">
                          <strong>{entry.botName || t("group.member")}</strong>
                          <span>{kindLabel(entry.kind)}</span>
                        </span>
                        <span class="board-requests-sheet__summary">
                          {boardRequestSummary(entry)}
                        </span>
                        <Icon name="chevron-right" size="sm" class="board-requests-sheet__go" />
                      </button>
                    </li>
                  )}
                </For>
              </ul>
            </section>
          )}
        </For>
      </Show>
    </DialogShell>
  );
}

function kindLabel(kind: AttentionEntry["kind"]): string {
  switch (kind) {
    case "question":
      return t("boards.request.kind.question");
    case "approval":
      return t("boards.request.kind.approval");
    case "credential":
      return t("boards.request.kind.credential");
    case "takeover":
      return t("boards.request.kind.takeover");
  }
}
