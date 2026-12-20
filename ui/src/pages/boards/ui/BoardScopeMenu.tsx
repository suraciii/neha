import { createSignal, For, Show } from "solid-js";
import { t } from "@/shared/i18n";
import { canPostBoard, canReadBoard } from "@/shared/lib/domain";
import Icon from "@/shared/ui/Icon";
import { MenuItem, MenuPanel, MenuSeparator } from "@/shared/ui/Menu";
import { scopeBoards } from "../model/allTasks";
import type { BoardScopeMenuProps } from "../model/taskDialog";
import "./BoardScopeMenu.css";

// The current Task list's scope, and the one menu that switches it: every
// Task across readable Groups and Boards, each readable active Board, then
// the existing Board directory for archive and restore. The title itself is
// the trigger; the menu owns its keyboard, Escape, and focus return.
export default function BoardScopeMenu(props: BoardScopeMenuProps) {
  const [open, setOpen] = createSignal(false);
  let trigger: HTMLButtonElement | undefined;
  const boards = () =>
    scopeBoards(props.boards).filter((board) => canReadBoard(board, props.account));
  const allCurrent = () => props.current.kind === "all";
  const boardCurrent = (board: string) =>
    props.current.kind === "board" && props.current.boardId === board;

  return (
    <div class="board-scope">
      <button
        ref={trigger}
        type="button"
        class="board-scope__trigger"
        data-board-scope-trigger=""
        aria-haspopup="menu"
        aria-expanded={open() ? "true" : "false"}
        onClick={() => setOpen((value) => !value)}
      >
        <span class="board-scope__label">{props.label}</span>
        <Icon name="chevron-down" size="sm" />
      </button>
      <MenuPanel
        anchor={trigger}
        open={open()}
        label={t("all.scope.menu")}
        onClose={() => setOpen(false)}
        align="start"
        minWidth={240}
        maxWidth={320}
        class="board-scope__menu"
        panelRef={(element) => {
          element.dataset.boardScopeMenu = "";
        }}
      >
        <MenuItem
          icon="tasks"
          label={t("all.title")}
          data-board-scope-item="all"
          ariaCurrent={allCurrent() ? "page" : undefined}
          iconEnd={allCurrent() ? "check" : undefined}
          onSelect={() => props.onAllTasks()}
        />
        <Show when={boards().length > 0}>
          <div class="board-scope__group">
            <div class="board-scope__section" aria-hidden="true">
              {t("boards.title")}
            </div>
            <For each={boards()}>
              {(board) => (
                <MenuItem
                  icon="kanban"
                  label={board.name}
                  hint={canPostBoard(board, props.account) ? undefined : t("all.scope.readOnly")}
                  ariaLabel={
                    canPostBoard(board, props.account)
                      ? undefined
                      : `${board.name} · ${t("all.scope.readOnly")}`
                  }
                  data-board-scope-item={`board:${board.board}`}
                  ariaCurrent={boardCurrent(board.board) ? "page" : undefined}
                  iconEnd={
                    boardCurrent(board.board)
                      ? "check"
                      : canPostBoard(board, props.account)
                        ? undefined
                        : "lock"
                  }
                  onSelect={() => props.onOpenBoard(board.board)}
                />
              )}
            </For>
          </div>
        </Show>
        <MenuSeparator />
        <MenuItem
          icon="gear"
          label={t("all.manageBoards")}
          data-board-scope-item="manage"
          onSelect={() => props.onManageBoards()}
        />
      </MenuPanel>
    </div>
  );
}
