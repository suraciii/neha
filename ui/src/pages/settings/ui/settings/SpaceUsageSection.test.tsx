// Space Usage & Limits: the Space bill, who or what it belongs to, the
// privacy-safe former-Member total, and the quota editing boundaries that keep
// a removed limit confirmed.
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
  web_search_requests: 0,
};

type FormerMemberRow = MemberUsageRow & { former?: boolean };

function member(overrides: Partial<FormerMemberRow> = {}): FormerMemberRow {
  return {
    user_id: "u1",
    display_name: "Ada",
    role: "owner",
    month_spent_micro_usd: 1_000_000,
    period_spent_micro_usd: 1_000_000,
    space_cost_micro_usd: 600_000,
    deployment_cost_micro_usd: 0,
    compute_cost_micro_usd: 400_000,
    compute_seconds: 3_600,
    compute_sessions: 2,
    usage: emptyUsage,
    calls: 2,
    unpriced_calls: 1,
    ...overrides,
  } as FormerMemberRow;
}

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
    by_member: [member()],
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
    deployment_cost_micro_usd: 0,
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
    members: [
      quotaMember({ mode: "unlimited", effective_limit_micro_usd: undefined }),
      quotaMember({
        user_id: "u3",
        display_name: "Linus",
        role: "member",
        month_spent_micro_usd: 0,
        period_spent_micro_usd: 0,
        space_cost_micro_usd: 0,
        compute_cost_micro_usd: 0,
        compute_seconds: 0,
        compute_sessions: 0,
        calls: 0,
        unpriced_calls: 0,
        mode: "default",
      }),
    ],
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
    onOpenModels?: () => void;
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
      onOpenModels={options.onOpenModels ?? (() => {})}
    />
  ));
}

function ledgerRows(view: ReturnType<typeof renderSection>): HTMLElement[] {
  return Array.from(
    view.container.querySelectorAll<HTMLElement>(".usage-ledger__item, .space-usage__member-item"),
  );
}

function ledgerRow(view: ReturnType<typeof renderSection>, name: string): HTMLElement {
  const row = ledgerRows(view).find((element) =>
    element
      .querySelector(".usage-ledger__name, .space-usage__member-name")
      ?.textContent?.includes(name),
  );
  if (!row) throw new Error(`missing usage row: ${name}`);
  return row;
}

function openLedgerRow(view: ReturnType<typeof renderSection>, name: string) {
  const row = ledgerRow(view, name);
  const disclosure = row.querySelector("summary");
  if (!disclosure) throw new Error(`row is not expandable: ${name}`);
  flush(() => fireEvent.click(disclosure));
  return row;
}

