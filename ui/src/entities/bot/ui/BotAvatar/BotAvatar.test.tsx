import { cleanup, render, waitFor } from "@solidjs/testing-library";
import { createSignal, flush, lazy } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";

import type { BotPicture } from "@/shared/api";
import { stubMatchMedia, stubResizeObserver } from "@/test/browserEnv";
import { staticCatPose } from "./engines/cats/beats";
import { renderCatSvg } from "./engines/cats/paint";
import { grokbotArt } from "./engines/grokbot/grokbotArt";
import { pixelGuildArt } from "./engines/pixelGuild/pixelGuildArt";
import BotAvatar, {
  type AnyAvatarEngine,
  AVATAR_ENGINES,
  BOT_COLOURS,
  type BotState,
  botColour,
  CAT_COATS_IDS,
  CAT_EARS_IDS,
  catCoatsForName,
  catEarsForName,
  describePicture,
  GROKBOT_GAZES,
  GROKBOT_SHAPES,
  GUMMY_ASSETS,
  GUMMY_MATERIALS,
  grokbotGazeForName,
  grokbotShapeForName,
  gummyMaterialForName,
  nextGrokbotLook,
  nextGummyMaterial,
  nextPixelGuildLook,
  PIXEL_GUILD_COMPANIONS,
  PIXEL_GUILD_VARIANTS,
  pixelGuildCompanionForName,
  pixelGuildVariantForName,
  resolvePicture,
} from "./index";

