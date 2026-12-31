// The viewer's complete touch, pointer, wheel, and keyboard gesture engine.
// The controller is plain logic with injectable time/frame callbacks so its
// state machine, thresholds, anchor math, clamping, and cancellation can be
// tested without a DOM. `useLightboxGesture` wraps it with Solid state.

import { type Accessor, createSignal, onCleanup } from "solid-js";

export interface GesturePoint {
  x: number;
  y: number;
  time: number;
}

export interface GestureStage {
  width: number;
  height: number;
}

export interface LightboxGestureState {
  index: number;
  zoom: number;
  x: number;
  y: number;
  fit: number;
  maxZoom: number;
  baseWidth: number;
  baseHeight: number;
  read: boolean;
  tall: boolean;
  pull: number;
  swipe: number;
  swipeDirection: -1 | 0 | 1;
  easing: boolean;
  dragging: boolean;
  pinching: boolean;
  elastic: boolean;
  pulling: boolean;
  backgroundShade: number;
  imageScale: number;
  percent: number;
  canPan: boolean;
  zoomed: boolean;
}

export interface LightboxGesturePointer extends GesturePoint {
  id: number;
  pointerType?: string;
  touch?: boolean;
  button?: number;
  onImage?: boolean;
}

export interface LightboxWheelInput {
  deltaX?: number;
  deltaY: number;
  deltaMode?: number;
  ctrlKey?: boolean;
  metaKey?: boolean;
  x: number;
  y: number;
  time?: number;
}

export interface LightboxGestureOptions {
  stageWidth?: number;
  stageHeight?: number;
  desktop?: boolean;
  naturalWidth?: number;
  naturalHeight?: number;
  imageCount?: number;
  index?: number;
  reducedMotion?: () => boolean;
  isMobile?: () => boolean;
  isChromeHidden?: () => boolean;
  onChange?: (state: LightboxGestureState) => void;
  onClose?: () => void;
  onStep?: (delta: -1 | 1) => void;
  onToggleChrome?: () => void;
  now?: () => number;
  requestFrame?: (callback: FrameRequestCallback) => number;
  cancelFrame?: (handle: number) => void;
}

interface PinchState {
  x: number;
  y: number;
  d: number;
  live: boolean;
}

interface DragState {
  pointerId: number;
  start: GesturePoint;
  startX: number;
  startY: number;
  pan: boolean;
  touch: boolean;
  moved: boolean;
  farthest: number;
  history: GesturePoint[];
  axis: "x" | "y" | "pan" | null;
  onImage: boolean;
}

const DOUBLE_TAP_MS = 300;
const DOUBLE_TAP_DISTANCE = 24;
const TAP_MAX_DISTANCE = 10;
const TAP_MAX_MS = 350;
const TAP_DELAY_MS = 301;
const PAN_LOCK_DISTANCE = 6;
const SWIPE_LOCK_DISTANCE = 10;
const SWIPE_RATIO = 1.2;
const PULL_LOCK_DISTANCE = 12;
const PULL_RATIO = 1.5;
const PULL_DISTANCE = 80;
const PULL_VELOCITY = 0.55;
const SWIPE_VELOCITY = 0.45;
const PULL_MAX = 260;
const SWIPE_EDGE_RESISTANCE = 0.32;
const PINCH_MIN_ELASTIC = 0.85;
const PINCH_MAX_ELASTIC = 1.15;
const LONG_RATIO = 2.6;
const LONG_MIN_WIDTH = 320;
const DESKTOP_SIDE_RESERVE = 48;
const LONG_WIDTH_FRACTION = 0.92;
const KEY_ZOOM_STEP = 1.35;
const KEY_PAN_STEP = 80;
const WHEEL_STEP = 1.18;
const INERTIA_MIN_SPEED = 0.35;
const INERTIA_STOP_SPEED = 0.025;

function clamp(value: number, min: number, max: number): number {
  return Math.min(Math.max(value, min), max);
}

/** Base fit of the natural image into the stage, capped so small images stay crisp. */
export function lightboxFit(
  stageWidth: number,
  stageHeight: number,
  naturalWidth: number,
  naturalHeight: number,
  desktop: boolean,
  downscaledPreview = false,
): number {
  if (stageWidth <= 0 || stageHeight <= 0 || naturalWidth <= 0 || naturalHeight <= 0) return 1;
  const availableWidth = Math.max(1, stageWidth - (desktop ? DESKTOP_SIDE_RESERVE : 0));
  const widthFit = availableWidth / naturalWidth;
  const heightFit = stageHeight / naturalHeight;
  const fit = Math.min(widthFit, heightFit, downscaledPreview ? Number.POSITIVE_INFINITY : 1);
  return fit > 0 ? fit : 1;
}

