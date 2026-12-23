// Shared pure rules for the Screen panel: capability defaults, device media
// queries, timers, lifted keysyms, error and intent wording, and the picture to
// display-pixel mapping. Nothing here touches reactive state, so every screen
// submodule reads the same authoritative values.
import type { ScreenIntent } from "@/shared/api";
import { t } from "@/shared/i18n";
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

// The Space's stable error codes, in the reader's language. An error without
// one, or with a code this client does not know, keeps the Space's message.
export function errorText(message: string, code?: string): string {
  switch (code) {
    case "invalid_input":
      return t("screen.error.invalidInput");
    case "input_rejected":
      return t("screen.error.inputRejected");
    case "text_unsupported":
      return t("screen.error.textUnsupported");
    case "no_screen":
      return t("screen.error.noScreen");
    case "offline":
      return t("screen.error.offline");
    case "moved":
      return t("screen.error.moved");
    case "not_taking_work":
      return t("screen.error.notTakingWork");
    case "taken":
      return t("screen.error.taken");
    case "read_only":
      return t("screen.error.readOnly");
    case "not_started":
      return t("screen.note.failed");
    case "image_pull_failed":
      return t("screen.error.imagePullFailed");
    case "queue_exhausted":
      return t("screen.error.queueExhausted");
    case "not_controlling":
      return t("screen.error.notControlling");
    case "vault_fill_failed":
      return t("screen.error.vaultFailed");
    default:
      return message;
  }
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
