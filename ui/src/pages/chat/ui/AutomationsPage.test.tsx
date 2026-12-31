import { cleanup, fireEvent, render, waitFor, within } from "@solidjs/testing-library";
import { type Accessor, createSignal, flush } from "solid-js";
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
    webhook_secret_configured: false,
    webhook_queued_count: 0,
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

describe("AutomationsPage webhook setup", () => {
  const webhookRow = (overrides: Partial<AutomationView> = {}) =>
    work({
      name: "Deploy hook",
      trigger: { kind: "webhook", auth_mode: "bearer" },
      next_due: null,
      ...overrides,
    });

  function menuItem(label: string): HTMLButtonElement {
    const item = [...document.querySelectorAll<HTMLButtonElement>('[role="menuitem"]')].find(
      (candidate) => candidate.textContent?.trim() === label,
    );
    if (!item) throw new Error(`no menu item ${label}`);
    return item;
  }

  function renderWebhookPage(
    rows: AutomationView[] | (() => AutomationView[]),
    options: {
      webhookEnabled?: boolean;
      webhookReachability?: "public" | "relay" | "local_only";
      webhookBaseOrigin?: string | null;
      events?: Accessor<number>;
      onOpenRemoteAccess?: () => void;
      onOpenBot?: (bot: Bot) => void;
      answer?: (name: string, args?: object) => unknown;
    } = {},
  ) {
    const readRows = typeof rows === "function" ? rows : () => rows;
    const { commands: transport, calls } = commands((name, args) => {
      if (name === "automation_list") return readRows();
      if (name === "space_settings") return { automations_paused: false };
      return options.answer?.(name, args) ?? {};
    });
    const onOpenBot = options.onOpenBot ?? vi.fn();
    const view = render(() => (
      <AutomationsPage
        open
        commands={transport}
        bots={[bot]}
        events={options.events}
        webhookEnabled={options.webhookEnabled ?? true}
        webhookReachability={options.webhookReachability ?? "local_only"}
        webhookBaseOrigin={options.webhookBaseOrigin ?? null}
        onOpenRemoteAccess={options.onOpenRemoteAccess}
        onOpenBot={onOpenBot}
        onCompose={() => {}}
        onBack={() => {}}
      />
    ));
    return { view, calls, onOpenBot };
  }

  it("keeps a Webhook row readable while the flag off hides setup", async () => {
    const { view } = renderWebhookPage(
      [webhookRow({ webhook_secret_configured: true, webhook_queued_count: 2 })],
      {
        webhookEnabled: false,
        webhookReachability: "public",
        webhookBaseOrigin: "https://space.example.com",
        answer: (name) => (name === "automation_history" ? [] : {}),
      },
    );

    await waitFor(() => expect(view.container.textContent).toContain("Deploy hook"));
    expect(view.container.textContent).toContain("When an authenticated external request arrives");
    expect(view.container.textContent).toContain("Secret ready · 2 queued");
    expect(view.queryByRole("button", { name: "Webhook setup" })).toBeNull();
    expect(view.queryByRole("button", { name: "Run now" })).toBeNull();

    // The row's menu and firing history stay readable.
    fireEvent.click(
      view.getByRole("button", { name: t("notify.rowMenu", { name: "Deploy hook" }) }),
    );
    await waitFor(() => expect(document.querySelector('[role="menuitem"]')).toBeTruthy());
    flush(() => fireEvent.click(menuItem(t("bot.automation.action.history"))));
    await waitFor(() =>
      expect(view.container.textContent).toContain(t("bot.automation.history.empty")),
    );
  });

  it("shows a public endpoint and issues a one-time secret for a manager", async () => {
    const { view, calls } = renderWebhookPage([webhookRow()], {
      webhookReachability: "public",
      webhookBaseOrigin: "https://space.example.com/",
      answer: (name) =>
        name === "automation_webhook_secret_generate"
          ? { secret: "nht_once", auth_mode: "bearer" }
          : {},
    });

    await waitFor(() => expect(view.container.textContent).toContain("Deploy hook"));
    expect(view.container.textContent).toContain("Secret needed");
    expect(view.getByRole("button", { name: "Run now" })).toBeTruthy();
    fireEvent.click(view.getByRole("button", { name: "Webhook setup" }));
    await waitFor(() =>
      expect(view.container.textContent).toContain("https://space.example.com/hooks/v1/w1"),
    );
    expect(view.container.textContent).not.toContain("nht_once");

    fireEvent.click(view.getByRole("button", { name: "Generate secret" }));
    await waitFor(() =>
      expect(calls).toContainEqual({
        name: "automation_webhook_secret_generate",
        args: { work: "w1", rotate: false },
      }),
    );
    await waitFor(() => expect(view.container.textContent).toContain("nht_once"));
    expect(view.container.textContent).toContain("Copy this secret now.");
    expect(view.container.textContent).toContain("Secret ready");
    expect(view.getByRole("button", { name: "Rotate secret" })).toBeTruthy();

    fireEvent.click(view.getByRole("button", { name: "Close webhook setup" }));
    await waitFor(() => expect(view.container.textContent).not.toContain("nht_once"));
    expect(view.container.textContent).toContain("Secret ready");
  });

  it("rotates an existing secret only after confirmation", async () => {
    const { view, calls } = renderWebhookPage([webhookRow({ webhook_secret_configured: true })], {
      webhookReachability: "public",
      webhookBaseOrigin: "https://space.example.com",
      answer: (name) =>
        name === "automation_webhook_secret_generate"
          ? { secret: "nht_rotated", auth_mode: "bearer" }
          : {},
    });

    await waitFor(() => expect(view.container.textContent).toContain("Deploy hook"));
    fireEvent.click(view.getByRole("button", { name: "Webhook setup" }));
    await waitFor(() => expect(view.getByRole("button", { name: "Rotate secret" })).toBeTruthy());
    fireEvent.click(view.getByRole("button", { name: "Rotate secret" }));
    await waitFor(() => expect(view.container.textContent).toContain("Rotate this secret?"));
    expect(calls.some((call) => call.name === "automation_webhook_secret_generate")).toBe(false);

    fireEvent.click(view.getByRole("button", { name: "Replace secret" }));
    await waitFor(() =>
      expect(calls).toContainEqual({
        name: "automation_webhook_secret_generate",
        args: { work: "w1", rotate: true },
      }),
    );
    await waitFor(() => expect(view.container.textContent).toContain("nht_rotated"));
  });

  it("shows the local fire command instead of a URL on a local-only Space", async () => {
    const openRemoteAccess = vi.fn();
    const { view } = renderWebhookPage([webhookRow()], {
      onOpenRemoteAccess: openRemoteAccess,
    });

    await waitFor(() => expect(view.container.textContent).toContain("Deploy hook"));
    fireEvent.click(view.getByRole("button", { name: "Webhook setup" }));
    await waitFor(() =>
      expect(view.container.textContent).toContain('neha automation fire w1 --text "..."'),
    );
    expect(view.container.textContent).not.toContain("/hooks/v1/w1");
    expect(view.container.textContent).not.toContain("curl -X POST");
    expect(view.container.textContent).toContain("This computer has no address");

    fireEvent.click(view.getByRole("button", { name: "Open Remote Access" }));
    expect(openRemoteAccess).toHaveBeenCalledTimes(1);
  });

  it("shows a relay URL with the computer-sleep notice", async () => {
    const { view } = renderWebhookPage([webhookRow()], {
      webhookReachability: "relay",
      webhookBaseOrigin: "https://relay.example.com",
    });

    await waitFor(() => expect(view.container.textContent).toContain("Deploy hook"));
    fireEvent.click(view.getByRole("button", { name: "Webhook setup" }));
    await waitFor(() =>
      expect(view.container.textContent).toContain("https://relay.example.com/hooks/v1/w1"),
    );
    expect(view.container.textContent).toContain("While your computer sleeps or Neha is closed");
    expect(view.container.textContent).not.toContain("neha automation fire w1");
  });

  it("shows a non-manager the read-only summary without setup operations", async () => {
    const { view } = renderWebhookPage(
      [
        webhookRow({
          can_manage: undefined,
          webhook_secret_configured: true,
          webhook_queued_count: 1,
        }),
      ],
      {
        webhookReachability: "public",
        webhookBaseOrigin: "https://space.example.com",
      },
    );

    await waitFor(() => expect(view.container.textContent).toContain("Deploy hook"));
    expect(view.container.textContent).toContain("Secret ready · 1 queued");
    expect(view.queryByRole("button", { name: "Webhook setup" })).toBeNull();
    expect(view.queryByRole("button", { name: "Generate secret" })).toBeNull();
    expect(view.container.textContent).not.toContain("https://space.example.com/hooks/v1/w1");
  });

  it("sends a test payload and reports each firing result", async () => {
    let result: unknown = { user: "u1", work: "w1", outcome: { kind: "started", run: "r1" } };
    const onOpenBot = vi.fn();
    const { view, calls } = renderWebhookPage([webhookRow()], {
      onOpenBot,
      answer: (name) => (name === "automation_webhook_test" ? result : {}),
    });

    await waitFor(() => expect(view.container.textContent).toContain("Deploy hook"));
    fireEvent.click(view.getByRole("button", { name: "Webhook setup" }));
    await waitFor(() => expect(view.container.textContent).toContain("Send a test request"));
    const payload = view.getByLabelText("Test payload") as HTMLTextAreaElement;
    const send = () =>
      view.getByRole("button", { name: /Send test|Sending test/ }) as HTMLButtonElement;
    expect(send().disabled).toBe(true);

    flush(() => fireEvent.input(payload, { target: { value: "Deploy finished" } }));
    await waitFor(() => expect(send().disabled).toBe(false));
    fireEvent.click(send());
    await waitFor(() =>
      expect(calls).toContainEqual({
        name: "automation_webhook_test",
        args: { work: "w1", payload: "Deploy finished" },
      }),
    );
    await waitFor(() =>
      expect(view.container.textContent).toContain("Test request started a Run."),
    );
    const resultText = view.getByText(/Test request started a Run\./);
    const resultContainer = resultText.parentElement;
    if (!resultContainer) throw new Error("missing test result");
    const openBot = within(resultContainer).getByRole("button", { name: "Open Bot" });
    fireEvent.click(openBot);
    expect(onOpenBot).toHaveBeenCalledWith(bot);

    result = { user: "u1", work: "w1", firing_id: "f2", status: "queued" };
    fireEvent.click(send());
    await waitFor(() =>
      expect(view.container.textContent).toContain("Test request is queued behind the active Run."),
    );

    result = { user: "u1", work: "w1", firing_id: "f3", status: "deduplicated" };
    fireEvent.click(send());
    await waitFor(() =>
      expect(view.container.textContent).toContain(
        "Test request repeated an earlier request and did not run again.",
      ),
    );
  });

  it("switches the auth mode only after confirmation and clears the secret", async () => {
    let currentRows = [webhookRow({ webhook_secret_configured: true })];
    const { view, calls } = renderWebhookPage(() => currentRows, {
      webhookReachability: "public",
      webhookBaseOrigin: "https://space.example.com",
      answer: (name, args) => {
        if (name === "automation_webhook_secret_generate") {
          return { secret: "nht_first", auth_mode: "bearer" };
        }
        if (name === "automation_update") {
          const update = args as {
            work: string;
            trigger: { kind: "webhook"; auth_mode: "bearer" | "standard_webhooks" };
          };
          currentRows = currentRows.map((row) =>
            row.work === update.work
              ? {
                  ...row,
                  trigger: update.trigger,
                  webhook_secret_configured: false,
                  webhook_queued_count: 0,
                }
              : row,
          );
          return { user: "u1", work: currentRows.find((row) => row.work === update.work) };
        }
        return {};
      },
    });

    await waitFor(() => expect(view.container.textContent).toContain("Deploy hook"));
    fireEvent.click(view.getByRole("button", { name: "Webhook setup" }));
    await waitFor(() => expect(view.getByRole("button", { name: "Rotate secret" })).toBeTruthy());
    fireEvent.click(view.getByRole("button", { name: "Rotate secret" }));
    await waitFor(() => expect(view.getByRole("button", { name: "Replace secret" })).toBeTruthy());
    flush(() => fireEvent.click(view.getByRole("button", { name: "Replace secret" })));
    await waitFor(() => expect(view.container.textContent).toContain("nht_first"));

    flush(() => fireEvent.click(view.getByText("Authentication options")));
    await waitFor(() =>
      expect(view.container.textContent).toContain("Current mode: Bearer token (default)"),
    );
    fireEvent.click(
      view.getByRole("button", { name: "Switch to Standard Webhooks (HMAC-SHA256)" }),
    );
    await waitFor(() =>
      expect(view.container.textContent).toContain("Switching replaces the authentication mode"),
    );
    expect(calls.some((call) => call.name === "automation_update")).toBe(false);

    fireEvent.click(view.getByRole("button", { name: "Switch and reset secret" }));
    await waitFor(() =>
      expect(calls).toContainEqual({
        name: "automation_update",
        args: { work: "w1", trigger: { kind: "webhook", auth_mode: "standard_webhooks" } },
      }),
    );
    await waitFor(() => expect(view.container.textContent).not.toContain("nht_first"));
    await waitFor(() => expect(view.container.textContent).toContain("Secret needed"));
    await waitFor(() =>
      expect(view.container.textContent).toContain("Current mode: Standard Webhooks (HMAC-SHA256)"),
    );
  });

  it("preserves the one-time secret and test result across live list refreshes", async () => {
    const [events, setEvents] = createSignal(0);
    let currentRows = [webhookRow()];
    const { view } = renderWebhookPage(() => currentRows, {
      events,
      webhookReachability: "public",
      webhookBaseOrigin: "https://space.example.com",
      answer: (name) => {
        if (name === "automation_webhook_secret_generate") {
          return { secret: "nht_keep_open", auth_mode: "bearer" };
        }
        if (name === "automation_webhook_test") {
          return { user: "u1", work: "w1", outcome: { kind: "started", run: "r1" } };
        }
        return {};
      },
    });

    await waitFor(() => expect(view.container.textContent).toContain("Deploy hook"));
    fireEvent.click(view.getByRole("button", { name: "Webhook setup" }));
    await waitFor(() => expect(view.getByRole("button", { name: "Generate secret" })).toBeTruthy());

    fireEvent.click(view.getByRole("button", { name: "Generate secret" }));
    await waitFor(() => expect(view.container.textContent).toContain("nht_keep_open"));

    const payload = view.getByLabelText("Test payload") as HTMLTextAreaElement;
    flush(() => fireEvent.input(payload, { target: { value: "Deploy finished" } }));
    fireEvent.click(view.getByRole("button", { name: "Send test" }));
    await waitFor(() =>
      expect(view.container.textContent).toContain("Test request started a Run."),
    );

    // A live Space event reloads the list with new object references for the same row.
    currentRows = [
      webhookRow({
        name: "Deploy hook v2",
        webhook_secret_configured: true,
        webhook_queued_count: 2,
      }),
    ];
    flush(() => setEvents((tick) => tick + 1));

    await waitFor(() => expect(view.container.textContent).toContain("Deploy hook v2"));
    expect(view.container.textContent).toContain("Secret ready · 2 queued");
    expect(view.container.textContent).toContain("nht_keep_open");
    expect(view.container.textContent).toContain("Test request started a Run.");
  });
});

