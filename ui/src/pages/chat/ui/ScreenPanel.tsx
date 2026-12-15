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
import {
  createProcessList,
  listedProcesses,
  type ProcessSessionItem,
} from "@/shared/lib/processes";
import { openShortcutLayer } from "@/shared/lib/shortcuts";
import { type VaultFillField, vaultFillEntries } from "@/shared/lib/vault";
import { BackgroundProcessSection } from "@/shared/ui/BackgroundProcesses";
import Icon, { type IconName } from "@/shared/ui/Icon";
import SegmentedControl from "@/shared/ui/SegmentedControl";
import StatePill from "@/shared/ui/StatePill";
import { attachInput, type ControlEvent, KEYSYMS, keysymFor } from "../model/input";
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
  type TouchMode,
} from "../model/trackpad";
import ComputerFiles, { computerFileRows } from "./ComputerFiles";
import ScreenVaultPicker from "./ScreenVaultPicker";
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

// A short landscape phone turns the screen's chrome into floating pills that
// collapse to an edge handle. The query is the same one the stylesheet uses,
// so the collapse behavior and the layout never disagree.
const LANDSCAPE_QUERY = "(max-height: 500px) and (pointer: coarse)";
const REDUCED_MOTION_QUERY = "(prefers-reduced-motion: reduce)";

function initialLandscape(): boolean {
  if (typeof window === "undefined") return false;
  return window.matchMedia?.(LANDSCAPE_QUERY)?.matches === true;
}

function prefersReducedMotion(): boolean {
  if (typeof window === "undefined") return false;
  return window.matchMedia?.(REDUCED_MOTION_QUERY)?.matches === true;
}

// How long the takeover notice stays centered over the picture, and how long
// a click's ripple ring survives. Both are local timers, cleared on teardown.
const TAKEOVER_NOTICE_MS = 2500;
const RIPPLE_MS = 600;
const INTENT_RING_MS = 600;
// The longest edge of the picture a Bot's screenshot carries. A pointer
// coordinate in a screen action names that picture, not the live display.
const PICTURE_MAX_EDGE = 1280;
const WHEEL_STEP = 40;
const LONG_PRESS_RADIUS = 16;
const LONG_PRESS_CIRCUMFERENCE = 2 * Math.PI * LONG_PRESS_RADIUS;

type WorkbenchView = "screen" | "processes" | "files";

interface WorkbenchTab {
  value: WorkbenchView;
  label: string;
  icon: IconName;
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
    case "not_controlling":
      return t("screen.error.notControlling");
    case "vault_fill_failed":
      return t("screen.error.vaultFailed");
    default:
      return message;
  }
}

// The one-line name of the Bot's current screen gesture. Any kind the panel
// does not know keeps a generic sentence rather than leaking tool wording.
function intentLabel(kind: ScreenIntent["kind"]): string {
  switch (kind) {
    case "click":
      return t("screen.intent.click");
    case "double_click":
      return t("screen.intent.doubleClick");
    case "triple_click":
      return t("screen.intent.tripleClick");
    case "right_click":
      return t("screen.intent.rightClick");
    case "move":
      return t("screen.intent.move");
    case "drag":
      return t("screen.intent.drag");
    case "mouse_down":
      return t("screen.intent.mouseDown");
    case "mouse_up":
      return t("screen.intent.mouseUp");
    case "type":
      return t("screen.intent.type");
    case "secret":
      return t("screen.intent.secret");
    case "key":
      return t("screen.intent.key");
    case "scroll":
      return t("screen.intent.scroll");
    case "cursor":
      return t("screen.intent.cursor");
    case "wait":
      return t("screen.intent.wait");
    case "screenshot":
      return t("screen.intent.screenshot");
    default:
      return t("screen.intent.unknown");
  }
}

// The display pixel a picture coordinate names. The Bot's picture is fit to
// `PICTURE_MAX_EDGE` on its longest side, so a larger display scales the point
// back from that picture; both axes round and clamp to the display's last
// pixel, as the Computer's own input mapping does.
function displayPointFor(
  point: { x: number; y: number },
  size: ScreenSize,
): { x: number; y: number } | null {
  if (size.width <= 0 || size.height <= 0) return null;
  if (!Number.isFinite(point.x) || !Number.isFinite(point.y)) return null;
  const longest = Math.max(size.width, size.height);
  const scale = longest > PICTURE_MAX_EDGE ? PICTURE_MAX_EDGE / longest : 1;
  const pictureWidth = Math.max(1, Math.round(size.width * scale));
  const pictureHeight = Math.max(1, Math.round(size.height * scale));
  const x = Math.round((Math.max(0, point.x) * size.width) / pictureWidth);
  const y = Math.round((Math.max(0, point.y) * size.height) / pictureHeight);
  return {
    x: Math.min(x, size.width - 1),
    y: Math.min(y, size.height - 1),
  };
}

