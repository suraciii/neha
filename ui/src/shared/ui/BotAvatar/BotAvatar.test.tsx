import { cleanup, render } from "@solidjs/testing-library";
import { afterEach, describe, expect, it } from "vitest";

import BotAvatar, {
  BOT_COLOURS,
  BOT_SHAPES,
  type BotState,
  botColour,
  botShape,
  botValue,
} from "./BotAvatar";
import { diceArt, dieValue } from "./diceArt";

afterEach(cleanup);

const STATES: BotState[] = ["idle", "working", "waiting", "blocked", "thinking", "done", "unread"];
const SIZES = ["sm", "md", "lg", "xl"] as const;
const CORPUS = Array.from({ length: 5000 }, (_, index) => `Bot ${index}`);
const PRODUCT_SHAPES = [
  "arch",
  "bean",
  "blob",
  "capsule",
  "cloud",
  "clover",
  "crystal",
  "cylinder",
  "dome",
  "egg",
  "flower",
  "gem",
  "heart",
  "hex",
  "house",
  "leaf",
  "pebble",
  "pumpkin",
  "shield",
  "sparkle",
  "square",
  "squircle",
  "star",
  "tablet",
  "teardrop",
  "wedge",
] as const;
const PRODUCT_COLOURS = [
  "black",
  "blue",
  "brown",
  "cyan",
  "gray",
  "green",
  "magenta",
  "orange",
  "red",
  "violet",
  "yellow",
] as const;

function draw(name: string, state?: BotState, size?: (typeof SIZES)[number]) {
  const view = render(() => <BotAvatar name={name} state={state} size={size} />);
  const root = view.container.querySelector(".bav");
  const art = root?.querySelector(".bav__art--dice");
  if (!root || !art) throw new Error("the d20 did not render");
  const classes = Array.from(root.classList);
  return {
    root,
    art,
    shape: classes.find((value) => value.startsWith("bav-shape--"))?.slice("bav-shape--".length),
    colour: classes.find((value) => value.startsWith("bav-c--"))?.slice("bav-c--".length),
  };
}

function artFor(value: number) {
  const host = document.createElement("div");
  host.innerHTML = diceArt(value).markup;
  return host.querySelector("svg")!;
}

// The central face's corners: the numeral anchor must stay inside the
// triangle even though the whole d20 is drawn with a -7° tilt.
function insideFace(x: number, y: number): boolean {
  const [ax, ay, bx, by, cx, cy] = [64, 26, 98, 86, 30, 86];
  const cross = (px: number, py: number, qx: number, qy: number, rx: number, ry: number) =>
    (qx - px) * (ry - py) - (qy - py) * (rx - px);
  const a = cross(ax, ay, bx, by, x, y);
  const b = cross(bx, by, cx, cy, x, y);
  const c = cross(cx, cy, ax, ay, x, y);
  return (a >= 0 && b >= 0 && c >= 0) || (a <= 0 && b <= 0 && c <= 0);
}

