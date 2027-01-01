// What the desktop shell hands a page about Spaces.
//
// The shell shows two kinds of page. A trusted `neha:` page (the launcher and
// the picker) can read the Space list and change it. A Space page gets only its
// own label and a count of the waits in the other Spaces, never the list. It can
// also open its deployment's Your Spaces page. The two shapes never meet in one
// window, so `window.nehaDesktop` is one of them and a page narrows it with `in`.

import type { Locale } from "@/shared/i18n";
import type {
  CompanionCommand,
  CompanionSettings,
  CompanionSettingsPatch,
  CompanionSettingsSave,
  CompanionSnapshotPayload,
} from "./companion";

// What the desktop shell remembers about the reader's language, time zone,
// and theme. `null` means "follow the device" for language and time zone;
// `"system"` means "follow the device" for theme. Older shells omit `theme`.
export interface DesktopPreferences {
  locale: Locale | null;
  timeZone: string | null;
  theme?: "system" | "light" | "dark";
  systemLocale: Locale;
  systemTimeZone: string | null;
}

// One Space as the picker and the launcher list it.
export interface SpaceEntry {
  // What a Space is called to the shell: a remote Space's origin, or "local".
  key: string;
  // The name the User reads: their own label, or the host.
  label: string;
  host: string;
  kind: "local" | "remote";
  // Whether this is the Space the window shows.
  active: boolean;
  // How many approvals and credential requests wait in that Space.
  waiting: number;
  online: boolean;
  // Whether this machine is the Space's Local Computer: true for the bundled
  // Local Space, and for a remote Space this machine was added to. A shell from
  // before the badge omits the field.
  thisComputer?: boolean;
  // Whether the Local Computer on this machine is online for the Space. It
  // only means something beside `thisComputer`; an older shell omits it.
  computerOnline?: boolean;
}

export interface SpaceListAnswer {
  spaces: SpaceEntry[];
  // The key the shell opened last, so the launcher can tell a first run.
  last: string | null;
}

/** Non-sensitive values a localized refusal or warning may interpolate. */
export type DesktopMessageParams = Record<string, string | number>;

export interface BridgeResult {
  ok: boolean;
  // Kept for older renderers and diagnostics; a page never shows it raw. New
  // shells also send a stable `code` for the refusal it describes.
  message?: string;
  // Stable slug naming a known refusal; an older shell omits it.
  code?: string;
  // Values the code's localized copy interpolates, such as a port.
  params?: DesktopMessageParams;
  /** The Space answers on the web, so the browser is finishing the sign-in. */
  waiting?: boolean;
  /** The deployment root that browser page belongs to. */
  host?: string;
}

/** How a browser sign-in a launcher is waiting on ended. */
export interface RemoteLoginOutcome {
  status: "idle" | "approved" | "denied" | "expired" | "failed" | "cancelled";
  message?: string;
}

/** How phones reach this Local Space: through a Neha relay, or through the
 *  User's own HTTPS proxy or Tailscale Serve. */
export type RemoteAccessMode = "relay" | "proxy";

/** What the shell reports about the Local Space's connection to its relay. */
export type RelayStatus = "connecting" | "connected" | "disconnected" | "auth_failed";

/** How the relay's public address answered the shell's health probe. */
export type RelayProbeStatus = "probing" | "ok" | "failed";

/** Why the relay's public address did not answer; never carries the address. */
export type RelayProbeReason = "tls" | "host" | "timeout" | "unreachable";

/** Remote Access as the launcher edits it. A relay config names the relay
 *  origin and may carry a write-only invite token only when the User entered a
 *  new one; a proxy config names the external HTTPS origin its proxy serves. */