/** Relative zoom ceiling: at least 4x, up to 2x real pixels, capped at 8x. */
export function lightboxMaxZoom(fit: number): number {
  if (fit <= 0) return 8;
  return Math.min(Math.max(4, 2 / fit), 8);
}

/** Whether a screenshot is long enough to open at screen-width reading scale. */
export function isLongImage(naturalWidth: number, naturalHeight: number): boolean {
  return naturalWidth >= LONG_MIN_WIDTH && naturalHeight / Math.max(1, naturalWidth) > LONG_RATIO;
}

/** Clamp a translation on one axis to the overflow of the rendered image. */
export function clampTranslation(value: number, renderedSize: number, stageSize: number): number {
  const limit = Math.max(0, (renderedSize - stageSize) / 2);
  const result = clamp(value, -limit, limit);
  return result === 0 ? 0 : result;
}

/** Anchor-preserving zoom formula: t' = newAnchor + (t - oldAnchor) * z'/z. */
export function anchoredTranslation(
  translation: number,
  oldZoom: number,
  newZoom: number,
  oldAnchor: number,
  newAnchor: number,
): number {
  if (oldZoom <= 0) return translation;
  return newAnchor + (translation - oldAnchor) * (newZoom / oldZoom);
}

export function swipeDistanceThreshold(stageWidth: number): number {
  return Math.min(stageWidth * 0.25, 110);
}

export function longImageDefaultZoom(
  stageWidth: number,
  naturalWidth: number,
  fit: number,
  downscaledPreview = false,
): number {
  if (naturalWidth <= 0 || fit <= 0) return 1;
  const rawScale = (LONG_WIDTH_FRACTION * stageWidth) / naturalWidth;
  const scale = downscaledPreview ? rawScale : Math.min(rawScale, 1);
  return Math.max(1, scale / fit);
}

export class LightboxGestureController {
  private readonly options: LightboxGestureOptions;
  private destroyed = false;
  private interactive = true;

  private stageWidth: number;
  private stageHeight: number;
  private desktop: boolean;
  private naturalWidth: number;
  private naturalHeight: number;
  private fit = 1;
  private maxZoom = 4;
  private baseWidth = 0;
  private baseHeight = 0;
  private tall = false;
  private read = false;

  private index: number;
  private imageCount: number;

  private zoom = 1;
  private x = 0;
  private y = 0;
  private pull = 0;
  private swipe = 0;
  private swipeDirection: -1 | 0 | 1 = 0;
  private easing = false;
  private dragging = false;
  private pinching = false;

  private pointers = new Map<number, GesturePoint>();
  private pinch: PinchState | null = null;
  private drag: DragState | null = null;
  private lastTap: GesturePoint | null = null;
  private tapTimer: ReturnType<typeof setTimeout> | undefined;
  private inertiaFrame: number | null = null;

  constructor(options: LightboxGestureOptions = {}) {
    this.options = options;
    this.stageWidth = options.stageWidth ?? 0;
    this.stageHeight = options.stageHeight ?? 0;
    this.desktop = options.desktop ?? true;
    this.naturalWidth = options.naturalWidth ?? 0;
    this.naturalHeight = options.naturalHeight ?? 0;
    this.imageCount = Math.max(1, options.imageCount ?? 1);
    this.index = clamp(options.index ?? 0, 0, this.imageCount - 1);
    if (this.naturalWidth > 0 && this.naturalHeight > 0) {
      this.recompute({ reset: true });
    }
  }

  private now(): number {
    if (this.options.now) return this.options.now();
    return typeof performance !== "undefined" ? performance.now() : Date.now();
  }

  private reducedMotion(): boolean {
    return this.options.reducedMotion?.() === true;
  }

  private mobile(): boolean {
    return this.options.isMobile?.() === true;
  }

  private requestFrame(callback: FrameRequestCallback): number {
    if (this.options.requestFrame) return this.options.requestFrame(callback);
    if (typeof requestAnimationFrame === "function") return requestAnimationFrame(callback);
    return setTimeout(() => callback(this.now()), 16) as unknown as number;
  }

