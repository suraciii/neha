// What the desktop shell hands a page about Spaces.
//
// The shell shows two kinds of page. A trusted `neha:` page (the launcher and
// the picker) can read the Space list and change it. A Space page gets only its
// own label and a count of the waits in the other Spaces, never the list. It can
// also open its deployment's Your Spaces page. The two shapes never meet in one
// window, so `window.nehaDesktop` is one of them and a page narrows it with `in`.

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
}

export interface SpaceListAnswer {
  spaces: SpaceEntry[];
  // The key the shell opened last, so the launcher can tell a first run.
  last: string | null;
}

export interface BridgeResult {
  ok: boolean;
  message?: string;
}

/** Remote Access as the launcher edits it: the external HTTPS origin the
 *  shell's trusted proxy serves, beside the Local Space's loopback origin. */
export interface RemoteAccessConfig {
  enabled: boolean;
  externalOrigin: string;
  port: number;
  preventSleep: boolean;
  trustedProxies: string;
}

/** Remote Access as the shell has it now, with the state only the shell knows. */
export interface RemoteAccessView extends RemoteAccessConfig {
  // The loopback origin the Local Space answers on, when it is running.
  localOrigin: string | null;
  // Whether the Local Space behind Remote Access is running.
  running: boolean;
}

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
    }
  | { ok: false; message: string };

/** The two choices a saved Local Space remembers. */
export interface LocalChoices {
  // Whether its Bots may run commands on this computer's Local Computer.
  localComputer: boolean;
  // Whether its Hosted Computers run in containers through the local Supervisor.
  isolatedComputers: boolean;
}

export interface SpacesPanelLayout {
  x: number;
  y: number;
  width: number;
  height: number;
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
// address. `connectRemote` opens the Space it adds. `platform` is the shell's
// `process.platform`, so the launcher can say what the Local Computer enables
// without guessing from the browser's user agent. `chooseLocal` starts the one
// Local Space with the User's two choices: the Local Computer's consent, and
// isolated Hosted Computers through the machine's local Supervisor, which
// stays off unless the page says otherwise.
export interface LauncherBridge {
  chooseLocal(useLocalComputer: boolean, useIsolatedComputers?: boolean): Promise<BridgeResult>;
  // A Local Space that is already saved is opened from the list, so it has no
  // "This computer" action left. These carry the same choice for the next
  // start; a shell from before they existed omits them.
  localSettings?(): Promise<LocalChoices>;
  setIsolatedComputers?(enabled: boolean): Promise<BridgeResult>;
  connectRemote(url: string): Promise<BridgeResult>;
  // Remote Access is the shell's own Local Space setting. A shell from before
  // it existed omits these methods, and the launcher hides the section.
  remoteAccess?(): Promise<RemoteAccessView>;
  setRemoteAccess?(config: RemoteAccessConfig): Promise<RemoteAccessSave>;
  testRemoteAccess?(origin?: string): Promise<RemoteAccessTest>;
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
  // The Message or Card to focus, when the shell knows one.
  message?: string | null;
}

export interface NotificationTarget {
  chat: string;
  message?: string | null;
}

export interface SpacePageBridge {
  openSpaces(rect: SpaceRect, locale?: string): void;
  getSpaceLabel(): Promise<string>;
  // The paired Computer on this machine for this Space and candidate, if any.
  localComputerId?(candidateId?: string): Promise<string | null>;
  // Pairs this machine with the Space this page shows, after a native
  // confirmation. Resolves with only the one-use code; the renderer never sees
  // the pairing token or the polling secret. `cancelled` means the User declined
  // the confirmation. An older shell has no such method.
  pairLocalComputer?(): Promise<LocalComputerPairResult>;
  // A pairing started from the native menu delivers its one-use code here.
  onLocalComputerCode?(callback: (payload: { code: string }) => void): () => void;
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
}

export interface LocalComputerPairResult {
  ok: boolean;
  code?: string;
  expiresIn?: number;
  cancelled?: boolean;
  message?: string;
}

export interface LocalComputerState {
  phase: "connected" | "failed" | "cancelled";
  message?: string;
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

// Whether a typed address can be a Space. The shell owns which addresses it
// accepts; this rejects what can never be one before the page calls across.
export function validSpaceUrl(value: string): boolean {
  const trimmed = value.trim();
  if (trimmed === "") return false;
  let url: URL;
  try {
    url = new URL(trimmed);
  } catch {
    return false;
  }
  if (url.username !== "" || url.password !== "") return false;
  if (url.protocol !== "https:" && url.protocol !== "http:") return false;
  return url.hostname !== "";
}
