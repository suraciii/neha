import { describe, expect, it } from "vitest";
import type { RunActivity, ScreenIntent, ToolAction } from "@/shared/api";
import { latestScreenIntent, screenIntentOf } from "./screenIntent";

function act(kind: string, fields: Record<string, unknown> = {}): Record<string, unknown> {
  return { actions: [{ kind, ...fields }] };
}

function action(overrides: Partial<ToolAction> & { action: string }): ToolAction {
  return {
    step: 1,
    tool: "screen_act",
    server: null,
    computer: "c1",
    status: "running",
    error: null,
    image: null,
    ...overrides,
  };
}

function activity(run: string, actions: ToolAction[], bot: string | null = null): RunActivity {
  return { run, bot, step: 1, actions, plan: [], files: [], error: null, usage: null };
}

describe("screenIntentOf", () => {
  it("names every screen_act action kind, with the anchor that kind uses", () => {
    const cases: [string, Record<string, unknown>, ScreenIntent][] = [
      ["left_click", { x: 10, y: 20 }, { kind: "click", point: { x: 10, y: 20 } }],
      ["double_click", { x: 1, y: 2 }, { kind: "double_click", point: { x: 1, y: 2 } }],
      ["triple_click", { x: 3, y: 4 }, { kind: "triple_click", point: { x: 3, y: 4 } }],
      ["right_click", { x: 5, y: 6 }, { kind: "right_click", point: { x: 5, y: 6 } }],
      ["mouse_move", { x: 7, y: 8 }, { kind: "move", point: { x: 7, y: 8 } }],
      [
        "left_click_drag",
        { start_x: 9, start_y: 10, end_x: 11, end_y: 12 },
        { kind: "drag", point: { x: 9, y: 10 } },
      ],
      ["left_mouse_down", { x: 13, y: 14 }, { kind: "mouse_down", point: { x: 13, y: 14 } }],
      ["left_mouse_up", {}, { kind: "mouse_up" }],
      ["type", { text: "hello" }, { kind: "type" }],
      ["type_secret", { entry: "amazon-login", field: "password" }, { kind: "secret" }],
      ["key", { keys: "ctrl+c" }, { kind: "key" }],
      [
        "scroll",
        { x: 15, y: 16, direction: "down", amount: 3 },
        { kind: "scroll", point: { x: 15, y: 16 } },
      ],
      ["cursor_position", {}, { kind: "cursor" }],
      ["wait", { ms: 250 }, { kind: "wait" }],
    ];
    for (const [kind, fields, expected] of cases) {
      expect(screenIntentOf("screen_act", null, act(kind, fields)), kind).toEqual(expected);
      // An absent server is a built-in tool too.
      expect(screenIntentOf("screen_act", undefined, act(kind, fields)), kind).toEqual(expected);
    }
    expect(screenIntentOf("screenshot", null, {})).toEqual({ kind: "screenshot" });
    expect(screenIntentOf("screenshot", undefined, undefined)).toEqual({ kind: "screenshot" });
  });

  it("names only the first action of a batch", () => {
    const batch = {
      actions: [
        { kind: "left_click", x: 10, y: 20 },
        { kind: "mouse_move", x: 30, y: 40 },
      ],
    };
    expect(screenIntentOf("screen_act", null, batch)).toEqual({
      kind: "click",
      point: { x: 10, y: 20 },
    });
    expect(
      screenIntentOf("screen_act", null, {
        actions: [
          { kind: "type", text: "hello" },
          { kind: "left_click", x: 1, y: 2 },
        ],
      }),
    ).toEqual({ kind: "type" });
  });

  it("anchors a drag at its start and points at the pointer for move and scroll", () => {
    expect(
      screenIntentOf("screen_act", null, {
        actions: [
          {
            kind: "left_click_drag",
            x: 99,
            y: 99,
            start_x: 1,
            start_y: 2,
            end_x: 3,
            end_y: 4,
          },
        ],
      }),
    ).toEqual({ kind: "drag", point: { x: 1, y: 2 } });
    expect(screenIntentOf("screen_act", null, act("mouse_move", { x: 5, y: 6 }))).toEqual({
      kind: "move",
      point: { x: 5, y: 6 },
    });
    expect(
      screenIntentOf("screen_act", null, act("scroll", { x: 7, y: 8, direction: "up", amount: 2 })),
    ).toEqual({ kind: "scroll", point: { x: 7, y: 8 } });
  });

  it("names a kind without a point when its coordinates are not finite non-negative numbers", () => {
    for (const fields of [
      {},
      { x: 1 },
      { y: 2 },
      { x: -1, y: 2 },
      { x: 1, y: -2 },
      { x: "1", y: 2 },
      { x: 1, y: "2" },
      { x: Number.NaN, y: 2 },
      { x: 1, y: Number.POSITIVE_INFINITY },
    ]) {
      expect(
        screenIntentOf("screen_act", null, act("left_click", fields)),
        JSON.stringify(fields),
      ).toEqual({ kind: "click" });
    }
    expect(screenIntentOf("screen_act", null, act("left_click", { x: 0, y: 0 }))).toEqual({
      kind: "click",
      point: { x: 0, y: 0 },
    });
    // A drag with a broken start names the kind only.
    expect(
      screenIntentOf("screen_act", null, act("left_click_drag", { start_x: 1, start_y: -1 })),
    ).toEqual({ kind: "drag" });
    // An action with no pointer point ignores x and y even when it carries them.
    expect(screenIntentOf("screen_act", null, act("left_mouse_up", { x: 4, y: 5 }))).toEqual({
      kind: "mouse_up",
    });
  });

  it("never copies typed text, key chords, Vault entries, or field keys into the intent", () => {
    const secret = screenIntentOf(
      "screen_act",
      null,
      act("type_secret", {
        entry: "amazon-login",
        field: "password",
        text: "hunter2",
        keys: "ctrl+c",
        x: 1,
        y: 2,
      }),
    );
    expect(secret).toEqual({ kind: "secret" });
    expect(Object.keys(secret ?? {})).toEqual(["kind"]);
    const typed = screenIntentOf("screen_act", null, act("type", { text: "hunter2" }));
    expect(typed).toEqual({ kind: "type" });
    const keyed = screenIntentOf("screen_act", null, act("key", { keys: "ctrl+c" }));
    expect(keyed).toEqual({ kind: "key" });
    const clicked = screenIntentOf(
      "screen_act",
      null,
      act("left_click", { x: 1, y: 2, text: "hunter2", entry: "amazon-login", field: "password" }),
    );
    expect(clicked).toEqual({ kind: "click", point: { x: 1, y: 2 } });
    expect(Object.keys(clicked ?? {})).toEqual(["kind", "point"]);
    const serialized = JSON.stringify([secret, typed, keyed, clicked]);
    for (const forbidden of ["hunter2", "amazon-login", "password", "ctrl+c"]) {
      expect(serialized).not.toContain(forbidden);
    }
  });

  it("returns null for other tools, external servers, and malformed arguments", () => {
    expect(screenIntentOf("shell", null, { command: "ls" })).toBeNull();
    expect(
      screenIntentOf("screen_act", "mcp-server", act("left_click", { x: 1, y: 2 })),
    ).toBeNull();
    expect(screenIntentOf("screenshot", "mcp-server", {})).toBeNull();
    for (const args of [
      undefined,
      null,
      [],
      "text",
      42,
      {},
      { actions: null },
      { actions: "left_click" },
      { actions: [] },
      { actions: [null] },
      { actions: [[]] },
      { actions: [{ kind: 42 }] },
      { actions: [{ kind: "future_action" }] },
      { actions: [{ kind: "constructor" }] },
    ]) {
      expect(screenIntentOf("screen_act", null, args), JSON.stringify(args)).toBeNull();
    }
  });

  it("reads a valid first action even when a later one is malformed", () => {
    expect(
      screenIntentOf("screen_act", null, {
        actions: [{ kind: "left_click", x: 1, y: 2 }, { kind: "future_action" }, null],
        observe: true,
      }),
    ).toEqual({ kind: "click", point: { x: 1, y: 2 } });
    expect(
      screenIntentOf("screen_act", null, {
        actions: [{ kind: "future_action" }, { kind: "left_click", x: 1, y: 2 }],
      }),
    ).toBeNull();
  });
});

