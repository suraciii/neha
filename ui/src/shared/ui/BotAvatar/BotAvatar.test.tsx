import { cleanup, render } from "@solidjs/testing-library";
import { afterEach, describe, expect, it } from "vitest";

import BotAvatar, {
  BOT_COLOURS,
  BOT_SHAPES,
  type BotState,
  botColour,
  botShape,
} from "./BotAvatar";
import { CAT_LOOKS, catArt, catLook } from "./catArt";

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
  const art = root?.querySelector(".bav__art--cat");
  if (!root || !art) throw new Error("the cat did not render");
  const classes = Array.from(root.classList);
  return {
    root,
    art,
    shape: classes.find((value) => value.startsWith("bav-shape--"))?.slice("bav-shape--".length),
    colour: classes.find((value) => value.startsWith("bav-c--"))?.slice("bav-c--".length),
  };
}

describe("BotAvatar", () => {
  it("keeps the product's twenty-six identity values and eleven colours in order", () => {
    expect(BOT_SHAPES).toEqual(PRODUCT_SHAPES);
    expect(BOT_COLOURS).toEqual(PRODUCT_COLOURS);
  });

  it("derives every shape and colour from the name, and reaches the whole catalogue", () => {
    const shapes = new Set<string>();
    const colours = new Set<string>();
    const pictures = new Set<string>();
    for (const name of CORPUS) {
      const shape = botShape(name);
      const colour = botColour(name);
      shapes.add(shape);
      colours.add(colour);
      pictures.add(`${shape}/${colour}`);
    }
    expect(shapes.size).toBe(26);
    expect(colours.size).toBe(11);
    expect(pictures.size).toBe(26 * 11);
  });

  it("pins the derivation, so a reordered catalogue repaints every Bot", () => {
    const PINNED: [string, string, string][] = [
      ["Ada", "hex", "violet"],
      ["Budgeteer", "blob", "brown"],
      ["Ember", "sparkle", "blue"],
      ["Kite", "egg", "magenta"],
      ["Nova", "star", "blue"],
      ["Onyx", "flower", "magenta"],
      ["Quill", "shield", "orange"],
      ["Sage", "egg", "cyan"],
      ["Scout", "tablet", "green"],
    ];
    for (const [name, shape, colour] of PINNED) {
      expect(botShape(name), name).toBe(shape);
      expect(botColour(name), name).toBe(colour);
    }
  });

  it("draws a cat head with two eyes for every shape", () => {
    const looks = new Set<string>();
    for (const shape of BOT_SHAPES) {
      const art = catArt(shape);
      const host = document.createElement("div");
      host.innerHTML = art.markup;
      const svg = host.querySelector("svg");
      expect(svg?.getAttribute("data-cat-shape"), shape).toBe(shape);
      expect(svg?.querySelector("[data-cat-head]"), shape).toBeTruthy();
      expect(svg?.querySelectorAll("[data-cat-eye]"), shape).toHaveLength(2);
      expect(svg?.querySelector("img"), shape).toBeNull();
      looks.add(catLook(shape).key);
    }
    expect(CAT_LOOKS).toHaveLength(13);
    expect(looks.size).toBe(13);
  });

  it("renders each cat picture independently", () => {
    const view = render(() => (
      <>
        <BotAvatar name="Ada" />
        <BotAvatar name="Ada" />
      </>
    ));
    expect(view.container.querySelectorAll(".bav__art--cat > svg")).toHaveLength(2);
  });

  it("uses a chosen cat face and colour over the name's derivation", () => {
    const view = render(() => <BotAvatar name="Ada" shape="star" colour="green" />);
    const root = view.container.querySelector(".bav");
    expect(root?.classList.contains("bav-shape--star")).toBe(true);
    expect(root?.classList.contains("bav-c--green")).toBe(true);
    expect(root?.classList.contains("bav-shape--hex")).toBe(false);
    expect(root?.classList.contains("bav-c--violet")).toBe(false);
    expect(
      view.container.querySelector("svg[data-cat-shape]")?.getAttribute("data-cat-shape"),
    ).toBe("star");
  });

  it("runs the cat's live layer for the create preview and keeps stills static", () => {
    const still = draw("Ada");
    expect(still.art.querySelector("[data-cat-body]")?.getAttribute("transform")).toBe("");

    const live = render(() => (
      <BotAvatar name="Ada" shape="sparkle" colour="violet" pose="front" />
    ));
    const body = live.container.querySelector("[data-cat-body]");
    const svg = live.container.querySelector("svg");
    expect(svg?.getAttribute("data-cat-shape")).toBe("sparkle");
    expect(svg?.querySelectorAll("[data-cat-eye]")).toHaveLength(2);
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
    expect(view.root.textContent).toBe("");
  });
});
