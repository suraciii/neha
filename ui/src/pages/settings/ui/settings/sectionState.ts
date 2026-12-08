import { createSignal } from "solid-js";
import type { Computer } from "@/shared/api";
import type { CreatedInvitationAnswer } from "../../model/store";

// Section drafts and confirmations live for the whole dialog, not for one
// mount of its pane. A phone's Back removes the pane from the DOM; reopening a
// section must restore the state the User already entered.
export interface VaultEditor {
  entry: string;
  form: "edit" | "replace";
}

export function createAccountSectionState() {
  const [armedSignOutEverywhere, setArmedSignOutEverywhere] = createSignal(false);
  const [armedPasskeyRemove, setArmedPasskeyRemove] = createSignal<string | null>(null);
  const [currentPassword, setCurrentPassword] = createSignal("");
  const [newPassword, setNewPassword] = createSignal("");
  const [againPassword, setAgainPassword] = createSignal("");
  const [passwordError, setPasswordError] = createSignal<string | null>(null);
  const [passwordChanged, setPasswordChanged] = createSignal(false);
  return {
    armedSignOutEverywhere,
    setArmedSignOutEverywhere,
    armedPasskeyRemove,
    setArmedPasskeyRemove,
    currentPassword,
    setCurrentPassword,
    newPassword,
    setNewPassword,
    againPassword,
    setAgainPassword,
    passwordError,
    setPasswordError,
    passwordChanged,
    setPasswordChanged,
  };
}

export function createModelSectionState() {
  const [armedRemove, setArmedRemove] = createSignal<string | null>(null);
  return { armedRemove, setArmedRemove };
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
  const [created, setCreated] = createSignal<CreatedInvitationAnswer | null>(null);
  const [inviteLabel, setInviteLabel] = createSignal("");
  const [copied, setCopied] = createSignal(false);
  const [armedRevoke, setArmedRevoke] = createSignal<string | null>(null);
  return {
    created,
    setCreated,
    inviteLabel,
    setInviteLabel,
    copied,
    setCopied,
    armedRevoke,
    setArmedRevoke,
  };
}

export function createMembersSectionState() {
  const [armedTransfer, setArmedTransfer] = createSignal<string | null>(null);
  const [armedAuthenticatorReset, setArmedAuthenticatorReset] = createSignal<string | null>(null);
  const [armedMemberRemove, setArmedMemberRemove] = createSignal<string | null>(null);
  const [welcomeWanted, setWelcomeWanted] = createSignal<boolean | null>(null);
  return {
    armedTransfer,
    setArmedTransfer,
    armedAuthenticatorReset,
    setArmedAuthenticatorReset,
    armedMemberRemove,
    setArmedMemberRemove,
    welcomeWanted,
    setWelcomeWanted,
  };
}

export function createNotificationsSectionState() {
  const [busy, setBusy] = createSignal(false);
  const [error, setError] = createSignal(false);
  return { busy, setBusy, error, setError };
}

export function createVaultSectionState() {
  const [armedRemove, setArmedRemove] = createSignal<string | null>(null);
  const [editor, setEditor] = createSignal<VaultEditor | null>(null);
  return { armedRemove, setArmedRemove, editor, setEditor };
}

export function createSettingsSectionState() {
  return {
    account: createAccountSectionState(),
    models: createModelSectionState(),
    computers: createComputersSectionState(),
    spaceComputers: createSpaceComputersSectionState(),
    invitations: createInvitationsSectionState(),
    members: createMembersSectionState(),
    notifications: createNotificationsSectionState(),
    vault: createVaultSectionState(),
  };
}

export function disarmSettingsConfirmations(state: ReturnType<typeof createSettingsSectionState>) {
  state.account.setArmedSignOutEverywhere(false);
  state.account.setArmedPasskeyRemove(null);
  state.models.setArmedRemove(null);
  state.computers.setArmedReset(null);
  state.computers.setArmedDesktopDelete(null);
  state.computers.setArmedDesktopStop(null);
  state.computers.setArmedComputerRevoke(null);
  state.spaceComputers.setArmedAdminStop(null);
  state.invitations.setArmedRevoke(null);
  state.members.setArmedTransfer(null);
  state.members.setArmedAuthenticatorReset(null);
  state.members.setArmedMemberRemove(null);
  state.vault.setArmedRemove(null);
}