  private cancelFrame(handle: number): void {
    if (this.options.cancelFrame) {
      this.options.cancelFrame(handle);
      return;
    }
    if (typeof cancelAnimationFrame === "function") cancelAnimationFrame(handle);
    else clearTimeout(handle as unknown as ReturnType<typeof setTimeout>);
  }

  private hasImage(): boolean {
    return this.naturalWidth > 0 && this.naturalHeight > 0 && this.baseWidth > 0;
  }

  private bounds(): [number, number] {
    const limitX = Math.max(0, (this.baseWidth * this.zoom - this.stageWidth) / 2);
    const limitY = Math.max(0, (this.baseHeight * this.zoom - this.stageHeight) / 2);
    return [limitX, limitY];
  }

  private clampPosition(): void {
    this.x = clampTranslation(this.x, this.baseWidth * this.zoom, this.stageWidth);
    this.y = clampTranslation(this.y, this.baseHeight * this.zoom, this.stageHeight);
  }

  private isOverflowing(): boolean {
    return (
      this.baseWidth * this.zoom > this.stageWidth + 0.5 ||
      this.baseHeight * this.zoom > this.stageHeight + 0.5
    );
  }

  private canPan(): boolean {
    return this.zoom > 1.02 || this.read || this.isOverflowing();
  }

  private canPull(): boolean {
    if (this.zoom > 1.02) return false;
    if (!this.tall) return true;
    const [, limitY] = this.bounds();
    return this.y >= limitY - 2;
  }

  private elastic(): boolean {
    return this.zoom < 1 || this.zoom > this.maxZoom;
  }

  private pullProgress(): number {
    return clamp(this.pull / 160, 0, 1);
  }

  snapshot(): LightboxGestureState {
    const progress = this.pullProgress();
    return {
      index: this.index,
      zoom: this.zoom,
      x: this.x,
      y: this.y,
      fit: this.fit,
      maxZoom: this.maxZoom,
      baseWidth: this.baseWidth,
      baseHeight: this.baseHeight,
      read: this.read,
      tall: this.tall,
      pull: this.pull,
      swipe: this.swipe,
      swipeDirection: this.swipeDirection,
      easing: this.easing,
      dragging: this.dragging,
      pinching: this.pinching,
      elastic: this.elastic(),
      pulling: this.pull > 18,
      backgroundShade: 1 - 0.75 * progress,
      imageScale: this.zoom * (1 - 0.12 * progress),
      percent: Math.round(100 * this.zoom),
      canPan: this.canPan(),
      zoomed: this.zoom > 1.05,
    };
  }

  private emit(): void {
    if (this.destroyed) return;
    this.options.onChange?.(this.snapshot());
  }

  private recompute(options: { reset: boolean; preview?: boolean }): void {
    if (!(this.naturalWidth > 0 && this.naturalHeight > 0)) {
      this.fit = 1;
      this.maxZoom = lightboxMaxZoom(1);
      this.baseWidth = 0;
      this.baseHeight = 0;
      this.tall = false;
      this.read = false;
      this.zoom = 1;
      this.x = 0;
      this.y = 0;
      return;
    }
    const downscaledPreview =
      options.preview === true && Math.max(this.naturalWidth, this.naturalHeight) >= 960;
    this.fit = lightboxFit(
      this.stageWidth,
      this.stageHeight,
      this.naturalWidth,
      this.naturalHeight,
      this.desktop,
      downscaledPreview,
    );
    this.maxZoom = lightboxMaxZoom(this.fit);
    this.baseWidth = this.naturalWidth * this.fit;
    this.baseHeight = this.naturalHeight * this.fit;
    this.tall =
      isLongImage(this.naturalWidth, this.naturalHeight) ||
      (downscaledPreview && this.naturalHeight / Math.max(1, this.naturalWidth) > LONG_RATIO);

    if (options.reset) {
      this.zoom = 1;
      this.x = 0;
      this.y = 0;
      this.read = false;
      if (this.tall) {
        const readingZoom = longImageDefaultZoom(
          this.stageWidth,
          this.naturalWidth,
          this.fit,
          downscaledPreview,
        );
        if (readingZoom > 1) {
          this.zoom = Math.min(readingZoom, this.maxZoom);
          this.read = true;
          const [, limitY] = this.bounds();
          this.y = limitY;
        }
      }
      this.pull = 0;
      this.swipe = 0;
      this.swipeDirection = 0;
      this.easing = false;
    } else {
      if (!this.tall && this.read) {
        this.read = false;
        this.zoom = 1;
        this.x = 0;
        this.y = 0;
      }
      this.zoom = clamp(this.zoom, 1, this.maxZoom);
      if (this.read) {
        const [, limitY] = this.bounds();
        this.y = limitY;
      } else {
        this.clampPosition();
      }
    }
  }

