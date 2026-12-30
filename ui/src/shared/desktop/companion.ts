// Shared types and helpers for the Neha Desktop companion (floating orb,
// unified Quick Ask composer bar, and configurable global shortcut).

import type { BotPicture } from "@/shared/api";
import type { DesktopPreferences } from "./spaces";

export type CompanionBotState =
  "idle" | "working" | "waiting" | "blocked" | "thinking" | "done" | "unread";

export interface CompanionBot {
  id: string;
  name: string;
  picture?: BotPicture | null;
  state: CompanionBotState;
  waiting: number;
  primary: boolean;
  chatId: string | null;
}

export type CompanionReplyStatus =
  "idle" | "sending" | "working" | "streaming" | "waiting" | "done" | "error";

export type CompanionPendingKind = "approval" | "question" | "credential" | "control_request";

export interface CompanionHistoryTurn {
  requestId: string;
  botId: string;
  prompt: string;
  replyText: string;
}

export interface CompanionReply {
  requestId: string | null;
  botId: string | null;
  chatId: string | null;
  messageId: string | null;
  status: CompanionReplyStatus;
  text: string;
  activity: string | null;
  pendingKind: CompanionPendingKind | null;
  error: string | null;
}

export type CompanionDictationStatus = "transcribing" | "done" | "error";

export interface CompanionDictationResult {
  requestId: string;
  status: CompanionDictationStatus;
  text: string;
  error: string | null;
  errorKind: string | null;
  retryable: boolean;
}

export interface CompanionVoice {
  active: boolean;
  botId: string | null;
  /** The Bot's name, including when the call belongs to another Space. */
  botName?: string | null;
  /** The Space that owns an active call; the Bar may be showing another Space. */
  spaceKey?: string | null;
  spaceLabel?: string | null;
  phase: string;
  muted: boolean;
  canVoice: boolean;
  canDictate: boolean;
}

export interface CompanionSettings {
  supported: boolean;
  enabled: boolean;
  orbVisible: boolean;
  shortcut: string | null;
  defaultShortcut: string;
  effectiveShortcut: string;
  shortcutRegistered: boolean;
  shortcutError: "conflict" | null;
}

export interface CompanionSpaceOption {
  key: string;
  label: string;
  active: boolean;
}

export interface CompanionRect {
  x: number;
  y: number;
  width: number;
  height: number;
}

export interface CompanionPickerPermissions {
  supported: boolean;
  accessibility: boolean;
  screenRecording: boolean;
  checked?: boolean;
}

export interface CompanionPickerTarget {
  pid: number;
  appName: string;
  windowTitle: string;
  role: string;
  label: string;
  url: string | null;
  textPreview: string;
  bounds: CompanionRect;
  isPassword: boolean;
  coarse?: boolean;
  level: number;
  maxLevel: number;
}

export interface CompanionPickerState {
  active: boolean;
  permissions: CompanionPickerPermissions;
  target: CompanionPickerTarget | null;
  capturing: boolean;
  error: string | null;
}

export interface CompanionContextImage {
  name: string;
  mediaType: string;
  base64: string;
  width: number;
  height: number;
}

export interface CompanionContextChip {
  id: string;
  appName: string;
  windowTitle: string;
  role: string;
  label: string;
  url: string | null;
  textPreview: string;
  bounds: CompanionRect;
  image: CompanionContextImage | null;
}

export interface CompanionState {
  activeSpaceKey: string | null;
  spaceLabel: string;
  multiSpace: boolean;
  spaces: CompanionSpaceOption[];
  signedIn: boolean;
  bots: CompanionBot[];
  activeBotId: string | null;
  /** True while the Quick Ask bar window is visible on screen. */
  barVisible?: boolean;
  /** True while the Quick Ask bar holds confirmed non-empty draft text. */
  barDrafting?: boolean;
  /** True while a Quick Ask send has been dispatched and is awaiting Space acceptance. */
  barSubmitting?: boolean;
  /** True while the Quick Ask bar is pinned to stay visible across focus changes. */
  barPinned?: boolean;
  /** Increments when a call starts; the Bar retires in-bar dictation immediately. */
  barDictationCancelSeq?: number;
  reply: CompanionReply | null;
  /** Up to 3 recent completed turns for the active Bot during a Pinned session. */
  history?: CompanionHistoryTurn[];
  /** Latest in-bar voice dictation transcription result for the active Space. */
  dictation?: CompanionDictationResult | null;
  voice: CompanionVoice | null;
  picker?: CompanionPickerState;
  contexts?: CompanionContextChip[];
  settings: CompanionSettings;
  platform: string;
  locale: string;
}

