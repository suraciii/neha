// The desktop shell's shared surface: the functions the domain modules call by
// name and the live state they read. The composition root fills every member
// before startup work runs, so the interface requires them; a function's
// declared parameters make `tsc` reject a ctx call with the wrong arguments,
// and an unknown name is not part of this interface.
export interface ShellContext {
  activeComputerState: () => any;
  activeView: () => any;
  addRemoteSpace: (input: any, probedBootstrap?: any) => Promise<any>;
  aggregateComputerStatus: () => any;
  aggregateDriverState: () => any;
  allViews: () => any;
  applyWindowTitle: () => any;
  archiveLegacyAutoAdmin: () => any;
  archiveLegacyData: () => any;
  archiveLegacySpaceHome: () => any;
  attach: (view: any) => any;
  beginLocalComputerPairing: (controller: any, origin: any, request: any) => Promise<any>;
  beginRemoteConnect: (url: any) => Promise<any>;
  binaryPath: () => any;
  broadcastPreferencesChanged: () => any;
  broadcastUpdaterState: () => any;
  handleDesktopLink: (url: any) => any;
  markDesktopLinkReady: () => any;
  cancelRemoteLogin: () => any;
  cancelOfficeRuntime: () => any;
  checkForUpdateFromMenu: () => Promise<any>;
  cleanup: () => any;
  clearSpaceCookies: (origin: any, onlyName?: any) => Promise<any>;
  clearOpenedFiles: () => any;
  cliComputerConfigFile: () => any;
  closePicker: () => any;
  closeSpace: (child: any) => Promise<any>;
  computerConfigFile: () => any;
  computerController: (key: any) => any;
  computerEnv: () => any;
  computerHome: () => any;
  computerRestartDelay: (attempt: any) => number;
  computerSpaceVisibility: () => any;
  computerWorkspaceFor: (controller: any) => any;
  connectPhoneFromMenu: () => Promise<{ ok: boolean; message?: string }>;
  connectLocalComputer: (key: any) => Promise<any>;
  controllerBusy: (controller: any) => any;
  controllerDaemonLive: (controller: any) => any;
  controllerInUse: (controller: any, now?: any) => any;
  controllerOnline: (controller: any) => any;
  createView: (url: any, entry?: any, kind?: any, knownRoot?: any) => any;
  createWindow: () => any;
  desktopSessionTicketFileFor: (origin: any) => any;
  desktopUpdateAvailableMenu: () => any;
  desktopUpdateMenuItems: () => any;
  discoverOrigin: (loopback: any) => Promise<any>;
  downloadUpdateFromMenu: () => Promise<any>;
  dropCatalogSpace: (key: any) => Promise<any>;
  effectiveLocale: () => "en-US" | "zh-CN";
  emitComputerState: (controller: any, phase: any, message?: any) => any;
  ensureLocalSpace: (options?: { fromRestart?: boolean }) => Promise<string>;
  ensureLocalSession: (origin: any) => Promise<boolean>;
  exchangeDesktopSessionTicket: (origin: any) => Promise<boolean>;
  evictBeyondCap: () => any;
  fail: (error: any) => any;
  fetchHostConfig: (origin: any) => Promise<any>;
  fetchSpaceBootstrap: (origin: any) => Promise<any>;
  finishLocalComputerPairing: (session: any, computer: any) => Promise<any>;
  forgetComputerController: (key: any) => Promise<any>;
  forgetOwnedPairing: (controller: any, key: any) => Promise<any>;
  hasLocalServices: () => any;
  hasRelayToken: () => boolean;
  healSavedModel: (model: any) => any;
  hostedComputerWorkspace: (key: any) => any;
  installDriver: (controller: any) => any;
  installMenu: () => any;
  installTray: () => any;
  installUiProtocol: () => any;
  installUpdateFromMenu: () => Promise<any>;
  invalidateCleanup: () => any;
  isExternalHttp: (value: any) => any;
  isTrustedPage: (sender: any) => any;
  isUpdaterSender: (event: any) => any;
  keyOf: (sender: any) => any;
  killTree: (child: any, signal?: string) => any;
  labelFor: (key: any) => any;
  layout: () => any;
  legacyAccountFile: () => any;
  legacyLocalComputerWorkspace: () => any;
  liveView: (view: any) => any;
  localComputerWorkspace: () => any;
  localComputerStatusForPage: () => {
    paired: boolean;
    online: boolean;
    phase: string;
    message: string | null;
  };
  log: (...args: any[]) => any;
  logLoadError: (message: any, origin: any, error: any) => any;
  markKeepRunningNoticeSeen: () => boolean;
  markLocalServiceStarted: () => any;
  maybeCapture: () => any;
  navigationAllowed: (spaceKey: any, value: any, viewRoot?: any, knownRoot?: any) => any;
  navigationError: (error: any) => any;
  notePage: (entry: any, url: any) => any;
  openLocalSpace: () => Promise<any>;
  openLocalSpaceInBrowser: () => Promise<{ ok: boolean; message?: string }>;
  openLocalSpaceInBrowserFromMenu: () => void;
  openedFilesRoot: () => any;
  openPicker: (anchor: any, locale?: any) => Promise<any>;
  officeTask: Promise<any>;
  officeTasksRunning: any;
  openReleaseNotesFromMenu: () => Promise<any>;
  openRoot: (
    value: any,
    url?: any,
    returnKey?: any,
    options?: { rememberRoot?: boolean },
  ) => Promise<any>;
  openRootHandoff: (handoff: any, rootOrigin?: any) => Promise<any>;
  openSavedSpace: () => Promise<any>;
  pairingCancelled: (controller: any) => any;
  pairingFor: (controller: any) => any;
  pairingKeyFor: (controller: any) => any;
  pairingState: (controller: any) => any;
  pickerBounds: (width: any, height: any) => any;
  pickerRoot: () => any;
  preferencesView: () => {
    locale: "en-US" | "zh-CN" | null;
    timeZone: string | null;
    systemLocale: "en-US" | "zh-CN";
    systemTimeZone: string | null;
  };
  prepareRelayToken: () => { ok: boolean; message?: string };
  pushAttention: () => any;
  quiesce: () => Promise<any>;
  readLimited: (response: any, limit: any) => Promise<any>;
  readModel: () => any;
  recoverLocalSpaceAfterAbortedInstall: () => any;
  refreshPicker: () => any;
  refreshSpaceLists: () => any;
  refreshSystemLocale: () => any;
  relayReporter: {
    connecting(): void;
    connected(origin: string): void;
    disconnected(): void;
    authFailed(): void;
    reset(): void;
  };
  relayTokenFile: () => string;
  remoteAccessStatus: () => any;
  remoteAccessView: () => any;
  registerIpc: () => any;
  rememberRoot: (value: any) => any;
  removeSpace: (key: any) => Promise<any>;
  removeView: (view: any) => any;
  renameSpace: (key: any, label: any) => any;
  requestIsLive: (request: any) => any;
  requestTicket: (
    origin: string,
    cookie: { name: string; value: string },
    signal: AbortSignal,
  ) => Promise<string>;
  retryLocalComputer: (
    origin: string,
    cookie: { name: string; value: string },
  ) => Promise<{ ok: boolean; message?: string; status?: number; cancelled?: boolean }>;
  restartLocalSpace: () => Promise<any>;
  restartControllerDaemon: (controller: any) => any;
  resumeComputerControllers: () => any;
  resumeLocalComputer: () => any;
  retryDriverInstallation: () => any;
  returnToRootSpace: () => Promise<any>;
  returnToRootSpaceAt: (url: any) => Promise<any>;
  rootForSender: (sender: any) => any;
  runLocalComputer: (controller: any, spaceUrl: any) => any;
  runPairing: (
    controller: any,
    spaceUrl: string,
    ticketFile: string,
    signal: AbortSignal,
  ) => Promise<boolean>;
  selectionFile: () => any;
  sessionCookieName: (origin: any) => any;
  sessionIsLive: (session: any) => any;
  setLocale: (locale: unknown, options: unknown) => { ok: boolean; locale?: "en-US" | "zh-CN" };
  setRemoteAccess: (config: any) => Promise<any>;
  setTimeZone: (timeZone: unknown) => {
    ok: boolean;
    timeZone?: string | null;
    systemTimeZone?: string | null;
  };
  setControllerStatus: (controller: any, status: any) => any;
  setOnline: (entry: any, online: any) => any;
  settleEntry: (entry: any, url: any) => any;
  showAfterDrop: () => Promise<any>;
  showLauncher: () => any;
  showLocalStartFailure: (error: any) => any;
  showMainWindow: () => any;
  showMessageDialog: (options: object) => Promise<any>;
  showRemoteAccessSettings: () => any;
  showSpace: (key: any, handoffUrl?: any, fromRoot?: boolean, options?: any) => Promise<any>;
  sleepBlocker: any;
  spaceEntries: () => any;
  spaceEnv: () => any;
  spaceHome: () => any;
  spaceOriginFor: (key: any) => any;
  stalePairing: () => any;
  standardConfigDirectory: () => any;
  startCatalogSync: () => any;
  startControllerDaemon: (controller: any, spaceUrl: any) => any;
  startLocalComputer: (
    controller: any,
    origin: string,
    cookie: { name: string; value: string },
    signal: AbortSignal,
    options?: { rePair?: boolean },
  ) => Promise<{ ok: boolean; message?: string; status?: number; paired?: boolean }>;
  startSavedComputerControllers: () => void;
  startSpace: () => Promise<any>;
  stopAllLocalComputers: (p0?: any) => any;
  stopController: (controller: any, p1?: any) => any;
  stopSpace: () => any;
  syncCatalog: (force?: boolean) => any;
  syncCatalogNow: () => Promise<any>;
  systemLocale: () => "en-US" | "zh-CN";
  testRemoteAccess: (origin?: any) => Promise<any>;
  ticketFileFor: (origin: any) => any;
  turnOffRemoteAccess: () => Promise<any>;
  uiDir: () => any;
  updateSleepPrevention: () => any;
  updaterLocalState: () => any;
  userDataDir: () => any;
  wait: (ms: any, signal: any) => any;
  waitForChildClose: (child: any) => any;
  waitForLocalSpaceTransitions: () => Promise<any>;
  waitForLocalComputerApproval: (session: any) => Promise<any>;
  watchForLocalLogin: (origin: any) => any;
  watchTitle: (entry: any) => any;
  workspaceConflict: (controller: any, workspace: any) => any;
  workspaceMountProblem: (workspace: any) => any;
  waitRemoteLogin: () => Promise<any>;
  writeModel: (next: any) => any;
  writeTicketFile: (origin: string, ticket: string) => Promise<string>;

