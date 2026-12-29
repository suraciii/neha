import { createEffect, createMemo, createSignal, onSettled, Show } from "solid-js";

import { type CompanionRect, type CompanionState, companionBridge } from "@/shared/desktop";
import { t } from "@/shared/i18n";
import { watchSystemTheme } from "@/shared/lib/interaction";
import Icon from "@/shared/ui/Icon";
import "./CompanionPicker.css";

const DRAG_START_PX = 6;
const MIN_DRAG_EDGE_PX = 6;

interface DisplayOrigin {
  x: number;
  y: number;
  width: number;
  height: number;
}

function parseDisplayOrigin(): DisplayOrigin {
  if (typeof window === "undefined") {
    return { x: 0, y: 0, width: 1440, height: 900 };
  }
  const params = new URLSearchParams(window.location.search);
  const num = (key: string, fallback: number) => {
    const raw = params.get(key);
    if (raw === null || raw.trim() === "") return fallback;
    const parsed = Number(raw);
    return Number.isFinite(parsed) ? parsed : fallback;
  };
  return {
    x: num("dx", 0),
    y: num("dy", 0),
    width: Math.max(1, num("dw", window.innerWidth || 1440)),
    height: Math.max(1, num("dh", window.innerHeight || 900)),
  };
}

function rectFromPoints(x1: number, y1: number, x2: number, y2: number): CompanionRect {
  return {
    x: Math.min(x1, x2),
    y: Math.min(y1, y2),
    width: Math.abs(x2 - x1),
    height: Math.abs(y2 - y1),
  };
}

