import { fireEvent, render, waitFor, within } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { BoardView, Bot, Group, NotificationScope } from "@/shared/api";
import { setLocale, t } from "@/shared/i18n";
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

  it("lists individually muted Bots, Boards, and Groups and unmutes them through the same state", async () => {
    const onNotificationMute = vi.fn(async () => true);
    const view = render(() => (
      <NotificationsSection
        state={createNotificationsSectionState()}
        shown
        spaceMuted={false}
        onSpaceMuted={async () => true}
        devicePush={controller("off")}
        bots={[{ id: "b1", name: "Scout" } as unknown as Bot]}
        boards={[{ board: "board1", name: "Launch Board" } as unknown as BoardView]}
        groups={[{ id: "g1", name: "Launch Group" } as unknown as Group]}
        notificationMuted={(scope: NotificationScope) =>
          scope.kind === "bot"
            ? scope.bot === "b1"
            : scope.kind === "board"
              ? scope.board === "board1"
              : scope.kind === "group" && scope.group === "g1"
        }
        onNotificationMute={onNotificationMute}
      />
    ));
    expect(view.container.textContent).toContain("Scout");
    expect(view.container.textContent).toContain("Launch Board");
    const groupRow = Array.from(view.baseElement.querySelectorAll<HTMLElement>(".row")).find(
      (row) => row.querySelector(".row__name")?.textContent === "Launch Group",
    );
    if (!groupRow) throw new Error("the muted Group row is missing");
    expect(groupRow.querySelector(".row__meta")?.textContent).toContain("Group");
    expect(view.container.textContent).toContain("Only me");
    flush(() => fireEvent.click(view.getAllByRole("button", { name: "Unmute" })[0]!));
    await waitFor(() =>
      expect(onNotificationMute).toHaveBeenCalledWith({ kind: "bot", bot: "b1" }, false),
    );
    flush(() => fireEvent.click(within(groupRow).getByRole("button", { name: "Unmute" })));
    await waitFor(() =>
      expect(onNotificationMute).toHaveBeenCalledWith({ kind: "group", group: "g1" }, false),
    );
  });

  it("shows an error when unmuting an individual object is refused", async () => {
    const onNotificationMute = vi.fn(async () => false);
    const view = render(() => (
      <NotificationsSection
        state={createNotificationsSectionState()}
        shown
        spaceMuted={false}
        onSpaceMuted={async () => true}
        devicePush={controller("off")}
        bots={[{ id: "b1", name: "Scout" } as unknown as Bot]}
        notificationMuted={(scope: NotificationScope) => scope.kind === "bot" && scope.bot === "b1"}
        onNotificationMute={onNotificationMute}
      />
    ));
    flush(() =>
      fireEvent.click(view.getByRole("button", { name: t("settings.notifications.muted.unmute") })),
    );
    await waitFor(() => expect(view.getByRole("alert").textContent).toContain(t("notify.error")));
    expect(onNotificationMute).toHaveBeenCalledWith({ kind: "bot", bot: "b1" }, false);
  });
});