describe("BotAvatar", () => {
  it("keeps the product's twenty-six identity values and eleven colours in order", () => {
    expect(BOT_SHAPES).toEqual(PRODUCT_SHAPES);
    expect(BOT_COLOURS).toEqual(PRODUCT_COLOURS);
  });

  it("derives every shape, colour, and d20 result from the name, and reaches the catalogue", () => {
    const shapes = new Set<string>();
    const colours = new Set<string>();
    const values = new Set<number>();
    for (const name of CORPUS) {
      const shape = botShape(name);
      const colour = botColour(name);
      const value = botValue(name);
      shapes.add(shape);
      colours.add(colour);
      values.add(value);
    }
    expect(shapes.size).toBe(26);
    expect(colours.size).toBe(11);
    expect(values.size).toBe(20);
  });

  it("pins the derivation, so a reordered catalogue repaints every Bot", () => {
    const PINNED: [string, string, string, number][] = [
      ["Ada", "hex", "violet", 15],
      ["Budgeteer", "blob", "brown", 5],
      ["Ember", "sparkle", "blue", 19],
      ["Kite", "egg", "magenta", 2],
      ["Nova", "star", "blue", 11],
      ["Onyx", "flower", "magenta", 11],
      ["Quill", "shield", "orange", 3],
      ["Sage", "egg", "cyan", 6],
      ["Scout", "tablet", "green", 8],
    ];
    for (const [name, shape, colour, value] of PINNED) {
      expect(botShape(name), name).toBe(shape);
      expect(botColour(name), name).toBe(colour);
      expect(botValue(name), name).toBe(value);
    }
  });

  it("draws the d20 face, its numeral, and a crit only on 20", () => {
    for (let value = 1; value <= 20; value += 1) {
      const svg = artFor(value);
      expect(svg.getAttribute("data-die-value"), String(value)).toBe(String(value));
      const numeral = svg.querySelector("[data-die-numeral]");
      expect(numeral?.textContent, String(value)).toBe(String(value));
      expect(numeral?.getAttribute("font-size"), String(value)).toBe("30");
      expect(svg.querySelectorAll("[data-die-live]"), String(value)).toHaveLength(1);
      expect(svg.querySelector("img"), String(value)).toBeNull();
      expect(svg.querySelector("[data-die-face]")?.getAttribute("fill"), String(value)).toBe(
        "var(--die-ink)",
      );
      const crit = svg.querySelector("[data-die-crit]");
      expect(Boolean(crit), String(value)).toBe(value === 20);
      expect(crit?.querySelectorAll("path").length ?? 0, String(value)).toBe(value === 20 ? 3 : 0);
      const baseline = value >= 10 ? 77 : 78;
      expect(insideFace(64, baseline), String(value)).toBe(true);
    }
    expect(dieValue(undefined, 4)).toBe(4);
    expect(dieValue(0, 4)).toBe(4);
    expect(dieValue(21, 4)).toBe(4);
    expect(dieValue(20, 4)).toBe(20);
  });

  it("renders each d20 picture independently", () => {
    const view = render(() => (
      <>
        <BotAvatar name="Ada" />
        <BotAvatar name="Ada" />
      </>
    ));
    expect(view.container.querySelectorAll(".bav__art--dice > svg")).toHaveLength(2);
  });

  it("uses a chosen colour and result over the name's derivation", () => {
    const view = render(() => <BotAvatar name="Ada" shape="star" colour="green" value={19} />);
    const root = view.container.querySelector(".bav");
    expect(root?.classList.contains("bav-shape--star")).toBe(true);
    expect(root?.classList.contains("bav-c--green")).toBe(true);
    expect(root?.classList.contains("bav-shape--hex")).toBe(false);
    expect(root?.classList.contains("bav-c--violet")).toBe(false);
    expect(view.container.querySelector("svg")?.getAttribute("data-die-value")).toBe("19");
  });

  it("runs the d20's live layer for the create preview and keeps stills static", () => {
    const still = draw("Ada");
    expect(still.art.querySelector("svg")?.getAttribute("data-die-value")).toBe("15");
    expect(still.art.querySelector("[data-die-live]")?.getAttribute("transform")).toBeNull();

    const live = render(() => <BotAvatar name="Ada" value={20} pose="front" />);
    const body = live.container.querySelector("[data-die-live]");
    expect(live.container.querySelector("svg")?.getAttribute("data-die-value")).toBe("20");
    expect(body?.getAttribute("transform")).toContain("translate(");
  });

  it("carries size and state as classes; only the states that need the User get a dot", () => {
    for (const state of STATES) {
      const view = draw("Ada", state, "sm");
      expect(view.root.classList.contains("bav--sm")).toBe(true);
      expect(view.root.classList.contains(`bav--${state}`)).toBe(true);
      const dot = view.root.querySelector(".bav__dot");
      expect(Boolean(dot)).toBe(state === "waiting" || state === "unread" || state === "blocked");
      cleanup();
    }
    for (const size of SIZES) {
      const view = draw("Ada", "idle", size);
      expect(view.root.classList.contains(`bav--${size}`)).toBe(true);
      cleanup();
    }
  });

  it("stays out of the reader's way, because the name stands beside it", () => {
    const view = draw("Ada", "waiting");
    expect(view.root.getAttribute("aria-hidden")).toBe("true");
    expect(view.root.hasAttribute("role")).toBe(false);
    expect(view.art.getAttribute("aria-hidden")).toBe("true");
  });
});