export interface RemoteAccessConfig {
  enabled: boolean;
  mode: RemoteAccessMode;
  // Direct access is the Local Space's default capability. A shell from before
  // direct access omits the field; a missing value means on.
  direct?: boolean;
  // The self-hosted relay direct access dials, as an https origin. Optional:
  // with none, direct access uses local network and Tailscale addresses only.
  directRelayUrl?: string;
  // The fingerprint of the certificate authority that relay uses when it is
  // the User's own: 64 hexadecimal digits, saved in lower case. It applies
  // only beside a `directRelayUrl`; clearing that address clears it too.
  directCaSha256?: string;
  // Canonical https origin without a trailing slash, or "" when not relay mode.
  relayUrl: string;
  externalOrigin: string;
  port: number;
  // Optional on save: omitting it keeps the saved local keep-awake tier.
  preventSleep?: boolean;
  trustedProxies: string;
  // Write-only: sent only when the User entered a new invite token. Never
  // returned in a view or echoed back to the page.
  relayToken?: string;
  // Write-only: asks the shell to remove the saved invite token. Never
  // returned in a view. A save that would leave relay mode enabled without a
  // token is refused by the shell, so the page disables it in the same save.
  clearRelayToken?: boolean;
}

/** Remote Access as the shell has it now, with the state only the shell knows. */
export interface RemoteAccessView
  extends Omit<RemoteAccessConfig, "relayToken" | "clearRelayToken" | "preventSleep"> {
  // The saved local keep-awake tier, mirrored from the desktop power block.
  preventSleep: boolean;
  // The loopback origin the Local Space answers on, when it is running.
  localOrigin: string | null;
  // Whether the Local Space behind Remote Access is running.
  running: boolean;
  // Whether closing the window stops the Local Space. A shell that keeps the
  // Space running without a window omits the field or sends false.
  quitOnClose?: boolean;
  // Whether an invite token is already saved for the relay; the token itself
  // never crosses the bridge back to the page.
  hasRelayToken: boolean;
  // The Local Space's live relay state, null unless relay mode is enabled and
  // the Local Space is running.
  relayStatus: RelayStatus | null;
  // The external origin the relay assigned while connected.
  relayOrigin: string | null;
  // The health probe's round-trip time once connected.
  relayLatencyMs: number | null;
  // The shell's 15-second health probe of the relay's public address once
  // connected. Older shells omit both fields; a missing status means the
  // address was usable (the legacy behavior).
  relayProbeStatus?: RelayProbeStatus | null;
  relayProbeReason?: RelayProbeReason | null;
}

/** The device-local desktop power switches and their live state. */
export interface DesktopPowerView {
  keepAwake: boolean;
  preventAutoLock: boolean;
  onAc: boolean;
  keepAwakeActive: boolean;
  preventAutoLockActive: boolean;
  batteryPaused: boolean;
}

export interface DesktopPowerPatch {
  keepAwake?: boolean;
  preventAutoLock?: boolean;
}

export type DesktopPowerSave =
  { ok: true; view: DesktopPowerView } | { ok: false; code?: string; message?: string };

/** Why a Remote Access probe did not reach the Local Space. */
export type RemoteAccessTest =
  | { ok: true; latencyMs: number }
  | { ok: false; reason: "invalid" | "tls" | "host" | "timeout" | "unreachable" };

/** The saved Remote Access configuration, or the shell's refusal to save it. */
export type RemoteAccessSave =
  | {
      ok: true;
      view: RemoteAccessView;
      // The settings were saved, but the Local Space did not come back; the
      // same draft may be submitted again to retry the start.
      warning?: string;
      // Stable slug naming a saved-but-not-started warning; an older shell
      // omits it and the page shows its localized fallback.
      warningCode?: string;
      warningParams?: DesktopMessageParams;
    }
  | {
      ok: false;
      // Kept for older renderers and diagnostics; a page never shows it raw.
      message: string;
      code?: string;
      params?: DesktopMessageParams;
    };

/** The shell's answer to opening the phone pairing dialog. */
export interface PhonePairingResult {
  ok: boolean;
  // Kept for older renderers and diagnostics; a page never shows it raw.
  message?: string;
  code?: string;
  params?: DesktopMessageParams;
}

export interface SpacesPanelLayout {
  x: number;
  y: number;
  width: number;
  height: number;
}

