import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { Account, AutomationView, Bot, Commands } from "@/shared/api";
import { setLocale, t } from "@/shared/i18n";
import {
  AUTOMATIONS_PUSH_HINT_DISMISS_KEY,
  type DevicePushSettingController,
  type DevicePushState,
} from "@/shared/lib/browser";
import AutomationsPage from "./AutomationsPage";

const bot = {
  id: "b1",
  name: "Scout",
  picture: { engine: "gummy", material: "sea_salt" },
} as unknown as Bot;

const admin = { id: "u1", display_name: "Ada", is_admin: true, role: "owner" } as Account;
const member = { id: "u2", display_name: "Lin", is_admin: false, role: "member" } as Account;

function work(overrides: Partial<AutomationView> = {}): AutomationView {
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
afterEach(() => {
  cleanup();
  localStorage.removeItem(AUTOMATIONS_PUSH_HINT_DISMISS_KEY);
});

describe("AutomationsPage", () => {
  it("lists an Automation under its Bot and pauses it in place", async () => {
    const { commands: transport, calls } = commands((name) => {
      if (name === "automation_list") return [work()];
      if (name === "space_settings") return { automations_paused: false };
      return {};
    });
    const onOpenBot = vi.fn();
    const view = render(() => (
      <AutomationsPage
        open
        commands={transport}
        bots={[bot]}
        onOpenBot={onOpenBot}
        onCompose={() => {}}
        onBack={() => {}}
      />
    ));

    await waitFor(() => expect(view.container.textContent).toContain("every morning"));
    expect(view.container.textContent).toContain("Scout");
    expect(view.container.textContent).toContain("Every 5 minutes");

    fireEvent.click(view.getByRole("switch", { name: "Pause every morning" }));
    await waitFor(() =>
      expect(calls).toContainEqual({
        name: "automation_update",
        args: { work: "w1", paused: true },
      }),
    );

    fireEvent.click(view.getByRole("button", { name: "Open Bot" }));
    expect(onOpenBot).toHaveBeenCalledWith(bot);
  });

  it("orders Automations under a Bot by their record cursor, not their text", async () => {
    const { commands: transport } = commands((name) => {
      if (name === "automation_list") {
        return [
          work({ work: "w10", name: "later", seq: "10" }),
          work({ work: "w9", name: "earlier", seq: "9" }),
        ];
      }
      if (name === "space_settings") return { automations_paused: false };
      return {};
    });
    const view = render(() => (
      <AutomationsPage
        open
        commands={transport}
        bots={[bot]}
        onOpenBot={() => {}}
        onCompose={() => {}}
        onBack={() => {}}
      />
    ));

    await waitFor(() => expect(view.container.textContent).toContain("later"));
    const text = view.container.textContent ?? "";
    expect(text.indexOf("earlier")).toBeLessThan(text.indexOf("later"));
  });

  it("shows a Group reader the row without the controls it cannot use", async () => {
    const { commands: transport } = commands((name) =>
      name === "automation_list"
        ? [work({ can_manage: undefined })]
        : { automations_paused: false },
    );
    const view = render(() => (
      <AutomationsPage
        open
        commands={transport}
        bots={[bot]}
        onOpenBot={() => {}}
        onCompose={() => {}}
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
      name === "automation_list" ? [] : { automations_paused: true },
    );
    const view = render(() => (
      <AutomationsPage
        open
        commands={transport}
        bots={[bot]}
        onOpenBot={() => {}}
        onCompose={() => {}}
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
      name === "automation_list"
        ? [row("known", true), row("unknown", false)]
        : { automations_paused: false },
    );
    const view = render(() => (
      <AutomationsPage
        open
        commands={transport}
        bots={[bot]}
        onOpenBot={() => {}}
        onCompose={() => {}}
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
      if (name === "automation_list") return [work()];
      if (name === "space_settings") {
        return { automations_paused: paused, allow_personal_providers: true };
      }
      if (name === "space_update") {
        paused =
          (args as { automations_paused?: boolean } | undefined)?.automations_paused === true;
        return { automations_paused: paused };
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
        onCompose={() => {}}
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
        args: { automations_paused: true },
      }),
    );
    await waitFor(() =>
      expect(view.container.textContent).toContain(
        "Automations for this Space are paused. Individual settings are kept.",
      ),
    );
    expect(runNow().disabled).toBe(true);
    expect(runNow().getAttribute("title")).toBeNull();
    vi.useFakeTimers();
    try {
      const anchor = runNow().closest<HTMLElement>(".tooltip-anchor");
      if (!anchor) throw new Error("missing paused tooltip anchor");
      fireEvent.mouseEnter(anchor);
      vi.advanceTimersByTime(400);
      flush();
      expect(document.querySelector('[role="tooltip"]')?.textContent).toContain("paused");
      fireEvent.mouseLeave(anchor);
      flush();
    } finally {
      vi.useRealTimers();
    }
    fireEvent.click(runNow());
    expect(calls.some((call) => call.name === "automation_run")).toBe(false);

    fireEvent.click(view.getByRole("button", { name: "Resume all Automations" }));
    await waitFor(() =>
      expect(calls).toContainEqual({
        name: "space_update",
        args: { automations_paused: false },
      }),
    );
    await waitFor(() => expect(view.container.textContent).toContain("Automations are running"));
    expect(runNow().disabled).toBe(false);
  });

  it("shows a member paused status read-only", async () => {
    const { commands: transport } = commands((name) =>
      name === "automation_list" ? [work()] : { automations_paused: true },
    );
    const view = render(() => (
      <AutomationsPage
        open
        commands={transport}
        bots={[bot]}
        account={member}
        onOpenBot={() => {}}
        onCompose={() => {}}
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
      name === "automation_list" ? [work()] : { automations_paused: true },
    );
    const view = render(() => (
      <AutomationsPage
        open
        commands={transport}
        bots={[bot]}
        account={admin}
        soloLocal
        onOpenBot={() => {}}
        onCompose={() => {}}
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
      name === "automation_list" ? [work()] : { automations_paused: false },
    );
    const view = render(() => (
      <AutomationsPage
        open
        commands={transport}
        bots={[bot]}
        account={admin}
        spacePaused={livePaused()}
        onOpenBot={() => {}}
        onCompose={() => {}}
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

describe("AutomationsPage management", () => {
  const quill = { ...bot, id: "b2", name: "Quill" } as Bot;

  function menuItem(label: string): HTMLButtonElement {
    const item = [...document.querySelectorAll<HTMLButtonElement>('[role="menuitem"]')].find(
      (candidate) => candidate.textContent?.trim() === label,
    );
    if (!item) throw new Error(`no menu item ${label}`);
    return item;
  }

  it("filters the list by Bot from the filter chips", async () => {
    const { commands: transport } = commands((name) => {
      if (name === "automation_list") {
        return [work(), work({ work: "w2", bot: "b2", name: "weekly review", seq: "2" })];
      }
      if (name === "space_settings") return { automations_paused: false };
      return {};
    });
    const view = render(() => (
      <AutomationsPage
        open
        commands={transport}
        bots={[bot, quill]}
        onCompose={() => {}}
        onOpenBot={() => {}}
        onBack={() => {}}
      />
    ));
    await waitFor(() => expect(view.container.textContent).toContain("weekly review"));
    const rowIds = () =>
      [...view.container.querySelectorAll<HTMLElement>(".automations-page__row")].map((row) =>
        row.getAttribute("data-work"),
      );
    expect(rowIds()).toEqual(["w1", "w2"]);
    const chip = (label: string) => {
      const found = [
        ...view.container.querySelectorAll<HTMLButtonElement>(".automations-page__filters button"),
      ].find((candidate) => candidate.textContent?.includes(label));
      if (!found) throw new Error(`no filter chip ${label}`);
      return found;
    };
    flush(() => fireEvent.click(chip("Quill")));
    await waitFor(() => expect(rowIds()).toEqual(["w2"]));
    expect(view.container.textContent).not.toContain("every morning");
    flush(() => fireEvent.click(chip(t("automations.filterAll"))));
    await waitFor(() => expect(rowIds()).toEqual(["w1", "w2"]));
  });

  it("expands a row's recent history and retries a failed read", async () => {
    let fail = true;
    const { commands: transport } = commands((name) => {
      if (name === "automation_list") return [work()];
      if (name === "space_settings") return { automations_paused: false };
      if (name === "automation_history") {
        if (fail) {
          fail = false;
          throw new Error("history read failed");
        }
        return [
          {
            scheduled_at: "2026-01-01T00:05:00Z",
            fired_at: "2026-01-01T00:05:01Z",
            outcome: { kind: "started", run: "r1" },
            run_status: "succeeded",
          },
        ];
      }
      return {};
    });
    const view = render(() => (
      <AutomationsPage
        open
        commands={transport}
        bots={[bot]}
        onCompose={() => {}}
        onOpenBot={() => {}}
        onBack={() => {}}
      />
    ));
    await waitFor(() => expect(view.container.textContent).toContain("every morning"));
    flush(() =>
      fireEvent.click(
        view.getByRole("button", { name: t("notify.rowMenu", { name: "every morning" }) }),
      ),
    );
    await waitFor(() => expect(document.querySelector('[role="menuitem"]')).toBeTruthy());
    flush(() => fireEvent.click(menuItem(t("bot.automation.action.history"))));
    const history = () =>
      view.container.querySelector<HTMLElement>('[data-automations-history="w1"]');
    await waitFor(() =>
      expect(history()?.querySelector(".automations-page__history-failed")).toBeTruthy(),
    );
    flush(() => fireEvent.click(history()!.querySelector("button")!));
    await waitFor(() => expect(history()?.textContent).toContain("Run succeeded"));
    expect(history()?.textContent).toContain("Started");
  });

  it("deletes an Automation only after an inline confirmation", async () => {
    const { commands: transport, calls } = commands((name) => {
      if (name === "automation_list") return [work()];
      if (name === "space_settings") return { automations_paused: false };
      return {};
    });
    const view = render(() => (
      <AutomationsPage
        open
        commands={transport}
        bots={[bot]}
        onCompose={() => {}}
        onOpenBot={() => {}}
        onBack={() => {}}
      />
    ));
    await waitFor(() => expect(view.container.textContent).toContain("every morning"));
    flush(() =>
      fireEvent.click(
        view.getByRole("button", { name: t("notify.rowMenu", { name: "every morning" }) }),
      ),
    );
    await waitFor(() => expect(document.querySelector('[role="menuitem"]')).toBeTruthy());
    flush(() => fireEvent.click(menuItem(t("bot.automation.action.delete"))));
    await waitFor(() =>
      expect(
        view.getByRole("button", { name: t("bot.automation.action.confirmDelete") }),
      ).toBeTruthy(),
    );
    expect(calls.some((call) => call.name === "automation_remove")).toBe(false);
    flush(() =>
      fireEvent.click(view.getByRole("button", { name: t("bot.automation.action.confirmDelete") })),
    );
    await waitFor(() =>
      expect(calls).toContainEqual({
        name: "automation_remove",
        args: { work: "w1" },
      }),
    );
  });

  it("opens the Bot's Chat with a ready prompt for new and changed Automations", async () => {
    const { commands: transport } = commands((name) => {
      if (name === "automation_list") {
        return [work(), work({ work: "w2", bot: "b2", name: "weekly review", seq: "2" })];
      }
      return { automations_paused: false };
    });
    const onCompose = vi.fn();
    const view = render(() => (
      <AutomationsPage
        open
        commands={transport}
        bots={[bot, quill]}
        onCompose={onCompose}
        onOpenBot={() => {}}
        onBack={() => {}}
      />
    ));
    await waitFor(() => expect(view.container.textContent).toContain("weekly review"));

    // The page-level entry names the Bot through a small menu.
    flush(() => fireEvent.click(view.getByRole("button", { name: t("automations.new") })));
    await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeTruthy());
    const scout = [...document.querySelectorAll<HTMLButtonElement>('[role="menuitem"]')].find(
      (item) => item.textContent?.includes("Scout"),
    );
    if (!scout) throw new Error("no Scout menu item");
    flush(() => fireEvent.click(scout));
    expect(onCompose).toHaveBeenCalledWith(bot, t("chat.sidebar.scheduleDraft"));
    onCompose.mockClear();

    // Each Bot row starts the same creation for its own Bot.
    flush(() =>
      fireEvent.click(
        view.getByRole("button", { name: t("automations.newFor", { name: "Scout" }) }),
      ),
    );
    expect(onCompose).toHaveBeenCalledWith(bot, t("chat.sidebar.scheduleDraft"));
    onCompose.mockClear();

    // A row's menu starts a change for that Automation.
    flush(() =>
      fireEvent.click(
        view.getByRole("button", { name: t("notify.rowMenu", { name: "every morning" }) }),
      ),
    );
    await waitFor(() => expect(document.querySelector('[role="menuitem"]')).toBeTruthy());
    flush(() => fireEvent.click(menuItem(t("automations.editInChat"))));
    expect(onCompose).toHaveBeenCalledWith(
      bot,
      t("automations.draft.edit", { name: "every morning" }),
    );
  });
});

function pushController(
  options: {
    state?: DevicePushState;
    permission?: NotificationPermission;
    onInitialise?: (setState: (state: DevicePushState) => void) => void;
  } = {},
) {
  const [state, setState] = createSignal<DevicePushState>(options.state ?? "off");
  const [busy] = createSignal(false);
  const [error] = createSignal<string | null>(null);
  const initialise = vi.fn(async () => {
    options.onInitialise?.(setState);
  });
  const enable = vi.fn(async () => {
    setState("on");
  });
  const controller: DevicePushSettingController = {
    state,
    busy,
    error,
    permission: () => options.permission ?? "default",
    initialise,
    recheck: vi.fn(async () => state()),
    enable,
    turnOff: vi.fn(async () => {
      setState("off");
    }),
    retry: vi.fn(),
    reset: vi.fn(),
  };
  return { controller, initialise, enable, setState };
}

function renderAutomationsPage(
  rows: AutomationView[],
  options: {
    devicePush?: DevicePushSettingController;
    spaceMuted?: boolean;
    mutesLoaded?: boolean;
    suppressNotifyHint?: boolean;
    spacePaused?: boolean;
  } = {},
) {
  const { commands: transport, calls } = commands((name) => {
    if (name === "automation_list") return rows;
    if (name === "space_settings") return { automations_paused: options.spacePaused ?? false };
    return {};
  });
  const view = render(() => (
    <AutomationsPage
      open
      commands={transport}
      bots={[bot]}
      spacePaused={options.spacePaused}
      onOpenBot={() => {}}
      onCompose={() => {}}
      onBack={() => {}}
      devicePush={options.devicePush}
      spaceMuted={options.spaceMuted}
      mutesLoaded={options.mutesLoaded}
      suppressNotifyHint={options.suppressNotifyHint}
    />
  ));
  return { view, calls };
}

describe("AutomationsPage notification prompt", () => {
  it.each([
    { label: "an empty list", rows: [], expected: "No Automations yet.", options: {} },
    {
      label: "a paused Automation",
      rows: [work({ paused: true })],
      expected: "every morning",
      options: {},
    },
    {
      label: "a finished Automation",
      rows: [work({ done: true })],
      expected: "every morning",
      options: {},
    },
    {
      label: "Space-paused Automations",
      rows: [work()],
      expected: "Automations for this Space are paused. Individual settings are kept.",
      options: { spacePaused: true },
    },
  ])("stays quiet for $label", async ({ rows, expected, options }) => {
    const push = pushController({ state: "loading" });
    const { view } = renderAutomationsPage(rows, {
      ...options,
      devicePush: push.controller,
      mutesLoaded: true,
    });

    await waitFor(() => expect(view.container.textContent).toContain(expected));
    expect(view.queryByText(t("notify.prompt.automations.title"))).toBeNull();
    expect(push.initialise).not.toHaveBeenCalled();
  });

  it.each([
    { label: "a Schedule", trigger: { kind: "schedule", every_seconds: 300 } as const },
    {
      label: "a Watcher",
      trigger: {
        kind: "watch",
        command: "git status --short",
        every_seconds: 300,
      } as const,
    },
  ])("prompts and probes once for an active $label", async ({ trigger }) => {
    const push = pushController({
      state: "loading",
      onInitialise: (setState) => setState("off"),
    });
    const { view } = renderAutomationsPage([work({ trigger })], {
      devicePush: push.controller,
      mutesLoaded: true,
    });

    await waitFor(() => expect(view.getByText(t("notify.prompt.automations.title"))).toBeTruthy());
    expect(push.initialise).toHaveBeenCalledTimes(1);
    expect(view.getByText(t("notify.prompt.automations.hint"))).toBeTruthy();
    expect(
      view
        .getByText(t("notify.prompt.automations.title"))
        .parentElement?.classList.contains("connect-hint--wide"),
    ).toBe(true);
  });

  it("stays suppressed while the PWA roster prompt owns the screen", async () => {
    const push = pushController({
      state: "loading",
      onInitialise: (setState) => setState("off"),
    });
    const { view } = renderAutomationsPage([work()], {
      devicePush: push.controller,
      mutesLoaded: true,
      suppressNotifyHint: true,
    });

    await waitFor(() => expect(view.container.textContent).toContain("every morning"));
    expect(push.initialise).not.toHaveBeenCalled();
    expect(view.queryByText(t("notify.prompt.automations.title"))).toBeNull();
  });

  it("waits for mutes and hides when the Space is muted", async () => {
    const push = pushController({ state: "off" });
    const waiting = renderAutomationsPage([work()], {
      devicePush: push.controller,
      mutesLoaded: false,
    });
    await waitFor(() => expect(waiting.view.container.textContent).toContain("every morning"));
    expect(waiting.view.queryByText(t("notify.prompt.automations.title"))).toBeNull();
    waiting.view.unmount();

    const muted = renderAutomationsPage([work()], {
      devicePush: push.controller,
      mutesLoaded: true,
      spaceMuted: true,
    });
    await waitFor(() => expect(muted.view.container.textContent).toContain("every morning"));
    expect(muted.view.queryByText(t("notify.prompt.automations.title"))).toBeNull();
  });

  it("enables notifications from the prompt and hides it while staying shared", async () => {
    const push = pushController({ state: "off" });
    const { view } = renderAutomationsPage([work()], {
      devicePush: push.controller,
      mutesLoaded: true,
    });
    await waitFor(() => expect(view.getByText(t("notify.prompt.automations.title"))).toBeTruthy());

    fireEvent.click(view.getByRole("button", { name: t("notify.prompt.enable") }));
    expect(push.enable).toHaveBeenCalledTimes(1);
    await waitFor(() => expect(view.queryByText(t("notify.prompt.automations.title"))).toBeNull());
  });

  it("remembers its own dismissal and follows another tab's dismissal", async () => {
    const push = pushController({ state: "off" });
    const first = renderAutomationsPage([work()], {
      devicePush: push.controller,
      mutesLoaded: true,
    });
    await waitFor(() =>
      expect(first.view.getByText(t("notify.prompt.automations.title"))).toBeTruthy(),
    );
    fireEvent.click(first.view.getByRole("button", { name: t("notify.prompt.dismiss") }));
    expect(localStorage.getItem(AUTOMATIONS_PUSH_HINT_DISMISS_KEY)).toBe("1");
    await waitFor(() =>
      expect(first.view.queryByText(t("notify.prompt.automations.title"))).toBeNull(),
    );
    first.view.unmount();
    localStorage.removeItem(AUTOMATIONS_PUSH_HINT_DISMISS_KEY);

    const second = renderAutomationsPage([work()], {
      devicePush: push.controller,
      mutesLoaded: true,
    });
    await waitFor(() =>
      expect(second.view.getByText(t("notify.prompt.automations.title"))).toBeTruthy(),
    );
    window.dispatchEvent(
      new StorageEvent("storage", {
        key: AUTOMATIONS_PUSH_HINT_DISMISS_KEY,
        newValue: "1",
      }),
    );
    await waitFor(() =>
      expect(second.view.queryByText(t("notify.prompt.automations.title"))).toBeNull(),
    );
  });
});
