import { createMemo, createSignal, createUniqueId, For, Show, untrack } from "solid-js";
import type { Bot, TaskView } from "@/shared/api";
import { t } from "@/shared/i18n";
import { botDisplayName } from "@/shared/lib/computers";
import {
  noTaskFilter,
  type TaskFilter,
  taskFilterAssignees,
  taskFilterTags,
} from "@/shared/lib/domain";
import Button from "@/shared/ui/Button";
import DialogShell from "@/shared/ui/DialogShell";
import { Select } from "@/shared/ui/Field";
import FilterChip from "@/shared/ui/FilterChip";
import "./GroupBoardFilter.css";

interface GroupBoardFilterProps {
  filter: TaskFilter;
  tasks: TaskView[];
  bots: Bot[];
  deletedBots?: Array<{ bot: string; name: string }>;
  // Active (`claimed` / `in_progress`) Tasks with idle or failed live activity.
  notRunningCount?: number;
  restoreFocus?: HTMLElement | null | (() => HTMLElement | undefined);
  onApply: (filter: TaskFilter) => void;
  onClose: () => void;
}

// The Group Board's filter sheet. The sheet holds a draft choice and applies
// it once, so closing without applying leaves the board exactly as it was.
export default function GroupBoardFilter(props: GroupBoardFilterProps) {
  const selectId = createUniqueId();
  const initial = untrack(() => props.filter);
  const [tags, setTags] = createSignal<string[]>([...initial.tags]);
  const [assignee, setAssignee] = createSignal<string | null>(initial.assignee);
  const [notRunning, setNotRunning] = createSignal<boolean>(initial.notRunning === true);
  const allTags = createMemo(() => taskFilterTags(props.tasks));
  const assignees = createMemo(() => taskFilterAssignees(props.tasks));
  const retainedAssignee = () => {
    const chosen = assignee();
    return chosen !== null && chosen !== "" && !assignees().includes(chosen) ? chosen : null;
  };
  const assigneeValue = () => {
    const chosen = assignee();
    return chosen === null ? "any" : chosen === "" ? "none" : chosen;
  };
  const botOption = (id: string) => {
    const known = props.bots.find((bot) => bot.id === id);
    if (known) return botDisplayName(known, props.bots, []);
    const deleted = props.deletedBots?.find((bot) => bot.bot === id);
    if (deleted) return t("group.botDeleted", { name: deleted.name });
    return t("boards.task.botUnavailable");
  };
  const active = () => tags().length > 0 || assignee() !== null || notRunning();
  const showNotRunning = () =>
    (props.notRunningCount ?? 0) > 0 || notRunning() || initial.notRunning === true;
  const notRunningLabel = () => {
    const count = props.notRunningCount ?? 0;
    return count > 0 ? t("task.filter.notRunningCount", { count }) : t("task.filter.notRunning");
  };

  function toggleTag(tag: string) {
    setTags((current) =>
      current.includes(tag) ? current.filter((value) => value !== tag) : [...current, tag],
    );
  }

  function chooseAssignee(value: string) {
    setAssignee(value === "any" ? null : value === "none" ? "" : value);
  }

  function apply() {
    props.onApply({
      tags: tags(),
      assignee: assignee(),
      ...(notRunning() ? { notRunning: true } : {}),
    });
    props.onClose();
  }

  function clear() {
    props.onApply(noTaskFilter());
    props.onClose();
  }

  return (
    <DialogShell
      title={t("task.filter.entry")}
      closeLabel={t("common.close")}
      size="sm"
      onClose={props.onClose}
      restoreFocus={props.restoreFocus}
      class="group-board-filter"
    >
      <div class="group-board-filter__body">
        <div class="group-board-filter__field">
          <label for={selectId}>{t("group.reading.assignedTo")}</label>
          <Select
            id={selectId}
            value={assigneeValue()}
            onChange={(event) => chooseAssignee(event.currentTarget.value)}
          >
            <option value="any">{t("group.reading.any")}</option>
            <option value="none">{t("task.unassigned")}</option>
            <Show when={retainedAssignee()}>
              {(id) => <option value={id()}>{botOption(id())}</option>}
            </Show>
            <For each={assignees()}>{(id) => <option value={id}>{botOption(id)}</option>}</For>
          </Select>
        </div>
        <Show when={showNotRunning()}>
          <fieldset class="group-board-filter__tags">
            <legend>{t("task.filter.status")}</legend>
            <div class="group-board-filter__chips">
              <FilterChip active={notRunning()} onClick={() => setNotRunning((value) => !value)}>
                {notRunningLabel()}
              </FilterChip>
            </div>
          </fieldset>
        </Show>
        <Show when={allTags().length > 0}>
          <fieldset class="group-board-filter__tags">
            <legend>{t("task.filter.tags")}</legend>
            <div class="group-board-filter__chips">
              <FilterChip active={tags().length === 0} onClick={() => setTags([])}>
                {t("task.filter.allTags")}
              </FilterChip>
              <For each={allTags()}>
                {(tag) => (
                  <FilterChip active={tags().includes(tag)} onClick={() => toggleTag(tag)}>
                    {tag}
                  </FilterChip>
                )}
              </For>
            </div>
          </fieldset>
        </Show>
        <div class="group-board-filter__actions">
          <Show when={active()}>
            <Button variant="quiet" size="sm" class="group-board-filter__clear" onClick={clear}>
              {t("task.filter.clear")}
            </Button>
          </Show>
          <Button variant="primary" class="group-board-filter__apply" onClick={apply}>
            {t("group.reading.apply")}
          </Button>
        </div>
      </div>
    </DialogShell>
  );
}
