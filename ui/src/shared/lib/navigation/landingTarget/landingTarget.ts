// The invite-accept landing target a startup URL or a handoff redirect names:
// `landing=<kind>:<uuid>` with kind board or group.
import { isEntityId } from "@/shared/lib/primitives/uuid/uuid";

export type LandingKind = "board" | "group";

export interface LandingTarget {
  kind: LandingKind;
  id: string;
}

const LANDING = /^(board|group):(.+)$/;

// The target a `landing` query value names, or null when it is absent or malformed.
export function parseLandingQuery(value: string | null | undefined): LandingTarget | null {
  if (typeof value !== "string") return null;
  const match = LANDING.exec(value);
  if (match === null) return null;
  const kind = match[1];
  const id = match[2];
  if ((kind !== "board" && kind !== "group") || id === undefined) return null;
  if (!isEntityId(id)) return null;
  return { kind, id };
}
