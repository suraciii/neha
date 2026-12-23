import { createEffect, createSignal, onSettled } from "solid-js";
import { t } from "@/shared/i18n";
import { useReducedMotion } from "@/shared/lib/interaction";
import { TooltipPopover, useTooltip } from "@/shared/ui/Tooltip";
import {
  paintWelcomeDie,
  WELCOME_DIE_CELL_PX,
  WELCOME_DIE_COLUMNS,
  WELCOME_DIE_REST_SRC,
  WELCOME_DIE_ROLL_FRAMES,
  WELCOME_DIE_ROLL_SRC,
  WELCOME_DIE_TAP_SRC,
  type WelcomeDieClip,
  type WelcomeDieImages,
  type WelcomeDieStage,
  welcomeDieDurationMs,
  welcomeDieStage,
} from "./welcomeMotion";

// Whether the first-run welcome has already shown its entrance in this page
// session. It lives outside the component so returning from the remote
// address form, clearing a busy state, restoring the window or remounting the
// welcome cannot replay the roll. A fresh page load is a new first run.
let welcomeIntroEntered = false;

/** Starts each test case on a fresh first run. */
export function resetWelcomeIntroForTests(): void {
  welcomeIntroEntered = false;
}

const REST_CELL_INDEX = WELCOME_DIE_ROLL_FRAMES.length - 1;
const REST_CELL_COLUMN = REST_CELL_INDEX % WELCOME_DIE_COLUMNS;
const REST_CELL_ROW = Math.floor(REST_CELL_INDEX / WELCOME_DIE_COLUMNS);

/** The band the moving die is allowed to occupy: below the page header and
 * above the welcome title, across the launcher's full width. */
function readStage(button: HTMLButtonElement | undefined): WelcomeDieStage | null {
  if (!button) return null;
  const launcher = button.closest<HTMLElement>(".launcher");
  const header = launcher?.querySelector<HTMLElement>(".launcher__head");
  const title = launcher?.querySelector<HTMLElement>(".launcher__welcome-title");
  if (!launcher || !header || !title) return null;
  const launcherRect = launcher.getBoundingClientRect();
  const buttonRect = button.getBoundingClientRect();
  const headerRect = header.getBoundingClientRect();
  const titleRect = title.getBoundingClientRect();
  return welcomeDieStage({
    buttonLeft: buttonRect.left - launcherRect.left,
    buttonTop: buttonRect.top - launcherRect.top,
    buttonWidth: buttonRect.width,
    buttonHeight: buttonRect.height,
    viewportWidth: launcherRect.width,
    viewportHeight: launcherRect.height,
    headerBottom: headerRect.bottom - launcherRect.top,
    titleTop: titleRect.top - launcherRect.top,
    devicePixelRatio: window.devicePixelRatio || 1,
  });
}

function loadAtlas(src: string): Promise<HTMLImageElement> {
  return new Promise((resolve, reject) => {
    const image = new Image();
    image.decoding = "async";
    let settled = false;
    const succeed = () => {
      if (!settled) {
        settled = true;
        resolve(image);
      }
    };
    const fail = () => {
      if (!settled) {
        settled = true;
        reject(new Error(`cannot load ${src}`));
      }
    };
    image.onload = succeed;
    image.onerror = fail;
    image.src = src;
    if (typeof image.decode === "function") image.decode().then(succeed, fail);
  });
}

