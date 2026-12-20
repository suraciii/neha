import { createEffect, createMemo, createSignal, For, onCleanup, Show, untrack } from "solid-js";
import { type Bot, type Computer, computerOffersScreen } from "@/shared/api";
import { localSpacePage } from "@/shared/desktop";
import { t } from "@/shared/i18n";
import { openShortcutLayer } from "@/shared/lib/interaction";
import { computeDrainingReason, formatHourlyRate } from "@/shared/lib/usage";
import ActionMenu from "@/shared/ui/ActionMenu";
import Badge from "@/shared/ui/Badge";
import Banner from "@/shared/ui/Banner";
import BotAvatar from "@/shared/ui/BotAvatar";
import Button from "@/shared/ui/Button";
import CommandSnippet from "@/shared/ui/CommandSnippet";
import CopyButton from "@/shared/ui/CopyButton";
import EmptyState from "@/shared/ui/EmptyState";
import { Field, Input } from "@/shared/ui/Field";
import Icon from "@/shared/ui/Icon";
import IconButton from "@/shared/ui/IconButton";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import SegmentedControl from "@/shared/ui/SegmentedControl";
import SubpageFormFoot from "@/shared/ui/SubpageFormFoot";
import { computerAddRequest, consumeComputerAdd } from "../../model/settings";
import type { SettingsSectionHead } from "../SettingsDialog";
import ComputerInfoSection from "./computers/ComputerInfoSection";
import ComputerPermissionSection from "./computers/ComputerPermissionSection";
import ComputerRuntimeSection from "./computers/ComputerRuntimeSection";
import ComputerWorkspaceSection from "./computers/ComputerWorkspaceSection";
import { createComputersModel } from "./computers/model";
import { createThisComputer } from "./computers/pairing";
import type { AddStage } from "./computers/presentation";
import {
  DESKTOP_RELEASES_URL,
  kindOf,
  rowActionLabel,
  sharingOf,
  sshAddress,
  testSshConnection,
} from "./computers/presentation";
import type {
  ComputersDetailState,
  ComputersSectionProps,
  PolicyDraft,
  ScreenGeometryDraft,
  WorkspaceDraft,
} from "./computers/types";
import SshComputerForm, { beginSshEdit } from "./SshComputerForm";
import "./ComputersSection.css";

