// The desktop shell's shared surface: the functions the domain modules call by
// name and the live state they read. The composition root fills every member
// before startup work runs, so the interface requires them; a function's
// declared parameters make `tsc` reject a ctx call with the wrong arguments,
// and an unknown name is not part of this interface.

/** The saved Space list, validated and normalized by `selection`. */
type SavedModel = import("./selection").Model;
/** A Computer controller as the Computer domain owns it. */
type ComputerController = import("./computer").ComputerController;
/** One in-flight pairing consent prompt. */
type PairingRequest = import("./computer").PairingRequest;
/** One in-flight Local Computer pairing transaction. */
type PairingSession = import("./computer").PairingSession;
/** The Local Space child process as the Local Space domain sees it. */
type SpaceChild = import("./local-space").SpaceChild;
/** One Space's live view and what the shell knows about it. */
type SpaceEntry = import("./windows").SpaceEntry;
/** One saved Computer pairing record from the CLI table. */
type PairingRecord = import("./local-computer").PairingRecord;
/** One Space view as Electron mounts it. */
type WebContentsView = import("electron").WebContentsView;
/** The desktop window Electron opens. */
type BrowserWindow = import("electron").BrowserWindow;
/** The main-process invoke event an IPC handler receives. */
type IpcMainInvokeEvent = import("electron").IpcMainInvokeEvent;
/** The native dialog options the shell fills in. */
type MessageBoxOptions = import("electron").MessageBoxOptions;
/** The native dialog answer the shell reads. */
type MessageBoxReturnValue = import("electron").MessageBoxReturnValue;
/** The live desktop updater the lifecycle owns. */
type DesktopUpdater = ReturnType<typeof import("./updater").createDesktopUpdater>;
/** The lightweight non-resident Space attention monitor. */
type SpaceMonitor = ReturnType<typeof import("./space-monitor").createSpaceMonitor>;
/** The configured desktop log (electron-log). */
type DesktopLog = ReturnType<typeof import("./logs").configure>;

/** One row a trusted Spaces list renders. */
export interface SpaceListEntry {
  key: string;
  label: string;
  host: string;
  kind: "local" | "remote";
  active: boolean;
  waiting: number;
  online: boolean;
  thisComputer: boolean;
  computerOnline: boolean;
}

/** A Local Space start the CLI refused because its saved store cannot open. */
export interface LocalSpaceRefusalState {
  spaceRefused: true;
  spaceId: string;
  reason: string;
  /** Stable code for the last recovery attempt; never shown to the renderer raw. */
  error?: string;
}

/** The sanitized recovery status a trusted page reads. */
export interface LocalRecoveryStatus {
  refused: boolean;
  backupAvailable: boolean;
  backupTimeIso?: string;
  backupFromVersion?: string;
  // The backup's Host database will also be restored so the Space list matches.
  hostRestore?: boolean;
  // The Host database is missing and this backup cannot restore it.
  hostBackupMissing?: boolean;
  restoring: boolean;
  // Stable refusal code for the last recovery attempt.
  error?: string;
}

/** The deployment facts `/api/host/config` reports when reachable. */
export interface HostConfig {
  address_mode?: string;
  deployment_mode?: string;
  initialized?: boolean;
  account?: unknown;
}

/** A Space's validated `/api/space/bootstrap` claim. */
export interface SpaceBootstrap {
  addressMode: "single_origin" | "subdomain";
  rootOrigin: string | null;
  customDomain?: true;
  deploymentMode?: "local" | "standalone" | "cluster";
}

/** This computer's saved language, time zone, and theme, plus the system values. */
export interface PreferencesView {
  locale: "en-US" | "zh-CN" | null;
  timeZone: string | null;
  theme: "system" | "light" | "dark";
  systemLocale: "en-US" | "zh-CN";
  systemTimeZone: string | null;
}

/** What the native menu and tray read to label Remote Access. */
export interface RemoteAccessStatus {
  enabled: boolean;
  mode: import("./selection").RemoteAccessMode;
  relayUrl: string;
  port: number;
  hasLocalSpace: boolean;
  relayStatus: string | null;
  relayProbeStatus: string | null;
}

/** The trusted launcher's Remote Access view. */
export interface RemoteAccessView {
  enabled: boolean;
  mode: import("./selection").RemoteAccessMode;
  relayUrl: string;
  externalOrigin: string;
  port: number;
  preventSleep: boolean;
  trustedProxies: string;
  /** Direct access is on by default; an older shell omits the field. */
  direct?: boolean;
  /** Optional self-hosted relay origin for direct access. */
  directRelayUrl?: string;
  /** Optional fingerprint pinning the direct relay's certificate; meaningful only with `directRelayUrl`. */
  directCaSha256?: string;
  localOrigin: string | null;
  running: boolean;
  quitOnClose: boolean;
  hasRelayToken: boolean;
  relayStatus: string | null;
  relayOrigin: string | null;
  relayLatencyMs: number | null;
  relayProbeStatus: string | null;
  relayProbeReason: string | null;
}

