import { createSignal } from "solid-js";
import { spaceEndpoints } from "@/generated/endpoints";

import { pageRelease } from "@/shared/lib/browser";
import { ProtocolError } from "@/shared/lib/errors";
import { effectiveSessionTimeZone, subscribeEffectiveTimeZone } from "@/shared/lib/format";
import { uuidv7 } from "@/shared/lib/primitives";
import type { ClientFrame, CommandCall, CommandResultMap, RecordEvent, ServerFrame } from "../wire";
import { PROTOCOL_VERSION, windowPreviewsOf } from "../wire";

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

// The generated `ServerFrame` carries the full `Event` in its `event` and
// `snapshot` arms; the record subscription hands the client's projected
// `RecordEvent` to its handlers, so those two arms are restated in that shape.
type WireServerFrame =
  | Exclude<ServerFrame, { type: "event" | "snapshot" }>
  | { type: "event"; event: RecordEvent }
  | { type: "snapshot"; cursor: string; events: RecordEvent[] };

/** Ephemeral cross-device sync frame emitted when read state changes on another session. */
export interface ReadStateChangeEvent {
  conversation: string;
  thread?: string;
  read_seq: string;
  manual_unread: boolean;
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
  "read_state_list",
  "space_quota_get",
  "web_search_get",
] as const satisfies readonly UnitVariantName[];

