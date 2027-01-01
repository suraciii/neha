export type AddStage = "choose" | "pair" | "ssh" | "hosted";

// User-facing wording and predicates for one Computer in Settings: the
// label each kind, address, sharing, and MCP state shows. Pure helpers shared
// by the section and its extracted detail views.
import {
  type Computer,
  type ComputerSshProbe,
  computerOffersScreen,
  type LocalExecutionPolicy,
  type SshProbeResult,
} from "@/shared/api";
import {
  type AppDownloadState,
  type DownloadLink,
  effectiveClientDownloads,
  macDownloadLink,
  releasesLink,
  windowsDownloadLink,
} from "@/shared/client-apps";
import { type MessageKey, permissionKind, permissionState, t } from "@/shared/i18n";
import type { ClientEnvironment } from "@/shared/lib/browser";
import {
  computerUpdateStatusLabel,
  hostedWorkerState,
  hostedWorkerStateLabel,
  isWindowsComputer,
  sshStatusText,
} from "@/shared/lib/computers";
import type { IconName } from "@/shared/ui/Icon";

// What a browser downloads to add this computer, decided by the Deployment's
// download plan and the browser's own platform. A Deployment that serves no
// package for this platform leaves its releases page, when it names one; an
// Operator who turned downloads off leaves nothing to link at all.
export interface DesktopInstallOffer {
  /** The installer for this browser's platform, when the Deployment serves one. */
  package: {
    platform: "macos" | "windows";
    primary: DownloadLink;
  } | null;
  /** The releases page, when no package fits and the Deployment names one. */
  releases: string | null;
}

export function desktopInstallOffer(input: {
  env: ClientEnvironment;
  downloads: AppDownloadState;
}): DesktopInstallOffer {
  const view = effectiveClientDownloads(input.downloads);
  const releases = releasesLink(view)?.href ?? null;
  // Neha Desktop never offers its own installer again, nor a releases page
  // that would only repeat the app the reader is already in.
  if (input.env.inNehaDesktopApp) return { package: null, releases: null };
  if (view === null) return { package: null, releases };
  if (input.env.platform === "macos") {
    const mac = macDownloadLink(view);
    return {
      package: mac === null ? null : { platform: "macos", primary: mac },
      releases,
    };
  }
  if (input.env.platform === "windows") {
    const windows = windowsDownloadLink(view);
    return {
      package: windows === null ? null : { platform: "windows", primary: windows },
      releases,
    };
  }
  return { package: null, releases };
}

/** The releases page the command-line installer links to; null when downloads are off or unnamed. */
export function releasesPageHref(downloads: AppDownloadState): string | null {
  return releasesLink(effectiveClientDownloads(downloads))?.href ?? null;
}

/** The download label an installer link carries, in the reader's words. */
export function downloadLabel(link: DownloadLink): MessageKey {
  switch (link.label) {
    case "apple-silicon":
      return "clientApps.macos.silicon";
    case "windows":
      return "clientApps.windows.download";
    default:
      return "clientApps.releases";
  }
}

