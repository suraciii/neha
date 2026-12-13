// Space Usage & Limits: the bill's figures, the quota editing boundaries, and
// the confirmations that protect a removed limit. A Local Deployment keeps
// runtime but hides the compute price.
import { cleanup, fireEvent, render, waitFor, within } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type {
  Account,
  MemberQuotaMode,
  MemberUsageRow,
  SpaceQuotaGetResult,
  UsagePeriod,
  UsageSummaryResult,
} from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import type { SettingsReadStatus } from "../../model/store";
import SpaceUsageSection from "./SpaceUsageSection";

const owner: Account = { id: "u1", display_name: "Ada", is_admin: true, role: "owner" };

const emptyUsage = {
  uncached_input: 0,
  cache_read: 0,
  cache_write: 0,
  output: 0,
  reasoning: 0,
};

function summary(overrides: Partial<UsageSummaryResult> = {}): UsageSummaryResult {
  return {
    scope: "space",
    period: "month",
    total_cost_micro_usd: 1_000_000,
    model_cost_micro_usd: 600_000,
    compute_cost_micro_usd: 400_000,
    compute_seconds: 3_600,
    compute_sessions: 2,
    compute_rate_micro_usd_per_hour: 60_000,
    hosted_compute_paused: false,
    cache_savings_micro_usd: 0,
    usage: emptyUsage,
    run_count: 2,
    call_count: 2,
    unpriced_calls: 1,
    space_provided_cost_micro_usd: 1_000_000,
    space_owned_cost_micro_usd: 600_000,
    deployment_cost_micro_usd: 0,
    personal_cost_micro_usd: 0,
    daily: [],
    by_model: [
      {
        provider_scope: "space",
        provider_name: "Space",
        model_name: "Chat",
        calls: 2,
        usage: emptyUsage,
        cost_micro_usd: 600_000,
        cache_savings_micro_usd: 0,
        unpriced_calls: 1,
      },
    ],
    by_bot: [],
    by_origin: [],
    by_computer: [
      {
        computer_name: "Default Computer",
        is_default: true,
        deleted: false,
        owner_name: "Linus",
        owner_user_id: "u3",
        sessions: 2,
        seconds: 3_600,
        cost_micro_usd: 400_000,
      },
      {
        computer_name: "Build",
        is_default: false,
        deleted: false,
        owner_user_id: "u2",
        sessions: 1,
        seconds: 600,
        cost_micro_usd: 100_000,
      },
      {
        computer_name: "Old",
        is_default: false,
        deleted: true,
        sessions: 1,
        seconds: 600,
        cost_micro_usd: 100_000,
      },
    ] as unknown as UsageSummaryResult["by_computer"],
    by_member: [
      {
        user_id: "u1",
        display_name: "Ada",
        role: "owner",
        month_spent_micro_usd: 1_000_000,
        period_spent_micro_usd: 1_000_000,
        space_cost_micro_usd: 600_000,
        deployment_cost_micro_usd: 400_000,
        compute_cost_micro_usd: 400_000,
        compute_seconds: 3_600,
        compute_sessions: 2,
        usage: emptyUsage,
        calls: 2,
        unpriced_calls: 1,
        mode: "unlimited",
        effective_limit_micro_usd: undefined,
        exhausted: false,
      },
    ],
    ...overrides,
  };
}

function quotaMember(overrides: Partial<MemberUsageRow> = {}): MemberUsageRow {
  return {
    user_id: "u1",
    display_name: "Ada",
    role: "owner",
    month_spent_micro_usd: 1_000_000,
    period_spent_micro_usd: 1_000_000,
    space_cost_micro_usd: 600_000,
    deployment_cost_micro_usd: 400_000,
    compute_cost_micro_usd: 400_000,
    compute_seconds: 3_600,
    compute_sessions: 2,
    usage: emptyUsage,
    calls: 2,
    unpriced_calls: 1,
    mode: "default",
    effective_limit_micro_usd: 25_000_000,
    exhausted: false,
    ...overrides,
  } as MemberUsageRow;
}

