//! Boards, Tasks and their command surface in the fake Space.

import type {
  BoardView,
  Bot,
  CommandResultMap,
  EventKind,
  Group,
  Message,
  TaskView,
} from "@/shared/api";

export interface BoardTaskState {
  groups: Group[];
  groupMessages: Message[];
  seq: number;
  boards: BoardView[];
  tasks: TaskView[];
  boardCreates: {
    name: string;
    users: string[];
    bots: string[];
    claimants: string[];
    tags: string[];
    public: boolean;
  }[];
  boardUpdates: {
    board: string;
    name?: string | null;
    claimants?: string[] | null;
    tags?: string[] | null;
  }[];
  boardDeletes: string[];
  taskCreates: {
    group: string;
    text: string;
    assignee?: string | null;
    tags: string[];
    needs: string[];
  }[];
  taskPromotes: {
    message: string;
    assignee?: string | null;
    tags: string[];
    needs: string[];
  }[];
  taskUpdates: {
    task: string;
    clear_assignee?: boolean;
    assignee?: string | null;
    tags?: string[] | null;
    needs?: string[] | null;
  }[];
  taskCancels: string[];
  taskReopens: string[];
}

export function resetBoardTask(state: BoardTaskState): void {
  state.boards = [];
  state.tasks = [];
  state.boardCreates = [];
  state.boardUpdates = [];
  state.boardDeletes = [];
  state.taskCreates = [];
  state.taskPromotes = [];
  state.taskUpdates = [];
  state.taskCancels = [];
  state.taskReopens = [];
}

interface Helpers {
  readsGroup: (group: Group) => boolean;
  requireGroupPost: (group: Group) => void;
  requireTask: (task: TaskView) => TaskView;
  requireTaskManager: (task: TaskView) => void;
  nextTaskId: () => string;
  nextBoardId: () => string;
  addTaskMessage: (group: Group, text: string, replyTo?: string) => Message;
  taskState: (task: TaskView) => TaskView["state"];
  canUseBot: (bot: Bot) => boolean;
  botFor: (id: string) => Bot;
}

type BoardTaskName =
  | "board_create"
  | "board_update"
  | "board_delete"
  | "board_list"
  | "board_show"
  | "task_create"
  | "task_promote"
  | "task_update"
  | "task_list"
  | "task_show"
  | "task_cancel"
  | "task_reopen";

