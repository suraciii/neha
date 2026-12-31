// Shared pure rules for the Screen panel: capability defaults, device media
// queries, timers, lifted keysyms, error and intent wording, and the picture to
// display-pixel mapping. Nothing here touches reactive state, so every screen
// submodule reads the same authoritative values.
import type { ScreenErrorCode } from "@/generated/space";
import type { Computer, ScreenIntent } from "@/shared/api";
import { type MessageKey, t } from "@/shared/i18n";
import { quotaFailureOf } from "@/shared/lib/errors";
import { computeDrainingReason } from "@/shared/lib/usage";
import type { IconName } from "@/shared/ui/Icon";
import { KEYSYMS } from "../model/input";
import type { ScreenCapabilities } from "../model/screen";
import type { ScreenSize } from "../model/screenViewport";

// A Space that sends no capabilities frame offers no text path and no
// horizontal wheel; the panel keeps those conservative defaults.
export const NO_CAPABILITIES: ScreenCapabilities = {
  text: false,
  wheel_x: false,
  vault_fill: false,
  os: null,
};

// A phone or tablet starts in touch mode, a desktop mouse in mouse mode.
// jsdom has no matchMedia, so tests start with the mouse.
export function initialInputMode(): "mouse" | "touch" {
  if (typeof window === "undefined") return "mouse";
  return window.matchMedia?.("(pointer: coarse)")?.matches === true ? "touch" : "mouse";
}

// A short landscape phone turns the screen's chrome into floating pills that
// collapse to an edge handle. The query is the same one the stylesheet uses,
// so the collapse behavior and the layout never disagree.
export const LANDSCAPE_QUERY = "(max-height: 500px) and (pointer: coarse)";
export const REDUCED_MOTION_QUERY = "(prefers-reduced-motion: reduce)";

export function initialLandscape(): boolean {
  if (typeof window === "undefined") return false;
  return window.matchMedia?.(LANDSCAPE_QUERY)?.matches === true;
}

export function prefersReducedMotion(): boolean {
  if (typeof window === "undefined") return false;
  return window.matchMedia?.(REDUCED_MOTION_QUERY)?.matches === true;
}

// How long the takeover notice stays centered over the picture, and how long
// a click's ripple ring survives. Both are local timers, cleared on teardown.
export const TAKEOVER_NOTICE_MS = 2500;
export const RIPPLE_MS = 600;
export const INTENT_RING_MS = 600;
// Programmatic view changes settle with this transition; the class is dropped
// afterwards so a gesture that follows never waits for an animation.
export const STAGE_ANIMATION_MS = 200;
// The virtual pointer's arrow tip inside its 24-unit viewBox, mapped onto the
// 22px SVG element, so the caret lands exactly on the display point it names.
export const CURSOR_HOTSPOT_X = 5.3;
export const CURSOR_HOTSPOT_Y = 3.5;
// The longest edge of the picture a Bot's screenshot carries. A pointer
// coordinate in a screen action names that picture, not the live display.
const PICTURE_MAX_EDGE = 1280;
export const WHEEL_STEP = 40;
export const LONG_PRESS_RADIUS = 16;
export const LONG_PRESS_CIRCUMFERENCE = 2 * Math.PI * LONG_PRESS_RADIUS;

export type WorkbenchView = "screen" | "processes" | "files";

export interface WorkbenchTab {
  value: WorkbenchView;
  label: string;
  icon: IconName;
}

// The keys the extended row taps. KEYSYMS is a plain table, so a missing name
// is a programming error rather than a silent no-op.
function keyOf(name: string): number {
  const keysym = KEYSYMS[name];
  if (keysym === undefined) throw new Error(`unknown X keysym: ${name}`);
  return keysym;
}

export const ESCAPE_KEY = keyOf("Escape");
export const TAB_KEY = keyOf("Tab");
export const CTRL_KEY = keyOf("Control");
export const ALT_KEY = keyOf("Alt");
export const CMD_KEY = keyOf("Meta");
export const LEFT_KEY = keyOf("ArrowLeft");
export const UP_KEY = keyOf("ArrowUp");
export const DOWN_KEY = keyOf("ArrowDown");
export const RIGHT_KEY = keyOf("ArrowRight");

// What one failed Screen connection means to the reader: the localized copy
// it shows, whether retrying the connection can recover, and whether a
// Computer restart is a fitting next step. The panel still decides whether a
// restart is allowed for the Computer and the Chat's status.
export interface ScreenFailure {
  key: MessageKey;
  retryable: boolean;
  restartable: boolean;
}

