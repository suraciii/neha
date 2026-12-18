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
  type Commands,
  type Computer,
  computerOffersScreen,
  type FileSummary,
  type RunActivity,
  type ScreenIntent,
  type VaultEntry,
} from "@/shared/api";
import { t } from "@/shared/i18n";
import { holdFocusIn } from "@/shared/lib/focusTrap";
import { listedProcesses, type ProcessSessionItem } from "@/shared/lib/processes";
import { openShortcutLayer } from "@/shared/lib/shortcuts";
import { type VaultFillField, vaultFillEntries } from "@/shared/lib/vault";
import Button from "@/shared/ui/Button";
import Icon from "@/shared/ui/Icon";
import { attachInput, type ControlEvent, keysymFor } from "../model/input";
import {
  openScreen,
  type Screen,
  type ScreenCapabilities,
  type ScreenPhase,
  type ScreenState,
} from "../model/screen";
import { latestScreenIntent } from "../model/screenIntent";
import {
  actualSizeScale,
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
import {
  edgePanVelocity,
  type Inertia,
  startInertia,
  stepInertia,
  TOUCH_SLOP,
  type TouchMode,
} from "../model/trackpad";
import { computerFileRows } from "./ComputerFiles";
import ScreenDock from "./ScreenDock";
import ScreenHeader from "./ScreenHeader";
import ScreenOverlays from "./ScreenOverlays";
import ScreenWorkbench, { ScreenProcessList } from "./ScreenWorkbench";
import {
  displayPointFor,
  errorText,
  INTENT_RING_MS,
  initialInputMode,
  initialLandscape,
  LANDSCAPE_QUERY,
  NO_CAPABILITIES,
  prefersReducedMotion,
  RIPPLE_MS,
  STAGE_ANIMATION_MS,
  TAKEOVER_NOTICE_MS,
  WHEEL_STEP,
  type WorkbenchTab,
  type WorkbenchView,
} from "./screenSupport";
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
  // How a controlled touch drives the desktop: right under the finger, or
  // through a virtual cursor that never sits under the finger. The preference
  // belongs to this panel; leaving trackpad also ends the direct-only scroll
  // mode.
  const [touchMode, setTouchMode] = createSignal<TouchMode>("direct");
  // Direct touch's one-finger wheel switch. It turns a drag on the picture
  // into remote scroll turns instead of pointer motion.
  const [scrollMode, setScrollMode] = createSignal(false);
  // The virtual pointer, a click's ripple, and the long-press progress ring,
  // all in display pixels as the input adapter reported them.
  const [cursor, setCursor] = createSignal<{ x: number; y: number } | null>(null);
  const [ripple, setRipple] = createSignal<{
    kind: "left" | "right";
    x: number;
    y: number;
    token: number;
  } | null>(null);
  const [longPress, setLongPress] = createSignal<{
    progress: number;
    x: number;
    y: number;
  } | null>(null);
  // Whether the system keyboard is open, and the sticky modifiers the bridge
  // reports as held.
  const [keyboardOpen, setKeyboardOpen] = createSignal(false);
  const [modifiers, setModifiers] = createSignal<ModifierState[]>([]);
  // Bumped whenever the text bridge is created or destroyed so the focus and
  // enable effect runs against the bridge that exists now.
  const [bridgeEpoch, setBridgeEpoch] = createSignal(0);
  // The Vault picker and the desktop Keys popover, each a lightweight overlay
  // above the footer; at most one is open.
  const [vaultOpen, setVaultOpen] = createSignal(false);
  const [keysOpen, setKeysOpen] = createSignal(false);
  // The Screen workbench: the picture on every mount, with the shown
  // Computer's processes and the Chat's files as overlays over it. The
  // process rows are mirrored here so the header knows whether a Processes
  // tab has anything to offer.
  const [workbenchView, setWorkbenchView] = createSignal<WorkbenchView>("screen");
  const [processItems, setProcessItems] = createSignal<ProcessSessionItem[]>([]);
  const workbenchId = createUniqueId();
  // The Bot's pointer point while watching, drawn by its own signal and timer
  // so a touch ripple can never clear it and a view change clears it alone.
  const [intentRing, setIntentRing] = createSignal<{
    x: number;
    y: number;
    token: number;
  } | null>(null);
  // A short landscape phone gives the picture the viewport: the head and foot
  // float as pills and can collapse to an edge handle.
  const [landscape, setLandscape] = createSignal(initialLandscape());
  const [chromeCollapsed, setChromeCollapsed] = createSignal(false);
  // The takeover notice fades after a moment rather than occupying space.
  const [takeoverNotice, setTakeoverNotice] = createSignal(false);
  // Only a programmatic view change (Fit, 1:1, +/-, a double tap, or the
  // keyboard reveal) animates; a finger or wheel that moves the picture never
  // waits for a transition.
  const [stageAnimate, setStageAnimate] = createSignal(false);
  let root: HTMLElement | undefined;
  let viewport: HTMLDivElement | undefined;
  let host: HTMLDivElement | undefined;
  let backButton: HTMLButtonElement | undefined;
  let closeButton: HTMLButtonElement | undefined;
  let workbenchTrigger: HTMLButtonElement | undefined;
  let processRefresh: (() => void) | null = null;
  let screen: Screen | null = null;
  let input: ReturnType<typeof attachInput> | null = null;
  let textInput: TextInput | null = null;
  let pointerMemory: (() => void) | null = null;
  let frameObserver: ResizeObserver | null = null;
  let displayObserver: ResizeObserver | null = null;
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
  let frameHeightWhileClosed = 0;
  let autoRevealed = false;
  let userAdjustedView = false;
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
  // The takeover notice is a first-time welcome, not a caption on every
  // takeover: one connection shows it once.
  let takeoverAnnounced = false;
  // Timers and animation frames the panel owns. Every one is cleared on
  // teardown, mode change, or a lost connection.
  let rippleTimer: ReturnType<typeof setTimeout> | null = null;
  let rippleToken = 0;
  let intentRingTimer: ReturnType<typeof setTimeout> | null = null;
  let intentRingToken = 0;
  let stageTimer: ReturnType<typeof setTimeout> | null = null;
  // The action whose point already left its ring, so a resolution change does
  // not ring the same action twice.
  let lastIntentRing: ScreenIntent | null = null;
  let noticeTimer: ReturnType<typeof setTimeout> | null = null;
  let inertia: Inertia | null = null;
  let inertiaFrame: number | null = null;
  let inertiaLast = 0;
  let edgePanFrame: number | null = null;
  let edgePanLast = 0;
  // Where the Vault picker was opened from and whether the soft keyboard was
  // open, so closing it returns focus to the right place.
  let vaultTrigger: HTMLElement | null = null;
  // Once the parent's Vault list has entries it is authoritative: deleting an
  // entry there must not leave the panel's own earlier fetch behind.
  let parentVaultAuthoritative = false;
  // Whether a single trackpad finger is actively driving the virtual cursor.
  // Edge auto-pan only runs while it is true, so an idle cursor never spins.
  let cursorActive = false;
  let landscapeQuery: MediaQueryList | null = null;
  let syncLandscape: (() => void) | null = null;
  // The first sync adopts the opening orientation, so a room that opens
  // directly in landscape starts collapsed to the picture like a rotation.
  let landscapeInitialized = false;
  // The edge scroll strip's pointer drag and wheel accumulator.
  let edgeScrollPointer: number | null = null;
  let edgeScrollTarget: HTMLElement | null = null;
  let edgeScrollLastY = 0;
  let edgeScrollStartX = 0;
  let edgeScrollStartY = 0;
  let edgeScrollMoved = false;
  let edgeScrollDirection = 0;
  let edgeScrollAccum = 0;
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
  const atHundred = () => !atFit() && Math.abs(view().scale - 1) < 0.001;
  const atCeiling = () => view().scale >= maxScale(scaleToFit()) - 0.001;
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
  // The saved login entries this panel can offer to fill, and whether the
  // Space and the entry list allow the Vault button at all. A Chat page reads
  // Vault entries on demand, so an open Screen asks for the list itself; the
  // parent's entries stay authoritative once they arrive.
  const [fetchedVault, setFetchedVault] = createSignal<VaultEntry[]>([]);
  const allVaultEntries = createMemo(() => {
    const parent = props.vaultEntries ?? [];
    // The parent's loaded list is authoritative once it has entries: a
    // deleted login disappears instead of lingering in the panel's own fetch.
    if (parent.length > 0 || parentVaultAuthoritative) return parent;
    const byEntry = new Map<string, VaultEntry>();
    for (const entry of fetchedVault()) byEntry.set(entry.entry, entry);
    for (const entry of parent) byEntry.set(entry.entry, entry);
    return [...byEntry.values()];
  });
  const fillEntries = createMemo(() => vaultFillEntries(allVaultEntries()));
  let vaultFetchStarted = false;
  let vaultPanelAlive = true;
  const vaultAvailable = () =>
    state() === "live" &&
    controlled() &&
    !readOnly() &&
    capabilities().vault_fill &&
    fillEntries().length > 0;
  // Whether the picture is larger than its frame, so a drag or an edge push
  // can move it. Fit mode and a frame larger than the picture cannot pan.
  const canPan = () => {
    const size = display();
    const room = frame();
    if (!size || room.width <= 0 || room.height <= 0) return false;
    const current = view();
    return (
      size.width * current.scale > room.width + 0.5 ||
      size.height * current.scale > room.height + 0.5
    );
  };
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
  // The workbench and the Bot's intent are read-only views of a watched
  // screen: they disappear the moment the User takes control, and the
  // workbench resets to the picture whenever the picture stops or its tab
  // loses its content.
  const workbenchAllowed = () => state() === "live" && !controlled();
  const fileRows = createMemo(() => computerFileRows(props.files));
  const filesAvailable = () => fileRows().length > 0;
  const processesAvailable = () => listedProcesses(processItems()).length > 0;
  const hasWorkbench = () => workbenchAllowed() && (filesAvailable() || processesAvailable());
  const workbenchOpen = () =>
    workbenchAllowed() &&
    workbenchView() !== "screen" &&
    (workbenchView() === "processes" ? processesAvailable() : filesAvailable());
  const runningProcesses = createMemo(
    () => processItems().filter((item) => item.status === "running").length,
  );
  const workbenchItems = createMemo((): WorkbenchTab[] => {
    const items: WorkbenchTab[] = [
      { value: "screen", label: t("screen.workbench.screen"), icon: "monitor" },
    ];
    if (processesAvailable()) {
      items.push({
        value: "processes",
        label: t("screen.workbench.processes"),
        icon: "terminal",
      });
    }
    if (filesAvailable()) {
      items.push({ value: "files", label: t("screen.workbench.files"), icon: "folder" });
    }
    return items;
  });
  // The shown Computer's process list, read while the picture is live. It
  // stays mounted through a takeover so releasing control returns the
  // Processes tab with its rows already in place.
  const processFilter = createMemo(() => {
    const computer = props.computer?.id;
    if (!computer || !props.commands || state() !== "live") return null;
    return computer;
  });
  const watchingIntent = createMemo(() => {
    if (state() !== "live" || controlled()) return null;
    const runs = props.activities?.length
      ? props.activities
      : props.activity
        ? [props.activity]
        : [];
    return latestScreenIntent(runs, props.computer?.id ?? null, props.bot);
  });
  const visibleIntent = () => {
    const current = watchingIntent();
    if (!current || workbenchView() !== "screen") return null;
    return current;
  };
  const stageTransform = () => {
    const current = view();
    return `translate3d(${Math.round(current.x)}px, ${Math.round(current.y)}px, 0) scale(${current.scale})`;
  };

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
    return computer.asleep || computer.starting ? "waking" : "starting_desktop";
  };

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
    displayObserver?.disconnect();
    displayObserver = null;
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
    displayObserver?.disconnect();
    displayObserver = null;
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
        cursorActive = active;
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
    if (typeof ResizeObserver !== "undefined") {
      displayObserver = new ResizeObserver(() => readDisplay(element));
      displayObserver.observe(canvas);
    }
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

  // The takeover notice replaces the old permanent hint: it says who has the
  // screen and how to leave, then fades out of the picture's way.
  function showTakeoverNotice() {
    stopTakeoverNotice();
    setTakeoverNotice(true);
    if (typeof setTimeout !== "function") return;
    noticeTimer = setTimeout(() => {
      noticeTimer = null;
      setTakeoverNotice(false);
    }, TAKEOVER_NOTICE_MS);
  }

  function stopTakeoverNotice() {
    if (noticeTimer !== null) clearTimeout(noticeTimer);
    noticeTimer = null;
    setTakeoverNotice(false);
  }

  // A click leaves a brief monochrome ring; the timer clears it even under
  // reduced motion, where the stylesheet drops the scale animation.
  function showRipple(spot: { kind: "left" | "right"; x: number; y: number }) {
    if (typeof setTimeout !== "function") return;
    if (rippleTimer !== null) clearTimeout(rippleTimer);
    rippleToken += 1;
    setRipple({ ...spot, token: rippleToken });
    rippleTimer = setTimeout(() => {
      rippleTimer = null;
      setRipple(null);
    }, RIPPLE_MS);
  }

  function clearRipple() {
    if (rippleTimer !== null) clearTimeout(rippleTimer);
    rippleTimer = null;
    setRipple(null);
  }

  // The Bot's pointer ring has its own timer and token: a touch ripple that
  // clears or restarts never touches it, and a view change clears only this
  // ring without disturbing the reader's own feedback.
  function showIntentRing(point: { x: number; y: number }) {
    if (typeof setTimeout !== "function") return;
    if (intentRingTimer !== null) clearTimeout(intentRingTimer);
    intentRingToken += 1;
    const token = intentRingToken;
    setIntentRing({ ...point, token });
    intentRingTimer = setTimeout(() => {
      intentRingTimer = null;
      if (intentRingToken === token) setIntentRing(null);
    }, INTENT_RING_MS);
  }

  function clearIntentRing() {
    if (intentRingTimer !== null) clearTimeout(intentRingTimer);
    intentRingTimer = null;
    intentRingToken += 1;
    setIntentRing(null);
  }

  function clearTouchOverlays() {
    cursorActive = false;
    stopEdgePan();
    setCursor(null);
    setLongPress(null);
    clearRipple();
    resetEdgeScroll();
  }

  // The stage transition only exists for the 200ms a programmatic view change
  // takes to settle; clearing it afterwards keeps a following gesture instant.
  function setStageAnimation(animate: boolean) {
    if (!animate) {
      if (stageTimer !== null) {
        clearTimeout(stageTimer);
        stageTimer = null;
      }
      setStageAnimate(false);
      return;
    }
    setStageAnimate(true);
    if (typeof setTimeout !== "function") return;
    if (stageTimer !== null) clearTimeout(stageTimer);
    stageTimer = setTimeout(() => {
      stageTimer = null;
      setStageAnimate(false);
    }, STAGE_ANIMATION_MS);
  }

  // Pans the picture as a release's inertia glides. The velocity and the
  // displacement are CSS pixels per millisecond, as `onPanEnd` reports them.
  function stopInertia() {
    if (inertiaFrame !== null && typeof cancelAnimationFrame === "function") {
      cancelAnimationFrame(inertiaFrame);
    }
    inertiaFrame = null;
    inertia = null;
    inertiaLast = 0;
  }

  function beginInertia(velocity: { x: number; y: number }) {
    if (prefersReducedMotion()) return;
    if (untrack(state) !== "live") return;
    if (!untrack(canPan)) return;
    if (typeof requestAnimationFrame !== "function") return;
    stopInertia();
    const started = startInertia(velocity);
    if (started.done) return;
    inertia = started;
    inertiaFrame = requestAnimationFrame(stepInertiaFrame);
  }

  function stepInertiaFrame(now: number) {
    inertiaFrame = null;
    const active = inertia;
    if (!active || active.done) {
      inertia = null;
      return;
    }
    if (untrack(state) !== "live") {
      stopInertia();
      return;
    }
    const elapsed = inertiaLast === 0 ? 16.6667 : Math.min(now - inertiaLast, 50);
    inertiaLast = now;
    const delta = stepInertia(active, elapsed);
    if (delta.x !== 0 || delta.y !== 0) {
      const before = untrack(view);
      panPicture(delta.x, delta.y, false);
      const after = untrack(view);
      // A clamped pan changes nothing; the glide does not keep spinning.
      if (before.x === after.x && before.y === after.y) {
        inertia = null;
        return;
      }
    }
    if (active.done) {
      inertia = null;
      return;
    }
    inertiaFrame = requestAnimationFrame(stepInertiaFrame);
  }

  // Trackpad edge auto-pan: while the virtual cursor sits in the outer band of
  // the viewport and a single finger is actively moving it over a zoomed
  // picture, the view follows it at a smooth speed. The loop starts only when
  // a finger actually drives the cursor and stops the moment the finger lifts,
  // the cursor leaves the band, or the picture reaches its clamp.
  function stopEdgePan() {
    if (edgePanFrame !== null && typeof cancelAnimationFrame === "function") {
      cancelAnimationFrame(edgePanFrame);
    }
    edgePanFrame = null;
    edgePanLast = 0;
  }

  function edgePanAllowed() {
    return (
      untrack(controlled) &&
      !untrack(readOnly) &&
      untrack(state) === "live" &&
      untrack(inputMode) === "touch" &&
      untrack(touchMode) === "trackpad" &&
      untrack(canPan)
    );
  }

  function cursorEdgeVelocity(pointOverride?: { x: number; y: number } | null) {
    if (!edgePanAllowed() || !cursorActive) return { x: 0, y: 0 };
    const point = pointOverride ?? untrack(cursor);
    const room = untrack(frame);
    if (!point || room.width <= 0 || room.height <= 0) return { x: 0, y: 0 };
    const current = untrack(view);
    return edgePanVelocity(
      { x: current.x + point.x * current.scale, y: current.y + point.y * current.scale },
      room,
    );
  }

  function edgePanWanted(pointOverride?: { x: number; y: number } | null) {
    if (!edgePanAllowed() || !cursorActive) return false;
    const velocity = cursorEdgeVelocity(pointOverride);
    return velocity.x !== 0 || velocity.y !== 0;
  }

  // Called whenever the cursor, its motion, the mode, or the view changes:
  // start the follow loop only when there is a real edge push to follow, and
  // stop it immediately when the push disappears. The callback passes its own
  // point so a signal write not yet visible to the read does not look idle.
  function updateEdgePan(pointOverride?: { x: number; y: number } | null) {
    if (edgePanWanted(pointOverride)) startEdgePan(pointOverride);
    else stopEdgePan();
  }

  function startEdgePan(pointOverride?: { x: number; y: number } | null) {
    if (edgePanFrame !== null || !edgePanWanted(pointOverride)) return;
    if (typeof requestAnimationFrame !== "function") return;
    edgePanLast = 0;
    edgePanFrame = requestAnimationFrame(stepEdgePan);
  }

  function stepEdgePan(now: number) {
    edgePanFrame = null;
    if (!edgePanWanted()) return;
    const elapsed = edgePanLast === 0 ? 16.6667 : Math.min(now - edgePanLast, 50);
    edgePanLast = now;
    // `edgePanVelocity` reports CSS pixels per second in the direction the
    // cursor pushes; `panBy` translates the picture the opposite way, so the
    // content under the cursor follows it.
    const velocity = cursorEdgeVelocity();
    if (velocity.x !== 0 || velocity.y !== 0) {
      const before = untrack(view);
      panPicture((-velocity.x * elapsed) / 1000, (-velocity.y * elapsed) / 1000, false);
      const after = untrack(view);
      // A clamped picture cannot move further; stop the loop until the finger
      // moves the cursor again instead of spinning on the edge.
      if (before.x === after.x && before.y === after.y && before.scale === after.scale) {
        stopEdgePan();
        return;
      }
    }
    if (!edgePanWanted()) return;
    edgePanFrame = requestAnimationFrame(stepEdgePan);
  }

  // Where a newly created virtual cursor starts: the centre of the visible part
  // of the picture, so a zoomed picture opens with the pointer in view rather
  // than at the centre of the whole canvas.
  function cursorStartPoint(): { x: number; y: number } | null {
    const size = display();
    const room = frame();
    if (!size || room.width <= 0 || room.height <= 0) return null;
    const current = view();
    if (!Number.isFinite(current.scale) || current.scale <= 0) return null;
    const x = (room.width / 2 - current.x) / current.scale;
    const y = (room.height / 2 - current.y) / current.scale;
    return {
      x: Math.min(Math.max(Math.round(x), 0), size.width - 1),
      y: Math.min(Math.max(Math.round(y), 0), size.height - 1),
    };
  }

  // The mode switch asks the model for a new gesture language; the closures it
  // reads change immediately, so no gesture leaks across the switch.
  function selectTouchMode(next: TouchMode) {
    if (untrack(touchMode) === next) return;
    setTouchMode(next);
    if (next !== "direct") setScrollMode(false);
    clearTouchOverlays();
    stopInertia();
    stopEdgePan();
    // The adapter reads the mode live; a flush ends whatever touch gesture the
    // old mode had in flight right now.
    input?.flush();
  }

  function toggleScrollMode() {
    setScrollMode((on) => !on);
    resetEdgeScroll();
    input?.flush();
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
            frameHeight: frameHeightWhileClosed > 0 ? frameHeightWhileClosed : frame().height,
            viewportHeight: currentViewportHeight(),
          };
          autoRevealed = false;
          userAdjustedView = false;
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
      const restore = autoRevealed && !userAdjustedView && baseline !== null;
      keyboardBaseline = null;
      autoRevealed = false;
      if (restore && baseline) {
        setStageAnimation(true);
        setFitMode(baseline.fitMode);
        setManualView(baseline.manualView);
      }
      userAdjustedView = false;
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
    userAdjustedView = false;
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

  // Opens the Vault picker from the footer or the key row. The trigger and the
  // soft keyboard's state are remembered so closing returns focus where the
  // reader was.
  function openVaultPicker(trigger?: HTMLElement | null) {
    if (!untrack(vaultAvailable)) return;
    setKeysOpen(false);
    vaultTrigger =
      trigger ?? (document.activeElement instanceof HTMLElement ? document.activeElement : null);
    setVaultOpen(true);
  }

  // Closing the picker returns typing focus on a desktop without ever marking
  // the soft keyboard open. On a phone only a real click restores a keyboard
  // that was already open; a picker opened with the keyboard closed never
  // forces it back up. Focus restoration waits for the picker to leave the
  // DOM and lands on a control that survives it, so a dismissed key-row
  // trigger cannot drop focus onto document.body.
  function focusStableVaultAnchor() {
    const run = () => {
      const fresh = root?.querySelector<HTMLElement>("[data-vault-trigger]");
      if (fresh?.isConnected) {
        fresh.focus({ preventScroll: true });
        return;
      }
      if (vaultTrigger?.isConnected) {
        vaultTrigger.focus({ preventScroll: true });
        return;
      }
      const surface = props.immersive ? backButton : closeButton;
      if (surface?.isConnected) {
        surface.focus({ preventScroll: true });
        return;
      }
      const canvas = host?.querySelector<HTMLCanvasElement>("canvas");
      if (canvas?.isConnected) canvas.focus({ preventScroll: true });
    };
    if (typeof queueMicrotask === "function") queueMicrotask(run);
    else run();
  }

  function closeVaultPicker(via: "pointer" | "key" | "panel" | "pick" | "trigger" = "panel") {
    if (via === "pointer") armClickSwallow();
    if (!untrack(vaultOpen)) return;
    const wasKeyboard = untrack(keyboardOpen);
    setVaultOpen(false);
    untrack(() => {
      const live = controlled() && !readOnly() && state() === "live";
      const click = via === "pick" || via === "trigger";
      if (live && inputMode() === "mouse") {
        // The desktop field takes typing again silently; a mouse click never
        // opens a soft keyboard, so the panel's keyboard state stays closed.
        textInput?.focus();
        if (wasKeyboard) {
          setKeyboardOpen(false);
          handleKeyboardChange(false);
        }
        if (document.activeElement === bridgeElement()) return;
        focusStableVaultAnchor();
        return;
      }
      if (live && click && wasKeyboard) {
        textInput?.focus({ openKeyboard: true });
        if (document.activeElement === bridgeElement()) {
          setKeyboardOpen(true);
          return;
        }
      }
      // The soft keyboard is closed (or was never open): roll the frozen view
      // back and keep focus on a control that survives the picker.
      setKeyboardOpen(false);
      if (wasKeyboard) {
        handleKeyboardChange(false);
      }
      focusStableVaultAnchor();
    });
  }

  // Picks a field: only the entry's name and the field's key are sent to the
  // Space, which unseals and injects the value server-side. The picker closes
  // straight away and the typing focus is restored.
  function pickVault(entry: VaultEntry, field: VaultFillField) {
    clearInputError();
    input?.flush();
    screen?.vaultFill(entry.name, field.key);
    closeVaultPicker("pick");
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

  function collapseChrome() {
    closeVaultPicker();
    closeDesktopKeys();
    setChromeCollapsed(true);
    if (typeof queueMicrotask === "function") {
      queueMicrotask(() =>
        root?.querySelector<HTMLElement>(".screen__handle")?.focus({ preventScroll: true }),
      );
    }
  }

  function expandChrome() {
    setChromeCollapsed(false);
    if (typeof queueMicrotask === "function") {
      queueMicrotask(() =>
        root?.querySelector<HTMLElement>(".screen__chrome-toggle")?.focus({ preventScroll: true }),
      );
    }
  }

  function registerProcessRefresh(refresh: (() => void) | null) {
    processRefresh = refresh;
  }

  function refreshProcesses() {
    processRefresh?.();
  }

  // Opening the workbench leaves the picture's controls and typing target
  // behind: the tabs in the overlay are the controls now, and the hidden text
  // bridge gives up focus so a soft keyboard cannot cover the list.
  function openWorkbench() {
    if (!untrack(workbenchAllowed)) return;
    const next: WorkbenchView = untrack(processesAvailable)
      ? "processes"
      : untrack(filesAvailable)
        ? "files"
        : "screen";
    if (next === "screen") return;
    closeVaultPicker();
    closeDesktopKeys();
    hideKeyboard();
    bridgeElement()?.blur();
    stopInertia();
    stopEdgePan();
    setWorkbenchView(next);
    if (typeof queueMicrotask === "function") {
      queueMicrotask(() =>
        root
          ?.querySelector<HTMLElement>(
            ".screen__workbench-tabs .segmented__item[aria-pressed='true']",
          )
          ?.focus({ preventScroll: true }),
      );
    }
  }

  function closeWorkbench(focus = false) {
    if (untrack(workbenchView) === "screen") return;
    setWorkbenchView("screen");
    if (!focus || typeof queueMicrotask !== "function") return;
    queueMicrotask(() => {
      if (workbenchTrigger?.isConnected) workbenchTrigger.focus({ preventScroll: true });
    });
  }

  // When the workbench returns to the picture on its own (its selected tab
  // lost its content), focus goes to the workbench trigger while it remains,
  // or the canvas, instead of dropping onto document.body.
  function restoreWorkbenchFocus() {
    if (typeof queueMicrotask !== "function") return;
    queueMicrotask(() => {
      // An inline desktop card shares the page with the Chat composer. Only
      // take focus back when the reader is still in the card (or the focused
      // row vanished with the workbench); a reader who moved to the composer
      // keeps it. A room or an expanded card owns the surface and always
      // restores its focus.
      if (!props.immersive && !expanded()) {
        const active = document.activeElement;
        const inCard =
          active === null || active === document.body || root?.contains(active) === true;
        if (!inCard) return;
      }
      if (workbenchTrigger?.isConnected) {
        workbenchTrigger.focus({ preventScroll: true });
        return;
      }
      host?.querySelector<HTMLCanvasElement>("canvas")?.focus({ preventScroll: true });
    });
  }

  // Where a room or expanded card places focus when it opens: the edge handle
  // when landscape chrome starts collapsed (the head is hidden), otherwise the
  // visible back or close control, and finally the picture.
  function focusSurfaceEntry() {
    if (landscape() && chromeCollapsed()) {
      root?.querySelector<HTMLElement>(".screen__handle")?.focus({ preventScroll: true });
      return;
    }
    const target = props.immersive ? backButton : closeButton;
    if (target?.isConnected) {
      target.focus({ preventScroll: true });
      return;
    }
    host?.querySelector<HTMLCanvasElement>("canvas")?.focus({ preventScroll: true });
  }

  // A collapse that just changed the landscape state renders its edge handle
  // on the next reactive pass; wait a task so the handle exists before it
  // takes focus (the same reason `collapseChrome` defers its handle focus).
  function focusLandscapeHandle() {
    const run = () => {
      if (landscape() && chromeCollapsed()) {
        root?.querySelector<HTMLElement>(".screen__handle")?.focus({ preventScroll: true });
      }
    };
    if (typeof queueMicrotask === "function") queueMicrotask(run);
    else run();
  }

  function toggleWorkbench() {
    if (untrack(workbenchOpen)) {
      closeWorkbench(true);
      return;
    }
    openWorkbench();
  }

  function selectWorkbenchView(view: WorkbenchView) {
    if (view === "screen") {
      closeWorkbench(true);
      return;
    }
    if (view === "processes" && !untrack(processesAvailable)) return;
    if (view === "files" && !untrack(filesAvailable)) return;
    setWorkbenchView(view);
  }

  // The direct-touch right-edge strip: vertical drags turn into wheel turns
  // with a 40px accumulator, so a slow drag still moves the remote page. A
  // tap shorter than the touch slop is forwarded as a left click at the display
  // point it covers, so the strip never steals a click at the right edge.
  function edgeScrollDown(event: PointerEvent) {
    if (edgeScrollPointer !== null) return;
    event.preventDefault();
    edgeScrollPointer = event.pointerId;
    edgeScrollTarget = event.currentTarget instanceof HTMLElement ? event.currentTarget : null;
    edgeScrollLastY = event.clientY;
    edgeScrollStartX = event.clientX;
    edgeScrollStartY = event.clientY;
    edgeScrollMoved = false;
    edgeScrollDirection = 0;
    edgeScrollAccum = 0;
    const target = event.currentTarget;
    if (target instanceof HTMLElement && typeof target.setPointerCapture === "function") {
      try {
        target.setPointerCapture(event.pointerId);
      } catch {
        // The pointer is already gone; the browser sends its release itself.
      }
    }
  }

  function edgeScrollMove(event: PointerEvent) {
    if (edgeScrollPointer !== event.pointerId) return;
    event.preventDefault();
    if (
      !edgeScrollMoved &&
      Math.hypot(event.clientX - edgeScrollStartX, event.clientY - edgeScrollStartY) >= TOUCH_SLOP
    ) {
      edgeScrollMoved = true;
    }
    const dy = event.clientY - edgeScrollLastY;
    edgeScrollLastY = event.clientY;
    if (dy !== 0) {
      const direction = Math.sign(dy);
      // Reversing the drag starts a fresh accumulator instead of letting the
      // old direction's residual cancel the first turns of the new one.
      if (edgeScrollDirection !== 0 && direction !== edgeScrollDirection) edgeScrollAccum = 0;
      edgeScrollDirection = direction;
    }
    // Natural scrolling: a finger moving up scrolls the remote page down.
    edgeScrollAccum -= dy;
    const steps = Math.trunc(edgeScrollAccum / WHEEL_STEP);
    edgeScrollAccum -= steps * WHEEL_STEP;
    if (steps !== 0) sendEvent({ kind: "wheel", delta: steps });
  }

  function edgeScrollEnd(event: PointerEvent) {
    if (edgeScrollPointer !== event.pointerId) return;
    const wasTap =
      event.type === "pointerup" &&
      !edgeScrollMoved &&
      Math.hypot(event.clientX - edgeScrollStartX, event.clientY - edgeScrollStartY) < TOUCH_SLOP;
    edgeScrollPointer = null;
    edgeScrollTarget = null;
    edgeScrollLastY = 0;
    edgeScrollStartX = 0;
    edgeScrollStartY = 0;
    edgeScrollMoved = false;
    edgeScrollDirection = 0;
    edgeScrollAccum = 0;
    const target = event.currentTarget;
    if (target instanceof HTMLElement && typeof target.releasePointerCapture === "function") {
      try {
        target.releasePointerCapture(event.pointerId);
      } catch {
        // Capture already ended.
      }
    }
    if (wasTap) forwardEdgeTap(event.clientX, event.clientY);
  }

  // Maps a client point on the edge strip through the current local transform
  // to the display pixel it covers and sends a remote left click there.
  function forwardEdgeTap(clientX: number, clientY: number) {
    const room = viewport;
    const size = display();
    if (!room || !size) return;
    const current = untrack(view);
    if (!Number.isFinite(current.scale) || current.scale <= 0) return;
    const rect = room.getBoundingClientRect();
    const x = Math.round((clientX - rect.left - current.x) / current.scale);
    const y = Math.round((clientY - rect.top - current.y) / current.scale);
    // A tap on the strip beside a letterboxed picture has no display pixel;
    // forwarding a clamped corner would click somewhere the reader never hit.
    if (x < 0 || y < 0 || x >= size.width || y >= size.height) return;
    input?.flush();
    sendEvent({ kind: "pointer", x, y });
    sendEvent({ kind: "button", button: 1, pressed: true });
    sendEvent({ kind: "button", button: 1, pressed: false });
  }

  // The strip is hidden by a mode switch, a lost connection, or closing the
  // panel. A pointer still down on it must not keep the drag armed for the
  // next time the strip appears, so forget the gesture and release capture.
  function resetEdgeScroll() {
    const pointer = edgeScrollPointer;
    const target = edgeScrollTarget;
    edgeScrollPointer = null;
    edgeScrollTarget = null;
    edgeScrollLastY = 0;
    edgeScrollStartX = 0;
    edgeScrollStartY = 0;
    edgeScrollMoved = false;
    edgeScrollDirection = 0;
    edgeScrollAccum = 0;
    if (pointer !== null && target && typeof target.releasePointerCapture === "function") {
      try {
        target.releasePointerCapture(pointer);
      } catch {
        // Capture already ended with the hidden strip.
      }
    }
  }

  function edgeScrollKeyDown(event: KeyboardEvent) {
    if (event.key !== "ArrowUp" && event.key !== "ArrowDown") return;
    event.preventDefault();
    sendEvent({ kind: "wheel", delta: event.key === "ArrowDown" ? 1 : -1 });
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

  function fitPicture(animate = true) {
    if (!display()) return;
    stopInertia();
    userAdjustedView = true;
    setStageAnimation(animate);
    setFitMode(true);
    setManualView(null);
  }

  // Zooms around one point of the frame. The point under the reader's finger
  // or pointer stays under it, then the bounds keep the frame covered. A
  // programmatic zoom settles with the stage transition; a gesture never does.
  function zoomPicture(factor: number, clientX: number, clientY: number, animate = false) {
    const element = viewport;
    const size = display();
    if (!element || !size) return;
    const rect = element.getBoundingClientRect();
    if (rect.width <= 0 || rect.height <= 0) return;
    stopInertia();
    userAdjustedView = true;
    setStageAnimation(animate);
    const next = zoomAt(view(), clampScale(view().scale * factor, scaleToFit()), size, frame(), {
      x: clientX - rect.left,
      y: clientY - rect.top,
    });
    setFitMode(isFitted(next, size, frame()));
    setManualView(next);
  }

  function panPicture(dx: number, dy: number, animate = false) {
    const size = display();
    if (!size) return;
    const before = view();
    const next = panBy(before, size, frame(), dx, dy);
    // A clamped pan changes nothing: do not mark the view as user-adjusted
    // (which would cancel the keyboard reveal) or shake the transient rings.
    if (next.x === before.x && next.y === before.y && next.scale === before.scale) return;
    userAdjustedView = true;
    setStageAnimation(animate);
    setManualView(next);
    if (!isFitted(next, size, frame())) setFitMode(false);
  }

  // A double click or double tap on a watched picture asks for the closer
  // look; the next one returns to the whole display.
  function togglePicture(clientX: number, clientY: number) {
    if (atFit()) {
      const target = Math.min(maxScale(scaleToFit()), Math.max(1, scaleToFit() * 2));
      zoomPicture(target / Math.max(view().scale, 0.001), clientX, clientY, true);
      return;
    }
    fitPicture(true);
  }

  function stepZoom(direction: -1 | 1) {
    const size = display();
    if (!size) return;
    stopInertia();
    userAdjustedView = true;
    setStageAnimation(true);
    const next = zoomAt(view(), steppedScale(view(), size, frame(), direction), size, frame(), {
      x: frame().width / 2,
      y: frame().height / 2,
    });
    setFitMode(isFitted(next, size, frame()));
    setManualView(next);
  }

  // The zoom capsule toggles between the whole display and one display pixel
  // per CSS pixel (100%); from any other zoom it resets to Fit.
  function toggleFitHundred() {
    const size = display();
    if (!size) return;
    stopInertia();
    if (!atFit()) {
      fitPicture(true);
      return;
    }
    userAdjustedView = true;
    setStageAnimation(true);
    const next = zoomAt(view(), actualSizeScale(scaleToFit()), size, frame(), {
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
      detachCanvas();
    });
    destroyTextInput();
    stopWatchingDisplay();
    stopInertia();
    stopEdgePan();
    clearTouchOverlays();
    clearIntentRing();
    lastIntentRing = null;
    stopTakeoverNotice();
    setVaultOpen(false);
    setKeysOpen(false);
    setWorkbenchView("screen");
    processRefresh = null;
    setStageAnimation(false);
    cursorActive = false;
    escapedToChrome = false;
    keyboardShrankViewport = false;
    stageTimer = null;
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
  onCleanup(closeScreen);
  onCleanup(() => {
    vaultPanelAlive = false;
  });
  onCleanup(() => {
    backButton = undefined;
    closeButton = undefined;
    workbenchTrigger = undefined;
  });

  // The parent's loaded Vault list supersedes the panel's own on-demand read:
  // once it has entries, a deletion there must remove the login from the
  // picker instead of leaving the earlier fetch in place forever.
  createEffect(
    () => (props.vaultEntries?.length ?? 0) > 0,
    (hasParentEntries) => {
      if (hasParentEntries) {
        parentVaultAuthoritative = true;
        if (untrack(() => fetchedVault().length) > 0) setFetchedVault([]);
      }
    },
  );

  // The Vault button appears only once there is a login to fill. A Chat page
  // that has not read the Vault yet reports no entries, so read them when the
  // live Screen can fill, once, and never because of a secret value.
  const vaultFetchKey = createMemo(() => {
    if (
      vaultFetchStarted ||
      parentVaultAuthoritative ||
      vaultFillEntries(props.vaultEntries).length > 0 ||
      props.commands === undefined ||
      readOnly() ||
      state() !== "live" ||
      !capabilities().vault_fill
    ) {
      return "";
    }
    return "vault";
  });
  createEffect(vaultFetchKey, (key) => {
    if (key === "") return;
    vaultFetchStarted = true;
    const commands = untrack(() => props.commands);
    if (commands === undefined) return;
    void commands.command("vault_list", {}).then(
      (list) => {
        if (vaultPanelAlive) setFetchedVault(list.entries);
      },
      () => {
        // A failed read leaves the button hidden; the next screen can retry.
      },
    );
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
    takeoverAnnounced = false;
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
    setScrollMode(false);
    setChromeCollapsed(false);
    // A retry or Bot change while already in landscape must keep the chrome
    // collapsed; reset the orientation sync so it re-applies the opening state.
    landscapeInitialized = false;
    syncLandscape?.();
    setWorkbenchView("screen");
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
            stopTakeoverNotice();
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
            if (!untrack(readOnly) && !takeoverAnnounced) {
              takeoverAnnounced = true;
              showTakeoverNotice();
            }
            // Taking the screen returns to the picture and hides the Bot's
            // intent: the workbench and intent belong to watching.
            setWorkbenchView("screen");
            clearIntentRing();
            props.onClaimed?.();
          } else {
            stopTakeoverNotice();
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
          inputError =
            code === "invalid_input" ||
            code === "input_rejected" ||
            code === "text_unsupported" ||
            code === "not_controlling" ||
            code === "vault_fill_failed";
          setError(errorText(message, code));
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
      if (userAdjustedView) return;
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
        const intent = current.intent;
        if (!intent || intent === lastIntentRing) return;
        if (workbenchView() !== "screen" || !current.size) return;
        const anchor = intent.point;
        if (!anchor) {
          lastIntentRing = intent;
          return;
        }
        const spot = displayPointFor(anchor, current.size);
        if (!spot) return;
        lastIntentRing = intent;
        showIntentRing(spot);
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
    if (typeof window.matchMedia === "function") {
      const query = window.matchMedia(LANDSCAPE_QUERY);
      landscapeQuery = query;
      syncLandscape = () => {
        const wasLandscape = landscape();
        setLandscape(query.matches);
        if (!query.matches) {
          setChromeCollapsed(false);
          landscapeInitialized = true;
          return;
        }
        if (!wasLandscape || !landscapeInitialized) {
          const expand = untrack(
            () => error() !== null || vaultOpen() || keysOpen() || workbenchOpen(),
          );
          setChromeCollapsed(!expand);
          // Opening or rotating a full-screen surface into collapsed landscape
          // hides the head. Move focus from a hidden head or the background to
          // the edge handle instead of letting it fall to the page.
          if (!expand) {
            const overlay = untrack(() => props.immersive === true) || untrack(expanded);
            const active = document.activeElement;
            const hidden =
              active === null ||
              active === document.body ||
              (active instanceof Element &&
                active.closest(".screen__head, .screen__chrome") !== null);
            if (overlay && hidden) focusLandscapeHandle();
          }
        }
        landscapeInitialized = true;
      };
      syncLandscape();
      query.addEventListener?.("change", syncLandscape);
    }
    measureFrame();
    if (props.immersive || expanded()) {
      if (landscape()) focusLandscapeHandle();
      else focusSurfaceEntry();
    }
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
      if (landscapeQuery && syncLandscape) {
        landscapeQuery.removeEventListener?.("change", syncLandscape);
      }
      landscapeQuery = null;
      syncLandscape = null;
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
      <div class={viewportClass()} ref={viewport} style={cardViewportStyle()}>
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
          takeoverNotice={takeoverNotice()}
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
            <p class="screen__note" role="status">
              <Show when={state() === "starting"}>
                <span class="screen__pulse" aria-hidden="true" />
              </Show>
              <span>{note()}</span>
              <Show when={state() === "failed" || state() === "closed"}>
                <Button
                  variant="quiet"
                  size="sm"
                  class="screen__retry"
                  onClick={() => setAttempt(attempt() + 1)}
                >
                  {t("screen.retry")}
                </Button>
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
          vaultAnchor={vaultOpen() ? vaultTrigger : null}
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
