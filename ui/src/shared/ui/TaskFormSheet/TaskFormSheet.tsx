import { createSignal, For, onSettled, Show } from "solid-js";
import type { BoardView, Bot, CommandArgs, Commands, Group, Message, TaskView } from "@/shared/api";
import { t } from "@/shared/i18n";
import {
  assignableBoardBots,
  assignableBots,
  taskResultId,
  taskTags,
  taskTitle,
} from "@/shared/lib/domain";
import { messageFor } from "@/shared/lib/errors";
import DialogShell from "@/shared/ui/DialogShell";
import Icon from "@/shared/ui/Icon";
import "./TaskFormSheet.css";

export interface TaskFormResult {
  task: string;
  message: string;
}

interface TaskFormSheetProps {
  mode: "create" | "promote" | "edit";
  // The Group or standalone Board the Task belongs to.
  group: Group | BoardView;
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
  const [busy, setBusy] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);
  const [titleError, setTitleError] = createSignal<string | null>(null);
  let textInput: HTMLTextAreaElement | undefined;
  let tagsInput: HTMLInputElement | undefined;
  // A create starts on the name; an edit or promotion has no name field, so the
  // first editable value takes the keyboard instead of losing it.
  onSettled(() => (textInput ?? tagsInput)?.focus());

  const standalone = () => ("board" in props.group ? props.group : null);
  const scope = () => standalone()?.board ?? (props.group as Group).id;
  const bots = () =>
    standalone() === null
      ? assignableBots(props.group as Group, props.bots)
      : assignableBoardBots(standalone(), props.bots);
  const rootText = () =>
    props.task ? taskTitle(props.task, props.titles) : (props.rootMessage?.text ?? "");
  const title = () =>
    props.mode === "create"
      ? t("task.create.title")
      : props.mode === "promote"
        ? t("task.promote")
        : t("task.edit.title");
  const needsTasks = () =>
    props.tasks.filter((task) => {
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
    setTitleError(null);
    setBusy(true);
    setError(null);
    try {
      let taskId: string | null = null;
      let messageId = props.task?.root_message ?? props.rootMessage?.id ?? "";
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
      } else if (props.mode === "promote" && props.rootMessage) {
        const result = await props.commands.command("task_promote", {
          message: props.rootMessage.id,
          assignee: chosenAssignee,
          tags: chosenTags,
          needs: chosenNeeds,
        });
        taskId = taskResultId(result, "task");
        messageId = props.rootMessage.id;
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
      props.onSaved({ task: taskId, message: messageId });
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
        confirm: { label: confirmLabel(), disabled: busy() },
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
      <label class="field">
        <span class="field__label">{t("task.create.assignee")}</span>
        <select
          class="input"
          name="task_assignee"
          value={assignee()}
          onChange={(event) => setAssignee(event.currentTarget.value)}
        >
          <option value="">{t("task.unassigned")}</option>
          <For each={bots()}>{(bot) => <option value={bot.id}>{bot.name}</option>}</For>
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
              <label class="check task-form__choice">
                <input
                  type="checkbox"
                  checked={needs().includes(task.task)}
                  onChange={() => toggleNeed(task.task)}
                />
                <span>{taskTitle(task, props.titles)}</span>
              </label>
            )}
          </For>
        </fieldset>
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
