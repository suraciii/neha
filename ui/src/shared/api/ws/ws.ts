import { pageRelease } from "@/shared/lib/pwa";
import { uuidv7 } from "@/shared/lib/uuid";
import type { ClientFrame, CommandCall, CommandResultMap, RecordEvent } from "../wire";
import { PROTOCOL_VERSION } from "../wire";

export class ProtocolError extends Error {
  readonly code: string;
  /**
   * Whether the command's outcome is known. A command that never left the
   * client or that the Space answered with an error is certain; one the client
   * sent and never heard back about may have been recorded all the same.
   */
  readonly certain: boolean;
  /** The Space's client release when its rejection named one. */
  readonly release: string | null;

  constructor(code: string, message: string, certain = true, release: string | null = null) {
    super(message);
    this.name = "ProtocolError";
    this.code = code;
    this.certain = certain;
    this.release = release;
  }
}

interface Pending {
  resolve: (value: unknown) => void;
  reject: (reason: unknown) => void;
  timer: number;
}

interface Frame {
  type: string;
  version?: number;
  capabilities?: string[];
  id?: string;
  result?: unknown;
  code?: string;
  release?: string;
  message?: string;
  event?: RecordEvent;
  events?: RecordEvent[];
  cursor?: string;
  computer?: string;
}

/** What the caller wants to know about the record. */
export interface SubscriptionHandlers {
  /** A page of history. `resumed` is true when the caller asked to continue. */
  onSnapshot?: (events: RecordEvent[], cursor: string, resumed: boolean) => void;
  /** One live event. */
  onEvent?: (event: RecordEvent) => void;
  /** The cursor advanced. Persist it to resume after a reload. */
  onCursor?: (cursor: string) => void;
  /** The Space can no longer serve the cursor; clear it before the tail resubscription. */
  onCursorExpired?: () => void;
  /** The subscription could not continue. */
  onError?: (error: ProtocolError) => void;
}

/** Where a subscription starts. */
export interface SubscribeOptions {
  /** The cursor to resume from; omit to read the record from the start. */
  cursor?: string | null;
  /** The page size to ask the Space for. */
  limit?: number;
}

// The Space's `CommandCall` is an adjacently tagged enum: `name` is the tag and
// `args` is the content. A unit variant has no content, so its frame must leave
// `args` off; every other variant has a content object, so its frame must state
// one. These two lists mirror every variant of `CommandCall`
// (crates/neha/src/surface.rs), and `commandPayload` is their only reader, so
// the client never guesses a shape from a caller.
type WireCommandName = CommandCall["name"];
type UnitVariantName = {
  [K in WireCommandName]: Extract<CommandCall, { name: K }> extends { args: unknown } ? never : K;
}[WireCommandName];
type ArgumentVariantName = Exclude<WireCommandName, UnitVariantName>;

const UNIT_COMMAND_NAMES = [
  "catalog_list",
  "catalog_status",
  "catalog_refresh",
  "provider_list",
  "model_list",
  "computer_list",
  "computer_capabilities",
  "computer_admin_inventory",
  "bot_list",
  "chat_list",
  "conversation_list",
  "group_list",
  "mcp_list",
  "plugin_list",
  "user_list",
  "space_settings",
  "notification_list",
  "preference_list",
  "board_list",
  "quota_status",
  "space_quota_get",
] as const satisfies readonly UnitVariantName[];

