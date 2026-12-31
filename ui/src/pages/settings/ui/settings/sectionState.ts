import { createSignal } from "solid-js";
import { createAccountSectionState } from "@/shared/account";
import type {
  Computer,
  CreatedSpaceInvitation,
  DepartureImpact,
  Model,
  Rule,
  SpaceInvitationKind,
  SshAuthKind,
  SshProbeResult,
} from "@/shared/api";

// The phone Back stack needs to know when a child dialog owns the next step.
export function createModelDialogState() {
  const [open, setOpen] = createSignal(false);
  return { open, setOpen };
}

// Section drafts and confirmations live for the whole dialog, not for one
// mount of its pane. A phone's Back removes the pane from the DOM; reopening a
// section must restore the state the User already entered.
export function createModelSectionState() {
  const [armedRemove, setArmedRemove] = createSignal<string | null>(null);
  const [configuring, setConfiguring] = createSignal<Model | null>(null);
  const [adding, setAdding] = createSignal<"all" | "voice" | null>(null);
  const search = createModelDialogState();
  const voice = createModelDialogState();
  const hasDialog = () => !!(configuring() || adding() || search.open() || voice.open());
  function closeDialogs() {
    setConfiguring(null);
    setAdding(null);
    search.setOpen(false);
    voice.setOpen(false);
  }
  const [openProviders, setOpenProviders] = createSignal<ReadonlySet<string>>(new Set());
  function toggleProvider(id: string, open: boolean) {
    setOpenProviders((current) => {
      const next = new Set(current);
      if (open) next.add(id);
      else next.delete(id);
      return next;
    });
  }
  return {
    armedRemove,
    setArmedRemove,
    openProviders,
    toggleProvider,
    configuring,
    setConfiguring,
    adding,
    setAdding,
    search,
    voice,
    hasDialog,
    closeDialogs,
  };
}

export function createComputersSectionState() {
  const [armedReset, setArmedReset] = createSignal<string | null>(null);
  const [armedDesktopDelete, setArmedDesktopDelete] = createSignal<string | null>(null);
  const [armedDesktopStop, setArmedDesktopStop] = createSignal<string | null>(null);
  const [renaming, setRenaming] = createSignal<string | null>(null);
  const [renameDraft, setRenameDraft] = createSignal("");
  const [computerName, setComputerName] = createSignal("");
  const [computerSharing, setComputerSharing] = createSignal<Computer["sharing"]>("exclusive");
  const [pairingCode, setPairingCode] = createSignal("");
  const [armedComputerRevoke, setArmedComputerRevoke] = createSignal<string | null>(null);
  const [armedBotGrantRevoke, setArmedBotGrantRevoke] = createSignal<{
    computer: string;
    bot: string;
  } | null>(null);
  // One Computer at a time owns the section's pane. The detail page is a real
  // page, not a fold: the list stays one row per Computer.
  const [selectedComputer, setSelectedComputer] = createSignal<string | null>(null);
  // The SSH form is a disclosure: it starts folded and keeps the User's drafts
  // while the dialog stays open. `sshEditing` names the Computer it changes, so
  // the same form adds a new one and edits a listed one.
  const [sshOpen, setSshOpen] = createSignal(false);
  const [sshEditing, setSshEditing] = createSignal<string | null>(null);
  const [sshName, setSshName] = createSignal("");
  const [sshHost, setSshHost] = createSignal("");
  const [sshPort, setSshPort] = createSignal("22");
  const [sshUsername, setSshUsername] = createSignal("");
  const [sshAuthKind, setSshAuthKind] = createSignal<SshAuthKind>("private_key");
  const [sshPrivateKey, setSshPrivateKey] = createSignal("");
  const [sshPassphrase, setSshPassphrase] = createSignal("");
  const [sshPassword, setSshPassword] = createSignal("");
  const [sshWorkspace, setSshWorkspace] = createSignal("");
  const [sshSharing, setSshSharing] = createSignal<Computer["sharing"]>("exclusive");
  const [sshReadOnly, setSshReadOnly] = createSignal(false);
  const [sshProbe, setSshProbe] = createSignal<SshProbeResult | null>(null);
  const [sshFingerprintConfirmed, setSshFingerprintConfirmed] = createSignal(false);
  const [sshTested, setSshTested] = createSignal(false);
  const [sshError, setSshError] = createSignal<string | null>(null);
  const [armedSshDelete, setArmedSshDelete] = createSignal<string | null>(null);
  // Adding a Computer is its own quiet page inside the section: one choice of
  // how to connect, then only the form that choice needs. The choice and the
  // form drafts live here so a section switch never throws them away.
  const [addOpen, setAddOpen] = createSignal(false);
  const [addStage, setAddStage] = createSignal<"choose" | "pair" | "ssh" | "hosted">("choose");
  const [addOrigin, setAddOrigin] = createSignal<"add" | "edit">("add");
  return {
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
    sshOpen,
    setSshOpen,
    sshEditing,
    setSshEditing,
    sshName,
    setSshName,
    sshHost,
    setSshHost,
    sshPort,
    setSshPort,
    sshUsername,
    setSshUsername,
    sshAuthKind,
    setSshAuthKind,
    sshPrivateKey,
    setSshPrivateKey,
    sshPassphrase,
    setSshPassphrase,
    sshPassword,
    setSshPassword,
    sshWorkspace,
    setSshWorkspace,
    sshSharing,
    setSshSharing,
    sshReadOnly,
    setSshReadOnly,
    sshProbe,
    setSshProbe,
    sshFingerprintConfirmed,
    setSshFingerprintConfirmed,
    sshTested,
    setSshTested,
    sshError,
    setSshError,
    armedSshDelete,
    setArmedSshDelete,
    addOpen,
    setAddOpen,
    addStage,
    setAddStage,
    addOrigin,
    setAddOrigin,
  };
}