/** A Remote Access save: a refusal, or the updated view plus an optional warning. */
export type RemoteAccessSaveResult =
  | {
      ok: false;
      /** Kept for older renderers and diagnostics. */
      message: string;
      /** Stable refusal code; a newer page localizes it. */
      code?: string;
      /** Non-sensitive values the code's copy interpolates. */
      params?: Record<string, string | number>;
    }
  | {
      ok: true;
      view: RemoteAccessView;
      warning?: string;
      /** Stable code for a saved-but-not-started warning. */
      warningCode?: string;
      warningParams?: Record<string, string | number>;
    };

/** The sleep-prevention holder the Remote Access domain keeps. */
export interface SleepBlocker {
  apply(state: {
    remoteEnabled?: boolean;
    spaceRunning?: boolean;
    hasConnectedPairedSpace?: boolean;
    keepAwake?: boolean;
    onAc?: boolean;
  }): boolean;
  applyActive(active: boolean): boolean;
  release(): boolean;
  active(): boolean;
  id(): number | null;
}

/** The two local desktop power switches and their live state. */
export interface DesktopPowerState {
  keepAwake: boolean;
  preventAutoLock: boolean;
  onAc: boolean;
  keepAwakeActive: boolean;
  preventAutoLockActive: boolean;
  batteryPaused: boolean;
}

export interface DesktopPowerSaveResult {
  ok: boolean;
  code?: string;
  message?: string;
  view?: DesktopPowerState;
}

/** What the Local Space reports to the launcher about its relay link. */
export interface RelayReporter {
  connecting(): void;
  connected(origin?: string): void;
  disconnected(): void;
  authFailed(): void;
  reset(): void;
}

export interface ShellContext {
  // --- Constants and composition-root state (filled by main.js) -----------
  REPO_ROOT: string;
  START_TIMEOUT_MS: number;
  COMPUTER_RESTART_BASE_MS: number;
  COMPUTER_RESTART_MAX_MS: number;
  COMPUTER_CONNECT_TIMEOUT_MS: number;
  SPACE_STOP_TIMEOUT_MS: number;
  SPACE_UPDATE_STOP_TIMEOUT_MS: number;
  READY_GRACE_MS: number;
  REMOTE_ACTION_ACTIVE_MS: number;
  appIdentity: import("./app-identity").AppIdentity;
  UI_SCHEME: string;
  DEEP_LINK_SCHEME: string;
  LAUNCHER_URL: string;
  SPACES_URL: string;
  LAUNCHER_KEY: string;
  MAX_RESIDENT: number;
  PICKER_WIDTH: number;
  PICKER_HEIGHT: number;
  PICKER_MARGIN: number;
  PICKER_GAP: number;
  QUIESCE_MAX_ROUNDS: number;
  server: import("node:child_process").ChildProcess | undefined;
  driverTask: Promise<unknown>;
  driverTasksRunning: number;
  officeTask: Promise<unknown>;
  officeTasksRunning: number;
  mainWindow: BrowserWindow | null | undefined;
  tray: ReturnType<typeof import("./tray").createTray> | undefined;
  launcherView: WebContentsView | undefined;
  pickerView: WebContentsView | undefined;
  rootView: WebContentsView | undefined;
  errorView: WebContentsView | undefined;
  rootOrigin: string | null;
  rootActive: boolean;
  rootReturnKey: string | null;
  errorTarget: { kind: "space"; key: string } | { kind: "root" } | null;
  rootLoadError: { failedUrl: string } | null;
  localOrigin: string | null | undefined;
  localUrl: string | null;
  localListening: string | null | undefined;
  spaceStopTask: Promise<void> | null;
  localRecoveryTask: Promise<void> | null;
  localSpaceRecovery: LocalSpaceRefusalState | null;
  localSpaceRestoreTask: Promise<void> | null;
  localSpaceNeedsStart: boolean;
  activeKey: string | null;
  pickerOpen: boolean;
  pickerGeneration: number;
  pickerAnchor: { x: number; y: number; height?: number } | null;
  pickerLocale: "en-US" | "zh-CN" | null;
  lastSystemLocale: "en-US" | "zh-CN" | null;
  quitting: boolean;
  userQuitting: boolean;
  cleanupDone: boolean;
  cleanupTask: Promise<void> | null;
  cleanupGeneration: number;
  desktopUpdater: DesktopUpdater | null;
  spaceMonitor?: SpaceMonitor | null;
  confirmingInstall: boolean;
  computerControllers: Map<string, ComputerController>;
  pairingSessions: Set<PairingSession>;
  removingSpaces: Set<string>;
  spaces: Map<string, SpaceEntry>;
  model: SavedModel;
  desktopLog: DesktopLog;
  catalogSync: Promise<boolean> | null;
  lastCatalogSync: number;
  relayReporter: RelayReporter;
  sleepBlocker: SleepBlocker;
  autoLockBlocker: SleepBlocker;
  voiceSleepBlocker?: SleepBlocker;

