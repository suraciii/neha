import { createEffect, createSignal, onCleanup, Show, untrack } from "solid-js";
import { t } from "@/shared/i18n";
import Icon from "@/shared/ui/Icon";
import { attachInput } from "../model/input";
import { openScreen, type Screen, type ScreenState } from "../model/screen";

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
    default:
      return message;
  }
}

export interface ScreenPanelProps {
  // The Bot whose screen this panel shows.
  bot: string;
  // The reader closes the panel.
  onClose: () => void;
  // The page accepted a takeover request: claim the screen once its picture is
  // live, so the User can start on it without pressing again.
  claim?: boolean;
  // The panel holds the screen, so the page may clear its request.
  onClaimed?: () => void;
  // A Local Computer's remote viewer receives the picture only. It never
  // attaches input or asks the Space for control.
  readOnly?: boolean;
}

// One Bot's screen: a live picture of its desktop, and its keyboard and mouse
// while the User holds them.
//
// Watching changes nothing for the Bot. Take control gives the User the
// keyboard and mouse and pauses the Bot; I'm done gives the screen back. The
// Space is the authority on who holds it, so the panel shows what the Space
// says rather than what its own request asked for.
export default function ScreenPanel(props: ScreenPanelProps) {
  const readOnly = () => props.readOnly === true;
  const [state, setState] = createSignal<ScreenState>("starting");
  const [attempt, setAttempt] = createSignal(0);
  const [controlled, setControlled] = createSignal(false);
  const [claiming, setClaiming] = createSignal(false);
  // I'm done asks the Space to give the screen back; the panel keeps the
  // confirmed control until the Space says it did, so a refused release shows
  // its error and leaves the control to retry.
  const [releasing, setReleasing] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);
  let host: HTMLDivElement | undefined;
  let screen: Screen | null = null;
  let detachInput: (() => void) | null = null;
  // One automatic claim for one request from the page: a refused claim waits
  // for the reader rather than asking again in a loop.
  let autoClaim: "idle" | "waiting" | "done" = "idle";

  // The canvas is the frame buffer's own; the panel adds the input adapter to
  // it, which is what makes a controlled screen interactive.
  function attach(element: HTMLElement) {
    detachInput?.();
    detachInput = null;
    if (readOnly()) return;
    const canvas = element.querySelector("canvas");
    if (!canvas) return;
    detachInput = attachInput(canvas, (event) => screen?.send(event), {
      controlled,
      // The canvas holds the display's own pixels; its rendered size is what
      // the pointer is measured against.
      displaySize: () =>
        canvas.width > 0 && canvas.height > 0
          ? { width: canvas.width, height: canvas.height }
          : null,
    });
  }

  function claim() {
    if (readOnly() || untrack(claiming) || untrack(controlled)) return;
    setError(null);
    setClaiming(true);
    screen?.claim();
  }

  function giveBack() {
    if (readOnly() || untrack(releasing)) return;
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
    if (untrack(controlled)) screen?.release();
    screen?.close();
    screen = null;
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
      setControlled(false);
      setClaiming(false);
      setError(null);
      screen = openScreen(
        element,
        bot,
        {
          onState: (next) => {
            setState(next);
            // A screen that is not live carries no keyboard and mouse: the
            // Space ends the control of a session whose screen stopped.
            if (next !== "live") {
              setControlled(false);
              setClaiming(false);
              setReleasing(false);
            }
          },
          onControl: (next) => {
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
    () => ({ asked: props.claim === true, live: state() === "live", held: controlled() }),
    ({ asked, live, held }) => {
      if (readOnly()) return;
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
    () => controlled(),
    (held) => {
      if (!held || readOnly()) return;
      host?.querySelector("canvas")?.focus({ preventScroll: true });
    },
  );

  const note = () => {
    if (error()) return error();
    if (state() === "starting" && readOnly()) return t("screen.note.startingReadOnly");
    return t(`screen.note.${state()}`);
  };

  return (
    <section class="screen" aria-label={t("screen.aria")}>
      <header class="screen__head">
        <h2 class="screen__title">{t("screen.title")}</h2>
        <span class={state() === "live" ? "screen__state screen__state--live" : "screen__state"}>
          {t(`screen.state.${state()}`)}
        </span>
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
            <button class="btn btn--quiet screen__action" type="button" onClick={props.onClose}>
              {t("screen.done")}
            </button>
          </Show>
        </Show>
        <button
          class="screen__close"
          type="button"
          onClick={props.onClose}
          aria-label={t("screen.close")}
        >
          <Icon name="x" size="sm" />
        </button>
      </header>
      <div
        class={state() === "failed" ? "screen__view screen__view--failed" : "screen__view"}
        ref={host}
      />
      <Show when={state() !== "live"}>
        <p class="screen__note" role="status">
          <span>{note()}</span>
          <Show when={state() === "failed" || state() === "closed"}>
            <button class="screen__retry" type="button" onClick={() => setAttempt(attempt() + 1)}>
              {t("screen.retry")}
            </button>
          </Show>
        </p>
      </Show>
      <Show when={state() === "live" && error()}>
        <p class="screen__note screen__note--error" role="alert">
          <Icon name="alert" size="sm" />
          <span>{error()}</span>
        </p>
      </Show>
      <Show when={!readOnly() && controlled()}>
        <p class="screen__note">{t("screen.control.hint")}</p>
      </Show>
    </section>
  );
}
