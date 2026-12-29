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
 * Production copy map for user-facing experimental features. Each Labs feature
 * registers its localized title and description keys here so unknown flags
 * never leak raw snake_case identifiers in Settings.
 */
export const LAB_COPY: Readonly<Record<string, LabCopyEntry>> = {
  voice_realtime: {
    title: "settings.labs.voiceRealtime.title",
    description: "settings.labs.voiceRealtime.description",
  },
  voice_live_talker: {
    title: "settings.labs.voiceLiveTalker.title",
    description: "settings.labs.voiceLiveTalker.description",
  },
  local_app_control: {
    title: "settings.labs.localAppControl.title",
    description: "settings.labs.localAppControl.description",
  },
  interactive_widgets: {
    title: "settings.labs.interactiveWidgets.title",
    description: "settings.labs.interactiveWidgets.description",
  },
  desktop_companion: {
    title: "settings.labs.desktopCompanion.title",
    description: "settings.labs.desktopCompanion.description",
  },
  bot_temp_chat_link: {
    title: "settings.labs.botTempChatLink.title",
    description: "settings.labs.botTempChatLink.description",
  },
  webhook_triggers: {
    title: "settings.labs.webhookTriggers.title",
    description: "settings.labs.webhookTriggers.description",
  },
};

/**
 * Returns whether a feature flag is explicitly enabled in the resolved map.
 * Missing or disabled keys always evaluate to `false` (fail-closed).
 */
export function isFeatureEnabled(flags: Readonly<Record<string, boolean>>, key: string): boolean {
  return flags[key] === true;
}

/**
 * Whether this Deployment exposes any external chat channel. The three
 * discovery entries (Bot settings, the Primary Bot's empty Chat, and Connect
 * phone) hide when both operator flags are off, and stay in one helper so they
 * never drift apart.
 */
export function channelsEnabled(flags: Readonly<Record<string, boolean>>): boolean {
  return isFeatureEnabled(flags, "channel_weixin") || isFeatureEnabled(flags, "channel_telegram");
}

/**
 * Whether 24-hour temporary Bot chat links are enabled for this Space.
 */
export function tempChatLinksEnabled(flags: Readonly<Record<string, boolean>>): boolean {
  return isFeatureEnabled(flags, "bot_temp_chat_link");
}

/**
 * Whether Webhook triggers are enabled for this Space. The setup controls
 * stay hidden while off; existing rows and history remain readable.
 */
export function webhookTriggersEnabled(flags: Readonly<Record<string, boolean>>): boolean {
  return isFeatureEnabled(flags, "webhook_triggers");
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