describe("latestScreenIntent", () => {
  it("returns the latest running screen intent on the shown Computer", () => {
    const activities = [
      activity("r1", [
        action({
          action: "a1",
          computer: "c1",
          screen: { kind: "click", point: { x: 1, y: 2 } },
        }),
        action({
          action: "a2",
          computer: "c2",
          screen: { kind: "move", point: { x: 3, y: 4 } },
        }),
      ]),
    ];
    expect(latestScreenIntent(activities, "c1")).toEqual({
      kind: "click",
      point: { x: 1, y: 2 },
    });
    expect(latestScreenIntent(activities, "c2")).toEqual({
      kind: "move",
      point: { x: 3, y: 4 },
    });
    expect(latestScreenIntent(activities, "c3")).toBeNull();
  });

  it("ignores actions that are not running", () => {
    const activities = [
      activity("r1", [
        action({ action: "a1", screen: { kind: "click", point: { x: 1, y: 2 } } }),
        action({ action: "a2", status: "succeeded", screen: { kind: "move" } }),
        action({ action: "a3", status: "failed", screen: { kind: "drag" } }),
        action({ action: "a4", status: "unknown", screen: { kind: "key" } }),
      ]),
    ];
    expect(latestScreenIntent(activities, "c1")).toEqual({
      kind: "click",
      point: { x: 1, y: 2 },
    });
    expect(
      latestScreenIntent(
        [activity("r1", [action({ action: "a2", status: "succeeded", screen: { kind: "move" } })])],
        "c1",
      ),
    ).toBeNull();
    // A running action with no screen intent is not a screen gesture.
    expect(latestScreenIntent([activity("r1", [action({ action: "a1" })])], "c1")).toBeNull();
  });

  it("handles group activities and picks the newest matching running action", () => {
    const activities = [
      activity(
        "r1",
        [
          action({
            action: "a1",
            computer: "c1",
            screen: { kind: "click", point: { x: 1, y: 1 } },
          }),
        ],
        "bot-1",
      ),
      activity(
        "r2",
        [
          action({
            action: "a2",
            computer: "c1",
            screen: { kind: "scroll", point: { x: 2, y: 2 } },
          }),
        ],
        "bot-2",
      ),
    ];
    expect(latestScreenIntent(activities, "c1")).toEqual({
      kind: "scroll",
      point: { x: 2, y: 2 },
    });
    // The newer activity has no running screen action on the shown Computer,
    // so the older activity's still-running one is the current gesture.
    const fallback = [
      activity("r1", [
        action({
          action: "a1",
          computer: "c1",
          screen: { kind: "click", point: { x: 1, y: 1 } },
        }),
      ]),
      activity("r2", [
        action({ action: "a2", computer: "c1", status: "succeeded", screen: { kind: "move" } }),
        action({ action: "a3", computer: "c2", screen: { kind: "key" } }),
      ]),
    ];
    expect(latestScreenIntent(fallback, "c1")).toEqual({
      kind: "click",
      point: { x: 1, y: 1 },
    });
  });

  it("matches Home actions only for the shown Bot and named Computers only for themselves", () => {
    // The Space records every screen action on a Bot's Home Computer with
    // `computer: null`; the Bot whose screen is open supplies the Home.
    const home = [
      activity("r1", [
        action({ action: "a1", computer: null, screen: { kind: "click", point: { x: 4, y: 5 } } }),
      ]),
    ];
    expect(latestScreenIntent(home, "p5", "bot-1")).toEqual({
      kind: "click",
      point: { x: 4, y: 5 },
    });
    // Without the Bot context a Home action cannot prove it belongs here.
    expect(latestScreenIntent(home, "p5")).toBeNull();
    expect(latestScreenIntent(home, null, "bot-1")).toEqual({
      kind: "click",
      point: { x: 4, y: 5 },
    });

    // An action with a Computer matches only that Computer, whatever the Bot.
    const named = [
      activity("r1", [action({ action: "a1", computer: "c2", screen: { kind: "move" } })]),
    ];
    expect(latestScreenIntent(named, "c1", "bot-1")).toBeNull();
    expect(latestScreenIntent(named, "c2", "bot-1")).toEqual({ kind: "move" });
    expect(latestScreenIntent(named, "c2")).toEqual({ kind: "move" });

    // A Group's other Bot's Home action never crosses onto this Bot's screen...
    const otherBot = [
      activity("r1", [action({ action: "a1", computer: null, screen: { kind: "drag" } })], "bot-2"),
    ];
    expect(latestScreenIntent(otherBot, "p5", "bot-1")).toBeNull();
    expect(latestScreenIntent(otherBot, "p5", "bot-2")).toEqual({ kind: "drag" });
    // ...and a newer other-Bot action does not hide the shown Bot's older one.
    const group = [
      activity(
        "r1",
        [
          action({
            action: "a1",
            computer: null,
            screen: { kind: "click", point: { x: 1, y: 1 } },
          }),
        ],
        "bot-1",
      ),
      activity(
        "r2",
        [action({ action: "a2", computer: null, screen: { kind: "move", point: { x: 2, y: 2 } } })],
        "bot-2",
      ),
    ];
    expect(latestScreenIntent(group, "p5", "bot-1")).toEqual({
      kind: "click",
      point: { x: 1, y: 1 },
    });
    expect(latestScreenIntent(group, "p5", "bot-2")).toEqual({
      kind: "move",
      point: { x: 2, y: 2 },
    });

    // An old record action with no computer field is Home too, and an old
    // activity with no Bot belongs to the shown Bot's Home.
    const old = [
      activity("r1", [action({ action: "a1", computer: undefined, screen: { kind: "key" } })]),
    ];
    expect(latestScreenIntent(old, "p5", "bot-1")).toEqual({ kind: "key" });
    expect(latestScreenIntent(old, "p5")).toBeNull();
  });

  it("returns null without activities", () => {
    expect(latestScreenIntent(undefined, "c1")).toBeNull();
    expect(latestScreenIntent([], "c1")).toBeNull();
    expect(latestScreenIntent([activity("r1", [])], null)).toBeNull();
  });

  it("does not name an action left running by a failed or stopped activity", () => {
    const running = activity("r1", [
      action({ action: "a1", screen: { kind: "click", point: { x: 1, y: 1 } } }),
    ]);
    expect(latestScreenIntent([running], "c1")).toEqual({
      kind: "click",
      point: { x: 1, y: 1 },
    });
    // The record can finish a failed Run without an ActionFinished, and the
    // failed row keeps the action as it was. It must not keep the ring alive.
    expect(latestScreenIntent([{ ...running, error: "the Provider failed" }], "c1")).toBeNull();
    expect(latestScreenIntent([{ ...running, error: null, failed: true }], "c1")).toBeNull();
    expect(latestScreenIntent([{ ...running, error: null, stopped: true }], "c1")).toBeNull();
    // A terminal newer row does not hide an older still-running one.
    expect(
      latestScreenIntent([running, { ...running, run: "r2", error: "the Provider failed" }], "c1"),
    ).toEqual({ kind: "click", point: { x: 1, y: 1 } });
  });
});