/** Whether the Local Space can open, and the pre-update backup recovery offers. */
export interface LocalRecoveryView {
  refused: boolean;
  backupAvailable: boolean;
  backupTimeIso?: string;
  backupFromVersion?: string;
  // The Space list from the same backup is restored too so both stay in step.
  hostRestore?: boolean;
  // The Host database is missing and this backup cannot restore it.
  hostBackupMissing?: boolean;
  restoring: boolean;
  // Stable code for the last recovery attempt; never a raw path or reason.
  error?: string;
}

/** The shell's answer to a restore or retry request from the recovery page. */
export interface LocalRecoveryResult {
  ok: boolean;
  code?: string;
}

/** The backup and scope the recovery page showed before asking to restore. */
export interface LocalRecoveryConfirmation {
  hostRestore: boolean;
  backupTimeIso?: string;
  backupFromVersion?: string;
}

// The list a trusted page reads and changes. It is the picker's whole surface,
// and the launcher's way to add a Space on first run.
export interface SpacesBridge {
  list(): Promise<SpaceListAnswer>;
  open(key: string): Promise<void>;
  add(url: string): Promise<BridgeResult>;
  remove(key: string): Promise<BridgeResult>;
  rename(key: string, label: string): Promise<BridgeResult>;
  /** Reads every recorded deployment root and folds new Spaces into this list. */
  sync(): Promise<BridgeResult & { changed?: boolean }>;
  // The deployment root this picker can open: the current Space's root first,
  // then a root the shell recorded. `null` when this app knows none.
  hostedRoot(): Promise<string | null>;
  // Opens that root in the shell's independent root view.
  openYourSpaces(): Promise<BridgeResult>;
  close(): void;
  // Calls back when a Space's waiting count changes, so an open picker reads
  // the list again instead of showing what it saw when it opened.
  onChanged(callback: () => void): () => void;
  // Calls back when the shell repositions the floating panel inside its
  // full-window transparent overlay (for example on window resize).
  onLayout?(callback: (layout: SpacesPanelLayout) => void): () => void;
}

// The trusted page's half of the shell: start a Space here, or connect one by
// address. `connectRemote` opens the Space it adds. `chooseLocal` starts the
// Local Space and pairs this machine as its Local Computer.
export interface LauncherBridge {
  chooseLocal(): Promise<BridgeResult>;
  connectRemote(url: string): Promise<BridgeResult>;
  // A remote Space that needs a sign-in opens the browser. The launcher waits
  // for that approval; an older shell omits both methods.
  waitRemoteLogin?(): Promise<RemoteLoginOutcome>;
  cancelRemoteLogin?(): Promise<RemoteLoginOutcome>;
  // The trusted load-error page's two exits. An older shell omits both.
  errorRetry?(): Promise<BridgeResult>;
  errorOpenLauncher?(): Promise<BridgeResult>;
  // The trusted Local Space recovery page. A shell from before recovery
  // omits all three; the page then offers only the exits it has.
  localRecoveryState?(): Promise<LocalRecoveryView | null>;
  localRecoveryRestore?(confirmation: LocalRecoveryConfirmation): Promise<LocalRecoveryResult>;
  localRecoveryOpenLogs?(): Promise<BridgeResult>;
  // Remote Access is the shell's own Local Space setting. A shell from before
  // it existed omits these methods, and the launcher hides the section.
  remoteAccess?(): Promise<RemoteAccessView>;
  setRemoteAccess?(config: RemoteAccessConfig): Promise<RemoteAccessSave>;
  testRemoteAccess?(origin?: string): Promise<RemoteAccessTest>;
  // The shell broadcasts a changed view, such as the native menu's
  // "Turn off Remote Access", so an open launcher updates without a reload.
  // An older shell omits the method.
  onRemoteAccessChanged?(callback: (view: RemoteAccessView) => void): () => void;
  // Device-local power switches, readable and writable only from this trusted
  // launcher. An older shell omits all three methods.
  desktopPower?(): Promise<DesktopPowerView>;
  setDesktopPower?(patch: DesktopPowerPatch): Promise<DesktopPowerSave>;
  onDesktopPowerChanged?(callback: (view: DesktopPowerView) => void): () => void;
  // Opens the shell's phone pairing dialog from the relay-connected view. An
  // older shell omits the method.
  showPhonePairing?(): Promise<PhonePairingResult>;
  // Syncs the chosen interface language with the desktop shell's native menus
  // and tray. An older shell omits the method.
  setLocale?(locale: Locale | null, options?: { initial?: boolean }): Promise<unknown> | void;
  // The shell's saved preference, plus the system values it resolved. An older
  // shell omits these methods; a page then keeps using its own storage.
  getPreferences?(): Promise<DesktopPreferences | null>;
  setTimeZone?(timeZone: string | null): Promise<unknown> | void;
  setTheme?(theme: "system" | "light" | "dark"): Promise<unknown> | void;
  // The shell pushes the new preference to every open trusted page and Space
  // view, so a change made in one window reaches the others without a reload.
  onPreferencesChanged?(callback: (preferences: DesktopPreferences) => void): () => void;
  platform: string;
}