afterEach(() => {
  cleanup();
  vi.useRealTimers();
  vi.unstubAllGlobals();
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

describe("BotAvatar", () => {
  it("keeps the product's eleven colours in catalogue order", () => {
    expect(BOT_COLOURS).toEqual(PRODUCT_COLOURS);
  });

  it("derives every colour from the name and reaches the catalogue", () => {
    const colours = new Set<string>();
    for (const name of CORPUS) {
      colours.add(botColour(name));
    }
    expect(colours.size).toBe(11);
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

  it("uses a chosen picture over the name's derivation", async () => {
    const view = render(() => (
      <BotAvatar
        name="Ada"
        picture={{ engine: "grokbot", shape: "cloud", gaze: "left", colour: "green" }}
      />
    ));
    const root = view.container.querySelector(".bav");
    expect(root?.getAttribute("data-avatar-engine")).toBe("grokbot");
    expect(root?.classList.contains("bav-c--green")).toBe(true);
    await waitFor(() =>
      expect(view.container.querySelector("svg")?.getAttribute("data-grokbot-shape")).toBe("cloud"),
    );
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
    expect(root?.querySelector("[data-gummy-material]")?.getAttribute("data-gummy-material")).toBe(
      expectedMaterial,
    );
    expect(describePicture(unknown, "Ada").length).toBeGreaterThan(0);
  });

  it("dispatches custom registered engines without changing the shell", () => {
    type CustomPicture = { engine: "custom"; colour: "blue"; glyph: string };
    const customEngine: AnyAvatarEngine = {
      id: "custom" as BotPicture["engine"],
      labelKey: "bot.picture.engine.gummy",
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

  it("draws all 16 Grok Bot (shape, gaze) SVGs cleanly and shuffles without repeating", async () => {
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
    await waitFor(() =>
      expect(rendered.root.querySelector("svg")?.getAttribute("data-grokbot-shape")).toBe("cloud"),
    );
    expect(rendered.root.querySelector("svg")?.getAttribute("data-grokbot-gaze")).toBe("left");
  });

  it("animates Grok Bot changes only in live preview and settles on completion, hide, or unmount", async () => {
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
      await waitFor(() => expect(liveView.container.querySelector("svg")).toBeTruthy());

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

  it("renders all 16 Neha Cats across states with unique mask and clipPath ids", async () => {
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
    await waitFor(() => expect(view.container.querySelectorAll("clipPath")).toHaveLength(2));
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

  it("blends Neha Cats live motion across state transitions and settles hold states cleanly", async () => {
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

    await waitFor(() => expect(stillView.container.querySelector("svg")).toBeTruthy());
    await waitFor(() => expect(liveView.container.querySelector("svg")).toBeTruthy());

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

  it("pauses and resumes Neha Cats across tab visibility changes, honors reduced motion, and clears idle timers", async () => {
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
      await waitFor(() => expect(view.container.querySelector("svg")).toBeTruthy());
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

  it("draws all 32 Pixel Guild sprites cleanly, shuffles without repeating, and settles live transitions", async () => {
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
    await waitFor(() => expect(liveView.container.querySelector("svg")).toBeTruthy());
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

  it("renders all six gummy materials cleanly without special-casing Neha, and shuffles without repeating", () => {
    expect(GUMMY_MATERIALS).toContain(gummyMaterialForName("Neha"));
    expect(gummyMaterialForName("Neha")).toBe(gummyMaterialForName("Neha"));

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

  it("renders a quiet fallback instead of crashing when a lazy avatar engine chunk rejects", async () => {
    const baseEngine = AVATAR_ENGINES[0];
    expect(baseEngine).toBeDefined();
    if (!baseEngine) return;
    const consoleError = vi.spyOn(console, "error").mockImplementation(() => {});
    try {
      const BrokenRender = lazy(() => Promise.reject(new Error("avatar chunk failed")));
      const brokenEngine: AnyAvatarEngine = {
        ...baseEngine,
        Render: BrokenRender,
      };

      const view = render(() => (
        <BotAvatar name="Scout" picture={baseEngine.derive("Scout")} engines={[brokenEngine]} />
      ));

      await waitFor(() => {
        const root = view.container.firstElementChild;
        expect(root?.getAttribute("data-avatar-engine")).toBe(baseEngine.id);
        expect(root?.firstElementChild?.tagName).toBe("SPAN");
      });
    } finally {
      consoleError.mockRestore();
    }
  });
});

const REDUCED_MOTION_QUERY = "(prefers-reduced-motion: reduce)";

function resizeEntry(target: Element, width: number): ResizeObserverEntry {
  const rect = {
    width,
    height: width,
    top: 0,
    left: 0,
    right: width,
    bottom: width,
    x: 0,
    y: 0,
    toJSON: () => ({}),
  } as DOMRectReadOnly;
  return {
    target,
    contentRect: rect,
    borderBoxSize: [],
    contentBoxSize: [],
    devicePixelContentBoxSize: [],
  } as unknown as ResizeObserverEntry;
}

function stubVisibilityObserver() {
  class TestIntersectionObserver implements IntersectionObserver {
    static all: TestIntersectionObserver[] = [];
    readonly root: Element | Document | null;
    readonly rootMargin = "0px";
    readonly scrollMargin = "0px";
    readonly thresholds = [0, 0.001];
    readonly elements = new Set<Element>();
    private readonly callback: IntersectionObserverCallback;

    constructor(callback: IntersectionObserverCallback, options?: IntersectionObserverInit) {
      this.callback = callback;
      this.root = options?.root ?? null;
      TestIntersectionObserver.all.push(this);
    }

    observe(element: Element) {
      this.elements.add(element);
    }

    unobserve(element: Element) {
      this.elements.delete(element);
    }

    disconnect() {
      this.elements.clear();
    }

    takeRecords(): IntersectionObserverEntry[] {
      return [];
    }

    trigger(visible: boolean) {
      const entries = [...this.elements].map(
        (target) =>
          ({
            target,
            isIntersecting: visible,
            intersectionRatio: visible ? 1 : 0,
            boundingClientRect: { width: 76, height: 76 },
            rootBounds: null,
            intersectionRect: { width: 76, height: 76 },
            time: 0,
          }) as unknown as IntersectionObserverEntry,
      );
      if (entries.length > 0) this.callback(entries, this);
    }
  }
  vi.stubGlobal("IntersectionObserver", TestIntersectionObserver);
  return {
    trigger(visible: boolean) {
      for (const observer of TestIntersectionObserver.all) observer.trigger(visible);
    },
  };
}

class AvatarTestClock {
  now = 1000;
  rafs = new Map<number, FrameRequestCallback>();
  timers = new Map<number, { due: number; run: () => void }>();
  private nextId = 1;

  install(): void {
    vi.spyOn(performance, "now").mockImplementation(() => this.now);
    vi.stubGlobal("requestAnimationFrame", (callback: FrameRequestCallback) => {
      const id = this.nextId++;
      this.rafs.set(id, callback);
      return id;
    });
    vi.stubGlobal("cancelAnimationFrame", (id: number) => {
      this.rafs.delete(id);
    });
    vi.stubGlobal("setTimeout", ((callback: TimerHandler, delay?: number) => {
      const id = this.nextId++;
      const run = typeof callback === "function" ? () => callback() : () => undefined;
      this.timers.set(id, { due: this.now + Math.max(0, Number(delay) || 0), run });
      return id;
    }) as unknown as typeof setTimeout);
    vi.stubGlobal("clearTimeout", ((id?: unknown) => {
      if (typeof id === "number") this.timers.delete(id);
    }) as unknown as typeof clearTimeout);
  }

  advanceTimers(ms: number): void {
    const target = this.now + ms;
    for (;;) {
      let nextId: number | undefined;
      let next: { due: number; run: () => void } | undefined;
      for (const [id, timer] of this.timers) {
        if (timer.due <= target && (!next || timer.due < next.due)) {
          next = timer;
          nextId = id;
        }
      }
      if (next === undefined || nextId === undefined) break;
      this.timers.delete(nextId);
      this.now = Math.max(this.now, next.due);
      next.run();
    }
    this.now = target;
  }

  frame(ms: number): void {
    this.now += ms;
    const pending = [...this.rafs.values()];
    this.rafs.clear();
    for (const callback of pending) callback(this.now);
  }
}

async function mountRosterAvatar(options: {
  width?: number;
  state?: BotState;
  picture?: BotPicture;
  size?: (typeof SIZES)[number];
  reduced?: boolean;
  io?: boolean;
  visible?: boolean;
  pose?: "still" | "front";
}) {
  const clock = new AvatarTestClock();
  clock.install();
  const match = stubMatchMedia({
    queries: { [REDUCED_MOTION_QUERY]: options.reduced === true },
  });
  const resize = stubResizeObserver();
  const io = options.io ? stubVisibilityObserver() : null;
  const [state, setState] = createSignal<BotState>(options.state ?? "working");
  const [picture, setPicture] = createSignal<BotPicture>(
    options.picture ?? { engine: "cat_coats", cat: "marmalade" },
  );
  const view = render(() => (
    <BotAvatar
      name="Mochi"
      picture={picture()}
      state={state()}
      size={options.size ?? "lg"}
      motion="roster-work"
      pose={options.pose}
    />
  ));
  const root = view.container.querySelector<HTMLElement>("[data-avatar-engine]");
  if (!root) throw new Error("the roster avatar did not render");
  resize.trigger(root, [resizeEntry(root, options.width ?? 76)]);
  if (io) flush(() => io.trigger(options.visible !== false));
  await waitFor(() => expect(root.querySelector("svg, img")).toBeTruthy());
  return { clock, match, resize, io, root, view, setState, setPicture };
}

function catTransforms(root: Element) {
  return {
    head: root.querySelector("[data-cat-head]")?.getAttribute("transform"),
    gaze: root.querySelector("[data-cat-eyes]")?.getAttribute("transform"),
    eyes: Array.from(root.querySelectorAll("[data-cat-eye]")).map((eye) =>
      eye.getAttribute("transform"),
    ),
    paw: root.querySelector('[data-cat-foot="right"]')?.getAttribute("transform"),
  };
}

describe("BotAvatar roster-work motion", () => {
  it("keeps the default working still pose unchanged when no motion is requested", async () => {
    const view = render(() => (
      <BotAvatar
        name="Mochi"
        picture={{ engine: "cat_coats", cat: "marmalade" }}
        state="working"
        size="lg"
      />
    ));
    await waitFor(() => expect(view.container.querySelector("svg")).toBeTruthy());
    const root = view.container.querySelector<HTMLElement>("[data-avatar-engine]");
    expect(root?.getAttribute("data-avatar-motion")).toBeNull();
    expect(root?.querySelector("svg")?.getAttribute("data-cat-animating")).toBeNull();
    expect(root?.querySelector('[data-cat-foot="right"]')?.getAttribute("transform")).toContain(
      "180",
    );
  });

  it("admits the motion tier only when the measured box is at least 72 px", async () => {
    const harness = await mountRosterAvatar({ width: 71 });
    const svg = () => harness.root.querySelector("svg");
    const paw = () =>
      harness.root.querySelector('[data-cat-foot="right"]')?.getAttribute("transform") ?? "";
    expect(harness.root.getAttribute("data-avatar-motion")).toBe("roster-work");
    expect(harness.root.getAttribute("data-avatar-motion-active")).toBeNull();
    expect(svg()?.getAttribute("data-cat-animating")).toBeNull();
    expect(paw()).toContain("180");
    expect(harness.clock.rafs.size).toBe(0);
    expect(harness.clock.timers.size).toBe(0);

    harness.resize.trigger(harness.root, [resizeEntry(harness.root, 72)]);
    await waitFor(() => expect(paw()).toContain("203"));
    expect(harness.root.getAttribute("data-avatar-motion-active")).toBe("true");
    expect(svg()?.getAttribute("data-cat-animating")).toBe("true");
    expect(harness.clock.rafs.size).toBe(0);
    expect(harness.clock.timers.size).toBe(1);
    // Shrinking below the stage floor releases the clock and returns to the
    // ordinary still avatar.
    harness.resize.trigger(harness.root, [resizeEntry(harness.root, 71)]);
    await waitFor(() => expect(paw()).toContain("180"));
    expect(harness.root.getAttribute("data-avatar-motion-active")).toBeNull();
    expect(svg()?.getAttribute("data-cat-animating")).toBeNull();
    expect(harness.clock.rafs.size).toBe(0);
    expect(harness.clock.timers.size).toBe(0);
    harness.view.unmount();
    expect(harness.clock.timers.size).toBe(0);
  });

  it("admits a 96 px large stage sample", async () => {
    const harness = await mountRosterAvatar({ width: 96, size: "xl" });
    expect(harness.root.getAttribute("data-avatar-motion-active")).toBe("true");
    expect(harness.root.querySelector("svg")?.getAttribute("data-cat-animating")).toBe("true");
    expect(
      harness.root.querySelector('[data-cat-foot="right"]')?.getAttribute("transform"),
    ).toContain("203");
    expect(harness.clock.timers.size).toBe(1);
    harness.view.unmount();
  });

  it("schedules frames only in the 0.30–2.80 s window and returns to the same rest pose", async () => {
    const harness = await mountRosterAvatar({ width: 76 });
    const initial = catTransforms(harness.root);
    expect(harness.clock.rafs.size).toBe(0);
    expect(harness.clock.timers.size).toBe(1);

    harness.clock.advanceTimers(299);
    expect(harness.clock.rafs.size).toBe(0);
    expect(harness.clock.timers.size).toBe(1);
    harness.clock.advanceTimers(1);
    expect(harness.clock.rafs.size).toBe(1);
    expect(harness.clock.timers.size).toBe(0);
    expect(catTransforms(harness.root)).toEqual(initial);

    harness.clock.frame(460);
    expect(
      catTransforms(harness.root).eyes.every((value) => value?.includes("scale(1.26 0.22)")),
    ).toBe(true);
    harness.clock.frame(590);
    const headPeak = catTransforms(harness.root);
    expect(headPeak.head).toContain("translate(0 -3)");
    expect(headPeak.paw).toContain("translate(0 0) rotate(0 182 203)");
    harness.clock.frame(410);
    const lifted = catTransforms(harness.root);
    expect(lifted.gaze).toContain("translate(2.4 2)");
    expect(lifted.paw).toContain("translate(0 -10) rotate(3 182 203)");
    expect(lifted.eyes.every((value) => value?.includes("scale(1 1)"))).toBe(true);
    harness.clock.frame(290);
    expect(catTransforms(harness.root).paw).toContain("translate(0 1.6) rotate(-0.5 182 203)");
    harness.clock.frame(750);
    expect(harness.clock.rafs.size).toBe(0);
    expect(harness.clock.timers.size).toBe(1);
    expect(catTransforms(harness.root)).toEqual(initial);

    harness.clock.advanceTimers(5899);
    expect(harness.clock.rafs.size).toBe(0);
    expect(harness.clock.timers.size).toBe(1);
    harness.clock.advanceTimers(1);
    expect(harness.clock.rafs.size).toBe(1);
    expect(harness.clock.timers.size).toBe(0);
    expect(catTransforms(harness.root)).toEqual(initial);
    harness.view.unmount();
    expect(harness.clock.rafs.size).toBe(0);
    expect(harness.clock.timers.size).toBe(0);
  });

  it("falls back to the grounded working still under reduced motion and stops scheduling", async () => {
    const harness = await mountRosterAvatar({ width: 76, reduced: true });
    const svg = () => harness.root.querySelector("svg");
    expect(svg()?.getAttribute("data-cat-animating")).toBeNull();
    expect(harness.clock.rafs.size).toBe(0);
    expect(harness.clock.timers.size).toBe(0);
    const rest = catTransforms(harness.root);
    expect(rest.paw).toContain("203");
    expect(rest.paw).not.toContain("180");
    expect(rest.eyes.every((value) => value?.includes("scale(1 1)"))).toBe(true);

    flush(() => harness.match.setQuery(REDUCED_MOTION_QUERY, false));
    expect(svg()?.getAttribute("data-cat-animating")).toBe("true");
    expect(harness.clock.timers.size).toBe(1);
    harness.clock.advanceTimers(300);
    harness.clock.frame(460);
    expect(
      catTransforms(harness.root).eyes.every((value) => value?.includes("scale(1.26 0.22)")),
    ).toBe(true);

    flush(() => harness.match.setQuery(REDUCED_MOTION_QUERY, true));
    expect(harness.root.getAttribute("data-avatar-motion")).toBe("roster-work");
    expect(svg()?.getAttribute("data-cat-animating")).toBeNull();
    expect(harness.clock.rafs.size).toBe(0);
    expect(harness.clock.timers.size).toBe(0);
    expect(catTransforms(harness.root)).toEqual(rest);
    harness.view.unmount();
  });

  it("keeps the same Bot's clock when the running row becomes unread", async () => {
    const harness = await mountRosterAvatar({ width: 76 });
    harness.clock.advanceTimers(300);
    harness.clock.frame(460);
    const duringBlink = catTransforms(harness.root);
    expect(harness.clock.rafs.size).toBe(1);
    expect(harness.clock.timers.size).toBe(0);

    flush(() => harness.setState("unread"));
    expect(harness.root.classList.contains("bav--unread")).toBe(true);
    expect(harness.root.querySelector(".bav__dot")).toBeTruthy();
    expect(harness.root.getAttribute("data-avatar-motion")).toBe("roster-work");
    expect(harness.root.querySelector("svg")?.getAttribute("data-cat-state")).toBe("working");
    expect(catTransforms(harness.root)).toEqual(duringBlink);
    expect(harness.clock.rafs.size).toBe(1);
    expect(harness.clock.timers.size).toBe(0);
    harness.view.unmount();
  });

  it("releases the clock when leaving roster-work and paints waiting immediately", async () => {
    const harness = await mountRosterAvatar({ width: 76 });
    harness.clock.advanceTimers(300);
    harness.clock.frame(460);
    flush(() => harness.setState("waiting"));
    expect(harness.root.getAttribute("data-avatar-motion")).toBeNull();
    expect(harness.root.getAttribute("data-avatar-motion-active")).toBeNull();
    expect(harness.root.classList.contains("bav--waiting")).toBe(true);
    expect(harness.root.querySelector("svg")?.getAttribute("data-cat-state")).toBe("waiting");
    expect(harness.root.querySelector("svg")?.getAttribute("data-cat-animating")).toBeNull();
    expect(harness.root.querySelector("[data-cat-paw]")).toBeTruthy();
    expect(harness.clock.rafs.size).toBe(0);
    expect(harness.clock.timers.size).toBe(0);
    harness.view.unmount();
  });

  it("resets the clock and leaves no stale frame or wake when the picture changes", async () => {
    const harness = await mountRosterAvatar({ width: 76 });
    harness.clock.advanceTimers(300);
    harness.clock.frame(460);
    expect(harness.clock.rafs.size).toBe(1);

    flush(() => harness.setPicture({ engine: "cat_coats", cat: "calico" }));
    await waitFor(() =>
      expect(harness.root.querySelector("svg")?.getAttribute("data-cat-id")).toBe("calico"),
    );
    expect(harness.clock.rafs.size).toBe(0);
    expect(harness.clock.timers.size).toBe(1);
    expect(catTransforms(harness.root).eyes.every((value) => value?.includes("scale(1 1)"))).toBe(
      true,
    );
    harness.clock.advanceTimers(300);
    expect(harness.clock.rafs.size).toBe(1);
    harness.view.unmount();
    expect(harness.clock.rafs.size).toBe(0);
    expect(harness.clock.timers.size).toBe(0);
  });

  it("does not schedule while offscreen and resumes the visible phase when it returns", async () => {
    const harness = await mountRosterAvatar({ width: 76, io: true, visible: false });
    const svg = () => harness.root.querySelector("svg");
    expect(svg()?.getAttribute("data-cat-animating")).toBeNull();
    expect(harness.clock.rafs.size).toBe(0);
    expect(harness.clock.timers.size).toBe(0);

    flush(() => harness.io?.trigger(true));
    expect(svg()?.getAttribute("data-cat-animating")).toBe("true");
    expect(harness.clock.timers.size).toBe(1);
    harness.clock.advanceTimers(300);
    harness.clock.frame(460);
    const paused = catTransforms(harness.root);
    expect(harness.clock.rafs.size).toBe(1);

    flush(() => harness.io?.trigger(false));
    expect(svg()?.getAttribute("data-cat-animating")).toBeNull();
    expect(harness.clock.rafs.size).toBe(0);
    expect(harness.clock.timers.size).toBe(0);
    expect(catTransforms(harness.root)).toEqual(paused);

    harness.clock.now += 5000;
    flush(() => harness.io?.trigger(true));
    expect(svg()?.getAttribute("data-cat-animating")).toBe("true");
    expect(harness.clock.rafs.size).toBe(1);
    expect(harness.clock.timers.size).toBe(0);
    expect(catTransforms(harness.root)).toEqual(paused);
    harness.clock.frame(100);
    const resumed = catTransforms(harness.root);
    expect(resumed.eyes).not.toEqual(paused.eyes);
    expect(resumed.eyes.every((value) => value?.includes("scale("))).toBe(true);
    expect(resumed.eyes.some((value) => value?.includes("scale(1 1)"))).toBe(false);
    harness.view.unmount();
  });

  it("pauses on a hidden page and cancels both frame and wake", async () => {
    const hiddenDesc = Object.getOwnPropertyDescriptor(document, "hidden");
    let hidden = false;
    Object.defineProperty(document, "hidden", {
      configurable: true,
      get: () => hidden,
    });
    try {
      const harness = await mountRosterAvatar({ width: 76 });
      harness.clock.advanceTimers(300);
      harness.clock.frame(460);
      const paused = catTransforms(harness.root);
      expect(harness.clock.rafs.size).toBe(1);
      hidden = true;
      flush(() => document.dispatchEvent(new Event("visibilitychange")));
      expect(harness.clock.rafs.size).toBe(0);
      expect(harness.clock.timers.size).toBe(0);
      expect(catTransforms(harness.root)).toEqual(paused);
      hidden = false;
      flush(() => document.dispatchEvent(new Event("visibilitychange")));
      expect(harness.clock.rafs.size).toBe(1);
      expect(catTransforms(harness.root)).toEqual(paused);
      harness.view.unmount();
      expect(harness.clock.rafs.size).toBe(0);
      expect(harness.clock.timers.size).toBe(0);
    } finally {
      if (hiddenDesc) Object.defineProperty(document, "hidden", hiddenDesc);
      else delete (document as { hidden?: unknown }).hidden;
    }
  });

  it("closes Grok Bot eyes about their centers in the 620–880 ms window without moving the body", async () => {
    const harness = await mountRosterAvatar({
      width: 76,
      picture: { engine: "grokbot", shape: "blob", gaze: "up", colour: "blue" },
    });
    const eyes = () => Array.from(harness.root.querySelectorAll("[data-grokbot-eyes] path"));
    const body = () => harness.root.querySelector("[data-grokbot-body]");
    expect(harness.clock.timers.size).toBe(1);
    expect(harness.clock.rafs.size).toBe(0);
    harness.clock.advanceTimers(620);
    expect(harness.clock.rafs.size).toBe(1);
    harness.clock.frame(100);
    expect(eyes().every((eye) => eye.getAttribute("transform")?.includes("scale(1 0.35)"))).toBe(
      true,
    );
    expect(body()?.getAttribute("transform")).toBeNull();
    expect(harness.root.querySelector("svg")?.getAttribute("data-grokbot-settling")).toBeNull();
    harness.clock.frame(40);
    expect(eyes().every((eye) => eye.getAttribute("transform")?.includes("scale(1 0.35)"))).toBe(
      true,
    );
    harness.clock.frame(120);
    expect(eyes().every((eye) => eye.getAttribute("transform") === null)).toBe(true);
    expect(harness.clock.rafs.size).toBe(0);
    expect(harness.clock.timers.size).toBe(1);
    harness.view.unmount();
  });

  it("keeps Pixel Guild still when the sprite scale is not whole-pixel aligned", async () => {
    const misaligned = await mountRosterAvatar({
      width: 76,
      picture: { engine: "pixel_guild", companion: "die", variant: "a" },
    });
    expect(misaligned.root.getAttribute("data-avatar-motion-active")).toBeNull();
    expect(misaligned.root.querySelector("svg")?.style.transform).toBe("");
    expect(misaligned.clock.timers.size).toBe(0);
    expect(misaligned.clock.rafs.size).toBe(0);
    misaligned.view.unmount();
  });

  it("nudges an aligned Pixel Guild sprite by one CSS pixel once for 140 ms", async () => {
    const aligned = await mountRosterAvatar({
      width: 96,
      size: "xl",
      picture: { engine: "pixel_guild", companion: "die", variant: "a" },
    });
    const svg = () => aligned.root.querySelector("svg");
    expect(aligned.root.getAttribute("data-avatar-motion-active")).toBe("true");
    expect(svg()?.style.transform).toBe("translateY(-1px)");
    expect(aligned.clock.timers.size).toBe(1);
    expect(aligned.clock.rafs.size).toBe(0);
    aligned.clock.advanceTimers(140);
    expect(svg()?.style.transform).toBe("");
    expect(aligned.clock.timers.size).toBe(0);
    aligned.clock.advanceTimers(1000);
    expect(svg()?.style.transform).toBe("");
    aligned.view.unmount();
  });

  it("keeps Gummy still under roster-work", async () => {
    const gummy = await mountRosterAvatar({
      width: 76,
      picture: { engine: "gummy", material: "raspberry" },
    });
    expect(gummy.root.getAttribute("data-avatar-motion-active")).toBeNull();
    expect(gummy.root.querySelector("img")).toBeTruthy();
    expect(gummy.clock.timers.size).toBe(0);
    expect(gummy.clock.rafs.size).toBe(0);
    gummy.view.unmount();
  });

  it("keeps Vermilion on its still 01 image under roster-work", async () => {
    const vermilion = await mountRosterAvatar({
      width: 76,
      picture: { engine: "vermilion" },
    });
    expect(vermilion.root.getAttribute("data-avatar-motion-active")).toBeNull();
    expect(vermilion.root.querySelector("canvas")).toBeNull();
    expect(vermilion.clock.timers.size).toBe(0);
    expect(vermilion.clock.rafs.size).toBe(0);
    vermilion.view.unmount();
  });

  it("does not map an unadmitted unread row to the working engine state", async () => {
    const harness = await mountRosterAvatar({ width: 71, state: "unread" });
    const svg = () => harness.root.querySelector("svg");
    expect(harness.root.getAttribute("data-avatar-motion")).toBe("roster-work");
    expect(harness.root.getAttribute("data-avatar-motion-active")).toBeNull();
    expect(svg()?.getAttribute("data-cat-state")).toBe("idle");

    harness.resize.trigger(harness.root, [resizeEntry(harness.root, 72)]);
    await waitFor(() => expect(svg()?.getAttribute("data-cat-state")).toBe("working"));
    expect(harness.root.getAttribute("data-avatar-motion-active")).toBe("true");
    expect(harness.clock.timers.size).toBe(1);
    harness.view.unmount();
  });

  it("marks Cat Ears roster-work active from 72 px", async () => {
    const harness = await mountRosterAvatar({
      width: 72,
      picture: { engine: "cat_ears", cat: "listen", colour: "blue" },
    });
    expect(harness.root.getAttribute("data-avatar-motion-active")).toBe("true");
    harness.resize.trigger(harness.root, [resizeEntry(harness.root, 96)]);
    await waitFor(() =>
      expect(harness.root.getAttribute("data-avatar-motion-active")).toBe("true"),
    );
    harness.view.unmount();
  });

  it("marks Grok Bot roster-work active from 72 px", async () => {
    const harness = await mountRosterAvatar({
      width: 72,
      picture: { engine: "grokbot", shape: "blob", gaze: "up", colour: "blue" },
    });
    expect(harness.root.getAttribute("data-avatar-motion-active")).toBe("true");
    harness.resize.trigger(harness.root, [resizeEntry(harness.root, 96)]);
    await waitFor(() =>
      expect(harness.root.getAttribute("data-avatar-motion-active")).toBe("true"),
    );
    harness.view.unmount();
  });

  it("moves the Cat Ears right paw and its cutout together", async () => {
    const harness = await mountRosterAvatar({
      width: 76,
      picture: { engine: "cat_ears", cat: "listen", colour: "blue" },
    });
    const paw = () =>
      harness.root.querySelector('[data-cat-foot="right"]')?.getAttribute("transform");
    const cutout = () =>
      harness.root.querySelector('[data-cat-foot-cutout="right"]')?.getAttribute("transform");
    expect(paw()).toBeTruthy();
    expect(cutout()).toBe(paw());

    harness.clock.advanceTimers(300);
    harness.clock.frame(1460);
    expect(paw()).toContain("translate(0 -10) rotate(3 182 203)");
    expect(cutout()).toBe(paw());
    harness.clock.frame(290);
    expect(paw()).toContain("translate(0 1.6) rotate(-0.5 182 203)");
    expect(cutout()).toBe(paw());
    harness.view.unmount();
  });

  it("keeps the full front preview ahead of the roster-work tier", async () => {
    const harness = await mountRosterAvatar({ width: 76, pose: "front" });
    expect(harness.root.getAttribute("data-avatar-motion")).toBe("roster-work");
    expect(harness.root.getAttribute("data-avatar-motion-active")).toBeNull();
    const svg = () => harness.root.querySelector("svg");
    expect(svg()?.getAttribute("data-cat-animating")).toBe("true");
    expect(harness.clock.rafs.size).toBeGreaterThan(0);
    expect(harness.clock.timers.size).toBe(0);
    harness.view.unmount();
  });

  it("keeps the visible rest phase when paused and resumed mid-rest", async () => {
    const harness = await mountRosterAvatar({ width: 76, io: true, visible: false });
    const svg = () => harness.root.querySelector("svg");
    expect(harness.clock.timers.size).toBe(0);
    flush(() => harness.io?.trigger(true));
    expect(svg()?.getAttribute("data-cat-animating")).toBe("true");
    expect(harness.clock.timers.size).toBe(1);
    harness.clock.advanceTimers(300);
    harness.clock.frame(2500);
    expect(harness.clock.rafs.size).toBe(0);
    expect(harness.clock.timers.size).toBe(1);
    const restPose = catTransforms(harness.root);

    harness.clock.advanceTimers(2000);
    flush(() => harness.io?.trigger(false));
    expect(svg()?.getAttribute("data-cat-animating")).toBeNull();
    expect(harness.clock.rafs.size).toBe(0);
    expect(harness.clock.timers.size).toBe(0);
    expect(catTransforms(harness.root)).toEqual(restPose);

    harness.clock.now += 10_000;
    flush(() => harness.io?.trigger(true));
    expect(svg()?.getAttribute("data-cat-animating")).toBe("true");
    expect(harness.clock.rafs.size).toBe(0);
    expect(harness.clock.timers.size).toBe(1);
    expect(catTransforms(harness.root)).toEqual(restPose);
    const timer = [...harness.clock.timers.values()][0];
    expect((timer?.due ?? 0) - harness.clock.now).toBe(3900);

    harness.clock.advanceTimers(3899);
    expect(harness.clock.rafs.size).toBe(0);
    harness.clock.advanceTimers(1);
    expect(harness.clock.rafs.size).toBe(1);
    expect(harness.clock.timers.size).toBe(0);
    expect(catTransforms(harness.root)).toEqual(restPose);
    harness.clock.frame(460);
    expect(
      catTransforms(harness.root).eyes.every((value) => value?.includes("scale(1.26 0.22)")),
    ).toBe(true);
    harness.view.unmount();
  });

  it("does not repeat the Pixel Guild nudge when the aligned box width changes", async () => {
    const aligned = await mountRosterAvatar({
      width: 96,
      size: "xl",
      picture: { engine: "pixel_guild", companion: "die", variant: "a" },
    });
    const svg = () => aligned.root.querySelector("svg");
    expect(svg()?.style.transform).toBe("translateY(-1px)");
    aligned.clock.advanceTimers(140);
    expect(svg()?.style.transform).toBe("");
    expect(aligned.clock.timers.size).toBe(0);

    aligned.resize.trigger(aligned.root, [resizeEntry(aligned.root, 128)]);
    await waitFor(() =>
      expect(aligned.root.getAttribute("data-avatar-motion-active")).toBe("true"),
    );
    expect(svg()?.style.transform).toBe("");
    expect(aligned.clock.timers.size).toBe(0);
    aligned.view.unmount();
  });
});
