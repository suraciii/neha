import { cleanup, render } from "@solidjs/testing-library";
import { afterEach, describe, expect, it } from "vitest";

import type { BotPicture } from "@/shared/api";
import BotAvatar, {
  type AnyAvatarEngine,
  AVATAR_ENGINES,
  BOT_COLOURS,
  type BotState,
  botColour,
  botValue,
  describePicture,
  diceArt,
  dieValue,
  resolvePicture,
} from "./index";

afterEach(cleanup);

const STATES: BotState[] = ["idle", "working", "waiting", "blocked", "thinking", "done", "unread"];
const SIZES = ["sm", "md", "lg", "xl"] as const;
const CORPUS = Array.from({ length: 5000 }, (_, index) => `Bot ${index}`);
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

function draw(
  name: string,
  state?: BotState,
  size?: (typeof SIZES)[number],
  picture?: BotPicture | null,
) {
  const view = render(() => <BotAvatar name={name} picture={picture} state={state} size={size} />);
  const root = view.container.querySelector(".bav");
  const art = root?.querySelector(".bav__art");
  if (!root || !art) throw new Error("the avatar did not render");
  const classes = Array.from(root.classList);
  return {
    root,
    art,
    engine: root.getAttribute("data-avatar-engine"),
    colour: classes.find((value) => value.startsWith("bav-c--"))?.slice("bav-c--".length),
  };
}

function artFor(value: number) {
  const host = document.createElement("div");
  host.innerHTML = diceArt(value).markup;
  return host.querySelector("svg")!;
}

function facePoints(svg: SVGSVGElement): [number, number][] {
  const d = svg.querySelector("[data-die-face]")?.getAttribute("d") ?? "";
  const numbers = (d.match(/-?\d+(?:\.\d+)?/g) ?? []).map(Number);
  return Array.from({ length: numbers.length / 2 }, (_, index) => [
    numbers[index * 2]!,
    numbers[index * 2 + 1]!,
  ]);
}

function insideFace(svg: SVGSVGElement, x: number, y: number): boolean {
  const points = facePoints(svg);
  if (points.length < 3) return false;
  const [a, b, c] = points as [[number, number], [number, number], [number, number]];
  const cross = (px: number, py: number, qx: number, qy: number, rx: number, ry: number) =>
    (qx - px) * (ry - py) - (qy - py) * (rx - px);
  const values = [
    cross(a[0], a[1], b[0], b[1], x, y),
    cross(b[0], b[1], c[0], c[1], x, y),
    cross(c[0], c[1], a[0], a[1], x, y),
  ];
  return values.every((value) => value >= 0) || values.every((value) => value <= 0);
}

