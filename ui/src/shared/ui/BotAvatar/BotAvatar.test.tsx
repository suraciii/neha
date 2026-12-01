import { cleanup, render } from "@solidjs/testing-library";
import { afterEach, describe, expect, it } from "vitest";
import { BOT_ART } from "./avatarArt";
import BotAvatar, {
  BOT_COLOURS,
  BOT_SHAPES,
  type BotState,
  botColour,
  botShape,
} from "./BotAvatar";
import { liveArt } from "./liveArt";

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
];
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
];

function draw(name: string, state?: BotState, size?: (typeof SIZES)[number]) {
  const view = render(() => <BotAvatar name={name} state={state} size={size} />);
  const root = view.container.querySelector(".bav");
  const art = root?.querySelector(".bav__art");
  if (!root || !art) throw new Error("the picture did not render");
  const classes = Array.from(root.classList);
  return {
    root,
    art,
    shape: classes.find((value) => value.startsWith("bav-shape--"))?.slice("bav-shape--".length),
    colour: classes.find((value) => value.startsWith("bav-c--"))?.slice("bav-c--".length),
    classes: root.getAttribute("class") ?? "",
  };
}

describe("BotAvatar", () => {
  it("keeps the product's twenty-six shapes and eleven colours in order", () => {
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

  it("renders the extracted desktop art, one distinct still per shape", () => {
    const seen = new Set<string>();
    for (const name of CORPUS) {
      const shape = botShape(name);
      if (seen.has(shape)) continue;
      const view = draw(name);
      const svg = view.art.querySelector("svg");
      expect(svg, `${shape} has an SVG`).toBeTruthy();
      expect(svg?.getAttribute("viewBox"), `${shape} has a viewBox`).toBeTruthy();
      expect(svg?.querySelector("path"), `${shape} paints a body`).toBeTruthy();
      expect(view.art.innerHTML, `${shape} is not an <img>`).not.toContain("<img");
      seen.add(shape);
      cleanup();
    }
    expect(seen.size).toBe(26);
    // Compare the source art, not the rendered markup: every instance gets a
    // unique id, so two instances of one shape differ in innerHTML.
    expect(new Set(Object.values(BOT_ART)).size).toBe(26);
  });

  it("gives every picture its own mask ids, so a roster does not share the first mask", () => {
    const view = render(() => (
      <>
        <BotAvatar name="Ada" />
        <BotAvatar name="Ada" />
      </>
    ));
    const ids = Array.from(view.container.querySelectorAll("[id]")).map((node) => node.id);
    expect(ids.length).toBeGreaterThan(0);
    expect(new Set(ids).size).toBe(ids.length);
    expect(view.container.querySelectorAll(".bav__art > svg")).toHaveLength(2);
  });

  it("resolves every body and mask reference inside its own picture", () => {
    const view = render(() => (
      <>
        <BotAvatar name="Ada" />
        <BotAvatar name="Ada" />
      </>
    ));
    for (const art of view.container.querySelectorAll(".bav__art")) {
      const ids = new Set(Array.from(art.querySelectorAll("[id]")).map((node) => node.id));
      const refs = [
        ...Array.from(art.querySelectorAll("[href]")).map(
          (node) => node.getAttribute("href") ?? "",
        ),
        ...Array.from(art.querySelectorAll("[mask]")).map(
          (node) => node.getAttribute("mask") ?? "",
        ),
      ].flatMap((value) => [...value.matchAll(/#([^)"' ]+)/g)].map((match) => match[1]!));
      expect(refs.length).toBeGreaterThan(0);
      for (const ref of refs) expect(ids.has(ref), `${ref} resolves in its own picture`).toBe(true);
    }
  });

  it("uses a chosen picture over the name's derivation", () => {
    const view = render(() => <BotAvatar name="Ada" shape="star" colour="green" />);
    const root = view.container.querySelector(".bav");
    expect(root?.classList.contains("bav-shape--star")).toBe(true);
    expect(root?.classList.contains("bav-c--green")).toBe(true);
    expect(root?.classList.contains("bav-shape--hex")).toBe(false);
    expect(root?.classList.contains("bav-c--violet")).toBe(false);
  });

  it("has a live body for every catalogue shape", () => {
    for (const shape of BOT_SHAPES) {
      const art = liveArt(shape);
      expect(art.body.length, shape).toBeGreaterThan(0);
      expect(art.bodyWidth, shape).toBeGreaterThan(0);
      expect(art.bodyHeight, shape).toBeGreaterThan(0);
    }
    expect(liveArt("pumpkin").stems).toHaveLength(2);
  });

  it("bounds the blob from its arcs, not its radii", () => {
    const blob = liveArt("blob");
    expect(blob.center.x).toBeCloseTo(49.07, 1);
    expect(blob.center.y).toBeCloseTo(49.07, 1);
    expect(blob.bodyWidth).toBeCloseTo(58.88, 1);
  });

  it("covers every live body with its mask region", () => {
    for (const shape of BOT_SHAPES) {
      const art = liveArt(shape);
      const view = render(() => (
        <BotAvatar name="Ada" shape={shape} colour="violet" pose="front" />
      ));
      const mask = view.container.querySelector<SVGMaskElement>("svg[data-bav-live] mask");
      const x = Number(mask?.getAttribute("x") ?? 0);
      const y = Number(mask?.getAttribute("y") ?? 0);
      const width = Number(mask?.getAttribute("width") ?? 0);
      const height = Number(mask?.getAttribute("height") ?? 0);
      expect(x, shape).toBeLessThanOrEqual(art.bounds.x);
      expect(y, shape).toBeLessThanOrEqual(art.bounds.y);
      expect(x + width, shape).toBeGreaterThanOrEqual(art.bounds.x + art.bounds.width);
      expect(y + height, shape).toBeGreaterThanOrEqual(art.bounds.y + art.bounds.height);
      cleanup();
    }
  });

  it("runs the live engine for the create preview's front pose", () => {
    const view = render(() => (
      <BotAvatar name="Ada" shape="sparkle" colour="violet" pose="front" />
    ));
    const art = view.container.querySelector(".bav__art");
    const svg = art?.querySelector<SVGSVGElement>("svg[data-bav-live]");
    expect(svg?.getAttribute("data-bav-live")).toBe("sparkle");
    expect(svg?.querySelectorAll("[data-live-eye]")).toHaveLength(2);
    expect(svg?.querySelector("[data-live-body] path[fill='var(--bav-fill)']")).toBeTruthy();
    expect(svg?.querySelector("[data-live-body]")?.getAttribute("transform")).toContain(
      "translate(",
    );
    expect(art?.querySelector("g[fill='var(--bav-ground)']")).toBeNull();

    cleanup();
    const blob = render(() => <BotAvatar name="Ada" shape="blob" colour="violet" pose="front" />);
    const blobBody =
      blob.container
        .querySelector("[data-live-body] path[fill='var(--bav-fill)']")
        ?.getAttribute("d") ?? "";
    expect(blobBody.match(/M/g)?.length ?? 0).toBe(1);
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
