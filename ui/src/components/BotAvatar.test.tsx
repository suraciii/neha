import { cleanup, render } from "@solidjs/testing-library";
import { afterEach, describe, expect, it } from "vitest";

import BotAvatar, { BOT_COLOURS, BOT_EYES, BOT_SHAPES, type BotState } from "./BotAvatar";

afterEach(cleanup);

const STATES: BotState[] = ["idle", "working", "waiting", "blocked", "thinking", "done", "unread"];
const SIZES = ["sm", "md", "lg"] as const;

// A deterministic corpus: the hash never sees a clock or a random seed.
const NAMES = Array.from({ length: 200 }, (_, index) => `Bot ${index}`);

type Picture = {
  shape: string;
  colour: string;
  eyes: string;
  classes: string;
};

// The picture is read from the DOM alone: a component that drew one shape for
// every name, or dropped an eye model, has to fail these tests.
function draw(name: string, state?: BotState, size?: (typeof SIZES)[number]): Picture {
  const view = render(() => <BotAvatar name={name} state={state} size={size} />);
  const root = view.container.querySelector(".bav");
  if (!root) throw new Error("the picture did not render");
  const classes = root.getAttribute("class") ?? "";
  const drawn = Array.from(root.classList);
  const shape = drawn.find((name) => name.startsWith("bav-shape--"));
  const colour = drawn.find((name) => name.startsWith("bav-c--"));
  const eyes = root.querySelector(".bav__eyes")?.getAttribute("data-eyes");
  if (!shape) throw new Error("the picture drew no shape");
  if (!colour) throw new Error("the picture drew no colour");
  if (!eyes) throw new Error("the picture drew no eyes");
  return {
    shape: shape.slice("bav-shape--".length),
    colour: colour.slice("bav-c--".length),
    eyes,
    classes,
  };
}

describe("BotAvatar", () => {
  it("draws the same picture for the same name, eyes included", () => {
    for (const name of ["Ada", "Scout", "Quill"]) {
      const first = draw(name);
      const second = draw(name);

      expect(first.classes).toBe(second.classes);
      expect(first.shape).toBe(second.shape);
      expect(first.colour).toBe(second.colour);
      expect(first.eyes).toBe(second.eyes);
      expect(first.shape).toBeTruthy();
      expect(first.colour).toBeTruthy();
    }
  });

  it("spreads a corpus over every shape, every colour, and every eye pair", () => {
    const shapes = new Set<string>();
    const colours = new Set<string>();
    const eyes = new Map<string, number>();
    for (const name of NAMES) {
      const picture = draw(name);
      shapes.add(picture.shape);
      colours.add(picture.colour);
      eyes.set(picture.eyes, (eyes.get(picture.eyes) ?? 0) + 1);
    }

    expect(shapes.size).toBe(BOT_SHAPES.length);
    expect(colours.size).toBe(BOT_COLOURS.length);
    expect([...eyes.keys()].sort()).toEqual([...BOT_EYES].sort());
    for (const pair of BOT_EYES) expect(eyes.get(pair) ?? 0).toBeGreaterThan(40);
  });

  it("collides only rarely across a corpus", () => {
    const pictures = NAMES.map((name) => draw(name));
    const identities = pictures.map(
      (picture) => `${picture.shape}/${picture.colour}/${picture.eyes}`,
    );
    const unique = new Set(identities);
    let shared = 0;
    let pairs = 0;
    for (let left = 0; left < identities.length; left += 1) {
      for (let right = left + 1; right < identities.length; right += 1) {
        pairs += 1;
        if (identities[left] === identities[right]) shared += 1;
      }
    }

    // 26 x 11 x 3 pictures against a Space of around 50 Bots: a collision is
    // possible, and the rate stays far below the one the old initials had.
    expect(unique.size).toBeGreaterThan(175);
    expect(shared / pairs).toBeLessThan(0.01);
  });

  it("draws from the declared shapes, colours, and eyes, and from nothing else", () => {
    expect(BOT_SHAPES).toHaveLength(26);
    expect(BOT_COLOURS).toHaveLength(11);
    expect(BOT_EYES).toHaveLength(3);

    for (const name of NAMES) {
      const picture = draw(name);
      expect(BOT_SHAPES).toContain(picture.shape);
      expect(BOT_COLOURS).toContain(picture.colour);
      expect(BOT_EYES).toContain(picture.eyes);
    }
  });

  it("marks its state, and dots only the states that need the User", () => {
    for (const state of STATES) {
      const view = render(() => <BotAvatar name="Ada" state={state} />);
      const root = view.container.querySelector(".bav");
      if (!root) throw new Error("the picture did not render");

      expect(root.classList.contains(`bav--${state}`)).toBe(true);
      const dot = root.querySelector(".bav__dot");
      if (state === "waiting" || state === "unread") {
        expect(dot).toBeTruthy();
      } else {
        expect(dot).toBeNull();
      }
      cleanup();
    }
  });

  it("carries the size and the state modifiers", () => {
    for (const size of SIZES) {
      const view = render(() => <BotAvatar name="Ada" state="working" size={size} />);
      const root = view.container.querySelector(".bav");
      if (!root) throw new Error("the picture did not render");

      expect(root.classList.contains(`bav--${size}`)).toBe(true);
      expect(root.classList.contains("bav--working")).toBe(true);
      cleanup();
    }
  });

  it("keeps the eyes in their own layer above the shape", () => {
    const view = render(() => <BotAvatar name="Ada" />);
    const root = view.container.querySelector(".bav");
    const eyes = view.container.querySelector(".bav__eyes");
    const shape = view.container.querySelector(".bav__shape");

    expect(root?.firstElementChild).toBe(shape);
    expect(eyes?.parentElement).toBe(root);
    expect(shape?.contains(eyes as Node)).toBe(false);
    expect(eyes?.querySelectorAll("i")).toHaveLength(2);
  });

  it("stays out of the reader's way, because the name stands beside it", () => {
    const view = render(() => <BotAvatar name="Ada" state="waiting" />);
    const root = view.container.querySelector(".bav");

    expect(root?.getAttribute("aria-hidden")).toBe("true");
    expect(root?.hasAttribute("role")).toBe(false);
  });
});