const ARGUMENT_COMMAND_NAMES = [
  "catalog_show",
  "provider_add",
  "provider_connect",
  "provider_preview",
  "provider_test",
  "provider_update",
  "provider_edit",
  "provider_remove",
  "provider_refresh",
  "computer_add",
  "computer_reset",
  "computer_revoke",
  "computer_create",
  "computer_rename",
  "computer_wake",
  "computer_stop",
  "computer_admin_stop",
  "computer_delete",
  "computer_update",
  "bot_create",
  "bot_update",
  "bot_delete",
  "bot_sharing",
  "bot_move",
  "bot_show",
  "chat_open",
  "group_create",
  "group_show",
  "group_grant_set",
  "group_grant_revoke",
  "group_bot_subscribe",
  "group_threads_list",
  "group_member_add",
  "group_member_remove",
  "group_leave",
  "group_delete",
  "task_create",
  "task_promote",
  "task_update",
  "task_list",
  "task_show",
  "task_cancel",
  "task_reopen",
  "board_create",
  "board_update",
  "board_delete",
  "board_show",
  "group_board_set",
  "group_canvas_save",
  "file_list",
  "page_show",
  "page_library",
  "page_rename",
  "page_sharing",
  "page_delete",
  "chat_read",
  "conversation_read",
  "search",
  "message_send",
  "run_show",
  "run_list",
  "run_trace",
  "run_item_detail",
  "run_stop",
  "subagent_list",
  "subagent_show",
  "subagent_stop",
  "approval_list",
  "question_list",
  "approval_decide",
  "question_decide",
  "takeover_decide",
  "model_default",
  "model_reset",
  "model_set",
  "model_set_enabled",
  "model_thinking_set",
  "rule_list",
  "rule_add",
  "rule_remove",
  "memory_list",
  "memory_save",
  "memory_remove",
  "vault_list",
  "vault_remove",
  "vault_update",
  "vault_replace",
  "vault_submit",
  // The scoped answer shape: a structured field set, a reuse grant, or a
  // one-off save. A Space from before it answers with an unknown command,
  // which fails the answer closed instead of saving it with the wrong scope.
  "vault_submit_scoped",
  "vault_decline",
  "skill_add",
  "skill_list",
  "skill_detail",
  "skill_update",
  "skill_remove",
  "bot_skill_enable",
  "bot_skill_disable",
  "mcp_add",
  "mcp_remove",
  "mcp_tools",
  "mcp_app_call",
  "mcp_app_resource",
  "mcp_connect",
  "mcp_sign_in_start",
  "mcp_sign_in_status",
  "mcp_sign_in_finish",
  "bot_mcp_enable",
  "bot_mcp_disable",
  "plugin_install",
  "plugin_install_pinned",
  "plugin_detail",
  "plugin_preview",
  "plugin_browse",
  "plugin_preview_index",
  "plugin_install_index",
  "plugin_remove",
  "plugin_enable",
  "plugin_disable",
  "user_set_role",
  "user_transfer",
  "space_update",
  "space_quotas_update",
  "control_release",
  "vault_set",
  "notification_mute",
  "preference_set",
  "preference_approval_mode_set",
  "user_primary_bot_set",
  "presence_report",
  "standing_work_list",
  "standing_work_update",
  "standing_work_remove",
  "standing_work_run",
  "standing_work_history",
  "usage_summary",
  "space_quota_default_set",
  "space_quota_member_set",
] as const satisfies readonly ArgumentVariantName[];

/** A command whose frame carries no `args` object. */
export type UnitCommandName = (typeof UNIT_COMMAND_NAMES)[number];
/** A command whose frame carries an `args` object. */
export type ArgumentCommandName = (typeof ARGUMENT_COMMAND_NAMES)[number];
/** Every command the Space's decoder knows. */
export type CommandName = UnitCommandName | ArgumentCommandName;

/**
 * The arguments one command's frame carries, from the generated `CommandCall`.
 * A unit command carries none, so its arguments are `undefined`; a command
 * whose fields are all optional still carries the empty object the Space's
 * decoder reads.
 */
export type CommandArgs<K extends CommandName> = {
  [N in K]: N extends UnitCommandName
    ? undefined
    : Extract<CommandCall, { name: N }> extends { args: infer A }
      ? A
      : never;
}[K];

/**
 * One command call as the generated surface spells it. A tuple keeps the tag
 * and its payload correlated, so a wrong argument object cannot pass by
 * matching another command's payload, and the command's name decides its
 * result type through `CommandResultMap`.
 */
export type CommandCallTuple<K extends CommandName> = K extends UnitCommandName
  ? [name: K]
  : [name: K, args: CommandArgs<K>, timeoutMs?: number, commandId?: string];

// A new Rust command must be classified in one of the two lists above. The
// empty record has a required property for every missing command, so the
// assignment fails to compile while the generated union is not fully listed.
type MissingCommandName = Exclude<CommandCall["name"], UnitCommandName | ArgumentCommandName>;
const COMMAND_NAMES_COMPLETE: Record<MissingCommandName, never> = {};
void COMMAND_NAMES_COMPLETE;

/** The production commands a frame must leave `args` off. */
export const UNIT_COMMANDS: ReadonlySet<string> = new Set(UNIT_COMMAND_NAMES);

const ARGUMENT_COMMANDS: ReadonlySet<string> = new Set(ARGUMENT_COMMAND_NAMES);

/**
 * The command payload of a frame, exactly as the Space's decoder reads it: a
 * unit command carries no `args`, every other command carries its object. A
 * name the Space does not know is a client bug, not a shape to guess, so it
 * throws instead of picking one.
 */
