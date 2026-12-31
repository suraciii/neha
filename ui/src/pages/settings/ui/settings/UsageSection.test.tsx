// Personal Usage: the bill's amount and sources, the by-Bot first reading, the
// supporting counts behind a row, and the boundaries that keep a failed or
// stale read from lending old figures to a new choice.
import { cleanup, fireEvent, render } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { UsageSummaryResult } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import type { UsageKind } from "@/shared/lib/usage";
import type { SettingsReadStatus } from "../../model/store";
import UsageSection from "./UsageSection";
import type { UsageModelPrice } from "./usagePrice";

const emptyUsage = {
  uncached_input: 0,
  cache_read: 0,
  cache_write: 0,
  output: 0,
  reasoning: 0,
  web_search_requests: 0,
};

type DailyPoint = UsageSummaryResult["daily"][number];
type ModelRow = UsageSummaryResult["by_model"][number];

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

function model(overrides: Partial<ModelRow> & { provider_id?: string } = {}): ModelRow {
  return {
    provider_scope: "space",
    provider_name: "Space",
    model_name: "gpt-5",
    calls: 10,
    usage: emptyUsage,
    cost_micro_usd: 10_000_000,
    cache_savings_micro_usd: 0,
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
    deployment_cache_savings_micro_usd: 0,
    usage: emptyUsage,
    run_count: 3,
    call_count: 10,
    unpriced_calls: 0,
    space_provided_cost_micro_usd: 12_500_000,
    space_owned_cost_micro_usd: 10_000_000,
    deployment_cost_micro_usd: 2_500_000,
    personal_cost_micro_usd: 1_700_000,
    daily: [],
    by_model: [
      model({
        provider_scope: "deployment",
        provider_name: "Deployment",
        cost_micro_usd: 2_500_000,
      }),
      model({ cost_micro_usd: 10_000_000 }),
      model({
        provider_scope: "personal",
        provider_name: "https://personal.example/v1",
        cost_micro_usd: 1_700_000,
      }),
    ],
    by_bot: [
      {
        bot_id: "bot-helper",
        bot_name: "Helper",
        deleted: false,
        runs: 3,
        calls: 7,
        usage: emptyUsage,
        cost_micro_usd: 11_600_000,
        deployment_cost_micro_usd: 0,
        unpriced_calls: 0,
      },
      {
        bot_id: "bot-research",
        bot_name: "Research",
        deleted: false,
        runs: 2,
        calls: 3,
        usage: emptyUsage,
        cost_micro_usd: 2_600_000,
        deployment_cost_micro_usd: 0,
        unpriced_calls: 0,
      },
    ],
    by_origin: [
      {
        kind: "chat",
        calls: 10,
        usage: emptyUsage,
        cost_micro_usd: 14_200_000,
        deployment_cost_micro_usd: 0,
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
    admin?: boolean;
    billingUrl?: string;
    isLocalDeployment?: boolean;
    onOpenPersonalModels?: () => void;
    modelPrice?: UsageModelPrice;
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
      admin={options.admin ?? true}
      billingUrl={options.billingUrl}
      isLocalDeployment={options.isLocalDeployment}
      onOpenPersonalModels={options.onOpenPersonalModels}
      modelPrice={options.modelPrice}
      onPeriod={onPeriod}
      onKind={onKind}
      onRefresh={onRefresh}
    />
  ));
  return { ...view, onPeriod, onKind, onRefresh };
}

function ledgerRows(container: HTMLElement): HTMLElement[] {
  return Array.from(container.querySelectorAll<HTMLElement>(".usage-ledger__item"));
}

function rowWith(container: HTMLElement, name: string): HTMLElement {
  const row = ledgerRows(container).find((element) =>
    element.querySelector(".usage-ledger__name")?.textContent?.includes(name),
  );
  if (!row) throw new Error(`missing usage row: ${name}`);
  return row;
}

function openLedgerRow(container: HTMLElement, name: string) {
  const row = rowWith(container, name);
  const summary = row.querySelector("summary");
  if (!summary) throw new Error(`row is not expandable: ${name}`);
  flush(() => fireEvent.click(summary));
  return row;
}

function press(view: ReturnType<typeof renderSection>, name: string) {
  flush(() => fireEvent.click(view.getByRole("button", { name })));
}

beforeEach(() => setLocale("en-US"));

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

describe("UsageSection bill", () => {
  it("leads with separated Credits and BYOK USD sources, then By Bot", () => {
    const view = renderSection();
    expect(view.container.querySelector(".usage-bill__value")?.textContent).toBe(
      "2,500 credits · $15.90",
    );
    const sources = view.container.querySelector(".usage-bill__sources")?.textContent;
    expect(sources).toContain("Deployment models 2,500 credits");
    expect(sources).toContain("Space models $10.00");
    expect(sources).toContain("Personal models $1.70");
    expect(sources).toContain("Hosted Computers $4.20");
    expect(view.container.textContent).not.toContain("Space-provided");
    expect(view.getByRole("button", { name: "By Bot" }).getAttribute("aria-pressed")).toBe("true");
    expect(view.getByText("Helper")).toBeTruthy();
    expect(view.queryByText("gpt-5")).toBeNull();
  });

  it("locates unpriced calls from the Bot breakdown without counting reasoning twice", async () => {
    const view = renderSection({
      summary: summary({
        usage: {
          ...emptyUsage,
          uncached_input: 4,
          cache_read: 5,
          cache_write: 3,
          output: 7,
          reasoning: 2,
          web_search_requests: 2,
        },
        unpriced_calls: 1,
        by_model: [
          model(),
          model({ model_name: "private-chat", calls: 1, unpriced_calls: 1, cost_micro_usd: 0 }),
        ],
      }),
    });
    expect(view.getByRole("button", { name: "By Bot" }).getAttribute("aria-pressed")).toBe("true");
    expect(view.container.querySelector(".usage-bill__hint")?.textContent).toContain("Tokens: 19");
    press(view, "View source");
    await Promise.resolve();
    expect(document.activeElement).toBe(
      rowWith(view.container, "private-chat").querySelector("summary"),
    );
  });

  it("states the reference-rate estimate basis in both languages without converting Credits", () => {
    const view = renderSection();
    expect(view.container.textContent).toContain(
      "Space and Personal Model costs are USD estimates, not a bill. Chinese-language views convert USD estimates at 1 USD = ¥7.2; Credits are never currency-converted.",
    );
    cleanup();
    flush(() => setLocale("zh-CN"));
    const zh = renderSection();
    expect(zh.container.textContent).toContain(
      "Space 与个人模型费用为 USD 估算，仅供参考（按 1 USD 兑 ¥7.2 换算）；账号积分不参与汇率换算。",
    );
    expect(zh.container.querySelector(".usage-bill__value")?.textContent).toBe(
      "2,500 积分 · 约 ¥114.48",
    );
  });

  it("keeps the supporting counts and token counters behind the row", () => {
    const usage = {
      uncached_input: 1_000,
      cache_read: 2_000,
      cache_write: 3_000,
      output: 4_000,
      reasoning: 5_000,
      web_search_requests: 0,
    };
    const view = renderSection({
      summary: summary({
        by_bot: [
          {
            bot_id: "bot-helper",
            bot_name: "Helper",
            deleted: false,
            runs: 3,
            calls: 7,
            usage,
            cost_micro_usd: 11_600_000,
            deployment_cost_micro_usd: 0,
            unpriced_calls: 2,
          },
        ],
      }),
    });
    expect(view.container.querySelector<HTMLDetailsElement>(".usage-ledger__details")?.open).toBe(
      false,
    );
    const row = openLedgerRow(view.container, "Helper");
    expect(row.textContent).toContain("Work count");
    expect(row.textContent).toContain("3");
    expect(row.textContent).toContain("Calls");
    expect(row.textContent).toContain("Unpriced calls");
    expect(row.textContent).toContain("2");
    expect(row.textContent).toContain("Uncached input");
    expect(row.textContent).toContain("1,000 tokens");
  });

  it("switches the breakdown and falls back when a dimension disappears", () => {
    const [data, setData] = createSignal(summary());
    const view = render(() => (
      <UsageSection
        shown
        period="month"
        kind="all"
        summary={data()}
        status="ready"
        computeSupported
        admin
        onPeriod={async () => {}}
        onKind={async () => {}}
        onRefresh={async () => {}}
      />
    ));

    expect(view.getByText("Helper")).toBeTruthy();
    press(view as ReturnType<typeof renderSection>, "By Model");
    expect(view.getAllByText("gpt-5").length).toBeGreaterThan(0);
    expect(view.queryByText("Helper")).toBeNull();
    press(view as ReturnType<typeof renderSection>, "By call type");
    expect(view.getByText("Chat")).toBeTruthy();
    press(view as ReturnType<typeof renderSection>, "By Computer");
    expect(view.getByText("Default Computer")).toBeTruthy();

    // A new read with no Bot rows leaves the Bot view for one that answers.
    setData(
      summary({
        by_bot: [],
        by_computer: [],
        compute_cost_micro_usd: 0,
        compute_seconds: 0,
        compute_sessions: 0,
      }),
    );
    flush();
    expect(view.queryByText("Helper")).toBeNull();
    expect(view.getAllByText("gpt-5").length).toBeGreaterThan(0);
    expect(view.queryByRole("button", { name: "By Bot" })).toBeNull();
  });

  it("defaults to By Model when the period has no Bot rows", () => {
    const view = renderSection({ summary: summary({ by_bot: [] }) });
    expect(view.getByRole("button", { name: "By Model" }).getAttribute("aria-pressed")).toBe(
      "true",
    );
    expect(view.getAllByText("gpt-5").length).toBeGreaterThan(0);
  });

  it("keeps same-name sources apart with the scope, snapshot name, and unique tail", () => {
    const view = renderSection({
      summary: summary({
        by_bot: [],
        by_model: [
          model({ provider_name: "OpenAI", provider_id: "provider-east-1a2b" }),
          model({ provider_name: "OpenAI", provider_id: "provider-west-9c8d" }),
        ],
      }),
    });
    const rows = ledgerRows(view.container);
    expect(rows).toHaveLength(2);
    const subs = rows.map((row) => row.querySelector(".usage-ledger__sub")?.textContent ?? "");
    expect(subs.some((text) => text.includes("Space · OpenAI · 1a2b"))).toBe(true);
    expect(subs.some((text) => text.includes("Space · OpenAI · 9c8d"))).toBe(true);

    cleanup();
    const scopes = renderSection({
      summary: summary({
        by_bot: [],
        by_model: [
          model({ provider_scope: "space", provider_name: "https://space.example/v1" }),
          model({
            provider_scope: "personal",
            provider_name: "https://personal.example/v1",
            cost_micro_usd: 1_700_000,
          }),
        ],
      }),
    });
    const scoped = ledgerRows(scopes.container).map(
      (row) => row.querySelector(".usage-ledger__sub")?.textContent,
    );
    expect(scoped).toEqual(["Space", "Personal"]);
    expect(scopes.container.textContent).not.toContain("https://");
    expect(scopes.container.textContent).not.toContain("#");

    // An older Space that omitted Provider ids over the same name numbers the
    // rows rather than inventing an identifier.
    cleanup();
    const unnamed = renderSection({
      summary: summary({
        by_bot: [],
        by_model: [model({ provider_name: "OpenAI" }), model({ provider_name: "OpenAI" })],
      }),
    });
    const unnamedSubs = ledgerRows(unnamed.container).map(
      (row) => row.querySelector(".usage-ledger__sub")?.textContent ?? "",
    );
    expect(unnamedSubs.some((text) => text.includes("Space · OpenAI (1)"))).toBe(true);
    expect(unnamedSubs.some((text) => text.includes("Space · OpenAI (2)"))).toBe(true);

    // An older Space omits provider_id; the rows still render without inventing
    // a tail or a Provider label beyond the scope.
    cleanup();
    const older = renderSection({
      summary: summary({ by_bot: [], by_model: [model({ provider_name: "OpenAI" })] }),
    });
    expect(older.container.querySelector(".usage-ledger__sub")?.textContent).toBe("Space");
    expect(older.container.textContent).not.toContain("#");
  });

  it("links only an identified billing source to its live price and never recalculates history", () => {
    const [rate, setRate] = createSignal<number | null>(null);
    const modelPrice = vi.fn<UsageModelPrice>((target) => {
      if (target.providerId !== "west") return null;
      const value = rate();
      return {
        pricing: value === null ? null : { input: value, output: 5_000_000 },
        onEdit: () => setRate(2_000_000),
      };
    });
    const view = renderSection({
      modelPrice,
      summary: summary({
        by_bot: [],
        by_model: [
          model(),
          model({ provider_id: "gone" }),
          model({ provider_id: "west", provider_scope: "personal" }),
        ],
      }),
    });
    const rows = ledgerRows(view.container);
    expect(rows).toHaveLength(3);
    // A row with no extra counts and no live source has nothing to expand.
    expect(rows.map((row) => !!row.querySelector("summary"))).toEqual([false, false, true]);
    const toggle = rows[2]?.querySelector("summary");
    if (!toggle) throw new Error("missing price for the live source");
    flush(() => fireEvent.click(toggle));
    expect(modelPrice).toHaveBeenCalledWith({
      scope: "personal",
      providerId: "west",
      modelName: "gpt-5",
    });
    expect(modelPrice.mock.calls.every(([target]) => Boolean(target.providerId))).toBe(true);
    const amounts = () =>
      ledgerRows(view.container).map(
        (row) => row.querySelector(".usage-ledger__amount")?.textContent,
      );
    const recorded = amounts();
    press(view, "Set price");
    expect(view.getByRole("button", { name: "Edit price" })).toBeTruthy();
    expect(view.container.textContent).toContain("$2.00 / $5.00");
    expect(amounts()).toEqual(recorded);
  });

  it("keeps same-name Bots distinct and records a deleted Bot as history", () => {
    const view = renderSection({
      summary: summary({
        by_bot: [
          {
            bot_id: "bot-aaaa1111",
            bot_name: "同名助手",
            deleted: false,
            runs: 1,
            calls: 1,
            usage: emptyUsage,
            cost_micro_usd: 1_000_000,
            deployment_cost_micro_usd: 0,
            unpriced_calls: 0,
          },
          {
            bot_id: "bot-bbbb2222",
            bot_name: "同名助手",
            deleted: false,
            runs: 1,
            calls: 1,
            usage: emptyUsage,
            cost_micro_usd: 2_000_000,
            deployment_cost_micro_usd: 0,
            unpriced_calls: 0,
          },
          {
            bot_id: "bot-old",
            bot_name: "Old helper",
            deleted: true,
            runs: 1,
            calls: 1,
            usage: emptyUsage,
            cost_micro_usd: 3_000_000,
            deployment_cost_micro_usd: 0,
            unpriced_calls: 0,
          },
        ],
      }),
    });
    expect(view.container.textContent).toContain("同名助手 · 1111");
    expect(view.container.textContent).toContain("同名助手 · 2222");
    expect(view.container.textContent).not.toContain("#");
    expect(view.getByText("Old helper (deleted)")).toBeTruthy();
  });

  it("marks unpriced and partly priced amounts instead of claiming $0.00", () => {
    const view = renderSection({
      summary: summary({
        total_cost_micro_usd: 0,
        model_cost_micro_usd: 0,
        compute_cost_micro_usd: 0,
        compute_seconds: 0,
        compute_sessions: 0,
        cache_savings_micro_usd: 0,
        deployment_cost_micro_usd: 0,
        space_owned_cost_micro_usd: 0,
        personal_cost_micro_usd: 0,
        call_count: 3,
        unpriced_calls: 3,
        by_bot: [],
        by_model: [model({ calls: 3, cost_micro_usd: 0, unpriced_calls: 3 })],
        by_computer: [],
      }),
    });
    expect(view.container.querySelector(".usage-bill__value")?.textContent).toBe("Unknown");
    expect(view.container.querySelector(".usage-bill__sources")?.textContent).toContain(
      "Space models Unknown",
    );
    expect(view.getByText("Unpriced calls: 3; + means partly priced.")).toBeTruthy();
    expect(rowWith(view.container, "gpt-5").textContent).toContain("Unknown");
    const opened = openLedgerRow(view.container, "gpt-5");
    expect(opened.textContent).toContain("Unpriced calls");
    expect(opened.textContent).toContain("3");
  });

  it("shows a partly priced total and row with the plus suffix", () => {
    const view = renderSection({
      summary: summary({
        total_cost_micro_usd: 1_000_000,
        model_cost_micro_usd: 1_000_000,
        deployment_cost_micro_usd: 0,
        space_provided_cost_micro_usd: 1_000_000,
        space_owned_cost_micro_usd: 1_000_000,
        personal_cost_micro_usd: 0,
        compute_cost_micro_usd: 0,
        compute_seconds: 0,
        compute_sessions: 0,
        call_count: 3,
        unpriced_calls: 1,
        by_bot: [],
        by_model: [model({ calls: 3, cost_micro_usd: 1_000_000, unpriced_calls: 1 })],
        by_computer: [],
      }),
    });
    expect(view.container.querySelector(".usage-bill__value")?.textContent).toBe("$1.00+");
    expect(rowWith(view.container, "gpt-5").textContent).toContain("$1.00+");
  });
});

describe("UsageSection scope and compute", () => {
  it("offers the configured Operator credit link only while Deployment credit is low or exhausted", () => {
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
      billingUrl: "https://neha.example/console/billing",
      summary: summary({ deployment_credit: credit }),
    });
    const links = [...low.container.querySelectorAll<HTMLAnchorElement>(".usage-credit a")];
    const consoleLink = links.find(
      (a) => a.getAttribute("href") === "https://neha.example/console/billing",
    );
    const supportLink = links.find((a) => a.getAttribute("href") === "https://example.com/credits");
    expect(consoleLink?.textContent).toBe("View Credits in Console");
    expect(supportLink?.textContent).toBe("Request more credits");
    cleanup();

    // Non-admin Members own their Account credit and also see the support link.
    const member = renderSection({
      admin: false,
      summary: summary({ deployment_credit: credit }),
    });
    expect(member.container.querySelector(".usage-credit a")?.textContent).toBe(
      "Request more credits",
    );
    cleanup();

    const healthy = renderSection({
      summary: summary({
        deployment_credit: {
          ...credit,
          spent_micro_usd: 12_500_000,
          model_spent_micro_usd: 10_000_000,
          remaining_micro_usd: 87_500_000,
          low_credit: false,
        },
      }),
    });
    expect(healthy.container.querySelector(".usage-credit a")).toBeNull();
    cleanup();

    const suspended = renderSection({
      summary: summary({
        deployment_credit: {
          ...credit,
          exhausted: true,
          suspended: true,
        },
      }),
    });
    expect(suspended.container.querySelector(".usage-credit a")?.textContent).toBe(
      "Contact Operator",
    );
  });

  it("offers the family control only when Compute can answer and never traps it", () => {
    const hidden = renderSection({
      computeSupported: false,
      summary: summary({
        compute_cost_micro_usd: 0,
        compute_seconds: 0,
        compute_sessions: 0,
        compute_rate_micro_usd_per_hour: 0,
        by_computer: [],
      }),
    });
    expect(hidden.queryByRole("group", { name: "Usage family" })).toBeNull();

    cleanup();
    const shown = renderSection();
    const computers = shown.getByRole("button", { name: "Computers" });
    expect(computers.hasAttribute("disabled")).toBe(false);
    fireEvent.click(computers);
    expect(shown.onKind).toHaveBeenCalledWith("compute");
    expect(shown.getByRole("button", { name: "All" })).toBeTruthy();
    expect(shown.getByRole("button", { name: "Models" })).toBeTruthy();

    // A Compute-only state keeps a way back even when the Space no longer runs
    // Hosted Computers.
    cleanup();
    const revert = renderSection({
      kind: "compute",
      computeSupported: false,
      summary: summary({
        total_cost_micro_usd: 4_200_000,
        model_cost_micro_usd: 0,
        space_owned_cost_micro_usd: 0,
        deployment_cost_micro_usd: 0,
        personal_cost_micro_usd: 0,
        call_count: 0,
        by_model: [],
        by_bot: [],
        by_origin: [],
      }),
    });
    const back = revert.getByRole("button", { name: "All" });
    fireEvent.click(back);
    expect(revert.onKind).toHaveBeenCalledWith("all");
  });

  it("opens a compute-only history on its Computer row and keeps Local runtime money-free", () => {
    const view = renderSection({
      kind: "compute",
      summary: summary({
        total_cost_micro_usd: 4_200_000,
        model_cost_micro_usd: 0,
        space_owned_cost_micro_usd: 0,
        deployment_cost_micro_usd: 0,
        personal_cost_micro_usd: 0,
        call_count: 0,
        by_model: [],
        by_bot: [],
        by_origin: [],
      }),
    });
    expect(view.queryByText("gpt-5")).toBeNull();
    expect(view.getByText("Default Computer")).toBeTruthy();
    expect(view.queryByRole("button", { name: "By Model" })).toBeNull();
    expect(rowWith(view.container, "Default Computer").textContent).toContain("$4.20");
    const opened = openLedgerRow(view.container, "Default Computer");
    expect(opened.textContent).toContain("Duration");
    expect(opened.textContent).toContain("12h 35m");

    cleanup();
    const local = renderSection({
      kind: "compute",
      isLocalDeployment: true,
      summary: summary({
        total_cost_micro_usd: 0,
        model_cost_micro_usd: 0,
        space_owned_cost_micro_usd: 0,
        deployment_cost_micro_usd: 0,
        personal_cost_micro_usd: 0,
        call_count: 0,
        by_model: [],
        by_bot: [],
        by_origin: [],
      }),
    });
    expect(local.container.querySelector(".usage-bill__value")?.textContent).toBe("12h 35m");
    expect(local.container.querySelector(".usage-bill__sources")?.textContent).toContain(
      "Hosted Computers 12h 35m",
    );
    expect(rowWith(local.container, "Default Computer").textContent).toContain("12h 35m");
    expect(local.container.querySelector(".usage-ledger__amount")?.textContent).not.toContain("$");
  });

  it("keeps an empty period to one message and its separate month limit", () => {
    const view = renderSection({
      summary: summary({
        call_count: 0,
        run_count: 0,
        total_cost_micro_usd: 0,
        model_cost_micro_usd: 0,
        compute_cost_micro_usd: 0,
        compute_seconds: 0,
        compute_sessions: 0,
        cache_savings_micro_usd: 0,
        space_owned_cost_micro_usd: 0,
        deployment_cost_micro_usd: 0,
        personal_cost_micro_usd: 0,
        by_model: [],
        by_bot: [],
        by_origin: [],
        by_computer: [],
        daily: [],
      }),
    });
    expect(view.getByText("No recorded usage in this period.")).toBeTruthy();
    expect(view.container.querySelector(".usage-quota")).not.toBeNull();
    expect(view.container.querySelector(".usage-ledger, .usage-daily, .usage-bill")).toBeNull();
  });
});

