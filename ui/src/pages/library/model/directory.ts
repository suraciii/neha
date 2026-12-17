// How a public directory entry's publisher is verified. The directory search
// and the preview page share one mapping so the same entry reads the same
// everywhere.
import type { MessageKey } from "@/shared/i18n";

export type DirectoryVerification = "first-party" | "official" | "community";

export interface DirectoryMeta {
  /** Whether the MCP URL's host is the entry's own verified domain. */
  first_party: boolean;
  /** Whether the entry is published under a verified official namespace. */
  official: boolean;
}

export function directoryVerification(meta: DirectoryMeta): DirectoryVerification {
  if (meta.first_party) return "first-party";
  return meta.official ? "official" : "community";
}

const VERIFICATION_KEYS: Record<DirectoryVerification, MessageKey> = {
  "first-party": "plugins.directory.verified",
  official: "plugins.directory.official",
  community: "plugins.directory.community",
};

export function directoryVerificationKey(meta: DirectoryMeta): MessageKey {
  return VERIFICATION_KEYS[directoryVerification(meta)];
}
