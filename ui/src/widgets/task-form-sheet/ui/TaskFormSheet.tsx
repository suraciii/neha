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
import { locale, type MessageKey, t } from "@/shared/i18n";
import { loadTaskThreadSummaries } from "@/shared/lib/chat";
import { botDisplayName } from "@/shared/lib/computers";
import {
  assignableBoardBots,
  assignableBots,
  canPostBoard,
  canPostGroup,
  cleanTaskTitleText,
  taskDisplayTitle,
  taskResultId,
  taskTags,
} from "@/shared/lib/domain";
import { localizedFailureCopy, messageFor } from "@/shared/lib/errors";
import { plainPreview } from "@/shared/lib/format";
import Banner from "@/shared/ui/Banner";
import Button from "@/shared/ui/Button";
import Checkbox from "@/shared/ui/Checkbox";
import DialogShell from "@/shared/ui/DialogShell";
import EmptyState from "@/shared/ui/EmptyState";
import { Field, Input, Select, Textarea } from "@/shared/ui/Field";
import SegmentedControl from "@/shared/ui/SegmentedControl";
import "./TaskFormSheet.css";

export interface TaskFormResult {
  task: string;
  message: string;
  board?: string;
  group?: string;
}

interface TaskFormSheetProps {
  mode: "create" | "promote" | "edit";
  // The Group or standalone Board the Task belongs to.
  // All Tasks / 1:1 Chat creates on a container chosen in the form, so it
  // passes no Group.
  group?: Group | BoardView;
  // Create from the All Tasks overview or a 1:1 Chat: choose an active Group
  // or standalone Board the User may post to.
  overview?: boolean;
  // When true in `promote` mode on a Group, attach the Task in place on this
  // Group's Thread by default instead of copying into a separate Board.
  inPlace?: boolean;
  // Optional initial backlog state (`draft` or `ready`) for create/promote.
  defaultState?: "draft" | "ready";
  account?: Account;
  // Visible Boards so promotion/overview can target a standalone Board.
  boards?: BoardView[];
  // Visible active Groups so overview / 1:1 Chat creation can target a Group.
  groups?: Group[];
  // Opens the New Board form for this Task form. The form itself stays
  // mounted while the Board form covers it, so the answer names the Board it
  // created (`null` when the reader cancelled) and the form selects it.
  onCreateBoard?: (onFinished: (created: string | null) => void) => void;
  // Optional originating 1:1 Chat so `task_create` also posts a clickable
  // `task_ref` Card back into the Chat atomically.
  sourceChat?: string;
  // When true in edit mode, submitting requires an assignee for plain Groups
  // and immediately moves the Task to `ready` after saving changes.
  thenSetReady?: boolean;
  // Notified if `task_update` succeeded before a follow-up `task_set_state`
  // failed, so the host refreshes persisted edits even if the reader cancels.
  onPartialUpdate?: () => void;
  task?: TaskView;
  rootMessage?: Message;
  tasks: TaskView[];
  titles?: Record<string, string>;
  bots: Bot[];
  commands: Commands;
  onClose: () => void;
  onSaved: (result: TaskFormResult) => void;
}

function initialTaskText(message: Message | undefined): string {
  if (!message) return "";
  const trimmed = message.text.trim();
  if (trimmed !== "") return message.text;
  const hasFiles = (message.files?.length ?? 0) > 0 || Boolean(message.file);
  return hasFiles ? t("task.fromAttachment") : "";
}

function rootMessageFileIds(message: Message | undefined): string[] {
  if (!message) return [];
  const ids: string[] = [];
  if (Array.isArray(message.files)) {
    for (const id of message.files) {
      if (typeof id === "string" && id !== "" && !ids.includes(id)) ids.push(id);
    }
  }
  if (typeof message.file === "string" && message.file !== "" && !ids.includes(message.file)) {
    ids.push(message.file);
  }
  return ids;
}

