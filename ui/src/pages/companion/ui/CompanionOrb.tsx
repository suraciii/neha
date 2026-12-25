import { createEffect, createMemo, createSignal, onCleanup, onSettled } from "solid-js";

import { BotAvatar } from "@/entities/bot";
import { type CompanionState, companionBridge } from "@/shared/desktop";
import { t } from "@/shared/i18n";
import { watchSystemTheme } from "@/shared/lib/interaction";
import "./CompanionOrb.css";

const DRAG_THRESHOLD_PX = 5;

export default function CompanionOrb() {
  const bridge = companionBridge();
  const [state, setState] = createSignal<CompanionState | null>(null);
  const [dragging, setDragging] = createSignal(false);
  let cleanupDrag: (() => void) | null = null;

  onSettled(() => watchSystemTheme());

  onCleanup(() => {
    cleanupDrag?.();
    cleanupDrag = null;
  });

  createEffect(
    () => bridge,
    (activeBridge) => {
      if (!activeBridge) return;
      let active = true;
      let receivedPush = false;
      void activeBridge.getState().then((initial) => {
        if (active && !receivedPush && initial) setState(initial);
      });
      const stop = activeBridge.onState((next) => {
        if (!active) return;
        receivedPush = true;
        setState(next);
      });
      return () => {
        active = false;
        stop();
      };
    },
  );

  const activeBot = createMemo(() => {
    const current = state();
    if (!current || current.bots.length === 0) return null;
    return current.bots.find((bot) => bot.id === current.activeBotId) ?? current.bots[0] ?? null;
  });

  const hasWaiting = createMemo(() => {
    const current = state();
    if (!current) return false;
    return current.bots.some((bot) => bot.waiting > 0 || bot.state === "waiting");
  });

  const avatarState = createMemo(() => {
    const bot = activeBot();
    if (!bot) return "idle" as const;
    if (hasWaiting() && bot.state === "idle") return "waiting" as const;
    return bot.state;
  });

  const label = createMemo(() => {
    const bot = activeBot();
    return bot ? t("companion.orb.label", { bot: bot.name }) : t("companion.orb.labelDefault");
  });

  function handlePointerDown(event: PointerEvent) {
    if (event.button !== 0 || !bridge) return;
    event.preventDefault();
    cleanupDrag?.();
    cleanupDrag = null;
    const startX = event.screenX;
    const startY = event.screenY;
    let lastX = startX;
    let lastY = startY;
    let moved = false;
    const target = event.currentTarget as HTMLElement;
    try {
      target.setPointerCapture(event.pointerId);
    } catch {
      // Synthetic pointer events in tests may not have an active pointer id.
    }

    const onMove = (moveEvent: PointerEvent) => {
      const totalDx = moveEvent.screenX - startX;
      const totalDy = moveEvent.screenY - startY;
      if (!moved && Math.hypot(totalDx, totalDy) >= DRAG_THRESHOLD_PX) {
        moved = true;
        setDragging(true);
      }
      if (!moved) return;
      const stepDx = moveEvent.screenX - lastX;
      const stepDy = moveEvent.screenY - lastY;
      lastX = moveEvent.screenX;
      lastY = moveEvent.screenY;
      if (stepDx !== 0 || stepDy !== 0) {
        void bridge.act({ type: "moveOrb", dx: stepDx, dy: stepDy });
      }
    };

    const detach = () => {
      window.removeEventListener("pointermove", onMove);
      window.removeEventListener("pointerup", finish);
      window.removeEventListener("pointercancel", finish);
      if (cleanupDrag === detach) cleanupDrag = null;
    };

    const finish = (endEvent: PointerEvent) => {
      detach();
      if (moved) {
        const stepDx = endEvent.screenX - lastX;
        const stepDy = endEvent.screenY - lastY;
        setDragging(false);
        void bridge.act({ type: "saveOrbPosition", dx: stepDx, dy: stepDy });
      } else {
        void bridge.act({ type: "openBar" });
      }
    };

    cleanupDrag = detach;
    window.addEventListener("pointermove", onMove);
    window.addEventListener("pointerup", finish);
    window.addEventListener("pointercancel", finish);
  }

  function handleContextMenu(event: MouseEvent) {
    event.preventDefault();
    void bridge?.act({ type: "openOrbMenu" });
  }

  return (
    <main class="companion-orb">
      <button
        type="button"
        class={`companion-orb__btn${dragging() ? " is-dragging" : ""}${avatarState() === "working" || avatarState() === "thinking" ? " is-working" : ""}`}
        aria-label={label()}
        onPointerDown={handlePointerDown}
        onContextMenu={handleContextMenu}
      >
        <BotAvatar
          name={activeBot()?.name ?? "Neha"}
          picture={activeBot()?.picture ?? null}
          state={avatarState()}
          surface="desktop-orb"
          pose={
            avatarState() === "working" ||
            avatarState() === "thinking" ||
            avatarState() === "waiting"
              ? "front"
              : "still"
          }
          showDot
        />
      </button>
    </main>
  );
}