const ARGUMENT_COMMAND_NAMES = [
  "catalog_show",
  "catalog_search",
  "provider_add",
  "provider_connect",
  "provider_preview",
  "provider_test",
  "provider_edit",
  "provider_remove",
  "provider_refresh",
  "computer_add",
  "computer_reset",
  "computer_revoke",
  "computer_create",
  "computer_rename",
  "computer_wake",
  "background_process_list",
  "background_process_inspect",
  "background_process_stop",
  "deferred_wake_list",
  "deferred_wake_cancel",
  "computer_stop",
  "computer_admin_stop",
  "computer_delete",
  "computer_ssh_probe",
  "computer_ssh_create",
  "computer_ssh_update",
  "computer_update",
  "computer_execution_policy_set",
  "computer_app_grant_revoke",
  "computer_app_foreground_policy_set",
  "computer_set_update_policy",
  "computer_apply_update",
  "computer_permission_request",
  "computer_mcp_config_get",
  "computer_mcp_config_set",
  "computer_mcp_test",
  "computer_grant_add",
  "computer_grant_remove",
  "bot_create",
  "bot_update",
  "bot_delete",
  "bot_sharing",
  "bot_move",
  "bot_show",
  "bot_template_export",
  "bot_template_preview",
  "bot_template_import",
  "bot_template_publish",
  "bot_template_status",
  "bot_template_revoke",
  "bot_temp_chat_create",
  "bot_temp_chat_status",
  "bot_temp_chat_revoke",
  "chat_open",
  "chat_suggestions",
  "chat_next_prompt",
  "chat_next_prompt_cancel",
  "entity_resolve",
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
  "group_archive",
  "thread_archive",
  "work_plan_clear",
  "group_delete",
  "task_create",
  "task_promote",
  "task_update",
  "task_set_state",
  "task_list",
  "task_show",
  "task_status_refresh",
  "task_cancel",
  "task_reopen",
  "task_complete",
  "task_archive",
  "task_archive_completed",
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
  "read_mark",
  "read_mark_unread",
  "read_mark_all_threads",
  "search",
  "message_send",
  "run_show",
  "run_usage",
  "run_list",
  "bot_active_runs",
  "run_trace",
  "run_item_detail",
  "run_context",
  "run_stop",
  "subagent_list",
  "subagent_show",
  "subagent_stop",
  "approval_list",
  "question_list",
  "approval_decide",
  "summon_dismiss",
  "question_decide",
  "control_decide",
  "model_default",
  "model_reset",
  "model_set",
  "model_set_enabled",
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
  "vault_submit_scoped",
  "vault_decline",
  "skill_add",
  "skill_list",
  "skill_detail",
  "skill_update",
  "skill_remove",
  "skill_draft_show",
  "skill_draft_confirm",
  "skill_draft_dismiss",
  "skill_save_undo",
  "bot_skill_enable",
  "bot_skill_disable",
  "mcp_add",
  "mcp_preview_url",
  "mcp_remove",
  "mcp_tools",
  "mcp_app_call",
  "mcp_app_resource",
  "mcp_connect",
  "mcp_disconnect",
  "mcp_oauth_info",
  "mcp_oauth_client_set",
  "mcp_oauth_client_clear",
  "mcp_sign_in_start",
  "mcp_sign_in_status",
  "mcp_sign_in_finish",
  "bot_mcp_enable",
  "bot_mcp_disable",
  "bot_mcp_credential_set",
  "bot_mcp_credential_clear",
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
  "space_limits_update",
  "control_release",
  "vault_set",
  "notification_mute",
  "preference_set",
  "preference_approval_mode_set",
  "approval_exception_add",
  "approval_exception_remove",
  "approval_exception_toggle",
  "space_review_model_set",
  "presence_report",
  "automation_list",
  "automation_create",
  "automation_update",
  "automation_remove",
  "automation_run",
  "automation_history",
  "automation_webhook_secret_generate",
  "automation_webhook_test",
  "automation_fire",
  "usage_summary",
  "space_quota_default_set",
  "space_quota_member_set",
  "space_web_search_set",
  "personal_web_search_set",
  "web_search_test",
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

// The session probe is bounded: a stalled fetch must never hold reconnecting
// open forever. The server sends a heartbeat every 30 seconds, so a socket
// silent past the stale threshold is a half-open zombie that must be rebuilt.
export const PROBE_TIMEOUT_MS = 6_000;
export const SERVER_HEARTBEAT_MS = 30_000;
export const HEARTBEAT_STALE_MS = 75_000;
export const FOREGROUND_FRAME_GRACE_MS = 15_000;
export const VISIBILITY_AWAY_MS = 5_000;
const WAKE_DEBOUNCE_MS = 1_000;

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
  // Consecutive subscription-handler failures, kept apart from the connection
  // retry count: a hello resets reconnectAttempt, so a frame that always throws
  // would otherwise resubscribe at the short connection cadence forever.
  private handlerFailures = 0;
  // Whether the reconnect being scheduled was caused by a handler failure.
  private handlerReconnect = false;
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
  // The last server frame on the current socket, including the periodic
  // heartbeat. A socket that stays silent past the stale threshold is rebuilt.
  private lastFrameAt = 0;
  private staleTimer: number | null = null;
  private foregroundTimer: number | null = null;
  // When the page went hidden, so a return after a real absence can check
  // whether the socket still receives frames.
  private hiddenAt: number | null = null;
  private online = true;
  private lastWakeAt = 0;
  private unsubscribeConnectivity: (() => void) | null = null;

  /**
   * Runs when the Space refuses this client's session, so the page can leave
   * the workspace it can no longer read.
   */
  onUnauthorized: (() => void) | null = null;
  private readonly connectionListeners = new Set<(connected: boolean) => void>();
  // A connected Computer's live capabilities or permissions changed. This is
  // ephemeral and carries no record cursor.
  onComputerChanged: ((computer: string) => void) | null = null;
  // A Computer's background processes started, changed, or ended. Like a
  // Computer change it is ephemeral and carries no record cursor, so a client
  // that misses it reads the list again on its next open.
  onBackgroundProcessesChanged: ((computer: string) => void) | null = null;
  private readonly deferredWakeListeners = new Set<(chat: string, thread?: string) => void>();
  /** Subscribe to live deferred-wake changes across Conversations and Threads. */
  onDeferredWakeChanged(listener: (chat: string, thread?: string) => void): () => void {
    this.deferredWakeListeners.add(listener);
    return () => {
      this.deferredWakeListeners.delete(listener);
    };
  }
  // A Run's complete process-local window metadata list changed. The list is
  // ephemeral and carries no record cursor; an empty list clears that Run.
  onWindowPreviewsChanged:
    | ((run: string, previews: ReturnType<typeof windowPreviewsOf>) => void)
    | null = null;
  // Another session of the same Account advanced a read watermark or toggled manual unread.
  onReadStateChanged: ((change: ReadStateChangeEvent) => void) | null = null;
  // The Space refused this build's protocol; the page is done until it reloads.
  onOutdated: ((release: string | null) => void) | null = null;
  // The Space greeted with a different client release than the open page; null
  // clears a previously noticed update (for example after a rollback).
  onUpdateAvailable: ((release: string | null) => void) | null = null;

  private connected = false;
  /** Bumps once per successful hello; process surfaces depend on it. */
  private readonly connectionEpoch = createSignal(0);
  /** Reactive connection state for views that must hide banners while down. */
  private readonly connectionStateSignal = createSignal(false);
  // Successful hellos, so a reconnect can re-read the ephemeral projections
  // whose change frames it missed while the socket was down.
  private connectionGeneration = 0;
  // The protocol the Space answered with. Every support gate below is false
  // until the hello lands: a client then knows the Space speaks this build's
  // protocol rather than guessing from an older Space.
  private serverVersion: number | null = null;
  // The Space can start a subscription at its current end without scanning history.
  private subscribeTail = false;
  // The Space advertises persisted read watermarks (`read_state_v1`).
  private readStateSupported = false;
  private windowPreviewsSupported = false;
  private deferredWakesSupported = false;

  /** Whether the Space's hello has landed, so it speaks this build's protocol. */
  supportsAutomations(): boolean {
    return this.serverVersion !== null;
  }

  /**
   * Whether the Space's hello has landed and it offers the background-process
   * commands and change frames. Before the greeting the surface waits instead
   * of asking a Space that may predate them.
   */
  supportsBackgroundProcesses(): boolean {
    return this.serverVersion !== null;
  }

  /**
   * Whether the Space's hello has landed and it can answer `chat_suggestions`.
   * Before the greeting the surface waits instead of asking a Space that may
   * not know the command.
   */
  supportsChatSuggestions(): boolean {
    return this.serverVersion !== null;
  }

  /**
   * Whether the Space's hello has landed and it can answer `chat_next_prompt`.
   * Before the greeting the surface waits instead of asking a Space that may
   * not know the command.
   */
  supportsChatNextPrompt(): boolean {
    return this.serverVersion !== null;
  }

  /** The protocol version the Space answered with, when its hello has landed. */
  serverProtocolVersion(): number | null {
    return this.serverVersion;
  }

  /**
   * Whether the Space's hello has landed and an approval answer may carry
   * edited outgoing draft values. Before the greeting the card stays read-only.
   */
  supportsOutgoingDraftEdits(): boolean {
    return this.serverVersion !== null;
  }

  /** Whether the Space's hello has landed and it accepts several Files in one Message. */
  supportsMessageFiles(): boolean {
    // The last hello remains authoritative through a transient disconnect.
    return this.serverVersion !== null;
  }

  /**
   * Whether the Space's hello has landed and it serves `feature_flags`. Before
   * the greeting the client never sends the command.
   */
  supportsFeatureFlags(): boolean {
    return this.serverVersion !== null;
  }

  /**
   * Whether the Space's hello has landed and it serves `labs_set`. Before the
   * greeting the client never sends the command.
   */
  supportsLabs(): boolean {
    return this.serverVersion !== null;
  }

  /**
   * Whether the Space's hello has landed and it offers speech-to-text
   * dictation. Before the greeting the composer hides its microphone.
   */
  supportsVoiceInput(): boolean {
    return this.serverVersion !== null;
  }

  /**
   * Whether the Space's hello has landed and it offers text-to-speech
   * read-aloud. Before the greeting the message actions hide their button.
   */
  supportsVoiceSpeech(): boolean {
    return this.serverVersion !== null;
  }

  /**
   * Whether the Space's hello has landed and it offers a live voice
   * conversation. Before the greeting the answer is false so the composer
   * hides the voice entry until the Space confirms this build's protocol.
   */
  supportsVoiceSession(): boolean {
    return this.serverVersion !== null;
  }

  /** Whether the Space advertises persisted read watermarks (`read_state_v1`). */
  supportsReadState(): boolean {
    return this.readStateSupported;
  }

  /** Whether the Space advertises process-local window previews. */
  supportsWindowPreviews(): boolean {
    return this.windowPreviewsSupported;
  }

  /** Whether the Space advertises deferred self-wakes (`deferred_wakes`). */
  supportsDeferredWakes(): boolean {
    return this.deferredWakesSupported;
  }

  /**
   * A reactive hello count. A surface mounted before the greeting reads this
   * to wait for it, and an older Space is then never asked for a command it
   * cannot answer.
   */
  connectionRevision(): number {
    return this.connectionEpoch[0]();
  }

  /**
   * Registers a listener for connection state changes (`true` after hello,
   * `false` on disconnect or close). Returns a cleanup that removes only this
   * listener.
   */
  addConnectionListener(listener: (connected: boolean) => void): () => void {
    this.connectionListeners.add(listener);
    return () => {
      this.connectionListeners.delete(listener);
    };
  }

  private setConnected(connected: boolean): void {
    if (this.connected === connected) return;
    this.connected = connected;
    this.connectionStateSignal[1](connected);
    if (connected) this.connectionEpoch[1]((value) => value + 1);
    for (const listener of [...this.connectionListeners]) {
      if (!this.connectionListeners.has(listener)) continue;
      listener(connected);
    }
  }

  /** Whether the command connection is greeted and usable. */
  isConnected(): boolean {
    return this.connected;
  }

  /** Reactive connection state for views that must hide banners while down. */
  connectionState(): boolean {
    return this.connectionStateSignal[0]();
  }

  async close(): Promise<void> {
    this.closed = true;
    this.setConnected(false);
    this.following = null;
    this.handlerFailures = 0;
    this.handlerReconnect = false;
    this.reconnectAttempt = 0;
    this.clearReconnectTimer();
    this.clearStaleTimer();
    this.clearForegroundTimer();
    this.unsubscribeConnectivity?.();
    this.unsubscribeConnectivity = null;
    this.lastFrameAt = 0;
    this.hiddenAt = null;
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
    this.handlerFailures = 0;
    this.handlerReconnect = false;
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
    if (this.unsubscribeConnectivity === null) {
      this.installConnectivityListeners();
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
        socket = new WebSocket(`${scheme}//${location.host}${spaceEndpoints.socket}`);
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
      // A subscription handler that throws dooms this socket: while the
      // browser is closing it, buffered frames may still arrive and must not
      // be accepted past the failed one.
      let socketFailed = false;
      // A handler that throws has not accepted the frame. Keep the last
      // committed cursor and close the socket, so the reconnect subscribes
      // from it and replays the failed page or event instead of skipping it.
      // Consecutive failures back off further; a frame the handler accepts
      // resets that count.
      const failHandler = (following: Following, reason: unknown): void => {
        socketFailed = true;
        const message =
          reason instanceof Error && reason.message !== ""
            ? reason.message
            : "The record handler failed.";
        this.handlerFailures += 1;
        this.handlerReconnect = true;
        try {
          following.handlers.onError?.(new ProtocolError("handler_error", message));
        } finally {
          socket.close();
        }
      };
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
        this.lastFrameAt = Date.now();
        this.clearForegroundTimer();
        this.scheduleStaleCheck();
        // The client names only the push opt-ins it reads; the Space's
        // hello advertises the rest of the protocol vocabulary, and it
        // tolerates capability strings it does not know.
        const hello: ClientFrame = {
          type: "hello",
          version: PROTOCOL_VERSION,
          capabilities: [
            "background_processes",
            "computer_changes",
            "deferred_wakes",
            "read_state_v1",
            "space_limits",
            "window_previews",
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
              this.subscribeTail =
                Array.isArray(frame.capabilities) && frame.capabilities.includes("subscribe_tail");
              this.readStateSupported =
                Array.isArray(frame.capabilities) && frame.capabilities.includes("read_state_v1");
              this.windowPreviewsSupported =
                Array.isArray(frame.capabilities) && frame.capabilities.includes("window_previews");
              this.deferredWakesSupported =
                Array.isArray(frame.capabilities) && frame.capabilities.includes("deferred_wakes");
              const serverRelease =
                typeof frame.release === "string" && frame.release.trim() !== ""
                  ? frame.release.trim()
                  : null;
              const currentRelease = pageRelease();
              this.onUpdateAvailable?.(
                serverRelease !== null &&
                  currentRelease !== null &&
                  serverRelease !== currentRelease
                  ? serverRelease
                  : null,
              );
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
            for (const listener of this.deferredWakeListeners) listener("", undefined);
          }
          succeed();
        }, fail);
      });
      socket.addEventListener("message", (event) => {
        if (this.socket !== socket || socketFailed || socket.readyState !== WebSocket.OPEN) return;
        const frame = parse(event);
        if (!frame) return;
        this.touchFrame();
        switch (frame.type) {
          case "hello":
          case "accepted":
          case "committed":
          case "heartbeat":
            return;
          case "computer_changed":
            if (typeof frame.computer === "string" && frame.computer !== "") {
              this.onComputerChanged?.(frame.computer);
            }
            return;
          case "background_processes_changed":
            if (typeof frame.computer === "string" && frame.computer !== "") {
              this.onBackgroundProcessesChanged?.(frame.computer);
            }
            return;
          case "deferred_wake_changed":
            if (typeof frame.chat === "string" && frame.chat !== "") {
              const thread =
                typeof frame.thread === "string" && frame.thread !== "" ? frame.thread : undefined;
              for (const listener of this.deferredWakeListeners) listener(frame.chat, thread);
            }
            return;
          case "window_previews_changed":
            if (
              typeof frame.run === "string" &&
              frame.run !== "" &&
              Array.isArray(frame.window_previews)
            ) {
              this.onWindowPreviewsChanged?.(frame.run, windowPreviewsOf(frame.window_previews));
            }
            return;
          case "read_state_changed":
            if (
              typeof frame.conversation === "string" &&
              frame.conversation !== "" &&
              typeof frame.read_seq === "string"
            ) {
              this.onReadStateChanged?.({
                conversation: frame.conversation,
                ...(typeof frame.thread === "string" && frame.thread !== ""
                  ? { thread: frame.thread }
                  : {}),
                read_seq: frame.read_seq,
                manual_unread: frame.manual_unread === true,
              });
            }
            return;
          case "snapshot": {
            const following = this.following;
            if (!following) return;
            const cursor = frame.cursor ?? following.cursor ?? "";
            const resumed = !following.initialSnapshot;
            try {
              following.handlers.onSnapshot?.(frame.events, cursor, resumed);
            } catch (reason) {
              failHandler(following, reason);
              return;
            }
            this.handlerFailures = 0;
            this.handlerReconnect = false;
            if (cursor) following.cursor = cursor;
            following.resumePending = false;
            if (cursor) following.handlers.onCursor?.(cursor);
            return;
          }
          case "event": {
            const following = this.following;
            if (!following) return;
            const event = frame.event;
            try {
              following.handlers.onEvent?.(event);
            } catch (reason) {
              failHandler(following, reason);
              return;
            }
            this.handlerFailures = 0;
            this.handlerReconnect = false;
            following.cursor = event.seq;
            following.initialSnapshot = false;
            following.resumePending = false;
            following.handlers.onCursor?.(event.seq);
            return;
          }
          case "confirmed": {
            if (!frame.id) return;
            const pending = this.pending.get(frame.id);
            if (!pending) return;
            this.pending.delete(frame.id);
            window.clearTimeout(pending.timer);
            pending.resolve(frame.result);
            if (this.timeZoneDirty && this.pending.size === 0) {
              this.scheduleTimeZoneRefreshCheck();
            }
            return;
          }
          case "error": {
            if (!frame.id && frame.code === "cursor_expired") {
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
            if (!frame.id && frame.code === "unauthorized") this.refuseSession();
            if (!frame.id) {
              this.following?.handlers.onError?.(
                new ProtocolError(
                  frame.code ?? "error",
                  frame.message ?? "The subscription failed.",
                ),
              );
              // Keep the subscription so the close schedules a resume from the cursor.
              socket.close();
              return;
            }
            const pending = this.pending.get(frame.id);
            if (!pending) return;
            this.pending.delete(frame.id);
            window.clearTimeout(pending.timer);
            pending.reject(
              new ProtocolError(frame.code ?? "error", frame.message ?? "The command failed."),
            );
            if (this.timeZoneDirty && this.pending.size === 0) {
              this.scheduleTimeZoneRefreshCheck();
            }
            return;
          }
          case "protocol_error": {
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
            return;
          }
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
        this.clearStaleTimer();
        this.clearForegroundTimer();
        this.lastFrameAt = 0;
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
  // only the Space's answer tells a lost session from a lost connection. The
  // probe is bounded so a stalled fetch cannot leave reconnecting stuck.
  private async probeRefusedSession(): Promise<boolean> {
    const controller = new AbortController();
    let timer: number | null = null;
    const timeout = new Promise<boolean>((resolve) => {
      timer = window.setTimeout(() => {
        timer = null;
        controller.abort(new DOMException("The session probe timed out.", "TimeoutError"));
        resolve(false);
      }, PROBE_TIMEOUT_MS);
    });
    try {
      const probe = fetch(spaceEndpoints.me, {
        credentials: "same-origin",
        signal: controller.signal,
      }).then(
        (response) => response.status === 401,
        () => false,
      );
      return await Promise.race([probe, timeout]);
    } finally {
      if (timer !== null) {
        window.clearTimeout(timer);
        timer = null;
      }
    }
  }

  // The page came back online or returned to the foreground, or the reader
  // pressed Retry. Flush any backoff at once and rebuild a half-open socket.
  private wakeConnection(source: "online" | "foreground" | "manual"): void {
    if (this.closed || this.authLost || this.outdated !== null) return;
    if (!this.following && !this.hasResendable()) return;
    if (source !== "manual") {
      const now = Date.now();
      if (now - this.lastWakeAt < WAKE_DEBOUNCE_MS) return;
      this.lastWakeAt = now;
    }
    if (this.reconnectTimer !== null) {
      const shouldProbe = this.reconnectProbe;
      window.clearTimeout(this.reconnectTimer);
      this.reconnectTimer = null;
      this.reconnectProbe = false;
      this.reconnecting = true;
      this.runReconnect(shouldProbe);
      return;
    }
    if (this.connecting !== null) return;
    const socket = this.socket;
    if (socket !== null) {
      if (socket.readyState === WebSocket.OPEN) {
        if (!this.connected) return;
        if (source === "foreground") {
          this.startForegroundFrameCheck();
        } else if (
          source === "online" ||
          source === "manual" ||
          Date.now() - this.lastFrameAt >= HEARTBEAT_STALE_MS
        ) {
          this.dropZombieSocket();
        }
        return;
      }
      if (socket.readyState === WebSocket.CLOSING) {
        this.immediateReconnect = true;
      }
      return;
    }
    // No socket and no backoff timer: start the next attempt immediately.
    this.reconnecting = true;
    this.immediateReconnect = true;
    this.scheduleReconnect(false);
  }

  /** Cancels any reconnect backoff and checks or rebuilds the connection now. */
  reconnectNow(): void {
    this.lastWakeAt = 0;
    this.wakeConnection("manual");
  }

  private installConnectivityListeners(): void {
    if (this.unsubscribeConnectivity !== null) return;
    if (typeof window === "undefined" || typeof document === "undefined") return;
    this.online = typeof navigator === "undefined" ? true : navigator.onLine !== false;
    const onOffline = () => {
      this.online = false;
    };
    const onOnline = () => {
      const wasOffline = !this.online;
      this.online = true;
      if (!wasOffline) return;
      this.wakeConnection("online");
    };
    const onVisibility = () => {
      if (document.visibilityState === "hidden") {
        this.hiddenAt = Date.now();
        return;
      }
      if (document.visibilityState !== "visible") return;
      const hiddenAt = this.hiddenAt;
      this.hiddenAt = null;
      if (hiddenAt === null || Date.now() - hiddenAt < VISIBILITY_AWAY_MS) return;
      this.wakeConnection("foreground");
    };
    window.addEventListener("offline", onOffline);
    window.addEventListener("online", onOnline);
    document.addEventListener("visibilitychange", onVisibility);
    this.unsubscribeConnectivity = () => {
      window.removeEventListener("offline", onOffline);
      window.removeEventListener("online", onOnline);
      document.removeEventListener("visibilitychange", onVisibility);
    };
  }

  private clearStaleTimer(): void {
    if (this.staleTimer !== null) {
      window.clearTimeout(this.staleTimer);
      this.staleTimer = null;
    }
  }

  private clearForegroundTimer(): void {
    if (this.foregroundTimer !== null) {
      window.clearTimeout(this.foregroundTimer);
      this.foregroundTimer = null;
    }
  }

  private scheduleStaleCheck(): void {
    this.clearStaleTimer();
    if (this.closed) return;
    const elapsed = Date.now() - this.lastFrameAt;
    const delay = Math.max(0, HEARTBEAT_STALE_MS - elapsed);
    this.staleTimer = window.setTimeout(() => {
      this.staleTimer = null;
      if (this.closed || this.authLost || this.outdated !== null) return;
      const socket = this.socket;
      if (!socket || socket.readyState !== WebSocket.OPEN || !this.connected) return;
      if (Date.now() - this.lastFrameAt >= HEARTBEAT_STALE_MS) this.dropZombieSocket();
      else this.scheduleStaleCheck();
    }, delay);
  }

  private touchFrame(): void {
    this.lastFrameAt = Date.now();
    this.clearForegroundTimer();
    this.scheduleStaleCheck();
  }

  private startForegroundFrameCheck(): void {
    this.clearForegroundTimer();
    const socket = this.socket;
    if (!socket || socket.readyState !== WebSocket.OPEN || !this.connected) return;
    const elapsed = Date.now() - this.lastFrameAt;
    if (elapsed >= HEARTBEAT_STALE_MS) {
      this.dropZombieSocket();
      return;
    }
    // Wait for the next normal server heartbeat before granting the silent
    // grace, so returning to a healthy idle Chat never kills the socket before
    // the 30-second heartbeat can arrive. A socket already silent past a full
    // heartbeat period still gets only the short grace.
    const remainingToHeartbeat = Math.max(0, SERVER_HEARTBEAT_MS - elapsed);
    const waitMs = Math.min(
      remainingToHeartbeat + FOREGROUND_FRAME_GRACE_MS,
      HEARTBEAT_STALE_MS - elapsed,
    );
    const seenAt = this.lastFrameAt;
    this.foregroundTimer = window.setTimeout(() => {
      this.foregroundTimer = null;
      if (this.closed || this.authLost || this.outdated !== null) return;
      const current = this.socket;
      if (!current || current.readyState !== WebSocket.OPEN) return;
      if (this.lastFrameAt === seenAt) this.dropZombieSocket();
    }, waitMs);
  }

  // A socket that stayed open without a server frame is half-open: unbind it
  // immediately (a real half-open TCP close can sit in CLOSING for a long
  // time), fail commands that cannot be repeated, and rebuild at once.
  private dropZombieSocket(): void {
    const socket = this.socket;
    if (!socket) return;
    this.socket = null;
    this.connecting = null;
    this.hello = null;
    if (this.following) this.following.frameSent = false;
    this.setConnected(false);
    this.rejectHello(new ProtocolError("closed", "The Space connection closed."));
    this.rejectUncertain(new ProtocolError("closed", "The Space connection closed."));
    this.clearStaleTimer();
    this.clearForegroundTimer();
    this.lastFrameAt = 0;
    this.immediateReconnect = true;
    if (socket.readyState === WebSocket.OPEN || socket.readyState === WebSocket.CONNECTING) {
      socket.close();
    }
    this.scheduleReconnect(false);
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
      this.runReconnect(shouldProbe);
    }, delay);
  }

  private runReconnect(shouldProbe: boolean): void {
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
    void this.probeRefusedSession()
      .then((refused) => {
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
      })
      .catch(() => {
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
        connect();
      });
  }

  // The wait before the next attempt: a short first retry and exponentially
  // growing later ones, each fully jittered so clients that lost the same
  // deployment do not reconnect in lockstep. The last one is capped.
  private nextReconnectDelay(): number {
    if (this.handlerReconnect) {
      this.handlerReconnect = false;
      this.immediateReconnect = false;
      const failures = Math.max(1, this.handlerFailures);
      return Math.min(500 * 2 ** (failures - 1), 30_000);
    }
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

function isRecordEventEnvelope(value: unknown): boolean {
  if (typeof value !== "object" || value === null || Array.isArray(value)) return false;
  const { seq, kind } = value as { seq?: unknown; kind?: unknown };
  return typeof seq === "string" && typeof kind === "string";
}

function parse(event: MessageEvent): WireServerFrame | null {
  let value: unknown;
  try {
    value = JSON.parse(String(event.data));
  } catch {
    return null;
  }
  if (typeof value !== "object" || value === null || Array.isArray(value)) return null;
  const { type } = value as { type?: unknown };
  if (typeof type !== "string") return null;
  // The two record-carrying arms are the ones the handlers dereference; the
  // other arms keep their own runtime guards at the read site.
  if (type === "event") {
    if (!isRecordEventEnvelope((value as { event?: unknown }).event)) return null;
  } else if (type === "snapshot") {
    const { cursor, events } = value as { cursor?: unknown; events?: unknown };
    if (
      typeof cursor !== "string" ||
      !Array.isArray(events) ||
      !events.every(isRecordEventEnvelope)
    )
      return null;
  }
  return value as WireServerFrame;
}
