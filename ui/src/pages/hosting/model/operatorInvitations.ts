//! Operator invitation state and the Space invitation link actions.

import { createSignal } from "solid-js";
import { t } from "@/shared/i18n";
import { call, HostError } from "./hostApi";
import type { CreatedInvitation, CreatedSpaceInvitation, Invitation, Space } from "./hostTypes";

export interface OperatorRefs {
  inviteUrl?: HTMLInputElement;
  spaceInviteUrl?: HTMLInputElement;
  spaceInviteTrigger?: HTMLButtonElement;
}

export interface OperatorInvitationsDeps {
  busy: () => boolean;
  withBusy: <T>(action: () => Promise<T>) => Promise<T | undefined>;
  setError: (message: string | null) => void;
  setNotice: (message: string | null) => void;
  managesSpace: (space: Space) => boolean;
  invitationStatus: (invitation: Invitation) => "pending" | "used" | "expired";
  refs: OperatorRefs;
}

export function createOperatorInvitations(deps: OperatorInvitationsDeps) {
  const [invitations, setInvitations] = createSignal<Invitation[]>([]);
  const [invitationQuota, setInvitationQuota] = createSignal("1");
  const [generated, setGenerated] = createSignal<CreatedInvitation | null>(null);
  const [copied, setCopied] = createSignal(false);
  const [generatedSpaceInvitation, setGeneratedSpaceInvitation] = createSignal<
    (CreatedSpaceInvitation & { spaceName: string }) | null
  >(null);
  const [spaceInvitationCopied, setSpaceInvitationCopied] = createSignal(false);
  const [generatingSpaceInvitation, setGeneratingSpaceInvitation] = createSignal<string | null>(
    null,
  );
  const [armedRevoke, setArmedRevoke] = createSignal<string | null>(null);

  async function loadInvitations() {
    const value = await call<{ invitations: Invitation[] }>("GET", "/api/host/invitations");
    setInvitations(value.invitations);
  }

  function generateInvitation(event: SubmitEvent) {
    event.preventDefault();
    void deps.withBusy(async () => {
      const quota = Number(invitationQuota());
      if (!Number.isInteger(quota) || quota < 1 || quota > 100) {
        deps.setError(t("host.operator.quota_invalid"));
        return;
      }
      setGenerated(null);
      setCopied(false);
      setArmedRevoke(null);
      const answer = await call<CreatedInvitation>("POST", "/api/host/invitations", { quota });
      setGenerated(answer);
      setInvitations((current) => [
        answer.invitation,
        ...current.filter((invitation) => invitation.id !== answer.invitation.id),
      ]);
      deps.setNotice(t("host.operator.generated"));
    });
  }

  const generatedLink = () => {
    const answer = generated();
    if (!answer) return null;
    const known = invitations().find((invitation) => invitation.id === answer.invitation.id);
    if (!known || deps.invitationStatus(known) !== "pending") return null;
    return answer.url;
  };

  async function copyInvitation() {
    const link = generatedLink();
    if (!link) return;
    try {
      await navigator.clipboard.writeText(link);
      setCopied(true);
      deps.setNotice(t("host.operator.copied"));
    } catch {
      deps.refs.inviteUrl?.focus();
      deps.refs.inviteUrl?.select();
      deps.setNotice(t("host.operator.copy_failed"));
    }
  }

  function generateSpaceInvitation(space: Space, event: MouseEvent) {
    if (deps.busy() || !deps.managesSpace(space) || space.status !== "active") return;
    deps.refs.spaceInviteTrigger = event.currentTarget as HTMLButtonElement;
    setGeneratedSpaceInvitation(null);
    setSpaceInvitationCopied(false);
    setGeneratingSpaceInvitation(space.id);
    void deps
      .withBusy(async () => {
        try {
          const answer = await call<CreatedSpaceInvitation>(
            "POST",
            `/api/host/spaces/${encodeURIComponent(space.id)}/invitations`,
            {},
          );
          if (!answer || typeof answer.url !== "string" || !answer.url) {
            throw new HostError(t("host.error.generic"));
          }
          setGeneratedSpaceInvitation({ ...answer, spaceName: space.name });
          deps.setNotice(t("host.space_invite.generated"));
          queueMicrotask(() => {
            deps.refs.spaceInviteUrl?.focus();
            deps.refs.spaceInviteUrl?.select();
          });
        } catch (reason) {
          if (reason instanceof HostError && (reason.status === 403 || reason.status === 404)) {
            deps.setError(t("host.space_invite.forbidden"));
            return;
          }
          throw reason;
        }
      })
      .finally(() => setGeneratingSpaceInvitation(null));
  }

  async function copySpaceInvitation() {
    const link = generatedSpaceInvitation()?.url;
    if (!link) return;
    deps.setError(null);
    deps.setNotice(null);
    try {
      await navigator.clipboard.writeText(link);
      setSpaceInvitationCopied(true);
      deps.setNotice(t("host.space_invite.copied"));
    } catch {
      deps.refs.spaceInviteUrl?.focus();
      deps.refs.spaceInviteUrl?.select();
      deps.setError(t("host.space_invite.copy_failed"));
    }
  }

  function dismissSpaceInvitation() {
    setGeneratedSpaceInvitation(null);
    setSpaceInvitationCopied(false);
    deps.setNotice(null);
    queueMicrotask(() => deps.refs.spaceInviteTrigger?.focus());
  }

  function revokeInvitation(invitation: Invitation) {
    if (deps.busy()) return;
    if (armedRevoke() !== invitation.id) {
      setArmedRevoke(invitation.id);
      return;
    }
    void deps.withBusy(async () => {
      setArmedRevoke(null);
      await call("DELETE", `/api/host/invitations/${encodeURIComponent(invitation.id)}`);
      setInvitations((current) => current.filter((known) => known.id !== invitation.id));
      if (generated()?.invitation.id === invitation.id) {
        setGenerated(null);
        setCopied(false);
      }
      deps.setNotice(t("host.operator.revoked"));
    });
  }

  return {
    invitations,
    setInvitations,
    invitationQuota,
    setInvitationQuota,
    generated,
    setGenerated,
    copied,
    setCopied,
    generatedSpaceInvitation,
    setGeneratedSpaceInvitation,
    spaceInvitationCopied,
    setSpaceInvitationCopied,
    generatingSpaceInvitation,
    armedRevoke,
    setArmedRevoke,
    loadInvitations,
    generateInvitation,
    generatedLink,
    copyInvitation,
    generateSpaceInvitation,
    copySpaceInvitation,
    dismissSpaceInvitation,
    revokeInvitation,
  };
}