  setStage(width: number, height: number, desktop = this.desktop): void {
    this.stageWidth = Math.max(0, width);
    this.stageHeight = Math.max(0, height);
    this.desktop = desktop;
    if (this.hasImage()) this.recompute({ reset: false });
    this.emit();
  }

  setDesktop(desktop: boolean): void {
    if (this.desktop === desktop) return;
    this.desktop = desktop;
    if (this.hasImage()) this.recompute({ reset: false });
    this.emit();
  }

  setImage(
    width: number,
    height: number,
    options: { reset?: boolean; preview?: boolean } = {},
  ): void {
    this.naturalWidth = Math.max(0, width);
    this.naturalHeight = Math.max(0, height);
    this.recompute({ reset: options.reset === true, preview: options.preview === true });
    this.emit();
  }

  clearImage(): void {
    this.stopMotion();
    this.pointers.clear();
    this.pinch = null;
    this.drag = null;
    this.lastTap = null;
    this.dragging = false;
    this.pinching = false;
    this.naturalWidth = 0;
    this.naturalHeight = 0;
    this.recompute({ reset: true });
    this.emit();
  }

  setImageCount(count: number): void {
    this.imageCount = Math.max(1, count);
    this.index = clamp(this.index, 0, this.imageCount - 1);
    this.emit();
  }

  setIndex(index: number): void {
    const next = clamp(index, 0, this.imageCount - 1);
    if (next === this.index) return;
    this.index = next;
    this.emit();
  }

  setInteractive(interactive: boolean): void {
    if (this.interactive === interactive) return;
    this.interactive = interactive;
    if (!interactive) this.interrupt();
  }

  isTracking(pointerId: number): boolean {
    return this.pointers.has(pointerId);
  }

  private cancelPendingTap(): void {
    if (this.tapTimer !== undefined) {
      clearTimeout(this.tapTimer);
      this.tapTimer = undefined;
    }
  }

  private cancelInertia(): void {
    if (this.inertiaFrame !== null) {
      this.cancelFrame(this.inertiaFrame);
      this.inertiaFrame = null;
    }
  }

  private stopMotion(): void {
    this.cancelInertia();
    this.cancelPendingTap();
    this.easing = false;
  }

  private clearGestures(): void {
    this.pointers.clear();
    this.pinch = null;
    this.drag = null;
    this.lastTap = null;
    this.dragging = false;
    this.pinching = false;
  }

  private settleGesture(animate: boolean): void {
    this.swipe = 0;
    this.swipeDirection = 0;
    this.pull = 0;
    this.easing = animate && !this.reducedMotion();
    if (this.zoom < 1 || this.zoom > this.maxZoom) {
      this.zoom = clamp(this.zoom, 1, this.maxZoom);
      this.clampPosition();
    } else {
      this.clampPosition();
    }
    this.emit();
  }

  private applyZoom(
    nextZoom: number,
    newAnchor: GesturePoint | { x: number; y: number },
    oldAnchor: GesturePoint | { x: number; y: number },
    options: { elastic?: boolean; animate?: boolean } = {},
  ): void {
    if (!this.hasImage()) return;
    this.cancelInertia();
    const min = options.elastic === true ? PINCH_MIN_ELASTIC : 1;
    const max = options.elastic === true ? this.maxZoom * PINCH_MAX_ELASTIC : this.maxZoom;
    const target = clamp(nextZoom, min, max);
    const nextX = anchoredTranslation(this.x, this.zoom, target, oldAnchor.x, newAnchor.x);
    const nextY = anchoredTranslation(this.y, this.zoom, target, oldAnchor.y, newAnchor.y);
    this.x = nextX === 0 ? 0 : nextX;
    this.y = nextY === 0 ? 0 : nextY;
    this.zoom = target;
    this.read = false;
    this.pull = 0;
    this.swipe = 0;
    this.swipeDirection = 0;
    this.clampPosition();
    this.easing = options.animate === true && !this.reducedMotion();
    this.emit();
  }

  zoomTo(
    zoom: number,
    newAnchor: { x: number; y: number } = { x: 0, y: 0 },
    oldAnchor: { x: number; y: number } = newAnchor,
    options: { elastic?: boolean; animate?: boolean } = {},
  ): void {
    this.applyZoom(zoom, newAnchor, oldAnchor, options);
  }