export interface CompanionAttachment {
  name: string;
  mediaType: string;
  base64: string;
}

export type CompanionAction =
  | { type: "openBar"; startPicker?: boolean }
  | { type: "toggleBarFromOrb" }
  | { type: "closeBar" }
  | { type: "setBarDrafting"; active: boolean }
  | { type: "setBarDictating"; active: boolean }
  | { type: "setBarPinned"; pinned: boolean }
  | { type: "startBarDrag" }
  | { type: "moveBar"; dx?: number; dy?: number }
  | { type: "endBarDrag" }
  | { type: "resetBarPosition" }
  | { type: "setPickerDragging"; active: boolean }
  | { type: "openOrbMenu" }
  | { type: "startOrbDrag" }
  | { type: "moveOrb"; dx?: number; dy?: number }
  | { type: "saveOrbPosition"; dx?: number; dy?: number }
  | { type: "selectBot"; botId: string }
  | {
      type: "sendMessage";
      botId?: string;
      text: string;
      attachment?: CompanionAttachment | null;
      contexts?: CompanionContextChip[];
      requestId?: string;
    }
  | { type: "stopReply"; requestId?: string | null }
  | {
      type: "transcribeDictation";
      requestId: string;
      botId?: string;
      audioBase64: string;
      mimeType: string;
      durationMs: number;
    }
  | { type: "cancelDictation"; requestId?: string }
  | { type: "pickerStart" }
  | { type: "pickerStop"; keepContexts?: boolean }
  | { type: "pickerCancel"; closeIfEmpty?: boolean }
  | { type: "pickerToggle" }
  | { type: "pickerHover"; x: number; y: number }
  | { type: "pickerStep"; delta: number; x?: number; y?: number }
  | { type: "pickerSelect"; x?: number; y?: number; keepOpen?: boolean }
  | { type: "pickerSelectRect"; bounds: CompanionRect; keepOpen?: boolean }
  | { type: "pickerRemoveContext"; id: string }
  | { type: "pickerOpenSettings"; kind: "accessibility" | "screenRecording" }
  | { type: "openExternal"; url: string }
  | { type: "openChat"; botId: string; chatId?: string | null; messageId?: string | null }
  | { type: "startVoice"; botId?: string }
  | { type: "startDictation"; botId?: string }
  | { type: "setVoiceMuted"; muted: boolean }
  | { type: "stopVoice" }
  | { type: "openMain" }
  | { type: "openSettings" }
  | { type: "hideOrb" }
  | { type: "resizeBar"; height: number }
  | { type: "switchSpace"; key: string };

export interface CompanionSnapshotPayload {
  signedIn: boolean;
  bots: CompanionBot[];
  reply: CompanionReply | null;
  history?: CompanionHistoryTurn[];
  dictation?: CompanionDictationResult | null;
  voice: CompanionVoice | null;
  /** One-shot start intent from a Space page asking the shell to settle call ownership. */
  voiceStart?: boolean;
}

export type CompanionCommand =
  | {
      type: "send";
      botId: string;
      text: string;
      attachment?: CompanionAttachment | null;
      contexts?: CompanionContextChip[];
      requestId: string;
    }
  | { type: "stopRun"; requestId?: string | null }
  | {
      type: "transcribeDictation";
      requestId: string;
      botId: string;
      audioBase64: string;
      mimeType: string;
      durationMs: number;
    }
  | { type: "cancelDictation"; requestId?: string }
  | { type: "clearHistory" }
  | { type: "openChat"; botId: string; chatId?: string | null; messageId?: string | null }
  | { type: "startVoice"; botId: string }
  | { type: "startDictation"; botId: string }
  | { type: "setVoiceMuted"; muted: boolean }
  | { type: "stopVoice" }
  | { type: "openSettings" };

export interface CompanionSettingsPatch {
  enabled?: boolean;
  orbVisible?: boolean;
  shortcut?: string | null;
  resetShortcut?: boolean;
}

