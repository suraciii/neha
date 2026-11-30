import { cleanup, render } from "@solidjs/testing-library";
import { afterEach, describe, expect, it } from "vitest";

import BotAvatar, {
  BOT_COLOURS,
  BOT_SHAPES,
  type BotState,
  botColour,
  botShape,
} from "./BotAvatar";

afterEach(cleanup);

const STATES: BotState[] = ["idle", "working", "waiting", "blocked", "thinking", "done", "unread"];
const SIZES = ["sm", "md", "lg"] as const;

// A deterministic corpus: the hash never sees a clock or a random seed.
const NAMES = Array.from({ length: 200 }, (_, index) => `Bot ${index}`);
// The derivation is pure, so reachability can be checked over a much larger
// corpus without rendering anything.
const CORPUS = Array.from({ length: 5000 }, (_, index) => `Bot ${index}`);

// The product's catalogues, in the order the product lists them: the order is
// part of the derivation, so it is stated here rather than derived.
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

  it("carries the product's twenty-six shapes and eleven colours, in product order", () => {
    // The index is the contract: shape = hash % 26 and colour = the next band
    // % 11. Reordering either list would repaint every Bot, so the lists are
    // stated literally, not only counted.
    expect(BOT_SHAPES).toEqual(PRODUCT_SHAPES);
    expect(BOT_COLOURS).toEqual(PRODUCT_COLOURS);
  });

  it("reaches every one of the 26 x 11 pictures, and only those", () => {
    // The derivation is deterministic and pure, so the corpus covers every
    // shape, every colour, and every combination: 286 pairs out of 5000 names.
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
    for (const name of NAMES) {
      const picture = draw(name);
      expect(BOT_SHAPES).toContain(picture.shape);
      expect(BOT_COLOURS).toContain(picture.colour);
      expect(picture.shape).toBe(botShape(name));
      expect(picture.colour).toBe(botColour(name));
    }
  });

  it("keeps the pinned picture for a name, so a derivation change repaints every Bot", () => {
    // The derivation is the contract: FNV-1a then SplitMix32, shape = hash % 26
    // and colour = the next band % 11. A different divisor, a reordered list, or
    // a changed finalizer would repaint every Bot; these names pin the result.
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
      const picture = draw(name);
      expect(picture.shape, name).toBe(shape);
      expect(picture.colour, name).toBe(colour);
      cleanup();
    }
  });

  it("draws every silhouette as one closed path, and no two silhouettes alike", () => {
    // The picture is drawn, not assembled from images: each shape is one
    // filled path in the 32-unit box, and the 26 paths are distinct.
    const seen = new Map<string, string>();
    for (const name of CORPUS) {
      const shape = botShape(name);
      if (seen.has(shape)) continue;
      const view = render(() => <BotAvatar name={name} />);
      const paths = Array.from(view.container.querySelectorAll(".bav__shape"));
      expect(paths, `${shape} draws one path`).toHaveLength(1);
      const data = paths[0]!.getAttribute("d");
      expect(data, `${shape} has path data`).toBeTruthy();
      seen.set(shape, data!);
      cleanup();
    }
    expect(seen.size).toBe(26);
    expect(new Set(seen.values()).size).toBe(26);
  });

  it("keeps the shared eye pair identical on every silhouette", () => {
    const pairs = new Set<string>();
    for (const name of CORPUS.slice(0, 600)) {
      const view = render(() => <BotAvatar name={name} />);
      const eyes = Array.from(view.container.querySelectorAll(".bav__eye"));
      expect(eyes, `${botShape(name)} carries the pair`).toHaveLength(2);
      pairs.add(eyes.map((eye) => eye.getAttribute("d") ?? "").join("|"));
      cleanup();
    }
    expect(pairs.size).toBe(1);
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

  it("draws the chart's two thick rounded capsules at the measured size", () => {
    // The reference chart's blue 71px avatar normalizes to a pair outline of
    // ~12.6 x 9.2 units with ~47.7 units² of painted white in the 32-unit
    // box (the earlier "~23" figure was a mis-measure and is not the design).
    // Each eye is a capsule: two straight sides and two rounded caps, the
    // left leaning "/" and the right "\", tops converging toward the centre.
    // The test flattens the rendered cubics, so a thin slash, a parallel
    // pair, or a flipped lean all fail it.
    const view = render(() => <BotAvatar name="Ada" />);
    const paths = Array.from(view.container.querySelectorAll(".bav__eye")).map(
      (eye) => eye.getAttribute("d") ?? "",
    );
    expect(paths).toHaveLength(2);
    for (const path of paths) {
      // Two rounded caps, one per end.
      expect(path.match(/C/g), "a capsule has two rounded caps").toHaveLength(2);
    }

    type Point = [number, number];
    const flatten = (path: string): Point[] => {
      const commands = path.match(/[MLCZ]|-?\d+(?:\.\d+)?/g) ?? [];
      const points: Point[] = [];
      let command = "";
      let numbers: number[] = [];
      let current: Point = [0, 0];
      let start: Point = [0, 0];
      const curve = (from: Point, p1: Point, p2: Point, to: Point): Point[] => {
        const drawn: Point[] = [];
        for (let step = 1; step <= 16; step += 1) {
          const t = step / 16;
          const left = 1 - t;
          drawn.push([
            left ** 3 * from[0] +
              3 * left ** 2 * t * p1[0] +
              3 * left * t ** 2 * p2[0] +
              t ** 3 * to[0],
            left ** 3 * from[1] +
              3 * left ** 2 * t * p1[1] +
              3 * left * t ** 2 * p2[1] +
              t ** 3 * to[1],
          ]);
        }
        return drawn;
      };
      for (const token of commands) {
        if ("MLCZ".includes(token) && token.length === 1) {
          command = token;
          numbers = [];
          continue;
        }
        numbers.push(Number(token));
        if (command === "M" && numbers.length === 2) {
          current = [numbers[0]!, numbers[1]!];
          start = current;
          points.push(current);
          numbers = [];
        } else if (command === "L" && numbers.length === 2) {
          current = [numbers[0]!, numbers[1]!];
          points.push(current);
          numbers = [];
        } else if (command === "C" && numbers.length === 6) {
          const p1: Point = [numbers[0]!, numbers[1]!];
          const p2: Point = [numbers[2]!, numbers[3]!];
          const to: Point = [numbers[4]!, numbers[5]!];
          points.push(...curve(current, p1, p2, to));
          current = to;
          numbers = [];
        } else if (command === "Z") {
          points.push(start);
          numbers = [];
        }
      }
      return points;
    };

    const polygons = paths.map(flatten);
    const points = polygons.flat();
    const width = Math.max(...points.map(([x]) => x)) - Math.min(...points.map(([x]) => x));
    const height = Math.max(...points.map(([, y]) => y)) - Math.min(...points.map(([, y]) => y));
    const area = polygons.reduce((sum, polygon) => {
      let twice = 0;
      for (let index = 0; index < polygon.length; index += 1) {
        const [x1, y1] = polygon[index]!;
        const [x2, y2] = polygon[(index + 1) % polygon.length]!;
        twice += x1 * y2 - x2 * y1;
      }
      return sum + Math.abs(twice) / 2;
    }, 0);
    // The flattened capsule area is ~44.5 units²; painted antialiasing adds
    // the rest up to the chart's ~47.7.
    expect(width, "the pair's outline is about 12.6 units wide").toBeGreaterThanOrEqual(12);
    expect(width, "the pair's outline is about 12.6 units wide").toBeLessThanOrEqual(13.2);
    expect(height, "the pair's outline is about 9.2 units tall").toBeGreaterThanOrEqual(8.7);
    expect(height, "the pair's outline is about 9.2 units tall").toBeLessThanOrEqual(9.8);
    expect(area, "the pair covers about 44-48 square units").toBeGreaterThanOrEqual(42);
    expect(area, "the pair covers about 44-48 square units").toBeLessThanOrEqual(48);

    // The left capsule leans "/" (its top sits right of its bottom) and the
    // right leans "\" (its top sits left of its bottom), so the pair's tops
    // converge toward the centre like the reference's marks.
    const topX = (polygon: Point[]) =>
      polygon.reduce((best, point) => (point[1] < best[1] ? point : best))[0];
    const bottomX = (polygon: Point[]) =>
      polygon.reduce((best, point) => (point[1] > best[1] ? point : best))[0];
    expect(topX(polygons[0]!), "the left eye leans /").toBeGreaterThan(bottomX(polygons[0]!));
    expect(topX(polygons[1]!), "the right eye leans \\").toBeLessThan(bottomX(polygons[1]!));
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
