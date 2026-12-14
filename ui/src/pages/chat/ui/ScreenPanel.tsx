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
import { attachInput, type ControlEvent, KEYSYMS, keysymFor } from "../model/input";
import {
  openScreen,
  type Screen,
  type ScreenCapabilities,
  type ScreenPhase,
  type ScreenState,
} from "../model/screen";
import {
  clampScale,
  clampTransform,
  fitScale,
  fitTransform,
  isFitted,
  maxScale,
  panBy,
  revealPoint,
  type ScreenSize,
  type ScreenTransform,
  steppedScale,
  zoomAt,
  zoomPercent,
} from "../model/screenViewport";
import { attachTextInput, type ModifierState, type TextInput } from "../model/textInputBridge";
import "./ScreenPanel.css";

// A Space that sends no capabilities frame offers no text path and no
// horizontal wheel; the panel keeps those conservative defaults.
const NO_CAPABILITIES: ScreenCapabilities = {
  text: false,
  wheel_x: false,
  vault_fill: false,
  os: null,
};

// A phone or tablet starts in touch mode, a desktop mouse in mouse mode.
// jsdom has no matchMedia, so tests start with the mouse.
function initialInputMode(): "mouse" | "touch" {
  if (typeof window === "undefined") return "mouse";
  return window.matchMedia?.("(pointer: coarse)")?.matches === true ? "touch" : "mouse";
}

// The keys the extended row taps. KEYSYMS is a plain table, so a missing name
// is a programming error rather than a silent no-op.
function keyOf(name: string): number {
  const keysym = KEYSYMS[name];
  if (keysym === undefined) throw new Error(`unknown X keysym: ${name}`);
  return keysym;
}

const ESCAPE_KEY = keyOf("Escape");
const TAB_KEY = keyOf("Tab");
const CTRL_KEY = keyOf("Control");
const ALT_KEY = keyOf("Alt");
const CMD_KEY = keyOf("Meta");
const LEFT_KEY = keyOf("ArrowLeft");
const UP_KEY = keyOf("ArrowUp");
const DOWN_KEY = keyOf("ArrowDown");
const RIGHT_KEY = keyOf("ArrowRight");