  // --- Windows, views, and navigation (windows.js) ------------------------
  activeView: () => WebContentsView | null;
  allViews: () => WebContentsView[];
  applyWindowTitle: () => void;
  attach: (view: WebContentsView | null | undefined) => void;
  clearActiveSpace: (key: string) => boolean;
  clearSpaceCookies: (origin: string, onlyName?: string | null) => Promise<boolean>;
  clearRootReturnKey: (key: string) => void;
  closePicker: () => void;
  createView: (
    url: string,
    entry?: SpaceEntry | null,
    kind?: string,
    knownRoot?: string | null,
  ) => WebContentsView;
  createWindow: (options?: { show?: boolean }) => void;
  evictBeyondCap: () => void;
  goBack: () => boolean;
  goForward: () => boolean;
  isAllowedExternalLink: (value: unknown) => boolean;
  layout: () => void;
  liveView: <T>(view: T | null | undefined) => T | null;
  navigationAllowed: (
    spaceKey: string | null,
    value: string,
    viewRoot?: string | null,
    knownRoot?: string | null,
  ) => boolean;
  notePage: (entry: SpaceEntry, url: unknown) => void;
  openPicker: (
    anchor: { x: number; y: number; height?: number } | null,
    locale?: unknown,
  ) => Promise<void>;
  openRoot: (
    value: string,
    url?: string,
    returnKey?: string | null,
    options?: { rememberRoot?: boolean },
  ) => Promise<boolean>;
  openRootHandoff: (
    handoff: { key: string; url: string; customDomain?: true },
    rootOrigin?: string | null,
  ) => Promise<void>;
  pickerBounds: (
    width: number,
    height: number,
  ) => {
    x: number;
    y: number;
    width: number;
    height: number;
  };
  pushAttention: () => void;
  refreshPicker: () => void;
  refreshSpaceLists: () => void;
  rekeySpace: (fromKey: string, toKey: string, url?: string) => SpaceEntry | null;
  reloadActiveView?: (options?: { clearCache?: boolean }) => Promise<boolean>;
  removeView: (view: WebContentsView | null | undefined) => void;
  returnToRootSpace: () => Promise<void>;
  returnToRootSpaceAt: (url: unknown) => Promise<void>;
  retryLoadError: () => Promise<boolean>;
  setSpaceVoiceActive: (spaceKey: string, active: boolean) => boolean;
  setOnline: (entry: SpaceEntry, online: boolean) => void;
  setPickerLocale: (locale: unknown) => "en-US" | "zh-CN" | null;
  settleEntry: (entry: SpaceEntry, url: string) => void;
  showLauncher: () => void;
  showLocalRecovery: () => void;
  showMainWindow: () => void;
  showRemoteAccessSettings: () => void;
  showSpace: (
    key: string,
    handoffUrl?: string | null,
    fromRoot?: boolean,
    options?: {
      rootOrigin?: string | null;
      customDomain?: boolean;
      bootstrapProbed?: boolean;
      fromRestart?: boolean;
      fragment?: string | null;
    },
  ) => Promise<boolean>;
  spaceEntries: () => { spaces: SpaceListEntry[]; last: string | null };
  watchTitle: (entry: SpaceEntry) => void;

