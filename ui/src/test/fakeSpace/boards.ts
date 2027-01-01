//! Boards, Tasks and their command surface in the fake Space.

import type {
  BoardLibraryResult,
  BoardView,
  Bot,
  CanvasView,
  CommandResultMap,
  EventKind,
  Group,
  GroupPrincipal,
  GroupRole,
  LibraryPinKey,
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
    description?: string;
    users: string[];
    bots: string[];
    claimants: string[];
    tags: string[];
    public: boolean;
  }[];
  boardUpdates: {
    board: string;
    name?: string | null;
    description?: string | null;
    clear_description?: boolean;
    claimants?: string[] | null;
    tags?: string[] | null;
  }[];
  boardDeletes: string[];
  boardGrants: {
    board: string;
    principal: { kind: string; id?: string };
    role: string;
  }[];
  boardGrantRevokes: { board: string; principal: { kind: string; id?: string } }[];
  boardArchives: { board: string; archived: boolean }[];
  boardCanvases: Record<string, CanvasView>;
  boardLibraries: Record<string, BoardLibraryResult>;
  // The reader's Library pins by `account:scope`, as the fake Space keeps them.
  libraryPins: Record<string, LibraryPinKey[]>;
  boardFileDeletes: { board: string; file: string }[];
  taskCreates: {
    group: string;
    title?: string | null;
    text: string;
    state?: "draft" | "ready" | null;
    start_run?: boolean | null;
    assignee?: string | null;
    tags: string[];
    needs: string[];
    file_ids?: string[] | null;
    source_chat?: string | null;
  }[];
  taskPromotes: {
    message: string;
    board?: string | null;
    title?: string | null;
    state?: "in_progress" | "draft" | "ready" | null;
    assignee?: string | null;
    tags: string[];
    needs: string[];
    file_ids?: string[] | null;
    source_chat?: string | null;
  }[];
  taskUpdates: {
    task: string;
    title?: string | null;
    clear_title?: boolean;
    clear_assignee?: boolean;
    assignee?: string | null;
    tags?: string[] | null;
    needs?: string[] | null;
  }[];
  taskSetStates: {
    task: string;
    state: "draft" | "ready" | "in_progress" | "blocked";
    title?: string | null;
    reason?: string;
  }[];
  taskCancels: string[];
  taskReopens: string[];
  taskCompletes: string[];
}

export function resetBoardTask(state: BoardTaskState): void {
  state.boards = [];
  state.tasks = [];
  state.boardCreates = [];
  state.boardUpdates = [];
  state.boardDeletes = [];
  state.boardGrants = [];
  state.boardGrantRevokes = [];
  state.boardArchives = [];
  state.boardCanvases = {};
  state.boardLibraries = {};
  state.boardFileDeletes = [];
  state.taskCreates = [];
  state.taskPromotes = [];
  state.taskUpdates = [];
  state.taskSetStates = [];
  state.taskCancels = [];
  state.taskReopens = [];
  state.taskCompletes = [];
}

export function boardState() {
  return {
    boards: [] as BoardView[],
    tasks: [] as TaskView[],
    boardCreates: [] as {
      name: string;
      users: string[];
      bots: string[];
      claimants: string[];
      tags: string[];
      public: boolean;
    }[],
    boardUpdates: [] as {
      board: string;
      name?: string | null;
      claimants?: string[] | null;
      tags?: string[] | null;
    }[],
    boardDeletes: [] as string[],
    boardGrants: [] as {
      board: string;
      principal: GroupPrincipal;
      role: GroupRole;
    }[],
    boardGrantRevokes: [] as { board: string; principal: GroupPrincipal }[],
    boardArchives: [] as { board: string; archived: boolean }[],
    boardCanvases: {} as Record<string, CanvasView>,
    boardLibraries: {} as Record<string, BoardLibraryResult>,
    boardFileDeletes: [] as { board: string; file: string }[],
    taskCreates: [] as {
      group: string;
      text: string;
      assignee?: string | null;
      tags: string[];
      needs: string[];
    }[],
    taskPromotes: [] as {
      message: string;
      assignee?: string | null;
      tags: string[];
      needs: string[];
    }[],
    taskUpdates: [] as {
      task: string;
      title?: string | null;
      clear_title?: boolean;
      clear_assignee?: boolean;
      assignee?: string | null;
      tags?: string[] | null;
      needs?: string[] | null;
    }[],
    taskSetStates: [] as {
      task: string;
      state: "draft" | "ready" | "in_progress" | "blocked";
      title?: string | null;
      reason?: string;
    }[],
    taskCancels: [] as string[],
    taskReopens: [] as string[],
    taskCompletes: [] as string[],
  };
}

