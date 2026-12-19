// The Screen panel's picture viewport: the display's pixel size, the frame it
// fits, the local transform (fit or manual), and the zoom, pan, and keyboard
// reveal actions that move it. Owns the viewport element and frame/display
// observers; the panel keeps the connection, input bridge, and gestures.
import { createMemo, createSignal } from "solid-js";
import type { ScreenSize, ScreenTransform } from "../model/screenViewport";
import {
  actualSizeScale,
  clampScale,
  clampTransform,
  fitScale,
  fitTransform,
  isFitted,
  maxScale,
  panBy,
  steppedScale,
  zoomAt,
} from "../model/screenViewport";

export interface ScreenViewportInputs {
  host: () => HTMLElement | undefined;
  keyboardOpen: () => boolean;
  stageAnimation: (animate: boolean) => void;
  stopInertia: () => void;
}

export function createScreenViewport(inputs: ScreenViewportInputs) {
  const { host, keyboardOpen, stageAnimation, stopInertia } = inputs;

  // The picture's own size in display pixels, and the frame the panel gives it.
  const [display, setDisplay] = createSignal<ScreenSize | null>(null);
  const [frame, setFrame] = createSignal<ScreenSize>({ width: 0, height: 0 });
  // The local transform: one scale for the whole picture, and its offset in
  // the frame. Fit mode keeps the whole display visible as the frame changes;
  // a manual transform is remembered and clamped when either size changes.
  const [manualView, setManualView] = createSignal<ScreenTransform | null>(null);
  const [fitMode, setFitMode] = createSignal(true);
  let viewport: HTMLDivElement | undefined;
  let displayObserver: ResizeObserver | null = null;
  let frameHeightWhileClosed = 0;
  let userAdjustedView = false;
  // The last picture size read from the canvas. A plain value keeps the
  // frame-buffer callback out of the reactive graph; the signal exists for the
  // JSX that lays the picture out.
  let knownDisplay: ScreenSize | null = null;
  // A memo, not an effect: the picture, the buttons, and the stage all read the
  // same transform in the flush that changed it.
  const view = createMemo((): ScreenTransform => {
    const size = display();
    const room = frame();
    if (!size || room.width <= 0 || room.height <= 0) {
      return manualView() ?? { scale: 1, x: 0, y: 0 };
    }
    if (fitMode()) return fitTransform(size, room);
    return clampTransform(manualView() ?? fitTransform(size, room), size, room);
  });

  const scaleToFit = () => fitScale(display() ?? { width: 0, height: 0 }, frame());
  const atFit = () => fitMode() || isFitted(view(), display() ?? { width: 0, height: 0 }, frame());
  const atHundred = () => !atFit() && Math.abs(view().scale - 1) < 0.001;
  const atCeiling = () => view().scale >= maxScale(scaleToFit()) - 0.001;
  // Whether the picture is larger than its frame, so a drag or an edge push
  // can move it. Fit mode and a frame larger than the picture cannot pan.
  const canPan = () => {
    const size = display();
    const room = frame();
    if (!size || room.width <= 0 || room.height <= 0) return false;
    const current = view();
    return (
      size.width * current.scale > room.width + 0.5 ||
      size.height * current.scale > room.height + 0.5
    );
  };
  // The frame buffer reports the desktop's size on its canvas. Reading it is
  // what makes "fit" possible: the panel asks for the picture's own size
  // rather than assuming a display.
  function readDisplay(element: HTMLElement | undefined = host()) {
    const canvas = element?.querySelector("canvas");
    if (!canvas || canvas.width <= 0 || canvas.height <= 0) return;
    const next = { width: canvas.width, height: canvas.height };
    if (knownDisplay?.width === next.width && knownDisplay.height === next.height) return;
    knownDisplay = next;
    setDisplay(next);
  }

  function stopObservingCanvas() {
    displayObserver?.disconnect();
    displayObserver = null;
  }

  function observeCanvas(element: HTMLElement, canvas: HTMLCanvasElement) {
    if (typeof ResizeObserver === "undefined") return;
    displayObserver = new ResizeObserver(() => readDisplay(element));
    displayObserver.observe(canvas);
  }

  function stopWatchingDisplay() {
    stopObservingCanvas();
    knownDisplay = null;
    setDisplay(null);
  }

  function measureFrame() {
    if (!viewport) return;
    const width = viewport.clientWidth;
    const height = viewport.clientHeight;
    const known = frame();
    if (known.width === width && known.height === height) return;
    setFrame({ width, height });
    if (height > 0 && !keyboardOpen()) frameHeightWhileClosed = height;
  }

  function fitPicture(animate = true) {
    if (!display()) return;
    stopInertia();
    userAdjustedView = true;
    stageAnimation(animate);
    setFitMode(true);
    setManualView(null);
  }

  // Zooms around one point of the frame. The point under the reader's finger
  // or pointer stays under it, then the bounds keep the frame covered. A
  // programmatic zoom settles with the stage transition; a gesture never does.
  function zoomPicture(factor: number, clientX: number, clientY: number, animate = false) {
    const element = viewport;
    const size = display();
    if (!element || !size) return;
    const rect = element.getBoundingClientRect();
    if (rect.width <= 0 || rect.height <= 0) return;
    stopInertia();
    userAdjustedView = true;
    stageAnimation(animate);
    const next = zoomAt(view(), clampScale(view().scale * factor, scaleToFit()), size, frame(), {
      x: clientX - rect.left,
      y: clientY - rect.top,
    });
    setFitMode(isFitted(next, size, frame()));
    setManualView(next);
  }

  function panPicture(dx: number, dy: number, animate = false) {
    const size = display();
    if (!size) return;
    const before = view();
    const next = panBy(before, size, frame(), dx, dy);
    // A clamped pan changes nothing: do not mark the view as user-adjusted
    // (which would cancel the keyboard reveal) or shake the transient rings.
    if (next.x === before.x && next.y === before.y && next.scale === before.scale) return;
    userAdjustedView = true;
    stageAnimation(animate);
    setManualView(next);
    if (!isFitted(next, size, frame())) setFitMode(false);
  }

  // A double click or double tap on a watched picture asks for the closer
  // look; the next one returns to the whole display.
  function togglePicture(clientX: number, clientY: number) {
    if (atFit()) {
      const target = Math.min(maxScale(scaleToFit()), Math.max(1, scaleToFit() * 2));
      zoomPicture(target / Math.max(view().scale, 0.001), clientX, clientY, true);
      return;
    }
    fitPicture(true);
  }

  function stepZoom(direction: -1 | 1) {
    const size = display();
    if (!size) return;
    stopInertia();
    userAdjustedView = true;
    stageAnimation(true);
    const next = zoomAt(view(), steppedScale(view(), size, frame(), direction), size, frame(), {
      x: frame().width / 2,
      y: frame().height / 2,
    });
    setFitMode(isFitted(next, size, frame()));
    setManualView(next);
  }

  // The zoom capsule toggles between the whole display and one display pixel
  // per CSS pixel (100%); from any other zoom it resets to Fit.
  function toggleFitHundred() {
    const size = display();
    if (!size) return;
    stopInertia();
    if (!atFit()) {
      fitPicture(true);
      return;
    }
    userAdjustedView = true;
    stageAnimation(true);
    const next = zoomAt(view(), actualSizeScale(scaleToFit()), size, frame(), {
      x: frame().width / 2,
      y: frame().height / 2,
    });
    setFitMode(isFitted(next, size, frame()));
    setManualView(next);
  }

  function userAdjusted(): boolean {
    return userAdjustedView;
  }

  function clearUserAdjusted(): void {
    userAdjustedView = false;
  }

  function frameHeightWhileClosedValue(): number {
    return frameHeightWhileClosed;
  }

  function setViewport(element: HTMLDivElement | undefined): void {
    viewport = element;
  }

  function viewportElement(): HTMLDivElement | undefined {
    return viewport;
  }

  return {
    display,
    setDisplay,
    frame,
    setFrame,
    manualView,
    setManualView,
    fitMode,
    setFitMode,
    view,
    scaleToFit,
    atFit,
    atHundred,
    atCeiling,
    canPan,
    setViewport,
    viewport: viewportElement,
    readDisplay,
    stopObservingCanvas,
    observeCanvas,
    stopWatchingDisplay,
    measureFrame,
    fitPicture,
    zoomPicture,
    panPicture,
    togglePicture,
    stepZoom,
    toggleFitHundred,
    userAdjusted,
    clearUserAdjusted,
    frameHeightWhileClosed: frameHeightWhileClosedValue,
  };
}
