// Pure entry-route URL, device-code, and local-lockout helpers shared by the
// signed-in shell and the lazily loaded sign-in / Account surfaces. Keeping
// them here avoids pulling the sign-in or Account UI bundles into the signed-in
// Space initial load.

export function fragmentToken(): string {
  const raw = window.location.hash.slice(1);
  if (raw === "") return "";
  try {
    return decodeURIComponent(raw);
  } catch {
    return raw;
  }
}

export function safeReturnTo(value: string): string {
  if (value === "" || !value.startsWith("/") || value.startsWith("//")) return "";
  try {
    const url = new URL(value, window.location.origin);
    if (url.origin !== window.location.origin) return "";
    return `${url.pathname}${url.search}${url.hash}`;
  } catch {
    return "";
  }
}

export function returnToFromLocation(): string {
  const value = new URLSearchParams(window.location.search).get("return_to")?.trim() ?? "";
  const explicit = safeReturnTo(value);
  if (explicit !== "") return explicit;
  // A cold Thread link on the root path carries its target in the query; an
  // external OAuth round trip must return to it rather than dropping to `/`.
  const params = new URLSearchParams(window.location.search);
  const chat = params.get("chat")?.trim() ?? "";
  const thread = params.get("thread")?.trim() ?? "";
  if (window.location.pathname === "/" && chat !== "" && thread !== "") {
    return safeReturnTo(
      `/?${new URLSearchParams({ chat, thread }).toString()}${window.location.hash}`,
    );
  }
  return "";
}

/** The failure code the callback returned, when this page is its landing page. */
export function oauthErrorCode(): string | null {
  const value = new URLSearchParams(window.location.search).get("oauth_error")?.trim();
  return value === undefined || value === "" ? null : value;
}

export function normalizeDeviceCode(value: string): string {
  return value.replace(/\s+/g, "").toUpperCase().slice(0, 9);
}

/** Shows a device code the way a terminal prints it: `XXXX-XXXX`. */
export function formatDeviceCode(value: string): string {
  const code = value
    .replace(/[^0-9a-z]/gi, "")
    .toUpperCase()
    .slice(0, 8);
  return code.length === 8 ? `${code.slice(0, 4)}-${code.slice(4)}` : code;
}

// Whether signing out this client would lock the User out of a personal Local
// Space. Only the bundled Desktop Space page has no other browser entry to
// recover through, and signing out is safe only once the Space has confirmed a
// password or passkey exists. An identity that has not loaded yet — or whose
// read failed — fails closed, so the sign-out controls never flash in before
// the Space answers.
export function lockedOutIfSignedOut(input: {
  soloLocal: boolean;
  isDesktopClient: boolean;
  hasPassword: boolean | null | undefined;
  hasPasskey: boolean | null | undefined;
}): boolean {
  return (
    input.soloLocal &&
    input.isDesktopClient &&
    input.hasPassword !== true &&
    input.hasPasskey !== true
  );
}