// Where a Space page's chip sits, in CSS pixels. The shell places the picker
// beside it.
export interface SpaceRect {
  x: number;
  y: number;
  width: number;
  height: number;
}

// A Space page's half of the shell: the picker over its chip, its own label,
// how many waits the other Spaces hold, and its deployment entry. The page
// never learns which other Spaces they are.
export interface DesktopNotification {
  // The Bot or Space the notice names.
  title: string;
  // What happened, with no work content.
  body: string;
  // The Conversation the notice opens.
  chat: string;
  // The Thread inside `chat` to open, when the notice targets a Thread.
  thread?: string | null;
  // The Message or Card to focus, when the shell knows one.
  message?: string | null;
}

export interface NotificationTarget {
  chat: string;
  thread?: string | null;
  message?: string | null;
}

export interface SpacePageBridge {
  // Whether this Space view is the Desktop shell's own bundled Local Space.
  // An older shell omits the field.
  isLocalSpace?: boolean;
  openSpaces(rect: SpaceRect, locale?: string): void;
  getSpaceLabel(): Promise<string>;
  // The paired Computer on this machine for this Space and candidate, if any.
  localComputerId?(candidateId?: string): Promise<string | null>;
  // Pairs this machine with the Space this page shows, after a native
  // confirmation. Resolves with only the one-use code; the renderer never sees
  // the pairing token or the polling secret. `cancelled` means the User declined
  // the confirmation. An older shell has no such method.
  pairLocalComputer?(): Promise<LocalComputerPairResult>;
  // The Local Space starts this machine's Local Computer from the page's own
  // signed-in session, so its retry needs no pairing code. An older shell has
  // no such method.
  retryLocalComputer?(): Promise<LocalComputerPairResult>;
  // Whether this machine's own Computer is paired AND online. A pairing record
  // on disk is not connectivity. An older shell has no such method.
  localComputerStatus?(): Promise<LocalComputerStatus>;
  // The native folder picker for a folder on this computer. Only the Local
  // Space and a Space paired to this machine can open a dialog; any other
  // Space resolves `null`. An older shell has no such method.
  pickLocalFolder?(): Promise<string | null>;
  // Opens this Space's own working directory on this computer, or one Bot's
  // folder inside it. The page names no path: the main process reads the saved
  // Workspace and validates the optional single folder name. An older shell
  // has no such method.
  openLocalWorkspace?(botFolder?: string): Promise<OpenLocalWorkspaceResult>;
  // Resolves a dropped File to its verified local folder path. The shell asks
  // Electron for the path and the main process confirms it is a directory; a
  // non-folder, a browser, or an older shell answers `null`.
  resolveDroppedFolderPath?(file: File): Promise<string | null>;
  // Resolves a dropped regular File to its verified local file path. Only an
  // active local or paired Space in the desktop shell answers a path; every
  // other case answers `null`.
  resolveDroppedFilePath?(file: File): Promise<string | null>;
  // Opens one File of this Space through the shell: the main process downloads
  // it with this page's session, then opens it or, for an executable kind,
  // reveals it in the file manager without running it. An older shell has no
  // such method.
  openSpaceFile?(fileId: string, fileName: string): Promise<OpenSpaceFileResult>;
  // Saves a copy of one File of this Space through a native save dialog.
  // `canceled` is the User dismissing the dialog, not a failure. An older
  // shell has no such method.
  saveSpaceFileAs?(fileId: string, fileName: string): Promise<SaveSpaceFileResult>;
  // Saves this Space's verified data and Files archive through a native save
  // dialog. `canceled` is the User dismissing the dialog, not a failure. An
  // older shell has no such method.
  saveSpaceExportAs?(fileName?: string): Promise<SaveSpaceExportResult>;
  // Saves one Chat or readable Group's Markdown export through a native save
  // dialog. `canceled` is the User dismissing the dialog, not a failure. An
  // older shell has no such method.
  saveChatExportAs?(chatId: string, fileName?: string): Promise<SaveSpaceExportResult>;
  // The shell's terminal pairing state. Connected means the pairing table, the
  // saved Space, and the daemon all succeeded; failed is retryable.
  onLocalComputerState?(callback: (payload: LocalComputerState) => void): () => void;
  // The clean deployment root the shell derives from this Space, or null when
  // this Space has no Your Spaces page.
  hostedRoot(): Promise<string | null>;
  // Opens that root in the shell's independent root view.
  openYourSpaces(): Promise<BridgeResult>;
  // The payload names how many waits the other Spaces hold; `label` rides along
  // when the shell changed the name this computer uses for the Space.
  onSpaceAttention(callback: (attention: { waiting: number; label?: string }) => void): () => void;
  // Shows one native notification from the shell. An older shell has none.
  notify?(notification: DesktopNotification): void;
  // Calls back when the User opens a notification, naming where it lands.
  onNotificationOpen?(callback: (target: NotificationTarget) => void): () => void;
  // The shell's "Connect phone…" menu entry. A signed-in Space opens Settings
  // at Account and the Connect phone dialog; an older shell has no such method.
  onOpenPhoneConnect?(callback: () => void): () => void;
  // An `neha://open?origin=...&action=add-computer` link asks this Space page
  // to open Settings at Computers -> Add; an older shell omits the method.
  onAddComputerRequest?(callback: () => void): () => void;
  // Opens the Local Space's Remote Access settings in the shell. Only the Local
  // Space's main frame receives it; an older shell omits the method.
  spaceOpenRemoteAccess?(): Promise<{ ok: boolean }>;
  // Syncs the chosen interface language with the desktop shell's native menus
  // and tray. An older shell omits the method.
  setLocale?(locale: Locale | null, options?: { initial?: boolean }): Promise<unknown> | void;
  // The shell's saved preference, plus the system values it resolved. An older
  // shell omits these methods; a page then keeps using its own storage.
  getPreferences?(): Promise<DesktopPreferences | null>;
  setTimeZone?(timeZone: string | null): Promise<unknown> | void;
  setTheme?(theme: "system" | "light" | "dark"): Promise<unknown> | void;
  // The shell pushes the new preference to every open trusted page and Space
  // view, so a change made in one window reaches the others without a reload.
  onPreferencesChanged?(callback: (preferences: DesktopPreferences) => void): () => void;
  // Desktop companion bridge: report Space Bots and reply updates, receive
  // relayed companion actions, and manage orb/shortcut settings in Preferences.
  reportCompanionSnapshot?(snapshot: CompanionSnapshotPayload): Promise<{ ok: boolean }>;
  onCompanionCommand?(callback: (command: CompanionCommand) => void): () => void;
  getCompanionSettings?(): Promise<CompanionSettings | null>;
  setCompanionSettings?(patch: CompanionSettingsPatch): Promise<CompanionSettingsSave>;
  onCompanionSettingsChanged?(callback: (settings: CompanionSettings) => void): () => void;
}