export function boardTaskCommand(
  state: BoardTaskState,
  account: { id: string; is_admin: boolean },
  emit: (kind: EventKind, data: Record<string, unknown>) => void,
  refuse: (code: string, message: string) => Error,
  helpers: Helpers,
  name: BoardTaskName,
  args: unknown,
): CommandResultMap[BoardTaskName] {
  const {
    readsGroup,
    requireGroupPost,
    requireTask,
    requireTaskManager,
    nextTaskId,
    nextBoardId,
    addTaskMessage,
    taskState,
    canUseBot,
    botFor,
  } = helpers;
  // A standalone Board is readable through its own Grants; the fake lists no
  // legacy attached Board, which the client no longer asks for.
  const readableBoard = (board: BoardView): boolean =>
    board.owner === account.id ||
    account.is_admin ||
    board.everyone !== undefined ||
    board.members.some(
      (member) => member.member.kind === "user" && member.member.id === account.id,
    );
  switch (name) {
    case "board_create": {
      const asked = args as {
        name: string;
        users: string[];
        bots: string[];
        claimants: string[];
        tags: string[];
        public: boolean;
      };
      if (asked.name.trim() === "") throw refuse("invalid_argument", "a Board needs a name");
      state.boardCreates.push(asked);
      const board: BoardView = {
        board: nextBoardId(),
        owner: account.id,
        name: asked.name.trim(),
        claimants: [...asked.claimants],
        tags: [...asked.tags],
        created: "2026-01-01T00:00:00.000Z",
        standalone: true,
        members: [
          ...asked.users
            .filter((user) => user !== account.id)
            .map((user) => ({
              member: { kind: "user" as const, id: user },
              role: "post" as const,
            })),
          ...asked.bots.map((bot) => ({
            member: { kind: "bot" as const, id: bot },
            added_by: account.id,
            role: "post" as const,
          })),
        ],
        ...(asked.public ? { everyone: "read" as const } : {}),
        archived: false,
      };
      state.boards = [...state.boards, board];
      emit("neha.board.created", {
        board: board.board,
        owner: board.owner,
        name: board.name,
        claimants: board.claimants,
        tags: board.tags,
        standalone: true,
      });
      return { board: board.board } satisfies CommandResultMap["board_create"];
    }
    case "board_update": {
      const asked = args as {
        board: string;
        name?: string | null;
        claimants?: string[] | null;
        tags?: string[] | null;
      };
      const known = state.boards.find((board) => board.board === asked.board);
      if (!known) throw refuse("not_found", "no such Board");
      if (known.owner !== account.id) {
        throw refuse("forbidden", "only the Board owner changes it");
      }
      state.boardUpdates.push(asked);
      const next: BoardView = {
        ...known,
        ...(asked.name !== undefined && asked.name !== null ? { name: asked.name } : {}),
        ...(asked.claimants !== undefined && asked.claimants !== null
          ? { claimants: [...asked.claimants] }
          : {}),
        ...(asked.tags !== undefined && asked.tags !== null ? { tags: [...asked.tags] } : {}),
      };
      state.boards = state.boards.map((board) => (board.board === next.board ? next : board));
      emit("neha.board.updated", {
        board: next.board,
        ...(asked.name !== undefined && asked.name !== null ? { name: next.name } : {}),
        ...(asked.claimants !== undefined && asked.claimants !== null
          ? { claimants: next.claimants }
          : {}),
        ...(asked.tags !== undefined && asked.tags !== null ? { tags: next.tags } : {}),
      });
      return { board: next.board } satisfies CommandResultMap["board_update"];
    }
    case "board_delete": {
      const asked = args as { board: string };
      const known = state.boards.find((board) => board.board === asked.board);
      if (!known) throw refuse("not_found", "no such Board");
      if (known.owner !== account.id) {
        throw refuse("forbidden", "only the Board owner deletes it");
      }
      state.boardDeletes.push(asked.board);
      state.boards = state.boards.filter((board) => board.board !== asked.board);
      emit("neha.board.deleted", { board: asked.board });
      return { board: asked.board } satisfies CommandResultMap["board_delete"];
    }
    case "board_list": {
      const asked = (args ?? {}) as { archived?: boolean };
      return JSON.parse(
        JSON.stringify(
          state.boards.filter(
            (board) => board.archived === (asked.archived ?? false) && readableBoard(board),
          ),
        ),
      ) satisfies CommandResultMap["board_list"];
    }
    case "board_show": {
      const asked = args as { board: string };
      const known = state.boards.find((board) => board.board === asked.board);
      if (!known || !readableBoard(known)) throw refuse("not_found", "no such Board");
      return JSON.parse(JSON.stringify(known)) satisfies CommandResultMap["board_show"];
    }
    case "task_create": {
      const asked = args as {
        group: string;
        text: string;
        assignee?: string | null;
        tags: string[];
        needs: string[];
      };
      const group = state.groups.find((known) => known.id === asked.group);
      if (!group) throw refuse("not_found", "no such Group");
      requireGroupPost(group);
      if (asked.assignee) {
        const member = group.members.find(
          (known) => known.member.kind === "bot" && known.member.id === asked.assignee,
        );
        if (member?.role !== "post") {
          throw refuse("invalid_argument", "the assignee cannot post in the Group");
        }
        if (!canUseBot(botFor(asked.assignee))) {
          throw refuse("invalid_argument", "the User cannot use the assignee");
        }
      }
      for (const need of asked.needs) {
        const known = state.tasks.find((task) => task.task === need);
        if (!known || known.group !== group.id || known.state === "canceled") {
          throw refuse("invalid_argument", "a need is a Task in the Group");
        }
      }
      state.taskCreates.push(asked);
      const root = addTaskMessage(group, asked.text);
      const task: TaskView = {
        task: nextTaskId(),
        group: group.id,
        root_message: root.id,
        thread: root.id,
        owner: account.id,
        assignee: asked.assignee ?? null,
        tags: [...asked.tags],
        needs: [...asked.needs],
        state: asked.needs.every((need) =>
          state.tasks.some((known) => known.task === need && known.state === "completed"),
        )
          ? "ready"
          : "waiting",
        active_run: null,
        claimed_by: null,
        created: root.at,
        changed_seq: root.seq,
      };
      state.tasks = [...state.tasks, task];
      emit("neha.task.created", {
        task: task.task,
        group: task.group,
        root_message: task.root_message,
        owner: task.owner,
        ...(task.assignee ? { assignee: task.assignee } : {}),
        tags: task.tags,
        needs: task.needs,
        state: task.state,
      });
      if (task.assignee) {
        addTaskMessage(group, "Assigned to the Bot.", root.id);
      }
      return {
        task: task.task,
        message: root.id,
        state: task.state,
      } satisfies CommandResultMap["task_create"];
    }
    case "task_promote": {
      const asked = args as {
        message: string;
        assignee?: string | null;
        tags: string[];
        needs: string[];
      };
      const root = state.groupMessages.find((message) => message.id === asked.message);
      if (!root) throw refuse("not_found", "no such Message");
      if (root.reply_to) throw refuse("invalid_argument", "only a root Message becomes a Task");
      const group = state.groups.find((known) => known.id === root.chat);
      if (!group) throw refuse("invalid_argument", "a Task belongs to a Group");
      requireGroupPost(group);
      if (asked.assignee) {
        const member = group.members.find(
          (known) => known.member.kind === "bot" && known.member.id === asked.assignee,
        );
        if (member?.role !== "post") {
          throw refuse("invalid_argument", "the assignee cannot post in the Group");
        }
        if (!canUseBot(botFor(asked.assignee))) {
          throw refuse("invalid_argument", "the User cannot use the assignee");
        }
      }
      for (const need of asked.needs) {
        const known = state.tasks.find((task) => task.task === need);
        if (!known || known.group !== group.id || known.state === "canceled") {
          throw refuse("invalid_argument", "a need is a Task in the Group");
        }
      }
      state.taskPromotes.push(asked);
      const existing = state.tasks.find((task) => task.root_message === root.id);
      if (existing)
        return JSON.parse(
          JSON.stringify(requireTask(existing)),
        ) satisfies CommandResultMap["task_promote"];
      const task: TaskView = {
        task: nextTaskId(),
        group: group.id,
        root_message: root.id,
        thread: root.thread_id ?? root.id,
        owner: account.id,
        assignee: asked.assignee ?? null,
        tags: [...asked.tags],
        needs: [...asked.needs],
        state: asked.needs.every((need) =>
          state.tasks.some((known) => known.task === need && known.state === "completed"),
        )
          ? "ready"
          : "waiting",
        active_run: null,
        claimed_by: null,
        created: root.at,
        changed_seq: root.seq,
      };
      state.tasks = [...state.tasks, task];
      emit("neha.task.created", {
        task: task.task,
        group: task.group,
        root_message: task.root_message,
        owner: task.owner,
        ...(task.assignee ? { assignee: task.assignee } : {}),
        tags: task.tags,
        needs: task.needs,
        state: task.state,
      });
      if (task.assignee) {
        addTaskMessage(group, "Assigned to the Bot.", root.id);
      }
      return {
        task: task.task,
        message: root.id,
        state: task.state,
      } satisfies CommandResultMap["task_promote"];
    }
    case "task_update": {
      const asked = args as {
        task: string;
        clear_assignee?: boolean;
        assignee?: string | null;
        tags?: string[] | null;
        needs?: string[] | null;
      };
      const known = state.tasks.find((task) => task.task === asked.task);
      if (!known) throw refuse("not_found", "no such Task");
      requireTaskManager(known);
      const group = state.groups.find((candidate) => candidate.id === known.group);
      if (!group) throw refuse("not_found", "no such Group");
      if (asked.clear_assignee && asked.assignee) {
        throw refuse("invalid_argument", "a Task can name or clear its assignee, not both");
      }
      if (asked.assignee) {
        const member = group.members.find(
          (known) => known.member.kind === "bot" && known.member.id === asked.assignee,
        );
        if (member?.role !== "post") {
          throw refuse("invalid_argument", "the assignee cannot post in the Group");
        }
        if (!canUseBot(botFor(asked.assignee))) {
          throw refuse("invalid_argument", "the User cannot use the assignee");
        }
      }
      if (asked.needs?.includes(asked.task)) {
        throw refuse("invalid_argument", "a Task cannot need itself");
      }
      for (const need of asked.needs ?? []) {
        if (!state.tasks.some((task) => task.task === need && task.group === group.id)) {
          throw refuse("invalid_argument", "a need is a Task in the Group");
        }
      }
      state.taskUpdates.push(asked);
      const next: TaskView = {
        ...known,
        ...(asked.clear_assignee ? { assignee: null } : {}),
        ...(asked.assignee ? { assignee: asked.assignee } : {}),
        ...(asked.tags !== undefined && asked.tags !== null ? { tags: [...asked.tags] } : {}),
        ...(asked.needs !== undefined && asked.needs !== null ? { needs: [...asked.needs] } : {}),
        changed_seq: String(state.seq + 1),
      };
      next.state = taskState(next);
      state.tasks = state.tasks.map((task) => (task.task === next.task ? next : task));
      emit("neha.task.updated", {
        task: next.task,
        ...(asked.clear_assignee ? { clear_assignee: true } : {}),
        ...(asked.assignee ? { assignee: asked.assignee } : {}),
        ...(asked.tags !== undefined && asked.tags !== null ? { tags: next.tags } : {}),
        ...(asked.needs !== undefined && asked.needs !== null ? { needs: next.needs } : {}),
      });
      if (next.state !== known.state) {
        emit("neha.task.state_changed", {
          task: next.task,
          state: next.state,
          by: next.owner,
        });
      }
      if (asked.assignee) addTaskMessage(group, "Assigned to the Bot.", next.root_message);
      return { task: next.task } satisfies CommandResultMap["task_update"];
    }
    case "task_list": {
      const asked = (args ?? {}) as { group?: string | null; board?: string | null };
      if (asked.group) {
        const group = state.groups.find((known) => known.id === asked.group);
        if (!group || !readsGroup(group)) throw refuse("not_found", "no such Group");
      }
      let tasks = state.tasks.filter((task) => {
        const group = state.groups.find((known) => known.id === task.group);
        return group !== undefined && readsGroup(group);
      });
      if (asked.group) tasks = tasks.filter((task) => task.group === asked.group);
      else if (asked.board) {
        const board = state.boards.find((known) => known.board === asked.board);
        if (!board || !readableBoard(board)) throw refuse("not_found", "no such Board");
        tasks = tasks.filter((task) => task.group === board.board);
      }
      tasks = [...tasks].sort((left, right) =>
        `${left.created}:${left.task}`.localeCompare(`${right.created}:${right.task}`),
      );
      return JSON.parse(JSON.stringify(tasks)) satisfies CommandResultMap["task_list"];
    }
    case "task_show": {
      const asked = args as { task: string };
      const known = state.tasks.find((task) => task.task === asked.task);
      if (!known) throw refuse("not_found", "no such Task");
      return JSON.parse(JSON.stringify(requireTask(known))) satisfies CommandResultMap["task_show"];
    }
    case "task_cancel": {
      const asked = args as { task: string };
      const known = state.tasks.find((task) => task.task === asked.task);
      if (!known) throw refuse("not_found", "no such Task");
      requireTaskManager(known);
      if (["completed", "failed", "canceled"].includes(known.state)) {
        throw refuse("invalid_argument", "a finished or canceled Task cannot be canceled again");
      }
      state.taskCancels.push(asked.task);
      const next: TaskView = {
        ...known,
        state: "canceled",
        active_run: null,
        claimed_by: null,
        changed_seq: String(state.seq + 1),
      };
      state.tasks = state.tasks.map((task) => (task.task === next.task ? next : task));
      emit("neha.task.state_changed", {
        task: next.task,
        state: next.state,
        by: account.id,
      });
      return { task: next.task, state: next.state } satisfies CommandResultMap["task_cancel"];
    }
    case "task_reopen": {
      const asked = args as { task: string };
      const known = state.tasks.find((task) => task.task === asked.task);
      if (!known) throw refuse("not_found", "no such Task");
      requireTask(known);
      if (known.owner !== account.id) {
        throw refuse("forbidden", "only the Task owner reopens it");
      }
      if (known.state !== "completed" && known.state !== "failed") {
        throw refuse("invalid_argument", "only a completed or failed Task can be reopened");
      }
      state.taskReopens.push(asked.task);
      const next: TaskView = {
        ...known,
        state: "ready",
        active_run: null,
        claimed_by: null,
        changed_seq: String(state.seq + 1),
      };
      state.tasks = state.tasks.map((task) => (task.task === next.task ? next : task));
      emit("neha.task.state_changed", {
        task: next.task,
        state: next.state,
        by: account.id,
      });
      return { task: next.task, state: next.state } satisfies CommandResultMap["task_reopen"];
    }
  }
}
