import { cleanup, fireEvent, render } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { Bot, Computer } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import { botUsageOf } from "@/test/fakeSpace";
import ComputerPanel from "./ComputerPanel";

const bot: Bot = {
  id: "b1",
  owner: "u1",
  name: "Scout",
  computer: "p1",
  chat: "h1",
  created: "2026-01-01T00:00:00.000Z",
  access: { kind: "owner_only" },
  manage_bots: false,
  full_access: false,
  grants: [],
  thinking: null,
  model: null,
  response_mode: "mentions",
  usage: botUsageOf(),
  skills: [],
  mcps: [],
};

const computer: Computer = {
  id: "p1",
  owner: "u1",
  kind: "local",
  online: true,
  workspace: "/work",
  name: "Studio Laptop",
  sharing: "exclusive",
  space: false,
  screen: false,
  app_control: false,
  permissions: [],
  asleep: false,
  starting: false,
  supports_grants: true,
  supports_full_access: false,
  supports_cwd: false,
  path_style: "posix",
};

function view(
  overrides: Partial<Computer> = {},
  localComputerId?: string | null,
  shownBot: Bot = bot,
) {
  const onWatch = vi.fn();
  const rendered = render(() => (
    <ComputerPanel
      bot={shownBot}
      computer={{ ...computer, ...overrides }}
      accountId="u1"
      localComputerId={localComputerId}
      status="idle"
      activity={null}
      onWatch={onWatch}
    />
  ));
  return { ...rendered, onWatch };
}

function permissionRows(container: HTMLElement): string[][] {
  return [...container.querySelectorAll(".computer__permissions .computer__fact")].map((row) => [
    row.querySelector("dt")?.textContent ?? "",
    row.querySelector("dd")?.textContent ?? "",
  ]);
}

afterEach(() => {
  cleanup();
  flush(() => setLocale("en-US"));
});

describe("ComputerPanel screen capability", () => {
  it("keeps the Hosted screen frame and its Chat entry copy", () => {
    const screen = view({ kind: "hosted", screen: true });
    const frame = screen.container.querySelector(".computer__screen");
    expect(frame?.className).not.toContain("computer__screen--compact");
    expect(frame?.textContent).toContain("opens from the Chat's Screen control");
    expect(screen.container.querySelector(".computer__permissions")).toBeNull();
  });

  it("shows a Local screen capability without offering remote screen sharing", () => {
    const screen = view({ kind: "local", screen: true, supports_local_viewing: true });
    const frame = screen.container.querySelector(".computer__screen");
    expect(frame?.className).toContain("computer__screen--compact");
    expect(frame?.textContent).toContain("reports a local screen");
    expect(screen.container.querySelector(".computer__note")?.textContent).toContain(
      "Screen viewing is read-only",
    );
    expect(screen.container.textContent).not.toContain("Take control");
    expect(screen.container.querySelector(".computer__watch")).toBeNull();
  });

  it("keeps this machine's Local screen status-only and names its viewers", () => {
    const screen = view(
      { kind: "local", screen: true, supports_local_viewing: true, screen_viewers: 2 },
      "p1",
    );
    expect(screen.container.querySelector(".computer__screen")?.textContent).toContain(
      "This computer's screen stays on this device.",
    );
    expect(screen.container.querySelector(".computer__note")?.textContent).toContain(
      "Screen viewing is read-only.",
    );
    expect(screen.container.querySelector(".computer__viewers")?.textContent).toBe(
      "Being watched by 2 people",
    );
    expect(screen.container.querySelector(".computer__watch")).toBeNull();
    expect(screen.container.querySelector(".screen")).toBeNull();
  });

  it("offers the owner a remote read-only Watch without opening it in the card", () => {
    const screen = view(
      { kind: "local", screen: true, supports_local_viewing: true, screen_viewers: 1 },
      null,
    );
    const watch = screen.container.querySelector<HTMLButtonElement>(".computer__watch");
    expect(watch?.textContent).toContain("Watch");
    expect(screen.container.querySelector(".computer__viewers")?.textContent).toBe(
      "Being watched by 1 person",
    );
    expect(screen.container.querySelector(".screen")).toBeNull();
    if (!watch) throw new Error("no Watch control");
    fireEvent.click(watch);
    expect(screen.onWatch).toHaveBeenCalledTimes(1);
    expect(screen.container.textContent).not.toContain("Take control");
  });

  it("offers no Local Watch to another User or while the Computer is offline", () => {
    const otherOwner = view(
      { kind: "local", screen: true, supports_local_viewing: true, owner: "u2" },
      null,
    );
    expect(otherOwner.container.querySelector(".computer__watch")).toBeNull();
    const otherBotOwner = view(
      { kind: "local", screen: true, supports_local_viewing: true },
      null,
      { ...bot, owner: "u2" },
    );
    expect(otherBotOwner.container.querySelector(".computer__watch")).toBeNull();
    const offline = view(
      { kind: "local", screen: true, supports_local_viewing: true, online: false },
      null,
    );
    expect(offline.container.querySelector(".computer__watch")).toBeNull();
  });

  it("says the Local screen is unavailable when the capability is false", () => {
    const screen = view({ kind: "local", screen: false });
    expect(screen.container.querySelector(".computer__screen")?.textContent).toContain(
      "The local screen is unavailable",
    );
    expect(screen.container.querySelector(".computer__note")).toBeNull();
  });

  it("shows Local app control readiness and its owner-only access", () => {
    const screen = view({ kind: "local", app_control: true });
    const apps = screen.container.querySelector(".computer__apps");
    expect(apps?.textContent).toContain("App control");
    expect(apps?.textContent).toContain("Available");
    expect(apps?.textContent).toContain("Owner only");
    expect(screen.container.querySelector(".screen")).toBeNull();
  });

  it("shows unavailable Local app control and hides the section for Hosted", () => {
    const local = view({ kind: "local", app_control: false });
    expect(local.container.querySelector(".computer__apps")?.textContent).toContain("Unavailable");
    const hosted = view({ kind: "hosted", app_control: true });
    expect(hosted.container.querySelector(".computer__apps")).toBeNull();
  });

  it("renders reported permission states without turning unknown into granted", () => {
    const screen = view({
      kind: "local",
      screen: true,
      permissions: [
        { kind: "accessibility", state: "granted" },
        { kind: "screen_recording", state: "denied" },
        { kind: "atspi", state: "unknown" },
        { kind: "portal_screencast", state: "unknown" },
        { kind: "future_permission", state: "future_state" },
      ],
    });
    expect(permissionRows(screen.container)).toEqual([
      ["Accessibility", "Granted"],
      ["Screen Recording", "Denied"],
      ["AT-SPI", "Unknown"],
      ["Screen Capture Portal", "Unknown"],
      ["Screen access", "Unknown"],
    ]);

    flush(() => setLocale("zh-CN"));
    expect(permissionRows(screen.container)).toEqual([
      ["系统访问", "已授权"],
      ["屏幕录制", "已拒绝"],
      ["AT-SPI", "未知"],
      ["桌面录制", "未知"],
      ["屏幕访问", "未知"],
    ]);
  });
});
