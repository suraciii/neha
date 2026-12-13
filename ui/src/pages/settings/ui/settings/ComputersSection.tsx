import { createEffect, createMemo, createSignal, For, Show, untrack } from "solid-js";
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
import { type MessageKey, permissionKind, permissionState, t } from "@/shared/i18n";
import { hostedWorkerState, hostedWorkerStateLabel } from "@/shared/lib/computerState";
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
import BotAvatar from "@/shared/ui/BotAvatar";
import Icon from "@/shared/ui/Icon";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import SegmentedControl from "@/shared/ui/SegmentedControl";
import type { DesktopCapability, SettingsReadStatus } from "../../model/store";
import CommandSnippet from "../CommandSnippet";
import type { SectionProps } from "./SectionProps";
import SettingsAction from "./SettingsAction";
import SshComputerForm, { beginSshEdit } from "./SshComputerForm";
import type { createComputersSectionState } from "./sectionState";
import "./ComputersSection.css";

type AddStage = "choose" | "pair" | "ssh" | "hosted";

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
    // Keep the billed default first. Within the remaining list, prioritize the
    // machines with assigned Bots without reordering on each online event.
    const homes = new Set(props.bots.map((bot) => bot.computer));
    const assigned = (computer: Computer) =>
      computer.space ||
      (computer.home_bots ? computer.home_bots.length > 0 : homes.has(computer.id));
    others.sort((a, b) => Number(assigned(b)) - Number(assigned(a)));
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
  const rows = new Map<string, HTMLDivElement>();
  const menuTriggers = new Map<string, HTMLButtonElement>();
  const grantTriggers = new Map<string, HTMLButtonElement>();
  const botRows = new Map<string, HTMLButtonElement>();
  const optionTriggers = new Map<AddStage, HTMLButtonElement>();
  const [savingRename, setSavingRename] = createSignal(false);
  const [connecting, setConnecting] = createSignal(false);
  // The shell's terminal answer for this machine, only after every part of the
  // pairing transaction succeeded. A saved pairing record is not connectivity.
  const [connected, setConnected] = createSignal(false);
  // The Computer id the shell says belongs to this machine. Comparing ids is
  // the only safe merge: a name, list position, or online flag proves nothing.
  const [pairedId, setPairedId] = createSignal<string | null>(null);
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
  // The listed Computer the shell's pairing names, if this page lists it.
  const thisComputer = createMemo(() => {
    const id = pairedId();
    if (id === null) return null;
    return (
      props.computers.find((computer) => computer.kind === "local" && computer.id === id) ?? null
    );
  });
  const isThisComputer = (computer: Computer) =>
    computer.kind === "local" && thisComputer()?.id === computer.id;
  // Once the Space lists the same id, its `online` is the current truth. The
  // shell's one-shot pairing state must not outlive that record: a daemon that
  // went offline after connecting would otherwise read online forever.
  const thisComputerOnline = () => {
    const listed = thisComputer();
    if (listed !== null) return listed.online === true;
    return connected();
  };
  // A record that goes offline also retires the shell's earlier success, so
  // the setup row cannot keep claiming a connection the list now denies.
  createEffect(
    () => thisComputer()?.online,
    (online, previous) => {
      if (online === false && previous === true) setConnected(false);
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
      if (known !== null) setPairedHere(true);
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
            setConnectReason(status.message);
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
          setConnectReason(null);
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
    // shell success must not block the Reconnect the card just offered.
    if (!pairing || connecting() || thisComputerOnline()) return;
    props.onNote(null);
    setConnectFailed(false);
    setConnectReason(null);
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
          setConnectReason(result.message ?? null);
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

  function leaveAdd() {
    editReturnTo = null;
    setAddOpen(false);
    setAddStage("choose");
    setAddOrigin("add");
    focusAddTrigger();
  }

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
      return openShortcutLayer({ id: "add-computer", close: backFromAdd });
    },
  );

  // An SSH form closes itself after Save or Cancel; Settings only returns the
  // keyboard to the menu that opened an edit, or to Add for a new Computer.
  function closeSshStage() {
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
    dialog = rows.get(computer.id)?.closest<HTMLElement>(".dialog") ?? dialog;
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
      leaveAdd();
    }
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
        setConnectReason(null);
        setConnecting(false);
      }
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
      return thisComputerOnline() ? "online" : "offline";
    }
    if (computer.kind === "ssh") {
      if (computer.ssh_status === "ready" || computer.ssh_status === "connected") return "online";
      if (computer.ssh_status !== null && computer.ssh_status !== undefined) return "error";
      return "offline";
    }
    const workerBacked = computeSupported() && computer.kind === "hosted";
    const hosted = hostedWorkerState(computer, workerBacked || computerOffersScreen(computer));
    if (hosted === "awake") return "online";
    if (hosted === "starting") return "wait";
    if (hosted === "failed") return "error";
    if (hosted === "asleep") return "offline";
    return computer.online ? "online" : "offline";
  }

  function statusText(computer: Computer): string {
    if (isThisComputer(computer)) {
      if (connecting()) return t("settings.computers.connect.working");
      return thisComputerOnline() || computer.online
        ? t("chat.online")
        : t("settings.computers.status.pairedOffline");
    }
    return stateWithRuntime(computer);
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
    const body = (
      <>
        <BotAvatar name={known.name} picture={known.picture} size="md" />
        <span class="computer-bot__name">{known.name}</span>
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
                    name: known.name,
                  })
                : t("settings.computers.bot.show", {
                    name: known.name,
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
                  {t("settings.computers.bot.fullAccess", { name: known.name })}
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
                  <button
                    class="btn btn--quiet btn--sm"
                    type="button"
                    disabled={props.busy}
                    onClick={() => props.onOpenDesktop(known.id)}
                  >
                    <Icon name="monitor" size="sm" />
                    {t("settings.computers.bot.openScreen", { name: known.name })}
                  </button>
                </Show>
                <Show when={granted}>
                  {/* One instance owns both the Revoke trigger and its
                      confirmation, so arming moves focus to Cancel and Escape
                      returns to the button instead of closing Settings. */}
                  <InlineConfirm
                    armed={armed()}
                    label={t("settingsGrants.revoke.confirm")}
                    ariaLabel={t("settingsGrants.revoke.label", {
                      name: known.name,
                      computer: displayName(computer),
                    })}
                    confirmLabel={t("settingsGrants.revoke.confirm")}
                    hint={t("settingsGrants.revoke.hint", {
                      name: known.name,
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

  const addStageTitle = (): string => {
    if (addStage() === "pair") return t("settings.computers.add.option.pair");
    if (addStage() === "hosted") return t("settings.computers.add.hosted");
    if (addStage() === "ssh") {
      return addOrigin() === "edit"
        ? t("settings.computers.ssh.edit.title")
        : t("settings.computers.ssh.title");
    }
    return t("settings.computers.add.title");
  };

  // First-time setup is the one thing a reader must not hunt for: this machine
  // can join the Space before any Computer is listed. A pairing record that the
  // list does not name yet keeps the row, so Reconnect stays visible; once the
  // Space lists the same id, the Normal card owns status and reconnect.
  const showThisComputerSetup = () => pairingBridge() !== null && thisComputer() === null;

  return (
    <Show when={props.shown}>
      <section
        class="settings-section computers"
        aria-busy={props.status === "idle" || props.status === "loading" ? "true" : "false"}
      >
        <h2 class="settings-section__title">{t("settings.section.computers")}</h2>
        <Show when={!addOpen()}>
          <SettingsAction>
            <button
              class="btn btn--quiet computers-add-trigger"
              type="button"
              aria-label={t("settings.computers.add.title")}
              ref={(element) => {
                addTrigger = element;
              }}
              onClick={() => openAdd()}
            >
              <Icon name="plus" size="sm" />
              <span class="computers-add-trigger__full">{t("settings.computers.add.title")}</span>
              <span class="computers-add-trigger__short">{t("settings.computers.add.short")}</span>
            </button>
          </SettingsAction>
        </Show>

        <Show
          when={addOpen()}
          fallback={
            <>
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

              <Show when={showThisComputerSetup()}>
                <section class="computer-setup" aria-labelledby="computer-setup-title">
                  <span class="computer-device__icon" aria-hidden="true">
                    <Icon name="monitor" size="lg" />
                  </span>
                  <div class="computer-setup__body">
                    <h3 class="computer-setup__title" id="computer-setup-title">
                      {t("settings.computers.setup.title")}
                    </h3>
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
                      <span class="field__error" role="alert">
                        {t("settings.computers.connect.failed")}
                        <Show when={connectReason()}>
                          {(reason) => (
                            <> {t("settings.computers.connect.reason", { reason: reason() })}</>
                          )}
                        </Show>
                      </span>
                    </Show>
                    <Show when={!connected() && !connecting() && pairedHere()}>
                      <span class="field__hint">
                        {t("settings.computers.status.pairedOffline")}
                      </span>
                    </Show>
                  </div>
                  <Show when={!connected()}>
                    <button
                      class="btn btn--primary computer-setup__action"
                      type="button"
                      disabled={props.busy || connecting()}
                      onClick={() => void connectThisComputer()}
                    >
                      {connecting()
                        ? t("settings.computers.connect.working")
                        : pairedHere()
                          ? t("settings.computers.connect.reconnect")
                          : t("settings.computers.connect.action")}
                    </button>
                  </Show>
                </section>
              </Show>

              <Show
                when={
                  props.status === "ready" && managed().length === 0 && !showThisComputerSetup()
                }
              >
                <div class="side-empty">
                  <p class="side-empty__title">{t("settings.computers.empty.title")}</p>
                </div>
              </Show>

              <Show when={managed().length > 0}>
                <div class="rows computer-rows">
                  <For each={managed()}>
                    {(computer) => (
                      <div
                        class="row computer-device"
                        ref={(element) => {
                          rows.set(computer.id, element);
                        }}
                      >
                        <div class="computer-device__head">
                          <span class="computer-device__icon" aria-hidden="true">
                            <Icon name={computer.kind === "ssh" ? "server" : "monitor"} size="lg" />
                          </span>
                          <div class="computer-device__id">
                            <div class="computer-device__line">
                              <h3 class="row__name computer-device__name">
                                {displayName(computer)}
                              </h3>
                              <span class={`computer-state is-${statusTone(computer)}`}>
                                <span class="computer-state__dot" aria-hidden="true" />
                                {statusText(computer)}
                              </span>
                              <Show when={isThisComputer(computer)}>
                                <Badge>{t("settings.computers.thisComputer")}</Badge>
                              </Show>
                            </div>
                            <p class="row__meta computer-device__meta">
                              {kindOf(computer)} · {sharingOf(computer)}
                            </p>
                            <Show
                              when={
                                !props.isLocalDeployment &&
                                computer.kind === "hosted" &&
                                computeSupported()
                              }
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
                              <p class="row__meta computer-device__meta mono">
                                {sshAddress(computer)}
                              </p>
                            </Show>
                            <Show
                              when={
                                isThisComputer(computer) &&
                                !thisComputerOnline() &&
                                (pairingBridge() !== null || connecting() || connectFailed())
                              }
                            >
                              <div class="computer-device__connect">
                                <Show
                                  when={!connecting()}
                                  fallback={
                                    <span class="field__hint" role="status">
                                      {t("settings.computers.connect.confirming")}
                                    </span>
                                  }
                                >
                                  <Show when={pairingBridge() !== null}>
                                    <button
                                      class="btn btn--quiet btn--sm"
                                      type="button"
                                      disabled={props.busy}
                                      aria-label={rowActionLabel(
                                        t("settings.computers.connect.reconnectShort"),
                                        displayName(computer),
                                      )}
                                      onClick={() => void connectThisComputer()}
                                    >
                                      <Icon name="repeat" size="sm" />
                                      {t("settings.computers.connect.reconnectShort")}
                                    </button>
                                  </Show>
                                </Show>
                                <Show when={connectFailed()}>
                                  <span class="field__error" role="alert">
                                    {t("settings.computers.connect.failed")}
                                    <Show when={connectReason()}>
                                      {(reason) => (
                                        <>
                                          {" "}
                                          {t("settings.computers.connect.reason", {
                                            reason: reason(),
                                          })}
                                        </>
                                      )}
                                    </Show>
                                  </span>
                                </Show>
                              </div>
                            </Show>
                          </div>
                          <div class="computer-device__actions">
                            <ActionMenu
                              label={t("notify.rowMenu", { name: displayName(computer) })}
                              disabled={props.busy || renaming() === computer.id}
                              onTrigger={(element) => menuTriggers.set(computer.id, element)}
                              items={[
                                ...(computer.kind === "ssh"
                                  ? [
                                      {
                                        label: t("settings.computers.ssh.edit"),
                                        ariaLabel: rowActionLabel(
                                          t("settings.computers.ssh.edit"),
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
                                !computer.space
                                  ? [
                                      {
                                        label: t("settings.computers.rename"),
                                        ariaLabel: rowActionLabel(
                                          t("settings.computers.rename"),
                                          displayName(computer),
                                        ),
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
                          </div>
                        </div>

                        <Show when={renaming() === computer.id}>
                          <fieldset
                            style={{
                              margin: 0,
                              padding: 0,
                              border: 0,
                              "min-width": 0,
                              width: "100%",
                            }}
                            aria-label={t("settings.computers.rename")}
                            ref={(element) => {
                              renameForm = element;
                            }}
                            onKeyDown={onRenameEditorKey}
                          >
                            <div class="row__editor">
                              <label class="field">
                                <span class="field__label">
                                  {t("settings.computers.rename.name")}
                                </span>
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
                                  disabled={
                                    props.busy || savingRename() || renameDraft().trim() === ""
                                  }
                                  onClick={() => void saveRename()}
                                >
                                  {t("common.save")}
                                </button>
                              </div>
                            </div>
                          </fieldset>
                        </Show>

                        <div class="computer-bots">
                          <Show
                            when={homeBotsOf(computer).length > 0}
                            fallback={
                              <p class="computer-bots__empty">
                                {t("settings.computers.bots.none")}
                              </p>
                            }
                          >
                            <div class="computer-bots__head">
                              <span>{t("settingsGrants.home")}</span>
                              <span>{t("settings.computers.access.heading")}</span>
                            </div>
                            <For each={homeBotsOf(computer)}>
                              {(known) => renderBotRow(computer, known, false)}
                            </For>
                          </Show>
                          <Show when={grantedBotsOf(computer).length > 0}>
                            <div class="computer-bots__head computer-bots__head--sub">
                              <span>{t("settingsGrants.granted")}</span>
                              <span>{t("settings.computers.access.heading")}</span>
                            </div>
                            <For each={grantedBotsOf(computer)}>
                              {(known) => renderBotRow(computer, known, true)}
                            </For>
                          </Show>
                          <Show
                            when={
                              (computer.kind === "local" || computer.kind === "ssh") &&
                              !grantBlocked(computer) &&
                              grantCandidatesOf(computer).length > 0
                            }
                          >
                            <Show
                              when={grantComputer() === computer.id}
                              fallback={
                                <button
                                  class="btn btn--quiet btn--sm computer-bots__grant"
                                  type="button"
                                  ref={(element) => grantTriggers.set(computer.id, element)}
                                  disabled={props.busy}
                                  onClick={() => beginGrant(computer.id)}
                                >
                                  <Icon name="plus" size="sm" />
                                  {t("settingsGrants.grant.open")}
                                </button>
                              }
                            >
                              <div class="computer-grant">
                                <span class="row__meta">{t("settingsGrants.grant.choose")}</span>
                                <div class="computer-grant__choices">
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
                                        onClick={() => void grantBot(computer.id, known.id)}
                                      >
                                        <BotAvatar
                                          name={known.name}
                                          picture={known.picture}
                                          size="sm"
                                        />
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
                              </div>
                            </Show>
                          </Show>
                        </div>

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
                              <span class="computer-device__permission-summary">
                                {deviceSummary(computer)}
                              </span>
                              <Icon
                                name={openDevice() === computer.id ? "chevron-up" : "chevron-down"}
                                size="sm"
                                class="computer-device__permission-chevron"
                              />
                            </button>
                            <Show when={openDevice() === computer.id}>
                              <div
                                class="computer-device__permission-detail"
                                id={`computer-device-${computer.id}`}
                              >
                                <Show
                                  when={
                                    (computer.permissions?.length ?? 0) > 1 ||
                                    computer.sandboxed !== true
                                  }
                                >
                                  <ul class="computer-device__permissions">
                                    <For each={computer.permissions ?? []}>
                                      {(permission) => (
                                        <li>
                                          {permissionKind(permission.kind)} ·{" "}
                                          {permissionState(permission.state)}
                                        </li>
                                      )}
                                    </For>
                                  </ul>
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

                        <Show when={computer.kind === "ssh" || computer.workspace.trim() !== ""}>
                          <details class="computer-device__details">
                            <summary>
                              <Icon name="info" size="sm" />
                              <span>{t("settings.computers.details")}</span>
                              <Icon
                                name="chevron-down"
                                size="sm"
                                class="computer-device__details-chevron"
                              />
                            </summary>
                            <dl class="computer-device__facts">
                              <Show when={computer.workspace.trim() !== ""}>
                                <dt>{t("bot.computer.workspace")}</dt>
                                <dd class="mono">{workspaceOf(computer)}</dd>
                              </Show>
                              <Show when={computer.kind === "ssh"}>
                                <dt>{t("computer.appControl.access")}</dt>
                                <dd>{sshAccess(computer)}</dd>
                              </Show>
                            </dl>
                          </details>
                        </Show>

                        <div class="computer-device__confirmations">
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
          }
        >
          <div
            class="computers-add"
            ref={(element) => {
              addBody = element;
            }}
          >
            <Show
              when={addOrigin() !== "edit"}
              fallback={<h3 class="computers-add__title">{addStageTitle()}</h3>}
            >
              <SettingsAction>
                <div class="computers-add__head">
                  <button
                    class="icon-btn computers-add__back"
                    type="button"
                    aria-label={t("common.back")}
                    ref={(element) => {
                      addBack = element;
                    }}
                    onClick={() => backFromAdd()}
                  >
                    <Icon name="chevron-left" size="sm" />
                  </button>
                  <h2 class="computers-add__title" aria-live="polite">
                    {addStageTitle()}
                  </h2>
                </div>
              </SettingsAction>
            </Show>

            <Show when={addStage() === "choose"}>
              <div class="computers-add__options">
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
                  </div>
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
                <div class="panel__foot panel__foot--end">
                  <button class="btn btn--quiet" type="button" onClick={() => backFromAdd()}>
                    {t("common.cancel")}
                  </button>
                  <button
                    class="btn btn--primary"
                    type="submit"
                    disabled={props.busy || computerName().trim() === "" || desktopQuotaFull()}
                  >
                    {props.busy ? t("common.working") : t("settings.computers.create.action")}
                    <Icon name="arrow-right" size="sm" />
                  </button>
                </div>
              </form>
            </Show>

            <Show when={addStage() === "ssh"}>
              <div class="computers-add__stage">
                <SshComputerForm
                  state={props.state}
                  computers={props.computers}
                  busy={props.busy}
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
        </Show>
      </section>
    </Show>
  );
}