const UNKNOWN_FAILURE: ScreenFailure = {
  key: "screen.note.failed",
  retryable: true,
  restartable: true,
};

const DISCONNECTED_FAILURE: ScreenFailure = {
  key: "screen.error.disconnected",
  retryable: true,
  restartable: true,
};

const DESKTOP_FAILED_FAILURE: ScreenFailure = {
  key: "screen.error.desktopFailed",
  retryable: true,
  restartable: true,
};

// Exhaustive mapping for every error code the Space can emit over the Screen
// WebSocket. Adding a new `ScreenErrorCode` variant in Rust without adding UI
// copy here is a TypeScript compile error.
const SCREEN_FAILURES: Readonly<Record<ScreenErrorCode, ScreenFailure>> = {
  // A dropped connection or a failed desktop start: retrying is useful, and a
  // repeated failure can be a stuck Hosted Computer.
  screen_disconnected: DISCONNECTED_FAILURE,
  not_started: DESKTOP_FAILED_FAILURE,
  desktop_failed: DESKTOP_FAILED_FAILURE,
  // The Computer itself is busy or offline: retrying later can work, but a
  // restart is not the answer.
  offline: {
    key: "screen.error.offline",
    retryable: true,
    restartable: false,
  },
  not_taking_work: {
    key: "screen.error.notTakingWork",
    retryable: true,
    restartable: false,
  },
  queue_exhausted: {
    key: "screen.error.queueExhausted",
    retryable: true,
    restartable: false,
  },
  image_pull_failed: {
    key: "screen.error.imagePullFailed",
    retryable: true,
    restartable: false,
  },
  // Retrying cannot fix these: the Bot moved, the session ended, the screen
  // does not exist, or Hosted Compute is stopped or paused.
  moved: {
    key: "screen.error.moved",
    retryable: false,
    restartable: false,
  },
  no_screen: {
    key: "screen.error.noScreen",
    retryable: false,
    restartable: false,
  },
  unauthorized: {
    key: "screen.error.unauthorized",
    retryable: false,
    restartable: false,
  },
  quota_exceeded: {
    key: "chat.quotaBanner.computeFilesKept",
    retryable: false,
    restartable: false,
  },
  credit_suspended: {
    key: "chat.quotaBanner.computeFilesKept",
    retryable: false,
    restartable: false,
  },
  compute_paused: {
    key: "computer.panel.computePaused",
    retryable: false,
    restartable: false,
  },
  unavailable: {
    key: "chat.quotaBanner.computeUnavailable",
    retryable: true,
    restartable: false,
  },
  // Local errors on a live screen keep the existing precise words.
  invalid_input: {
    key: "screen.error.invalidInput",
    retryable: false,
    restartable: false,
  },
  input_rejected: {
    key: "screen.error.inputRejected",
    retryable: false,
    restartable: false,
  },
  text_unsupported: {
    key: "screen.error.textUnsupported",
    retryable: false,
    restartable: false,
  },
  taken: {
    key: "screen.error.taken",
    retryable: false,
    restartable: false,
  },
  read_only: {
    key: "screen.error.readOnly",
    retryable: false,
    restartable: false,
  },
  not_controlling: {
    key: "screen.error.notControlling",
    retryable: false,
    restartable: false,
  },
  vault_fill_failed: {
    key: "screen.error.vaultFailed",
    retryable: false,
    restartable: false,
  },
};

function screenFailureFor(code: string | null | undefined): ScreenFailure | undefined {
  if (typeof code !== "string" || code === "") return undefined;
  if (Object.hasOwn(SCREEN_FAILURES, code)) {
    return SCREEN_FAILURES[code as ScreenErrorCode];
  }
  // Client-synthesized refusal code when the WebSocket handshake itself fails.
  if (code === "refused") return DESKTOP_FAILED_FAILURE;
  return undefined;
}

// The error codes that only report a local operation on an already live
// screen; the connection stays up and a later disconnect must not inherit
// them. Every other code (including a code this client does not know) names
// why the Screen connection ended.
const LIVE_LOCAL_ERROR_CODES: ReadonlySet<ScreenErrorCode> = new Set<ScreenErrorCode>([
  "invalid_input",
  "input_rejected",
  "text_unsupported",
  "taken",
  "read_only",
  "not_controlling",
  "vault_fill_failed",
]);

export function isConnectionScreenErrorCode(code: string | null | undefined): boolean {
  return (
    typeof code === "string" && code !== "" && !LIVE_LOCAL_ERROR_CODES.has(code as ScreenErrorCode)
  );
}

