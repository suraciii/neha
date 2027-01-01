import {
  createEffect,
  createMemo,
  createSignal,
  createUniqueId,
  onCleanup,
  onSettled,
  Show,
  untrack,
} from "solid-js";
import { t } from "@/shared/i18n";
import {
  cancelDmReadWidthPreview,
  commitDmReadWidth,
  createMediaQuery,
  DM_FINE_POINTER_QUERY,
  DM_READ_WIDTH_DRAG_FACTOR,
  DM_READ_WIDTH_DRAG_THRESHOLD,
  DM_READ_WIDTH_KEY_LARGE_STEP,
  DM_READ_WIDTH_KEY_STEP,
  DM_READ_WIDTH_METER_FLIP,
  DM_READ_WIDTH_METER_OFFSET,
  DM_READ_WIDTH_MIN,
  DM_READ_WIDTH_TOP_ROOM,
  type DmReadWidthCommitResult,
  type DmWidthBounds,
  dmReadWidthLayout,
  dmReadWidthPreference,
  dmReadWidthPreview,
  dmReadWidthRevision,
  dmWidthBounds,
  dmWidthHandlesAvailable,
  NARROW_QUERY,
  previewDmReadWidth,
  resolveDmReadWidth,
} from "@/shared/lib/interaction";

type Edge = "left" | "right";
type ActiveMode = "hover" | "drag" | "keyboard";

interface DragState {
  pointerId: number;
  edge: Edge;
  element: HTMLElement;
  direction: 1 | -1;
  startL: number;
  originX: number;
  latestX: number;
  latestY: number;
  moved: boolean;
  frame: number | null;
}

type ReadingAnchor =
  | { kind: "bottom" }
  | { kind: "element"; element: HTMLElement; offset: number }
  | { kind: "scroll"; scrollTop: number };

const ANCHOR_SUBROWS =
  ".view-card__detail, .message-docs__row, .message-file-item, .md-table tbody tr";

function clamp(value: number, min: number, max: number): number {
  return Math.min(max, Math.max(min, value));
}

function requestFrame(callback: () => void): number {
  if (typeof requestAnimationFrame === "function") return requestAnimationFrame(callback);
  return window.setTimeout(callback, 16) as unknown as number;
}

function cancelFrame(frame: number): void {
  if (typeof cancelAnimationFrame === "function") cancelAnimationFrame(frame);
  else window.clearTimeout(frame);
}

export interface DmWidthHandlesProps {
  conversation: () => HTMLDivElement | undefined;
  view: () => HTMLDivElement | undefined;
  stream: () => HTMLDivElement | undefined;
  streamId: string;
  active: () => boolean;
}

interface HandleEnvironment {
  conversation: HTMLDivElement | undefined;
  stream: HTMLDivElement | undefined;
  view: HTMLDivElement | undefined;
  bounds: DmWidthBounds;
  narrow: boolean;
  pref: number | null;
  preview: number | null;
}

