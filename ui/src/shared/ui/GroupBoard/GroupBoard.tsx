import { Show } from "solid-js";
import type { Account, Bot, Group, TaskView, User } from "@/shared/api";
import { t } from "@/shared/i18n";
import { canManageGroup, canPostGroup } from "@/shared/lib/domain";
import TaskList from "@/shared/ui/TaskList";
import "./GroupBoard.css";

interface GroupBoardProps {
  group: Group;
  account: Account;
  // The attached Board's name, once the Chat reads it. Before that the head
  // names the view alone.
  boardName?: string;
  tasks: TaskView[];
  titles?: Record<string, string>;
  users: User[];
  bots: Bot[];
  loading: boolean;
  error: string | null;
  onRetry: () => void;
  onOpen: (task: TaskView) => void;
  onNewTask: () => void;
  onManageBoards: () => void;
  onDetach: () => void;
  detaching: boolean;
  detachError: string | null;
}

// The Group's attached Board. The Space applies the Board's persistent tag
// filter; TaskList's own tag and assignee controls only narrow this browser.
export default function GroupBoard(props: GroupBoardProps) {
  const canManage = () => canManageGroup(props.group, props.account);
  const canPost = () => canPostGroup(props.group, props.account);
  // An attached Board is what a Task can be added to. A Group without one
  // shows the read-only empty state and no action bar, because there is
  // nothing there for a reader to act on.
  const hasBoard = () => props.group.board_id !== undefined;
  return (
    <section class="group-board" aria-label={t("group.view.board")}>
      <div class="group-board__body">
        <Show when={hasBoard() || canManage()}>
          <header class="group-board__head">
            <Show when={hasBoard()}>
              <h2
                class="group-board__name"
                style={{
                  "min-width": "0",
                  margin: "0",
                  overflow: "hidden",
                  "font-size": "var(--text-md)",
                  "font-weight": "600",
                  "text-overflow": "ellipsis",
                  "white-space": "nowrap",
                }}
              >
                {props.boardName ?? t("group.view.board")}
              </h2>
            </Show>
            <Show when={canManage() || (hasBoard() && canPost())}>
              <div class="group-board__actions">
                <Show when={canManage()}>
                  <button class="btn btn--quiet" type="button" onClick={props.onManageBoards}>
                    {t("task.group.manage")}
                  </button>
                  <Show when={hasBoard()}>
                    <button
                      class="btn btn--quiet"
                      type="button"
                      disabled={props.detaching}
                      onClick={props.onDetach}
                    >
                      {t("task.group.detach")}
                    </button>
                  </Show>
                </Show>
                <Show when={hasBoard() && canPost()}>
                  <button class="btn btn--primary" type="button" onClick={props.onNewTask}>
                    {t("task.group.new")}
                  </button>
                </Show>
              </div>
            </Show>
          </header>
        </Show>
        <Show when={props.detachError}>
          {(said) => (
            <p class="group-board__error" role="alert">
              {said()}
            </p>
          )}
        </Show>
        <Show when={!props.group.board_id}>
          <div class="group-board__empty">
            <h3>{t("task.group.noBoard")}</h3>
            <p>{t("task.group.noBoard.text")}</p>
          </div>
        </Show>
        <Show when={hasBoard()}>
          <Show when={props.error}>
            {(said) => (
              <div class="group-board__empty">
                <p role="alert">{said()}</p>
                <button class="btn btn--quiet" type="button" onClick={props.onRetry}>
                  {t("group.threads.retry")}
                </button>
              </div>
            )}
          </Show>
          <Show when={!props.error && props.loading}>
            <p class="group-board__empty" role="status">
              {t("common.loading")}
            </p>
          </Show>
          <Show when={!props.error && !props.loading && props.tasks.length === 0}>
            <p class="group-board__empty">{t("task.group.empty")}</p>
          </Show>
          <Show when={!props.error && !props.loading && props.tasks.length > 0}>
            <TaskList
              tasks={props.tasks}
              titles={props.titles}
              users={props.users}
              bots={props.bots}
              onOpen={props.onOpen}
            />
          </Show>
        </Show>
      </div>
    </section>
  );
}