// The Screen workbench's process rows. createProcessList already owns the one
// watchProcessChanges subscription for this Commands object, so the panel only
// hands it the Computer and mirrors the rows for the Processes tab.
function ScreenProcessList(props: {
  commands: Commands;
  computer: string;
  onItems: (items: ProcessSessionItem[]) => void;
  onRefresh: (refresh: (() => void) | null) => void;
}) {
  const list = createProcessList(props.commands, () => ({ computer: props.computer }));
  createEffect(
    () => list.items(),
    (items) => {
      props.onItems(items);
    },
  );
  createEffect(
    () => list.refresh,
    (refresh) => {
      props.onRefresh(refresh);
    },
  );
  onCleanup(() => {
    props.onRefresh(null);
    props.onItems([]);
  });
  return null;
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
  let vaultKeyboardWasOpen = false;
  let landscapeQuery: MediaQueryList | null = null;
  let syncLandscape: (() => void) | null = null;
  // The edge scroll strip's pointer drag and wheel accumulator.
  let edgeScrollPointer: number | null = null;
  let edgeScrollTarget: HTMLElement | null = null;
  let edgeScrollLastY = 0;
  let edgeScrollAccum = 0;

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
  // Typing, pasting, and the key row all need a live, writable screen whose
  // Space and Computer accept text.
  const controllingText = () =>
    state() === "live" && controlled() && !readOnly() && capabilities().text;
  const showKeyboardButton = () => controllingText() && inputMode() === "touch";
  const showKeys = () => showKeyboardButton() && keyboardOpen();
  const showDesktopKeys = () => controllingText() && inputMode() === "mouse";
  const touchActive = () => inputMode() === "touch";
  // A controlled phone, as opposed to a watched or read-only one.
  const controllingTouch = () =>
    inputMode() === "touch" && controlled() && !readOnly() && state() === "live";
  const showScrollToggle = () => controllingTouch() && touchMode() === "direct";
  const edgeScrollVisible = () => controllingTouch() && touchMode() === "direct";
  const overlayActive = () =>
    inputMode() === "touch" && controlled() && !readOnly() && state() === "live";
  // The saved login entries this panel can offer to fill, and whether the
  // Space and the entry list allow the Vault button at all. A Chat page reads
  // Vault entries on demand, so an open Screen asks for the list itself; the
  // parent's entries stay authoritative once they arrive.
  const [fetchedVault, setFetchedVault] = createSignal<VaultEntry[]>([]);
  const allVaultEntries = createMemo(() => {
    const byEntry = new Map<string, VaultEntry>();
    for (const entry of fetchedVault()) byEntry.set(entry.entry, entry);
    for (const entry of props.vaultEntries ?? []) byEntry.set(entry.entry, entry);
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
    if (state() !== "live" || controlled() || readOnly()) return null;
    const runs = props.activities?.length
      ? props.activities
      : props.activity
        ? [props.activity]
        : [];
    return latestScreenIntent(runs, props.computer?.id ?? null);
  });
  const visibleIntent = () => {
    const current = watchingIntent();
    if (!current || workbenchView() !== "screen") return null;
    return current;
  };
  const modifierState = (keysym: number) =>
    modifiers().find((modifier) => modifier.keysym === keysym);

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

  // The legacy low ceiling of the 16:10 placeholder; the actual ratio is set
  // inline once the display reports its own pixels.
  const cardViewportStyle = () => {
    const size = display();
    if (!size || props.immersive || expanded()) return undefined;
    const ratio = size.width / size.height;
    return {
      "aspect-ratio": `${size.width} / ${size.height}`,
      "max-width": `calc(min(60vh, 540px) * ${ratio})`,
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
        zoomAt: (factor, clientX, clientY) => {
          stopInertia();
          zoomPicture(factor, clientX, clientY, false);
        },
        panBy: (dx, dy) => {
          stopInertia();
          panPicture(dx, dy, false);
        },
        toggleZoom: togglePicture,
      },
      wheelX: () => capabilities().wheel_x,
      focusInput: () => textInput?.focus(),
      // The model reads these closures live: switching mode mid-gesture ends
      // that gesture without detaching the adapter and losing the text bridge.
      touchMode: () => touchMode(),
      scrollMode: () => scrollMode() && touchMode() === "direct",
      onCursor: (point) => setCursor(point),
      onLongPress: (progress) => setLongPress(progress),
      onRipple: (spot) => showRipple(spot),
      onPanEnd: (velocity) => beginInertia(velocity),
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
    setCursor(null);
    setLongPress(null);
    clearRipple();
    resetEdgeScroll();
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
  // the viewport and the picture is zoomed, the view follows it at a smooth
  // speed until the cursor leaves the band or the picture reaches its clamp.
  function stopEdgePan() {
    if (edgePanFrame !== null && typeof cancelAnimationFrame === "function") {
      cancelAnimationFrame(edgePanFrame);
    }
    edgePanFrame = null;
    edgePanLast = 0;
  }

  function edgePanWanted() {
    return (
      untrack(controlled) &&
      !untrack(readOnly) &&
      untrack(state) === "live" &&
      untrack(inputMode) === "touch" &&
      untrack(touchMode) === "trackpad" &&
      untrack(canPan)
    );
  }

  function startEdgePan() {
    if (edgePanFrame !== null || !edgePanWanted()) return;
    if (typeof requestAnimationFrame !== "function") return;
    edgePanLast = 0;
    edgePanFrame = requestAnimationFrame(stepEdgePan);
  }

  function stepEdgePan(now: number) {
    edgePanFrame = null;
    if (!edgePanWanted()) return;
    const elapsed = edgePanLast === 0 ? 16.6667 : Math.min(now - edgePanLast, 50);
    edgePanLast = now;
    const point = untrack(cursor);
    const room = untrack(frame);
    if (point && room.width > 0 && room.height > 0) {
      const current = untrack(view);
      // `edgePanVelocity` reports CSS pixels per second in the direction the
      // cursor pushes; `panBy` translates the picture the opposite way, so
      // the content under the cursor follows it.
      const velocity = edgePanVelocity(
        { x: current.x + point.x * current.scale, y: current.y + point.y * current.scale },
        room,
      );
      if (velocity.x !== 0 || velocity.y !== 0) {
        panPicture((-velocity.x * elapsed) / 1000, (-velocity.y * elapsed) / 1000, false);
      }
    }
    if (!edgePanWanted()) return;
    edgePanFrame = requestAnimationFrame(stepEdgePan);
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
  // scale and horizontal offset. The reveal is a programmatic transform, so
  // it settles with the stage's transition.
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
    setStageAnimate(true);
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
        setStageAnimate(true);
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
  // focus. An open overlay owns its own keys.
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
    (props.immersive ? backButton : closeButton)?.focus({ preventScroll: true });
  }

  function hideKeyboard() {
    lastModifierPress = null;
    textInput?.blur();
  }

  // Opens the Vault picker from the footer or the key row. The trigger and the
  // soft keyboard's state are remembered so closing returns focus where the
  // reader was.
  function openVaultPicker(trigger?: HTMLElement | null) {
    if (!untrack(vaultAvailable)) return;
    setKeysOpen(false);
    vaultTrigger =
      trigger ?? (document.activeElement instanceof HTMLElement ? document.activeElement : null);
    vaultKeyboardWasOpen = untrack(keyboardOpen);
    setVaultOpen(true);
  }

  function restoreVaultFocus() {
    const live = untrack(() => controlled() && !readOnly() && state() === "live");
    if (live && (inputMode() === "mouse" || vaultKeyboardWasOpen)) {
      textInput?.focus();
      return;
    }
    if (vaultTrigger?.isConnected) {
      vaultTrigger.focus({ preventScroll: true });
      return;
    }
    root?.querySelector<HTMLElement>("[data-vault-trigger]")?.focus({ preventScroll: true });
  }

  function closeVaultPicker() {
    if (!untrack(vaultOpen)) return;
    setVaultOpen(false);
    untrack(restoreVaultFocus);
  }

  // Picks a field: only the entry's name and the field's key are sent to the
  // Space, which unseals and injects the value server-side. The picker closes
  // straight away and the typing focus is restored.
  function pickVault(entry: VaultEntry, field: VaultFillField) {
    clearInputError();
    input?.flush();
    screen?.vaultFill(entry.name, field.key);
    closeVaultPicker();
  }

  function openDesktopKeys() {
    if (!untrack(showDesktopKeys)) return;
    setVaultOpen(false);
    setKeysOpen(true);
  }

  function closeDesktopKeys() {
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
  // with a 40px accumulator, so a slow drag still moves the remote page.
  function edgeScrollDown(event: PointerEvent) {
    if (edgeScrollPointer !== null) return;
    event.preventDefault();
    edgeScrollPointer = event.pointerId;
    edgeScrollTarget = event.currentTarget instanceof HTMLElement ? event.currentTarget : null;
    edgeScrollLastY = event.clientY;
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
    const dy = event.clientY - edgeScrollLastY;
    edgeScrollLastY = event.clientY;
    // Natural scrolling: a finger moving up scrolls the remote page down.
    edgeScrollAccum -= dy;
    const steps = Math.trunc(edgeScrollAccum / WHEEL_STEP);
    edgeScrollAccum -= steps * WHEEL_STEP;
    if (steps !== 0) sendEvent({ kind: "wheel", delta: steps });
  }

  function edgeScrollEnd(event: PointerEvent) {
    if (edgeScrollPointer !== event.pointerId) return;
    edgeScrollPointer = null;
    edgeScrollTarget = null;
    edgeScrollLastY = 0;
    edgeScrollAccum = 0;
    const target = event.currentTarget;
    if (target instanceof HTMLElement && typeof target.releasePointerCapture === "function") {
      try {
        target.releasePointerCapture(event.pointerId);
      } catch {
        // Capture already ended.
      }
    }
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
    setStageAnimate(animate);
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
    setStageAnimate(animate);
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
    userAdjustedView = true;
    setStageAnimate(animate);
    const next = panBy(view(), size, frame(), dx, dy);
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
    setStageAnimate(true);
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
    setStageAnimate(true);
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
      input?.detach();
      input = null;
      pointerMemory?.();
      pointerMemory = null;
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
    setStageAnimate(false);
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
  onCleanup(() => {
    vaultPanelAlive = false;
  });

  // The Vault button appears only once there is a login to fill. A Chat page
  // that has not read the Vault yet reports no entries, so read them when the
  // live Screen can fill, once, and never because of a secret value.
  const vaultFetchKey = createMemo(() => {
    if (
      vaultFetchStarted ||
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
            setStageAnimate(false);
            input?.flush();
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
            setStageAnimate(false);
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
        if (view !== "screen") setWorkbenchView("screen");
        return;
      }
      if (view === "processes" && !processes) setWorkbenchView("screen");
      else if (view === "files" && !files) setWorkbenchView("screen");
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
  // zoomed picture; fitting stops it like a mode switch does.
  createEffect(
    () =>
      controlled() &&
      !readOnly() &&
      state() === "live" &&
      inputMode() === "touch" &&
      touchMode() === "trackpad" &&
      canPan(),
    (active) => {
      if (!active) {
        stopEdgePan();
        return;
      }
      startEdgePan();
    },
  );

  // A picker whose button can no longer show (control ended, the capability
  // was withdrawn, or the entries changed) closes instead of floating over a
  // screen it cannot fill.
  createEffect(
    () => vaultAvailable(),
    (available) => {
      if (!available) untrack(closeVaultPicker);
    },
  );

  createEffect(
    () => showDesktopKeys(),
    (show) => {
      if (!show) untrack(closeDesktopKeys);
    },
  );

  // The desktop Keys popover holds its own focus and dismisses on Escape or a
  // press elsewhere; it never lets a key fall through to the desktop.
  createEffect(
    () => keysOpen(),
    (open) => {
      if (!open) return;
      const pop = () => root?.querySelector<HTMLElement>(".screen__keys-pop");
      const buttons = () => [...(pop()?.querySelectorAll<HTMLButtonElement>("button") ?? [])];
      buttons()[0]?.focus({ preventScroll: true });
      const onPointerDown = (event: PointerEvent) => {
        const target = event.target;
        if (!(target instanceof Element)) return;
        if (pop()?.contains(target) === true) return;
        if (target.closest("[data-keys-trigger]") !== null) return;
        event.preventDefault();
        event.stopPropagation();
        closeDesktopKeys();
      };
      const onKeyDown = (event: KeyboardEvent) => {
        if (event.key === "Escape") {
          event.preventDefault();
          event.stopPropagation();
          closeDesktopKeys();
          return;
        }
        if (event.key !== "Tab") return;
        const list = buttons();
        const first = list[0];
        const last = list[list.length - 1];
        if (!first || !last) return;
        const active = document.activeElement;
        const inside = pop()?.contains(active) === true;
        if (event.shiftKey && (active === first || !inside)) {
          event.preventDefault();
          last.focus();
        } else if (!event.shiftKey && (active === last || !inside)) {
          event.preventDefault();
          first.focus();
        }
      };
      window.addEventListener("pointerdown", onPointerDown, true);
      window.addEventListener("keydown", onKeyDown, true);
      return () => {
        window.removeEventListener("pointerdown", onPointerDown, true);
        window.removeEventListener("keydown", onKeyDown, true);
      };
    },
  );

  // A soft keyboard in landscape reopens the chrome so the key row is usable.
  createEffect(
    () => keyboardOpen() && landscape(),
    (reopen) => {
      if (reopen) setChromeCollapsed(false);
    },
  );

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
        setLandscape(query.matches);
        if (!query.matches) setChromeCollapsed(false);
      };
      syncLandscape();
      query.addEventListener?.("change", syncLandscape);
    }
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

  function modifierKey(keysym: number, label: () => string, refocus = true) {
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
        onClick={(event) => pressModifier(keysym, event, refocus)}
        onDblClick={() => {
          lastModifierPress = null;
          textInput?.lockModifier(keysym);
          if (refocus) refocusInput();
        }}
      >
        {label()}
      </button>
    );
  }

  // The extended key buttons: the phone's accessory row and the desktop Keys
  // popover share them. The accessory row adds the way back to the picture;
  // the popover refocuses the bridge only once it closes.
  function keyButtons(accessory: boolean, includeVault: boolean) {
    const refocus = accessory;
    return (
      <>
        <button
          class="screen__key"
          type="button"
          aria-label={t("screen.key.escape")}
          title={t("screen.key.escape")}
          onPointerDown={keepKeyFocus}
          onMouseDown={keepKeyFocus}
          onClick={() => tapKey(ESCAPE_KEY, refocus)}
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
          onClick={() => tapKey(TAB_KEY, refocus)}
        >
          {t("screen.key.tab")}
        </button>
        {modifierKey(CTRL_KEY, () => t("screen.key.ctrl"), refocus)}
        {modifierKey(ALT_KEY, () => t("screen.key.alt"), refocus)}
        <Show when={capabilities().os === "macos"}>
          {modifierKey(CMD_KEY, () => t("screen.key.cmd"), refocus)}
        </Show>
        <button
          class="screen__key"
          type="button"
          aria-label={t("screen.key.left")}
          title={t("screen.key.left")}
          onPointerDown={keepKeyFocus}
          onMouseDown={keepKeyFocus}
          onClick={() => tapKey(LEFT_KEY, refocus)}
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
          onClick={() => tapKey(UP_KEY, refocus)}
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
          onClick={() => tapKey(DOWN_KEY, refocus)}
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
          onClick={() => tapKey(RIGHT_KEY, refocus)}
        >
          →
        </button>
        <button
          class="screen__key screen__key--paste"
          type="button"
          aria-label={t("screen.paste")}
          title={t("screen.paste")}
          onClick={() => pasteToScreen(refocus)}
          onPointerDown={keepKeyFocus}
          onMouseDown={keepKeyFocus}
        >
          {t("screen.paste")}
        </button>
        <Show when={includeVault && vaultAvailable()}>
          <button
            class="screen__key screen__vault-key"
            type="button"
            data-vault-trigger
            aria-label={t("screen.vault")}
            title={t("screen.vault")}
            onClick={(event) => {
              if (vaultOpen()) closeVaultPicker();
              else openVaultPicker(event.currentTarget);
            }}
            onPointerDown={keepKeyFocus}
            onMouseDown={keepKeyFocus}
          >
            <Icon name="key" size="sm" />
            <span>{t("screen.vault")}</span>
          </button>
        </Show>
        <Show when={accessory}>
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
        </Show>
      </>
    );
  }

  function zoomOutButton() {
    return (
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
    );
  }

  function zoomInButton() {
    return (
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
    );
  }

  // The zoom capsule: Fit toggles to 1:1; any other zoom returns to Fit, so
  // the same control resets a picture the reader zoomed by gesture.
  function fitButton() {
    const label = () =>
      atFit()
        ? t("screen.zoom100Aria")
        : atHundred()
          ? t("screen.fitAria")
          : t("screen.zoomAria", { percent: zoomPercent(view().scale) });
    return (
      <button
        class={atFit() ? "screen__fit screen__fit--on" : "screen__fit"}
        type="button"
        onClick={() => {
          toggleFitHundred();
          refocusInput();
        }}
        aria-label={label()}
        aria-pressed={atFit() ? "true" : "false"}
        title={atFit() ? t("screen.zoom100Aria") : t("screen.fitAria")}
        onPointerDown={keepKeyFocus}
        onMouseDown={keepKeyFocus}
      >
        {atFit() ? t("screen.fit") : `${zoomPercent(view().scale)}%`}
      </button>
    );
  }

  function pasteButton() {
    return (
      <button
        class="screen__tool screen__paste"
        type="button"
        onClick={() => pasteToScreen()}
        aria-label={t("screen.paste")}
        title={t("screen.paste")}
        onPointerDown={keepKeyFocus}
        onMouseDown={keepKeyFocus}
      >
        <Icon name="copy" size="sm" />
      </button>
    );
  }

  function vaultButton() {
    return (
      <button
        class="screen__tool screen__vault-btn"
        type="button"
        data-vault-trigger
        onClick={(event) => {
          if (vaultOpen()) closeVaultPicker();
          else openVaultPicker(event.currentTarget);
        }}
        aria-label={t("screen.vault")}
        title={t("screen.vault")}
        aria-haspopup="dialog"
        aria-expanded={vaultOpen() ? "true" : "false"}
        onPointerDown={keepKeyFocus}
        onMouseDown={keepKeyFocus}
      >
        <Icon name="key" size="sm" />
      </button>
    );
  }

  function keyboardButton() {
    return (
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
    );
  }

  function scrollButton() {
    return (
      <button
        class={
          scrollMode()
            ? "screen__tool screen__scroll screen__scroll--on"
            : "screen__tool screen__scroll"
        }
        type="button"
        onClick={toggleScrollMode}
        aria-label={t("screen.scrollMode")}
        title={t("screen.scrollMode")}
        aria-pressed={scrollMode() ? "true" : "false"}
        onPointerDown={keepKeyFocus}
        onMouseDown={keepKeyFocus}
      >
        <Icon name="scroll" size="sm" />
      </button>
    );
  }

  function modeSwitch() {
    return (
      <fieldset class="screen__mode" aria-label={t("screen.touch.mode")}>
        <button
          class={
            touchMode() === "direct" ? "screen__mode-btn screen__mode-btn--on" : "screen__mode-btn"
          }
          type="button"
          aria-label={t("screen.touch.direct")}
          title={t("screen.touch.direct")}
          aria-pressed={touchMode() === "direct" ? "true" : "false"}
          onClick={() => selectTouchMode("direct")}
          onPointerDown={keepKeyFocus}
          onMouseDown={keepKeyFocus}
        >
          <Icon name="pointer" size="sm" />
        </button>
        <button
          class={
            touchMode() === "trackpad"
              ? "screen__mode-btn screen__mode-btn--on"
              : "screen__mode-btn"
          }
          type="button"
          aria-label={t("screen.touch.trackpad")}
          title={t("screen.touch.trackpad")}
          aria-pressed={touchMode() === "trackpad" ? "true" : "false"}
          onClick={() => selectTouchMode("trackpad")}
          onPointerDown={keepKeyFocus}
          onMouseDown={keepKeyFocus}
        >
          <Icon name="trackpad" size="sm" />
        </button>
      </fieldset>
    );
  }

  function expandButton() {
    return (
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
    );
  }

  return (
    // biome-ignore lint/a11y/useAriaPropsSupportedByRole: a room and an expanded card are dialogs; the inline card is a region.
    <section
      ref={root}
      class={`screen${props.immersive ? " screen--room" : ""}${expanded() ? " screen--expanded" : ""}${landscape() ? " screen--compact" : ""}${landscape() && chromeCollapsed() ? " screen--chrome-collapsed" : ""}`}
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
            title={!readOnly() && controlled() ? t("screen.control.youHint") : undefined}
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
        <Show when={hasWorkbench()}>
          <button
            class={
              workbenchOpen()
                ? "icon-btn screen__workbench-toggle screen__workbench-toggle--on"
                : "icon-btn screen__workbench-toggle"
            }
            type="button"
            ref={workbenchTrigger}
            aria-label={workbenchOpen() ? t("screen.workbench.close") : t("screen.workbench.open")}
            title={workbenchOpen() ? t("screen.workbench.close") : t("screen.workbench.open")}
            aria-expanded={workbenchOpen() ? "true" : "false"}
            aria-controls={workbenchId}
            onClick={toggleWorkbench}
          >
            <Icon name="columns" size="sm" />
          </button>
        </Show>
        <Show when={landscape()}>
          <button
            class="icon-btn screen__chrome-toggle"
            type="button"
            aria-label={t("screen.chrome.hide")}
            title={t("screen.chrome.hide")}
            aria-expanded="true"
            onClick={collapseChrome}
          >
            <Icon name="chevron-up" size="sm" />
          </button>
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
        <Show when={overlayActive()}>
          <Show when={touchMode() === "trackpad" ? cursor() : null}>
            {(point) => (
              <svg
                class="screen__cursor"
                viewBox="0 0 24 24"
                aria-hidden="true"
                style={{ transform: `${overlayPoint(point())} translate(-4px, -3px)` }}
              >
                <path
                  d="M5.8 3.8 19 12.6l-5.9 1.1-3 5.9Z"
                  fill="#ffffff"
                  stroke="#000000"
                  stroke-width="1.5"
                  stroke-linejoin="round"
                />
              </svg>
            )}
          </Show>
          <Show when={ripple()}>
            {(spot) => (
              <span
                class="screen__ripple"
                aria-hidden="true"
                style={{ transform: overlayPoint(spot()) }}
              >
                <span
                  class={
                    spot().kind === "right"
                      ? "screen__ripple-ring screen__ripple-ring--right"
                      : "screen__ripple-ring"
                  }
                />
              </span>
            )}
          </Show>
          <Show when={longPress()}>
            {(press) => (
              <span
                class="screen__longpress"
                aria-hidden="true"
                style={{ transform: overlayPoint(press()) }}
              >
                <svg viewBox="0 0 44 44" aria-hidden="true">
                  <circle class="screen__longpress-track" cx="22" cy="22" r={LONG_PRESS_RADIUS} />
                  <circle
                    class="screen__longpress-bar"
                    cx="22"
                    cy="22"
                    r={LONG_PRESS_RADIUS}
                    stroke-dasharray={`${LONG_PRESS_CIRCUMFERENCE}`}
                    stroke-dashoffset={`${LONG_PRESS_CIRCUMFERENCE * (1 - Math.min(Math.max(press().progress, 0), 1))}`}
                  />
                </svg>
              </span>
            )}
          </Show>
        </Show>
        <Show when={edgeScrollVisible()}>
          <button
            class="screen__edge-scroll"
            type="button"
            aria-label={t("screen.edgeScroll")}
            title={t("screen.edgeScroll")}
            onPointerDown={edgeScrollDown}
            onPointerMove={edgeScrollMove}
            onPointerUp={edgeScrollEnd}
            onPointerCancel={edgeScrollEnd}
            onKeyDown={edgeScrollKeyDown}
          />
        </Show>
        <Show when={visibleIntent()}>
          {(intent) => (
            <div class="screen__intent" role="status">
              {intentLabel(intent().kind)}
            </div>
          )}
        </Show>
        <Show when={intentRing()}>
          {(spot) => (
            <span
              class="screen__intent-spot"
              aria-hidden="true"
              style={{ transform: overlayPoint(spot()) }}
            >
              <span class="screen__intent-ring" />
            </span>
          )}
        </Show>
        <Show when={workbenchOpen()}>
          <section
            class="screen__workbench"
            id={workbenchId}
            aria-label={t("screen.workbench.title")}
          >
            <div class="screen__workbench-head">
              <SegmentedControl<WorkbenchView>
                class="screen__workbench-tabs"
                label={t("screen.workbench.title")}
                value={workbenchView()}
                items={workbenchItems()}
                onChange={selectWorkbenchView}
              />
            </div>
            <div class="screen__workbench-body">
              <Show
                when={
                  workbenchView() === "processes" && processesAvailable()
                    ? props.commands
                    : undefined
                }
              >
                {(commands) => (
                  <BackgroundProcessSection
                    items={processItems()}
                    commands={commands()}
                    onChanged={refreshProcesses}
                  />
                )}
              </Show>
              <Show when={workbenchView() === "files" && filesAvailable()}>
                <ComputerFiles files={props.files} />
              </Show>
            </div>
          </section>
        </Show>
        <Show when={state() !== "live"}>
          <div class="screen__overlay">
            <p class="screen__note" role="status">
              <Show when={state() === "starting"}>
                <span class="screen__pulse" aria-hidden="true" />
              </Show>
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
        <Show when={takeoverNotice()}>
          <div class="screen__takeover" role="status">
            {t("screen.takeoverNotice")}
          </div>
        </Show>
        <Show when={landscape() && chromeCollapsed()}>
          <button
            class="screen__handle"
            type="button"
            aria-label={t("screen.chrome.show")}
            title={t("screen.chrome.show")}
            aria-expanded="false"
            onClick={expandChrome}
          >
            <Icon name="chevron-left" size="sm" />
          </button>
        </Show>
      </div>
      <Show when={state() === "live" && error()}>
        <p class="screen__note screen__note--error" role="alert">
          <Icon name="alert" size="sm" />
          <span>{error()}</span>
        </p>
      </Show>
      <Show when={state() === "live" && !workbenchOpen()}>
        <div class="screen__chrome">
          <Show
            when={showKeys()}
            fallback={
              <footer class={touchActive() ? "screen__foot screen__foot--touch" : "screen__foot"}>
                <Show
                  when={touchActive()}
                  fallback={
                    <div class="screen__tools" role="toolbar" aria-label={t("screen.tools")}>
                      <Show when={controllingText()}>
                        {pasteButton()}
                        <button
                          class="screen__tool screen__keys-btn"
                          type="button"
                          data-keys-trigger
                          aria-label={t("screen.keys.show")}
                          title={t("screen.keys.show")}
                          aria-haspopup="dialog"
                          aria-expanded={keysOpen() ? "true" : "false"}
                          onClick={() => {
                            if (keysOpen()) closeDesktopKeys();
                            else openDesktopKeys();
                          }}
                          onPointerDown={keepKeyFocus}
                          onMouseDown={keepKeyFocus}
                        >
                          <Icon name="keyboard" size="sm" />
                        </button>
                      </Show>
                      <Show when={vaultAvailable()}>{vaultButton()}</Show>
                      <span class="screen__spacer" />
                      {zoomOutButton()}
                      {fitButton()}
                      {zoomInButton()}
                      <Show when={!props.immersive}>{expandButton()}</Show>
                    </div>
                  }
                >
                  <Show
                    when={controllingTouch()}
                    fallback={
                      <div
                        class="screen__tools screen__tools--touch screen__tools--center"
                        role="toolbar"
                        aria-label={t("screen.tools")}
                      >
                        {zoomOutButton()}
                        {fitButton()}
                        {zoomInButton()}
                      </div>
                    }
                  >
                    <div
                      class="screen__tools screen__tools--touch"
                      role="toolbar"
                      aria-label={t("screen.tools")}
                    >
                      {modeSwitch()}
                      <Show when={showScrollToggle()}>{scrollButton()}</Show>
                      <Show when={showKeyboardButton()}>{keyboardButton()}</Show>
                      <Show when={controllingText()}>{pasteButton()}</Show>
                      <Show when={vaultAvailable()}>{vaultButton()}</Show>
                      <span class="screen__spacer" />
                      {fitButton()}
                    </div>
                  </Show>
                </Show>
              </footer>
            }
          >
            <div class="screen__keys" role="toolbar" aria-label={t("screen.keys")}>
              {keyButtons(true, true)}
            </div>
          </Show>
          <Show when={vaultOpen()}>
            <ScreenVaultPicker
              entries={fillEntries()}
              onPick={pickVault}
              onClose={closeVaultPicker}
              isTrigger={(target) => target.closest("[data-vault-trigger]") !== null}
            />
          </Show>
          <Show when={keysOpen()}>
            <div class="screen__pop screen__keys-pop" role="dialog" aria-label={t("screen.keys")}>
              <p class="screen__pop-title">{t("screen.keys.show")}</p>
              <div class="screen__keypad" role="toolbar" aria-label={t("screen.keys")}>
                {keyButtons(false, false)}
              </div>
            </div>
          </Show>
        </div>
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
