//! Creating, renaming, opening and removing Spaces, and the dialogs that do it.

import { type Accessor, createSignal, type Setter } from "solid-js";
import { t } from "@/shared/i18n";
import { browserLocation } from "@/shared/lib/navigation";
import { call } from "./hostApi";
import type {
  AdminSpace,
  CreatedSpaceInvitation,
  Space,
  SpaceInvitationSummary,
  SpaceMember,
} from "./hostTypes";

export interface SpaceActionRefs {
  spacesHeading?: HTMLHeadingElement;
  deleteTrigger?: HTMLButtonElement;
  leaveTrigger?: HTMLButtonElement;
  membersTrigger?: HTMLButtonElement;
  invitationsTrigger?: HTMLButtonElement;
}

export interface SpaceActionDeps {
  busy: Accessor<boolean>;
  withBusy: <T>(action: () => Promise<T>) => Promise<T | undefined>;
  ownsSpace: (space: Space) => boolean;
  managesSpace: (space: Space) => boolean;
  setSpaces: Setter<Space[]>;
  setAdminSpaces: Setter<AdminSpace[]>;
  setNotice: (message: string | null) => void;
  generatedSpaceInvitation: Accessor<(CreatedSpaceInvitation & { spaceName: string }) | null>;
  setGeneratedSpaceInvitation: Setter<(CreatedSpaceInvitation & { spaceName: string }) | null>;
  setSpaceInvitationCopied: (value: boolean) => void;
  loadSpaces: () => Promise<void>;
  refs: SpaceActionRefs;
}

export function createSpaceActions(deps: SpaceActionDeps) {
  const [spaceName, setSpaceName] = createSignal("");
  const [spaceAddress, setSpaceAddress] = createSignal("");
  const [renaming, setRenaming] = createSignal<string | null>(null);
  const [renameTo, setRenameTo] = createSignal("");
  const [deletingSpace, setDeletingSpace] = createSignal<Space | null>(null);
  const [leavingSpace, setLeavingSpace] = createSignal<Space | null>(null);
  const [viewingMembers, setViewingMembers] = createSignal<Space | null>(null);
  const [viewingInvitations, setViewingInvitations] = createSignal<Space | null>(null);

  function create(event: SubmitEvent) {
    event.preventDefault();
    void deps.withBusy(async () => {
      const address = spaceAddress().trim();
      await call("POST", "/api/host/spaces", {
        name: spaceName().trim(),
        ...(address ? { address } : {}),
      });
      setSpaceName("");
      setSpaceAddress("");
      await deps.loadSpaces();
    });
  }

  function rename(space: Space) {
    if (deps.busy() || !deps.ownsSpace(space) || space.status !== "active") return;
    setRenaming(space.id);
    setRenameTo(space.name);
  }

  function requestDeleteSpace(space: Space, trigger: HTMLButtonElement) {
    if (deps.busy() || !deps.ownsSpace(space)) return;
    deps.refs.deleteTrigger = trigger;
    setDeletingSpace(space);
  }

  function spaceDeleted(space: Space) {
    deps.setSpaces((current) => current.filter((entry) => entry.id !== space.id));
    deps.setAdminSpaces((current) => current.filter((entry) => entry.id !== space.id));
    if (renaming() === space.id) setRenaming(null);
    setDeletingSpace(null);
    deps.setNotice(t("host.space_delete.deleted", { name: space.name }));
    queueMicrotask(() => deps.refs.spacesHeading?.focus());
  }

  function requestLeaveSpace(space: Space, trigger: HTMLButtonElement) {
    if (deps.busy() || deps.ownsSpace(space)) return;
    deps.refs.leaveTrigger = trigger;
    setLeavingSpace(space);
  }

  function spaceLeft(space: Space, cleanupPending = false) {
    deps.setSpaces((current) => current.filter((entry) => entry.id !== space.id));
    deps.setAdminSpaces((current) => current.filter((entry) => entry.id !== space.id));
    setLeavingSpace(null);
    deps.setNotice(
      cleanupPending
        ? t("host.space_leave.pending")
        : t("host.space_leave.left", { name: space.name }),
    );
    queueMicrotask(() => deps.refs.spacesHeading?.focus());
  }

  function requestSpaceMembers(space: Space, trigger: HTMLButtonElement) {
    if (deps.busy() || !deps.managesSpace(space)) return;
    deps.refs.membersTrigger = trigger;
    setViewingMembers(space);
  }

  function requestSpaceInvitations(space: Space, trigger: HTMLButtonElement) {
    if (deps.busy() || !deps.managesSpace(space)) return;
    deps.refs.invitationsTrigger = trigger;
    setViewingInvitations(space);
  }

  function spaceInvitationRevoked(invitation: SpaceInvitationSummary) {
    if (deps.generatedSpaceInvitation()?.invitation.id === invitation.id) {
      deps.setGeneratedSpaceInvitation(null);
      deps.setSpaceInvitationCopied(false);
    }
    deps.setNotice(t("host.space_invitations.revoked", { id: invitation.id }));
  }

  function spaceMemberRemoved(space: Space, member: SpaceMember, cleanupPending = false) {
    deps.setNotice(
      cleanupPending
        ? t("host.space_members.pending", { name: space.name, email: member.email })
        : t("host.space_members.removed", { name: space.name, email: member.email }),
    );
  }

  function submitRename(event: SubmitEvent, space: Space) {
    event.preventDefault();
    if (deps.busy() || !deps.ownsSpace(space) || space.status !== "active") return;
    void deps.withBusy(async () => {
      await call("PATCH", `/api/host/spaces/${space.id}`, { name: renameTo().trim() });
      setRenaming(null);
      await deps.loadSpaces();
    });
  }

  function open(space: Space) {
    void deps.withBusy(async () => {
      const value = await call<{ url: string }>("POST", `/api/host/spaces/${space.id}/enter`);
      browserLocation.assign(value.url);
    });
  }

  return {
    spaceName,
    setSpaceName,
    spaceAddress,
    setSpaceAddress,
    renaming,
    setRenaming,
    renameTo,
    setRenameTo,
    deletingSpace,
    setDeletingSpace,
    leavingSpace,
    setLeavingSpace,
    viewingMembers,
    setViewingMembers,
    viewingInvitations,
    setViewingInvitations,
    create,
    rename,
    requestDeleteSpace,
    spaceDeleted,
    requestLeaveSpace,
    spaceLeft,
    requestSpaceMembers,
    requestSpaceInvitations,
    spaceInvitationRevoked,
    spaceMemberRemoved,
    submitRename,
    open,
  };
}
