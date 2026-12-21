import { createEffect, createSignal, For, onCleanup, onSettled, Show, untrack } from "solid-js";
import type {
  Account,
  BoardView,
  Bot,
  CommandArgs,
  Commands,
  Group,
  Message,
  TaskView,
  ThreadSummary,
} from "@/shared/api";
import { type MessageKey, t } from "@/shared/i18n";
import { botDisplayName } from "@/shared/lib/computers";
import {
  assignableBoardBots,
  assignableBots,
  canPostBoard,
  taskResultId,
  taskTags,
} from "@/shared/lib/domain";
import { messageFor } from "@/shared/lib/errors";
import { plainPreview } from "@/shared/lib/format";
import Button from "@/shared/ui/Button";
import Checkbox from "@/shared/ui/Checkbox";
import DialogShell from "@/shared/ui/DialogShell";
import "./TaskFormSheet.css";

export interface TaskFormResult {
  task: string;
  message: string;
  board?: string;
}

interface TaskFormSheetProps {
  mode: "create" | "promote" | "edit";
  // The Group or standalone Board the Task belongs to.
  // All Tasks creates on a Board chosen in the form, so it passes no Group.
  group?: Group | BoardView;
  // Create from the All Tasks overview: choose an active, standalone Board
  // the User may post to. The form starts with no target and never submits
  // another Board's fields after a switch.
  overview?: boolean;
  account?: Account;
  // Visible Boards so promotion targets an active standalone Board the User may post to.
  boards?: BoardView[];
  // Opens the New Board form for this Task form. The form itself stays
  // mounted while the Board form covers it, so the answer names the Board it
  // created (`null` when the reader cancelled) and the form selects it.
  onCreateBoard?: (onFinished: (created: string | null) => void) => void;
  task?: TaskView;
  rootMessage?: Message;
  tasks: TaskView[];
  titles?: Record<string, string>;
  bots: Bot[];
  commands: Commands;
  onClose: () => void;
  onSaved: (result: TaskFormResult) => void;
}

