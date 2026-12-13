import { createEffect, createMemo, createSignal, For, Show } from "solid-js";
import {
  type Bot,
  type Computer,
  type ComputerSshCreate,
  type ComputerSshProbe,
  type ComputerSshUpdate,
  computerComputeSupported,
  computerOffersScreen,
  type SshProbeResult,
} from "@/shared/api";
import { localSpacePage, spacePageBridge } from "@/shared/desktop";
import { type MessageKey, permissionSummary, t } from "@/shared/i18n";
import { hostedWorkerState, hostedWorkerStateLabel } from "@/shared/lib/computerState";
import { sshStatusText } from "@/shared/lib/sshStatus";
import {
  computeAwakeSeconds,
  computeDrainingReason,
  formatComputeDuration,
  formatHourlyRate,
} from "@/shared/lib/usage";
import ActionMenu from "@/shared/ui/ActionMenu";
import Icon from "@/shared/ui/Icon";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import SegmentedControl from "@/shared/ui/SegmentedControl";
import type { DesktopCapability, SettingsReadStatus } from "../../model/store";
import CommandSnippet from "../CommandSnippet";
import type { SectionProps } from "./SectionProps";
import SshComputerForm, { beginSshEdit } from "./SshComputerForm";
import type { createComputersSectionState } from "./sectionState";

// What a Computer is called in the User's words.
function kindOf(computer: Computer): string {
  if (computer.kind === "local") return t("chat.localComputer");
  if (computer.kind === "ssh") return t("chat.sshComputer");
  return t("chat.hostedComputer");
}

