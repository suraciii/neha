import { cleanup, fireEvent, render } from "@solidjs/testing-library";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { UsageSummaryResult } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import UsageSection from "./UsageSection";

const emptyUsage = {
  uncached_input: 0,
  cache_read: 0,
  cache_write: 0,
  output: 0,
  reasoning: 0,
};

function summary(overrides: Partial<UsageSummaryResult> = {}): UsageSummaryResult {
  return {
    scope: "me",
    period: "month",
    total_cost_micro_usd: 18_400_000,
    model_cost_micro_usd: 14_200_000,
    compute_cost_micro_usd: 4_200_000,
    compute_seconds: 45_300,
    compute_sessions: 8,
    compute_rate_micro_usd_per_hour: 60_000,
    hosted_compute_paused: false,
    cache_savings_micro_usd: 0,
    usage: emptyUsage,
    run_count: 3,
    call_count: 10,
    unpriced_calls: 0,
    space_provided_cost_micro_usd: 0,
    space_owned_cost_micro_usd: 0,
    deployment_cost_micro_usd: 0,
    personal_cost_micro_usd: 0,
    daily: [],
    by_model: [],
    by_bot: [],
    by_origin: [],
    by_computer: [
      {
        computer_name: "Default Computer",
        is_default: true,
        deleted: false,
        sessions: 8,
        seconds: 45_300,
        cost_micro_usd: 4_200_000,
      },
    ],
    my_quota: {
      month_key: "2026-12",
      spent_micro_usd: 8_000_000,
      limit_micro_usd: 100_000_000,
      mode: "default",
      resets_at: "2027-01-01T00:00:00Z",
      low_quota: false,
      exhausted: false,
    },
    ...overrides,
  };
}

function renderSection(options: {
  summary?: UsageSummaryResult;
  computeSupported?: boolean;
  kind?: "all" | "model" | "compute";
}) {
  const onPeriod = vi.fn(async () => {});
  const onKind = vi.fn(async () => {});
  const onRefresh = vi.fn(async () => {});
  const view = render(() => (
    <UsageSection
      shown
      period="month"
      kind={options.kind ?? "all"}
      summary={options.summary ?? summary()}
      status="ready"
      computeSupported={options.computeSupported ?? true}
      onPeriod={onPeriod}
      onKind={onKind}
      onRefresh={onRefresh}
    />
  ));
  return { ...view, onKind };
}

beforeEach(() => setLocale("en-US"));

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

describe("UsageSection Hosted Compute", () => {
  it("splits the total into Models and Computers and names runtime and sessions", () => {
    const view = renderSection({});
    expect(view.getByText("Models $14.20 · Computers $4.20")).toBeTruthy();
    expect(view.getAllByText("12h 35m").length).toBeGreaterThan(0);
    expect(view.getByText("8 sessions")).toBeTruthy();
    // The merged monthly quota names both families.
    expect(view.container.textContent).toContain("Models + Computers");
    expect(view.getByText("By Computer")).toBeTruthy();
    expect(view.getByText("Default Computer")).toBeTruthy();
  });

  it("asks for one family when a filter chip is chosen", () => {
    const view = renderSection({});
    fireEvent.click(view.getByRole("button", { name: "Computers" }));
    expect(view.onKind).toHaveBeenCalledWith("compute");
    fireEvent.click(view.getByRole("button", { name: "Models" }));
    expect(view.onKind).toHaveBeenCalledWith("model");
  });

  it("hides Compute blocks without a worker and without Compute history", () => {
    const view = renderSection({
      computeSupported: false,
      summary: summary({
        total_cost_micro_usd: 14_200_000,
        model_cost_micro_usd: 14_200_000,
        compute_cost_micro_usd: 0,
        compute_seconds: 0,
        compute_sessions: 0,
        compute_rate_micro_usd_per_hour: 0,
        by_computer: [],
      }),
    });
    expect(view.queryByText("Hosted Compute")).toBeNull();
    expect(view.queryByRole("button", { name: "Computers" })).toBeNull();
    expect(view.queryByText("By Computer")).toBeNull();
    expect(view.queryByText(/Models \+ Computers/)).toBeNull();
  });
});