export interface LocalComputerPairResult {
  ok: boolean;
  code?: string;
  expiresIn?: number;
  cancelled?: boolean;
  message?: string;
  // A pairing was written before a later step failed; the saved token is still
  // usable, so the next attempt must reuse it.
  paired?: boolean;
  // A Hosted retry found no usable saved pairing or a rejected token, so the
  // page should re-pair instead of restarting an existing daemon.
  needsRePair?: boolean;
}

/** The shell's answer to opening a folder on this computer. */
export interface OpenLocalWorkspaceResult {
  ok: boolean;
  // The shell's redacted sentence when it could not open the folder.
  error?: string;
}

/** The shell's answer to opening a File of this Space. */
export interface OpenSpaceFileResult {
  ok: boolean;
  // The file kind is executable, so the shell showed it in the file manager
  // instead of running it.
  revealed?: boolean;
  error?: string;
}

/** The shell's answer to saving a copy of a File of this Space. */
export interface SaveSpaceFileResult {
  ok: boolean;
  // The User dismissed the save dialog; this is not a failure.
  canceled?: boolean;
  error?: string;
}

/** The shell's answer to exporting this Space's data and Files. */
export interface SaveSpaceExportResult {
  ok: boolean;
  // Where the shell wrote the archive, when the User chose a path.
  path?: string;
  // The User dismissed the save dialog; this is not a failure.
  canceled?: boolean;
  error?: string;
}

