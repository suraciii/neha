import { cleanup, fireEvent, render, within } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { setLocale } from "@/shared/i18n";
import { usageOf } from "@/test/builders";
import BotUsageGroup from "./BotUsageGroup";

const total = {
  uncached_input: 5_267_211,
  cache_read: 16_585_600,
  cache_write: 0,
  output: 352_576,
  reasoning: 224_776,
};

beforeEach(() => setLocale("en-US"));
afterEach(cleanup);

function renderGroup(
  usage: ReturnType<typeof usageOf>,
  options: { costMicroUsd?: number; deploymentCostMicroUsd?: number } = {},
) {
  return render(() => (
    <BotUsageGroup
      group={{ key: "total", label: "bot.activity.usage.total" }}
      usage={usage}
      costMicroUsd={options.costMicroUsd}
      deploymentCostMicroUsd={options.deploymentCostMicroUsd}
    />
  ));
}

function summaryOf(view: ReturnType<typeof renderGroup>, name = "All retained Runs"): HTMLElement {
  const summary = view.getByText(name).closest("summary");
  if (!summary) throw new Error(`no ${name} summary`);
  return summary;
}

function countsOf(view: ReturnType<typeof renderGroup>): HTMLElement {
  const counts = view.getByText("Uncached input").closest("dl");
  if (!counts) throw new Error("no usage counts");
  return counts;
}

