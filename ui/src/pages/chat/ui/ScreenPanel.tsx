import type { JSX } from "@solidjs/web";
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
import {
  type ChatStatus,
  type Commands,
  type Computer,
  type ComputerCapability,
  computerOffersScreen,
  type FileSummary,
  type RunActivity,
  type VaultEntry,
} from "@/shared/api";
import { locale, t } from "@/shared/i18n";
import {
  computerDisplayName,
  runningProcesses as runningBackgroundProcesses,
  sessionsOf,
} from "@/shared/lib/computers";
import { holdFocusIn, openShortcutLayer } from "@/shared/lib/interaction";
import Button from "@/shared/ui/Button";
import Icon from "@/shared/ui/Icon";
import { canStopHostedComputer } from "../model/computer";
import { attachInput, type ControlEvent, keysymFor } from "../model/input";
import {
  openScreen,
  type Screen,
  type ScreenCapabilities,
  type ScreenPhase,
  type ScreenState,
} from "../model/screen";
import { revealPoint, type ScreenTransform, zoomPercent } from "../model/screenViewport";
import { attachTextInput, type ModifierState, type TextInput } from "../model/textInputBridge";
import ScreenDock from "./ScreenDock";
import ScreenHeader from "./ScreenHeader";
import ScreenOverlays from "./ScreenOverlays";
import ScreenWorkbench, { ScreenProcessList } from "./ScreenWorkbench";
import { createScreenLayout } from "./screenLayout";
import {
  classifyScreenFailure,
  errorText,
  initialInputMode,
  isConnectionScreenErrorCode,
  NO_CAPABILITIES,
  type ScreenFailure,
} from "./screenSupport";
import { createScreenTouch } from "./screenTouch";
import { createScreenVault } from "./screenVault";
import { createScreenViewport } from "./screenViewport";
import { createScreenWorkbench } from "./screenWorkbenchController";
import "./ScreenPanel.css";

// A dismissed popover's completion click can arrive after pointerup, later
// than a 0ms task on touch screens. The swallow waits this bounded fallback
// without ever swallowing a later genuine press.
const CLICK_SWALLOW_TIMEOUT_MS = 1000;

// Keys a focused panel control uses itself. While the reader is on one of the
// panel's buttons or links, the touch first-key handoff leaves these alone so
// Tab, Enter, Space, and Escape keep operating the panel.
const PANEL_CONTROL_KEYS = new Set(["Tab", "Enter", " ", "Spacebar", "Escape"]);
const PANEL_CONTROL_SELECTOR = [
  "button",
  "a[href]",
  "input",
  "select",
  "textarea",
  "summary",
  "[contenteditable='true']",
  "[role='button']",
  "[role='link']",
  "[role='menuitem']",
  "[role='tab']",
].join(", ");

function isPanelControl(target: EventTarget | null): boolean {
  return target instanceof Element && target.closest(PANEL_CONTROL_SELECTOR) !== null;
}

