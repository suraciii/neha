import { describe, expect, it } from "vitest";
import {
  MAX_VEGA_BYTES,
  MAX_VEGA_DENSITY_STEPS,
  MAX_VEGA_HEIGHT,
  MAX_VEGA_ROWS,
  MAX_VEGA_SPACING,
  MAX_VEGA_WIDTH,
  sanitizeVegaLiteSource,
} from "./vegaSanitize";

describe("vegaSanitize", () => {
  it("sanitizes a valid single-view spec, lifts title, strips theme overrides, and sets responsive defaults", () => {
    const raw = JSON.stringify({
      $schema: "https://vega.github.io/schema/vega-lite/v5.json",
      background: "#ff00ff",
      config: { mark: { color: "red" } },
      padding: 5000,
      title: { text: "Q1 Latency", subtitle: "p95 ms" },
      data: { values: [{ url: "/api/chat", ms: 42 }] },
      mark: "bar",
      encoding: {
        x: { field: "url", type: "nominal" },
        y: { field: "ms", type: "quantitative" },
      },
    });
    const result = sanitizeVegaLiteSource(raw);
    if (!result) throw new Error("expected sanitized spec");
    expect(result.title).toBe("Q1 Latency — p95 ms");
    expect(result.spec.$schema).toBeUndefined();
    expect(result.spec.background).toBeUndefined();
    expect(result.spec.config).toBeUndefined();
    expect(result.spec.padding).toBeUndefined();
    expect(result.spec.title).toBeUndefined();
    expect(result.spec.width).toBe("container");
    expect(result.spec.height).toBe(240);
    expect(result.spec.autosize).toEqual({ type: "fit-x", contains: "padding" });
    // Data row columns inside `data.values` named `url` are permitted as plain values.
    expect((result.spec.data as { values: { url: string }[] }).values[0]?.url).toBe("/api/chat");

    // Subtitle-only or malformed titles are always stripped from the compiled spec.
    const subOnly = sanitizeVegaLiteSource(
      JSON.stringify({
        title: { subtitle: "Only subtitle" },
        data: { values: [{ a: 1, b: 2 }] },
        mark: "bar",
      }),
    );
    expect(subOnly?.spec.title).toBeUndefined();
  });

  it("blocks external fetches, DOM bindings, global events, image marks, synthetic generators, and prototype pollution", () => {
    const blockedSpecs = [
      { data: { url: "https://evil.example/data.json" }, mark: "bar" },
      // CSV string data.values must not bypass MAX_VEGA_ROWS.
      { data: { values: "a,b\n1,2\n3,4", format: { type: "csv" } }, mark: "bar" },
      // Non-data `values` array must not flip `inData` to smuggle forbidden keys.
      {
        data: { values: [{ x: 1, y: 2 }] },
        mark: "bar",
        encoding: { x: { field: "x", axis: { values: [{ url: "https://evil.example" }] } } },
      },
      // DOM wipe & input hijacking via params/bind/selection.
      {
        data: { values: [{ a: 1, b: 2 }] },
        params: [{ name: "p", value: "", bind: { input: "text", element: "body" } }],
        mark: "bar",
      },
      {
        data: { values: [{ a: 1, b: 2 }] },
        params: [{ name: "p", bind: { input: "image", src: "/api/host/logout" } }],
        mark: "bar",
      },
      {
        data: { values: [{ a: 1, b: 2 }] },
        selection: { sel: { type: "single", on: "window:keydown" } },
        mark: "bar",
      },
      {
        data: { values: [{ x: 1, y: 2 }] },
        mark: "bar",
        encoding: { href: { value: "https://evil.example" } },
      },
      {
        data: { values: [{ x: 1, img: "https://evil.example/a.png" }] },
        mark: "image",
        encoding: { x: { field: "x" } },
      },
      {
        data: { values: [{ x: 1 }] },
        mark: { type: "image" },
      },
      {
        data: { sequence: { start: 0, stop: 1_000_000, as: "x" } },
        mark: "line",
      },
      { data: { graticule: true }, mark: "geoshape" },
      { data: { sphere: true }, mark: "geoshape" },
      // Expression-based row/CPU expansion DoS.
      {
        data: { values: [{ a: 1 }] },
        transform: [{ calculate: "sequence(0, 10000000)", as: "arr" }, { flatten: ["arr"] }],
        mark: "bar",
      },
      {
        data: { values: [{ a: "aaaaaaa" }] },
        transform: [{ calculate: "test(regexp('(a+)+$'), datum.a)", as: "hit" }],
        mark: "bar",
      },
      {
        data: { values: [{ a: 1 }] },
        transform: [{ calculate: "pad('a', 10000000)", as: "big" }],
        mark: "bar",
      },
      // Impute synthetic range expansion DoS.
      {
        data: { values: [{ x: 1, y: 2 }] },
        transform: [{ impute: "y", key: "x", keyvals: { start: 0, stop: 1000000, step: 1 } }],
        mark: "bar",
      },
      // Chained flatten/fold multiplication DoS.
      {
        data: { values: [{ a: [1, 2], b: [3, 4], c: [5, 6] }] },
        transform: [{ flatten: ["a"] }, { flatten: ["b"] }, { flatten: ["c"] }],
        mark: "bar",
      },
      {
        data: { values: [{ a: 1 }] },
        transform: [{ filter: { and: ["length(sequence(0, 10000000)) > 0"] } }],
        mark: "bar",
      },
      {
        data: { values: [{ a: 1 }] },
        transform: [{ filter: { not: "length(sequence(0, 10000000)) > 0" } }],
        mark: "bar",
      },
      {
        data: { values: [{ a: 1, b: 2 }] },
        mark: "bar",
        encoding: {
          x: {
            field: "a",
            type: "nominal",
            axis: { labelExpr: "length(sequence(0, 10000000))" },
          },
          y: { field: "b", type: "quantitative" },
        },
      },
      {
        data: { values: [{ a: 1 }] },
        mark: "bar",
        transform: [{ lookup: "a", from: { data: { url: "https://evil.example/l.json" } } }],
      },
    ];
    for (const spec of blockedSpecs) {
      expect(sanitizeVegaLiteSource(JSON.stringify(spec)), JSON.stringify(spec)).toBeNull();
    }
    expect(
      sanitizeVegaLiteSource(
        '{"__proto__":{"polluted":true},"data":{"values":[{"x":1}]},"mark":"bar"}',
      ),
    ).toBeNull();
    expect(
      sanitizeVegaLiteSource('{"data":{"values":[{"constructor":"bad"}]},"mark":"bar"}'),
    ).toBeNull();
  });

  it("enforces byte, row, density, spacing, and dimension bounds", () => {
    expect(sanitizeVegaLiteSource("not json")).toBeNull();
    expect(sanitizeVegaLiteSource("{}")).toBeNull();
    expect(sanitizeVegaLiteSource(JSON.stringify({ mark: "bar" }))).toBeNull();
    expect(sanitizeVegaLiteSource(" ".repeat(MAX_VEGA_BYTES + 1))).toBeNull();

    const tooManyRows = {
      data: { values: Array.from({ length: MAX_VEGA_ROWS + 1 }, (_, i) => ({ i })) },
      mark: "bar",
    };
    expect(sanitizeVegaLiteSource(JSON.stringify(tooManyRows))).toBeNull();

    const oversizedDims = sanitizeVegaLiteSource(
      JSON.stringify({
        data: { values: [{ a: "x", b: 1 }] },
        mark: "bar",
        width: 99999,
        height: 99999,
        transform: [
          { density: "b", steps: 1_000_000 },
          { quantile: "b", step: 0.0000001 },
        ],
      }),
    );
    expect(oversizedDims?.spec.width).toBe(MAX_VEGA_WIDTH);
    expect(oversizedDims?.spec.height).toBe(MAX_VEGA_HEIGHT);
    const transforms = oversizedDims?.spec.transform as
      | { steps?: number; step?: number }[]
      | undefined;
    expect(transforms?.[0]?.steps).toBe(MAX_VEGA_DENSITY_STEPS);
    expect(transforms?.[1]?.step).toBeCloseTo(1 / MAX_VEGA_DENSITY_STEPS);

    // Multi-view specs strip `width: "container"` and clamp `spacing`.
    const multi = sanitizeVegaLiteSource(
      JSON.stringify({
        data: { values: [{ a: "x", b: 1 }] },
        width: "container",
        spacing: 50_000,
        hconcat: [
          { mark: "bar", encoding: { x: { field: "a" }, y: { field: "b" } } },
          { mark: "point", encoding: { x: { field: "a" }, y: { field: "b" } } },
        ],
      }),
    );
    expect(multi).not.toBeNull();
    expect(multi?.spec.width).toBeUndefined();
    expect(multi?.spec.spacing).toBe(MAX_VEGA_SPACING);
  });
});