  zoomBy(
    factor: number,
    anchor: { x: number; y: number } = { x: 0, y: 0 },
    options: { animate?: boolean } = {},
  ): void {
    if (!this.hasImage()) return;
    this.stopMotion();
    this.zoomTo(this.zoom * factor, anchor, anchor, {
      animate: options.animate === true,
    });
  }

  zoomIn(): void {
    this.zoomBy(KEY_ZOOM_STEP, { x: 0, y: 0 }, { animate: true });
  }

  zoomOut(): void {
    this.zoomBy(1 / KEY_ZOOM_STEP, { x: 0, y: 0 }, { animate: true });
  }

  resetView(animate = true): void {
    if (!this.hasImage()) return;
    this.stopMotion();
    this.applyZoom(1, { x: 0, y: 0 }, { x: 0, y: 0 }, { animate });
  }

  actualSize(animate = true): void {
    if (!this.hasImage()) return;
    this.stopMotion();
    const actual = Math.abs(this.zoom * this.fit - 1) < 0.001;
    let target: number;
    if (actual) {
      target = this.fit >= 0.95 ? clamp(Math.max(2.2, 1 / this.fit), 2, this.maxZoom) : 1;
    } else {
      target = clamp(1 / this.fit, 1, this.maxZoom);
    }
    this.applyZoom(target, { x: 0, y: 0 }, { x: 0, y: 0 }, { animate });
  }

  toggleFitActual(): void {
    if (!this.hasImage()) return;
    if (this.zoom > 1.001) this.resetView(true);
    else this.actualSize(true);
  }

  panBy(dx: number, dy: number, animate = true): void {
    if (!this.hasImage()) return;
    this.stopMotion();
    this.x += dx;
    this.y += dy;
    this.clampPosition();
    this.read = false;
    this.easing = animate && !this.reducedMotion();
    this.emit();
  }

  private step(delta: -1 | 1): boolean {
    const next = this.index + delta;
    if (next < 0 || next >= this.imageCount) return false;
    this.stopMotion();
    this.index = next;
    this.zoom = 1;
    this.x = 0;
    this.y = 0;
    this.read = false;
    this.pull = 0;
    this.swipe = 0;
    this.swipeDirection = 0;
    this.easing = false;
    this.clampPosition();
    this.options.onStep?.(delta);
    this.emit();
    return true;
  }

  private requestStep(delta: -1 | 1): boolean {
    return this.step(delta);
  }

  private performDoubleTap(point: GesturePoint, touch: boolean): void {
    if (!this.hasImage()) return;
    if (this.zoom > 1.05) {
      this.applyZoom(1, { x: 0, y: 0 }, { x: 0, y: 0 }, { animate: true });
      return;
    }
    let target: number;
    if (touch || this.mobile()) {
      target = clamp(Math.max(2.2, 1 / this.fit), 2, this.maxZoom);
    } else if (this.fit >= 0.95) {
      target = clamp(Math.max(2.2, 1 / this.fit), 1, this.maxZoom);
    } else {
      target = clamp(1 / this.fit, 1, this.maxZoom);
    }
    this.applyZoom(
      target,
      { x: point.x, y: point.y },
      { x: point.x, y: point.y },
      { animate: true },
    );
  }

  pointerDown(input: LightboxGesturePointer): boolean {
    if (this.destroyed || !this.interactive) return false;
    if (input.button !== undefined && input.button !== 0) return false;
    if (this.pointers.size >= 2) return false;
    this.stopMotion();
    if (this.pull !== 0 || this.swipe !== 0) this.settleGesture(false);
    const point: GesturePoint = { x: input.x, y: input.y, time: input.time };
    this.pointers.set(input.id, point);
    if (this.pointers.size === 2) {
      this.cancelPendingTap();
      this.lastTap = null;
      this.drag = null;
      this.dragging = false;
      const [first, second] = [...this.pointers.values()] as [GesturePoint, GesturePoint];
      this.pinch = {
        x: (first.x + second.x) / 2,
        y: (first.y + second.y) / 2,
        d: Math.max(3, Math.hypot(first.x - second.x, first.y - second.y)),
        live: false,
      };
      this.pinching = true;
      this.emit();
      return true;
    }
    const touch = this.mobile() || input.pointerType === "touch" || input.touch === true;
    const pan = this.hasImage() && this.canPan();
    this.drag = {
      pointerId: input.id,
      start: point,
      startX: this.x,
      startY: this.y,
      pan,
      touch,
      moved: false,
      farthest: 0,
      history: [point],
      axis: pan ? "pan" : null,
      onImage: input.onImage === true,
    };
    this.dragging = false;
    return true;
  }