// A draining Hosted Computer explains its refusal in its own record even when
// the viewer only hears a generic disconnect or an older Space sends no code.
function drainingFailure(
  computer: Pick<Computer, "draining_reason"> | null | undefined,
): ScreenFailure | null {
  const reason = computeDrainingReason(computer);
  if (reason === null) return null;
  const kind = quotaFailureOf(undefined, reason);
  if (kind === "compute_paused") {
    return {
      key: "computer.panel.computePaused",
      retryable: false,
      restartable: false,
    };
  }
  if (kind === "compute_unavailable") {
    return {
      key: "chat.quotaBanner.computeUnavailable",
      retryable: true,
      restartable: false,
    };
  }
  return {
    key: "chat.quotaBanner.computeFilesKept",
    retryable: false,
    restartable: false,
  };
}

// Classifies one Screen failure from the Space's stable code, or from the
// viewer's own detail when no code arrived. Unknown codes and details never
// reach the reader verbatim: they fall back to the safe generic sentence, and
// the caller keeps the diagnostic context in the console.
export function classifyScreenFailure(
  code: string | null | undefined,
  detail?: string | null,
  computer?: Pick<Computer, "draining_reason"> | null,
): ScreenFailure {
  const explicit = screenFailureFor(code);
  const draining = drainingFailure(computer);
  if (draining !== null && (explicit === undefined || explicit.retryable)) {
    return draining;
  }
  if (explicit !== undefined) return explicit;
  // An explicit but unknown code is still a Space error frame; keep the safe
  // fallback instead of letting the later generic disconnect replace it.
  if (typeof code === "string" && code !== "") return UNKNOWN_FAILURE;
  if (detail === "disconnected") return DISCONNECTED_FAILURE;
  if (detail === "refused") return DESKTOP_FAILED_FAILURE;
  return UNKNOWN_FAILURE;
}

// The Space's stable error codes, in the reader's language. An error without a
// code, or with a code this client does not know, shows the safe generic
// sentence instead of echoing the Space's raw message.
export function errorText(_message: string, code?: string): string {
  const known = screenFailureFor(code);
  return t(known?.key ?? "screen.note.failed");
}

// The one-line name of the Bot's current screen gesture. Any kind the panel
// does not know keeps a generic sentence rather than leaking tool wording.
export function intentLabel(kind: ScreenIntent["kind"]): string {
  switch (kind) {
    case "click":
      return t("screen.intent.click");
    case "double_click":
      return t("screen.intent.doubleClick");
    case "triple_click":
      return t("screen.intent.tripleClick");
    case "right_click":
      return t("screen.intent.rightClick");
    case "move":
      return t("screen.intent.move");
    case "drag":
      return t("screen.intent.drag");
    case "mouse_down":
      return t("screen.intent.mouseDown");
    case "mouse_up":
      return t("screen.intent.mouseUp");
    case "type":
      return t("screen.intent.type");
    case "secret":
      return t("screen.intent.secret");
    case "key":
      return t("screen.intent.key");
    case "scroll":
      return t("screen.intent.scroll");
    case "cursor":
      return t("screen.intent.cursor");
    case "wait":
      return t("screen.intent.wait");
    case "screenshot":
      return t("screen.intent.screenshot");
    default:
      return t("screen.intent.unknown");
  }
}

// The display pixel a picture coordinate names. The Bot's picture is fit to
// `PICTURE_MAX_EDGE` on its longest side, so a larger display scales the point
// back from that picture; both axes round and clamp to the display's last
// pixel, as the Computer's own input mapping does.
export function displayPointFor(
  point: { x: number; y: number },
  size: ScreenSize,
): { x: number; y: number } | null {
  if (size.width <= 0 || size.height <= 0) return null;
  if (!Number.isFinite(point.x) || !Number.isFinite(point.y)) return null;
  const longest = Math.max(size.width, size.height);
  const scale = longest > PICTURE_MAX_EDGE ? PICTURE_MAX_EDGE / longest : 1;
  const pictureWidth = Math.max(1, Math.round(size.width * scale));
  const pictureHeight = Math.max(1, Math.round(size.height * scale));
  const x = Math.round((Math.max(0, point.x) * size.width) / pictureWidth);
  const y = Math.round((Math.max(0, point.y) * size.height) / pictureHeight);
  return {
    x: Math.min(x, size.width - 1),
    y: Math.min(y, size.height - 1),
  };
}
