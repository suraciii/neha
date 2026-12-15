// How the picture of a screen sits in the panel that shows it.
//
// The frame buffer draws the desktop at its own pixel size; fitting it to a
// phone would make that picture a fraction of the screen, and reading it asks
// the reader to zoom. This module owns the one transform: the whole display
// fits by default, pinch or the toolbar zooms around a point, and a zoomed
// picture pans within its frame without leaving the frame empty.
//
// Sizes are CSS pixels: the display's pixel size and the frame the panel gives
// it. The transform scales and translates the display's own picture.

export interface ScreenSize {
  width: number;
  height: number;
}

export interface ScreenTransform {
  // One display pixel in CSS pixels.
  scale: number;
  // The offset of the display's top-left corner inside the frame.
  x: number;
  y: number;
}

// The largest zoom a reader needs to read the smallest interface text, and the
// ceiling that keeps a gesture from turning the picture into a handful of
// pixels.
const MAX_SCALE = 3;

function usable(size: ScreenSize): boolean {
  return size.width > 0 && size.height > 0;
}

/** The scale that shows the whole display inside the frame. */
export function fitScale(display: ScreenSize, viewport: ScreenSize): number {
  if (!usable(display) || !usable(viewport)) return 1;
  return Math.min(viewport.width / display.width, viewport.height / display.height);
}

/** The largest scale this picture allows; a tiny display can fit larger than 1. */
export function maxScale(fit: number): number {
  return Math.max(MAX_SCALE, fit * 1.5);
}

/** Keeps a scale inside what the whole display and readable text allow. */
export function clampScale(scale: number, fit: number): number {
  if (!Number.isFinite(scale)) return fit;
  return Math.min(Math.max(scale, fit), maxScale(fit));
}

function centered(scale: number, display: ScreenSize, viewport: ScreenSize): ScreenTransform {
  return {
    scale,
    x: (viewport.width - display.width * scale) / 2,
    y: (viewport.height - display.height * scale) / 2,
  };
}

/** The transform that fits the whole display, centered in the frame. */
export function fitTransform(display: ScreenSize, viewport: ScreenSize): ScreenTransform {
  if (!usable(display) || !usable(viewport)) return { scale: 1, x: 0, y: 0 };
  return centered(fitScale(display, viewport), display, viewport);
}

/**
 * Keeps a transform usable in its frame: the scale stays inside its range, a
 * picture smaller than the frame is centered, and a larger one keeps the frame
 * covered instead of sliding past its own edge.
 */
export function clampTransform(
  transform: ScreenTransform,
  display: ScreenSize,
  viewport: ScreenSize,
): ScreenTransform {
  if (!usable(display) || !usable(viewport)) return transform;
  const scale = clampScale(transform.scale, fitScale(display, viewport));
  const width = display.width * scale;
  const height = display.height * scale;
  const roomX = viewport.width - width;
  const roomY = viewport.height - height;
  return {
    scale,
    x: roomX >= 0 ? roomX / 2 : Math.min(0, Math.max(roomX, transform.x)),
    y: roomY >= 0 ? roomY / 2 : Math.min(0, Math.max(roomY, transform.y)),
  };
}

/**
 * Zooms to `scale` while the point under `focus` stays under the reader's
 * finger or pointer. `focus` is measured in the frame's own coordinates.
 */
export function zoomAt(
  transform: ScreenTransform,
  scale: number,
  display: ScreenSize,
  viewport: ScreenSize,
  focus: { x: number; y: number },
): ScreenTransform {
  if (!usable(display) || !usable(viewport)) return transform;
  const next = clampScale(scale, fitScale(display, viewport));
  const current = transform.scale > 0 ? transform.scale : next;
  const ratio = next / current;
  return clampTransform(
    {
      scale: next,
      x: focus.x - (focus.x - transform.x) * ratio,
      y: focus.y - (focus.y - transform.y) * ratio,
    },
    display,
    viewport,
  );
}

/** Moves a zoomed picture by one pointer delta, kept inside its frame. */
export function panBy(
  transform: ScreenTransform,
  display: ScreenSize,
  viewport: ScreenSize,
  dx: number,
  dy: number,
): ScreenTransform {
  return clampTransform(
    { scale: transform.scale, x: transform.x + dx, y: transform.y + dy },
    display,
    viewport,
  );
}

/** Whether the transform shows the whole display, as Fit asks. */
export function isFitted(transform: ScreenTransform, display: ScreenSize, viewport: ScreenSize) {
  const fit = fitTransform(display, viewport);
  return (
    Math.abs(transform.scale - fit.scale) < 0.001 &&
    Math.abs(transform.x - fit.x) < 0.5 &&
    Math.abs(transform.y - fit.y) < 0.5
  );
}

// Where in the usable band a revealed point lands: a little above the band's
// middle, so the field the reader is typing into keeps context below it.
const REVEAL_RATIO = 0.4;

/**
 * Moves the picture so a display point stays in the vertical band a soft
 * keyboard leaves visible.
 *
 * `point` is in the display's own pixels, and `bounds` is the usable band in
 * the frame's CSS pixels. A point already inside the band leaves the picture
 * alone. A point above or below it moves the picture vertically until the
 * point sits around two-fifths of the way down the band, keeping the scale and
 * horizontal offset and clamping to the frame's cover and centering rules. A
 * missing size or point returns the transform unchanged.
 */
export function revealPoint(
  transform: ScreenTransform,
  display: ScreenSize,
  viewport: ScreenSize,
  point: { x: number; y: number },
  bounds: { top: number; bottom: number },
): ScreenTransform {
  if (!usable(display) || !usable(viewport)) return transform;
  if (!Number.isFinite(transform.scale) || transform.scale <= 0) return transform;
  if (!Number.isFinite(transform.x) || !Number.isFinite(transform.y)) return transform;
  if (!Number.isFinite(point.x) || !Number.isFinite(point.y)) return transform;
  if (!Number.isFinite(bounds.top) || !Number.isFinite(bounds.bottom)) return transform;
  const top = Math.min(Math.max(bounds.top, 0), viewport.height);
  const bottom = Math.min(Math.max(bounds.bottom, 0), viewport.height);
  if (bottom <= top) return transform;
  const screenY = transform.y + point.y * transform.scale;
  if (screenY >= top && screenY <= bottom) return transform;
  const target = top + (bottom - top) * REVEAL_RATIO;
  return clampTransform(
    {
      scale: transform.scale,
      x: transform.x,
      y: target - point.y * transform.scale,
    },
    display,
    viewport,
  );
}

/**
 * The zoom a button press asks for: one comfortable step up or down. A fitted
 * picture starts above the fit, so the first press is never a no-op.
 */
export function steppedScale(
  transform: ScreenTransform,
  display: ScreenSize,
  viewport: ScreenSize,
  direction: -1 | 1,
): number {
  const fit = fitScale(display, viewport);
  const from = isFitted(transform, display, viewport) ? fit : transform.scale;
  const step = direction > 0 ? 1.5 : 1 / 1.5;
  return clampScale(from * step, fit);
}

/** The zoom a percentage names, one display pixel as one CSS pixel at 100. */
export function zoomPercent(scale: number): number {
  return Math.round(scale * 100);
}

/**
 * The zoom a Fit / 100% toggle asks for: one display pixel per CSS pixel, or
 * the fitted scale when the whole display already fits larger than 1:1 and
 * cannot be shown smaller without leaving the frame.
 */
export function actualSizeScale(fit: number): number {
  if (!Number.isFinite(fit) || fit <= 0) return 1;
  return clampScale(1, fit);
}
