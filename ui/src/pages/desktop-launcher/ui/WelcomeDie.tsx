import { createEffect, createSignal, onSettled, Show } from "solid-js";
import { t } from "@/shared/i18n";
import { rollNextD20 } from "@/shared/lib/d20";
import { diceArt, useReducedMotion } from "@/shared/ui/BotAvatar";
import Icon from "@/shared/ui/Icon";
import { drawWelcomeDie } from "./welcomeDieArt";

const FIRST_POSE = 9;
const ROLL_MS = 1000;
const REST_MS = 1400;

// This die belongs to the welcome page. Its rolls never change a Bot's picture.
export default function WelcomeDie(props: { active: boolean }) {
  const reduced = useReducedMotion();
  const [paused, setPaused] = createSignal(false);
  const [visible, setVisible] = createSignal(!document.hidden);
  const [unavailable, setUnavailable] = createSignal(typeof Path2D === "undefined");
  const interactive = () => props.active && !reduced() && !unavailable();
  const label = () => t(paused() ? "desktop.welcome.resume" : "desktop.welcome.pause");
  let button!: HTMLButtonElement;
  let canvas: HTMLCanvasElement | undefined;
  let pose = FIRST_POSE;
  let direction = 1;

  onSettled(() => {
    let onscreen = true;
    const update = () => setVisible(onscreen && !document.hidden);
    const observer =
      typeof IntersectionObserver === "undefined"
        ? null
        : new IntersectionObserver(([entry]) => {
            onscreen = entry?.isIntersecting === true;
            update();
          });
    observer?.observe(button);
    document.addEventListener("visibilitychange", update);
    return () => {
      observer?.disconnect();
      document.removeEventListener("visibilitychange", update);
    };
  });

  createEffect(
    () => interactive() && visible() && !paused(),
    (rolling) => {
      if (!canvas) return;
      const ctx = canvas.getContext("2d");
      if (!ctx) {
        setUnavailable(true);
        return;
      }
      drawWelcomeDie(ctx, pose, pose, 0, direction);
      if (!rolling) return;

      // Subscribe to animation frames only in flight. Resting, editing an
      // address and leaving the page require no frame work.
      let frame = 0;
      const roll = () => {
        const from = pose;
        pose = rollNextD20(from);
        direction = -direction;
        const start = performance.now();
        const step = (now: number) => {
          const progress = Math.min(1, Math.max(0, (now - start) / ROLL_MS));
          drawWelcomeDie(ctx, from, pose, progress, direction);
          if (progress < 1) frame = requestAnimationFrame(step);
          else timer = window.setTimeout(roll, REST_MS);
        };
        frame = requestAnimationFrame(step);
      };
      let timer = window.setTimeout(roll, 420);
      return () => {
        window.clearTimeout(timer);
        cancelAnimationFrame(frame);
      };
    },
  );

  return (
    <button
      ref={button}
      type="button"
      class="launcher__die"
      disabled={!interactive()}
      aria-hidden={!interactive() ? "true" : undefined}
      aria-label={interactive() ? label() : undefined}
      title={interactive() ? label() : undefined}
      onClick={() => setPaused((value) => !value)}
    >
      <Show when={!unavailable()} fallback={<span innerHTML={diceArt(FIRST_POSE).markup} />}>
        <canvas ref={canvas} width="512" height="512" />
      </Show>
      <Show when={interactive()}>
        <span class={`launcher__motion${paused() ? " launcher__motion--paused" : ""}`}>
          <Icon name={paused() ? "play" : "pause"} size="sm" />
        </span>
      </Show>
    </button>
  );
}
