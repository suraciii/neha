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
import { t } from "@/shared/i18n";
import { botDisplayName } from "@/shared/lib/computerIdentity";
import {
  assignableBoardBots,
  assignableBots,
  canPostBoard,
  taskResultId,
  taskTags,
  taskTitle,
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
  group: Group | BoardView;
  account?: Account;
  // Visible Boards so promotion targets an active standalone Board the User may post to.
  boards?: BoardView[];
  onCreateBoard?: () => void;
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
  const [selectedBoardId, setSelectedBoardId] = createSignal(
    () => writableBoards()[0]?.board ?? "",
  );
  const [promoteTasks, setPromoteTasks] = createSignal<TaskView[]>([]);
  const [promoteTitles, setPromoteTitles] = createSignal<Record<string, string>>({});
  const [busy, setBusy] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);
  const [titleError, setTitleError] = createSignal<string | null>(null);
  let textInput: HTMLTextAreaElement | undefined;
  let boardSelect: HTMLSelectElement | undefined;
  let tagsInput: HTMLInputElement | undefined;
  // A create starts on the name; promotion starts on the target Board; an edit
  // has no name field, so the first editable value takes the keyboard.
  onSettled(() => (textInput ?? boardSelect ?? tagsInput)?.focus());

  const standalone = () => ("board" in props.group ? props.group : null);
  const selectedBoard = () =>
    props.mode === "promote"
      ? (writableBoards().find((known) => known.board === selectedBoardId()) ?? null)
      : standalone();
  const scope = () => selectedBoard()?.board ?? (props.group as Group).id;
  // The form reads no Computers, so same-named Bots are told apart by ID tail.
  const botLabel = (bot: Bot) => botDisplayName(bot, props.bots, []);
  const bots = () =>
    props.mode === "promote"
      ? assignableBoardBots(selectedBoard(), props.bots)
      : standalone() === null
        ? assignableBots(props.group as Group, props.bots)
        : assignableBoardBots(standalone(), props.bots);
  createEffect(
    () => (props.mode === "promote" ? writableBoards().map((known) => known.board) : null),
    (ids) => {
      if (ids === null) return;
      if (ids.length === 0) {
        setSelectedBoardId("");
      } else if (!ids.includes(untrack(selectedBoardId))) {
        setSelectedBoardId(ids[0]!);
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
  let promoteGeneration = 0;
  createEffect(
    () =>
      props.mode === "promote" ? { boardId: selectedBoardId(), commands: props.commands } : null,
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
  const rootText = () =>
    props.task ? taskTitle(props.task, props.titles) : (props.rootMessage?.text ?? "");
  const title = () =>
    props.mode === "create"
      ? t("task.create.title")
      : props.mode === "promote"
        ? t("task.promote")
        : t("task.edit.title");
  const candidateTasks = () => (props.mode === "promote" ? promoteTasks() : props.tasks);
  const needsTasks = () =>
    candidateTasks().filter((task) => {
      if (task.group !== scope() || task.task === props.task?.task) return false;
      return task.state !== "canceled" || needs().includes(task.task);
    });

  function toggleNeed(task: string) {
    setNeeds((chosen) =>
      chosen.includes(task) ? chosen.filter((value) => value !== task) : [...chosen, task],
    );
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
    const targetBoard = selectedBoard();
    if (props.mode === "promote" && targetBoard === null) return;
    setTitleError(null);
    setBusy(true);
    setError(null);
    try {
      let taskId: string | null = null;
      let messageId = props.task?.root_message ?? props.rootMessage?.id ?? "";
      let promotedBoard: string | undefined;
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
        promotedBoard = targetBoard.board;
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
        } else if (!chosenAssignee && props.task.assignee) {
          patch.clear_assignee = true;
        }
        if (Object.keys(patch).length > 1) {
          await props.commands.command("task_update", patch);
        }
      }
      props.onSaved({
        task: taskId,
        message: messageId,
        ...(promotedBoard ? { board: promotedBoard } : {}),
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
          disabled: busy() || (props.mode === "promote" && selectedBoard() === null),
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
        when={props.mode !== "promote" || writableBoards().length > 0}
        fallback={
          <div class="task-form__empty" role="status">
            <p class="task-form__empty-title">{t("task.promote.empty")}</p>
            <p class="field__hint">{t("task.promote.emptyHint")}</p>
            <Show when={props.onCreateBoard}>
              <Button
                variant="quiet"
                type="button"
                onClick={() => {
                  props.onClose();
                  props.onCreateBoard?.();
                }}
              >
                {t("boards.new")}
              </Button>
            </Show>
          </div>
        }
      >
        <Show when={props.mode === "promote"}>
          <label class="field">
            <span class="field__label">{t("task.promote.board")}</span>
            <select
              class="input"
              ref={boardSelect}
              name="task_board"
              required
              value={selectedBoardId()}
              onChange={(event) => setSelectedBoardId(event.currentTarget.value)}
            >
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
            name="task_assignee"
            value={assignee()}
            onChange={(event) => setAssignee(event.currentTarget.value)}
          >
            <option value="">{t("task.unassigned")}</option>
            <For each={bots()}>{(bot) => <option value={bot.id}>{botLabel(bot)}</option>}</For>
          </select>
        </label>
        <label class="field">
          <span class="field__label">{t("task.tags")}</span>
          <input
            class="input"
            ref={tagsInput}
            name="task_tags"
            type="text"
            value={tags()}
            placeholder={t("task.create.tagsHint")}
            onInput={(event) => setTags(event.currentTarget.value)}
          />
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
                  <span>
                    {taskTitle(task, props.mode === "promote" ? promoteTitles() : props.titles)}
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
  );
}
