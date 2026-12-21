import { createSignal } from "solid-js";

import { pageRelease } from "@/shared/lib/browser";
import { effectiveSessionTimeZone, subscribeEffectiveTimeZone } from "@/shared/lib/format";
import { uuidv7 } from "@/shared/lib/primitives";
import type { ClientFrame, CommandCall, CommandResultMap, RecordEvent } from "../wire";
import { PROTOCOL_VERSION } from "../wire";

// The protocol that first carried the background-process commands and the
// `background_processes_changed` frame. A client at this version must not ask
// an older Space for either: the frame is not in its CommandCall and the Space
// answers with a protocol error.
const BACKGROUND_PROCESSES_VERSION = 35;

// The protocol that first carried the empty-Chat suggestions command. A Space
// that speaks an earlier version does not know the command, and a Space that
// refused this build's hello never receives one, so the client asks for
// suggestions only after a hello at this version. The Space refuses the
// handshake first, which keeps the static copy in place.
const CHAT_SUGGESTIONS_VERSION = 40;

// The protocol that first carried outgoing draft edits in `approval_decide`.
// An older Space would drop the edited values, so the card stays read-only
// until the hello names this version.
const OUTGOING_DRAFT_VERSION = 43;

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
  /**
   * The exact frame bytes to repeat under the same id after a lost connection.
   * They are serialized once at dispatch, so a caller that later mutates its
   * arguments object cannot change what a repeated command asks for.
   */
  frame: string;
  /**
   * Whether repeating the command is safe. An idempotent command survives a
   * lost connection; any other command fails as uncertain when one drops.
   */
  idempotent: boolean;
  /** The socket the frame last left on; a hello on another socket resends it. */
  sentOn: WebSocket | null;
  /**
   * Whether this command is the capability probe whose rejection an older
   * Space answers with a frame-level protocol_error. Only this command may be
   * failed certainly by that error; every other in-flight write keeps the
   * existing uncertain outcome and replay rules.
   */
  certainOnFrameError: boolean;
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
  "attention_list",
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
  "space_info",
  "feature_flags",
  "notification_list",
  "preference_list",
  "quota_status",
  "space_quota_get",
] as const satisfies readonly UnitVariantName[];