export function commandPayload(name: string, args?: unknown): Record<string, unknown> {
  if (UNIT_COMMANDS.has(name)) {
    if (args !== undefined) {
      throw new Error(`the Space's ${name} carries no args`);
    }
    return { name };
  }
  if (ARGUMENT_COMMANDS.has(name)) {
    if (typeof args !== "object" || args === null || Array.isArray(args)) {
      throw new Error(`the Space's ${name} requires an args object`);
    }
    return { name, args };
  }
  throw new Error(`the Space knows no command named ${name}`);
}

interface Following {
  handlers: SubscriptionHandlers;
  cursor: string | null;
  /** True until the first live event; every page of the opening snapshot is initial. */
  initialSnapshot: boolean;
  /** A cursor-expired tail still needs the runtime's resume refresh after reconnect. */
  resumePending: boolean;
  frameSent: boolean;
  limit: number;
}

export class Commands {
  private socket: WebSocket | null = null;
  private connecting: Promise<void> | null = null;
  private hello: Promise<void> | null = null;
  private pending = new Map<string, Pending>();
  private following: Following | null = null;
  private reconnectTimer: number | null = null;
  private closed = false;
  // The Space refused this client's session, so the page signs in again rather
  // than reconnecting: a refused session never comes back on its own.
  private authLost = false;
  // The Space refused this client's protocol. The page cannot talk to it again
  // until it loads another build, so no reconnect, command, or probe follows.
  private outdated: ProtocolError | null = null;

  /**
   * Runs when the Space refuses this client's session, so the page can leave
   * the workspace it can no longer read.
   */
  onUnauthorized: (() => void) | null = null;
  // The runtime renews its Active lease after every successful hello and stops
  // reporting while the command connection is gone.
  onConnectionChange: ((connected: boolean) => void) | null = null;
  // The release of the client build the Space serves, from every hello.
  onHello: ((release: string | null) => void) | null = null;
  // A connected Computer's live capabilities or permissions changed. This is
  // ephemeral and carries no record cursor.
  onComputerChanged: ((computer: string) => void) | null = null;
  // The Space refused this build's protocol; the page is done until it reloads.
  onOutdated: ((release: string | null) => void) | null = null;

  private connected = false;
  // The protocol the Space answered with. Standing Work belongs to the current
  // protocol; the hello capability below admits its commands and events.
  private serverVersion: number | null = null;
  // The Space can start a subscription at its current end without scanning history.
  private subscribeTail = false;

  /** Whether this Space speaks the Standing Work protocol. */
  supportsStandingWork(): boolean {
    return this.serverVersion !== null && this.serverVersion >= PROTOCOL_VERSION;
  }

  private setConnected(connected: boolean): void {
    if (this.connected === connected) return;
    this.connected = connected;
    this.onConnectionChange?.(connected);
  }

  async close(): Promise<void> {
    this.closed = true;
    this.setConnected(false);
    this.following = null;
    if (this.reconnectTimer !== null) {
      window.clearTimeout(this.reconnectTimer);
      this.reconnectTimer = null;
    }
    this.socket?.close();
    this.socket = null;
    this.connecting = null;
    this.hello = null;
    this.rejectAll(new ProtocolError("closed", "The Space connection is closed."));
  }

  /**
   * Follows the record from a cursor. The Space sends a snapshot and then live
   * events; reconnecting resumes from the last cursor.
   */
  async subscribe(handlers: SubscriptionHandlers, options: SubscribeOptions = {}): Promise<void> {
    this.closed = false;
    this.authLost = false;
    this.following = {
      handlers,
      cursor: options.cursor ?? null,
      initialSnapshot: !options.cursor,
      resumePending: false,
      frameSent: false,
      limit: options.limit ?? 200,
    };
    await this.ensureConnected();
    await this.hello;
    this.sendSubscribe();
  }

