import { fireEvent, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";
import type { Model } from "@/shared/api";
import { space, standingWorkOf } from "@/test/fakeSpace";
import { desktop, element, openChat, record, useView } from "@/test/view";
import { chooseWorkspace } from "@/test/workspace";

vi.mock("@/shared/api", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/shared/api")>()),
  Commands: (await import("@/test/fakeSpace")).FakeCommands,
}));

describe("live policies in App", () => {
  useView();

  it("switches an open Chat when a SpaceUpdated event turns Personal Models off", async () => {
    desktop();
    const personal: Model = {
      id: "personal",
      provider: "v1",
      name: "Personal",
      display_name: "Personal Model",
      context_limit: 128_000,
      max_output: 8_000,
      reads_images: false,
      thinks: false,
      tools: true,
      thinking: null,
      thinking_levels: [],
      is_default: false,
      scope: "personal",
    };
    space.models = [...space.models, personal];
    space.bot.model = "personal";
    space.allowPersonalProviders = true;
    space.chats = [space.chat];
    const view = await openChat();
    await waitFor(() =>
      expect(element<HTMLTextAreaElement>(view, ".composer__input").disabled).toBe(false),
    );
    expect(view.container.querySelector("[data-chat-onboarding]")).toBeNull();

    space.allowPersonalProviders = false;
    record("neha.space.updated", {
      welcome_bot: true,
      standing_work_paused: false,
      allow_personal_providers: false,
    });
    await waitFor(() =>
      expect(
        view.container.querySelector('[data-chat-onboarding="model_unavailable"]'),
      ).toBeTruthy(),
    );
    expect(view.container.textContent).toContain(
      "Personal models are turned off in this Space. Switch to a Space model to continue.",
    );
    await waitFor(() =>
      expect(element<HTMLTextAreaElement>(view, ".composer__input").disabled).toBe(true),
    );
    const switchButton = view.container.querySelector<HTMLButtonElement>(
      "[data-onboarding-switch-model]",
    );
    if (!switchButton) throw new Error("no switch button");
    flush(() => fireEvent.click(switchButton));
    const picker = document.querySelector<HTMLElement>(".bot-model__picker");
    if (!picker) throw new Error("picker did not open");
    // The policy warning names Personal Models, while the chooser's list offers
    // only the Space's own Models.
    expect(picker.querySelector(".bot-model__warn")?.textContent).toContain(
      "This Space turned off Personal Models.",
    );
    const rows = [...picker.querySelectorAll(".bot-model__name")].map((entry) => entry.textContent);
    expect(rows).not.toContain("Personal Model");
    expect(rows).toContain("Atlas");
  });

  it("disables Run now and shows paused status when a SpaceUpdated event pauses Automations", async () => {
    desktop();
    space.standingWork = [standingWorkOf({ can_manage: true })];
    space.standingWorkPaused = false;
    const view = await openChat();
    await chooseWorkspace(view, "Automations");
    const page = await waitFor(() => element<HTMLElement>(view, ".automations-page"));
    await waitFor(() => expect(page.textContent).toContain("Automations are running"));

    space.standingWorkPaused = true;
    record("neha.space.updated", {
      welcome_bot: true,
      standing_work_paused: true,
      allow_personal_providers: true,
    });
    await waitFor(() =>
      expect(page.textContent).toContain(
        "Automations for this Space are paused. Individual settings are kept.",
      ),
    );
    const runNow = [...page.querySelectorAll<HTMLButtonElement>("button")].find(
      (known) => known.textContent?.trim() === "Run now",
    );
    if (!runNow) throw new Error("no Run now");
    expect(runNow.disabled).toBe(true);
    expect(page.textContent).toContain("Run now is off while all Automations are paused.");
  });
});