export interface CompanionSettingsSave {
  ok: boolean;
  code?: string;
  settings?: CompanionSettings;
}

export interface CompanionBridge {
  getState: () => Promise<CompanionState | null>;
  onState: (callback: (state: CompanionState) => void) => () => void;
  act: (action: CompanionAction) => Promise<{ ok?: boolean; requestId?: string }>;
  getPreferences: () => Promise<DesktopPreferences | null>;
  onPreferencesChanged: (callback: (preferences: DesktopPreferences) => void) => () => void;
  platform: string;
}

declare global {
  interface Window {
    nehaCompanion?: CompanionBridge;
  }
}

export const COMPANION_START_VOICE_EVENT = "neha:companion-start-voice";
export const COMPANION_START_DICTATION_EVENT = "neha:companion-start-dictation";

export function companionBridge(): CompanionBridge | null {
  if (typeof window === "undefined") return null;
  return window.nehaCompanion ?? null;
}

const CODE_SPECIAL_KEYS: Readonly<Record<string, string>> = {
  Space: "Space",
  Tab: "Tab",
  Enter: "Enter",
  Backspace: "Backspace",
  Delete: "Delete",
  Home: "Home",
  End: "End",
  PageUp: "PageUp",
  PageDown: "PageDown",
  ArrowUp: "Up",
  ArrowDown: "Down",
  ArrowLeft: "Left",
  ArrowRight: "Right",
  Period: ".",
  Comma: ",",
  Slash: "/",
  Semicolon: ";",
  Quote: "'",
  BracketLeft: "[",
  BracketRight: "]",
  Backslash: "\\",
  Minus: "-",
  Equal: "=",
  Backquote: "`",
};

const MODIFIER_KEYS = new Set(["Control", "Alt", "Shift", "Meta", "AltGraph"]);

/**
 * Converts a browser KeyboardEvent inside Settings into a canonical Electron
 * accelerator string, or null if the press is modifier-only or unsupported.
 */
export function acceleratorFromKeyEvent(event: KeyboardEvent): string | null {
  if (MODIFIER_KEYS.has(event.key)) return null;
  const modifiers: string[] = [];
  if (event.metaKey) modifiers.push("Command");
  if (event.ctrlKey) modifiers.push("Control");
  if (event.altKey) modifiers.push("Alt");
  if (event.shiftKey) modifiers.push("Shift");
  if (modifiers.length === 0) return null;

  let key: string | null = null;
  if (/^Key[A-Z]$/.test(event.code)) {
    key = event.code.slice(3);
  } else if (/^Digit[0-9]$/.test(event.code)) {
    key = event.code.slice(5);
  } else if (/^F([1-9]|1[0-9]|2[0-4])$/.test(event.code)) {
    key = event.code;
  } else if (CODE_SPECIAL_KEYS[event.code]) {
    key = CODE_SPECIAL_KEYS[event.code] ?? null;
  } else if (/^[a-z0-9]$/i.test(event.key)) {
    key = event.key.toUpperCase();
  }
  if (!key) return null;
  return [...modifiers, key].join("+");
}

/**
 * Formats an Electron accelerator into platform-familiar key labels.
 */
export function formatAccelerator(accelerator: string, platform?: string): string {
  if (!accelerator) return "";
  const mac =
    platform === "darwin" ||
    (platform === undefined &&
      typeof navigator !== "undefined" &&
      /Mac|iPhone|iPad/i.test(navigator.platform || navigator.userAgent));
  const parts = accelerator.split("+").map((part) => {
    const lower = part.toLowerCase();
    if (lower === "commandorcontrol" || lower === "cmdorctrl") return mac ? "⌘" : "Ctrl";
    if (lower === "command" || lower === "cmd") return mac ? "⌘" : "Win";
    if (lower === "control" || lower === "ctrl") return mac ? "⌃" : "Ctrl";
    if (lower === "alt" || lower === "option") return mac ? "⌥" : "Alt";
    if (lower === "shift") return mac ? "⇧" : "Shift";
    if (lower === "super" || lower === "meta") return mac ? "⌘" : "Win";
    if (lower === "space") return "Space";
    return part;
  });
  return mac ? parts.join(" ") : parts.join("+");
}
