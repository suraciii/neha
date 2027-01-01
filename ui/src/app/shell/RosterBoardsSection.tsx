import { For, onCleanup, Show } from "solid-js";
import type { BoardView } from "@/shared/api";
import { t } from "@/shared/i18n";
import { type ConversationWaitingSummary, waitingSummaryLabel } from "@/shared/lib/domain";
import Icon from "@/shared/ui/Icon";
import IconButton from "@/shared/ui/IconButton";
import type { PopoverPoint } from "@/shared/ui/Popover";
import SegmentedControl from "@/shared/ui/SegmentedControl";
import { createRowPressScope } from "./rowPress";

// The Board list in the roster. It owns only the active/archived filter; the
// Board data, row menu, and open callback stay with the roster. A Board row
// carries the same unified waiting summary as a Group row, and the Space-wide
// sheet holds every request. Each row offers the shared row menu through
// right-click, the platform menu key, a touch long press, and the quiet `…`
// action.
export default function RosterBoardsSection(props: {
  boards?: BoardView[];
  archivedBoards?: BoardView[];
  boardSummaries?: Record<string, { working: boolean; openCount: number }>;
  unread?: Record<string, boolean>;
  waiting?: Record<string, boolean>;
  waitingSummary?: Record<string, ConversationWaitingSummary>;
  muted?: (board: BoardView) => boolean;
  activeBoardId?: string | null;
  onBoard?: (board: BoardView) => void;
  showArchived: boolean;
  onShowArchived: (archived: boolean) => void;
  mobile?: boolean;
  onOpenMenu?: (board: BoardView, anchor: HTMLElement, point: PopoverPoint | null) => void;
  onCloseMenu?: () => void;
  menuOpen?: (board: BoardView) => boolean;
}) {
  const pressScope = createRowPressScope();
  onCleanup(pressScope.dispose);
  const hasActive = () => (props.boards ?? []).length > 0;
  const hasArchived = () => (props.archivedBoards ?? []).length > 0;
  const rows = () =>
    props.showArchived && hasArchived() ? (props.archivedBoards ?? []) : (props.boards ?? []);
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
            const summary = () => props.waitingSummary?.[board.board] ?? null;
            const isWaiting = () => summary() !== null || props.waiting?.[board.board] === true;
            const isUnread = () => props.unread?.[board.board] === true;
            const isMuted = () => props.muted?.(board) === true;
            const dotKind = () =>
              isMuted()
                ? null
                : summary()?.tone === "bad"
                  ? "danger"
                  : isWaiting()
                    ? "waiting"
                    : isUnread()
                      ? "unread"
                      : null;
            const menuEnabled = () => props.onOpenMenu !== undefined;
            const menuOpen = () => props.menuOpen?.(board) === true;
            function openMenuAt(anchor: HTMLElement, point: PopoverPoint | null) {
              props.onOpenMenu?.(board, anchor, point);
            }
            const press = pressScope.row({
              enabled: menuEnabled,
              onActivate: () => props.onBoard?.(board),
              onOpenMenu: openMenuAt,
            });
            onCleanup(press.cancel);
            return (
              <div class="roster__board-item">
                <button
                  class={`roster__row roster__row--board${active() ? " is-active" : ""}${isUnread() && !isWaiting() ? " is-unread" : ""}${isWaiting() ? " is-waiting" : ""}${isMuted() ? " is-muted" : ""}`}
                  type="button"
                  aria-current={active() ? "page" : undefined}
                  aria-keyshortcuts="ContextMenu Shift+F10"
                  data-board-row={board.board}
                  data-unread={isUnread() ? "true" : undefined}
                  onClick={press.handlers.onClick}
                  onMouseDown={press.handlers.onMouseDown}
                  onPointerDown={press.handlers.onPointerDown}
                  onPointerMove={press.handlers.onPointerMove}
                  onPointerUp={press.handlers.onPointerUp}
                  onPointerCancel={press.handlers.onPointerCancel}
                  onPointerLeave={press.handlers.onPointerLeave}
                  onContextMenu={press.handlers.onContextMenu}
                  onKeyDown={press.handlers.onKeyDown}
                >
                  <span class="roster__avatar roster__board-avatar">
                    <Icon name="columns" size={props.mobile ? "md" : "sm"} />
                    <Show when={!props.mobile && dotKind()}>
                      {(kind) => (
                        <span
                          class={`roster__dot roster__dot--${kind()}`}
                          data-roster-dot={kind()}
                          aria-hidden="true"
                        />
                      )}
                    </Show>
                  </span>
                  <span class="roster__text">
                    <span class="roster__top">
                      <span class="roster__name">{board.name}</span>
                      <Show when={isMuted()}>
                        <span
                          class="roster__muted-icon"
                          role="img"
                          aria-label={t("roster.mutedLabel")}
                        >
                          <Icon name="bell-off" size="xs" />
                        </span>
                      </Show>
                    </span>
                    <Show when={!active() || props.mobile}>
                      <Show
                        when={summary()}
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
                        {(current) => (
                          <span
                            class={`roster__state roster__state--waiting${
                              current().tone === "bad" ? " roster__state--danger" : ""
                            }`}
                            data-roster-state="waiting"
                          >
                            {waitingSummaryLabel(current())}
                          </span>
                        )}
                      </Show>
                    </Show>
                  </span>
                  <Show when={props.mobile && dotKind()}>
                    {(kind) => (
                      <span class="roster__trail" data-roster-trail>
                        <span
                          class={`roster__dot roster__dot--trail roster__dot--${kind()}`}
                          data-roster-dot={kind()}
                          aria-hidden="true"
                        />
                      </span>
                    )}
                  </Show>
                </button>
                <Show when={menuEnabled()}>
                  <IconButton
                    icon="more"
                    label={t("boards.more", { name: board.name })}
                    size="xs"
                    class="roster__row-more"
                    data-board-menu={board.board}
                    ariaHasPopup="menu"
                    ariaExpanded={menuOpen()}
                    onClick={(event) => {
                      if (menuOpen()) props.onCloseMenu?.();
                      else openMenuAt(event.currentTarget, null);
                    }}
                  />
                </Show>
              </div>
            );
          }}
        </For>
      </Show>
    </Show>
  );
}
