import { fireEvent, render, waitFor } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { setLocale } from "@/shared/i18n";
import type { DevicePushSettingController, DevicePushState } from "./DevicePushSetting";
import NotificationsSection from "./NotificationsSection";
import { createNotificationsSectionState } from "./sectionState";

function controller(state: DevicePushState): DevicePushSettingController {
  return {
    state: () => state,
    busy: () => false,
    error: () => null,
    initialise: async () => {},
    enable: async () => {},
    turnOff: async () => {},
    retry: () => {},
  };
}

function renderSection(options: { muted?: boolean; push?: DevicePushState } = {}) {
  const [spaceMuted, setSpaceMuted] = createSignal(options.muted ?? false);
  const onSpaceMuted = vi.fn(async (muted: boolean) => {
    setSpaceMuted(muted);
    return true;
  });
  const view = render(() => (
    <NotificationsSection
      state={createNotificationsSectionState()}
      shown
      spaceMuted={spaceMuted()}
      onSpaceMuted={onSpaceMuted}
      devicePush={controller(options.push ?? "off")}
    />
  ));
  return { ...view, onSpaceMuted };
}

function deviceText(view: ReturnType<typeof render>): string {
  return view.container.querySelector(".settings-notifications__device")?.textContent ?? "";
}

beforeEach(() => {
  setLocale("en-US");
});

afterEach(() => {
  vi.restoreAllMocks();
});

describe("NotificationsSection", () => {
  it("names the device scope and why delivery is stopped at the control", () => {
    const off = renderSection({ push: "off" });
    expect(deviceText(off)).toContain("Only this browser.");
    off.unmount();

    const denied = renderSection({ push: "denied" });
    expect(deviceText(denied)).toContain("Notifications are blocked in your browser settings.");
    expect(denied.queryByRole("switch", { name: "Push notifications on this device" })).toBeNull();
    denied.unmount();

    const muted = renderSection({ muted: true, push: "on" });
    expect(
      (muted.getByRole("switch", { name: "Space notifications" }) as HTMLInputElement).checked,
    ).toBe(false);
    expect(deviceText(muted)).toContain(
      "This Space is muted; nothing arrives until you unmute it.",
    );
  });

  it("mutes the Space for every device from the one switch", async () => {
    const view = renderSection({ muted: true, push: "on" });
    const space = view.getByRole("switch", { name: "Space notifications" }) as HTMLInputElement;
    expect(space.checked).toBe(false);

    flush(() => fireEvent.click(space));

    await waitFor(() => expect(view.onSpaceMuted).toHaveBeenCalledWith(false));
    await waitFor(() => expect(space.checked).toBe(true));
    await waitFor(() => expect(deviceText(view)).toContain("Only this browser."));
  });
});
