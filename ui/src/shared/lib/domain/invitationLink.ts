// Reading a pasted invitation link against the deployment that issued it.
//
// The Hosted Space menu and Your Spaces both read links here, so a Space Page
// never navigates to a foreign origin.

// The deployment invitations a person may paste to join another Space.
export type InvitationKind = "space" | "account";

export interface InvitationLink {
  kind: InvitationKind;
  // The absolute invitation URL on the deployment root, with its fragment token.
  url: string;
}

function isHttp(url: URL): boolean {
  return url.protocol === "http:" || url.protocol === "https:";
}

function invitationKind(path: string): InvitationKind | null {
  if (path === "/space-invite" || path === "/space-invite/") return "space";
  if (path === "/invite" || path === "/invite/") return "account";
  return null;
}

/**
 * Reads a pasted invitation link against the deployment root.
 *
 * Accepts an absolute URL or the relative path the invitation page uses
 * (`/space-invite#<token>` or `/invite#<token>`), and returns null for
 * anything else, so a Space Page never navigates to a foreign origin.
 */
export function readInvitationLink(value: string, root: string | null): InvitationLink | null {
  const pasted = value.trim();
  if (pasted === "") return null;

  let deployment: URL;
  try {
    deployment = new URL(root ?? "");
  } catch {
    return null;
  }
  if (!isHttp(deployment)) return null;

  let url: URL;
  try {
    url = pasted.startsWith("/") ? new URL(pasted, deployment) : new URL(pasted);
  } catch {
    return null;
  }

  if (!isHttp(url)) return null;
  if (url.username !== "" || url.password !== "") return null;
  if (url.origin !== deployment.origin) return null;

  const kind = invitationKind(url.pathname);
  if (kind === null) return null;
  if (url.search !== "") return null;

  // The invitation page reads the raw fragment token, so keep its encoding as
  // pasted; the deployment hashes the token exactly as the link carries it.
  const token = url.hash.slice(1);
  if (token === "" || token.trim() === "") return null;

  return { kind, url: url.href };
}