  private currentPinch(): { x: number; y: number; d: number } | null {
    if (this.pointers.size < 2) return null;
    const [first, second] = [...this.pointers.values()] as [GesturePoint, GesturePoint];
    return {
      x: (first.x + second.x) / 2,
      y: (first.y + second.y) / 2,
      d: Math.max(3, Math.hypot(first.x - second.x, first.y - second.y)),
    };
  }

  pointerMove(input: LightboxGesturePointer): boolean {
    if (this.destroyed || !this.pointers.has(input.id)) return false;
    const point: GesturePoint = { x: input.x, y: input.y, time: input.time };
    this.pointers.set(input.id, point);

    if (this.pointers.size >= 2) {
      const current = this.currentPinch();
      if (!current) return false;
      const previous = this.pinch;
      if (!previous) {
        this.pinch = { ...current, live: false };
        return false;
      }
      if (
        !previous.live &&
        Math.abs(current.d - previous.d) <= 4 &&
        Math.hypot(current.x - previous.x, current.y - previous.y) <= 4
      ) {
        return false;
      }
      this.applyZoom(
        this.zoom * (current.d / previous.d),
        { x: current.x, y: current.y },
        { x: previous.x, y: previous.y },
        { elastic: true, animate: false },
      );
      this.pinch = { ...current, live: true };
      return true;
    }

    const drag = this.drag;
    if (!drag) return false;
    const dx = point.x - drag.start.x;
    const dy = point.y - drag.start.y;
    const dist = Math.hypot(dx, dy);
    drag.farthest = Math.max(drag.farthest, dist);
    drag.history.push(point);
    while (drag.history.length > 1 && point.time - (drag.history[0]?.time ?? point.time) > 100) {
      drag.history.shift();
    }

    if (drag.pan) {
      if (!drag.moved && dist <= PAN_LOCK_DISTANCE) return false;
      drag.moved = true;
      drag.axis = "pan";
      this.lastTap = null;
      this.x = drag.startX + dx;
      this.y = drag.startY + dy;
      this.clampPosition();
      this.read = false;
      this.dragging = true;
      this.easing = false;
      this.emit();
      return true;
    }

    if (!drag.touch) return false;

    if (!drag.axis) {
      if (
        this.imageCount > 1 &&
        Math.abs(dx) > SWIPE_LOCK_DISTANCE &&
        Math.abs(dx) > Math.abs(dy) * SWIPE_RATIO
      ) {
        drag.axis = "x";
      } else if (dy > PULL_LOCK_DISTANCE && dy > Math.abs(dx) * PULL_RATIO && this.canPull()) {
        drag.axis = "y";
      } else {
        return false;
      }
      drag.moved = true;
      this.lastTap = null;
      this.cancelPendingTap();
    }

    if (drag.axis === "x") {
      const direction: -1 | 1 = dx > 0 ? -1 : 1;
      const targetIndex = this.index + direction;
      const valid = targetIndex >= 0 && targetIndex < this.imageCount;
      this.swipe = valid ? dx : dx * SWIPE_EDGE_RESISTANCE;
      this.swipeDirection = valid ? direction : 0;
      this.pull = 0;
      this.easing = false;
      this.emit();
      return true;
    }

    if (drag.axis === "y") {
      this.swipe = 0;
      this.swipeDirection = 0;
      this.pull = clamp(dy, 0, PULL_MAX);
      this.easing = false;
      this.emit();
      return true;
    }
    return false;
  }

  private velocityOf(drag: DragState, point: GesturePoint): [number, number] {
    const from = drag.history.find((entry) => point.time - entry.time <= 100) ?? point;
    const dt = Math.max(12, point.time - from.time);
    return [(point.x - from.x) / dt, (point.y - from.y) / dt];
  }

