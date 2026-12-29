//! Operator Account invitation state and link actions.

import { createSignal } from "solid-js";
import { hostEndpoints } from "@/generated/endpoints";
import { t } from "@/shared/i18n";
import { call } from "./hostApi";
import type { CreatedInvitation, Invitation, InvitationsResponse } from "./hostTypes";

export interface OperatorInvitationsDeps {
  busy: () => boolean;
  withBusy: <T>(action: () => Promise<T>) => Promise<T | undefined>;
  setError: (message: string | null) => void;
  setNotice: (message: string | null) => void;
  invitationStatus: (invitation: Invitation) => "pending" | "used" | "expired";
}

export function createOperatorInvitations(deps: OperatorInvitationsDeps) {
  const [invitations, setInvitations] = createSignal<Invitation[]>([]);
  const [invitationQuota, setInvitationQuota] = createSignal("1");
  const [generated, setGenerated] = createSignal<CreatedInvitation | null>(null);
  const [armedRevoke, setArmedRevoke] = createSignal<string | null>(null);
  // A sign-out may land while the invitation list is in flight; only the latest
  // read may publish.
  let invitationsGeneration = 0;

  async function loadInvitations() {
    const generation = ++invitationsGeneration;
    try {
      const value = await call<InvitationsResponse>("GET", hostEndpoints.invitations);
      if (generation === invitationsGeneration) setInvitations(value.invitations);
    } catch (reason) {
      if (generation === invitationsGeneration) throw reason;
    }
  }

  function resetInvitations() {
    invitationsGeneration += 1;
    setInvitations([]);
    setGenerated(null);
    setArmedRevoke(null);
  }

  function generateInvitation(event: SubmitEvent) {
    event.preventDefault();
    void deps.withBusy(async () => {
      const quota = Number(invitationQuota());
      if (!Number.isInteger(quota) || quota < 1 || quota > 100) {
        deps.setError(t("console.operator.quota_invalid"));
        return;
      }
      setGenerated(null);
      setArmedRevoke(null);
      const answer = await call<CreatedInvitation>("POST", hostEndpoints.invitations, { quota });
      setGenerated(answer);
      setInvitations((current) => [
        answer.invitation,
        ...current.filter((invitation) => invitation.id !== answer.invitation.id),
      ]);
      deps.setNotice(t("console.operator.generated"));
    });
  }

  const generatedLink = () => {
    const answer = generated();
    if (!answer) return null;
    const known = invitations().find((invitation) => invitation.id === answer.invitation.id);
    if (!known || deps.invitationStatus(known) !== "pending") return null;
    return answer.url;
  };

  function revokeInvitation(invitation: Invitation) {
    if (deps.busy()) return;
    if (armedRevoke() !== invitation.id) {
      setArmedRevoke(invitation.id);
      return;
    }
    void deps.withBusy(async () => {
      setArmedRevoke(null);
      await call("DELETE", hostEndpoints.invitationsById(invitation.id));
      setInvitations((current) => current.filter((known) => known.id !== invitation.id));
      if (generated()?.invitation.id === invitation.id) {
        setGenerated(null);
      }
      deps.setNotice(t("console.operator.revoked"));
    });
  }

  return {
    invitations,
    setInvitations,
    invitationQuota,
    setInvitationQuota,
    generated,
    setGenerated,
    armedRevoke,
    setArmedRevoke,
    loadInvitations,
    resetInvitations,
    generateInvitation,
    generatedLink,
    revokeInvitation,
  };
}
