import { cleanup, fireEvent, render } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { StandingWorkView } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import type { StandingWorkState } from "../model/standing";
import SidebarSchedule, { type SidebarScheduleProps } from "./SidebarSchedule";

function work(overrides: Partial<StandingWorkView> = {}): StandingWorkView {
  return {
    work: "w1",
    bot: "b1",
    conversation: "h1",
    creator: "u1",
    name: "Collect interviews",
    trigger: { kind: "schedule", weekly: { weekdays: ["fri"], time: "17:00" } },
    prompt: "Collect the interviews",
    time_zone: "UTC",
    paused: false,
    done: false,
    next_due: "2026-12-18T17:00:00.000Z",
    failures: 0,
    seq: "1",
    can_manage: true,
    ...overrides,
  };
}

function standing(overrides: Partial<StandingWorkState> = {}): StandingWorkState {
  return {
    supported: true,
    spacePaused: false,
    botId: "b1",
    rows: [],
    loaded: true,
    loading: false,
    error: null,
    busy: null,
    history: {},
    historyLoading: {},
    historyErrors: {},
    ...overrides,
  };
}

function view(
  overrides: Partial<SidebarScheduleProps> = {},
  identity: { accountId?: string; ownerId?: string | null } = {},
) {
  const props: SidebarScheduleProps = {
    standing: standing(),
    onPause: vi.fn(),
    onLoad: vi.fn(),
    onCreate: vi.fn(),
    onBot: vi.fn(),
    ...overrides,
  };
  const rendered = render(() => (
    <SidebarSchedule
      schedule={props}
      accountId={identity.accountId ?? "u1"}
      ownerId={identity.ownerId === undefined ? "u1" : identity.ownerId}
    />
  ));
  return { ...rendered, props };
}

function button(container: HTMLElement, name: string) {
  const found = [...container.querySelectorAll<HTMLButtonElement>("button")].find(
    (entry) => entry.getAttribute("aria-label") === name || entry.textContent?.trim() === name,
  );
  if (!found) throw new Error(`no button ${name}`);
  return found;
}

afterEach(() => {
  cleanup();
  flush(() => setLocale("en-US"));
});