function pushController(
  options: {
    state?: DevicePushState;
    permission?: NotificationPermission;
    onInitialise?: (setState: (state: DevicePushState) => void) => void;
    onEnable?: (controls: {
      setState: (state: DevicePushState) => void;
      setBusy: (busy: boolean) => void;
      setError: (error: string | null) => void;
      setPermission: (permission: NotificationPermission) => void;
    }) => void | Promise<void>;
  } = {},
) {
  const [state, setState] = createSignal<DevicePushState>(options.state ?? "off");
  const [busy, setBusy] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);
  let permission = options.permission ?? "default";
  const initialise = vi.fn(async () => {
    options.onInitialise?.(setState);
  });
  const enable = vi.fn(async () => {
    if (options.onEnable) {
      await options.onEnable({
        setState,
        setBusy,
        setError,
        setPermission: (next) => {
          permission = next;
        },
      });
      return;
    }
    setState("on");
  });
  const controller: DevicePushSettingController = {
    state,
    busy,
    error,
    permission: () => permission,
    initialise,
    recheck: vi.fn(async () => state()),
    enable,
    turnOff: vi.fn(async () => {
      setState("off");
    }),
    retry: vi.fn(),
    reset: vi.fn(),
  };
  return { controller, initialise, enable, setState, setBusy, setError };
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

  it("stays hidden when enabling from Settings fails after permission was granted", async () => {
    const push = pushController({ state: "off", permission: "granted" });
    const { view } = renderAutomationsPage([work()], {
      devicePush: push.controller,
      mutesLoaded: true,
    });
    await waitFor(() => expect(view.container.textContent).toContain("every morning"));
    expect(view.queryByText(t("notify.prompt.automations.title"))).toBeNull();

    flush(() => {
      push.setBusy(true);
      push.setError("The notification setting could not be changed.");
    });
    expect(view.queryByText(t("notify.prompt.automations.title"))).toBeNull();
    flush(() => push.setBusy(false));
    expect(view.queryByText(t("notify.prompt.automations.title"))).toBeNull();
  });

  it("keeps its prompt and inline error when its own enable fails after permission was granted", async () => {
    let release!: () => void;
    const pending = new Promise<void>((resolve) => {
      release = resolve;
    });
    const push = pushController({
      state: "off",
      permission: "default",
      onEnable: async ({ setBusy, setError, setPermission }) => {
        setBusy(true);
        setPermission("granted");
        await pending;
        setBusy(false);
        setError("The notification setting could not be changed.");
      },
    });
    const { view } = renderAutomationsPage([work()], {
      devicePush: push.controller,
      mutesLoaded: true,
    });
    await waitFor(() => expect(view.getByText(t("notify.prompt.automations.title"))).toBeTruthy());

    fireEvent.click(view.getByRole("button", { name: t("notify.prompt.enable") }));
    await waitFor(() =>
      expect(view.getByRole("button", { name: t("notify.prompt.enabling") })).toBeTruthy(),
    );
    expect(view.getByText(t("notify.prompt.automations.title"))).toBeTruthy();

    release();
    const alert = await waitFor(() => view.getByRole("alert"));
    expect(alert.textContent).toBe("The notification setting could not be changed.");
    expect(alert.classList.contains("field__error")).toBe(true);
    expect(view.getByText(t("notify.prompt.automations.title"))).toBeTruthy();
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

describe("AutomationsPage throttled concurrency link", () => {
  function menuItem(label: string): HTMLButtonElement {
    const item = [...document.querySelectorAll<HTMLButtonElement>('[role="menuitem"]')].find(
      (candidate) => candidate.textContent?.trim() === label,
    );
    if (!item) throw new Error(`no menu item ${label}`);
    return item;
  }

  it("offers an owner a quiet concurrency settings link from a throttled firing without disturbing the push prompt", async () => {
    const push = pushController({
      state: "loading",
      onInitialise: (setState) => setState("off"),
    });
    const { commands: transport } = commands((name) => {
      if (name === "automation_list") return [work()];
      if (name === "space_settings") return { automations_paused: false };
      if (name === "automation_history") {
        return [
          {
            scheduled_at: "2026-01-01T00:05:00Z",
            fired_at: "2026-01-01T00:05:01Z",
            outcome: { kind: "skipped", reason: "throttled" },
          },
        ];
      }
      return {};
    });
    const onOpenConcurrencySettings = vi.fn();
    const view = render(() => (
      <AutomationsPage
        open
        commands={transport}
        bots={[bot]}
        account={admin}
        onOpenConcurrencySettings={onOpenConcurrencySettings}
        onOpenBot={() => {}}
        onCompose={() => {}}
        onBack={() => {}}
        devicePush={push.controller}
        mutesLoaded
      />
    ));
    await waitFor(() => expect(view.getByText(t("notify.prompt.automations.title"))).toBeTruthy());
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
      expect(history()?.textContent).toContain("Skipped because the Space's run limit was reached"),
    );
    const adjust = within(history()!).getByRole("button", {
      name: "Adjust concurrency limits",
    });
    flush(() => fireEvent.click(adjust));
    expect(onOpenConcurrencySettings).toHaveBeenCalledTimes(1);
    expect(view.getByText(t("notify.prompt.automations.title"))).toBeTruthy();
  });

  it("does not offer the link to a member", async () => {
    const { commands: transport } = commands((name) => {
      if (name === "automation_list") return [work()];
      if (name === "space_settings") return { automations_paused: false };
      if (name === "automation_history") {
        return [
          {
            scheduled_at: "2026-01-01T00:05:00Z",
            fired_at: "2026-01-01T00:05:01Z",
            outcome: { kind: "skipped", reason: "throttled" },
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
        account={member}
        onOpenConcurrencySettings={() => {}}
        onOpenBot={() => {}}
        onCompose={() => {}}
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
      expect(history()?.textContent).toContain("Skipped because the Space's run limit was reached"),
    );
    expect(
      within(history()!).queryByRole("button", { name: "Adjust concurrency limits" }),
    ).toBeNull();
  });
});