describe("BotUsageGroup", () => {
  it("shows one compact total and opens its five compact counters with full accessible values", () => {
    const view = renderGroup(usageOf(total));
    const summary = summaryOf(view);
    expect(summary.getAttribute("aria-label")).toBe("All retained Runs · 22,205,387 tokens");
    expect(summary.getAttribute("aria-expanded")).toBe("false");
    expect(summary.textContent).toContain("22.2M");
    expect(view.queryByText("Uncached input")).toBeNull();

    flush(() => fireEvent.click(summary));
    expect(summary.getAttribute("aria-expanded")).toBe("true");
    expect(summary.getAttribute("aria-controls")).toBeTruthy();
    expect(view.getByText("5.27M").getAttribute("aria-label")).toBe("5,267,211 tokens");
    expect(view.getByText("16.6M").getAttribute("aria-label")).toBe("16,585,600 tokens");
    expect(view.getByText("353K").getAttribute("aria-label")).toBe("352,576 tokens");
    expect(view.getByText("225K").getAttribute("aria-label")).toBe("224,776 tokens");
    const zeros = view.getAllByText("0");
    expect(zeros).toHaveLength(1);
    expect(zeros[0]?.getAttribute("aria-label")).toBe("0 tokens");
    expect(view.getByText("Incl. reasoning")).toBeTruthy();
    expect(view.getByText("Show exact counts")).toBeTruthy();
  });

  it("excludes reasoning from the compact total", () => {
    const view = renderGroup(usageOf({ uncached_input: 999_500, reasoning: 9_000_000 }));
    const summary = summaryOf(view);
    expect(summary.getAttribute("aria-label")).toBe("All retained Runs · 999,500 tokens");
    expect(summary.textContent).toContain("1M");
    expect(summary.textContent).not.toContain("10M");
  });

  it("swaps the five rows for exact counts, shows the exact total, and resets exact on fold", () => {
    const view = renderGroup(usageOf(total));
    const summary = summaryOf(view);
    expect(summary.getAttribute("aria-label")).toBe("All retained Runs · 22,205,387 tokens");
    flush(() => fireEvent.click(summary));
    const showExact = view.getByRole("button", {
      name: "All retained Runs · Show exact counts",
    });
    expect(showExact.getAttribute("aria-expanded")).toBe("false");
    flush(() => fireEvent.click(showExact));
    expect(view.getByText("5,267,211")).toBeTruthy();
    expect(view.getByText("16,585,600")).toBeTruthy();
    expect(view.getByText("352,576")).toBeTruthy();
    expect(view.getByText("224,776")).toBeTruthy();
    expect(view.getByText("Total 22,205,387")).toBeTruthy();
    const hideExact = view.getByRole("button", {
      name: "All retained Runs · Hide exact counts · 22,205,387 tokens",
    });
    expect(hideExact.getAttribute("aria-expanded")).toBe("true");

    flush(() => fireEvent.click(hideExact));
    expect(view.getByText("5.27M")).toBeTruthy();
    expect(view.queryByText("Total 22,205,387")).toBeNull();
    expect(
      view.getByRole("button", { name: "All retained Runs · Show exact counts" }),
    ).toBeTruthy();

    flush(() =>
      fireEvent.click(view.getByRole("button", { name: "All retained Runs · Show exact counts" })),
    );
    expect(view.getByText("5,267,211")).toBeTruthy();
    flush(() => fireEvent.click(summary));
    flush(() => fireEvent.click(summary));
    expect(view.getByText("5.27M")).toBeTruthy();
    expect(view.queryByText("5,267,211")).toBeNull();
    expect(
      view
        .getByRole("button", { name: "All retained Runs · Show exact counts" })
        .getAttribute("aria-expanded"),
    ).toBe("false");
  });

  it("opens an all-zero group to five zeroes without an exact-count action", () => {
    const view = renderGroup(usageOf());
    const summary = summaryOf(view);
    expect(summary.getAttribute("aria-label")).toBe("All retained Runs · 0 tokens");
    expect(summary.textContent).toContain("0");
    flush(() => fireEvent.click(summary));
    const zeros = within(countsOf(view)).getAllByText("0");
    expect(zeros).toHaveLength(5);
    for (const value of zeros) expect(value.getAttribute("aria-label")).toBe("0 tokens");
    expect(view.getByText("Incl. reasoning")).toBeTruthy();
    expect(view.queryByRole("button", { name: /exact counts/ })).toBeNull();
  });

  it("does not offer exact counts below one thousand tokens", () => {
    const view = renderGroup(usageOf({ output: 999 }));
    const summary = summaryOf(view);
    expect(summary.getAttribute("aria-label")).toBe("All retained Runs · 999 tokens");
    expect(summary.textContent).toContain("999");
    flush(() => fireEvent.click(summary));
    expect(within(countsOf(view)).getByText("999")).toBeTruthy();
    expect(within(countsOf(view)).getAllByText("0")).toHaveLength(4);
    expect(view.queryByRole("button", { name: /exact counts/ })).toBeNull();
  });

  it("keeps a zero group open when its counters change instead of auto-collapsing", () => {
    const [usage, setUsage] = createSignal(usageOf());
    const view = render(() => (
      <BotUsageGroup group={{ key: "total", label: "bot.activity.usage.total" }} usage={usage()} />
    ));
    const summary = view.getByText("All retained Runs").closest("summary");
    if (!summary) throw new Error("no summary");
    flush(() => fireEvent.click(summary));
    expect(within(countsOf(view)).getAllByText("0")).toHaveLength(5);

    setUsage(usageOf({ output: 1 }));
    flush();
    expect(summary.getAttribute("aria-label")).toBe("All retained Runs · 1 token");
    expect(summary.getAttribute("aria-expanded")).toBe("true");
    expect(view.getByText("Uncached input")).toBeTruthy();

    setUsage(usageOf());
    flush();
    expect(summary.getAttribute("aria-label")).toBe("All retained Runs · 0 tokens");
    expect(summary.getAttribute("aria-expanded")).toBe("true");
    expect(within(countsOf(view)).getAllByText("0")).toHaveLength(5);
  });

  it("keeps the currency, credit, and mixed cost branches, and hides cost for an empty group", () => {
    const byok = renderGroup(usageOf({ output: 1_000 }), { costMicroUsd: 10_250_000 });
    expect(byok.getByText("Cost $10.25")).toBeTruthy();
    expect(summaryOf(byok).getAttribute("aria-label")).toBe(
      "All retained Runs · 1,000 tokens · Cost $10.25",
    );
    cleanup();

    const credits = renderGroup(usageOf({ output: 1_000 }), {
      costMicroUsd: 1_500_000,
      deploymentCostMicroUsd: 1_500_000,
    });
    expect(credits.getByText("1,500 credits")).toBeTruthy();
    expect(summaryOf(credits).getAttribute("aria-label")).toBe(
      "All retained Runs · 1,000 tokens · 1,500 credits",
    );
    cleanup();

    const mixed = renderGroup(usageOf({ output: 1_000 }), {
      costMicroUsd: 12_000_000,
      deploymentCostMicroUsd: 2_500_000,
    });
    expect(mixed.getByText("2,500 credits · $9.50")).toBeTruthy();
    cleanup();

    const empty = renderGroup(usageOf(), {
      costMicroUsd: 1_000_000,
      deploymentCostMicroUsd: 1_000_000,
    });
    expect(empty.queryByText(/Cost|credits/)).toBeNull();
    expect(summaryOf(empty).getAttribute("aria-label")).toBe("All retained Runs · 0 tokens");
  });

  it("opens all three range groups independently", () => {
    const view = render(() => (
      <>
        <BotUsageGroup
          group={{ key: "total", label: "bot.activity.usage.total" }}
          usage={usageOf({ output: 5 })}
        />
        <BotUsageGroup
          group={{ key: "last_7_days", label: "bot.activity.usage.last7" }}
          usage={usageOf({ output: 6 })}
        />
        <BotUsageGroup
          group={{ key: "last_30_days", label: "bot.activity.usage.last30" }}
          usage={usageOf({ output: 7 })}
        />
      </>
    ));
    const summaries = ["All retained Runs", "Last 7 days", "Last 30 days"].map((name) =>
      summaryOf(view, name),
    );
    for (const summary of summaries) flush(() => fireEvent.click(summary));
    expect(view.getAllByText("Uncached input")).toHaveLength(3);
    for (const summary of summaries) expect(summary.getAttribute("aria-expanded")).toBe("true");

    flush(() => fireEvent.click(summaries[1]!));
    expect(summaries[0]?.getAttribute("aria-expanded")).toBe("true");
    expect(summaries[1]?.getAttribute("aria-expanded")).toBe("false");
    expect(summaries[2]?.getAttribute("aria-expanded")).toBe("true");
    expect(view.getAllByText("Uncached input")).toHaveLength(2);
  });
});
