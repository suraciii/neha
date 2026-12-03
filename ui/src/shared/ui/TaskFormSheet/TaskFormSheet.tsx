import { createSignal, For, onCleanup, onSettled, Show } from "solid-js";
import type { Bot, Commands, Group, Message, TaskView } from "@/shared/api";
import { t } from "@/shared/i18n";
import { assignableBots, taskResultId, taskTags, taskTitle } from "@/shared/lib/domain";
import { messageFor } from "@/shared/lib/errors";
import { holdFocusIn } from "@/shared/lib/focusTrap";
import Icon from "@/shared/ui/Icon";
import "./TaskFormSheet.css";

export interface TaskFormResult {
  task: string;
  message: string;
}

interface TaskFormSheetProps {
  mode: "create" | "promote" | "edit";
  group: Group;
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
  const [text, setText] = createSignal(
    props.mode === "create" ? (props.rootMessage?.text ?? "") : "",
  );
  const [assignee, setAssignee] = createSignal(props.task?.assignee ?? "");
  const [tags, setTags] = createSignal(props.task?.tags.join(", ") ?? "");
  const [needs, setNeeds] = createSignal<string[]>(props.task?.needs ?? []);
  const [busy, setBusy] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);
  let textInput: HTMLTextAreaElement | undefined;
  let panel: HTMLElement | undefined;
  onSettled(() => textInput?.focus());
  onCleanup(holdFocusIn({ panel: () => panel, fallback: () => textInput }));

  const bots = () => assignableBots(props.group, props.bots);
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
      if (task.group !== props.group.id || task.task === props.task?.task) return false;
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
    if (props.mode === "create" && text().trim() === "") return;
    setBusy(true);
    setError(null);
    try {
      let taskId: string | null = null;
      let messageId = props.task?.root_message ?? props.rootMessage?.id ?? "";
      if (props.mode === "create") {
        const result = await props.commands.command<unknown>("task_create", {
          group: props.group.id,
          text: text().trim(),
          assignee: chosenAssignee,
          tags: chosenTags,
          needs: chosenNeeds,
        });
        taskId = taskResultId(result, "task");
        messageId = taskResultId(result, "message") ?? messageId;
      } else if (props.mode === "promote" && props.rootMessage) {
        const result = await props.commands.command<unknown>("task_promote", {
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
        const patch: Record<string, unknown> = { task: taskId };
        if (props.task.tags.join("\u0000") !== chosenTags.join("\u0000")) {
          patch.tags = chosenTags;
        }
        if (props.task.needs.join("\u0000") !== chosenNeeds.join("\u0000")) {
          patch.needs = chosenNeeds;
        }
        // A null assignee is not a clearing operation on the current wire.
        if (chosenAssignee && chosenAssignee !== props.task.assignee) {
          patch.assignee = chosenAssignee;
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

  return (
    <div class="dialog-layer">
      <section
        class="dialog task-form"
        ref={panel}
        role="dialog"
        aria-modal="true"
        aria-label={title()}
        onKeyDown={(event) => {
          if (event.key === "Escape" && !busy()) props.onClose();
        }}
      >
        <header class="dialog__head">
          <h2 class="dialog__title">{title()}</h2>
          <button
            class="dialog__close"
            type="button"
            aria-label={t("task.create.close")}
            disabled={busy()}
            onClick={props.onClose}
          >
            <Icon name="x" size="sm" />
          </button>
        </header>
        <form class="task-form__body" onSubmit={submit}>
          <Show
            when={props.mode === "create"}
            fallback={<p class="task-form__root">{rootText()}</p>}
          >
            <label class="field">
              <span class="field__label">{t("task.create.name")}</span>
              <textarea
                class="input task-form__text"
                ref={textInput}
                name="task_text"
                rows={4}
                value={text()}
                placeholder={t("task.create.nameHint")}
                onInput={(event) => setText(event.currentTarget.value)}
              />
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
              <Show when={!props.task || props.task.assignee === null}>
                <option value="">{t("task.unassigned")}</option>
              </Show>
              <For each={bots()}>{(bot) => <option value={bot.id}>{bot.name}</option>}</For>
            </select>
          </label>
          <label class="field">
            <span class="field__label">{t("task.tags")}</span>
            <input
              class="input"
              name="task_tags"
              type="text"
              value={tags()}
              placeholder={t("task.create.tagsHint")}
              onInput={(event) => setTags(event.currentTarget.value)}
            />
          </label>
          <fieldset class="task-form__needs">
            <legend class="field__label">{t("task.needs")}</legend>
            <Show when={needsTasks().length === 0}>
              <p class="field__hint">{t("task.create.needsEmpty")}</p>
            </Show>
            <For each={needsTasks()}>
              {(task) => (
                <label class="task-form__choice">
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
          <Show when={error()}>
            {(said) => (
              <p class="field__error" role="alert">
                {said()}
              </p>
            )}
          </Show>
          <div class="task-form__actions">
            <button class="btn btn--quiet" type="button" disabled={busy()} onClick={props.onClose}>
              {t("common.cancel")}
            </button>
            <button class="btn btn--primary" type="submit" disabled={busy()}>
              {busy()
                ? t("task.create.saving")
                : props.mode === "create"
                  ? t("task.create")
                  : props.mode === "promote"
                    ? t("task.promote")
                    : t("task.save")}
            </button>
          </div>
        </form>
      </section>
    </div>
  );
}