  // --- Local Space child (local-space.js) ---------------------------------
  detectedMachineName: typeof import("./local-computer").detectedMachineName;
  closeSpace: (
    child: SpaceChild | null | undefined,
    timeoutMs?: number,
    stop?: { arm?: (remainingMs: number) => void } | null,
  ) => Promise<void>;
  computerEnv: () => NodeJS.ProcessEnv;
  discoverOrigin: (loopback: string) => Promise<string>;
  ensureLocalSession: (origin: unknown) => Promise<boolean>;
  ensureLocalSpace: (options?: { fromRestart?: boolean }) => Promise<string>;
  exchangeDesktopSessionTicket: (origin: unknown) => Promise<boolean>;
  killTree: (child: SpaceChild | null | undefined, signal?: NodeJS.Signals) => void;
  localSpaceTransitionsPending: () => boolean;
  localRecoveryState: () => LocalRecoveryStatus;
  resetLocalSpaceAddress: () => void;
  openLocalSpace: () => Promise<void>;
  recoverLocalSpaceAfterAbortedInstall: () => void;
  restoreLocalSpaceBackup: (confirmation?: unknown) => Promise<{ ok: boolean; code?: string }>;
  restartLocalSpace: () => Promise<boolean>;
  setLocalSpaceNeedsStart: (needsStart: boolean) => void;
  setLocalSpaceRecovery: (state: LocalSpaceRefusalState | null) => void;
  spaceEnv: () => NodeJS.ProcessEnv;
  startSpace: () => Promise<{
    child: import("node:child_process").ChildProcess;
    listening: string | undefined;
    setup: string | undefined;
    browser: string | undefined;
    directSlug?: string;
  }>;
  stopSpace: (stopTimeoutMs?: number) => Promise<void>;
  waitForChildClose: (child: SpaceChild | null | undefined) => Promise<void>;
  waitForLocalSpaceTransitions: () => Promise<void>;

  // --- Local Computer control (computer.js) -------------------------------
  activeComputerState: () => {
    key: string;
    label: string;
    status: string;
    inUse: boolean;
  } | null;
  aggregateComputerStatus: () => string;
  aggregateDriverState: () => "installed" | "installing" | "unavailable" | undefined;
  beginLocalComputerPairing: (
    controller: ComputerController,
    origin: string,
    request: PairingRequest,
  ) => Promise<{ device: string; code: string; expiresIn: number; interval: number }>;
  cancelOfficeRuntime: () => void;
  computerController: (key: string) => ComputerController;
  computerRestartDelay: (attempt: number) => number;
  computerSpaceVisibility: () => Record<string, { thisComputer: boolean; computerOnline: boolean }>;
  computerWorkspaceFor: (controller: ComputerController) => string;
  connectLocalComputer: (key: string) => Promise<{
    ok: boolean;
    code?: string;
    expiresIn?: number;
    message?: string;
    cancelled?: boolean;
  }>;
  controllerBusy: (controller: ComputerController) => boolean;
  controllerDaemonLive: (controller: ComputerController) => boolean;
  controllerInUse: (controller: ComputerController, now?: number) => boolean;
  controllerOnline: (controller: ComputerController) => boolean;
  emitComputerState: (
    controller: ComputerController,
    phase: string,
    message?: string | null,
  ) => void;
  finishLocalComputerPairing: (session: PairingSession, computer: string) => Promise<void>;
  forgetComputerController: (key: string) => Promise<void>;
  forgetOwnedPairing: (controller: ComputerController, key: string) => Promise<void>;
  installDriver: (controller: ComputerController) => void;
  localComputerStatusForPage: () => {
    paired: boolean;
    online: boolean;
    phase: string;
    message: string | null;
  };
  pairingCancelled: (controller: ComputerController) => { ok: false; cancelled: true };
  pairingFor: (controller: ComputerController) => PairingRecord | null;
  pairingKeyFor: (controller: ComputerController) => string | null;
  pairingState: (controller: ComputerController) => { paired: boolean; error: unknown };
  rekeyController: (fromKey: string, toKey: string) => ComputerController | null;
  requestIsLive: (request: PairingRequest) => boolean;
  requestTicket: (
    origin: string,
    cookie: { name: string; value: string },
    signal: AbortSignal,
  ) => Promise<string>;
  restartControllerDaemon: (
    controller: ComputerController,
    options?: { deferIfBusy?: boolean },
  ) => void;
  resumeComputerControllers: () => void;
  resumeLocalComputer: () => void;
  retryLocalComputer: (
    origin: string,
    cookie: { name: string; value: string },
  ) => Promise<{
    ok: boolean;
    message?: string;
    status?: number;
    paired?: boolean;
    cancelled?: boolean;
  }>;
  retryRemoteComputer: (key: string) => Promise<{
    ok: boolean;
    needsRePair?: boolean;
    cancelled?: boolean;
    message?: string;
  }>;
  runLocalComputer: (controller: ComputerController, spaceUrl: string) => void;
  runPairing: (
    controller: ComputerController,
    spaceUrl: string,
    ticketFile: string,
    signal: AbortSignal,
  ) => Promise<boolean>;
  sessionCookieName: (origin: string) => string;
  sessionIsLive: (session: PairingSession) => boolean;
  setControllerStatus: (controller: ComputerController, status: string) => void;
  showLocalStartFailure: (error: unknown) => void;
  spaceOriginFor: (key: string | null) => string | null;
  stalePairing: () => Error & { code: string };
  startControllerDaemon: (
    controller: ComputerController,
    spaceUrl: string,
  ) => Promise<import("node:child_process").ChildProcess>;
  startLocalComputer: (
    controller: ComputerController,
    origin: string,
    cookie: { name: string; value: string },
    signal: AbortSignal,
    options?: { rePair?: boolean },
  ) => Promise<{
    ok: boolean;
    message?: string;
    status?: number;
    paired?: boolean;
    cancelled?: boolean;
  }>;
  startSavedComputerControllers: () => void;
  stopAllLocalComputers: (options?: { force?: boolean }) => Promise<void>;
  stopController: (
    controller: ComputerController,
    options?: { force?: boolean; preservePairingRequest?: boolean },
  ) => Promise<void>;
  wait: (ms: number, signal: AbortSignal) => Promise<void>;
  waitForLocalComputerApproval: (session: PairingSession) => Promise<{
    ok: boolean;
    computer?: string;
    message?: string;
    cancelled?: boolean;
  }>;
  watchForLocalLogin: (origin: string) => void;
  workspaceConflict: (controller: ComputerController, workspace: string) => boolean;
  writeTicketFile: (origin: string, ticket: string) => Promise<string>;