  private startInertia(vx: number, vy: number): void {
    this.cancelInertia();
    let speedX = clamp(vx, -2.5, 2.5);
    let speedY = clamp(vy, -2.5, 2.5);
    let last = this.now();
    const tick = (now: number) => {
      if (this.destroyed) {
        this.inertiaFrame = null;
        return;
      }
      if (this.pointers.size > 0) {
        this.inertiaFrame = null;
        return;
      }
      const dt = clamp(now - last, 1, 32);
      last = now;
      const [limitX, limitY] = this.bounds();
      const damp = Math.exp(-dt / 146);
      const advance = (position: number, speed: number, limit: number): [number, number] => {
        const room = limit - Math.sign(speed) * position;
        if (room < 0.35) return [position, 0];
        const factor = clamp(room / 45, 0.12, 1);
        return [
          clamp(position + speed * dt * factor, -limit, limit),
          speed * damp * (0.76 + 0.24 * factor),
        ];
      };
      [this.x, speedX] = advance(this.x, speedX, limitX);
      [this.y, speedY] = advance(this.y, speedY, limitY);
      this.easing = false;
      this.emit();
      if (Math.hypot(speedX, speedY) > INERTIA_STOP_SPEED) {
        this.inertiaFrame = this.requestFrame(tick);
      } else {
        this.inertiaFrame = null;
      }
    };
    this.inertiaFrame = this.requestFrame(tick);
  }

  pointerUp(input: LightboxGesturePointer): boolean {
    if (this.destroyed || !this.pointers.has(input.id)) return false;
    const point: GesturePoint = { x: input.x, y: input.y, time: input.time };
    this.pointers.delete(input.id);

    if (this.pointers.size > 0) {
      this.pinch = null;
      this.pinching = false;
      const remaining = [...this.pointers.values()][0];
      if (remaining) {
        this.drag = {
          pointerId: [...this.pointers.keys()][0] ?? input.id,
          start: { ...remaining },
          startX: this.x,
          startY: this.y,
          pan: true,
          touch: true,
          moved: true,
          farthest: 0,
          history: [{ ...remaining }],
          axis: "pan",
          onImage: false,
        };
        this.dragging = this.canPan();
      }
      this.emit();
      return true;
    }

    const drag = this.drag;
    this.drag = null;
    this.pinch = null;
    this.pinching = false;
    this.dragging = false;
    if (!drag) {
      this.emit();
      return true;
    }

    const dx = point.x - drag.start.x;
    const dy = point.y - drag.start.y;
    const dist = Math.hypot(dx, dy);
    drag.farthest = Math.max(drag.farthest, dist);

    if (drag.moved) {
      const [vx, vy] = this.velocityOf(drag, point);
      if (drag.axis === "y") {
        if (dy >= PULL_DISTANCE || (dy > 0 && vy > PULL_VELOCITY)) {
          this.options.onClose?.();
        } else {
          this.settleGesture(true);
        }
        return true;
      }
      if (drag.axis === "x") {
        const threshold = swipeDistanceThreshold(this.stageWidth);
        if (Math.abs(dx) > threshold || Math.abs(vx) > SWIPE_VELOCITY) {
          const direction: -1 | 1 = dx < 0 ? 1 : -1;
          if (this.requestStep(direction)) return true;
        }
        this.settleGesture(true);
        return true;
      }
      if (drag.pan) {
        if (
          drag.touch &&
          !this.reducedMotion() &&
          this.zoom > 1.02 &&
          this.zoom <= this.maxZoom &&
          Math.hypot(vx, vy) > INERTIA_MIN_SPEED
        ) {
          this.startInertia(vx, vy);
        } else {
          this.settleGesture(true);
        }
        return true;
      }
      this.settleGesture(true);
      return true;
    }

    if (
      point.time - drag.start.time >= TAP_MAX_MS ||
      Math.max(drag.farthest, dist) >= TAP_MAX_DISTANCE
    ) {
      this.lastTap = null;
      return true;
    }

    if (!drag.touch) {
      if (this.options.isChromeHidden?.() === true) {
        this.lastTap = null;
        this.options.onToggleChrome?.();
        return true;
      }
      if (!drag.onImage && this.zoom <= 1.001) {
        this.lastTap = null;
        this.options.onClose?.();
        return true;
      }
    }

    if (
      this.lastTap &&
      point.time - this.lastTap.time <= DOUBLE_TAP_MS &&
      Math.hypot(point.x - this.lastTap.x, point.y - this.lastTap.y) < DOUBLE_TAP_DISTANCE
    ) {
      this.lastTap = null;
      this.cancelPendingTap();
      this.performDoubleTap(point, drag.touch);
      return true;
    }

    this.lastTap = { x: point.x, y: point.y, time: point.time };
    this.cancelPendingTap();
    const touch = drag.touch;
    this.tapTimer = setTimeout(() => {
      this.tapTimer = undefined;
      if (this.destroyed) return;
      if (touch) {
        this.options.onToggleChrome?.();
      } else if (this.options.isChromeHidden?.() === true) {
        this.options.onToggleChrome?.();
      }
      this.lastTap = null;
    }, TAP_DELAY_MS);
    return true;
  }