describe("UsageSection reads and recovery", () => {
  it("never shows another period's summary under the chosen one", () => {
    const view = renderSection({
      period: "days7",
      status: "loading",
      summary: summary({ period: "month" }),
    });
    expect(view.queryByText("$18.40")).toBeNull();
    expect(view.getByRole("status").textContent).toContain("Loading");

    cleanup();
    const failed = renderSection({
      period: "days7",
      status: "error",
      summary: summary({ period: "month" }),
    });
    expect(failed.queryByText("$18.40")).toBeNull();
    expect(failed.getByText("This could not be read.")).toBeTruthy();
    fireEvent.click(failed.getByRole("button", { name: "Try again" }));
    expect(failed.onRefresh).toHaveBeenCalledTimes(1);
  });

  it("keeps the last successful data and a retry when a refresh fails", () => {
    const view = renderSection({ status: "error" });
    expect(view.container.querySelector(".usage-bill__value")?.textContent).toBe(
      "2,500 credits · $15.90",
    );
    expect(view.getByText("This could not be read.")).toBeTruthy();
    fireEvent.click(view.getByRole("button", { name: "Try again" }));
    expect(view.onRefresh).toHaveBeenCalledTimes(1);
  });

  it("opens Personal Models from the Personal source only when offered", () => {
    const open = vi.fn();
    const view = renderSection({ onOpenPersonalModels: open });
    fireEvent.click(view.getByRole("button", { name: "Manage personal models" }));
    expect(open).toHaveBeenCalledTimes(1);

    cleanup();
    const without = renderSection();
    expect(without.queryByRole("button", { name: "Manage personal models" })).toBeNull();
  });
});