describe("SidebarSchedule", () => {
  it("stays out of a Space with no Standing Work API", () => {
    const { container } = view({ standing: standing({ supported: false }) });
    expect(container.querySelector(".computer__schedule")).toBeNull();
  });

  it("offers only the two entries when the Bot has no schedules", () => {
    const { container, props } = view();
    expect(container.querySelector(".computer__schedule")?.textContent).toContain("Suggestions");
    const actions = [
      ...container.querySelectorAll<HTMLButtonElement>(".computer__schedule-action"),
    ];
    expect(actions.map((action) => action.textContent?.trim())).toEqual([
      "New scheduled task",
      "Manage memory",
    ]);
    // The title's plus appears only with rows, so the empty state keeps one
    // create control rather than the same one twice.
    expect(container.querySelector(".computer__schedule-add")).toBeNull();
    expect(container.textContent).not.toContain("No scheduled");
    fireEvent.click(actions[0] as HTMLButtonElement);
    expect(props.onCreate).toHaveBeenCalledTimes(1);
    fireEvent.click(actions[1] as HTMLButtonElement);
    expect(props.onBot).toHaveBeenCalledWith("memory");
  });

  it("keeps one create entry empty and shows loading while it waits", () => {
    const empty = view();
    fireEvent.click(button(empty.container, "New scheduled task"));
    expect(empty.props.onCreate).toHaveBeenCalledTimes(1);

    const loading = view({ standing: standing({ loaded: false, loading: true }) });
    expect(loading.container.querySelector(".computer__section")?.textContent).toBe(
      "Scheduled tasks",
    );
    expect(loading.container.querySelector("[role='status']")?.textContent).toContain("Loading");
    expect(loading.container.querySelector(".computer__schedule-list")).toBeNull();
  });

  it("names each schedule's next run and toggles it in place", () => {
    const first = work();
    const { container, props } = view({ standing: standing({ rows: [first] }) });
    expect(container.querySelector(".computer__section")?.textContent).toBe("Scheduled tasks");
    expect(container.querySelector(".computer__schedule-add")).toBeTruthy();
    expect(container.querySelector(".computer__schedule-name")?.textContent).toBe(
      "Collect interviews",
    );
    expect(container.querySelector(".computer__schedule-when")?.textContent).toBe(
      "Every Friday at 17:00",
    );
    expect(container.querySelector(".computer__schedule-next")?.textContent).toContain(
      "Dec 18, 2026",
    );

    const toggle = container.querySelector<HTMLInputElement>("input[role='switch']");
    if (!toggle) throw new Error("no pause switch");
    expect(toggle.checked).toBe(true);
    expect(toggle.getAttribute("aria-label")).toBe("Pause Collect interviews");
    fireEvent.click(toggle);
    expect(props.onPause).toHaveBeenCalledWith("w1", true);

    fireEvent.click(
      container.querySelector<HTMLButtonElement>(".computer__schedule-main") as HTMLButtonElement,
    );
    expect(props.onBot).toHaveBeenCalledWith("standing");
  });

  it("reads a paused or completed one-time schedule without offering a switch", () => {
    const paused = view({
      standing: standing({ rows: [work({ paused: true, next_due: null })] }),
    });
    expect(paused.container.querySelector(".computer__schedule-next")?.textContent).toBe("Paused");
    expect(paused.container.querySelector(".computer__schedule-next--paused")).toBeTruthy();
    const toggle = paused.container.querySelector<HTMLInputElement>("input[role='switch']");
    expect(toggle?.checked).toBe(false);

    const done = view({
      standing: standing({ rows: [work({ done: true, next_due: null })] }),
    });
    expect(done.container.querySelector(".computer__schedule-next")?.textContent).toBe("Completed");
    expect(done.container.querySelector("input[role='switch']")).toBeNull();
  });

  it("disables a switch it may not use or while another write is on its way", () => {
    const readOnly = view({
      standing: standing({ rows: [work({ can_manage: false })] }),
    });
    expect(
      readOnly.container.querySelector<HTMLInputElement>("input[role='switch']")?.disabled,
    ).toBe(true);

    const busy = view({ standing: standing({ rows: [work()], busy: "w1" }) });
    expect(busy.container.querySelector<HTMLInputElement>("input[role='switch']")?.disabled).toBe(
      true,
    );
  });

  it("reads an omitted can_manage as creator-or-owner, and explicit false as no", () => {
    const readOnly = view(
      {
        standing: standing({ rows: [work({ creator: "someone-else", can_manage: undefined })] }),
      },
      { accountId: "member", ownerId: "owner" },
    );
    expect(
      readOnly.container.querySelector<HTMLInputElement>("input[role='switch']")?.disabled,
    ).toBe(true);

    const creator = view(
      {
        standing: standing({ rows: [work({ creator: "someone-else", can_manage: undefined })] }),
      },
      { accountId: "someone-else", ownerId: "owner" },
    );
    expect(
      creator.container.querySelector<HTMLInputElement>("input[role='switch']")?.disabled,
    ).toBe(false);

    const owner = view(
      {
        standing: standing({ rows: [work({ creator: "someone-else", can_manage: undefined })] }),
      },
      { accountId: "owner", ownerId: "owner" },
    );
    expect(owner.container.querySelector<HTMLInputElement>("input[role='switch']")?.disabled).toBe(
      false,
    );

    // A row whose authority was revoked stays read-only even for its creator:
    // the Space's explicit no wins over the local owner/creator rule.
    const revoked = view(
      {
        standing: standing({
          rows: [work({ creator: "someone-else", can_manage: false })],
        }),
      },
      { accountId: "someone-else", ownerId: "owner" },
    );
    expect(
      revoked.container.querySelector<HTMLInputElement>("input[role='switch']")?.disabled,
    ).toBe(true);
  });

  it("shows a paused Space and retries a failed read without printing its error", () => {
    const paused = view({
      standing: standing({ spacePaused: true, rows: [work()] }),
    });
    expect(paused.container.textContent).toContain("An admin has paused all Automations");

    const failed = view({
      standing: standing({
        loaded: false,
        loading: false,
        error: "SQLSTATE 42P01 at standing_work_list",
      }),
    });
    expect(failed.container.textContent).toContain("Could not update scheduled tasks.");
    expect(failed.container.textContent).not.toContain("SQLSTATE");
    fireEvent.click(button(failed.container, "Try again"));
    expect(failed.props.onLoad).toHaveBeenCalledTimes(1);

    // A pause that failed keeps the rows on screen and says one plain sentence.
    const pauseFailed = view({
      standing: standing({
        rows: [work()],
        error: "standing_work_update failed",
      }),
    });
    expect(pauseFailed.container.querySelector(".computer__schedule-list")).toBeTruthy();
    expect(pauseFailed.container.textContent).toContain("Could not update scheduled tasks.");
    expect(pauseFailed.container.textContent).not.toContain("standing_work_update");
  });

  it("speaks in the personal voice when a personal Local Deployment pauses Automations", () => {
    const paused = view({
      soloLocal: true,
      standing: standing({ spacePaused: true, rows: [work()] }),
    });
    expect(paused.container.textContent).toContain("All Automations are paused.");
    expect(paused.container.textContent).not.toContain("An admin has paused all Automations");
  });

  it("uses the Space's workday calendar knowledge for a schedule hint", () => {
    const hint = (workday_calendar_known?: boolean) =>
      view({
        standing: standing({
          rows: [
            work({
              trigger: { kind: "schedule", workdays: { calendar: "CN", time: "07:30" } },
              time_zone: "Asia/Shanghai",
              next_due: "2028-01-03T07:30:00.000Z",
              ...(workday_calendar_known === undefined ? {} : { workday_calendar_known }),
            }),
          ],
        }),
      }).container.querySelector(".computer__schedule-hint")?.textContent ?? null;

    expect(hint(true)).toBeNull();
    expect(hint(undefined)).toContain("public-holiday table");
    expect(hint(false)).toContain("public-holiday table");
  });

  it("calls Automations 自动化 in Chinese", () => {
    setLocale("zh-CN");
    const rendered = view({
      soloLocal: true,
      standing: standing({ spacePaused: true, rows: [work()] }),
    });
    expect(rendered.container.textContent).toContain("自动化");
    expect(rendered.container.textContent).toContain("已暂停所有自动化");
    expect(rendered.container.textContent).not.toContain("定时任务");
    expect(
      rendered.container.querySelector(".computer__schedule-add")?.getAttribute("aria-label"),
    ).toBe("新建自动化");
  });
});
