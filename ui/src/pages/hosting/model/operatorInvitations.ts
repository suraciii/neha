//! Operator invitation state and the Space invitation link actions.

import { createSignal } from "solid-js";
import { t } from "@/shared/i18n";
import { call } from "./hostApi";
import type { CreatedInvitation, Invitation } from "./hostTypes";

export interface OperatorRefs {
  inviteUrl?: HTMLInputElement;
}

export interface OperatorInvitationsDeps {
  busy: () => boolean;
  withBusy: <T>(action: () => Promise<T>) => Promise<T | undefined>;
  setError: (message: string | null) => void;
  setNotice: (message: string | null) => void;
  invitationStatus: (invitation: Invitation) => "pending" | "used" | "expired";
  refs: OperatorRefs;
}

export function createOperatorInvitations(deps: OperatorInvitationsDeps) {
  const [invitations, setInvitations] = createSignal<Invitation[]>([]);
  const [invitationQuota, setInvitationQuota] = createSignal("1");
  const [generated, setGenerated] = createSignal<CreatedInvitation | null>(null);
  const [copied, setCopied] = createSignal(false);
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
    armedRevoke,
    setArmedRevoke,
    loadInvitations,
    generateInvitation,
    generatedLink,
    copyInvitation,
    revokeInvitation,
  };
}