  // --- Shell configuration, saved list, and Space services (space-store.js) -
  addRemoteSpace: (
    input: unknown,
    probedBootstrap?: unknown,
    options?: { fragment?: string },
  ) => Promise<void>;
  binaryPath: () => string;
  broadcastPreferencesChanged: () => void;
  cliComputerConfigFile: () => string | null;
  computerConfigFile: () => string;
  computerHome: () => string;
  desktopSessionTicketFileFor: (origin: string) => string | null;
  dropCatalogSpace: (key: string) => Promise<boolean>;
  effectiveLocale: () => "en-US" | "zh-CN";
  fetchHostConfig: (origin: unknown) => Promise<HostConfig | null>;
  fetchSpaceBootstrap: (origin: unknown) => Promise<SpaceBootstrap | null>;
  verifyCustomSpaceDomain: (rootOrigin: string, spaceOrigin: string) => Promise<boolean>;
  healSavedModel: (model: SavedModel) => SavedModel;
  hostedComputerWorkspace: (key: string) => string;
  labelFor: (key: string | null) => string;
  localComputerWorkspace: () => string;
  loadSavedModel: () => SavedModel;
  loadSavedState: () => SavedModel;
  log: (...args: unknown[]) => void;
  logLoadError: (message: string, origin: unknown, error: unknown) => void;
  navigationError: (error: unknown) => string;
  openSavedSpace: () => Promise<void>;
  preferencesView: () => PreferencesView;
  readLimited: (response: Response, limit: number) => Promise<string>;
  readModel: () => SavedModel;
  refreshSystemLocale: () => void;
  rememberRoot: (value: unknown) => void;
  removeSpace: (key: string) => Promise<{ ok: boolean; code?: string; message?: string }>;
  renameSpace: (key: string, label: unknown) => { ok: boolean; code?: string; message?: string };
  selectionFile: () => string;
  setLocale: (
    locale: unknown,
    options?: unknown,
  ) => { ok: true; locale: "en-US" | "zh-CN" } | { ok: false };
  setTimeZone: (timeZone: unknown) =>
    | {
        ok: true;
        timeZone: string | null;
        systemTimeZone: string | null;
      }
    | { ok: false };
  setTheme: (theme: unknown) =>
    | {
        ok: true;
        theme: "system" | "light" | "dark";
      }
    | { ok: false };
  showAfterDrop: () => Promise<void>;
  spaceHome: () => string;
  standardConfigDirectory: () => string | null;
  startCatalogSync: () => Promise<boolean>;
  syncCatalog: (force?: boolean) => Promise<boolean>;
  syncCatalogNow: () => Promise<boolean>;
  systemLocale: () => "en-US" | "zh-CN";
  ticketFileFor: (origin: string) => string | null;
  uiDir: () => string;
  userDataDir: () => string;
  writeModel: (next: SavedModel) => SavedModel;

  // --- Remote Access (remote-access.js) -----------------------------------
  broadcastRemoteAccessChanged: (view: RemoteAccessView) => void;
  connectPhoneFromMenu: () => Promise<{
    ok: boolean;
    code?: string;
    params?: Record<string, string | number>;
    message?: string;
  }>;
  hasRelayToken: () => boolean;
  prepareRelayToken: () => { ok: boolean; code?: string; message?: string };
  relayTokenFile: () => string;
  remoteAccessStatus: () => RemoteAccessStatus;
  remoteAccessView: () => RemoteAccessView;
  setRemoteAccess: (config: unknown) => Promise<RemoteAccessSaveResult>;
  testRemoteAccess: (
    origin?: unknown,
  ) => Promise<
    | { ok: true; latencyMs: number }
    | { ok: false; reason: "invalid" | "tls" | "host" | "timeout" | "unreachable" }
  >;
  turnOffRemoteAccess: () => Promise<RemoteAccessSaveResult>;
  updateSleepPrevention: () => DesktopPowerState;