const ARGUMENT_COMMAND_NAMES = [
  "catalog_show",
  "catalog_search",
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
  "process_session_list",
  "process_session_inspect",
  "process_session_stop",
  "computer_stop",
  "computer_admin_stop",
  "computer_delete",
  "computer_ssh_probe",
  "computer_ssh_create",
  "computer_ssh_update",
  "computer_update",
  "computer_execution_policy_set",
  "computer_permission_request",
  "computer_mcp_config_get",
  "computer_mcp_config_set",
  "computer_grant_add",
  "computer_grant_remove",
  "bot_create",
  "bot_update",
  "bot_delete",
  "bot_sharing",
  "bot_move",
  "bot_show",
  "chat_open",
  "chat_suggestions",
  "digest_ack",
  "digest_snapshot",
  "group_create",
  "group_update",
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
  "board_grant_set",
  "board_grant_revoke",
  "board_archive",
  "board_canvas_save",
  "board_library",
  "board_file_delete",
  "board_update",
  "board_delete",
  "board_list",
  "board_show",
  "group_canvas_save",
  "file_list",
  "page_show",
  "page_library",
  "library_pin_set",
  "page_rename",
  "page_sharing",
  "page_delete",
  "page_public_link_enable",
  "page_public_link_revoke",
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
  "mcp_oauth_info",
  "mcp_oauth_client_set",
  "mcp_oauth_client_clear",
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
  "plugin_preview_url",
  "plugin_install_url",
  "public_directory_search",
  "plugin_remove",
  "plugin_enable",
  "plugin_disable",
  "user_set_role",
  "user_transfer",
  "labs_set",
  "space_update",
  "space_quotas_update",
  "control_release",
  "vault_set",
  "notification_mute",
  "preference_set",
  "preference_approval_mode_set",
  "approval_exception_add",
  "approval_exception_remove",
  "approval_exception_toggle",
  "space_review_model_set",
  "user_primary_bot_set",
  "presence_report",
  "standing_work_list",
  "standing_work_create",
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

/** How one command call behaves when the connection is lost mid-flight. */
export interface CommandOptions {
  /**
   * Whether repeating the command with the same id and arguments is safe.
   * Commands are idempotent by default; one whose effect depends on the
   * process that answers it fails as uncertain the moment the connection
   * drops instead of being repeated.
   */
  idempotent?: boolean;
  /**
   * Whether the command is a probe whose frame an older Space cannot decode.
   * A frame-level protocol_error then fails this command certainly while it
   * leaves every other in-flight command under the lost-connection rules.
   */
  certainOnFrameError?: boolean;
}

/**
 * One command call as the generated surface spells it. A tuple keeps the tag
 * and its payload correlated, so a wrong argument object cannot pass by
 * matching another command's payload, and the command's name decides its
 * result type through `CommandResultMap`.
 */
export type CommandCallTuple<K extends CommandName> = K extends UnitCommandName
  ? [name: K, args?: undefined, timeoutMs?: number, commandId?: string, options?: CommandOptions]
  : [
      name: K,
      args: CommandArgs<K>,
      timeoutMs?: number,
      commandId?: string,
      options?: CommandOptions,
    ];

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
  // Rejects the hello promise of the socket the client is waiting on, so a
  // close cannot leave a concurrent command waiting forever.
  private helloReject: ((error: Error) => void) | null = null;
  private pending = new Map<string, Pending>();
  private following: Following | null = null;
  private reconnectTimer: number | null = null;
  // Consecutive connection attempts since the last hello. The first retry is
  // short and fully jittered; later ones back off exponentially up to a cap.
  private reconnectAttempt = 0;
  // Whether the next scheduled attempt probes the session before connecting.
  // A socket that closed before greeting is ambiguous, and the probe settles it.
  private reconnectProbe = false;
  // True from when a lost connection schedules recovery until a replacement
  // socket finishes hello + subscribe + resend (or the session ends).
  private reconnecting = false;
  private closed = false;
  // The Space refused this client's session, so the page signs in again rather
  // than reconnecting: a refused session never comes back on its own.
  private authLost = false;
  // The Space refused this client's protocol. The page cannot talk to it again
  // until it loads another build, so no reconnect, command, or probe follows.
  private outdated: ProtocolError | null = null;
  // The zone this session's hello named. A change to the reader's zone only
  // matters once it differs from this.
  private lastSentTimeZone: string | null = null;
  // Whether the reader's zone changed after the hello. The refresh itself waits
  // for an idle connection, so no in-flight command is lost.
  private timeZoneDirty = false;
  // A refresh's replacement socket reconnects at once instead of backing off.
  private immediateReconnect = false;
  // Coalesces the checks one change and each settled command request into a
  // single macrotask, so a command dispatched this tick is already pending.
  private timeZoneRefreshTimer: number | null = null;
  // The lazily registered listener, held only while this session is open.
  private unsubscribeTimeZone: (() => void) | null = null;

  /**
   * Runs when the Space refuses this client's session, so the page can leave
   * the workspace it can no longer read.
   */
  onUnauthorized: (() => void) | null = null;
  // The runtime renews its Active lease after every successful hello and stops
  // reporting while the command connection is gone.
  onConnectionChange: ((connected: boolean) => void) | null = null;
  // A second reader of the same connection state, for the reconnect notice. It
  // is additive: the runtime keeps `onConnectionChange`, which renews its lease.
  onConnectionState: ((connected: boolean) => void) | null = null;
  // A connected Computer's live capabilities or permissions changed. This is
  // ephemeral and carries no record cursor.
  onComputerChanged: ((computer: string) => void) | null = null;
  // A Computer's background processes started, changed, or ended. Like a
  // Computer change it is ephemeral and carries no record cursor, so a client
  // that misses it reads the list again on its next open.
  onBackgroundProcessesChanged: ((computer: string) => void) | null = null;
  // The Space refused this build's protocol; the page is done until it reloads.
  onOutdated: ((release: string | null) => void) | null = null;

  private connected = false;
  /** Bumps once per successful hello; process surfaces depend on it. */
  private readonly connectionEpoch = createSignal(0);
  // Successful hellos, so a reconnect can re-read the ephemeral projections
  // whose change frames it missed while the socket was down.
  private connectionGeneration = 0;
  // The protocol the Space answered with. Standing Work belongs to the current
  // protocol; the hello capability below admits its commands and events.
  private serverVersion: number | null = null;
  // The Space can start a subscription at its current end without scanning history.
  private subscribeTail = false;
  // The capability strings the Space advertised in its hello.
  private serverCapabilities = new Set<string>();

  /** Whether this Space speaks the Standing Work protocol. */
  supportsStandingWork(): boolean {
    return this.serverVersion !== null && this.serverVersion >= PROTOCOL_VERSION;
  }

  /**
   * Whether this Space offers the background-process commands and wake. Before
   * the hello names its version the answer stays optimistic: the read waits for
   * the greeting, which is better than a surface that never asks.
   */
  supportsBackgroundProcesses(): boolean {
    return (
      this.connected &&
      this.serverVersion !== null &&
      this.serverVersion >= BACKGROUND_PROCESSES_VERSION
    );
  }

  /**
   * Whether this Space can answer `chat_suggestions`.
   *
   * The command arrived with protocol 40. Before the greeting the answer is
   * false, so a surface waits for the hello; a Space that refused it never
   * receives the request and keeps its own static suggestions.
   */
  supportsChatSuggestions(): boolean {
    return (
      this.connected &&
      this.serverVersion !== null &&
      this.serverVersion >= CHAT_SUGGESTIONS_VERSION
    );
  }

  /** The protocol version the Space answered with, when its hello has landed. */
  serverProtocolVersion(): number | null {
    return this.serverVersion;
  }

  /**
   * Whether this Space can accept edited outgoing draft values. Before the
   * hello the answer is false so the card degrades to read-only; an older
   * Space keeps the read-only fallback and can still send the original draft.
   */
  supportsOutgoingDraftEdits(): boolean {
    return this.serverVersion !== null && this.serverVersion >= OUTGOING_DRAFT_VERSION;
  }

  /**
   * Whether this Space can carry several Files in one Message. Before the
   * greeting the answer is false: a client that sends `files` to an older
   * Space would see every File after the first silently disappear.
   */
  supportsMessageFiles(): boolean {
    // The last hello remains authoritative through a transient disconnect.
    // Reconnect replaces this set, so a different older Space still closes
    // the multi-File path instead of inheriting the previous Space's answer.
    return this.serverCapabilities.has("message_files_v1");
  }

  /**
   * Whether this Space advertises `feature_flags` in its hello capabilities.
   * Before the greeting, or against an N-1 Space that lacks the capability,
   * returns false so the client never sends an unknown `feature_flags` command.
   */
  supportsFeatureFlags(): boolean {
    return this.serverCapabilities.has("feature_flags");
  }

  /**
   * Whether this Space advertises `labs` in its hello capabilities (protocol 44+).
   * Before the greeting, or against an older Space, returns false so the client
   * never sends an unknown `labs_set` command.
   */
  supportsLabs(): boolean {
    return this.serverCapabilities.has("labs");
  }

  /**
   * Whether this Space offers speech-to-text dictation. Before the greeting
   * the answer is false so an older Space never receives a voice request and
   * the composer hides its microphone.
   */
  supportsVoiceInput(): boolean {
    return this.serverCapabilities.has("voice_input");
  }

  /**
   * Whether this Space offers text-to-speech read-aloud. Before the greeting
   * the answer is false so an older Space never receives a speech request and
   * the message actions hide their read-aloud button.
   */
  supportsVoiceSpeech(): boolean {
    return this.serverCapabilities.has("voice_speech");
  }

  /**
   * Whether this Space offers a live voice conversation. Before the greeting
   * the answer is false so an older Space never sees a voice session socket
   * and the composer hides the voice entry.
   */
  supportsVoiceSession(): boolean {
    return this.serverCapabilities.has("voice_session");
  }

  /**
   * A reactive hello count. A surface mounted before the greeting reads this
   * to wait for it, and an older Space is then never asked for a command it
   * cannot answer.
   */
  connectionRevision(): number {
    return this.connectionEpoch[0]();
  }

  private setConnected(connected: boolean): void {
    if (this.connected === connected) return;
    this.connected = connected;
    if (connected) this.connectionEpoch[1]((value) => value + 1);
    this.onConnectionChange?.(connected);
    this.onConnectionState?.(connected);
  }

  /** Whether the command connection is greeted and usable. */
  isConnected(): boolean {
    return this.connected;
  }

  async close(): Promise<void> {
    this.closed = true;
    this.setConnected(false);
    this.following = null;
    this.reconnectAttempt = 0;
    this.clearReconnectTimer();
    this.reconnecting = false;
    this.unsubscribeTimeZone?.();
    this.unsubscribeTimeZone = null;
    if (this.timeZoneRefreshTimer !== null) {
      window.clearTimeout(this.timeZoneRefreshTimer);
      this.timeZoneRefreshTimer = null;
    }
    this.timeZoneDirty = false;
    this.immediateReconnect = false;
    this.lastSentTimeZone = null;
    // A command waiting for a hello must not wait for a socket that is going.
    this.rejectHello(new ProtocolError("closed", "The Space connection is closed."));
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
   *
   * An idempotent command (the default) also survives a lost connection: it
   * keeps its original id, arguments, and total timeout, and is resent after
   * the next hello. A command whose effect depends on the answering process
   * passes `{ idempotent: false }` and fails as uncertain instead.
   */
  async command<K extends CommandName>(...call: CommandCallTuple<K>): Promise<CommandResultMap[K]>;
  async command(
    name: CommandName,
    args?: unknown,
    timeoutMs = 20_000,
    commandId?: string,
    options?: CommandOptions,
  ): Promise<unknown> {
    if (this.outdated) throw this.outdated;
    if (this.authLost) {
      throw new ProtocolError("unauthorized", "The Space ended this session.");
    }
    const id = commandId ?? uuidv7();
    const idempotent = options?.idempotent ?? true;
    const certainOnFrameError = options?.certainOnFrameError === true;
    // Serialize once: these bytes are both what leaves now and what is
    // repeated after a reconnect, even if the caller reuses its object.
    const frame = JSON.stringify(commandFrame(id, name, args));
    // During an active disconnect or reconnect window, an idempotent command
    // enters the pending queue immediately and rides the scheduled reconnect
    // (delivered after hello + subscribe) instead of bypassing backoff/jitter.
    const shouldQueue =
      idempotent &&
      (this.reconnecting ||
        (this.following !== null &&
          this.connecting === null &&
          (this.socket === null || this.socket.readyState !== WebSocket.OPEN)));
    if (shouldQueue) {
      return this.queueCommand(id, frame, timeoutMs, idempotent, certainOnFrameError);
    }
    let socket = this.socket;
    if (!this.connected || !socket || socket.readyState !== WebSocket.OPEN) {
      await this.ensureConnected();
      socket = this.socket;
      if (!socket || socket.readyState !== WebSocket.OPEN) {
        throw new ProtocolError("closed", "The Space connection is not open.");
      }
      // A socket that is merely OPEN has not greeted the Space yet; the hello
      // promise is rejected by the close that would end this wait.
      await this.hello;
      if (this.socket !== socket || socket.readyState !== WebSocket.OPEN) {
        throw new ProtocolError("closed", "The Space connection is not open.");
      }
    }
    return this.dispatchCommand(socket, id, frame, timeoutMs, idempotent, certainOnFrameError);
  }

  private queueCommand(
    id: string,
    frame: string,
    timeoutMs: number,
    idempotent: boolean,
    certainOnFrameError: boolean,
  ): Promise<unknown> {
    return new Promise<unknown>((resolve, reject) => {
      const timer = window.setTimeout(() => {
        const entry = this.pending.get(id);
        this.pending.delete(id);
        reject(
          new ProtocolError("timeout", "The Space did not answer in time.", entry?.sentOn === null),
        );
        if (this.timeZoneDirty && this.pending.size === 0) {
          this.scheduleTimeZoneRefreshCheck();
        }
      }, timeoutMs);
      this.pending.set(id, {
        resolve,
        reject,
        timer,
        frame,
        idempotent,
        sentOn: null,
        certainOnFrameError,
      });
      if (
        !this.reconnecting &&
        (this.socket === null || this.socket.readyState === WebSocket.CLOSED)
      ) {
        this.scheduleReconnect(false);
      }
    });
  }

  private dispatchCommand(
    socket: WebSocket,
    id: string,
    frame: string,
    timeoutMs: number,
    idempotent: boolean,
    certainOnFrameError: boolean,
  ): Promise<unknown> {
    return new Promise<unknown>((resolve, reject) => {
      const timer = window.setTimeout(() => {
        const entry = this.pending.get(id);
        this.pending.delete(id);
        reject(
          new ProtocolError("timeout", "The Space did not answer in time.", entry?.sentOn === null),
        );
        if (this.timeZoneDirty && this.pending.size === 0) {
          this.scheduleTimeZoneRefreshCheck();
        }
      }, timeoutMs);
      this.pending.set(id, {
        resolve,
        reject,
        timer,
        frame,
        idempotent,
        sentOn: socket,
        certainOnFrameError,
      });
      try {
        socket.send(frame);
      } catch {
        // The command never left the client, so its outcome is certain and no
        // reconnect may repeat it.
        this.pending.delete(id);
        window.clearTimeout(timer);
        reject(
          new ProtocolError("closed", "The Space connection closed before the command was sent."),
        );
      }
    });
  }

  /**
   * Sends one command whose name and arguments the caller narrowed as a pair.
   * The tuple overload cannot prove a generic pair, so an adapter that already
   * narrowed both halves re-enters the checked surface here.
   */
  commandWith<K extends CommandName>(
    name: K,
    args: CommandArgs<K>,
    options?: CommandOptions,
  ): Promise<CommandResultMap[K]> {
    return this.command(
      ...([name, args, undefined, undefined, options] as unknown as CommandCallTuple<K>),
    );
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
    if (this.unsubscribeTimeZone === null) {
      this.unsubscribeTimeZone = subscribeEffectiveTimeZone((next) =>
        this.handleTimeZoneChanged(next),
      );
    }
    if (this.socket?.readyState === WebSocket.OPEN) {
      // OPEN is not connected: the Space has not answered hello yet, and a
      // command sent now would race the greeting. Await it; the closing socket
      // rejects it so this wait cannot hang.
      if (this.hello) await this.hello;
      return;
    }
    if (this.connecting) return this.connecting;

    // Starting a new connection supersedes any earlier backoff timer so a
    // later disconnect never inherits a stale delay.
    this.clearReconnectTimer();

    const connecting = new Promise<void>((resolve, reject) => {
      const scheme = location.protocol === "https:" ? "wss:" : "ws:";
      let socket: WebSocket;
      try {
        socket = new WebSocket(`${scheme}//${location.host}/api/socket`);
      } catch (error) {
        this.reconnecting = false;
        reject(error);
        return;
      }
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
        this.reconnecting = false;
        this.immediateReconnect = false;
        this.setConnected(true);
        resolve();
        // A zone change that arrived while this socket was greeting is now
        // reportable over an idle connection.
        if (this.timeZoneDirty) this.scheduleTimeZoneRefreshCheck();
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
        // A command already waiting on this hello must hear that the session
        // will not open, not wait for a socket that is going away.
        this.rejectHello(error);
        this.setConnected(false);
        // An idempotent command that outlived an earlier connection stays
        // pending for the next hello; only commands the client cannot repeat
        // fail here.
        this.rejectUncertain(error);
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
            "bot_picture_gummy",
            "bot_response",
            "bot_management",
            "bot_instructions",
            "bot_workspace_dir",
            "computer_workspace",
            "entity_description",
            "vault",
            "vault_update",
            "vault_structured",
            "vault_secure_forms",
            "page",
            "question",
            "expiry",
            "notification_mute",
            "in_flight_mode",
            "approval_mode",
            "approval_exceptions",
            "primary_bot",
            "presence",
            "standing_work",
            "standing_work_workdays",
            "process_events",
            "background_processes",
            "mcp_oauth_client",
            "mcp_server_auth_required",
            "computer_changes",
            "model_metadata",
            "model_metadata_fields",
            "model_pricing",
            "provider_management",
            "cursor_expiry",
            "run_working_dir",
            "message_pagination_v1",
            "message_files_v1",
            "outgoing_draft_v1",
            "labs",
            "voice_input",
            "voice_speech",
            "voice_session",
          ],
        };
        const release = pageRelease();
        if (release !== null) hello.release = release;
        const timeZone = effectiveSessionTimeZone();
        if (timeZone !== null) hello.time_zone = timeZone;
        this.lastSentTimeZone = timeZone;
        socket.send(JSON.stringify(hello));
        let rejectHello: (error: Error) => void = () => {};
        this.hello = new Promise<void>((helloResolve, helloReject) => {
          rejectHello = helloReject;
          const onHello = (event: MessageEvent) => {
            if (this.socket !== socket) return;
            const frame = parse(event);
            if (frame?.type === "hello") {
              socket.removeEventListener("message", onHello);
              greeted = true;
              // The session is back: the next loss starts a fresh, short retry.
              this.reconnectAttempt = 0;
              this.clearReconnectTimer();
              this.helloReject = null;
              this.serverVersion = frame.version ?? null;
              this.serverCapabilities = new Set(
                Array.isArray(frame.capabilities) ? frame.capabilities : [],
              );
              this.subscribeTail = this.serverCapabilities.has("subscribe_tail");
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
              this.helloReject = null;
              helloReject(error);
            }
          };
          socket.addEventListener("message", onHello);
        });
        this.helloReject = rejectHello;
        this.hello.then(() => {
          if (this.socket !== socket || socket.readyState !== WebSocket.OPEN) {
            fail(new ProtocolError("closed", "The Space connection closed before resuming."));
            return;
          }
          try {
            // Install the subscription before repeating commands, so their
            // events reach the new subscription instead of being emitted
            // before the Space knows where to send them.
            this.sendSubscribe();
            // Every command that outlived its socket is repeated here under its
            // original bytes. The Space answers a known id from its record
            // instead of running the work a second time.
            this.resendPending(socket);
          } catch {
            // A write to a closing socket ends this session; the close handler
            // schedules the next attempt, which resubscribes and repeats the
            // commands that are still pending.
            fail(
              new ProtocolError(
                "closed",
                "The Space connection closed while resuming the session.",
              ),
            );
            return;
          }
          if (this.socket !== socket || socket.readyState !== WebSocket.OPEN) {
            fail(
              new ProtocolError(
                "closed",
                "The Space connection closed while resuming the session.",
              ),
            );
            return;
          }
          this.connectionGeneration += 1;
          if (this.connectionGeneration > 1) {
            // The change frames are ephemeral: a process that started, ended,
            // or fired while the socket was down was never delivered. A wake
            // with no Computer asks every surface to read its list again.
            this.onBackgroundProcessesChanged?.("");
          }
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
        if (frame.type === "background_processes_changed") {
          if (typeof frame.computer === "string" && frame.computer !== "") {
            this.onBackgroundProcessesChanged?.(frame.computer);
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
          if (this.timeZoneDirty && this.pending.size === 0) {
            this.scheduleTimeZoneRefreshCheck();
          }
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
          // An older Space cannot decode a command it does not have and
          // answers the whole frame with protocol_error. The command failed,
          // but the record subscription is still valid: reject the command,
          // keep the follower, and let the close reconnect and resubscribe
          // from its cursor. Only a refused protocol or a bad subscription
          // may retire the follower.
          const probes = [...this.pending.values()].filter(
            (pending) => pending.certainOnFrameError,
          );
          if (
            this.following !== null &&
            probes.length > 0 &&
            error.code !== "unsupported_version"
          ) {
            // The Space refused the frame before dispatch. Only the probe may
            // be failed certainly: a concurrent write may already be committed,
            // so it keeps the lost-connection rules and is repeated under its
            // original id (or fails uncertain when it cannot be repeated).
            for (const [id, pending] of this.pending) {
              if (!pending.certainOnFrameError) continue;
              this.pending.delete(id);
              window.clearTimeout(pending.timer);
              pending.reject(error);
            }
            socket.close();
            return;
          }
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
        this.setConnected(false);
        // A command already waiting on this socket's hello must not wait for a
        // socket that is gone.
        this.rejectHello(new ProtocolError("closed", "The Space connection closed."));
        this.hello = null;
        if (this.following) this.following.frameSent = false;
        if (!settled) {
          settled = true;
          window.clearTimeout(timer);
          // The protocol refusal is the cause the page must act on, so it wins
          // over the generic close that followed it.
          reject(
            this.outdated ??
              new ProtocolError("closed", "The Space connection closed before the session opened."),
          );
        }
        if (this.outdated !== null) {
          this.rejectAll(this.outdated);
          return;
        }
        if (this.closed || this.authLost) {
          this.rejectAll(new ProtocolError("closed", "The Space connection closed."));
          return;
        }
        // A lost connection leaves an idempotent command pending under its
        // original id and timeout; the next hello resends it. A command the
        // client cannot repeat fails now, uncertain.
        this.rejectUncertain(new ProtocolError("closed", "The Space connection closed."));
        // A socket that never greeted is ambiguous — a lost connection or a
        // refused session — so its scheduled attempt probes the session first.
        this.scheduleReconnect(!greeted);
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
    this.clearReconnectTimer();
    this.reconnecting = false;
    this.onOutdated?.(error.release);
  }

  // The Space refused this session: tell the page once, and let no reconnect
  // race the sign-in the User has not made yet.
  private refuseSession(): void {
    const first = !this.authLost;
    this.authLost = true;
    this.clearReconnectTimer();
    this.reconnecting = false;
    this.rejectAll(new ProtocolError("unauthorized", "The Space ended this session."));
    if (first) this.onUnauthorized?.();
  }

  private clearReconnectTimer(): void {
    if (this.reconnectTimer !== null) {
      window.clearTimeout(this.reconnectTimer);
      this.reconnectTimer = null;
    }
    this.reconnectProbe = false;
  }

  // The reader's zone changed. Once a socket is open, a difference from the
  // zone this session greeted with makes the session stale and queues a check.
  private handleTimeZoneChanged(timeZone: string | null): void {
    if (this.closed || this.authLost || this.outdated !== null) return;
    if (this.socket === null) return;
    if (timeZone === this.lastSentTimeZone) return;
    this.timeZoneDirty = true;
    this.scheduleTimeZoneRefreshCheck();
  }

  // One check per tick, as a macrotask: a command awaiting `ensureConnected`
  // or hello has already entered `pending` by the time it runs, so a refresh
  // can never close the socket under it.
  private scheduleTimeZoneRefreshCheck(): void {
    if (this.timeZoneRefreshTimer !== null) return;
    this.timeZoneRefreshTimer = window.setTimeout(() => {
      this.timeZoneRefreshTimer = null;
      this.maybeRefreshForTimeZone();
    }, 0);
  }

  // Closes a greeted, idle connection so its replacement greets the Space with
  // the new zone. A connection with a command in flight keeps serving it; the
  // command's settlement asks for this check again.
  private maybeRefreshForTimeZone(): void {
    if (!this.timeZoneDirty) return;
    if (this.closed || this.authLost || this.outdated !== null) return;
    const timeZone = effectiveSessionTimeZone();
    if (timeZone === this.lastSentTimeZone) {
      this.timeZoneDirty = false;
      return;
    }
    if (!this.connected) return;
    if (this.socket === null || this.socket.readyState !== WebSocket.OPEN) return;
    if (this.connecting !== null) return;
    if (this.pending.size > 0) return;
    this.timeZoneDirty = false;
    // A follower reconnects at once, so the refresh never reaches the
    // reconnect notice's delay. Without one, the next command opens the socket.
    if (this.following !== null) this.immediateReconnect = true;
    this.socket.close();
  }

  // Schedules the one connection attempt the client keeps. A socket that never
  // greeted is ambiguous — a lost connection or a refused session — so that
  // attempt asks the authenticated route first. Probing there instead of on
  // every close keeps an outage at one request per attempt, not two.
  private scheduleReconnect(probe: boolean): void {
    if (this.closed || this.authLost || this.outdated !== null) {
      this.reconnecting = false;
      this.immediateReconnect = false;
      return;
    }
    if (!this.following && !this.hasResendable()) {
      this.reconnecting = false;
      this.immediateReconnect = false;
      return;
    }
    this.reconnecting = true;
    if (this.reconnectTimer !== null) {
      // The attempt already scheduled keeps its delay; it only learns that the
      // session is ambiguous too.
      if (probe) this.reconnectProbe = true;
      this.immediateReconnect = false;
      return;
    }
    const delay = this.nextReconnectDelay();
    this.reconnectProbe = probe;
    this.reconnectTimer = window.setTimeout(() => {
      this.reconnectTimer = null;
      const shouldProbe = this.reconnectProbe;
      this.reconnectProbe = false;
      if (this.closed || this.authLost || this.outdated !== null) {
        this.reconnecting = false;
        this.immediateReconnect = false;
        return;
      }
      if (!this.following && !this.hasResendable()) {
        this.reconnecting = false;
        this.immediateReconnect = false;
        return;
      }
      const connect = () => {
        // A constructed socket schedules the next attempt from its close
        // handler (with the right session-probe flag). Only a socket the
        // browser refused to construct never emits close.
        void this.ensureConnected().catch(() => {
          if (this.socket === null) this.scheduleReconnect(false);
        });
      };
      if (!shouldProbe) {
        connect();
        return;
      }
      void this.probeRefusedSession().then((refused) => {
        if (this.closed || this.authLost || this.outdated !== null) {
          this.reconnecting = false;
          this.immediateReconnect = false;
          return;
        }
        if (!this.following && !this.hasResendable()) {
          this.reconnecting = false;
          this.immediateReconnect = false;
          return;
        }
        if (refused) this.refuseSession();
        else connect();
      });
    }, delay);
  }

  // The wait before the next attempt: a short first retry and exponentially
  // growing later ones, each fully jittered so clients that lost the same
  // deployment do not reconnect in lockstep. The last one is capped.
  private nextReconnectDelay(): number {
    if (this.immediateReconnect) {
      this.immediateReconnect = false;
      return 0;
    }
    const attempt = this.reconnectAttempt;
    this.reconnectAttempt += 1;
    const base = attempt === 0 ? 500 : Math.min(1_000 * 2 ** (attempt - 1), 30_000);
    return Math.floor(Math.random() * base);
  }

  // Whether a command is waiting for a hello that a reconnect would deliver.
  private hasResendable(): boolean {
    for (const pending of this.pending.values()) {
      if (pending.idempotent) return true;
    }
    return false;
  }

  // Rejects the hello promise of the current socket, if it is still waiting.
  private rejectHello(error: Error): void {
    const reject = this.helloReject;
    this.helloReject = null;
    reject?.(error);
  }

  // Repeats every command that outlived the socket it last left on. The same
  // id and bytes reach the Space, which answers a repeated id from its record
  // instead of running the work again. A command already sent on this socket is
  // not sent twice. A throwing send propagates to the hello handler, which
  // fails the socket through the regular close path.
  private resendPending(socket: WebSocket): void {
    if (socket.readyState !== WebSocket.OPEN) {
      throw new Error("The Space connection is not open.");
    }
    for (const pending of this.pending.values()) {
      if (!pending.idempotent || pending.sentOn === socket) continue;
      socket.send(pending.frame);
      pending.sentOn = socket;
    }
  }

  // Rejects the commands the client cannot repeat after a lost connection. An
  // idempotent command stays pending: its original timer keeps running and the
  // next hello resends its frame under the original id.
  private rejectUncertain(error: Error): void {
    const uncertain =
      error instanceof ProtocolError
        ? new ProtocolError(error.code, error.message, false, error.release)
        : new ProtocolError("closed", error.message, false);
    for (const [id, pending] of this.pending) {
      if (pending.idempotent) continue;
      this.pending.delete(id);
      window.clearTimeout(pending.timer);
      pending.reject(uncertain);
    }
  }

  private rejectAll(error: Error): void {
    // A pending command that was dispatched may already have been recorded by
    // the Space (uncertain); one that was only queued while disconnected never
    // left the client (certain).
    const makeError = (certain: boolean) =>
      error instanceof ProtocolError
        ? new ProtocolError(error.code, error.message, certain, error.release)
        : new ProtocolError("closed", error.message, certain);
    for (const [id, pending] of this.pending) {
      this.pending.delete(id);
      window.clearTimeout(pending.timer);
      pending.reject(makeError(pending.sentOn === null));
    }
  }
}

// The frame one command travels in. The Space's decoder refuses a unit command
// that names an `args` object and an argument command that names none, so every
// frame is shaped by `commandPayload` from the decoder's own classification.
export function commandFrame(id: string, name: string, args?: unknown): Record<string, unknown> {
  return { type: "command", id, command: commandPayload(name, args) };
}

function parse(event: MessageEvent): Frame | null {
  try {
    return JSON.parse(String(event.data)) as Frame;
  } catch {
    return null;
  }
}
