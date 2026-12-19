import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { Account, Bot, Commands, StandingWorkView } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import AutomationsPage from "./AutomationsPage";

const bot = {
  id: "b1",
  name: "Scout",
  picture: { engine: "dice", colour: "blue", value: 7 },
} as unknown as Bot;

const admin = { id: "u1", display_name: "Ada", is_admin: true, role: "owner" } as Account;
const member = { id: "u2", display_name: "Lin", is_admin: false, role: "member" } as Account;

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

  it("lets an admin pause and resume all Automations from the status area", async () => {
    let paused = false;
    const { commands: transport, calls } = commands((name, args) => {
      if (name === "standing_work_list") return [work()];
      if (name === "space_settings") {
        return { standing_work_paused: paused, allow_personal_providers: true };
      }
      if (name === "space_update") {
        paused =
          (args as { standing_work_paused?: boolean } | undefined)?.standing_work_paused === true;
        return { standing_work_paused: paused };
      }
      return {};
    });
    const view = render(() => (
      <AutomationsPage
        open
        commands={transport}
        bots={[bot]}
        account={admin}
        onOpenBot={() => {}}
        onBack={() => {}}
      />
    ));

    await waitFor(() => expect(view.container.textContent).toContain("Automations are running"));
    const runNow = () => view.getByRole("button", { name: "Run now" }) as HTMLButtonElement;
    expect(runNow().disabled).toBe(false);

    fireEvent.click(view.getByRole("button", { name: "Pause all Automations" }));
    await waitFor(() => expect(view.container.textContent).toContain("Pause all Automations?"));
    fireEvent.click(view.getByRole("button", { name: "Pause all Automations" }));
    await waitFor(() =>
      expect(calls).toContainEqual({
        name: "space_update",
        args: { standing_work_paused: true },
      }),
    );
    await waitFor(() =>
      expect(view.container.textContent).toContain(
        "Automations for this Space are paused. Individual settings are kept.",
      ),
    );
    expect(runNow().disabled).toBe(true);
    expect(runNow().title).toContain("paused");
    fireEvent.click(runNow());
    expect(calls.some((call) => call.name === "standing_work_run")).toBe(false);

    fireEvent.click(view.getByRole("button", { name: "Resume all Automations" }));
    await waitFor(() =>
      expect(calls).toContainEqual({
        name: "space_update",
        args: { standing_work_paused: false },
      }),
    );
    await waitFor(() => expect(view.container.textContent).toContain("Automations are running"));
    expect(runNow().disabled).toBe(false);
  });

  it("shows a member paused status read-only", async () => {
    const { commands: transport } = commands((name) =>
      name === "standing_work_list" ? [work()] : { standing_work_paused: true },
    );
    const view = render(() => (
      <AutomationsPage
        open
        commands={transport}
        bots={[bot]}
        account={member}
        onOpenBot={() => {}}
        onBack={() => {}}
      />
    ));

    await waitFor(() =>
      expect(view.container.textContent).toContain(
        "Automations for this Space are paused. Individual settings are kept.",
      ),
    );
    expect(view.queryByRole("button", { name: "Pause all Automations" })).toBeNull();
    expect(view.queryByRole("button", { name: "Resume Automations" })).toBeNull();
    expect((view.getByRole("button", { name: "Run now" }) as HTMLButtonElement).disabled).toBe(
      true,
    );
  });

  it("uses the personal voice for a solo Local Space", async () => {
    const { commands: transport } = commands((name) =>
      name === "standing_work_list" ? [work()] : { standing_work_paused: true },
    );
    const view = render(() => (
      <AutomationsPage
        open
        commands={transport}
        bots={[bot]}
        account={admin}
        soloLocal
        onOpenBot={() => {}}
        onBack={() => {}}
      />
    ));

    await waitFor(() =>
      expect(view.container.textContent).toContain(
        "All Automations are paused. Individual settings are kept.",
      ),
    );
    expect(view.container.textContent).not.toContain("Space");
    expect(view.container.textContent).toContain("Waiting for Automations to resume");
    expect(view.getByRole("button", { name: "Resume all Automations" })).toBeTruthy();
  });

  it("follows a live pause policy without re-reading the page", async () => {
    const [livePaused, setLivePaused] = createSignal<boolean | null>(null);
    const { commands: transport, calls } = commands((name) =>
      name === "standing_work_list" ? [work()] : { standing_work_paused: false },
    );
    const view = render(() => (
      <AutomationsPage
        open
        commands={transport}
        bots={[bot]}
        account={admin}
        spacePaused={livePaused()}
        onOpenBot={() => {}}
        onBack={() => {}}
      />
    ));

    await waitFor(() => expect(view.container.textContent).toContain("Automations are running"));
    const reads = calls.filter((call) => call.name === "space_settings").length;
    const runNow = () => view.getByRole("button", { name: "Run now" }) as HTMLButtonElement;
    expect(runNow().disabled).toBe(false);

    flush(() => setLivePaused(true));
    await waitFor(() =>
      expect(view.container.textContent).toContain(
        "Automations for this Space are paused. Individual settings are kept.",
      ),
    );
    expect(runNow().disabled).toBe(true);
    expect(calls.filter((call) => call.name === "space_settings")).toHaveLength(reads);

    flush(() => setLivePaused(false));
    await waitFor(() => expect(runNow().disabled).toBe(false));
    expect(view.container.textContent).toContain("Automations are running");
  });
});