describe("UsageSection supporting detail", () => {
  it("folds the supporting totals and token counters behind one summary", () => {
    const view = renderSection({
      summary: summary({
        usage: {
          uncached_input: 1_000,
          cache_read: 0,
          cache_write: 0,
          output: 2_000,
          reasoning: 0,
          web_search_requests: 0,
        },
      }),
    });
    expect(view.container.querySelector<HTMLDetailsElement>(".usage-bill__fold")?.open).toBe(false);
    flush(() => fireEvent.click(view.getByText("Usage details")));
    expect(view.container.querySelector<HTMLDetailsElement>(".usage-bill__fold")?.open).toBe(true);
    expect(view.getByText("Cache savings")).toBeTruthy();
    expect(view.getByText("$0.50")).toBeTruthy();
    expect(view.getByText("Hosted Compute")).toBeTruthy();
    expect(view.getByText("Uncached input")).toBeTruthy();
    expect(view.getByText("1,000 tokens")).toBeTruthy();
    expect(view.getByText("$0.06/hr")).toBeTruthy();
  });

  it("folds a long daily trend, bounds it, and keeps earlier days reachable", () => {
    const days = Array.from({ length: 40 }, (_, index) => {
      const date = new Date(Date.UTC(2026, 10, 1 + index));
      return day(date.toISOString().slice(0, 10), {
        cost_micro_usd: 1_000_000 + index * 100_000,
        space_cost_micro_usd: 1_000_000 + index * 100_000,
        calls: 1,
      });
    });
    const view = renderSection({
      summary: summary({
        by_bot: [],
        by_model: [model({ cost_micro_usd: 4_900_000 })],
        daily: days,
      }),
    });
    expect(view.container.querySelector<HTMLDetailsElement>(".usage-daily")?.open).toBe(false);
    expect(view.getByText("Peak $4.90")).toBeTruthy();
    flush(() => fireEvent.click(view.getByText("Daily spend")));
    expect(view.container.querySelector<HTMLDetailsElement>(".usage-daily")?.open).toBe(true);
    const rows = view.container.querySelectorAll(".usage-daily__row");
    expect(rows.length).toBe(30);
    expect(rows[0]?.querySelector(".usage-daily__day")?.textContent).toBe("11-11");
    expect(rows[0]?.querySelector(".usage-daily__val")?.textContent).toBe("$2.00");
    expect(view.getByText("Showing the latest 30 of 40 days")).toBeTruthy();
    expect(view.getByText("Peak $4.90")).toBeTruthy();
    expect(view.container.querySelectorAll(".usage-daily__legend-item").length).toBe(1);

    fireEvent.click(view.getByRole("button", { name: "Show 10 earlier days" }));
    flush();
    expect(view.container.querySelectorAll(".usage-daily__row").length).toBe(40);
    expect(view.queryByText("Showing the latest 30 of 40 days")).toBeNull();
  });

  it("explains a daily bar with a tooltip instead of a native title", () => {
    vi.useFakeTimers();
    try {
      const view = renderSection({
        summary: summary({
          by_bot: [],
          by_model: [model({ cost_micro_usd: 2_000_000 })],
          daily: [
            day("2026-12-09", {
              cost_micro_usd: 1_000_000,
              space_cost_micro_usd: 1_000_000,
              calls: 1,
            }),
            day("2026-12-10", {
              cost_micro_usd: 1_000_000,
              space_cost_micro_usd: 1_000_000,
              calls: 1,
            }),
          ],
        }),
      });
      flush(() => fireEvent.click(view.getByText("Daily spend")));
      const track = view.container.querySelector<HTMLElement>(".usage-daily__track");
      if (!track) throw new Error("no daily usage track");
      expect(track.getAttribute("title")).toBeNull();

      fireEvent.mouseEnter(track);
      vi.advanceTimersByTime(350);
      flush();
      const tip = document.querySelector<HTMLElement>('[role="tooltip"]');
      expect(tip?.textContent).toContain("2026-12-09");
      expect(tip?.textContent).toContain("$1.00");
      expect(track.getAttribute("aria-describedby")).toBe(tip?.id);
      fireEvent.mouseLeave(track);
      flush();
      expect(document.querySelector('[role="tooltip"]')).toBeNull();
    } finally {
      vi.useRealTimers();
    }
  });

  it("keeps a single day as one line with its multi-source split", () => {
    const view = renderSection({
      summary: summary({
        by_bot: [],
        by_model: [model({ cost_micro_usd: 1_000_000 })],
        daily: [
          day("2026-12-09", {
            cost_micro_usd: 1_400_000,
            deployment_cost_micro_usd: 1_000_000,
            compute_cost_micro_usd: 400_000,
            compute_seconds: 600,
            calls: 2,
            unpriced_calls: 1,
          }),
        ],
      }),
    });
    const single = view.container.querySelector(".usage-daily__single");
    expect(single?.textContent).toContain("Dec 9");
    expect(single?.textContent).toContain("1,000 credits · $0.40+");
    const item = view.container.querySelector(".usage-daily__item");
    expect(item?.querySelector(".usage-daily__split")?.textContent).toContain("Deployment");
    expect(item?.querySelector(".usage-daily__split")?.textContent).toContain("1,000 credits");
  });

  it("names the unpriced count in an expanded day without guessing its source", () => {
    const view = renderSection({
      summary: summary({
        by_bot: [],
        by_model: [model({ cost_micro_usd: 1_000_000 })],
        daily: [
          day("2026-12-09", {
            cost_micro_usd: 1_000_000,
            space_cost_micro_usd: 1_000_000,
            calls: 2,
            unpriced_calls: 2,
          }),
          day("2026-12-10", { calls: 3, unpriced_calls: 3 }),
        ],
      }),
    });
    flush(() => fireEvent.click(view.getByText("Daily spend")));
    const items = view.container.querySelectorAll(".usage-daily__item");
    expect(items.length).toBe(2);

    flush(() => fireEvent.click(items[0]?.querySelector("summary") as HTMLElement));
    const paidSplit = items[0]?.querySelector(".usage-daily__split")?.textContent;
    expect(paidSplit).toContain("Space");
    expect(paidSplit).toContain("$1.00");
    expect(paidSplit).toContain("Unpriced calls");
    expect(paidSplit).toContain("2");

    // Pricing can be missing for any Model kind, so a fully unpriced day still
    // expands to its count and names no made-up source.
    flush(() => fireEvent.click(items[1]?.querySelector("summary") as HTMLElement));
    const unpricedSplit = items[1]?.querySelector(".usage-daily__split")?.textContent;
    expect(unpricedSplit).toContain("Unpriced calls");
    expect(unpricedSplit).toContain("3");
    expect(unpricedSplit).not.toContain("Space");
    expect(unpricedSplit).not.toContain("Personal");
    expect(unpricedSplit).not.toContain("Deployment");
  });
});