  /**
   * Sends one command and resolves with its answer. A unit command names no
   * arguments; every other command names its object. `timeoutMs` is the wait
   * for that answer; a command whose Space-side work is slow names its own.
   *
   * `commandId` repeats a command whose answer was lost. The Space records the
   * outcome against that id, so a retry after an uncertain timeout answers with
   * the original result instead of running the command a second time.
   */
  async command<K extends CommandName>(...call: CommandCallTuple<K>): Promise<CommandResultMap[K]>;
  async command(
    name: CommandName,
    args?: unknown,
    timeoutMs = 20_000,
    commandId?: string,
  ): Promise<unknown> {
    if (this.outdated) throw this.outdated;
    if (this.authLost) {
      throw new ProtocolError("unauthorized", "The Space ended this session.");
    }
    await this.ensureConnected();
    const socket = this.socket;
    if (!socket || socket.readyState !== WebSocket.OPEN) {
      throw new ProtocolError("closed", "The Space connection is not open.");
    }
    await this.hello;
    const id = commandId ?? uuidv7();
    return new Promise<unknown>((resolve, reject) => {
      const timer = window.setTimeout(() => {
        this.pending.delete(id);
        reject(new ProtocolError("timeout", "The Space did not answer in time.", false));
      }, timeoutMs);
      this.pending.set(id, { resolve, reject, timer });
      socket.send(JSON.stringify(commandFrame(id, name, args)));
    });
  }

  /**
   * Sends one command whose name and arguments the caller narrowed as a pair.
   * The tuple overload cannot prove a generic pair, so an adapter that already
   * narrowed both halves re-enters the checked surface here.
   */
  commandWith<K extends CommandName>(name: K, args: CommandArgs<K>): Promise<CommandResultMap[K]> {
    return this.command(...([name, args] as unknown as CommandCallTuple<K>));
  }

  private sendSubscribe(tail = false): void {
    const following = this.following;
    const socket = this.socket;
    if (!following || following.frameSent || !socket || socket.readyState !== WebSocket.OPEN) {
      return;
    }
    following.frameSent = true;
    following.initialSnapshot = following.cursor === null && !following.resumePending;
    const frame: Record<string, unknown> = {
      type: "subscribe",
      id: uuidv7(),
      limit: following.limit,
    };
    if (following.cursor !== null) frame.cursor = following.cursor;
    if (following.cursor === null && (tail || this.subscribeTail)) frame.tail = true;
    socket.send(JSON.stringify(frame));
  }