interface Helpers {
  readsGroup: (group: Group) => boolean;
  requireGroupPost: (group: Group) => void;
  requireTask: (task: TaskView) => TaskView;
  requireTaskManager: (task: TaskView) => void;
  boardFor: (board: string) => BoardView | undefined;
  boardRole: (board: BoardView) => GroupRole | null;
  nextTaskId: () => string;
  nextBoardId: () => string;
  addTaskMessage: (container: { id: string }, text: string, replyTo?: string) => Message;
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
  | "board_grant_set"
  | "board_grant_revoke"
  | "board_archive"
  | "board_canvas_save"
  | "board_library"
  | "board_file_delete"
  | "task_create"
  | "task_promote"
  | "task_update"
  | "task_set_state"
  | "task_list"
  | "task_show"
  | "task_cancel"
  | "task_reopen"
  | "task_complete"
  | "task_archive"
  | "task_archive_completed";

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
    boardRole,
  } = helpers;
  // A standalone Board is readable through its own Grants; the fake lists no
  // legacy attached Board, which the client no longer asks for.
  const readableBoard = (board: BoardView): boolean =>
    board.owner === account.id || account.is_admin || boardRole(board) !== null;
  const requireBoard = (id: string): BoardView => {
    const board = helpers.boardFor(id);
    if (!board || !readableBoard(board)) throw refuse("not_found", "no such Board");
    return board;
  };
  const requireBoardManager = (board: BoardView): void => {
    if (boardRole(board) !== "manage") {
      throw refuse("forbidden", "only a Board manager may change the Board");
    }
  };
  const requireBoardPost = (board: BoardView): void => {
    if (board.archived) throw refuse("conflict", "the Board is archived");
    const role = boardRole(board);
    if (role !== "post" && role !== "manage") {
      throw refuse("forbidden", "the User cannot post in the Group");
    }
  };
  const requireWritable = (board: BoardView): void => {
    if (board.archived) throw refuse("conflict", "the Board is archived");
  };
  // Grant, name, and claimant writes stay open on an archived Board; only a
  // Task's own writes follow the read-only rule.
  const requireTaskWritable = (task: TaskView): void => {
    const group = state.groups.find((known) => known.id === task.group);
    if (group?.archived === true) throw refuse("conflict", "the Group is archived");
    const board = helpers.boardFor(task.group);
    if (board?.archived === true) throw refuse("conflict", "the Board is archived");
  };
  switch (name) {
    case "board_create": {
      const asked = args as {
        name: string;
        description?: string;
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
        description: asked.description ?? null,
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
        ...(asked.description === undefined ? {} : { description: asked.description }),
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
        description?: string | null;
        clear_description?: boolean;
        claimants?: string[] | null;
        tags?: string[] | null;
      };
      const known = state.boards.find((board) => board.board === asked.board);
      if (!known) throw refuse("not_found", "no such Board");
      if (boardRole(known) !== "manage") {
        throw refuse("forbidden", "only a Board manager changes it");
      }
      state.boardUpdates.push(asked);
      const next: BoardView = {
        ...known,
        ...(asked.name !== undefined && asked.name !== null ? { name: asked.name } : {}),
        ...(asked.clear_description === true
          ? { description: null }
          : asked.description !== undefined && asked.description !== null
            ? { description: asked.description }
            : {}),
        ...(asked.claimants !== undefined && asked.claimants !== null
          ? { claimants: [...asked.claimants] }
          : {}),
        ...(asked.tags !== undefined && asked.tags !== null ? { tags: [...asked.tags] } : {}),
      };
      state.boards = state.boards.map((board) => (board.board === next.board ? next : board));
      emit("neha.board.updated", {
        board: next.board,
        ...(asked.name !== undefined && asked.name !== null ? { name: next.name } : {}),
        ...(asked.clear_description === true
          ? { clear_description: true }
          : asked.description !== undefined && asked.description !== null
            ? { description: next.description }
            : {}),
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
          state.boards
            .filter((board) => board.archived === (asked.archived ?? false) && readableBoard(board))
            .map((board) => {
              const canvas = state.boardCanvases[board.board] ?? board.canvas;
              const { canvas: _omitted, ...listed } = board;
              return {
                ...listed,
                ...(canvas && canvas.content.trim() !== "" ? { canvas_present: true } : {}),
              };
            }),
        ),
      ) satisfies CommandResultMap["board_list"];
    }
    case "board_show": {
      const asked = args as { board: string };
      const known = state.boards.find((board) => board.board === asked.board);
      if (!known || !readableBoard(known)) throw refuse("not_found", "no such Board");
      const canvas = state.boardCanvases[known.board] ?? known.canvas;
      return JSON.parse(
        JSON.stringify({
          ...known,
          ...(canvas ? { canvas, canvas_present: canvas.content.trim() !== "" } : {}),
        }),
      ) satisfies CommandResultMap["board_show"];
    }
    case "board_grant_set": {
      const asked = args as { board: string; principal: GroupPrincipal; role: GroupRole };
      const known = requireBoard(asked.board);
      requireBoardManager(known);
      if (asked.principal.kind === "user" && asked.principal.id === known.owner) {
        throw refuse("invalid_argument", "the Board Owner's role is implicit");
      }
      if (asked.principal.kind === "bot" && asked.role !== "post") {
        throw refuse("invalid_argument", "a Bot holds Post");
      }
      if (asked.principal.kind === "everyone" && asked.role === "manage") {
        throw refuse("invalid_argument", "everyone holds Read or Post");
      }
      state.boardGrants.push(asked);
      if (asked.principal.kind === "everyone") {
        known.everyone = asked.role;
      } else {
        const member = known.members.find(
          (known) =>
            known.member.kind === asked.principal.kind && known.member.id === asked.principal.id,
        );
        if (member) member.role = asked.role;
        else {
          known.members.push({
            member: asked.principal,
            role: asked.role,
            ...(asked.principal.kind === "bot" ? { subscription: "mentions" as const } : {}),
          });
        }
      }
      emit("neha.board.grant_set", { ...asked });
      return { board: known.board } satisfies CommandResultMap["board_grant_set"];
    }
    case "board_grant_revoke": {
      const asked = args as { board: string; principal: GroupPrincipal };
      const known = requireBoard(asked.board);
      requireBoardManager(known);
      state.boardGrantRevokes.push(asked);
      if (asked.principal.kind === "everyone") delete known.everyone;
      else {
        known.members = known.members.filter(
          (member) =>
            member.member.kind !== asked.principal.kind || member.member.id !== asked.principal.id,
        );
        if (asked.principal.kind === "bot") {
          const revokedBot = asked.principal.id;
          known.claimants = known.claimants.filter((id) => id !== revokedBot);
        }
      }
      emit("neha.board.grant_revoked", { ...asked });
      return { board: known.board } satisfies CommandResultMap["board_grant_revoke"];
    }
    case "board_archive": {
      const asked = args as { board: string; archived: boolean };
      const known = requireBoard(asked.board);
      requireBoardManager(known);
      state.boardArchives.push(asked);
      known.archived = asked.archived;
      if (asked.archived) {
        // Archiving stops active and blocked Task Runs and returns them ready.
        state.tasks = state.tasks.map((task) =>
          task.group === known.board && (task.state === "claimed" || task.state === "blocked")
            ? {
                ...task,
                state: "ready" as const,
                active_run: null,
                claimed_by: null,
                changed_seq: String(state.seq + 1),
              }
            : task,
        );
      }
      emit("neha.board.archived", { ...asked });
      return { board: known.board } satisfies CommandResultMap["board_archive"];
    }
    case "board_canvas_save": {
      const asked = args as {
        board: string;
        expected_revision: number;
        content: string;
      };
      const known = requireBoard(asked.board);
      requireBoardPost(known);
      const current = state.boardCanvases[known.board] ?? known.canvas ?? null;
      const revision = current?.revision ?? 0;
      if (revision !== asked.expected_revision) {
        throw refuse(
          "conflict",
          `the Canvas is at revision ${revision}, expected ${asked.expected_revision}`,
        );
      }
      const saved: CanvasView = {
        revision: revision + 1,
        content: asked.content,
        updated_at: "2026-01-01T00:00:00.000Z",
        updated_by: { kind: "user", id: account.id },
      };
      state.boardCanvases[known.board] = saved;
      emit("neha.board.canvas_saved", {
        board: known.board,
        revision: saved.revision,
        content: saved.content,
      });
      return JSON.parse(
        JSON.stringify({ user: account.id, ...saved }),
      ) satisfies CommandResultMap["board_canvas_save"];
    }
    case "board_library": {
      const asked = args as { board: string };
      const known = requireBoard(asked.board);
      const library = state.boardLibraries[known.board] ?? { pages: [], files: [] };
      // The Space names only the pins whose item the caller may still read.
      const pins = (state.libraryPins[`${account.id}:${known.board}`] ?? []).filter((pin) =>
        pin.item_kind === "page"
          ? library.pages.some((page) => page.id === pin.item_id)
          : library.files.some((file) => file.id === pin.item_id),
      );
      return JSON.parse(
        JSON.stringify({ ...library, pins }),
      ) satisfies CommandResultMap["board_library"];
    }
    case "board_file_delete": {
      const asked = args as { board: string; file: string };
      const known = requireBoard(asked.board);
      if (known.archived) throw refuse("conflict", "the Board is archived");
      const library = state.boardLibraries[known.board] ?? { pages: [], files: [], pins: [] };
      const file = library.files.find((candidate) => candidate.id === asked.file);
      if (!file) throw refuse("not_found", "no such File");
      const role = boardRole(known);
      const allowed =
        role === "manage" ||
        (role === "post" && file.author.kind === "user" && file.author.id === account.id);
      if (!allowed) {
        throw refuse("forbidden", "only the File uploader or a Board manager may delete it");
      }
      state.boardFileDeletes.push(asked);
      state.boardLibraries[known.board] = {
        ...library,
        files: library.files.filter((candidate) => candidate.id !== asked.file),
      };
      emit("neha.file.deleted", { file: asked.file, chat: known.board });
      return {
        board: known.board,
        file: asked.file,
      } satisfies CommandResultMap["board_file_delete"];
    }
    case "task_create": {
      const asked = args as {
        group: string;
        title?: string | null;
        text: string;
        state?: "draft" | "ready" | null;
        start_run?: boolean | null;
        assignee?: string | null;
        tags: string[];
        needs: string[];
        file_ids?: string[] | null;
        source_chat?: string | null;
      };
      const group = state.groups.find((known) => known.id === asked.group);
      const board = group ? undefined : helpers.boardFor(asked.group);
      if (!group && !board) throw refuse("not_found", "no such Group or Board");
      if (group) requireGroupPost(group);
      else requireBoardPost(board!);
      const initialState =
        asked.state === "draft"
          ? "draft"
          : asked.needs.every((need) =>
                state.tasks.some((known) => known.task === need && known.state === "completed"),
              )
            ? "ready"
            : "waiting";
      const members = group ? group.members : board!.members;
      if (asked.assignee) {
        const member = members.find(
          (known) => known.member.kind === "bot" && known.member.id === asked.assignee,
        );
        if (member?.role !== "post") {
          throw refuse("invalid_argument", "the assignee cannot post in the Group");
        }
        if (!canUseBot(botFor(asked.assignee))) {
          throw refuse("invalid_argument", "the User cannot use the assignee");
        }
      } else if (group && !group.board_id && initialState !== "draft") {
        throw refuse("invalid_argument", "a Task in a Group requires an assignee");
      }
      for (const need of asked.needs) {
        const known = state.tasks.find((task) => task.task === need);
        if (!known || known.group !== asked.group || known.state === "canceled") {
          throw refuse("invalid_argument", "a need is a Task in the Group");
        }
      }
      state.taskCreates.push(asked);
      const root = addTaskMessage({ id: asked.group }, asked.text);
      const cleanTitle = asked.title?.trim() || undefined;
      const task: TaskView = {
        task: nextTaskId(),
        group: asked.group,
        root_message: root.id,
        thread: root.id,
        ...(cleanTitle ? { title: cleanTitle } : {}),
        owner: account.id,
        assignee: asked.assignee ?? null,
        tags: [...asked.tags],
        needs: [...asked.needs],
        state: initialState,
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
        ...(cleanTitle ? { title: cleanTitle } : {}),
        owner: task.owner,
        ...(task.assignee ? { assignee: task.assignee } : {}),
        tags: task.tags,
        needs: task.needs,
        state: task.state,
      });
      if (task.assignee && task.state !== "draft") {
        addTaskMessage({ id: asked.group }, "Assigned to the Bot.", root.id);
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
        board?: string | null;
        title?: string | null;
        state?: "in_progress" | "draft" | "ready" | null;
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
      const targetBoard = asked.board ? requireBoard(asked.board) : null;
      if (targetBoard) requireBoardPost(targetBoard);
      const targetId = targetBoard ? targetBoard.board : group.id;
      const targetMembers = targetBoard ? targetBoard.members : group.members;
      if (asked.assignee) {
        const member = targetMembers.find(
          (known) => known.member.kind === "bot" && known.member.id === asked.assignee,
        );
        if (member?.role !== "post") {
          throw refuse("invalid_argument", "the assignee cannot post in the Board");
        }
        if (!canUseBot(botFor(asked.assignee))) {
          throw refuse("invalid_argument", "the User cannot use the assignee");
        }
      } else if (
        !targetBoard &&
        !group.board_id &&
        asked.state !== "draft" &&
        asked.state !== "in_progress"
      ) {
        throw refuse("invalid_argument", "a Task in a Group requires an assignee");
      }
      for (const need of asked.needs) {
        const known = state.tasks.find((task) => task.task === need);
        if (!known || known.group !== targetId || known.state === "canceled") {
          throw refuse("invalid_argument", "a need is a Task in the Group");
        }
      }
      state.taskPromotes.push(asked);
      const needsComplete = asked.needs.every((need) =>
        state.tasks.some((known) => known.task === need && known.state === "completed"),
      );
      const initialState =
        asked.state === "draft"
          ? "draft"
          : asked.state === "in_progress"
            ? needsComplete
              ? "in_progress"
              : "waiting"
            : needsComplete
              ? "ready"
              : "waiting";
      const cleanTitle = asked.title?.trim() || undefined;
      if (targetBoard) {
        const boardRoot = addTaskMessage({ id: targetBoard.board }, root.text);
        const task: TaskView = {
          task: nextTaskId(),
          group: targetBoard.board,
          root_message: boardRoot.id,
          thread: boardRoot.id,
          ...(cleanTitle ? { title: cleanTitle } : {}),
          owner: account.id,
          assignee: asked.assignee ?? null,
          tags: [...asked.tags],
          needs: [...asked.needs],
          state: initialState,
          active_run: null,
          claimed_by: null,
          created: boardRoot.at,
          changed_seq: boardRoot.seq,
        };
        state.tasks = [...state.tasks, task];
        emit("neha.task.created", {
          task: task.task,
          group: task.group,
          root_message: task.root_message,
          ...(cleanTitle ? { title: cleanTitle } : {}),
          owner: task.owner,
          ...(task.assignee ? { assignee: task.assignee } : {}),
          tags: task.tags,
          needs: task.needs,
          state: task.state,
        });
        if (task.assignee && task.state !== "draft") {
          addTaskMessage({ id: targetBoard.board }, "Assigned to the Bot.", boardRoot.id);
        }
        return {
          task: task.task,
          message: boardRoot.id,
          state: task.state,
        } satisfies CommandResultMap["task_promote"];
      }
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
        ...(cleanTitle ? { title: cleanTitle } : {}),
        owner: account.id,
        assignee: asked.assignee ?? null,
        tags: [...asked.tags],
        needs: [...asked.needs],
        state: initialState,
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
        ...(cleanTitle ? { title: cleanTitle } : {}),
        owner: task.owner,
        ...(task.assignee ? { assignee: task.assignee } : {}),
        tags: task.tags,
        needs: task.needs,
        state: task.state,
      });
      if (task.assignee && task.state !== "draft" && task.state !== "in_progress") {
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
        title?: string | null;
        clear_title?: boolean;
        clear_assignee?: boolean;
        assignee?: string | null;
        tags?: string[] | null;
        needs?: string[] | null;
      };
      const known = state.tasks.find((task) => task.task === asked.task);
      if (!known) throw refuse("not_found", "no such Task");
      requireTaskManager(known);
      requireTaskWritable(known);
      const group = state.groups.find((candidate) => candidate.id === known.group);
      const board = group ? undefined : helpers.boardFor(known.group);
      if (!group && !board) throw refuse("not_found", "no such Group or Board");
      const members = group ? group.members : board!.members;
      if (asked.clear_assignee && asked.assignee) {
        throw refuse("invalid_argument", "a Task can name or clear its assignee, not both");
      }
      if (asked.clear_assignee && group && !group.board_id && known.state !== "draft") {
        throw refuse("invalid_argument", "a Task in a Group requires an assignee");
      }
      if (asked.assignee) {
        const member = members.find(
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
        if (!state.tasks.some((task) => task.task === need && task.group === known.group)) {
          throw refuse("invalid_argument", "a need is a Task in the Group");
        }
      }
      state.taskUpdates.push(asked);
      const next: TaskView = {
        ...known,
        ...(asked.clear_title ? { title: undefined } : {}),
        ...(asked.title !== undefined && asked.title !== null ? { title: asked.title.trim() } : {}),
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
        ...(asked.clear_title ? { clear_title: true } : {}),
        ...(asked.title !== undefined && asked.title !== null ? { title: next.title } : {}),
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
      if (asked.assignee)
        addTaskMessage({ id: known.group }, "Assigned to the Bot.", next.root_message);
      return { task: next.task } satisfies CommandResultMap["task_update"];
    }
    case "task_set_state": {
      const asked = args as {
        task: string;
        state: "draft" | "ready" | "in_progress" | "blocked";
        title?: string | null;
        reason?: string;
      };
      const known = state.tasks.find((task) => task.task === asked.task);
      if (!known) throw refuse("not_found", "no such Task");
      requireTaskManager(known);
      requireTaskWritable(known);
      if (known.state === "canceled") {
        throw refuse("invalid_argument", "a canceled Task cannot change state");
      }
      if (asked.state === "ready") {
        const group = state.groups.find((candidate) => candidate.id === known.group);
        const board = group ? undefined : helpers.boardFor(known.group);
        if (group && !group.board_id && !known.assignee) {
          throw refuse(
            "invalid_argument",
            "a Task in a Group requires an assignee before moving to ready",
          );
        }
        if (board && !known.assignee && board.claimants.length === 0) {
          throw refuse(
            "invalid_argument",
            "a Board without claimants requires an assignee before moving to ready",
          );
        }
      }
      const nextState: TaskView["state"] =
        asked.state === "draft" || asked.state === "in_progress" || asked.state === "blocked"
          ? asked.state
          : known.needs.every((need) =>
                state.tasks.some((item) => item.task === need && item.state === "completed"),
              )
            ? "ready"
            : "waiting";
      const stateReason = nextState === "blocked" ? asked.reason?.trim() || undefined : undefined;
      state.taskSetStates.push(asked);
      const nextTitle = asked.title?.trim() || undefined;
      const next: TaskView = {
        ...known,
        ...(nextTitle ? { title: nextTitle } : {}),
        state: nextState,
        state_reason: stateReason,
        active_run: null,
        claimed_by: null,
        changed_seq: String(state.seq + 1),
      };
      state.tasks = state.tasks.map((task) => (task.task === next.task ? next : task));
      if (nextTitle) {
        emit("neha.task.updated", { task: next.task, title: nextTitle });
      }
      emit("neha.task.state_changed", {
        task: next.task,
        state: next.state,
        by: account.id,
      });
      return { task: next.task, state: next.state } satisfies CommandResultMap["task_set_state"];
    }
    case "task_list": {
      const asked = (args ?? {}) as {
        group?: string | null;
        board?: string | null;
        archived?: "exclude" | "only" | "include";
      };
      const archiveFilter = asked.archived ?? "exclude";
      if (asked.group) {
        const group = state.groups.find((known) => known.id === asked.group);
        if (!group || !readsGroup(group)) throw refuse("not_found", "no such Group");
      }
      let tasks = state.tasks.filter((task) => {
        const group = state.groups.find((known) => known.id === task.group);
        if (group !== undefined) return readsGroup(group);
        const board = helpers.boardFor(task.group);
        return board !== undefined && boardRole(board) !== null;
      });
      if (asked.group) tasks = tasks.filter((task) => task.group === asked.group);
      else if (asked.board) {
        const board = state.boards.find((known) => known.board === asked.board);
        if (!board || !readableBoard(board)) throw refuse("not_found", "no such Board");
        tasks = tasks.filter((task) => task.group === board.board);
      }
      if (archiveFilter === "exclude") {
        tasks = tasks.filter((task) => task.archived_at == null);
        if (!asked.group && !asked.board) {
          tasks = tasks.filter((task) => {
            const group = state.groups.find((known) => known.id === task.group);
            if (group) return !group.archived;
            const board = helpers.boardFor(task.group);
            return board?.archived !== true;
          });
        }
      } else if (archiveFilter === "only") {
        tasks = tasks.filter((task) => task.archived_at != null);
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
      requireTaskWritable(known);
      if (["completed", "canceled"].includes(known.state)) {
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
    case "task_complete": {
      const asked = args as { task: string };
      const known = state.tasks.find((task) => task.task === asked.task);
      if (!known) throw refuse("not_found", "no such Task");
      requireTask(known);
      if (known.state === "completed" || known.state === "canceled") {
        throw refuse("invalid_argument", "a finished or canceled Task cannot be completed again");
      }
      state.taskCompletes.push(asked.task);
      const next: TaskView = {
        ...known,
        state: "completed",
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
      return { task: next.task, state: next.state } satisfies CommandResultMap["task_complete"];
    }
    case "task_reopen": {
      const asked = args as { task: string };
      const known = state.tasks.find((task) => task.task === asked.task);
      if (!known) throw refuse("not_found", "no such Task");
      requireTask(known);
      requireTaskWritable(known);
      if (known.owner !== account.id) {
        throw refuse("forbidden", "only the Task owner reopens it");
      }
      const board = helpers.boardFor(known.group);
      const role = board ? boardRole(board) : null;
      if (board && role !== "post" && role !== "manage") {
        throw refuse("forbidden", "the User cannot post in the Board");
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
    case "task_archive": {
      const asked = args as { task: string; archived: boolean };
      const known = state.tasks.find((task) => task.task === asked.task);
      if (!known) throw refuse("not_found", "no such Task");
      requireTaskManager(known);
      requireTaskWritable(known);
      if (asked.archived && !["completed", "canceled"].includes(known.state)) {
        throw refuse("conflict", "only a completed or canceled Task can be archived");
      }
      const archivedAt = asked.archived ? "2026-01-02T00:00:00.000Z" : undefined;
      state.tasks = state.tasks.map((task) =>
        task.task === known.task ? { ...task, archived_at: archivedAt } : task,
      );
      emit("neha.thread.archived", {
        chat: known.group,
        thread: known.thread,
        archived: asked.archived,
        source: "manual",
      });
      return {
        task: known.task,
        archived: asked.archived,
      } satisfies CommandResultMap["task_archive"];
    }
    case "task_archive_completed": {
      const asked = args as { chat: string };
      const group = state.groups.find((known) => known.id === asked.chat);
      const board = group ? undefined : helpers.boardFor(asked.chat);
      if (!group && !board) throw refuse("not_found", "no such Group or Board");
      if (group?.archived === true || board?.archived === true) {
        throw refuse("conflict", "the container is archived");
      }
      const canManage = group
        ? group.owner === account.id ||
          account.is_admin ||
          group.members.some(
            (member) =>
              member.member.kind === "user" &&
              member.member.id === account.id &&
              member.role === "manage",
          )
        : board !== undefined && boardRole(board) === "manage";
      if (!canManage) throw refuse("forbidden", "only a manager archives completed Tasks");
      const archived: string[] = [];
      const archivedAt = "2026-01-02T00:00:00.000Z";
      state.tasks = state.tasks.map((task) => {
        if (task.group === asked.chat && task.state === "completed" && task.archived_at == null) {
          archived.push(task.task);
          emit("neha.thread.archived", {
            chat: task.group,
            thread: task.thread,
            archived: true,
            source: "manual",
          });
          return { ...task, archived_at: archivedAt };
        }
        return task;
      });
      return {
        chat: asked.chat,
        archived,
        skipped: [],
      } satisfies CommandResultMap["task_archive_completed"];
    }
  }
}