  // --- Desktop power (desktop-power.js) -----------------------------------
  broadcastDesktopPowerChanged: (view: DesktopPowerState) => void;
  desktopPowerEnv: () => {
    NEHA_DESKTOP_KEEP_AWAKE: string;
    NEHA_DESKTOP_PREVENT_AUTO_LOCK: string;
  };
  desktopPowerStatus: () => DesktopPowerState;
  desktopPowerView: () => DesktopPowerState;
  sendDesktopEvent: (event: Record<string, unknown>) => boolean;
  setDesktopPower: (patch: unknown) => DesktopPowerSaveResult;
  stopDesktopPower: () => void;
  updateDesktopPower: () => DesktopPowerState;

  // --- Remote browser sign-in (remote-login.js) ---------------------------
  beginRemoteConnect: (
    url: unknown,
    token?: unknown,
  ) => Promise<{
    status: string;
    bootstrap?: SpaceBootstrap | null;
    host?: string;
  }>;
  waitRemoteLogin: () => Promise<{ status: string; message?: string }>;
  cancelRemoteLogin: (token?: unknown) => { status: string };

  // --- Direct (self-hosted P2P) Spaces (direct.js) ------------------------
  directSessionFor: (
    direct: import("./selection").DirectEntry | null | undefined,
  ) => import("electron").Session | null;
  ensureDirectSpace: (key: string) => Promise<{ key: string; url: string } | null>;
  hasDirectBridges: () => boolean;
  pairDirectSpace: (
    input: unknown,
    stillWanted?: (() => boolean) | null,
  ) => Promise<{ ok: boolean; key?: string; url?: string }>;
  removeDirectSpace: (key: string) => Promise<{ ok: boolean }>;
  stopAllDirectBridges: () => Promise<void>;
  /** Tests shorten the bridge waits through these optional overrides. */
  DIRECT_BRIDGE_TIMEOUT_MS?: number;
  DIRECT_DESCRIPTOR_POLL_MS?: number;
  DIRECT_STOP_TIMEOUT_MS?: number;

  // --- Native menu, tray, and updater (tray.js) ---------------------------
  broadcastUpdaterState: () => void;
  checkForUpdateFromMenu: () => Promise<void>;
  desktopUpdateAvailableMenu: () => {
    label: string;
    submenu: { label: string; click: () => void }[];
  }[];
  desktopUpdateMenuItems: () => { label: string; enabled: boolean; click?: () => void }[];
  downloadUpdateFromMenu: () => Promise<void>;
  destroyTray: () => void;
  installMenu: () => void;
  installTray: () => void;
  installUpdateFromMenu: () => Promise<void>;
  markKeepRunningNoticeSeen: () => boolean;
  openLogsFolder: () => Promise<{ ok: boolean }>;
  openReleaseNotesFromMenu: () => Promise<void>;
  retryDriverInstallation: () => void;
  showMessageDialog: (options: MessageBoxOptions) => Promise<MessageBoxReturnValue>;
  trayIconPath: () => string;

  // --- Process lifecycle (lifecycle.js) -----------------------------------
  cleanup: (stopTimeoutMs?: number) => Promise<void>;
  fail: (error: unknown) => void;
  hasLocalServices: () => boolean;
  invalidateCleanup: () => void;
  maybeCapture: () => void;
  markLocalServiceStarted: () => void;
  quiesce: (stopTimeoutMs?: number) => Promise<void>;
  updaterLocalState: () => {
    spaceRunning: boolean;
    computerRunning: boolean;
    remoteSession: boolean;
    activeActions: boolean;
    voiceCallActive: boolean;
  };

  // --- IPC and custom protocols (ipc.js) ----------------------------------
  clearOpenedFiles: () => void;
  isTrustedPage: (sender: unknown) => boolean;
  isUpdaterSender: (event: IpcMainInvokeEvent) => boolean;
  keyOf: (sender: unknown) => string | null;
  openedFilesRoot: () => string;
  pickerRoot: () => { root: string; key: string | null } | null;
  registerIpc: () => void;
  rootForSender: (sender: unknown) => { key: string; root: string } | null;
  showSpaceNotification: (key: string, payload: unknown) => boolean;
  workspaceMountProblem: (workspace: unknown) => string | null;

