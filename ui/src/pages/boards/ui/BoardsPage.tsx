import { createEffect, createMemo, createSignal, For, onCleanup, onSettled, Show } from "solid-js";
import type {
  Account,
  BoardView,
  Bot,
  Commands,
  Group,
  TaskView,
  ThreadSummary,
  User,
} from "@/shared/api";
import { t } from "@/shared/i18n";
import { canManageGroup, taskTags } from "@/shared/lib/domain";
import { messageFor } from "@/shared/lib/errors";
import { holdFocusIn } from "@/shared/lib/focusTrap";
import { plainPreview } from "@/shared/lib/format";
import { openShortcutLayer } from "@/shared/lib/shortcuts";
import Icon from "@/shared/ui/Icon";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import TaskList from "@/shared/ui/TaskList";
import "./BoardsPage.css";

export type BoardSection = "boards" | "all-tasks";

interface BoardsPageProps {
  section: () => BoardSection | null;
  account: () => Account;
  commands: Commands;
  groups: () => Group[];
  bots: () => Bot[];
  users: () => User[];
  events: () => number;
  openings: () => number;
  onNavigate: (next: "chats" | BoardSection) => void;
  onOpenTask: (task: TaskView) => void;
}

interface BoardFormResult {
  board: string;
}

function BoardFormSheet(props: {
  board?: BoardView;
  bots: Bot[];
  commands: Commands;
  returnFocusTo: () => HTMLButtonElement | undefined;
  onClose: () => void;
  onSaved: (result: BoardFormResult) => void;
}) {
  // Callers pass an immutable open-sheet snapshot for `board`.
  const [name, setName] = createSignal(() => props.board?.name ?? "");
  const [claimants, setClaimants] = createSignal<string[]>(() => props.board?.claimants ?? []);
  const [tags, setTags] = createSignal(() => props.board?.tags.join(", ") ?? "");
  const [busy, setBusy] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);
  let input: HTMLInputElement | undefined;
  let panel: HTMLElement | undefined;
  const releaseFocus = holdFocusIn({ panel: () => panel, fallback: () => input });
  onSettled(() => {
    input?.focus();
    let releaseLayer = () => {};
    const shortcutLayer = {
      id: "board-form",
      close: () => {
        if (busy()) {
          releaseLayer = openShortcutLayer(shortcutLayer);
          return;
        }
        props.onClose();
      },
    };
    releaseLayer = openShortcutLayer(shortcutLayer);
    return () => releaseLayer();
  });
  onCleanup(() => {
    releaseFocus();
    props.returnFocusTo()?.focus();
  });

  function toggleClaimant(bot: string) {
    setClaimants((chosen) =>
      chosen.includes(bot) ? chosen.filter((id) => id !== bot) : [...chosen, bot],
    );
  }

  async function submit(event: SubmitEvent) {
    event.preventDefault();
    if (busy() || name().trim() === "") return;
    setBusy(true);
    setError(null);
    try {
      const result = props.board
        ? await props.commands.command("board_update", {
            board: props.board.board,
            name: name().trim(),
            claimants: claimants(),
            tags: taskTags(tags()),
          })
        : await props.commands.command("board_create", {
            name: name().trim(),
            claimants: claimants(),
            tags: taskTags(tags()),
          });
      props.onSaved({ board: result.board });
    } catch (reason) {
      setError(messageFor(reason));
      setBusy(false);
    }
  }

  return (
    <div
      class="dialog-layer"
      onPointerDown={(event) => {
        if (event.target === event.currentTarget && !busy()) props.onClose();
      }}
    >
      <section
        class="dialog board-form"
        ref={panel}
        role="dialog"
        aria-modal="true"
        aria-label={props.board ? t("boards.edit") : t("boards.new")}
        onKeyDown={(event) => {
          if (event.key === "Escape" && !event.defaultPrevented && !busy()) {
            event.preventDefault();
            props.onClose();
          }
        }}
      >
        <header class="dialog__head">
          <h2 class="dialog__title">{props.board ? t("boards.edit") : t("boards.new")}</h2>
          <button
            class="dialog__close"
            type="button"
            aria-label={t("boards.close")}
            disabled={busy()}
            onClick={props.onClose}
          >
            <Icon name="x" size="sm" />
          </button>
        </header>
        <form class="board-form__body" onSubmit={submit}>
          <label class="field">
            <span class="field__label">{t("boards.name")}</span>
            <input
              class="input"
              ref={input}
              type="text"
              required
              value={name()}
              onInput={(event) => setName(event.currentTarget.value)}
            />
          </label>
          <fieldset class="board-form__choices">
            <legend class="field__label">{t("boards.claimants")}</legend>
            <For each={props.bots}>
              {(bot) => (
                <label class="board-form__choice">
                  <input
                    type="checkbox"
                    checked={claimants().includes(bot.id)}
                    onChange={() => toggleClaimant(bot.id)}
                  />
                  <span>{bot.name}</span>
                </label>
              )}
            </For>
          </fieldset>
          <label class="field">
            <span class="field__label">{t("boards.tags")}</span>
            <input
              class="input"
              type="text"
              value={tags()}
              placeholder={t("boards.tagsPlaceholder")}
              onInput={(event) => setTags(event.currentTarget.value)}
            />
            <span class="field__hint">{t("boards.tagsHint")}</span>
          </label>
          <Show when={error()}>
            {(said) => (
              <p class="field__error" role="alert">
                {said()}
              </p>
            )}
          </Show>
          <div class="board-form__actions">
            <button class="btn btn--quiet" type="button" disabled={busy()} onClick={props.onClose}>
              {t("common.cancel")}
            </button>
            <button
              class="btn btn--primary"
              type="submit"
              disabled={busy() || name().trim() === ""}
            >
              {busy() ? t("boards.saving") : props.board ? t("boards.save") : t("boards.create")}
            </button>
          </div>
        </form>
      </section>
    </div>
  );
}