function quota(overrides: Partial<SpaceQuotaGetResult> = {}): SpaceQuotaGetResult {
  return {
    month_key: "2026-12",
    resets_at: "2027-01-01T00:00:00Z",
    default_monthly_limit_micro_usd: 25_000_000,
    members: [quotaMember()],
    unpriced_space_models: [],
    deployment_credit: {
      granted_micro_usd: 100_000_000,
      spent_micro_usd: 12_500_000,
      compute_spent_micro_usd: 2_500_000,
      model_spent_micro_usd: 10_000_000,
      remaining_micro_usd: 87_500_000,
      suspended: false,
      global_paused: false,
      low_credit: false,
      exhausted: false,
    },
    ...overrides,
  };
}

function renderSection(
  options: {
    account?: Account;
    period?: UsagePeriod;
    summary?: UsageSummaryResult | null;
    summaryStatus?: SettingsReadStatus;
    quota?: SpaceQuotaGetResult | null;
    quotaStatus?: SettingsReadStatus;
    isLocalDeployment?: boolean;
    computeSupported?: boolean;
    onRefresh?: () => Promise<void>;
    onSetDefaultLimit?: (limitMicroUsd: number | null) => Promise<boolean>;
    onSetMemberLimit?: (
      userId: string,
      mode: MemberQuotaMode,
      limitMicroUsd: number | null,
    ) => Promise<boolean>;
  } = {},
) {
  return render(() => (
    <SpaceUsageSection
      shown
      account={options.account ?? owner}
      period={options.period ?? "month"}
      summary={options.summary === undefined ? summary() : options.summary}
      summaryStatus={options.summaryStatus ?? "ready"}
      quota={options.quota === undefined ? quota() : options.quota}
      quotaStatus={options.quotaStatus ?? "ready"}
      computeSupported={options.computeSupported ?? true}
      isLocalDeployment={options.isLocalDeployment}
      busy={false}
      onPeriod={async () => {}}
      onRefresh={options.onRefresh ?? (async () => {})}
      onSetDefaultLimit={options.onSetDefaultLimit ?? (async () => true)}
      onSetMemberLimit={options.onSetMemberLimit ?? (async () => true)}
      onOpenModels={() => {}}
    />
  ));
}

function memberRow(view: ReturnType<typeof renderSection>): HTMLTableRowElement {
  const row = [
    ...view.container.querySelectorAll<HTMLTableRowElement>(
      ".space-usage__table--members tbody tr",
    ),
  ].find((candidate) => candidate.textContent?.includes("Ada"));
  if (!row) throw new Error("missing member row");
  return row;
}

function click(element: Element) {
  flush(() => fireEvent.click(element));
}

function typeText(element: HTMLElement, value: string) {
  flush(() => fireEvent.input(element, { target: { value } }));
}

function choose(element: HTMLElement, value: string) {
  flush(() => fireEvent.change(element, { target: { value } }));
}

beforeEach(() => setLocale("en-US"));

afterEach(() => cleanup());

