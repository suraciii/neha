// Pure client-side helpers for reading evaluated feature flags and filtering
// Labs entries to those with localized UI copy.

import type { LabFlagView } from "@/shared/api";
import type { MessageKey } from "@/shared/i18n";

/** Localized title and description keys for a user-visible Labs entry. */
export interface LabCopyEntry {
  title: MessageKey;
  description: MessageKey;
}

/**
 * Production copy map for user-facing experimental features. Starts empty so
 * zero registered Labs produces zero UI chrome; each Labs feature adds its
 * own localized title/description entry here when introduced.
 */
export const LAB_COPY: Readonly<Record<string, LabCopyEntry>> = {};

/**
 * Returns whether a feature flag is explicitly enabled in the resolved map.
 * Missing or disabled keys always evaluate to `false` (fail-closed).
 */
export function isFeatureEnabled(flags: Readonly<Record<string, boolean>>, key: string): boolean {
  return flags[key] === true;
}

/**
 * Pairs server-reported experimental features with localized client copy,
 * hiding any key that this client build does not know how to describe so raw
 * snake_case identifiers never surface in the Web UI.
 */
export function knownLabs<T>(
  labs: readonly LabFlagView[],
  copyMap: Readonly<Record<string, T>>,
): Array<{ lab: LabFlagView; copy: T }> {
  const result: Array<{ lab: LabFlagView; copy: T }> = [];
  for (const lab of labs) {
    if (Object.hasOwn(copyMap, lab.key)) {
      const copy = copyMap[lab.key];
      if (copy !== undefined) {
        result.push({ lab, copy });
      }
    }
  }
  return result;
}
