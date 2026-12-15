import {
  createEffect,
  createMemo,
  createSignal,
  onCleanup,
  onSettled,
  Show,
  untrack,
} from "solid-js";
import { type Computer, computerOffersScreen } from "@/shared/api";
import { t } from "@/shared/i18n";
import { holdFocusIn } from "@/shared/lib/focusTrap";
import { openShortcutLayer } from "@/shared/lib/shortcuts";
import Icon from "@/shared/ui/Icon";
import StatePill from "@/shared/ui/StatePill";
import { attachInput } from "../model/input";
import { openScreen, type Screen, type ScreenPhase, type ScreenState } from "../model/screen";
import {
  clampScale,
  clampTransform,
  fitScale,
  fitTransform,
  isFitted,
  maxScale,
  panBy,
  type ScreenSize,
  type ScreenTransform,
  steppedScale,
  zoomAt,
  zoomPercent,
} from "../model/screenViewport";
import "./ScreenPanel.css";

// The Space's stable error codes, in the reader's language. An error without
// one, or with a code this client does not know, keeps the Space's message.
function errorText(message: string, code?: string): string {
  switch (code) {
    case "no_screen":
      return t("screen.error.noScreen");
    case "offline":
      return t("screen.error.offline");
    case "moved":
      return t("screen.error.moved");
    case "not_taking_work":
      return t("screen.error.notTakingWork");
    case "taken":
      return t("screen.error.taken");
    case "read_only":
      return t("screen.error.readOnly");
    case "not_started":
      return t("screen.note.failed");
    case "image_pull_failed":
      return t("screen.error.imagePullFailed");
    default:
      return message;
  }
}

export interface ScreenPanelProps {
  // The Bot whose screen this panel shows.
  bot: string;
  // The Bot's name, so a room that covers the Chat still says whose screen it is.
  botName?: string;
  // The reader closes the panel.
  onClose: () => void;
  // A phone shows the screen as its own full-viewport surface, with the Chat
  // and its draft underneath. A wider viewport keeps the inline card and may
  // expand it.
  immersive?: boolean;
  // The page accepted a takeover request: claim the screen once its picture is
  // live, so the User can start on it without pressing again.
  claim?: boolean;
  // The panel holds the screen, so the page may clear its request.
  onClaimed?: () => void;
  // A Local Computer's remote viewer receives the picture only. It never
  // attaches remote input or asks the Space for control, but the reader still
  // zooms and moves the picture.
  readOnly?: boolean;
  // The Computer the Chat holds. A Hosted Computer's state names the wait
  // before the Space reports a phase of its own; a Local Computer's display
  // already runs on that machine, so the panel keeps the generic note there.
  computer?: Computer | null;
}

