import { cleanup, render } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";

import type { BotPicture } from "@/shared/api";
import BotAvatar, {
  type AnyAvatarEngine,
  AVATAR_ENGINES,
  BOT_COLOURS,
  type BotState,
  botColour,
  botValue,
  CAT_COATS_IDS,
  CAT_EARS_IDS,
  catCoatsForName,
  catEarsForName,
  DICE_POSES,
  describePicture,
  diceArt,
  dieValue,
  GROKBOT_GAZES,
  GROKBOT_SHAPES,
  GUMMY_ASSETS,
  GUMMY_MATERIALS,
  grokbotArt,
  grokbotGazeForName,
  grokbotShapeForName,
  gummyMaterialForName,
  nextGrokbotLook,
  nextGummyMaterial,
  nextPixelGuildLook,
  PIXEL_GUILD_COMPANIONS,
  PIXEL_GUILD_VARIANTS,
  pixelGuildArt,
  pixelGuildCompanionForName,
  pixelGuildVariantForName,
  renderCatSvg,
  resolvePicture,
  staticCatPose,
} from "./index";

afterEach(() => {
  cleanup();
  vi.useRealTimers();
  vi.restoreAllMocks();
});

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

function artFor(value: number, compact = false) {
  const host = document.createElement("div");
  host.innerHTML = diceArt(value, { clipId: `test-die-${value}`, compact }).markup;
  return host.querySelector("svg")!;
}

