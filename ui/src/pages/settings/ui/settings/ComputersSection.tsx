import { createEffect, createMemo, createSignal, For, onCleanup, Show, untrack } from "solid-js";
import {
  type Account,
  type Bot,
  type Computer,
  type ComputerSshCreate,
  type ComputerSshProbe,
  type ComputerSshUpdate,
  computerComputeSupported,
  computerOffersScreen,
  type LocalExecutionPolicy,
  type ScreenGeometry,
  type SshProbeResult,
} from "@/shared/api";
import {
  localSpacePage,
  openLocalWorkspaceOnThisComputer,
  spacePageBridge,
} from "@/shared/desktop";
import { type MessageKey, permissionKind, permissionState, t } from "@/shared/i18n";
import {
  botDisplayName,
  computerDisplayName,
  isCurrentComputer,
  isWindowsComputer,
} from "@/shared/lib/computerIdentity";
import { hostedWorkerState, hostedWorkerStateLabel } from "@/shared/lib/computerState";
import { invalidArgumentReason, type WriteOutcome } from "@/shared/lib/errors";
import { openShortcutLayer } from "@/shared/lib/shortcuts";
import { sshStatusText } from "@/shared/lib/sshStatus";
import {
  computeAwakeSeconds,
  computeDrainingReason,
  formatComputeDuration,
  formatHourlyRate,
} from "@/shared/lib/usage";
import ActionMenu from "@/shared/ui/ActionMenu";
import Badge from "@/shared/ui/Badge";
import Banner from "@/shared/ui/Banner";
import BotAvatar from "@/shared/ui/BotAvatar";
import Button from "@/shared/ui/Button";
import CommandSnippet from "@/shared/ui/CommandSnippet";
import CopyButton from "@/shared/ui/CopyButton";
import DetailRow from "@/shared/ui/DetailRow";
import Disclosure from "@/shared/ui/Disclosure";
import EmptyState from "@/shared/ui/EmptyState";
import { Field, Input } from "@/shared/ui/Field";
import FolderField from "@/shared/ui/FolderField";
import Icon, { type IconName } from "@/shared/ui/Icon";
import IconButton from "@/shared/ui/IconButton";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import Radio from "@/shared/ui/Radio";
import SegmentedControl from "@/shared/ui/SegmentedControl";
import SubpageFormFoot from "@/shared/ui/SubpageFormFoot";
import { computerAddRequest, consumeComputerAdd } from "../../model/settings";
import type { DesktopCapability, SettingsReadStatus } from "../../model/store";
import type { SettingsSectionHead } from "../SettingsDialog";
import type { SectionProps } from "./SectionProps";
import SshComputerForm, { beginSshEdit } from "./SshComputerForm";
import type { createComputersSectionState } from "./sectionState";
import "./ComputersSection.css";

type AddStage = "choose" | "pair" | "ssh" | "hosted";

// Where a browser User downloads the desktop app that adds this machine in
// one click. The shell's updater points at the same releases page.
const DESKTOP_RELEASES_URL = "https://github.com/suraciii/neha/releases";

// A Local Computer's execution policy, in the order a reader decides: run,
// confirm once, confirm every time. One row per choice, with the consequence
// beside it and the current value checked.
const POLICY_ORDER: LocalExecutionPolicy[] = ["allow", "ask_first", "ask_every"];
const POLICY_CHOICES: Record<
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
function kindOf(computer: Computer): string {
  if (computer.kind === "local") return t("chat.localComputer");
  if (computer.kind === "ssh") return t("chat.sshComputer");
  return t("chat.hostedComputer");
}

// Who may use a Computer, in the User's words. "Shared" alone reads like the
// team shares it, so the card names the Bots the owner chose instead.
function sharingOf(computer: Computer): string {
  return computer.sharing === "exclusive"
    ? t("settings.computers.sharing.exclusive")
    : t("settings.computers.sharing.shared");
}

// An SSH Computer is reached by the Space itself, so its state is what its last
// connection attempt left. `sshStatusText` is the one formatter Settings and
// Chat share, so the two cannot disagree about the same machine.
function sshStateOf(computer: Computer): string {
  return sshStatusText(computer.ssh_status);
}

// What a Computer is doing now: a Desktop has a worker phase, and a Computer
// without a screen keeps the online/offline word.
function stateOf(computer: Computer): string {
  if (computer.kind === "ssh") return sshStateOf(computer);
  const hosted = hostedWorkerState(computer, computerOffersScreen(computer));
  if (hosted !== null) return hostedWorkerStateLabel(hosted);
  return computer.online ? t("chat.online") : t("chat.offline");
}

// An SSH Computer names its default remote directory; an empty one uses the
// remote login directory, and the row says so rather than showing blank.
function workspaceOf(computer: Computer): string {
  if (computer.kind !== "ssh") return computer.workspace;
  return computer.workspace.trim() === "" ? "—" : computer.workspace;
}

// The account, host, and port an SSH Computer signs in to. The settings are
// the owner's alone; the row that shows them is already owner-only.
function sshAddress(computer: Computer): string {
  const ssh = computer.ssh;
  return ssh == null ? "" : `${ssh.username}@${ssh.host}:${ssh.port}`;
}

function sshAccess(computer: Computer): string {
  return t(
    computer.ssh?.read_only === true
      ? "settings.computers.ssh.readOnly"
      : "settings.computers.ssh.readWrite",
  );
}

// A Computer MCP server's state, in the User's words. Settings only reads
// what the daemon's greeting reported: the owner edits the server itself on
// the machine, never here.
function mcpStateKey(state: "idle" | "running" | "failed"): MessageKey {
  if (state === "running") return "settings.computers.mcp.state.running";
  if (state === "failed") return "settings.computers.mcp.state.failed";
  return "settings.computers.mcp.state.idle";
}