function currentViewportHeight(): number {
  return window.visualViewport?.height ?? window.innerHeight;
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
  // The reader's saved Vault entries, so a controlled screen can offer the
  // obfuscated fill of a login field. Only entry names and field titles reach
  // this panel; a saved value never leaves the Space.
  vaultEntries?: VaultEntry[];
  // The command transport used to read the user's Vault logins when the Chat
  // page has not loaded them yet. Only entry labels and field titles are read.
  commands?: Commands;
  // The signed-in Account, the Chat's status, and the Hosted Compute
  // capability, so a repeated failure can offer the Hosted restart escape.
  accountId?: string;
  status?: ChatStatus;
  computerCapability?: ComputerCapability | null;
  // The panel reports its phase so the Chat's Computer panel can state the
  // real screen fact; it never drives the connection back.
  onStateChange?: (state: ScreenState) => void;
  // The Chat's Files, so a live watched screen can switch to the workbench's
  // file list without leaving the Screen.
  files?: Record<string, FileSummary>;
  // The followed Run's activity and every Run the Chat shows, so a watching
  // panel can name the Bot's current screen action and mark its point.
  activity?: RunActivity | null;
  activities?: RunActivity[];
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
// two fingers move a controlled one without touching the desktop. On a phone a
// controlled screen can be driven either by direct touch or through a virtual
// trackpad cursor, and login fields can be filled from the Vault without a
// saved value ever reaching this client.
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
  // Consecutive retryable connection failures on this panel. A clean picture,
  // a different Bot, a fresh panel, or a successful restart clears it; local
  // errors on a live screen never touch it.
  const [consecutiveFailures, setConsecutiveFailures] = createSignal(0);
  const [failure, setFailure] = createSignal<ScreenFailure | null>(null);
  // The restart escape stays in the viewport: checking the process list,
  // waiting on the confirmation card, or stopping the Computer to reopen it.
  const [restartPhase, setRestartPhase] = createSignal<
    "idle" | "checking" | "confirm" | "restarting"
  >("idle");
  const [confirmCount, setConfirmCount] = createSignal<number | null>(null);
  const [restartError, setRestartError] = createSignal<string | null>(null);
  const confirmTitleId = createUniqueId();
  const confirmHintId = createUniqueId();
  const [expanded, setExpanded] = createSignal(false);
  // What the Space and Computer can do with input. An older Space sends no
  // capabilities frame, so the panel keeps the conservative defaults.
  const [capabilities, setCapabilities] = createSignal<ScreenCapabilities>({ ...NO_CAPABILITIES });
  // A phone gets its own keyboard button and key row; a mouse uses the hidden
  // text field directly. The panel root updates this as pointers arrive.
  const [inputMode, setInputMode] = createSignal<"mouse" | "touch">(initialInputMode());
  const touch = createScreenTouch({
    state,
    readOnly,
    controlled,
    inputMode,
    view: () => screenViewport.view(),
    display: () => screenViewport.display(),
    frame: () => screenViewport.frame(),
    canPan: () => screenViewport.canPan(),
    viewport: () => screenViewport.viewport(),
    panPicture: (dx, dy, animate) => panPicture(dx, dy, animate),
    sendEvent: (event) => sendEvent(event),
    flushInput: () => input?.flush(),
  });
  const {
    touchMode,
    scrollMode,
    cursor,
    ripple,
    longPress,
    intentRing,
    stageAnimate,
    setCursor,
    setLongPress,
    setScrollMode,
    showRipple,
    clearRipple,
    clearIntentRing,
    clearTouchOverlays,
    setStageAnimation,
    stopInertia,
    beginInertia,
    stopEdgePan,
    edgePanAllowed,
    updateEdgePan,
    setCursorActive,
    resetIntentHistory,
    cursorStartPoint,
    selectTouchMode,
    toggleScrollMode,
    edgeScrollDown,
    edgeScrollMove,
    edgeScrollEnd,
    edgeScrollKeyDown,
    showIntentFor,
  } = touch;

  // Touch gestures, rings, and the picture's edge strip live in the touch
  // runtime below; it reads the live view and sends remote input through this
  // panel's callbacks without owning the connection or keyboard.
  // Whether the system keyboard is open, and the sticky modifiers the bridge
  // reports as held.
  const [keyboardOpen, setKeyboardOpen] = createSignal(false);
  const [modifiers, setModifiers] = createSignal<ModifierState[]>([]);
  // Bumped whenever the text bridge is created or destroyed so the focus and
  // enable effect runs against the bridge that exists now.
  const [bridgeEpoch, setBridgeEpoch] = createSignal(0);
  // The Vault picker and the desktop Keys popover, each a lightweight overlay
  // above the footer; at most one is open.
  const [keysOpen, setKeysOpen] = createSignal(false);

  const vault = createScreenVault({
    props,
    state,
    readOnly,
    controlled,
    capabilities,
    inputMode,
    keyboardOpen,
    setKeyboardOpen,
    handleKeyboardChange: (open) => handleKeyboardChange(open),
    focusTextInput: (openKeyboard) => {
      if (openKeyboard === true) textInput?.focus({ openKeyboard: true });
      else textInput?.focus();
    },
    typingFocused: () => document.activeElement === bridgeElement(),
    inputFlush: () => input?.flush(),
    clearInputError: () => clearInputError(),
    vaultFill: (entry, field) => screen?.vaultFill(entry, field),
    armClickSwallow: () => armClickSwallow(),
    setKeysOpen: (open) => setKeysOpen(open),
    root: () => root,
    surfaceTarget: () => (props.immersive ? backButton : closeButton),
    canvas: () => host?.querySelector<HTMLCanvasElement>("canvas"),
  });
  const {
    vaultOpen,
    setVaultOpen,
    fillEntries,
    vaultAvailable,
    openVaultPicker,
    closeVaultPicker,
    pickVault,
    vaultTrigger,
  } = vault;
  const screenViewport = createScreenViewport({
    host: () => host,
    keyboardOpen,
    stageAnimation: (animate) => setStageAnimation(animate),
    stopInertia,
  });
  const {
    display,
    frame,
    manualView,
    setManualView,
    fitMode,
    setFitMode,
    view,
    atFit,
    atHundred,
    atCeiling,
    setViewport,
    viewport: viewportEl,
    readDisplay,
    stopWatchingDisplay,
    measureFrame,
    zoomPicture,
    panPicture,
    togglePicture,
    stepZoom,
    toggleFitHundred,
  } = screenViewport;
  // A short landscape phone gives the picture the viewport: the head and foot
  // float as pills and can collapse to an edge handle.
  const workbench = createScreenWorkbench({
    props,
    state,
    controlled,
    expanded,
    closeVaultPicker: () => closeVaultPicker(),
    closeDesktopKeys: () => closeDesktopKeys(),
    hideKeyboard: () => hideKeyboard(),
    blurBridge: () => bridgeElement()?.blur(),
    stopInertia,
    stopEdgePan,
    root: () => root,
    host: () => host,
    workbenchTrigger: () => workbenchTrigger,
  });
  const {
    workbenchView,
    setWorkbenchView,
    processItems,
    setProcessItems,
    workbenchId,
    workbenchAllowed,
    filesAvailable,
    processesAvailable,
    hasWorkbench,
    workbenchOpen,
    runningProcesses,
    workbenchItems,
    processFilter,
    watchingIntent,
    visibleIntent,
    registerProcessRefresh,
    refreshProcesses,
    closeWorkbench,
    restoreWorkbenchFocus,
    toggleWorkbench,
    selectWorkbenchView,
    resetProcessRefresh,
  } = workbench;

  const screenLayout = createScreenLayout({
    props,
    error,
    vaultOpen,
    keysOpen,
    workbenchOpen,
    expanded,
    closeVaultPicker: () => closeVaultPicker(),
    closeDesktopKeys: () => closeDesktopKeys(),
    root: () => root,
    backButton: () => backButton,
    closeButton: () => closeButton,
    host: () => host,
  });
  const {
    landscape,
    chromeCollapsed,
    setChromeCollapsed,
    controlNotice,
    showControlNotice,
    stopControlNotice,
    collapseChrome,
    expandChrome,
    focusSurfaceEntry,
    focusLandscapeHandle,
    resyncLandscape,
    watchLandscape,
  } = screenLayout;
  let root: HTMLElement | undefined;
  let host: HTMLDivElement | undefined;
  let backButton: HTMLButtonElement | undefined;
  let closeButton: HTMLButtonElement | undefined;
  let workbenchTrigger: HTMLButtonElement | undefined;
  let restartButton: HTMLButtonElement | undefined;
  let cancelButton: HTMLButtonElement | undefined;
  let restartToken = 0;
  let restartCheckInFlight = false;
  let restartStopInFlight = false;
  // The failure reason an error frame named in this connection round, kept so
  // the generic disconnect that follows cannot replace it.
  let pendingFailure: ScreenFailure | null = null;
  let pendingCode: string | null = null;
  let countedFailure = false;
  let failureTarget = "";
  let lastReportedState: ScreenState | null = null;
  let screen: Screen | null = null;
  let input: ReturnType<typeof attachInput> | null = null;
  let textInput: TextInput | null = null;
  let pointerMemory: (() => void) | null = null;
  let frameObserver: ResizeObserver | null = null;
  // The canvas the input adapter is attached to. A weak-network reconnect
  // replaces the frame buffer's canvas inside the same host, so the panel
  // compares this against the live canvas and reattaches the input adapter
  // (not the hidden text bridge, which keeps the reader's typing focus).
  let attachedCanvas: HTMLCanvasElement | null = null;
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
    // The visual viewport height in the same coordinate space as
    // `window.visualViewport.height`, so the keyboard's return is compared
    // with its own baseline rather than the smaller frame between the bars.
    viewportHeight: number;
  } | null = null;
  let autoRevealed = false;
  // A visual viewport that shrank while the soft keyboard was open and has now
  // grown back means the system keyboard was dismissed without a blur.
  let keyboardShrankViewport = false;
  // Ctrl+Alt+Esc handed the keyboard to the panel's own controls; the Escape
  // that leaves full screen must not be captured back into the bridge.
  let escapedToChrome = false;
  // The last modifier press, so a touch double-tap locks the key even when the
  // browser does not fire a dblclick event.
  let lastModifierPress: { keysym: number; at: number } | null = null;
  // Input errors (a rejected key, an unsupported paste, a refused Vault fill)
  // clear on the next input; claim and release errors stay until the reader
  // retries them.
  let inputError = false;
  // The synthetic keydowns the panel hands to the bridge; the document
  // capture listener must not treat them as another stray physical key.
  const forwardedKeys = new WeakSet<Event>();
  // The Space's last word on who holds the screen, kept beside the signal so
  // teardown reads no reactive value from an effect callback.
  let holdsScreen = false;
  // One automatic claim for one request from the page: a refused claim waits
  // for the reader rather than asking again in a loop.
  let autoClaim: "idle" | "waiting" | "done" = "idle";
  // The takeover notice is a first-time welcome, not a caption on every
  // takeover: one connection shows it once.
  let controlRequestAnnounced = false;
  // A click that completes the press which dismissed a popover is swallowed
  // once. The panel owns it so it survives the popover's unmount and is
  // released when the panel itself closes. A browser sends that completion
  // click after pointerup (on a touch screen often hundreds of milliseconds
  // later), so the listener stays armed until the click arrives, the next
  // pointerdown starts a fresh press, or the bounded fallback expires.
  let swallowClick: ((event: Event) => void) | null = null;
  let swallowNextPress: ((event: Event) => void) | null = null;
  let swallowKey: ((event: Event) => void) | null = null;
  let swallowTimer: ReturnType<typeof setTimeout> | null = null;

  const title = () =>
    props.botName ? t("screen.titleFor", { name: props.botName }) : t("screen.title");
  // Holding a live, writable screen gives the reader the keyboard and mouse.
  // The key row and desktop Keys popover work on every Computer, even one
  // whose Space predates typed text; only paste needs the text capability.
  const controlling = () => state() === "live" && controlled() && !readOnly();
  const controllingText = () => controlling() && capabilities().text;
  const showKeyboardButton = () => controlling() && inputMode() === "touch";
  const showKeys = () => showKeyboardButton() && keyboardOpen();
  const showDesktopKeys = () => controlling() && inputMode() === "mouse";
  const touchActive = () => inputMode() === "touch";
  // A controlled phone, as opposed to a watched or read-only one.
  const controllingTouch = () => inputMode() === "touch" && controlling();
  const showScrollToggle = () => controllingTouch() && touchMode() === "direct";
  const edgeScrollVisible = () => controllingTouch() && touchMode() === "direct";
  const overlayActive = () => inputMode() === "touch" && controlling();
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
  const stageTransform = () => {
    const current = view();
    return `translate3d(${Math.round(current.x)}px, ${Math.round(current.y)}px, 0) scale(${current.scale})`;
  };
  // The panel's state is its own; reporting a phase to the Chat's Computer
  // panel never feeds back into the connection. A disposed panel ignores a
  // late callback, and repeated identical phases are reported once.
  function reportState(next: ScreenState) {
    setState(next);
  }
  createEffect(
    () => state(),
    (next) => {
      if (lastReportedState === next) return;
      lastReportedState = next;
      untrack(() => props.onStateChange?.(next));
    },
  );
  const restarting = () => restartPhase() === "restarting";
  const canRestartHosted = () =>
    !readOnly() &&
    props.commands !== undefined &&
    canStopHostedComputer(props.computer, props.accountId, props.computerCapability, {
      status: props.status ?? "idle",
      allowWaiting: true,
    });
  // The repeated-failure long copy and the restart button appear together,
  // only on a retryable failure, after two consecutive failures, and only when
  // this reader may actually restart this Hosted Computer.
  const repeatedEligible = () =>
    state() === "failed" &&
    failure()?.restartable === true &&
    consecutiveFailures() >= 2 &&
    canRestartHosted();
  const showRestart = () => repeatedEligible() || restarting();
  const primaryAction = (): "retry" | "reopen" | null => {
    if (restarting()) return "retry";
    if (state() === "closed") return "reopen";
    if (state() === "failed" && failure()?.retryable === true) return "retry";
    return null;
  };
  const actionsVisible = () => primaryAction() !== null || showRestart();
  const confirmName = () =>
    props.computer ? computerDisplayName(props.computer, []) : t("computer.panel.title");
  const confirmQuestion = (): string => {
    const count = confirmCount();
    const name = confirmName();
    if (count === null) return t("computer.panel.stop.confirm", { name });
    return t(
      count === 1
        ? "computer.panel.stop.confirmProcesses.one"
        : "computer.panel.stop.confirmProcesses.other",
      { name, count },
    );
  };
  const confirmHint = (): string => {
    const count = confirmCount();
    if (count === null) return t("computer.panel.stop.hintUnknown");
    return t(
      count === 1
        ? "computer.panel.stop.hintProcesses.one"
        : "computer.panel.stop.hintProcesses.other",
      { count },
    );
  };
  // The Chinese copy breaks after the comma that joins the two options; the
  // break is typography, not a second translation key. English wraps by balance.
  function textWithBreak(text: string, marker: string): JSX.Element {
    if (locale() !== "zh-CN") return text;
    const at = text.indexOf(marker);
    if (at < 0) return text;
    return (
      <>
        {text.slice(0, at + 1)}
        <br />
        {text.slice(at + 1)}
      </>
    );
  }

  // An overlay anchored to a display point follows the picture's own
  // transform: view offset plus scaled display position, in frame pixels.
  const overlayPoint = (point: { x: number; y: number }) => {
    const current = view();
    return `translate3d(${current.x + point.x * current.scale}px, ${current.y + point.y * current.scale}px, 0)`;
  };

  // The inline card keeps the full card width; only the real display ratio is
  // set inline, so no max-width squeezes the picture into a narrow strip with
  // light side wings, and the dark viewport fills the card around it.
  const cardViewportStyle = () => {
    const size = display();
    if (!size || props.immersive || expanded()) return undefined;
    return {
      "aspect-ratio": `${size.width} / ${size.height}`,
    };
  };

  const viewportClass = () => {
    const classes = ["screen__viewport"];
    if (state() === "failed") classes.push("screen__viewport--failed");
    if (state() === "live") classes.push("screen__viewport--live");
    if (state() === "live" && controlled() && !readOnly()) classes.push("screen__viewport--active");
    if (!controlled() && !atFit()) classes.push("screen__viewport--grab");
    if (workbenchOpen()) classes.push("screen__viewport--workbench");
    return classes.join(" ");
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
    if (computer.queued === true) return "queued";
    return computer.asleep || computer.starting ? "waking" : "starting_desktop";
  };

  // A Hosted Computer waiting for an active slot: the record says so while
  // it queues, and the Space's phase frame may report the same wait.
  const queuedNow = (): boolean =>
    !readOnly() &&
    props.computer?.restoring !== true &&
    (props.computer?.queued === true || phase() === "queued");
  // Leaving the queue clears a sticky queued phase so the note follows the
  // record instead of keeping the queue words after the slot is free.
  createEffect(
    () => props.computer?.queued === true,
    (queued) => {
      if (!queued && untrack(() => phase()) === "queued") {
        setPhase(untrack(startingPhase));
      }
    },
  );

  // The canvas is the frame buffer's own; the panel adds the input adapter to
  // it, which is what makes a controlled screen interactive and every picture
  // zoomable. The adapter sends nothing while this viewer does not hold the
  // screen, so a watched or read-only picture still pans and zooms locally.
  //
  // A soft-network reconnect replaces the canvas inside the same host. Only the
  // canvas side is rebuilt; the hidden text bridge survives so the reader's
  // typing focus and IME state are never dropped mid-word.
  function detachCanvas() {
    input?.detach();
    input = null;
    pointerMemory?.();
    pointerMemory = null;
    screenViewport.stopObservingCanvas();
    attachedCanvas = null;
  }

  // A controlled reader keeps focus on the hidden text bridge, so the canvas
  // leaves the Tab order and never draws a focus ring; a watched canvas stays
  // reachable for arrow-key panning.
  function syncCanvasTabIndex() {
    const canvas = attachedCanvas ?? host?.querySelector("canvas");
    if (!canvas) return;
    // noVNC writes `outline: none` inline onto its canvas in the constructor,
    // which outranks the stylesheet's focus-visible ring. Clear that inline
    // style so the watched canvas's keyboard focus is actually visible; the
    // controlled canvas stays out of the Tab order and draws no ring.
    canvas.style.removeProperty("outline");
    canvas.tabIndex = controlled() && !readOnly() ? -1 : 0;
  }

  function attachCanvas(element: HTMLElement) {
    input?.detach();
    input = null;
    pointerMemory?.();
    pointerMemory = null;
    screenViewport.stopObservingCanvas();
    attachedCanvas = null;
    const canvas = element.querySelector("canvas");
    if (!canvas) return;
    attachedCanvas = canvas;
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
        zoomAt: (factor, clientX, clientY) => {
          stopInertia();
          zoomPicture(factor, clientX, clientY, false);
        },
        panBy: (dx, dy) => {
          stopInertia();
          panPicture(dx, dy, false);
        },
        toggleZoom: togglePicture,
        zoomStep: stepZoom,
        toggleFitHundred,
      },
      wheelX: () => capabilities().wheel_x,
      focusInput: () => {
        // A mouse press on the picture is an active return to typing.
        escapedToChrome = false;
        textInput?.focus();
      },
      // The model reads these closures live: switching mode mid-gesture ends
      // that gesture without detaching the adapter and losing the text bridge.
      touchMode: () => touchMode(),
      scrollMode: () => scrollMode() && touchMode() === "direct",
      onCursor: (point) => {
        setCursor(point);
        updateEdgePan(point);
      },
      onCursorMotion: (active) => {
        setCursorActive(active);
        updateEdgePan();
      },
      cursorStart: () => cursorStartPoint(),
      onLongPress: (progress) => setLongPress(progress),
      onRipple: (spot) => showRipple(spot),
      onPanEnd: (velocity) => beginInertia(velocity),
    });
    // Remember the remote point of each press so a soft keyboard that shrinks
    // the frame can bring that spot back into view.
    const onFocusPointer = (event: Event) => {
      // Any press on the picture, touch or mouse, leaves the panel chrome and
      // returns the reader to the remote screen.
      escapedToChrome = false;
      rememberFocusPoint(canvas, event as PointerEvent);
    };
    canvas.addEventListener("pointerdown", onFocusPointer);
    pointerMemory = () => canvas.removeEventListener("pointerdown", onFocusPointer);
    untrack(syncCanvasTabIndex);
    // Observe the canvas from its first empty frame: the frame buffer grows
    // it when the desktop answers, and that growth is the picture's size.
    screenViewport.observeCanvas(element, canvas);
    readDisplay(element);
    // Flush once the canvas is attached so the first frame's coordinate bounds
    // are in the model before any pointer arrives.
    input.flush();
  }

  function ensureTextInput(element: HTMLElement) {
    if (textInput) return;
    // The hidden text field takes the desktop's typing. It lives on the panel
    // root rather than the transformed picture so focus and the soft keyboard
    // are not scaled with the view.
    textInput = attachTextInput(root ?? element, {
      controlled: () => controlled() && !readOnly() && state() === "live",
      send: sendEvent,
      capabilities: () => capabilities(),
      ariaLabel: untrack(() => t("screen.keyboardInput")),
      onKeyboardChange: handleKeyboardChange,
      onModifiersChange: (next) => setModifiers(next),
      onError: (code) => {
        inputError = true;
        setError(code === "clipboard" ? t("screen.pasteError") : t("screen.error.textUnsupported"));
      },
      onEscapeHatch: escapeKeyboard,
    });
    // The field is the screen's typing target, not another tab stop among the
    // panel's visible controls; programmatic focus still works.
    root?.querySelector<HTMLElement>(".screen__ime-bridge")?.setAttribute("tabindex", "-1");
    setBridgeEpoch((epoch) => epoch + 1);
  }

  function attach(element: HTMLElement) {
    attachCanvas(element);
    ensureTextInput(element);
  }

  // The frame buffer may append a replacement canvas while the panel's state
  // stays live (a weak-network reconnect). Reattach only when the canvas is a
  // different element; an unchanged canvas is left alone.
  function reattachCanvas(element: HTMLElement) {
    const canvas = element.querySelector("canvas");
    if (!canvas) return;
    if (canvas !== attachedCanvas) attachCanvas(element);
    else readDisplay(element);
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
    // Trackpad gestures drive a virtual cursor, so the point the keyboard must
    // keep visible is that cursor, not the finger's contact point.
    if (untrack(touchMode) === "trackpad") return;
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

  // The display point a soft keyboard must keep visible: the virtual cursor in
  // trackpad mode, the last press in direct touch.
  function keyboardFocusPoint(): { x: number; y: number } | null {
    if (untrack(touchMode) === "trackpad") return untrack(cursor) ?? lastFocusPoint;
    return lastFocusPoint;
  }

  // A soft keyboard shrinks the frame. Bring the last pressed point into the
  // upper band that stays visible above the keyboard (two-fifths of the room),
  // keeping the current scale and horizontal offset. The reveal is a
  // programmatic transform, so it settles with the stage's transition, and it
  // repeats while the keyboard's opening animation keeps shrinking the frame.
  function revealForKeyboard() {
    const size = display();
    const room = frame();
    const point = keyboardFocusPoint();
    if (!size || !point || room.width <= 0 || room.height <= 0) return;
    const current = view();
    const next = revealPoint(current, size, room, point, { top: 0, bottom: room.height });
    if (next.x === current.x && next.y === current.y && next.scale === current.scale) return;
    autoRevealed = true;
    setStageAnimation(true);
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
            frameHeight:
              screenViewport.frameHeightWhileClosed() > 0
                ? screenViewport.frameHeightWhileClosed()
                : frame().height,
            viewportHeight: currentViewportHeight(),
          };
          autoRevealed = false;
          screenViewport.clearUserAdjusted();
          keyboardShrankViewport = false;
          if (touchMode() === "trackpad" && cursor()) lastFocusPoint = cursor();
        }
        setKeyboardOpen(true);
        return;
      }
      // Moving focus into the Vault picker blurs the hidden field without the
      // soft keyboard actually closing. While the picker is open, keep the
      // keyboard state and the locked view; closing the picker re-syncs both.
      if (vaultOpen()) return;
      setKeyboardOpen(false);
      keyboardShrankViewport = false;
      const baseline = keyboardBaseline;
      const restore = autoRevealed && !screenViewport.userAdjusted() && baseline !== null;
      keyboardBaseline = null;
      autoRevealed = false;
      if (restore && baseline) {
        setStageAnimation(true);
        setFitMode(baseline.fitMode);
        setManualView(baseline.manualView);
      }
      screenViewport.clearUserAdjusted();
    });
  }

  // Android's back gesture can dismiss the system keyboard without ever
  // blurring the hidden field. The visual viewport first shrinks with the
  // keyboard and then grows back to its baseline height: that return is the
  // signal to blur the bridge, close the extended key row, and put the view
  // back where the keyboard interrupted it.
  function handleVisualViewportResize() {
    untrack(() => {
      if (!keyboardOpen()) {
        keyboardShrankViewport = false;
        return;
      }
      const baseline = keyboardBaseline?.viewportHeight ?? 0;
      if (baseline <= 0) return;
      const viewportHeight = currentViewportHeight();
      if (viewportHeight < baseline - 120) {
        keyboardShrankViewport = true;
        return;
      }
      if (keyboardShrankViewport && viewportHeight >= baseline - 80) {
        keyboardShrankViewport = false;
        textInput?.blur();
      }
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
    screenViewport.clearUserAdjusted();
    keyboardShrankViewport = false;
    lastModifierPress = null;
    setBridgeEpoch((epoch) => epoch + 1);
  }

  // A pointer switches the panel between phone and mouse behavior. The key
  // row's own buttons, the text bridge, and any overlay keep the current mode
  // while they are used.
  function onPointerMode(event: PointerEvent) {
    // A new finger or mouse press cancels any glide still moving the picture.
    if (event.type === "pointerdown") stopInertia();
    if (event.pointerType !== "touch" && event.pointerType !== "mouse") return;
    const target = event.target;
    if (
      target instanceof Element &&
      target.closest(".screen__keys, .screen__ime-bridge, .screen__pop, .screen__handle")
    ) {
      return;
    }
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
  // focus. An open overlay owns its own keys. After Ctrl+Alt+Esc the reader
  // has the panel's own controls: the escape holds until the reader returns to
  // the picture (a canvas press, the keyboard button, or taking control), and
  // a focused control's Tab, Enter, Space, and Escape are never intercepted.
  function onPhysicalKeyDown(event: KeyboardEvent) {
    if (forwardedKeys.has(event) || event.defaultPrevented) return;
    if (event.isComposing || event.keyCode === 229) return;
    if (vaultOpen() || keysOpen()) return;
    // A focused control with its own arrow-key meaning keeps it (the edge
    // scroll strip).
    if (event.target instanceof Element && event.target.closest(".screen__edge-scroll")) return;
    if (!controlled() || readOnly() || state() !== "live") return;
    if (inputMode() !== "touch" || keyboardOpen()) return;
    const field = bridgeElement();
    if (!field || !textInput || document.activeElement === field) return;
    // The escape hatch handed focus to the panel; keep it there until the
    // reader actively returns to the remote screen.
    if (escapedToChrome) return;
    // Ctrl+Alt+Esc is the local way out even while a panel control holds
    // focus, where the panel-key guard below would otherwise swallow it.
    if (event.ctrlKey && event.altKey && event.key === "Escape") {
      event.preventDefault();
      escapeKeyboard();
      return;
    }
    if (isEditable(document.activeElement) || isEditable(event.target)) return;
    // A focused button or link owns its activation and navigation keys; never
    // pull focus back to the hidden field for them. A modified key is a chord
    // or the escape hotkey, not panel navigation.
    if (
      (isPanelControl(document.activeElement) || isPanelControl(event.target)) &&
      !event.ctrlKey &&
      !event.altKey &&
      !event.metaKey &&
      PANEL_CONTROL_KEYS.has(event.key)
    ) {
      return;
    }
    const modified = event.ctrlKey || event.altKey || event.metaKey || modifiers().length > 0;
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

  // Return typing focus after a panel action, unless the reader is on a phone
  // with the keyboard closed: there a stray focus would open the soft keyboard.
  function refocusInput() {
    if (!controlled() || readOnly()) return;
    if (inputMode() === "touch" && !keyboardOpen()) return;
    escapedToChrome = false;
    textInput?.focus({ openKeyboard: inputMode() === "touch" });
  }

  function pasteToScreen(refocus = true) {
    lastModifierPress = null;
    clearInputError();
    textInput?.paste();
    if (refocus) refocusInput();
  }

  function tapKey(keysym: number, refocus = true) {
    lastModifierPress = null;
    textInput?.sendKey(keysym);
    if (refocus) refocusInput();
  }

  function pressModifier(keysym: number, event: MouseEvent, refocus = true) {
    const at = Date.now();
    const double =
      event.detail >= 2 ||
      (lastModifierPress !== null &&
        lastModifierPress.keysym === keysym &&
        at - lastModifierPress.at < 350);
    lastModifierPress = double ? null : { keysym, at };
    if (double) textInput?.lockModifier(keysym);
    else textInput?.toggleModifier(keysym);
    if (refocus) refocusInput();
  }

  function escapeKeyboard() {
    textInput?.blur();
    escapedToChrome = true;
    const target =
      landscape() && chromeCollapsed()
        ? root?.querySelector<HTMLElement>(".screen__handle")
        : props.immersive
          ? backButton
          : closeButton;
    target?.focus({ preventScroll: true });
  }

  function hideKeyboard() {
    lastModifierPress = null;
    textInput?.blur();
  }

  function showKeyboard() {
    // The keyboard button is an active return to the remote screen.
    escapedToChrome = false;
    textInput?.focus({ openKeyboard: true });
  }

  function openDesktopKeys() {
    if (!untrack(showDesktopKeys)) return;
    setVaultOpen(false);
    setKeysOpen(true);
  }

  function closeDesktopKeys(via: "pointer" | "key" | "panel" = "panel") {
    if (via === "pointer") armClickSwallow();
    if (!untrack(keysOpen)) return;
    setKeysOpen(false);
    untrack(() => {
      if (inputMode() === "mouse" && controlled() && !readOnly() && state() === "live") {
        textInput?.focus();
        return;
      }
      const trigger = root?.querySelector<HTMLElement>("[data-keys-trigger]");
      if (trigger?.isConnected) trigger.focus({ preventScroll: true });
    });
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

  // A fresh attempt keeps the takeover request alive: a reader who came from
  // the waiting card still claims the screen once the retried picture is live.
  function retryScreen() {
    if (props.claim === true && !untrack(readOnly)) autoClaim = "idle";
    setAttempt(attempt() + 1);
  }

  async function countRunningProcesses(computerId: string): Promise<number | null> {
    const commands = props.commands;
    if (!commands) return null;
    try {
      const answer = await commands.command("background_process_list", {
        computer: computerId,
      });
      return runningBackgroundProcesses(sessionsOf(answer)).length;
    } catch {
      return null;
    }
  }

  async function runRestart(computer: Computer, token: number) {
    const commands = props.commands;
    if (!commands || restarting() || restartStopInFlight) return;
    restartStopInFlight = true;
    setRestartError(null);
    setRestartPhase("restarting");
    try {
      await commands.command("computer_stop", { computer: computer.id });
    } catch {
      if (token !== restartToken) return;
      restartStopInFlight = false;
      if (props.computer?.id !== computer.id) return;
      setRestartPhase("idle");
      setConfirmCount(null);
      setRestartError(t("computer.panel.stopFailed"));
      return;
    }
    if (token !== restartToken) return;
    restartStopInFlight = false;
    if (props.computer?.id !== computer.id) return;
    setConsecutiveFailures(0);
    setFailure(null);
    pendingFailure = null;
    pendingCode = null;
    countedFailure = false;
    setRestartError(null);
    setRestartPhase("idle");
    setConfirmCount(null);
    if (props.claim === true && !readOnly()) autoClaim = "idle";
    setAttempt(attempt() + 1);
  }

  async function beginRestart() {
    const computer = props.computer;
    if (
      !computer ||
      restartPhase() !== "idle" ||
      restartCheckInFlight ||
      restartStopInFlight ||
      !canRestartHosted()
    ) {
      return;
    }
    const token = ++restartToken;
    restartCheckInFlight = true;
    setRestartError(null);
    setRestartPhase("checking");
    let count: number | null;
    try {
      count = await countRunningProcesses(computer.id);
    } finally {
      if (token === restartToken) restartCheckInFlight = false;
    }
    if (token !== restartToken || state() !== "failed" || props.computer?.id !== computer.id) {
      return;
    }
    if (count === 0) {
      await runRestart(computer, token);
      return;
    }
    setConfirmCount(count);
    setRestartPhase("confirm");
  }

  async function confirmRestart() {
    const computer = props.computer;
    if (!computer || restartPhase() !== "confirm" || props.computer?.id !== computer.id) return;
    await runRestart(computer, restartToken);
  }

  function cancelRestartConfirm() {
    if (restartPhase() !== "confirm") return;
    restartToken += 1;
    setConfirmCount(null);
    setRestartPhase("idle");
  }

  // Leaving the panel while holding the screen gives it back at once: a
  // normal disconnect would start the Space's grace, which the panel does not
  // rely on.
  function closeScreen() {
    restartToken += 1;
    restartCheckInFlight = false;
    restartStopInFlight = false;
    setRestartPhase("idle");
    setConfirmCount(null);
    setRestartError(null);
    untrack(() => {
      detachCanvas();
    });
    destroyTextInput();
    stopWatchingDisplay();
    stopInertia();
    stopEdgePan();
    clearTouchOverlays();
    clearIntentRing();
    resetIntentHistory();
    stopControlNotice();
    setVaultOpen(false);
    setKeysOpen(false);
    setWorkbenchView("screen");
    resetProcessRefresh();
    setStageAnimation(false);
    escapedToChrome = false;
    keyboardShrankViewport = false;
    stopClickSwallow();
    lastFocusPoint = null;
    if (holdsScreen) screen?.release();
    holdsScreen = false;
    screen?.close();
    screen = null;
  }

  // The page owns the phone's history step, so closing is one answer: the
  // page sets the screen closed and gives the Chat its step back.
  function dismiss() {
    if (restartPhase() === "confirm") {
      cancelRestartConfirm();
      return;
    }
    props.onClose();
  }

  function stopClickSwallow() {
    if (swallowClick !== null) {
      window.removeEventListener("click", swallowClick, true);
      swallowClick = null;
    }
    if (swallowNextPress !== null) {
      window.removeEventListener("pointerdown", swallowNextPress, true);
      swallowNextPress = null;
    }
    if (swallowKey !== null) {
      window.removeEventListener("keydown", swallowKey, true);
      swallowKey = null;
    }
    if (swallowTimer !== null) {
      clearTimeout(swallowTimer);
      swallowTimer = null;
    }
  }

  function armClickSwallow() {
    stopClickSwallow();
    // The listener added during this pointerdown does not receive that same
    // event; it disarms on the next genuine press so its own click is free.
    const nextPress = () => {
      stopClickSwallow();
    };
    // A keyboard press after the dismissing press starts a fresh interaction;
    // a click that follows (Enter or Space on a control) is never swallowed.
    const nextKey = () => {
      stopClickSwallow();
    };
    const swallow = (click: Event) => {
      click.preventDefault();
      click.stopPropagation();
      stopClickSwallow();
    };
    swallowNextPress = nextPress;
    swallowKey = nextKey;
    swallowClick = swallow;
    window.addEventListener("pointerdown", nextPress, true);
    window.addEventListener("keydown", nextKey, true);
    window.addEventListener("click", swallow, true);
    if (typeof setTimeout === "function") {
      swallowTimer = setTimeout(() => {
        swallowTimer = null;
        if (swallowClick === swallow) stopClickSwallow();
      }, CLICK_SWALLOW_TIMEOUT_MS);
    }
  }

  // The panel's connection ends with the panel, whatever closed it.
  onSettled(() => closeScreen);
  onCleanup(() => {
    vault.dispose();
  });
  onCleanup(() => {
    backButton = undefined;
    closeButton = undefined;
    workbenchTrigger = undefined;
    restartButton = undefined;
    cancelButton = undefined;
  });

  // The parent's loaded Vault list supersedes the panel's own on-demand read:
  // once it has entries, a deletion there must remove the login from the
  // picker instead of leaving the earlier fetch in place forever.
  createEffect(
    () => (props.vaultEntries?.length ?? 0) > 0,
    (hasParentEntries) => vault.syncParentEntries(hasParentEntries),
  );

  // The Vault button appears only once there is a login to fill. A Chat page
  // that has not read the Vault yet reports no entries, so read them when the
  // live Screen can fill, once, and never because of a secret value.
  const vaultFetchKey = createMemo(() => vault.fetchKey());
  createEffect(vaultFetchKey, (key) => {
    if (key === "") return;
    vault.loadOnce(untrack(() => props.commands));
  });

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
    controlRequestAnnounced = false;
    const target = `${bot}\u0000${untrack(() => props.computer?.id ?? "")}`;
    if (failureTarget !== target) {
      failureTarget = target;
      setConsecutiveFailures(0);
    }
    pendingFailure = null;
    pendingCode = null;
    countedFailure = false;
    setFailure(null);
    setRestartError(null);
    setRestartPhase("idle");
    setConfirmCount(null);
    reportState("starting");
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
    setScrollMode(false);
    setChromeCollapsed(false);
    // A retry or Bot change while already in landscape must keep the chrome
    // collapsed; reset the orientation sync so it re-applies the opening state.
    resyncLandscape();
    setWorkbenchView("screen");
    screen = openScreen(
      element,
      bot,
      {
        onState: (next, detail) => {
          if (next === "failed") {
            const { classified, computerId, currentAttempt } = untrack(() => {
              const computer = props.computer;
              return {
                classified: pendingFailure ?? classifyScreenFailure(null, detail, computer),
                computerId: computer?.id ?? null,
                currentAttempt: attempt(),
              };
            });
            setFailure(classified);
            setRestartError(null);
            setRestartPhase("idle");
            setConfirmCount(null);
            if (classified.retryable && !countedFailure) {
              countedFailure = true;
              setConsecutiveFailures((count) => count + 1);
            }
            console.warn("[neha:screen]", {
              state: next,
              detail,
              code: pendingCode,
              computerId,
              attempt: currentAttempt,
            });
          } else if (next === "live") {
            setConsecutiveFailures(0);
            setFailure(null);
            pendingFailure = null;
            pendingCode = null;
            countedFailure = false;
            setRestartError(null);
            setRestartPhase("idle");
            setConfirmCount(null);
          } else if (next === "closed") {
            setFailure(null);
            pendingFailure = null;
            pendingCode = null;
            countedFailure = false;
            setRestartError(null);
            setRestartPhase("idle");
            setConfirmCount(null);
          }
          reportState(next);
          // A screen that is not live carries no keyboard and mouse: the
          // Space ends the control of a session whose screen stopped.
          if (next !== "live") {
            holdsScreen = false;
            setControlled(false);
            setClaiming(false);
            setReleasing(false);
            stopControlNotice();
            closeVaultPicker();
            closeDesktopKeys();
            clearTouchOverlays();
            clearIntentRing();
            stopInertia();
            stopEdgePan();
            setWorkbenchView("screen");
            setStageAnimation(false);
            input?.flush();
          } else {
            // A weak-network reconnect can replace the frame buffer's canvas
            // while the state stays live; rebind the input adapter to it.
            reattachCanvas(element);
            untrack(syncCanvasTabIndex);
          }
          readDisplay(element);
        },
        onViewerReady: () => {
          reattachCanvas(element);
          untrack(syncCanvasTabIndex);
        },
        onControl: (next) => {
          holdsScreen = next;
          setControlled(next);
          setClaiming(false);
          setReleasing(false);
          if (next) {
            // Taking control is an active return to the remote screen.
            escapedToChrome = false;
            autoClaim = "done";
            if (!untrack(readOnly) && !controlRequestAnnounced) {
              controlRequestAnnounced = true;
              showControlNotice();
            }
            // Taking the screen returns to the picture and hides the Bot's
            // intent: the workbench and intent belong to watching.
            setWorkbenchView("screen");
            clearIntentRing();
            props.onClaimed?.();
          } else {
            stopControlNotice();
            closeVaultPicker();
            closeDesktopKeys();
            clearTouchOverlays();
            stopInertia();
            stopEdgePan();
            setStageAnimation(false);
          }
          // The adapter releases what the old control state held and ends a
          // cursor or touch gesture the new state cannot keep.
          input?.flush();
        },
        onError: (message, code) => {
          const { currentState, computerId, currentAttempt, classified } = untrack(() => {
            const computer = props.computer;
            return {
              currentState: state(),
              computerId: computer?.id ?? null,
              currentAttempt: attempt(),
              classified: classifyScreenFailure(code, null, computer),
            };
          });
          console.warn("[neha:screen]", {
            state: currentState,
            detail: message,
            code: code ?? null,
            message,
            computerId,
            attempt: currentAttempt,
          });
          inputError =
            code === "invalid_input" ||
            code === "input_rejected" ||
            code === "text_unsupported" ||
            code === "not_controlling" ||
            code === "vault_fill_failed";
          setError(errorText(message, code));
          if (currentState !== "live") {
            pendingFailure = classified;
            pendingCode = code ?? null;
            if (currentState === "failed") setFailure(classified);
          } else if (isConnectionScreenErrorCode(code)) {
            // A live watch can still end with a Space error frame before the
            // socket closes (moved, unauthorized, no_screen, desktop_failed).
            // Keep that reason for the disconnect that follows; a local
            // operation error (taken, not_controlling, …) never overwrites it.
            pendingFailure = classified;
            pendingCode = code ?? null;
          }
          if (code === "not_controlling") {
            closeVaultPicker();
            closeDesktopKeys();
          }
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
      if (enabled && mode === "mouse" && !escapedToChrome) field.focus();
    });
  });

  // The canvas leaves the Tab order while the reader holds the screen, and
  // returns to it while watching so arrow-key panning stays reachable.
  createEffect(
    () => [controlled(), readOnly()] as const,
    () => {
      untrack(syncCanvasTabIndex);
    },
  );
  createEffect(
    () => [t("screen.keyboardInput"), bridgeEpoch()] as const,
    ([label]) => {
      root?.querySelector<HTMLElement>(".screen__ime-bridge")?.setAttribute("aria-label", label);
    },
  );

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
      // The keyboard's opening animation can shrink the frame several times;
      // reveal again until the reader moves the picture themselves.
      if (screenViewport.userAdjusted()) return;
      revealForKeyboard();
    });
  });

  // A mode switch starts from a clean gesture state: the old cursor, ring,
  // ripple, glide, and edge pan belong to the language just left.
  createEffect(
    () => `${touchMode()}\u0000${inputMode()}`,
    () => {
      untrack(() => {
        clearTouchOverlays();
        stopInertia();
        stopEdgePan();
        // The adapter owns the new gesture language. Flushing after the
        // overlays clear lets a newly selected trackpad put its virtual
        // cursor back at the display centre; clearing alone would wipe the
        // cursor the mode switch had just asked the adapter to show.
        input?.flush();
      });
    },
  );

  // A click ring or a long-press ring is placed in the viewport's coordinates;
  // a zoom or pan makes its old spot stale, so the transient rings clear while
  // the virtual cursor follows the new transform through its own point.
  createEffect(
    () => view(),
    () => {
      untrack(() => {
        clearRipple();
        clearIntentRing();
        setLongPress(null);
        updateEdgePan();
      });
    },
  );

  // The workbench belongs to a watched, live picture. Taking control, losing
  // the picture, or losing the selected tab's content returns to the picture;
  // a fresh panel starts on the picture too.
  createEffect(
    () =>
      [
        workbenchView(),
        workbenchAllowed(),
        workbenchView() === "processes" ? processesAvailable() : false,
        workbenchView() === "files" ? filesAvailable() : false,
      ] as const,
    ([view, allowed, processes, files]) => {
      if (!allowed) {
        if (view !== "screen") {
          setWorkbenchView("screen");
          untrack(restoreWorkbenchFocus);
        }
        return;
      }
      if (view === "processes" && !processes) {
        setWorkbenchView("screen");
        untrack(restoreWorkbenchFocus);
      } else if (view === "files" && !files) {
        setWorkbenchView("screen");
        untrack(restoreWorkbenchFocus);
      }
    },
  );

  // The Bot's ring belongs to the picture, not to the workbench or a chrome
  // overlay: opening a tab clears it so a stale point never waits underneath.
  createEffect(
    () => workbenchView(),
    (view) => {
      if (view !== "screen") untrack(clearIntentRing);
    },
  );

  // A finished, failed, stopped, or no-longer-watched action has no gesture:
  // its caption and its ring both leave at once instead of letting the ring
  // outlive the action for the rest of its 600 ms.
  createEffect(
    () => watchingIntent(),
    (intent) => {
      if (!intent) untrack(clearIntentRing);
    },
  );

  // A new screen action that names a point leaves one soft ring where the Bot
  // points. Its own timer clears it, and an action that leaves watching clears
  // both signs at once. A display that arrives after the action started still
  // rings it once.
  createEffect(
    () => ({ intent: watchingIntent(), size: display() }),
    (current) => {
      untrack(() => {
        showIntentFor(current.intent, current.size, workbenchView() === "screen");
      });
    },
  );

  // The edge auto-pan runs only while a controlled trackpad cursor can pan a
  // zoomed picture and a finger is pushing it; leaving that state stops it.
  createEffect(
    () => edgePanAllowed(),
    (active) => {
      if (!active) {
        stopEdgePan();
        return;
      }
      updateEdgePan();
    },
  );

  // A picker whose button can no longer show (control ended, the capability
  // was withdrawn, or the entries changed) closes instead of floating over a
  // screen it cannot fill.
  createEffect(
    () => vaultAvailable(),
    (available) => {
      if (!available) untrack(() => closeVaultPicker("panel"));
    },
  );

  createEffect(
    () => showDesktopKeys(),
    (show) => {
      if (!show) untrack(closeDesktopKeys);
    },
  );

  // A soft keyboard in landscape reopens the chrome so the key row is usable.
  createEffect(
    () => keyboardOpen() && landscape(),
    (reopen) => {
      if (reopen) setChromeCollapsed(false);
    },
  );

  // Entering landscape gives the picture almost the whole viewport; a visible
  // error or an open popover is the only reason to keep the chrome expanded.
  createEffect(
    () => ({
      landscape: landscape(),
      error: error(),
      vault: vaultOpen(),
      keys: keysOpen(),
      workbench: workbenchOpen(),
    }),
    (state) => {
      if (
        state.landscape &&
        (state.error !== null || state.vault || state.keys || state.workbench)
      ) {
        setChromeCollapsed(false);
      }
    },
  );

  // A room is never also an expanded card: the two surface modifiers carry
  // different layouts and must not stack on one element.
  createEffect(
    () => props.immersive === true,
    (immersive) => {
      if (immersive && untrack(expanded)) setExpanded(false);
    },
  );

  // Expanding the card moves the keyboard inside the full-screen surface: the
  // close control while watching, the hidden typing field while holding the
  // screen, so a keystroke never stays behind in the Chat's composer.
  createEffect(
    () => expanded(),
    (open) => {
      if (!open) return;
      untrack(() => {
        if (
          state() === "live" &&
          controlled() &&
          !readOnly() &&
          (inputMode() === "mouse" || keyboardOpen()) &&
          !escapedToChrome
        ) {
          textInput?.focus();
          return;
        }
        focusSurfaceEntry();
      });
    },
  );

  // A room on a phone, or an expanded card, covers the client: the keyboard
  // stays on the screen's own controls until it closes.
  createEffect(overlayKey, (mode) => {
    if (mode === 0) return;
    return holdFocusIn({
      panel: () => root,
      fallback: () => {
        if (landscape() && chromeCollapsed()) {
          const handle = root?.querySelector<HTMLElement>(".screen__handle");
          if (handle?.isConnected) return handle;
        }
        const target = props.immersive ? backButton : closeButton;
        return target?.isConnected ? target : undefined;
      },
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

  // Escape leaves Processes or Files for the picture first; the screen's own
  // layer stays beneath it, so the next Escape closes the room or card as it
  // always did. The key includes the overlay mode so a mode change re-registers
  // this layer on top of the screen's refreshed layer.
  createEffect(
    () => `${workbenchOpen() ? 1 : 0}:${overlayKey()}`,
    (key) => {
      if (!key.startsWith("1")) return;
      return openShortcutLayer({
        id: "screen-workbench",
        close: () => closeWorkbench(true),
      });
    },
  );

  // The restart confirmation puts focus on Cancel when it opens and hands it
  // back to Restart computer when cancelled. Escape closes this card first and
  // never reaches the room or card layer underneath.
  createEffect(
    () => restartPhase(),
    (phase, previous) => {
      if (phase === "confirm") {
        cancelButton?.focus({ preventScroll: true });
      } else if (previous === "confirm" && phase === "idle") {
        if (restartButton?.isConnected) restartButton.focus({ preventScroll: true });
      }
    },
  );
  createEffect(
    () => restartPhase() === "confirm",
    (confirm) => {
      if (!confirm) return;
      return openShortcutLayer({
        id: "screen-restart-confirm",
        close: () => cancelRestartConfirm(),
      });
    },
  );

  // The room is the only surface in view: a wheel over its head or foot must
  // not scroll the Chat underneath it.
  createEffect(overlayKey, (mode) => {
    const element = root;
    if (!element || mode === 0) return;
    const hold = (event: WheelEvent) => {
      if (!event.cancelable) return;
      // The workbench scrolls its own body; its overscroll containment keeps
      // the wheel from chaining to the Chat underneath.
      if (event.target instanceof Element && event.target.closest(".screen__workbench")) return;
      event.preventDefault();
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
    // The landscape query moves the chrome between bars and floating pills;
    // a resize or rotation updates it without a reload.
    const stopLandscape = watchLandscape();
    measureFrame();
    if (props.immersive || expanded()) {
      if (landscape()) focusLandscapeHandle();
      else focusSurfaceEntry();
    }
    const viewport = viewportEl();
    if (typeof ResizeObserver !== "undefined" && viewport) {
      frameObserver = new ResizeObserver(() => measureFrame());
      frameObserver.observe(viewport);
    } else {
      window.addEventListener("resize", measureFrame);
    }
    const visualViewport = window.visualViewport ?? null;
    visualViewport?.addEventListener("resize", handleVisualViewportResize);

    return () => {
      frameObserver?.disconnect();
      frameObserver = null;
      window.removeEventListener("resize", measureFrame);
      visualViewport?.removeEventListener("resize", handleVisualViewportResize);
      stopLandscape();
      pointerRoot?.removeEventListener("pointerdown", onPointerMode);
      pointerRoot?.removeEventListener("pointermove", onPointerMode);
      window.removeEventListener("keydown", onPhysicalKeyDown, true);
      if (previousFocus?.isConnected) previousFocus.focus({ preventScroll: true });
    };
  });

  const noteText = (): string => {
    if (state() === "failed") {
      const stopError = restartError();
      if (stopError !== null) return stopError;
      if (restarting()) return t("screen.restartingComputer");
      if (repeatedEligible()) return t("screen.note.repeatedFailed");
      return t(failure()?.key ?? "screen.note.failed");
    }
    const liveError = error();
    if (liveError !== null) return liveError;
    if (state() === "starting") {
      // A read-only Local watch never starts a Computer of the viewer's, so it
      // keeps its own note instead of the Hosted wakes.
      if (readOnly()) return t("screen.note.startingReadOnly");
      if (props.computer?.restoring === true) return t("screen.note.restoring");
      if (queuedNow()) return t("screen.note.queued");
      if (phase() === "waking") return t("screen.note.waking");
      if (phase() === "starting_desktop") return t("screen.note.startingDesktop");
      if (phase() === "pulling_image") return t("screen.note.pullingImage");
    }
    return t(`screen.note.${state()}`);
  };
  const noteContent = (): JSX.Element => {
    if (state() === "failed" && !restartError() && !restarting() && repeatedEligible()) {
      return textWithBreak(t("screen.note.repeatedFailed"), "，或");
    }
    return noteText();
  };

  return (
    // biome-ignore lint/a11y/useAriaPropsSupportedByRole: a room and an expanded card are dialogs; the inline card is a region.
    <section
      ref={root}
      class={`screen${props.immersive ? " screen--room" : expanded() ? " screen--expanded" : ""}${landscape() && chromeCollapsed() ? " screen--chrome-collapsed" : ""}`}
      role={props.immersive || expanded() ? "dialog" : undefined}
      aria-modal={props.immersive || expanded() ? "true" : undefined}
      aria-label={t("screen.aria")}
      data-focus-owner={props.immersive || expanded() ? "screen" : undefined}
    >
      <ScreenHeader
        immersive={props.immersive === true}
        title={title()}
        state={state()}
        queued={queuedNow()}
        readOnly={readOnly()}
        controlled={controlled()}
        claiming={claiming()}
        releasing={releasing()}
        hasWorkbench={hasWorkbench()}
        workbenchOpen={workbenchOpen()}
        workbenchId={workbenchId}
        landscape={landscape()}
        runningProcesses={runningProcesses()}
        onDismiss={dismiss}
        onClaim={claim}
        onGiveBack={giveBack}
        onToggleWorkbench={toggleWorkbench}
        onCollapseChrome={collapseChrome}
        setBackButton={(element) => {
          backButton = element;
        }}
        setCloseButton={(element) => {
          closeButton = element;
        }}
        setWorkbenchTrigger={(element) => {
          workbenchTrigger = element;
        }}
      />
      <div
        class={viewportClass()}
        ref={(element) => setViewport(element)}
        style={cardViewportStyle()}
      >
        <div
          class={stageAnimate() ? "screen__stage screen__stage--animate" : "screen__stage"}
          style={{ transform: stageTransform() }}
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
        <ScreenOverlays
          overlayActive={overlayActive()}
          touchMode={touchMode()}
          cursor={cursor()}
          ripple={ripple()}
          longPress={longPress()}
          edgeScrollVisible={edgeScrollVisible()}
          intent={visibleIntent()}
          intentRing={intentRing()}
          controlNotice={controlNotice()}
          mobileTakeover={inputMode() === "touch"}
          landscapeCollapsed={landscape() && chromeCollapsed()}
          overlayPoint={overlayPoint}
          onEdgeScrollDown={edgeScrollDown}
          onEdgeScrollMove={edgeScrollMove}
          onEdgeScrollEnd={edgeScrollEnd}
          onEdgeScrollKeyDown={edgeScrollKeyDown}
          onExpandChrome={expandChrome}
        />
        <Show when={workbenchOpen()}>
          <ScreenWorkbench
            id={workbenchId}
            view={workbenchView()}
            items={workbenchItems()}
            commands={props.commands}
            computer={processFilter() ?? undefined}
            processItems={processItems()}
            files={props.files}
            processesAvailable={processesAvailable()}
            filesAvailable={filesAvailable()}
            onSelect={selectWorkbenchView}
            onRefreshProcesses={refreshProcesses}
          />
        </Show>
        <Show when={state() !== "live"}>
          <div class="screen__overlay">
            <Show
              when={restartPhase() === "confirm"}
              fallback={
                <div class="screen__note">
                  <Show when={state() === "starting"}>
                    <span class="screen__pulse" aria-hidden="true" />
                  </Show>
                  <span class="screen__message" role="status">
                    <Show when={restarting()}>
                      <span class="measure-only" aria-hidden="true">
                        {textWithBreak(t("screen.note.repeatedFailed"), "，或")}
                      </span>
                    </Show>
                    <span>{noteContent()}</span>
                  </span>
                  <Show when={actionsVisible()}>
                    <div class="screen__actions" aria-busy={restarting() ? "true" : undefined}>
                      <Show when={primaryAction() === "retry"}>
                        <Button
                          variant="quiet"
                          size="sm"
                          class="screen__retry"
                          disabled={restarting()}
                          onClick={retryScreen}
                        >
                          {t("screen.retry")}
                        </Button>
                      </Show>
                      <Show when={primaryAction() === "reopen"}>
                        <Button
                          variant="quiet"
                          size="sm"
                          class="screen__retry"
                          disabled={restarting()}
                          onClick={retryScreen}
                        >
                          {t("screen.reopen")}
                        </Button>
                      </Show>
                      <Show when={showRestart()}>
                        <Button
                          ref={(element) => {
                            restartButton = element;
                          }}
                          variant="quiet"
                          size="sm"
                          class="screen__restart"
                          disabled={restarting() || restartPhase() === "checking"}
                          onClick={() => void beginRestart()}
                        >
                          {t("screen.restartComputer")}
                        </Button>
                      </Show>
                    </div>
                  </Show>
                </div>
              }
            >
              {/* biome-ignore lint/a11y/useSemanticElements: the confirmation is a named group inside the viewport, not a form fieldset. */}
              <div
                class="screen__restart-confirm"
                role="group"
                aria-labelledby={confirmTitleId}
                aria-describedby={confirmHintId}
              >
                <h3 id={confirmTitleId}>{confirmQuestion()}</h3>
                <p id={confirmHintId}>{textWithBreak(confirmHint(), "，文件")}</p>
                <div class="screen__actions">
                  <Button
                    ref={(element) => {
                      cancelButton = element;
                    }}
                    variant="quiet"
                    size="sm"
                    class="cancel"
                    onClick={cancelRestartConfirm}
                  >
                    {t("common.cancel")}
                  </Button>
                  <Button
                    variant="quiet"
                    size="sm"
                    class="confirm"
                    onClick={() => void confirmRestart()}
                  >
                    {t("screen.stopAndRestart")}
                  </Button>
                </div>
              </div>
            </Show>
          </div>
        </Show>
      </div>
      <Show when={state() === "live" && error()}>
        <p class="screen__note screen__note--error" role="alert">
          <Icon name="alert" size="sm" />
          <span>{error()}</span>
        </p>
      </Show>
      <Show when={state() === "live" && !workbenchOpen()}>
        <ScreenDock
          immersive={props.immersive === true}
          expanded={expanded()}
          touchActive={touchActive()}
          showKeys={showKeys()}
          controlling={controlling()}
          controllingText={controllingText()}
          controllingTouch={controllingTouch()}
          showKeyboardButton={showKeyboardButton()}
          vaultAvailable={vaultAvailable()}
          vaultOpen={vaultOpen()}
          vaultAnchor={vaultOpen() ? vaultTrigger() : null}
          keysOpen={keysOpen()}
          capabilities={capabilities()}
          modifiers={modifiers()}
          touchMode={touchMode()}
          scrollMode={scrollMode()}
          showScrollToggle={showScrollToggle()}
          atFit={atFit()}
          atHundred={atHundred()}
          atCeiling={atCeiling()}
          zoomPercent={zoomPercent(view().scale)}
          vaultEntries={fillEntries()}
          onZoomOut={() => {
            stepZoom(-1);
            refocusInput();
          }}
          onZoomIn={() => {
            stepZoom(1);
            refocusInput();
          }}
          onToggleFitHundred={() => {
            toggleFitHundred();
            refocusInput();
          }}
          onKeysToggle={() => {
            if (keysOpen()) closeDesktopKeys("panel");
            else openDesktopKeys();
          }}
          onKeysClose={(via) => closeDesktopKeys(via)}
          onPaste={pasteToScreen}
          onVaultButton={(trigger) => {
            if (vaultOpen()) closeVaultPicker("trigger");
            else openVaultPicker(trigger);
          }}
          onVaultPick={pickVault}
          onVaultClose={closeVaultPicker}
          onKeyboard={showKeyboard}
          onToggleScroll={toggleScrollMode}
          onSelectTouchMode={selectTouchMode}
          onExpand={() => setExpanded(!expanded())}
          onHideKeyboard={hideKeyboard}
          onTapKey={tapKey}
          onPressModifier={pressModifier}
          onLockModifier={(keysym, refocus) => {
            lastModifierPress = null;
            textInput?.lockModifier(keysym);
            if (refocus) refocusInput();
          }}
        />
      </Show>
      <Show when={processFilter()}>
        {(computer) => (
          <Show when={props.commands} keyed>
            {(commands) => (
              <ScreenProcessList
                commands={commands}
                computer={computer()}
                onItems={setProcessItems}
                onRefresh={registerProcessRefresh}
              />
            )}
          </Show>
        )}
      </Show>
    </section>
  );
}
