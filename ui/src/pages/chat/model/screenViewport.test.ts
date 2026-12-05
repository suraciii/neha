import { describe, expect, it } from "vitest";

import {
  clampScale,
  clampTransform,
  fitScale,
  fitTransform,
  isFitted,
  maxScale,
  panBy,
  steppedScale,
  zoomAt,
  zoomPercent,
} from "./screenViewport";

const display = { width: 1280, height: 800 };
const phone = { width: 390, height: 640 };
const wide = { width: 900, height: 520 };

describe("fitting a screen's picture to its frame", () => {
  it("fits the whole display into the frame and centers it", () => {
    const fit = fitTransform(display, phone);
    const scale = 390 / 1280;
    expect(fit.scale).toBeCloseTo(scale, 6);
    expect(fit.x).toBeCloseTo(0, 6);
    expect(fit.y).toBeCloseTo((640 - 800 * scale) / 2, 6);
    expect(isFitted(fit, display, phone)).toBe(true);
  });

  it("takes the narrower of the frame's two ratios", () => {
    expect(fitScale(display, wide)).toBeCloseTo(520 / 800, 6);
    expect(fitScale({ width: 100, height: 200 }, { width: 400, height: 400 })).toBe(2);
  });

  it("keeps a picture larger than its frame centered", () => {
    const smaller = { width: 640, height: 320 };
    const fit = fitTransform(smaller, wide);
    // The display is shorter than its frame, so the fitted height is smaller
    // than the room and the picture leaves equal bands above and below.
    expect(fit.scale).toBeCloseTo(900 / 640, 6);
    expect(fit.y).toBeCloseTo((520 - 320 * fit.scale) / 2, 6);
  });

  it("reads a missing measurement as the unscaled picture", () => {
    expect(fitTransform(display, { width: 0, height: 0 })).toEqual({ scale: 1, x: 0, y: 0 });
    expect(fitScale({ width: 0, height: 800 }, phone)).toBe(1);
  });
});

describe("zooming around a point", () => {
  it("keeps the point under the reader fixed", () => {
    // A frame shorter than the display's own ratio leaves no empty band at
    // this zoom, so every point can stay under the finger.
    const frame = { width: 390, height: 400 };
    const fit = fitTransform(display, frame);
    const focus = { x: 300, y: 200 };
    const zoomed = zoomAt(fit, fit.scale * 3, display, frame, focus);
    // The point under the finger maps back to the same display pixel before
    // and after the zoom.
    const before = (focus.x - fit.x) / fit.scale;
    const after = (focus.x - zoomed.x) / zoomed.scale;
    expect(after).toBeCloseTo(before, 6);
    expect((focus.y - zoomed.y) / zoomed.scale).toBeCloseTo((focus.y - fit.y) / fit.scale, 6);
  });

  it("never zooms out past the fit or in past the ceiling", () => {
    const fit = fitTransform(display, phone);
    const out = zoomAt(fit, 0.1, display, phone, { x: 0, y: 0 });
    expect(out.scale).toBeCloseTo(fit.scale, 6);
    const max = maxScale(fit.scale);
    expect(max).toBe(3);
    const inPast = zoomAt(fit, 99, display, phone, { x: 0, y: 0 });
    expect(inPast.scale).toBe(3);
  });

  it("keeps a fitted picture centered while zooming", () => {
    const fit = fitTransform(display, wide);
    const zoomed = zoomAt(fit, fit.scale * 2, display, wide, { x: 450, y: 260 });
    const left = zoomed.x;
    const right = wide.width - (zoomed.x + display.width * zoomed.scale);
    expect(left).toBeCloseTo(right, 6);
  });
});

describe("panning and clamping", () => {
  it("stops a zoomed picture from sliding past its frame", () => {
    const zoomed = zoomAt(fitTransform(display, phone), 1.5, display, phone, { x: 195, y: 320 });
    const far = panBy(zoomed, display, phone, 10_000, 10_000);
    expect(far.x).toBe(0);
    expect(far.y).toBe(0);
    const back = panBy(far, display, phone, -10_000, -10_000);
    expect(back.x).toBeCloseTo(phone.width - display.width * far.scale, 6);
    expect(back.y).toBeCloseTo(phone.height - display.height * far.scale, 6);
  });

  it("centers the dimension the fitted picture leaves empty", () => {
    const frame = { width: 1000, height: 900 };
    const fit = fitTransform(display, frame);
    const clamped = clampTransform({ ...fit, x: -400, y: -200 }, display, frame);
    expect(clamped.x).toBe(0);
    expect(clamped.y).toBeCloseTo((frame.height - display.height * fit.scale) / 2, 6);
  });

  it("clamps a scale to its own range", () => {
    expect(clampScale(0.01, 0.3)).toBe(0.3);
    expect(clampScale(9, 0.3)).toBe(3);
    expect(clampScale(Number.NaN, 0.3)).toBe(0.3);
  });
});

describe("the toolbar's zoom", () => {
  it("steps up from the fit and down again", () => {
    const fit = fitTransform(display, phone);
    const up = steppedScale(fit, display, phone, 1);
    expect(up).toBeCloseTo(fit.scale * 1.5, 6);
    const down = steppedScale({ ...fit, scale: up }, display, phone, -1);
    expect(down).toBeCloseTo(fit.scale, 6);
  });

  it("shows a percentage of the display's own pixels", () => {
    expect(zoomPercent(0.3047)).toBe(30);
    expect(zoomPercent(1)).toBe(100);
  });
});