function memberTableRow(view: ReturnType<typeof renderSection>, name: string): HTMLElement {
  const row = [...view.container.querySelectorAll<HTMLElement>(".space-usage__member-item")].find(
    (candidate) =>
      candidate.querySelector(".space-usage__member-name")?.textContent?.includes(name),
  );
  if (!row) throw new Error(`missing quota row: ${name}`);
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

describe("SpaceUsageSection bill", () => {
  it("leads with the Space total, sources, and the By member reading", () => {
    const view = renderSection();
    expect(view.container.querySelector(".usage-bill__value")?.textContent).toBe("$1.00+");
    const sources = view.container.querySelector(".usage-bill__sources")?.textContent;
    expect(sources).toContain("Space models $0.60+");
    expect(sources).toContain("Hosted Computers $0.40");
    expect(view.getByText("Personal models are not included.")).toBeTruthy();
    expect(view.getByRole("button", { name: "By member" }).getAttribute("aria-pressed")).toBe(
      "true",
    );

    const ada = ledgerRow(view, "Ada");
    expect(
      ada.querySelector(".usage-ledger__amount, .space-usage__member-amount")?.textContent,
    ).toBe("$1.00+");
    expect(ada.textContent).toContain("You");
    expect(ada.textContent).toContain("Owner");
    const linus = ledgerRow(view, "Linus");
    // Linus is in the roster but has no period summary row: unknown, not $0.00.
    expect(
      linus.querySelector(".usage-ledger__amount, .space-usage__member-amount")?.textContent,
    ).toBe("—");
  });

  it("keeps a Member's month, calls, split, and token counters in the row detail", () => {
    const view = renderSection({
      summary: summary({
        by_member: [
          member({
            usage: {
              uncached_input: 1_000,
              cache_read: 0,
              cache_write: 0,
              output: 2_000,
              reasoning: 0,
              web_search_requests: 0,
            },
          }),
        ],
      }),
    });
    expect(
      view.container.querySelector<HTMLDetailsElement>(".space-usage__member-details")?.open,
    ).toBe(false);
    const row = openLedgerRow(view, "Ada");
    expect(row.textContent).toContain("Month spend");
    expect(row.textContent).toContain("$1.00+");
    expect(row.textContent).toContain("Calls");
    expect(row.textContent).toContain("Models");
    expect(row.textContent).toContain("$0.60+");
    expect(row.textContent).toContain("Computers");
    expect(row.textContent).toContain("$0.40 · 1h");
    expect(row.textContent).toContain("Uncached input");
    expect(row.textContent).toContain("1,000 tokens");
  });

  it("folds only server-marked former Members into one privacy-safe total", () => {
    const view = renderSection({
      summary: summary({
        by_member: [
          member(),
          member({
            user_id: "u8",
            display_name: "Former One",
            role: "member",
            period_spent_micro_usd: 2_000_000,
            space_cost_micro_usd: 2_000_000,
            compute_cost_micro_usd: 0,
            compute_seconds: 0,
            calls: 2,
            unpriced_calls: 0,
            former: true,
          }),
          member({
            user_id: "u9",
            display_name: "Former Two",
            role: "member",
            period_spent_micro_usd: 3_000_000,
            space_cost_micro_usd: 3_000_000,
            compute_cost_micro_usd: 0,
            compute_seconds: 0,
            calls: 3,
            unpriced_calls: 0,
            former: true,
          }),
        ],
      }),
    });
    const former = ledgerRow(view, "Former members");
    expect(
      former.querySelector(".usage-ledger__amount, .space-usage__member-amount")?.textContent,
    ).toBe("$5.00");
    expect(former.textContent).toContain("2 members");
    expect(former.classList.contains("space-usage__member-item--muted")).toBe(true);
    expect(view.container.textContent).not.toContain("Former One");
    expect(view.container.textContent).not.toContain("Former Two");
  });

  it("keeps named Member costs when the quota read fails and does not guess", () => {
    const view = renderSection({
      quota: null,
      quotaStatus: "error",
      summary: summary({
        by_member: [
          member(),
          member({
            user_id: "u8",
            display_name: "Past person",
            role: "member",
            period_spent_micro_usd: 2_000_000,
            space_cost_micro_usd: 2_000_000,
            compute_cost_micro_usd: 0,
            compute_seconds: 0,
            calls: 2,
            unpriced_calls: 0,
          }),
        ],
      }),
    });
    expect(ledgerRow(view, "Past person")).toBeTruthy();
    expect(ledgerRow(view, "Ada")).toBeTruthy();
    expect(view.queryByText("Former members")).toBeNull();
    expect(
      view.getByText("Member limits couldn't be read. Editing stays off until they load."),
    ).toBeTruthy();
    expect(view.queryByRole("button", { name: "Edit" })).toBeNull();
  });

  it("keeps a roster-lagging Member named instead of folding them into former", () => {
    const view = renderSection({
      summary: summary({
        by_member: [
          member(),
          member({
            user_id: "u8",
            display_name: "New Member",
            role: "member",
            period_spent_micro_usd: 2_000_000,
            space_cost_micro_usd: 2_000_000,
            compute_cost_micro_usd: 0,
            compute_seconds: 0,
            calls: 2,
            unpriced_calls: 0,
          }),
        ],
      }),
    });
    expect(ledgerRow(view, "New Member")).toBeTruthy();
    expect(view.queryByText("Former members")).toBeNull();
  });

  it("leaves a departed Member out of the editable limit table", () => {
    const view = renderSection({
      summary: summary({
        by_member: [
          member(),
          member({
            user_id: "u8",
            display_name: "Former Member",
            role: "member",
            period_spent_micro_usd: 2_000_000,
            space_cost_micro_usd: 2_000_000,
            compute_cost_micro_usd: 0,
            compute_seconds: 0,
            calls: 2,
            unpriced_calls: 0,
            former: true,
          }),
        ],
      }),
      quota: quota({
        members: [
          quotaMember({ mode: "unlimited", effective_limit_micro_usd: undefined }),
          quotaMember({
            user_id: "u3",
            display_name: "Linus",
            role: "member",
            mode: "default",
          }),
          // The old server may still include a departed Member here without a
          // marker; the period summary's authoritative flag removes the row.
          quotaMember({
            user_id: "u8",
            display_name: "Former Member",
            role: "member",
            mode: "custom",
            effective_limit_micro_usd: 1_000_000,
          }),
        ],
      }),
    });
    const rows = [...view.container.querySelectorAll<HTMLElement>(".space-usage__member-item")];
    expect(rows.some((row) => row.textContent?.includes("Former Member"))).toBe(false);
    expect(rows.some((row) => row.textContent?.includes("Linus"))).toBe(true);
    // The ledger still folds the departed spend into one name-free total.
    expect(ledgerRow(view, "Former members").textContent).not.toContain("Former Member");
    expect(view.queryByRole("button", { name: "Edit Former Member's monthly limit" })).toBeNull();
  });

  it("reads a Local Deployment with only Computer runtime as runtime on bill and members", () => {
    const view = renderSection({
      isLocalDeployment: true,
      summary: summary({
        total_cost_micro_usd: 0,
        model_cost_micro_usd: 0,
        compute_cost_micro_usd: 0,
        compute_seconds: 3_600,
        compute_sessions: 2,
        call_count: 0,
        run_count: 0,
        unpriced_calls: 0,
        by_model: [],
        by_computer: [
          {
            computer_name: "Default Computer",
            is_default: true,
            deleted: false,
            owner_name: "Ada",
            owner_user_id: "u1",
            sessions: 2,
            seconds: 3_600,
            cost_micro_usd: 0,
          },
        ] as unknown as UsageSummaryResult["by_computer"],
        by_member: [
          member({
            month_spent_micro_usd: 0,
            period_spent_micro_usd: 0,
            space_cost_micro_usd: 0,
            deployment_cost_micro_usd: 0,
            compute_cost_micro_usd: 0,
            compute_seconds: 1_800,
            calls: 0,
            unpriced_calls: 0,
          }),
          member({
            user_id: "old",
            former: true,
            period_spent_micro_usd: 0,
            compute_seconds: 1_800,
            calls: 0,
            unpriced_calls: 0,
          }),
        ],
      }),
    });
    expect(view.container.querySelector(".usage-bill__label")?.textContent).toBe("Hosted Compute");
    expect(view.container.querySelector(".usage-bill__value")?.textContent).toBe("1h");
    expect(view.container.querySelector(".usage-bill__sources")?.textContent).toContain(
      "Hosted Computers 1h",
    );
    for (const name of ["Ada", "Former members"]) {
      expect(
        ledgerRow(view, name).querySelector(".usage-ledger__amount, .space-usage__member-amount")
          ?.textContent,
      ).toBe("30m");
    }

    click(view.getByRole("button", { name: "Hosted Computers" }));
    expect(
      ledgerRow(view, "Default Computer").querySelector(
        ".usage-ledger__amount, .space-usage__member-amount",
      )?.textContent,
    ).toBe("1h");
  });

  it("marks unpriced Models and amounts instead of claiming $0.00", () => {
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
        by_computer: [],
        by_member: [],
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
    expect(view.container.querySelector(".usage-bill__value")?.textContent).toBe("Unknown");
    expect(view.container.querySelector(".usage-bill__sources")?.textContent).toContain(
      "Space models Unknown",
    );
    click(view.getByRole("button", { name: "By Model" }));
    const row = ledgerRow(view, "Unpriced Model");
    expect(row.textContent).toContain("Unknown");
    expect(row.textContent).not.toContain("$0.00");
    expect(openLedgerRow(view, "Unpriced Model").textContent).toContain("Unpriced calls");
  });

  it("opens a compute-only empty member list on the Model or Computer view", () => {
    const view = renderSection({
      summary: summary({ by_member: [] }),
      quota: quota({ members: [] }),
    });
    expect(view.getByRole("button", { name: "By Model" }).getAttribute("aria-pressed")).toBe(
      "true",
    );
    expect(ledgerRow(view, "Chat")).toBeTruthy();
    click(view.getByRole("button", { name: "Hosted Computers" }));
    expect(ledgerRow(view, "Default Computer").textContent).toContain("$0.40");
    expect(ledgerRow(view, "Default Computer").textContent).toContain("Linus");
    expect(ledgerRow(view, "Build").textContent).toContain("—");
    expect(ledgerRow(view, "Old (deleted)")).toBeTruthy();
  });

  it("hides the Compute price in a Local Deployment but keeps the runtime", () => {
    const view = renderSection({
      isLocalDeployment: true,
      summary: summary({
        total_cost_micro_usd: 600_000,
        compute_cost_micro_usd: 0,
        compute_seconds: 3_600,
        by_computer: [
          {
            computer_name: "Build",
            is_default: false,
            deleted: false,
            sessions: 1,
            seconds: 600,
            cost_micro_usd: 0,
          },
        ] as unknown as UsageSummaryResult["by_computer"],
        by_member: [
          member({
            period_spent_micro_usd: 600_000,
            compute_cost_micro_usd: 0,
            calls: 2,
            unpriced_calls: 0,
          }),
        ],
      }),
    });
    expect(view.container.textContent).not.toContain("Hosted Computers $");
    const memberRow = openLedgerRow(view, "Ada");
    expect(memberRow.textContent).toContain("Computers");
    expect(memberRow.textContent).toContain("1h");
    expect(memberRow.textContent).not.toContain("$0.00 · 1h");

    click(view.getByRole("button", { name: "Hosted Computers" }));
    expect(
      ledgerRow(view, "Build").querySelector(".usage-ledger__amount, .space-usage__member-amount")
        ?.textContent,
    ).toBe("10m");
  });
});

describe("SpaceUsageSection reads", () => {
  it("keeps last period's figures out of a pending read and offers one retry", async () => {
    const stale = summary({ period: "month" });
    const view = renderSection({ period: "days7", summary: stale, summaryStatus: "ready" });
    expect(view.queryByText("$1.00+")).toBeNull();
    expect(view.getByText("Loading…")).toBeTruthy();
    expect(view.container.textContent).toContain("$25.00");
    expect(ledgerRow(view, "Ada").querySelector(".space-usage__member-amount")?.textContent).toBe(
      "—",
    );

    cleanup();
    const onRefresh = vi.fn(async () => {});
    const failed = renderSection({
      summary: null,
      summaryStatus: "error",
      onRefresh,
    });
    expect(failed.getByText("Usage for this period couldn't be read.")).toBeTruthy();
    expect(ledgerRow(failed, "Ada").querySelector(".space-usage__member-amount")?.textContent).toBe(
      "—",
    );
    click(failed.getByRole("button", { name: "Try again" }));
    await Promise.resolve();
    expect(onRefresh).toHaveBeenCalledTimes(1);
  });

  it("shows the credit balance and limits without a period summary", () => {
    const view = renderSection({ summary: null, summaryStatus: "idle" });
    expect(view.getByText("Deployment credit balance")).toBeTruthy();
    expect(view.getByText(/\$87\.50/)).toBeTruthy();
    expect(view.getAllByText("$25.00").length).toBeGreaterThan(0);
    // Unknown spend is never presented as a real zero.
    expect(ledgerRow(view, "Ada").querySelector(".space-usage__member-amount")?.textContent).toBe(
      "—",
    );
  });

  it("offers the configured Operator credit link only while the balance needs attention", () => {
    const credit = {
      granted_micro_usd: 100_000_000,
      spent_micro_usd: 90_000_000,
      compute_spent_micro_usd: 0,
      model_spent_micro_usd: 90_000_000,
      remaining_micro_usd: 10_000_000,
      suspended: false,
      global_paused: false,
      low_credit: true,
      exhausted: false,
      billing_support_url: "https://example.com/credits",
    };
    const low = renderSection({
      quota: quota({ deployment_credit: credit }),
    });
    const link = low.container.querySelector<HTMLAnchorElement>(".space-usage__credit a");
    expect(link?.textContent).toBe("Request more credit");
    expect(link?.getAttribute("href")).toBe("https://example.com/credits");
    expect(link?.getAttribute("target")).toBe("_blank");
    expect(link?.getAttribute("rel")).toBe("noopener noreferrer");
    cleanup();

    const healthy = renderSection({
      quota: quota({
        deployment_credit: {
          ...credit,
          spent_micro_usd: 12_500_000,
          model_spent_micro_usd: 10_000_000,
          remaining_micro_usd: 87_500_000,
          low_credit: false,
        },
      }),
    });
    expect(healthy.container.querySelector(".space-usage__credit a")).toBeNull();
    cleanup();

    const unconfigured = renderSection({
      quota: quota({
        deployment_credit: {
          ...credit,
          spent_micro_usd: 100_000_000,
          model_spent_micro_usd: 100_000_000,
          remaining_micro_usd: 0,
          low_credit: false,
          exhausted: true,
          billing_support_url: undefined,
        },
      }),
    });
    expect(unconfigured.container.querySelector(".space-usage__credit a")).toBeNull();
    cleanup();

    const paused = renderSection({
      quota: quota({
        deployment_credit: {
          ...credit,
          exhausted: true,
          global_paused: true,
        },
      }),
    });
    expect(paused.container.querySelector(".space-usage__credit a")?.textContent).toBe(
      "Contact Operator",
    );
  });

  it("warns about unpriced Models and opens Models from the warning banner", () => {
    const onOpenModels = vi.fn();
    const view = renderSection({
      quota: quota({
        unpriced_space_models: [
          {
            model_id: "m1",
            provider_id: "p1",
            provider_name: "OpenAI",
            model_name: "GPT",
          },
        ],
      }),
      onOpenModels,
    });
    const warning = view.container.querySelector<HTMLElement>(".space-usage__warning");
    expect(warning?.classList.contains("banner--warning")).toBe(true);
    expect(warning?.textContent).toContain("Unpriced Space models: 1.");
    fireEvent.click(within(warning as HTMLElement).getByRole("button", { name: "Set prices" }));
    expect(onOpenModels).toHaveBeenCalledOnce();
  });

  it("keeps a same-period bill after a failed retry but not another period's", () => {
    const refreshing = renderSection({ summary: summary(), summaryStatus: "loading" });
    expect(refreshing.container.querySelector(".usage-bill__value")?.textContent).toBe("$1.00+");
    cleanup();
    const view = renderSection({ summary: summary(), summaryStatus: "error" });
    expect(view.container.querySelector(".usage-bill__value")?.textContent).toBe("$1.00+");
    expect(view.getByText("Usage for this period couldn't be read.")).toBeTruthy();
    expect(view.getByRole("button", { name: "Try again" })).toBeTruthy();

    cleanup();
    const stale = renderSection({
      period: "days7",
      summary: summary({ period: "month" }),
      summaryStatus: "error",
    });
    expect(stale.container.querySelector(".usage-bill")).toBeNull();
    expect(stale.getByText("Usage for this period couldn't be read.")).toBeTruthy();
  });

  it("shows one empty message but keeps the limits readable", () => {
    const view = renderSection({
      summary: summary({
        total_cost_micro_usd: 0,
        model_cost_micro_usd: 0,
        compute_cost_micro_usd: 0,
        compute_seconds: 0,
        compute_sessions: 0,
        space_owned_cost_micro_usd: 0,
        deployment_cost_micro_usd: 0,
        call_count: 0,
        run_count: 0,
        unpriced_calls: 0,
        by_model: [],
        by_member: [],
        by_computer: [],
        daily: [],
      }),
    });
    expect(view.getByText("No recorded usage in this period.")).toBeTruthy();
    expect(view.container.querySelector(".usage-bill")).toBeNull();
    expect(view.getAllByText("$25.00").length).toBeGreaterThan(0);
  });
});

describe("SpaceUsageSection limits", () => {
  it("keeps editing off while the quota is loading", () => {
    const view = renderSection({ quotaStatus: "loading" });
    expect(view.queryByRole("button", { name: "Edit" })).toBeNull();
    expect(view.queryByText("$25.00")).toBeNull();
  });

  it("labels limits in USD and notes the estimate basis in Chinese", () => {
    flush(() => setLocale("zh-CN"));
    const view = renderSection();
    expect(view.container.textContent).toContain(
      "费用为估算，仅供参考。中文界面按参考汇率 1 USD 兑 ¥7.2 换算，实际按 USD 结算。",
    );
    expect(view.container.textContent).not.toContain("月度限额（USD）");
    click(view.getByRole("button", { name: "修改" }));
    expect(view.getByLabelText<HTMLInputElement>("每月限额（USD）")).toBeTruthy();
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
      "This removes the monthly limit for Linus. They and future Members will no longer have a default cap.",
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

  it("confirms before a Member's limit becomes unlimited", async () => {
    const onSetMemberLimit = vi.fn(async () => true).mockResolvedValueOnce(false);
    const view = renderSection({ onSetMemberLimit });
    const row = memberTableRow(view, "Linus");
    click(within(row).getByRole("button", { name: "Edit Linus's monthly limit" }));
    const mode = row.querySelector<HTMLSelectElement>('[name="member_quota_mode_u3"]');
    if (!mode) throw new Error("missing member mode");
    choose(mode, "unlimited");
    click(within(row).getByRole("button", { name: "Save" }));
    expect(onSetMemberLimit).not.toHaveBeenCalled();
    expect(view.container.textContent).toContain("Remove Linus's monthly limit?");
    click(view.getByRole("button", { name: "Confirm unlimited" }));
    await Promise.resolve();
    flush();
    expect(onSetMemberLimit).toHaveBeenCalledWith("u3", "unlimited", null);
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
      summary: summary({ by_member: [] }),
      quota: quota({
        members: [
          quotaMember({
            user_id: "u3",
            display_name: "Linus",
            role: "member",
            mode: "custom",
            effective_limit_micro_usd: 0,
          }),
        ],
      }),
      onSetMemberLimit,
    });
    const row = memberTableRow(view, "Linus");
    click(within(row).getByRole("button", { name: "Edit Linus's monthly limit" }));
    const input = row.querySelector<HTMLInputElement>('[name="member_quota_usd_u3"]');
    if (!input) throw new Error("missing member amount");
    expect(input.value).toBe("0");
    click(within(row).getByRole("button", { name: "Save" }));
    await Promise.resolve();
    flush();
    expect(onSetMemberLimit).toHaveBeenCalledWith("u3", "custom", 0);
  });
});
