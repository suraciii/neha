// What an `invitation` Card names. The Card carries only the invitation's
// non-secret metadata: the live status, link, and revoke authority are read
// from the Space's HTTP endpoints, so no token or URL ever rides the Record.

import type { Card } from "@/shared/api";
import { isEntityId } from "@/shared/lib/primitives";

export const INVITATION_CARD_KIND = "invitation";

const MAX_LABEL_LENGTH = 64;
const MAX_TITLE_LENGTH = 120;
const U32_MAX = 0xffff_ffff;
// biome-ignore lint/suspicious/noControlCharactersInRegex: finding them is this expression's purpose.
const CONTROL = /[\u0000-\u001F\u007F-\u009F]/;

export interface InvitationCardReference {
  invitation_id: string;
  created_by: string;
  max_uses: number;
  expires_at: number;
  landing_kind?: "board" | "group" | "bot";
  landing_id?: string;
  landing_title?: string;
  label?: string;
}

const KEYS = new Set([
  "invitation_id",
  "created_by",
  "max_uses",
  "expires_at",
  "landing_kind",
  "landing_id",
  "landing_title",
  "label",
]);

function isBareCard(card: Card): boolean {
  return (
    card.file == null &&
    card.result == null &&
    card.csp == null &&
    card.server == null &&
    card.question == null &&
    (card.permissions == null || card.permissions.length === 0)
  );
}

function containsNull(value: unknown): boolean {
  if (value === null) return true;
  if (Array.isArray(value)) return value.some(containsNull);
  if (typeof value === "object" && value !== undefined) {
    return Object.values(value as Record<string, unknown>).some(containsNull);
  }
  return false;
}

// Matches the record's `check_card_text`: raw control characters are refused,
// the trimmed text is non-blank, and the trimmed length counts code points.
function validCardText(value: unknown, maxChars: number): value is string {
  if (typeof value !== "string" || CONTROL.test(value)) return false;
  const trimmed = value.trim();
  return trimmed !== "" && Array.from(trimmed).length <= maxChars;
}

// The invitation metadata a well-formed Card names, or null when any field is
// missing, of the wrong type, paired incorrectly, or outside the record's
// strict invitation input validation.
export function invitationCardReference(card: Card): InvitationCardReference | null {
  if (card.kind !== INVITATION_CARD_KIND) return null;
  if (!isBareCard(card)) return null;
  const input = card.input;
  if (input === null || typeof input !== "object" || Array.isArray(input)) return null;
  if (containsNull(input)) return null;
  const value = input as Record<string, unknown>;
  if (Object.keys(value).some((key) => !KEYS.has(key))) return null;

  const invitationId = value.invitation_id;
  const createdBy = value.created_by;
  const maxUses = value.max_uses;
  const expiresAt = value.expires_at;
  if (!isEntityId(invitationId) || !isEntityId(createdBy)) return null;
  if (
    typeof maxUses !== "number" ||
    !Number.isInteger(maxUses) ||
    maxUses < 0 ||
    maxUses > U32_MAX
  ) {
    return null;
  }
  if (typeof expiresAt !== "number" || !Number.isSafeInteger(expiresAt)) return null;

  const landingKind = value.landing_kind;
  const landingId = value.landing_id;
  const hasKind = landingKind !== undefined;
  const hasId = landingId !== undefined;
  if (hasKind !== hasId) return null;
  let landing: { kind: "board" | "group" | "bot"; id: string } | undefined;
  if (hasKind) {
    if (landingKind !== "board" && landingKind !== "group" && landingKind !== "bot") return null;
    if (!isEntityId(landingId)) return null;
    landing = { kind: landingKind, id: landingId };
  }

  const landingTitle = value.landing_title;
  if (landingTitle !== undefined) {
    if (landing === undefined) return null;
    if (!validCardText(landingTitle, MAX_TITLE_LENGTH)) return null;
  }
  const label = value.label;
  if (label !== undefined && !validCardText(label, MAX_LABEL_LENGTH)) return null;

  return {
    invitation_id: invitationId,
    created_by: createdBy,
    max_uses: maxUses,
    expires_at: expiresAt,
    ...(landing === undefined ? {} : { landing_kind: landing.kind, landing_id: landing.id }),
    ...(typeof landingTitle === "string" ? { landing_title: landingTitle } : {}),
    ...(typeof label === "string" ? { label } : {}),
  };
}