  pointerCancel(pointerId?: number): void {
    if (pointerId !== undefined && !this.pointers.has(pointerId)) return;
    this.interrupt();
  }

  /** Cancels every active pointer, pending tap, and inertia, and restores a legal view. */
  interrupt(): void {
    if (this.destroyed) return;
    this.stopMotion();
    this.clearGestures();
    this.swipe = 0;
    this.swipeDirection = 0;
    this.pull = 0;
    this.easing = false;
    if (this.zoom < 1 || this.zoom > this.maxZoom) {
      this.zoom = clamp(this.zoom, 1, this.maxZoom);
    }
    this.clampPosition();
    this.emit();
  }

  wheel(input: LightboxWheelInput): boolean {
    if (this.destroyed || !this.interactive || !this.hasImage()) return false;
    this.stopMotion();
    this.easing = false;
    this.pull = 0;
    this.swipe = 0;
    this.swipeDirection = 0;
    const anchor = { x: input.x, y: input.y };
    if (this.read && input.ctrlKey !== true && input.metaKey !== true) {
      const factor = input.deltaMode === 1 ? 16 : 1;
      this.y -= input.deltaY * factor;
      this.clampPosition();
      this.emit();
      return true;
    }
    const modifier = input.ctrlKey === true || input.metaKey === true;
    const ticks = input.deltaY * (input.deltaMode ? 1 / 3 : modifier ? 0.045 : 0.01);
    const step = WHEEL_STEP ** clamp(-ticks, -3, 3);
    const target = clamp(this.zoom * step, 1, this.maxZoom);
    if (Math.abs(target - this.zoom) < 1e-6) {
      this.emit();
      return true;
    }
    this.applyZoom(target, anchor, anchor, { animate: false });
    return true;
  }

  keyDown(
    key: string,
    modifiers: { ctrlKey?: boolean; metaKey?: boolean; altKey?: boolean } = {},
  ): boolean {
    if (this.destroyed) return false;
    if (modifiers.ctrlKey === true || modifiers.metaKey === true || modifiers.altKey === true) {
      return false;
    }
    if (key === "+" || key === "=") {
      this.zoomIn();
      return true;
    }
    if (key === "-" || key === "_") {
      this.zoomOut();
      return true;
    }
    if (key === "0") {
      this.resetView(true);
      return true;
    }
    if (key === "1") {
      this.actualSize(true);
      return true;
    }
    if (key === "[") {
      this.step(-1);
      return true;
    }
    if (key === "]") {
      this.step(1);
      return true;
    }
    if (key === "ArrowLeft" || key === "ArrowRight" || key === "ArrowUp" || key === "ArrowDown") {
      if (this.zoom <= 1.001) {
        if (key === "ArrowLeft") this.step(-1);
        else if (key === "ArrowRight") this.step(1);
        return true;
      }
      if (!this.hasImage()) return true;
      const dx = key === "ArrowLeft" ? KEY_PAN_STEP : key === "ArrowRight" ? -KEY_PAN_STEP : 0;
      const dy = key === "ArrowUp" ? KEY_PAN_STEP : key === "ArrowDown" ? -KEY_PAN_STEP : 0;
      this.panBy(dx, dy, true);
      return true;
    }
    return false;
  }

  destroy(): void {
    if (this.destroyed) return;
    this.destroyed = true;
    this.stopMotion();
    this.pointers.clear();
    this.pinch = null;
    this.drag = null;
    this.lastTap = null;
  }
}

export function createLightboxGesture(
  options: LightboxGestureOptions = {},
): LightboxGestureController {
  return new LightboxGestureController(options);
}

export interface UseLightboxGestureResult {
  gesture: LightboxGestureController;
  state: Accessor<LightboxGestureState>;
}

export function useLightboxGesture(
  options: Omit<LightboxGestureOptions, "onChange"> = {},
): UseLightboxGestureResult {
  let deliver: (state: LightboxGestureState) => void = () => {};
  const gesture = new LightboxGestureController({
    ...options,
    onChange: (state) => deliver(state),
  });
  const [state, setState] = createSignal<LightboxGestureState>(gesture.snapshot());
  deliver = setState;
  onCleanup(() => gesture.destroy());
  return { gesture, state };
}
