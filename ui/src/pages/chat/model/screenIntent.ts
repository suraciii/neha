// What a running screen action is doing, read on the client from the action's
// arguments so a viewer can name the Bot's gesture and mark where it lands.
//
// A `screen_act` call records one Action for a whole batch, so only its first
// action is named: the record has no per-subaction progress. The arguments also
// carry typed text, key chords, and Vault entry names, none of which enter an
// intent.

import type { RunActivity, ScreenIntent, ScreenIntentKind, ToolAction } from "@/shared/api";

const SCREEN_ACT = "screen_act";
const SCREENSHOT = "screenshot";

// How a screen_act action names its point: the pointer point (x, y) or the
// drag's start (start_x, start_y). An action with neither is shown by kind
// alone.
type Anchor = "xy" | "start";

interface IntentShape {
  kind: ScreenIntentKind;
  anchor?: Anchor;
}

// The wire kind of each screen action, as `screen_act`'s schema spells it.
const SHAPES = new Map<string, IntentShape>([
  ["left_click", { kind: "click", anchor: "xy" }],
  ["double_click", { kind: "double_click", anchor: "xy" }],
  ["triple_click", { kind: "triple_click", anchor: "xy" }],
  ["right_click", { kind: "right_click", anchor: "xy" }],
  ["mouse_move", { kind: "move", anchor: "xy" }],
  ["left_click_drag", { kind: "drag", anchor: "start" }],
  ["left_mouse_down", { kind: "mouse_down", anchor: "xy" }],
  ["left_mouse_up", { kind: "mouse_up" }],
  ["type", { kind: "type" }],
  ["type_secret", { kind: "secret" }],
  ["key", { kind: "key" }],
  ["scroll", { kind: "scroll", anchor: "xy" }],
  ["cursor_position", { kind: "cursor" }],
  ["wait", { kind: "wait" }],
]);

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function coordinate(value: unknown): number | null {
  return typeof value === "number" && Number.isFinite(value) && value >= 0 ? value : null;
}

function pointOf(x: unknown, y: unknown): { x: number; y: number } | undefined {
  const px = coordinate(x);
  const py = coordinate(y);
  return px === null || py === null ? undefined : { x: px, y: py };
}

// What one tool call is doing on the shown screen, when it is a built-in
// screen tool and its arguments name a known action. The MCP server check
// matters: an external server may name its own tool `screen_act`.
export function screenIntentOf(
  tool: string,
  server: string | null | undefined,
  argumentsValue: unknown,
): ScreenIntent | null {
  if (server !== null && server !== undefined) return null;
  if (tool === SCREENSHOT) return { kind: "screenshot" };
  if (tool !== SCREEN_ACT) return null;
  if (!isRecord(argumentsValue) || !Array.isArray(argumentsValue.actions)) return null;
  // A batch reports one Action, so its first command is the only one the
  // viewer can truthfully name.
  const first: unknown = argumentsValue.actions[0];
  if (!isRecord(first) || typeof first.kind !== "string") return null;
  const shape = SHAPES.get(first.kind);
  if (!shape) return null;
  const point =
    shape.anchor === "xy"
      ? pointOf(first.x, first.y)
      : shape.anchor === "start"
        ? pointOf(first.start_x, first.start_y)
        : undefined;
  return point ? { kind: shape.kind, point } : { kind: shape.kind };
}

// Whether an action ran on the screen the viewer shows.
//
// A named Computer matches only that Computer. A missing Computer is the
// action's Home Computer: the Space writes `computer: null` for every screen
// action on a Bot's primary Computer. Home actions belong to the Bot whose
// screen is shown, so they match only when the viewer names that Bot, and an
// activity whose Bot is someone else in a Group never crosses over. An older
// record with no Bot on its activity still belongs to the shown Bot's Home.
function onComputer(
  actionComputer: string | null | undefined,
  computerId: string | null | undefined,
  activityBot: string | null | undefined,
  botId: string | null | undefined,
): boolean {
  if (actionComputer !== null && actionComputer !== undefined) {
    return computerId !== null && computerId !== undefined && actionComputer === computerId;
  }
  if (botId === null || botId === undefined) return false;
  return activityBot === null || activityBot === undefined || activityBot === botId;
}

function runningIntent(
  action: ToolAction,
  activityBot: string | null | undefined,
  computerId: string | null | undefined,
  botId: string | null | undefined,
): ScreenIntent | null {
  if (action.status !== "running") return null;
  if (!onComputer(action.computer, computerId, activityBot, botId)) return null;
  return action.screen ?? null;
}

// The newest screen action still running on the shown Computer. The page lists
// activities in the order their Runs started and each Run lists its actions
// oldest first, so scanning both backwards finds the current one; an ended
// action never leaves its gesture on the screen.
//
// `botId` names the Bot whose screen is shown, so the Home actions the Space
// records without a Computer can match that Bot. Without it, only actions that
// name the shown Computer match.
export function latestScreenIntent(
  activities: readonly RunActivity[] | undefined,
  computerId: string | null | undefined,
  botId?: string | null,
): ScreenIntent | null {
  if (!activities) return null;
  for (let a = activities.length - 1; a >= 0; a -= 1) {
    const activity = activities[a];
    // A failed or stopped Activity keeps its rows as the record last named
    // them; one may still say "running" even though its Run is over. A
    // terminal Run cannot be doing a gesture now.
    if (!activity || activity.error != null || activity.failed || activity.stopped) continue;
    const actions = activity.actions;
    if (!actions) continue;
    for (let i = actions.length - 1; i >= 0; i -= 1) {
      const action = actions[i];
      if (!action) continue;
      const intent = runningIntent(action, activity.bot, computerId, botId);
      if (intent) return intent;
    }
  }
  return null;
}