describe("SpaceUsageSection Space Computers", () => {
  it("names each Computer's owner and falls back to the Member list or id", () => {
    const view = renderSection();
    expect(view.getByRole("columnheader", { name: "Owner" })).toBeTruthy();
    const rows = [...view.container.querySelectorAll<HTMLTableRowElement>("tbody tr")];
    const defaultRow = rows.find((row) => row.textContent?.includes("Default Computer"));
    const buildRow = rows.find((row) => row.textContent?.includes("Build"));
    const deletedRow = rows.find((row) => row.textContent?.includes("Old (deleted)"));
    expect(defaultRow?.textContent).toContain("Linus");
    expect(buildRow?.textContent).toContain("u2");
    expect(deletedRow?.textContent).toContain("—");
  });

  it("marks an unpriced Member month total with the same coverage suffix as Personal Usage", () => {
    const view = renderSection();
    const row = memberRow(view);
    const cells = [...row.querySelectorAll("td")].map((cell) => cell.textContent?.trim());
    expect(cells).toContain("$1.00+");
    // The unpriced call count sits beside the total, not only behind the "+".
    expect(view.getByText("Unpriced calls: 1")).toBeTruthy();
    // The split by source keeps the unpriced mark too, so $0.60 never reads as
    // fully priced.
    expect(view.container.textContent).toContain("$0.60+");
  });

  it("marks unpriced by-Model rows and the Model split instead of $0.00", () => {
    const view = renderSection({
      summary: summary({
        total_cost_micro_usd: 0,
        model_cost_micro_usd: 0,
        compute_cost_micro_usd: 0,
        compute_seconds: 0,
        compute_sessions: 0,
        space_owned_cost_micro_usd: 0,
        deployment_cost_micro_usd: 0,
        call_count: 2,
        unpriced_calls: 2,
        by_model: [
          {
            provider_scope: "space",
            provider_name: "Space",
            model_name: "Unpriced Model",
            calls: 2,
            usage: emptyUsage,
            cost_micro_usd: 0,
            cache_savings_micro_usd: 0,
            unpriced_calls: 2,
          },
        ],
      }),
    });
    const row = [...view.container.querySelectorAll<HTMLTableRowElement>("tbody tr")].find(
      (known) => known.textContent?.includes("Unpriced Model"),
    );
    if (!row) throw new Error("missing by-Model row");
    expect(row.textContent).toContain("Unknown");
    expect(row.textContent).toContain("2 unpriced");
    expect(row.textContent).not.toContain("$0.00");
    expect(view.container.textContent).toContain("Deployment Models $0.00 · Space Models Unknown");
  });

  it("hides the compute price in a Local Deployment but keeps the runtime", () => {
    const view = renderSection({ isLocalDeployment: true });
    const computer = view.getByText("Build").closest("table");
    expect(computer?.querySelector("thead")?.textContent).not.toContain("Cost");
    expect(view.container.textContent).toContain("1h");
    expect(view.container.textContent).not.toContain("Hosted Computers $0.40");
    const cells = [...memberRow(view).querySelectorAll("td")].map((cell) =>
      cell.textContent?.trim(),
    );
    expect(cells.some((cell) => cell?.includes("$0.40"))).toBe(false);
  });

  it("marks the no-Compute cost split instead of $0.00 when pricing is missing", () => {
    const view = renderSection({
      computeSupported: false,
      summary: summary({
        total_cost_micro_usd: 0,
        model_cost_micro_usd: 0,
        compute_cost_micro_usd: 0,
        compute_seconds: 0,
        compute_sessions: 0,
        space_owned_cost_micro_usd: 0,
        deployment_cost_micro_usd: 0,
        call_count: 3,
        unpriced_calls: 3,
        by_model: [
          {
            provider_scope: "space",
            provider_name: "Space",
            model_name: "Unpriced",
            calls: 3,
            usage: emptyUsage,
            cost_micro_usd: 0,
            cache_savings_micro_usd: 0,
            unpriced_calls: 3,
          },
        ],
        by_computer: [],
      }),
    });
    expect(view.container.textContent).toContain("Deployment $0.00 · Space Unknown");
  });
});

describe("SpaceUsageSection period reads", () => {
  it("keeps former members' costs readable when the quota read fails", () => {
    const view = renderSection({
      period: "all",
      summary: summary({
        period: "all",
        by_member: [quotaMember({ display_name: "Former member" })],
      }),
      quota: null,
      quotaStatus: "error",
    });
    const entry = view.getByText("Former member").parentElement;
    expect(entry?.textContent).toContain("$0.60+");
    expect(entry?.textContent).toContain("$0.40");
    expect(entry?.textContent).toContain("1h");
    expect(entry?.textContent).toContain("$1.00+");
    expect(entry?.querySelector("button")).toBeNull();
  });

  it("never shows another period's summary under the chosen period", () => {
    const stale = summary({
      total_cost_micro_usd: 7_770_000,
      model_cost_micro_usd: 7_770_000,
      compute_cost_micro_usd: 0,
      compute_seconds: 0,
      compute_sessions: 0,
      deployment_cost_micro_usd: 7_770_000,
      space_owned_cost_micro_usd: 0,
      call_count: 1,
      unpriced_calls: 0,
      by_computer: [],
      by_member: [],
    });
    // A ready-but-mismatched answer still came from the previous period; the
    // component must show a pending read, not lend those figures to "Last 7 days".
    const view = renderSection({ period: "days7", summary: stale, summaryStatus: "ready" });
    expect(view.queryByText("$7.77")).toBeNull();
    expect(view.getByText("Loading…")).toBeTruthy();
    expect(view.container.textContent).toContain("$25.00");
  });

  it("offers one explicit retry when the period read failed", async () => {
    const onRefresh = vi.fn(async () => {});
    const view = renderSection({
      summary: null,
      summaryStatus: "error",
      onRefresh,
    });
    expect(view.getByText("Usage for this period couldn't be read.")).toBeTruthy();
    click(view.getByRole("button", { name: "Try again" }));
    await Promise.resolve();
    expect(onRefresh).toHaveBeenCalledTimes(1);
  });
});

