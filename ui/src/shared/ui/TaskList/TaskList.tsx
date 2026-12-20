import { createMemo, createSignal, For, Show } from "solid-js";
import type { Bot, TaskView, User } from "@/shared/api";
import { type MessageKey, t } from "@/shared/i18n";
import { botDisplayName } from "@/shared/lib/computers";
import {
  TASK_STATES,
  taskFilterAssignees,
  taskFilterTags,
  taskMatchesFilter,
} from "@/shared/lib/domain";
import Badge from "@/shared/ui/Badge";
import EmptyState from "@/shared/ui/EmptyState";
import { Select } from "@/shared/ui/Field";
import FilterChip from "@/shared/ui/FilterChip";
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
  const tags = createMemo(() => taskFilterTags(props.tasks));
  const assignees = createMemo(() => taskFilterAssignees(props.tasks));
  const assigneeValue = () => {
    const chosen = assignee();
    return chosen === null ? "any" : chosen === "" ? "none" : chosen;
  };
  const filtered = createMemo(() =>
    props.tasks.filter((task) =>
      taskMatchesFilter(task, { tags: selectedTags(), assignee: assignee() }),
    ),
  );
  // A missing Thread preview keeps a neutral name; the internal Task ID is
  // never shown as a title or an accessible name.
  const titleOf = (task: TaskView): string => {
    const preview = titles()[task.root_message] ?? titles()[task.thread];
    return preview !== undefined && preview.trim() !== "" ? preview : t("boards.task.untitled");
  };
  const grouped = createMemo(() =>
    TASK_STATES.map((state) => ({
      state,
      tasks: filtered().filter((task) => task.state === state),
    })),
  );
  const userName = (id: string) => props.users.find((user) => user.id === id)?.display_name ?? id;
  // The list reads no Computers, so same-named Bots are told apart by ID tail.
  const botName = (id: string) => {
    const known = props.bots.find((bot) => bot.id === id);
    return known ? botDisplayName(known, props.bots, []) : id;
  };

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
              <FilterChip active={selectedTags().length === 0} onClick={() => setSelectedTags([])}>
                {t("task.filter.allTags")}
              </FilterChip>
              <For each={tags()}>
                {(tag) => (
                  <FilterChip active={selectedTags().includes(tag)} onClick={() => toggleTag(tag)}>
                    {tag}
                  </FilterChip>
                )}
              </For>
            </fieldset>
          </Show>
          <Show when={assignees().length > 0 || props.tasks.some((task) => task.assignee === null)}>
            <label class="task-list__assignee" for="task-list-assignee">
              <span>{t("task.filter.assignee")}</span>
              <Select
                id="task-list-assignee"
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
              </Select>
            </label>
          </Show>
        </div>
      </Show>

      <Show when={filtered().length === 0}>
        <EmptyState
          class="task-list__empty"
          align="start"
          title={props.tasks.length === 0 ? t("task.list.empty") : t("task.filter.empty")}
        />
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
                        aria-label={t("task.open", { title: titleOf(task) })}
                        onClick={() => props.onOpen(task)}
                      >
                        <span class="task-list__row-heading">
                          <span
                            class={`task-list__state-mark task-list__state-mark--${task.state}`}
                          />
                          <span class="task-list__title">{titleOf(task)}</span>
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
                              {(tag) => <Badge class="task-list__tag">{tag}</Badge>}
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
