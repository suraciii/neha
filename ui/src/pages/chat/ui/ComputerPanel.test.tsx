import { cleanup, render } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, describe, expect, it } from "vitest";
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

function view(overrides: Partial<Computer> = {}) {
  return render(() => (
    <ComputerPanel
      bot={bot}
      computer={{ ...computer, ...overrides }}
      status="idle"
      activity={null}
    />
  ));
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
    const screen = view({ kind: "local", screen: true });
    const frame = screen.container.querySelector(".computer__screen");
    expect(frame?.className).toContain("computer__screen--compact");
    expect(frame?.textContent).toContain("reports a local screen");
    expect(screen.container.querySelector(".computer__note")?.textContent).toContain(
      "Screen sharing is not available yet",
    );
    expect(screen.container.textContent).not.toContain("Take control");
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