describe("SpaceUsageSection quota reads and edits", () => {
  it("keeps limit editing off and offers a retry when the quota read failed", () => {
    // Keep the last successful quota around to prove a failed refresh shows no
    // confirmed figures and no editor, rather than silently reusing the old cap.
    const view = renderSection({ summaryStatus: "ready", quota: quota(), quotaStatus: "error" });
    expect(
      view.getByText("Member limits couldn't be read. Editing stays off until they load."),
    ).toBeTruthy();
    expect(view.queryByRole("button", { name: "Edit" })).toBeNull();
    expect(view.queryByText("Unlimited")).toBeNull();
    expect(view.queryByText("$25.00")).toBeNull();
    expect(view.getByRole("button", { name: "Try again" })).toBeTruthy();
  });

  it("does not offer an editor while the quota read is loading", () => {
    const view = renderSection({ quota: quota(), quotaStatus: "loading" });
    expect(view.queryByRole("button", { name: "Edit" })).toBeNull();
    expect(view.queryByText("$25.00")).toBeNull();
  });

  it("shows the quota's credit balance without a usage summary", () => {
    // The quota read and the period read fail independently: the balance is
    // confirmed by the quota, so an idle/period-error summary must not hide it.
    const view = renderSection({ summary: null, summaryStatus: "idle", quota: quota() });
    expect(view.getByText("Deployment credit balance")).toBeTruthy();
    expect(view.getByText(/\$87\.50/)).toBeTruthy();
    // Limits still come from the same successful quota read.
    expect(view.getAllByText("$25.00").length).toBeGreaterThan(0);
  });

  it("rejects an empty default limit, saves 0 explicitly, and keeps full USD precision", async () => {
    const onSetDefaultLimit = vi.fn(async () => true);
    const view = renderSection({ onSetDefaultLimit });
    click(view.getByRole("button", { name: "Edit" }));
    const input = view.getByLabelText<HTMLInputElement>("Monthly limit (USD)");

    typeText(input, "");
    click(view.getByRole("button", { name: "Save limit" }));
    await Promise.resolve();
    flush();
    expect(onSetDefaultLimit).not.toHaveBeenCalled();
    expect(
      view.getByText("Enter an amount. To remove a limit, choose Set unlimited."),
    ).toBeTruthy();
    expect(input.value).toBe("");

    typeText(input, "0");
    click(view.getByRole("button", { name: "Save limit" }));
    await Promise.resolve();
    flush();
    expect(onSetDefaultLimit).toHaveBeenCalledWith(0);

    click(view.getByRole("button", { name: "Edit" }));
    const precise = view.getByLabelText<HTMLInputElement>("Monthly limit (USD)");
    typeText(precise, "1.234567");
    click(view.getByRole("button", { name: "Save limit" }));
    await Promise.resolve();
    flush();
    expect(onSetDefaultLimit).toHaveBeenLastCalledWith(1_234_567);
  });

  it("requires confirmation listing affected Members before removing the default limit", async () => {
    const onSetDefaultLimit = vi.fn(async () => true);
    const view = renderSection({ onSetDefaultLimit });
    click(view.getByRole("button", { name: "Edit" }));
    click(view.getByRole("button", { name: "Set unlimited" }));
    expect(onSetDefaultLimit).not.toHaveBeenCalled();
    expect(view.container.textContent).toContain(
      "This removes the monthly limit for Ada. They and future Members will no longer have a default cap.",
    );
    click(view.getByRole("button", { name: "Confirm unlimited" }));
    await Promise.resolve();
    flush();
    expect(onSetDefaultLimit).toHaveBeenCalledWith(null);
  });

  it("keeps a failed draft and tells the User it is still there", async () => {
    const onSetDefaultLimit = vi.fn(async () => false);
    const view = renderSection({ onSetDefaultLimit });
    click(view.getByRole("button", { name: "Edit" }));
    const input = view.getByLabelText<HTMLInputElement>("Monthly limit (USD)");
    typeText(input, "12.34");
    click(view.getByRole("button", { name: "Save limit" }));
    await Promise.resolve();
    flush();
    expect(onSetDefaultLimit).toHaveBeenCalledWith(12_340_000);
    expect(view.getByLabelText<HTMLInputElement>("Monthly limit (USD)").value).toBe("12.34");
    expect(
      view.getByText("Couldn't save the limit. Your changes are still here; try again."),
    ).toBeTruthy();
  });

  it("shows a zero custom Member limit as $0.00, not unlimited", () => {
    const view = renderSection({
      quota: quota({
        members: [quotaMember({ mode: "custom", effective_limit_micro_usd: 0 })],
      }),
    });
    const row = memberRow(view);
    expect(row.textContent).toContain("$0.00");
    expect(row.textContent).toContain("Custom");
    expect(row.textContent).not.toContain("Unlimited");
    expect(row.querySelector("button")).not.toBeNull();
  });

  it("confirms before a Member's limit becomes unlimited", async () => {
    const onSetMemberLimit = vi.fn(async () => true).mockResolvedValueOnce(false);
    const view = renderSection({ onSetMemberLimit });
    const row = memberRow(view);
    click(within(row).getByRole("button", { name: "Edit Ada's monthly limit" }));
    const mode = row.querySelector<HTMLSelectElement>('[name="member_quota_mode_u1"]');
    if (!mode) throw new Error("missing member mode");
    choose(mode, "unlimited");
    click(within(row).getByRole("button", { name: "Save" }));
    expect(onSetMemberLimit).not.toHaveBeenCalled();
    expect(view.container.textContent).toContain(
      "Remove Ada's monthly limit? This Member will no longer have a spending cap.",
    );
    click(view.getByRole("button", { name: "Confirm unlimited" }));
    await Promise.resolve();
    flush();
    expect(onSetMemberLimit).toHaveBeenCalledWith("u1", "unlimited", null);
    expect(view.getByRole("alert")).toBeTruthy();
    await waitFor(() =>
      expect(
        (view.getByRole("button", { name: "Confirm unlimited" }) as HTMLButtonElement).disabled,
      ).toBe(false),
    );
    click(view.getByRole("button", { name: "Confirm unlimited" }));
    await waitFor(() =>
      expect(view.queryByRole("button", { name: "Confirm unlimited" })).toBeNull(),
    );
    expect(onSetMemberLimit).toHaveBeenCalledTimes(2);
    expect(view.queryByRole("alert")).toBeNull();
  });

  it("saves a custom Member amount, including 0 as a real allowance", async () => {
    const onSetMemberLimit = vi.fn(async () => true);
    const view = renderSection({
      quota: quota({
        members: [quotaMember({ mode: "custom", effective_limit_micro_usd: 0 })],
      }),
      onSetMemberLimit,
    });
    const row = memberRow(view);
    click(within(row).getByRole("button", { name: "Edit Ada's monthly limit" }));
    const input = row.querySelector<HTMLInputElement>('[name="member_quota_usd_u1"]');
    if (!input) throw new Error("missing member amount");
    expect(input.value).toBe("0");
    click(within(row).getByRole("button", { name: "Save" }));
    await Promise.resolve();
    flush();
    expect(onSetMemberLimit).toHaveBeenCalledWith("u1", "custom", 0);
  });
});