  // --- Desktop companion (companion.js) ------------------------------------
  activeVoiceCallState?: () => {
    active: boolean;
    spaceKey: string | null;
    spaceLabel: string;
    botId: string | null;
    botName: string | null;
    phase: string;
    muted: boolean;
  };
  broadcastCompanionPreferences?: (payload: unknown) => void;
  broadcastCompanionSettings?: () => void;
  broadcastCompanionState?: () => void;
  closeCompanionBar?: () => void;
  companionSettingsView?: () => {
    supported: boolean;
    enabled: boolean;
    orbVisible: boolean;
    shortcut: string | null;
    defaultShortcut: string;
    effectiveShortcut: string;
    shortcutRegistered: boolean;
    shortcutError: "conflict" | null;
  };
  companionStateView?: () => Record<string, unknown>;
  destroyCompanion?: (options?: { force?: boolean }) => void;
  destroyCompanionAsync?: (options?: { force?: boolean }) => Promise<void>;
  forgetCompanionSnapshot?: (spaceKey: string) => void;
  handleCompanionAction?: (
    action: unknown,
  ) => Record<string, unknown> | Promise<Record<string, unknown>>;
  isCompanionBarPage?: (sender: unknown) => boolean;
  companionWindowRole?: (sender: unknown) => "bar" | "orb" | "picker" | null;
  openCompanionBar?: (options?: { startPicker?: boolean }) => void;
  pickerHelperAlive?: () => boolean;
  setCompanionSettings?: (patch: unknown) => Record<string, unknown>;
  syncCompanion?: () => void;
  toggleCompanionBar?: () => void;
  updateCompanionSnapshot?: (spaceKey: string, snapshot: unknown) => void;

  // --- Trusted links and protocols (deep-link.js, desktop-link.js) --------
  handleDeepLinkArgv: (argv: unknown) => void;
  installDeepLinks: () => void;
  installUiProtocol: () => void;
  isSetupPath: (url: unknown) => boolean;
  openLocalSpaceInBrowser: () => Promise<{ ok: boolean; message?: string; spaceRefused?: boolean }>;
  openLocalSpaceInBrowserFromMenu: () => void;
  handleDesktopLink: (value: unknown) => void;
  markDesktopLinkReady: () => void;
}

/**
 * The Electron modules the shell's domain modules call.
 *
 * The composition root passes the subset of `require("electron")` that the
 * desktop main process uses, typed with Electron's own declarations so a
 * deleted or renamed API fails `tsc` instead of surfacing at runtime.
 */
export interface ShellElectron {
  app: import("electron").App;
  BrowserWindow: typeof import("electron").BrowserWindow;
  dialog: import("electron").Dialog;
  globalShortcut?: import("electron").GlobalShortcut;
  ipcMain: import("electron").IpcMain;
  Menu: typeof import("electron").Menu;
  net: import("electron").Net;
  Notification: typeof import("electron").Notification;
  nativeTheme: import("electron").NativeTheme;
  powerMonitor?: import("electron").PowerMonitor;
  powerSaveBlocker: import("electron").PowerSaveBlocker;
  protocol: import("electron").Protocol;
  screen?: import("electron").Screen;
  session: typeof import("electron").session;
  shell: import("electron").Shell;
  systemPreferences: import("electron").SystemPreferences;
  Tray: typeof import("electron").Tray;
  WebContentsView: typeof import("electron").WebContentsView;
}

/**
 * The Node modules, globals, and pure helpers the composition root injects
 * into every domain module. Tests replace these with fakes; production passes
 * the real bindings, so the types are the real signatures.
 */
