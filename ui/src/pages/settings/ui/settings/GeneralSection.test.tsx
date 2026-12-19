import { fireEvent, render, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { setLocale } from "@/shared/i18n";
import GeneralSection from "./GeneralSection";

function renderSection(
  options: {
    standingWorkPaused?: boolean;
    canManage?: boolean;
    loaded?: boolean;
    status?: "idle" | "loading" | "ready" | "error";
    onRefresh?: () => Promise<void>;
    onStandingWorkPaused?: (value: boolean) => Promise<boolean>;
  } = {},
) {
  const onStandingWorkPaused = vi.fn(options.onStandingWorkPaused ?? (async () => true));
  const onAllowPersonalProviders = vi.fn(async () => true);
  const view = render(() => (
    <GeneralSection
      shown
      multiMember
      standingWorkPaused={options.standingWorkPaused ?? false}
      allowPersonalProviders
      loaded={options.loaded ?? true}
      status={options.status ?? "ready"}
      canManage={options.canManage ?? true}
      busy={false}
      onRefresh={options.onRefresh ?? (async () => {})}
      onAllowPersonalProviders={onAllowPersonalProviders}
      onStandingWorkPaused={onStandingWorkPaused}
    />
  ));
  return { ...view, onStandingWorkPaused, onAllowPersonalProviders };
}

beforeEach(() => {
  setLocale("en-US");
});

afterEach(() => {
  vi.restoreAllMocks();
});

describe("GeneralSection", () => {
  it("never offers to turn off a new Member's Primary Bot", () => {
    // Every Member keeps a built-in Primary Bot: the Space has no switch for
    // it, so the pane lists only the Automations pause and the personal
    // Provider policy.
    const view = renderSection();
    expect(view.container.querySelector('[name="welcome_bot"]')).toBeNull();
    expect(view.getAllByRole("switch").map((control) => control.getAttribute("name"))).toEqual([
      "automations_running",
      "allow_personal_providers",
    ]);
  });

  it("asks before pausing every Member's Automations and cancels cleanly", async () => {
    const view = renderSection();
    const automation = view.getByRole("switch", { name: "Automations" }) as HTMLInputElement;
    expect(automation.checked).toBe(true);

    flush(() => fireEvent.click(automation));

    expect(view.onStandingWorkPaused).not.toHaveBeenCalled();
    expect(
      view.getByText(
        "Pause every Member's Automations? They resume when you turn Automations back on.",
      ),
    ).toBeTruthy();

    flush(() => fireEvent.click(view.getByRole("button", { name: "Cancel" })));
    expect(view.onStandingWorkPaused).not.toHaveBeenCalled();
    expect(automation.checked).toBe(true);

    flush(() => fireEvent.click(automation));
    flush(() => fireEvent.click(view.getByRole("button", { name: "Pause Automations" })));
    await waitFor(() => expect(view.onStandingWorkPaused).toHaveBeenCalledWith(true));
  });

  it("resumes Automations without a confirmation", async () => {
    const view = renderSection({ standingWorkPaused: true });
    const automation = view.getByRole("switch", { name: "Automations" }) as HTMLInputElement;
    expect(automation.checked).toBe(false);

    flush(() => fireEvent.click(automation));

    await waitFor(() => expect(view.onStandingWorkPaused).toHaveBeenCalledWith(false));
    expect(view.queryByText("Pause every Member's Automations?")).toBeNull();
  });

  it("does not disable other members' personal models until the owner confirms", async () => {
    const view = renderSection();
    const control = view.getByRole("switch", {
      name: "Allow Personal Providers",
    }) as HTMLInputElement;
    flush(() => fireEvent.click(control));
    expect(control.checked).toBe(true);
    expect(view.onAllowPersonalProviders).not.toHaveBeenCalled();
    flush(() => fireEvent.click(view.getByRole("button", { name: "Disable personal models" })));
    await waitFor(() => expect(view.onAllowPersonalProviders).toHaveBeenCalledWith(false));
  });

  it("shows confirmed values read-only to a Member who cannot manage", () => {
    const view = renderSection({ canManage: false });

    expect(view.queryByRole("switch")).toBeNull();
    expect(view.container.textContent).toContain("Running");
    expect(view.container.textContent).toContain(
      "Only the Space Owner and Admins can change these.",
    );
  });

  it("shows the Automations read failure outside the row value and retries it", () => {
    const onRefresh = vi.fn(async () => {});
    const view = renderSection({ loaded: false, status: "error", onRefresh });

    const banner = view.getByText("This could not be read.").closest<HTMLElement>(".banner");
    expect(banner).toBeTruthy();
    expect(banner?.closest(".detail-row__value")).toBeNull();
    const retry = view.getByRole("button", { name: "Try again" });
    expect(retry.closest(".detail-row__value")).toBeNull();
    flush(() => fireEvent.click(retry));
    expect(onRefresh).toHaveBeenCalledOnce();
  });
});