/** This machine's own Local Computer, as only the desktop shell knows it. */
export interface LocalComputerStatus {
  // A pairing record exists on this machine.
  paired: boolean;
  // The daemon is running and has reported the Space connection, not merely
  // that the shell spawned it.
  online: boolean;
  // The shell's controller phase: offline, starting, or online.
  phase: string;
  // The last redacted failure, kept for a page that opens after the attempt.
  message?: string | null;
}

export interface LocalComputerState {
  // A saved remote pairing can still be offline while the daemon starts.
  phase: "paired" | "connected" | "failed" | "cancelled";
  // Why the shell's transaction failed, in its own redacted words.
  message?: string | null;
}

export type DesktopBridge = LauncherBridge | SpacePageBridge;

declare global {
  interface Window {
    nehaDesktop?: DesktopBridge;
    nehaSpaces?: SpacesBridge;
  }
}

// The trusted page's bridge, when this window is one. The launcher and the
// picker hold a bridge that starts Spaces rather than one that describes the
// Space they show.
export function launcherBridge(): LauncherBridge | null {
  const bridge = window.nehaDesktop;
  return bridge && "chooseLocal" in bridge ? bridge : null;
}

// A Space page's bridge, when this window is one.
export function spacePageBridge(): SpacePageBridge | null {
  const bridge = window.nehaDesktop;
  return bridge && "openSpaces" in bridge ? bridge : null;
}

// Whether this page is the Desktop shell's own bundled Local Space view. The
// shell declares that explicitly on its bridge; a remote Space or a standalone
// browser tab has no such flag.
export function localSpacePage(): boolean {
  return spacePageBridge()?.isLocalSpace === true;
}

// The Local Computer this desktop shell paired, without letting a Space page
// read the pairing itself. A browser has no shell and therefore no local id.
export async function localComputerId(candidateId?: string): Promise<string | null | undefined> {
  const bridge = spacePageBridge();
  if (!bridge) return null;
  // An older Electron shell still has a Space bridge but cannot answer this
  // question. Treat that as unknown, not as proof that this is a browser.
  if (!bridge.localComputerId) return undefined;
  try {
    return await bridge.localComputerId(candidateId);
  } catch {
    // An unknown shell answer must not turn into permission to mirror this
    // machine's own screen back to itself.
    return undefined;
  }
}