// Hosted and SSH Computers share the action; only the confirmation's wording
// differs, because an SSH delete also removes the sealed key.
async function testSshConnection(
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

// A row repeats the same action for several Computers. The visible words stay
// on the control, while its accessible name also says which Computer it acts on.
function rowActionLabel(action: string, name: string): string {
  return t("settings.rowAction", { action, name });
}

export default function ComputersSection(
  props: SectionProps & {
    state: ReturnType<typeof createComputersSectionState>;
    /** A personal Local Space names its own machine simply Computers. */
    soloLocal?: boolean;
    /** A narrow viewport draws the page head in the dialog, not in the pane. */
    mobile?: boolean;
    /** A section page that is not its list names the phone's head. */
    onHead?: (head: SettingsSectionHead | null) => void;
    /** The name of the Space this page shows, when the Space has one. */
    spaceName?: string | null;
    computers: Computer[];
    bots: Bot[];
    /** The signed-in Account, which owns the Local Computers it paired. */
    account: Account;
    computersCapability: DesktopCapability;
    /** A Local Deployment hides the priced Hosted Compute surfaces. */
    isLocalDeployment?: boolean;
    /** The Space's effective policy reaches only public SSH endpoints. */
    publicHostsOnly?: boolean;
    status: SettingsReadStatus;
    onRefresh: () => Promise<void>;
    busy: boolean;
    onCreate: (input: { name: string; sharing: Computer["sharing"] }) => Promise<boolean>;
    onRename: (computer: string, name: string) => Promise<boolean>;
    onOpenDesktop: (bot: string) => void;
    onWake: (computer: string) => Promise<boolean>;
    onStop: (computer: string) => Promise<boolean>;
    onDelete: (computer: string) => Promise<boolean>;
    onShare: (computer: string) => Promise<boolean>;
    onReset: (computer: string) => Promise<boolean>;
    /** Writes a Local Computer's execution policy for every Bot of its owner. */
    onSetExecutionPolicy: (computer: Computer, policy: LocalExecutionPolicy) => Promise<boolean>;
    /** Writes a Local Computer's working directory for its Bots. */
    onSetWorkspace: (computer: Computer, workspace: string) => Promise<WriteOutcome>;
    /** Writes the resolution every Bot desktop on a Hosted Computer runs at. */
    onSetScreenGeometry: (computer: Computer, geometry: ScreenGeometry) => Promise<boolean>;
    /** Requests the native permission guide or settings pane on a Local Computer. */
    onRequestPermission?: (
      computer: Computer,
      permission: string,
      openSettings: boolean,
    ) => Promise<string>;
    /** How many background processes one Computer is running right now. */
    onRunningProcesses: (computer: string) => Promise<number | null>;
    /** Follows the live process wakes while a stop or reset confirmation waits. */
    onWatchProcessChanges: (listener: (computer: string) => void) => () => void;
    /** Pairs a one-use code and answers the new Computer's id, or null. */
    onAdd: (code: string) => Promise<string | null>;
    onRevoke: (computer: string) => Promise<boolean>;
    onGrantBot: (computer: string, bot: string) => Promise<boolean>;
    onRevokeBotGrant: (computer: string, bot: string) => Promise<boolean>;
    /** Reads an SSH host key, then tests the credential the User names. */
    onProbeSsh: (input: ComputerSshProbe) => Promise<SshProbeResult | null>;
    onCreateSsh: (input: ComputerSshCreate) => Promise<boolean>;
    onUpdateSsh: (input: ComputerSshUpdate) => Promise<boolean>;
  },
) {
  const {
    armedReset,
    setArmedReset,
    armedDesktopDelete,
    setArmedDesktopDelete,
    armedDesktopStop,
    setArmedDesktopStop,
    renaming,
    setRenaming,
    renameDraft,
    setRenameDraft,
    computerName,
    setComputerName,
    computerSharing,
    setComputerSharing,
    pairingCode,
    setPairingCode,
    armedComputerRevoke,
    setArmedComputerRevoke,
    armedBotGrantRevoke,
    setArmedBotGrantRevoke,
    selectedComputer,
    setSelectedComputer,
    armedSshDelete,
    setArmedSshDelete,
    addOpen,
    setAddOpen,
    addStage,
    setAddStage,
    addOrigin,
    setAddOrigin,
  } = props.state;
  // A worker-backed Space bills its Default Computer by running time, so the
  // reader sees it first and can stop the charge. A Space that runs no worker
  // keeps the Default Computer out of this list: there is nothing to control.
  const computeSupported = () => computerComputeSupported(props.computersCapability);
  // A billed Computer's `Awake · Xm` moves on its own; every row shares one
  // interval, and it only runs while some Computer reports a start.
  const [now, setNow] = createSignal(Date.now());
  // How many background processes each Computer is running, read when its Stop
  // or Reset control arms so the confirmation can name what ends with the
  // machine. The map keeps the answer per Computer while the section stays open.
  const [runningProcesses, setRunningProcesses] = createSignal<Record<string, number | null>>({});
  // A Local Computer's working directory draft: the path typed or picked until
  // the Space confirms it. Its presence means the row is being edited, and a
  // refusal keeps the text so it can be fixed.
  const [workspaceDraft, setWorkspaceDraft] = createSignal<{
    computer: string;
    value: string;
  } | null>(null);
  const [workspaceError, setWorkspaceError] = createSignal<string | null>(null);
  const [workspaceSaving, setWorkspaceSaving] = createSignal(false);
  const [workspaceOpening, setWorkspaceOpening] = createSignal(false);
  const [workspaceOpenError, setWorkspaceOpenError] = createSignal<string | null>(null);
  const [permissionBusy, setPermissionBusy] = createSignal<string | null>(null);
  const [permissionFeedback, setPermissionFeedback] = createSignal<string | null>(null);
  createEffect(
    () => selectedComputer(),
    () => {
      setWorkspaceDraft(null);
      setWorkspaceError(null);
      setWorkspaceOpenError(null);
      setPermissionBusy(null);
      setPermissionFeedback(null);
    },
  );
  const runningOn = (computer: string): number | null => runningProcesses()[computer] ?? null;
  // Each Computer's reads are tagged: a slow answer for one Computer (or an
  // older read of the same one) must not overwrite the count the confirmation
  // on screen is showing.
  const readGenerations = new Map<string, number>();
  async function readRunningProcesses(computer: string): Promise<void> {
    const generation = (readGenerations.get(computer) ?? 0) + 1;
    readGenerations.set(computer, generation);
    const count = await props.onRunningProcesses(computer);
    if (readGenerations.get(computer) !== generation) return;
    setRunningProcesses((known) =>
      known[computer] === count ? known : { ...known, [computer]: count },
    );
  }
  // Both the detail page's control and the row menu arm the same way, so the
  // confirmation copy is read once and is the same whichever control opened it.
  function armDesktopStop(computer: string): void {
    setArmedDesktopStop(computer);
    setRunningProcesses((known) => ({ ...known, [computer]: null }));
    void readRunningProcesses(computer);
  }
  function armReset(computer: string): void {
    setArmedReset(computer);
    setRunningProcesses((known) => ({ ...known, [computer]: null }));
    void readRunningProcesses(computer);
  }
  // While the Section's confirmation waits, a process starting or ending on
  // that Computer changes what the stop or reset would end; the count follows
  // the wake instead of freezing the answer from the moment the reader armed
  // the control.
  createEffect(
    () => armedDesktopStop() ?? armedReset(),
    (computer) => {
      if (computer === null) return;
      return props.onWatchProcessChanges((changed) => {
        if (changed !== "" && changed !== computer) return;
        void readRunningProcesses(computer);
      });
    },
  );
  createEffect(
    () => props.computers.some((computer) => computer.awake_since != null),
    (awake) => {
      if (!awake) return;
      setNow(Date.now());
      const timer = setInterval(() => setNow(Date.now()), 30_000);
      return () => clearInterval(timer);
    },
  );
  const managed = createMemo(() => {
    // A local record the owner withdrew keeps its Bots and grants, but it is
    // no longer a Computer this list offers; pairing again brings it back.
    const current = props.computers.filter(
      (computer) =>
        isCurrentComputer(computer) ||
        // The Local Space records this machine before its daemon pairs. It is
        // this machine, not a withdrawn record, and belongs in the list.
        (localSpacePage() && computer.kind === "local" && computer.space === true),
    );
    // The Space Computer is the worker-backed Hosted one; a Local default
    // Computer belongs to this machine and is listed like any other Computer,
    // whether or not the Space runs a worker.
    const hostedSpace = computeSupported()
      ? (current.find((computer) => computer.space && computer.kind === "hosted") ?? null)
      : null;
    const others = current.filter((computer) => !computer.space || computer.kind === "local");
    // Keep the billed default first. Within the remaining list, prioritize the
    // machines with assigned Bots without reordering on each online event.
    const homes = new Set(props.bots.map((bot) => bot.computer));
    const assigned = (computer: Computer) =>
      computer.space ||
      (computer.home_bots ? computer.home_bots.length > 0 : homes.has(computer.id));
    others.sort((a, b) => Number(assigned(b)) - Number(assigned(a)));
    return hostedSpace ? [hostedSpace, ...others] : others;
  });
  // One name for this Computer everywhere the section renders it: the list,
  // its detail page, grant confirmations, and the bot rows that name it.
  const displayName = (computer: Computer) => computerDisplayName(computer, managed());
  // Bot peers include the hidden default host: two same-named Bots must still
  // read symmetrically whichever Computer the reader has open.
  const botName = (known: Bot) => botDisplayName(known, props.bots, props.computers);
  // The Default Computer is a worker-backed Hosted Computer even when it offers
  // no Screen, so its row names the worker phase and the time it has been awake.
  const stateWithRuntime = (computer: Computer): string => {
    if (computer.kind === "ssh") return stateOf(computer);
    const workerBacked = computeSupported() && computer.kind === "hosted";
    const hosted = hostedWorkerState(computer, workerBacked || computerOffersScreen(computer));
    if (hosted === null) return computer.online ? t("chat.online") : t("chat.offline");
    if (hosted !== "awake") return hostedWorkerStateLabel(hosted);
    const awake = hostedWorkerStateLabel(hosted);
    const seconds = computeAwakeSeconds(computer, now());
    return seconds === null ? awake : `${awake} · ${formatComputeDuration(seconds)}`;
  };
  const computeRate = () => props.computersCapability.compute_rate_micro_usd_per_hour ?? 0;
  // The Bots that work on one Computer, and what each of them may write. A
  // Local Computer's access belongs to its Bots, so this is where the summary
  // lives; the Bot's own page is where it changes.
  const botsOn = (computer: Computer) => props.bots.filter((bot) => bot.computer === computer.id);
  // The owner's Bots are the ones a grant can name; a Bot the User reads but
  // does not own belongs to its owner's Computer.
  const ownedBots = (computer: Computer) =>
    props.bots.filter((bot) => bot.owner === computer.owner);
  // The Bots that live on one Computer, as its own roster names them. A Space
  // that predates the roster names them through each Bot's Home Computer.
  const homeBotsOf = (computer: Computer): Bot[] => {
    const ids = computer.home_bots;
    if (ids === undefined) {
      return ownedBots(computer).filter((bot) => bot.computer === computer.id);
    }
    const byId = new Map(ownedBots(computer).map((bot) => [bot.id, bot]));
    return ids.map((id) => byId.get(id)).filter((bot): bot is Bot => bot !== undefined);
  };
  // A Computer Grant lets another of the owner's Bots use this Local Computer.
  // The two rosters stay apart so a reader can tell their own Bots from the ones
  // they let in.
  const grantedBotsOf = (computer: Computer): Bot[] => {
    const byId = new Map(ownedBots(computer).map((bot) => [bot.id, bot]));
    return (computer.granted_bots ?? [])
      .map((id) => byId.get(id))
      .filter((bot): bot is Bot => bot !== undefined);
  };
  // A grant only names a Bot that does not already run there and does not hold
  // it yet. An exclusive Computer stays limited to one Bot across both rosters,
  // which matches what the Space refuses.
  const grantCandidatesOf = (computer: Computer): Bot[] => {
    const home = new Set(homeBotsOf(computer).map((bot) => bot.id));
    const granted = new Set(computer.granted_bots ?? []);
    return ownedBots(computer).filter((bot) => !home.has(bot.id) && !granted.has(bot.id));
  };
  const grantBlocked = (computer: Computer): boolean =>
    computer.sharing === "exclusive" &&
    homeBotsOf(computer).length + grantedBotsOf(computer).length > 0;
  // Only a Hosted Computer the User created or received has a Workspace the
  // Space may reset. The Default Computer (the Space Computer) is shared and
  // offers no reset, and a Local Computer belongs to its machine.
  const resettable = (computer: Computer) => computer.kind === "hosted" && !computer.space;
  // A worker-backed Hosted Computer is controlled by its billing state, not by
  // whether it offers a Screen.
  const canWake = (computer: Computer) =>
    computer.kind === "hosted" &&
    computeSupported() &&
    computer.asleep === true &&
    computer.restoring !== true;
  const canStop = (computer: Computer) =>
    computer.kind === "hosted" &&
    computeSupported() &&
    (computer.restoring === true ||
      (computer.asleep !== true && (computer.online || computer.starting))) &&
    !props.computersCapability.always_on;
  // A Computer whose daemon serves no fence runs the Bot's shell with the
  // machine user's own rights: the folders the Bot names are ones the daemon
  // would have to honor, and this one honors none of them. So the summary says
  // what the shell really runs as instead of a fence that is not there. A
  // Computer that has not answered says nothing about its machine yet, so the
  // summary asks for its word rather than guessing either way.
  // A Bot's access is recorded per Computer. The top-level fields describe its
  // Home Computer only; reading them on a granted Computer would show the home
  // folder grants beside a machine they do not apply to.
  const accessFactsOf = (bot: Bot, computer: Computer) => {
    const access = bot.computer_access?.[computer.id];
    if (access) {
      return {
        full_access: access.full_access,
        grants: access.grants,
        read_grants: access.read_grants ?? [],
      };
    }
    if (bot.computer === computer.id) {
      return {
        full_access: bot.full_access,
        grants: bot.grants,
        read_grants: bot.read_grants ?? [],
      };
    }
    return { full_access: false, grants: [], read_grants: [] };
  };
  const accessOf = (bot: Bot, computer: Computer): string => {
    // The remote account's read-only flag is the whole answer for an SSH
    // Computer; its `sandboxed` field describes the Space side, not that host.
    if (computer.kind === "ssh") return sshAccess(computer);
    if (computer.sandboxed === false) {
      return t("settings.computers.access.machine");
    }
    if (computer.sandboxed == null) {
      return t("settings.computers.access.unknown");
    }
    const access = accessFactsOf(bot, computer);
    if (access.full_access) return t("settings.computers.access.full");
    // A granted Bot reads its Workspace, its read-write grants, and its
    // read-only grants; the summary stays one quiet line naming both.
    const writable = access.grants.length;
    const readable = access.read_grants.length;
    if (writable === 0 && readable === 0) return t("settings.computers.access.none");
    const parts: string[] = [];
    if (writable > 0) {
      parts.push(
        t(
          writable === 1
            ? "settings.computers.access.folders.one"
            : "settings.computers.access.folders",
          { count: writable },
        ),
      );
    }
    if (readable > 0) {
      parts.push(
        t(
          readable === 1
            ? "settings.computers.access.readFolders.one"
            : "settings.computers.access.readFolders",
          { count: readable },
        ),
      );
    }
    return parts.join(" · ");
  };
  const desktopQuotaFull = () =>
    props.computersCapability.used >= props.computersCapability.limit ||
    props.computersCapability.space_used >= props.computersCapability.space_limit;
  // The one Computer whose detail page is open. A Computer that leaves the
  // list (revoked, deleted, or hidden by a newer read) closes its page rather
  // than leaving a stale detail behind.
  const selected = createMemo(() =>
    selectedComputer() === null
      ? null
      : (managed().find((computer) => computer.id === selectedComputer()) ?? null),
  );
  const rowButtons = new Map<string, HTMLButtonElement>();
  const menuTriggers = new Map<string, HTMLButtonElement>();
  const grantTriggers = new Map<string, HTMLButtonElement>();
  const botRows = new Map<string, HTMLButtonElement>();
  const optionTriggers = new Map<AddStage, HTMLButtonElement>();
  const [savingRename, setSavingRename] = createSignal(false);
  const [sshBusy, setSshBusy] = createSignal(false);
  // A policy write shows the new choice at once. A refusal puts the previous
  // value back, so the control never claims a choice the Space did not keep.
  const [policyDraft, setPolicyDraft] = createSignal<{
    computer: string;
    policy: LocalExecutionPolicy;
  } | null>(null);
  // A paired Computer opens its detail page as soon as the refreshed list
  // names it, so a slow list answer never strands the User on the add form.
  const [pendingDetail, setPendingDetail] = createSignal<string | null>(null);
  const [connecting, setConnecting] = createSignal(false);
  // The shell's terminal answer for this machine, only after every part of the
  // pairing transaction succeeded. A saved pairing record is not connectivity.
  const [connected, setConnected] = createSignal(false);
  // The Computer id the shell says belongs to this machine. Comparing ids is
  // the only safe merge: a name, list position, or online flag proves nothing.
  const [pairedId, setPairedId] = createSignal<string | null>(null);
  // A pairing record exists for this machine, so the shell reconnects on its
  // own and the first-time Connect action stays hidden.
  const [pairedHere, setPairedHere] = createSignal(false);
  const [connectFailed, setConnectFailed] = createSignal(false);
  // One Computer opens its grant picker at a time: the owner chooses a Bot,
  // then grants it. The picker closes on success and stays retryable on a
  // refused write.
  const [grantComputer, setGrantComputer] = createSignal<string | null>(null);
  // Details sit behind the row that owns them, so the card stays a summary.
  const [expandedBots, setExpandedBots] = createSignal<string[]>([]);
  const [openDevice, setOpenDevice] = createSignal<string | null>(null);
  // The row menu names the Computer an Edit came from, so Cancel and Save put
  // the keyboard back on that Computer's menu.
  let editReturnTo: string | null = null;
  let addTrigger: HTMLButtonElement | undefined;
  let addBack: HTMLButtonElement | undefined;
  let addBody: HTMLDivElement | undefined;
  let renameInput: HTMLInputElement | undefined;
  let renameForm: HTMLFieldSetElement | undefined;
  let firstGrant: HTMLButtonElement | undefined;
  let detailName: HTMLHeadingElement | undefined;
  let sectionElement: HTMLElement | undefined;
  let dialog: HTMLElement | null = null;

  const bridge = () => spacePageBridge();
  // The shell action that pairs this machine: a Local Space retries its own
  // Local Computer, a Hosted Space pairs a one-use code. A browser has neither.
  const pairingBridge = () => {
    const current = bridge();
    if (!current) return null;
    if (localSpacePage()) return current.retryLocalComputer ? current : null;
    return current.pairLocalComputer ? current : null;
  };
  // The record the shell's pairing names. It may have been unpaired from
  // another device, in which case the list hides it but the shell still knows
  // its old id; keep both facts apart.
  const thisComputerRecord = createMemo(() => {
    const id = pairedId();
    const byId =
      id === null
        ? null
        : (props.computers.find((computer) => computer.kind === "local" && computer.id === id) ??
          null);
    if (byId !== null) return byId;
    if (!localSpacePage()) return null;
    // The shell id arrives after the first pairing; the Local Space's own
    // record is this machine even while it is still unpaired.
    return (
      props.computers.find((computer) => computer.kind === "local" && computer.space === true) ??
      null
    );
  });
  // Only a current record merges with this machine. A `paired:false` record is
  // history: its id must not keep the first-time setup row away, and it is not
  // a target for a new grant.
  const thisComputer = createMemo(() => {
    const known = thisComputerRecord();
    if (known === null) return null;
    // A Local Space's own record is this machine even before pairing; a local
    // record for a Hosted Space still needs the current-pairing check.
    if (localSpacePage() && known.kind === "local" && known.space === true) return known;
    // The shell may still name an older, withdrawn record after this machine
    // was re-recorded. The Local Space's own record is the current one.
    if (localSpacePage() && known.kind === "local" && !isCurrentComputer(known)) {
      return (
        props.computers.find((computer) => computer.kind === "local" && computer.space === true) ??
        null
      );
    }
    return isCurrentComputer(known) ? known : null;
  });
  const locallyUnpaired = () => thisComputerRecord()?.paired === false;
  // The shell's last success is not the Space's truth after another device
  // unpairs this computer. The explicit false wins until a real re-pair makes
  // a current record again.
  const connectedHere = () => (locallyUnpaired() ? false : connected());
  const pairedHereNow = () => (locallyUnpaired() ? false : pairedHere());
  const isThisComputer = (computer: Computer) =>
    computer.kind === "local" && thisComputer()?.id === computer.id;
  // The Local Space's own machine is its execution environment, not a device
  // the User can remove. `space` covers the server's default record; the shell
  // id covers a paired record written before that flag.
  const localSpaceOwn = (computer: Computer) =>
    localSpacePage() &&
    computer.kind === "local" &&
    (computer.space === true || isThisComputer(computer));
  // Once the Space lists the same id, its `online` is the current truth. The
  // shell's one-shot pairing state must not outlive that record: a daemon that
  // went offline after connecting would otherwise read online forever.
  const thisComputerOnline = () => {
    const listed = thisComputer();
    if (listed !== null) return listed.online === true;
    return connectedHere();
  };
  // A record that goes offline also retires the shell's earlier success, so
  // the setup row cannot keep claiming a connection the list now denies.
  createEffect(
    () => thisComputer()?.online,
    (online, previous) => {
      if (online === false && previous === true) setConnected(false);
    },
  );
  // A cross-device unpair arrives as a record, not as a shell event. Retire
  // the shell's old pairing and connection so neither the setup row nor the
  // detail can keep a stale connection or re-pair as if a credential existed.
  createEffect(
    () => locallyUnpaired(),
    (unpaired) => {
      if (!unpaired) return;
      setConnected(false);
      setPairedHere(false);
    },
  );

  // A pairing writes its Computer id only after the shell's transaction. Ask
  // again so the newly listed record merges with this machine immediately
  // instead of waiting for a page reload.
  let idRead = 0;
  async function readThisComputerId() {
    const read = bridge()?.localComputerId;
    if (!read) return;
    const generation = ++idRead;
    try {
      const id = await read(undefined);
      if (generation !== idRead) return;
      const known = typeof id === "string" && id !== "" ? id : null;
      setPairedId(known);
      if (known !== null) {
        const listed = props.computers.find(
          (computer) => computer.kind === "local" && computer.id === known,
        );
        setPairedHere(listed?.paired !== false);
      }
    } catch {
      // An older shell or a failed read leaves the list under its own names.
    }
  }

  createEffect(
    () => savingRename(),
    (saving) => {
      if (!saving) return;
      const blockEscape = (event: KeyboardEvent) => {
        if (event.key !== "Escape") return;
        event.preventDefault();
        event.stopImmediatePropagation();
      };
      document.addEventListener("keydown", blockEscape, true);
      return () => document.removeEventListener("keydown", blockEscape, true);
    },
  );

  // The native menu can start the same pairing while Settings stays open; the
  // app shell approves its code and tells the section to read the list again.
  createEffect(
    () => true,
    () => {
      const refresh = () => {
        void props.onRefresh();
        void readThisComputerId();
      };
      window.addEventListener("neha-computers-changed", refresh);
      return () => window.removeEventListener("neha-computers-changed", refresh);
    },
  );

  // Ask which Computer is this machine. Only an id answer can merge a listed
  // record with this machine; an older shell that cannot answer leaves every
  // Computer under its own name.
  createEffect(
    () => bridge(),
    (current) => {
      const read = current?.localComputerId;
      if (!current || !read) return;
      void readThisComputerId();
    },
  );

  // A Local Space can report whether this machine's own Computer is paired,
  // online, and why a start failed. A pairing record alone never shows Online.
  createEffect(
    () => bridge(),
    (current) => {
      if (!current || !localSpacePage() || !current.localComputerStatus) return;
      let live = true;
      void current
        .localComputerStatus()
        .then((status) => {
          // A live attempt reports its own outcome; a status read that lands
          // after the User acted must not overwrite it.
          if (!live || connecting()) return;
          setPairedHere(status.paired);
          setConnected(status.paired && status.online);
          if (!status.online && typeof status.message === "string" && status.message !== "") {
            setConnectFailed(true);
          }
        })
        .catch(() => {});
      return () => {
        live = false;
      };
    },
  );

  // The shell, not the server's `computer_add`, owns the terminal state: only
  // after the pairing table, the saved Space, and the daemon all succeed does
  // the shell report Connected. A failed transaction stays retryable.
  createEffect(
    () => bridge()?.onLocalComputerState,
    (subscribe) => {
      if (!subscribe) return;
      return subscribe((state) => {
        if (state.phase === "connected") {
          setPairedHere(true);
          setConnected(true);
          setConnectFailed(false);
          props.onNote("settings.computers.connect.done");
          // The Space's own record decides Online from here on; wait for its
          // refreshed answer so the card never claims a connection it cannot
          // see. The pairing id is read again because it now exists.
          void readThisComputerId();
          void (async () => {
            try {
              await props.onRefresh();
            } catch {
              // The read error keeps its own retry; the shell still connected.
            } finally {
              setConnecting(false);
            }
          })();
        } else if (state.phase === "cancelled") {
          // The User stopped the pairing; nothing failed and a retry is
          // available as soon as they ask for one.
          setConnected(false);
          setConnectFailed(false);
          setConnecting(false);
        } else {
          setConnected(false);
          setConnectFailed(true);
          setConnecting(false);
          // The attempt may have written a pairing before the daemon failed;
          // read whether one now exists so the first-time Connect action does
          // not replace the shell's automatic reconnect.
          const read = bridge()?.localComputerStatus;
          if (read && localSpacePage()) {
            void read()
              .then((status) => setPairedHere(status.paired))
              .catch(() => {});
          }
        }
      });
    },
  );

  async function connectThisComputer() {
    const pairing = pairingBridge();
    // The Space's record owns Online once this machine is listed; a stale
    // shell success must not block the Connect the card just offered.
    if (!pairing || connecting() || thisComputerOnline()) return;
    props.onNote(null);
    setConnectFailed(false);
    setConnected(false);
    setConnecting(true);
    try {
      // The Local Space has no pairing code: the shell starts this machine's
      // Local Computer from the page's session and reports the terminal state,
      // so a successful retry is completed by `onLocalComputerState`.
      if (localSpacePage() && pairing.retryLocalComputer) {
        const result = await pairing.retryLocalComputer();
        if (result.cancelled) {
          setConnecting(false);
          return;
        }
        if (!result.ok) {
          setConnectFailed(true);
          setConnecting(false);
        }
        return;
      }
      const pair = pairing.pairLocalComputer;
      if (!pair) {
        setConnecting(false);
        return;
      }
      const result = await pair();
      if (result.cancelled) {
        setConnecting(false);
        return;
      }
      if (!result.ok || typeof result.code !== "string" || result.code === "") {
        setConnectFailed(true);
        setConnecting(false);
        return;
      }
      // Approving the code is not Connected: the shell still has to write the
      // pairing, mark the Space, and start the daemon, then report success.
      const added = await props.onAdd(result.code);
      if (added === null && !connectedHere()) {
        setConnectFailed(true);
        setConnecting(false);
      }
    } catch {
      setConnectFailed(true);
      setConnecting(false);
    }
  }

  function focusDialogClose() {
    const target = dialog?.isConnected ? dialog.querySelector<HTMLElement>(".dialog__close") : null;
    if (target?.isConnected) target.focus();
  }

  function focusMenuTrigger(computer: string) {
    queueMicrotask(() => {
      const trigger = menuTriggers.get(computer);
      if (trigger?.isConnected && !trigger.disabled) trigger.focus();
      else focusDialogClose();
    });
  }

  function focusRenameInput() {
    queueMicrotask(() => {
      if (renameInput?.isConnected) renameInput.focus();
    });
  }

  function setRenameInput(element: HTMLInputElement | undefined) {
    renameInput = element ?? undefined;
    if (element?.isConnected) focusRenameInput();
  }

  function renameEditorOwnsFocus() {
    return (
      renameForm?.isConnected === true &&
      (document.activeElement === document.body || renameForm.contains(document.activeElement))
    );
  }

  // The header's Add control is portaled outside the scrolling pane, so it
  // mounts and unmounts with the Add page. Focus follows it there and back.
  function focusAddTrigger() {
    queueMicrotask(() => {
      if (addTrigger?.isConnected) addTrigger.focus();
      else focusDialogClose();
    });
  }

  // The row is the list's whole target: one press opens the Computer's page.
  // Its name is the stable handle a phone's Back returns the keyboard to.
  function focusComputerRow(computer: string) {
    queueMicrotask(() => {
      const row = rowButtons.get(computer);
      if (row?.isConnected) row.focus();
      else focusAddTrigger();
    });
  }

  // Confirmations and a grant picker belong to the page that asked for them.
  // Leaving that page must not leave an armed destructive action behind.
  function disarmComputerActions() {
    setArmedReset(null);
    setArmedDesktopDelete(null);
    setArmedDesktopStop(null);
    setArmedComputerRevoke(null);
    setArmedBotGrantRevoke(null);
    setArmedSshDelete(null);
    setGrantComputer(null);
  }

  function openDetail(computer: Computer) {
    disarmComputerActions();
    setSelectedComputer(computer.id);
    setRenaming(null);
    queueMicrotask(() => {
      if (detailName?.isConnected) detailName.focus();
    });
  }

  function closeDetail() {
    if (headBusy()) return;
    const computer = selectedComputer();
    disarmComputerActions();
    setSelectedComputer(null);
    setRenaming(null);
    setPendingDetail(null);
    if (computer !== null) focusComputerRow(computer);
  }

  // A detail page is one step above the list for Escape too. The dialog owns
  // the layer above it, so every press moves exactly one page Back.
  createEffect(
    () => (props.shown && !addOpen() && selectedComputer() !== null ? selectedComputer() : null),
    (computer) => {
      if (computer === null) return;
      // A pending write owns the page: Escape stays on it instead of popping
      // the layer and letting the next press close the whole Settings.
      const layer = {
        id: "computer-detail",
        close: () => {
          if (headBusy()) release = openShortcutLayer(layer);
          else closeDetail();
        },
      };
      let release = openShortcutLayer(layer);
      return () => release();
    },
  );

  // A read can replace or withdraw the open Computer. Keep no stale page: go
  // back to the list and put the keyboard on a control that still exists.
  createEffect(
    () => {
      if (!props.shown || selectedComputer() === null) return "idle";
      return selected() === null ? "lost" : "present";
    },
    (state) => {
      if (state !== "lost") return;
      disarmComputerActions();
      setSelectedComputer(null);
      setRenaming(null);
      setPendingDetail(null);
      queueMicrotask(() => {
        if (!props.shown) return;
        if (addTrigger?.isConnected) addTrigger.focus();
        else focusDialogClose();
      });
    },
  );

  // Leaving the section is leaving its page: a later visit starts at the list,
  // while the add drafts (and their own navigation) stay where the User left
  // them.
  createEffect(
    () => props.shown,
    (shown) => {
      if (shown) return;
      disarmComputerActions();
      setSelectedComputer(null);
      setRenaming(null);
      setPendingDetail(null);
    },
  );

  // The list declares Add in the Settings head; a detail or an add step names
  // the open page and its Back there for both widths. A standalone section
  // keeps its own controls inline.
  const listAddAction = () => (
    <Button
      variant="quiet"
      class="computers-add-trigger"
      ariaLabel={t("settings.computers.add.title")}
      ref={(element) => {
        addTrigger = element;
      }}
      onClick={() => openAdd()}
    >
      <Icon name="plus" size="sm" />
      <span class="computers-add-trigger__full">{t("settings.computers.add.title")}</span>
      <span class="computers-add-trigger__short">{t("settings.computers.add.short")}</span>
    </Button>
  );
  const addStageTitle = (): string => {
    if (addStage() === "pair") return t("settings.computers.add.pair.title");
    if (addStage() === "hosted") return t("settings.computers.add.hosted");
    if (addStage() === "ssh") {
      return addOrigin() === "edit"
        ? t("settings.computers.ssh.edit.title")
        : t("settings.computers.ssh.title");
    }
    return t("settings.computers.add.title");
  };
  const headBusy = () => props.busy || savingRename() || sshBusy();
  const head = createMemo<SettingsSectionHead | null>(() => {
    if (!props.shown) return null;
    if (addOpen()) {
      return {
        title: addStageTitle(),
        backLabel: t("common.back"),
        onBack: addOrigin() === "add" ? backFromAdd : closeSshStage,
        backDisabled: headBusy(),
      };
    }
    if (selected()) {
      return {
        title: t("settings.computers.detail.title"),
        backLabel: t("settings.computers.backToComputers"),
        onBack: closeDetail,
        backDisabled: headBusy(),
      };
    }
    return props.onHead ? { action: listAddAction() } : null;
  });
  createEffect(
    () => head(),
    (value) => {
      props.onHead?.(value);
    },
  );
  onCleanup(() => {
    props.onHead?.(null);
  });

  function focusAddBack() {
    queueMicrotask(() => {
      if (addBack?.isConnected) addBack.focus();
    });
  }

  // An edit has no Back control of its own: the form's Cancel and Save are its
  // exits. Put the keyboard on the first field so the edit starts where the
  // User can change something.
  function focusSshEditor() {
    queueMicrotask(() => {
      const field = addBody?.querySelector<HTMLInputElement>('[name="ssh_name"]');
      if (field?.isConnected) field.focus();
      else focusAddBack();
    });
  }

  function openAdd() {
    setAddOrigin("add");
    setAddStage("choose");
    setAddOpen(true);
    focusAddBack();
  }

  // A navigation target asked for the add flow. The request is consumed the
  // moment this section shows it, so closing the flow never reopens it.
  createEffect(
    () => [props.shown, computerAddRequest()] as const,
    ([shown, requested]) => {
      if (!shown) return;
      if (!consumeComputerAdd(requested)) return;
      openAdd();
    },
  );

  function leaveAdd() {
    editReturnTo = null;
    setPendingDetail(null);
    setAddOpen(false);
    setAddStage("choose");
    setAddOrigin("add");
    focusAddTrigger();
  }

  // A paired Computer opens its detail page rather than dropping back to a
  // grey row. The add page closes first so the detail page owns the pane.
  function revealComputer(id: string): boolean {
    const computer = managed().find((known) => known.id === id);
    if (!computer) return false;
    editReturnTo = null;
    setAddOpen(false);
    setAddStage("choose");
    setAddOrigin("add");
    openDetail(computer);
    return true;
  }

  // The refreshed list may land just after the pair answers. Waiting on the id
  // keeps the User headed for the new Computer's page instead of the list.
  createEffect(
    () => {
      const id = pendingDetail();
      if (id === null) return null;
      return managed().some((known) => known.id === id) ? id : null;
    },
    (id) => {
      if (id === null) return;
      if (revealComputer(id)) setPendingDetail(null);
    },
  );

  function focusOption(stage: AddStage) {
    queueMicrotask(() => {
      const trigger = optionTriggers.get(stage);
      if (trigger?.isConnected) trigger.focus();
      else if (addBack?.isConnected) addBack.focus();
    });
  }

  function chooseAddStage(stage: AddStage) {
    if (stage === "ssh") props.state.setSshOpen(true);
    setAddStage(stage);
    focusAddBack();
  }

  function backFromAdd() {
    const stage = addStage();
    if (stage === "choose") {
      leaveAdd();
      return;
    }
    setAddStage("choose");
    focusOption(stage);
  }

  // The chooser and its forms each own a Back step above Settings. The SSH
  // editor has an explicit Cancel that owns the lifecycle of its credentials.
  createEffect(
    () => (props.shown && addOpen() && addOrigin() === "add" ? addStage() : null),
    (stage) => {
      if (!stage) return;
      const pane = addBody?.closest<HTMLElement>(".settings__pane");
      if (pane) pane.scrollTop = 0;
      const layer = {
        id: "add-computer",
        close: () => {
          if (headBusy()) release = openShortcutLayer(layer);
          else backFromAdd();
        },
      };
      let release = openShortcutLayer(layer);
      return () => release();
    },
  );

  // Editing an SSH Computer is its own one-step page above the detail page.
  createEffect(
    () => (props.shown && addOpen() && addOrigin() === "edit" ? addStage() : null),
    (stage) => {
      if (!stage) return;
      const layer = {
        id: "add-computer-edit",
        close: () => {
          if (headBusy()) release = openShortcutLayer(layer);
          else closeSshStage();
        },
      };
      let release = openShortcutLayer(layer);
      return () => release();
    },
  );

  // An SSH form closes itself after Save or Cancel; Settings only returns the
  // keyboard to the menu that opened an edit, or to Add for a new Computer.
  function closeSshStage() {
    if (headBusy()) return;
    setSshBusy(false);
    const target = editReturnTo;
    editReturnTo = null;
    setAddOpen(false);
    setAddStage("choose");
    setAddOrigin("add");
    if (target !== null) focusMenuTrigger(target);
    else focusAddTrigger();
  }

  async function createComputer() {
    const name = computerName().trim();
    if (name === "" || props.busy || desktopQuotaFull()) return;
    props.onNote(null);
    if (await props.onCreate({ name, sharing: computerSharing() })) {
      setComputerName("");
      setComputerSharing("exclusive");
      props.onNote("settings.computers.create.done");
      leaveAdd();
    }
  }

  function beginRename(computer: Computer) {
    dialog = sectionElement?.closest<HTMLElement>(".dialog") ?? dialog;
    setRenaming(computer.id);
    setRenameDraft(computer.name);
    focusRenameInput();
  }

  // The SSH form owns the settings a row cannot edit in place; its host, port,
  // credential, folder, and read-only change there.
  function editSsh(computer: Computer) {
    beginSshEdit(props.state, computer);
    editReturnTo = computer.id;
    setAddOrigin("edit");
    setAddStage("ssh");
    setAddOpen(true);
    focusSshEditor();
  }

  function cancelRename(restoreFocus = true) {
    const computer = renaming();
    setRenaming(null);
    setRenameDraft("");
    if (restoreFocus && computer !== null) focusMenuTrigger(computer);
  }

  async function saveRename() {
    const computer = renaming();
    const name = renameDraft().trim();
    if (computer === null || name === "" || props.busy || savingRename()) return;
    const target = props.computers.find((known) => known.id === computer);
    // The page belongs to one identity. A read that replaced it while the
    // editor was open must not write a different machine's name.
    if (!target) {
      cancelRename();
      return;
    }
    // Every Computer renames on the Server, so every device reads the same
    // name; an SSH Computer's name changes through its own command.
    const ssh = target.kind === "ssh";
    props.onNote(null);
    setSavingRename(true);
    let saved = false;
    try {
      saved = ssh
        ? await props.onUpdateSsh({ computer, name })
        : await props.onRename(computer, name);
    } finally {
      setSavingRename(false);
    }
    if (!renameForm?.isConnected) return;
    if (saved) {
      props.onNote(ssh ? "settings.computers.ssh.updated" : "settings.computers.rename.done");
      if (renameDraft().trim() === name) cancelRename(renameEditorOwnsFocus());
      else if (document.activeElement === document.body) focusRenameInput();
    } else if (renameEditorOwnsFocus()) {
      // A refused write keeps the draft in its editor; the Rename trigger does
      // not exist until that editor closes.
      focusRenameInput();
    }
  }

  function onRenameEditorKey(event: KeyboardEvent) {
    if (event.key !== "Escape") return;
    event.preventDefault();
    event.stopPropagation();
    if (!savingRename()) cancelRename();
  }

  // An exclusive Computer refuses a second Bot, so making it shared is how its
  // owner lets another one use it.
  async function shareComputer(computer: Computer) {
    if (props.busy) return;
    props.onNote(null);
    const shared =
      computer.kind === "ssh"
        ? await props.onUpdateSsh({ computer: computer.id, sharing: "shared" })
        : await props.onShare(computer.id);
    if (shared) props.onNote("settings.computers.share.done");
  }

  async function addComputer() {
    const code = pairingCode().trim();
    if (code === "" || props.busy) return;
    props.onNote(null);
    const id = await props.onAdd(code);
    if (id === null) return;
    setPairingCode("");
    props.onNote("settings.computers.add.done");
    if (!revealComputer(id)) setPendingDetail(id);
  }

  async function revokeComputer(computer: string) {
    if (props.busy) return;
    props.onNote(null);
    if (await props.onRevoke(computer)) {
      setArmedComputerRevoke(null);
      // Revoking this machine's own record also voids the shell state this
      // page read Connected from. Revoking any other Computer must leave this
      // machine's identity and pairing untouched.
      if (computer === pairedId()) {
        setConnected(false);
        setPairedHere(false);
        setPairedId(null);
        setConnectFailed(false);
        setConnecting(false);
      }
      props.onNote("settings.computers.remove.done");
    }
  }

  function beginGrant(computer: string) {
    firstGrant = undefined;
    setGrantComputer(computer);
    queueMicrotask(() => {
      if (firstGrant?.isConnected) firstGrant.focus();
    });
  }

  // Closing the picker puts the keyboard back on the control that opened it,
  // the way the row menus do.
  function focusGrantTrigger(computer: string) {
    queueMicrotask(() => {
      const trigger = grantTriggers.get(computer);
      if (trigger?.isConnected && !trigger.disabled) trigger.focus();
    });
  }

  function cancelGrant() {
    const computer = grantComputer();
    setGrantComputer(null);
    if (computer !== null) focusGrantTrigger(computer);
  }

  async function grantBot(computer: string, bot: string) {
    if (props.busy) return;
    props.onNote(null);
    if (await props.onGrantBot(computer, bot)) {
      setGrantComputer(null);
      props.onNote("settingsGrants.grant.done");
      // The granted Bot now has a row of its own; its row is the best place
      // for the keyboard after the picker closes.
      queueMicrotask(() => {
        const granted = botRows.get(`${computer}:${bot}:granted`);
        if (granted?.isConnected) granted.focus();
        else focusGrantTrigger(computer);
      });
    }
  }

  async function revokeBotGrant(computer: string, bot: string) {
    if (props.busy) return;
    props.onNote(null);
    if (await props.onRevokeBotGrant(computer, bot)) {
      setArmedBotGrantRevoke(null);
      props.onNote("settingsGrants.revoke.done");
      // The granted row is gone; the Computer's menu is the stable control the
      // keyboard returns to instead of the removed button.
      queueMicrotask(() => {
        const trigger = menuTriggers.get(computer);
        if (trigger?.isConnected && !trigger.disabled) trigger.focus();
        else focusDialogClose();
      });
    }
  }

  async function reset(computer: string) {
    if (props.busy) return;
    if (await props.onReset(computer)) {
      setArmedReset(null);
      props.onNote("settings.computers.reset.done");
    }
  }

  async function deleteDesktop(computer: string) {
    if (props.busy) return;
    props.onNote(null);
    if (await props.onDelete(computer)) {
      setArmedDesktopDelete(null);
      props.onNote("settings.computers.desktop.delete.done");
    }
  }

  // The Space removes an SSH Computer's sealed credential in the same
  // transaction that deletes the record.
  async function deleteSsh(computer: string) {
    if (props.busy) return;
    props.onNote(null);
    if (await props.onDelete(computer)) {
      setArmedSshDelete(null);
      props.onNote("settings.computers.ssh.delete.done");
    }
  }

  async function stopDesktop(computer: string) {
    if (props.busy) return;
    if (await props.onStop(computer)) setArmedDesktopStop(null);
  }

  function toggleBot(key: string) {
    setExpandedBots((current) =>
      current.includes(key) ? current.filter((known) => known !== key) : [...current, key],
    );
  }

  function toggleDevice(computer: string) {
    setOpenDevice((current) => (current === computer ? null : computer));
  }

  function statusTone(computer: Computer): "online" | "offline" | "wait" | "error" {
    if (isThisComputer(computer)) {
      if (connecting()) return "wait";
      return thisComputerOnline() || computer.online ? "online" : "offline";
    }
    if (computer.kind === "ssh") {
      if (computer.ssh_status === "ready" || computer.ssh_status === "connected") return "online";
      if (computer.ssh_status !== null && computer.ssh_status !== undefined) return "error";
      return "offline";
    }
    const workerBacked = computeSupported() && computer.kind === "hosted";
    const hosted = hostedWorkerState(computer, workerBacked || computerOffersScreen(computer));
    if (hosted === "awake") return "online";
    if (hosted === "starting" || hosted === "restoring") return "wait";
    if (hosted === "failed") return "error";
    if (hosted === "asleep") return "offline";
    return computer.online ? "online" : "offline";
  }

  function statusText(computer: Computer): string {
    if (isThisComputer(computer)) {
      if (connecting()) return t("settings.computers.connect.working");
      return thisComputerOnline() || computer.online ? t("chat.online") : t("chat.offline");
    }
    return stateWithRuntime(computer);
  }

  // A list row keeps its name column: an SSH failure's reason belongs to the
  // detail page, not to a 320px-wide line.
  function listStatusText(computer: Computer): string {
    if (
      computer.kind === "ssh" &&
      computer.ssh_status !== null &&
      computer.ssh_status !== undefined &&
      typeof computer.ssh_status === "object"
    ) {
      return t("computer.state.sshUnreachable");
    }
    return statusText(computer);
  }

  // Device permissions are a summary first: the card says whether the machine
  // answered, whether any permission was refused, and who the Bot's shell runs
  // as. The full list and the fence it implies sit behind the row.
  function deviceSummary(computer: Computer): string {
    if (computer.sandboxed === false) return t("settings.computers.device.machine");
    if (computer.sandboxed == null) return t("settings.computers.access.unknown");
    const permissions = computer.permissions ?? [];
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

  function botHasDetail(computer: Computer, known: Bot, granted: boolean): boolean {
    const access = accessFactsOf(known, computer);
    return (
      granted ||
      (computerOffersScreen(computer) && !granted) ||
      access.full_access ||
      access.grants.length > 0 ||
      access.read_grants.length > 0
    );
  }

  function renderBotRow(computer: Computer, known: Bot, granted: boolean) {
    // The keyed row owns this identity for its lifetime. Names, pictures and
    // access below still follow the live record.
    const key = untrack(() => `${computer.id}:${known.id}:${granted ? "granted" : "home"}`);
    const panelId = `computer-bot-${key}`;
    const expandable = () => botHasDetail(computer, known, granted);
    const armed = () => {
      const current = armedBotGrantRevoke();
      return (
        granted && current !== null && current.computer === computer.id && current.bot === known.id
      );
    };
    const open = () => armed() || expandedBots().includes(key);
    const access = () => accessOf(known, computer);
    const facts = () => accessFactsOf(known, computer);
    const name = () => botName(known);
    const body = (
      <>
        <BotAvatar name={known.name} picture={known.picture} size="md" />
        <span class="computer-bot__name">{name()}</span>
        <span class="computer-bot__access">{access()}</span>
      </>
    );
    return (
      <div class="computer-bot">
        <Show
          when={expandable()}
          fallback={<div class="computer-bot__row computer-bot__row--static">{body}</div>}
        >
          <button
            class="computer-bot__row"
            type="button"
            aria-expanded={open() ? "true" : "false"}
            aria-controls={panelId}
            aria-label={
              open()
                ? t("settings.computers.bot.hide", {
                    name: name(),
                  })
                : t("settings.computers.bot.show", {
                    name: name(),
                    access: access(),
                  })
            }
            ref={(element) => botRows.set(key, element)}
            onClick={() => toggleBot(key)}
          >
            {body}
            <Icon
              name={open() ? "chevron-up" : "chevron-down"}
              size="sm"
              class="computer-bot__chevron"
            />
          </button>
          <Show when={open()}>
            <div class="computer-bot__detail" id={panelId}>
              <Show when={facts().full_access}>
                <p class="computer-bot__note">
                  {t("settings.computers.bot.fullAccess", { name: name() })}
                </p>
              </Show>
              <Show when={facts().grants.length > 0}>
                <p class="computer-bot__paths mono">
                  {t("settings.computers.access.readWriteList", {
                    paths: facts().grants.join(", "),
                  })}
                </p>
              </Show>
              <Show when={facts().read_grants.length > 0}>
                <p class="computer-bot__paths mono">
                  {t("settings.computers.access.readOnlyList", {
                    paths: facts().read_grants.join(", "),
                  })}
                </p>
              </Show>
              <div class="computer-bot__actions">
                <Show when={computerOffersScreen(computer) && !granted}>
                  <Button
                    variant="quiet"
                    size="sm"
                    disabled={props.busy}
                    onClick={() => props.onOpenDesktop(known.id)}
                  >
                    <Icon name="monitor" size="sm" />
                    {t("settings.computers.bot.openScreen", { name: name() })}
                  </Button>
                </Show>
                <Show when={granted}>
                  {/* One instance owns both the Revoke trigger and its
                      confirmation, so arming moves focus to Cancel and Escape
                      returns to the button instead of closing Settings. */}
                  <InlineConfirm
                    armed={armed()}
                    label={t("settingsGrants.revoke.confirm")}
                    ariaLabel={t("settingsGrants.revoke.label", {
                      name: name(),
                      computer: displayName(computer),
                    })}
                    confirmLabel={t("settingsGrants.revoke.confirm")}
                    hint={t("settingsGrants.revoke.hint", {
                      name: name(),
                      computer: displayName(computer),
                    })}
                    disabled={props.busy}
                    fallback={() => botRows.get(key) ?? menuTriggers.get(computer.id)}
                    onArm={() => {
                      setExpandedBots((current) =>
                        current.includes(key) ? current : [...current, key],
                      );
                      setArmedBotGrantRevoke({ computer: computer.id, bot: known.id });
                    }}
                    onCancel={() => setArmedBotGrantRevoke(null)}
                    onConfirm={() => revokeBotGrant(computer.id, known.id)}
                  />
                </Show>
              </div>
            </div>
          </Show>
        </Show>
      </div>
    );
  }

  // The Space this page shows, when the Space reports a name. The Add card and
  // the Remove action name it so a User with several Spaces never guesses.
  const currentSpaceName = () => props.spaceName?.trim() || null;

  const removeFromLabel = (): string => {
    const space = currentSpaceName();
    return space === null
      ? t("settings.computers.removeFrom.thisSpace")
      : t("settings.computers.removeFrom", { space });
  };

  // First-time setup is the one thing a reader must not hunt for: this machine
  // can join the Space before any Computer is listed. Once the Space lists the
  // same id, the Computer's own page owns its status.
  const showThisComputerSetup = () => pairingBridge() !== null && thisComputer() === null;

  const canGrant = (computer: Computer): boolean =>
    (computer.kind === "local" || computer.kind === "ssh") &&
    !grantBlocked(computer) &&
    grantCandidatesOf(computer).length > 0;

  // Three different actions share one bottom line. A Local Computer is only
  // disconnected: its record, Bots, and grants stay. A Hosted or SSH Computer
  // with no Bot on it is deleted outright.
  type Removal = "revoke" | "desktop" | "ssh";
  const removalOf = (computer: Computer): Removal | null => {
    if (localSpaceOwn(computer)) return null;
    if (computer.kind === "local") return "revoke";
    if (
      (computer.kind === "hosted" || computer.kind === "ssh") &&
      !computer.space &&
      botsOn(computer).length === 0
    ) {
      return computer.kind === "ssh" ? "ssh" : "desktop";
    }
    return null;
  };

  const removalLabel = (removal: Removal): string => {
    if (removal === "revoke") return removeFromLabel();
    if (removal === "ssh") return t("settings.computers.ssh.delete");
    return t("settings.computers.desktop.delete");
  };

  const removalConfirm = (removal: Removal, computer: Computer): string => {
    if (removal === "revoke") {
      return removeFromLabel();
    }
    if (removal === "ssh") {
      return t("settings.computers.ssh.delete.armed", { name: displayName(computer) });
    }
    return t("settings.computers.desktop.delete.armed", { name: displayName(computer) });
  };

  const removalHint = (removal: Removal, computer: Computer): string => {
    if (removal === "revoke") {
      return t("settings.computers.remove.hint");
    }
    if (removal === "ssh") return t("settings.computers.ssh.delete.hint");
    return t("settings.computers.desktop.delete.hint");
  };

  const removalArmed = (removal: Removal, computer: Computer): boolean => {
    if (removal === "revoke") return armedComputerRevoke() === computer.id;
    if (removal === "ssh") return armedSshDelete() === computer.id;
    return armedDesktopDelete() === computer.id;
  };

  function renderRenameEditor(computer: Computer) {
    const inputId = `computer-rename-${computer.id}`;
    return (
      <Show when={renaming() === computer.id}>
        <fieldset
          class="computer-device__rename"
          aria-label={t("settings.computers.rename")}
          ref={(element) => {
            renameForm = element;
          }}
          onKeyDown={onRenameEditorKey}
        >
          <Field label={t("settings.computers.rename.name")} forId={inputId}>
            <Input
              ref={setRenameInput}
              id={inputId}
              name="computer_rename"
              maxlength={64}
              value={renameDraft()}
              onInput={(event) => setRenameDraft(event.currentTarget.value)}
              onKeyDown={(event) => {
                if (event.key !== "Enter") return;
                event.preventDefault();
                void saveRename();
              }}
            />
          </Field>
          <SubpageFormFoot
            cancelLabel={t("common.cancel")}
            onCancel={() => cancelRename()}
            confirmLabel={t("common.save")}
            busy={props.busy || savingRename()}
            confirmDisabled={renameDraft().trim() === ""}
            onConfirm={() => void saveRename()}
          />
        </fieldset>
      </Show>
    );
  }

  function renderBots(computer: Computer) {
    const home = homeBotsOf(computer);
    const granted = grantedBotsOf(computer);
    return (
      <div class="computer-bots">
        <div class="computer-bots__titlebar">
          <h3 class="computer-bots__title">{t("settings.computers.bots.title")}</h3>
          <Show when={canGrant(computer)}>
            <Button
              variant="quiet"
              size="sm"
              class="computer-bots__grant"
              ariaLabel={rowActionLabel(
                t("settings.computers.bots.authorize"),
                displayName(computer),
              )}
              ref={(element) => grantTriggers.set(computer.id, element)}
              disabled={props.busy}
              onClick={() => beginGrant(computer.id)}
            >
              <Icon name="plus" size="sm" />
              {t("settings.computers.bots.authorize")}
            </Button>
          </Show>
        </div>

        <Show
          when={home.length + granted.length > 0}
          fallback={<p class="computer-bots__empty">{t("settings.computers.bots.none")}</p>}
        >
          <Show when={granted.length > 0 && home.length > 0}>
            <div class="computer-bots__head">
              <span>{t("settingsGrants.home")}</span>
              <span>{t("settings.computers.access.heading")}</span>
            </div>
          </Show>
          <For each={home}>{(known) => renderBotRow(computer, known, false)}</For>
          <Show when={granted.length > 0}>
            <div class="computer-bots__head computer-bots__head--sub">
              <span>{t("settingsGrants.granted")}</span>
              <span>{t("settings.computers.access.heading")}</span>
            </div>
            <For each={granted}>{(known) => renderBotRow(computer, known, true)}</For>
          </Show>
        </Show>

        <Show when={canGrant(computer) && grantComputer() === computer.id}>
          <div class="computer-grant">
            <span class="row__meta">{t("settingsGrants.grant.choose")}</span>
            <div class="computer-grant__choices">
              <For each={grantCandidatesOf(computer)}>
                {(known) => (
                  <Button
                    ref={(element) => {
                      firstGrant ??= element;
                    }}
                    variant="soft"
                    size="sm"
                    ariaLabel={t("settingsGrants.grant.label", {
                      name: botName(known),
                      computer: displayName(computer),
                    })}
                    disabled={props.busy}
                    onClick={() => void grantBot(computer.id, known.id)}
                  >
                    <BotAvatar name={known.name} picture={known.picture} size="sm" />
                    {botName(known)}
                  </Button>
                )}
              </For>
              <Button variant="quiet" size="sm" disabled={props.busy} onClick={() => cancelGrant()}>
                {t("common.cancel")}
              </Button>
            </div>
          </div>
        </Show>
      </div>
    );
  }

  // A Hosted Computer's screen size is offered only when its runtime declares a
  // Screen: a process-local Hosted Computer has none, while the worker-backed
  // Default Computer does. The write is one command; while it is in flight the
  // control shows the chosen tier, and a refusal puts back the confirmed value.
  const [screenGeometryDraft, setScreenGeometryDraft] = createSignal<{
    computer: string;
    geometry: ScreenGeometry;
  } | null>(null);

  function screenGeometryOf(computer: Computer): ScreenGeometry {
    const draft = screenGeometryDraft();
    if (draft !== null && draft.computer === computer.id) return draft.geometry;
    return computer.screen_geometry ?? "standard";
  }

  async function chooseScreenGeometry(computer: Computer, geometry: ScreenGeometry): Promise<void> {
    // The Space applies the resolution to a running desktop, so an offline
    // Computer refuses it; the control stays disabled until it is awake.
    if (props.busy || !computer.online || screenGeometryOf(computer) === geometry) return;
    props.onNote(null);
    setScreenGeometryDraft({ computer: computer.id, geometry });
    if (await props.onSetScreenGeometry(computer, geometry)) {
      setScreenGeometryDraft(null);
      props.onNote("settings.computers.screen.saved");
      return;
    }
    setScreenGeometryDraft(null);
  }

  function renderScreenGeometry(computer: Computer) {
    return (
      <Show when={computerOffersScreen(computer)}>
        <div class="computer-policy">
          <h3 class="computer-bots__title">{t("settings.computers.screen.title")}</h3>
          <p class="computer-policy__hint">{t("settings.computers.screen.hint")}</p>
          <Show when={!computer.online}>
            <p class="computer-policy__hint">{t("settings.computers.screen.offline")}</p>
          </Show>
          <SegmentedControl<ScreenGeometry>
            label={t("settings.computers.screen.title")}
            value={screenGeometryOf(computer)}
            disabled={props.busy || !computer.online}
            items={[
              {
                value: "standard",
                label: t("settings.computers.screen.standard"),
              },
              {
                value: "hd",
                label: t("settings.computers.screen.hd"),
              },
            ]}
            onChange={(geometry) => void chooseScreenGeometry(computer, geometry)}
          />
        </div>
      </Show>
    );
  }

  // The owner's explicit choice, or the server's default while none was made.
  function executionPolicyOf(computer: Computer): LocalExecutionPolicy {
    const draft = policyDraft();
    if (draft !== null && draft.computer === computer.id) return draft.policy;
    return computer.execution_policy ?? "ask_first";
  }

  async function chooseExecutionPolicy(
    computer: Computer,
    policy: LocalExecutionPolicy,
  ): Promise<void> {
    if (props.busy || executionPolicyOf(computer) === policy) return;
    props.onNote(null);
    setPolicyDraft({ computer: computer.id, policy });
    if (await props.onSetExecutionPolicy(computer, policy)) {
      // The refreshed record is the confirmed value; dropping the draft lets
      // the next read speak for itself.
      setPolicyDraft(null);
      props.onNote("settings.computers.policy.saved");
      return;
    }
    // A refused write keeps the control on the value the Space confirmed.
    setPolicyDraft(null);
  }

  function renderExecutionPolicy(computer: Computer) {
    return (
      <Show when={computer.kind === "local"}>
        <div class="computer-policy">
          <h3 class="computer-bots__title">{t("settings.computers.policy.title")}</h3>
          <p class="computer-policy__hint">{t("settings.computers.policy.hint")}</p>
          <div class="rows" role="radiogroup" aria-label={t("settings.computers.policy.title")}>
            <For each={POLICY_ORDER}>
              {(policy) => (
                <Radio
                  class="row settings-choice"
                  name={`computer_execution_policy_${computer.id}`}
                  value={policy}
                  checked={executionPolicyOf(computer) === policy}
                  disabled={props.busy}
                  onChange={() => void chooseExecutionPolicy(computer, policy)}
                >
                  <span class="settings-choice__icon">
                    <Icon name={POLICY_CHOICES[policy].icon} size="sm" />
                  </span>
                  <span class="row__text">
                    <span class="row__name">{t(POLICY_CHOICES[policy].label)}</span>
                    <span class="row__meta">{t(POLICY_CHOICES[policy].hint)}</span>
                  </span>
                </Radio>
              )}
            </For>
          </div>
        </div>
      </Show>
    );
  }

  // Only the owner of a Local Computer changes its working directory. Another
  // User reads no path and no control for a machine they do not own.
  const ownsComputer = (computer: Computer) => computer.owner === props.account.id;
  // Opening the working directory is the desktop shell's own action on this
  // machine. A browser has no folder to open, and another machine's path is
  // not here; the shell also owns the pairing check.
  const canOpenWorkspace = (computer: Computer) =>
    isThisComputer(computer) && typeof bridge()?.openLocalWorkspace === "function";
  const editingWorkspace = (computer: Computer) => {
    const draft = workspaceDraft();
    return draft !== null && draft.computer === computer.id;
  };
  // The path the edit form holds, or the path the Space confirmed.
  function workspaceDraftOf(computer: Computer): string {
    const draft = workspaceDraft();
    if (draft !== null && draft.computer === computer.id) return draft.value;
    return computer.workspace;
  }

  function patchWorkspaceDraft(computer: Computer, value: string) {
    setWorkspaceDraft({ computer: computer.id, value });
    setWorkspaceError(null);
  }

  function beginWorkspaceEdit(computer: Computer) {
    if (computer.online !== true || props.busy) return;
    setWorkspaceDraft({ computer: computer.id, value: computer.workspace });
    setWorkspaceError(null);
    setWorkspaceOpenError(null);
  }

  function cancelWorkspaceEdit() {
    setWorkspaceDraft(null);
    setWorkspaceError(null);
  }

  async function saveWorkspace(computer: Computer): Promise<void> {
    if (props.busy || workspaceSaving()) return;
    // Capture the path the User saw before the write, so a list update or an
    // in-place Computer object cannot turn the old directory into the new one.
    const previous = computer.workspace;
    const next = workspaceDraftOf(computer).trim();
    if (next === "" || next === previous) return;
    setWorkspaceSaving(true);
    setWorkspaceError(null);
    props.onNote(null);
    let outcome: WriteOutcome;
    try {
      outcome = await props.onSetWorkspace(computer, next);
    } catch (reason) {
      outcome = { ok: false, error: reason };
    }
    setWorkspaceSaving(false);
    if (!outcome.ok) {
      setWorkspaceError(
        invalidArgumentReason(outcome.error) ?? t("settings.computers.workspace.error"),
      );
      return;
    }
    setWorkspaceDraft(null);
    // The Space answers the canonical directory; prefer it over the typed text
    // when the refreshed list already carries it.
    const updated = props.computers.find((known) => known.id === computer.id);
    const saved =
      updated !== undefined && updated.workspace !== previous ? updated.workspace : next;
    props.onNote(
      previous === ""
        ? { key: "settings.computers.workspace.savedFresh", params: { next: saved } }
        : { key: "settings.computers.workspace.saved", params: { next: saved, previous } },
    );
  }

  // The shell reads the saved Workspace and opens it in the file manager. A
  // refusal stays on the row as a quiet sentence rather than a banner.
  async function openWorkspace(): Promise<void> {
    if (props.busy || workspaceOpening()) return;
    const viewing = selectedComputer();
    setWorkspaceOpenError(null);
    setWorkspaceOpening(true);
    const result = await openLocalWorkspaceOnThisComputer();
    setWorkspaceOpening(false);
    if (result.ok || selectedComputer() !== viewing) return;
    // The shell's own sentence names the real cause, such as an unplugged
    // drive; only a refusal without one falls back to the generic hint.
    const reason = result.error?.trim() ?? "";
    setWorkspaceOpenError(reason !== "" ? reason : t("settings.computers.workspace.openFailed"));
  }

  function renderWorkspace(computer: Computer) {
    return (
      <Show when={computer.kind === "local" && ownsComputer(computer)}>
        <div class="computer-working-dir">
          <h3 class="computer-bots__title">{t("settings.computers.workspace.title")}</h3>
          <Show
            when={editingWorkspace(computer)}
            fallback={
              <div class="computer-working-dir__row">
                <span
                  class="mono computer-working-dir__path"
                  title={computer.workspace === "" ? undefined : computer.workspace}
                >
                  {computer.workspace.trim() === "" ? "—" : computer.workspace}
                </span>
                <Show when={canOpenWorkspace(computer)}>
                  <Button
                    variant="quiet"
                    size="sm"
                    disabled={props.busy || workspaceOpening()}
                    onClick={() => void openWorkspace()}
                  >
                    {t("settings.computers.workspace.open")}
                  </Button>
                </Show>
                <Button
                  variant="quiet"
                  size="sm"
                  disabled={props.busy || computer.online !== true}
                  onClick={() => beginWorkspaceEdit(computer)}
                >
                  {t("settings.computers.workspace.change")}
                </Button>
              </div>
            }
          >
            <form
              class="computer-working-dir__edit"
              onSubmit={(event) => {
                event.preventDefault();
                void saveWorkspace(computer);
              }}
            >
              <FolderField
                id={`computer-workspace-${computer.id}`}
                name="computer_workspace"
                ariaLabel={t("settings.computers.workspace.title")}
                computerId={computer.id}
                value={workspaceDraftOf(computer)}
                disabled={props.busy || workspaceSaving()}
                onInput={(value) => patchWorkspaceDraft(computer, value)}
              />
              <div class="field-row">
                <Button
                  type="submit"
                  disabled={
                    props.busy ||
                    workspaceSaving() ||
                    workspaceDraftOf(computer).trim() === "" ||
                    workspaceDraftOf(computer).trim() === computer.workspace
                  }
                >
                  {t("common.save")}
                </Button>
                <Button
                  variant="quiet"
                  disabled={props.busy || workspaceSaving()}
                  onClick={cancelWorkspaceEdit}
                >
                  {t("common.cancel")}
                </Button>
              </div>
            </form>
          </Show>
          <Show when={computer.online !== true}>
            <p class="computer-working-dir__offline" role="status">
              {t("settings.computers.workspace.offline")}
            </p>
          </Show>
          <Show when={workspaceOpenError()}>
            {(message) => (
              <p class="computer-working-dir__open-error" role="status">
                {message()}
              </p>
            )}
          </Show>
          <Show when={workspaceError()}>
            {(message) => (
              <p class="field__error" role="alert">
                {message()}
              </p>
            )}
          </Show>
          <p class="computer-working-dir__hint">{t("settings.computers.workspace.hint")}</p>
        </div>
      </Show>
    );
  }

  const canGuidePermission = (computer: Computer, permission: { kind: string; state: string }) =>
    props.onRequestPermission !== undefined &&
    computer.kind === "local" &&
    computer.online === true &&
    permission.state !== "granted" &&
    (permission.kind === "accessibility" || permission.kind === "screen_recording");

  async function requestPermission(computer: Computer, permission: string, openSettings: boolean) {
    if (props.onRequestPermission === undefined || permissionBusy() !== null) return;
    const key = `${computer.id}:${permission}:${openSettings ? "settings" : "guide"}`;
    setPermissionBusy(key);
    setPermissionFeedback(null);
    try {
      const message = await props.onRequestPermission(computer, permission, openSettings);
      if (selectedComputer() === computer.id) {
        setPermissionFeedback(
          message !== ""
            ? message
            : t(
                openSettings
                  ? "computer.permissions.settingsOpened"
                  : "computer.permissions.guideOpened",
              ),
        );
      }
    } catch (reason) {
      if (selectedComputer() === computer.id) {
        setPermissionFeedback(invalidArgumentReason(reason) ?? t("computer.permissions.failed"));
      }
    } finally {
      if (selectedComputer() === computer.id) setPermissionBusy(null);
    }
  }

  function renderPermission(computer: Computer) {
    return (
      <Show when={computer.kind === "local"}>
        <div class="computer-device__permission-block">
          <button
            class="computer-device__permission"
            type="button"
            aria-expanded={openDevice() === computer.id ? "true" : "false"}
            aria-controls={`computer-device-${computer.id}`}
            onClick={() => toggleDevice(computer.id)}
          >
            <Icon name="shield" size="sm" />
            <span class="computer-device__permission-label">
              {t("settings.computers.device.title")}
            </span>
            <span class="computer-device__permission-summary">{deviceSummary(computer)}</span>
            <Icon
              name={openDevice() === computer.id ? "chevron-up" : "chevron-down"}
              size="sm"
              class="computer-device__permission-chevron"
            />
          </button>
          <Show when={openDevice() === computer.id}>
            <div class="computer-device__permission-detail" id={`computer-device-${computer.id}`}>
              <Show when={(computer.permissions?.length ?? 0) > 1 || computer.sandboxed !== true}>
                <ul class="computer-device__permissions">
                  <For each={computer.permissions ?? []}>
                    {(permission) => {
                      const guideKey = () => `${computer.id}:${permission.kind}:guide`;
                      const settingsKey = () => `${computer.id}:${permission.kind}:settings`;
                      return (
                        <li class="computer-device__permission-row">
                          <span>
                            {permissionKind(permission.kind)} · {permissionState(permission.state)}
                          </span>
                          <Show when={canGuidePermission(computer, permission)}>
                            <span class="computer-device__permission-actions">
                              <button
                                type="button"
                                class="computer-device__permission-action"
                                disabled={permissionBusy() !== null}
                                onClick={() =>
                                  void requestPermission(computer, permission.kind, false)
                                }
                              >
                                {permissionBusy() === guideKey()
                                  ? t("computer.permissions.opening")
                                  : t("computer.permissions.request")}
                              </button>
                              <button
                                type="button"
                                class="computer-device__permission-action"
                                disabled={permissionBusy() !== null}
                                onClick={() =>
                                  void requestPermission(computer, permission.kind, true)
                                }
                              >
                                {permissionBusy() === settingsKey()
                                  ? t("computer.permissions.opening")
                                  : t("computer.permissions.openSettings")}
                              </button>
                            </span>
                          </Show>
                        </li>
                      );
                    }}
                  </For>
                </ul>
                <Show
                  when={
                    isWindowsComputer(computer) &&
                    (computer.permissions ?? []).some((permission) =>
                      canGuidePermission(computer, permission),
                    )
                  }
                >
                  <p class="computer-device__permission-hint">
                    {t("computer.permissions.windowsHint")}
                  </p>
                </Show>
                <Show when={permissionFeedback()}>
                  {(feedback) => (
                    <p class="computer-device__permission-feedback" role="status">
                      {feedback()}
                    </p>
                  )}
                </Show>
              </Show>
              <p>
                {t("computer.appControl.title")} ·{" "}
                {computer.app_control
                  ? `${t("computer.appControl.available")} · ${t("computer.appControl.ownerOnly")}`
                  : t("computer.appControl.unavailable")}
              </p>
              <Show when={computer.sandboxed !== true}>
                <p>
                  {computer.sandboxed === false
                    ? t("settings.computers.device.machineBoundary")
                    : t("settings.computers.device.unknownBoundary")}
                </p>
              </Show>
            </div>
          </Show>
        </div>
      </Show>
    );
  }

  function renderFacts(computer: Computer) {
    // A Local Computer's working directory is its own row above; Details keeps
    // the workspace only for Hosted and SSH Computers so the path appears once.
    const showsWorkspace = computer.kind !== "local" && computer.workspace.trim() !== "";
    return (
      <Show when={computer.kind === "ssh" || showsWorkspace}>
        <Disclosure
          class="computer-device__details"
          summary={
            <>
              <Icon name="info" size="sm" />
              <span>{t("settings.computers.details")}</span>
            </>
          }
        >
          <div class="computer-device__facts">
            <Show when={showsWorkspace}>
              <DetailRow label={t("bot.computer.workspace")}>
                <span class="mono">{workspaceOf(computer)}</span>
              </DetailRow>
            </Show>
            <Show when={computer.kind === "ssh"}>
              <DetailRow label={t("computer.appControl.access")}>{sshAccess(computer)}</DetailRow>
            </Show>
          </div>
        </Disclosure>
      </Show>
    );
  }

  // The Computer MCP servers this machine reported are read-only here: their
  // commands and environment stay on the owner's machine. The row names each
  // server, its state, and its last known tool count. An absent list means the
  // server list was not reported (offline, older daemon, or another owner's
  // machine); a known empty list means the machine configured none.
  function renderMcpServers(computer: Computer) {
    const servers = () => computer.mcp_servers;
    return (
      <Show when={computer.kind !== "ssh"}>
        <section class="computer-mcp" aria-label={t("settings.computers.mcp.title")}>
          <div class="computer-mcp__head">
            <h3 class="computer-mcp__title">{t("settings.computers.mcp.title")}</h3>
            <span class="computer-mcp__badge">{t("settings.computers.mcp.readOnly")}</span>
          </div>
          <p class="computer-mcp__hint">{t("settings.computers.mcp.hint")}</p>
          <Show when={computer.mcp_error}>
            {(error) => (
              <p class="computer-mcp__error" role="alert">
                {t("settings.computers.mcp.configError", { error: error() })}
              </p>
            )}
          </Show>
          <Show
            when={servers()}
            fallback={<p class="computer-mcp__unknown">{t("settings.computers.mcp.unknown")}</p>}
          >
            {(list) => (
              <Show
                when={list().length > 0}
                fallback={
                  <Show when={!computer.mcp_error}>
                    <p class="computer-mcp__empty">{t("settings.computers.mcp.empty")}</p>
                  </Show>
                }
              >
                <ul class="computer-mcp__list">
                  <For each={list()}>
                    {(server) => (
                      <li class="computer-mcp__row">
                        <span class="computer-mcp__name">{server.name}</span>
                        <span class={`computer-mcp__state is-${server.state}`}>
                          {t(mcpStateKey(server.state))}
                        </span>
                        <span class="computer-mcp__tools">
                          {server.tool_count == null
                            ? t("settings.computers.mcp.toolsUnknown")
                            : t(
                                server.tool_count === 1
                                  ? "settings.computers.mcp.tools.one"
                                  : "settings.computers.mcp.tools.other",
                                { count: server.tool_count },
                              )}
                        </span>
                      </li>
                    )}
                  </For>
                </ul>
              </Show>
            )}
          </Show>
        </section>
      </Show>
    );
  }

  // The stop and reset confirmations name the background processes that end
  // with the machine. A list that is empty, or a read that failed and answered
  // zero, keeps the plain wording instead of inventing sessions.
  function stopConfirmCopy(computer: Computer): string {
    const name = displayName(computer);
    const count = runningOn(computer.id);
    if (count === null || count === 0) {
      return t("settings.computers.desktop.stop.confirm", { name });
    }
    return t(
      count === 1
        ? "settings.computers.desktop.stop.confirmProcesses.one"
        : "settings.computers.desktop.stop.confirmProcesses.other",
      { name, count },
    );
  }
  function stopHintCopy(computer: Computer): string {
    const count = runningOn(computer.id);
    if (count === null) return t("settings.computers.desktop.stop.hintUnknown");
    if (count === 0) return t("settings.computers.desktop.stop.hint");
    return t(
      count === 1
        ? "settings.computers.desktop.stop.hintProcesses.one"
        : "settings.computers.desktop.stop.hintProcesses.other",
      { count },
    );
  }
  function resetConfirmCopy(computer: Computer): string {
    const name = displayName(computer);
    const count = runningOn(computer.id);
    if (count === null || count === 0) return t("settings.computers.reset.confirm", { name });
    return t(
      count === 1
        ? "settings.computers.reset.confirmProcesses.one"
        : "settings.computers.reset.confirmProcesses.other",
      { name, count },
    );
  }
  function resetHintCopy(computer: Computer): string {
    const count = runningOn(computer.id);
    if (count === null) return t("settings.computers.reset.hintUnknown");
    if (count === 0) return t("settings.computers.reset.hint");
    return t(
      count === 1
        ? "settings.computers.reset.hintProcesses.one"
        : "settings.computers.reset.hintProcesses.other",
      { count },
    );
  }

  function renderConfirmations(computer: Computer) {
    return (
      <div class="computer-device__confirmations">
        <Show when={canStop(computer)}>
          <InlineConfirm
            armed={armedDesktopStop() === computer.id}
            label={t("settings.computers.desktop.stop")}
            confirmLabel={stopConfirmCopy(computer)}
            hint={stopHintCopy(computer)}
            hiddenTrigger
            tone="neutral"
            disabled={props.busy}
            fallback={() => menuTriggers.get(computer.id)}
            onArm={() => armDesktopStop(computer.id)}
            onCancel={() => setArmedDesktopStop(null)}
            onConfirm={() => stopDesktop(computer.id)}
          />
        </Show>
        <Show when={resettable(computer)}>
          <InlineConfirm
            armed={armedReset() === computer.id}
            label={t("bot.computer.reset")}
            confirmLabel={resetConfirmCopy(computer)}
            hint={resetHintCopy(computer)}
            hiddenTrigger
            tone="neutral"
            disabled={props.busy}
            fallback={() => menuTriggers.get(computer.id)}
            onArm={() => armReset(computer.id)}
            onCancel={() => setArmedReset(null)}
            onConfirm={() => reset(computer.id)}
          />
        </Show>
      </div>
    );
  }

  function renderRemoval(computer: Computer) {
    const removal = removalOf(computer);
    if (removal === null) return null;
    return (
      <div class="computers-detail__remove">
        <InlineConfirm
          armed={removalArmed(removal, computer)}
          label={removalLabel(removal)}
          ariaLabel={rowActionLabel(removalLabel(removal), displayName(computer))}
          confirmLabel={removalConfirm(removal, computer)}
          hint={removalHint(removal, computer)}
          actionVariant="ghost-danger"
          actionClass="computers-detail__remove-trigger"
          disabled={props.busy}
          fallback={() => addTrigger ?? null}
          onArm={() => {
            if (removal === "revoke") setArmedComputerRevoke(computer.id);
            else if (removal === "ssh") setArmedSshDelete(computer.id);
            else setArmedDesktopDelete(computer.id);
          }}
          onCancel={() => {
            if (removal === "revoke") setArmedComputerRevoke(null);
            else if (removal === "ssh") setArmedSshDelete(null);
            else setArmedDesktopDelete(null);
          }}
          onConfirm={() => {
            if (removal === "revoke") return revokeComputer(computer.id);
            if (removal === "ssh") return deleteSsh(computer.id);
            return deleteDesktop(computer.id);
          }}
        />
      </div>
    );
  }

  // The pair's Next step, shared by the add form and an offline Local
  // Computer's detail page. The commands stay code literals, never catalog
  // copy, so the same words reach every locale.
  function onlineCommands(before: string) {
    return (
      <>
        {before} <code class="mono">neha computer service install</code>{" "}
        {t("settings.computers.pair.next.linux")} <code class="mono">neha computer run</code>{" "}
        {t("settings.computers.pair.next.after")}
      </>
    );
  }

  function menuItems(computer: Computer) {
    const name = displayName(computer);
    return [
      ...(computer.kind === "ssh"
        ? [
            {
              label: t("settings.computers.ssh.edit"),
              ariaLabel: rowActionLabel(t("settings.computers.ssh.edit"), name),
              disabled: props.busy,
              onSelect: () => editSsh(computer),
            },
            {
              label: t("settings.computers.ssh.test.connection"),
              ariaLabel: rowActionLabel(t("settings.computers.ssh.test.connection"), name),
              disabled: props.busy,
              onSelect: () => void testSshConnection(props, computer),
            },
          ]
        : []),
      ...(computer.kind === "local" ||
      ((computer.kind === "hosted" || computer.kind === "ssh") && !computer.space)
        ? [
            {
              label: t("settings.computers.rename"),
              ariaLabel: rowActionLabel(t("settings.computers.rename"), name),
              disabled: props.busy,
              onSelect: () => beginRename(computer),
            },
          ]
        : []),
      ...((computer.kind === "hosted" || computer.kind === "ssh") &&
      !computer.space &&
      computer.sharing === "exclusive"
        ? [
            {
              label: t("settings.computers.share"),
              ariaLabel: rowActionLabel(t("settings.computers.share"), name),
              disabled: props.busy,
              onSelect: () => void shareComputer(computer),
            },
          ]
        : []),
      ...(canWake(computer)
        ? [
            {
              label: t("settings.computers.desktop.wake"),
              ariaLabel: rowActionLabel(t("settings.computers.desktop.wake"), name),
              disabled: props.busy,
              onSelect: () => void props.onWake(computer.id),
            },
          ]
        : []),
      ...(canStop(computer)
        ? [
            {
              label: t("settings.computers.desktop.stop"),
              ariaLabel: rowActionLabel(t("settings.computers.desktop.stop"), name),
              disabled: props.busy,
              onSelect: () => armDesktopStop(computer.id),
            },
          ]
        : []),
      ...(resettable(computer)
        ? [
            {
              label: t("bot.computer.reset"),
              ariaLabel: rowActionLabel(t("bot.computer.reset"), name),
              disabled: props.busy,
              onSelect: () => armReset(computer.id),
            },
          ]
        : []),
    ];
  }

  function renderDetail(computer: Computer) {
    // A pending write changes what this page shows without a new Computer
    // record. Read through accessors so the open page updates instead of
    // freezing its first render.
    const name = () => displayName(computer);
    const items = () => menuItems(computer);
    return (
      <div class="computers-detail" data-computer={computer.id}>
        <Show when={!props.onHead}>
          <IconButton
            icon="chevron-left"
            label={t("settings.computers.backToComputers")}
            class="page__back settings__back"
            onClick={closeDetail}
          />
        </Show>

        <div class="computer-device__head">
          <span class="computer-device__icon" aria-hidden="true">
            <Icon name={computer.kind === "ssh" ? "server" : "monitor"} size="lg" />
          </span>
          <div class="computer-device__id">
            <div class="computer-device__line">
              <h2
                class="row__name computer-device__name computers-detail__name"
                tabindex="-1"
                ref={(element) => {
                  detailName = element;
                }}
              >
                {name()}
              </h2>
              <span class={`computer-state is-${statusTone(computer)}`}>
                <span class="computer-state__dot" aria-hidden="true" />
                {statusText(computer)}
              </span>
              <Show when={isThisComputer(computer)}>
                <Badge>{t("settings.computers.thisComputer")}</Badge>
              </Show>
            </div>
            <Show
              when={
                computer.kind === "local" &&
                !computer.online &&
                !localSpaceOwn(computer) &&
                !isThisComputer(computer)
              }
            >
              <p class="row__meta computer-device__meta">
                {onlineCommands(t("settings.computers.detail.offline.before"))}
              </p>
            </Show>
            <p class="row__meta computer-device__meta">
              {kindOf(computer)} · {sharingOf(computer)}
            </p>
            <Show
              when={!props.isLocalDeployment && computer.kind === "hosted" && computeSupported()}
            >
              <p class="row__meta computer-device__meta">
                {computeRate() > 0
                  ? t("settings.computers.compute.rate", {
                      rate: formatHourlyRate(computeRate()),
                    })
                  : t("settings.computers.compute.free")}
              </p>
            </Show>
            <Show
              when={
                !props.isLocalDeployment &&
                computer.kind === "hosted" &&
                computeSupported() &&
                props.computersCapability.compute_paused === true
              }
            >
              <p class="row__meta computer-device__meta">
                {t("settings.computers.compute.paused")}
              </p>
            </Show>
            <Show when={computeDrainingReason(computer)}>
              {(reason) => (
                <p class="row__meta computer-device__meta is-warning">
                  {t("settings.computers.compute.draining", { reason: reason() })}
                </p>
              )}
            </Show>
            <Show when={computer.kind === "ssh"}>
              <p class="row__meta computer-device__meta mono">{sshAddress(computer)}</p>
            </Show>
            <Show when={isThisComputer(computer) && connectFailed() && !thisComputerOnline()}>
              <div class="computer-device__connect">
                <span class="field__error" role="alert">
                  {t("settings.computers.connect.failed")}
                </span>
              </div>
            </Show>
          </div>
          <Show when={items().length > 0}>
            <div class="computer-device__actions">
              <ActionMenu
                label={t("notify.rowMenu", { name: name() })}
                disabled={props.busy || renaming() === computer.id}
                onTrigger={(element) => menuTriggers.set(computer.id, element)}
                items={items()}
              />
            </div>
          </Show>
        </div>

        {renderRenameEditor(computer)}

        {renderBots(computer)}

        {renderScreenGeometry(computer)}

        {renderExecutionPolicy(computer)}

        {renderWorkspace(computer)}

        {renderPermission(computer)}

        {renderMcpServers(computer)}

        {renderFacts(computer)}

        {renderConfirmations(computer)}

        {renderRemoval(computer)}
      </div>
    );
  }

  function renderList() {
    return (
      <>
        <Show when={!props.onHead}>
          <Button
            variant="quiet"
            class="computers-add-trigger"
            ariaLabel={t("settings.computers.add.title")}
            ref={(element) => {
              addTrigger = element;
            }}
            onClick={() => openAdd()}
          >
            <Icon name="plus" size="sm" />
            <span class="computers-add-trigger__full">{t("settings.computers.add.title")}</span>
            <span class="computers-add-trigger__short">{t("settings.computers.add.short")}</span>
          </Button>
        </Show>

        <Show when={props.status === "idle" || props.status === "loading"}>
          <p class="rows__empty" role="status">
            {t("common.loading")}
          </p>
        </Show>
        <Show when={props.status === "error"}>
          <Banner
            tone="error"
            retryLabel={t("common.retry")}
            retryDisabled={props.busy}
            onRetry={() => void props.onRefresh()}
          >
            {t("settings.read.error")}
          </Banner>
        </Show>

        <Show when={showThisComputerSetup()}>
          <section class="computer-setup" aria-labelledby="computer-setup-title">
            <span class="computer-device__icon" aria-hidden="true">
              <Icon name="monitor" size="lg" />
            </span>
            <div class="computer-setup__body">
              <h3 class="computer-setup__title" id="computer-setup-title">
                {t("settings.computers.setup.title")}
              </h3>
              <Show when={!localSpacePage() ? currentSpaceName() : null}>
                {(space) => (
                  <p class="row__meta computer-setup__space">
                    {t("settings.computers.setup.space", { space: space() })}
                  </p>
                )}
              </Show>
              <Show when={connecting()}>
                <span class="field__hint" role="status">
                  {t("settings.computers.connect.confirming")}
                </span>
              </Show>
              <Show when={connectedHere()}>
                <span class="field__hint" role="status">
                  {t("settings.computers.connect.done")}
                </span>
              </Show>
              <Show when={connectFailed()}>
                <span class="field__error" role="alert">
                  {t("settings.computers.connect.failed")}
                </span>
              </Show>
            </div>
            <Show when={!connectedHere() && !(localSpacePage() && pairedHereNow())}>
              <Button
                variant="primary"
                class="computer-setup__action"
                disabled={props.busy || connecting()}
                ariaLabel={
                  connecting()
                    ? t("settings.computers.connect.working")
                    : localSpacePage()
                      ? t("settings.computers.connect.action")
                      : currentSpaceName() === null
                        ? t("settings.computers.setup.add")
                        : t("settings.computers.setup.addTo", {
                            space: currentSpaceName() ?? "",
                          })
                }
                onClick={() => void connectThisComputer()}
              >
                {connecting() ? (
                  t("settings.computers.connect.working")
                ) : localSpacePage() ? (
                  t("settings.computers.connect.action")
                ) : currentSpaceName() === null ? (
                  t("settings.computers.setup.add")
                ) : (
                  <>
                    <span class="computer-setup__action-full">
                      {t("settings.computers.setup.addTo", {
                        space: currentSpaceName() ?? "",
                      })}
                    </span>
                    <span class="computer-setup__action-short">
                      {t("settings.computers.setup.add")}
                    </span>
                  </>
                )}
              </Button>
            </Show>
          </section>
        </Show>

        <Show when={props.status === "ready" && managed().length === 0 && !showThisComputerSetup()}>
          <EmptyState
            class="computers-empty"
            title={t("settings.computers.empty.title")}
            description={t("settings.computers.empty.body")}
            size="sm"
            align="start"
          />
        </Show>

        <Show when={managed().length > 0}>
          <div class="computers-list">
            <For each={managed()}>
              {(computer) => (
                <button
                  class="computers-row"
                  type="button"
                  data-computer={computer.id}
                  aria-label={t("settings.computers.row.open", {
                    name: displayName(computer),
                    state: listStatusText(computer),
                  })}
                  ref={(element) => rowButtons.set(computer.id, element)}
                  onClick={() => openDetail(computer)}
                >
                  <span class="computers-row__icon" aria-hidden="true">
                    <Icon name={computer.kind === "ssh" ? "server" : "monitor"} size="lg" />
                  </span>
                  <span class="computers-row__text">
                    <span class="computers-row__line">
                      <span class="computers-row__name">{displayName(computer)}</span>
                      <Show when={isThisComputer(computer)}>
                        <Badge>{t("settings.computers.thisComputer")}</Badge>
                      </Show>
                    </span>
                  </span>
                  <span class={`computer-state is-${statusTone(computer)}`}>
                    <span class="computer-state__dot" aria-hidden="true" />
                    {listStatusText(computer)}
                  </span>
                  <Icon name="chevron-right" size="sm" class="computers-row__chevron" />
                </button>
              )}
            </For>
          </div>
          <Show
            when={
              computeSupported() &&
              props.computersCapability.always_on &&
              managed().some((computer) => computer.kind === "hosted")
            }
          >
            <p class="panel__note">{t("settings.computers.admin.alwaysOn")}</p>
          </Show>
        </Show>
      </>
    );
  }

  function renderAdd() {
    return (
      <div
        class="computers-add"
        ref={(element) => {
          addBody = element;
        }}
      >
        <Show
          when={addOrigin() !== "edit"}
          fallback={
            <Show when={!props.onHead}>
              <h3 class="computers-add__title">{addStageTitle()}</h3>
            </Show>
          }
        >
          <Show when={!props.onHead}>
            <div class="computers-add__head">
              <IconButton
                icon="chevron-left"
                label={t("common.back")}
                class="computers-add__back"
                ref={(element) => {
                  addBack = element;
                }}
                onClick={() => backFromAdd()}
              />
              <h2 class="computers-add__title" aria-live="polite">
                {addStageTitle()}
              </h2>
            </div>
          </Show>
        </Show>

        <Show when={addStage() === "choose"}>
          <div class="computers-add__options">
            <Show when={bridge() === null}>
              <section
                class="computers-add__option computers-add__option--recommended"
                aria-labelledby="computers-add-this-title"
              >
                <span class="computers-add__icon" aria-hidden="true">
                  <Icon name="monitor" />
                </span>
                <span class="computers-add__option-text">
                  <span class="computers-add__option-title" id="computers-add-this-title">
                    {t("settings.computers.add.thisComputer")}
                  </span>
                  <span class="computers-add__option-note">
                    {t("settings.computers.add.thisComputer.desc")}
                  </span>
                  <Button
                    variant="soft"
                    size="sm"
                    class="computers-add__download"
                    href={DESKTOP_RELEASES_URL}
                    target="_blank"
                    rel="noopener noreferrer"
                  >
                    <Icon name="download" size="sm" />
                    {t("settings.computers.add.thisComputer.download")}
                  </Button>
                </span>
              </section>
            </Show>
            <button
              class="computers-add__option"
              type="button"
              ref={(element) => optionTriggers.set("pair", element)}
              onClick={() => chooseAddStage("pair")}
            >
              <span class="computers-add__icon" aria-hidden="true">
                <Icon name="monitor" />
              </span>
              <span class="computers-add__option-text">
                <span class="computers-add__option-title">
                  {t("settings.computers.add.option.pair")}
                </span>
              </span>
              <Icon name="chevron-right" size="sm" class="computers-add__chevron" />
            </button>
            <button
              class="computers-add__option"
              type="button"
              ref={(element) => optionTriggers.set("ssh", element)}
              onClick={() => chooseAddStage("ssh")}
            >
              <span class="computers-add__icon" aria-hidden="true">
                <Icon name="server" />
              </span>
              <span class="computers-add__option-text">
                <span class="computers-add__option-title">
                  {t("settings.computers.add.option.ssh")}
                </span>
              </span>
              <Icon name="chevron-right" size="sm" class="computers-add__chevron" />
            </button>
            <Show when={props.computersCapability.desktops}>
              <button
                class="computers-add__option"
                type="button"
                ref={(element) => optionTriggers.set("hosted", element)}
                onClick={() => chooseAddStage("hosted")}
              >
                <span class="computers-add__icon" aria-hidden="true">
                  <Icon name="cloud" />
                </span>
                <span class="computers-add__option-text">
                  <span class="computers-add__option-title">
                    {t("settings.computers.add.hosted")}
                  </span>
                </span>
                <Icon name="chevron-right" size="sm" class="computers-add__chevron" />
              </button>
            </Show>
          </div>
        </Show>

        <Show when={addStage() === "pair"}>
          <form
            class="panel__form computers-add__stage"
            onSubmit={(event) => {
              event.preventDefault();
              void addComputer();
            }}
          >
            <CommandSnippet
              command={`neha computer pair --space ${location.origin}`}
              description="settings.computers.pair.commandHint"
            />
            <div class="computers-add__address">
              <span class="field__label">{t("settings.computers.pair.address")}</span>
              <code class="mono computers-add__address-value">{location.origin}</code>
              <CopyButton
                value={location.origin}
                label={t("settings.computers.pair.copyAddress")}
                copiedLabel={t("settings.computers.pair.addressCopied")}
                failedLabel={t("settings.computers.pair.addressCopyFailed")}
              />
            </div>
            <p class="field__hint">{onlineCommands(t("settings.computers.pair.next.before"))}</p>
            <div class="settings-inline-add">
              <Field label={t("settings.computers.add.code")} forId="computer-pairing-code">
                <Input
                  id="computer-pairing-code"
                  class="mono"
                  name="pairing_code"
                  autocomplete="off"
                  spellcheck={false}
                  maxlength={16}
                  placeholder={t("settings.computers.add.placeholder")}
                  value={pairingCode()}
                  onInput={(event) => setPairingCode(event.currentTarget.value)}
                />
              </Field>
              <Button
                variant="primary"
                type="submit"
                disabled={props.busy || pairingCode().trim() === ""}
              >
                {props.busy ? t("common.working") : t("settings.computers.add.action")}
                <Icon name="arrow-right" size="sm" />
              </Button>
            </div>
          </form>
        </Show>

        <Show when={addStage() === "hosted"}>
          <form
            class="panel__form computers-add__stage"
            onSubmit={(event) => {
              event.preventDefault();
              void createComputer();
            }}
          >
            <div class="field-row">
              <Field label={t("settings.computers.create.name")} forId="computer-name">
                <Input
                  id="computer-name"
                  name="computer_name"
                  maxlength={64}
                  value={computerName()}
                  onInput={(event) => setComputerName(event.currentTarget.value)}
                />
              </Field>
              <Field label={t("settings.computers.create.sharing")} forId="computer-sharing">
                <SegmentedControl<Computer["sharing"]>
                  label={t("settings.computers.create.sharing")}
                  value={computerSharing()}
                  items={[
                    {
                      value: "shared",
                      label: t("settings.computers.sharing.shared"),
                    },
                    {
                      value: "exclusive",
                      label: t("settings.computers.sharing.exclusive"),
                    },
                  ]}
                  onChange={setComputerSharing}
                />
              </Field>
            </div>
            <span class="field__hint">
              {t(
                computerSharing() === "shared"
                  ? "settings.computers.create.sharedHint"
                  : "settings.computers.create.exclusiveHint",
              )}
            </span>
            <Show when={!props.isLocalDeployment && computeSupported()}>
              <span class="field__hint">
                {computeRate() > 0
                  ? t("settings.computers.create.rate", {
                      rate: formatHourlyRate(computeRate()),
                    })
                  : t("settings.computers.create.free")}
              </span>
            </Show>
            <span class="field__hint">
              {t(
                props.computersCapability.limit === 1
                  ? "settings.computers.desktop.quota.one"
                  : "settings.computers.desktop.quota",
                {
                  used: props.computersCapability.used,
                  limit: props.computersCapability.limit,
                },
              )}
            </span>
            <Show when={props.computersCapability.used >= props.computersCapability.limit}>
              <span class="field__error" role="alert">
                {t("settings.computers.desktop.userFull")}
              </span>
            </Show>
            <Show
              when={
                props.computersCapability.used < props.computersCapability.limit &&
                props.computersCapability.space_used >= props.computersCapability.space_limit
              }
            >
              <span class="field__error" role="alert">
                {t("settings.computers.desktop.full")}
              </span>
            </Show>
            <Show when={props.computersCapability.always_on}>
              <span class="field__hint">{t("settings.computers.admin.alwaysOn")}</span>
            </Show>
            <SubpageFormFoot
              cancelLabel={t("common.cancel")}
              onCancel={() => backFromAdd()}
              confirmLabel={
                props.busy ? t("common.working") : t("settings.computers.create.action")
              }
              type="submit"
              busy={props.busy}
              confirmDisabled={computerName().trim() === "" || desktopQuotaFull()}
            />
          </form>
        </Show>

        <Show when={addStage() === "ssh"}>
          <div class="computers-add__stage">
            <SshComputerForm
              state={props.state}
              computers={props.computers}
              busy={props.busy}
              onPendingChange={setSshBusy}
              onProbe={props.onProbeSsh}
              publicHostsOnly={props.publicHostsOnly === true}
              onCreate={props.onCreateSsh}
              onUpdate={props.onUpdateSsh}
              onNote={props.onNote}
              onClose={() => closeSshStage()}
            />
          </div>
        </Show>
      </div>
    );
  }

  // Components, not eagerly-built JSX values: each page's reactive reads happen
  // inside the tracking scope that mounts it.
  const ListView = () => renderList();
  const AddView = () => renderAdd();

  return (
    <Show when={props.shown}>
      <section
        class="settings-section computers"
        ref={(element) => {
          sectionElement = element;
        }}
        aria-busy={props.status === "idle" || props.status === "loading" ? "true" : "false"}
      >
        <h2 class="settings-section__title">
          {props.soloLocal ? t("settings.solo.computers") : t("settings.section.computers")}
        </h2>
        <Show when={!addOpen() && selected() === null}>
          <p class="settings-section__meta">{t("settings.computers.intro")}</p>
        </Show>
        <Show
          when={addOpen()}
          fallback={
            <Show when={selected()} keyed fallback={<ListView />}>
              {(computer) => renderDetail(computer)}
            </Show>
          }
        >
          <AddView />
        </Show>
      </section>
    </Show>
  );
}
