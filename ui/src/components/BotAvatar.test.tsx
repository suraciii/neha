import { cleanup, render } from "@solidjs/testing-library";
import { afterEach, describe, expect, it } from "vitest";

import BotAvatar, { BOT_COLOURS, BOT_SHAPES, type BotState } from "./BotAvatar";

afterEach(cleanup);

const STATES: BotState[] = ["idle", "working", "waiting", "blocked", "thinking", "done", "unread"];
const SIZES = ["sm", "md", "lg"] as const;

// A deterministic corpus: the hash never sees a clock or a random seed.
const NAMES = Array.from({ length: 200 }, (_, index) => `Bot ${index}`);

type Picture = {
  shape: string;
  colour: string;
  classes: string;
  eyes: string[];
};

// The picture is read from the DOM alone: a component that drew one shape for
// every name, or stopped taking the colour from the name, has to fail these
// tests.
function draw(name: string, state?: BotState, size?: (typeof SIZES)[number]): Picture {
  const view = render(() => <BotAvatar name={name} state={state} size={size} />);
  const root = view.container.querySelector(".bav");
  if (!root) throw new Error("the picture did not render");
  const drawn = Array.from(root.classList);
  const shape = drawn.find((name) => name.startsWith("bav-shape--"));
  const colour = drawn.find((name) => name.startsWith("bav-c--"));
  if (!shape) throw new Error("the picture drew no shape");
  if (!colour) throw new Error("the picture drew no colour");
  const eyes = Array.from(root.querySelectorAll(".bav__eye")).map(
    (eye) => eye.getAttribute("transform") ?? "",
  );
  return {
    shape: shape.slice("bav-shape--".length),
    colour: colour.slice("bav-c--".length),
    classes: root.getAttribute("class") ?? "",
    eyes,
  };
}

describe("BotAvatar", () => {
  it("draws the same picture for the same name", () => {
    for (const name of ["Ada", "Scout", "Quill"]) {
      const first = draw(name);
      const second = draw(name);

      expect(first.classes).toBe(second.classes);
      expect(first.shape).toBe(second.shape);
      expect(first.colour).toBe(second.colour);
      expect(first.shape).toBeTruthy();
      expect(first.colour).toBeTruthy();
    }
  });

  it("spreads a corpus over every shape and every colour", () => {
    const shapes = new Set<string>();
    const colours = new Set<string>();
    for (const name of NAMES) {
      const picture = draw(name);
      shapes.add(picture.shape);
      colours.add(picture.colour);
    }

    expect(shapes.size).toBe(BOT_SHAPES.length);
    expect(colours.size).toBe(BOT_COLOURS.length);
  });

  it("draws from the declared shapes and colours, and from nothing else", () => {
    expect(BOT_SHAPES).toHaveLength(8);
    expect(BOT_COLOURS).toHaveLength(11);

    for (const name of NAMES) {
      const picture = draw(name);
      expect(BOT_SHAPES).toContain(picture.shape);
      expect(BOT_COLOURS).toContain(picture.colour);
    }
  });

  it("draws the same pair of eyes for every Bot", () => {
    // The eyes are the family signature: only the shape and the colour vary.
    const first = draw("Ada").eyes;
    expect(first).toHaveLength(2);
    for (const name of NAMES) expect(draw(name).eyes).toEqual(first);
    // Both eyes are rounded strokes drawn by the component, not an image or a
    // second layer of derivation.
    const view = render(() => <BotAvatar name="Ada" />);
    const eyes = view.container.querySelectorAll(".bav__eye");
    expect(eyes).toHaveLength(2);
    for (const eye of eyes) {
      expect(eye.tagName.toLowerCase()).toBe("path");
      expect(eye.getAttribute("d")).toBeTruthy();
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

  it("keeps the eyes in their own layer, above the shape", () => {
    const view = render(() => <BotAvatar name="Ada" />);
    const art = view.container.querySelector(".bav__art");
    const shape = view.container.querySelector(".bav__shape");
    const eyes = view.container.querySelector(".bav__eyes");

    expect(art?.firstElementChild).toBe(shape);
    expect(eyes?.parentElement).toBe(art);
    expect(shape?.contains(eyes as Node)).toBe(false);
    expect(eyes?.querySelectorAll(".bav__eye")).toHaveLength(2);
  });

  it("stays out of the reader's way, because the name stands beside it", () => {
    const view = render(() => <BotAvatar name="Ada" state="waiting" />);
    const root = view.container.querySelector(".bav");
    const art = view.container.querySelector(".bav__art");

    // The picture is decoration: the row, the header, and the card beside it
    // name the Bot, so the drawing itself carries no name and no role.
    expect(root?.getAttribute("aria-hidden")).toBe("true");
    expect(root?.hasAttribute("role")).toBe(false);
    expect(art?.getAttribute("aria-hidden")).toBe("true");
    expect(root?.textContent).toBe("");
  });
});