// This die belongs to the welcome page. Its rolls never change a Bot's picture.
export default function WelcomeDie(props: { active: boolean }) {
  const reduced = useReducedMotion();
  let buttonEl: HTMLButtonElement | undefined;
  let canvasEl: HTMLCanvasElement | undefined;

  const [phase, setPhase] = createSignal<"rest" | "roll" | "tap">("rest");
  // An entry the page has already seen starts settled when it remounts.
  const [introDone, setIntroDone] = createSignal(welcomeIntroEntered);
  const [layoutOk, setLayoutOk] = createSignal(false);
  const [failed, setFailed] = createSignal(false);

  // Image and clock state is deliberately non-reactive: none of it affects
  // the rendered button, and changing it must not schedule an effect.
  let rollImage: HTMLImageElement | null = null;
  let tapImage: HTMLImageElement | null = null;
  let restCell: HTMLCanvasElement | null = null;
  let rollLoading = false;
  let tapPrep: Promise<boolean> | null = null;
  let tapRequest = 0;
  let tapRelease = 0;
  let tapWanted = false;
  let introPending = false;
  let activeClip: WelcomeDieClip | null = null;
  let raf = 0;
  let startedAt = 0;
  let disposed = false;

  const canPress = () => props.active && !reduced() && !failed() && introDone() && layoutOk();
  const animating = () => phase() !== "rest";
  const label = () => t("desktop.welcome.die");

  function stopClock(): void {
    if (raf !== 0) cancelAnimationFrame(raf);
    raf = 0;
    activeClip = null;
  }

  function hideCanvas(): void {
    const canvas = canvasEl;
    if (!canvas) return;
    canvas.style.display = "none";
    if (canvas.width !== 0) canvas.width = 0;
    if (canvas.height !== 0) canvas.height = 0;
  }

  function settleIntro(): void {
    introPending = false;
    setIntroDone(true);
  }

  function releaseTap(): void {
    tapImage = null;
    tapWanted = false;
    tapRequest += 1;
    tapRelease += 1;
  }

  function toRest(): void {
    stopClock();
    setPhase("rest");
    hideCanvas();
  }

  function failMotion(): void {
    setFailed(true);
    introPending = false;
    settleIntro();
    toRest();
    rollImage = null;
    releaseTap();
  }

  function captureRestCell(image: HTMLImageElement | null): HTMLCanvasElement | null {
    if (!image || typeof document === "undefined") return null;
    const cell = document.createElement("canvas");
    cell.width = WELCOME_DIE_CELL_PX;
    cell.height = WELCOME_DIE_CELL_PX;
    const ctx = cell.getContext("2d");
    if (!ctx) return null;
    try {
      ctx.drawImage(
        image,
        REST_CELL_COLUMN * WELCOME_DIE_CELL_PX,
        REST_CELL_ROW * WELCOME_DIE_CELL_PX,
        WELCOME_DIE_CELL_PX,
        WELCOME_DIE_CELL_PX,
        0,
        0,
        WELCOME_DIE_CELL_PX,
        WELCOME_DIE_CELL_PX,
      );
      return cell;
    } catch {
      return null;
    }
  }

  async function loadTapAssets(): Promise<boolean> {
    const release = tapRelease;
    if (!restCell) {
      const roll = await loadAtlas(WELCOME_DIE_ROLL_SRC);
      if (disposed) return false;
      restCell = captureRestCell(roll);
    }
    if (!restCell) return false;
    if (!tapImage) {
      const tap = await loadAtlas(WELCOME_DIE_TAP_SRC);
      if (disposed || release !== tapRelease) return false;
      if (!props.active || reduced() || failed()) return false;
      tapImage = tap;
    }
    return true;
  }

  function prepareTap(): Promise<boolean> {
    if (tapPrep === null) {
      const pending = loadTapAssets();
      tapPrep = pending.then(
        (ok) => {
          tapPrep = null;
          return ok;
        },
        (error: unknown) => {
          tapPrep = null;
          throw error;
        },
      );
    }
    return tapPrep;
  }

  function warmTap(): void {
    if (!canPress() || activeClip !== null || tapPrep !== null) return;
    if (tapImage && restCell) return;
    void prepareTap().then(
      (ok) => {
        if (disposed || !ok) return;
        if (!props.active || reduced() || failed()) releaseTap();
      },
      () => {
        if (!disposed) failMotion();
      },
    );
  }

  function releaseIdleTap(): void {
    if (activeClip !== null || tapWanted) return;
    if (document.activeElement === buttonEl) return;
    releaseTap();
  }

  function fitCanvas(stage: WelcomeDieStage): HTMLCanvasElement | null {
    const canvas = canvasEl;
    if (!canvas) return null;
    const width = Math.max(1, Math.round(stage.canvasWidth * stage.dpr));
    const height = Math.max(1, Math.round(stage.bandHeight * stage.dpr));
    if (canvas.width !== width) canvas.width = width;
    if (canvas.height !== height) canvas.height = height;
    canvas.style.display = "block";
    canvas.style.left = "0px";
    canvas.style.top = `${stage.bandTop}px`;
    canvas.style.width = `${stage.canvasWidth}px`;
    canvas.style.height = `${stage.bandHeight}px`;
    return canvas;
  }

  function drawFrame(stage: WelcomeDieStage, clip: WelcomeDieClip, elapsedMs: number): boolean {
    const canvas = fitCanvas(stage);
    if (!canvas) return false;
    const ctx = canvas.getContext("2d");
    if (!ctx) return false;
    let images: WelcomeDieImages;
    if (clip === "roll") {
      if (!rollImage) return false;
      images = { roll: rollImage };
    } else {
      if (!restCell || !tapImage) return false;
      images = { rest: restCell, tap: tapImage };
    }
    try {
      ctx.setTransform(1, 0, 0, 1, 0, 0);
      ctx.clearRect(0, 0, canvas.width, canvas.height);
      ctx.setTransform(stage.dpr, 0, 0, stage.dpr, 0, 0);
      return paintWelcomeDie(ctx, stage, clip, elapsedMs, images);
    } catch {
      return false;
    }
  }

  function completeAnimation(clip: WelcomeDieClip): void {
    toRest();
    if (clip === "roll") {
      restCell = captureRestCell(rollImage);
      rollImage = null;
      settleIntro();
    } else {
      // Keep the click atlas while the pointer or keyboard focus stays on the
      // die so repeated presses start immediately; leaving releases it.
      releaseIdleTap();
    }
  }

  function abortToRest(): void {
    const clip = activeClip;
    toRest();
    if (clip === "roll") {
      introPending = false;
      settleIntro();
      rollImage = null;
    }
    releaseTap();
  }

  function tick(now: number): void {
    raf = 0;
    const clip = activeClip;
    if (clip === null || disposed) return;
    if (!props.active || reduced() || failed() || document.hidden) {
      abortToRest();
      return;
    }
    const stage = readStage(buttonEl);
    if (!stage) {
      setLayoutOk(false);
      abortToRest();
      return;
    }
    setLayoutOk(true);
    const elapsed = Math.max(0, now - startedAt);
    if (elapsed >= welcomeDieDurationMs(clip, stage.leadIn)) {
      completeAnimation(clip);
      return;
    }
    if (!drawFrame(stage, clip, elapsed)) {
      failMotion();
      return;
    }
    raf = requestAnimationFrame(tick);
  }

  function beginRoll(): void {
    if (activeClip !== null || phase() !== "rest" || !rollImage) return;
    if (!props.active || reduced() || failed()) return;
    const stage = readStage(buttonEl);
    if (!stage) {
      setLayoutOk(false);
      settleIntro();
      rollImage = null;
      return;
    }
    setLayoutOk(true);
    introPending = false;
    setPhase("roll");
    activeClip = "roll";
    startedAt = performance.now();
    if (!drawFrame(stage, "roll", 0)) {
      failMotion();
      return;
    }
    raf = requestAnimationFrame(tick);
  }

  function loadRollAtlas(active: boolean, isReduced: boolean, isFailed: boolean): void {
    if (rollImage || rollLoading || disposed || isFailed || isReduced) return;
    if (!active || !introPending) return;
    rollLoading = true;
    void loadAtlas(WELCOME_DIE_ROLL_SRC).then(
      (image) => {
        rollLoading = false;
        if (disposed || !introPending || !props.active || reduced() || failed()) return;
        rollImage = image;
        beginRoll();
      },
      () => {
        rollLoading = false;
        if (!disposed && props.active) failMotion();
      },
    );
  }

  function beginTap(): void {
    if (activeClip !== null || phase() !== "rest" || !tapImage || !restCell) return;
    if (!canPress()) return;
    const stage = readStage(buttonEl);
    if (!stage) {
      setLayoutOk(false);
      return;
    }
    setLayoutOk(true);
    setPhase("tap");
    activeClip = "tap";
    startedAt = performance.now();
    if (!drawFrame(stage, "tap", 0)) {
      failMotion();
      return;
    }
    raf = requestAnimationFrame(tick);
  }

  function onActivate(): void {
    if (!canPress() || activeClip !== null) return;
    if (tapImage && restCell) {
      beginTap();
      return;
    }
    tapWanted = true;
    const request = ++tapRequest;
    void prepareTap().then(
      (ok) => {
        if (disposed || request !== tapRequest) return;
        if (!ok) {
          tapWanted = false;
          return;
        }
        if (!tapWanted || !canPress() || activeClip !== null) {
          tapWanted = false;
          return;
        }
        tapWanted = false;
        beginTap();
      },
      () => {
        if (disposed || request !== tapRequest) return;
        tapWanted = false;
        failMotion();
      },
    );
  }

  function refreshLayout(): void {
    const ok = readStage(buttonEl) !== null;
    setLayoutOk(ok);
    if (!ok && activeClip !== null) abortToRest();
  }

  function onVisibilityChange(): void {
    if (!document.hidden) return;
    introPending = false;
    if (welcomeIntroEntered && !introDone()) settleIntro();
    abortToRest();
    rollImage = null;
  }

  onSettled(() => {
    refreshLayout();
    document.addEventListener("visibilitychange", onVisibilityChange);
    window.addEventListener("resize", refreshLayout);
    return () => {
      disposed = true;
      stopClock();
      document.removeEventListener("visibilitychange", onVisibilityChange);
      window.removeEventListener("resize", refreshLayout);
      rollImage = null;
      restCell = null;
      releaseTap();
      hideCanvas();
    };
  });

  // The entrance is recorded the first time the first-run welcome is actually
  // on screen. Later active changes, returns from the address form, busy
  // clears, hidden windows, reduced-motion toggles or remounts settle to the
  // static front view instead of rolling again.
  createEffect(
    () => ({ active: props.active, reduced: reduced(), failed: failed(), introDone: introDone() }),
    ({ active, reduced: isReduced, failed: isFailed, introDone: done }) => {
      if (!active || isReduced) {
        if (active && isReduced && !welcomeIntroEntered) {
          // Reduced motion from the start greets with the still mark and never
          // plays a late entrance when the preference changes later.
          welcomeIntroEntered = true;
          settleIntro();
        }
        introPending = false;
        const rolling = activeClip === "roll";
        toRest();
        if (welcomeIntroEntered && !done) settleIntro();
        if (rolling) rollImage = null;
        releaseTap();
        return;
      }
      if (!welcomeIntroEntered) {
        welcomeIntroEntered = true;
        const stage = readStage(buttonEl);
        setLayoutOk(stage !== null);
        if (!stage) {
          settleIntro();
          return;
        }
        introPending = true;
        loadRollAtlas(active, isReduced, isFailed);
      }
    },
  );

  const [dieAnchor, setDieAnchor] = createSignal<HTMLButtonElement>();
  const dieTip = useTooltip({
    content: () => (canPress() ? label() : undefined),
    anchor: dieAnchor,
    disabled: () => !canPress(),
    describe: () => false,
    keyboardFocusOnly: true,
  });

  return (
    <>
      <button
        ref={(element) => {
          buttonEl = element;
          setDieAnchor(element);
        }}
        type="button"
        class={`launcher__die${animating() ? " launcher__die--animating" : ""}`}
        data-motion={phase()}
        disabled={!canPress()}
        aria-hidden={!canPress() ? "true" : undefined}
        aria-label={canPress() ? label() : undefined}
        onClick={onActivate}
        onMouseEnter={dieTip.onMouseEnter}
        onMouseLeave={dieTip.onMouseLeave}
        onPointerEnter={() => warmTap()}
        onPointerLeave={() => releaseIdleTap()}
        onPointerDown={() => {
          dieTip.onPointerDown();
          warmTap();
        }}
        onFocus={() => {
          dieTip.onFocusIn();
          warmTap();
        }}
        onBlur={() => {
          dieTip.onFocusOut();
          queueMicrotask(releaseIdleTap);
        }}
      >
        <img src={WELCOME_DIE_REST_SRC} alt="" width="360" height="360" decoding="async" />
      </button>
      <TooltipPopover
        anchor={dieAnchor()}
        open={dieTip.open()}
        tooltipId={dieTip.tooltipId}
        content={canPress() ? label() : undefined}
        onClose={dieTip.hide}
      />
      <canvas ref={canvasEl} class="launcher__die-layer" />
    </>
  );
}
