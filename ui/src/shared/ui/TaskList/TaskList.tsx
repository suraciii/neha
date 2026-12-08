import { createMemo, createSignal, For, Show } from "solid-js";
import type { Bot, TaskView, User } from "@/shared/api";
import { type MessageKey, t } from "@/shared/i18n";
import { TASK_STATES, taskTitle } from "@/shared/lib/domain";
import "./TaskList.css";

interface TaskListProps {
  tasks: TaskView[];
  titles?: Record<string, string>;
  groupNames?: Record<string, string>;
  users: User[];
  bots: Bot[];
  onOpen: (task: TaskView) => void;
}

// One readable Task list, grouped in lifecycle order. Tag and assignee
// narrowings are browser state only: neither sends a command nor changes a
// Board's persistent tag filter.
export default function TaskList(props: TaskListProps) {
  const [selectedTags, setSelectedTags] = createSignal<string[]>([]);
  const [assignee, setAssignee] = createSignal<string | null>(null);
  const titles = () => props.titles ?? {};
  const tags = createMemo(() =>
    [...new Set(props.tasks.flatMap((task) => task.tags))].sort((a, b) => a.localeCompare(b)),
  );
  const assignees = createMemo(() => {
    const ids = new Set(props.tasks.flatMap((task) => (task.assignee ? [task.assignee] : [])));
    return [...ids];
  });
  const assigneeValue = () => {
    const chosen = assignee();
    return chosen === null ? "any" : chosen === "" ? "none" : chosen;
  };
  const filtered = createMemo(() =>
    props.tasks.filter((task) => {
      const chosen = selectedTags();
      const chosenAssignee = assignee();
      return (
        (chosen.length === 0 || chosen.some((tag) => task.tags.includes(tag))) &&
        (chosenAssignee === null ||
          (chosenAssignee === "" ? task.assignee === null : task.assignee === chosenAssignee))
      );
    }),
  );
  const grouped = createMemo(() =>
    TASK_STATES.map((state) => ({
      state,
      tasks: filtered().filter((task) => task.state === state),
    })),
  );
  const userName = (id: string) => props.users.find((user) => user.id === id)?.display_name ?? id;
  const botName = (id: string) => props.bots.find((bot) => bot.id === id)?.name ?? id;

  function toggleTag(tag: string) {
    setSelectedTags((chosen) =>
      chosen.includes(tag) ? chosen.filter((value) => value !== tag) : [...chosen, tag],
    );
  }

  return (
    <section class="task-list" aria-label={t("boards.tasks")}>
      <Show when={tags().length > 0 || assignees().length > 0}>
        <div class="task-list__filters">
          <Show when={tags().length > 0}>
            <fieldset class="task-list__tags" aria-label={t("task.filter.tags")}>
              <button
                class={`chip chip--button${selectedTags().length === 0 ? " is-active" : ""}`}
                type="button"
                aria-pressed={selectedTags().length === 0 ? "true" : "false"}
                onClick={() => setSelectedTags([])}
              >
                {t("task.filter.allTags")}
              </button>
              <For each={tags()}>
                {(tag) => (
                  <button
                    class={`chip chip--button${selectedTags().includes(tag) ? " is-active" : ""}`}
                    type="button"
                    aria-pressed={selectedTags().includes(tag) ? "true" : "false"}
                    onClick={() => toggleTag(tag)}
                  >
                    {tag}
                  </button>
                )}
              </For>
            </fieldset>
          </Show>
          <Show when={assignees().length > 0 || props.tasks.some((task) => task.assignee === null)}>
            <label class="task-list__assignee">
              <span>{t("task.filter.assignee")}</span>
              <select
                class="input"
                value={assigneeValue()}
                onChange={(event) =>
                  setAssignee(
                    event.currentTarget.value === "any"
                      ? null
                      : event.currentTarget.value === "none"
                        ? ""
                        : event.currentTarget.value,
                  )
                }
              >
                <option value="any">{t("task.filter.anyone")}</option>
                <option value="none">{t("task.unassigned")}</option>
                <For each={assignees()}>{(id) => <option value={id}>{botName(id)}</option>}</For>
              </select>
            </label>
          </Show>
        </div>
      </Show>

      <Show when={filtered().length === 0}>
        <p class="task-list__empty">
          {props.tasks.length === 0 ? t("task.list.empty") : t("task.filter.empty")}
        </p>
      </Show>

      <For each={grouped()}>
        {(group) => (
          <Show when={group.tasks.length > 0}>
            <section
              class="task-list__state"
              aria-label={t(`task.state.${group.state}` as MessageKey)}
            >
              <h3 class="task-list__state-title">
                {t(`task.state.${group.state}` as MessageKey)}
                <span>{group.tasks.length}</span>
              </h3>
              <ul class="task-list__rows">
                <For each={group.tasks}>
                  {(task) => (
                    <li>
                      <button
                        class="task-list__row"
                        type="button"
                        aria-label={t("task.open", { title: taskTitle(task, titles()) })}
                        onClick={() => props.onOpen(task)}
                      >
                        <span class="task-list__row-heading">
                          <span
                            class={`task-list__state-mark task-list__state-mark--${task.state}`}
                          />
                          <span class="task-list__title">{taskTitle(task, titles())}</span>
                        </span>
                        <span class="task-list__meta">
                          <span>
                            {t("task.owner")}: {userName(task.owner)}
                          </span>
                          <span>
                            {t("task.assignee")}:{" "}
                            {task.assignee ? botName(task.assignee) : t("task.unassigned")}
                          </span>
                          <Show when={props.groupNames?.[task.group]}>
                            {(name) => <span>{name()}</span>}
                          </Show>
                        </span>
                        <Show when={task.tags.length > 0}>
                          <span class="task-list__row-tags">
                            <For each={task.tags}>
                              {(tag) => <span class="task-list__tag badge">{tag}</span>}
                            </For>
                          </span>
                        </Show>
                      </button>
                    </li>
                  )}
                </For>
              </ul>
            </section>
          </Show>
        )}
      </For>
    </section>
  );
}