// The one Task form for a new Task, a promoted root, and an owner's edit.
// Promotion never writes the root text: the command names the existing Message
// and carries its optional fields in the same atomic create.
export default function TaskFormSheet(props: TaskFormSheetProps) {
  // Callers pass an immutable open-sheet snapshot for `task` / `rootMessage`,
  // so writable derived signals initialize cleanly without clobbering edits.
  const [text, setText] = createSignal(() =>
    props.mode === "create" ? (props.rootMessage?.text ?? "") : "",
  );
  const [assignee, setAssignee] = createSignal(() => props.task?.assignee ?? "");
  const [tags, setTags] = createSignal(() => props.task?.tags.join(", ") ?? "");
  const [needs, setNeeds] = createSignal<string[]>(() => props.task?.needs ?? []);
  const writableBoards = () =>
    (props.boards ?? []).filter(
      (known) =>
        known.standalone !== false &&
        !known.archived &&
        (props.account ? canPostBoard(known, props.account) : true),
    );
  const [selectedBoardId, setSelectedBoardId] = createSignal(() =>
    props.mode === "promote" ? (writableBoards()[0]?.board ?? "") : "",
  );
  const [promoteTasks, setPromoteTasks] = createSignal<TaskView[]>([]);
  const [promoteTitles, setPromoteTitles] = createSignal<Record<string, string>>({});
  const [busy, setBusy] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);
  const [titleError, setTitleError] = createSignal<string | null>(null);
  const [creatingBoard, setCreatingBoard] = createSignal(false);
  const [assigneeError, setAssigneeError] = createSignal<string | null>(null);
  let textInput: HTMLTextAreaElement | undefined;
  let boardSelect: HTMLSelectElement | undefined;
  let tagsInput: HTMLInputElement | undefined;
  let assigneeSelect: HTMLSelectElement | undefined;
  // A create starts on the name; promotion starts on the target Board; an edit
  // has no name field, so the first editable value takes the keyboard.
  onSettled(() => {
    const first = overviewCreate()
      ? (boardSelect ?? textInput ?? tagsInput)
      : (textInput ?? boardSelect ?? tagsInput);
    first?.focus();
  });

  const overviewCreate = () => props.mode === "create" && props.overview === true;
  // Promotion and an overview create pick a Board target; a Board or Group
  // create stays locked to the container that opened the form.
  const chooseBoard = () => props.mode === "promote" || overviewCreate();
  const standalone = () => {
    const group = props.group;
    return group !== undefined && "board" in group ? group : null;
  };
  const selectedBoard = () =>
    chooseBoard()
      ? (writableBoards().find((known) => known.board === selectedBoardId()) ?? null)
      : standalone();
  const scope = () => {
    const board = selectedBoard();
    if (board !== null) return board.board;
    const group = props.group;
    return group !== undefined && "id" in group ? group.id : "";
  };
  // A Task in a plain Group runs only through its assignee: no Board's
  // claimants will ever pick it up, so the form offers no Unassigned choice
  // and an edit never clears the Bot. A Board target keeps Unassigned.
  const needsAssignee = () => {
    if (chooseBoard()) return false;
    const group = props.group;
    return group !== undefined && !("board" in group) && !group.board_id;
  };
  // The form reads no Computers, so same-named Bots are told apart by ID tail.
  const botLabel = (bot: Bot) => botDisplayName(bot, props.bots, []);
  const bots = () =>
    chooseBoard()
      ? assignableBoardBots(selectedBoard(), props.bots)
      : props.group === undefined
        ? []
        : standalone() === null
          ? assignableBots(props.group as Group, props.bots)
          : assignableBoardBots(standalone(), props.bots);
  createEffect(
    () => (chooseBoard() ? writableBoards().map((known) => known.board) : null),
    (ids) => {
      if (ids === null) return;
      const [first] = ids;
      if (ids.length === 0) {
        setSelectedBoardId("");
      } else if (!ids.includes(untrack(selectedBoardId))) {
        setSelectedBoardId(props.mode === "promote" && first !== undefined ? first : "");
      }
    },
  );
  createEffect(
    () => bots().map((bot) => bot.id),
    (ids) => {
      const current = untrack(assignee);
      if (current !== "" && !ids.includes(current)) setAssignee("");
    },
  );
  // An overview create starts with no Board and starts over when the target
  // changes: the text and tags stay, while a Bot or prerequisite chosen for
  // the previous Board is cleared. A refused switch to a Board the reader may
  // no longer post to lands on the empty target through the list above.
  createEffect(
    () => (overviewCreate() ? selectedBoardId() : null),
    (boardId, previous) => {
      if (boardId === null || previous === undefined || previous === boardId) return;
      setAssignee("");
      setNeeds([]);
    },
  );
  let promoteGeneration = 0;
  createEffect(
    () => (chooseBoard() ? { boardId: selectedBoardId(), commands: props.commands } : null),
    (target) => {
      if (target === null) return;
      const { boardId, commands } = target;
      const current = ++promoteGeneration;
      setNeeds([]);
      if (boardId === "") {
        setPromoteTasks([]);
        setPromoteTitles({});
        return;
      }
      setPromoteTasks(untrack(() => props.tasks.filter((task) => task.group === boardId)));
      setPromoteTitles({});
      void Promise.all([
        commands.command("task_list", { board: boardId }).catch(() => null),
        commands.command("group_threads_list", { group: boardId }).catch(() => null),
      ]).then(([list, threads]) => {
        if (current !== promoteGeneration) return;
        if (Array.isArray(list)) setPromoteTasks(list);
        if (Array.isArray(threads)) {
          setPromoteTitles(
            Object.fromEntries(
              threads.map(
                (summary: ThreadSummary) =>
                  [summary.thread.id, plainPreview(summary.thread.preview)] as const,
              ),
            ),
          );
        }
      });
    },
  );
  onCleanup(() => {
    promoteGeneration += 1;
  });
  function titleOf(task: TaskView, titles: Record<string, string> | undefined): string {
    const preview = titles?.[task.root_message] ?? titles?.[task.thread];
    return preview !== undefined && preview.trim() !== "" ? preview : t("boards.task.untitled");
  }
  const rootText = () =>
    props.task ? titleOf(props.task, props.titles) : (props.rootMessage?.text ?? "");
  const title = () =>
    props.mode === "create"
      ? t("task.create.title")
      : props.mode === "promote"
        ? t("task.promote")
        : t("task.edit.title");
  const candidateTasks = () => (chooseBoard() ? promoteTasks() : props.tasks);
  const needsTasks = () =>
    candidateTasks().filter((task) => {
      if (task.group !== scope() || task.task === props.task?.task) return false;
      return task.state !== "canceled" || needs().includes(task.task);
    });
  const needTitles = () => (chooseBoard() ? promoteTitles() : (props.titles ?? {}));
  const tagSuggestions = () => {
    const tags = new Set<string>(selectedBoard()?.tags ?? []);
    for (const task of candidateTasks()) {
      if (task.group !== scope()) continue;
      for (const tag of task.tags) tags.add(tag);
    }
    return [...tags].sort((left, right) => left.localeCompare(right));
  };

  function toggleNeed(task: string) {
    setNeeds((chosen) =>
      chosen.includes(task) ? chosen.filter((value) => value !== task) : [...chosen, task],
    );
  }

  // The New Board form covers this one. Returning after it closes keeps every
  // field the reader filled, and selects the Board just created.
  function requestBoard() {
    if (creatingBoard() || !props.onCreateBoard) return;
    setCreatingBoard(true);
    props.onCreateBoard((created) => {
      setCreatingBoard(false);
      if (created !== null) setSelectedBoardId(created);
    });
  }

  async function submit(event: SubmitEvent) {
    event.preventDefault();
    if (busy()) return;
    const chosenTags = taskTags(tags());
    const chosenNeeds = needs();
    const chosenAssignee = assignee() === "" ? null : assignee();
    if (props.mode === "create" && text().trim() === "") {
      setTitleError(t("task.create.nameRequired"));
      textInput?.focus();
      return;
    }
    if (props.mode === "create" && needsAssignee() && chosenAssignee === null) {
      setAssigneeError(t("task.create.assigneeRequired"));
      assigneeSelect?.focus();
      return;
    }
    const targetBoard = selectedBoard();
    if (chooseBoard() && targetBoard === null) return;
    setTitleError(null);
    setAssigneeError(null);
    setBusy(true);
    setError(null);
    try {
      let taskId: string | null = null;
      let messageId = props.task?.root_message ?? props.rootMessage?.id ?? "";
      let savedBoard: string | undefined;
      if (props.mode === "create") {
        const result = await props.commands.command("task_create", {
          group: scope(),
          text: text().trim(),
          assignee: chosenAssignee,
          tags: chosenTags,
          needs: chosenNeeds,
        });
        taskId = taskResultId(result, "task");
        messageId = taskResultId(result, "message") ?? messageId;
        if (overviewCreate() && targetBoard) savedBoard = targetBoard.board;
      } else if (props.mode === "promote" && props.rootMessage && targetBoard) {
        const result = await props.commands.command("task_promote", {
          message: props.rootMessage.id,
          board: targetBoard.board,
          assignee: chosenAssignee,
          tags: chosenTags,
          needs: chosenNeeds,
        });
        taskId = taskResultId(result, "task");
        messageId = taskResultId(result, "message") ?? props.rootMessage.id;
        savedBoard = targetBoard.board;
      } else if (props.mode === "edit" && props.task) {
        taskId = props.task.task;
        messageId = props.task.root_message;
      }
      if (taskId === null) throw new Error("the Space did not name the Task");
      if (props.mode === "edit" && props.task) {
        const patch: CommandArgs<"task_update"> = { task: taskId };
        if (props.task.tags.join("\u0000") !== chosenTags.join("\u0000")) {
          patch.tags = chosenTags;
        }
        if (props.task.needs.join("\u0000") !== chosenNeeds.join("\u0000")) {
          patch.needs = chosenNeeds;
        }
        if (chosenAssignee && chosenAssignee !== props.task.assignee) {
          patch.assignee = chosenAssignee;
        } else if (!chosenAssignee && props.task.assignee && !needsAssignee()) {
          patch.clear_assignee = true;
        }
        if (Object.keys(patch).length > 1) {
          await props.commands.command("task_update", patch);
        }
      }
      props.onSaved({
        task: taskId,
        message: messageId,
        ...(savedBoard ? { board: savedBoard } : {}),
      });
    } catch (reason) {
      setError(messageFor(reason));
      setBusy(false);
    }
  }

  const confirmLabel = () =>
    busy()
      ? t("task.create.saving")
      : props.mode === "create"
        ? t("task.create")
        : props.mode === "promote"
          ? t("task.promote")
          : t("task.save");

  return (
    <Show when={!creatingBoard()}>
      <DialogShell
        title={title()}
        closeLabel={t("task.create.close")}
        size="md"
        class="task-form"
        busy={busy()}
        onClose={props.onClose}
        onSubmit={(event) => void submit(event)}
        footer={{
          cancel: { label: t("common.cancel"), onClick: props.onClose, disabled: busy() },
          confirm: {
            label: confirmLabel(),
            disabled:
              busy() ||
              (chooseBoard() && selectedBoard() === null) ||
              (props.mode === "create" && needsAssignee() && bots().length === 0),
          },
        }}
      >
        <Show when={props.mode === "create"} fallback={<p class="task-form__root">{rootText()}</p>}>
          <label class="field">
            <span class="field__label">{t("task.create.name")}</span>
            <textarea
              class="input task-form__text"
              ref={textInput}
              name="task_text"
              rows={4}
              value={text()}
              placeholder={t("task.create.nameHint")}
              aria-invalid={titleError() === null ? "false" : "true"}
              aria-describedby={titleError() === null ? undefined : "task-form-error"}
              onInput={(event) => {
                setTitleError(null);
                setText(event.currentTarget.value);
              }}
            />
            <Show when={titleError()}>
              {(said) => (
                <p class="field__error" id="task-form-error" role="alert">
                  {said()}
                </p>
              )}
            </Show>
          </label>
        </Show>
        <Show when={props.mode !== "create"}>
          <p class="field__hint">{t("task.create.rootHint")}</p>
        </Show>
        <Show
          when={!chooseBoard() || writableBoards().length > 0}
          fallback={
            <div class="task-form__empty" role="status">
              <p class="task-form__empty-title">
                {overviewCreate() ? t("task.create.noBoard") : t("task.promote.empty")}
              </p>
              <p class="field__hint">
                {overviewCreate() ? t("task.create.noBoardHint") : t("task.promote.emptyHint")}
              </p>
              <Show when={props.onCreateBoard}>
                <Button variant="quiet" type="button" onClick={requestBoard}>
                  {t("boards.new")}
                </Button>
              </Show>
            </div>
          }
        >
          <Show when={chooseBoard()}>
            <label class="field">
              <span class="field__label">
                {overviewCreate() ? t("task.create.board") : t("task.promote.board")}
              </span>
              <select
                class="input"
                ref={boardSelect}
                name="task_board"
                required
                value={selectedBoardId()}
                onChange={(event) => setSelectedBoardId(event.currentTarget.value)}
              >
                <Show when={overviewCreate()}>
                  <option value="" disabled>
                    {t("task.create.chooseBoard")}
                  </option>
                </Show>
                <For each={writableBoards()}>
                  {(board) => <option value={board.board}>{board.name}</option>}
                </For>
              </select>
            </label>
          </Show>
          <label class="field">
            <span class="field__label">{t("task.create.assignee")}</span>
            <select
              class="input"
              ref={assigneeSelect}
              name="task_assignee"
              value={assignee()}
              aria-invalid={assigneeError() === null ? "false" : "true"}
              aria-describedby={needsAssignee() ? "task-form-assignee-note" : undefined}
              onChange={(event) => {
                setAssigneeError(null);
                setAssignee(event.currentTarget.value);
              }}
            >
              <Show
                when={needsAssignee()}
                fallback={<option value="">{t("task.unassigned")}</option>}
              >
                <Show when={assignee() === ""}>
                  <option value="" disabled>
                    {t("task.create.chooseAssignee")}
                  </option>
                </Show>
              </Show>
              <For each={bots()}>{(bot) => <option value={bot.id}>{botLabel(bot)}</option>}</For>
            </select>
            <Show when={needsAssignee()}>
              <Show
                when={assigneeError()}
                fallback={
                  <p class="field__hint" id="task-form-assignee-note">
                    {bots().length === 0
                      ? t("task.create.noAssignee")
                      : t("task.create.assigneeHint")}
                  </p>
                }
              >
                {(said) => (
                  <p class="field__error" id="task-form-assignee-note" role="alert">
                    {said()}
                  </p>
                )}
              </Show>
            </Show>
          </label>
          <label class="field">
            <span class="field__label">{t("task.tags")}</span>
            <input
              class="input"
              ref={tagsInput}
              name="task_tags"
              type="text"
              list="task-form-tags"
              value={tags()}
              placeholder={t("task.create.tagsHint")}
              onInput={(event) => setTags(event.currentTarget.value)}
            />
            <datalist id="task-form-tags">
              <For each={tagSuggestions()}>{(tag) => <option value={tag} />}</For>
            </datalist>
          </label>
          <Show when={needsTasks().length > 0}>
            <fieldset class="task-form__needs">
              <legend class="field__label">{t("task.needs")}</legend>
              <For each={needsTasks()}>
                {(task) => (
                  <Checkbox
                    class="task-form__choice"
                    checked={needs().includes(task.task)}
                    onChange={() => toggleNeed(task.task)}
                  >
                    <span class="task-form__need-title">{titleOf(task, needTitles())}</span>
                    <span class="task-form__need-state">
                      {t(`task.state.${task.state}` as MessageKey)}
                    </span>
                  </Checkbox>
                )}
              </For>
            </fieldset>
          </Show>
        </Show>
        <Show when={error()}>
          {(said) => (
            <p class="field__error" role="alert">
              {said()}
            </p>
          )}
        </Show>
      </DialogShell>
    </Show>
  );
}
