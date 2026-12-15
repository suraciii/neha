import { describe, expect, it } from "vitest";

import {
  actualSizeScale,
  clampScale,
  clampTransform,
  fitScale,
  fitTransform,
  isFitted,
  maxScale,
  panBy,
  revealPoint,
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

  it("offers 100% for the Fit toggle unless the display already fits larger", () => {
    expect(actualSizeScale(fitScale(display, phone))).toBe(1);
    expect(actualSizeScale(2)).toBe(2);
    expect(actualSizeScale(Number.NaN)).toBe(1);
    expect(actualSizeScale(0)).toBe(1);
  });
});

describe("revealing a point above a soft keyboard", () => {
  const zoomed = { scale: 2, x: -100, y: 0 };
  const bounds = { top: 0, bottom: 400 };

  it("leaves a visible point alone and ignores invalid sizes or points", () => {
    // The point sits at y = 0 + 100 * 2 = 200, inside the band.
    const visible = revealPoint(zoomed, display, phone, { x: 100, y: 100 }, bounds);
    expect(visible).toBe(zoomed);
    expect(
      revealPoint(
        { scale: 1, x: 0, y: 0 },
        { width: 0, height: 800 },
        phone,
        { x: 0, y: 0 },
        bounds,
      ),
    ).toEqual({ scale: 1, x: 0, y: 0 });
    expect(revealPoint(zoomed, display, phone, { x: Number.NaN, y: 100 }, bounds)).toBe(zoomed);
    expect(revealPoint(zoomed, display, phone, { x: 100, y: 100 }, { top: 400, bottom: 0 })).toBe(
      zoomed,
    );
  });

  it("moves a point cropped at the bottom or the top to two-fifths of the band", () => {
    // y = 0 + 300 * 2 = 600 is below the 400px band; the picture moves up so
    // it lands at 400 * 0.4 = 160, keeping the scale and horizontal offset.
    const up = revealPoint(zoomed, display, phone, { x: 300, y: 300 }, bounds);
    expect(up).toEqual({ scale: 2, x: -100, y: -440 });
    expect(up.y + 300 * up.scale).toBeCloseTo(160, 6);

    // y = -700 + 200 * 2 = -300 is above the band {100..500}; the picture
    // moves down so the point lands at 100 + 400 * 0.4 = 260.
    const down = revealPoint(
      { scale: 2, x: -100, y: -700 },
      display,
      phone,
      { x: 300, y: 200 },
      { top: 100, bottom: 500 },
    );
    expect(down).toEqual({ scale: 2, x: -100, y: -140 });
    expect(down.y + 200 * down.scale).toBeCloseTo(260, 6);
  });

  it("clamps at the picture's edges instead of uncovering the frame", () => {
    // At scale 1 the display is 800px tall in a 640px frame, so y is bounded
    // by [-160, 0]; a point 700px down cannot reach 160px and stops at -160.
    const bottom = revealPoint(
      { scale: 1, x: 0, y: 0 },
      display,
      phone,
      { x: 100, y: 700 },
      bounds,
    );
    expect(bottom).toEqual({ scale: 1, x: 0, y: -160 });
    // A point above the band with the picture already at the top stays put.
    const top = revealPoint(
      { scale: 1, x: 0, y: 0 },
      display,
      phone,
      { x: 100, y: 50 },
      { top: 100, bottom: 400 },
    );
    expect(top).toEqual({ scale: 1, x: 0, y: 0 });
  });
});
