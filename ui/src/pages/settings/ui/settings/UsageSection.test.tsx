import { cleanup, fireEvent, render } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { UsageSummaryResult } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import type { UsageKind } from "@/shared/lib/usage";
import type { SettingsReadStatus } from "../../model/store";
import UsageSection from "./UsageSection";

const emptyUsage = {
  uncached_input: 0,
  cache_read: 0,
  cache_write: 0,
  output: 0,
  reasoning: 0,
};

type DailyPoint = UsageSummaryResult["daily"][number];

function day(dayKey: string, overrides: Partial<DailyPoint> = {}): DailyPoint {
  return {
    day: dayKey,
    cost_micro_usd: 0,
    personal_cost_micro_usd: 0,
    space_cost_micro_usd: 0,
    deployment_cost_micro_usd: 0,
    compute_cost_micro_usd: 0,
    compute_seconds: 0,
    tokens: 0,
    calls: 0,
    unpriced_calls: 0,
    ...overrides,
  };
}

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
    cache_savings_micro_usd: 500_000,
    usage: emptyUsage,
    run_count: 3,
    call_count: 10,
    unpriced_calls: 0,
    space_provided_cost_micro_usd: 14_200_000,
    space_owned_cost_micro_usd: 14_200_000,
    deployment_cost_micro_usd: 0,
    personal_cost_micro_usd: 0,
    daily: [],
    by_model: [
      {
        provider_scope: "space",
        provider_name: "Space",
        model_name: "gpt-5",
        calls: 10,
        usage: emptyUsage,
        cost_micro_usd: 14_200_000,
        cache_savings_micro_usd: 0,
        unpriced_calls: 0,
      },
    ],
    by_bot: [
      {
        bot_id: "bot-1",
        bot_name: "Helper",
        deleted: false,
        runs: 3,
        calls: 10,
        usage: emptyUsage,
        cost_micro_usd: 14_200_000,
        unpriced_calls: 0,
      },
    ],
    by_origin: [
      {
        kind: "chat",
        calls: 10,
        usage: emptyUsage,
        cost_micro_usd: 14_200_000,
        unpriced_calls: 0,
      },
    ],
    by_computer: [
      {
        computer_id: "computer-1",
        computer_name: "Build Room",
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

function renderSection(
  options: {
    summary?: UsageSummaryResult | null;
    period?: UsageSummaryResult["period"];
    kind?: UsageKind;
    status?: SettingsReadStatus;
    computeSupported?: boolean;
    isLocalDeployment?: boolean;
    onOpenPersonalModels?: () => void;
  } = {},
) {
  const onPeriod = vi.fn(async () => {});
  const onKind = vi.fn(async () => {});
  const onRefresh = vi.fn(async () => {});
  const view = render(() => (
    <UsageSection
      shown
      period={options.period ?? "month"}
      kind={options.kind ?? "all"}
      summary={options.summary === undefined ? summary() : options.summary}
      status={options.status ?? "ready"}
      computeSupported={options.computeSupported ?? true}
      isLocalDeployment={options.isLocalDeployment}
      onOpenPersonalModels={options.onOpenPersonalModels}
      onPeriod={onPeriod}
      onKind={onKind}
      onRefresh={onRefresh}
    />
  ));
  return { ...view, onPeriod, onKind, onRefresh };
}

function sourceRow(container: HTMLElement, label: string): Element | null {
  const term = Array.from(container.querySelectorAll(".usage-source__label")).find((element) =>
    element.textContent?.includes(label),
  );
  return term?.closest(".usage-source") ?? null;
}

beforeEach(() => setLocale("en-US"));

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

describe("UsageSection bill", () => {
  it("shows one total and non-overlapping sources, never the Space-provided sum", () => {
    const view = renderSection({
      summary: summary({
        deployment_cost_micro_usd: 2_500_000,
        space_owned_cost_micro_usd: 10_000_000,
        personal_cost_micro_usd: 1_700_000,
        space_provided_cost_micro_usd: 12_500_000,
        total_cost_micro_usd: 18_400_000,
      }),
    });
    expect(view.getByText("Estimated total cost")).toBeTruthy();
    expect(view.container.querySelector(".usage-bill__value")?.textContent).toBe("$18.40");
    expect(sourceRow(view.container, "Deployment models")?.textContent).toContain("$2.50");
    expect(sourceRow(view.container, "Space models")?.textContent).toContain("$10.00");
    expect(sourceRow(view.container, "Personal models")?.textContent).toContain("$1.70");
    expect(sourceRow(view.container, "Hosted Computers")?.textContent).toContain("$4.20");
    expect(view.container.textContent).not.toContain("Space-provided");
    expect(view.container.querySelector(".usage-bill__savings")?.textContent).toContain(
      "Cache savings $0.50",
    );
  });

  it("keeps Hosted Compute separate with its runtime, sessions, and hourly rate", () => {
    const view = renderSection();
    const strip = view.container.querySelector(".usage-strip");
    expect(strip?.textContent).toContain("Runs");
    expect(strip?.textContent).toContain("Calls");
    expect(strip?.textContent).toContain("Tokens");
    expect(strip?.textContent).toContain("12h 35m");
    expect(strip?.textContent).toContain("8 sessions");
    expect(sourceRow(view.container, "Hosted Computers")?.textContent).toContain("$4.20");
    expect(view.getByText("Hosted Compute: $0.06/hr")).toBeTruthy();
  });

  it("marks unpriced calls instead of claiming a free total", () => {
    const view = renderSection({
      summary: summary({
        total_cost_micro_usd: 0,
        model_cost_micro_usd: 0,
        compute_cost_micro_usd: 0,
        compute_seconds: 0,
        compute_sessions: 0,
        cache_savings_micro_usd: 0,
        space_provided_cost_micro_usd: 0,
        space_owned_cost_micro_usd: 0,
        deployment_cost_micro_usd: 0,
        personal_cost_micro_usd: 0,
        run_count: 1,
        call_count: 3,
        unpriced_calls: 3,
        by_model: [
          {
            provider_scope: "space",
            provider_name: "Space",
            model_name: "unpriced-model",
            calls: 3,
            usage: emptyUsage,
            cost_micro_usd: 0,
            cache_savings_micro_usd: 0,
            unpriced_calls: 3,
          },
        ],
        by_bot: [],
        by_origin: [],
        by_computer: [],
      }),
    });
    expect(view.container.querySelector(".usage-bill__value")?.textContent).toBe("Unknown");
    expect(sourceRow(view.container, "Space models")?.textContent).toContain("Unknown");
    expect(view.getByText("Unpriced calls: 3; + means partly priced.")).toBeTruthy();
  });

  it("names the monthly Space limit and keeps its exhausted warning visible", () => {
    const view = renderSection({
      summary: summary({
        my_quota: {
          month_key: "2026-12",
          spent_micro_usd: 8_000_000,
          limit_micro_usd: 8_000_000,
          mode: "custom",
          resets_at: "2027-01-01T00:00:00Z",
          low_quota: false,
          exhausted: true,
        },
      }),
    });
    expect(view.getByText("My Space monthly limit")).toBeTruthy();
    expect(view.container.querySelector(".usage-quota__meta")?.textContent).toContain(
      "$8.00 / $8.00",
    );
    expect(view.getByText("Monthly Space limit reached")).toBeTruthy();
    expect(view.container.querySelector(".usage-quota__fill--danger")).not.toBeNull();
  });

  it("keeps a Deployment credit warning and its balance visible", () => {
    const view = renderSection({
      summary: summary({
        deployment_credit: {
          granted_micro_usd: 10_000_000,
          spent_micro_usd: 4_000_000,
          compute_spent_micro_usd: 1_000_000,
          model_spent_micro_usd: 3_000_000,
          remaining_micro_usd: 6_000_000,
          suspended: false,
          global_paused: true,
          low_credit: false,
          exhausted: false,
        },
      }),
    });
    expect(view.getByText("Deployment credit balance")).toBeTruthy();
    expect(view.getByText(/^\$6\.00 remaining/)).toBeTruthy();
    expect(
      view.getByText("Hosted Models are currently paused by the deployment Operator."),
    ).toBeTruthy();
    expect(view.container.textContent).toContain("Models $3.00 · Computers $1.00");
  });

  it("shows a used-up Deployment credit instead of an empty meter when the grant is zero", () => {
    const view = renderSection({
      summary: summary({
        deployment_credit: {
          granted_micro_usd: 0,
          spent_micro_usd: 0,
          compute_spent_micro_usd: 0,
          model_spent_micro_usd: 0,
          remaining_micro_usd: 0,
          suspended: false,
          global_paused: false,
          low_credit: true,
          exhausted: true,
        },
      }),
    });
    expect(view.getByText("Deployment credit used up.")).toBeTruthy();
    const fill = view.container.querySelector(".usage-credit__fill");
    expect(fill?.classList.contains("usage-credit__fill--danger")).toBe(true);
    expect((fill as HTMLElement | null)?.style.width).toBe("100%");
  });
});

describe("UsageSection breakdown", () => {
  it("shows one dimension at a time and falls back when it disappears", () => {
    const [data, setData] = createSignal(summary());
    const view = render(() => (
      <UsageSection
        shown
        period="month"
        kind="all"
        summary={data()}
        status="ready"
        computeSupported
        onPeriod={async () => {}}
        onKind={async () => {}}
        onRefresh={async () => {}}
      />
    ));

    expect(view.getByText("gpt-5")).toBeTruthy();
    expect(view.queryByText("Helper")).toBeNull();

    fireEvent.click(view.getByRole("button", { name: "By Bot" }));
    flush();
    expect(view.getByText("Helper")).toBeTruthy();
    expect(view.queryByText("gpt-5")).toBeNull();
    expect(view.container.querySelectorAll(".usage-ledger").length).toBe(1);

    // A new read with no Bot rows falls back to the dimension that answers.
    setData(summary({ by_bot: [] }));
    flush();
    expect(view.getByText("gpt-5")).toBeTruthy();
    expect(view.queryByText("Helper")).toBeNull();
    expect(view.getByRole("button", { name: "By Model" }).getAttribute("aria-pressed")).toBe(
      "true",
    );
  });

  it("asks for one family when a filter chip is chosen", () => {
    const view = renderSection();
    fireEvent.click(view.getByRole("button", { name: "Computers" }));
    expect(view.onKind).toHaveBeenCalledWith("compute");
    fireEvent.click(view.getByRole("button", { name: "Models" }));
    expect(view.onKind).toHaveBeenCalledWith("model");
  });

  it("keeps the family filter reachable after choosing Models without Compute history", () => {
    const view = renderSection({
      kind: "model",
      computeSupported: false,
      summary: summary({
        compute_cost_micro_usd: 0,
        compute_seconds: 0,
        compute_sessions: 0,
        compute_rate_micro_usd_per_hour: 0,
        by_computer: [],
      }),
    });
    const all = view.getByRole("button", { name: "All" });
    expect(all.getAttribute("aria-pressed")).toBe("false");
    expect(view.getByRole("button", { name: "Models" }).getAttribute("aria-pressed")).toBe("true");
    fireEvent.click(all);
    expect(view.onKind).toHaveBeenCalledWith("all");
  });

  it("hides Compute blocks when the Space cannot run them and has no history", () => {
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
    expect(view.queryByText("Hosted Computers")).toBeNull();
    expect(view.queryByRole("button", { name: "Computers" })).toBeNull();
    expect(view.queryByText("By Computer")).toBeNull();
    expect(view.queryByText(/Models \+ Computers/)).toBeNull();
  });

  it("opens a compute-only history on its Computer detail instead of an empty Model table", () => {
    const view = renderSection({
      computeSupported: false,
      summary: summary({
        total_cost_micro_usd: 4_200_000,
        model_cost_micro_usd: 0,
        space_provided_cost_micro_usd: 0,
        space_owned_cost_micro_usd: 0,
        deployment_cost_micro_usd: 0,
        personal_cost_micro_usd: 0,
        cache_savings_micro_usd: 0,
        run_count: 0,
        call_count: 0,
        by_model: [],
        by_bot: [],
        by_origin: [],
        daily: [
          day("2026-12-10", {
            cost_micro_usd: 4_200_000,
            compute_cost_micro_usd: 4_200_000,
            compute_seconds: 45_300,
            calls: 0,
          }),
        ],
      }),
    });
    expect(view.container.querySelector(".usage-ledger--model")).toBeNull();
    expect(view.container.querySelector(".usage-ledger--computer")).not.toBeNull();
    expect(view.getByText("Default Computer")).toBeTruthy();
    expect(view.container.querySelector(".usage-bill__value")?.textContent).toBe("$4.20");
  });

  it("hides Model-only facts when the read is Computers", () => {
    const view = renderSection({ kind: "compute" });
    expect(view.queryByText("Cache savings")).toBeNull();
    expect(view.queryByText("Runs")).toBeNull();
    expect(view.queryByText("Tokens")).toBeNull();
    expect(view.queryByText("Default Computer")).toBeTruthy();
    expect(view.queryByRole("button", { name: "By Model" })).toBeNull();
  });

  it("hides the Computer dimension when the read is Models", () => {
    const view = renderSection({ kind: "model" });
    expect(view.queryByText("Hosted Computers")).toBeNull();
    expect(view.queryByRole("button", { name: "By Computer" })).toBeNull();
    expect(view.getByText(/Cache savings/)).toBeTruthy();
    expect(view.getByRole("button", { name: "By source" })).toBeTruthy();
  });
});

describe("UsageSection daily trend", () => {
  it("reads a single day as one line with no chart or legend", () => {
    const view = renderSection({
      summary: summary({
        daily: [
          day("2026-12-10", {
            cost_micro_usd: 70_000,
            space_cost_micro_usd: 70_000,
            calls: 2,
          }),
        ],
      }),
    });
    expect(view.container.querySelector(".usage-daily__single")).not.toBeNull();
    expect(view.getByText("Dec 10")).toBeTruthy();
    expect(view.container.querySelector(".usage-daily__single-value")?.textContent).toBe("$0.07");
    expect(view.container.querySelector(".usage-daily__track")).toBeNull();
    expect(view.container.querySelector(".usage-daily__legend")).toBeNull();
  });

  it("bounds a long history and keeps date, amount, peak, and only non-zero sources", () => {
    const days = Array.from({ length: 40 }, (_, index) => {
      const date = new Date(Date.UTC(2026, 10, 1 + index));
      return day(date.toISOString().slice(0, 10), {
        cost_micro_usd: 1_000_000 + index * 100_000,
        space_cost_micro_usd: 1_000_000 + index * 100_000,
        calls: 1,
      });
    });
    const view = renderSection({ summary: summary({ daily: days }) });
    const rows = view.container.querySelectorAll(".usage-daily__row");
    expect(rows.length).toBe(30);
    expect(rows[0]?.querySelector(".usage-daily__day")?.textContent).toBe("11-11");
    expect(rows[0]?.querySelector(".usage-daily__val")?.textContent).toBe("$2.00");
    expect(view.getByText("Showing the latest 30 of 40 days")).toBeTruthy();
    expect(view.getByText("Peak $4.90")).toBeTruthy();
    const legend = view.container.querySelectorAll(".usage-daily__legend-item");
    expect(legend.length).toBe(1);
    expect(legend[0]?.textContent).toContain("Space");

    // Earlier records stay reachable; the chart never hard-truncates history.
    fireEvent.click(view.getByRole("button", { name: "Show 10 earlier days" }));
    flush();
    expect(view.container.querySelectorAll(".usage-daily__row").length).toBe(40);
    expect(view.queryByText("Showing the latest 30 of 40 days")).toBeNull();
  });

  it("keeps the Models part of a daily tooltip marked when pricing is missing", () => {
    const view = renderSection({
      summary: summary({
        daily: [
          day("2026-12-09", {
            cost_micro_usd: 1_400_000,
            deployment_cost_micro_usd: 1_000_000,
            compute_cost_micro_usd: 400_000,
            compute_seconds: 600,
            tokens: 10,
            calls: 2,
            unpriced_calls: 1,
          }),
          day("2026-12-10", { cost_micro_usd: 10_000, space_cost_micro_usd: 10_000, calls: 1 }),
        ],
      }),
    });
    const track = view.container.querySelector(".usage-daily__track");
    expect(track?.getAttribute("title")).toContain("$1.40+");
    expect(track?.getAttribute("title")).toContain("Models $1.00+");
  });

  it("keeps a Local Deployment Computers read to runtime without money or legend", () => {
    const view = renderSection({
      kind: "compute",
      isLocalDeployment: true,
      summary: summary({
        total_cost_micro_usd: 0,
        model_cost_micro_usd: 0,
        compute_cost_micro_usd: 0,
        cache_savings_micro_usd: 0,
        space_provided_cost_micro_usd: 0,
        space_owned_cost_micro_usd: 0,
        deployment_cost_micro_usd: 0,
        personal_cost_micro_usd: 0,
        by_model: [],
        by_computer: [
          {
            computer_name: "Build Room",
            is_default: true,
            deleted: false,
            sessions: 8,
            seconds: 45_300,
            cost_micro_usd: 0,
          },
        ],
        daily: [
          day("2026-12-09", { compute_seconds: 600 }),
          day("2026-12-10", { compute_seconds: 1_200 }),
        ],
      }),
    });
    expect(view.queryByText("Estimated total cost")).toBeNull();
    expect(view.queryByText("Hosted Compute: $0.06/hr")).toBeNull();
    expect(view.getByText("Daily runtime")).toBeTruthy();
    const rows = view.container.querySelectorAll(".usage-daily__row");
    expect(rows.length).toBe(2);
    expect(rows[0]?.querySelector(".usage-daily__val")?.textContent).toBe("10m");
    expect(rows[1]?.querySelector(".usage-daily__val")?.textContent).toBe("20m");
    expect(view.container.querySelector(".usage-daily__track")).toBeNull();
    expect(view.container.querySelector(".usage-daily__legend")).toBeNull();
    expect(view.container.querySelector(".usage-ledger__cost")).toBeNull();
  });
});

describe("UsageSection reads and recovery", () => {
  it("reports an empty period once and keeps the separate month limit visible", () => {
    const view = renderSection({
      summary: summary({
        call_count: 0,
        run_count: 0,
        total_cost_micro_usd: 0,
        model_cost_micro_usd: 0,
        compute_cost_micro_usd: 0,
        compute_seconds: 0,
        compute_sessions: 0,
        by_model: [],
        by_bot: [],
        by_origin: [],
        by_computer: [],
        daily: [],
      }),
    });
    expect(view.getByText("No recorded usage in this period.")).toBeTruthy();
    expect(view.container.querySelector(".usage-quota")).toBeTruthy();
    expect(view.container.querySelector(".usage-strip, .usage-ledger, .usage-daily")).toBeNull();
  });

  it("never shows a summary from another period under the chosen one", () => {
    const view = renderSection({
      period: "days7",
      status: "loading",
      summary: summary({ period: "month" }),
    });
    expect(view.queryByText("Estimated total cost")).toBeNull();
    expect(view.queryByText("$18.40")).toBeNull();
    expect(view.getByRole("status").textContent).toContain("Loading");

    cleanup();
    const failed = renderSection({
      period: "days7",
      status: "error",
      summary: summary({ period: "month" }),
    });
    expect(failed.queryByText("Estimated total cost")).toBeNull();
    expect(failed.getByText("This could not be read.")).toBeTruthy();
    fireEvent.click(failed.getByRole("button", { name: "Try again" }));
    expect(failed.onRefresh).toHaveBeenCalledTimes(1);
  });

  it("keeps the last successful data and a retry when a refresh fails", () => {
    const view = renderSection({ status: "error" });
    expect(view.container.querySelector(".usage-bill__value")?.textContent).toBe("$18.40");
    expect(view.getByText("This could not be read.")).toBeTruthy();
    fireEvent.click(view.getByRole("button", { name: "Try again" }));
    expect(view.onRefresh).toHaveBeenCalledTimes(1);
  });

  it("opens Personal Models from the Personal models source only when offered", () => {
    const open = vi.fn();
    const view = renderSection({ onOpenPersonalModels: open });
    fireEvent.click(view.getByRole("button", { name: "Manage personal models" }));
    expect(open).toHaveBeenCalledTimes(1);

    cleanup();
    const without = renderSection();
    expect(without.queryByRole("button", { name: "Manage personal models" })).toBeNull();
  });
});

describe("UsageSection detail columns", () => {
  it("restores the desktop table columns and only shows a Provider name when models collide", () => {
    const view = renderSection({
      summary: summary({
        by_model: [
          {
            provider_scope: "space",
            provider_name: "http://127.0.0.1:39611/v1",
            model_name: "gpt-4o",
            calls: 6,
            usage: emptyUsage,
            cost_micro_usd: 60_000,
            cache_savings_micro_usd: 0,
            unpriced_calls: 4,
          },
        ],
      }),
    });
    expect(view.getByRole("columnheader", { name: "Model" })).toBeTruthy();
    expect(view.getByRole("columnheader", { name: "Provider" })).toBeTruthy();
    expect(view.getByRole("columnheader", { name: "Calls" })).toBeTruthy();
    expect(view.getByRole("columnheader", { name: "Tokens" })).toBeTruthy();
    expect(view.getByRole("columnheader", { name: "Estimated cost" })).toBeTruthy();
    const provider = view.container.querySelector(".usage-ledger__provider");
    expect(provider?.textContent).toContain("Space");
    expect(provider?.textContent).not.toContain("http://");

    cleanup();
    const collision = renderSection({
      summary: summary({
        by_model: [
          {
            provider_scope: "space",
            provider_name: "http://127.0.0.1:39611/v1",
            model_name: "gpt-4o",
            calls: 6,
            usage: emptyUsage,
            cost_micro_usd: 60_000,
            cache_savings_micro_usd: 0,
            unpriced_calls: 0,
          },
          {
            provider_scope: "deployment",
            provider_name: "Vendor B",
            model_name: "gpt-4o",
            calls: 2,
            usage: emptyUsage,
            cost_micro_usd: 20_000,
            cache_savings_micro_usd: 0,
            unpriced_calls: 0,
          },
        ],
      }),
    });
    const providers = Array.from(
      collision.container.querySelectorAll(".usage-ledger__provider"),
    ).map((cell) => cell.textContent);
    expect(providers.some((text) => text?.includes("http://127.0.0.1:39611/v1"))).toBe(true);
    expect(providers.some((text) => text?.includes("Vendor B"))).toBe(true);
  });

  it("names the year when a trend crosses it", () => {
    const view = renderSection({
      period: "days7",
      summary: summary({
        period: "days7",
        daily: [
          day("2025-12-31", { cost_micro_usd: 100_000, space_cost_micro_usd: 100_000, calls: 1 }),
          day("2026-01-01", { cost_micro_usd: 200_000, space_cost_micro_usd: 200_000, calls: 1 }),
        ],
      }),
    });
    const days = view.container.querySelectorAll(".usage-daily__day");
    expect(days[0]?.textContent).toBe("2025-12-31");
    expect(days[1]?.textContent).toBe("2026-01-01");
  });

  it("expands a multi-source day instead of leaving the split to a title", () => {
    const view = renderSection({
      summary: summary({
        daily: [
          day("2026-12-09", {
            cost_micro_usd: 1_400_000,
            deployment_cost_micro_usd: 1_000_000,
            compute_cost_micro_usd: 400_000,
            compute_seconds: 600,
            calls: 2,
          }),
          day("2026-12-10", {
            cost_micro_usd: 10_000,
            space_cost_micro_usd: 10_000,
            calls: 1,
          }),
        ],
      }),
    });
    const items = view.container.querySelectorAll(".usage-daily__item");
    expect(items.length).toBe(1);
    const split = items[0]?.querySelector(".usage-daily__split");
    expect(split?.textContent).toContain("Deployment");
    expect(split?.textContent).toContain("$1.00");
    expect(split?.textContent).toContain("Hosted Computers");
    expect(split?.textContent).toContain("$0.40");
  });

  it("names each row's unpriced calls on desktop and in the phone line", () => {
    const view = renderSection({
      summary: summary({
        unpriced_calls: 6,
        by_model: [
          {
            provider_scope: "space",
            provider_name: "Space",
            model_name: "gpt-4o",
            calls: 5,
            usage: emptyUsage,
            cost_micro_usd: 50_000,
            cache_savings_micro_usd: 0,
            unpriced_calls: 1,
          },
        ],
        by_bot: [
          {
            bot_id: "bot-1",
            bot_name: "Helper",
            deleted: false,
            runs: 2,
            calls: 3,
            usage: emptyUsage,
            cost_micro_usd: 30_000,
            unpriced_calls: 2,
          },
        ],
        by_origin: [
          {
            kind: "chat",
            calls: 3,
            usage: emptyUsage,
            cost_micro_usd: 30_000,
            unpriced_calls: 3,
          },
        ],
      }),
    });
    const modelCost = view.container.querySelector(".usage-ledger--model .usage-ledger__cost");
    expect(modelCost?.textContent).toContain("1 unpriced");
    expect(
      view.container.querySelector(".usage-ledger--model .usage-ledger__meta")?.textContent,
    ).toContain("1 unpriced");

    fireEvent.click(view.getByRole("button", { name: "By Bot" }));
    flush();
    expect(
      view.container.querySelector(".usage-ledger--bot .usage-ledger__cost")?.textContent,
    ).toContain("2 unpriced");
    expect(
      view.container.querySelector(".usage-ledger--bot .usage-ledger__meta")?.textContent,
    ).toContain("2 unpriced");

    fireEvent.click(view.getByRole("button", { name: "By source" }));
    flush();
    expect(
      view.container.querySelector(".usage-ledger--origin .usage-ledger__cost")?.textContent,
    ).toContain("3 unpriced");
    expect(
      view.container.querySelector(".usage-ledger--origin .usage-ledger__meta")?.textContent,
    ).toContain("3 unpriced");
  });
});