// Opens this Space's working directory, or one Bot's folder inside it, when the
// desktop shell offers that. A browser and an older shell answer `{ ok: false }`
// without naming a path, and a failing IPC call never rejects the caller's
// event handler.
export async function openLocalWorkspaceOnThisComputer(
  botFolder?: string,
): Promise<OpenLocalWorkspaceResult> {
  const bridge = spacePageBridge();
  const open = bridge?.openLocalWorkspace;
  if (!bridge || typeof open !== "function") return { ok: false };
  try {
    const answer: unknown =
      botFolder === undefined ? await open.call(bridge) : await open.call(bridge, botFolder);
    if (!answer || typeof answer !== "object") return { ok: false };
    const { ok, error } = answer as { ok?: unknown; error?: unknown };
    return {
      ok: ok === true,
      ...(typeof error === "string" && error !== "" ? { error } : {}),
    };
  } catch {
    return { ok: false };
  }
}

// The verified local folder path of a dropped File. Only the shell can turn a
// File into a path, so a browser and an older shell answer `null`.
export async function resolveDroppedFolderPath(file: File): Promise<string | null> {
  const bridge = spacePageBridge();
  const resolve = bridge?.resolveDroppedFolderPath;
  if (!bridge || typeof resolve !== "function") return null;
  try {
    const path: unknown = await resolve.call(bridge, file);
    return typeof path === "string" && path !== "" ? path : null;
  } catch {
    return null;
  }
}

export async function resolveDroppedFilePath(file: File): Promise<string | null> {
  const bridge = spacePageBridge();
  const resolve = bridge?.resolveDroppedFilePath;
  if (!bridge || typeof resolve !== "function") return null;
  try {
    const path: unknown = await resolve.call(bridge, file);
    return typeof path === "string" && path !== "" ? path : null;
  } catch {
    return null;
  }
}

// Opens one File of this Space in the desktop shell. A browser and an older
// shell answer `{ ok: false }`, so a caller can keep its download link.
export async function openSpaceFileInDesktop(
  fileId: string,
  fileName: string,
): Promise<OpenSpaceFileResult> {
  const bridge = spacePageBridge();
  const open = bridge?.openSpaceFile;
  if (!bridge || typeof open !== "function") return { ok: false };
  try {
    const answer: unknown = await open.call(bridge, fileId, fileName);
    if (!answer || typeof answer !== "object") return { ok: false };
    const { ok, revealed, error } = answer as {
      ok?: unknown;
      revealed?: unknown;
      error?: unknown;
    };
    return {
      ok: ok === true,
      ...(revealed === true ? { revealed: true } : {}),
      ...(typeof error === "string" && error !== "" ? { error } : {}),
    };
  } catch {
    return { ok: false };
  }
}

// Saves a copy of one File of this Space through the desktop shell's native
// save dialog. A browser and an older shell answer `{ ok: false }`.
export async function saveSpaceFileAsInDesktop(
  fileId: string,
  fileName: string,
): Promise<SaveSpaceFileResult> {
  const bridge = spacePageBridge();
  const save = bridge?.saveSpaceFileAs;
  if (!bridge || typeof save !== "function") return { ok: false };
  try {
    const answer: unknown = await save.call(bridge, fileId, fileName);
    if (!answer || typeof answer !== "object") return { ok: false };
    const { ok, canceled, error } = answer as {
      ok?: unknown;
      canceled?: unknown;
      error?: unknown;
    };
    return {
      ok: ok === true,
      ...(canceled === true ? { canceled: true } : {}),
      ...(typeof error === "string" && error !== "" ? { error } : {}),
    };
  } catch {
    return { ok: false };
  }
}

/** The archive name the desktop save dialog proposes first. */
export const DEFAULT_SPACE_EXPORT_FILE_NAME = "neha-space-export.tar.gz";