// The Space's stable error codes, in the reader's language. An error without
// one, or with a code this client does not know, keeps the Space's message.
function errorText(message: string, code?: string): string {
  switch (code) {
    case "invalid_input":
      return t("screen.error.invalidInput");
    case "input_rejected":
      return t("screen.error.inputRejected");
    case "text_unsupported":
      return t("screen.error.textUnsupported");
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
  // What the Space and Computer can do with input. An older Space sends no
  // capabilities frame, so the panel keeps the conservative defaults.
  const [capabilities, setCapabilities] = createSignal<ScreenCapabilities>({ ...NO_CAPABILITIES });
  // A phone gets its own keyboard button and key row; a mouse uses the hidden
  // text field directly. The panel root updates this as pointers arrive.
  const [inputMode, setInputMode] = createSignal<"mouse" | "touch">(initialInputMode());
  // Whether the system keyboard is open, and the sticky modifiers the bridge
  // reports as held.
  const [keyboardOpen, setKeyboardOpen] = createSignal(false);
  const [modifiers, setModifiers] = createSignal<ModifierState[]>([]);
  // Bumped whenever the text bridge is created or destroyed so the focus and
  // enable effect runs against the bridge that exists now.
  const [bridgeEpoch, setBridgeEpoch] = createSignal(0);
  let root: HTMLElement | undefined;
  let viewport: HTMLDivElement | undefined;
  let host: HTMLDivElement | undefined;
  let backButton: HTMLButtonElement | undefined;
  let closeButton: HTMLButtonElement | undefined;
  let screen: Screen | null = null;
  let input: ReturnType<typeof attachInput> | null = null;
  let textInput: TextInput | null = null;
  let pointerMemory: (() => void) | null = null;
  let frameObserver: ResizeObserver | null = null;
  let displayObserver: ResizeObserver | null = null;
  // The last place the reader clicked or touched on the picture, in display
  // pixels. A soft keyboard that shrinks the frame brings that point back into
  // view.
  let lastFocusPoint: { x: number; y: number } | null = null;
  // The view the keyboard opened on, the frame height before it opened, and
  // whether the auto-reveal changed the view. A reader's own pan or zoom
  // cancels the restore.
  let keyboardBaseline: {
    fitMode: boolean;
    manualView: ScreenTransform | null;
    frameHeight: number;
  } | null = null;
  let frameHeightWhileClosed = 0;
  let autoRevealed = false;
  let userAdjustedView = false;
  // The last modifier press, so a touch double-tap locks the key even when the
  // browser does not fire a dblclick event.
  let lastModifierPress: { keysym: number; at: number } | null = null;
  // Input errors (a rejected key, an unsupported paste) clear on the next
  // input; claim and release errors stay until the reader retries them.
  let inputError = false;
  // The synthetic keydowns the panel hands to the bridge; the document
  // capture listener must not treat them as another stray physical key.
  const forwardedKeys = new WeakSet<Event>();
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
  // Typing, pasting, and the key row all need a live, writable screen whose
  // Space and Computer accept text.
  const controllingText = () =>
    state() === "live" && controlled() && !readOnly() && capabilities().text;
  const showKeyboardButton = () => controllingText() && inputMode() === "touch";
  const showKeys = () => showKeyboardButton() && keyboardOpen();
  // Effects react to these primitive keys, not to the props and signals that
  // produce them. A memoized key stays equal when a parent recomputes the same
  // answer, so the effect does not tear down and rebuild its work for nothing.
  const connectionKey = createMemo(
    () => `${props.bot}\u0000${attempt()}\u0000${readOnly() ? 1 : 0}`,
  );
  const claimKey = createMemo(
    () =>
      `${props.claim === true ? 1 : 0}${state() === "live" ? 1 : 0}${controlled() ? 1 : 0}${readOnly() ? 1 : 0}`,
  );
  const bridgeKey = createMemo(
    () =>
      `${controlled() && !readOnly() && state() === "live" ? 1 : 0}:${bridgeEpoch()}:${inputMode()}`,
  );
  const keyboardFrameKey = createMemo(
    () =>
      `${keyboardOpen() ? 1 : 0}:${inputMode() === "touch" ? 1 : 0}:${frame().width}x${frame().height}`,
  );
  const overlayKey = createMemo(() => (props.immersive === true ? 1 : 0) | (expanded() ? 2 : 0));
  const modifierState = (keysym: number) =>
    modifiers().find((modifier) => modifier.keysym === keysym);

  // The wait the Computer's own record names before the Space reports a phase.
  // Only a Hosted Computer is started by the Space, so only its state names
  // these stages: a Local Computer's display already runs on that machine, and
  // the watch has no Hosted wake to describe. A panel opened without the Chat's
  // Computer keeps the generic starting note rather than guessing which stage
  // it is in.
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
    input?.detach();
    input = null;
    pointerMemory?.();
    pointerMemory = null;
    destroyTextInput();
    const canvas = element.querySelector("canvas");
    if (!canvas) return;
    input = attachInput(canvas, sendEvent, {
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
      wheelX: () => capabilities().wheel_x,
      focusInput: () => textInput?.focus(),
    });
    // Remember the remote point of each press so a soft keyboard that shrinks
    // the frame can bring that spot back into view.
    const onFocusPointer = (event: Event) => rememberFocusPoint(canvas, event as PointerEvent);
    canvas.addEventListener("pointerdown", onFocusPointer);
    pointerMemory = () => canvas.removeEventListener("pointerdown", onFocusPointer);
    // The hidden text field takes the desktop's typing. It lives on the panel
    // root rather than the transformed picture so focus and the soft keyboard
    // are not scaled with the view.
    textInput = attachTextInput(root ?? element, {
      controlled: () => controlled() && !readOnly() && state() === "live",
      send: sendEvent,
      capabilities: () => capabilities(),
      ariaLabel: t("screen.keyboardInput"),
      onKeyboardChange: handleKeyboardChange,
      onModifiersChange: (next) => setModifiers(next),
      onError: (code) => {
        inputError = true;
        setError(code === "clipboard" ? t("screen.pasteError") : t("screen.textUnsupported"));
      },
      onEscapeHatch: escapeKeyboard,
    });
    // The field is the screen's typing target, not another tab stop among the
    // panel's visible controls; programmatic focus still works.
    root?.querySelector<HTMLElement>(".screen__ime-bridge")?.setAttribute("tabindex", "-1");
    setBridgeEpoch((epoch) => epoch + 1);
    // Observe the canvas from its first empty frame: the frame buffer grows
    // it when the desktop answers, and that growth is the picture's size.
    if (typeof ResizeObserver !== "undefined") {
      displayObserver?.disconnect();
      displayObserver = new ResizeObserver(() => readDisplay(element));
      displayObserver.observe(canvas);
    }
    readDisplay(element);
  }

  // Every event the desktop receives goes through this wrapper. The input
  // adapter may still hold a coalesced pointer position; flushing it first
  // keeps the pointer ahead of the text or key that follows it.
  function sendEvent(event: ControlEvent) {
    if (event.kind === "key" || event.kind === "text") clearInputError();
    input?.flush();
    screen?.send(event);
  }

  function clearInputError() {
    if (!inputError) return;
    inputError = false;
    setError(null);
  }

  function rememberFocusPoint(canvas: HTMLCanvasElement, event: PointerEvent) {
    if (canvas.width <= 0 || canvas.height <= 0) return;
    if (!Number.isFinite(event.clientX) || !Number.isFinite(event.clientY)) return;
    const rect = canvas.getBoundingClientRect();
    if (rect.width <= 0 || rect.height <= 0) return;
    const x = Math.floor(((event.clientX - rect.left) / rect.width) * canvas.width);
    const y = Math.floor(((event.clientY - rect.top) / rect.height) * canvas.height);
    lastFocusPoint = {
      x: Math.min(Math.max(x, 0), canvas.width - 1),
      y: Math.min(Math.max(y, 0), canvas.height - 1),
    };
  }

  // A soft keyboard shrinks the frame. Bring the last pressed point into the
  // upper band that stays visible above the keyboard, keeping the current
  // scale and horizontal offset.
  function revealForKeyboard() {
    const size = display();
    const room = frame();
    const point = lastFocusPoint;
    if (!size || !point || room.width <= 0 || room.height <= 0) return;
    const current = view();
    const visibleBottom = room.height * 0.65;
    const screenY = current.y + point.y * current.scale;
    if (screenY >= 0 && screenY <= visibleBottom) return;
    const next = revealPoint(current, size, room, point, { top: 0, bottom: visibleBottom });
    if (next.x === current.x && next.y === current.y && next.scale === current.scale) return;
    autoRevealed = true;
    setFitMode(false);
    setManualView(next);
  }

  // The keyboard opening remembers the view it interrupted. Closing it puts
  // that view back unless the reader moved the picture while typing.
  function handleKeyboardChange(open: boolean) {
    untrack(() => {
      if (open) {
        if (!keyboardOpen()) {
          keyboardBaseline = {
            fitMode: fitMode(),
            manualView: manualView(),
            frameHeight: frameHeightWhileClosed > 0 ? frameHeightWhileClosed : frame().height,
          };
          autoRevealed = false;
          userAdjustedView = false;
        }
        setKeyboardOpen(true);
        return;
      }
      setKeyboardOpen(false);
      const baseline = keyboardBaseline;
      const restore = autoRevealed && !userAdjustedView && baseline !== null;
      keyboardBaseline = null;
      autoRevealed = false;
      if (restore && baseline) {
        setFitMode(baseline.fitMode);
        setManualView(baseline.manualView);
      }
      userAdjustedView = false;
    });
  }

  function destroyTextInput() {
    const field = textInput;
    textInput = null;
    untrack(() => {
      if (field) {
        field.setEnabled(false);
        field.destroy();
      }
    });
    setKeyboardOpen(false);
    setModifiers([]);
    keyboardBaseline = null;
    autoRevealed = false;
    userAdjustedView = false;
    lastModifierPress = null;
    setBridgeEpoch((epoch) => epoch + 1);
  }

  // A pointer switches the panel between phone and mouse behavior. The key
  // row's own buttons keep the current mode while they are used.
  function onPointerMode(event: PointerEvent) {
    if (event.pointerType !== "touch" && event.pointerType !== "mouse") return;
    const target = event.target;
    if (target instanceof Element && target.closest(".screen__keys, .screen__ime-bridge")) return;
    setInputMode(event.pointerType === "touch" ? "touch" : "mouse");
  }

  function bridgeElement(): HTMLTextAreaElement | null {
    return root?.querySelector<HTMLTextAreaElement>(".screen__ime-bridge") ?? null;
  }

  function isEditable(target: EventTarget | null): boolean {
    if (!(target instanceof HTMLElement)) return false;
    if (target.isContentEditable) return true;
    return target.closest("input, textarea, select, [contenteditable='true']") !== null;
  }

  // On a touch-first device with an external keyboard, a takeover keeps the
  // soft keyboard closed and does not focus the bridge. The first physical key
  // is handed to the bridge rather than activating whatever panel button has
  // focus.
  function onPhysicalKeyDown(event: KeyboardEvent) {
    if (forwardedKeys.has(event) || event.defaultPrevented) return;
    if (event.isComposing || event.keyCode === 229) return;
    if (!controlled() || readOnly() || state() !== "live") return;
    if (inputMode() !== "touch" || keyboardOpen()) return;
    const field = bridgeElement();
    if (!field || !textInput || document.activeElement === field) return;
    if (isEditable(document.activeElement) || isEditable(event.target)) return;
    const modified = event.ctrlKey || event.altKey || event.shiftKey || event.metaKey;
    const plain = keysymFor(event.key, { unicode: false });
    const unicode = keysymFor(event.key);
    if (plain === null && !(unicode !== null && modified)) return;
    event.preventDefault();
    textInput.focus();
    const forwarded = new KeyboardEvent("keydown", {
      bubbles: true,
      cancelable: true,
      key: event.key,
      code: event.code,
      ctrlKey: event.ctrlKey,
      altKey: event.altKey,
      shiftKey: event.shiftKey,
      metaKey: event.metaKey,
    });
    forwardedKeys.add(forwarded);
    field.dispatchEvent(forwarded);
    event.stopPropagation();
  }

  // Panel buttons that should not steal focus from the hidden field.
  function keepKeyFocus(event: Event) {
    event.preventDefault();
  }

  // Return typing focus after a panel action, unless the reader is on a phone
  // with the keyboard closed: there a stray focus would open the soft keyboard.
  function refocusInput() {
    if (!controlled() || readOnly()) return;
    if (inputMode() === "touch" && !keyboardOpen()) return;
    textInput?.focus();
  }

  function pasteToScreen() {
    lastModifierPress = null;
    clearInputError();
    textInput?.paste();
    refocusInput();
  }

  function tapKey(keysym: number) {
    lastModifierPress = null;
    textInput?.sendKey(keysym);
    refocusInput();
  }

  function pressModifier(keysym: number, event: MouseEvent) {
    const at = Date.now();
    const double =
      event.detail >= 2 ||
      (lastModifierPress !== null &&
        lastModifierPress.keysym === keysym &&
        at - lastModifierPress.at < 350);
    lastModifierPress = double ? null : { keysym, at };
    if (double) textInput?.lockModifier(keysym);
    else textInput?.toggleModifier(keysym);
    refocusInput();
  }

  function escapeKeyboard() {
    textInput?.blur();
    (props.immersive ? backButton : closeButton)?.focus({ preventScroll: true });
  }

  function hideKeyboard() {
    lastModifierPress = null;
    textInput?.blur();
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
    if (height > 0 && !keyboardOpen()) frameHeightWhileClosed = height;
  }

  function fitPicture() {
    if (!display()) return;
    userAdjustedView = true;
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
    userAdjustedView = true;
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
    userAdjustedView = true;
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
    userAdjustedView = true;
    const next = zoomAt(view(), steppedScale(view(), size, frame(), direction), size, frame(), {
      x: frame().width / 2,
      y: frame().height / 2,
    });
    setFitMode(isFitted(next, size, frame()));
    setManualView(next);
  }

  function claim() {
    if (untrack(readOnly) || untrack(claiming) || untrack(controlled)) return;
    inputError = false;
    setError(null);
    setClaiming(true);
    screen?.claim();
  }

  function giveBack() {
    if (untrack(readOnly) || untrack(releasing)) return;
    inputError = false;
    setError(null);
    setReleasing(true);
    screen?.release();
  }

  // Leaving the panel while holding the screen gives it back at once: a
  // normal disconnect would start the Space's grace, which the panel does not
  // rely on.
  function closeScreen() {
    untrack(() => {
      input?.detach();
      input = null;
      pointerMemory?.();
      pointerMemory = null;
    });
    destroyTextInput();
    stopWatchingDisplay();
    lastFocusPoint = null;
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
  createEffect(connectionKey, () => {
    const element = host;
    if (!element) return;
    const bot = untrack(() => props.bot);
    const locked = untrack(readOnly);
    closeScreen();
    setState("starting");
    setPhase(untrack(startingPhase));
    setControlled(false);
    setClaiming(false);
    inputError = false;
    setError(null);
    setFitMode(true);
    setManualView(null);
    setCapabilities({ ...NO_CAPABILITIES });
    lastFocusPoint = null;
    setKeyboardOpen(false);
    setModifiers([]);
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
          inputError =
            code === "invalid_input" || code === "input_rejected" || code === "text_unsupported";
          setError(errorText(message, code));
          setClaiming(false);
          setReleasing(false);
          autoClaim = "done";
        },
        onPhase: (next) => setPhase(next),
        onCapabilities: (next) => setCapabilities(next),
      },
      { readOnly: locked },
    );
    attach(element);
  });

  // A takeover the User accepted claims as soon as there is a picture to type
  // on. A screenshot from another client may hold the screen for a moment, so
  // this waits for the Space's own word instead of guessing.
  createEffect(claimKey, () => {
    const asked = untrack(() => props.claim === true);
    const live = untrack(() => state() === "live");
    const held = untrack(controlled);
    const locked = untrack(readOnly);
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
  });

  // Holding a live, writable screen enables the hidden text field. A desktop
  // mouse also focuses it automatically so the User can type without clicking
  // first; a phone waits for the keyboard button so a tap does not open it.
  createEffect(bridgeKey, () => {
    const field = textInput;
    if (!field) return;
    const enabled = untrack(() => controlled() && !readOnly() && state() === "live");
    const mode = untrack(inputMode);
    // The bridge reports back synchronously while it enables or focuses;
    // those reports read the panel's signals and belong to this callback,
    // not to the effect's dependencies.
    untrack(() => {
      field.setEnabled(enabled);
      if (enabled && mode === "mouse") field.focus();
    });
  });

  // A soft keyboard shrinks the frame. Keep the point the reader last pressed
  // inside the band that stays visible; a desktop resize does not do this.
  createEffect(keyboardFrameKey, () => {
    const open = untrack(keyboardOpen);
    const touch = untrack(inputMode) === "touch";
    const room = untrack(frame);
    if (!open || !touch || !keyboardBaseline) return;
    const baseline = keyboardBaseline.frameHeight;
    if (baseline <= 0 || baseline - room.height <= 120) return;
    untrack(() => {
      if (autoRevealed || userAdjustedView) return;
      revealForKeyboard();
    });
  });

  // A room on a phone, or an expanded card, covers the client: the keyboard
  // stays on the screen's own controls until it closes.
  createEffect(overlayKey, (mode) => {
    if (mode === 0) return;
    return holdFocusIn({
      panel: () => root,
      fallback: () => backButton ?? closeButton,
    });
  });

  // Escape closes the surface that covers the Chat: the phone's room, or an
  // expanded card. An ordinary inline card leaves the client's shortcuts
  // alone, so Search and New Bot still answer while it is open.
  createEffect(overlayKey, (mode) => {
    if (mode === 0) return;
    return openShortcutLayer({
      id: "screen",
      close: () => {
        if (expanded()) setExpanded(false);
        else dismiss();
      },
    });
  });

  // The room is the only surface in view: a wheel over its head or foot must
  // not scroll the Chat underneath it.
  createEffect(overlayKey, (mode) => {
    const element = root;
    if (!element || mode === 0) return;
    const hold = (event: WheelEvent) => {
      if (event.cancelable) event.preventDefault();
    };
    element.addEventListener("wheel", hold, { passive: false });
    return () => element.removeEventListener("wheel", hold);
  });

  onSettled(() => {
    const previousFocus =
      document.activeElement instanceof HTMLElement ? document.activeElement : null;
    const pointerRoot = root;
    pointerRoot?.addEventListener("pointerdown", onPointerMode);
    pointerRoot?.addEventListener("pointermove", onPointerMode);
    // Window capture sees the first key before any panel control or shortcut
    // layer can act on it.
    window.addEventListener("keydown", onPhysicalKeyDown, true);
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
      pointerRoot?.removeEventListener("pointerdown", onPointerMode);
      pointerRoot?.removeEventListener("pointermove", onPointerMode);
      window.removeEventListener("keydown", onPhysicalKeyDown, true);
      if (previousFocus?.isConnected) previousFocus.focus({ preventScroll: true });
    };
  });

  const note = () => {
    if (error()) return error();
    if (state() === "starting") {
      // A read-only Local watch never starts a Computer of the viewer's, so it
      // keeps its own note instead of the Hosted wakes.
      if (readOnly()) return t("screen.note.startingReadOnly");
      if (phase() === "waking") return t("screen.note.waking");
      if (phase() === "starting_desktop") return t("screen.note.startingDesktop");
      if (phase() === "pulling_image") return t("screen.note.pullingImage");
    }
    return t(`screen.note.${state()}`);
  };

  function modifierKey(keysym: number, label: () => string) {
    return (
      <button
        class={
          modifierState(keysym)?.locked === true
            ? "screen__key screen__key--on screen__key--locked"
            : modifierState(keysym) !== undefined
              ? "screen__key screen__key--on"
              : "screen__key"
        }
        type="button"
        aria-label={label()}
        aria-pressed={modifierState(keysym) !== undefined ? "true" : "false"}
        title={t("screen.key.lockHint")}
        onPointerDown={keepKeyFocus}
        onMouseDown={keepKeyFocus}
        onClick={(event) => pressModifier(keysym, event)}
        onDblClick={() => {
          lastModifierPress = null;
          textInput?.lockModifier(keysym);
          refocusInput();
        }}
      >
        {label()}
      </button>
    );
  }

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
        <Show
          when={showKeys()}
          fallback={
            <footer class="screen__foot">
              <p class="screen__hint">{hint()}</p>
              <div class="screen__tools" role="toolbar" aria-label={t("screen.tools")}>
                <button
                  class="screen__tool"
                  type="button"
                  onClick={() => {
                    stepZoom(-1);
                    refocusInput();
                  }}
                  disabled={atFit()}
                  aria-label={t("screen.zoomOut")}
                  title={t("screen.zoomOut")}
                  onPointerDown={keepKeyFocus}
                  onMouseDown={keepKeyFocus}
                >
                  <Icon name="minus" size="sm" />
                </button>
                <button
                  class={atFit() ? "screen__fit screen__fit--on" : "screen__fit"}
                  type="button"
                  onClick={() => {
                    fitPicture();
                    refocusInput();
                  }}
                  aria-label={
                    atFit()
                      ? t("screen.fitAria")
                      : t("screen.zoomAria", { percent: zoomPercent(view().scale) })
                  }
                  aria-pressed={atFit() ? "true" : "false"}
                  title={t("screen.fitAria")}
                  onPointerDown={keepKeyFocus}
                  onMouseDown={keepKeyFocus}
                >
                  {atFit() ? t("screen.fit") : `${zoomPercent(view().scale)}%`}
                </button>
                <button
                  class="screen__tool"
                  type="button"
                  onClick={() => {
                    stepZoom(1);
                    refocusInput();
                  }}
                  disabled={atCeiling()}
                  aria-label={t("screen.zoomIn")}
                  title={t("screen.zoomIn")}
                  onPointerDown={keepKeyFocus}
                  onMouseDown={keepKeyFocus}
                >
                  <Icon name="plus" size="sm" />
                </button>
                <Show when={controllingText()}>
                  <button
                    class="screen__tool screen__paste"
                    type="button"
                    onClick={pasteToScreen}
                    aria-label={t("screen.paste")}
                    title={t("screen.paste")}
                    onPointerDown={keepKeyFocus}
                    onMouseDown={keepKeyFocus}
                  >
                    <Icon name="copy" size="sm" />
                  </button>
                </Show>
                <Show when={showKeyboardButton()}>
                  <button
                    class="screen__tool screen__keyboard"
                    type="button"
                    onClick={() => textInput?.focus()}
                    aria-label={t("screen.keyboard")}
                    title={t("screen.keyboard")}
                    onPointerDown={keepKeyFocus}
                    onMouseDown={keepKeyFocus}
                  >
                    <Icon name="keyboard" size="sm" />
                  </button>
                </Show>
                <span class="screen__spacer" />
                <Show when={!props.immersive}>
                  <button
                    class="screen__tool"
                    type="button"
                    onClick={() => {
                      setExpanded(!expanded());
                      refocusInput();
                    }}
                    aria-label={expanded() ? t("screen.collapse") : t("screen.expand")}
                    title={expanded() ? t("screen.collapse") : t("screen.expand")}
                    onPointerDown={keepKeyFocus}
                    onMouseDown={keepKeyFocus}
                  >
                    <Icon name={expanded() ? "collapse" : "expand"} size="sm" />
                  </button>
                </Show>
              </div>
            </footer>
          }
        >
          <div class="screen__keys" role="toolbar" aria-label={t("screen.keys")}>
            <button
              class="screen__key"
              type="button"
              aria-label={t("screen.key.escape")}
              title={t("screen.key.escape")}
              onPointerDown={keepKeyFocus}
              onMouseDown={keepKeyFocus}
              onClick={() => tapKey(ESCAPE_KEY)}
            >
              {t("screen.key.escape")}
            </button>
            <button
              class="screen__key"
              type="button"
              aria-label={t("screen.key.tab")}
              title={t("screen.key.tab")}
              onPointerDown={keepKeyFocus}
              onMouseDown={keepKeyFocus}
              onClick={() => tapKey(TAB_KEY)}
            >
              {t("screen.key.tab")}
            </button>
            {modifierKey(CTRL_KEY, () => t("screen.key.ctrl"))}
            {modifierKey(ALT_KEY, () => t("screen.key.alt"))}
            <Show when={capabilities().os === "macos"}>
              {modifierKey(CMD_KEY, () => t("screen.key.cmd"))}
            </Show>
            <button
              class="screen__key"
              type="button"
              aria-label={t("screen.key.left")}
              title={t("screen.key.left")}
              onPointerDown={keepKeyFocus}
              onMouseDown={keepKeyFocus}
              onClick={() => tapKey(LEFT_KEY)}
            >
              ←
            </button>
            <button
              class="screen__key"
              type="button"
              aria-label={t("screen.key.up")}
              title={t("screen.key.up")}
              onPointerDown={keepKeyFocus}
              onMouseDown={keepKeyFocus}
              onClick={() => tapKey(UP_KEY)}
            >
              ↑
            </button>
            <button
              class="screen__key"
              type="button"
              aria-label={t("screen.key.down")}
              title={t("screen.key.down")}
              onPointerDown={keepKeyFocus}
              onMouseDown={keepKeyFocus}
              onClick={() => tapKey(DOWN_KEY)}
            >
              ↓
            </button>
            <button
              class="screen__key"
              type="button"
              aria-label={t("screen.key.right")}
              title={t("screen.key.right")}
              onPointerDown={keepKeyFocus}
              onMouseDown={keepKeyFocus}
              onClick={() => tapKey(RIGHT_KEY)}
            >
              →
            </button>
            <button
              class="screen__key screen__key--paste"
              type="button"
              aria-label={t("screen.paste")}
              title={t("screen.paste")}
              onClick={pasteToScreen}
              onPointerDown={keepKeyFocus}
              onMouseDown={keepKeyFocus}
            >
              {t("screen.paste")}
            </button>
            <button
              class="screen__key screen__key--hide"
              type="button"
              aria-label={t("screen.hideKeyboard")}
              title={t("screen.hideKeyboard")}
              onClick={hideKeyboard}
              onPointerDown={keepKeyFocus}
              onMouseDown={keepKeyFocus}
            >
              {t("screen.hideKeyboard")}
            </button>
          </div>
        </Show>
      </Show>
    </section>
  );
}
