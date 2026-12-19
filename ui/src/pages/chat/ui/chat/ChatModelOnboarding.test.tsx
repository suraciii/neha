import { cleanup, fireEvent, render } from "@solidjs/testing-library";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { Account, Bot } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import ChatModelOnboarding from "./ChatModelOnboarding";

const bot = { id: "b1", owner: "u1", name: "Scout" } as unknown as Bot;

function account(isAdmin: boolean): Account {
  return {
    id: isAdmin ? "u1" : "u2",
    display_name: "Ada",
    is_admin: isAdmin,
    role: isAdmin ? "admin" : "member",
  };
}

function renderOnboarding(
  options: { isAdmin?: boolean; canSwitchModel?: boolean; onOpenModelsSettings?: () => void } = {},
) {
  return render(() => (
    <ChatModelOnboarding
      bot={bot}
      readiness="model_unavailable"
      account={account(options.isAdmin ?? false)}
      privateOwnBot
      allowPersonalProviders={false}
      personalModelDisabled
      canSwitchModel={options.canSwitchModel ?? false}
      hasMessages={false}
      vendors={[]}
      providerBusy={false}
      providerError={null}
      onOpenModelsSettings={options.onOpenModelsSettings}
    />
  ));
}

beforeEach(() => setLocale("en-US"));
afterEach(() => cleanup());

describe("ChatModelOnboarding when Space policy turned off Personal Models", () => {
  it("says no Space Model is available instead of asking to switch to one", () => {
    const view = renderOnboarding();
    expect(view.container.textContent).toContain(
      "This Space turned off Personal Models, and no Space Model is available yet.",
    );
    expect(view.container.textContent).not.toContain("Switch to a Space model to continue.");
    expect(view.container.textContent).toContain(
      "Ask the Space Admin to configure a shared model.",
    );
    expect(view.container.querySelector("[data-onboarding-switch-model]")).toBeNull();
    expect(view.container.querySelector("[data-onboarding-open-models]")).toBeNull();
  });

  it("keeps the switch prompt when the reader can choose a Space Model", () => {
    const view = renderOnboarding({ canSwitchModel: true });
    expect(view.container.textContent).toContain(
      "Personal models are turned off in this Space. Switch to a Space model to continue.",
    );
    expect(view.container.textContent).not.toContain("no Space Model is available yet");
  });

  it("offers the Admin the Models settings exit with the same explanation", () => {
    const onOpenModelsSettings = vi.fn();
    const view = renderOnboarding({ isAdmin: true, onOpenModelsSettings });
    expect(view.container.textContent).toContain(
      "This Space turned off Personal Models, and no Space Model is available yet.",
    );
    const open = view.container.querySelector<HTMLButtonElement>("[data-onboarding-open-models]");
    if (!open) throw new Error("no Open Models settings button");
    fireEvent.click(open);
    expect(onOpenModelsSettings).toHaveBeenCalledTimes(1);
  });
});