// Exports this Space's data and Files through the desktop shell's native save
// dialog. A browser and an older shell answer `{ ok: false }`.
export async function saveSpaceExportAsInDesktop(
  fileName: string = DEFAULT_SPACE_EXPORT_FILE_NAME,
): Promise<SaveSpaceExportResult> {
  const bridge = spacePageBridge();
  const save = bridge?.saveSpaceExportAs;
  if (!bridge || typeof save !== "function") return { ok: false };
  try {
    const answer: unknown = await save.call(bridge, fileName);
    if (!answer || typeof answer !== "object") return { ok: false };
    const { ok, path, canceled, error } = answer as {
      ok?: unknown;
      path?: unknown;
      canceled?: unknown;
      error?: unknown;
    };
    return {
      ok: ok === true,
      ...(typeof path === "string" && path !== "" ? { path } : {}),
      ...(canceled === true ? { canceled: true } : {}),
      ...(typeof error === "string" && error !== "" ? { error } : {}),
    };
  } catch {
    return { ok: false };
  }
}

// Exports one Chat or readable Group as Markdown through the desktop shell's
// native save dialog. A browser and an older shell answer `{ ok: false }`.
export async function saveChatExportAsInDesktop(
  chatId: string,
  fileName: string = "neha-chat-export.md",
): Promise<SaveSpaceExportResult> {
  const bridge = spacePageBridge();
  const save = bridge?.saveChatExportAs;
  if (!bridge || typeof save !== "function") return { ok: false };
  try {
    const answer: unknown = await save.call(bridge, chatId, fileName);
    if (!answer || typeof answer !== "object") return { ok: false };
    const { ok, path, canceled, error } = answer as {
      ok?: unknown;
      path?: unknown;
      canceled?: unknown;
      error?: unknown;
    };
    return {
      ok: ok === true,
      ...(typeof path === "string" && path !== "" ? { path } : {}),
      ...(canceled === true ? { canceled: true } : {}),
      ...(typeof error === "string" && error !== "" ? { error } : {}),
    };
  } catch {
    return { ok: false };
  }
}

// The Space list, when the shell trusted this page with it.
export function spacesBridge(): SpacesBridge | null {
  return window.nehaSpaces ?? null;
}

// The one character a Space's mark carries: the first letter of its label, in
// the upper case the product uses for its marks.
export function spaceInitial(label: string): string {
  const first = label.trim().charAt(0);
  return first === "" ? "·" : first.toUpperCase();
}

/** One `neha-connect/1:` direct connect code, or null. */
const CONNECT_CODE = /^neha-connect\/1:[A-Za-z0-9_-]+$/;

// The code one mixed link's `#p2p=` fragment carries, or null. The code rides
// percent-encoded in the fragment because a URL never sends it to a server.
function linkConnectCode(hash: string): string | null {
  if (hash === "" || hash.length > 16 * 1024) return null;
  for (const part of hash.split("&")) {
    if (!part.startsWith("p2p=")) continue;
    let decoded: string;
    try {
      decoded = decodeURIComponent(part.slice(4));
    } catch {
      continue;
    }
    const code = decoded.trim();
    if (CONNECT_CODE.test(code)) return code;
  }
  return null;
}

// Whether a typed line can be added as a Space: an http(s) Space address, a
// direct connect code, or a link whose `#p2p=` fragment carries one. The shell
// owns which addresses it accepts; this rejects what can never be one before
// the page calls across.
export function validSpaceUrl(value: string): boolean {
  const trimmed = value.trim();
  if (trimmed === "" || trimmed.length > 16 * 1024) return false;
  if (CONNECT_CODE.test(trimmed)) return true;
  let url: URL;
  try {
    url = new URL(trimmed);
  } catch {
    return false;
  }
  if (url.username !== "" || url.password !== "") return false;
  if (url.protocol !== "https:" && url.protocol !== "http:") return false;
  if (url.hostname === "") return false;
  const hash = url.hash.startsWith("#") ? url.hash.slice(1) : url.hash;
  if (hash.split("&").some((part) => part.startsWith("p2p="))) {
    return linkConnectCode(hash) !== null;
  }
  return true;
}
