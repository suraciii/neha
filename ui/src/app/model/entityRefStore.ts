// The one inline entity reference store: a zero-network L0 lookup over the
// live Chat and Boards stores, a short-lived L1 cache, and a 16ms L2 batching
// resolver over the Space's read-only `entity_resolve` command. The store
// implements the Markdown layer's `EntityRefResolver` port and never imports
// from shared UI; App injects the real navigation and avatar slot.
import type { JSX } from "@solidjs/web";
import { createSignal } from "solid-js";
import type { ChatState } from "@/pages/chat";
import type {
  BoardView,
  Bot,
  ContainerKind,
  EntityRefKind,
  EntityResolve,
  EntityResolveQuery,
  EntityResolveResult,
  FileSummary,
  Group,
  ResolvedEntity,
  TaskView,
} from "@/shared/api";
import type { EntityRefResolution, EntityRefResolver } from "@/shared/ui/Markdown";

const DEFAULT_TTL_MS = 60_000;
const DEFAULT_DEBOUNCE_MS = 16;
const MAX_RESOLVE_ITEMS = 64;

export type EntityRefChatState = Pick<
  ChatState,
  "bots" | "groups" | "chats" | "files" | "activeChat" | "activeGroup"
>;

export interface EntityRefBoards {
  active(): BoardView[];
  archived(): BoardView[];
  tasks(): TaskView[];
}

export interface EntityRefCommands {
  command(name: "entity_resolve", args: EntityResolve): Promise<EntityResolveResult>;
}

export interface EntityRefStoreDeps {
  commands: EntityRefCommands;
  chatState: () => EntityRefChatState;
  boards: EntityRefBoards;
  open: (entity: ResolvedEntity) => void;
  renderAvatar?: (entity: ResolvedEntity) => JSX.Element | null;
  now?: () => number;
  ttlMs?: number;
  debounceMs?: number;
}

export interface EntityRefStore extends EntityRefResolver {
  lookup(id: string, kind?: EntityRefKind): EntityRefResolution;
  open(entity: ResolvedEntity): void;
  renderAvatar?(entity: ResolvedEntity): JSX.Element | null;
  /** Drops the L1 cache, pending lookups, and in-flight answers. */
  invalidate(): void;
  /** Alias for `invalidate`. */
  invalidateAll(): void;
  /** Stops timers and ignores late answers, for tests and teardown. */
  dispose(): void;
}

interface CacheEntry {
  resolution: EntityRefResolution;
  expiresAt: number;
}

interface QueuedQuery {
  key: string;
  id: string;
  kind?: EntityRefKind;
}

function queryKey(id: string, kind?: EntityRefKind): string {
  return kind === undefined ? id : `${kind}:${id}`;
}

function entityKey(entity: ResolvedEntity): string {
  return `${entity.kind}:${entity.id}`;
}

