import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { Bot, Commands, StandingWorkView } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import AutomationsPage from "./AutomationsPage";

const bot = {
  id: "b1",
  name: "Scout",
  picture: { engine: "dice", colour: "blue", value: 7 },
} as unknown as Bot;

function work(overrides: Partial<StandingWorkView> = {}): StandingWorkView {
  return {
    work: "w1",
    bot: "b1",
    conversation: "h1",
    creator: "u1",
    name: "every morning",
    trigger: { kind: "schedule", every_seconds: 300 },
    prompt: "check in",
    time_zone: "UTC",
    paused: false,
    done: false,
    next_due: "2026-01-01T00:05:00Z",
    failures: 0,
    seq: "1",
    can_manage: true,
    ...overrides,
  };
}

function commands(answer: (name: string, args?: object) => unknown) {
  const calls: Array<{ name: string; args?: object }> = [];
  const command = vi.fn(async (name: string, args?: object) => {
    calls.push({ name, args });
    return answer(name, args) as never;
  });
  return { commands: { command } as unknown as Commands, calls };
}

beforeEach(() => setLocale("en-US"));
afterEach(cleanup);

describe("AutomationsPage", () => {
  it("lists an Automation under its Bot and pauses it in place", async () => {
    const { commands: transport, calls } = commands((name) => {
      if (name === "standing_work_list") return [work()];
      if (name === "space_settings") return { standing_work_paused: false };
      return {};
    });
    const onOpenBot = vi.fn();
    const view = render(() => (
      <AutomationsPage
        open
        commands={transport}
        bots={[bot]}
        onOpenBot={onOpenBot}
        onBack={() => {}}
      />
    ));

    await waitFor(() => expect(view.container.textContent).toContain("every morning"));
    expect(view.container.textContent).toContain("Scout");
    expect(view.container.textContent).toContain("Every 5 minutes");

    fireEvent.click(view.getByRole("switch", { name: "Pause every morning" }));
    await waitFor(() =>
      expect(calls).toContainEqual({
        name: "standing_work_update",
        args: { work: "w1", paused: true },
      }),
    );

    fireEvent.click(view.getByRole("button", { name: "Open Bot" }));
    expect(onOpenBot).toHaveBeenCalledWith(bot);
  });

  it("orders Automations under a Bot by their record cursor, not their text", async () => {
    const { commands: transport } = commands((name) => {
      if (name === "standing_work_list") {
        return [
          work({ work: "w10", name: "later", seq: "10" }),
          work({ work: "w9", name: "earlier", seq: "9" }),
        ];
      }
      if (name === "space_settings") return { standing_work_paused: false };
      return {};
    });
    const view = render(() => (
      <AutomationsPage
        open
        commands={transport}
        bots={[bot]}
        onOpenBot={() => {}}
        onBack={() => {}}
      />
    ));

    await waitFor(() => expect(view.container.textContent).toContain("later"));
    const text = view.container.textContent ?? "";
    expect(text.indexOf("earlier")).toBeLessThan(text.indexOf("later"));
  });

  it("shows a Group reader the row without the controls it cannot use", async () => {
    const { commands: transport } = commands((name) =>
      name === "standing_work_list"
        ? [work({ can_manage: undefined })]
        : { standing_work_paused: false },
    );
    const view = render(() => (
      <AutomationsPage
        open
        commands={transport}
        bots={[bot]}
        onOpenBot={() => {}}
        onBack={() => {}}
      />
    ));

    await waitFor(() => expect(view.container.textContent).toContain("every morning"));
    expect(view.queryByRole("switch")).toBeNull();
    expect(view.queryByRole("button", { name: "Run now" })).toBeNull();
    expect(view.getByRole("button", { name: "Open Bot" })).toBeTruthy();
  });

  it("says when the Space pauses Automations and when there are none", async () => {
    const { commands: transport } = commands((name) =>
      name === "standing_work_list" ? [] : { standing_work_paused: true },
    );
    const view = render(() => (
      <AutomationsPage
        open
        commands={transport}
        bots={[bot]}
        onOpenBot={() => {}}
        onBack={() => {}}
      />
    ));

    await waitFor(() =>
      expect(view.container.textContent).toContain(
        "Automations for this Space are paused. Individual settings are kept.",
      ),
    );
    expect(view.container.textContent).toContain("No Automations yet.");
  });

  it("uses the Space's workday calendar knowledge for a schedule hint", async () => {
    const row = (id: string, workday_calendar_known?: boolean) =>
      work({
        work: id,
        name: id,
        trigger: { kind: "schedule", workdays: { calendar: "CN", time: "07:30" } },
        time_zone: "Asia/Shanghai",
        next_due: "2028-01-03T07:30:00.000Z",
        ...(workday_calendar_known === undefined ? {} : { workday_calendar_known }),
      });
    const { commands: transport } = commands((name) =>
      name === "standing_work_list"
        ? [row("known", true), row("unknown", false)]
        : { standing_work_paused: false },
    );
    const view = render(() => (
      <AutomationsPage
        open
        commands={transport}
        bots={[bot]}
        onOpenBot={() => {}}
        onBack={() => {}}
      />
    ));
    await waitFor(() => expect(view.container.textContent).toContain("unknown"));
    const hints = [...view.container.querySelectorAll<HTMLElement>(".automations-page__hint")];
    expect(hints).toHaveLength(1);
    expect(hints[0]?.closest(".automations-page__row")?.getAttribute("data-work")).toBe("unknown");
    expect(hints[0]?.textContent).toContain("public-holiday table");
  });
});