describe("UsageSection web search", () => {
  it("names the Web search call type and shows the request count", () => {
    const usage = {
      uncached_input: 0,
      cache_read: 0,
      cache_write: 0,
      output: 0,
      reasoning: 0,
      web_search_requests: 2,
    };
    const view = renderSection({
      summary: summary({
        usage,
        by_origin: [
          {
            kind: "web_search",
            calls: 2,
            usage,
            cost_micro_usd: 1_500,
            deployment_cost_micro_usd: 0,
            unpriced_calls: 0,
          },
        ],
      }),
    });
    // The bill's supporting counts show how many search requests were billed.
    const requests = view.container.querySelector(
      '.usage-counts__row[data-counter="web_search_requests"]',
    );
    expect(requests?.textContent).toBe("Web search requests2");
    press(view as ReturnType<typeof renderSection>, "By call type");
    const row = openLedgerRow(view.container, "Web search");
    expect(
      row.querySelector(".usage-counts__row[data-counter=web_search_requests]")?.textContent,
    ).toBe("Web search requests2");
  });
});

describe("UsageSection monthly Space limit copy", () => {
  const quota = {
    month_key: "2026-12",
    spent_micro_usd: 2_000_000,
    limit_micro_usd: 10_000_000,
    mode: "default" as const,
    resets_at: "2027-01-01T00:00:00Z",
    low_quota: false,
    exhausted: false,
  };

  it("shows Models + Computers copy only on single-Space Hosted deployments", () => {
    const singleSpaceHosted = renderSection({
      computeSupported: true,
      isLocalDeployment: false,
      summary: summary({ my_quota: quota, deployment_credit: undefined }),
    });
    expect(singleSpaceHosted.getByText(/Models \+ Computers/)).toBeTruthy();
    cleanup();

    const multiSpaceCredit = renderSection({
      computeSupported: true,
      isLocalDeployment: false,
      summary: summary({
        my_quota: quota,
        deployment_credit: {
          granted_micro_usd: 10_000_000,
          spent_micro_usd: 1_000_000,
          compute_spent_micro_usd: 0,
          model_spent_micro_usd: 1_000_000,
          remaining_micro_usd: 9_000_000,
          suspended: false,
          global_paused: false,
          low_credit: false,
          exhausted: false,
        },
      }),
    });
    expect(multiSpaceCredit.queryByText(/Models \+ Computers/)).toBeNull();
    cleanup();

    const multiSpaceBillingUrl = renderSection({
      computeSupported: true,
      isLocalDeployment: false,
      billingUrl: "https://example.com/console/billing",
      summary: summary({ my_quota: quota, deployment_credit: undefined }),
    });
    expect(multiSpaceBillingUrl.queryByText(/Models \+ Computers/)).toBeNull();
    cleanup();

    const localDeployment = renderSection({
      computeSupported: true,
      isLocalDeployment: true,
      summary: summary({ my_quota: quota, deployment_credit: undefined }),
    });
    expect(localDeployment.queryByText(/Models \+ Computers/)).toBeNull();
  });
});