export default function ComputersSection(props: ComputersSectionProps) {
  const {
    armedReset,
    setArmedReset,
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
    setArmedComputerRevoke,
    armedBotGrantRevoke,
    setArmedBotGrantRevoke,
    selectedComputer,
    setSelectedComputer,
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
  // A billed Computer's `Awake · Xm` moves on its own; every row shares one
  // interval, and it only runs while some Computer reports a start.
  const [now, setNow] = createSignal(Date.now());
  // How many background processes each Computer is running, read when its Stop
  // or Reset control arms so the confirmation can name what ends with the
  // machine. The map keeps the answer per Computer while the section stays open.
  const [runningProcesses, setRunningProcesses] = createSignal<Record<string, number | null>>({});
  // Transient detail state belongs to the section, keyed by Computer id, so a
  // list refresh with fresh objects for the same Computer keeps the reader's
  // draft, refusal, and feedback. Changing the selected Computer clears the
  // workspace and permission feedback; the draft signals stay per-Computer.
  const [workspaceDraft, setWorkspaceDraft] = createSignal<WorkspaceDraft | null>(null);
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
  const rowButtons = new Map<string, HTMLButtonElement>();
  const menuTriggers = new Map<string, HTMLButtonElement>();
  const grantTriggers = new Map<string, HTMLButtonElement>();
  const botRows = new Map<string, HTMLButtonElement>();
  const optionTriggers = new Map<AddStage, HTMLButtonElement>();
  const [savingRename, setSavingRename] = createSignal(false);
  const [sshBusy, setSshBusy] = createSignal(false);
  // A policy write shows the new choice at once. A refusal puts the previous
  // value back, so the control never claims a choice the Space did not keep.
  const [policyDraft, setPolicyDraft] = createSignal<PolicyDraft | null>(null);
  // A Hosted Computer's screen size is offered only when its runtime declares a
  // Screen: a process-local Hosted Computer has none, while the worker-backed
  // Default Computer does. The write is one command; while it is in flight the
  // control shows the chosen tier, and a refusal puts back the confirmed value.
  const [screenGeometryDraft, setScreenGeometryDraft] = createSignal<ScreenGeometryDraft | null>(
    null,
  );
  const detailState: ComputersDetailState = {
    workspace: {
      workspaceDraft,
      setWorkspaceDraft,
      workspaceError,
      setWorkspaceError,
      workspaceSaving,
      setWorkspaceSaving,
      workspaceOpening,
      setWorkspaceOpening,
      workspaceOpenError,
      setWorkspaceOpenError,
    },
    permission: {
      permissionBusy,
      setPermissionBusy,
      permissionFeedback,
      setPermissionFeedback,
    },
    runtime: {
      policyDraft,
      setPolicyDraft,
      screenGeometryDraft,
      setScreenGeometryDraft,
    },
  };
  // A paired Computer opens its detail page as soon as the refreshed list
  // names it, so a slow list answer never strands the User on the add form.
  const [pendingDetail, setPendingDetail] = createSignal<string | null>(null);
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

  const pairing = createThisComputer(props);
  const {
    connecting,
    setConnecting,
    setConnected,
    pairedId,
    setPairedId,
    setPairedHere,
    connectFailed,
    setConnectFailed,
    bridge,
    connectedHere,
    pairedHereNow,
    isThisComputer,
    localSpaceOwn,
    thisComputerOnline,
    connectThisComputer,
  } = pairing;
  const model = createComputersModel({ props, state: props.state, pairing, now, runningOn });
  const {
    computeSupported,
    managed,
    displayName,
    botName,
    computeRate,
    homeBotsOf,
    grantedBotsOf,
    grantCandidatesOf,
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
    showThisComputerSetup,
    canGrant,
    canMakeExclusive,
    removalOf,
    removalLabel,
    removalConfirm,
    removalHint,
    removalArmed,
    stopConfirmCopy,
    stopHintCopy,
    resetConfirmCopy,
    resetHintCopy,
  } = model;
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
  // owner lets another one use it; sharing may return to one Bot only while
  // that Bot is alone on the machine.
  async function updateComputerSharing(computer: Computer, sharing: Computer["sharing"]) {
    if (props.busy) return;
    props.onNote(null);
    const saved =
      computer.kind === "ssh"
        ? await props.onUpdateSsh({ computer: computer.id, sharing })
        : await props.onShare(computer.id, sharing);
    if (saved) {
      props.onNote(
        sharing === "shared"
          ? "settings.computers.share.done"
          : "settings.computers.makeExclusive.done",
      );
    }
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

  function renderBotRow(computer: () => Computer, known: Bot, granted: boolean) {
    // The keyed row owns this identity for its lifetime. Names, pictures and
    // access below still follow the live record.
    const key = untrack(() => `${computer().id}:${known.id}:${granted ? "granted" : "home"}`);
    const panelId = `computer-bot-${key}`;
    const expandable = () => botHasDetail(computer(), known, granted);
    const armed = () => {
      const current = armedBotGrantRevoke();
      return (
        granted &&
        current !== null &&
        current.computer === computer().id &&
        current.bot === known.id
      );
    };
    const open = () => armed() || expandedBots().includes(key);
    const access = () => accessOf(known, computer());
    const facts = () => accessFactsOf(known, computer());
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
                <Show when={computerOffersScreen(computer()) && !granted}>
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
                      computer: displayName(computer()),
                    })}
                    confirmLabel={t("settingsGrants.revoke.confirm")}
                    hint={t("settingsGrants.revoke.hint", {
                      name: name(),
                      computer: displayName(computer()),
                    })}
                    disabled={props.busy}
                    fallback={() => botRows.get(key) ?? menuTriggers.get(computer().id)}
                    onArm={() => {
                      setExpandedBots((current) =>
                        current.includes(key) ? current : [...current, key],
                      );
                      setArmedBotGrantRevoke({ computer: computer().id, bot: known.id });
                    }}
                    onCancel={() => setArmedBotGrantRevoke(null)}
                    onConfirm={() => revokeBotGrant(computer().id, known.id)}
                  />
                </Show>
              </div>
            </div>
          </Show>
        </Show>
      </div>
    );
  }

  function renderRenameEditor(computer: () => Computer) {
    const inputId = () => `computer-rename-${computer().id}`;
    return (
      <Show when={renaming() === computer().id}>
        <fieldset
          class="computer-device__rename"
          aria-label={t("settings.computers.rename")}
          ref={(element) => {
            renameForm = element;
          }}
          onKeyDown={onRenameEditorKey}
        >
          <Field label={t("settings.computers.rename.name")} forId={inputId()}>
            <Input
              ref={setRenameInput}
              id={inputId()}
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

  function renderBots(computer: () => Computer) {
    const home = () => homeBotsOf(computer());
    const granted = () => grantedBotsOf(computer());
    return (
      <div class="computer-bots">
        <div class="computer-bots__titlebar">
          <h3 class="computer-bots__title">{t("settings.computers.bots.title")}</h3>
          <Show when={canGrant(computer())}>
            <Button
              variant="quiet"
              size="sm"
              class="computer-bots__grant"
              ariaLabel={rowActionLabel(
                t("settings.computers.bots.authorize"),
                displayName(computer()),
              )}
              ref={(element) => grantTriggers.set(computer().id, element)}
              disabled={props.busy}
              onClick={() => beginGrant(computer().id)}
            >
              <Icon name="plus" size="sm" />
              {t("settings.computers.bots.authorize")}
            </Button>
          </Show>
        </div>

        <Show
          when={home().length + granted().length > 0}
          fallback={<p class="computer-bots__empty">{t("settings.computers.bots.none")}</p>}
        >
          <Show when={granted().length > 0 && home().length > 0}>
            <div class="computer-bots__head">
              <span>{t("settingsGrants.home")}</span>
              <span>{t("settings.computers.access.heading")}</span>
            </div>
          </Show>
          <For each={home()}>{(known) => renderBotRow(computer, known, false)}</For>
          <Show when={granted().length > 0}>
            <div class="computer-bots__head computer-bots__head--sub">
              <span>{t("settingsGrants.granted")}</span>
              <span>{t("settings.computers.access.heading")}</span>
            </div>
            <For each={granted()}>{(known) => renderBotRow(computer, known, true)}</For>
          </Show>
        </Show>

        <Show when={canGrant(computer()) && grantComputer() === computer().id}>
          <div class="computer-grant">
            <span class="row__meta">{t("settingsGrants.grant.choose")}</span>
            <div class="computer-grant__choices">
              <For each={grantCandidatesOf(computer())}>
                {(known) => (
                  <Button
                    ref={(element) => {
                      firstGrant ??= element;
                    }}
                    variant="soft"
                    size="sm"
                    ariaLabel={t("settingsGrants.grant.label", {
                      name: botName(known),
                      computer: displayName(computer()),
                    })}
                    disabled={props.busy}
                    onClick={() => void grantBot(computer().id, known.id)}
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

  function renderConfirmations(computer: () => Computer) {
    return (
      <div class="computer-device__confirmations">
        <Show when={canStop(computer())}>
          <InlineConfirm
            armed={armedDesktopStop() === computer().id}
            label={t("settings.computers.desktop.stop")}
            confirmLabel={stopConfirmCopy(computer())}
            hint={stopHintCopy(computer())}
            hiddenTrigger
            tone="neutral"
            disabled={props.busy}
            fallback={() => menuTriggers.get(computer().id)}
            onArm={() => armDesktopStop(computer().id)}
            onCancel={() => setArmedDesktopStop(null)}
            onConfirm={() => stopDesktop(computer().id)}
          />
        </Show>
        <Show when={resettable(computer())}>
          <InlineConfirm
            armed={armedReset() === computer().id}
            label={t("bot.computer.reset")}
            confirmLabel={resetConfirmCopy(computer())}
            hint={resetHintCopy(computer())}
            hiddenTrigger
            tone="neutral"
            disabled={props.busy}
            fallback={() => menuTriggers.get(computer().id)}
            onArm={() => armReset(computer().id)}
            onCancel={() => setArmedReset(null)}
            onConfirm={() => reset(computer().id)}
          />
        </Show>
      </div>
    );
  }

  function renderRemoval(computer: () => Computer) {
    const removal = () => removalOf(computer());
    return (
      <Show when={removal()}>
        {(kind) => (
          <div class="computers-detail__remove">
            <InlineConfirm
              armed={removalArmed(kind(), computer())}
              label={removalLabel(kind())}
              ariaLabel={rowActionLabel(removalLabel(kind()), displayName(computer()))}
              confirmLabel={removalConfirm(kind(), computer())}
              hint={removalHint(kind(), computer())}
              actionVariant="ghost-danger"
              actionClass="computers-detail__remove-trigger"
              disabled={props.busy}
              fallback={() => addTrigger ?? null}
              onArm={() => {
                if (kind() === "revoke") setArmedComputerRevoke(computer().id);
                else if (kind() === "ssh") setArmedSshDelete(computer().id);
                else setArmedDesktopDelete(computer().id);
              }}
              onCancel={() => {
                if (kind() === "revoke") setArmedComputerRevoke(null);
                else if (kind() === "ssh") setArmedSshDelete(null);
                else setArmedDesktopDelete(null);
              }}
              onConfirm={() => {
                if (kind() === "revoke") return revokeComputer(computer().id);
                if (kind() === "ssh") return deleteSsh(computer().id);
                return deleteDesktop(computer().id);
              }}
            />
          </div>
        )}
      </Show>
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
              onSelect: () => void updateComputerSharing(computer, "shared"),
            },
          ]
        : []),
      ...(canMakeExclusive(computer)
        ? [
            {
              label: t("settings.computers.makeExclusive"),
              ariaLabel: rowActionLabel(t("settings.computers.makeExclusive"), name),
              disabled: props.busy,
              onSelect: () => void updateComputerSharing(computer, "exclusive"),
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

  // Opening the working directory is the desktop shell's own action on this
  // machine. A browser has no folder to open, and another machine's path is
  // not here; the shell also owns the pairing check.
  const canOpenWorkspace = (computer: Computer) =>
    isThisComputer(computer) && typeof bridge()?.openLocalWorkspace === "function";

  function renderDetail(computer: () => Computer) {
    // A pending write or a refreshed list changes what this page shows without
    // leaving the page. Read through accessors so the open page updates in place
    // instead of freezing its first render or remounting its controls.
    const name = () => displayName(computer());
    const items = () => menuItems(computer());
    return (
      <div class="computers-detail" data-computer={computer().id}>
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
            <Icon name={computer().kind === "ssh" ? "server" : "monitor"} size="lg" />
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
              <span class={`computer-state is-${statusTone(computer())}`}>
                <span class="computer-state__dot" aria-hidden="true" />
                {statusText(computer())}
              </span>
              <Show when={isThisComputer(computer())}>
                <Badge>{t("settings.computers.thisComputer")}</Badge>
              </Show>
            </div>
            <Show
              when={
                computer().kind === "local" &&
                !computer().online &&
                !localSpaceOwn(computer()) &&
                !isThisComputer(computer())
              }
            >
              <p class="row__meta computer-device__meta">
                {onlineCommands(t("settings.computers.detail.offline.before"))}
              </p>
            </Show>
            <p class="row__meta computer-device__meta">
              {kindOf(computer())} · {sharingOf(computer())}
            </p>
            <Show
              when={!props.isLocalDeployment && computer().kind === "hosted" && computeSupported()}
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
                computer().kind === "hosted" &&
                computeSupported() &&
                props.computersCapability.compute_paused === true
              }
            >
              <p class="row__meta computer-device__meta">
                {t("settings.computers.compute.paused")}
              </p>
            </Show>
            <Show when={computeDrainingReason(computer())}>
              {(reason) => (
                <p class="row__meta computer-device__meta is-warning">
                  {t("settings.computers.compute.draining", { reason: reason() })}
                </p>
              )}
            </Show>
            <Show when={computer().kind === "ssh"}>
              <p class="row__meta computer-device__meta mono">{sshAddress(computer())}</p>
            </Show>
            <Show when={isThisComputer(computer()) && connectFailed() && !thisComputerOnline()}>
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
                disabled={props.busy || renaming() === computer().id}
                onTrigger={(element) => menuTriggers.set(computer().id, element)}
                items={items()}
              />
            </div>
          </Show>
        </div>

        {renderRenameEditor(computer)}

        {renderBots(computer)}

        <ComputerRuntimeSection
          computer={computer()}
          busy={props.busy}
          runtime={detailState.runtime}
          onSetScreenGeometry={props.onSetScreenGeometry}
          onSetExecutionPolicy={props.onSetExecutionPolicy}
          onNote={props.onNote}
        />

        <ComputerWorkspaceSection
          computer={computer()}
          busy={props.busy}
          accountId={props.account.id}
          computers={props.computers}
          canOpenWorkspace={canOpenWorkspace(computer())}
          selectedId={selectedComputer}
          workspace={detailState.workspace}
          onSetWorkspace={props.onSetWorkspace}
          onNote={props.onNote}
        />

        <ComputerPermissionSection
          computer={computer()}
          openDevice={openDevice}
          onToggleDevice={toggleDevice}
          selectedId={selectedComputer}
          permission={detailState.permission}
          onRequestPermission={props.onRequestPermission}
        />

        <ComputerInfoSection computer={computer()} />

        {renderConfirmations(computer)}

        {renderRemoval(computer)}
      </div>
    );
  }

  // The detail page lives for one Computer id, not for one object identity: a
  // refreshed list replaces the record in place, while a late callback after
  // the page closed still reads the last record it was showing.
  function detailComputer(id: string): () => Computer {
    let last: Computer | null = null;
    return () => {
      const current = selected();
      if (current !== null && current.id === id) {
        last = current;
        return current;
      }
      if (last !== null) return last;
      const known = managed().find((computer) => computer.id === id);
      if (known) {
        last = known;
        return known;
      }
      throw new Error("the selected Computer is no longer present");
    };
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
            <Show when={selected()?.id ?? null} keyed fallback={<ListView />}>
              {(id) => renderDetail(detailComputer(id))}
            </Show>
          }
        >
          <AddView />
        </Show>
      </section>
    </Show>
  );
}