// The two invisible private-chat resize handles and their drag readout. The
// left handle mirrors the right keyboard separator for the pointer; the right
// one carries the one tab stop, ARIA values, and all keyboard resets.
export default function DmWidthHandles(props: DmWidthHandlesProps) {
  const narrow = createMediaQuery(NARROW_QUERY);
  const finePointer = createMediaQuery(DM_FINE_POINTER_QUERY);
  const layout = dmReadWidthLayout;
  const pref = dmReadWidthPreference;
  const preview = dmReadWidthPreview;
  const revision = dmReadWidthRevision;
  const bounds = createMemo(() => dmWidthBounds(layout().paneWidth, layout().flowWidth));
  const customValue = () => (narrow() ? null : (preview() ?? pref()));
  const displayWidth = () =>
    narrow()
      ? Math.min(bounds().flowWidth, DM_READ_WIDTH_MIN)
      : resolveDmReadWidth(bounds(), customValue());
  const [blockedSurface, setBlockedSurface] = createSignal(false);
  const renderHandles = () =>
    props.active() && dmWidthHandlesAvailable(bounds(), narrow(), finePointer());
  const handlesEnabled = () => renderHandles() && !blockedSurface();

  const [hoverEdge, setHoverEdge] = createSignal<Edge | null>(null);
  const [focusMode, setFocusMode] = createSignal(false);
  const [dragUi, setDragUi] = createSignal<{ edge: Edge; moved: boolean } | null>(null);
  const [noRoom, setNoRoom] = createSignal(false);
  const [announcement, setAnnouncement] = createSignal("");
  const idBase = createUniqueId();
  const helpId = `dm-width-help-${idBase}`;

  const activeMode = (): ActiveMode | null => {
    const ui = dragUi();
    if (ui?.moved) return "drag";
    if (ui) return hoverEdge() ? "hover" : null;
    if (focusMode() && handlesEnabled()) return "keyboard";
    return hoverEdge() ? "hover" : null;
  };
  const activeEdge = (): Edge | null => {
    const ui = dragUi();
    if (ui?.moved) return ui.edge;
    if (ui) return hoverEdge();
    if (focusMode() && handlesEnabled()) return "right";
    return hoverEdge();
  };
  const boundLabel = () => {
    const width = displayWidth();
    if (width <= DM_READ_WIDTH_MIN) return t("chat.width.min");
    if (width >= bounds().max) return t("chat.width.max");
    return "";
  };
  const meterLabel = () => {
    const mode = activeMode();
    if (mode === "keyboard") return t("chat.width.arrowsHint");
    if (mode === "drag") return boundLabel();
    return "";
  };

  let leftEl: HTMLDivElement | undefined;
  let rightEl: HTMLDivElement | undefined;
  let meterEl: HTMLDivElement | undefined;
  let drag: DragState | null = null;
  let dragAnchor: ReadingAnchor | null = null;
  let lastProgrammaticScrollTop: number | null = null;
  let scrollListenerTarget: HTMLDivElement | null = null;
  let appliedWidth: number | null = null;
  let appliedCustom = false;
  let lastConversation: HTMLDivElement | undefined;
  let lastView: HTMLDivElement | undefined;
  let lastPaneWidth = untrack(() => layout().paneWidth);
  let suppressFocus = false;
  let suppressFocusTimer: number | null = null;
  let suppressPointerSequence = false;
  let announcementToken = 0;
  let recentHandlePresses: Array<{ edge: Edge; valid: boolean }> = [];
  const wheelBound = new WeakSet<HTMLElement>();

  function environment(includePreview: boolean): HandleEnvironment {
    const conversation = props.conversation();
    const stream = props.stream();
    const view = props.view();
    const b = bounds();
    const phone = narrow();
    const storedPref = pref();
    const currentPreview = includePreview ? preview() : null;
    lastConversation = conversation;
    lastView = view;
    return {
      conversation,
      stream,
      view,
      bounds: b,
      narrow: phone,
      pref: storedPref,
      preview: currentPreview,
    };
  }

  function clearAnnouncement(): void {
    announcementToken += 1;
    setAnnouncement("");
  }

  function announceText(message: string): void {
    const token = ++announcementToken;
    if (announcement() !== message) {
      setAnnouncement(message);
      return;
    }
    // Re-announce the same text only after the live region has been cleared,
    // so a screen reader sees a new change instead of an unchanged node.
    setAnnouncement("");
    queueMicrotask(() => {
      if (token === announcementToken) setAnnouncement(message);
    });
  }

  function announceResult(result: DmReadWidthCommitResult): void {
    if (result.announcement === "notSaved") announceText(t("chat.width.notSaved"));
    else if (result.announcement === "restored") announceText(t("chat.width.restored"));
    else clearAnnouncement();
  }

  function blockingSurfaceOpen(): boolean {
    return (
      typeof document !== "undefined" &&
      document.querySelector(
        ".popover:not(.tooltip-popover), .app-card--fullscreen, .widget-card--expanded",
      ) !== null
    );
  }

  function recordHandlePress(edge: Edge, valid: boolean): void {
    recentHandlePresses.push({ edge, valid });
    if (recentHandlePresses.length > 2) recentHandlePresses.shift();
  }

  function focusIsVisible(element: HTMLElement | undefined): boolean | null {
    if (!element) return null;
    try {
      return typeof element.matches === "function" ? element.matches(":focus-visible") : null;
    } catch {
      return null;
    }
  }

  function publishWidth(
    conversation: HTMLDivElement | undefined,
    width: number,
    custom: boolean,
  ): void {
    if (conversation) {
      if (custom) {
        conversation.style.setProperty("--dm-width", `${width}px`);
        conversation.setAttribute("data-custom", "");
      } else {
        conversation.removeAttribute("data-custom");
        conversation.style.removeProperty("--dm-width");
      }
    }
    appliedWidth = custom ? width : null;
    appliedCustom = custom;
  }

  function publishCommittedValue(value: number | null, env: HandleEnvironment): void {
    const resolved = env.narrow
      ? Math.min(env.bounds.flowWidth, DM_READ_WIDTH_MIN)
      : resolveDmReadWidth(env.bounds, value);
    const custom =
      !env.narrow && value !== null && env.bounds.paneWidth > 0 && env.bounds.flowWidth > 0;
    publishWidth(env.conversation, resolved, custom);
  }

  function rememberAnchor(stream: HTMLDivElement | undefined): ReadingAnchor | null {
    if (!stream) return null;
    if (stream.scrollHeight - stream.scrollTop - stream.clientHeight <= 2) {
      return { kind: "bottom" };
    }
    const top = stream.getBoundingClientRect().top;
    for (const article of stream.querySelectorAll<HTMLElement>("article[data-message]")) {
      if (article.closest(".chat-row--closing") !== null) continue;
      const rect = article.getBoundingClientRect();
      if (rect.height <= 0 || rect.bottom <= top + 1) continue;
      let target: HTMLElement = article;
      const articleAbove = rect.top < top + 1;
      for (const row of article.querySelectorAll<HTMLElement>(ANCHOR_SUBROWS)) {
        const rowRect = row.getBoundingClientRect();
        if (rowRect.height <= 0) continue;
        if (rowRect.bottom <= top + 1) continue;
        if (articleAbove || rowRect.top <= top + 8) {
          target = row;
          break;
        }
      }
      return {
        kind: "element",
        element: target,
        offset: target.getBoundingClientRect().top - top,
      };
    }
    for (const child of Array.from(stream.children)) {
      if (!(child instanceof HTMLElement)) continue;
      if (child.classList.contains("chat__stream-end")) continue;
      const rect = child.getBoundingClientRect();
      if (rect.height > 0 && rect.bottom > top + 1) {
        return { kind: "element", element: child, offset: rect.top - top };
      }
    }
    return { kind: "scroll", scrollTop: stream.scrollTop };
  }

  function restoreAnchor(stream: HTMLDivElement | undefined, anchor: ReadingAnchor | null): void {
    if (!stream || !anchor) return;
    if (anchor.kind === "bottom") {
      stream.scrollTop = stream.scrollHeight;
    } else if (anchor.kind === "element") {
      if (!anchor.element.isConnected) return;
      const delta =
        anchor.element.getBoundingClientRect().top -
        stream.getBoundingClientRect().top -
        anchor.offset;
      if (Math.abs(delta) >= 0.5) stream.scrollTop += delta;
    } else {
      stream.scrollTop = anchor.scrollTop;
    }
    lastProgrammaticScrollTop = stream.scrollTop;
  }

  function onDragScroll(): void {
    const stream = props.stream();
    if (!drag || !stream || dragAnchor === null) return;
    if (
      lastProgrammaticScrollTop === null ||
      Math.abs(stream.scrollTop - lastProgrammaticScrollTop) > 1
    ) {
      dragAnchor = null;
    }
  }

  function attachDragScroll(stream: HTMLDivElement | null): void {
    if (scrollListenerTarget === stream) return;
    scrollListenerTarget?.removeEventListener("scroll", onDragScroll);
    scrollListenerTarget = stream;
    stream?.addEventListener("scroll", onDragScroll, { passive: true });
  }

  function localY(event: { clientY: number }): number {
    const view = props.view();
    if (!view) return 0;
    return event.clientY - view.getBoundingClientRect().top;
  }

  function setGripY(edge: Edge, y: number | null): void {
    const el = edge === "left" ? leftEl : rightEl;
    if (!el) return;
    if (y === null) el.style.setProperty("--grip-y", "50%");
    else el.style.setProperty("--grip-y", `${Math.round(y)}px`);
  }

  function setMeterCenter(view: HTMLDivElement | undefined, y: number): void {
    const meter = meterEl;
    if (!meter) return;
    const height = view?.clientHeight ?? 0;
    const center = height > 32 ? clamp(Math.round(y), 16, height - 16) : 16;
    const offset =
      height > 0 && center > height - DM_READ_WIDTH_METER_FLIP
        ? -DM_READ_WIDTH_METER_OFFSET
        : DM_READ_WIDTH_METER_OFFSET;
    meter.style.setProperty("--meter-y", `${center + offset}px`);
  }

  function hasTopRoom(
    view: HTMLDivElement | undefined,
    stream: HTMLDivElement | undefined,
  ): boolean {
    if (!view || !stream) return true;
    const first = stream.querySelector<HTMLElement>(
      ".chat-row, .chat__empty, .chat__load-earlier, .chat__stream > .approval, .chat__stream > .activity",
    );
    if (!first) return view.clientHeight >= DM_READ_WIDTH_TOP_ROOM;
    // The empty state fills the stream and centers its visible block, so its
    // own box starts at the top padding while the content sits far below.
    const target =
      first.classList.contains("chat__empty") && first.firstElementChild instanceof HTMLElement
        ? first.firstElementChild
        : first;
    return (
      target.getBoundingClientRect().top - view.getBoundingClientRect().top >=
      DM_READ_WIDTH_TOP_ROOM
    );
  }

  function syncKeyboardLayout(
    view: HTMLDivElement | undefined,
    stream: HTMLDivElement | undefined,
  ): void {
    setNoRoom(!hasTopRoom(view, stream));
    setMeterCenter(view, (view?.clientHeight ?? 0) / 2);
  }

  createEffect(
    () => {
      const env = environment(true);
      const value = env.narrow ? null : (env.preview ?? env.pref);
      const resolved = env.narrow
        ? Math.min(env.bounds.flowWidth, DM_READ_WIDTH_MIN)
        : resolveDmReadWidth(env.bounds, value);
      const custom =
        !env.narrow && value !== null && env.bounds.paneWidth > 0 && env.bounds.flowWidth > 0;
      return { env, resolved, custom };
    },
    ({ env, resolved, custom }) => {
      const nextWidth = custom ? resolved : null;
      const changed = appliedWidth !== nextWidth || appliedCustom !== custom;
      const anchor =
        env.conversation && changed && drag === null ? rememberAnchor(env.stream) : null;
      publishWidth(env.conversation, resolved, custom);
      if (anchor) restoreAnchor(env.stream, anchor);
    },
  );

  createEffect(
    () => ({ view: props.view(), mode: activeMode(), noRoom: noRoom() }),
    ({ view, mode, noRoom: topRoom }) => {
      if (!view) return;
      if (mode) view.setAttribute("data-width-active", mode);
      else view.removeAttribute("data-width-active");
      if (mode === "keyboard" && topRoom) view.setAttribute("data-no-room", "");
      else view.removeAttribute("data-no-room");
    },
  );

  createEffect(
    () => ({ enabled: handlesEnabled(), env: environment(false) }),
    ({ enabled, env }) => {
      if (enabled) return;
      setHoverEdge(null);
      setFocusMode(false);
      if (drag) stopDrag(false, undefined, env);
    },
  );

  createEffect(
    () => ({ pane: layout().paneWidth, env: environment(false) }),
    ({ pane, env }) => {
      const previousPane = lastPaneWidth;
      lastPaneWidth = pane;
      if (!drag) return;
      // A classic scrollbar appearing or disappearing changes only the flow
      // width; keep the gesture and re-clamp to the new maximum. A pane-size
      // change still cancels and rolls back.
      if (pane !== previousPane) {
        stopDrag(false, undefined, env);
        return;
      }
      if (!drag.moved) return;
      const raw =
        drag.startL +
        Math.round(drag.direction * DM_READ_WIDTH_DRAG_FACTOR * (drag.latestX - drag.originX));
      const clamped = clamp(raw, DM_READ_WIDTH_MIN, env.bounds.max);
      publishWidth(env.conversation, clamped, true);
      if (clamped >= DM_READ_WIDTH_MIN) previewDmReadWidth(clamped);
      else cancelDmReadWidthPreview();
      restoreAnchor(env.stream, dragAnchor);
    },
  );

  createEffect(
    () => ({
      mode: activeMode(),
      layout: layout(),
      stream: props.stream(),
      view: props.view(),
    }),
    ({ mode, stream, view }) => {
      if (mode !== "keyboard") return;
      syncKeyboardLayout(view, stream);
      if (!stream) return;
      const onScroll = () => syncKeyboardLayout(view, stream);
      stream.addEventListener("scroll", onScroll, { passive: true });
      return () => stream.removeEventListener("scroll", onScroll);
    },
  );

  let lastRevision = untrack(() => revision());
  createEffect(
    () => ({ revision: revision(), env: environment(false) }),
    ({ revision: rev, env }) => {
      if (rev === lastRevision) return;
      lastRevision = rev;
      if (drag) stopDrag(false, undefined, env);
    },
  );

  function advanceDragState(current: DragState): number | null {
    const dx = current.latestX - current.originX;
    if (!current.moved && Math.abs(dx) < DM_READ_WIDTH_DRAG_THRESHOLD) return null;
    if (!current.moved) {
      current.moved = true;
      setHoverEdge(null);
      setDragUi({ edge: current.edge, moved: true });
    }
    const raw = current.startL + Math.round(current.direction * DM_READ_WIDTH_DRAG_FACTOR * dx);
    const next = clamp(raw, DM_READ_WIDTH_MIN, bounds().max);
    setGripY(current.edge, current.latestY);
    setMeterCenter(props.view(), current.latestY);
    publishWidth(props.conversation(), next, true);
    previewDmReadWidth(next);
    restoreAnchor(props.stream(), dragAnchor);
    return next;
  }

  function advanceDrag(): void {
    if (!drag) return;
    drag.frame = null;
    advanceDragState(drag);
  }

  function stopDrag(save: boolean, event: PointerEvent | undefined, env: HandleEnvironment): void {
    const current = drag;
    if (!current) return;
    if (event && event.pointerId !== current.pointerId) return;
    if (current.frame !== null) {
      cancelFrame(current.frame);
      current.frame = null;
    }
    const allowSave = save && event !== undefined && handlesEnabled() && !blockingSurfaceOpen();
    let finalValue: number | null = null;
    if (allowSave && event) {
      current.latestX = event.clientX;
      current.latestY = localY(event);
      finalValue = advanceDragState(current) ?? current.startL;
    }
    const anchor = dragAnchor;
    const pointerId = current.pointerId;
    const moved = current.moved;
    const startL = current.startL;
    const element = current.element;
    drag = null;
    setDragUi(null);
    setHoverEdge(null);
    setFocusMode(false);
    if (suppressFocusTimer !== null) {
      window.clearTimeout(suppressFocusTimer);
      suppressFocusTimer = null;
    }
    suppressFocus = false;
    document.body.classList.remove("dm-width-dragging");
    attachDragScroll(null);
    if (element) {
      try {
        element.releasePointerCapture?.(pointerId);
      } catch {
        // The handle may already be gone.
      }
    }
    dragAnchor = null;
    if (allowSave && moved && finalValue !== null && finalValue !== startL) {
      const result = commitDmReadWidth(finalValue);
      publishCommittedValue(finalValue, env);
      restoreAnchor(env.stream, anchor);
      announceResult(result);
    } else {
      cancelDmReadWidthPreview();
      publishCommittedValue(env.pref, env);
      restoreAnchor(env.stream, anchor);
    }
  }

  function cancelDrag(env: HandleEnvironment): void {
    if (!drag) return;
    stopDrag(false, undefined, env);
  }

  function onHandlePointerDown(edge: Edge, event: PointerEvent): void {
    if (drag !== null || !handlesEnabled()) {
      recordHandlePress(edge, false);
      if (blockingSurfaceOpen() || suppressPointerSequence) setHoverEdge(null);
      return;
    }
    if (blockingSurfaceOpen() || suppressPointerSequence) {
      recordHandlePress(edge, false);
      setHoverEdge(null);
      return;
    }
    if (event.currentTarget === rightEl) {
      // A touch, right-click, or other non-primary press may focus the
      // tabindex handle; that pointer focus must not paint the keyboard state.
      suppressFocus = true;
      if (suppressFocusTimer !== null) window.clearTimeout(suppressFocusTimer);
      suppressFocusTimer = window.setTimeout(() => {
        suppressFocusTimer = null;
        suppressFocus = false;
      }, 0);
    }
    if (event.button !== 0 || !event.isPrimary || event.pointerType === "touch") {
      recordHandlePress(edge, false);
      return;
    }
    event.preventDefault();
    setFocusMode(false);
    clearAnnouncement();
    const el = event.currentTarget as HTMLElement;
    if (typeof el.setPointerCapture === "function") {
      try {
        el.setPointerCapture(event.pointerId);
      } catch {
        recordHandlePress(edge, false);
        return;
      }
    }
    const env = environment(true);
    dragAnchor = rememberAnchor(env.stream);
    lastProgrammaticScrollTop = env.stream?.scrollTop ?? null;
    attachDragScroll(env.stream ?? null);
    const y = localY(event);
    drag = {
      pointerId: event.pointerId,
      edge,
      element: el,
      direction: edge === "right" ? 1 : -1,
      startL: env.narrow
        ? Math.min(env.bounds.flowWidth, DM_READ_WIDTH_MIN)
        : resolveDmReadWidth(env.bounds, env.preview ?? env.pref),
      originX: event.clientX,
      latestX: event.clientX,
      latestY: y,
      moved: false,
      frame: null,
    };
    setDragUi({ edge, moved: false });
    recordHandlePress(edge, true);
    document.body.classList.add("dm-width-dragging");
    setGripY(edge, y);
  }

  function onHandlePointerMove(edge: Edge, event: PointerEvent): void {
    if (drag !== null) {
      if (event.pointerId !== drag.pointerId) return;
      if (!handlesEnabled() || blockingSurfaceOpen()) {
        stopDrag(false, undefined, environment(true));
        return;
      }
      drag.latestX = event.clientX;
      drag.latestY = localY(event);
      if (drag.frame === null) drag.frame = requestFrame(advanceDrag);
      return;
    }
    if (
      !handlesEnabled() ||
      focusMode() ||
      blockingSurfaceOpen() ||
      suppressPointerSequence ||
      event.buttons !== 0 ||
      event.pointerType === "touch"
    ) {
      if ((blockingSurfaceOpen() || suppressPointerSequence) && hoverEdge() !== null)
        setHoverEdge(null);
      return;
    }
    const y = localY(event);
    if (hoverEdge() !== edge) setHoverEdge(edge);
    setGripY(edge, y);
  }

  function onHandlePointerUp(event: PointerEvent): void {
    if (!drag || event.pointerId !== drag.pointerId) return;
    if (!handlesEnabled() || blockingSurfaceOpen()) {
      stopDrag(false, event, environment(true));
      return;
    }
    stopDrag(true, event, environment(true));
  }

  function onHandlePointerCancel(event: PointerEvent): void {
    if (!drag || event.pointerId !== drag.pointerId) return;
    stopDrag(false, event, environment(true));
  }

  function onHandleLostPointerCapture(event: PointerEvent): void {
    if (!drag || event.pointerId !== drag.pointerId) return;
    stopDrag(false, event, environment(true));
  }

  function onHandlePointerLeave(edge: Edge): void {
    if (drag) return;
    if (activeMode() === "hover" && hoverEdge() === edge) setHoverEdge(null);
  }

  function onHandleDoubleClick(event: MouseEvent): void {
    const edge: Edge = event.currentTarget === leftEl ? "left" : "right";
    const presses = recentHandlePresses;
    recentHandlePresses = [];
    const last = presses.at(-1);
    const previous = presses.at(-2);
    const validDoubleClick =
      last?.valid === true &&
      previous?.valid === true &&
      last.edge === edge &&
      previous.edge === edge;
    const env = environment(true);
    if (
      event.button !== 0 ||
      drag !== null ||
      !handlesEnabled() ||
      blockingSurfaceOpen() ||
      suppressPointerSequence ||
      env.pref === null ||
      !validDoubleClick
    )
      return;
    const anchor = rememberAnchor(env.stream);
    const result = commitDmReadWidth(null);
    publishCommittedValue(null, env);
    restoreAnchor(env.stream, anchor);
    announceResult(result);
  }

  function onHandleWheel(event: WheelEvent): void {
    if (event.ctrlKey || event.metaKey || event.deltaY === 0) return;
    if (!handlesEnabled() || blockingSurfaceOpen() || suppressPointerSequence) return;
    const stream = props.stream();
    if (!stream) return;
    event.preventDefault();
    const scale =
      event.deltaMode === 1
        ? Number.parseFloat(getComputedStyle(stream).lineHeight) || 16
        : event.deltaMode === 2
          ? stream.clientHeight
          : 1;
    stream.scrollTop += event.deltaY * scale;
    if (drag) dragAnchor = null;
  }

  function bindWheel(el: HTMLDivElement | undefined): void {
    if (!el || wheelBound.has(el)) return;
    wheelBound.add(el);
    el.addEventListener("wheel", onHandleWheel, { passive: false });
  }

  function onHandleFocus(): void {
    if (
      suppressFocus ||
      suppressPointerSequence ||
      blockingSurfaceOpen() ||
      !handlesEnabled() ||
      focusIsVisible(rightEl) === false
    ) {
      suppressFocus = false;
      setFocusMode(false);
      return;
    }
    if (drag) return;
    setFocusMode(true);
    setHoverEdge(null);
    setGripY("right", null);
    syncKeyboardLayout(props.view(), props.stream());
  }

  function onHandleBlur(): void {
    setFocusMode(false);
    if (!drag) setHoverEdge(null);
  }

  function onHandleKeyDown(event: KeyboardEvent): void {
    if (
      event.ctrlKey ||
      event.metaKey ||
      event.altKey ||
      event.isComposing ||
      drag !== null ||
      !handlesEnabled() ||
      blockingSurfaceOpen() ||
      suppressPointerSequence
    ) {
      return;
    }
    const env = environment(true);
    const step = event.shiftKey ? DM_READ_WIDTH_KEY_LARGE_STEP : DM_READ_WIDTH_KEY_STEP;
    const current = env.narrow
      ? Math.min(env.bounds.flowWidth, DM_READ_WIDTH_MIN)
      : resolveDmReadWidth(env.bounds, env.preview ?? env.pref);
    const max = env.bounds.max;
    let target: number | null;
    switch (event.key) {
      case "ArrowLeft":
        target = current - step;
        break;
      case "ArrowRight":
        target = current + step;
        break;
      case "Home":
        target = DM_READ_WIDTH_MIN;
        break;
      case "End":
        target = max;
        break;
      case "Enter":
        target = null;
        break;
      default:
        return;
    }
    event.preventDefault();
    setFocusMode(true);
    setHoverEdge(null);
    setGripY("right", null);
    syncKeyboardLayout(env.view, env.stream);
    if (event.key === "Enter") {
      const anchor = rememberAnchor(env.stream);
      const result = commitDmReadWidth(null);
      publishCommittedValue(null, env);
      restoreAnchor(env.stream, anchor);
      announceResult(result);
      return;
    }
    if (target === null) return;
    const next = clamp(target, DM_READ_WIDTH_MIN, max);
    if (next === current) return;
    const anchor = rememberAnchor(env.stream);
    const result = commitDmReadWidth(next);
    publishCommittedValue(next, env);
    restoreAnchor(env.stream, anchor);
    announceResult(result);
  }

  onSettled(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key !== "Escape" || drag === null || blockingSurfaceOpen() || !handlesEnabled())
        return;
      event.preventDefault();
      event.stopImmediatePropagation();
      cancelDrag(environment(true));
    };
    const onBlur = () => {
      cancelDrag(environment(true));
      suppressPointerSequence = false;
    };
    const onDocumentPointerDown = () => {
      if (!blockingSurfaceOpen()) {
        suppressPointerSequence = false;
        return;
      }
      suppressPointerSequence = true;
      setHoverEdge(null);
    };
    const onDocumentPointerEnd = () => {
      suppressPointerSequence = false;
      setBlockedSurface(blockingSurfaceOpen());
    };
    document.addEventListener("keydown", onKeyDown, true);
    document.addEventListener("pointerdown", onDocumentPointerDown, true);
    document.addEventListener("pointerup", onDocumentPointerEnd, true);
    document.addEventListener("pointercancel", onDocumentPointerEnd, true);
    window.addEventListener("blur", onBlur);
    const syncBlockedSurface = () => setBlockedSurface(blockingSurfaceOpen());
    syncBlockedSurface();
    const observer =
      typeof MutationObserver === "function" ? new MutationObserver(syncBlockedSurface) : null;
    observer?.observe(document.documentElement, {
      childList: true,
      subtree: true,
      attributes: true,
      attributeFilter: ["class"],
    });
    return () => {
      observer?.disconnect();
      document.removeEventListener("keydown", onKeyDown, true);
      document.removeEventListener("pointerdown", onDocumentPointerDown, true);
      document.removeEventListener("pointerup", onDocumentPointerEnd, true);
      document.removeEventListener("pointercancel", onDocumentPointerEnd, true);
      window.removeEventListener("blur", onBlur);
    };
  });

  onCleanup(() => {
    announcementToken += 1;
    if (drag) {
      const current = drag;
      if (current.frame !== null) cancelFrame(current.frame);
      const el = current.element;
      try {
        el.releasePointerCapture?.(current.pointerId);
      } catch {
        // The handle may already be gone.
      }
      drag = null;
      document.body.classList.remove("dm-width-dragging");
      attachDragScroll(null);
      cancelDmReadWidthPreview();
    }
    if (suppressFocusTimer !== null) {
      window.clearTimeout(suppressFocusTimer);
      suppressFocusTimer = null;
    }
    suppressFocus = false;
    suppressPointerSequence = false;
    recentHandlePresses = [];
    if (leftEl) leftEl.removeEventListener("wheel", onHandleWheel);
    if (rightEl) rightEl.removeEventListener("wheel", onHandleWheel);
    if (lastView) {
      lastView.removeAttribute("data-width-active");
      lastView.removeAttribute("data-no-room");
    }
    if (lastConversation) {
      lastConversation.removeAttribute("data-custom");
      lastConversation.style.removeProperty("--dm-width");
    }
    appliedWidth = null;
    appliedCustom = false;
  });

  return (
    <>
      <Show when={renderHandles()}>
        <div
          class="chat__width-handle"
          data-edge="left"
          data-current={activeEdge() === "left" ? "true" : undefined}
          aria-hidden="true"
          ref={(element) => {
            leftEl = element;
            bindWheel(element);
          }}
          onPointerDown={(event) => onHandlePointerDown("left", event)}
          onPointerMove={(event) => onHandlePointerMove("left", event)}
          onPointerUp={onHandlePointerUp}
          onPointerCancel={onHandlePointerCancel}
          onLostPointerCapture={onHandleLostPointerCapture}
          onPointerLeave={() => onHandlePointerLeave("left")}
          onDblClick={onHandleDoubleClick}
        >
          <span class="chat__width-grip" aria-hidden="true" />
        </div>
        {/* biome-ignore lint/a11y/useSemanticElements: a resizable separator takes focus and values; <hr> cannot. */}
        <div
          class="chat__width-handle"
          data-edge="right"
          data-current={activeEdge() === "right" ? "true" : undefined}
          role="separator"
          aria-orientation="vertical"
          aria-label={t("chat.width.label")}
          aria-controls={props.streamId}
          aria-describedby={helpId}
          aria-valuemin={DM_READ_WIDTH_MIN}
          aria-valuemax={bounds().max}
          aria-valuenow={displayWidth()}
          aria-valuetext={`${t("chat.width.pixels", { width: displayWidth() })}${
            customValue() === null ? t("chat.width.auto") : ""
          }`}
          tabindex={0}
          ref={(element) => {
            rightEl = element;
            bindWheel(element);
          }}
          onPointerDown={(event) => onHandlePointerDown("right", event)}
          onPointerMove={(event) => onHandlePointerMove("right", event)}
          onPointerUp={onHandlePointerUp}
          onPointerCancel={onHandlePointerCancel}
          onLostPointerCapture={onHandleLostPointerCapture}
          onPointerLeave={() => onHandlePointerLeave("right")}
          onFocus={onHandleFocus}
          onBlur={onHandleBlur}
          onKeyDown={onHandleKeyDown}
          onDblClick={onHandleDoubleClick}
        >
          <span class="chat__width-grip" aria-hidden="true" />
        </div>
        <div
          class="chat__width-meter"
          aria-hidden="true"
          ref={(element) => {
            meterEl = element;
          }}
        >
          <span>
            {`${displayWidth()} px`}
            <Show when={meterLabel()}>{(label) => <small>{label()}</small>}</Show>
          </span>
        </div>
        <span class="sr-only" id={helpId}>
          {t("chat.width.keyboardHelp")}
        </span>
      </Show>
      <span class="sr-only" role="status" aria-live="polite">
        {announcement()}
      </span>
    </>
  );
}