// Who may use a Computer, in the User's words.
function sharingOf(computer: Computer): string {
  return computer.sharing === "exclusive"
    ? t("computer.sharing.exclusive")
    : t("computer.sharing.shared");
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

function deleteLabel(computer: Computer): string {
  return t(
    computer.kind === "ssh" ? "settings.computers.ssh.delete" : "settings.computers.desktop.delete",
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
    computers: Computer[];
    bots: Bot[];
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
    onAdd: (code: string) => Promise<boolean>;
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
    armedSshDelete,
    setArmedSshDelete,
  } = props.state;
  // A worker-backed Space bills its Default Computer by running time, so the
  // reader sees it first and can stop the charge. A Space that runs no worker
  // keeps the Default Computer out of this list: there is nothing to control.
  const computeSupported = () => computerComputeSupported(props.computersCapability);
  // A billed Computer's `Awake · Xm` moves on its own; every row shares one
  // interval, and it only runs while some Computer reports a start.
  const [now, setNow] = createSignal(Date.now());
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
    // The Space Computer is the worker-backed Hosted one; a Local default
    // Computer belongs to this machine and is listed like any other Computer,
    // whether or not the Space runs a worker.
    const hostedSpace = computeSupported()
      ? (props.computers.find((computer) => computer.space && computer.kind === "hosted") ?? null)
      : null;
    const others = props.computers.filter(
      (computer) => !computer.space || computer.kind === "local",
    );
    return hostedSpace ? [hostedSpace, ...others] : others;
  });
  const displayName = (computer: Computer) =>
    computer.space ? t("computer.space") : computer.name;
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
  // The cards keep the two rosters apart so a reader can tell their own Bots
  // from the ones they let in.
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
  const grantHintOf = (computer: Computer): string => {
    if (grantBlocked(computer)) return t("settingsGrants.grant.exclusive");
    if (ownedBots(computer).length === 0) return t("settingsGrants.grant.noneBots");
    return t("settingsGrants.grant.none");
  };
  // Only a Hosted Computer the User created or received has a Workspace the
  // Space may reset. The Default Computer (the Space Computer) is shared and
  // offers no reset, and a Local Computer belongs to its machine.
  const resettable = (computer: Computer) => computer.kind === "hosted" && !computer.space;
  // A worker-backed Hosted Computer is controlled by its billing state, not by
  // whether it offers a Screen.
  const canWake = (computer: Computer) =>
    computer.kind === "hosted" && computeSupported() && computer.asleep === true;
  const canStop = (computer: Computer) =>
    computer.kind === "hosted" &&
    computeSupported() &&
    computer.asleep !== true &&
    (computer.online || computer.starting) &&
    !props.computersCapability.always_on;
  // A Computer whose daemon serves no fence runs the Bot's shell with the
  // machine user's own rights: the folders the Bot names are ones the daemon
  // would have to honor, and this one honors none of them. So the summary says
  // what the shell really runs as instead of a fence that is not there. A
  // Computer that has not answered says nothing about its machine yet, so the
  // summary asks for its word rather than guessing either way.
  const accessOf = (bot: Bot, computer: Computer | undefined): string => {
    if (computer && computer.sandboxed === false) {
      return t("settings.computers.access.machine");
    }
    if (computer && computer.sandboxed == null) {
      return t("settings.computers.access.unknown");
    }
    if (bot.full_access) return t("settings.computers.access.full");
    // A granted Bot reads its Workspace, its read-write grants, and its
    // read-only grants; the summary stays one quiet line naming both.
    const writable = bot.grants.length;
    const readable = bot.read_grants?.length ?? 0;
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
  const rows = new Map<string, HTMLDivElement>();
  const menuTriggers = new Map<string, HTMLButtonElement>();
  const [savingRename, setSavingRename] = createSignal(false);
  const [connecting, setConnecting] = createSignal(false);
  const [connected, setConnected] = createSignal(false);
  // A pairing record exists for this machine; the button reconnects rather
  // than connecting for the first time.
  const [pairedHere, setPairedHere] = createSignal(false);
  const [connectFailed, setConnectFailed] = createSignal(false);
  // The shell's own words for why the last attempt failed; cleared on retry.
  const [connectReason, setConnectReason] = createSignal<string | null>(null);
  // One Computer opens its grant picker at a time: the owner chooses a Bot,
  // then grants it. The picker closes on success and stays retryable on a
  // refused write.
  const [grantComputer, setGrantComputer] = createSignal<string | null>(null);
  const grantTriggers = new Map<string, HTMLButtonElement>();
  let renameInput: HTMLInputElement | undefined;
  let renameForm: HTMLFieldSetElement | undefined;
  let firstGrant: HTMLButtonElement | undefined;
  let dialog: HTMLElement | null = null;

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
      const refresh = () => void props.onRefresh();
      window.addEventListener("neha-computers-changed", refresh);
      return () => window.removeEventListener("neha-computers-changed", refresh);
    },
  );

  // This machine connects to a Space through the shell when the shell opened
  // the page. The Local Space starts this machine's Local Computer from its own
  // signed-in session, so its retry needs no pairing code; a Hosted Space pairs
  // with a one-use code. A browser has no bridge and keeps the command fallback.
  const localPairing = () => {
    const bridge = spacePageBridge();
    if (!bridge) return null;
    if (localSpacePage()) return bridge.retryLocalComputer ? bridge : null;
    return bridge.pairLocalComputer ? bridge : null;
  };

  // The shell owns this machine's own Computer: a pairing record on disk is a
  // configuration, not connectivity. A Hosted Space has no daemon here, so for
  // that page the saved pairing that names it is the whole answer.
  createEffect(
    () => localPairing(),
    (bridge) => {
      if (!bridge) return;
      let live = true;
      if (localSpacePage()) {
        const read = bridge.localComputerStatus;
        if (!read) return;
        void read()
          .then((status) => {
            // A live attempt reports its own outcome; a status read that lands
            // after the User acted must not overwrite it.
            if (!live || connecting() || connected()) return;
            setPairedHere(status.paired);
            setConnected(status.paired && status.online);
            if (!status.online && typeof status.message === "string" && status.message !== "") {
              setConnectFailed(true);
              setConnectReason(status.message);
            }
          })
          .catch(() => {});
      } else {
        const read = bridge.localComputerId;
        if (!read) return;
        void read()
          .then((id) => {
            if (live && id !== null && id !== undefined) setConnected(true);
          })
          .catch(() => {});
      }
      return () => {
        live = false;
      };
    },
  );

  // The shell, not the server's `computer_add`, owns the terminal state: only
  // after the pairing table, the saved Space, and the daemon all succeed does
  // the shell report Connected. A failed transaction stays retryable.
  createEffect(
    () => localPairing()?.onLocalComputerState,
    (subscribe) => {
      if (!subscribe) return;
      return subscribe((state) => {
        if (state.phase === "connected") {
          setPairedHere(true);
          setConnected(true);
          setConnectFailed(false);
          setConnectReason(null);
          setConnecting(false);
          props.onNote("settings.computers.connect.done");
        } else if (state.phase === "cancelled") {
          // The User stopped the pairing; nothing failed and a retry is
          // available as soon as they ask for one.
          setConnected(false);
          setConnectFailed(false);
          setConnectReason(null);
          setConnecting(false);
        } else {
          setConnected(false);
          setConnectFailed(true);
          setConnectReason(
            typeof state.message === "string" && state.message !== "" ? state.message : null,
          );
          setConnecting(false);
          // The attempt may have written a pairing before the daemon failed;
          // read whether one now exists so the button says Reconnect, not
          // Connect, on the next try.
          const read = localPairing()?.localComputerStatus;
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
    const bridge = localPairing();
    if (!bridge || connecting() || connected()) return;
    props.onNote(null);
    setConnectFailed(false);
    setConnectReason(null);
    setConnected(false);
    setConnecting(true);
    try {
      // The Local Space has no pairing code: the shell starts this machine's
      // Local Computer from the page's session and reports the terminal state,
      // so a successful retry is completed by `onLocalComputerState`.
      if (localSpacePage() && bridge.retryLocalComputer) {
        const result = await bridge.retryLocalComputer();
        if (result.cancelled) {
          setConnecting(false);
          return;
        }
        if (!result.ok) {
          setConnectFailed(true);
          setConnectReason(result.message ?? null);
          setConnecting(false);
        }
        return;
      }
      const pair = bridge.pairLocalComputer;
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
      if (!(await props.onAdd(result.code)) && !connected()) {
        setConnectFailed(true);
        setConnecting(false);
      }
    } catch {
      setConnectFailed(true);
      setConnectReason(null);
      setConnecting(false);
    }
  }

  function focusDialogClose() {
    const target = dialog?.isConnected ? dialog.querySelector<HTMLElement>(".dialog__close") : null;
    if (target?.isConnected) target.focus();
  }

  function focusRenameTrigger(computer: string) {
    queueMicrotask(() => {
      const trigger = rows.get(computer)?.querySelector<HTMLButtonElement>("[data-rename-trigger]");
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

  async function createComputer() {
    const name = computerName().trim();
    if (name === "" || props.busy || desktopQuotaFull()) return;
    props.onNote(null);
    if (await props.onCreate({ name, sharing: computerSharing() })) {
      setComputerName("");
      setComputerSharing("exclusive");
      props.onNote("settings.computers.create.done");
    }
  }

  function beginRename(computer: Computer) {
    dialog = rows.get(computer.id)?.closest<HTMLElement>(".dialog") ?? dialog;
    setRenaming(computer.id);
    setRenameDraft(computer.name);
    focusRenameInput();
  }

  // The SSH form owns the settings a row cannot edit in place; its host, port,
  // credential, folder, and read-only change there.
  function editSsh(computer: Computer) {
    beginSshEdit(props.state, computer);
  }

  function cancelRename(restoreFocus = true) {
    const computer = renaming();
    setRenaming(null);
    setRenameDraft("");
    if (restoreFocus && computer !== null) focusRenameTrigger(computer);
  }

  async function saveRename() {
    const computer = renaming();
    const name = renameDraft().trim();
    if (computer === null || name === "" || props.busy || savingRename()) return;
    // The Server accepts a new name from `computer_rename` for a Hosted
    // Computer only; an SSH Computer's name changes through its own command.
    const ssh = props.computers.find((known) => known.id === computer)?.kind === "ssh";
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
    if (await props.onAdd(code)) {
      setPairingCode("");
      props.onNote("settings.computers.add.done");
    }
  }

  async function revokeComputer(computer: string) {
    if (props.busy) return;
    props.onNote(null);
    if (await props.onRevoke(computer)) {
      setArmedComputerRevoke(null);
      props.onNote("settings.computers.revoke.done");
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
      cancelGrant();
      props.onNote("settingsGrants.grant.done");
    }
  }

  const botGrantRevokeTriggers = new Map<string, HTMLButtonElement>();
  let lastArmedBotGrant: string | null = null;

  async function revokeBotGrant(computer: string, bot: string) {
    if (props.busy) return;
    props.onNote(null);
    if (await props.onRevokeBotGrant(computer, bot)) {
      setArmedBotGrantRevoke(null);
      props.onNote("settingsGrants.revoke.done");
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

  return (
    <Show when={props.shown}>
      <section
        class="settings-section"
        aria-busy={props.status === "idle" || props.status === "loading" ? "true" : "false"}
      >
        <h2 class="settings-section__title">{t("settings.section.computers")}</h2>
        <Show when={props.status === "idle" || props.status === "loading"}>
          <p class="rows__empty" role="status">
            {t("common.loading")}
          </p>
        </Show>
        <Show when={props.status === "error"}>
          <div class="settings-error-bar">
            <p class="panel__note" role="alert">
              {t("settings.read.error")}
            </p>
            <button
              class="btn btn--quiet"
              type="button"
              disabled={props.busy}
              onClick={() => void props.onRefresh()}
            >
              {t("common.retry")}
            </button>
          </div>
        </Show>
        {/* Every User has a built-in Space Computer, so the list says
            why it is absent rather than leaving a reader to wonder. When
            Hosted Computers are off, the unavailable note below carries the
            same explanation without repeating it twice. */}
        <Show when={props.computersCapability.desktops}>
          <p class="panel__note">{t("settings.computers.space")}</p>
        </Show>
        <Show
          when={managed().length > 0}
          fallback={
            <Show when={props.status === "ready"}>
              <div class="side-empty">
                <p class="side-empty__title">{t("settings.computers.empty.title")}</p>
                <p class="side-empty__text">
                  {t(
                    props.computersCapability.desktops
                      ? "settings.computers.empty.text"
                      : "settings.computers.empty.pair",
                  )}
                </p>
              </div>
            </Show>
          }
        >
          <div class="rows computer-rows">
            <For each={managed()}>
              {(computer) => (
                <div
                  class="row"
                  ref={(element) => {
                    rows.set(computer.id, element);
                  }}
                >
                  <span class="row__text">
                    <Show when={renaming() !== computer.id}>
                      <span class="row__name">{displayName(computer)}</span>
                    </Show>
                    <span class="row__meta">
                      {kindOf(computer)} · {sharingOf(computer)} · {stateWithRuntime(computer)}
                    </span>
                    <Show when={computer.kind === "ssh"}>
                      <span class="row__meta">{sshAddress(computer)}</span>
                      <span class="row__meta">{sshAccess(computer)}</span>
                    </Show>
                    {/* A billed Hosted Computer shows its rate whether the
                        Space created it or its owner did. */}
                    <Show
                      when={
                        !props.isLocalDeployment &&
                        computer.kind === "hosted" &&
                        computeSupported() &&
                        computeRate() > 0
                      }
                    >
                      <span class="row__meta">
                        {t("settings.computers.compute.rate", {
                          rate: formatHourlyRate(computeRate()),
                        })}
                      </span>
                    </Show>
                    <Show
                      when={
                        !props.isLocalDeployment &&
                        computer.kind === "hosted" &&
                        computeSupported() &&
                        props.computersCapability.compute_paused === true
                      }
                    >
                      <span class="row__meta">{t("settings.computers.compute.paused")}</span>
                    </Show>
                    <Show when={computeDrainingReason(computer)}>
                      {(reason) => (
                        <span class="row__meta">
                          {t("settings.computers.compute.draining", { reason: reason() })}
                        </span>
                      )}
                    </Show>
                    <span class="row__meta mono">{workspaceOf(computer)}</span>
                    <Show when={computer.kind === "local"}>
                      <span class="row__meta">
                        {t("computer.appControl.title")} ·{" "}
                        {computer.app_control === true
                          ? t("computer.appControl.available")
                          : t("computer.appControl.unavailable")}{" "}
                        · {t("computer.appControl.ownerOnly")}
                      </span>
                    </Show>
                    <Show
                      when={computer.kind === "local" && (computer.permissions?.length ?? 0) > 0}
                    >
                      <span class="row__meta">
                        {t("computer.panel.permissions")} ·{" "}
                        {permissionSummary(computer.permissions ?? [])}
                      </span>
                    </Show>
                    {/* Who lives on this Computer and who a Computer Grant lets
                        use it. The two lines stay apart so an owner can tell
                        their own Bots from the ones they let in; the granted
                        line is absent until a grant exists. */}
                    <div class="panel__form">
                      <div class="chips">
                        <span class="row__meta">{t("settingsGrants.home")}</span>
                        <Show when={computer.space}>
                          <span class="chip">{t("computer.default")}</span>
                        </Show>
                        <Show
                          when={homeBotsOf(computer).length > 0}
                          fallback={<span class="chip">{t("settings.computers.bots.none")}</span>}
                        >
                          <For each={homeBotsOf(computer)}>
                            {(known) => (
                              <Show
                                when={computerOffersScreen(computer)}
                                fallback={
                                  <span class="chip">
                                    {known.name} · {accessOf(known, computer)}
                                  </span>
                                }
                              >
                                <button
                                  class="btn btn--soft btn--sm"
                                  type="button"
                                  disabled={props.busy}
                                  aria-label={t("settings.computers.openDesktop", {
                                    name: known.name,
                                  })}
                                  title={t("settings.computers.openDesktop", {
                                    name: known.name,
                                  })}
                                  onClick={() => props.onOpenDesktop(known.id)}
                                >
                                  {known.name} · {accessOf(known, computer)}
                                </button>
                              </Show>
                            )}
                          </For>
                        </Show>
                      </div>
                      <Show when={grantedBotsOf(computer).length > 0}>
                        {(() => {
                          const armedTarget = () => {
                            const armed = armedBotGrantRevoke();
                            if (!armed || armed.computer !== computer.id) return null;
                            return (
                              grantedBotsOf(computer).find((known) => known.id === armed.bot) ??
                              null
                            );
                          };
                          return (
                            <>
                              <div class="chips">
                                <span class="row__meta">{t("settingsGrants.granted")}</span>
                                <For each={grantedBotsOf(computer)}>
                                  {(known) => (
                                    <button
                                      class="btn btn--soft btn--sm"
                                      type="button"
                                      ref={(element) =>
                                        botGrantRevokeTriggers.set(
                                          `${computer.id}:${known.id}`,
                                          element,
                                        )
                                      }
                                      disabled={props.busy}
                                      aria-label={t("settingsGrants.revoke.label", {
                                        name: known.name,
                                        computer: displayName(computer),
                                      })}
                                      title={t("settingsGrants.revoke.label", {
                                        name: known.name,
                                        computer: displayName(computer),
                                      })}
                                      onClick={() => {
                                        lastArmedBotGrant = `${computer.id}:${known.id}`;
                                        setArmedBotGrantRevoke({
                                          computer: computer.id,
                                          bot: known.id,
                                        });
                                      }}
                                    >
                                      {known.name}
                                      <Icon name="x" size="sm" />
                                    </button>
                                  )}
                                </For>
                              </div>
                              <InlineConfirm
                                armed={armedTarget() !== null}
                                hiddenTrigger
                                label={t("settingsGrants.revoke.confirm")}
                                confirmLabel={t("settingsGrants.revoke.confirm")}
                                hint={t("settingsGrants.revoke.hint", {
                                  name: armedTarget()?.name ?? "",
                                  computer: displayName(computer),
                                })}
                                disabled={props.busy}
                                fallback={() =>
                                  (lastArmedBotGrant
                                    ? botGrantRevokeTriggers.get(lastArmedBotGrant)
                                    : undefined) ?? menuTriggers.get(computer.id)
                                }
                                onArm={() => {}}
                                onCancel={() => setArmedBotGrantRevoke(null)}
                                onConfirm={async () => {
                                  const target = armedTarget();
                                  if (target) await revokeBotGrant(computer.id, target.id);
                                }}
                              />
                            </>
                          );
                        })()}
                      </Show>
                      {/* A Local or SSH Computer takes a grant, and an exclusive
                          one keeps its single Bot until it is made shared. */}
                      <Show when={computer.kind === "local" || computer.kind === "ssh"}>
                        <Show
                          when={grantComputer() === computer.id}
                          fallback={
                            <div class="chips">
                              <button
                                class="btn btn--quiet btn--sm"
                                type="button"
                                ref={(element) => grantTriggers.set(computer.id, element)}
                                disabled={
                                  props.busy ||
                                  grantBlocked(computer) ||
                                  grantCandidatesOf(computer).length === 0
                                }
                                onClick={() => beginGrant(computer.id)}
                              >
                                <Icon name="plus" size="sm" />
                                {t("settingsGrants.grant.open")}
                              </button>
                              <Show
                                when={
                                  grantBlocked(computer) || grantCandidatesOf(computer).length === 0
                                }
                              >
                                <span class="row__meta">{grantHintOf(computer)}</span>
                              </Show>
                            </div>
                          }
                        >
                          <div class="chips">
                            <span class="row__meta">{t("settingsGrants.grant.choose")}</span>
                            <For each={grantCandidatesOf(computer)}>
                              {(known) => (
                                <button
                                  ref={(element) => {
                                    firstGrant ??= element;
                                  }}
                                  class="btn btn--soft btn--sm"
                                  type="button"
                                  disabled={props.busy}
                                  aria-label={t("settingsGrants.grant.label", {
                                    name: known.name,
                                    computer: displayName(computer),
                                  })}
                                  title={t("settingsGrants.grant.label", {
                                    name: known.name,
                                    computer: displayName(computer),
                                  })}
                                  onClick={() => void grantBot(computer.id, known.id)}
                                >
                                  {known.name}
                                </button>
                              )}
                            </For>
                            <button
                              class="btn btn--quiet btn--sm"
                              type="button"
                              disabled={props.busy}
                              onClick={() => cancelGrant()}
                            >
                              {t("common.cancel")}
                            </button>
                          </div>
                        </Show>
                      </Show>
                    </div>
                    {/* The Bot's own page edits grants; this inventory shows
                        every granted path with its access level so an owner can
                        see what the machine allows without opening each Bot. */}
                    <Show
                      when={
                        computer.kind === "local" &&
                        botsOn(computer).some(
                          (bot) => bot.grants.length + (bot.read_grants?.length ?? 0) > 0,
                        )
                      }
                    >
                      <For each={botsOn(computer)}>
                        {(bot) => (
                          <Show when={bot.grants.length + (bot.read_grants?.length ?? 0) > 0}>
                            <span class="row__meta mono">
                              {t("settings.computers.access.paths", {
                                name: bot.name,
                                write:
                                  bot.grants.length > 0
                                    ? t("settings.computers.access.readWriteList", {
                                        paths: bot.grants.join(", "),
                                      })
                                    : t("settings.computers.access.noPaths"),
                                read:
                                  (bot.read_grants?.length ?? 0) > 0
                                    ? t("settings.computers.access.readOnlyList", {
                                        paths: (bot.read_grants ?? []).join(", "),
                                      })
                                    : t("settings.computers.access.noPaths"),
                              })}
                            </span>
                          </Show>
                        )}
                      </For>
                    </Show>
                  </span>
                  <Show when={renaming() === computer.id}>
                    <fieldset
                      style={{ margin: 0, padding: 0, border: 0, "min-width": 0, width: "100%" }}
                      aria-label={t("settings.computers.rename")}
                      ref={(element) => {
                        renameForm = element;
                      }}
                      onKeyDown={onRenameEditorKey}
                    >
                      <div class="row__editor">
                        <label class="field">
                          <span class="field__label">{t("settings.computers.rename.name")}</span>
                          <input
                            ref={setRenameInput}
                            class="input"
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
                        </label>
                        <div class="panel__foot panel__foot--end">
                          <button
                            class="btn btn--quiet"
                            type="button"
                            disabled={props.busy || savingRename()}
                            onClick={() => cancelRename()}
                          >
                            {t("common.cancel")}
                          </button>
                          <button
                            class="btn btn--primary"
                            type="button"
                            disabled={props.busy || savingRename() || renameDraft().trim() === ""}
                            onClick={() => void saveRename()}
                          >
                            {t("common.save")}
                          </button>
                        </div>
                      </div>
                    </fieldset>
                  </Show>
                  {/* A Desktop's owner names it in the row itself; an SSH
                      Computer keeps its whole connection in the form below. */}
                  <div class="row__actions">
                    <Show
                      when={
                        (computer.kind === "hosted" || computer.kind === "ssh") &&
                        !computer.space &&
                        renaming() !== computer.id
                      }
                    >
                      <button
                        class="btn btn--quiet"
                        type="button"
                        data-rename-trigger
                        aria-label={rowActionLabel(
                          t("settings.computers.rename"),
                          displayName(computer),
                        )}
                        disabled={props.busy}
                        onClick={() => beginRename(computer)}
                      >
                        <Icon name="edit" size="sm" />
                        {t("settings.computers.rename")}
                      </button>
                    </Show>
                    <ActionMenu
                      label={t("notify.rowMenu", { name: displayName(computer) })}
                      disabled={props.busy || renaming() === computer.id}
                      onTrigger={(element) => menuTriggers.set(computer.id, element)}
                      items={[
                        ...(computer.kind === "ssh"
                          ? [
                              {
                                label: t("settings.models.edit"),
                                ariaLabel: rowActionLabel(
                                  t("settings.models.edit"),
                                  displayName(computer),
                                ),
                                disabled: props.busy,
                                onSelect: () => editSsh(computer),
                              },
                              {
                                label: t("settings.computers.ssh.test.connection"),
                                ariaLabel: rowActionLabel(
                                  t("settings.computers.ssh.test.connection"),
                                  displayName(computer),
                                ),
                                disabled: props.busy,
                                onSelect: () => void testSshConnection(props, computer),
                              },
                            ]
                          : []),
                        ...((computer.kind === "hosted" || computer.kind === "ssh") &&
                        !computer.space &&
                        computer.sharing === "exclusive"
                          ? [
                              {
                                label: t("settings.computers.share"),
                                ariaLabel: rowActionLabel(
                                  t("settings.computers.share"),
                                  displayName(computer),
                                ),
                                disabled: props.busy,
                                onSelect: () => void shareComputer(computer),
                              },
                            ]
                          : []),
                        ...(canWake(computer)
                          ? [
                              {
                                label: t("settings.computers.desktop.wake"),
                                ariaLabel: rowActionLabel(
                                  t("settings.computers.desktop.wake"),
                                  displayName(computer),
                                ),
                                disabled: props.busy,
                                onSelect: () => void props.onWake(computer.id),
                              },
                            ]
                          : []),
                        ...(computer.kind === "local"
                          ? [
                              {
                                label: t("settings.computers.revoke"),
                                ariaLabel: rowActionLabel(
                                  t("settings.computers.revoke"),
                                  displayName(computer),
                                ),
                                disabled: props.busy,
                                danger: true,
                                onSelect: () => setArmedComputerRevoke(computer.id),
                              },
                            ]
                          : []),
                        ...(canStop(computer)
                          ? [
                              {
                                label: t("settings.computers.desktop.stop"),
                                ariaLabel: rowActionLabel(
                                  t("settings.computers.desktop.stop"),
                                  displayName(computer),
                                ),
                                disabled: props.busy,
                                onSelect: () => setArmedDesktopStop(computer.id),
                              },
                            ]
                          : []),
                        ...(resettable(computer)
                          ? [
                              {
                                label: t("bot.computer.reset"),
                                ariaLabel: rowActionLabel(
                                  t("bot.computer.reset"),
                                  displayName(computer),
                                ),
                                disabled: props.busy,
                                onSelect: () => setArmedReset(computer.id),
                              },
                            ]
                          : []),
                        ...((computer.kind === "hosted" || computer.kind === "ssh") &&
                        !computer.space &&
                        botsOn(computer).length === 0
                          ? [
                              {
                                label: deleteLabel(computer),
                                ariaLabel: rowActionLabel(
                                  deleteLabel(computer),
                                  displayName(computer),
                                ),
                                disabled: props.busy,
                                danger: true,
                                onSelect: () =>
                                  computer.kind === "ssh"
                                    ? setArmedSshDelete(computer.id)
                                    : setArmedDesktopDelete(computer.id),
                              },
                            ]
                          : []),
                      ]}
                    />
                    <Show when={computer.kind === "local"}>
                      <InlineConfirm
                        armed={armedComputerRevoke() === computer.id}
                        label={t("settings.computers.revoke")}
                        confirmLabel={t("settings.computers.revoke.armed", {
                          name: displayName(computer),
                        })}
                        hint={t("settings.computers.revoke.hint")}
                        hiddenTrigger
                        disabled={props.busy}
                        fallback={() => menuTriggers.get(computer.id)}
                        onArm={() => setArmedComputerRevoke(computer.id)}
                        onCancel={() => setArmedComputerRevoke(null)}
                        onConfirm={() => revokeComputer(computer.id)}
                      />
                    </Show>
                    <Show when={canStop(computer)}>
                      <InlineConfirm
                        armed={armedDesktopStop() === computer.id}
                        label={t("settings.computers.desktop.stop")}
                        confirmLabel={t("settings.computers.desktop.stop.confirm", {
                          name: displayName(computer),
                        })}
                        hint={t("settings.computers.desktop.stop.hint")}
                        hiddenTrigger
                        tone="neutral"
                        disabled={props.busy}
                        fallback={() => menuTriggers.get(computer.id)}
                        onArm={() => setArmedDesktopStop(computer.id)}
                        onCancel={() => setArmedDesktopStop(null)}
                        onConfirm={() => stopDesktop(computer.id)}
                      />
                    </Show>
                    <Show
                      when={
                        (computer.kind === "hosted" || computer.kind === "ssh") &&
                        !computer.space &&
                        botsOn(computer).length === 0
                      }
                    >
                      <InlineConfirm
                        armed={
                          computer.kind === "ssh"
                            ? armedSshDelete() === computer.id
                            : armedDesktopDelete() === computer.id
                        }
                        label={deleteLabel(computer)}
                        confirmLabel={t(
                          computer.kind === "ssh"
                            ? "settings.computers.ssh.delete.armed"
                            : "settings.computers.desktop.delete.armed",
                          { name: displayName(computer) },
                        )}
                        hint={t(
                          computer.kind === "ssh"
                            ? "settings.computers.ssh.delete.hint"
                            : "settings.computers.desktop.delete.hint",
                        )}
                        hiddenTrigger
                        disabled={props.busy}
                        fallback={() => menuTriggers.get(computer.id)}
                        onArm={() =>
                          computer.kind === "ssh"
                            ? setArmedSshDelete(computer.id)
                            : setArmedDesktopDelete(computer.id)
                        }
                        onCancel={() =>
                          computer.kind === "ssh"
                            ? setArmedSshDelete(null)
                            : setArmedDesktopDelete(null)
                        }
                        onConfirm={() =>
                          computer.kind === "ssh"
                            ? deleteSsh(computer.id)
                            : deleteDesktop(computer.id)
                        }
                      />
                    </Show>
                    <Show when={resettable(computer)}>
                      <InlineConfirm
                        armed={armedReset() === computer.id}
                        label={t("bot.computer.reset")}
                        confirmLabel={t("settings.computers.reset.confirm", {
                          name: displayName(computer),
                        })}
                        hint={t("settings.computers.reset.hint")}
                        hiddenTrigger
                        tone="neutral"
                        disabled={props.busy}
                        fallback={() => menuTriggers.get(computer.id)}
                        onArm={() => setArmedReset(computer.id)}
                        onCancel={() => setArmedReset(null)}
                        onConfirm={() => reset(computer.id)}
                      />
                    </Show>
                  </div>
                </div>
              )}
            </For>
          </div>
          <Show when={managed().some(resettable)}>
            <p class="panel__note">{t("bot.computer.reset.hint")}</p>
          </Show>
          <Show when={managed().some((computer) => computer.kind === "local")}>
            <p class="panel__note">{t("settings.computers.access.boundary")}</p>
          </Show>
        </Show>

        <Show when={props.computersCapability.desktops && props.computersCapability.always_on}>
          <p class="panel__note">{t("settings.computers.admin.alwaysOn")}</p>
        </Show>

        <Show
          when={props.computersCapability.desktops}
          fallback={<p class="panel__note">{t("settings.computers.desktop.unavailable")}</p>}
        >
          <form
            class="panel__form"
            onSubmit={(event) => {
              event.preventDefault();
              void createComputer();
            }}
          >
            <h3 class="panel__subtitle">{t("settings.computers.desktop.create")}</h3>
            <div class="field-row">
              <label class="field">
                <span class="field__label">{t("settings.computers.create.name")}</span>
                <input
                  class="input"
                  name="computer_name"
                  maxlength={64}
                  value={computerName()}
                  onInput={(event) => setComputerName(event.currentTarget.value)}
                />
              </label>
              <div class="field">
                <span class="field__label">{t("settings.computers.create.sharing")}</span>
                <input type="hidden" name="computer_sharing" value={computerSharing()} />
                <SegmentedControl<Computer["sharing"]>
                  label={t("settings.computers.create.sharing")}
                  value={computerSharing()}
                  items={[
                    { value: "shared", label: t("computer.sharing.shared") },
                    { value: "exclusive", label: t("computer.sharing.exclusive") },
                  ]}
                  onChange={setComputerSharing}
                />
              </div>
            </div>
            <div class="panel__foot panel__foot--end">
              <button
                class="btn btn--primary"
                type="submit"
                disabled={props.busy || computerName().trim() === "" || desktopQuotaFull()}
              >
                {props.busy ? t("common.working") : t("settings.computers.create.action")}
                <Icon name="arrow-right" size="sm" />
              </button>
            </div>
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
              <span class="field__hint">{t("settings.computers.desktop.userFull")}</span>
            </Show>
            <Show
              when={
                props.computersCapability.used < props.computersCapability.limit &&
                props.computersCapability.space_used >= props.computersCapability.space_limit
              }
            >
              <span class="field__hint">{t("settings.computers.desktop.full")}</span>
            </Show>
            <span class="field__hint">{t("settings.computers.create.hint")}</span>
          </form>
        </Show>

        <Show when={localPairing()}>
          <div class="panel__form">
            <h3 class="panel__subtitle">{t("settings.computers.connect.title")}</h3>
            <p class="panel__note">{t("settings.computers.connect.hint")}</p>
            <div class="panel__foot panel__foot--end">
              <button
                class="btn btn--primary"
                type="button"
                disabled={props.busy || connecting() || connected()}
                onClick={() => void connectThisComputer()}
              >
                {connecting()
                  ? t("settings.computers.connect.working")
                  : connected()
                    ? t("settings.computers.connect.connected")
                    : pairedHere()
                      ? t("settings.computers.connect.reconnect")
                      : t("settings.computers.connect.action")}
                <Icon name="arrow-right" size="sm" />
              </button>
            </div>
            <Show when={connecting()}>
              <span class="field__hint" role="status">
                {t("settings.computers.connect.confirming")}
              </span>
            </Show>
            <Show when={connected()}>
              <span class="field__hint" role="status">
                {t("settings.computers.connect.done")}
              </span>
            </Show>
            <Show when={connectFailed()}>
              <span class="field__hint" role="alert">
                {t("settings.computers.connect.failed")}
                <Show when={connectReason()}>
                  {(reason) => <> {t("settings.computers.connect.reason", { reason: reason() })}</>}
                </Show>
              </span>
            </Show>
          </div>
        </Show>

        <form
          class="panel__form"
          onSubmit={(event) => {
            event.preventDefault();
            void addComputer();
          }}
        >
          <h3 class="panel__subtitle">{t("settings.computers.add.title")}</h3>
          <CommandSnippet
            command={`neha computer pair --space ${location.origin}`}
            description="settings.computers.pair.commandHint"
          />
          <div class="settings-inline-add">
            <label class="field">
              <span class="field__label">{t("settings.computers.add.code")}</span>
              <input
                class="input mono"
                name="pairing_code"
                autocomplete="off"
                spellcheck={false}
                maxlength={16}
                placeholder={t("settings.computers.add.placeholder")}
                value={pairingCode()}
                onInput={(event) => setPairingCode(event.currentTarget.value)}
              />
            </label>
            <button
              class="btn btn--primary"
              type="submit"
              disabled={props.busy || pairingCode().trim() === ""}
            >
              {props.busy ? t("common.working") : t("settings.computers.add.action")}
              <Icon name="arrow-right" size="sm" />
            </button>
          </div>
        </form>

        {/* The SSH connection is its own form: it works on a Space that runs
            no Hosted Computers, and the disclosure keeps it out of the way
            until a User has a host to add. */}
        <SshComputerForm
          state={props.state}
          computers={props.computers}
          busy={props.busy}
          onProbe={props.onProbeSsh}
          publicHostsOnly={props.publicHostsOnly === true}
          onCreate={props.onCreateSsh}
          onUpdate={props.onUpdateSsh}
          onNote={props.onNote}
        />
      </section>
    </Show>
  );
}