// The roster's Boards and All Tasks surfaces. Boards owns management and the
// attached Group's one-Board rule; All Tasks reads every Task the Space says
// this User can read. Both open the same Group ThreadView.
export default function BoardsPage(props: BoardsPageProps) {
  const [boards, setBoards] = createSignal<BoardView[]>([]);
  const [tasks, setTasks] = createSignal<TaskView[]>([]);
  const [selectedBoard, setSelectedBoard] = createSignal<string | null>(null);
  const [titles, setTitles] = createSignal<Record<string, string>>({});
  const [loading, setLoading] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);
  const [actionError, setActionError] = createSignal<string | null>(null);
  const [actionBusy, setActionBusy] = createSignal(false);
  const [form, setForm] = createSignal<{ board?: BoardView } | null>(null);
  const [confirmDelete, setConfirmDelete] = createSignal<string | null>(null);
  const [attachGroup, setAttachGroup] = createSignal("");
  const [editFocus, setEditFocus] = createSignal<string | null>(null);
  let boardGeneration = 0;
  let taskGeneration = 0;
  let page: HTMLElement | undefined;
  let newBoardTrigger: HTMLButtonElement | undefined;
  let formTrigger: HTMLButtonElement | undefined;
  let retryTrigger: HTMLButtonElement | undefined;

  const groupNames = createMemo(() =>
    Object.fromEntries(props.groups().map((group) => [group.id, group.name])),
  );
  const currentBoard = createMemo(
    () => boards().find((board) => board.board === selectedBoard()) ?? null,
  );
  const attachedGroups = createMemo(() =>
    props.groups().filter((group) => group.board_id === selectedBoard()),
  );
  const attachableGroups = createMemo(() =>
    props
      .groups()
      .filter(
        (group) => canManageGroup(group, props.account()) && group.board_id !== selectedBoard(),
      ),
  );
  const botName = (id: string) => props.bots().find((bot) => bot.id === id)?.name ?? id;

  async function readTitles(read: TaskView[]) {
    const ids = [...new Set(read.map((task) => task.group))];
    const answers = await Promise.all(
      ids.map(async (group) => {
        try {
          const rows = await props.commands.command("group_threads_list", {
            group,
          });
          return rows.map(
            (summary) => [summary.thread.id, plainPreview(summary.thread.preview)] as const,
          );
        } catch {
          return [] as readonly (readonly [string, string])[];
        }
      }),
    );
    setTitles(Object.fromEntries(answers.flat()));
  }

  async function loadTasks(scope: { board?: string }) {
    const current = ++taskGeneration;
    setLoading(true);
    setError(null);
    try {
      const answer = await props.commands.command("task_list", scope);
      if (current !== taskGeneration) return;
      const rows = Array.isArray(answer) ? answer : [];
      setTasks(rows);
      await readTitles(rows);
      if (current !== taskGeneration) return;
    } catch (reason) {
      if (current !== taskGeneration) return;
      setError(messageFor(reason));
    } finally {
      if (current === taskGeneration) setLoading(false);
    }
  }

  async function loadBoards(): Promise<boolean> {
    const current = ++boardGeneration;
    setLoading(true);
    setError(null);
    try {
      const answer = await props.commands.command("board_list");
      if (current !== boardGeneration) return false;
      const rows = Array.isArray(answer) ? answer : [];
      setBoards(rows);
      setSelectedBoard((chosen) =>
        chosen !== null && rows.some((board) => board.board === chosen)
          ? chosen
          : (rows[0]?.board ?? null),
      );
      if (rows.length === 0) {
        taskGeneration += 1;
        setTasks([]);
        setError(null);
      }
      return true;
    } catch (reason) {
      if (current !== boardGeneration) return false;
      setError(messageFor(reason));
      return false;
    } finally {
      if (current === boardGeneration) setLoading(false);
    }
  }

  createEffect(
    () => [props.section(), props.events(), props.openings()] as const,
    ([section]) => {
      setActionError(null);
      setConfirmDelete(null);
      setAttachGroup("");
      if (section === "all-tasks") void loadTasks({});
      else if (section === "boards") void loadBoards();
    },
  );
  createEffect(
    () => [props.section(), selectedBoard(), props.events(), boards()] as const,
    ([section, board, , listed]) => {
      if (section !== "boards") return;
      if (board === null) {
        if (listed.length > 0) setSelectedBoard(listed[0]?.board ?? null);
        return;
      }
      if (!listed.some((known) => known.board === board)) {
        taskGeneration += 1;
        setSelectedBoard(listed[0]?.board ?? null);
        setTasks([]);
        setError(null);
        return;
      }
      void loadTasks({ board });
    },
  );

  createEffect(
    () => [editFocus(), !loading() && !error(), boards(), selectedBoard()] as const,
    ([board, ready]) => {
      if (board === null || !ready) return;
      const trigger = page?.querySelector<HTMLButtonElement>(`[data-board-edit="${board}"]`);
      if (!trigger) return;
      trigger.focus();
      setEditFocus(null);
    },
  );

  async function attach(group: string, board: string | null) {
    if (actionBusy()) return;
    setActionBusy(true);
    setActionError(null);
    try {
      await props.commands.command("group_board_set", { group, board });
      setAttachGroup("");
    } catch (reason) {
      setActionError(messageFor(reason));
    } finally {
      setActionBusy(false);
    }
  }

  async function removeBoard(board: string) {
    if (actionBusy()) return;
    setActionBusy(true);
    setActionError(null);
    try {
      await props.commands.command("board_delete", { board });
      setConfirmDelete(null);
      await loadBoards();
    } catch (reason) {
      setActionError(messageFor(reason));
    } finally {
      setActionBusy(false);
    }
  }

  async function savedBoard(result: BoardFormResult) {
    const editing = form()?.board !== undefined;
    setForm(null);
    const refreshed = await loadBoards();
    if (!refreshed) {
      retryTrigger?.focus();
      return;
    }
    setSelectedBoard(result.board);
    if (editing) setEditFocus(result.board);
    else (formTrigger?.isConnected ? formTrigger : newBoardTrigger)?.focus();
  }

  function openForm(next: { board?: BoardView }, trigger: HTMLButtonElement) {
    formTrigger = trigger;
    setForm(next);
  }

  return (
    <Show when={props.section() !== null}>
      <section
        class="boards-page"
        ref={page}
        aria-label={props.section() === "boards" ? t("boards.title") : t("all.title")}
      >
        <header class="boards-page__head">
          <button
            class="btn boards-page__back"
            type="button"
            aria-label={t("chat.back")}
            onClick={() => props.onNavigate("chats")}
          >
            <Icon name="chevron-left" size="sm" />
          </button>
          <h1>{props.section() === "boards" ? t("boards.title") : t("all.title")}</h1>
          <Show when={props.section() === "boards" && boards().length > 0}>
            <button
              class="btn btn--primary"
              type="button"
              ref={newBoardTrigger}
              onClick={(event) => openForm({}, event.currentTarget)}
            >
              {t("boards.new")}
            </button>
          </Show>
        </header>
        <div class="boards-page__body">
          <Show when={error()}>
            {(said) => (
              <div class="boards-page__empty">
                <p role="alert">{said()}</p>
                <button
                  class="btn btn--quiet"
                  type="button"
                  ref={retryTrigger}
                  onClick={() =>
                    props.section() === "boards" ? void loadBoards() : void loadTasks({})
                  }
                >
                  {t("group.threads.retry")}
                </button>
              </div>
            )}
          </Show>
          <Show when={!error() && loading()}>
            <p class="boards-page__empty" role="status">
              {t("common.loading")}
            </p>
          </Show>
          <Show when={props.section() === "all-tasks" && !error() && !loading()}>
            <Show
              when={tasks().length > 0}
              fallback={
                <div class="boards-page__empty">
                  <h2>{t("all.empty")}</h2>
                  <p>{t("all.empty.text")}</p>
                </div>
              }
            >
              <TaskList
                tasks={tasks()}
                titles={titles()}
                groupNames={groupNames()}
                users={props.users()}
                bots={props.bots()}
                onOpen={props.onOpenTask}
              />
            </Show>
          </Show>
          <Show when={props.section() === "boards" && !error() && !loading()}>
            <Show
              when={boards().length > 0}
              fallback={
                <div class="boards-page__empty">
                  <h2>{t("boards.empty")}</h2>
                  <p>{t("boards.empty.text")}</p>
                  <button
                    class="btn btn--primary"
                    type="button"
                    onClick={(event) => openForm({}, event.currentTarget)}
                  >
                    {t("boards.new")}
                  </button>
                </div>
              }
            >
              <div class="boards-page__layout">
                <Show when={boards().length > 1}>
                  <label class="boards-page__mobile-board">
                    <span class="field__label">{t("boards.choose")}</span>
                    <select
                      class="input"
                      aria-label={t("boards.choose")}
                      value={selectedBoard() ?? ""}
                      onChange={(event) => {
                        setAttachGroup("");
                        setSelectedBoard(event.currentTarget.value);
                      }}
                    >
                      <For each={boards()}>
                        {(board) => <option value={board.board}>{board.name}</option>}
                      </For>
                    </select>
                  </label>
                </Show>
                <nav class="boards-page__list" aria-label={t("boards.title")}>
                  <For each={boards()}>
                    {(board) => (
                      <button
                        class={`boards-page__board-row${selectedBoard() === board.board ? " is-active" : ""}`}
                        type="button"
                        aria-pressed={selectedBoard() === board.board ? "true" : "false"}
                        onClick={() => {
                          setAttachGroup("");
                          setSelectedBoard(board.board);
                        }}
                      >
                        <span>{board.name}</span>
                        <small>
                          {board.tags.length > 0
                            ? board.tags.join(" · ")
                            : t("task.filter.allTags")}
                        </small>
                      </button>
                    )}
                  </For>
                </nav>
                <Show when={currentBoard()}>
                  {(board) => (
                    <div class="boards-page__detail">
                      <header class="boards-page__detail-head">
                        <div>
                          <h2>{board().name}</h2>
                          <p>
                            {t("boards.claimants")}:{" "}
                            {board().claimants.map(botName).join(", ") || t("task.unassigned")}
                          </p>
                        </div>
                        <Show when={board().owner === props.account().id}>
                          <div class="boards-page__detail-actions">
                            <button
                              class="btn btn--quiet"
                              type="button"
                              data-board-edit={board().board}
                              onClick={(event) => openForm({ board: board() }, event.currentTarget)}
                            >
                              {t("boards.edit")}
                            </button>
                            <InlineConfirm
                              armed={confirmDelete() === board().board}
                              label={t("boards.delete")}
                              confirmLabel={t("boards.delete")}
                              hint={t("boards.deleteConfirm", { name: board().name })}
                              disabled={actionBusy()}
                              fallback={() =>
                                page?.querySelector<HTMLButtonElement>(
                                  `[data-board-edit="${board().board}"]`,
                                )
                              }
                              onArm={() => setConfirmDelete(board().board)}
                              onCancel={() => setConfirmDelete(null)}
                              onConfirm={() => removeBoard(board().board)}
                            />
                          </div>
                        </Show>
                      </header>
                      <Show when={actionError()}>
                        {(said) => (
                          <p class="field__error" role="alert">
                            {said()}
                          </p>
                        )}
                      </Show>
                      <section class="boards-page__groups">
                        <h3>{t("boards.attached")}</h3>
                        <Show when={attachedGroups().length === 0}>
                          <p class="field__hint">{t("task.group.noBoard.text")}</p>
                        </Show>
                        <For each={attachedGroups()}>
                          {(group) => (
                            <div class="boards-page__group-row">
                              <span>{group.name}</span>
                              <Show when={canManageGroup(group, props.account())}>
                                <button
                                  class="btn btn--quiet"
                                  type="button"
                                  disabled={actionBusy()}
                                  onClick={() => void attach(group.id, null)}
                                >
                                  {t("boards.detach")}
                                </button>
                              </Show>
                            </div>
                          )}
                        </For>
                        <Show when={attachableGroups().length > 0}>
                          <div class="boards-page__attach">
                            <span>{t("boards.attach")}</span>
                            <label class="field">
                              <span class="field__label">{t("boards.attach.group")}</span>
                              <select
                                class="input"
                                value={attachGroup()}
                                disabled={actionBusy()}
                                onChange={(event) => setAttachGroup(event.currentTarget.value)}
                              >
                                <option value="">{t("boards.attach.choose")}</option>
                                <For each={attachableGroups()}>
                                  {(group) => <option value={group.id}>{group.name}</option>}
                                </For>
                              </select>
                            </label>
                            <button
                              class="btn btn--quiet"
                              type="button"
                              disabled={actionBusy() || attachGroup() === ""}
                              onClick={() => void attach(attachGroup(), board().board)}
                            >
                              {t("boards.attach.action")}
                            </button>
                          </div>
                        </Show>
                      </section>
                      <section class="boards-page__tasks">
                        <h3>{t("boards.tasks")}</h3>
                        <Show
                          when={tasks().length > 0}
                          fallback={<p class="field__hint">{t("task.group.empty")}</p>}
                        >
                          <TaskList
                            tasks={tasks()}
                            titles={titles()}
                            groupNames={groupNames()}
                            users={props.users()}
                            bots={props.bots()}
                            onOpen={props.onOpenTask}
                          />
                        </Show>
                      </section>
                    </div>
                  )}
                </Show>
              </div>
            </Show>
          </Show>
        </div>
        <Show when={form()}>
          {(form) => (
            <BoardFormSheet
              board={form().board}
              bots={props.bots()}
              commands={props.commands}
              returnFocusTo={() => (formTrigger?.isConnected ? formTrigger : newBoardTrigger)}
              onClose={() => setForm(null)}
              onSaved={savedBoard}
            />
          )}
        </Show>
      </section>
    </Show>
  );
}