export interface ShellLib {
  spawn: typeof import("node:child_process").spawn;
  spawnSync: typeof import("node:child_process").spawnSync;
  randomBytes: typeof import("node:crypto").randomBytes;
  fs: typeof import("node:fs");
  os: typeof import("node:os");
  path: typeof import("node:path");
  readline: typeof import("node:readline");
  pathToFileURL: typeof import("node:url").pathToFileURL;
  selection: typeof import("./selection");
  probe: typeof import("./probe").probe;
  sendSpaceRequest: typeof import("./probe").request;
  send: typeof import("./probe").send;
  parseSpaceTitle: typeof import("./title").parseSpaceTitle;
  parseStartupLine: typeof import("./startup").parseStartupLine;
  parseStartupRefusal: typeof import("./startup").parseStartupRefusal;
  startupUrl: typeof import("./startup").startupUrl;
  applyPairing: typeof import("./local-computer").applyPairing;
  findPairing: typeof import("./local-computer").findPairing;
  localComputerId: typeof import("./local-computer").localComputerId;
  parseDesktopControlEvent: typeof import("./local-computer").parseDesktopControlEvent;
  desktopControlStatus: typeof import("./local-computer").desktopControlStatus;
  redactLocalComputerLogLine: typeof import("./local-computer").redactLocalComputerLogLine;
  sendDesktopUpdateProgress: typeof import("./local-computer").sendDesktopUpdateProgress;
  CREDENTIAL_REJECTED: typeof import("./local-computer").CREDENTIAL_REJECTED;
  machineName: typeof import("./local-computer").machineName;
  detectedMachineName: typeof import("./local-computer").detectedMachineName;
  prefetchPairings: typeof import("./local-computer").prefetchPairings;
  pairingWorkspace: typeof import("./local-computer").pairingWorkspace;
  pathsOverlap: typeof import("./local-computer").pathsOverlap;
  pollRemotePairing: typeof import("./local-computer").pollRemotePairing;
  randomSecret: typeof import("./local-computer").randomSecret;
  readPairings: typeof import("./local-computer").readPairings;
  refreshPairing: typeof import("./local-computer").refreshPairing;
  removePairing: typeof import("./local-computer").removePairing;
  shortDigest: typeof import("./local-computer").shortDigest;
  spaceKey: typeof import("./local-computer").spaceKey;
  startRemotePairing: typeof import("./local-computer").startRemotePairing;
  stopComputerDaemon: typeof import("./local-computer").stopComputerDaemon;
  workspaceSlug: typeof import("./local-computer").workspaceSlug;
  ensureAgentDesktop: typeof import("./agent-desktop").ensureAgentDesktop;
  MANIFEST: typeof import("./agent-desktop").MANIFEST;
  ensureOfficeRuntime: typeof import("./office-runtime").ensureOfficeRuntime;
  OFFICE_RUNTIME_MANIFEST: typeof import("./office-runtime").MANIFEST;
  ensureOfficeEngine: typeof import("./office-engine").ensureOfficeEngine;
  logs: typeof import("./logs");
  updater: typeof import("./updater");
  hidesOnClose: (options: {
    platform: string;
    quitting?: boolean;
    quitOnClose?: boolean;
    capture?: boolean;
  }) => boolean;
  quitsWhenAllWindowsClosed: (options: {
    platform: string;
    quitOnClose?: boolean;
    quitting?: boolean;
  }) => boolean;
  buildMenuTemplate: typeof import("./menu").buildMenuTemplate;
  createTray: typeof import("./tray").createTray;
  cliInvocation: typeof import("./cli-process").cliInvocation;
  process: NodeJS.Process;
  fetch: typeof globalThis.fetch;
  setTimeout: typeof globalThis.setTimeout;
  Date: DateConstructor;
  clearTimeout: typeof globalThis.clearTimeout;
  setInterval: typeof globalThis.setInterval;
  clearInterval: typeof globalThis.clearInterval;
  setImmediate: typeof globalThis.setImmediate;
  AbortController: typeof globalThis.AbortController;
  AbortSignal: typeof globalThis.AbortSignal;
  URL: typeof globalThis.URL;
  Response: typeof globalThis.Response;
  TextDecoder: typeof globalThis.TextDecoder;
  console: Console;
  /** Test hooks for bounded retries and the read-only Host database probe. */
  sleep?: (milliseconds: number) => Promise<unknown>;
  recoveryRenameAttempts?: number;
  sqlite?: { DatabaseSync?: unknown } | null;
}

/** What every domain module receives from the composition root. */
export interface ShellDeps {
  ctx: ShellContext;
  electron: ShellElectron;
  lib: ShellLib;
}

/** The lifecycle module also receives the complete Electron module. */
export interface ShellLifecycleDeps extends ShellDeps {
  electronModule: typeof import("electron");
}

/** Options for constructing a desktop shell instance (used by entrypoints and tests). */
export interface DesktopShellOptions {
  /** Complete Electron module override (or partial stub in tests). */
  electronModule?: typeof import("electron");
  /** Electron subset override (takes precedence over `electronModule` fields when supplied). */
  electron?: Partial<ShellElectron> & { clipboard?: import("electron").Clipboard | null };
  /** Overrides for injected Node, domain, and timer libraries. */
  lib?: Partial<ShellLib>;
  /** Process object override (defaults to `lib.process ?? globalThis.process`). */
  process?: NodeJS.Process;
  /** Environment object that replaces the shell's `process.env` view without mutating `globalThis.process.env`. */
  env?: NodeJS.ProcessEnv;
}

/** An assembled desktop shell instance returned by `createDesktopShell`. */
export interface DesktopShell {
  ctx: ShellContext;
  electron: ShellElectron;
  electronModule: typeof import("electron");
  lib: ShellLib;
  start: () => void;
  cleanup: (stopTimeoutMs?: number) => Promise<void>;
  quiesce: (stopTimeoutMs?: number) => Promise<void>;
}
