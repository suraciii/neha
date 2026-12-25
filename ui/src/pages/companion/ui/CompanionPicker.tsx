import { createEffect, createMemo, createSignal, onSettled, Show } from "solid-js";

import { type CompanionRect, type CompanionState, companionBridge } from "@/shared/desktop";
import { t } from "@/shared/i18n";
import { watchSystemTheme } from "@/shared/lib/interaction";
import Icon from "@/shared/ui/Icon";
import "./CompanionPicker.css";

const DRAG_THRESHOLD_PX = 8;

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
  let pointerAnchor: { x: number; y: number } | null = null;

  onSettled(() => watchSystemTheme());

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

  function resetDrag() {
    pointerAnchor = null;
    setDragBox(null);
  }

  createEffect(
    () => picker()?.active,
    (isActive) => {
      if (isActive === false) resetDrag();
    },
  );

  const localTargetBox = createMemo(() => {
    const hit = target();
    if (!hit) return null;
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
      void bridge?.act({ type: "closeBar" });
      return;
    }
    if (event.button !== 0) return;
    event.preventDefault();
    pointerAnchor = { x: event.clientX, y: event.clientY };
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
    if (pointerAnchor) {
      const rect = rectFromPoints(pointerAnchor.x, pointerAnchor.y, event.clientX, event.clientY);
      setDragBox(rect.width >= DRAG_THRESHOLD_PX && rect.height >= DRAG_THRESHOLD_PX ? rect : null);
      return;
    }
    void bridge?.act({
      type: "pickerHover",
      x: origin.x + event.clientX,
      y: origin.y + event.clientY,
    });
  }

  function handlePointerUp(event: PointerEvent) {
    const start = pointerAnchor;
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
    if (rect.width >= DRAG_THRESHOLD_PX && rect.height >= DRAG_THRESHOLD_PX) {
      void bridge?.act({
        type: "pickerSelectRect",
        bounds: {
          x: origin.x + rect.x,
          y: origin.y + rect.y,
          width: rect.width,
          height: rect.height,
        },
      });
      return;
    }
    void bridge?.act({
      type: "pickerSelect",
      x: origin.x + event.clientX,
      y: origin.y + event.clientY,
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
        void bridge?.act({ type: "closeBar" });
      }}
    >
      <div class="companion-picker__hint">
        <Icon name="pointer" size="sm" />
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
        {(rect) => (
          <div
            class="companion-picker__drag"
            style={{
              left: `${rect().x}px`,
              top: `${rect().y}px`,
              width: `${rect().width}px`,
              height: `${rect().height}px`,
            }}
          />
        )}
      </Show>
    </div>
  );
}