// Copy only an HTTPS origin that makes sense on a second machine. The desktop
// app's loopback and direct-connection hosts are private to that installation.
export function remoteSpaceOrigin(externalOrigin?: string): string | null {
  let url: URL;
  try {
    url = new URL(externalOrigin || location.origin);
  } catch {
    return null;
  }
  if (url.protocol !== "https:" || url.username || url.password) return null;
  const host = url.hostname.replace(/\.$/, "");
  if (
    // The origin is pasted into a terminal as one unquoted argument.
    !/^(?:[a-z0-9.-]+|\[[a-f0-9:]+\])$/.test(host) ||
    host === "localhost" ||
    host.endsWith(".localhost") ||
    host.endsWith(".p2p.neha.invalid") ||
    host === "[::1]" ||
    host === "[::]" ||
    host === "0.0.0.0" ||
    /^127\./.test(host) ||
    /^\[::ffff:7f[0-9a-f]{2}:/.test(host)
  )
    return null;
  return url.origin;
}

// A Local Computer's execution policy, in the order a reader decides: run,
// confirm once, confirm every time. One row per choice, with the consequence
// beside it and the current value checked.
export const POLICY_ORDER: LocalExecutionPolicy[] = ["allow", "ask_first", "ask_every"];
// An SSH Computer has no first-use question, so it offers only running
// directly or asking every time.
export const SSH_POLICY_ORDER: LocalExecutionPolicy[] = ["allow", "ask_every"];

// The execution policy choices one Computer offers: Local keeps all three,
// SSH keeps two, and Hosted offers none.
export function policyOrderFor(computer: Computer): LocalExecutionPolicy[] {
  return computer.kind === "ssh" ? SSH_POLICY_ORDER : POLICY_ORDER;
}

// The confirmed choice as one short word for the closed execution-policy row.
export function policyLabelOf(computer: Computer): string {
  return t(POLICY_CHOICES[recordedExecutionPolicy(computer)].label);
}

// The policy a Computer's record reads as while no draft is in flight. A
// Local record without a choice starts at Ask once; an SSH record without one
// asks every time, and an SSH record can never select Ask once.
export function recordedExecutionPolicy(computer: Computer): LocalExecutionPolicy {
  if (computer.kind === "ssh") {
    return computer.execution_policy === "allow" ? "allow" : "ask_every";
  }
  return computer.execution_policy ?? "ask_first";
}

export const POLICY_CHOICES: Record<
  LocalExecutionPolicy,
  { label: MessageKey; hint: MessageKey; icon: IconName }
> = {
  allow: {
    label: "settings.computers.policy.allow",
    hint: "settings.computers.policy.allow.hint",
    icon: "play",
  },
  ask_first: {
    label: "settings.computers.policy.askFirst",
    hint: "settings.computers.policy.askFirst.hint",
    icon: "shield",
  },
  ask_every: {
    label: "settings.computers.policy.askEvery",
    hint: "settings.computers.policy.askEvery.hint",
    icon: "clock",
  },
};

// What a Computer is called in the User's words.
export function kindOf(computer: Computer): string {
  if (computer.kind === "local") return t("chat.localComputer");
  if (computer.kind === "ssh") return t("chat.sshComputer");
  return t("chat.hostedComputer");
}

// Who may use a Computer, in the User's words. "Shared" alone reads like the
// team shares it, so the card names the Bots the owner chose instead.
export function sharingOf(computer: Computer): string {
  return computer.sharing === "exclusive"
    ? t("settings.computers.sharing.exclusive")
    : t("settings.computers.sharing.shared");
}

// An SSH Computer is reached by the Space itself, so its state is what its last
// connection attempt left. `sshStatusText` is the one formatter Settings and
// Chat share, so the two cannot disagree about the same machine.
export function sshStateOf(computer: Computer): string {
  return sshStatusText(computer.ssh_status);
}

// What a Computer is doing now: a Desktop has a worker phase, and a Computer
// without a screen keeps the online/offline word.
export function updateStateWordOf(computer: Computer): string | null {
  if (computer.kind !== "local") return null;
  const status = computer.update_status;
  if (status === "update_required" || status === "space_outdated" || status === "updating") {
    return computerUpdateStatusLabel(status);
  }
  return null;
}

export function stateOf(computer: Computer): string {
  if (computer.kind === "ssh") return sshStateOf(computer);
  const updateWord = updateStateWordOf(computer);
  if (updateWord !== null) return updateWord;
  const hosted = hostedWorkerState(computer, computerOffersScreen(computer));
  if (hosted !== null) return hostedWorkerStateLabel(hosted);
  return computer.online ? t("chat.online") : t("chat.offline");
}

// An SSH Computer names its default remote directory; an empty one uses the
// remote login directory, and the row says so rather than showing blank.
export function workspaceOf(computer: Computer): string {
  if (computer.kind !== "ssh") return computer.working_dir;
  return computer.working_dir.trim() === "" ? "—" : computer.working_dir;
}

// The account, host, and port an SSH Computer signs in to. The settings are
// the owner's alone; the row that shows them is already owner-only.
export function sshAddress(computer: Computer): string {
  const ssh = computer.ssh;
  return ssh == null ? "" : `${ssh.username}@${ssh.host}:${ssh.port}`;
}

export function sshAccess(computer: Computer): string {
  return t(
    computer.ssh?.read_only === true
      ? "settings.computers.ssh.readOnly"
      : "settings.computers.ssh.readWrite",
  );
}

// Hosted and SSH Computers share the action; only the confirmation's wording
// differs, because an SSH delete also removes the sealed key.
export async function testSshConnection(
  props: {
    onProbeSsh: (input: ComputerSshProbe) => Promise<SshProbeResult | null>;
    onNote: (note: MessageKey | null) => void;
  },
  computer: Computer,
): Promise<void> {
  const ssh = computer.ssh;
  if (ssh == null) return;
  props.onNote(null);
  const result = await props.onProbeSsh({
    computer: computer.id,
    host: ssh.host,
    port: ssh.port,
    username: ssh.username,
  });
  if (result === null) return;
  props.onNote(
    result.reachable && result.auth_ok && result.sftp_ok
      ? "settings.computers.ssh.test.ok"
      : "settings.computers.ssh.test.failed",
  );
}

// A Computer whose daemon serves no fence runs Bots as the machine user, so
// every Bot shares one execution identity. The page states that identity once
// in Device permissions instead of repeating it on every Bot row.
export function sharesExecutionIdentity(computer: Computer): boolean {
  return computer.kind === "local" && computer.sandboxed === false;
}

// The roster a Bot holds on one Computer, in the words the row's trailing
// label and the relation line under the Bot's name use.
export function rosterLabelOf(granted: boolean): string {
  return t(granted ? "settingsGrants.row.granted" : "settingsGrants.row.home");
}

// The MCP table belongs on the first screen as soon as there is something to
// read: a reported table, a refused configuration, or a Machine whose Neha
// predates Computer MCP. An empty or unreported table stays folded in
// Advanced until its owner asks for it.
export function mcpOnFirstScreen(computer: Computer): boolean {
  if (computer.kind === "ssh") return false;
  if ((computer.missing_capabilities ?? []).includes("computer_mcp")) return true;
  if ((computer.mcp_error ?? "") !== "") return true;
  return (computer.mcp_servers?.length ?? 0) > 0;
}

// A row repeats the same action for several Computers. The visible words stay
// on the control, while its accessible name also says which Computer it acts on.
export function rowActionLabel(action: string, name: string): string {
  return t("settings.rowAction", { action, name });
}

// Device permissions are a summary first: the card says whether the machine
// answered, whether any permission was refused, and who the Bot's shell runs
// as. The full list and the fence it implies sit behind the row.
export function deviceSummary(computer: Computer): string {
  if (computer.sandboxed === false) return t("settings.computers.device.machine");
  if (computer.sandboxed == null) return t("settings.computers.access.unknown");
  const permissions = computer.permissions ?? [];
  if (isWindowsComputer(computer)) {
    if (permissions.length === 0) return t("settings.computers.device.none");
    const session =
      permissions.find(
        (permission) =>
          permission.kind === "desktop_session" || permission.kind === "accessibility",
      ) ?? permissions[0];
    if (!session) return t("settings.computers.device.none");
    return `${permissionKind(session.kind, true)} · ${permissionState(session.state, true)}`;
  }
  if (permissions.length === 0) return t("settings.computers.device.none");
  if (permissions.length === 1) {
    const permission = permissions[0];
    if (!permission) return t("settings.computers.device.none");
    return `${permissionKind(permission.kind)} · ${permissionState(permission.state)}`;
  }
  if (permissions.some((permission) => permission.state === "denied")) {
    return t("settings.computers.device.denied");
  }
  if (permissions.some((permission) => permission.state !== "granted")) {
    return t("settings.computers.device.unknown");
  }
  return t("settings.computers.device.count", { count: permissions.length });
}