export default function CompanionPicker() {
  const bridge = companionBridge();
  const origin = parseDisplayOrigin();
  const [state, setState] = createSignal<CompanionState | null>(null);
  const [dragBox, setDragBox] = createSignal<CompanionRect | null>(null);
  const [dragStarted, setDragStarted] = createSignal(false);
  const [altHeld, setAltHeld] = createSignal(false);
  let pointerAnchor: { x: number; y: number } | null = null;
  let pointerDragActive = false;
  let altDown = false;
  let lastPointerClient: { x: number; y: number } | null = null;
  let reportedDragging = false;

  function setAltSuppressed(next: boolean) {
    if (altDown === next) return;
    altDown = next;
    setAltHeld(next);
  }

  function reportDragging(active: boolean) {
    if (reportedDragging === active) return;
    reportedDragging = active;
    void bridge?.act({ type: "setPickerDragging", active });
  }

  onSettled(() => {
    const stopTheme = watchSystemTheme();
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        event.preventDefault();
        resetDrag();
        void bridge?.act({ type: "pickerCancel", closeIfEmpty: false });
        return;
      }
      if (event.key === "Alt") {
        event.preventDefault();
        setAltSuppressed(true);
      }
    };
    const onKeyUp = (event: KeyboardEvent) => {
      if (event.key === "Alt") {
        event.preventDefault();
        const wasAlt = altDown;
        setAltSuppressed(false);
        if (wasAlt && !pointerAnchor && lastPointerClient) {
          void bridge?.act({
            type: "pickerHover",
            x: origin.x + lastPointerClient.x,
            y: origin.y + lastPointerClient.y,
          });
        }
      }
    };
    const onBlur = () => {
      setAltSuppressed(false);
      resetDrag();
    };
    window.addEventListener("keydown", onKeyDown);
    window.addEventListener("keyup", onKeyUp);
    window.addEventListener("blur", onBlur);
    return () => {
      stopTheme();
      window.removeEventListener("keydown", onKeyDown);
      window.removeEventListener("keyup", onKeyUp);
      window.removeEventListener("blur", onBlur);
    };
  });

  createEffect(
    () => bridge,
    (activeBridge) => {
      if (!activeBridge) return;
      let alive = true;
      let receivedPush = false;
      void activeBridge.getState().then((initial) => {
        if (alive && !receivedPush && initial) setState(initial);
      });
      const stop = activeBridge.onState((next) => {
        if (!alive) return;
        receivedPush = true;
        setState(next);
      });
      return () => {
        alive = false;
        stop();
      };
    },
  );

  const picker = createMemo(() => state()?.picker ?? null);
  const target = createMemo(() => picker()?.target ?? null);
  const chipCount = createMemo(() => state()?.contexts?.length ?? 0);
  const hintCountLabel = createMemo(() => {
    const count = chipCount();
    if (count <= 0) return "";
    if (count >= 4) return t("companion.picker.selectedFull");
    return t("companion.picker.selectedCount", { count });
  });

  function resetDrag() {
    pointerAnchor = null;
    pointerDragActive = false;
    setDragStarted(false);
    setDragBox(null);
    reportDragging(false);
  }

  createEffect(
    () => picker()?.active,
    (isActive) => {
      if (isActive === false) {
        setAltSuppressed(false);
        resetDrag();
      }
    },
  );

  const localTargetBox = createMemo(() => {
    if (altHeld() || dragStarted()) return null;
    const hit = target();
    if (!hit || hit.coarse === true) return null;
    const left = hit.bounds.x - origin.x;
    const top = hit.bounds.y - origin.y;
    const right = left + hit.bounds.width;
    const bottom = top + hit.bounds.height;
    // Skip targets that live entirely on a different monitor.
    if (right <= 0 || bottom <= 0 || left >= origin.width || top >= origin.height) {
      return null;
    }
    const clampedLeft = Math.max(0, left);
    const clampedTop = Math.max(0, top);
    const clampedWidth = Math.min(origin.width, right) - clampedLeft;
    const clampedHeight = Math.min(origin.height, bottom) - clampedTop;
    if (clampedWidth < 2 || clampedHeight < 2) return null;
    return {
      left: clampedLeft,
      top: clampedTop,
      width: clampedWidth,
      height: clampedHeight,
      pillInside: clampedTop < 44,
    };
  });

  function handlePointerDown(event: PointerEvent) {
    if (event.button === 2) {
      event.preventDefault();
      resetDrag();
      void bridge?.act({ type: "pickerCancel", closeIfEmpty: true });
      return;
    }
    if (event.button !== 0) return;
    event.preventDefault();
    setAltSuppressed(event.altKey === true);
    lastPointerClient = { x: event.clientX, y: event.clientY };
    pointerAnchor = { x: event.clientX, y: event.clientY };
    pointerDragActive = false;
    setDragStarted(false);
    setDragBox(null);
    const el = event.currentTarget as HTMLElement | null;
    if (el && typeof el.setPointerCapture === "function" && typeof event.pointerId === "number") {
      try {
        el.setPointerCapture(event.pointerId);
      } catch {
        // Ignore synthetic events without an active OS pointer id.
      }
    }
  }

  function handlePointerMove(event: PointerEvent) {
    lastPointerClient = { x: event.clientX, y: event.clientY };
    const nextAlt = event.altKey === true;
    setAltSuppressed(nextAlt);
    if (pointerAnchor) {
      const dist = Math.hypot(event.clientX - pointerAnchor.x, event.clientY - pointerAnchor.y);
      if (!pointerDragActive && dist >= DRAG_START_PX) {
        pointerDragActive = true;
        setDragStarted(true);
        reportDragging(true);
      }
      if (pointerDragActive) {
        const rect = rectFromPoints(pointerAnchor.x, pointerAnchor.y, event.clientX, event.clientY);
        setDragBox(rect.width >= 1 && rect.height >= 1 ? rect : null);
      }
      return;
    }
    if (nextAlt) return;
    void bridge?.act({
      type: "pickerHover",
      x: origin.x + event.clientX,
      y: origin.y + event.clientY,
    });
  }

  function handlePointerUp(event: PointerEvent) {
    const start = pointerAnchor;
    const wasDragging = pointerDragActive;
    const hasVisibleTarget = !altDown && !wasDragging && localTargetBox() !== null;
    resetDrag();
    const el = event.currentTarget as HTMLElement | null;
    if (
      el &&
      typeof el.releasePointerCapture === "function" &&
      typeof event.pointerId === "number"
    ) {
      try {
        el.releasePointerCapture(event.pointerId);
      } catch {
        // Ignore if pointer was not captured.
      }
    }
    if (!start || event.button !== 0) return;
    const rect = rectFromPoints(start.x, start.y, event.clientX, event.clientY);
    const keepOpen = event.shiftKey === true;
    if (wasDragging) {
      if (rect.width >= MIN_DRAG_EDGE_PX && rect.height >= MIN_DRAG_EDGE_PX) {
        void bridge?.act({
          type: "pickerSelectRect",
          bounds: {
            x: origin.x + rect.x,
            y: origin.y + rect.y,
            width: rect.width,
            height: rect.height,
          },
          ...(keepOpen ? { keepOpen: true } : {}),
        });
      }
      return;
    }
    if (!hasVisibleTarget) return;
    void bridge?.act({
      type: "pickerSelect",
      x: origin.x + event.clientX,
      y: origin.y + event.clientY,
      ...(keepOpen ? { keepOpen: true } : {}),
    });
  }

  function handleWheel(event: WheelEvent) {
    if (pointerAnchor) return;
    if (Math.abs(event.deltaY) < 1) return;
    event.preventDefault();
    const delta = event.deltaY > 0 ? 1 : -1;
    void bridge?.act({
      type: "pickerStep",
      delta,
      x: origin.x + event.clientX,
      y: origin.y + event.clientY,
    });
  }

  const badgeTitle = createMemo(() => {
    const hit = target();
    if (!hit) return "";
    if (hit.isPassword) return t("companion.picker.protected");
    return hit.label || hit.windowTitle || hit.role;
  });

  const scrimPath = createMemo(() => {
    const outer = `M 0 0 H ${origin.width} V ${origin.height} H 0 Z`;
    const drag = dragBox();
    const hole = drag
      ? { left: drag.x, top: drag.y, width: drag.width, height: drag.height }
      : localTargetBox();
    if (!hole) return outer;
    const x1 = Math.max(0, Math.min(origin.width, hole.left));
    const y1 = Math.max(0, Math.min(origin.height, hole.top));
    const x2 = Math.max(x1, Math.min(origin.width, hole.left + hole.width));
    const y2 = Math.max(y1, Math.min(origin.height, hole.top + hole.height));
    if (x2 - x1 < 1 || y2 - y1 < 1) return outer;
    return `${outer} M ${x1} ${y1} H ${x2} V ${y2} H ${x1} Z`;
  });

  return (
    <div
      class="companion-picker"
      role="application"
      aria-label={t("companion.picker.aria")}
      onPointerDown={handlePointerDown}
      onPointerMove={handlePointerMove}
      onPointerUp={handlePointerUp}
      onPointerCancel={resetDrag}
      onLostPointerCapture={resetDrag}
      onWheel={handleWheel}
      onContextMenu={(event) => {
        event.preventDefault();
        resetDrag();
        void bridge?.act({ type: "pickerCancel", closeIfEmpty: true });
      }}
    >
      <svg
        class="companion-picker__scrim"
        viewBox={`0 0 ${origin.width} ${origin.height}`}
        preserveAspectRatio="none"
        aria-hidden="true"
      >
        <path class="companion-picker__scrim-path" fill-rule="evenodd" d={scrimPath()} />
      </svg>

      <div class="companion-picker__hint">
        <Icon name="pointer" size="sm" />
        <Show when={hintCountLabel()}>
          <span class="companion-picker__count">{hintCountLabel()}</span>
          <span aria-hidden="true">·</span>
        </Show>
        <span>{t("companion.picker.hint")}</span>
      </div>

      <Show when={!dragBox() && localTargetBox()}>
        {(box) => (
          <div
            class={`companion-picker__highlight${target()?.isPassword ? " is-protected" : ""}`}
            style={{
              left: `${box().left}px`,
              top: `${box().top}px`,
              width: `${box().width}px`,
              height: `${box().height}px`,
            }}
          >
            <Show when={target()?.appName || badgeTitle()}>
              <div class={`companion-picker__pill${box().pillInside ? " is-inside" : ""}`}>
                <Show when={target()?.isPassword}>
                  <Icon name="lock" size="sm" />
                </Show>
                <Show when={target()?.appName}>
                  <span class="companion-picker__app">{target()?.appName}</span>
                </Show>
                <Show when={badgeTitle() && badgeTitle() !== target()?.appName}>
                  <span class="companion-picker__title">{badgeTitle()}</span>
                </Show>
                <Show when={(target()?.maxLevel ?? 0) > 0}>
                  <span class="companion-picker__depth">
                    {(target()?.level ?? 0) + 1}/{(target()?.maxLevel ?? 0) + 1}
                  </span>
                </Show>
              </div>
            </Show>
          </div>
        )}
      </Show>

      <Show when={dragBox()}>
        {(rect) => {
          const sizePlacement = () => {
            if (rect().height >= 36) return "";
            return rect().y < 28 ? " is-below" : " is-above";
          };
          return (
            <div
              class="companion-picker__drag"
              style={{
                left: `${rect().x}px`,
                top: `${rect().y}px`,
                width: `${rect().width}px`,
                height: `${rect().height}px`,
              }}
            >
              <span class={`companion-picker__size${sizePlacement()}`}>
                {Math.round(rect().width)} × {Math.round(rect().height)}
              </span>
            </div>
          );
        }}
      </Show>
    </div>
  );
}