// The one Task form for a new Task, a promoted root, and an owner's edit.
// Promotion never writes the root text: the command names the existing Message
// and carries its optional fields in the same atomic create.
export default function TaskFormSheet(props: TaskFormSheetProps) {
  const viewerIsAdmin = () => props.account?.role === "owner" || props.account?.role === "admin";
  const localizedFailureText = (raw: string) => {
    if (raw.trim() === "") return raw;
    const copy = localizedFailureCopy(raw, undefined, locale(), viewerIsAdmin());
    return copy === null ? raw : t(copy.key, copy.params);
  };
  const suggestedTitle = (message: Message | undefined) => {
    return message ? cleanTaskTitleText(localizedFailureText(message.text)) : "";
  };
  // Callers pass an immutable open-sheet snapshot for `task` / `rootMessage`,
  // so writable derived signals initialize cleanly without clobbering edits.
  const [text, setText] = createSignal(() => {
    if (props.mode !== "create") return "";
    const raw = initialTaskText(props.rootMessage);
    return untrack(() => localizedFailureText(raw));
  });
  const [shortTitle, setShortTitle] = createSignal(() => {
    if (props.mode === "edit") return props.task?.title ?? "";
    const explicit = props.task?.title;
    if (explicit != null) return explicit;
    const root = props.rootMessage;
    return untrack(() => suggestedTitle(root));
  });
  const [initialState, setInitialState] = createSignal<"draft" | "ready">(
    () => props.defaultState ?? "ready",
  );
  const [startRun, setStartRun] = createSignal(false);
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
  const writableGroups = () =>
    (props.groups ?? []).filter(
      (known) =>
        known.archived !== true && (props.account ? canPostGroup(known, props.account) : true),
    );
  const inPlacePromote = () =>
    props.mode === "promote" &&
    props.inPlace === true &&
    props.group !== undefined &&
    !("board" in props.group);
  const [selectedBoardId, setSelectedBoardId] = createSignal(() =>
    props.mode === "promote" && !inPlacePromote() ? (writableBoards()[0]?.board ?? "") : "",
  );
  const [promoteTasks, setPromoteTasks] = createSignal<TaskView[]>([]);
  const [promoteTitles, setPromoteTitles] = createSignal<Record<string, string>>({});
  const [busy, setBusy] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);
  const [titleError, setTitleError] = createSignal<string | null>(null);
  const [creatingBoard, setCreatingBoard] = createSignal(false);
  const [assigneeError, setAssigneeError] = createSignal<string | null>(null);
  let savedEditBaseline: {
    title: string;
    assignee: string | null;
    tags: string[];
    needs: string[];
  } | null = null;
  let textInput: HTMLTextAreaElement | undefined;
  let boardSelect: HTMLSelectElement | undefined;
  let tagsInput: HTMLInputElement | undefined;
  let assigneeSelect: HTMLSelectElement | undefined;
  // A create starts on the name; promotion starts on the target Board; an edit
  // has no name field, so the first editable value takes the keyboard.
  onSettled(() => {
    if (untrack(() => props.mode === "edit" && props.thenSetReady === true)) {
      assigneeSelect?.focus();
      return;
    }
    const first = untrack(overviewCreate)
      ? (boardSelect ?? textInput ?? tagsInput)
      : (textInput ?? boardSelect ?? tagsInput);
    first?.focus();
  });

  const overviewCreate = () => props.mode === "create" && props.overview === true;
  // Legacy promote without `inPlace` and overview create pick a target container.
  const chooseBoard = () => (props.mode === "promote" && !inPlacePromote()) || overviewCreate();
  const hasGroupTargets = () => overviewCreate() && writableGroups().length > 0;
  const standalone = () => {
    const group = props.group;
    return group !== undefined && "board" in group ? group : null;
  };
  const selectedBoard = () =>
    chooseBoard()
      ? (writableBoards().find((known) => known.board === selectedBoardId()) ?? null)
      : standalone();
  const selectedOverviewGroup = () =>
    overviewCreate()
      ? (writableGroups().find((known) => known.id === selectedBoardId()) ?? null)
      : null;
  const hasChosenTarget = () =>
    !chooseBoard() || selectedBoard() !== null || selectedOverviewGroup() !== null;
  const hasAnyTarget = () =>
    !chooseBoard() ||
    writableBoards().length > 0 ||
    (overviewCreate() && writableGroups().length > 0);
  const scope = () => {
    const board = selectedBoard();
    if (board !== null) return board.board;
    const overviewGroup = selectedOverviewGroup();
    if (overviewGroup !== null) return overviewGroup.id;
    const group = props.group;
    return group !== undefined && "id" in group ? group.id : "";
  };
  // A ready Task in a plain Group runs only through its assignee: no Board's
  // claimants will ever pick it up. A parked Draft Task (created or edited) or
  // a Board target may stay unassigned.
  const needsAssignee = () => {
    if (
      (props.mode !== "edit" && initialState() === "draft") ||
      (props.mode === "edit" && props.task?.state === "draft" && props.thenSetReady !== true)
    ) {
      return false;
    }
    if (overviewCreate()) {
      const targetGroup = selectedOverviewGroup();
      return targetGroup !== null && !targetGroup.board_id;
    }
    if (chooseBoard()) return false;
    const group = props.group;
    return group !== undefined && !("board" in group) && !group.board_id;
  };
  // The form reads no Computers, so same-named Bots are told apart by ID tail.
  const botLabel = (bot: Bot) => botDisplayName(bot, props.bots, []);
  const bots = () => {
    const overviewGroup = selectedOverviewGroup();
    if (overviewGroup !== null) return assignableBots(overviewGroup, props.bots);
    if (chooseBoard()) return assignableBoardBots(selectedBoard(), props.bots);
    if (props.group === undefined) return [];
    return standalone() === null
      ? assignableBots(props.group as Group, props.bots)
      : assignableBoardBots(standalone(), props.bots);
  };
  createEffect(
    () =>
      chooseBoard()
        ? {
            ids: [
              ...(overviewCreate() ? writableGroups().map((known) => known.id) : []),
              ...writableBoards().map((known) => known.board),
            ],
            isPromote: props.mode === "promote",
          }
        : null,
    (target) => {
      if (target === null) return;
      const { ids, isPromote } = target;
      const [first] = ids;
      if (ids.length === 0) {
        setSelectedBoardId("");
      } else if (!ids.includes(untrack(selectedBoardId))) {
        setSelectedBoardId(isPromote && first !== undefined ? first : "");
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
    () => {
      if (!chooseBoard()) return null;
      const boardId = selectedBoardId();
      return {
        boardId,
        commands: props.commands,
        isGroupTarget: overviewCreate() && writableGroups().some((g) => g.id === boardId),
      };
    },
    (target) => {
      if (target === null) return;
      const { boardId, commands, isGroupTarget } = target;
      const current = ++promoteGeneration;
      setNeeds([]);
      if (boardId === "") {
        setPromoteTasks([]);
        setPromoteTitles({});
        return;
      }
      setPromoteTasks(untrack(() => props.tasks.filter((task) => task.group === boardId)));
      setPromoteTitles({});
      // The target's previews come from the Threads its Tasks reference, so
      // the Task list lands first.
      void (async () => {
        const list = await commands
          .command("task_list", isGroupTarget ? { group: boardId } : { board: boardId })
          .catch(() => null);
        if (current !== promoteGeneration) return;
        const rows = Array.isArray(list) ? (list as TaskView[]) : null;
        if (rows !== null) setPromoteTasks(rows);
        const referenced =
          rows ?? untrack(() => props.tasks.filter((task) => task.group === boardId));
        const threads = await loadTaskThreadSummaries(commands, boardId, referenced).catch(
          () => [],
        );
        if (current !== promoteGeneration) return;
        setPromoteTitles(
          Object.fromEntries(
            threads.map(
              (summary: ThreadSummary) =>
                [summary.thread.id, plainPreview(summary.thread.preview)] as const,
            ),
          ),
        );
      })();
    },
  );
  onCleanup(() => {
    promoteGeneration += 1;
  });
  function titleOf(task: TaskView, titles: Record<string, string> | undefined): string {
    return taskDisplayTitle(task, titles, t("boards.task.untitled"), viewerIsAdmin());
  }
  const rootText = () => {
    if (props.task) return titleOf(props.task, props.titles);
    return localizedFailureText(props.rootMessage?.text ?? "");
  };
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
    const chosenTitle = shortTitle().trim();
    const chosenState = initialState();
    if (props.mode === "create" && text().trim() === "") {
      setTitleError(t("task.create.nameRequired"));
      textInput?.focus();
      return;
    }
    if (
      (props.mode !== "edit" || props.thenSetReady === true) &&
      needsAssignee() &&
      chosenAssignee === null
    ) {
      setAssigneeError(t("task.create.assigneeRequired"));
      assigneeSelect?.focus();
      return;
    }
    const targetBoard = selectedBoard();
    const targetGroup = selectedOverviewGroup();
    if (chooseBoard() && targetBoard === null && targetGroup === null) return;
    setTitleError(null);
    setAssigneeError(null);
    setBusy(true);
    setError(null);
    try {
      let taskId: string | null = null;
      let messageId = props.task?.root_message ?? props.rootMessage?.id ?? "";
      let savedBoard: string | undefined;
      let savedGroup: string | undefined;
      if (props.mode === "create") {
        const forwardedFiles = rootMessageFileIds(props.rootMessage);
        const args: CommandArgs<"task_create"> = {
          group: scope(),
          text: text().trim(),
          assignee: chosenAssignee,
          tags: chosenTags,
          needs: chosenNeeds,
          ...(chosenTitle !== "" ? { title: chosenTitle } : {}),
          ...(chosenState === "draft" ? { state: "draft" as const } : {}),
          ...(chosenState === "draft" && startRun() && chosenAssignee !== null
            ? { start_run: true }
            : {}),
          ...(forwardedFiles.length > 0 ? { file_ids: forwardedFiles } : {}),
          ...(props.sourceChat ? { source_chat: props.sourceChat } : {}),
        };
        const result = await props.commands.command("task_create", args);
        taskId = taskResultId(result, "task");
        messageId = taskResultId(result, "message") ?? messageId;
        if (overviewCreate() && targetBoard) savedBoard = targetBoard.board;
        if (overviewCreate() && targetGroup) savedGroup = targetGroup.id;
      } else if (props.mode === "promote" && props.rootMessage) {
        const args: CommandArgs<"task_promote"> = {
          message: props.rootMessage.id,
          ...(targetBoard ? { board: targetBoard.board } : {}),
          ...(chosenTitle !== "" ? { title: chosenTitle } : {}),
          ...(chosenState === "draft" ? { state: "draft" as const } : {}),
          assignee: chosenAssignee,
          tags: chosenTags,
          needs: chosenNeeds,
        };
        const result = await props.commands.command("task_promote", args);
        taskId = taskResultId(result, "task");
        messageId = taskResultId(result, "message") ?? props.rootMessage.id;
        if (targetBoard) savedBoard = targetBoard.board;
      } else if (props.mode === "edit" && props.task) {
        taskId = props.task.task;
        messageId = props.task.root_message;
      }
      if (taskId === null) throw new Error("the Space did not name the Task");
      if (props.mode === "edit" && props.task) {
        const baseline = savedEditBaseline ?? {
          title: props.task.title?.trim() ?? "",
          assignee: props.task.assignee ?? null,
          tags: [...props.task.tags],
          needs: [...props.task.needs],
        };
        const patch: CommandArgs<"task_update"> = { task: taskId };
        if (chosenTitle !== baseline.title) {
          if (chosenTitle === "") patch.clear_title = true;
          else patch.title = chosenTitle;
        }
        if (baseline.tags.join("\u0000") !== chosenTags.join("\u0000")) {
          patch.tags = chosenTags;
        }
        if (baseline.needs.join("\u0000") !== chosenNeeds.join("\u0000")) {
          patch.needs = chosenNeeds;
        }
        if (chosenAssignee && chosenAssignee !== baseline.assignee) {
          patch.assignee = chosenAssignee;
        } else if (!chosenAssignee && baseline.assignee && !needsAssignee()) {
          patch.clear_assignee = true;
        }
        if (Object.keys(patch).length > 1) {
          await props.commands.command("task_update", patch);
          savedEditBaseline = {
            title: chosenTitle,
            assignee: chosenAssignee ?? (!needsAssignee() ? null : baseline.assignee),
            tags: [...chosenTags],
            needs: [...chosenNeeds],
          };
          if (props.thenSetReady === true) {
            props.onPartialUpdate?.();
          }
        }
        if (props.thenSetReady === true) {
          await props.commands.command("task_set_state", { task: taskId, state: "ready" });
        }
      }
      props.onSaved({
        task: taskId,
        message: messageId,
        ...(savedBoard ? { board: savedBoard } : {}),
        ...(savedGroup ? { group: savedGroup } : {}),
      });
    } catch (reason) {
      setError(messageFor(reason));
      setBusy(false);
    }
  }

  const confirmLabel = () =>
    busy()
      ? t("task.create.saving")
      : props.mode === "edit" && props.thenSetReady === true
        ? t("task.setState.toReady")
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
              (chooseBoard() && !hasChosenTarget()) ||
              ((props.mode !== "edit" || props.thenSetReady === true) &&
                needsAssignee() &&
                bots().length === 0),
          },
        }}
      >
        <Show when={props.mode === "create"} fallback={<p class="task-form__root">{rootText()}</p>}>
          <Field
            label={t("task.create.name")}
            error={titleError() ?? undefined}
            errorId="task-form-error"
          >
            <Textarea
              class="task-form__text"
              ref={(element) => {
                textInput = element;
              }}
              name="task_text"
              rows={4}
              value={text()}
              placeholder={t("task.create.nameHint")}
              onInput={(event) => {
                setTitleError(null);
                setText(event.currentTarget.value);
              }}
            />
          </Field>
        </Show>
        <Show when={props.mode !== "create"}>
          <p class="field__hint">{t("task.create.rootHint")}</p>
        </Show>
        <Field label={t("task.create.shortTitle")}>
          <Input
            name="task_title"
            type="text"
            maxlength={120}
            value={shortTitle()}
            placeholder={t("task.create.shortTitleHint")}
            onInput={(event) => setShortTitle(event.currentTarget.value)}
          />
        </Field>
        <Show when={props.mode !== "edit"}>
          <Field label={t("task.create.startMode")}>
            <SegmentedControl<"draft" | "ready">
              label={t("task.create.startMode")}
              value={initialState()}
              items={[
                { value: "draft", label: t("task.create.startDraft") },
                { value: "ready", label: t("task.create.startReady") },
              ]}
              onChange={(next) => setInitialState(next)}
            />
          </Field>
        </Show>
        <Show
          when={hasAnyTarget()}
          fallback={
            <EmptyState
              class="task-form__empty"
              size="sm"
              align="start"
              live
              title={
                overviewCreate()
                  ? hasGroupTargets() || props.groups !== undefined
                    ? t("task.create.noTarget")
                    : t("task.create.noBoard")
                  : t("task.promote.empty")
              }
              description={
                overviewCreate()
                  ? hasGroupTargets() || props.groups !== undefined
                    ? t("task.create.noTargetHint")
                    : t("task.create.noBoardHint")
                  : t("task.promote.emptyHint")
              }
              action={
                <Show when={props.onCreateBoard}>
                  <Button variant="quiet" type="button" onClick={requestBoard}>
                    {t("boards.new")}
                  </Button>
                </Show>
              }
            />
          }
        >
          <Show when={chooseBoard()}>
            <Field
              label={
                overviewCreate()
                  ? hasGroupTargets()
                    ? t("task.create.target")
                    : t("task.create.board")
                  : t("task.promote.board")
              }
            >
              <Select
                ref={(element) => {
                  boardSelect = element;
                }}
                name="task_board"
                required
                value={selectedBoardId()}
                onChange={(event) => setSelectedBoardId(event.currentTarget.value)}
              >
                <Show when={overviewCreate()}>
                  <option value="" disabled>
                    {hasGroupTargets()
                      ? t("task.create.chooseTarget")
                      : t("task.create.chooseBoard")}
                  </option>
                </Show>
                <Show when={overviewCreate()}>
                  <For each={writableGroups()}>
                    {(target) => <option value={target.id}>{target.name}</option>}
                  </For>
                </Show>
                <For each={writableBoards()}>
                  {(board) => <option value={board.board}>{board.name}</option>}
                </For>
              </Select>
            </Field>
          </Show>
          <Field
            label={t("task.create.assignee")}
            hint={
              needsAssignee() && !assigneeError()
                ? bots().length === 0
                  ? t("task.create.noAssignee")
                  : t("task.create.assigneeHint")
                : undefined
            }
            hintId="task-form-assignee-note"
            error={needsAssignee() ? (assigneeError() ?? undefined) : undefined}
            errorId="task-form-assignee-note"
          >
            <Select
              ref={(element) => {
                assigneeSelect = element;
              }}
              name="task_assignee"
              value={assignee()}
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
            </Select>
          </Field>
          <Show when={props.mode === "create" && initialState() === "draft" && assignee() !== ""}>
            <Checkbox
              class="task-form__choice"
              checked={startRun()}
              onChange={(checked) => setStartRun(checked)}
            >
              {t("task.create.startRun")}
            </Checkbox>
          </Show>
          <Field label={t("task.tags")}>
            <Input
              ref={(element) => {
                tagsInput = element;
              }}
              name="task_tags"
              list="task-form-tags"
              type="text"
              value={tags()}
              placeholder={t("task.create.tagsHint")}
              onInput={(event) => setTags(event.currentTarget.value)}
            />
            <datalist id="task-form-tags">
              <For each={tagSuggestions()}>{(tag) => <option value={tag} />}</For>
            </datalist>
          </Field>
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
        <Show when={error()}>{(said) => <Banner tone="error">{said()}</Banner>}</Show>
      </DialogShell>
    </Show>
  );
}
