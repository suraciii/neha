// Self-service Account Billing view (`/console/billing`): balance, status
// banners, support link, cross-Space usage breakdown, and grant ledger.
import { cleanup, fireEvent, render } from "@solidjs/testing-library";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { AccountCreditSummary } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import type { AccountBillingOverview } from "../model/hostTypes";
import AccountBillingView from "./AccountBillingView";

const emptyUsage = {
  uncached_input: 0,
  cache_read: 0,
  cache_write: 0,
  output: 0,
  reasoning: 0,
  web_search_requests: 0,
};

function creditOf(overrides: Partial<AccountCreditSummary> = {}): AccountCreditSummary {
  return {
    granted_micro_usd: 10_000_000,
    spent_micro_usd: 2_500_000,
    compute_spent_micro_usd: 500_000,
    model_spent_micro_usd: 2_000_000,
    remaining_micro_usd: 7_500_000,
    suspended: false,
    global_paused: false,
    low_credit: false,
    exhausted: false,
    billing_support_url: "https://billing.example/topup",
    ...overrides,
  };
}

function overviewOf(overrides: Partial<AccountBillingOverview> = {}): AccountBillingOverview {
  return {
    credit: creditOf(),
    compute_supported: true,
    compute_rate_micro_usd_per_hour: 60_000,
    compute_paused: false,
    usage: {
      period: "month",
      total_cost_micro_usd: 2_500_000,
      model_cost_micro_usd: 2_000_000,
      compute_cost_micro_usd: 500_000,
      compute_seconds: 3_600,
      compute_sessions: 2,
      cache_savings_micro_usd: 0,
      usage: emptyUsage,
      calls: 12,
      daily: [],
      by_model: [],
      by_space: [
        {
          space_id: "s1",
          space_name: "Alpha Space",
          space_address: "alpha",
          calls: 8,
          usage: emptyUsage,
          cost_micro_usd: 1_500_000,
          compute_cost_micro_usd: 500_000,
          compute_seconds: 3_600,
        },
        {
          space_id: "s2",
          space_name: "Beta Lab",
          space_address: "beta",
          calls: 4,
          usage: emptyUsage,
          cost_micro_usd: 1_000_000,
          compute_cost_micro_usd: 0,
          compute_seconds: 0,
        },
      ],
    },
    grants: [
      {
        id: "g1",
        account_id: "acct-1",
        kind: "initial",
        amount_micro_usd: 10_000_000,
        note: "Welcome credit",
        created_by: null,
        created_at: 1_700_000_000_000_000,
      },
    ],
    ...overrides,
  };
}

beforeEach(() => setLocale("en-US"));
afterEach(() => cleanup());

describe("AccountBillingView", () => {
  it("renders balance, Hosted Compute rate, cross-Space usage, and grant ledger", () => {
    const onPeriod = vi.fn();
    const { container, getByRole } = render(() => (
      <AccountBillingView
        overview={overviewOf()}
        loading={false}
        period="month"
        domain="neha.example"
        onPeriod={onPeriod}
      />
    ));

    expect(container.textContent).toContain("7,500 credits");
    expect(container.textContent).toContain("2,500 credits");
    expect(container.textContent).toContain("10,000 credits");
    expect(container.textContent).toContain("60 credits/hr");
    expect(container.textContent).toContain("Alpha Space");
    expect(container.textContent).toContain("alpha.neha.example");
    expect(container.textContent).toContain("Beta Lab");
    expect(container.textContent).toContain("Welcome credit");
    expect(container.textContent).toContain("+10,000 credits");
    expect(container.textContent).not.toContain("$");

    const support = container.querySelector<HTMLAnchorElement>(
      'a[href="https://billing.example/topup"]',
    );
    expect(support?.textContent).toBe("Request more credits");

    fireEvent.click(getByRole("button", { name: "7 days" }));
    expect(onPeriod).toHaveBeenCalledWith("days7");
  });

  it("surfaces suspended and paused states and switches support copy to Contact Operator", () => {
    const { container } = render(() => (
      <AccountBillingView
        overview={overviewOf({ credit: creditOf({ suspended: true }) })}
        loading={false}
        period="month"
        domain="neha.example"
        onPeriod={() => {}}
      />
    ));

    expect(container.textContent).toContain(
      "Your Account's Deployment hosted access is suspended by the Operator.",
    );
    const support = container.querySelector<HTMLAnchorElement>(
      'a[href="https://billing.example/topup"]',
    );
    expect(support?.textContent).toBe("Contact Operator");
  });

  it("shows a neutral info notice instead of used-up danger when granted and spent are both zero", () => {
    const { container } = render(() => (
      <AccountBillingView
        overview={overviewOf({
          credit: creditOf({
            granted_micro_usd: 0,
            spent_micro_usd: 0,
            remaining_micro_usd: 0,
            exhausted: true,
          }),
        })}
        loading={false}
        period="month"
        domain="neha.example"
        onPeriod={() => {}}
      />
    ));

    expect(container.textContent).toContain("No Credits are active on this Account yet.");
    expect(container.textContent).not.toContain("Your Account Credits are used up.");
  });

  it("renders Chinese Credits without yuan currency conversion", () => {
    setLocale("zh-CN");
    const { container } = render(() => (
      <AccountBillingView
        overview={overviewOf()}
        loading={false}
        period="month"
        domain="neha.example"
        onPeriod={() => {}}
      />
    ));

    expect(container.textContent).toContain("7,500 积分");
    expect(container.textContent).toContain("60 积分 / 小时");
    expect(container.textContent).toContain("+10,000 积分");
    expect(container.textContent).not.toContain("¥");
    expect(container.textContent).not.toContain("$");
  });
});
