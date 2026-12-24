// Derived view state for the Computers settings pane: the ordered list of
// managed Computers, their display names, status and Bot access, and the
// confirmations and removals each row can offer. The section composes the
// pairing and process state; this module owns the rules read from both.
import { type Accessor, createMemo } from "solid-js";
import {
  type Bot,
  type Computer,
  computerComputeSupported,
  computerOffersScreen,
} from "@/shared/api";
import { localSpacePage } from "@/shared/desktop";
import { t } from "@/shared/i18n";
import {
  botDisplayName,
  computerDisplayName,
  hostedWorkerState,
  hostedWorkerStateLabel,
  isCurrentComputer,
} from "@/shared/lib/computers";
import { computeAwakeSeconds, formatComputeDuration } from "@/shared/lib/usage";
import type { ThisComputer } from "./pairing";
import { sshAccess, stateOf, updateStateWordOf } from "./presentation";
import type { ComputersSectionProps, ComputersSectionState } from "./types";

interface ComputersModelInputs {
  props: ComputersSectionProps;
  state: ComputersSectionState;
  pairing: ThisComputer;
  now: Accessor<number>;
  runningOn: (computer: string) => number | null;
}

export function createComputersModel(inputs: ComputersModelInputs) {
  const { props, state, pairing, now, runningOn } = inputs;
  const {
    thisComputer,
    isThisComputer,
    localSpaceOwn,
    thisComputerOnline,
    connecting,
    pairingBridge,
  } = pairing;
  const { selectedComputer, armedComputerRevoke, armedSshDelete, armedDesktopDelete } = state;
  const computeSupported = () => computerComputeSupported(props.computersCapability);
  const managed = createMemo(() => {
    // A local record the owner withdrew keeps its Bots and grants, but it is
    // no longer a Computer this list offers; pairing again brings it back.
    const current = props.computers.filter(
      (computer) =>
        isCurrentComputer(computer) ||
        // The Local Space records this machine before its daemon pairs. It is
        // this machine, not a withdrawn record, and belongs in the list in both
        // the Desktop Local Space view and a standalone browser tab.
        ((localSpacePage() || props.isLocalDeployment === true) &&
          computer.kind === "local" &&
          computer.space === true),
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
  // Every Bot that uses one Computer: its Home roster and the Bots allowed in
  // through a Computer Grant. The Space refuses more than one user when a
  // shared Computer becomes exclusive, so the page counts both rosters.
  const botsUsing = (computer: Computer): Bot[] => {
    const seen = new Set<string>();
    const users: Bot[] = [];
    for (const known of [...homeBotsOf(computer), ...grantedBotsOf(computer)]) {
      if (seen.has(known.id)) continue;
      seen.add(known.id);
      users.push(known);
    }
    return users;
  };
  // A shared Hosted or SSH Computer with one Bot at most can return to one Bot
  // only. The Default Computer stays shared, and a Computer with more Bots is
  // refused by the Space, so the action stays hidden instead of failing.
  const canMakeExclusive = (computer: Computer): boolean =>
    (computer.kind === "hosted" || computer.kind === "ssh") &&
    !computer.space &&
    computer.sharing === "shared" &&
    botsUsing(computer).length <= 1;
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

  function statusTone(computer: Computer): "online" | "offline" | "wait" | "error" {
    const blockedUpdate =
      computer.kind === "local" &&
      (computer.update_status === "update_required" || computer.update_status === "space_outdated");
    if (blockedUpdate) return "error";
    if (computer.kind === "local" && computer.update_status === "updating") return "wait";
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
    if (hosted === "starting" || hosted === "restoring" || hosted === "queued") return "wait";
    if (hosted === "failed") return "error";
    if (hosted === "asleep") return "offline";
    return computer.online ? "online" : "offline";
  }

  function statusText(computer: Computer): string {
    const updateWord = updateStateWordOf(computer);
    if (updateWord !== null) return updateWord;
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

  // The browser guide answers "how do I get this machine in here at all", so it
  // belongs only to a reader with no shell that can pair this machine. The
  // desktop shell is that app: sending it to download and sign in to itself
  // would be circular.
  const showDesktopInstallGuide = () => pairingBridge() === null;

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
      const names = botsUsing(computer).map(botName);
      if (names.length > 0) {
        return t("settings.computers.remove.hintBots", { names: names.join(", ") });
      }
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

  return {
    computeSupported,
    managed,
    displayName,
    botName,
    stateWithRuntime,
    computeRate,
    botsOn,
    ownedBots,
    homeBotsOf,
    grantedBotsOf,
    grantCandidatesOf,
    grantBlocked,
    canMakeExclusive,
    resettable,
    canWake,
    canStop,
    accessFactsOf,
    accessOf,
    desktopQuotaFull,
    selected,
    statusTone,
    statusText,
    listStatusText,
    botHasDetail,
    currentSpaceName,
    removeFromLabel,
    showThisComputerSetup,
    showDesktopInstallGuide,
    canGrant,
    removalOf,
    removalLabel,
    removalConfirm,
    removalHint,
    removalArmed,
    stopConfirmCopy,
    stopHintCopy,
    resetConfirmCopy,
    resetHintCopy,
  };
}