describe("BotAvatar", () => {
  it("keeps the product's eleven colours in catalogue order", () => {
    expect(BOT_COLOURS).toEqual(PRODUCT_COLOURS);
  });

  it("derives every colour and d20 pose from the name, and reaches the catalogue", () => {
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

  it("draws all twenty Neha v1.0 faceted poses with white eyes and no numerals or crit stars", () => {
    expect(DICE_POSES).toHaveLength(20);
    for (let value = 1; value <= 20; value += 1) {
      const regular = artFor(value, false);
      expect(regular.getAttribute("viewBox"), String(value)).toBe("0 0 256 256");
      expect(regular.getAttribute("data-die-value"), String(value)).toBe(String(value));
      expect(regular.getAttribute("data-die-pose"), String(value)).toBe(String(value));
      expect(regular.querySelector("text"), String(value)).toBeNull();
      expect(regular.querySelector("[data-die-crit]"), String(value)).toBeNull();
      expect(regular.querySelector("img"), String(value)).toBeNull();

      const clip = regular.querySelector("clipPath");
      expect(clip?.getAttribute("id"), String(value)).toBe(`test-die-${value}`);
      expect(regular.querySelector("[data-die-body]")?.getAttribute("clip-path")).toBe(
        `url(#test-die-${value})`,
      );
      const pose = DICE_POSES[value - 1];
      if (!pose) throw new Error(`missing pose ${value}`);
      expect(regular.querySelectorAll("[data-die-body] path").length).toBe(pose.planes.length);

      const regularEyes = regular.querySelectorAll("[data-die-eyes] rect");
      expect(regularEyes).toHaveLength(2);
      expect(regularEyes[0]?.getAttribute("width")).toBe("27");
      expect(regularEyes[0]?.getAttribute("height")).toBe("48.00");

      const compact = artFor(value, true);
      const compactEyes = compact.querySelectorAll("[data-die-eyes] rect");
      expect(compactEyes).toHaveLength(2);
      expect(compactEyes[0]?.getAttribute("width")).toBe("29");
      expect(compactEyes[0]?.getAttribute("height")).toBe("50.00");
      const gazeAngle = pose.gaze[2];
      expect(compact.querySelector("[data-die-eyes]")?.getAttribute("transform")).toContain(
        `rotate(${gazeAngle * 1.375})`,
      );
    }
    expect(dieValue(undefined, 4)).toBe(4);
    expect(dieValue(0, 4)).toBe(4);
    expect(dieValue(21, 4)).toBe(4);
    expect(dieValue(20, 4)).toBe(20);
  });

  it("gives side-by-side avatars unique clipPath ids so inline SVGs never collide", () => {
    const view = render(() => (
      <>
        <BotAvatar name="Ada" picture={{ engine: "dice", colour: "red", value: 1 }} />
        <BotAvatar name="Nova" picture={{ engine: "dice", colour: "blue", value: 1 }} />
      </>
    ));
    const clipIds = Array.from(view.container.querySelectorAll("clipPath")).map((node) =>
      node.getAttribute("id"),
    );
    expect(clipIds).toHaveLength(2);
    expect(clipIds[0]).toBeTruthy();
    expect(clipIds[1]).toBeTruthy();
    expect(clipIds[0]).not.toBe(clipIds[1]);
  });

  it("uses compact eyes at 32px and below and regular eyes at 42px and above", () => {
    for (const size of ["sm", "md"] as const) {
      const view = draw("Ada", "idle", size, { engine: "dice", colour: "violet", value: 5 });
      expect(view.art.querySelector("svg")?.getAttribute("data-die-compact")).toBe("true");
      cleanup();
    }
    for (const size of ["lg", "xl"] as const) {
      const view = draw("Ada", "idle", size, { engine: "dice", colour: "violet", value: 5 });
      expect(view.art.querySelector("svg")?.getAttribute("data-die-compact")).toBeNull();
      cleanup();
    }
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
    const expectedMaterial = gummyMaterialForName("Ada");
    const resolved = resolvePicture(unknown, "Ada");
    expect(resolved.engine.id).toBe("gummy");
    expect(resolved.picture).toEqual({
      engine: "gummy",
      material: expectedMaterial,
    });

    const view = render(() => <BotAvatar name="Ada" picture={unknown} />);
    const root = view.container.querySelector(".bav");
    expect(root?.getAttribute("data-avatar-engine")).toBe("gummy");
    expect(root?.querySelector(".bav__art--gummy")?.getAttribute("data-gummy-material")).toBe(
      expectedMaterial,
    );
    expect(describePicture(unknown, "Ada").length).toBeGreaterThan(0);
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

  it("animates only on explicit roll in live preview, settles cleanly, and stays static in still mode", () => {
    const callbacks = new Map<number, FrameRequestCallback>();
    let nextFrameId = 1;
    let clock = 1000;
    vi.spyOn(performance, "now").mockImplementation(() => clock);
    vi.spyOn(window, "requestAnimationFrame").mockImplementation((cb) => {
      const id = nextFrameId++;
      callbacks.set(id, cb);
      return id;
    });
    vi.spyOn(window, "cancelAnimationFrame").mockImplementation((id) => {
      callbacks.delete(id);
    });

    const [picture, setPicture] = createSignal<BotPicture>({
      engine: "dice",
      colour: "violet",
      value: 2,
    });
    const stillView = render(() => <BotAvatar name="Ada" picture={picture()} pose="still" />);
    const liveView = render(() => (
      <BotAvatar name="Ada" picture={picture()} size="xl" pose="front" />
    ));

    // Initial mount never starts an idle loop.
    expect(callbacks.size).toBe(0);
    expect(liveView.container.querySelector("svg")?.getAttribute("data-die-rolling")).toBeNull();

    // Changing colour never triggers a roll animation.
    flush(() => setPicture({ engine: "dice", colour: "green", value: 2 }));
    expect(callbacks.size).toBe(0);

    // Changing value triggers the 760ms roll in live mode while still stays static.
    flush(() => setPicture({ engine: "dice", colour: "green", value: 18 }));
    expect(stillView.container.querySelector("svg")?.getAttribute("data-die-rolling")).toBeNull();
    expect(stillView.container.querySelector("svg")?.getAttribute("data-die-pose")).toBe("18");
    expect(liveView.container.querySelector("svg")?.getAttribute("data-die-rolling")).toBe("true");
    expect(liveView.container.querySelector("svg")?.getAttribute("data-die-value")).toBe("18");
    expect(callbacks.size).toBeGreaterThan(0);

    // Mid-roll frame rotates the body.
    clock = 1380;
    for (const cb of [...callbacks.values()]) {
      callbacks.clear();
      cb(clock);
    }
    expect(
      liveView.container.querySelector("[data-die-body]")?.getAttribute("transform"),
    ).toContain("rotate(");

    // Reaching 760ms settles onto the persisted pose and stops the ticker.
    clock = 1800;
    for (const cb of [...callbacks.values()]) {
      callbacks.clear();
      cb(clock);
    }
    expect(liveView.container.querySelector("svg")?.getAttribute("data-die-rolling")).toBeNull();
    expect(liveView.container.querySelector("svg")?.getAttribute("data-die-pose")).toBe("18");
    expect(callbacks.size).toBe(0);
  });

  it("settles immediately on roll when prefers-reduced-motion is enabled", () => {
    const previous = Object.getOwnPropertyDescriptor(window, "matchMedia");
    Object.defineProperty(window, "matchMedia", {
      configurable: true,
      writable: true,
      value: () =>
        ({
          matches: true,
          media: "(prefers-reduced-motion: reduce)",
          onchange: null,
          addEventListener: vi.fn(),
          removeEventListener: vi.fn(),
          addListener: vi.fn(),
          removeListener: vi.fn(),
          dispatchEvent: vi.fn(),
        }) as MediaQueryList,
    });
    try {
      const [picture, setPicture] = createSignal<BotPicture>({
        engine: "dice",
        colour: "violet",
        value: 3,
      });
      const view = render(() => (
        <BotAvatar name="Ada" picture={picture()} size="xl" pose="front" />
      ));
      flush(() => setPicture({ engine: "dice", colour: "violet", value: 14 }));
      expect(view.container.querySelector("svg")?.getAttribute("data-die-rolling")).toBeNull();
      expect(view.container.querySelector("svg")?.getAttribute("data-die-pose")).toBe("14");
    } finally {
      if (previous) Object.defineProperty(window, "matchMedia", previous);
      else delete (window as { matchMedia?: unknown }).matchMedia;
    }
  });

  it("settles immediately on visibilitychange and cleans up ticker on mid-roll unmount", () => {
    const callbacks = new Map<number, FrameRequestCallback>();
    let nextFrameId = 1;
    vi.spyOn(performance, "now").mockReturnValue(1000);
    vi.spyOn(window, "requestAnimationFrame").mockImplementation((cb) => {
      const id = nextFrameId++;
      callbacks.set(id, cb);
      return id;
    });
    vi.spyOn(window, "cancelAnimationFrame").mockImplementation((id) => {
      callbacks.delete(id);
    });

    const hiddenDesc = Object.getOwnPropertyDescriptor(document, "hidden");
    let hidden = false;
    Object.defineProperty(document, "hidden", {
      configurable: true,
      get: () => hidden,
    });

    try {
      const [picture, setPicture] = createSignal<BotPicture>({
        engine: "dice",
        colour: "violet",
        value: 2,
      });
      const view = render(() => (
        <BotAvatar name="Ada" picture={picture()} size="xl" pose="front" />
      ));

      flush(() => setPicture({ engine: "dice", colour: "violet", value: 15 }));
      expect(view.container.querySelector("svg")?.getAttribute("data-die-rolling")).toBe("true");
      expect(callbacks.size).toBeGreaterThan(0);

      // Hiding the page mid-roll settles immediately onto pose 15 and stops ticking.
      hidden = true;
      document.dispatchEvent(new Event("visibilitychange"));
      expect(view.container.querySelector("svg")?.getAttribute("data-die-rolling")).toBeNull();
      expect(view.container.querySelector("svg")?.getAttribute("data-die-pose")).toBe("15");
      expect(callbacks.size).toBe(0);

      // Unmounting mid-roll cancels the rAF subscription cleanly.
      hidden = false;
      flush(() => setPicture({ engine: "dice", colour: "violet", value: 9 }));
      expect(callbacks.size).toBeGreaterThan(0);
      view.unmount();
      expect(callbacks.size).toBe(0);
    } finally {
      if (hiddenDesc) Object.defineProperty(document, "hidden", hiddenDesc);
      else delete (document as { hidden?: unknown }).hidden;
    }
  });

  it("carries size and state as classes; only compact states that need the User get a dot", () => {
    for (const state of STATES) {
      const view = draw("Ada", state, "sm");
      expect(view.root.classList.contains("bav--sm")).toBe(true);
      expect(view.root.classList.contains(`bav--${state}`)).toBe(true);
      const dot = view.root.querySelector(".bav__dot");
      expect(Boolean(dot)).toBe(state === "waiting" || state === "unread" || state === "blocked");
      cleanup();
    }
    // XL previews omit the corner dot so expressive avatars (such as Neha Cats)
    // communicate waiting or blocked state directly without a floating badge.
    for (const state of ["waiting", "unread", "blocked"] as const) {
      const xlView = draw("Mochi", state, "xl", { engine: "cat_coats", cat: "calico" });
      expect(xlView.root.querySelector(".bav__dot")).toBeNull();
      cleanup();

      const suppressed = render(() => (
        <BotAvatar
          name="Mochi"
          picture={{ engine: "cat_coats", cat: "calico" }}
          state={state}
          size="sm"
          showDot={false}
        />
      ));
      expect(suppressed.container.querySelector(".bav__dot")).toBeNull();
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

  it("draws all 16 Grok Bot (shape, gaze) SVGs cleanly and shuffles without repeating", () => {
    const shapes = new Set<string>();
    const gazes = new Set<string>();
    for (const name of CORPUS.slice(0, 200)) {
      shapes.add(grokbotShapeForName(name));
      gazes.add(grokbotGazeForName(name));
    }
    expect(shapes.size).toBe(8);
    expect(gazes.size).toBe(2);

    for (const shape of GROKBOT_SHAPES) {
      for (const gaze of GROKBOT_GAZES) {
        const host = document.createElement("div");
        host.innerHTML = grokbotArt(shape, gaze).markup;
        const svg = host.querySelector("svg");
        expect(svg?.getAttribute("viewBox")).toBe("0 0 256 256");
        expect(svg?.getAttribute("data-grokbot-shape")).toBe(shape);
        expect(svg?.getAttribute("data-grokbot-gaze")).toBe(gaze);
        expect(svg?.querySelector("[data-grokbot-body]")?.getAttribute("fill")).toBe(
          "var(--bav-fill)",
        );
        expect(svg?.querySelector("[data-grokbot-eyes]")?.getAttribute("fill")).toBe(
          "var(--bav-eye)",
        );
        expect(svg?.querySelectorAll("[data-grokbot-eyes] path")).toHaveLength(2);

        const next = nextGrokbotLook({ shape, gaze });
        expect(next.shape !== shape || next.gaze !== gaze).toBe(true);
      }
    }

    const rendered = draw("Ada", "idle", "lg", {
      engine: "grokbot",
      shape: "cloud",
      gaze: "left",
      colour: "blue",
    });
    expect(rendered.engine).toBe("grokbot");
    expect(rendered.colour).toBe("blue");
    expect(rendered.art.querySelector("svg")?.getAttribute("data-grokbot-shape")).toBe("cloud");
    expect(rendered.art.querySelector("svg")?.getAttribute("data-grokbot-gaze")).toBe("left");
  });

  it("animates Grok Bot changes only in live preview and settles on completion, hide, or unmount", () => {
    const callbacks = new Map<number, FrameRequestCallback>();
    let nextFrameId = 1;
    let clock = 1000;
    vi.spyOn(performance, "now").mockImplementation(() => clock);
    vi.spyOn(window, "requestAnimationFrame").mockImplementation((cb) => {
      const id = nextFrameId++;
      callbacks.set(id, cb);
      return id;
    });
    vi.spyOn(window, "cancelAnimationFrame").mockImplementation((id) => {
      callbacks.delete(id);
    });

    const hiddenDesc = Object.getOwnPropertyDescriptor(document, "hidden");
    let hidden = false;
    Object.defineProperty(document, "hidden", {
      configurable: true,
      get: () => hidden,
    });

    try {
      const [picture, setPicture] = createSignal<BotPicture>({
        engine: "grokbot",
        shape: "blob",
        gaze: "up",
        colour: "blue",
      });
      const stillView = render(() => <BotAvatar name="Ada" picture={picture()} pose="still" />);
      const liveView = render(() => (
        <BotAvatar name="Ada" picture={picture()} size="xl" pose="front" />
      ));

      expect(callbacks.size).toBe(0);
      flush(() => setPicture({ engine: "grokbot", shape: "blob", gaze: "up", colour: "orange" }));
      expect(callbacks.size).toBe(0);

      flush(() =>
        setPicture({ engine: "grokbot", shape: "cloud", gaze: "left", colour: "orange" }),
      );
      expect(
        stillView.container.querySelector("svg")?.getAttribute("data-grokbot-settling"),
      ).toBeNull();
      expect(liveView.container.querySelector("svg")?.getAttribute("data-grokbot-settling")).toBe(
        "true",
      );
      expect(callbacks.size).toBeGreaterThan(0);

      clock = 1400;
      for (const cb of [...callbacks.values()]) {
        callbacks.clear();
        cb(clock);
      }
      expect(
        liveView.container.querySelector("svg")?.getAttribute("data-grokbot-settling"),
      ).toBeNull();
      expect(callbacks.size).toBe(0);

      // Hiding the page mid-transition settles immediately and stops ticking.
      flush(() => setPicture({ engine: "grokbot", shape: "hex", gaze: "up", colour: "orange" }));
      expect(callbacks.size).toBeGreaterThan(0);
      hidden = true;
      document.dispatchEvent(new Event("visibilitychange"));
      expect(
        liveView.container.querySelector("svg")?.getAttribute("data-grokbot-settling"),
      ).toBeNull();
      expect(callbacks.size).toBe(0);

      // Unmounting mid-transition cleans up rAF cleanly.
      hidden = false;
      flush(() =>
        setPicture({ engine: "grokbot", shape: "wedge", gaze: "left", colour: "orange" }),
      );
      expect(callbacks.size).toBeGreaterThan(0);
      liveView.unmount();
      expect(callbacks.size).toBe(0);
    } finally {
      if (hiddenDesc) Object.defineProperty(document, "hidden", hiddenDesc);
      else delete (document as { hidden?: unknown }).hidden;
    }
  });

  it("renders all 16 Neha Cats across states with unique mask and clipPath ids", () => {
    const earsSet = new Set<string>();
    const coatsSet = new Set<string>();
    for (const name of CORPUS.slice(0, 200)) {
      earsSet.add(catEarsForName(name));
      coatsSet.add(catCoatsForName(name));
    }
    expect(earsSet.size).toBe(8);
    expect(coatsSet.size).toBe(8);

    for (let idx = 0; idx < CAT_EARS_IDS.length; idx += 1) {
      const catId = CAT_EARS_IDS[idx];
      const host = document.createElement("div");
      host.innerHTML = renderCatSvg("A", idx + 1, staticCatPose("waiting", idx + 1), {
        uid: `test-a-${idx}`,
        state: "waiting",
      });
      const svg = host.querySelector("svg");
      expect(svg?.getAttribute("viewBox")).toBe("0 0 256 256");
      expect(svg?.getAttribute("data-cat-series")).toBe("A");
      expect(svg?.getAttribute("data-cat-id")).toBe(catId);
      expect(svg?.querySelector("mask")?.getAttribute("id")).toBe(`test-a-${idx}-cut`);
      expect(svg?.querySelector("[data-cat-paw]")).toBeTruthy();
    }

    for (let idx = 0; idx < CAT_COATS_IDS.length; idx += 1) {
      const catId = CAT_COATS_IDS[idx];
      const host = document.createElement("div");
      host.innerHTML = renderCatSvg("B", idx + 1, staticCatPose("working", idx + 1), {
        uid: `test-b-${idx}`,
        state: "working",
      });
      const svg = host.querySelector("svg");
      expect(svg?.getAttribute("viewBox")).toBe("0 0 256 256");
      expect(svg?.getAttribute("data-cat-series")).toBe("B");
      expect(svg?.getAttribute("data-cat-id")).toBe(catId);
      expect(svg?.querySelectorAll("[data-cat-feet]")).toHaveLength(2);
    }

    // Side-by-side cats get distinct clipPath and mask IDs so they never collide.
    const view = render(() => (
      <>
        <BotAvatar name="A" picture={{ engine: "cat_coats", cat: "calico" }} state="working" />
        <BotAvatar name="B" picture={{ engine: "cat_coats", cat: "calico" }} state="working" />
        <BotAvatar
          name="C"
          picture={{ engine: "cat_ears", cat: "listen", colour: "blue" }}
          state="waiting"
        />
        <BotAvatar
          name="D"
          picture={{ engine: "cat_ears", cat: "listen", colour: "red" }}
          state="waiting"
        />
      </>
    ));
    const clipIds = Array.from(view.container.querySelectorAll("clipPath")).map((n) =>
      n.getAttribute("id"),
    );
    const maskIds = Array.from(view.container.querySelectorAll("mask")).map((n) =>
      n.getAttribute("id"),
    );
    expect(clipIds).toHaveLength(2);
    expect(clipIds[0]).not.toBe(clipIds[1]);
    expect(maskIds).toHaveLength(2);
    expect(maskIds[0]).not.toBe(maskIds[1]);
  });

  it("blends Neha Cats live motion across state transitions and settles hold states cleanly", () => {
    const callbacks = new Map<number, FrameRequestCallback>();
    let nextFrameId = 1;
    let clock = 1000;
    vi.spyOn(performance, "now").mockImplementation(() => clock);
    vi.spyOn(window, "requestAnimationFrame").mockImplementation((cb) => {
      const id = nextFrameId++;
      callbacks.set(id, cb);
      return id;
    });
    vi.spyOn(window, "cancelAnimationFrame").mockImplementation((id) => {
      callbacks.delete(id);
    });

    const [state, setState] = createSignal<BotState>("working");
    const stillView = render(() => (
      <BotAvatar
        name="Mochi"
        picture={{ engine: "cat_coats", cat: "calico" }}
        state={state()}
        pose="still"
      />
    ));
    const liveView = render(() => (
      <BotAvatar
        name="Mochi"
        picture={{ engine: "cat_coats", cat: "calico" }}
        state={state()}
        size="xl"
        pose="front"
      />
    ));

    // Still surface shows working feet without registering a rAF loop.
    expect(stillView.container.querySelectorAll("[data-cat-feet]")).toHaveLength(2);
    expect(stillView.container.querySelector("svg")?.getAttribute("data-cat-animating")).toBeNull();
    // Live working loops actively.
    expect(liveView.container.querySelector("svg")?.getAttribute("data-cat-animating")).toBe(
      "true",
    );
    expect(callbacks.size).toBeGreaterThan(0);

    // Transitioning working -> waiting raises the paw and stops ticking after 0.92s.
    clock = 1500;
    flush(() => setState("waiting"));
    expect(liveView.container.querySelector("svg")?.getAttribute("data-cat-state")).toBe("waiting");
    clock = 2500;
    for (const cb of [...callbacks.values()]) {
      callbacks.clear();
      cb(clock);
    }
    expect(liveView.container.querySelector("[data-cat-paw]")).toBeTruthy();
    expect(liveView.container.querySelector("svg")?.getAttribute("data-cat-animating")).toBeNull();
    expect(callbacks.size).toBe(0);

    // Transitioning working -> idle plays one-shot done celebration and cleans up on unmount.
    clock = 3000;
    flush(() => setState("working"));
    clock = 3200;
    flush(() => setState("idle"));
    expect(liveView.container.querySelector("svg")?.getAttribute("data-cat-state")).toBe("done");
    expect(callbacks.size).toBeGreaterThan(0);
    liveView.unmount();
    expect(callbacks.size).toBe(0);
  });

  it("pauses and resumes Neha Cats across tab visibility changes, honors reduced motion, and clears idle timers", () => {
    const callbacks = new Map<number, FrameRequestCallback>();
    let nextFrameId = 1;
    const clock = 1000;
    vi.spyOn(performance, "now").mockImplementation(() => clock);
    vi.spyOn(window, "requestAnimationFrame").mockImplementation((cb) => {
      const id = nextFrameId++;
      callbacks.set(id, cb);
      return id;
    });
    vi.spyOn(window, "cancelAnimationFrame").mockImplementation((id) => {
      callbacks.delete(id);
    });

    const hiddenDesc = Object.getOwnPropertyDescriptor(document, "hidden");
    let hidden = true;
    Object.defineProperty(document, "hidden", {
      configurable: true,
      get: () => hidden,
    });

    try {
      // Starting while the tab is hidden renders a static frame with no rAF loop.
      const view = render(() => (
        <BotAvatar
          name="Mochi"
          picture={{ engine: "cat_coats", cat: "calico" }}
          state="working"
          size="sm"
          pose="front"
        />
      ));
      expect(view.container.querySelector("svg")?.getAttribute("data-cat-animating")).toBeNull();
      expect(callbacks.size).toBe(0);

      // Returning to the tab automatically starts live motion.
      hidden = false;
      flush(() => document.dispatchEvent(new Event("visibilitychange")));
      expect(view.container.querySelector("svg")?.getAttribute("data-cat-animating")).toBe("true");
      expect(callbacks.size).toBeGreaterThan(0);

      // Hiding the tab pauses rAF and settles to static; returning resumes again.
      hidden = true;
      flush(() => document.dispatchEvent(new Event("visibilitychange")));
      expect(view.container.querySelector("svg")?.getAttribute("data-cat-animating")).toBeNull();
      expect(callbacks.size).toBe(0);

      hidden = false;
      flush(() => document.dispatchEvent(new Event("visibilitychange")));
      expect(view.container.querySelector("svg")?.getAttribute("data-cat-animating")).toBe("true");
      expect(callbacks.size).toBeGreaterThan(0);
      view.unmount();
      expect(callbacks.size).toBe(0);

      // Idle pause timer is cleared cleanly on unmount.
      vi.useFakeTimers();
      try {
        const idleView = render(() => (
          <BotAvatar
            name="Mochi"
            picture={{ engine: "cat_ears", cat: "listen", colour: "violet" }}
            state="idle"
            size="xl"
            pose="front"
          />
        ));
        expect(callbacks.size).toBe(0);
        idleView.unmount();
        vi.advanceTimersByTime(20_000);
        expect(callbacks.size).toBe(0);
      } finally {
        vi.useRealTimers();
      }

      // Reduced motion suppresses live animation completely.
      const prevMatchMedia = Object.getOwnPropertyDescriptor(window, "matchMedia");
      Object.defineProperty(window, "matchMedia", {
        configurable: true,
        writable: true,
        value: () =>
          ({
            matches: true,
            media: "(prefers-reduced-motion: reduce)",
            onchange: null,
            addEventListener: vi.fn(),
            removeEventListener: vi.fn(),
            addListener: vi.fn(),
            removeListener: vi.fn(),
            dispatchEvent: vi.fn(),
          }) as MediaQueryList,
      });
      try {
        const reducedView = render(() => (
          <BotAvatar
            name="Mochi"
            picture={{ engine: "cat_coats", cat: "calico" }}
            state="working"
            size="xl"
            pose="front"
          />
        ));
        expect(
          reducedView.container.querySelector("svg")?.getAttribute("data-cat-animating"),
        ).toBeNull();
        expect(callbacks.size).toBe(0);
        reducedView.unmount();
      } finally {
        if (prevMatchMedia) Object.defineProperty(window, "matchMedia", prevMatchMedia);
        else delete (window as { matchMedia?: unknown }).matchMedia;
      }
    } finally {
      if (hiddenDesc) Object.defineProperty(document, "hidden", hiddenDesc);
      else delete (document as { hidden?: unknown }).hidden;
    }
  });

  it("draws all 32 Pixel Guild sprites cleanly, shuffles without repeating, and settles live transitions", () => {
    const companions = new Set<string>();
    const variants = new Set<string>();
    for (const name of CORPUS.slice(0, 300)) {
      companions.add(pixelGuildCompanionForName(name));
      variants.add(pixelGuildVariantForName(name));
    }
    expect(companions.size).toBe(16);
    expect(variants.size).toBe(2);

    for (const companion of PIXEL_GUILD_COMPANIONS) {
      for (const variant of PIXEL_GUILD_VARIANTS) {
        const host = document.createElement("div");
        host.innerHTML = pixelGuildArt(companion, variant).markup;
        const svg = host.querySelector("svg");
        expect(svg?.getAttribute("viewBox")).toBe("0 0 32 32");
        expect(svg?.getAttribute("shape-rendering")).toBe("crispEdges");
        expect(svg?.getAttribute("data-pixel-companion")).toBe(companion);
        expect(svg?.getAttribute("data-pixel-variant")).toBe(variant);
        expect(svg?.querySelectorAll("path").length).toBeGreaterThan(3);

        const next = nextPixelGuildLook({ companion, variant });
        expect(next.companion !== companion || next.variant !== variant).toBe(true);
      }
    }

    const callbacks = new Map<number, FrameRequestCallback>();
    let nextFrameId = 1;
    let clock = 1000;
    vi.spyOn(performance, "now").mockImplementation(() => clock);
    vi.spyOn(window, "requestAnimationFrame").mockImplementation((cb) => {
      const id = nextFrameId++;
      callbacks.set(id, cb);
      return id;
    });
    vi.spyOn(window, "cancelAnimationFrame").mockImplementation((id) => {
      callbacks.delete(id);
    });

    const [picture, setPicture] = createSignal<BotPicture>({
      engine: "pixel_guild",
      companion: "die",
      variant: "a",
    });
    const stillView = render(() => <BotAvatar name="Ember" picture={picture()} pose="still" />);
    const liveView = render(() => (
      <BotAvatar name="Ember" picture={picture()} size="xl" pose="front" />
    ));
    expect(callbacks.size).toBe(0);

    flush(() => setPicture({ engine: "pixel_guild", companion: "dragon", variant: "b" }));
    expect(
      stillView.container.querySelector("svg")?.getAttribute("data-pixel-settling"),
    ).toBeNull();
    expect(liveView.container.querySelector("svg")?.getAttribute("data-pixel-settling")).toBe(
      "true",
    );
    expect(callbacks.size).toBeGreaterThan(0);

    clock = 1400;
    for (const cb of [...callbacks.values()]) {
      callbacks.clear();
      cb(clock);
    }
    expect(liveView.container.querySelector("svg")?.getAttribute("data-pixel-settling")).toBeNull();
    expect(callbacks.size).toBe(0);
    liveView.unmount();
    stillView.unmount();
  });

  it("renders all six gummy materials cleanly, keeps Neha on raspberry, and shuffles without repeating", () => {
    expect(gummyMaterialForName("Neha")).toBe("raspberry");
    expect(gummyMaterialForName("  neha  ")).toBe("raspberry");

    const derived = new Set<string>();
    for (const name of CORPUS.slice(0, 120)) {
      derived.add(gummyMaterialForName(name));
    }
    expect(derived.size).toBe(6);

    for (const material of GUMMY_MATERIALS) {
      expect(nextGummyMaterial(material)).not.toBe(material);

      const compact = render(() => (
        <BotAvatar name="Scout" size="md" picture={{ engine: "gummy", material }} />
      ));
      const compactImg = compact.container.querySelector<HTMLImageElement>("img.bav__gummy");
      expect(compactImg?.getAttribute("src")).toBe(GUMMY_ASSETS[material].s96);
      expect(compactImg?.getAttribute("srcset")).toContain(GUMMY_ASSETS[material].s192);
      compact.unmount();

      const xl = render(() => (
        <BotAvatar name="Scout" size="xl" picture={{ engine: "gummy", material }} />
      ));
      const xlImg = xl.container.querySelector<HTMLImageElement>("img.bav__gummy");
      expect(xlImg?.getAttribute("src")).toBe(GUMMY_ASSETS[material].s192);
      expect(xlImg?.getAttribute("srcset")).toBeNull();
      xl.unmount();
    }
  });

  it("adapts built-in avatar engines for the transparent desktop-orb surface", () => {
    const view = render(() => (
      <>
        <BotAvatar
          name="Neha"
          picture={{ engine: "gummy", material: "raspberry" }}
          surface="desktop-orb"
          state="waiting"
        />
        <BotAvatar
          name="Shadow"
          picture={{ engine: "grokbot", shape: "blob", gaze: "up", colour: "black" }}
          surface="desktop-orb"
          state="idle"
        />
        <BotAvatar
          name="Pixel"
          picture={{ engine: "pixel_guild", companion: "owl", variant: "a" }}
          surface="desktop-orb"
          state="working"
        />
      </>
    ));
    const avatars = Array.from(view.container.querySelectorAll(".bav"));
    expect(avatars).toHaveLength(3);
    for (const el of avatars) {
      expect(el.className).toContain("bav--desktop-orb");
      expect(el.getAttribute("data-avatar-surface")).toBe("desktop-orb");
    }
    expect(avatars[0]?.querySelector(".bav__dot")).toBeTruthy();
    expect(avatars[1]?.className).toContain("bav-c--black");
    expect(avatars[2]?.getAttribute("data-avatar-engine")).toBe("pixel_guild");
  });
});