export function createEntityRefStore(deps: EntityRefStoreDeps): EntityRefStore {
  const now = deps.now ?? Date.now;
  const ttlMs = deps.ttlMs ?? DEFAULT_TTL_MS;
  const debounceMs = deps.debounceMs ?? DEFAULT_DEBOUNCE_MS;
  // Reading this signal inside `lookup` lets every rendered reference rerun
  // when a batch answer, an error, or an invalidation lands.
  const [version, setVersion] = createSignal(0);

  let cache = new Map<string, CacheEntry>();
  let pending = new Map<string, QueuedQuery>();
  let inFlight = new Map<string, QueuedQuery>();
  let timer: ReturnType<typeof setTimeout> | undefined;
  let generation = 0;
  let disposed = false;

  function bumpVersion(): void {
    setVersion((value) => value + 1);
  }

  function writeCache(key: string, resolution: EntityRefResolution): void {
    cache.set(key, { resolution, expiresAt: now() + ttlMs });
  }

  function writeMissing(key: string): void {
    writeCache(key, { status: "missing" });
  }

  function readCache(key: string): EntityRefResolution | null {
    const entry = cache.get(key);
    if (entry === undefined) return null;
    if (now() >= entry.expiresAt) {
      cache.delete(key);
      return null;
    }
    return entry.resolution;
  }

  function findBoard(id: string): { board: BoardView; archived: boolean } | null {
    for (const board of deps.boards.active()) {
      if (board.board === id) return { board, archived: board.archived === true };
    }
    for (const board of deps.boards.archived()) {
      if (board.board === id) return { board, archived: true };
    }
    return null;
  }

  function containerKindFor(
    containerId: string,
    state: EntityRefChatState,
  ): ContainerKind | undefined {
    if (state.groups.some((group) => group.id === containerId)) return "group";
    if (state.activeGroup?.id === containerId) return "group";
    if (findBoard(containerId) !== null) return "board";
    if (state.chats.some((chat) => chat.id === containerId)) return "chat";
    if (state.activeChat?.id === containerId) return "chat";
    return undefined;
  }

  function botEntity(bot: Bot): ResolvedEntity {
    return {
      id: bot.id,
      kind: "bot",
      title: bot.name,
      ...(bot.picture ? { bot_picture: bot.picture } : {}),
      navigable: true,
    };
  }

  function groupEntity(group: Group): ResolvedEntity {
    return {
      id: group.id,
      kind: "group",
      title: group.name,
      ...(group.archived === true ? { archived: true } : {}),
      navigable: true,
    };
  }

  function boardEntity(board: BoardView, archived: boolean): ResolvedEntity {
    return {
      id: board.board,
      kind: "board",
      title: board.name,
      ...(archived ? { archived: true } : {}),
      navigable: true,
    };
  }

  function taskEntity(task: TaskView): ResolvedEntity {
    const board = findBoard(task.group) !== null;
    return {
      id: task.task,
      kind: "task",
      title: task.title ?? "",
      container_id: task.group,
      container_kind: board ? "board" : "group",
      thread_id: task.thread,
      navigable: true,
    };
  }

  function fileEntity(file: FileSummary, state: EntityRefChatState): ResolvedEntity {
    const containerKind = containerKindFor(file.chat, state);
    return {
      id: file.id,
      kind: "file",
      title: file.name,
      container_id: file.chat,
      ...(containerKind === undefined ? {} : { container_kind: containerKind }),
      media_type: file.media_type,
      navigable: true,
    };
  }

  // L0: hot stores answer in the same turn with no command and no cache write.
  function l0Lookup(id: string, kind?: EntityRefKind): ResolvedEntity | null {
    const state = deps.chatState();
    if (kind === undefined || kind === "group") {
      const group = state.groups.find((candidate) => candidate.id === id);
      if (group !== undefined) return groupEntity(group);
    }
    if (kind === undefined || kind === "board") {
      const found = findBoard(id);
      if (found !== null) return boardEntity(found.board, found.archived);
    }
    if (kind === undefined || kind === "bot") {
      const bot = state.bots.find((candidate) => candidate.id === id);
      if (bot !== undefined) return botEntity(bot);
    }
    if (kind === undefined || kind === "task") {
      const task = deps.boards.tasks().find((candidate) => candidate.task === id);
      if (task !== undefined) return taskEntity(task);
    }
    if (kind === undefined || kind === "file") {
      const file = state.files[id];
      if (file !== undefined) return fileEntity(file, state);
    }
    return null;
  }

  function scheduleFlush(): void {
    if (timer !== undefined) return;
    timer = setTimeout(
      () => {
        timer = undefined;
        flush();
      },
      Math.max(0, debounceMs),
    );
  }

  function toQueryItem(query: QueuedQuery): EntityResolveQuery {
    return { id: query.id, ...(query.kind === undefined ? {} : { kind: query.kind }) };
  }

  function applyResult(chunk: QueuedQuery[], result: EntityResolveResult): void {
    const resolved = Array.isArray(result?.resolved) ? result.resolved : [];
    const byKey = new Map<string, ResolvedEntity>();
    const byId = new Map<string, ResolvedEntity>();
    for (const entity of resolved) {
      byKey.set(entityKey(entity), entity);
      if (!byId.has(entity.id)) byId.set(entity.id, entity);
    }
    for (const query of chunk) {
      inFlight.delete(query.key);
      const entity =
        query.kind === undefined ? byId.get(query.id) : byKey.get(`${query.kind}:${query.id}`);
      if (entity !== undefined) {
        const resolution: EntityRefResolution = { status: "resolved", entity };
        // A resolved entity answers both its bare id and its canonical kind key.
        writeCache(entity.id, resolution);
        writeCache(entityKey(entity), resolution);
        if (query.key !== entity.id && query.key !== entityKey(entity)) {
          writeCache(query.key, resolution);
        }
      } else {
        writeMissing(query.key);
      }
    }
    bumpVersion();
  }

  async function sendChunk(chunk: QueuedQuery[], chunkGeneration: number): Promise<void> {
    try {
      const result = await deps.commands.command("entity_resolve", {
        items: chunk.map(toQueryItem),
      });
      if (disposed || chunkGeneration !== generation) return;
      applyResult(chunk, result);
    } catch {
      if (disposed || chunkGeneration !== generation) return;
      for (const query of chunk) {
        inFlight.delete(query.key);
        writeMissing(query.key);
      }
      bumpVersion();
    }
  }

  function flush(): void {
    if (disposed || pending.size === 0) return;
    const batch = [...pending.values()];
    pending = new Map();
    for (const query of batch) inFlight.set(query.key, query);
    const chunkGeneration = generation;
    for (let index = 0; index < batch.length; index += MAX_RESOLVE_ITEMS) {
      const chunk = batch.slice(index, index + MAX_RESOLVE_ITEMS);
      void sendChunk(chunk, chunkGeneration);
    }
  }

  function lookup(id: string, kind?: EntityRefKind): EntityRefResolution {
    // Track the version signal even on an L0 hit so a later invalidation or
    // batch result still re-evaluates the referencing component.
    void version();
    if (disposed) return { status: "missing" };
    const local = l0Lookup(id, kind);
    if (local !== null) return { status: "resolved", entity: local };
    const key = queryKey(id, kind);
    const cached = readCache(key);
    if (cached !== null) return cached;
    if (pending.has(key) || inFlight.has(key)) return { status: "loading" };
    pending.set(key, { key, id, kind });
    scheduleFlush();
    return { status: "loading" };
  }

  function open(entity: ResolvedEntity): void {
    deps.open(entity);
  }

  function invalidate(): void {
    generation += 1;
    cache = new Map();
    pending = new Map();
    inFlight = new Map();
    if (timer !== undefined) {
      clearTimeout(timer);
      timer = undefined;
    }
    bumpVersion();
  }

  function dispose(): void {
    disposed = true;
    generation += 1;
    cache = new Map();
    pending = new Map();
    inFlight = new Map();
    if (timer !== undefined) {
      clearTimeout(timer);
      timer = undefined;
    }
  }

  const store: EntityRefStore = {
    lookup,
    open,
    invalidate,
    invalidateAll: invalidate,
    dispose,
  };
  if (deps.renderAvatar !== undefined) {
    store.renderAvatar = (entity) => deps.renderAvatar?.(entity) ?? null;
  }
  return store;
}
