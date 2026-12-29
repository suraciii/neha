// The Console pages a Hosted Space's menus link to, computed by the App from the
// deployment and the signed-in Account. A Local Deployment has no Console, so
// the App hands null and the menus keep Local Settings and Sign out.
import { spaceEndpoints } from "@/generated/endpoints";
export interface ConsoleLinks {
  account: string;
  spaces: string;
  // Absent when the deployment offers no Console Billing page.
  billing?: string | null;
  // Absent when the deployment offers no received-invitation page.
  invitations: string | null;
  // The invitations waiting for this Account, shown as the menu's count.
  invitationsPending: number;
  // Absent for every Account that is not a Deployment Operator.
  admin: string | null;
}

// The pending invitation count a Subdomain Hosted Space reads from its own
// origin. The Space shares the Console's Session cookie, so the same-origin
// request authenticates; a refused or malformed answer counts as none.
export async function fetchSpaceInvitationCount(): Promise<number> {
  try {
    const response = await fetch(spaceEndpoints.spaceInvitationsReceivedCount, {
      credentials: "same-origin",
    });
    if (!response.ok) return 0;
    const body = (await response.json()) as { pending_count?: unknown };
    const count = body.pending_count;
    return typeof count === "number" && Number.isFinite(count) && count > 0 ? Math.trunc(count) : 0;
  } catch {
    return 0;
  }
}