describe("BotAvatar", () => {
  it("keeps the product's eleven colours in catalogue order", () => {
    expect(BOT_COLOURS).toEqual(PRODUCT_COLOURS);
  });

  it("derives every colour and d20 result from the name, and reaches the catalogue", () => {
    const colours = new Set<string>();
    const values = new Set<number>();
    for (const name of CORPUS) {
      colours.add(botColour(name));
      values.add(botValue(name));
    }
    expect(colours.size).toBe(11);
    expect(values.size).toBe(20);
  });

  it("satisfies the engine contract for every registered avatar engine", () => {
    expect(AVATAR_ENGINES.length).toBeGreaterThanOrEqual(1);
    for (const engine of AVATAR_ENGINES) {
      const derivedA = engine.derive("Scout");
      const derivedB = engine.derive("Scout");
      expect(derivedA).toEqual(derivedB);
      expect(engine.isValid(derivedA)).toBe(true);

      const generated = engine.random({ colour: "cyan", name: "Scout" });
      expect(engine.isValid(generated)).toBe(true);
      expect(engine.describe(generated).length).toBeGreaterThan(0);

      for (const size of SIZES) {
        const view = render(() => <BotAvatar name="Scout" picture={generated} size={size} />);
        expect(view.container.querySelector(".bav")?.getAttribute("data-avatar-engine")).toBe(
          engine.id,
        );
        cleanup();
      }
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
      expect(facePoints(svg).length, String(value)).toBe(3);
      const anchorX = Number(numeral?.getAttribute("x"));
      const anchorY = Number(numeral?.getAttribute("y"));
      expect(insideFace(svg, anchorX, anchorY), String(value)).toBe(true);
    }
    expect(dieValue(undefined, 4)).toBe(4);
    expect(dieValue(0, 4)).toBe(4);
    expect(dieValue(21, 4)).toBe(4);
    expect(dieValue(20, 4)).toBe(20);
  });

  it("renders each picture independently", () => {
    const view = render(() => (
      <>
        <BotAvatar name="Ada" />
        <BotAvatar name="Ada" />
      </>
    ));
    expect(view.container.querySelectorAll(".bav__art--dice > svg")).toHaveLength(2);
  });

  it("uses a chosen picture over the name's derivation", () => {
    const view = render(() => (
      <BotAvatar name="Ada" picture={{ engine: "dice", colour: "green", value: 19 }} />
    ));
    const root = view.container.querySelector(".bav");
    expect(root?.getAttribute("data-avatar-engine")).toBe("dice");
    expect(root?.classList.contains("bav-c--green")).toBe(true);
    expect(view.container.querySelector("svg")?.getAttribute("data-die-value")).toBe("19");
  });

  it("falls back safely to the default engine when given an unknown engine or invalid data", () => {
    const unknown = { engine: "future_series", colour: "cyan", seed: 42 } as unknown as BotPicture;
    const resolved = resolvePicture(unknown, "Ada");
    expect(resolved.engine.id).toBe("dice");
    expect(resolved.picture).toEqual({
      engine: "dice",
      colour: "cyan",
      value: botValue("Ada"),
    });

    const view = render(() => <BotAvatar name="Ada" picture={unknown} />);
    const root = view.container.querySelector(".bav");
    expect(root?.getAttribute("data-avatar-engine")).toBe("dice");
    expect(root?.classList.contains("bav-c--cyan")).toBe(true);
    expect(describePicture(unknown, "Ada")).toContain(String(botValue("Ada")));
  });

  it("dispatches custom registered engines without changing the shell", () => {
    type CustomPicture = { engine: "custom"; colour: "blue"; glyph: string };
    const customEngine: AnyAvatarEngine = {
      id: "custom" as BotPicture["engine"],
      labelKey: "bot.picture.engine.dice",
      isValid: (picture): picture is BotPicture =>
        picture != null &&
        typeof picture === "object" &&
        (picture as Record<string, unknown>).engine === "custom",
      derive: () => ({ engine: "custom", colour: "blue", glyph: "G" }) as unknown as BotPicture,
      random: () => ({ engine: "custom", colour: "blue", glyph: "G" }) as unknown as BotPicture,
      adaptFrom: () => ({ engine: "custom", colour: "blue", glyph: "G" }) as unknown as BotPicture,
      describe: (picture) => `Custom ${(picture as unknown as CustomPicture).glyph}`,
      Render: (props) => (
        <div
          class="bav__art bav__art--custom"
          data-custom-glyph={(props.picture as unknown as CustomPicture).glyph}
        />
      ),
      Controls: () => <div />,
    };

    const customPicture = { engine: "custom", colour: "blue", glyph: "X" } as unknown as BotPicture;
    const view = render(() => (
      <BotAvatar
        name="Scout"
        picture={customPicture}
        state="waiting"
        engines={[...AVATAR_ENGINES, customEngine]}
      />
    ));
    const root = view.container.querySelector(".bav");
    expect(root?.getAttribute("data-avatar-engine")).toBe("custom");
    expect(root?.classList.contains("bav-c--blue")).toBe(true);
    expect(root?.querySelector(".bav__art--custom")?.getAttribute("data-custom-glyph")).toBe("X");
    expect(root?.querySelector(".bav__dot")).toBeTruthy();
  });

  it("runs the d20's live layer for the front preview and keeps stills static", () => {
    const still = draw("Ada");
    expect(still.art.querySelector("svg")?.getAttribute("data-die-value")).toBe(
      String(botValue("Ada")),
    );
    expect(still.art.querySelector("[data-die-live]")?.getAttribute("transform")).toBeNull();

    const live = render(() => (
      <BotAvatar
        name="Ada"
        picture={{ engine: "dice", colour: "violet", value: 20 }}
        pose="front"
      />
    ));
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