  private async ensureConnected(): Promise<void> {
    if (this.outdated) throw this.outdated;
    if (this.authLost) {
      throw new ProtocolError("unauthorized", "The Space ended this session.");
    }
    if (this.socket?.readyState === WebSocket.OPEN) return;
    if (this.connecting) return this.connecting;

    const connecting = new Promise<void>((resolve, reject) => {
      const scheme = location.protocol === "https:" ? "wss:" : "ws:";
      const socket = new WebSocket(`${scheme}//${location.host}/api/socket`);
      this.socket = socket;
      let settled = false;
      // Whether the Space answered hello on this socket. An error before it
      // may be a refused upgrade, which the browser reports only as `error`
      // followed by `close`.
      let greeted = false;
      const timer = window.setTimeout(() => {
        fail(new ProtocolError("hello_timeout", "The Space did not open the session."));
      }, 10_000);
      const succeed = () => {
        if (settled) return;
        settled = true;
        window.clearTimeout(timer);
        this.setConnected(true);
        resolve();
      };
      const fail = (error: Error) => {
        if (settled) return;
        settled = true;
        window.clearTimeout(timer);
        if (this.socket !== socket) {
          socket.close();
          reject(error);
          return;
        }
        this.setConnected(false);
        this.rejectAll(error);
        reject(error);
        if (socket.readyState === WebSocket.OPEN || socket.readyState === WebSocket.CONNECTING) {
          socket.close();
        }
      };
      socket.addEventListener("open", () => {
        if (this.socket !== socket) {
          fail(new ProtocolError("closed", "A newer Space connection replaced this one."));
          socket.close();
          return;
        }
        if (this.following) this.following.frameSent = false;
        // The client states the Presentation kinds it reads, and that it reads
        // the recorded thinking shape rather than the pre-mapping one. A Space
        // sends the memory, compaction, plan, Vault, Vault update, and Page
        // events only to a client that names their capabilities, so an older
        // client that stays silent never receives them.
        const hello: ClientFrame = {
          type: "hello",
          version: PROTOCOL_VERSION,
          capabilities: [
            "memory",
            "compaction",
            "plan",
            "thinking",
            "bot_picture",
            "bot_picture_update",
            "bot_response",
            "bot_management",
            "bot_instructions",
            "vault",
            "vault_update",
            "vault_structured",
            "page",
            "question",
            "expiry",
            "notification_mute",
            "in_flight_mode",
            "approval_mode",
            "primary_bot",
            "presence",
            "standing_work",
            "computer_changes",
            "model_metadata",
            "model_metadata_fields",
            "model_pricing",
            "provider_management",
            "cursor_expiry",
          ],
        };
        const release = pageRelease();
        if (release !== null) hello.release = release;
        const timeZone = browserTimeZone();
        if (timeZone !== null) hello.time_zone = timeZone;
        socket.send(JSON.stringify(hello));
        this.hello = new Promise<void>((helloResolve, helloReject) => {
          const onHello = (event: MessageEvent) => {
            if (this.socket !== socket) return;
            const frame = parse(event);
            if (frame?.type === "hello") {
              socket.removeEventListener("message", onHello);
              greeted = true;
              this.serverVersion = frame.version ?? null;
              this.subscribeTail =
                Array.isArray(frame.capabilities) && frame.capabilities.includes("subscribe_tail");
              this.onHello?.(frame.release ?? null);
              helloResolve();
            } else if (frame?.type === "protocol_error") {
              socket.removeEventListener("message", onHello);
              const error = new ProtocolError(
                frame.code ?? "protocol",
                frame.message ?? "The Space rejected the hello frame.",
                true,
                frame.release ?? null,
              );
              this.markOutdated(error);
              helloReject(error);
            }
          };
          socket.addEventListener("message", onHello);
        });
        this.hello.then(() => {
          if (this.socket !== socket) {
            fail(new ProtocolError("closed", "A newer Space connection replaced this one."));
            return;
          }
          this.sendSubscribe();
          succeed();
        }, fail);
      });
      socket.addEventListener("message", (event) => {
        if (this.socket !== socket) return;
        const frame = parse(event);
        if (!frame) return;
        if (frame.type === "hello") return;
        if (frame.type === "accepted" || frame.type === "committed") return;
        if (frame.type === "heartbeat") return;
        if (frame.type === "computer_changed") {
          if (typeof frame.computer === "string" && frame.computer !== "") {
            this.onComputerChanged?.(frame.computer);
          }
          return;
        }
        if (frame.type === "snapshot") {
          const following = this.following;
          if (!following) return;
          const cursor = frame.cursor ?? following.cursor ?? "";
          if (cursor) following.cursor = cursor;
          const resumed = !following.initialSnapshot;
          following.handlers.onSnapshot?.(frame.events ?? [], cursor, resumed);
          following.resumePending = false;
          if (cursor) following.handlers.onCursor?.(cursor);
          return;
        }
        if (frame.type === "event") {
          const following = this.following;
          if (!following || !frame.event) return;
          following.cursor = frame.event.seq;
          following.initialSnapshot = false;
          following.resumePending = false;
          following.handlers.onEvent?.(frame.event);
          following.handlers.onCursor?.(frame.event.seq);
          return;
        }
        if (frame.type === "confirmed" || frame.type === "error") {
          if (frame.type === "error" && !frame.id && frame.code === "cursor_expired") {
            const following = this.following;
            if (!following) return;
            following.cursor = null;
            following.frameSent = false;
            following.resumePending = true;
            following.handlers.onCursorExpired?.();
            this.sendSubscribe(true);
            return;
          }
          // The Space no longer accepts this session: the page signs in again,
          // and no reconnect races that sign-in.
          if (frame.type === "error" && frame.code === "unauthorized" && !frame.id)
            this.refuseSession();
          if (frame.type === "error" && !frame.id) {
            this.following?.handlers.onError?.(
              new ProtocolError(frame.code ?? "error", frame.message ?? "The subscription failed."),
            );
            // Keep the subscription so the close schedules a resume from the cursor.
            socket.close();
            return;
          }
          const id = frame.id;
          if (!id) return;
          const pending = this.pending.get(id);
          if (!pending) return;
          this.pending.delete(id);
          window.clearTimeout(pending.timer);
          if (frame.type === "confirmed") pending.resolve(frame.result);
          else
            pending.reject(
              new ProtocolError(frame.code ?? "error", frame.message ?? "The command failed."),
            );
          return;
        }
        if (frame.type === "protocol_error") {
          const error = new ProtocolError(
            frame.code ?? "protocol",
            frame.message ?? "The Space rejected a frame.",
            true,
            frame.release ?? null,
          );
          this.markOutdated(error);
          this.following?.handlers.onError?.(error);
          this.following = null;
          this.rejectAll(error);
          socket.close();
        }
      });
      socket.addEventListener("close", () => {
        if (this.socket !== socket) {
          if (!settled) {
            settled = true;
            window.clearTimeout(timer);
            reject(new ProtocolError("closed", "A newer Space connection replaced this one."));
          }
          return;
        }
        this.socket = null;
        this.connecting = null;
        this.hello = null;
        this.setConnected(false);
        if (this.following) this.following.frameSent = false;
        if (this.outdated !== null) {
          this.rejectAll(this.outdated);
          if (!settled) {
            settled = true;
            window.clearTimeout(timer);
            reject(this.outdated);
          }
          return;
        }
        this.rejectAll(new ProtocolError("closed", "The Space connection closed."));
        if (!greeted) {
          if (!settled) {
            settled = true;
            window.clearTimeout(timer);
            reject(
              new ProtocolError("closed", "The Space connection closed before the session opened."),
            );
          }
          // A refused upgrade closes before hello, and the browser may report
          // only an error and a close. Probe the authenticated route, so a
          // refused session signs in again while a lost connection resumes.
          void this.probeRefusedSession().then((refused) => {
            if (refused) this.refuseSession();
            else if (!this.authLost) this.scheduleReconnect();
          });
          return;
        }
        if (!settled) {
          settled = true;
          window.clearTimeout(timer);
          reject(
            new ProtocolError("closed", "The Space connection closed before the session opened."),
          );
        }
        if (!this.authLost) this.scheduleReconnect();
      });
      socket.addEventListener("error", () => {
        if (this.socket !== socket) {
          socket.close();
          return;
        }
        fail(new ProtocolError("network", "The browser cannot reach the Space."));
      });
    });
    let guarded: Promise<void>;
    guarded = connecting.finally(() => {
      if (this.connecting === guarded) this.connecting = null;
    });
    this.connecting = guarded;
    return guarded;
  }