export function createSpaceComputersSectionState() {
  const [editingQuotas, setEditingQuotas] = createSignal(false);
  const [quotaUserDraft, setQuotaUserDraft] = createSignal("1");
  const [quotaSpaceDraft, setQuotaSpaceDraft] = createSignal("1");
  const [armedAdminStop, setArmedAdminStop] = createSignal<string | null>(null);
  return {
    editingQuotas,
    setEditingQuotas,
    quotaUserDraft,
    setQuotaUserDraft,
    quotaSpaceDraft,
    setQuotaSpaceDraft,
    armedAdminStop,
    setArmedAdminStop,
  };
}

export function createInvitationsSectionState() {
  const [created, setCreated] = createSignal<CreatedSpaceInvitation | null>(null);
  // The creation form opens from the section's header action. Allowing it to
  // stay closed keeps a long list of invitations readable, while the draft
  // signals keep what the User typed when they move to another section.
  const [composing, setComposing] = createSignal(false);
  const [inviteLabel, setInviteLabel] = createSignal("");
  // A new form starts on the shareable link; switching to a direct invitation
  // keeps the two drafts apart so a recipient never leaks into a link request.
  const [inviteKind, setInviteKind] = createSignal<SpaceInvitationKind>("link");
  const [recipient, setRecipient] = createSignal("");
  const [maxUses, setMaxUses] = createSignal<number>(1);
  const [armedRevoke, setArmedRevoke] = createSignal<string | null>(null);
  return {
    created,
    setCreated,
    composing,
    setComposing,
    inviteLabel,
    setInviteLabel,
    inviteKind,
    setInviteKind,
    recipient,
    setRecipient,
    maxUses,
    setMaxUses,
    armedRevoke,
    setArmedRevoke,
  };
}

export function createMembersSectionState() {
  const [armedTransfer, setArmedTransfer] = createSignal<string | null>(null);
  // The Space name's inline edit. The draft lives here so a phone's Back
  // keeps what the Owner typed while the pane is unmounted.
  const [spaceNameDraft, setSpaceNameDraft] = createSignal<string | null>(null);
  // A promotion changes what the Member may do across the Space, so it asks
  // exactly like a demotion does.
  const [armedPromote, setArmedPromote] = createSignal<string | null>(null);
  const [armedDemote, setArmedDemote] = createSignal<string | null>(null);
  const [armedRemove, setArmedRemove] = createSignal<string | null>(null);
  const [removeImpact, setRemoveImpact] = createSignal<DepartureImpact | null>(null);
  const [armedLeave, setArmedLeave] = createSignal(false);
  const [leaveImpact, setLeaveImpact] = createSignal<DepartureImpact | null>(null);
  return {
    armedTransfer,
    setArmedTransfer,
    spaceNameDraft,
    setSpaceNameDraft,
    armedPromote,
    setArmedPromote,
    armedDemote,
    setArmedDemote,
    armedRemove,
    setArmedRemove,
    removeImpact,
    setRemoveImpact,
    armedLeave,
    setArmedLeave,
    leaveImpact,
    setLeaveImpact,
  };
}

export function createNotificationsSectionState() {
  const [busy, setBusy] = createSignal(false);
  const [error, setError] = createSignal(false);
  return { busy, setBusy, error, setError };
}

export function createLabsSectionState() {
  const [armedDisable, setArmedDisable] = createSignal<string | null>(null);
  return { armedDisable, setArmedDisable };
}