  // Live state and configuration the composition root fills in.
  LAUNCHER_KEY: any;
  LAUNCHER_URL: any;
  MAX_RESIDENT: any;
  PICKER_GAP: any;
  PICKER_HEIGHT: any;
  PICKER_MARGIN: any;
  PICKER_WIDTH: any;
  QUIESCE_MAX_ROUNDS: any;
  READY_GRACE_MS: any;
  REMOTE_ACTION_ACTIVE_MS: any;
  REPO_ROOT: any;
  SPACES_URL: any;
  SPACE_STOP_TIMEOUT_MS: any;
  START_TIMEOUT_MS: any;
  COMPUTER_RESTART_BASE_MS: any;
  COMPUTER_RESTART_MAX_MS: any;
  COMPUTER_CONNECT_TIMEOUT_MS: any;
  UI_SCHEME: any;
  activeKey: any;
  catalogSync: any;
  cleanupDone: any;
  cleanupGeneration: any;
  cleanupTask: any;
  computerControllers: any;
  confirmingInstall: any;
  desktopLog: any;
  desktopUpdater: any;
  driverTask: any;
  driverTasksRunning: any;
  lastCatalogSync: any;
  launcherView: any;
  lastSystemLocale: any;
  localListening: any;
  localOrigin: any;
  localRecoveryTask: any;
  localSpaceNeedsStart: any;
  localSpaceTransitionsPending: () => any;
  localUrl: any;
  mainWindow: any;
  model: any;
  pairingSessions: any;
  pickerAnchor: any;
  pickerLocale: any;
  pickerOpen: any;
  pickerView: any;
  quitting: any;
  removingSpaces: any;
  rootActive: any;
  rootOrigin: any;
  rootReturnKey: any;
  rootView: any;
  server: any;
  spaceStopTask: any;
  spaces: any;
  tray: any;
  userQuitting: any;
  broadcastRemoteAccessChanged: (view: unknown) => void;
  installDeepLinks: () => void;
  handleDeepLinkArgv: (argv: unknown) => void;
  isSetupPath: (url: unknown) => boolean;
}
