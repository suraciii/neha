import { For, onCleanup, onSettled, Show } from "solid-js";
import type { Account, AttentionEntry, BoardView } from "@/shared/api";
import { t } from "@/shared/i18n";
import { boardRequestsByBoard } from "@/shared/lib/domain";
import { isContextMenuKey, shouldYieldToNativeContextMenu } from "@/shared/lib/interaction";
import Icon from "@/shared/ui/Icon";
import IconButton from "@/shared/ui/IconButton";
import type { PopoverPoint } from "@/shared/ui/Popover";
import SegmentedControl from "@/shared/ui/SegmentedControl";

const LONG_PRESS_MS = 500;
const LONG_PRESS_MOVE_PX = 10;

// The Board list in the roster. It owns only the active/archived filter; the
// Board data, attention marks, row menu, and open callback stay with the
// roster. Each row offers the shared row menu through right-click, the
// platform menu key, a touch long press, and the quiet `…` action.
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
  mobile?: boolean;
  onOpenMenu?: (board: BoardView, anchor: HTMLElement, point: PopoverPoint | null) => void;
  onCloseMenu?: () => void;
  menuOpen?: (board: BoardView) => boolean;
}) {
  let pendingLongPress: { row: HTMLElement; cancel: () => void } | null = null;
  let longPressTrigger: HTMLElement | null = null;
  let longPressMouseDown: HTMLElement | null = null;
  onSettled(() => {
    const cancelLongPressElsewhere = (event: PointerEvent) => {
      const target = event.target;
      if (
        longPressTrigger !== null &&
        (!(target instanceof Node) || !longPressTrigger.contains(target))
      ) {
        longPressTrigger = null;
      }
      if (
        longPressMouseDown !== null &&
        (!(target instanceof Node) || !longPressMouseDown.contains(target))
      ) {
        longPressMouseDown = null;
      }
      if (
        pendingLongPress !== null &&
        (!(target instanceof Node) || !pendingLongPress.row.contains(target))
      ) {
        pendingLongPress.cancel();
      }
    };
    document.addEventListener("pointerdown", cancelLongPressElsewhere, true);
    return () => {
      document.removeEventListener("pointerdown", cancelLongPressElsewhere, true);
    };
  });
  const hasActive = () => (props.boards ?? []).length > 0;
  const hasArchived = () => (props.archivedBoards ?? []).length > 0;
  const rows = () =>
    props.showArchived && hasArchived() ? (props.archivedBoards ?? []) : (props.boards ?? []);
  const requestGroups = () =>
    boardRequestsByBoard(props.attention, props.boards ?? [], props.account);
  const requestCount = (id: string) => requestGroups().get(id)?.length ?? 0;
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
    <Show when={hasActive() || hasArchived()}>
      <div class="roster__boards-head">
        <h2 class="roster__group-heading">{t("boards.title")}</h2>
        <Show when={hasArchived()}>
          <SegmentedControl<"active" | "archived">
            class="roster__boards-filter"
            label={t("boards.title")}
            value={props.showArchived ? "archived" : "active"}
            items={[
              { value: "active", label: t("boards.active") },
              { value: "archived", label: t("boards.archived") },
            ]}
            onChange={(value) => props.onShowArchived(value === "archived")}
          />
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
            const waiting = () => requestCount(board.board) > 0;
            const menuEnabled = () => props.onOpenMenu !== undefined;
            const menuOpen = () => props.menuOpen?.(board) === true;
            let longPress: ReturnType<typeof setTimeout> | undefined;
            let pressPoint: { x: number; y: number } | null = null;
            let pressPointer: number | null = null;
            function cancelLongPress() {
              if (longPress !== undefined) clearTimeout(longPress);
              longPress = undefined;
              pressPoint = null;
              pressPointer = null;
              if (pendingLongPress?.cancel === cancelLongPress) pendingLongPress = null;
            }
            function openMenuAt(anchor: HTMLElement, point: PopoverPoint | null) {
              props.onOpenMenu?.(board, anchor, point);
            }
            function startLongPress(event: PointerEvent & { currentTarget: HTMLButtonElement }) {
              if (!menuEnabled()) return;
              if (event.pointerType !== "touch" && event.pointerType !== "pen") return;
              if (event.isPrimary === false) {
                cancelLongPress();
                return;
              }
              cancelLongPress();
              const row = event.currentTarget;
              pressPointer = event.pointerId;
              pressPoint = { x: event.clientX, y: event.clientY };
              pendingLongPress = { row, cancel: cancelLongPress };
              longPress = setTimeout(() => {
                longPress = undefined;
                pressPoint = null;
                pressPointer = null;
                if (pendingLongPress?.cancel === cancelLongPress) pendingLongPress = null;
                longPressTrigger = row;
                longPressMouseDown = row;
                openMenuAt(row, null);
              }, LONG_PRESS_MS);
            }
            function moveLongPress(event: PointerEvent) {
              if (pressPoint === null) return;
              if (
                event.pointerId !== pressPointer ||
                Math.hypot(event.clientX - pressPoint.x, event.clientY - pressPoint.y) >
                  LONG_PRESS_MOVE_PX
              ) {
                cancelLongPress();
              }
            }
            onCleanup(cancelLongPress);
            return (
              <div class="roster__board-item">
                <button
                  class={`roster__row roster__row--board${active() ? " is-active" : ""}`}
                  type="button"
                  aria-current={active() ? "page" : undefined}
                  aria-keyshortcuts="ContextMenu Shift+F10"
                  data-board-row={board.board}
                  onClick={(event) => {
                    if (longPressTrigger === event.currentTarget) {
                      longPressTrigger = null;
                      longPressMouseDown = null;
                      event.preventDefault();
                      event.stopPropagation();
                      return;
                    }
                    props.onBoard?.(board);
                  }}
                  onMouseDown={(event) => {
                    if (longPressMouseDown !== event.currentTarget) return;
                    longPressMouseDown = null;
                    event.preventDefault();
                    event.stopPropagation();
                  }}
                  onPointerDown={(event) => {
                    if (longPressTrigger === event.currentTarget) {
                      longPressTrigger = null;
                      longPressMouseDown = null;
                    }
                    startLongPress(event);
                  }}
                  onPointerMove={moveLongPress}
                  onPointerUp={cancelLongPress}
                  onPointerCancel={cancelLongPress}
                  onPointerLeave={cancelLongPress}
                  onContextMenu={(event) => {
                    if (!menuEnabled()) return;
                    if (shouldYieldToNativeContextMenu(event)) return;
                    event.preventDefault();
                    openMenuAt(event.currentTarget, { x: event.clientX, y: event.clientY });
                  }}
                  onKeyDown={(event) => {
                    if (!menuEnabled() || !isContextMenuKey(event)) return;
                    event.preventDefault();
                    openMenuAt(event.currentTarget, null);
                  }}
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
                <Show when={menuEnabled()}>
                  <IconButton
                    icon="more"
                    label={t("boards.more", { name: board.name })}
                    size="sm"
                    class={`roster__row-more${props.mobile ? " roster__row-more--always" : ""}`}
                    data-board-menu={board.board}
                    ariaHasPopup="menu"
                    ariaExpanded={menuOpen()}
                    onClick={(event) => {
                      if (menuOpen()) props.onCloseMenu?.();
                      else openMenuAt(event.currentTarget, null);
                    }}
                  />
                </Show>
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