// The add-rule form's draft lives at the dialog's lifetime so opening the
// Computers directory from the subpage and coming back keeps the selection
// and the typed prefix.
export interface ToolsFormState {
  open: () => boolean;
  setOpen: (open: boolean) => void;
  botId: () => string;
  setBotId: (id: string) => void;
  computerId: () => string;
  setComputerId: (id: string) => void;
  action: () => string;
  setAction: (action: string) => void;
  effect: () => Rule["effect"];
  setEffect: (effect: Rule["effect"]) => void;
  commandPrefix: () => string;
  setCommandPrefix: (value: string) => void;
  pathPrefix: () => string;
  setPathPrefix: (value: string) => void;
  touched: () => boolean;
  setTouched: (touched: boolean) => void;
  reset: () => void;
}

export function createToolsFormState(): ToolsFormState {
  const [open, setOpen] = createSignal(false);
  const [botId, setBotId] = createSignal("");
  const [computerId, setComputerId] = createSignal("");
  const [action, setAction] = createSignal("read_file");
  const [effect, setEffect] = createSignal<Rule["effect"]>("ask");
  const [commandPrefix, setCommandPrefix] = createSignal("");
  const [pathPrefix, setPathPrefix] = createSignal("");
  const [touched, setTouched] = createSignal(false);
  function reset() {
    setOpen(false);
    setBotId("");
    setComputerId("");
    setAction("read_file");
    setEffect("ask");
    setCommandPrefix("");
    setPathPrefix("");
    setTouched(false);
  }
  return {
    open,
    setOpen,
    botId,
    setBotId,
    computerId,
    setComputerId,
    action,
    setAction,
    effect,
    setEffect,
    commandPrefix,
    setCommandPrefix,
    pathPrefix,
    setPathPrefix,
    touched,
    setTouched,
    reset,
  };
}

// The permissions page owns one subpage (tool rules) and the drafts that a
// Back, Escape, Close, or a section switch must not throw away. Both live at
// the dialog's lifetime because a phone's Back unmounts the pane.
export function createApprovalsSectionState() {
  const [toolsOpen, setToolsOpen] = createSignal(false);
  const toolsForm = createToolsFormState();
  // A typed exception rule, or a tool rule the User has started filling in.
  const [dirty, setDirty] = createSignal(false);
  // The typed tool-rule draft names its own discard question.
  const [ruleDirty, setRuleDirty] = createSignal(false);
  // A page write is on its way: Back waits instead of leaving the page.
  const [saving, setSaving] = createSignal(false);
  // A choice sheet, a confirmation, or another layer above the page owns the
  // next phone Back step, exactly like a subpage does.
  const [layerOpen, setLayerOpen] = createSignal(false);
  // Bumped after the User confirms discarding, so the section clears what it
  // held without the dialog having to know which fields were open.
  const [discardToken, setDiscardToken] = createSignal(0);
  function discardDrafts() {
    setDirty(false);
    setRuleDirty(false);
    setSaving(false);
    setLayerOpen(false);
    toolsForm.reset();
    setDiscardToken((count) => count + 1);
  }
  return {
    toolsOpen,
    setToolsOpen,
    toolsForm,
    dirty,
    setDirty,
    ruleDirty,
    setRuleDirty,
    saving,
    setSaving,
    layerOpen,
    setLayerOpen,
    discardToken,
    discardDrafts,
  };
}

export function createSettingsSectionState() {
  return {
    account: createAccountSectionState(),
    approvals: createApprovalsSectionState(),
    models: createModelSectionState(),
    computers: createComputersSectionState(),
    spaceComputers: createSpaceComputersSectionState(),
    invitations: createInvitationsSectionState(),
    members: createMembersSectionState(),
    notifications: createNotificationsSectionState(),
    labs: createLabsSectionState(),
  };
}

export function disarmSettingsConfirmations(state: ReturnType<typeof createSettingsSectionState>) {
  state.account.setArmedSignOutEverywhere(false);
  state.account.setArmedPasskeyRemove(null);
  state.approvals.setLayerOpen(false);
  state.models.setArmedRemove(null);
  state.computers.setArmedReset(null);
  state.computers.setArmedDesktopDelete(null);
  state.computers.setArmedDesktopStop(null);
  state.computers.setArmedComputerRevoke(null);
  state.computers.setArmedBotGrantRevoke(null);
  state.computers.setArmedSshDelete(null);
  state.spaceComputers.setArmedAdminStop(null);
  state.invitations.setArmedRevoke(null);
  state.members.setArmedTransfer(null);
  state.members.setArmedPromote(null);
  state.members.setArmedDemote(null);
  state.members.setArmedRemove(null);
  state.members.setRemoveImpact(null);
  state.members.setArmedLeave(false);
  state.members.setLeaveImpact(null);
  state.labs.setArmedDisable(null);
}
