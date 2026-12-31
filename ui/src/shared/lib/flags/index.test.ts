import { describe, expect, it } from "vitest";
import type { LabFlagView } from "@/shared/api";
import {
  hasLabsSection,
  isFeatureEnabled,
  knownLabs,
  LAB_COPY,
  tempChatLinksEnabled,
  webhookTriggersEnabled,
} from "./index";

describe("feature flag helpers", () => {
  it("fails closed for absent or disabled flags", () => {
    expect(isFeatureEnabled({}, "channel_weixin")).toBe(false);
    expect(isFeatureEnabled({ channel_weixin: false }, "channel_weixin")).toBe(false);
    expect(isFeatureEnabled({ channel_weixin: true }, "channel_weixin")).toBe(true);
    expect(tempChatLinksEnabled({})).toBe(false);
    expect(tempChatLinksEnabled({ bot_temp_chat_link: false })).toBe(false);
    expect(tempChatLinksEnabled({ bot_temp_chat_link: true })).toBe(true);
    expect(LAB_COPY.bot_temp_chat_link).toBeDefined();
    expect(webhookTriggersEnabled({})).toBe(false);
    expect(webhookTriggersEnabled({ webhook_triggers: false })).toBe(false);
    expect(webhookTriggersEnabled({ webhook_triggers: true })).toBe(true);
    expect(LAB_COPY.webhook_triggers).toEqual({
      title: "settings.labs.webhookTriggers.title",
      description: "settings.labs.webhookTriggers.description",
    });
  });

  it("filters Labs entries to keys with localized copy and ignores prototype keys", () => {
    const labs: LabFlagView[] = [
      {
        key: "known_lab",
        scope: "user",
        enabled: true,
        base_enabled: false,
        override_enabled: true,
        can_edit: true,
        locked_off: false,
        reason: "labs_opt_in",
      },
      {
        key: "unknown_future_lab",
        scope: "space",
        enabled: false,
        base_enabled: false,
        can_edit: true,
        locked_off: false,
        reason: "default",
      },
      {
        key: "toString",
        scope: "user",
        enabled: false,
        base_enabled: false,
        can_edit: true,
        locked_off: false,
        reason: "default",
      },
    ];
    const copy = {
      known_lab: { title: "Known Lab", description: "Try this out." },
    };

    const matched = knownLabs(labs, copy);
    expect(matched).toHaveLength(1);
    expect(matched[0]?.lab.key).toBe("known_lab");
    expect(matched[0]?.copy.title).toBe("Known Lab");
  });

  it("registers localized copy for the live voice lab alongside voice_realtime", () => {
    const labs: LabFlagView[] = [
      {
        key: "voice_live_talker",
        scope: "user",
        enabled: false,
        base_enabled: false,
        can_edit: true,
        locked_off: false,
        reason: "default",
      },
      {
        key: "voice_realtime",
        scope: "user",
        enabled: true,
        base_enabled: false,
        can_edit: true,
        locked_off: false,
        reason: "labs_opt_in",
      },
    ];
    expect(knownLabs(labs, LAB_COPY).map(({ lab, copy }) => [lab.key, copy])).toEqual([
      [
        "voice_live_talker",
        {
          title: "settings.labs.voiceLiveTalker.title",
          description: "settings.labs.voiceLiveTalker.description",
          requires: "voice_realtime",
        },
      ],
      [
        "voice_realtime",
        {
          title: "settings.labs.voiceRealtime.title",
          description: "settings.labs.voiceRealtime.description",
        },
      ],
    ]);
  });

  it("registers localized copy for the interactive_widgets user lab", () => {
    const matched = knownLabs(
      [
        {
          key: "interactive_widgets",
          scope: "user",
          enabled: false,
          base_enabled: false,
          can_edit: true,
          locked_off: false,
          reason: "default",
        },
      ],
      LAB_COPY,
    );
    expect(matched).toHaveLength(1);
    expect(matched[0]?.copy).toEqual({
      title: "settings.labs.interactiveWidgets.title",
      description: "settings.labs.interactiveWidgets.description",
    });
  });

  it("derives the Labs section visibility from visible Labs, Desktop companion, and read errors", () => {
    const base = {
      labs: [] as LabFlagView[],
      soloLocal: false,
      desktop: false,
      companionSupported: false,
      flagsStatus: "ready" as const,
    };
    expect(hasLabsSection(base)).toBe(false);
    expect(
      hasLabsSection({
        ...base,
        labs: [
          {
            key: "voice_realtime",
            scope: "user",
            enabled: false,
            base_enabled: false,
            can_edit: true,
            locked_off: false,
            reason: "default",
          },
        ],
      }),
    ).toBe(true);
    const spaceLab: LabFlagView = {
      key: "webhook_triggers",
      scope: "space",
      enabled: false,
      base_enabled: false,
      can_edit: true,
      locked_off: false,
      reason: "default",
    };
    expect(hasLabsSection({ ...base, labs: [spaceLab] })).toBe(true);
    expect(hasLabsSection({ ...base, labs: [spaceLab], soloLocal: true })).toBe(true);
    expect(hasLabsSection({ ...base, desktop: true, companionSupported: true })).toBe(true);
    expect(hasLabsSection({ ...base, desktop: true, companionSupported: false })).toBe(false);
    expect(hasLabsSection({ ...base, flagsStatus: "error" })).toBe(true);
    expect(hasLabsSection({ ...base, flagsStatus: "error", copyMap: {} })).toBe(false);
  });
});