  // Asks the Space whether this browser still has a session. A refused
  // upgrade or a socket that closed without a frame is ambiguous on its own:
  // only the Space's answer tells a lost session from a lost connection.
  private async probeRefusedSession(): Promise<boolean> {
    try {
      const response = await fetch("/api/me", { credentials: "same-origin" });
      return response.status === 401;
    } catch {
      return false;
    }
  }

  // The Space refused this build's protocol: tell the page once. The page stays
  // on its own build until it reloads; nothing reconnects behind it.
  private markOutdated(error: ProtocolError): void {
    if (this.outdated !== null || error.code !== "unsupported_version") return;
    this.outdated = error;
    this.onOutdated?.(error.release);
  }

  // The Space refused this session: tell the page once, and let no reconnect
  // race the sign-in the User has not made yet.
  private refuseSession(): void {
    const first = !this.authLost;
    this.authLost = true;
    this.rejectAll(new ProtocolError("unauthorized", "The Space ended this session."));
    if (first) this.onUnauthorized?.();
  }

  private scheduleReconnect(): void {
    if (this.closed || this.authLost || this.outdated || !this.following) return;
    if (this.reconnectTimer !== null) return;
    this.reconnectTimer = window.setTimeout(() => {
      this.reconnectTimer = null;
      if (this.closed || this.authLost || this.outdated || !this.following) return;
      void this.ensureConnected().catch(() => this.scheduleReconnect());
    }, 1_000);
  }

  private rejectAll(error: Error): void {
    // Every command still pending here was dispatched and its answer was lost,
    // so its outcome is uncertain: the Space may have recorded it.
    const lost =
      error instanceof ProtocolError
        ? new ProtocolError(error.code, error.message, false, error.release)
        : new ProtocolError("closed", error.message, false);
    for (const [id, pending] of this.pending) {
      this.pending.delete(id);
      window.clearTimeout(pending.timer);
      pending.reject(lost);
    }
  }
}

// The session's IANA time zone. A browser that cannot name one omits the field;
// the Space then keeps no zone for this session.
function browserTimeZone(): string | null {
  try {
    return new Intl.DateTimeFormat().resolvedOptions().timeZone || null;
  } catch {
    return null;
  }
}

// The frame one command travels in. The Space's decoder refuses a unit command
// that names an `args` object and an argument command that names none, so every
// frame is shaped by `commandPayload` from the decoder's own classification.
export function commandFrame(id: string, name: string, args?: unknown): unknown {
  return { type: "command", id, command: commandPayload(name, args) };
}

function parse(event: MessageEvent): Frame | null {
  try {
    return JSON.parse(String(event.data)) as Frame;
  } catch {
    return null;
  }
}
