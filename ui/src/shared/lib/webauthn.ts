/**
 * The browser half of a WebAuthn ceremony.
 *
 * The Space sends the options JSON its crate produced; the browser needs
 * binary fields, so the base64url strings become buffers here and the answer
 * goes back in the same spelling.
 */

/** Decodes a base64url string into the bytes a ceremony option requires. */
function toBytes(value: string): Uint8Array {
  const padded = value.replace(/-/g, "+").replace(/_/g, "/");
  const text = atob(padded + "=".repeat((4 - (padded.length % 4)) % 4));
  const bytes = new Uint8Array(text.length);
  for (let index = 0; index < text.length; index += 1) bytes[index] = text.charCodeAt(index);

  return bytes;
}

/** Encodes bytes the way the ceremony options spell them. */
function toBase64Url(bytes: ArrayBuffer): string {
  const view = new Uint8Array(bytes);
  let text = "";
  for (const byte of view) text += String.fromCharCode(byte);

  return btoa(text).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
}

// Every binary option field the Space's answer spells as text. A relying
// party identifier is a domain, not bytes, so an `id` decodes only where it
// names a User or a credential.
const decoders: Record<string, (value: string) => ArrayBuffer | Uint8Array> = {
  challenge: toBytes,
  userHandle: toBytes,
};

/** Whether one field of an options object is bytes the browser expects. */
function isBytes(key: string, parent: string | undefined): boolean {
  if (key in decoders) return true;

  return (
    key === "id" &&
    (parent === "user" || parent === "allowCredentials" || parent === "excludeCredentials")
  );
}

/** Turns one ceremony's options into what `navigator.credentials` takes.
 *
 * Every binary field is decoded wherever it sits: a nested User entity, and
 * the identifiers inside the arrays a ceremony allows or skips.
 */
export function decodeOptions<T>(options: unknown, parent?: string): T {
  if (options === null || typeof options !== "object") return options as T;
  const decoded: Record<string, unknown> = {};
  for (const [key, value] of Object.entries(options)) {
    if (Array.isArray(value)) {
      decoded[key] = value.map((entry) => decodeOptions(entry, key));
    } else if (typeof value === "string" && isBytes(key, parent)) {
      const decode = decoders[key] ?? toBytes;
      decoded[key] = decode(value);
    } else if (typeof value === "object" && value !== null) {
      decoded[key] = decodeOptions(value, key);
    } else {
      decoded[key] = value;
    }
  }

  return decoded as T;
}

/** Reports whether this page can perform a ceremony: the browser has the
 * WebAuthn API, the origin is secure, and the relying party is a DNS name —
 * a credential cannot bind to an address. */
export function passkeySupported(): boolean {
  if (typeof window === "undefined" || window.isSecureContext !== true) return false;
  if (typeof window.PublicKeyCredential === "undefined") return false;
  const host = window.location.hostname;
  const address = /^\d{1,3}(\.\d{1,3}){3}$/.test(host) || host.startsWith("[");

  return !address;
}

/** The `publicKey` member the Space's answer wraps its options in. */
function publicKeyOf(options: unknown): unknown {
  if (options !== null && typeof options === "object" && "publicKey" in options) {
    return (options as { publicKey: unknown }).publicKey;
  }

  return options;
}

/** Runs a registration, answering the credential the Space will verify. */
export async function createPasskey(options: unknown): Promise<unknown | null> {
  const credential = await navigator.credentials.create({
    publicKey: decodeOptions<PublicKeyCredentialCreationOptions>(publicKeyOf(options)),
  });
  if (credential === null) return null;

  return credentialJSON(credential as PublicKeyCredential);
}

/** Runs a sign-in, answering the assertion the Space will verify. */
export async function getPasskey(options: unknown): Promise<unknown | null> {
  const credential = await navigator.credentials.get({
    publicKey: decodeOptions<PublicKeyCredentialRequestOptions>(publicKeyOf(options)),
  });
  if (credential === null) return null;

  return credentialJSON(credential as PublicKeyCredential);
}

/** Spells one credential as JSON, field by field. */
function credentialJSON(credential: PublicKeyCredential): Record<string, unknown> {
  const response = credential.response;
  const base = {
    id: credential.id,
    rawId: toBase64Url(credential.rawId),
    type: credential.type,
    clientExtensionResults: credential.getClientExtensionResults(),
  };
  if ("attestationObject" in response) {
    const attestation = response as AuthenticatorAttestationResponse;

    return {
      ...base,
      response: {
        clientDataJSON: toBase64Url(attestation.clientDataJSON),
        attestationObject: toBase64Url(attestation.attestationObject),
        transports: attestation.getTransports?.() ?? [],
      },
    };
  }
  const assertion = response as AuthenticatorAssertionResponse;

  return {
    ...base,
    response: {
      clientDataJSON: toBase64Url(assertion.clientDataJSON),
      authenticatorData: toBase64Url(assertion.authenticatorData),
      signature: toBase64Url(assertion.signature),
      userHandle: assertion.userHandle === null ? null : toBase64Url(assertion.userHandle),
    },
  };
}