// One Bot's screen: a live picture of its desktop, the keyboard and mouse while
// the User holds them, and the reader's own view of the picture.
//
// Watching changes nothing for the Bot. Take control gives the User the
// keyboard and mouse and pauses the Bot; I'm done gives the screen back. The
// Space is the authority on who holds it, so the panel shows what the Space
// says rather than what its own request asked for.
//
// The picture fits the frame by default. Pinch, the wheel, or the toolbar
// zooms around a point, one finger or a mouse drag moves a watched picture, and
// two fingers move a controlled one without touching the desktop.
export default function ScreenPanel(props: ScreenPanelProps) {
  const readOnly = () => props.readOnly === true;
  const [state, setState] = createSignal<ScreenState>("starting");
  // The Space's latest stage while the picture has not arrived. The Space's
  // phase frames replace the state the Computer itself suggested.
  const [phase, setPhase] = createSignal<ScreenPhase | null>(null);
  const [attempt, setAttempt] = createSignal(0);
  const [controlled, setControlled] = createSignal(false);
  const [claiming, setClaiming] = createSignal(false);
  // I'm done asks the Space to give the screen back; the panel keeps the
  // confirmed control until the Space says it did, so a refused release shows
  // its error and leaves the control to retry.
  const [releasing, setReleasing] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);
  // The picture's own size in display pixels, and the frame the panel gives it.
  const [display, setDisplay] = createSignal<ScreenSize | null>(null);
  const [frame, setFrame] = createSignal<ScreenSize>({ width: 0, height: 0 });
  // The local transform: one scale for the whole picture, and its offset in
  // the frame. Fit mode keeps the whole display visible as the frame changes;
  // a manual transform is remembered and clamped when either size changes.
  const [manualView, setManualView] = createSignal<ScreenTransform | null>(null);
  const [fitMode, setFitMode] = createSignal(true);
  const [expanded, setExpanded] = createSignal(false);
  let root: HTMLElement | undefined;
  let viewport: HTMLDivElement | undefined;
  let host: HTMLDivElement | undefined;
  let backButton: HTMLButtonElement | undefined;
  let closeButton: HTMLButtonElement | undefined;
  let screen: Screen | null = null;
  let detachInput: (() => void) | null = null;
  let frameObserver: ResizeObserver | null = null;
  let displayObserver: ResizeObserver | null = null;
  // The last picture size read from the canvas. A plain value keeps the
  // frame-buffer callback out of the reactive graph; the signal exists for the
  // JSX that lays the picture out.
  let knownDisplay: ScreenSize | null = null;
  // The Space's last word on who holds the screen, kept beside the signal so
  // teardown reads no reactive value from an effect callback.
  let holdsScreen = false;
  // One automatic claim for one request from the page: a refused claim waits
  // for the reader rather than asking again in a loop.
  let autoClaim: "idle" | "waiting" | "done" = "idle";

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
  const atCeiling = () => view().scale >= maxScale(scaleToFit()) - 0.001;
  const title = () =>
    props.botName ? t("screen.titleFor", { name: props.botName }) : t("screen.title");
  const hint = () => {
    if (readOnly()) return t("screen.hint.readOnly");
    if (controlled()) return t("screen.hint.control");
    return t("screen.hint.watch");
  };

  // The wait the Computer's own record names before the Space reports a phase.
  // Only a Hosted Computer is started by the Space, so only its state names
  // these stages: a Local Computer's display already runs on that machine, and
  // the watch has no Hosted wake to describe. A panel opened without the Chat's
  // Computer keeps the generic starting note rather than guessing which stage
  // it is in. A restoring Workspace keeps its own note while the record says
  // it is restoring, whatever wait stage the Space reports.
  const startingPhase = (): ScreenPhase | null => {
    const computer = props.computer;
    if (!computer || !computerOffersScreen(computer)) return null;
    return computer.asleep || computer.starting ? "waking" : "starting_desktop";
  };

  // The canvas is the frame buffer's own; the panel adds the input adapter to
  // it, which is what makes a controlled screen interactive and every picture
  // zoomable. The adapter sends nothing while this viewer does not hold the
  // screen, so a watched or read-only picture still pans and zooms locally.
  function attach(element: HTMLElement) {
    detachInput?.();
    detachInput = null;
    const canvas = element.querySelector("canvas");
    if (!canvas) return;
    detachInput = attachInput(canvas, (event) => screen?.send(event), {
      controlled,
      // The canvas holds the display's own pixels; its rendered size is what
      // the pointer is measured against, and the local transform is part of
      // that rendered size.
      displaySize: () =>
        canvas.width > 0 && canvas.height > 0
          ? { width: canvas.width, height: canvas.height }
          : null,
      view: {
        zoomAt: zoomPicture,
        panBy: panPicture,
        toggleZoom: togglePicture,
      },
    });
    // Observe the canvas from its first empty frame: the frame buffer grows
    // it when the desktop answers, and that growth is the picture's size.
    if (typeof ResizeObserver !== "undefined") {
      displayObserver?.disconnect();
      displayObserver = new ResizeObserver(() => readDisplay(element));
      displayObserver.observe(canvas);
    }
    readDisplay(element);
  }

  // The frame buffer reports the desktop's size on its canvas. Reading it is
  // what makes "fit" possible: the panel asks for the picture's own size
  // rather than assuming a display.
  function readDisplay(element: HTMLElement | undefined = host) {
    const canvas = element?.querySelector("canvas");
    if (!canvas || canvas.width <= 0 || canvas.height <= 0) return;
    const next = { width: canvas.width, height: canvas.height };
    if (knownDisplay?.width === next.width && knownDisplay.height === next.height) return;
    knownDisplay = next;
    setDisplay(next);
  }

  function stopWatchingDisplay() {
    displayObserver?.disconnect();
    displayObserver = null;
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
  }

  function fitPicture() {
    if (!display()) return;
    setFitMode(true);
    setManualView(null);
  }

  // Zooms around one point of the frame. The point under the reader's finger
  // or pointer stays under it, then the bounds keep the frame covered.
  function zoomPicture(factor: number, clientX: number, clientY: number) {
    const element = viewport;
    const size = display();
    if (!element || !size) return;
    const rect = element.getBoundingClientRect();
    if (rect.width <= 0 || rect.height <= 0) return;
    const next = zoomAt(view(), clampScale(view().scale * factor, scaleToFit()), size, frame(), {
      x: clientX - rect.left,
      y: clientY - rect.top,
    });
    setFitMode(isFitted(next, size, frame()));
    setManualView(next);
  }

  function panPicture(dx: number, dy: number) {
    const size = display();
    if (!size) return;
    const next = panBy(view(), size, frame(), dx, dy);
    setManualView(next);
    if (!isFitted(next, size, frame())) setFitMode(false);
  }

  // A double click or double tap on a watched picture asks for the closer
  // look; the next one returns to the whole display.
  function togglePicture(clientX: number, clientY: number) {
    if (atFit()) {
      const target = Math.min(maxScale(scaleToFit()), Math.max(1, scaleToFit() * 2));
      zoomPicture(target / Math.max(view().scale, 0.001), clientX, clientY);
      return;
    }
    fitPicture();
  }

  function stepZoom(direction: -1 | 1) {
    const size = display();
    if (!size) return;
    const next = zoomAt(view(), steppedScale(view(), size, frame(), direction), size, frame(), {
      x: frame().width / 2,
      y: frame().height / 2,
    });
    setFitMode(isFitted(next, size, frame()));
    setManualView(next);
  }

  function claim() {
    if (untrack(readOnly) || untrack(claiming) || untrack(controlled)) return;
    setError(null);
    setClaiming(true);
    screen?.claim();
  }

  function giveBack() {
    if (untrack(readOnly) || untrack(releasing)) return;
    setError(null);
    setReleasing(true);
    screen?.release();
  }

  // Leaving the panel while holding the screen gives it back at once: a
  // normal disconnect would start the Space's grace, which the panel does not
  // rely on.
  function closeScreen() {
    detachInput?.();
    detachInput = null;
    stopWatchingDisplay();
    if (holdsScreen) screen?.release();
    holdsScreen = false;
    screen?.close();
    screen = null;
  }

  // The page owns the phone's history step, so closing is one answer: the
  // page sets the screen closed and gives the Chat its step back.
  function dismiss() {
    props.onClose();
  }

  // The panel's connection ends with the panel, whatever closed it.
  onCleanup(closeScreen);

  // A retry, a Bot change, or a change in access mode replaces the picture:
  // the old connection ends first, so the Space serves one viewer for this
  // panel rather than two and a withdrawn control capability cannot leave an
  // input adapter on a now-read-only screen.
  createEffect(
    () => ({ bot: props.bot, attempt: attempt(), readOnly: readOnly() }),
    ({ bot, readOnly: locked }) => {
      const element = host;
      if (!element) return;
      closeScreen();
      setState("starting");
      setPhase(startingPhase());
      setControlled(false);
      setClaiming(false);
      setError(null);
      setFitMode(true);
      setManualView(null);
      screen = openScreen(
        element,
        bot,
        {
          onState: (next) => {
            setState(next);
            // A screen that is not live carries no keyboard and mouse: the
            // Space ends the control of a session whose screen stopped.
            if (next !== "live") {
              holdsScreen = false;
              setControlled(false);
              setClaiming(false);
              setReleasing(false);
            }
            readDisplay(element);
          },
          onControl: (next) => {
            holdsScreen = next;
            setControlled(next);
            setClaiming(false);
            setReleasing(false);
            if (next) {
              autoClaim = "done";
              props.onClaimed?.();
            }
          },
          onError: (message, code) => {
            setError(errorText(message, code));
            setClaiming(false);
            setReleasing(false);
            autoClaim = "done";
          },
          onPhase: (next) => setPhase(next),
        },
        { readOnly: locked },
      );
      attach(element);
    },
  );

  // A takeover the User accepted claims as soon as there is a picture to type
  // on. A screenshot from another client may hold the screen for a moment, so
  // this waits for the Space's own word instead of guessing.
  createEffect(
    () => ({
      asked: props.claim === true,
      live: state() === "live",
      held: controlled(),
      readOnly: readOnly(),
    }),
    ({ asked, live, held, readOnly: locked }) => {
      if (locked) return;
      if (!asked) {
        autoClaim = "idle";
        return;
      }
      if (held) {
        autoClaim = "done";
        return;
      }
      if (!live || autoClaim !== "idle") return;
      autoClaim = "waiting";
      claim();
    },
  );

  // Holding the screen means the keyboard belongs to it, so the canvas takes
  // the focus and the User can type without clicking first.
  createEffect(
    () => ({ held: controlled(), readOnly: readOnly() }),
    ({ held, readOnly: locked }) => {
      if (!held || locked) return;
      host?.querySelector("canvas")?.focus({ preventScroll: true });
    },
  );

  // A room on a phone, or an expanded card, covers the client: the keyboard
  // stays on the screen's own controls until it closes.
  createEffect(
    () => ({ immersive: props.immersive === true, expanded: expanded() }),
    ({ immersive, expanded: open }) => {
      if (!immersive && !open) return;
      return holdFocusIn({
        panel: () => root,
        fallback: () => backButton ?? closeButton,
      });
    },
  );

  // Escape closes the surface that covers the Chat: the phone's room, or an
  // expanded card. An ordinary inline card leaves the client's shortcuts
  // alone, so Search and New Bot still answer while it is open.
  createEffect(
    () => ({ immersive: props.immersive === true, expanded: expanded() }),
    ({ immersive, expanded: open }) => {
      if (!immersive && !open) return;
      return openShortcutLayer({
        id: "screen",
        close: () => {
          if (expanded()) setExpanded(false);
          else dismiss();
        },
      });
    },
  );

  // The room is the only surface in view: a wheel over its head or foot must
  // not scroll the Chat underneath it.
  createEffect(
    () => ({ immersive: props.immersive === true, expanded: expanded() }),
    ({ immersive, expanded: open }) => {
      const element = root;
      if (!element || (!immersive && !open)) return;
      const hold = (event: WheelEvent) => {
        if (event.cancelable) event.preventDefault();
      };
      element.addEventListener("wheel", hold, { passive: false });
      return () => element.removeEventListener("wheel", hold);
    },
  );

  onSettled(() => {
    const previousFocus =
      document.activeElement instanceof HTMLElement ? document.activeElement : null;
    measureFrame();
    if (props.immersive || expanded()) {
      (props.immersive ? backButton : closeButton)?.focus({ preventScroll: true });
    }
    if (typeof ResizeObserver !== "undefined" && viewport) {
      frameObserver = new ResizeObserver(() => measureFrame());
      frameObserver.observe(viewport);
    } else {
      window.addEventListener("resize", measureFrame);
    }

    return () => {
      frameObserver?.disconnect();
      frameObserver = null;
      window.removeEventListener("resize", measureFrame);
      if (previousFocus?.isConnected) previousFocus.focus({ preventScroll: true });
    };
  });

  const note = () => {
    if (error()) return error();
    if (state() === "starting") {
      // A read-only Local watch never starts a Computer of the viewer's, so it
      // keeps its own note instead of the Hosted wakes.
      if (readOnly()) return t("screen.note.startingReadOnly");
      if (props.computer?.restoring === true) return t("screen.note.restoring");
      if (phase() === "waking") return t("screen.note.waking");
      if (phase() === "starting_desktop") return t("screen.note.startingDesktop");
      if (phase() === "pulling_image") return t("screen.note.pullingImage");
    }
    return t(`screen.note.${state()}`);
  };

  return (
    // biome-ignore lint/a11y/useAriaPropsSupportedByRole: a room and an expanded card are dialogs; the inline card is a region.
    <section
      ref={root}
      class={`screen${props.immersive ? " screen--room" : ""}${expanded() ? " screen--expanded" : ""}`}
      role={props.immersive || expanded() ? "dialog" : undefined}
      aria-modal={props.immersive || expanded() ? "true" : undefined}
      aria-label={t("screen.aria")}
    >
      <header class="screen__head">
        <Show when={props.immersive}>
          <button
            class="icon-btn page__back screen__back"
            type="button"
            ref={backButton}
            onClick={dismiss}
            aria-label={t("screen.back")}
            title={t("screen.back")}
          >
            <Icon name="chevron-left" size="sm" />
          </button>
        </Show>
        <h2 class="screen__title" title={title()}>
          {title()}
        </h2>
        <StatePill
          class="screen__state"
          state={state() === "live" ? "connected" : state() === "failed" ? "failed" : "idle"}
          label={t(`screen.state.${state()}`)}
        />
        <span class="screen__spacer" />
        <Show when={state() === "live"}>
          <span
            class={
              !readOnly() && controlled()
                ? "screen__control screen__control--you"
                : "screen__control"
            }
            role="status"
          >
            {readOnly()
              ? t("screen.control.readOnly")
              : controlled()
                ? t("screen.control.you")
                : t("screen.control.watch")}
          </span>
          <Show
            when={readOnly()}
            fallback={
              <Show
                when={controlled()}
                fallback={
                  <button
                    class="btn btn--primary screen__action"
                    type="button"
                    disabled={claiming()}
                    onClick={claim}
                  >
                    {claiming() ? t("screen.claiming") : t("screen.takeControl")}
                  </button>
                }
              >
                <button
                  class="btn btn--quiet screen__action"
                  type="button"
                  disabled={releasing()}
                  onClick={giveBack}
                >
                  {releasing() ? t("screen.releasing") : t("screen.done")}
                </button>
              </Show>
            }
          >
            <button class="btn btn--quiet screen__action" type="button" onClick={dismiss}>
              {t("screen.done")}
            </button>
          </Show>
        </Show>
        <Show when={!props.immersive}>
          <button
            class="icon-btn screen__close"
            type="button"
            ref={closeButton}
            onClick={dismiss}
            aria-label={t("screen.close")}
            title={t("screen.close")}
          >
            <Icon name="x" size="sm" />
          </button>
        </Show>
      </header>
      <div
        class={
          state() === "failed" ? "screen__viewport screen__viewport--failed" : "screen__viewport"
        }
        ref={viewport}
      >
        <div
          class="screen__stage"
          style={{
            transform: `translate(${view().x}px, ${view().y}px) scale(${view().scale})`,
          }}
        >
          <div
            class="screen__view"
            ref={host}
            style={{
              width: display() ? `${display()?.width}px` : "0",
              height: display() ? `${display()?.height}px` : "0",
            }}
          />
        </div>
        <Show when={state() !== "live"}>
          <div class="screen__overlay">
            <p class="screen__note" role="status">
              <span>{note()}</span>
              <Show when={state() === "failed" || state() === "closed"}>
                <button
                  class="screen__retry"
                  type="button"
                  onClick={() => setAttempt(attempt() + 1)}
                >
                  {t("screen.retry")}
                </button>
              </Show>
            </p>
          </div>
        </Show>
      </div>
      <Show when={state() === "live" && error()}>
        <p class="screen__note screen__note--error" role="alert">
          <Icon name="alert" size="sm" />
          <span>{error()}</span>
        </p>
      </Show>
      <Show when={state() === "live"}>
        <footer class="screen__foot">
          <p class="screen__hint">{hint()}</p>
          <div class="screen__tools" role="toolbar" aria-label={t("screen.tools")}>
            <button
              class="screen__tool"
              type="button"
              onClick={() => stepZoom(-1)}
              disabled={atFit()}
              aria-label={t("screen.zoomOut")}
              title={t("screen.zoomOut")}
            >
              <Icon name="minus" size="sm" />
            </button>
            <button
              class={atFit() ? "screen__fit screen__fit--on" : "screen__fit"}
              type="button"
              onClick={fitPicture}
              aria-label={
                atFit()
                  ? t("screen.fitAria")
                  : t("screen.zoomAria", { percent: zoomPercent(view().scale) })
              }
              aria-pressed={atFit() ? "true" : "false"}
              title={t("screen.fitAria")}
            >
              {atFit() ? t("screen.fit") : `${zoomPercent(view().scale)}%`}
            </button>
            <button
              class="screen__tool"
              type="button"
              onClick={() => stepZoom(1)}
              disabled={atCeiling()}
              aria-label={t("screen.zoomIn")}
              title={t("screen.zoomIn")}
            >
              <Icon name="plus" size="sm" />
            </button>
            <span class="screen__spacer" />
            <Show when={!props.immersive}>
              <button
                class="screen__tool"
                type="button"
                onClick={() => setExpanded(!expanded())}
                aria-label={expanded() ? t("screen.collapse") : t("screen.expand")}
                title={expanded() ? t("screen.collapse") : t("screen.expand")}
              >
                <Icon name={expanded() ? "collapse" : "expand"} size="sm" />
              </button>
            </Show>
          </div>
        </footer>
      </Show>
    </section>
  );
}
